//! Bevy GenPlugin — command processing, default scene, screenshot capture, glTF loading.

use bevy::asset::RenderAssetUsages;
use bevy::ecs::system::SystemParam;
use bevy::input::mouse::{MouseMotion, MouseWheel};
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;
use bevy::world_serialization::{WorldAsset, WorldAssetRoot};

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use localgpt_world_types as wt;

use super::GenChannels;
use super::audio::{self, SpatialAudioListener};
use super::avatar;
use super::behaviors::{self, BehaviorState, EntityBehaviors};
use super::commands::*;
use super::compat;
use super::registry::*;

mod sun;

/// Bevy resource holding the workspace path for default export locations.
#[derive(Resource, Clone)]
pub struct GenWorkspace {
    pub path: PathBuf,
}

/// Current world skill folder being edited (auto-created when user starts generating).
#[derive(Resource, Default)]
pub struct CurrentWorldSkill {
    /// Path to the world skill folder (e.g., workspace/skills/my-world/)
    pub path: Option<PathBuf>,
    /// Name of the world skill
    pub name: Option<String>,
}

impl CurrentWorldSkill {
    /// Get the screenshots folder path, creating it if necessary.
    pub fn screenshots_folder(&self) -> Option<PathBuf> {
        self.path.as_ref().map(|p| {
            let folder = p.join("screenshots");
            let _ = std::fs::create_dir_all(&folder);
            folder
        })
    }

    /// Generate a timestamped screenshot filename.
    pub fn screenshot_filename(&self) -> String {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let name = self.name.as_deref().unwrap_or("world");
        format!("{}-{}.png", name, timestamp)
    }
}

/// Marker resource indicating the world has unsaved changes.
#[derive(Resource, Default)]
#[allow(dead_code)]
pub struct WorldDirty {
    pub dirty: bool,
    /// Cooldown frames before auto-save triggers
    pub cooldown_frames: u32,
}

/// Bevy resource wrapping the channel endpoints.
#[derive(Resource)]
pub struct GenChannelRes {
    channels: GenChannels,
}

impl GenChannelRes {
    pub fn new(channels: GenChannels) -> Self {
        Self { channels }
    }
}

/// Pending screenshot requests that need to wait N frames.
#[derive(Resource, Default)]
pub struct PendingScreenshots {
    queue: Vec<PendingScreenshot>,
}

#[allow(dead_code)]
struct PendingScreenshot {
    frames_remaining: u32,
    /// Frames waited, after its own, for mesh files still loading.
    load_frames: u32,
    width: u32,
    height: u32,
    /// Optional explicit path; if None, saves to world skill's screenshots folder.
    path: Option<PathBuf>,
    /// Whether to also save to the world skill's screenshots folder.
    save_to_skill: bool,
    /// Entity name to highlight with emissive override.
    highlight_entity: Option<String>,
    /// Highlight color [r, g, b, a].
    highlight_color: [f32; 4],
    /// Camera angle preset.
    camera_angle: ScreenshotCameraAngle,
    /// Whether to overlay entity annotations.
    include_annotations: bool,
}

/// Initial glTF scene to load at startup.
#[derive(Resource)]
pub struct GenInitialScene {
    pub path: Option<PathBuf>,
}

/// World folder to load on the first frame (`--world`; see
/// [`super::world_import`]).
#[derive(Resource, Default)]
pub struct GenInitialWorld {
    pub path: Option<String>,
}

/// Undo/redo stack wrapping `EditHistory` from world-types.
///
/// Records `WorldEdit` operations (spawn, delete, modify) as they happen.
/// `gen_undo` / `gen_redo` commands apply inverse operations to restore state.
///
/// Also owns the scene *revision*: a counter that only ever increases, bumped on
/// every recorded edit, undo, redo and history reset (world load, clear).
/// Batch tools accept an `expected_revision` so an agent can refuse to apply
/// edits planned against a scene that has since changed.
#[derive(Resource, Default)]
pub struct UndoStack {
    pub history: wt::EditHistory,
    revision: u64,
    /// Per edit, by its place in the history: the NPCs its undo brings
    /// back, then those its redo does.
    npcs: std::collections::HashMap<usize, (NpcRestores, NpcRestores)>,
    /// Per edit, by its place in the history: what the entities its undo
    /// brings back hold beside their records ([`Kept`]), then its redo's.
    kept: std::collections::HashMap<usize, (KeptRestores, KeptRestores)>,
    /// Per edit, by its place in the history: the sky its undo puts back,
    /// then its redo's. The sky's fog is drawn on the cameras and is not
    /// world state, so no record of the edit carries it.
    skies: std::collections::HashMap<
        usize,
        (
            Option<crate::terrain::SkyFog>,
            Option<crate::terrain::SkyFog>,
        ),
    >,
}

/// What a placing tool made an entity beside the mesh its record names:
/// the parameters its behaviour reads, with the seed resolved, never its
/// vertices, which the mesh file draws. An undo or redo that brings the
/// entity back puts this on it again ([`insert_runtime`]).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Placed {
    /// What the height query and a terrain follower read.
    Terrain(crate::terrain::Terrain),
    Path(crate::terrain::Path),
    Foliage(crate::terrain::Foliage),
}

/// What an entity holds beside its record that an undo or redo bringing it
/// back puts on it again: what a placing tool made it, its marks, and
/// whether it follows the terrain as `gen_spawn_primitive` made it (an
/// NPC's following is its NPC restore's).
#[derive(Clone, Default)]
struct Kept {
    placed: Option<Placed>,
    marks: KeptMarks,
    follows_terrain: bool,
}

impl Kept {
    fn any(&self) -> bool {
        self.placed.is_some() || self.marks.any() || self.follows_terrain
    }
}

type KeptRestores = std::collections::HashMap<wt::EntityId, Kept>;

/// Put what a placing tool made on `entity`, and keep it for the rest of
/// the frame, whose reads of the scene do not see a deferred insert: the
/// placing tools call this after their spawn, and an undo or redo after
/// its respawn.
fn insert_runtime(
    commands: &mut Commands,
    pending: &mut PendingEdits,
    entity: Entity,
    placed: &Placed,
) {
    let mut e = commands.entity(entity);
    match placed {
        Placed::Terrain(t) => e.insert(t.clone()),
        Placed::Path(p) => e.insert(p.clone()),
        Placed::Foliage(f) => e.insert(f.clone()),
    };
    pending.placed.insert(entity, placed.clone());
}

/// What a placing tool made `entity`, as this frame has it.
fn placed_now(params: &GenCommandParams, pending: &PendingEdits, entity: Entity) -> Option<Placed> {
    if let Some(placed) = pending.placed.get(&entity) {
        return Some(placed.clone());
    }
    if let Ok((terrain, _)) = params.terrain_q.get(entity) {
        return Some(Placed::Terrain(terrain.clone()));
    }
    if let Ok(path) = params.path_q.get(entity) {
        return Some(Placed::Path(path.clone()));
    }
    params
        .foliage_q
        .get(entity)
        .ok()
        .map(|f| Placed::Foliage(f.clone()))
}

/// What `entity` holds beside its record, as this frame has it.
fn kept_now(params: &GenCommandParams, pending: &PendingEdits, entity: Entity) -> Kept {
    let marks = MarkQueries {
        role: &params.role_q,
        tier: &params.tier_q,
        blockout: &params.blockout_generated_q,
    };
    let npc = pending.npcs.contains_key(&entity) || params.npcs.get(entity).is_ok();
    Kept {
        placed: placed_now(params, pending, entity),
        marks: marks_now(entity, pending, &marks),
        follows_terrain: !npc
            && (pending.followers.contains(&entity) || params.followers.get(entity).is_ok()),
    }
}

/// [`kept_now`] for each of `entities` that holds something, by id.
fn kept_restores(
    params: &GenCommandParams,
    pending: &PendingEdits,
    entities: impl IntoIterator<Item = (wt::EntityId, Entity)>,
) -> KeptRestores {
    entities
        .into_iter()
        .map(|(id, entity)| (id, kept_now(params, pending, entity)))
        .filter(|(_, kept)| kept.any())
        .collect()
}

/// Record, for an edit just recorded that leaves its entities in the scene
/// (an edit of them, which its undo and its redo each delete and respawn),
/// what a placing tool made each entity its undo or redo respawns.
fn record_placed_kept(params: &mut GenCommandParams, pending: &PendingEdits) {
    let Some(edit) = params.undo_stack.history.edits.last() else {
        return;
    };
    let (_, mut ids) = deleted_and_spawned(&edit.op);
    ids.extend(deleted_and_spawned(&edit.inverse).1);
    let entities: Vec<(wt::EntityId, Entity)> = ids
        .into_iter()
        .filter_map(|id| Some((id, params.registry.get_entity_by_id(&id)?)))
        .collect();
    let kept = kept_restores(params, pending, entities);
    params.undo_stack.record_kept(kept.clone(), kept);
}

/// Put back what each entity the undone or redone op spawned held beside
/// its record, where the edit recorded it: the op's records hold the mesh
/// file, not what was made beside it, nor the marks or the following. Runs
/// before [`restore_marks`], so the marks an entity has now win over those
/// the entry recorded.
fn restore_kept(
    op: &wt::EditOp,
    kept: &KeptRestores,
    registry: &NameRegistry,
    commands: &mut Commands,
    pending: &mut PendingEdits,
) {
    match op {
        wt::EditOp::Batch { ops } => {
            for op in ops {
                restore_kept(op, kept, registry, commands, pending);
            }
        }
        wt::EditOp::SpawnEntity { entity: we } => {
            if let Some(restore) = kept.get(&we.id)
                && let Some(entity) = registry.get_entity_by_id(&we.id)
            {
                if let Some(placed) = &restore.placed {
                    insert_runtime(commands, pending, entity, placed);
                }
                if restore.marks.any() {
                    restore_marks(
                        std::iter::once((we.id, restore.marks.clone())).collect(),
                        registry,
                        commands,
                        pending,
                    );
                }
                if restore.follows_terrain {
                    commands
                        .entity(entity)
                        .insert(crate::terrain::TerrainFollower);
                    pending.followers.insert(entity);
                }
            }
        }
        _ => {}
    }
}

/// What makes an entity an NPC, which its record does not hold: an undo or
/// redo that brings the entity back makes it one again from this.
#[derive(Clone)]
pub struct NpcRestore {
    npc: crate::character::npc::Npc,
    /// The walk from its start.
    behavior: crate::character::npc::NpcBehavior,
    /// What it said when the entry was made, or when an undo or redo last
    /// deleted it (`keep_deleted_dialogues`), which every dialogue system
    /// reads on an NPC: used only when no live entity holds the id, since
    /// an undo or redo that respawns it keeps the dialogue it has now.
    dialogue: Option<crate::character::DialogueTree>,
}

/// The behaviors of `entity` as this frame has them: a component inserted
/// this frame (`pending.behavior_inserts`), else the query's.
fn frame_behavior_defs(
    entity: Entity,
    params: &GenCommandParams,
    pending: &PendingEdits,
) -> Vec<wt::BehaviorDef> {
    let ro = params.behaviors_query.as_readonly();
    let instances = match pending.behavior_inserts.get(&entity) {
        Some(list) => list.as_slice(),
        None => ro
            .get(entity)
            .map(|eb| eb.behaviors.as_slice())
            .unwrap_or_default(),
    };
    instances
        .iter()
        .map(|bi| wt::BehaviorDef::from(&bi.def))
        .collect()
}

/// The transform of `entity` as this frame has it: one an edit or a spawn
/// earlier in the frame set, else the query's.
fn transform_now(entity: Entity, params: &GenCommandParams, pending: &PendingEdits) -> Transform {
    pending
        .transforms
        .get(&entity)
        .copied()
        .or_else(|| {
            pending
                .spawns
                .get(&entity)
                .map(|we| localgpt_world_bevy::transform(&we.transform))
        })
        .or_else(|| params.transforms.get(entity).ok().copied())
        .unwrap_or_default()
}

/// Whether `entity` is a light as of this frame: one set earlier in the
/// frame is a deferred spawn, known by its record; one from before is
/// known by a light component or by being typed a light.
fn is_light_now(entity: Entity, params: &GenCommandParams, pending: &PendingEdits) -> bool {
    match pending.spawns.get(&entity) {
        Some(record) => record.light.is_some(),
        None => {
            params.directional_lights.contains(entity)
                || params.point_lights.contains(entity)
                || params.spot_lights.contains(entity)
                || params
                    .gen_entities
                    .get(entity)
                    .is_ok_and(|g| g.entity_type == GenEntityType::Light)
        }
    }
}

/// What makes `entity` an NPC, for the history to bring back: one helper
/// for every entry whose undo or redo deletes and respawns an entity.
fn npc_restore(
    params: &GenCommandParams,
    pending: &PendingEdits,
    entity: Entity,
) -> Option<NpcRestore> {
    let dialogue = pending
        .dialogues
        .get(&entity)
        .or_else(|| params.dialogues.get(entity).ok())
        .cloned();
    // One spawned this frame: its parts are deferred inserts.
    if let Some(restore) = pending.npcs.get(&entity) {
        return Some(NpcRestore {
            npc: restore.npc.clone(),
            behavior: restore.behavior.restarted(),
            dialogue,
        });
    }
    Some(NpcRestore {
        npc: params.npcs.get(entity).ok()?.clone(),
        behavior: params.npc_behaviors.get(entity).ok()?.restarted(),
        dialogue,
    })
}

/// [`npc_restore`] for each of `entities` that is an NPC, by id.
fn npc_restores(
    params: &GenCommandParams,
    pending: &PendingEdits,
    entities: impl IntoIterator<Item = (wt::EntityId, Entity)>,
) -> NpcRestores {
    entities
        .into_iter()
        .filter_map(|(id, entity)| Some((id, npc_restore(params, pending, entity)?)))
        .collect()
}

type NpcRestores = std::collections::HashMap<wt::EntityId, NpcRestore>;

impl UndoStack {
    /// Current scene revision.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Record an undoable edit and advance the revision.
    pub fn record(&mut self, op: wt::EditOp, inverse: wt::EditOp, author: Option<String>) {
        // Pushing drops the edits after the cursor; their NPCs go with them.
        let cursor = self.history.cursor;
        self.npcs.retain(|&index, _| index < cursor);
        self.kept.retain(|&index, _| index < cursor);
        self.skies.retain(|&index, _| index < cursor);
        self.history.push(op, inverse, author);
        self.revision += 1;
    }

    /// The NPCs the edit just recorded brings back on undo and on redo.
    fn record_npcs(&mut self, undo: NpcRestores, redo: NpcRestores) {
        if let Some(index) = self.history.edits.len().checked_sub(1)
            && !(undo.is_empty() && redo.is_empty())
        {
            self.npcs.insert(index, (undo, redo));
        }
    }

    /// What a placing tool made the entities the edit just recorded brings
    /// back, on undo and on redo.
    fn record_kept(&mut self, undo: KeptRestores, redo: KeptRestores) {
        if let Some(index) = self.history.edits.len().checked_sub(1)
            && !(undo.is_empty() && redo.is_empty())
        {
            self.kept.insert(index, (undo, redo));
        }
    }

    /// Replace the whole history (world load / clear) and advance the revision.
    pub fn reset(&mut self, history: wt::EditHistory) {
        self.history = history;
        self.npcs.clear();
        self.kept.clear();
        self.skies.clear();
        self.revision += 1;
    }

    /// The sky the edit just recorded puts back on undo, and on redo.
    pub(crate) fn record_sky(
        &mut self,
        undo: Option<crate::terrain::SkyFog>,
        redo: Option<crate::terrain::SkyFog>,
    ) {
        if let Some(index) = self.history.edits.len().checked_sub(1) {
            self.skies.insert(index, (undo, redo));
        }
    }

    /// The sky the edit just undone puts back.
    fn undone_sky(&self) -> Option<crate::terrain::SkyFog> {
        self.skies
            .get(&self.history.cursor)
            .and_then(|(undo, _)| undo.clone())
    }

    /// The sky the edit just redone puts back.
    fn redone_sky(&self) -> Option<crate::terrain::SkyFog> {
        self.history
            .cursor
            .checked_sub(1)
            .and_then(|index| self.skies.get(&index))
            .and_then(|(_, redo)| redo.clone())
    }

    /// What the edit just undone brings back of the placing tools'.
    fn undone_kept(&self) -> KeptRestores {
        self.kept
            .get(&self.history.cursor)
            .map(|(undo, _)| undo.clone())
            .unwrap_or_default()
    }

    /// What the edit just redone brings back of the placing tools'.
    fn redone_kept(&self) -> KeptRestores {
        self.history
            .cursor
            .checked_sub(1)
            .and_then(|index| self.kept.get(&index))
            .map(|(_, redo)| redo.clone())
            .unwrap_or_default()
    }

    /// The NPCs the edit just undone brings back.
    fn undone_npcs(&self) -> NpcRestores {
        self.npcs
            .get(&self.history.cursor)
            .map(|(undo, _)| undo.clone())
            .unwrap_or_default()
    }

    /// The NPCs the edit just redone brings back.
    fn redone_npcs(&self) -> NpcRestores {
        self.history
            .cursor
            .checked_sub(1)
            .and_then(|index| self.npcs.get(&index))
            .map(|(_, redo)| redo.clone())
            .unwrap_or_default()
    }

    /// The NPCs the edit at `index` brings back on undo (`redo` false) or
    /// on redo, to be kept as they are now.
    fn npcs_mut(&mut self, index: usize, redo: bool) -> Option<&mut NpcRestores> {
        self.npcs
            .get_mut(&index)
            .map(|(undo, r)| if redo { r } else { undo })
    }

    /// Next operation to undo, advancing the revision if there is one.
    pub fn undo(&mut self) -> Option<wt::EditOp> {
        let op = self.history.undo().cloned();
        if op.is_some() {
            self.revision += 1;
        }
        op
    }

    /// Next operation to redo, advancing the revision if there is one.
    pub fn redo(&mut self) -> Option<wt::EditOp> {
        let op = self.history.redo().cloned();
        if op.is_some() {
            self.revision += 1;
        }
        op
    }
}

/// A file's digest, and the length and time it was read at.
struct FileDigest {
    stamp: (u64, Option<std::time::SystemTime>),
    digest: String,
}

/// A glTF scene that is currently being loaded.
struct PendingGltfLoad {
    handle: Handle<WorldAsset>,
    name: String,
    path: String,
    send_response: bool,
    /// WG6.3: Decompose loaded mesh into editable sub-objects.
    segment: bool,
    /// The placeholder a world load spawned for this asset, carrying the
    /// entity's transform, name, id and components; the scene fills it in
    /// place. `None` for a tool or startup load, which spawns its own root.
    target: Option<Entity>,
}

/// Queue of pending glTF loads waiting for asset server to finish loading.
///
/// It also knows where a hash-named mesh file can be: the workspace's store
/// of files placed but not yet saved, then the `assets/` of every world
/// loaded or saved this session, the latest first. Only a hash-named
/// reference is looked for there, since only its name promises its bytes.
#[derive(Resource, Default)]
pub(crate) struct PendingGltfLoads {
    queue: Vec<PendingGltfLoad>,
    /// `<workspace>/cache/assets`, once the app has started.
    store: Option<PathBuf>,
    /// `<world>/assets` of each world loaded or saved, the latest first.
    worlds: Vec<PathBuf>,
    /// Each file's digest as last read this process, with the length and
    /// time it had then: read again only when either has changed.
    digests: std::sync::Mutex<std::collections::HashMap<PathBuf, FileDigest>>,
    /// What an entity placed this frame draws from memory, by its id: its
    /// first spawn draws it with no load. What no spawn took is dropped at
    /// the end of the frame's commands.
    drawn: std::collections::HashMap<u64, super::generated::Drawn>,
    /// The node a spawn this frame drew from memory, by its entity: it is
    /// queued, not yet a child a query sees, so a swap of the entity's
    /// file this frame finds it here.
    drawn_nodes: std::collections::HashMap<Entity, Entity>,
    /// The mesh file a swap this frame gave an entity (none: it draws no
    /// file now): queued, not yet a component a query sees, so a later
    /// swap of the entity this frame reads it here.
    sources: std::collections::HashMap<Entity, Option<GltfSource>>,
}

impl PendingGltfLoads {
    /// The workspace's store of mesh files.
    pub(crate) fn set_store(&mut self, store: PathBuf) {
        self.store = Some(store);
    }

    /// The workspace's store of mesh files, once the app has started.
    pub(crate) fn store(&self) -> Option<&Path> {
        self.store.as_deref()
    }

    /// Where [`Self::resolve`] looks for a hash-named file beyond its
    /// world's own folder, in order: the store, then the `assets/` of every
    /// world loaded or saved this session, the latest first.
    pub(crate) fn mesh_dirs(&self) -> impl Iterator<Item = &Path> {
        self.store.iter().chain(&self.worlds).map(PathBuf::as_path)
    }

    /// Have the next spawn of entity `id` draw `drawn` instead of loading
    /// its file: the file's own mesh and material, already in memory.
    pub(crate) fn draw_now(&mut self, id: wt::EntityId, drawn: super::generated::Drawn) {
        self.drawn.insert(id.0, drawn);
    }

    fn take_drawn(&mut self, id: wt::EntityId) -> Option<super::generated::Drawn> {
        self.drawn.remove(&id.0)
    }

    /// The end of a frame's commands: what no spawn took is dropped, and
    /// the nodes drawn and the sources swapped are what a query sees from
    /// now on.
    fn end_frame(&mut self) {
        self.drawn.clear();
        self.drawn_nodes.clear();
        self.sources.clear();
    }

    /// The mesh file `entity` draws now: a swap's this frame, else
    /// `queried`, what a query shows.
    fn source_now(&self, entity: Entity, queried: Option<&GltfSource>) -> Option<GltfSource> {
        match self.sources.get(&entity) {
            Some(swapped) => swapped.clone(),
            None => queried.cloned(),
        }
    }

    /// Mark a file a load draws or a save copies as used now, when it is in
    /// the store, so the startup sweep keeps it.
    pub(crate) fn used(&self, path: &Path) {
        if !self.store.as_deref().is_some_and(|s| path.starts_with(s)) {
            return;
        }
        super::mesh_file::touch(path);
        // The bytes are the same: a digest read before the touch holds.
        if let Ok(meta) = std::fs::metadata(path)
            && let Ok(mut digests) = self.digests.lock()
            && let Some(d) = digests.get_mut(path)
            && d.stamp.0 == meta.len()
        {
            d.stamp.1 = meta.modified().ok();
        }
    }

    /// Whether a load is queued to fill `target` that may still arrive: one
    /// that failed never will, so it does not stand in the way of a fill.
    pub(crate) fn fills(&self, target: Entity, asset_server: &AssetServer) -> bool {
        self.queue
            .iter()
            .any(|l| l.target == Some(target) && !asset_server.load_state(&l.handle).is_failed())
    }

    /// Loads queued to fill `target`.
    #[cfg(test)]
    pub(crate) fn fill_count(&self, target: Entity) -> usize {
        self.queue
            .iter()
            .filter(|l| l.target == Some(target))
            .count()
    }

    /// The file at `path` was just hashed to `digest` (a fetched file,
    /// checked off the main thread): remembered, so its first spawn does
    /// not read and hash it again.
    pub(crate) fn proved(&self, path: &Path, digest: &str) {
        if let Ok(meta) = std::fs::metadata(path)
            && let Ok(mut digests) = self.digests.lock()
        {
            digests.insert(
                path.to_path_buf(),
                FileDigest {
                    stamp: (meta.len(), meta.modified().ok()),
                    digest: digest.to_string(),
                },
            );
        }
    }

    /// Drop the loads queued to fill `target`: a newer file replaces them.
    fn cancel_fills(&mut self, target: Entity) {
        self.queue.retain(|l| l.target != Some(target));
    }

    /// Whether a queued file is still on its way: one that failed to load
    /// will never arrive, and is not waited for.
    fn loading(&self, asset_server: &AssetServer) -> bool {
        self.queue.iter().any(|l| {
            !asset_server.is_loaded_with_dependencies(&l.handle)
                && !asset_server.load_state(&l.handle).is_failed()
        })
    }

    /// A world loaded or saved this session: its `assets/` is searched for
    /// hash-named files before the worlds before it.
    pub(crate) fn add_world(&mut self, world_dir: &Path) {
        let assets = world_dir.join("assets");
        self.worlds.retain(|w| *w != assets);
        self.worlds.insert(0, assets);
    }

    /// Where a mesh reference is on disk: as [`resolve_mesh_asset_path`]
    /// has it; for a hash-named reference, the first of that, the store
    /// and the worlds' `assets/` whose bytes are what the name promises,
    /// else the first that exists, so the load says what is wrong.
    pub(crate) fn resolve(&self, world_dir: Option<&Path>, reference: &str) -> PathBuf {
        let direct = resolve_mesh_asset_path(world_dir, reference);
        let Some(digest) = super::mesh_file::digest_of(reference) else {
            return direct;
        };
        let found: Vec<PathBuf> = std::iter::once(direct.clone())
            .chain(
                self.store
                    .iter()
                    .chain(&self.worlds)
                    .map(|dir| dir.join(reference)),
            )
            .filter(|p| p.is_file())
            .collect();
        found
            .iter()
            .find(|p| self.file_digest(p).as_deref() == Some(digest))
            .or(found.first())
            .cloned()
            .unwrap_or(direct)
    }

    /// The digest of the file at `path`, read once while its length and
    /// time stay the same, right or wrong.
    fn file_digest(&self, path: &Path) -> Option<String> {
        let meta = std::fs::metadata(path).ok()?;
        let stamp = (meta.len(), meta.modified().ok());
        let mut digests = self.digests.lock().ok()?;
        if let Some(d) = digests.get(path)
            && d.stamp == stamp
        {
            return Some(d.digest.clone());
        }
        let digest = super::extras::file_sha256(path)?;
        digests.insert(
            path.to_path_buf(),
            FileDigest {
                stamp,
                digest: digest.clone(),
            },
        );
        Some(digest)
    }

    /// Whether the file at `path` is not the one `mesh` promises, as its
    /// digest is read once while the file stays the same.
    fn digest_differs(&mut self, path: &Path, mesh: &wt::MeshAssetRef) -> Option<String> {
        mesh.sha256.as_ref()?;
        let digest = self.file_digest(path)?;
        (!mesh.matches_digest(&digest)).then_some(digest)
    }
    /// Fill an entity already in the scene with a glTF scene once the
    /// asset server has it — a world entity whose mesh file changed.
    pub(crate) fn fill(
        &mut self,
        handle: Handle<WorldAsset>,
        name: &str,
        path: &str,
        target: Entity,
    ) {
        self.queue.push(PendingGltfLoad {
            handle,
            name: name.to_string(),
            path: path.to_string(),
            send_response: false,
            segment: false,
            target: Some(target),
        });
    }
}

/// Where the workspace keeps mesh files placed but not yet saved.
pub(crate) fn mesh_store_dir(workspace: &Path) -> PathBuf {
    workspace.join("cache").join("assets")
}

/// How long a mesh file stays in the workspace's store with nothing using
/// it: a placement not saved within it is gone at the next start.
const MESH_STORE_KEEP: std::time::Duration = std::time::Duration::from_secs(30 * 24 * 3600);

/// Point the glTF loads at the workspace's store of mesh files, and sweep
/// it of files nothing has used for 30 days: at startup only, never while
/// Gen runs, and never in a world's own `assets/`.
fn init_mesh_store(workspace: Res<GenWorkspace>, mut pending: ResMut<PendingGltfLoads>) {
    let store = mesh_store_dir(&workspace.path);
    let removed = super::mesh_file::sweep(&store, MESH_STORE_KEEP);
    if removed > 0 {
        tracing::info!(
            "Removed {removed} mesh file(s) unused for 30 days from {}",
            store.display()
        );
    }
    pending.set_store(store);
}

/// Deferred world setup — applied after a world's glTF scene finishes spawning.
///
/// Placeholder resource retained for `handle_clear_scene` compatibility.
/// No longer populated now that the legacy TOML format has been removed.
#[derive(Resource, Default)]
pub(crate) struct PendingWorldSetup {
    active: Option<WorldSetupData>,
}

struct WorldSetupData {
    /// Entity-name → behavior definitions to apply.
    behaviors: Vec<(String, Vec<BehaviorDef>)>,
    /// Audio emitters that reference entities by name.
    emitters: Vec<AudioEmitterCmd>,
    /// How many frames we've been waiting (give up after a limit).
    frames_waited: u32,
}

/// Bevy resource storing guided tour definitions for the current world.
#[derive(Resource, Default)]
pub struct WorldTours {
    pub tours: Vec<TourDef>,
}

/// Bevy resource tracking the currently loaded world name (if any).
#[derive(Resource, Default)]
pub struct CurrentWorld {
    pub name: Option<String>,
    pub path: Option<PathBuf>,
}

/// Bevy resource storing reference images for image-guided world generation (AI3).
#[derive(Resource, Default)]
pub struct ReferenceBoard {
    pub entries: Vec<ReferenceEntry>,
    next_id: u32,
}

impl ReferenceBoard {
    /// Add a reference entry, returning the assigned ID.
    pub fn add(
        &mut self,
        label: String,
        weight: f32,
        description: String,
        image_path: String,
    ) -> String {
        self.next_id += 1;
        let ref_id = format!("ref_{:03}", self.next_id);
        self.entries.push(ReferenceEntry {
            ref_id: ref_id.clone(),
            label,
            weight,
            description,
            image_path,
        });
        ref_id
    }

    /// Remove a reference by ID, returning true if found.
    pub fn remove(&mut self, ref_id: &str) -> bool {
        let len_before = self.entries.len();
        self.entries.retain(|e| e.ref_id != ref_id);
        self.entries.len() < len_before
    }

    /// Clear all references.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

/// Marker component for the interactive fly camera — the world's camera,
/// which the app's interface fits into the page's viewport.
#[derive(Component)]
pub struct FlyCam;

/// Configuration for the fly camera controller.
#[derive(Resource)]
struct FlyCamConfig {
    move_speed: f32,
    look_sensitivity: f32,
}

impl Default for FlyCamConfig {
    fn default() -> Self {
        Self {
            move_speed: 5.0,
            look_sensitivity: 0.003,
        }
    }
}

/// Plugin that sets up the Gen 3D environment.
#[allow(dead_code)]
pub struct GenPlugin {
    pub channels: GenChannels,
}

impl Plugin for GenPlugin {
    fn build(&self, _app: &mut App) {
        // We can't move channels out of &self in build(), so we use a
        // workaround: store channels in a temporary and take them in a
        // startup system. See `setup_channels` below.
    }
}

/// Initialize the Gen world: channels, default scene, systems.
///
/// Call this instead of using Plugin::build since we need to move the channels.
pub fn setup_gen_app(
    app: &mut App,
    channels: GenChannels,
    workspace: PathBuf,
    initial_scene: Option<PathBuf>,
) {
    app.insert_resource(GenChannelRes::new(channels))
        .insert_resource(GenWorkspace { path: workspace })
        .insert_resource(GenInitialScene {
            path: initial_scene,
        })
        .init_resource::<GenInitialWorld>()
        .init_resource::<NameRegistry>()
        .init_resource::<NextEntityId>()
        .init_resource::<DirtyTracker>()
        .init_resource::<UndoStack>()
        .init_resource::<PendingScreenshots>()
        .init_resource::<PendingGltfLoads>()
        .init_resource::<PendingWorldSetup>()
        .init_resource::<crate::worldgen::NavMeshResource>()
        .init_resource::<crate::worldgen::GenerationState>()
        .init_resource::<crate::worldgen::NavMeshOverrides>()
        .init_resource::<WorldTours>()
        .init_resource::<CurrentWorldSkill>()
        .init_resource::<WorldDirty>()
        .init_resource::<CurrentWorld>()
        .init_resource::<FlyCamConfig>()
        .init_resource::<BehaviorState>()
        .init_resource::<avatar::CameraMode>()
        .init_resource::<super::pending_writes::PendingWrites>()
        .init_resource::<super::generation_log::GenerationLog>()
        .init_resource::<super::region_dirty::RegionDirtyFlags>()
        .init_resource::<ReferenceBoard>()
        .init_resource::<super::extras::CreationLibrary>()
        // Worlds that perform a song (Verse's): signal-driven modulation,
        // evaluated as every renderer of the format does.
        .add_plugins(localgpt_world_bevy::modulation::ModulationPlugin)
        // `MeshAssetRef::node_overrides` on imported meshes.
        .add_plugins(localgpt_world_bevy::nodes::NodeOverridesPlugin)
        .add_systems(
            Startup,
            (
                init_mesh_store.before(load_initial_scene),
                setup_default_scene,
                load_initial_scene,
                audio::init_audio_engine,
            ),
        )
        .add_systems(Update, process_gen_commands)
        .add_systems(Update, audio::sync_soundtrack_clock)
        .init_resource::<super::offscreen::OffscreenRenderTarget>()
        .add_systems(Update, super::offscreen::attach_offscreen_target)
        .add_systems(Update, process_pending_screenshots)
        .add_systems(Update, process_pending_gltf_loads)
        .add_systems(Update, process_pending_world_setup)
        .add_systems(Update, audio::spatial_audio_update)
        .add_systems(Update, audio::auto_infer_audio)
        .add_systems(Update, behaviors::behavior_tick.in_set(behaviors::Present))
        .add_systems(Update, super::region_dirty::track_region_dirty)
        // FreeFly systems (run when the camera is detached and no shot owns
        // it). A panel never takes them: the window's interface is a page
        // that keeps the pointer and the keys while it has them.
        .add_systems(
            Update,
            fly_cam_movement.run_if(
                avatar::in_freefly_mode
                    .and_then(super::shots::not_looking_through)
                    // In a seed world the camera may be walking.
                    .and_then(super::seed::flying),
            ),
        )
        .add_systems(
            Update,
            fly_cam_look
                .run_if(avatar::in_freefly_mode.and_then(super::shots::not_looking_through)),
        )
        .add_systems(
            Update,
            fly_cam_scroll_speed
                .run_if(avatar::in_freefly_mode.and_then(super::shots::not_looking_through)),
        )
        // Toggle system (Tab: Player ↔ FreeFly)
        .add_systems(Update, avatar::handle_camera_mode_toggle)
        // P1: Character plugins
        .add_plugins(crate::character::PlayerPlugin)
        .add_plugins(crate::character::NpcPlugin)
        .add_plugins(crate::character::CameraPlugin)
        .add_plugins(crate::character::DialoguePlugin)
        .add_plugins(crate::character::SpawnPointPlugin)
        // P2: Interaction plugin
        .add_plugins(crate::interaction::InteractionPlugin)
        // P3: Terrain & landscape plugins
        .add_plugins(crate::terrain::TerrainPlugin)
        .add_plugins(crate::terrain::SkyPlugin)
        .add_plugins(crate::terrain::FoliagePlugin)
        .add_plugins(crate::terrain::PathPlugin)
        // P4: UI plugins
        .add_plugins(crate::ui::SignPlugin)
        .add_plugins(crate::ui::HudPlugin)
        .add_plugins(crate::ui::LabelPlugin)
        .add_plugins(crate::ui::TooltipPlugin)
        .add_plugins(crate::ui::NotificationPlugin)
        // P5: Physics engine (Avian3d) + optional Tnua character controller
        ;
    #[cfg(feature = "physics")]
    app.add_plugins(avian3d::PhysicsPlugins::default());
    #[cfg(feature = "character-controller")]
    {
        use crate::character::player::PlayerScheme;
        app.add_plugins(bevy_tnua::TnuaControllerPlugin::<PlayerScheme>::new(
            bevy::app::PostUpdate,
        ))
        .add_plugins(bevy_tnua_avian3d::TnuaAvian3dPlugin::new(
            bevy::app::PostUpdate,
        ));
    }
    // P5: Custom physics plugins
    app.add_plugins(crate::physics::PhysicsBodyPlugin)
        .add_plugins(crate::physics::ForceFieldPlugin)
        .add_plugins(crate::physics::GravityPlugin)
        .add_plugins(crate::physics::ColliderPlugin)
        .add_plugins(crate::physics::JointPlugin)
        // Selection, viewport picking and the remote inspector's protocol.
        .add_plugins(crate::inspector::InspectorPlugin);
}

/// Default scene: ground plane, camera, directional light, and the day's
/// ambient light.
fn setup_default_scene(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut registry: ResMut<NameRegistry>,
    mut next_id: ResMut<NextEntityId>,
) {
    // Ground plane — 20×20 gray
    let ground_id = next_id.alloc();
    let ground = commands
        .spawn((
            Mesh3d(meshes.add(Plane3d::new(Vec3::Y, Vec2::new(10.0, 10.0)))),
            MeshMaterial3d(materials.add(StandardMaterial {
                base_color: Color::srgba(0.3, 0.3, 0.3, 1.0),
                metallic: 0.0,
                perceptual_roughness: 0.8,
                ..default()
            })),
            Transform::from_translation(Vec3::ZERO),
            Name::new("ground_plane"),
            GenEntity {
                entity_type: GenEntityType::Primitive,
                world_id: ground_id,
            },
            crate::gen3d::registry::ParametricShape {
                shape: localgpt_world_types::Shape::Plane { x: 20.0, z: 20.0 },
            },
        ))
        .id();
    registry.insert_with_id("ground_plane".into(), ground, ground_id);

    // Camera at (5, 5, 5) looking at origin
    let cam_id = next_id.alloc();
    let camera = commands
        .spawn((
            Camera3d::default(),
            Transform::from_translation(Vec3::new(5.0, 5.0, 5.0)).looking_at(Vec3::ZERO, Vec3::Y),
            Name::new("main_camera"),
            FlyCam,
            SpatialAudioListener,
            GenEntity {
                entity_type: GenEntityType::Camera,
                world_id: cam_id,
            },
        ))
        .id();
    registry.insert_with_id("main_camera".into(), camera, cam_id);

    // Directional light — warm white, shadows
    let light_id = next_id.alloc();
    let light = commands
        .spawn((
            DirectionalLight {
                illuminance: 10000.0,
                shadow_maps_enabled: true,
                color: Color::srgba(1.0, 0.95, 0.9, 1.0),
                ..default()
            },
            Transform::from_translation(Vec3::new(4.0, 8.0, 4.0)).looking_at(Vec3::ZERO, Vec3::Y),
            Name::new("main_light"),
            GenEntity {
                entity_type: GenEntityType::Light,
                world_id: light_id,
            },
        ))
        .id();
    registry.insert_with_id("main_light".into(), light, light_id);

    // Day ambient, sky blue: the scene's own, which a save writes, so a new
    // scene does not wait for the sky tool to be lit.
    commands.insert_resource(GlobalAmbientLight {
        color: Color::srgb(0.53, 0.81, 0.92),
        brightness: 300.0,
        affects_lightmapped_meshes: true,
    });
}

/// Load the initial scene file if provided.
fn load_initial_scene(
    initial_scene: Res<GenInitialScene>,
    asset_server: Res<AssetServer>,
    mut pending: ResMut<PendingGltfLoads>,
) {
    let Some(ref path) = initial_scene.path else {
        return;
    };

    let name = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "scene".to_string());

    let asset_path = path.to_string_lossy().trim_start_matches('/').to_string();
    let handle = asset_server.load::<WorldAsset>(format!("{}#Scene0", asset_path));

    pending.queue.push(PendingGltfLoad {
        handle,
        name,
        path: path.to_string_lossy().into_owned(),
        send_response: false,
        segment: false,
        target: None,
    });
}

/// Poll the command channel each frame and dispatch.
#[derive(SystemParam)]
struct GenCommandParams<'w, 's> {
    meshes: ResMut<'w, Assets<Mesh>>,
    materials: ResMut<'w, Assets<StandardMaterial>>,
    registry: ResMut<'w, NameRegistry>,
    next_entity_id: ResMut<'w, NextEntityId>,
    dirty_tracker: ResMut<'w, DirtyTracker>,
    undo_stack: ResMut<'w, UndoStack>,
    pending_screenshots: ResMut<'w, PendingScreenshots>,
    pending_gltf: ResMut<'w, PendingGltfLoads>,
    audio_engine: ResMut<'w, audio::AudioEngine>,
    behavior_state: ResMut<'w, BehaviorState>,
    asset_server: Res<'w, AssetServer>,
    workspace: Res<'w, GenWorkspace>,
    transforms: Query<'w, 's, &'static Transform>,
    gen_entities: Query<'w, 's, &'static GenEntity>,
    names_query: Query<'w, 's, &'static Name>,
    children_query: Query<'w, 's, &'static Children>,
    parent_query: Query<'w, 's, &'static ChildOf>,
    visibility_query: Query<'w, 's, &'static Visibility>,
    material_handles: Query<'w, 's, &'static MeshMaterial3d<StandardMaterial>>,
    mesh_handles: Query<'w, 's, &'static Mesh3d>,
    labels: Query<'w, 's, (), With<crate::ui::EntityLabel>>,
    behaviors_query: Query<'w, 's, &'static mut EntityBehaviors>,
    parametric_shapes: Query<'w, 's, &'static ParametricShape>,
    directional_lights: Query<'w, 's, &'static DirectionalLight>,
    point_lights: Query<'w, 's, &'static PointLight>,
    spot_lights: Query<'w, 's, &'static SpotLight>,
    audio_emitters: Query<'w, 's, &'static audio::AudioEmitter>,
    gltf_sources: Query<'w, 's, &'static GltfSource>,
    material_textures: Query<'w, 's, &'static MaterialTextures>,
    projections: Query<'w, 's, &'static Projection>,
    clear_color: Option<Res<'w, ClearColor>>,
    ambient_light: Option<Res<'w, GlobalAmbientLight>>,
    pending_world: ResMut<'w, PendingWorldSetup>,
    world_tours: ResMut<'w, WorldTours>,
    current_world: ResMut<'w, CurrentWorld>,
    camera_mode: ResMut<'w, avatar::CameraMode>,
    #[cfg(feature = "character-controller")]
    player_scheme_configs: ResMut<'w, Assets<crate::character::player::PlayerSchemeConfig>>,
    player_camera_query: Query<'w, 's, &'static mut crate::character::PlayerCamera>,
    terrain_q: Query<'w, 's, (&'static crate::terrain::Terrain, &'static Transform)>,
    path_q: Query<'w, 's, &'static crate::terrain::Path>,
    foliage_q: Query<'w, 's, &'static crate::terrain::Foliage>,
    followers: Query<'w, 's, (), With<crate::terrain::TerrainFollower>>,
    npc_behaviors: Query<'w, 's, &'static mut crate::character::npc::NpcBehavior>,
    npcs: Query<'w, 's, &'static crate::character::npc::Npc>,
    dialogues: Query<'w, 's, &'static crate::character::DialogueTree>,
    blockout_generated_q: Query<'w, 's, (Entity, &'static crate::worldgen::BlockoutGenerated)>,
    current_blockout: Option<Res<'w, crate::worldgen::CurrentBlockout>>,
    tier_q: Query<'w, 's, &'static crate::worldgen::PlacementTier>,
    role_q: Query<'w, 's, &'static crate::worldgen::SemanticRole>,
    navmesh_resource: Option<Res<'w, crate::worldgen::NavMeshResource>>,
    navmesh_overrides: ResMut<'w, crate::worldgen::NavMeshOverrides>,
    pending_writes: ResMut<'w, super::pending_writes::PendingWrites>,
    generation_log: ResMut<'w, super::generation_log::GenerationLog>,
    region_dirty_flags: ResMut<'w, super::region_dirty::RegionDirtyFlags>,
    region_member_q: Query<'w, 's, (Entity, &'static super::registry::RegionMember)>,
    reference_board: ResMut<'w, ReferenceBoard>,
    soundtrack: ResMut<'w, localgpt_world_bevy::modulation::Soundtrack>,
    modulated: Query<'w, 's, &'static localgpt_world_bevy::modulation::Modulated>,
    authored: Query<'w, 's, &'static super::extras::Authored>,
    creation_library: ResMut<'w, super::extras::CreationLibrary>,
    save_marks: Query<'w, 's, super::world::SaveMarks>,
    not_drawn: Query<'w, 's, (), super::generated::NotDrawn>,
    /// The fog the sky tool last asked for (absent where the sky plugin is
    /// not added), and the cameras it is drawn on.
    sky: Option<ResMut<'w, crate::terrain::SkyFog>>,
    cameras_3d: Query<'w, 's, Entity, With<Camera3d>>,
}

/// Take the sky's fog off every camera, and put what the sky holds back to
/// the default fog (none, in day's colour, from 50 to 200 metres), so a
/// camera added later draws none and a later fog value alone starts from
/// the default, not from the scene before: a world opened, or a scene
/// cleared, shows no fog it does not hold. The fog is Gen's own and never
/// saved.
fn take_sky_fog_off(params: &mut GenCommandParams, commands: &mut Commands) {
    if let Some(fog) = params.sky.as_mut() {
        // Without a change: the cameras are cleared here.
        *fog.bypass_change_detection() = crate::terrain::SkyFog::default();
    }
    for camera in &params.cameras_3d {
        commands
            .entity(camera)
            .try_remove::<bevy::pbr::DistanceFog>();
    }
}

/// Build a `SnapshotQueries` from `GenCommandParams`. Used in many dispatch arms.
///
/// `behaviors_query` is stored by value as a read-only view (read-only
/// queries are `Copy`) — snapshotting never mutates behaviors, and an owned
/// view avoids borrow-checker conflicts in systems that also filter on
/// `Changed<EntityBehaviors>`.
macro_rules! snap_queries {
    ($params:expr) => {
        SnapshotQueries {
            transforms: &$params.transforms,
            parametric_shapes: &$params.parametric_shapes,
            material_handles: &$params.material_handles,
            materials: &$params.materials,
            visibility_query: &$params.visibility_query,
            directional_lights: &$params.directional_lights,
            point_lights: &$params.point_lights,
            spot_lights: &$params.spot_lights,
            behaviors_query: $params.behaviors_query.as_readonly(),
            audio_emitters: &$params.audio_emitters,
            parent_query: &$params.parent_query,
            gltf_sources: &$params.gltf_sources,
            material_textures: Some(&$params.material_textures),
            authored: Some(&$params.authored),
            npc_behaviors: Some($params.npc_behaviors.as_readonly()),
            registry: &$params.registry,
        }
    };
}

fn process_gen_commands(
    mut channel_res: ResMut<GenChannelRes>,
    mut commands: Commands,
    mut params: GenCommandParams,
    mut initial_world: ResMut<GenInitialWorld>,
    mut held_sky: Local<Option<GenCommand>>,
) {
    // Loads queued inside the app (`--world`, the app's Open…) run through
    // the same handler as the agent's, but no agent awaits them: their
    // responses are logged instead of sent, or the agent's next command
    // would receive them.
    let mut internal = initial_world
        .path
        .take()
        .into_iter()
        .map(|path| {
            tracing::info!("Loading world from {}", path);
            GenCommand::LoadWorld { path, clear: true }
        })
        .collect::<Vec<_>>()
        .into_iter();
    // What edits this frame set, still deferred commands: what a second
    // edit of the same entity starts from.
    let mut pending = PendingEdits::default();

    // A sky call is handled in a frame of its own. Its sun, ambient light
    // and fog are read from the scene and written as deferred commands, so
    // it is never handled after another command of the same frame, whose
    // edits it would not see: it is held, with the commands behind it left
    // in the channel, and handled in the next frame that has no in-app load
    // before it (a load the app queues in that frame goes first, and the
    // sky call waits again, for the world just opened). The commands after
    // a sky call wait in the channel for the next frame, which sees what it
    // wrote. The order of commands and answers is kept. The agent's bridge
    // (`GenBridge::send`) waits for each answer before it sends again, so
    // two of its commands never share a frame: the hold is for an in-app
    // load (`GenInitialWorld`: the app's Open…, a document, `--world`)
    // handled just before an agent's sky call, and for any later sender
    // that does not wait.
    let mut handled = false;
    loop {
        let (cmd, reply) = if let Some(cmd) = internal.next() {
            (cmd, false)
        } else if let Some(cmd) = held_sky.take() {
            (cmd, true)
        } else if let Ok(cmd) = channel_res.channels.cmd_rx.try_recv() {
            (cmd, true)
        } else {
            break;
        };
        let sky_call = matches!(cmd, GenCommand::SetSky(_));
        if sky_call && handled {
            *held_sky = Some(cmd);
            break;
        }
        handled = true;
        // An arm that records its own entry moves the revision; the
        // generic spawn record below is then not taken a second time.
        let revision_before = params.undo_stack.revision();
        let response = match cmd {
            GenCommand::SceneInfo => handle_scene_info(
                params.undo_stack.revision(),
                &params.registry,
                &params.transforms,
                &params.gen_entities,
                &params.material_handles,
                &params.materials,
                &params.parametric_shapes,
                &params.directional_lights,
                &params.point_lights,
                &params.spot_lights,
                &params.behaviors_query,
                &params.audio_engine,
                &params.tier_q,
                &params.role_q,
                &params.gltf_sources,
            ),
            GenCommand::EntityInfo { name } => handle_entity_info(
                &name,
                &params.registry,
                &params.transforms,
                &params.gen_entities,
                &params.names_query,
                &params.children_query,
                &params.parent_query,
                &params.visibility_query,
                &params.material_handles,
                &params.materials,
                &params.behaviors_query,
                &params.parametric_shapes,
                &params.directional_lights,
                &params.point_lights,
                &params.spot_lights,
                &params.gltf_sources,
                &params.audio_engine,
            ),
            GenCommand::Screenshot {
                width,
                height,
                wait_frames,
                highlight_entity,
                highlight_color,
                camera_angle,
                include_annotations,
            } => {
                params.pending_screenshots.queue.push(PendingScreenshot {
                    frames_remaining: wait_frames,
                    load_frames: 0,
                    width,
                    height,
                    path: None,
                    save_to_skill: true,
                    highlight_entity,
                    highlight_color: highlight_color.unwrap_or([1.0, 0.0, 0.0, 1.0]),
                    camera_angle: camera_angle.unwrap_or(ScreenshotCameraAngle::Current),
                    include_annotations,
                });
                // Response will be sent by process_pending_screenshots
                continue;
            }
            GenCommand::SpawnPrimitive(cmd) => handle_spawn_primitive(
                cmd,
                &mut commands,
                &mut params.meshes,
                &mut params.materials,
                &mut params.registry,
                &mut params.next_entity_id,
                &mut pending,
            ),
            GenCommand::ModifyEntity(cmd) => {
                let (resp, record, npc) =
                    modify_entity(&cmd, &mut params, &mut commands, &mut pending);
                if let Some((old_we, new_we)) = record {
                    let id = old_we.id;
                    params.undo_stack.record(
                        wt::EditOp::Batch {
                            ops: vec![wt::EditOp::delete(id), wt::EditOp::spawn(new_we)],
                        },
                        wt::EditOp::Batch {
                            ops: vec![wt::EditOp::delete(id), wt::EditOp::spawn(old_we)],
                        },
                        None,
                    );
                    if let Some((before, after)) = npc {
                        params
                            .undo_stack
                            .record_npcs([(id, before)].into(), [(id, after)].into());
                    }
                    record_placed_kept(&mut params, &pending);
                }
                resp
            }
            GenCommand::DefineCreation(cmd) => {
                handle_define_creation(cmd, &mut params, &mut commands, &mut pending)
            }
            GenCommand::SpawnInstance(cmd) => {
                let place = wt::WorldTransform {
                    position: cmd.position,
                    rotation_degrees: cmd.rotation_degrees,
                    scale: cmd.scale,
                    visible: true,
                };
                match params.creation_library.by_name(&cmd.creation).cloned() {
                    None => {
                        let known: Vec<&str> = params
                            .creation_library
                            .creations
                            .iter()
                            .map(|c| c.name.as_str())
                            .collect();
                        GenResponse::Error {
                            message: format!(
                                "No creation named '{}' (defined: {})",
                                cmd.creation,
                                if known.is_empty() {
                                    "none — make one with gen_define_creation".to_string()
                                } else {
                                    known.join(", ")
                                }
                            ),
                        }
                    }
                    Some(def) => match spawn_instance(
                        &cmd.name,
                        &def,
                        place,
                        cmd.overrides,
                        &mut params,
                        &mut commands,
                        &mut pending,
                    ) {
                        Ok(added) => {
                            let entity_id = added[0].id.0;
                            record_replace(&mut params, Vec::new(), added, Removed::default());
                            GenResponse::Spawned {
                                name: cmd.name,
                                entity_id,
                            }
                        }
                        Err(message) => GenResponse::Error { message },
                    },
                }
            }
            GenCommand::DeleteEntity { name } => match params.registry.get_entity(&name) {
                None => GenResponse::Error {
                    message: format!("Entity '{}' not found", name),
                },
                Some(root) => {
                    let (removed, kept) =
                        delete_subtree(root, &mut params, &mut commands, &pending);
                    record_replace(&mut params, removed, Vec::new(), kept);
                    GenResponse::Deleted { name }
                }
            },
            GenCommand::SpawnBatch {
                entities,
                expected_revision,
            } => 'batch: {
                if let Err(message) = check_batch(
                    params.undo_stack.revision(),
                    expected_revision,
                    validate_spawn_batch(&entities, &params.registry),
                ) {
                    break 'batch GenResponse::Error { message };
                }
                let mut results = Vec::with_capacity(entities.len());
                let mut spawned_entities = Vec::new();
                let mut spawned = Vec::new();

                for cmd in entities {
                    // Snapshot before spawn for undo
                    let resp = handle_spawn_primitive(
                        cmd.clone(),
                        &mut commands,
                        &mut params.meshes,
                        &mut params.materials,
                        &mut params.registry,
                        &mut params.next_entity_id,
                        &mut pending,
                    );

                    match &resp {
                        GenResponse::Spawned { name, entity_id } => {
                            results.push(format!("Created: {} (id: {})", name, entity_id));
                            if let Some(ent) = params.registry.get_entity(name)
                                && let Some(id) = params.registry.get_id(ent)
                            {
                                params.dirty_tracker.mark_dirty(id);
                                spawned_entities
                                    .push(snapshot_now(name, ent, id, &params, &pending));
                                spawned.push((id, ent));
                            }
                        }
                        GenResponse::Error { message } => {
                            results.push(format!("Failed: {} - {}", cmd.name, message));
                        }
                        _ => {
                            results.push(format!("Failed: {} - unexpected response", cmd.name));
                        }
                    }
                }

                // Record the batch: redo spawns them all, undo deletes them.
                if !spawned_entities.is_empty() {
                    let ids: Vec<wt::EntityId> = spawned_entities.iter().map(|we| we.id).collect();
                    params.undo_stack.record(
                        wt::EditOp::Batch {
                            ops: spawned_entities
                                .into_iter()
                                .map(wt::EditOp::spawn)
                                .collect(),
                        },
                        wt::EditOp::Batch {
                            ops: ids.into_iter().rev().map(wt::EditOp::delete).collect(),
                        },
                        None,
                    );
                    // Its redo brings them back following the terrain, as
                    // the spawn made them.
                    let kept = kept_restores(&params, &pending, spawned);
                    params.undo_stack.record_kept(KeptRestores::new(), kept);
                }

                GenResponse::BatchResult {
                    results,
                    revision: params.undo_stack.revision(),
                }
            }
            GenCommand::ModifyBatch {
                entities,
                expected_revision,
            } => 'batch: {
                if let Err(message) = check_batch(
                    params.undo_stack.revision(),
                    expected_revision,
                    validate_modify_batch(&entities, &params.registry, |e| {
                        parent_now(e, &pending, &params.parent_query)
                    }),
                ) {
                    break 'batch GenResponse::Error { message };
                }
                // A mesh file's material edit refused without writing
                // anything refuses the batch, as a missing entity does;
                // only a new file that cannot be written fails its item.
                for cmd in &entities {
                    let Some(e) = params.registry.get_entity(&cmd.name) else {
                        continue;
                    };
                    let Some(id) = params.registry.get_id(e) else {
                        continue;
                    };
                    let record = snapshot_now(&cmd.name, e, id, &params, &pending);
                    if let Err(message) = read_mesh_edit(cmd, &record, &params) {
                        break 'batch GenResponse::Error {
                            message: format!(
                                "{}; nothing in the batch was changed",
                                refusal_reason(&message)
                            ),
                        };
                    }
                }
                let mut results = Vec::with_capacity(entities.len());
                let mut undo_ops = Vec::new();
                let mut redo_ops = Vec::new();
                let (mut undo_npcs, mut redo_npcs) = (NpcRestores::new(), NpcRestores::new());

                for cmd in entities {
                    let (resp, record, npc) =
                        modify_entity(&cmd, &mut params, &mut commands, &mut pending);
                    match &resp {
                        GenResponse::Modified { name } | GenResponse::MeshModified { name, .. } => {
                            match &resp {
                                GenResponse::MeshModified { notes, .. } => results.push(format!(
                                    "Modified: {} ({})",
                                    name,
                                    notes.join("; ")
                                )),
                                _ => results.push(format!("Modified: {}", name)),
                            }
                            if let Some((old_we, new_we)) = record {
                                let id = old_we.id;
                                if let Some((before, after)) = npc {
                                    undo_npcs.insert(id, before);
                                    redo_npcs.insert(id, after);
                                }
                                undo_ops.push(wt::EditOp::delete(id));
                                undo_ops.push(wt::EditOp::spawn(old_we));
                                redo_ops.push(wt::EditOp::delete(id));
                                redo_ops.push(wt::EditOp::spawn(new_we));
                            }
                        }
                        GenResponse::Error { message } => {
                            results.push(format!("Failed: {} - {}", cmd.name, message));
                        }
                        _ => {
                            results.push(format!("Failed: {} - unexpected response", cmd.name));
                        }
                    }
                }

                // Record undo for batch modify
                if !undo_ops.is_empty() {
                    params.undo_stack.record(
                        wt::EditOp::Batch { ops: redo_ops },
                        wt::EditOp::Batch { ops: undo_ops },
                        None,
                    );
                    params.undo_stack.record_npcs(undo_npcs, redo_npcs);
                    record_placed_kept(&mut params, &pending);
                }

                GenResponse::BatchResult {
                    results,
                    revision: params.undo_stack.revision(),
                }
            }
            GenCommand::DeleteBatch {
                names,
                expected_revision,
            } => 'batch: {
                if let Err(message) = check_batch(
                    params.undo_stack.revision(),
                    expected_revision,
                    validate_delete_batch(&names, &params.registry),
                ) {
                    break 'batch GenResponse::Error { message };
                }
                let mut results = Vec::with_capacity(names.len());
                let mut removed = Vec::new();
                let mut kept = Removed::default();
                for name in names {
                    // Already gone with an entity it was under.
                    let Some(root) = params.registry.get_entity(&name) else {
                        results.push(format!("Deleted: {} (with its parent)", name));
                        continue;
                    };
                    let (records, also) =
                        delete_subtree(root, &mut params, &mut commands, &pending);
                    removed.extend(records);
                    kept.extend(also);
                    results.push(format!("Deleted: {}", name));
                }
                record_replace(&mut params, removed, Vec::new(), kept);

                GenResponse::BatchResult {
                    results,
                    revision: params.undo_stack.revision(),
                }
            }
            GenCommand::SetCamera(cmd) => {
                // Capture old camera state for undo
                let old_camera = params.registry.get_entity("main_camera").map(|cam_ent| {
                    let pos = params
                        .transforms
                        .get(cam_ent)
                        .map(|t| t.translation.to_array())
                        .unwrap_or([5.0, 5.0, 5.0]);
                    let fov = params
                        .projections
                        .get(cam_ent)
                        .ok()
                        .and_then(|p| match p {
                            Projection::Perspective(pp) => Some(pp.fov.to_degrees()),
                            _ => None,
                        })
                        .unwrap_or(45.0);
                    // Compute look_at from current forward direction
                    let forward = params
                        .transforms
                        .get(cam_ent)
                        .map(|t| t.forward().as_vec3())
                        .unwrap_or(Vec3::NEG_Z);
                    let look_at = params
                        .transforms
                        .get(cam_ent)
                        .map(|t| (t.translation + forward * 10.0).to_array())
                        .unwrap_or([0.0, 0.0, 0.0]);
                    wt::CameraDef {
                        position: pos,
                        look_at,
                        fov_degrees: fov,
                    }
                });
                let new_camera = wt::CameraDef {
                    position: cmd.position,
                    look_at: cmd.look_at,
                    fov_degrees: cmd.fov_degrees,
                };
                let resp = handle_set_camera(cmd, &mut commands, &params.registry);
                if let GenResponse::CameraSet = &resp
                    && let Some(old_cam) = old_camera
                {
                    params.undo_stack.record(
                        wt::EditOp::SetCamera { camera: new_camera },
                        wt::EditOp::SetCamera { camera: old_cam },
                        None,
                    );
                }
                resp
            }
            GenCommand::SetLight(cmd) => 'light: {
                let holder = params.registry.get_entity(&cmd.name);
                // Only a light is replaced under its name: anything else
                // that holds it (an NPC, a group) would lose what makes it
                // one, and its subtree, to the despawn.
                if let Some(holder) = holder
                    && !is_light_now(holder, &params, &pending)
                {
                    break 'light GenResponse::Error {
                        message: format!(
                            "'{}' is held by an entity that is not a light; \
                             choose another name for the light",
                            cmd.name
                        ),
                    };
                }
                // The old light's named children, as of this frame: taken off
                // it so its despawn does not take them, and put under the
                // new light.
                let children: Vec<Entity> = holder
                    .map(|old| {
                        params
                            .registry
                            .all_names()
                            .map(|(_, child)| child)
                            .filter(|&child| {
                                parent_now(child, &pending, &params.parent_query) == Some(old)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                for &child in &children {
                    commands.entity(child).remove::<ChildOf>();
                }
                let cmd_for_record = cmd.clone();
                // Snapshot the old light before it gets despawned (for undo),
                // as this frame has it: one set earlier in the frame is
                // still a deferred spawn.
                let old_light_snapshot =
                    params.registry.get_entity(&cmd.name).and_then(|old_ent| {
                        params.registry.get_id(old_ent).map(|old_id| {
                            snapshot_now(&cmd.name, old_ent, old_id, &params, &pending)
                        })
                    });
                let resp = handle_set_light(
                    cmd,
                    &mut commands,
                    &mut params.registry,
                    &mut params.next_entity_id,
                    &mut pending,
                );
                // Record undo: if we replaced an old light, use batch to restore it
                if let GenResponse::LightSet { ref name } = resp
                    && let Some(new_ent) = params.registry.get_entity(name)
                    && let Some(new_id) = params.registry.get_id(new_ent)
                {
                    // The record of what was authored (an unset direction
                    // stays unset), so a save doesn't bake the handler's
                    // spawn-time aim into the file.
                    let record = super::extras::set_light_record(&cmd_for_record, new_id);
                    pending.spawns.insert(new_ent, record.clone());
                    pending
                        .records
                        .insert(new_ent, super::extras::Authored::new(record.clone()));
                    commands
                        .entity(new_ent)
                        .insert(super::extras::Authored::new(record));
                    for child in children {
                        commands.entity(child).insert(ChildOf(new_ent));
                        pending.parents.insert(child, Some(new_ent));
                        // A child spawned this frame is its record from
                        // here on, which names its parent by id.
                        if let Some(spawned) = pending.spawns.get_mut(&child) {
                            spawned.parent = Some(new_id);
                        }
                    }
                    let new_we = snapshot_now(name, new_ent, new_id, &params, &pending);
                    params.dirty_tracker.mark_dirty(new_id);
                    if let Some(old_we) = old_light_snapshot {
                        // Replacing an existing light, under its id or a new
                        // one: undo takes the new one away and restores the
                        // old, redo the other way round.
                        let old_id = old_we.id;
                        params.undo_stack.record(
                            wt::EditOp::Batch {
                                ops: vec![wt::EditOp::delete(old_id), wt::EditOp::spawn(new_we)],
                            },
                            wt::EditOp::Batch {
                                ops: vec![wt::EditOp::delete(new_id), wt::EditOp::spawn(old_we)],
                            },
                            None,
                        );
                    } else {
                        // New light: undo is simply delete
                        params.undo_stack.record(
                            wt::EditOp::spawn(new_we),
                            wt::EditOp::delete(new_id),
                            None,
                        );
                    }
                }
                resp
            }
            GenCommand::SetEnvironment(cmd) => {
                // Capture current environment for undo
                let old_env = {
                    let bg = params.clear_color.as_ref().map(|cc| {
                        let c = cc.0.to_srgba();
                        [c.red, c.green, c.blue, c.alpha]
                    });
                    let (ambient_intensity, ambient_color) =
                        params.ambient_light.as_ref().map_or((None, None), |al| {
                            let c = al.color.to_srgba();
                            (Some(al.brightness), Some([c.red, c.green, c.blue, c.alpha]))
                        });
                    wt::EnvironmentDef {
                        background_color: bg,
                        ambient_intensity,
                        ambient_color,
                        fog_density: None,
                        fog_color: None,

                        extra: ::std::collections::BTreeMap::new(),
                    }
                };
                // Build new env from the command (can't read resources after
                // deferred commands since they haven't been applied yet)
                let new_env = wt::EnvironmentDef {
                    background_color: cmd.background_color,
                    ambient_intensity: cmd.ambient_light,
                    ambient_color: cmd.ambient_color,
                    fog_density: None,
                    fog_color: None,

                    extra: ::std::collections::BTreeMap::new(),
                };
                let resp = handle_set_environment(cmd, &mut commands);
                if let GenResponse::EnvironmentSet = &resp {
                    params.undo_stack.record(
                        wt::EditOp::SetEnvironment { env: new_env },
                        wt::EditOp::SetEnvironment { env: old_env },
                        None,
                    );
                }
                resp
            }
            GenCommand::SpawnMesh(cmd) => {
                handle_spawn_mesh(cmd, &mut params, &mut commands, &mut pending)
            }
            GenCommand::ExportScreenshot {
                path,
                width,
                height,
            } => {
                params.pending_screenshots.queue.push(PendingScreenshot {
                    frames_remaining: 3,
                    load_frames: 0,
                    width,
                    height,
                    path: Some(PathBuf::from(path)),
                    save_to_skill: true,
                    highlight_entity: None,
                    highlight_color: [1.0, 0.0, 0.0, 1.0],
                    camera_angle: ScreenshotCameraAngle::Current,
                    include_annotations: false,
                });
                continue;
            }
            GenCommand::ExportGltf { path } => handle_export_gltf(
                path.as_deref(),
                &params.workspace,
                &params.registry,
                &params.transforms,
                &params.gen_entities,
                &params.parent_query,
                &params.children_query,
                &params.labels,
                &params.material_handles,
                &params.materials,
                &params.mesh_handles,
                &params.meshes,
            ),
            GenCommand::LoadGltf { path, segment } => {
                if let Some(resolved) = resolve_gltf_path(&path, &params.workspace.path) {
                    let name = resolved
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "imported_scene".to_string());

                    let asset_path = resolved
                        .to_string_lossy()
                        .trim_start_matches('/')
                        .to_string();
                    let handle = params
                        .asset_server
                        .load::<WorldAsset>(format!("{}#Scene0", asset_path));

                    params.pending_gltf.queue.push(PendingGltfLoad {
                        handle,
                        name,
                        path: resolved.to_string_lossy().into_owned(),
                        send_response: true,
                        segment,
                        target: None,
                    });
                } else {
                    let response = GenResponse::Error {
                        message: format!("Failed to resolve path: {}", path),
                    };
                    let _ = channel_res.channels.resp_tx.send(response);
                }
                // Response for successful loads is sent by process_pending_gltf_loads
                continue;
            }

            // Audio commands
            GenCommand::SetAmbience(cmd) => {
                // Capture previous ambience for undo
                let prev_layers: Vec<wt::AmbienceLayerDef> = params
                    .audio_engine
                    .last_ambience
                    .as_ref()
                    .map(|prev| {
                        prev.layers
                            .iter()
                            .map(|layer| wt::AmbienceLayerDef {
                                name: layer.name.clone(),
                                source: compat::ambient_sound_to_source(&layer.sound),
                                volume: layer.volume,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let resp = audio::handle_set_ambience(cmd.clone(), &mut params.audio_engine);
                // Push undo
                let forward_layers: Vec<wt::AmbienceLayerDef> = cmd
                    .layers
                    .iter()
                    .map(|layer| wt::AmbienceLayerDef {
                        name: layer.name.clone(),
                        source: compat::ambient_sound_to_source(&layer.sound),
                        volume: layer.volume,
                    })
                    .collect();
                params.undo_stack.record(
                    wt::EditOp::SetAmbience {
                        ambience: forward_layers,
                    },
                    wt::EditOp::SetAmbience {
                        ambience: prev_layers,
                    },
                    None,
                );
                resp
            }
            GenCommand::SpawnAudioEmitter(cmd) => {
                let name = cmd.name.clone();
                let cmd_for_record = cmd.clone();
                // What the tool sets, keeping the target's authored `kind`
                // and `rolloff` when it had them (attaching to a loaded
                // entity, say).
                let existing = cmd
                    .entity
                    .as_deref()
                    .and_then(|e| params.registry.get_entity(e))
                    .or_else(|| params.registry.get_entity(&name))
                    .and_then(|e| params.authored.get(e).ok())
                    .and_then(|a| a.entity.audio.clone());
                let audio_def = super::extras::emitter_audio(
                    existing.as_ref(),
                    &compat::emitter_sound_to_source(&cmd_for_record.sound),
                    cmd_for_record.volume,
                    cmd_for_record.radius,
                );
                let resp = audio::handle_spawn_audio_emitter(
                    cmd,
                    &mut params.audio_engine,
                    &mut commands,
                    &mut params.registry,
                    &mut params.next_entity_id,
                    Some(&mut pending),
                );
                // The record: the attached entity's, or the standalone
                // emitter's own (registered by the handler above).
                let target = cmd_for_record
                    .entity
                    .as_deref()
                    .and_then(|e| params.registry.get_entity(e))
                    .or_else(|| params.registry.get_entity(&name));
                if let Some(entity) = target {
                    let audio = audio_def.clone();
                    update_record(&params, &mut pending, &mut commands, entity, move |we| {
                        we.audio = Some(audio);
                        if let Some(position) = cmd_for_record.position
                            && we.transform.position == [0.0, 0.0, 0.0]
                        {
                            we.transform.position = position;
                        }
                    });
                }
                // Push undo: inverse removes the emitter
                params.undo_stack.record(
                    wt::EditOp::SpawnAudioEmitter {
                        name: name.clone(),
                        audio: audio_def.clone(),
                    },
                    wt::EditOp::RemoveAudioEmitter {
                        name,
                        audio: audio_def,
                    },
                    None,
                );
                resp
            }
            GenCommand::ModifyAudioEmitter(cmd) => {
                // Capture previous state for undo
                let prev_audio =
                    params
                        .audio_engine
                        .emitter_meta
                        .get(&cmd.name)
                        .map(|meta| wt::AudioDef {
                            kind: wt::AudioKind::Sfx,
                            source: meta.sound.clone(),
                            volume: meta.base_volume,
                            radius: Some(meta.radius),
                            rolloff: wt::Rolloff::default(),
                        });
                let attached_to = params
                    .audio_engine
                    .emitter_meta
                    .get(&cmd.name)
                    .and_then(|meta| meta.attached_to.clone());
                let resp =
                    audio::handle_modify_audio_emitter(cmd.clone(), &mut params.audio_engine);
                // Get new state for redo
                let new_audio =
                    params
                        .audio_engine
                        .emitter_meta
                        .get(&cmd.name)
                        .map(|meta| wt::AudioDef {
                            kind: wt::AudioKind::Sfx,
                            source: meta.sound.clone(),
                            volume: meta.base_volume,
                            radius: Some(meta.radius),
                            rolloff: wt::Rolloff::default(),
                        });
                // The record keeps its `kind` and `rolloff`; the engine
                // holds what the tool set.
                let entity = attached_to
                    .as_deref()
                    .and_then(|e| params.registry.get_entity(e))
                    .or_else(|| params.registry.get_entity(&cmd.name));
                if let (Some(entity), Some(meta)) =
                    (entity, params.audio_engine.emitter_meta.get(&cmd.name))
                {
                    let existing = params
                        .authored
                        .get(entity)
                        .ok()
                        .and_then(|a| a.entity.audio.clone());
                    let audio = super::extras::emitter_audio(
                        existing.as_ref(),
                        &meta.sound,
                        meta.base_volume,
                        meta.radius,
                    );
                    update_record(&params, &mut pending, &mut commands, entity, move |we| {
                        we.audio = Some(audio);
                    });
                }
                if let (Some(prev), Some(new)) = (prev_audio, new_audio) {
                    params.undo_stack.record(
                        wt::EditOp::SpawnAudioEmitter {
                            name: cmd.name.clone(),
                            audio: new,
                        },
                        wt::EditOp::SpawnAudioEmitter {
                            name: cmd.name.clone(),
                            audio: prev,
                        },
                        None,
                    );
                }
                resp
            }
            GenCommand::RemoveAudioEmitter { name } => {
                // Capture previous state for undo
                let prev_audio =
                    params
                        .audio_engine
                        .emitter_meta
                        .get(&name)
                        .map(|meta| wt::AudioDef {
                            kind: wt::AudioKind::Sfx,
                            source: meta.sound.clone(),
                            volume: meta.base_volume,
                            radius: Some(meta.radius),
                            rolloff: wt::Rolloff::default(),
                        });
                let attached_to = params
                    .audio_engine
                    .emitter_meta
                    .get(&name)
                    .and_then(|meta| meta.attached_to.clone());
                let resp = audio::handle_remove_audio_emitter(&name, &mut params.audio_engine);
                // The record drops its audio with the emitter.
                if prev_audio.is_some() {
                    let entity = attached_to
                        .as_deref()
                        .and_then(|e| params.registry.get_entity(e))
                        .or_else(|| params.registry.get_entity(&name));
                    if let Some(entity) = entity {
                        update_record(&params, &mut pending, &mut commands, entity, |we| {
                            we.audio = None
                        });
                    }
                }
                // Push undo: inverse re-spawns the emitter
                if let Some(prev) = prev_audio {
                    params.undo_stack.record(
                        wt::EditOp::RemoveAudioEmitter {
                            name: name.clone(),
                            audio: prev.clone(),
                        },
                        wt::EditOp::SpawnAudioEmitter { name, audio: prev },
                        None,
                    );
                }
                resp
            }
            GenCommand::AudioInfo => audio::handle_audio_info(&params.audio_engine),

            // Behavior commands
            GenCommand::AddBehavior(cmd) => {
                // Snapshot before adding behavior for undo
                let pre_snapshot = params.registry.get_entity(&cmd.entity).and_then(|e| {
                    let id = params.registry.get_id(e)?;
                    Some(snapshot_now(&cmd.entity, e, id, &params, &pending))
                });
                let entity_name = cmd.entity.clone();
                let authored = params
                    .registry
                    .get_entity(&cmd.entity)
                    .map(|e| transform_now(e, &params, &pending))
                    .unwrap_or_default();
                let resp = behaviors::handle_add_behavior(
                    cmd,
                    &mut params.behavior_state,
                    &mut commands,
                    &params.registry,
                    authored,
                    &mut params.behaviors_query,
                    &mut pending.behavior_inserts,
                );
                if let GenResponse::BehaviorAdded { .. } = &resp
                    && let Some(e) = params.registry.get_entity(&entity_name)
                {
                    let live = frame_behavior_defs(e, &params, &pending);
                    pending.behaviors.insert(e, live.clone());
                    update_record(&params, &mut pending, &mut commands, e, move |we| {
                        we.behaviors = live
                    });
                }
                if let GenResponse::BehaviorAdded { .. } = &resp
                    && let Some(old_we) = pre_snapshot
                    && let Some(e) = params.registry.get_entity(&entity_name)
                    && let Some(id) = params.registry.get_id(e)
                {
                    let new_we = snapshot_now(&entity_name, e, id, &params, &pending);
                    params.undo_stack.record(
                        wt::EditOp::Batch {
                            ops: vec![wt::EditOp::delete(id), wt::EditOp::spawn(new_we)],
                        },
                        wt::EditOp::Batch {
                            ops: vec![wt::EditOp::delete(id), wt::EditOp::spawn(old_we)],
                        },
                        None,
                    );
                    let npcs = npc_restores(&params, &pending, [(id, e)]);
                    params.undo_stack.record_npcs(npcs.clone(), npcs);
                    record_placed_kept(&mut params, &pending);
                }
                resp
            }
            GenCommand::RemoveBehavior {
                entity,
                behavior_id,
            } => {
                // Snapshot before removing behavior for undo
                let pre_snapshot = params.registry.get_entity(&entity).and_then(|e| {
                    let id = params.registry.get_id(e)?;
                    Some(snapshot_now(&entity, e, id, &params, &pending))
                });
                let entity_name = entity.clone();
                let resp = behaviors::handle_remove_behavior(
                    &entity,
                    behavior_id.as_deref(),
                    &params.registry,
                    &mut commands,
                    &mut params.behaviors_query,
                    &mut pending.behavior_inserts,
                );
                if let GenResponse::BehaviorRemoved { count, .. } = &resp
                    && *count > 0
                    && let Some(e) = params.registry.get_entity(&entity_name)
                {
                    // What's left, as the frame has it.
                    let live = frame_behavior_defs(e, &params, &pending);
                    pending.behaviors.insert(e, live.clone());
                    update_record(&params, &mut pending, &mut commands, e, move |we| {
                        we.behaviors = live
                    });
                }
                if let GenResponse::BehaviorRemoved { count, .. } = &resp
                    && *count > 0
                    && let Some(old_we) = pre_snapshot
                    && let Some(e) = params.registry.get_entity(&entity_name)
                    && let Some(id) = params.registry.get_id(e)
                {
                    let new_we = snapshot_now(&entity_name, e, id, &params, &pending);
                    params.undo_stack.record(
                        wt::EditOp::Batch {
                            ops: vec![wt::EditOp::delete(id), wt::EditOp::spawn(new_we)],
                        },
                        wt::EditOp::Batch {
                            ops: vec![wt::EditOp::delete(id), wt::EditOp::spawn(old_we)],
                        },
                        None,
                    );
                    let npcs = npc_restores(&params, &pending, [(id, e)]);
                    params.undo_stack.record_npcs(npcs.clone(), npcs);
                    record_placed_kept(&mut params, &pending);
                }
                resp
            }
            GenCommand::ListBehaviors { entity } => behaviors::handle_list_behaviors(
                entity.as_deref(),
                &params.behavior_state,
                &params.registry,
                &params.behaviors_query,
            ),
            GenCommand::SetBehaviorsPaused { paused } => {
                params.behavior_state.paused = paused;
                GenResponse::BehaviorsPaused { paused }
            }

            // World commands
            GenCommand::SaveWorld(cmd) => {
                let env_data = super::world::EnvironmentSnapshot {
                    background_color: params.clear_color.as_ref().map(|c| {
                        let srgba = c.0.to_srgba();
                        [srgba.red, srgba.green, srgba.blue, srgba.alpha]
                    }),
                    ambient_intensity: params.ambient_light.as_ref().map(|a| a.brightness),
                    ambient_color: params.ambient_light.as_ref().map(|a| {
                        let srgba = a.color.to_srgba();
                        [srgba.red, srgba.green, srgba.blue, srgba.alpha]
                    }),
                };
                let saved = super::world::handle_save_world(
                    cmd,
                    &params.workspace,
                    &params.registry,
                    &params.transforms,
                    &params.gen_entities,
                    &params.parent_query,
                    &params.material_handles,
                    &params.materials,
                    &params.mesh_handles,
                    &params.meshes,
                    &params.audio_engine,
                    &params.behaviors_query,
                    &params.parametric_shapes,
                    &params.gltf_sources,
                    &params.material_textures,
                    &params.visibility_query,
                    &params.directional_lights,
                    &params.point_lights,
                    &params.spot_lights,
                    &params.projections,
                    &env_data,
                    None,
                    &params.world_tours.tours,
                    &params.undo_stack.history,
                    &params.modulated,
                    params.soundtrack.def.as_ref(),
                    &params.authored,
                    &params.creation_library,
                    &params.save_marks,
                    &params.pending_gltf,
                    &super::world::NpcQueries {
                        npcs: &params.npcs,
                        walks: &params.npc_behaviors.as_readonly(),
                        dialogues: &params.dialogues,
                    },
                );
                // Its mesh files are found there from now on.
                if let GenResponse::WorldSaved { path, .. } = &saved {
                    params.pending_gltf.add_world(Path::new(path));
                }
                saved
            }
            GenCommand::ExportWorld { format } => handle_export_world(
                format.as_deref(),
                &params.workspace,
                &params.registry,
                &params.transforms,
                &params.gen_entities,
                &params.parent_query,
                &params.children_query,
                &params.labels,
                &params.material_handles,
                &params.materials,
                &params.mesh_handles,
                &params.meshes,
            ),
            GenCommand::ExportHtml => handle_export_html(&params.workspace, &params.current_world),
            GenCommand::ForkWorld { source, new_name } => {
                match super::world::handle_fork_world(&source, &new_name, &params.workspace) {
                    Ok((path, warnings)) => GenResponse::WorldSaved {
                        path,
                        skill_name: new_name,
                        warnings,
                    },
                    Err(e) => GenResponse::Error { message: e },
                }
            }
            GenCommand::LoadWorld { path, clear } => {
                // Read the world before touching the scene, so a world that
                // fails to load leaves the current one as it was.
                let result = super::world::handle_load_world(
                    &path,
                    &params.workspace,
                    &mut params.behavior_state,
                );

                // Clear the existing scene if requested. The current lights
                // stay only when the incoming world brings none, so a world
                // without lights is not left dark. A world's own lights are
                // part of it: keeping the old ones would skip each light it
                // defines under a name already in use (every `sun`) and leave
                // the rest of the old lighting in place.
                if clear && let Ok(world_load) = &result {
                    let brings_lights = world_load
                        .world_entities
                        .iter()
                        .any(|entity| entity.light.is_some());
                    handle_clear_scene(
                        true,           // keep camera
                        !brings_lights, // keep lights
                        &mut commands,
                        &mut params.registry,
                        &params.gen_entities,
                        &mut params.audio_engine,
                        &mut params.behavior_state,
                        &mut params.pending_world,
                    );
                }

                match result {
                    Ok(world_load) => {
                        // Track the loaded world
                        let world_path = PathBuf::from(&world_load.world_path);
                        let world_name = world_path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "unknown".to_string());
                        params.current_world.name = Some(world_name);
                        params.current_world.path = Some(world_path);

                        // The song this world performs. A cleared scene
                        // takes the new world's (or none); merging a world
                        // in keeps the current one unless it brings its own.
                        if clear || world_load.soundtrack.is_some() {
                            *params.soundtrack = localgpt_world_bevy::modulation::Soundtrack {
                                def: world_load.soundtrack.clone(),
                                ..Default::default()
                            };
                        }
                        // Its mesh files are found there from now on, by
                        // an undo or a session as well as by this load.
                        params
                            .pending_gltf
                            .add_world(Path::new(&world_load.world_path));
                        // Its sound files, like its song, are in its
                        // `assets/` folder.
                        params.audio_engine.set_assets_dir(Some(
                            PathBuf::from(&world_load.world_path).join("assets"),
                        ));
                        // A song that ships with the world plays from its
                        // `assets/` folder; one that doesn't still drives the
                        // modulations from its curves, on the world clock.
                        if let Some(song) = world_load
                            .soundtrack
                            .as_ref()
                            .and_then(|soundtrack| soundtrack.path.as_ref())
                        {
                            let file = PathBuf::from(&world_load.world_path)
                                .join("assets")
                                .join(song);
                            params.audio_engine.play_soundtrack(file);
                        }

                        // The world's reusable creations, for saving and
                        // for placing more instances.
                        params.creation_library.load(&world_load.creations, clear);

                        // Spawn entities directly from WorldManifest data
                        if !world_load.world_entities.is_empty() {
                            let world_dir = PathBuf::from(&world_load.world_path);
                            spawn_world_entities(
                                &world_load.world_entities,
                                &mut commands,
                                &mut params.meshes,
                                &mut params.materials,
                                &mut params.registry,
                                &mut params.next_entity_id,
                                &mut params.behavior_state,
                                &params.asset_server,
                                &mut params.pending_gltf,
                                Some(&world_dir),
                                Some(&mut pending),
                            );
                            make_loaded_npcs(
                                &world_load.world_entities,
                                &mut commands,
                                &params.registry,
                                &mut pending,
                            );
                        }

                        // Ambience doesn't reference entities — apply immediately.
                        if let Some(ambience) = world_load.ambience {
                            audio::handle_set_ambience(ambience, &mut params.audio_engine);
                        }

                        // Audio emitters from RON format (already extracted by world.rs)
                        for emitter_cmd in &world_load.emitters {
                            audio::handle_spawn_audio_emitter(
                                emitter_cmd.clone(),
                                &mut params.audio_engine,
                                &mut commands,
                                &mut params.registry,
                                &mut params.next_entity_id,
                                Some(&mut pending),
                            );
                        }

                        // Environment and camera don't depend on scene entities.
                        // A cleared scene takes the world's ambient, each of
                        // its colour and brightness the file does not give
                        // being Bevy's default (white, 80), as the web
                        // viewer and the Document viewer draw it: never what
                        // the last scene left.
                        let env = world_load.environment.as_ref();
                        if clear && env.is_none_or(|env| env.ambient_light.is_none()) {
                            let mut ambient = GlobalAmbientLight::default();
                            if let Some([r, g, b, a]) = env.and_then(|env| env.ambient_color) {
                                ambient.color = Color::srgba(r, g, b, a);
                            }
                            commands.insert_resource(ambient);
                        }
                        if clear {
                            take_sky_fog_off(&mut params, &mut commands);
                        }
                        if let Some(env) = world_load.environment {
                            handle_set_environment(env, &mut commands);
                        }
                        if let Some(cam) = world_load.camera {
                            handle_set_camera(cam, &mut commands, &params.registry);
                        }

                        // Store tour configuration as resource.
                        params.world_tours.tours = world_load.tours;

                        // Restore edit history from saved world, or clear if not saved
                        if let Some(history) = world_load.edit_history {
                            params.undo_stack.reset(history);
                        } else {
                            // No saved history — start fresh
                            params.undo_stack.reset(wt::EditHistory::default());
                        }

                        GenResponse::WorldLoaded {
                            path: world_load.world_path,
                            entities: world_load.entity_count,
                            behaviors: world_load.behavior_count,
                        }
                    }
                    Err(e) => GenResponse::Error {
                        message: format!("Failed to load world: {}", e),
                    },
                }
            }

            GenCommand::ClearScene {
                keep_camera,
                keep_lights,
            } => {
                // Snapshot all entities before clearing for undo
                let mut pre_snapshots = Vec::new();
                let mut cleared = Vec::new();
                let all_names: Vec<(String, bevy::ecs::entity::Entity)> = params
                    .registry
                    .all_names()
                    .map(|(n, e)| (n.to_string(), e))
                    .collect();
                for (name, ent) in &all_names {
                    if name == "main_camera" && keep_camera {
                        continue;
                    }
                    if let Some(id) = params.registry.get_id(*ent) {
                        // Check if this is a light entity (skip if keep_lights)
                        if keep_lights
                            && (params.directional_lights.get(*ent).is_ok()
                                || params.point_lights.get(*ent).is_ok()
                                || params.spot_lights.get(*ent).is_ok())
                        {
                            continue;
                        }
                        pre_snapshots.push(snapshot_entity(name, *ent, id, &snap_queries!(params)));
                        cleared.push((id, *ent));
                    }
                }
                let cleared_placed = kept_restores(&params, &pending, cleared.iter().copied());
                let cleared_npcs = npc_restores(&params, &pending, cleared);

                let resp = handle_clear_scene(
                    keep_camera,
                    keep_lights,
                    &mut commands,
                    &mut params.registry,
                    &params.gen_entities,
                    &mut params.audio_engine,
                    &mut params.behavior_state,
                    &mut params.pending_world,
                );
                // An empty scene performs nothing, and draws no fog.
                *params.soundtrack = localgpt_world_bevy::modulation::Soundtrack::default();
                take_sky_fog_off(&mut params, &mut commands);

                if let GenResponse::SceneCleared { .. } = &resp
                    && !pre_snapshots.is_empty()
                {
                    // Forward: delete all entities; Inverse: re-spawn them all
                    let forward_ops: Vec<wt::EditOp> = pre_snapshots
                        .iter()
                        .map(|we| wt::EditOp::delete(we.id))
                        .collect();
                    let inverse_ops: Vec<wt::EditOp> =
                        pre_snapshots.into_iter().map(wt::EditOp::spawn).collect();
                    params.undo_stack.record(
                        wt::EditOp::Batch { ops: forward_ops },
                        wt::EditOp::Batch { ops: inverse_ops },
                        None,
                    );
                    params
                        .undo_stack
                        .record_npcs(cleared_npcs, NpcRestores::new());
                    params
                        .undo_stack
                        .record_kept(cleared_placed, KeptRestores::new());
                }

                // Tours are world-level metadata (not individual entities),
                // so they are always reset — a new world will provide its own.
                params.world_tours.tours.clear();

                // Return to free-fly camera mode.
                *params.camera_mode = avatar::CameraMode::FreeFly;

                resp
            }

            GenCommand::Undo => handle_undo(
                &params.parent_query,
                &mut params.undo_stack,
                &mut commands,
                &mut params.meshes,
                &mut params.materials,
                &mut params.registry,
                &mut params.next_entity_id,
                &mut params.behavior_state,
                &params.asset_server,
                &mut params.pending_gltf,
                &mut params.audio_engine,
                &mut pending,
                &params.dialogues,
                &MarkQueries {
                    role: &params.role_q,
                    tier: &params.tier_q,
                    blockout: &params.blockout_generated_q,
                },
            ),
            GenCommand::Redo => handle_redo(
                &params.parent_query,
                &mut params.undo_stack,
                &mut commands,
                &mut params.meshes,
                &mut params.materials,
                &mut params.registry,
                &mut params.next_entity_id,
                &mut params.behavior_state,
                &params.asset_server,
                &mut params.pending_gltf,
                &mut params.audio_engine,
                &mut pending,
                &params.dialogues,
                &MarkQueries {
                    role: &params.role_q,
                    tier: &params.tier_q,
                    blockout: &params.blockout_generated_q,
                },
            ),
            GenCommand::UndoInfo => GenResponse::UndoInfoResult {
                undo_count: params.undo_stack.history.undo_count(),
                redo_count: params.undo_stack.history.redo_count(),
                entity_count: params.registry.len(),
                dirty_count: params.dirty_tracker.dirty_count(),
            },

            // Tier 10: Avatar & Character System (P1)
            GenCommand::SpawnPlayer(p) => {
                let name = "Player".to_string();
                let wid = params.next_entity_id.alloc();
                #[cfg(feature = "character-controller")]
                let entity = crate::character::spawn_player(
                    &mut commands,
                    &mut params.meshes,
                    &mut params.materials,
                    &mut params.player_scheme_configs,
                    &p,
                );
                #[cfg(not(feature = "character-controller"))]
                let entity = crate::character::spawn_player(
                    &mut commands,
                    &mut params.meshes,
                    &mut params.materials,
                    &p,
                );
                register_spawned(
                    &mut params.registry,
                    &mut pending,
                    name.clone(),
                    entity,
                    wid,
                    p.transform(),
                    None,
                );
                // Switch to Player camera mode so player systems activate
                *params.camera_mode = avatar::CameraMode::Player;
                // Attach PlayerCamera to the main_camera so camera_follow_system tracks the player
                if let Some(cam_entity) = params.registry.get_entity("main_camera") {
                    commands
                        .entity(cam_entity)
                        .insert(crate::character::PlayerCamera::default());
                }
                GenResponse::Spawned {
                    name,
                    entity_id: wid.0,
                }
            }
            GenCommand::SetSpawnPoint(p) => {
                // Unnamed, its kind and id name it, as the placing tools'
                // do: nothing finds a spawn point by its name.
                let (wid, name) = match &p.name {
                    Some(name) => (params.next_entity_id.alloc(), name.clone()),
                    None => placed_id("SpawnPoint", &params.registry, &mut params.next_entity_id),
                };
                let entity = crate::character::spawn_spawn_point(&mut commands, &p, &name);
                register_spawned(
                    &mut params.registry,
                    &mut pending,
                    name.clone(),
                    entity,
                    wid,
                    p.transform(),
                    None,
                );
                GenResponse::Spawned {
                    name,
                    entity_id: wid.0,
                }
            }
            GenCommand::SpawnNpc(p) => {
                let name = p.name.clone();
                let wid = params.next_entity_id.alloc();
                let (entity, npc, behavior) = crate::character::spawn_npc(
                    &mut commands,
                    &mut params.meshes,
                    &mut params.materials,
                    &p,
                );
                register_spawned(
                    &mut params.registry,
                    &mut pending,
                    name.clone(),
                    entity,
                    wid,
                    Transform::from_translation(Vec3::from_array(p.position)),
                    None,
                );
                // Where it was placed, as a spawned primitive records it:
                // its walk moves the scene's transform, not this.
                let mut record = wt::WorldEntity::new(wid.0, &name);
                record.transform.position = p.position;
                // An undo or redo of it, or an edit later this frame, reads
                // these: the marker, walk and record are deferred inserts.
                let mut spawned = record.clone();
                spawned.material = Some(wt::MaterialDef {
                    color: crate::character::npc::NPC_COLOR,
                    ..Default::default()
                });
                pending.spawns.insert(entity, spawned);
                pending
                    .records
                    .insert(entity, super::extras::Authored::new(record.clone()));
                pending.npcs.insert(
                    entity,
                    NpcRestore {
                        npc,
                        behavior,
                        dialogue: None,
                    },
                );
                commands
                    .entity(entity)
                    .insert(super::extras::Authored::new(record));
                GenResponse::Spawned {
                    name,
                    entity_id: wid.0,
                }
            }
            GenCommand::SetNpcDialogue(p) => {
                let Some(entity) = params.registry.get_entity(&p.npc_id) else {
                    let _ = channel_res.channels.resp_tx.send(GenResponse::Error {
                        message: format!("Entity '{}' not found", p.npc_id),
                    });
                    continue;
                };
                let npc_name = p.npc_id.clone();
                let tree = crate::character::DialogueTree::from(p);
                pending.dialogues.insert(entity, tree.clone());
                commands.entity(entity).insert(tree);
                let _ = channel_res
                    .channels
                    .resp_tx
                    .send(GenResponse::Modified { name: npc_name });
                continue;
            }
            GenCommand::SetPlayerCameraMode(p) => {
                let camera_pov = p.mode_enum();

                // Apply camera settings to PlayerCamera if present
                for mut cam in params.player_camera_query.iter_mut() {
                    cam.mode = camera_pov;
                    cam.distance = p.distance;
                    cam.pitch = p.pitch;
                    cam.fov = p.fov;
                    cam.fixed_position = p.fixed_position.map(Vec3::from);
                    cam.fixed_look_at = p.fixed_look_at.map(Vec3::from);
                    cam.transition_duration = p.transition_duration;
                    cam.transition_progress = 0.0;
                }

                GenResponse::CameraSet
            }

            // Tier 11: Interaction & Trigger System (P2)
            GenCommand::AddTrigger(p) => {
                let Some(entity) = params.registry.get_entity(&p.entity_id) else {
                    let _ = channel_res.channels.resp_tx.send(GenResponse::Error {
                        message: format!("Entity '{}' not found", p.entity_id),
                    });
                    continue;
                };
                let entity_name = p.entity_id.clone();
                // The trigger goes into the entity's record (so a save
                // writes it) and the runtime runs it from there.
                let mut authored = match params.authored.get(entity) {
                    Ok(a) => a.clone(),
                    Err(_) => {
                        let id = params.registry.get_id(entity).unwrap_or(wt::EntityId(0));
                        super::extras::Authored::new(snapshot_entity(
                            &entity_name,
                            entity,
                            id,
                            &snap_queries!(params),
                        ))
                    }
                };
                authored.add_trigger(crate::interaction::trigger_def(&p));
                let mut ec = commands.entity(entity);
                if let Some(triggers) =
                    localgpt_world_bevy::triggers::Triggers::of(&authored.entity)
                {
                    ec.insert(triggers);
                }
                ec.insert(authored);
                let _ = channel_res
                    .channels
                    .resp_tx
                    .send(GenResponse::Modified { name: entity_name });
                continue;
            }
            GenCommand::AddTeleporter(p) => {
                // A label the caller gives is its name, refused when taken
                // as `gen_spawn_primitive` refuses one; without one, the id
                // names it.
                if let Some(label) = &p.label
                    && params.registry.contains_name(label)
                {
                    let _ = channel_res.channels.resp_tx.send(GenResponse::Error {
                        message: format!("Entity '{label}' already exists"),
                    });
                    continue;
                }
                let (wid, name) = match &p.label {
                    Some(label) => (params.next_entity_id.alloc(), label.clone()),
                    None => placed_id("Teleporter", &params.registry, &mut params.next_entity_id),
                };
                let position = Vec3::from_array(p.position);
                let destination = Vec3::from_array(p.destination);
                let radius = p.size[0].max(p.size[2]) * 0.5;
                let height = p.size[1];
                // Visible portal: cylinder mesh with emissive material
                let mesh = params.meshes.add(Cylinder::new(radius, height));
                let material = params.materials.add(StandardMaterial {
                    base_color: Color::srgba(0.3, 0.1, 0.8, 0.5),
                    emissive: bevy::color::LinearRgba::new(0.5, 0.2, 1.0, 1.0),
                    alpha_mode: AlphaMode::Blend,
                    ..default()
                });
                let transform = Transform::from_translation(position);
                let entity = commands
                    .spawn((
                        Name::new(name.clone()),
                        GenEntity {
                            entity_type: GenEntityType::Primitive,
                            world_id: wid,
                        },
                        Mesh3d(mesh),
                        MeshMaterial3d(material),
                        transform,
                        Visibility::default(),
                        crate::interaction::InteractionEntity,
                        crate::interaction::ProximityTrigger {
                            radius: radius * 2.0,
                            cooldown: 2.0,
                            last_triggered: 0.0,
                        },
                        crate::interaction::TeleportAction {
                            destination,
                            effect: p.effect,
                        },
                    ))
                    .id();
                register_spawned(
                    &mut params.registry,
                    &mut pending,
                    name.clone(),
                    entity,
                    wid,
                    transform,
                    None,
                );
                GenResponse::Spawned {
                    name,
                    entity_id: wid.0,
                }
            }
            GenCommand::AddCollectible(p) => {
                let Some(entity) = params.registry.get_entity(&p.entity_id) else {
                    let _ = channel_res.channels.resp_tx.send(GenResponse::Error {
                        message: format!("Entity '{}' not found", p.entity_id),
                    });
                    continue;
                };
                let entity_name = p.entity_id.clone();
                // Where the frame put it: a spawn or a move earlier in the
                // frame counts, as for `gen_add_behavior`.
                let authored = transform_now(entity, &params, &pending);
                // Add bob + spin idle animation for collectibles
                let bob = behaviors::BehaviorInstance {
                    id: format!("collectible_bob_{}", entity_name),
                    def: BehaviorDef::Bob {
                        axis: [0.0, 1.0, 0.0],
                        amplitude: 0.2,
                        frequency: 0.5,
                        phase: 0.0,
                    },
                    base_position: authored.translation,
                    base_rotation: authored.rotation,
                    base_scale: authored.scale,
                };
                let spin = behaviors::BehaviorInstance {
                    id: format!("collectible_spin_{}", entity_name),
                    def: BehaviorDef::Spin {
                        axis: [0.0, 1.0, 0.0],
                        speed: 45.0,
                        phase: 0.0,
                        pivot: [0.0; 3],
                    },
                    base_position: authored.translation,
                    base_rotation: authored.rotation,
                    base_scale: authored.scale,
                };
                // A later command in the frame finds the deferred insert.
                pending
                    .behavior_inserts
                    .insert(entity, vec![bob.clone(), spin.clone()]);
                commands.entity(entity).insert((
                    crate::interaction::InteractionEntity,
                    crate::interaction::Collectible {
                        value: p.value,
                        category: p.category.clone(),
                        pickup_effect: p.pickup_effect,
                        respawn_time: p.respawn_time,
                        original_position: authored.translation,
                        respawn_timer: None,
                    },
                    EntityBehaviors {
                        behaviors: vec![bob, spin],
                    },
                ));
                let _ = channel_res
                    .channels
                    .resp_tx
                    .send(GenResponse::Modified { name: entity_name });
                continue;
            }
            GenCommand::AddDoor(p) => {
                let Some(entity) = params.registry.get_entity(&p.entity_id) else {
                    let _ = channel_res.channels.resp_tx.send(GenResponse::Error {
                        message: format!("Entity '{}' not found", p.entity_id),
                    });
                    continue;
                };
                let entity_name = p.entity_id.clone();
                let rotation = params
                    .transforms
                    .get(entity)
                    .map(|t| t.rotation)
                    .unwrap_or(Quat::IDENTITY);
                commands.entity(entity).insert((
                    crate::interaction::InteractionEntity,
                    crate::interaction::Door {
                        state: crate::interaction::DoorState::Closed,
                        open_angle: p.open_angle,
                        open_duration: p.open_duration,
                        auto_close: p.auto_close,
                        auto_close_delay: p.auto_close_delay,
                        requires_key: p.requires_key.clone(),
                        original_rotation: rotation,
                    },
                ));
                if p.trigger == crate::interaction::DoorTrigger::Proximity {
                    commands
                        .entity(entity)
                        .insert(crate::interaction::ProximityTrigger {
                            radius: 3.0,
                            cooldown: 0.5,
                            last_triggered: 0.0,
                        });
                } else {
                    commands
                        .entity(entity)
                        .insert(crate::interaction::ClickTrigger {
                            max_distance: 3.0,
                            prompt_text: Some("Open".to_string()),
                        });
                }
                let _ = channel_res
                    .channels
                    .resp_tx
                    .send(GenResponse::Modified { name: entity_name });
                continue;
            }
            GenCommand::LinkEntities(p) => {
                let Some(entity) = params.registry.get_entity(&p.source_id) else {
                    let _ = channel_res.channels.resp_tx.send(GenResponse::Error {
                        message: format!("Entity '{}' not found", p.source_id),
                    });
                    continue;
                };
                let source_name = p.source_id.clone();
                commands
                    .entity(entity)
                    .insert(crate::interaction::EntityLink {
                        source_event: p.source_event.clone(),
                        target_entity: p.target_id.clone(),
                        target_action: p.target_action.clone(),
                        condition: p.condition.clone(),
                    });
                let _ = channel_res
                    .channels
                    .resp_tx
                    .send(GenResponse::Modified { name: source_name });
                continue;
            }

            // Tier 12: Terrain & Landscape (P3)
            GenCommand::AddTerrain(p) => 'terrain: {
                // A side of 0 has no area to draw or to stand on, and its
                // heights would divide by it.
                if !(p.size.x > 0.0 && p.size.y > 0.0 && p.size.is_finite()) {
                    break 'terrain GenResponse::Error {
                        message: format!(
                            "Terrain not placed: its size must be two positive numbers of \
                             metres [x, z], not [{}, {}]",
                            p.size.x, p.size.y
                        ),
                    };
                }
                if !p.height_scale.is_finite() {
                    break 'terrain GenResponse::Error {
                        message: format!(
                            "Terrain not placed: its height_scale must be a finite number of \
                             metres, not {}",
                            p.height_scale
                        ),
                    };
                }
                let mut p = p.with_seed();
                p.resolution = p.resolution.clamp(1, crate::terrain::MAX_RESOLUTION);
                // The noise reads each octave's point as an integer, so the
                // grid's far corner times what the last octave multiplies it
                // by must stay within its range. A flat terrain reads no noise.
                if !matches!(p.noise_type, crate::terrain::NoiseType::Flat)
                    && !crate::terrain::noise_covers_grid(
                        p.resolution,
                        p.noise_frequency,
                        p.noise_octaves,
                    )
                {
                    break 'terrain GenResponse::Error {
                        message: format!(
                            "Terrain not placed: its noise_frequency {} is {} for {} octaves \
                             over {} cells: (resolution / 2) x frequency x (2π/3)^(octaves - 1) \
                             must stay under 2^62",
                            p.noise_frequency,
                            if p.noise_frequency.is_finite() {
                                "too high"
                            } else {
                                "not a finite number"
                            },
                            p.noise_octaves.clamp(1, 32),
                            p.resolution
                        ),
                    };
                }
                // noise-0.9 seeds its octaves from the seed upwards.
                p.seed = p.seed.map(crate::terrain::noise_seed);
                let (wid, name) =
                    placed_id("Terrain", &params.registry, &mut params.next_entity_id);
                let color = match p.material {
                    crate::terrain::TerrainMaterial::Grass => Color::srgb(0.3, 0.6, 0.2),
                    crate::terrain::TerrainMaterial::Sand => Color::srgb(0.76, 0.7, 0.5),
                    crate::terrain::TerrainMaterial::Snow => Color::srgb(0.95, 0.95, 0.97),
                    crate::terrain::TerrainMaterial::Rock => Color::srgb(0.5, 0.5, 0.5),
                    crate::terrain::TerrainMaterial::Custom => Color::srgb(0.6, 0.6, 0.6),
                };
                let terrain = terrain_component(&p);
                let entity = if matches!(p.noise_type, crate::terrain::NoiseType::Flat)
                    && fits_plane(p.size)
                {
                    // Every height is 0: the format's plane. One wider
                    // than a shape may be is a mesh file, as heights are.
                    spawn_flat_terrain(
                        wid,
                        &name,
                        &p,
                        color,
                        &mut params,
                        &mut commands,
                        &mut pending,
                    )
                } else {
                    // A heightfield: a mesh file.
                    let material = StandardMaterial {
                        base_color: color,
                        perceptual_roughness: 0.9,
                        ..default()
                    };
                    let written = match write_generated(
                        crate::terrain::generate_terrain_mesh(&p),
                        super::mesh_file::Layout::Single,
                        &material,
                        &mut params,
                    ) {
                        Ok(w) => w,
                        Err(e) => {
                            break 'terrain GenResponse::Error {
                                message: format!("Terrain not placed: {e}"),
                            };
                        }
                    };
                    spawn_generated(
                        placed_record(wid, &name, p.position),
                        &written,
                        &mut params,
                        &mut commands,
                        &mut pending,
                    )
                };
                insert_runtime(
                    &mut commands,
                    &mut pending,
                    entity,
                    &Placed::Terrain(terrain),
                );
                GenResponse::Spawned {
                    name,
                    entity_id: wid.0,
                }
            }
            GenCommand::AddWater(p) => 'water: {
                let (wid, name) = placed_id("Water", &params.registry, &mut params.next_entity_id);
                // A plane at its height, whose waves are the format's bobs,
                // so every reader and every respawn has them.
                let c = crate::terrain::parse_water_color(&p.color)
                    .unwrap_or(Color::srgb(0.14, 0.54, 0.85))
                    .to_srgba();
                let at = p.position.unwrap_or(Vec3::ZERO);
                // A plane's or a file's, the same: within 0..1, which the
                // tool's answer says when it was not.
                let opacity = p.opacity.clamp(0.0, 1.0);
                let mut record = placed_record(wid, &name, Vec3::new(at.x, p.height, at.z));
                record.behaviors = crate::terrain::wave_bobs(p.wave_speed, p.wave_height);
                if fits_plane(p.size) {
                    record.shape = Some(wt::Shape::Plane {
                        x: p.size.x,
                        z: p.size.y,
                    });
                    record.material = Some(wt::MaterialDef {
                        color: [c.red, c.green, c.blue, opacity],
                        roughness: 0.1,
                        alpha_mode: Some(wt::AlphaModeDef::Blend),
                        ..Default::default()
                    });
                    spawn_placed(record, &mut params, &mut commands, &mut pending);
                } else {
                    // Wider than the format lets a shape be: a mesh file.
                    let material = StandardMaterial {
                        base_color: Color::srgba(c.red, c.green, c.blue, opacity),
                        perceptual_roughness: 0.1,
                        alpha_mode: AlphaMode::Blend,
                        ..default()
                    };
                    let mesh = Plane3d::default().mesh().size(p.size.x, p.size.y).build();
                    let written = match write_generated(
                        mesh,
                        super::mesh_file::Layout::Single,
                        &material,
                        &mut params,
                    ) {
                        Ok(w) => w,
                        Err(e) => {
                            break 'water GenResponse::Error {
                                message: format!("Water not placed: {e}"),
                            };
                        }
                    };
                    spawn_generated(record, &written, &mut params, &mut commands, &mut pending);
                }
                GenResponse::Spawned {
                    name,
                    entity_id: wid.0,
                }
            }
            GenCommand::AddPath(p) => 'path: {
                let (wid, name) = placed_id("Path", &params.registry, &mut params.next_entity_id);
                // A ribbon, local to its first waypoint: a mesh file.
                let origin = crate::terrain::path_origin(&p);
                let material = StandardMaterial {
                    base_color: crate::terrain::get_path_material_color(p.material),
                    perceptual_roughness: 0.85,
                    ..default()
                };
                let written = match write_generated(
                    crate::terrain::generate_path_mesh(&p),
                    super::mesh_file::Layout::Single,
                    &material,
                    &mut params,
                ) {
                    Ok(w) => w,
                    Err(e) => {
                        break 'path GenResponse::Error {
                            message: format!("Path not placed: {e}"),
                        };
                    }
                };
                let entity = spawn_generated(
                    placed_record(wid, &name, origin),
                    &written,
                    &mut params,
                    &mut commands,
                    &mut pending,
                );
                insert_runtime(
                    &mut commands,
                    &mut pending,
                    entity,
                    &Placed::Path(crate::terrain::Path { width: p.width }),
                );
                GenResponse::Spawned {
                    name,
                    entity_id: wid.0,
                }
            }
            GenCommand::AddFoliage(p) => 'foliage: {
                let points = crate::terrain::generate_foliage_points(&p);
                let color = match p.foliage_type {
                    crate::terrain::FoliageType::Tree => Color::srgb(0.2, 0.5, 0.15),
                    crate::terrain::FoliageType::Bush => Color::srgb(0.25, 0.55, 0.2),
                    crate::terrain::FoliageType::Grass => Color::srgb(0.3, 0.65, 0.2),
                    crate::terrain::FoliageType::Flower => Color::srgb(0.8, 0.3, 0.5),
                    crate::terrain::FoliageType::Rock => Color::srgb(0.5, 0.5, 0.5),
                };
                let material = StandardMaterial {
                    base_color: color,
                    ..default()
                };
                let count = points.len();
                let (wid, name) =
                    placed_id("Foliage", &params.registry, &mut params.next_entity_id);
                // One mesh file for the patch: its node draws nothing, and
                // each child node draws the mesh at its point less the centre
                // the patch stands at.
                let at = points.iter().map(|pt| *pt - p.area.center).collect();
                let written = match write_generated(
                    crate::terrain::generate_foliage_mesh(p.foliage_type),
                    super::mesh_file::Layout::Instances(at),
                    &material,
                    &mut params,
                ) {
                    Ok(w) => w,
                    Err(e) => {
                        break 'foliage GenResponse::Error {
                            message: format!("Foliage not placed: {e}"),
                        };
                    }
                };
                let entity = spawn_generated(
                    placed_record(wid, &name, p.area.center),
                    &written,
                    &mut params,
                    &mut commands,
                    &mut pending,
                );
                insert_runtime(
                    &mut commands,
                    &mut pending,
                    entity,
                    &Placed::Foliage(crate::terrain::Foliage {
                        foliage_type: p.foliage_type,
                    }),
                );
                // A history entry like any spawn's; its record names the
                // file, so an undo, a redo and a save keep every instance.
                GenResponse::FoliageSpawned {
                    name,
                    entity_id: wid.0,
                    instances: count,
                }
            }
            GenCommand::SetSky(p) => sun::set_sky(p, &mut params, &mut commands),
            GenCommand::QueryTerrainHeight { points } => {
                // Every named terrain as this frame has it (one placed or
                // brought back this frame too), where it is in the world,
                // the latest (by id) first: each point samples the latest
                // whose area holds it, else the latest.
                let mut terrains: Vec<(u64, crate::terrain::Terrain, Vec3)> = params
                    .registry
                    .all_names()
                    .filter_map(|(_, e)| {
                        let Some(Placed::Terrain(terrain)) = placed_now(&params, &pending, e)
                        else {
                            return None;
                        };
                        let at = world_now(e, &pending, &params.transforms, &params.parent_query)
                            .translation();
                        Some((params.registry.get_id(e)?.0, terrain, at))
                    })
                    .collect();
                terrains.sort_by_key(|(id, ..)| std::cmp::Reverse(*id));
                if !terrains.is_empty() {
                    // Each terrain's noise generator once for every point.
                    let samplers: Vec<crate::terrain::TerrainSampler> =
                        terrains.iter().map(|(_, t, _)| t.sampler()).collect();
                    let mut heights: Vec<[f32; 3]> = Vec::with_capacity(points.len());
                    let mut refused: Vec<String> = Vec::new();
                    for [x, z] in &points {
                        if !x.is_finite() || !z.is_finite() {
                            refused.push(format!(
                                "[{x}, {z}]: not a finite number (a coordinate past an f32's range reads as infinity)"
                            ));
                            continue;
                        }
                        let holds = |(_, t, at): &(u64, crate::terrain::Terrain, Vec3)| {
                            let half = t.size / 2.0;
                            (x - at.x).abs() <= half.x && (z - at.z).abs() <= half.y
                        };
                        let i = terrains.iter().position(holds).unwrap_or(0);
                        let origin = terrains[i].2;
                        match samplers[i].try_height(Vec3::new(*x, 0.0, *z), origin) {
                            Some(y) => heights.push([*x, y, *z]),
                            None => refused.push(match samplers[i].reach() {
                                Some(reach) if (x - origin.x).abs() > reach.x => format!(
                                    "[{x}, {z}]: beyond where the terrain's noise is defined, about {:.0} m from its middle along x",
                                    reach.x
                                ),
                                Some(reach) if (z - origin.z).abs() > reach.y => format!(
                                    "[{x}, {z}]: beyond where the terrain's noise is defined, about {:.0} m from its middle along z",
                                    reach.y
                                ),
                                _ => format!("[{x}, {z}]: its height is not a finite number"),
                            }),
                        }
                    }
                    GenResponse::TerrainHeights { heights, refused }
                } else {
                    GenResponse::Error {
                        message: "No terrain found in scene".to_string(),
                    }
                }
            }

            // Tier 13: In-World Text & UI (P4)
            GenCommand::AddSign(p) => {
                let (wid, name) = placed_id("Sign", &params.registry, &mut params.next_entity_id);
                let text_color = crate::ui::parse_sign_color(&p.color).unwrap_or(Color::WHITE);
                // Scale based on font_size (24 is default → 0.02 scale)
                let scale = p.font_size / 1200.0;
                let mut transform =
                    Transform::from_translation(p.position).with_scale(Vec3::splat(scale));
                // Apply rotation when not billboard
                if !p.billboard && p.rotation != Vec3::ZERO {
                    transform.rotation = Quat::from_euler(
                        EulerRot::YXZ,
                        p.rotation.y.to_radians(),
                        p.rotation.x.to_radians(),
                        p.rotation.z.to_radians(),
                    );
                }
                let mut ec = commands.spawn((
                    Name::new(name.clone()),
                    GenEntity {
                        entity_type: GenEntityType::Primitive,
                        world_id: wid,
                    },
                    Text2d::new(p.text.clone()),
                    TextColor(text_color),
                    TextLayout::justify(bevy::text::Justify::Center),
                    transform,
                    Visibility::default(),
                    crate::ui::Sign {
                        billboard: p.billboard,
                        text: p.text.clone(),
                    },
                ));
                // Word wrap if max_width is set
                if let Some(max_width) = p.max_width {
                    ec.insert(bevy::text::TextBounds::new_horizontal(max_width));
                }
                let entity = ec.id();
                // Background panel behind text
                if let Some(bg_color) = p
                    .background_color
                    .as_deref()
                    .and_then(crate::ui::parse_sign_color)
                {
                    let bg_mesh = params
                        .meshes
                        .add(Plane3d::new(Vec3::Z, Vec2::new(2.0, 0.6)));
                    let bg_mat = params.materials.add(StandardMaterial {
                        base_color: bg_color.with_alpha(0.85),
                        alpha_mode: AlphaMode::Blend,
                        unlit: true,
                        ..default()
                    });
                    commands.spawn((
                        Name::new("SignBackground"),
                        crate::ui::SignBackground,
                        Mesh3d(bg_mesh),
                        MeshMaterial3d(bg_mat),
                        Transform::from_xyz(0.0, 0.0, -0.01),
                        ChildOf(entity),
                    ));
                }
                register_spawned(
                    &mut params.registry,
                    &mut pending,
                    name.clone(),
                    entity,
                    wid,
                    transform,
                    None,
                );
                GenResponse::Spawned {
                    name,
                    entity_id: wid.0,
                }
            }
            GenCommand::AddHud(p) => {
                // Unnamed, the type and the id name it: nothing finds a HUD
                // element by its name.
                let (wid, name) = match &p.id {
                    Some(id) => (params.next_entity_id.alloc(), id.clone()),
                    None => placed_id(
                        &format!("HUD_{:?}", p.element_type),
                        &params.registry,
                        &mut params.next_entity_id,
                    ),
                };
                let text_color = crate::ui::parse_sign_color(&p.color).unwrap_or(Color::WHITE);
                let display_text = if let Some(ref label) = p.label {
                    format!("{}: {}", label, p.initial_value)
                } else {
                    p.initial_value.clone()
                };
                let entity = commands
                    .spawn((
                        Name::new(name.clone()),
                        GenEntity {
                            entity_type: GenEntityType::Primitive,
                            world_id: wid,
                        },
                        crate::ui::HudElement {
                            element_type: p.element_type,
                            position: p.position,
                            id: p.id.clone(),
                            value: p.initial_value.clone(),
                            label: p.label.clone(),
                        },
                        crate::ui::hud_position_node(p.position),
                        BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.5)),
                        Text::new(display_text),
                        TextColor(text_color),
                        TextFont {
                            font_size: FontSize::Px(p.font_size),
                            ..default()
                        },
                    ))
                    .id();
                params.registry.insert_with_id(name.clone(), entity, wid);
                GenResponse::Spawned {
                    name,
                    entity_id: wid.0,
                }
            }
            GenCommand::AddLabel(p) => {
                let Some(target) = params.registry.get_entity(&p.entity_id) else {
                    let _ = channel_res.channels.resp_tx.send(GenResponse::Error {
                        message: format!("Entity '{}' not found", p.entity_id),
                    });
                    continue;
                };
                let entity_name = p.entity_id.clone();
                let text_color = crate::ui::parse_sign_color(&p.color).unwrap_or(Color::WHITE);
                // Spawn label as child of target entity
                let label_entity = commands
                    .spawn((
                        Name::new(format!("Label_{}", entity_name)),
                        crate::ui::EntityLabel {
                            text: p.text.clone(),
                            offset_y: p.offset_y,
                            visible_distance: p.visible_distance,
                            current_alpha: 1.0,
                            parent_entity: target,
                        },
                        Text2d::new(p.text.clone()),
                        TextColor(text_color),
                        TextLayout::justify(bevy::text::Justify::Center),
                        Transform::from_xyz(0.0, p.offset_y, 0.0)
                            .with_scale(Vec3::splat(p.font_size / 1600.0)),
                        Visibility::default(),
                        ChildOf(target),
                    ))
                    .id();
                // Background quad behind label text
                if let Some(bg_color) = crate::ui::parse_sign_color(&p.background_color) {
                    let bg_mesh = params
                        .meshes
                        .add(Plane3d::new(Vec3::Z, Vec2::new(1.5, 0.3)));
                    let bg_mat = params.materials.add(StandardMaterial {
                        base_color: bg_color,
                        alpha_mode: AlphaMode::Blend,
                        unlit: true,
                        ..default()
                    });
                    commands.spawn((
                        Name::new("LabelBackground"),
                        crate::ui::LabelBackground,
                        Mesh3d(bg_mesh),
                        MeshMaterial3d(bg_mat),
                        Transform::from_xyz(0.0, 0.0, -0.01),
                        ChildOf(label_entity),
                    ));
                }
                let _ = channel_res
                    .channels
                    .resp_tx
                    .send(GenResponse::Modified { name: entity_name });
                continue;
            }
            GenCommand::AddTooltip(p) => {
                let Some(target) = params.registry.get_entity(&p.entity_id) else {
                    let _ = channel_res.channels.resp_tx.send(GenResponse::Error {
                        message: format!("Entity '{}' not found", p.entity_id),
                    });
                    continue;
                };
                let entity_name = p.entity_id.clone();
                let duration_secs = p.duration.unwrap_or(3.0);
                commands.entity(target).insert(crate::ui::Tooltip {
                    entity: target,
                    text: p.text.clone(),
                    trigger: p.trigger,
                    range: p.range,
                    style: p.style,
                    visible: false,
                    fade_alpha: 0.0,
                    display_timer: Timer::from_seconds(duration_secs, TimerMode::Once),
                    cooldown_timer: Timer::from_seconds(1.0, TimerMode::Once),
                });
                let _ = channel_res
                    .channels
                    .resp_tx
                    .send(GenResponse::Modified { name: entity_name });
                continue;
            }
            GenCommand::AddNotification(p) => {
                let text = p.text.clone();
                crate::ui::spawn_notification(&mut commands, &p);
                let _ = channel_res
                    .channels
                    .resp_tx
                    .send(GenResponse::Modified { name: text });
                continue;
            }

            // Tier 14: Physics Integration (P5)
            // Physics requires avian3d which is behind the "physics" feature gate.
            // These commands store configuration but actual physics simulation
            // requires `cargo build --features physics`.
            GenCommand::SetPhysics(p) => {
                let Some(entity) = params.registry.get_entity(&p.entity_id) else {
                    let _ = channel_res.channels.resp_tx.send(GenResponse::Error {
                        message: format!("Entity '{}' not found", p.entity_id),
                    });
                    continue;
                };
                let entity_name = p.entity_id.clone();
                let mass = p.mass.unwrap_or(1.0);
                commands.entity(entity).insert(crate::physics::PhysicsBody {
                    body_type: p.body_type,
                    mass,
                    restitution: p.restitution,
                    friction: p.friction,
                    gravity_scale: p.gravity_scale,
                    linear_damping: p.linear_damping,
                    angular_damping: p.angular_damping,
                });
                if p.lock_rotation {
                    commands
                        .entity(entity)
                        .insert(crate::physics::RotationLocked);
                }
                let _ = channel_res
                    .channels
                    .resp_tx
                    .send(GenResponse::Modified { name: entity_name });
                continue;
            }
            GenCommand::AddCollider(p) => {
                let Some(entity) = params.registry.get_entity(&p.entity_id) else {
                    let _ = channel_res.channels.resp_tx.send(GenResponse::Error {
                        message: format!("Entity '{}' not found", p.entity_id),
                    });
                    continue;
                };
                let entity_name = p.entity_id.clone();
                commands
                    .entity(entity)
                    .insert(crate::physics::ColliderConfig {
                        shape: p.shape,
                        size: p.size.map(|s| Vec3::new(s.x, s.y, s.z)),
                        offset: p.offset,
                        is_trigger: p.is_trigger,
                        visible_in_debug: p.visible_in_debug,
                    });
                if p.is_trigger {
                    commands
                        .entity(entity)
                        .insert(crate::physics::SensorCollider);
                }
                let _ = channel_res
                    .channels
                    .resp_tx
                    .send(GenResponse::Modified { name: entity_name });
                continue;
            }
            GenCommand::AddJoint(p) => {
                let Some(entity_a) = params.registry.get_entity(&p.entity_a) else {
                    let _ = channel_res.channels.resp_tx.send(GenResponse::Error {
                        message: format!("Entity '{}' not found", p.entity_a),
                    });
                    continue;
                };
                let Some(entity_b) = params.registry.get_entity(&p.entity_b) else {
                    let _ = channel_res.channels.resp_tx.send(GenResponse::Error {
                        message: format!("Entity '{}' not found", p.entity_b),
                    });
                    continue;
                };
                // Its two ends and its id name it, so two joints between
                // one pair have names of their own.
                let (wid, name) = placed_id(
                    &format!("Joint_{}_{}", p.entity_a, p.entity_b),
                    &params.registry,
                    &mut params.next_entity_id,
                );
                let entity = commands
                    .spawn((
                        Name::new(name.clone()),
                        GenEntity {
                            entity_type: GenEntityType::Primitive,
                            world_id: wid,
                        },
                        crate::physics::JointConfig {
                            joint_type: p.joint_type,
                            entity_a,
                            entity_b,
                            anchor_a: p.anchor_a,
                            anchor_b: p.anchor_b,
                            axis: p.axis,
                            limits: p.limits,
                            stiffness: p.stiffness,
                            damping: p.damping,
                        },
                    ))
                    .id();
                params.registry.insert_with_id(name.clone(), entity, wid);
                GenResponse::Spawned {
                    name,
                    entity_id: wid.0,
                }
            }
            GenCommand::AddForce(p) => {
                let (wid, name) =
                    placed_id("ForceField", &params.registry, &mut params.next_entity_id);
                let transform = Transform::from_translation(p.position);
                let entity = commands
                    .spawn((
                        Name::new(name.clone()),
                        GenEntity {
                            entity_type: GenEntityType::Primitive,
                            world_id: wid,
                        },
                        transform,
                        Visibility::default(),
                        crate::physics::ForceField {
                            force_type: p.force_type,
                            strength: p.strength,
                            radius: p.radius,
                            direction: p.direction.unwrap_or(Vec3::Y),
                            falloff: p.falloff,
                            affects_player: p.affects_player,
                            continuous: p.continuous,
                        },
                    ))
                    .id();
                register_spawned(
                    &mut params.registry,
                    &mut pending,
                    name.clone(),
                    entity,
                    wid,
                    transform,
                    None,
                );
                GenResponse::Spawned {
                    name,
                    entity_id: wid.0,
                }
            }
            GenCommand::SetGravity(p) => {
                if let Some(zone_pos) = p.zone_position {
                    // Spawn a gravity zone entity
                    let radius = p.zone_radius.unwrap_or(10.0);
                    let (wid, name) =
                        placed_id("GravityZone", &params.registry, &mut params.next_entity_id);
                    let transform = Transform::from_translation(zone_pos);
                    let entity = commands
                        .spawn((
                            Name::new(name.clone()),
                            GenEntity {
                                entity_type: GenEntityType::Primitive,
                                world_id: wid,
                            },
                            transform,
                            Visibility::default(),
                            crate::physics::GravityZone {
                                center: zone_pos,
                                radius,
                                gravity: p.direction * p.strength,
                                transition_duration: p.transition_duration,
                            },
                        ))
                        .id();
                    register_spawned(
                        &mut params.registry,
                        &mut pending,
                        name.clone(),
                        entity,
                        wid,
                        transform,
                        None,
                    );
                    GenResponse::Spawned {
                        name,
                        entity_id: wid.0,
                    }
                } else if let Some(ref entity_id) = p.entity_id {
                    // Per-entity gravity override
                    let Some(entity) = params.registry.get_entity(entity_id) else {
                        let _ = channel_res.channels.resp_tx.send(GenResponse::Error {
                            message: format!("Entity '{}' not found", entity_id),
                        });
                        continue;
                    };
                    let entity_name = entity_id.clone();
                    commands
                        .entity(entity)
                        .insert(crate::physics::GravityOverride {
                            direction: p.direction,
                            strength_scale: p.strength / crate::physics::GRAVITY_EARTH,
                        });
                    let _ = channel_res
                        .channels
                        .resp_tx
                        .send(GenResponse::Modified { name: entity_name });
                    continue;
                } else {
                    // Update global gravity resource
                    commands.insert_resource(crate::physics::GlobalGravity {
                        gravity: p.direction * p.strength,
                        target_gravity: p.direction * p.strength,
                        transition_progress: 1.0,
                        transition_duration: p.transition_duration,
                    });
                    GenResponse::EnvironmentSet
                }
            }

            // Tier 15: WorldGen Pipeline (WG1)
            GenCommand::PlanLayout { prompt, size, seed } => {
                let spec = crate::worldgen::BlockoutSpec::from_prompt(&prompt, size, seed);
                match spec.validate() {
                    Ok(()) => match serde_json::to_string_pretty(&spec) {
                        Ok(json) => {
                            commands.insert_resource(crate::worldgen::CurrentBlockout { spec });
                            GenResponse::BlockoutPlan { spec_json: json }
                        }
                        Err(e) => GenResponse::Error {
                            message: format!("Failed to serialize BlockoutSpec: {}", e),
                        },
                    },
                    Err(e) => GenResponse::Error { message: e },
                }
            }

            GenCommand::ApplyBlockout {
                spec,
                show_debug_volumes,
                generate_terrain,
                generate_paths,
            } => 'blockout: {
                let mut entities_spawned = 0usize;
                let mut notes = Vec::new();

                // Refuse a terrain its noise cannot draw before placing
                // anything, as gen_add_terrain does. Its size does not
                // change these checks: the grid is always the same cells.
                if generate_terrain
                    && !matches!(
                        spec.terrain.terrain_type,
                        crate::worldgen::blockout::TerrainType::Flat
                    )
                {
                    let tp = spec
                        .terrain
                        .to_terrain_params(bevy::math::Vec2::splat(50.0));
                    if !tp.height_scale.is_finite() {
                        break 'blockout GenResponse::Error {
                            message: format!(
                                "Blockout not applied: its terrain's verticality {} makes a \
                                 height scale that is not a finite number of metres",
                                spec.terrain.verticality
                            ),
                        };
                    }
                    if !crate::terrain::noise_covers_grid(
                        tp.resolution,
                        tp.noise_frequency,
                        tp.noise_octaves,
                    ) {
                        break 'blockout GenResponse::Error {
                            message: format!(
                                "Blockout not applied: its terrain's roughness {} makes a noise \
                                 frequency of {}, {} for its {} octaves over {} cells: \
                                 (resolution / 2) x frequency x (2π/3)^(octaves - 1) must stay \
                                 under 2^62",
                                spec.terrain.roughness,
                                tp.noise_frequency,
                                if tp.noise_frequency.is_finite() {
                                    "too high"
                                } else {
                                    "not a finite number"
                                },
                                tp.noise_octaves,
                                tp.resolution
                            ),
                        };
                    }
                }

                // Store the blockout as a resource
                commands.insert_resource(crate::worldgen::CurrentBlockout { spec: spec.clone() });

                // 1. Generate terrain
                if generate_terrain {
                    let world_size = if !spec.regions.is_empty() {
                        // Use the bounding box of all regions
                        let max_x = spec
                            .regions
                            .iter()
                            .map(|r| r.bounds.center[0].abs() + r.bounds.size[0] / 2.0)
                            .fold(0.0f32, f32::max);
                        let max_z = spec
                            .regions
                            .iter()
                            .map(|r| r.bounds.center[1].abs() + r.bounds.size[1] / 2.0)
                            .fold(0.0f32, f32::max);
                        bevy::math::Vec2::new(max_x * 2.2, max_z * 2.2)
                            .max(bevy::math::Vec2::splat(20.0))
                    } else {
                        bevy::math::Vec2::splat(50.0)
                    };

                    let terrain_params = spec.terrain.to_terrain_params(world_size);

                    // Map biome to terrain material
                    let material = match spec.palette.primary_biome {
                        crate::worldgen::Biome::Desert | crate::worldgen::Biome::Savanna => {
                            crate::terrain::TerrainMaterial::Sand
                        }
                        crate::worldgen::Biome::Arctic | crate::worldgen::Biome::Tundra => {
                            crate::terrain::TerrainMaterial::Snow
                        }
                        crate::worldgen::Biome::Volcanic => crate::terrain::TerrainMaterial::Rock,
                        _ => crate::terrain::TerrainMaterial::Grass,
                    };

                    let mut tp = terrain_params.with_seed();
                    tp.material = material;
                    // noise-0.9 seeds its octaves from the seed upwards.
                    if let Some(seed) = tp.seed.filter(|s| *s > crate::terrain::MAX_SEED)
                        && spec.terrain.noise_seed.is_some()
                    {
                        notes.push(format!(
                            "its terrain's noise_seed is {}: a seed is clamped to {} at most, \
                             the highest the noise builds all its octaves from ({seed} was \
                             asked for)",
                            crate::terrain::MAX_SEED,
                            crate::terrain::MAX_SEED
                        ));
                    }
                    tp.seed = tp.seed.map(crate::terrain::noise_seed);

                    let color = match tp.material {
                        crate::terrain::TerrainMaterial::Grass => Color::srgb(0.3, 0.6, 0.2),
                        crate::terrain::TerrainMaterial::Sand => Color::srgb(0.76, 0.7, 0.5),
                        crate::terrain::TerrainMaterial::Snow => Color::srgb(0.9, 0.92, 0.95),
                        crate::terrain::TerrainMaterial::Rock => Color::srgb(0.5, 0.48, 0.45),
                        crate::terrain::TerrainMaterial::Custom => Color::srgb(0.5, 0.5, 0.5),
                    };
                    let (wid, name) = placed_id(
                        "blockout_terrain",
                        &params.registry,
                        &mut params.next_entity_id,
                    );
                    let terrain = Placed::Terrain(terrain_component(&tp));
                    let markers = (
                        crate::worldgen::BlockoutGenerated {
                            region_id: "_terrain".to_string(),
                            pass: "terrain".to_string(),
                        },
                        crate::worldgen::SemanticRole::Ground,
                    );
                    if matches!(tp.noise_type, crate::terrain::NoiseType::Flat)
                        && fits_plane(tp.size)
                    {
                        let entity = spawn_flat_terrain(
                            wid,
                            &name,
                            &tp,
                            color,
                            &mut params,
                            &mut commands,
                            &mut pending,
                        );
                        commands.entity(entity).insert(markers);
                        insert_runtime(&mut commands, &mut pending, entity, &terrain);
                        entities_spawned += 1;
                    } else {
                        let material = StandardMaterial {
                            base_color: color,
                            perceptual_roughness: 0.9,
                            ..default()
                        };
                        if matches!(tp.noise_type, crate::terrain::NoiseType::Flat) {
                            notes.push(too_wide_note(&name, &[tp.size.x, tp.size.y]));
                        }
                        match write_generated(
                            crate::terrain::generate_terrain_mesh(&tp),
                            super::mesh_file::Layout::Single,
                            &material,
                            &mut params,
                        ) {
                            Ok(written) => {
                                let entity = spawn_generated(
                                    placed_record(wid, &name, tp.position),
                                    &written,
                                    &mut params,
                                    &mut commands,
                                    &mut pending,
                                );
                                commands.entity(entity).insert(markers);
                                insert_runtime(&mut commands, &mut pending, entity, &terrain);
                                entities_spawned += 1;
                            }
                            Err(e) => {
                                break 'blockout GenResponse::Error {
                                    message: format!("Blockout not applied: its terrain: {e}"),
                                };
                            }
                        }
                    }
                }

                // 2. Spawn region debug volumes
                let region_count = spec.regions.len();
                if show_debug_volumes {
                    let region_colors = [
                        Color::srgba(0.2, 0.6, 1.0, 0.15),
                        Color::srgba(0.2, 1.0, 0.4, 0.15),
                        Color::srgba(1.0, 0.6, 0.2, 0.15),
                        Color::srgba(0.8, 0.2, 1.0, 0.15),
                        Color::srgba(1.0, 1.0, 0.2, 0.15),
                        Color::srgba(0.2, 1.0, 1.0, 0.15),
                    ];

                    for (i, region) in spec.regions.iter().enumerate() {
                        let color = region_colors[i % region_colors.len()];
                        let cx = region.bounds.center[0];
                        let cz = region.bounds.center[1];
                        let sx = region.bounds.size[0];
                        let sz = region.bounds.size[1];
                        let height = 10.0;

                        let (wid, name) = placed_id(
                            &format!("blockout_region_{}", region.id),
                            &params.registry,
                            &mut params.next_entity_id,
                        );
                        let entity = match place_blockout_box(
                            wid,
                            &name,
                            Vec3::new(cx, height / 2.0, cz),
                            [sx, height, sz],
                            color,
                            &mut params,
                            &mut commands,
                            &mut pending,
                            &mut notes,
                        ) {
                            Ok(entity) => entity,
                            Err(e) => {
                                break 'blockout GenResponse::Error {
                                    message: format!(
                                        "Blockout stopped at region '{}': {e}; \
                                         {entities_spawned} entities were placed before it",
                                        region.id
                                    ),
                                };
                            }
                        };
                        commands.entity(entity).insert((
                            crate::worldgen::BlockoutVolume {
                                region_id: region.id.clone(),
                                role: "region".to_string(),
                                hint: String::new(),
                            },
                            crate::worldgen::BlockoutGenerated {
                                region_id: region.id.clone(),
                                pass: "volume".to_string(),
                            },
                        ));
                        entities_spawned += 1;

                        // Spawn hero slot markers (gold translucent boxes)
                        for slot in &region.hero_slots {
                            let (slot_wid, slot_name) = placed_id(
                                &format!("blockout_hero_{}", region.id),
                                &params.registry,
                                &mut params.next_entity_id,
                            );
                            let slot_entity = match place_blockout_box(
                                slot_wid,
                                &slot_name,
                                Vec3::new(
                                    slot.position[0],
                                    slot.position[1] + slot.size[1] / 2.0,
                                    slot.position[2],
                                ),
                                slot.size,
                                Color::srgba(1.0, 0.85, 0.3, 0.25),
                                &mut params,
                                &mut commands,
                                &mut pending,
                                &mut notes,
                            ) {
                                Ok(entity) => entity,
                                Err(e) => {
                                    break 'blockout GenResponse::Error {
                                        message: format!(
                                            "Blockout stopped at a hero slot of region \
                                             '{}': {e}; {entities_spawned} entities were \
                                             placed before it",
                                            region.id
                                        ),
                                    };
                                }
                            };
                            commands.entity(slot_entity).insert((
                                crate::worldgen::BlockoutVolume {
                                    region_id: region.id.clone(),
                                    role: slot.role.clone(),
                                    hint: slot.hint.clone(),
                                },
                                crate::worldgen::BlockoutGenerated {
                                    region_id: region.id.clone(),
                                    pass: "hero".to_string(),
                                },
                            ));
                            entities_spawned += 1;
                        }
                    }
                }

                // 3. Generate connecting paths
                let mut path_count = 0usize;
                if generate_paths {
                    for path_conn in &spec.paths {
                        // Find region centers
                        let from_center = spec
                            .regions
                            .iter()
                            .find(|r| r.id == path_conn.from)
                            .map(|r| r.bounds.center);
                        let to_center = spec
                            .regions
                            .iter()
                            .find(|r| r.id == path_conn.to)
                            .map(|r| r.bounds.center);

                        if let (Some(from), Some(to)) = (from_center, to_center) {
                            let path_material = match path_conn.style {
                                crate::worldgen::PathStyle::Stone
                                | crate::worldgen::PathStyle::Cobblestone => {
                                    crate::terrain::PathMaterial::Stone
                                }
                                _ => crate::terrain::PathMaterial::Dirt,
                            };

                            let path_params = crate::terrain::PathParams {
                                points: vec![
                                    bevy::math::Vec3::new(from[0], 0.0, from[1]),
                                    bevy::math::Vec3::new(
                                        (from[0] + to[0]) / 2.0,
                                        0.0,
                                        (from[1] + to[1]) / 2.0,
                                    ),
                                    bevy::math::Vec3::new(to[0], 0.0, to[1]),
                                ],
                                width: path_conn.width,
                                material: path_material,
                                ..Default::default()
                            };

                            let origin = crate::terrain::path_origin(&path_params);
                            let color = match path_params.material {
                                crate::terrain::PathMaterial::Dirt => Color::srgb(0.55, 0.42, 0.28),
                                crate::terrain::PathMaterial::Stone
                                | crate::terrain::PathMaterial::Cobblestone => {
                                    Color::srgb(0.6, 0.58, 0.55)
                                }
                                crate::terrain::PathMaterial::Wood => Color::srgb(0.55, 0.35, 0.2),
                                crate::terrain::PathMaterial::Custom => Color::srgb(0.5, 0.5, 0.5),
                            };
                            let material = StandardMaterial {
                                base_color: color,
                                perceptual_roughness: 0.95,
                                ..default()
                            };
                            let written = match write_generated(
                                crate::terrain::generate_path_mesh(&path_params),
                                super::mesh_file::Layout::Single,
                                &material,
                                &mut params,
                            ) {
                                Ok(w) => w,
                                Err(e) => {
                                    break 'blockout GenResponse::Error {
                                        message: format!(
                                            "Blockout stopped at the path from '{}' to '{}': \
                                             {e}; {entities_spawned} entities were placed \
                                             before it",
                                            path_conn.from, path_conn.to
                                        ),
                                    };
                                }
                            };
                            let (wid, name) = placed_id(
                                &format!("blockout_path_{}_to_{}", path_conn.from, path_conn.to),
                                &params.registry,
                                &mut params.next_entity_id,
                            );
                            let entity = spawn_generated(
                                placed_record(wid, &name, origin),
                                &written,
                                &mut params,
                                &mut commands,
                                &mut pending,
                            );
                            commands.entity(entity).insert((
                                crate::worldgen::BlockoutGenerated {
                                    region_id: format!("path_{}_{}", path_conn.from, path_conn.to),
                                    pass: "path".to_string(),
                                },
                                crate::worldgen::SemanticRole::Ground,
                            ));
                            entities_spawned += 1;
                            path_count += 1;
                        }
                    }
                }

                GenResponse::BlockoutApplied {
                    entities_spawned,
                    regions: region_count,
                    paths: path_count,
                    notes,
                }
            }

            GenCommand::PopulateRegion {
                region_id,
                style_hint: _,
                replace_existing,
            } => 'populate: {
                // Look up the current blockout
                match params.current_blockout.as_ref().map(|b| b.spec.clone()) {
                    None => GenResponse::Error {
                        message: "No blockout loaded. Call gen_apply_blockout first.".to_string(),
                    },
                    Some(spec) => {
                        let region = spec.regions.iter().find(|r| r.id == region_id);
                        match region {
                            None => GenResponse::Error {
                                message: format!("Region '{}' not found in blockout", region_id),
                            },
                            Some(region) => {
                                let mut spawned = 0usize;

                                // If replace_existing, despawn entities in this region
                                if replace_existing {
                                    let mut to_remove = Vec::new();
                                    for (entity, bg) in params.blockout_generated_q.iter() {
                                        if bg.region_id == region_id
                                            && bg.pass != "volume"
                                            && bg.pass != "terrain"
                                        {
                                            to_remove.push(entity);
                                        }
                                    }
                                    for entity in to_remove {
                                        if let Some(name) = params.registry.get_name(entity) {
                                            let owned = name.to_string();
                                            params.registry.remove_by_name(&owned);
                                        }
                                        commands.entity(entity).despawn();
                                    }
                                }

                                // Scatter foliage based on density
                                if region.walkable && region.decorative_density > 0.0 {
                                    let cx = region.bounds.center[0];
                                    let cz = region.bounds.center[1];
                                    let radius =
                                        region.bounds.size[0].min(region.bounds.size[1]) / 2.0;

                                    let foliage_params = crate::terrain::FoliageParams {
                                        area: crate::terrain::FoliageArea {
                                            center: bevy::math::Vec3::new(cx, 0.0, cz),
                                            radius,
                                        },
                                        density: region.decorative_density,
                                        ..Default::default()
                                    };

                                    let points =
                                        crate::terrain::generate_foliage_points(&foliage_params);

                                    // Every tree is the same mesh: one file,
                                    // written once, that each tree names.
                                    let written = if points.is_empty() {
                                        None
                                    } else {
                                        let material = StandardMaterial {
                                            base_color: Color::srgb(0.2, 0.5, 0.15),
                                            ..default()
                                        };
                                        match write_generated(
                                            crate::terrain::generate_foliage_mesh(
                                                crate::terrain::FoliageType::Tree,
                                            ),
                                            super::mesh_file::Layout::Single,
                                            &material,
                                            &mut params,
                                        ) {
                                            Ok(w) => Some(w),
                                            Err(e) => {
                                                break 'populate GenResponse::Error {
                                                    message: format!(
                                                        "Region '{region_id}' not populated: \
                                                         {e}; {spawned} entities were placed \
                                                         before its trees"
                                                    ),
                                                };
                                            }
                                        }
                                    };

                                    for (pos, written) in points.iter().zip(written.iter().cycle())
                                    {
                                        let (wid, name) = placed_id(
                                            &format!("blockout_foliage_{}", region_id),
                                            &params.registry,
                                            &mut params.next_entity_id,
                                        );
                                        let entity = spawn_generated(
                                            placed_record(wid, &name, *pos),
                                            written,
                                            &mut params,
                                            &mut commands,
                                            &mut pending,
                                        );
                                        commands.entity(entity).insert((
                                            crate::worldgen::BlockoutGenerated {
                                                region_id: region_id.clone(),
                                                pass: "decorative".to_string(),
                                            },
                                            crate::worldgen::PlacementTier::Decorative,
                                            crate::worldgen::SemanticRole::Vegetation,
                                        ));
                                        spawned += 1;
                                    }
                                }

                                GenResponse::RegionPopulated {
                                    region_id,
                                    entities_spawned: spawned,
                                }
                            }
                        }
                    }
                }
            }

            // Tier 16: Hierarchical Placement (WG3) & Scene Decomposition (WG6)
            GenCommand::SetTier { entity_name, tier } => {
                match params.registry.get_entity(&entity_name) {
                    Some(entity) => {
                        commands.entity(entity).insert(tier);
                        // An undo or redo later this frame keeps it.
                        let q = MarkQueries {
                            role: &params.role_q,
                            tier: &params.tier_q,
                            blockout: &params.blockout_generated_q,
                        };
                        let mut marks = marks_now(entity, &pending, &q);
                        marks.tier = Some(tier);
                        pending.marks.insert(entity, marks);
                        GenResponse::TierSet {
                            entity: entity_name,
                            tier: tier.as_str().to_string(),
                        }
                    }
                    None => GenResponse::Error {
                        message: format!("Entity '{}' not found", entity_name),
                    },
                }
            }

            GenCommand::SetRole { entity_name, role } => {
                match params.registry.get_entity(&entity_name) {
                    Some(entity) => {
                        commands.entity(entity).insert(role);
                        // An undo or redo later this frame keeps it.
                        let q = MarkQueries {
                            role: &params.role_q,
                            tier: &params.tier_q,
                            blockout: &params.blockout_generated_q,
                        };
                        let mut marks = marks_now(entity, &pending, &q);
                        marks.role = Some(role);
                        pending.marks.insert(entity, marks);
                        GenResponse::RoleSet {
                            entity: entity_name,
                            role: role.as_str().to_string(),
                        }
                    }
                    None => GenResponse::Error {
                        message: format!("Entity '{}' not found", entity_name),
                    },
                }
            }

            GenCommand::BulkModify {
                role,
                region_id,
                action,
            } => {
                let mut affected = 0usize;
                let mut to_process = Vec::new();

                for (name, entity) in params.registry.all_names() {
                    // Check role matches
                    if let Ok(entity_role) = params.role_q.get(entity) {
                        if *entity_role != role {
                            continue;
                        }
                    } else {
                        continue;
                    }

                    // Check region filter
                    if let Some(ref region_filter) = region_id {
                        if let Ok((_, bg)) = params.blockout_generated_q.get(entity) {
                            if bg.region_id != *region_filter {
                                continue;
                            }
                        } else {
                            continue;
                        }
                    }

                    to_process.push((name.to_string(), entity));
                }

                let (mut recolour_undo, mut recolour_redo) = (Vec::new(), Vec::new());
                let (mut npcs_undo, mut npcs_redo) = (NpcRestores::new(), NpcRestores::new());
                let mut skipped: Vec<String> = Vec::new();
                for (name, entity) in &to_process {
                    match &action {
                        BulkAction::Scale { factor } => {
                            if let Ok(transform) = params.transforms.get(*entity) {
                                let scaled = transform.scale * *factor;
                                commands.entity(*entity).insert(
                                    Transform::from_translation(transform.translation)
                                        .with_rotation(transform.rotation)
                                        .with_scale(scaled),
                                );
                                affected += 1;
                            }
                        }
                        BulkAction::Recolor { color } => {
                            // Whatever draws it, the colour edit
                            // `gen_modify_entity` makes (a material's
                            // colour, or an override on a mesh file's
                            // nodes), recorded with the rest below as one
                            // edit.
                            if !params.material_handles.contains(*entity)
                                && !params.gltf_sources.contains(*entity)
                            {
                                continue;
                            }
                            let cmd: ModifyEntityCmd = match serde_json::from_value(
                                serde_json::json!({ "name": name, "color": color }),
                            ) {
                                Ok(cmd) => cmd,
                                Err(_) => continue,
                            };
                            let (resp, record, npc) =
                                modify_entity(&cmd, &mut params, &mut commands, &mut pending);
                            match (resp, record) {
                                (
                                    GenResponse::Modified { .. } | GenResponse::MeshModified { .. },
                                    Some((old_we, new_we)),
                                ) => {
                                    let id = old_we.id;
                                    recolour_undo.push(wt::EditOp::delete(id));
                                    recolour_undo.push(wt::EditOp::spawn(old_we));
                                    recolour_redo.push(wt::EditOp::delete(id));
                                    recolour_redo.push(wt::EditOp::spawn(new_we));
                                    // An NPC the respawn brings back as one.
                                    if let Some((before, after)) = npc {
                                        npcs_undo.insert(id, before);
                                        npcs_redo.insert(id, after);
                                    }
                                    affected += 1;
                                }
                                (GenResponse::Error { message }, _) => {
                                    skipped.push(refusal_reason(&message).to_string())
                                }
                                _ => {}
                            }
                        }
                        BulkAction::Remove => {
                            params.registry.remove_by_name(name);
                            commands.entity(*entity).despawn();
                            affected += 1;
                        }
                        BulkAction::Hide => {
                            commands.entity(*entity).insert(Visibility::Hidden);
                            affected += 1;
                        }
                        BulkAction::Show => {
                            commands.entity(*entity).insert(Visibility::Inherited);
                            affected += 1;
                        }
                    }
                }
                if !recolour_undo.is_empty() {
                    params.undo_stack.record(
                        wt::EditOp::Batch { ops: recolour_redo },
                        wt::EditOp::Batch { ops: recolour_undo },
                        None,
                    );
                    params.undo_stack.record_npcs(npcs_undo, npcs_redo);
                    record_placed_kept(&mut params, &pending);
                }

                GenResponse::BulkModified {
                    role: role.as_str().to_string(),
                    action: match &action {
                        BulkAction::Scale { .. } => "scale",
                        BulkAction::Recolor { .. } => "recolor",
                        BulkAction::Remove => "remove",
                        BulkAction::Hide => "hide",
                        BulkAction::Show => "show",
                    }
                    .to_string(),
                    affected,
                    skipped,
                }
            }

            // Tier 17: Blockout Editing (WG5)
            GenCommand::ModifyBlockout {
                action,
                auto_regenerate,
            } => 'blockout_edit: {
                // Get mutable blockout spec
                let blockout = params.current_blockout.as_ref().map(|b| b.spec.clone());
                match blockout {
                    None => GenResponse::Error {
                        message: "No blockout loaded. Call gen_apply_blockout first.".to_string(),
                    },
                    Some(mut spec) => {
                        let mut entities_removed = 0usize;
                        let mut entities_spawned_count = 0usize;
                        let mut notes: Vec<String> = Vec::new();
                        let (action_name, region_id) = match &action {
                            BlockoutEditAction::AddRegion { region } => {
                                spec.regions.push(region.clone());
                                // Spawn debug volume for the new region
                                let cx = region.bounds.center[0];
                                let cz = region.bounds.center[1];
                                let sx = region.bounds.size[0];
                                let sz = region.bounds.size[1];
                                let height = 10.0;
                                let (wid, name) = placed_id(
                                    &format!("blockout_region_{}", region.id),
                                    &params.registry,
                                    &mut params.next_entity_id,
                                );
                                let entity = match place_blockout_box(
                                    wid,
                                    &name,
                                    Vec3::new(cx, height / 2.0, cz),
                                    [sx, height, sz],
                                    Color::srgba(0.2, 0.6, 1.0, 0.15),
                                    &mut params,
                                    &mut commands,
                                    &mut pending,
                                    &mut notes,
                                ) {
                                    Ok(entity) => entity,
                                    Err(e) => {
                                        break 'blockout_edit GenResponse::Error {
                                            message: format!(
                                                "Region '{}' not added: {e}",
                                                region.id
                                            ),
                                        };
                                    }
                                };
                                commands.entity(entity).insert((
                                    crate::worldgen::BlockoutVolume {
                                        region_id: region.id.clone(),
                                        role: "region".to_string(),
                                        hint: String::new(),
                                    },
                                    crate::worldgen::BlockoutGenerated {
                                        region_id: region.id.clone(),
                                        pass: "volume".to_string(),
                                    },
                                ));
                                entities_spawned_count += 1;
                                ("add_region".to_string(), region.id.clone())
                            }
                            BlockoutEditAction::RemoveRegion { region_id } => {
                                spec.regions.retain(|r| r.id != *region_id);
                                // Also remove paths referencing this region
                                spec.paths
                                    .retain(|p| p.from != *region_id && p.to != *region_id);
                                // Despawn all entities in this region
                                let mut to_remove = Vec::new();
                                for (entity, bg) in params.blockout_generated_q.iter() {
                                    if bg.region_id == *region_id {
                                        to_remove.push(entity);
                                    }
                                }
                                for entity in to_remove {
                                    if let Some(name) = params.registry.get_name(entity) {
                                        let owned = name.to_string();
                                        params.registry.remove_by_name(&owned);
                                    }
                                    commands.entity(entity).despawn();
                                    entities_removed += 1;
                                }
                                ("remove_region".to_string(), region_id.clone())
                            }
                            BlockoutEditAction::ResizeRegion {
                                region_id,
                                center,
                                size,
                            } => {
                                if let Some(region) =
                                    spec.regions.iter_mut().find(|r| r.id == *region_id)
                                {
                                    region.bounds.center = *center;
                                    region.bounds.size = *size;
                                }
                                // Remove out-of-bounds entities (except volumes)
                                let cx = center[0];
                                let cz = center[1];
                                let hx = size[0] / 2.0;
                                let hz = size[1] / 2.0;
                                let mut to_remove = Vec::new();
                                for (entity, bg) in params.blockout_generated_q.iter() {
                                    if bg.region_id == *region_id
                                        && bg.pass != "volume"
                                        && let Ok(t) = params.transforms.get(entity)
                                    {
                                        let pos = t.translation;
                                        if pos.x < cx - hx
                                            || pos.x > cx + hx
                                            || pos.z < cz - hz
                                            || pos.z > cz + hz
                                        {
                                            to_remove.push(entity);
                                        }
                                    }
                                }
                                for entity in to_remove {
                                    if let Some(name) = params.registry.get_name(entity) {
                                        let owned = name.to_string();
                                        params.registry.remove_by_name(&owned);
                                    }
                                    commands.entity(entity).despawn();
                                    entities_removed += 1;
                                }
                                // Update debug volume (find and update transform + mesh)
                                let volumes: Vec<Entity> = params
                                    .blockout_generated_q
                                    .iter()
                                    .filter(|(_, bv)| {
                                        bv.region_id == *region_id && bv.pass == "volume"
                                    })
                                    .map(|(e, _)| e)
                                    .collect();
                                let height = 10.0;
                                let sides = [size[0], height, size[1]];
                                for entity in volumes {
                                    if fits_shape(&sides)
                                        && params.parametric_shapes.contains(entity)
                                    {
                                        let new_mesh = params
                                            .meshes
                                            .add(Cuboid::new(size[0], height, size[1]));
                                        // The box's shape too, which its
                                        // record and a save read.
                                        commands.entity(entity).insert((
                                            Transform::from_xyz(cx, height / 2.0, cz),
                                            Mesh3d(new_mesh),
                                            ParametricShape {
                                                shape: wt::Shape::Cuboid {
                                                    x: size[0],
                                                    y: height,
                                                    z: size[1],
                                                },
                                            },
                                        ));
                                        continue;
                                    }
                                    // A box that becomes, or was, a mesh
                                    // file: placed again under its id and
                                    // name, in its colour.
                                    let (Some(id), Some(name)) = (
                                        params.registry.get_id(entity),
                                        params.registry.get_name(entity).map(str::to_string),
                                    ) else {
                                        continue;
                                    };
                                    let color = params
                                        .material_handles
                                        .get(entity)
                                        .ok()
                                        .and_then(|h| params.materials.get(&h.0))
                                        .map(|m| m.base_color)
                                        .unwrap_or(Color::srgba(0.2, 0.6, 1.0, 0.15));
                                    // What is named under it goes under
                                    // the new box, not with the old one.
                                    let kept = registered_children(
                                        entity,
                                        &params.registry,
                                        &pending,
                                        &params.parent_query,
                                    );
                                    // And what the box itself was given:
                                    // its role, tier and parent.
                                    let role = params.role_q.get(entity).ok().copied();
                                    let tier = params.tier_q.get(entity).ok().copied();
                                    let parent = parent_now(entity, &pending, &params.parent_query);
                                    params.registry.remove_by_name(&name);
                                    let placed = match place_blockout_box(
                                        id,
                                        &name,
                                        Vec3::new(cx, height / 2.0, cz),
                                        sides,
                                        color,
                                        &mut params,
                                        &mut commands,
                                        &mut pending,
                                        &mut notes,
                                    ) {
                                        Ok(entity) => entity,
                                        Err(e) => {
                                            // The old box stays, and so do
                                            // the region's old bounds.
                                            params.registry.insert_with_id(name, entity, id);
                                            break 'blockout_edit GenResponse::Error {
                                                message: format!(
                                                    "Region '{region_id}' not resized: its box \
                                                     could not be placed ({e}); \
                                                     {entities_removed} entities outside the \
                                                     new bounds were removed"
                                                ),
                                            };
                                        }
                                    };
                                    for child in kept {
                                        commands.entity(child).insert(ChildOf(placed));
                                        pending.parents.insert(child, Some(placed));
                                        if let Some(spawned) = pending.spawns.get_mut(&child) {
                                            spawned.parent = Some(id);
                                        }
                                    }
                                    commands.entity(entity).despawn();
                                    if let Some(role) = role {
                                        commands.entity(placed).insert(role);
                                    }
                                    if let Some(tier) = tier {
                                        commands.entity(placed).insert(tier);
                                    }
                                    if let Some(parent) = parent {
                                        commands.entity(placed).insert(ChildOf(parent));
                                        pending.parents.insert(placed, Some(parent));
                                        // The record too: saving and undo
                                        // read it.
                                        let parent_id = params.registry.get_id(parent);
                                        if let Some(spawned) = pending.spawns.get_mut(&placed) {
                                            spawned.parent = parent_id;
                                        }
                                        if let Some(record) = pending.records.get_mut(&placed) {
                                            record.entity.parent = parent_id;
                                            commands.entity(placed).insert(record.clone());
                                        }
                                    }
                                    commands.entity(placed).insert((
                                        crate::worldgen::BlockoutVolume {
                                            region_id: region_id.clone(),
                                            role: "region".to_string(),
                                            hint: String::new(),
                                        },
                                        crate::worldgen::BlockoutGenerated {
                                            region_id: region_id.clone(),
                                            pass: "volume".to_string(),
                                        },
                                    ));
                                }
                                ("resize_region".to_string(), region_id.clone())
                            }
                            BlockoutEditAction::MoveRegion {
                                region_id,
                                new_center,
                            } => {
                                let old_center = spec
                                    .regions
                                    .iter()
                                    .find(|r| r.id == *region_id)
                                    .map(|r| r.bounds.center);
                                if let Some(region) =
                                    spec.regions.iter_mut().find(|r| r.id == *region_id)
                                {
                                    region.bounds.center = *new_center;
                                }
                                // Move all entities by the delta
                                if let Some(old) = old_center {
                                    let dx = new_center[0] - old[0];
                                    let dz = new_center[1] - old[1];
                                    for (entity, bg) in params.blockout_generated_q.iter() {
                                        if bg.region_id == *region_id
                                            && let Ok(t) = params.transforms.get(entity)
                                        {
                                            let new_pos =
                                                t.translation + bevy::math::Vec3::new(dx, 0.0, dz);
                                            commands.entity(entity).insert(
                                                Transform::from_translation(new_pos)
                                                    .with_rotation(t.rotation)
                                                    .with_scale(t.scale),
                                            );
                                        }
                                    }
                                }
                                ("move_region".to_string(), region_id.clone())
                            }
                            BlockoutEditAction::SetDensity { region_id, density } => {
                                if let Some(region) =
                                    spec.regions.iter_mut().find(|r| r.id == *region_id)
                                {
                                    region.decorative_density = *density;
                                }
                                ("set_density".to_string(), region_id.clone())
                            }
                        };

                        // Update the blockout resource
                        commands.insert_resource(crate::worldgen::CurrentBlockout { spec });

                        // Auto-regenerate if requested
                        if auto_regenerate
                            && action_name != "remove_region"
                            && action_name != "set_density"
                        {
                            // Queue a populate command via channel
                            // (simplified: just note it in the response)
                        }

                        GenResponse::BlockoutModified {
                            action: action_name,
                            region_id,
                            entities_removed,
                            entities_spawned: entities_spawned_count,
                            notes,
                        }
                    }
                }
            }

            // Tier 18: Navmesh Infrastructure (WG2)
            GenCommand::BuildNavMesh { settings } => {
                // Collect obstacles from static entities
                let mut obstacles = Vec::new();
                for (gen_ent, tf) in params.gen_entities.iter().zip(params.transforms.iter()) {
                    // Only include primitives and meshes as obstacles
                    match gen_ent.entity_type {
                        crate::gen3d::registry::GenEntityType::Primitive
                        | crate::gen3d::registry::GenEntityType::Mesh => {
                            obstacles.push((tf.translation, tf.scale * 0.5));
                        }
                        _ => {}
                    }
                }

                // Determine world bounds from blockout or scene extents
                let (world_min, world_max) = if let Some(ref blockout) = params.current_blockout {
                    let mut min_x = f32::MAX;
                    let mut min_z = f32::MAX;
                    let mut max_x = f32::MIN;
                    let mut max_z = f32::MIN;
                    for region in &blockout.spec.regions {
                        let cx = region.bounds.center[0];
                        let cz = region.bounds.center[1];
                        let hx = region.bounds.size[0] / 2.0;
                        let hz = region.bounds.size[1] / 2.0;
                        min_x = min_x.min(cx - hx);
                        min_z = min_z.min(cz - hz);
                        max_x = max_x.max(cx + hx);
                        max_z = max_z.max(cz + hz);
                    }
                    if min_x < max_x {
                        (
                            Vec2::new(min_x - 5.0, min_z - 5.0),
                            Vec2::new(max_x + 5.0, max_z + 5.0),
                        )
                    } else {
                        (Vec2::new(-50.0, -50.0), Vec2::new(50.0, 50.0))
                    }
                } else {
                    // Use scene bounds
                    let (center, extent) = compute_scene_bounds_from_entities(
                        &params.gen_entities,
                        &params.transforms,
                    );
                    (
                        Vec2::new(center.x - extent, center.z - extent),
                        Vec2::new(center.x + extent, center.z + extent),
                    )
                };

                // Get terrain height function from terrain query
                let terrain_base_y: f32 = params
                    .terrain_q
                    .iter()
                    .next()
                    .map(|(_, tf)| tf.translation.y)
                    .unwrap_or(0.0);

                let terrain_height = |_x: f32, _z: f32| -> Option<f32> { Some(terrain_base_y) };

                let grid = crate::worldgen::navmesh::build_navgrid(
                    world_min,
                    world_max,
                    &settings,
                    terrain_height,
                    &obstacles,
                );

                let coverage = grid.walkable_coverage();
                let component_count = grid.component_count;
                let cell_count = grid.cells.len();

                // Store the navmesh
                commands.insert_resource(crate::worldgen::NavMeshResource {
                    grid: Some(grid),
                    settings,
                    dirty: false,
                });

                GenResponse::NavMeshBuilt {
                    walkable_coverage: coverage * 100.0,
                    component_count,
                    cell_count,
                }
            }

            GenCommand::ValidateNavigability {
                from,
                to,
                check_all_regions,
            } => {
                let navmesh = params.navmesh_resource.as_ref();
                match navmesh.and_then(|n| n.grid.as_ref()) {
                    None => GenResponse::Error {
                        message: "No navmesh built. Call gen_build_navmesh first.".to_string(),
                    },
                    Some(grid) => {
                        let mut result = crate::worldgen::navmesh::NavigabilityResult {
                            navigable: true,
                            coverage_percent: grid.walkable_coverage() * 100.0,
                            path_found: None,
                            path_length: None,
                            disconnected_regions: Vec::new(),
                            blocked_areas: Vec::new(),
                            component_count: grid.component_count,
                            warnings: Vec::new(),
                        };

                        // Point-to-point check
                        if let (Some(f), Some(t)) = (from, to) {
                            let from_v = Vec3::new(f[0], f[1], f[2]);
                            let to_v = Vec3::new(t[0], t[1], t[2]);
                            match grid.find_path(from_v, to_v) {
                                Some(path) => {
                                    let length: f32 =
                                        path.windows(2).map(|w| (w[1] - w[0]).length()).sum();
                                    result.path_found = Some(true);
                                    result.path_length = Some(length);
                                }
                                None => {
                                    result.path_found = Some(false);
                                    result.navigable = false;
                                }
                            }
                        }

                        // Region connectivity check
                        if check_all_regions && let Some(ref blockout) = params.current_blockout {
                            let regions = &blockout.spec.regions;
                            for i in 0..regions.len() {
                                for j in (i + 1)..regions.len() {
                                    let ci = regions[i].bounds.center;
                                    let cj = regions[j].bounds.center;
                                    let a = Vec3::new(ci[0], 0.0, ci[1]);
                                    let b = Vec3::new(cj[0], 0.0, cj[1]);
                                    if !grid.are_connected(a, b) {
                                        result.disconnected_regions.push(format!(
                                            "{} <-> {}",
                                            regions[i].id, regions[j].id
                                        ));
                                        result.navigable = false;
                                    }
                                }
                            }
                        }

                        // General warnings
                        if grid.component_count > 1 {
                            result.warnings.push(format!(
                                "Scene has {} disconnected walkable regions",
                                grid.component_count
                            ));
                        }
                        if result.coverage_percent < 30.0 {
                            result.warnings.push(format!(
                                "Low walkable coverage: {:.1}% — scene may be too cluttered",
                                result.coverage_percent
                            ));
                        }

                        let json = serde_json::to_string_pretty(&result)
                            .unwrap_or_else(|_| "{}".to_string());
                        GenResponse::NavigabilityResult { result_json: json }
                    }
                }
            }

            // Tier 19: Navmesh Editing (WG5.2)
            GenCommand::EditNavMesh { action } => {
                let (action_name, desc) = match action {
                    NavMeshEditAction::BlockArea { position, radius } => {
                        params.navmesh_overrides.add_override(
                            crate::worldgen::navmesh_edit::NavMeshOverride {
                                action: crate::worldgen::navmesh_edit::OverrideAction::Block,
                                position,
                                shape: crate::worldgen::navmesh_edit::OverrideShape::Circle {
                                    radius,
                                },
                            },
                        );
                        (
                            "block_area",
                            format!(
                                "Blocked circle r={:.1} at [{:.1}, {:.1}, {:.1}]",
                                radius, position[0], position[1], position[2]
                            ),
                        )
                    }
                    NavMeshEditAction::AllowArea { position, radius } => {
                        params.navmesh_overrides.add_override(
                            crate::worldgen::navmesh_edit::NavMeshOverride {
                                action: crate::worldgen::navmesh_edit::OverrideAction::Allow,
                                position,
                                shape: crate::worldgen::navmesh_edit::OverrideShape::Circle {
                                    radius,
                                },
                            },
                        );
                        (
                            "allow_area",
                            format!(
                                "Allowed circle r={:.1} at [{:.1}, {:.1}, {:.1}]",
                                radius, position[0], position[1], position[2]
                            ),
                        )
                    }
                    NavMeshEditAction::AddConnection {
                        from,
                        to,
                        bidirectional,
                    } => {
                        params.navmesh_overrides.add_connection(
                            crate::worldgen::navmesh_edit::NavMeshConnection {
                                from,
                                to,
                                bidirectional,
                            },
                        );
                        (
                            "add_connection",
                            format!(
                                "Added connection from [{:.1},{:.1},{:.1}] to [{:.1},{:.1},{:.1}]",
                                from[0], from[1], from[2], to[0], to[1], to[2]
                            ),
                        )
                    }
                    NavMeshEditAction::RemoveConnection { from } => {
                        let removed = params.navmesh_overrides.remove_connection_near(from, 2.0);
                        (
                            "remove_connection",
                            if removed {
                                "Connection removed".to_string()
                            } else {
                                "No connection found near that position".to_string()
                            },
                        )
                    }
                };

                GenResponse::NavMeshEdited {
                    action: action_name.to_string(),
                    description: desc,
                }
            }

            // Tier 20: Incremental Regeneration (WG5.3)
            GenCommand::Regenerate {
                region_ids: _,
                preview_only,
                preserve_manual: _,
            } => {
                if preview_only {
                    // Build a preview from current dirty state
                    let preview = crate::worldgen::regenerate::RegenerationPreview {
                        regions: Vec::new(),
                        navmesh_rebuild: false,
                        total_entities_removed: 0,
                        total_entities_estimated: 0,
                    };
                    let json =
                        serde_json::to_string_pretty(&preview).unwrap_or_else(|_| "{}".to_string());
                    GenResponse::RegenerationPreview { preview_json: json }
                } else {
                    GenResponse::Regenerated {
                        regions_processed: 0,
                        entities_removed: 0,
                    }
                }
            }

            GenCommand::RenderDepth {
                config,
                output_path,
            } => {
                use crate::worldgen::depth::*;

                // Compute scene bounds from all GenEntities
                let (scene_center, scene_extent) = {
                    let (c, e) = compute_scene_bounds_from_entities(
                        &params.gen_entities,
                        &params.transforms,
                    );
                    ([c.x, c.y, c.z], e.max(5.0))
                };

                let camera_setup = compute_depth_camera(&config, scene_center, scene_extent);

                // Generate a synthetic depth buffer from entity distances
                let [w, h] = config.resolution;
                let cam_pos = camera_setup.position;
                let look = camera_setup.look_at;

                // Compute forward vector
                let fwd = [
                    look[0] - cam_pos[0],
                    look[1] - cam_pos[1],
                    look[2] - cam_pos[2],
                ];
                let fwd_len = (fwd[0] * fwd[0] + fwd[1] * fwd[1] + fwd[2] * fwd[2]).sqrt();
                let fwd_norm = if fwd_len > 0.0 {
                    [fwd[0] / fwd_len, fwd[1] / fwd_len, fwd[2] / fwd_len]
                } else {
                    [0.0, 0.0, -1.0]
                };

                // For each entity, compute its depth (distance along camera forward axis)
                let mut raw_depths = Vec::new();
                for (_name, bevy_ent) in params.registry.all_names() {
                    let Ok(transform) = params.transforms.get(bevy_ent) else {
                        continue;
                    };
                    let pos = transform.translation;
                    let to_entity = [pos.x - cam_pos[0], pos.y - cam_pos[1], pos.z - cam_pos[2]];
                    let depth = to_entity[0] * fwd_norm[0]
                        + to_entity[1] * fwd_norm[1]
                        + to_entity[2] * fwd_norm[2];
                    raw_depths.push(depth.max(0.0));
                }

                // Fill a depth image — simple nearest-entity depth per pixel
                let mut depth_buf = vec![config.far_plane; (w * h) as usize];

                // If we have entities, compute a basic depth map
                if !raw_depths.is_empty() {
                    let min_depth = raw_depths.iter().copied().fold(f32::MAX, f32::min);
                    let max_depth = raw_depths.iter().copied().fold(f32::MIN, f32::max);
                    let fill_depth = if max_depth > min_depth {
                        (min_depth + max_depth) / 2.0
                    } else {
                        min_depth
                    };
                    depth_buf.fill(fill_depth.clamp(config.near_plane, config.far_plane));
                }

                let mut normalized =
                    normalize_depth(&depth_buf, config.near_plane, config.far_plane);
                if config.add_noise {
                    add_depth_noise(&mut normalized, 0.005, 42);
                }
                let pixels = depth_to_grayscale(&normalized);

                // Determine output path
                let out_path = output_path.unwrap_or_else(|| {
                    let folder = params.workspace.path.join("screenshots");
                    let _ = std::fs::create_dir_all(&folder);
                    let ts = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis();
                    folder
                        .join(format!("depth_{ts}.png"))
                        .to_string_lossy()
                        .to_string()
                });

                // Write PNG
                match write_grayscale_png(&out_path, &pixels, w, h) {
                    Ok(()) => {
                        let depth_range = [config.near_plane, config.far_plane];
                        GenResponse::DepthRendered {
                            path: out_path,
                            width: w,
                            height: h,
                            depth_range,
                        }
                    }
                    Err(e) => GenResponse::Error {
                        message: format!("Failed to write depth map: {e}"),
                    },
                }
            }

            // Multi-file WorldGen handlers
            GenCommand::WriteWorldPlan {
                name,
                description,
                generation_strategy,
                regions,
                constraints: _,
                environment: _,
                camera: _,
            } => {
                // Build region info for SKILL.md
                let regions_info: Vec<(String, u32)> = regions
                    .iter()
                    .filter_map(|r| {
                        let id = r.get("id").and_then(|v| v.as_str())?.to_string();
                        let count =
                            r.get("entity_count").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                        Some((id, count))
                    })
                    .collect();

                let desc = description.as_deref().unwrap_or("A generated 3D world");
                let skill_md = super::world::generate_skill_md(
                    &name,
                    desc,
                    &generation_strategy,
                    &regions_info,
                );

                // Create world.md with environment, camera, region layout
                let world_md = format!(
                    "# {}\n\n{}\n\n## Generation Strategy\n\n{}\n\n## Regions\n\n{}\n",
                    name,
                    desc,
                    generation_strategy,
                    regions
                        .iter()
                        .filter_map(|r| serde_json::to_string_pretty(r).ok())
                        .collect::<Vec<_>>()
                        .join("\n\n"),
                );

                // Create root world.ron placeholder (will be finalized on save)
                let mut manifest = wt::WorldManifest::new(&name);
                manifest.version = 2;
                manifest.meta.description = description.clone();
                let world_ron =
                    ron::ser::to_string_pretty(&manifest, ron::ser::PrettyConfig::default())
                        .unwrap_or_default();

                // Store all three in PendingWrites
                params
                    .pending_writes
                    .insert("SKILL", skill_md, String::new());
                params.pending_writes.insert("world", world_md, world_ron);

                GenResponse::WorldPlanWritten {
                    skill_md_path: format!("{name}/SKILL.md"),
                    world_md_path: format!("{name}/world.md"),
                    world_ron_path: format!("{name}/world.ron"),
                }
            }
            GenCommand::WriteRegion {
                region_id,
                md_content,
                ron_content,
                flush,
            } => {
                let domain = format!("regions/{region_id}");
                params
                    .pending_writes
                    .insert(&domain, md_content, ron_content);

                let flush_err = if flush {
                    let skill_dir =
                        params.current_world.path.clone().unwrap_or_else(|| {
                            params.workspace.path.join("skills").join("current")
                        });
                    std::fs::create_dir_all(skill_dir.join("regions"))
                        .and_then(|_| params.pending_writes.flush(&domain, &skill_dir))
                        .err()
                } else {
                    None
                };

                if let Some(e) = flush_err {
                    GenResponse::Error {
                        message: format!("Failed to flush region {}: {}", region_id, e),
                    }
                } else {
                    GenResponse::RegionWritten {
                        region_id: region_id.clone(),
                        md_path: format!("regions/{region_id}.md"),
                        ron_path: format!("regions/{region_id}.ron"),
                    }
                }
            }
            GenCommand::LoadRegion { path } => {
                // Try to read region .ron from PendingWrites first, then from disk
                let domain = format!("regions/{path}");
                let ron_content = if let Some((_, ron)) = params.pending_writes.remove(&domain) {
                    Ok(ron)
                } else {
                    let world_dir =
                        params.current_world.path.clone().unwrap_or_else(|| {
                            params.workspace.path.join("skills").join("current")
                        });
                    std::fs::read_to_string(world_dir.join(format!("regions/{}.ron", path)))
                        .map_err(|e| format!("Failed to read region {}: {}", path, e))
                };

                match ron_content.and_then(|s| {
                    ron::from_str::<wt::RegionEntities>(&s)
                        .map_err(|e| format!("Failed to parse region {}: {}", path, e))
                }) {
                    Err(msg) => GenResponse::Error { message: msg },
                    Ok(region) => {
                        let region_id = region.region_id.clone();
                        let world_dir = params.current_world.path.clone();

                        spawn_world_entities(
                            &region.entities,
                            &mut commands,
                            &mut params.meshes,
                            &mut params.materials,
                            &mut params.registry,
                            &mut params.next_entity_id,
                            &mut params.behavior_state,
                            &params.asset_server,
                            &mut params.pending_gltf,
                            world_dir.as_deref(),
                            Some(&mut pending),
                        );

                        let entity_count = region.entities.len() as u32;
                        for we in &region.entities {
                            if let Some(bevy_entity) = params.registry.get_entity(we.name.as_str())
                            {
                                commands.entity(bevy_entity).insert(RegionMember {
                                    region_id: region_id.clone(),
                                });
                            }
                        }

                        GenResponse::RegionLoaded {
                            region_id,
                            entity_count,
                        }
                    }
                }
            }
            GenCommand::UnloadRegion { region_id } => {
                // Find all entities with matching RegionMember and despawn them
                let mut to_remove: Vec<(Entity, String)> = Vec::new();
                for (entity, member) in params.region_member_q.iter() {
                    if member.region_id == region_id {
                        if let Some(name) = params.registry.get_name(entity) {
                            to_remove.push((entity, name.to_string()));
                        } else {
                            to_remove.push((entity, String::new()));
                        }
                    }
                }

                let count = to_remove.len() as u32;
                for (entity, name) in &to_remove {
                    if !name.is_empty() {
                        params.registry.remove_by_name(name);
                    }
                    commands.entity(*entity).despawn();
                }

                GenResponse::RegionUnloaded {
                    region_id,
                    entities_removed: count,
                }
            }
            GenCommand::PersistBlockout => {
                match &params.current_blockout {
                    Some(blockout) => {
                        let ron_content = ron::ser::to_string_pretty(
                            &blockout.spec,
                            ron::ser::PrettyConfig::default(),
                        )
                        .unwrap_or_default();

                        // Generate blockout.md with design intent
                        let md_content = format!(
                            "# Blockout Layout\n\n## Terrain\n\nType: {:?}\n\n## Regions\n\n{}\n\n## Paths\n\n{} connections\n",
                            blockout.spec.terrain.terrain_type,
                            blockout
                                .spec
                                .regions
                                .iter()
                                .map(|r| format!("- **{}**: {:?}", r.id, r.region_type))
                                .collect::<Vec<_>>()
                                .join("\n"),
                            blockout.spec.paths.len(),
                        );

                        params
                            .pending_writes
                            .insert("layout/blockout", md_content, ron_content);

                        GenResponse::BlockoutPersisted {
                            md_path: "layout/blockout.md".to_string(),
                            ron_path: "layout/blockout.ron".to_string(),
                        }
                    }
                    None => GenResponse::Error {
                        message: "No blockout to persist — run gen_plan_layout first".to_string(),
                    },
                }
            }
            GenCommand::WriteBehaviors {
                name,
                md_content,
                ron_content,
            } => {
                let domain = format!("behaviors/{name}");
                params
                    .pending_writes
                    .insert(&domain, md_content, ron_content);

                GenResponse::BehaviorsWritten {
                    name: name.clone(),
                    md_path: format!("behaviors/{name}.md"),
                    ron_path: format!("behaviors/{name}.ron"),
                }
            }
            GenCommand::WriteAudio {
                name,
                md_content,
                ron_content,
            } => {
                let domain = format!("audio/{name}");
                params
                    .pending_writes
                    .insert(&domain, md_content, ron_content);

                GenResponse::AudioWritten {
                    name: name.clone(),
                    md_path: format!("audio/{name}.md"),
                    ron_path: format!("audio/{name}.ron"),
                }
            }
            GenCommand::CheckDrift {
                domain,
                detail_level,
            } => {
                let world_dir = params
                    .current_world
                    .path
                    .clone()
                    .unwrap_or_else(|| params.workspace.path.join("skills").join("default"));
                match super::sync::check_drift(&world_dir) {
                    Ok(mut report) => {
                        if let Some(ref d) = domain {
                            report.domains.retain(|dd| dd.domain == *d);
                        }
                        params.generation_log.log(
                            "gen_check_drift",
                            &serde_json::json!({"domain": domain, "detail_level": detail_level}),
                            None,
                        );
                        for dd in &report.domains {
                            params.region_dirty_flags.clear(&dd.domain);
                        }
                        GenResponse::DriftReport(report)
                    }
                    Err(e) => GenResponse::Error { message: e },
                }
            }
            GenCommand::Sync {
                domain,
                source,
                preview,
                resolve_conflicts,
            } => {
                let world_dir = params
                    .current_world
                    .path
                    .clone()
                    .unwrap_or_else(|| params.workspace.path.join("skills").join("default"));
                match super::sync::apply_sync(
                    &world_dir,
                    &domain,
                    &source,
                    preview,
                    &resolve_conflicts,
                ) {
                    Ok(super::sync::SyncResult::Preview(changes)) => {
                        params.generation_log.log(
                            "gen_sync",
                            &serde_json::json!({"domain": domain, "source": source, "preview": true}),
                            None,
                        );
                        GenResponse::SyncPreview { domain, changes }
                    }
                    Ok(super::sync::SyncResult::Applied { files_updated }) => {
                        params.generation_log.log(
                            "gen_sync",
                            &serde_json::json!({"domain": domain, "source": source, "preview": false}),
                            None,
                        );
                        GenResponse::SyncApplied {
                            domain,
                            files_updated,
                        }
                    }
                    Err(e) => GenResponse::Error { message: e },
                }
            }

            // Tier 27: Multimodal Input (AI3)
            GenCommand::ImageToLayout {
                image,
                prompt,
                scale,
                style,
            } => {
                // Validate the image source exists (if it's a file path, not base64)
                let is_base64 = image.len() > 200 || image.starts_with("data:");
                if !is_base64 && !std::path::Path::new(&image).exists() {
                    GenResponse::Error {
                        message: format!("Image file not found: {}", image),
                    }
                } else {
                    let (scale_name, world_size) = match scale {
                        ImageLayoutScale::Small => ("small", [15.0_f32, 15.0]),
                        ImageLayoutScale::Medium => ("medium", [50.0, 50.0]),
                        ImageLayoutScale::Large => ("large", [150.0, 150.0]),
                    };
                    let style_name = match style {
                        ImageLayoutStyle::Match => "match",
                        ImageLayoutStyle::Blockout => "blockout",
                        ImageLayoutStyle::Stylized => "stylized",
                    };

                    // Build image analysis metadata
                    let analysis = serde_json::json!({
                        "source": if is_base64 { "base64" } else { &image },
                        "scale": scale_name,
                        "style": style_name,
                        "prompt": prompt,
                        "world_size": world_size,
                        "instructions": format!(
                            "Analyze the provided reference image and create a BlockoutSpec layout. \
                             Scale: {} (world size: {}x{}m). Style: {}. {}",
                            scale_name, world_size[0], world_size[1], style_name,
                            prompt.as_deref().unwrap_or("No additional guidance.")
                        ),
                        "reference_board_count": params.reference_board.entries.len(),
                    });

                    // Generate a layout plan from the image context
                    let plan = crate::worldgen::BlockoutSpec::from_prompt(
                        &format!(
                            "[Image-guided generation: {} scale, {} style] {}",
                            scale_name,
                            style_name,
                            prompt
                                .as_deref()
                                .unwrap_or("Generate layout from reference image")
                        ),
                        world_size,
                        None,
                    );

                    match serde_json::to_string_pretty(&plan) {
                        Ok(plan_json) => GenResponse::ImageLayoutAnalysis {
                            plan_json,
                            analysis_json: analysis.to_string(),
                        },
                        Err(e) => GenResponse::Error {
                            message: format!("Failed to serialize layout plan: {}", e),
                        },
                    }
                }
            }
            GenCommand::MatchStyle {
                image,
                scope,
                intensity,
                entities,
            } => {
                let is_base64 = image.len() > 200 || image.starts_with("data:");
                if !is_base64 && !std::path::Path::new(&image).exists() {
                    GenResponse::Error {
                        message: format!("Image file not found: {}", image),
                    }
                } else {
                    let scope_name = match scope {
                        StyleMatchScope::All => "all",
                        StyleMatchScope::Lighting => "lighting",
                        StyleMatchScope::Materials => "materials",
                        StyleMatchScope::Atmosphere => "atmosphere",
                    };

                    let entity_count = params.registry.all_names().count();
                    let targeted = entities.as_ref().map(|e| e.len()).unwrap_or(entity_count);

                    let changes = serde_json::json!({
                        "scope": scope_name,
                        "intensity": intensity,
                        "entities_targeted": targeted,
                        "source": if is_base64 { "base64" } else { &image },
                        "reference_board_count": params.reference_board.entries.len(),
                    });

                    GenResponse::StyleMatched {
                        changes_json: changes.to_string(),
                    }
                }
            }
            GenCommand::ReferenceBoard { action } => {
                let result = match action {
                    ReferenceBoardAction::Add {
                        image,
                        label,
                        weight,
                    } => {
                        let is_base64 = image.len() > 200 || image.starts_with("data:");
                        if !is_base64 && !std::path::Path::new(&image).exists() {
                            serde_json::json!({
                                "error": format!("Image file not found: {}", image),
                            })
                        } else if params.reference_board.entries.len() >= 8 {
                            serde_json::json!({
                                "error": "Maximum 8 references allowed. Remove existing references first.",
                            })
                        } else {
                            let label = label.unwrap_or_else(|| {
                                format!("reference_{}", params.reference_board.entries.len() + 1)
                            });
                            let image_path = if is_base64 {
                                "[base64 data]".to_string()
                            } else {
                                image.clone()
                            };
                            // Description will be filled by the LLM when it processes
                            // the image — for now store a placeholder
                            let description = format!(
                                "Reference image: {} (label: {}, weight: {:.1})",
                                if is_base64 { "inline data" } else { &image },
                                label,
                                weight
                            );
                            let ref_id = params.reference_board.add(
                                label.clone(),
                                weight,
                                description,
                                image_path,
                            );
                            serde_json::json!({
                                "ref_id": ref_id,
                                "label": label,
                                "weight": weight,
                                "active_references": params.reference_board.entries.len(),
                                "note": "Reference added. It will influence subsequent generation and evaluation calls."
                            })
                        }
                    }
                    ReferenceBoardAction::Remove { ref_id } => {
                        if params.reference_board.remove(&ref_id) {
                            serde_json::json!({
                                "removed": ref_id,
                                "active_references": params.reference_board.entries.len(),
                            })
                        } else {
                            serde_json::json!({
                                "error": format!("Reference '{}' not found", ref_id),
                            })
                        }
                    }
                    ReferenceBoardAction::List => {
                        let refs: Vec<_> = params
                            .reference_board
                            .entries
                            .iter()
                            .map(|e| {
                                serde_json::json!({
                                    "ref_id": e.ref_id,
                                    "label": e.label,
                                    "weight": e.weight,
                                    "description": e.description,
                                    "image_path": e.image_path,
                                })
                            })
                            .collect();
                        serde_json::json!({
                            "references": refs,
                            "count": refs.len(),
                        })
                    }
                    ReferenceBoardAction::Clear => {
                        let count = params.reference_board.entries.len();
                        params.reference_board.clear();
                        serde_json::json!({
                            "cleared": count,
                            "active_references": 0,
                        })
                    }
                };
                GenResponse::ReferenceBoardResult {
                    result_json: result.to_string(),
                }
            }
            GenCommand::PanoramaToWorld {
                image,
                prompt,
                generate_beyond,
            } => {
                use crate::worldgen::panorama;
                match panorama::load_panorama(&image) {
                    Err(e) => GenResponse::Error {
                        message: format!("{e:#}"),
                    },
                    Ok(img) => {
                        let analysis = panorama::analyze(&img);
                        let world_size = [80.0, 80.0];
                        let spec =
                            analysis.to_blockout(prompt.as_deref(), world_size, generate_beyond);
                        let region_count = spec.regions.len();
                        let landmarks = spec.regions.iter().flat_map(|r| &r.hero_slots).count();
                        let notes = format!(
                            "Layout planned from the panorama: {} regions ({} with landmarks), \
                             terrain {:?}, biome {:?}, sky {}, ground {}. Nothing is in the \
                             scene yet. A panorama has no depth, so regions sit on a ring \
                             {:.0} m from the viewpoint at the bearings where the skyline \
                             rises; heights follow the observed angles.",
                            region_count,
                            landmarks,
                            spec.terrain.terrain_type,
                            spec.palette.primary_biome,
                            panorama::hex(analysis.sky_color),
                            panorama::hex(analysis.ground_color),
                            panorama::RING_FRACTION * world_size[0] / 2.0,
                        );
                        let analysis_json = serde_json::to_string(&analysis).unwrap_or_default();
                        commands.insert_resource(crate::worldgen::CurrentBlockout { spec });
                        GenResponse::PanoramaWorldGenerated {
                            world_name: panorama_world_name(jiff::Timestamp::now()),
                            regions_planned: region_count,
                            spawn_point: [0.0, 1.7, 0.0],
                            analysis_json,
                            notes,
                        }
                    }
                }
            }
        };

        // Mark entities dirty and record undo history.
        match &response {
            GenResponse::Spawned { name, .. }
            | GenResponse::MeshSpawned { name, .. }
            | GenResponse::FoliageSpawned { name, .. } => {
                if let Some(bevy_ent) = params.registry.get_entity(name)
                    && let Some(id) = params.registry.get_id(bevy_ent)
                {
                    params.dirty_tracker.mark_dirty(id);
                    // Record undo: inverse of spawn is delete, the redo
                    // from the spawn as the frame has it.
                    if params.undo_stack.revision() == revision_before {
                        let we = snapshot_now(name, bevy_ent, id, &params, &pending);
                        params.undo_stack.record(
                            wt::EditOp::spawn(we),
                            wt::EditOp::delete(id),
                            None,
                        );
                        let npcs = npc_restores(&params, &pending, [(id, bevy_ent)]);
                        params.undo_stack.record_npcs(NpcRestores::new(), npcs);
                        let placed = kept_restores(&params, &pending, [(id, bevy_ent)]);
                        params.undo_stack.record_kept(KeptRestores::new(), placed);
                    }
                }
            }
            GenResponse::Modified { name }
            | GenResponse::BehaviorAdded { entity: name, .. }
            | GenResponse::BehaviorRemoved { entity: name, .. }
            | GenResponse::AudioEmitterSpawned { name }
            | GenResponse::TierSet { entity: name, .. }
            | GenResponse::RoleSet { entity: name, .. } => {
                if let Some(bevy_ent) = params.registry.get_entity(name)
                    && let Some(id) = params.registry.get_id(bevy_ent)
                {
                    params.dirty_tracker.mark_dirty(id);
                }
            }
            // A sky call changes the world's environment only when it sets
            // the ambient light; its fog is not saved.
            GenResponse::EnvironmentSet
            | GenResponse::CameraSet
            | GenResponse::SkySet {
                ambient: Some(_), ..
            } => {
                params.dirty_tracker.world_meta_dirty = true;
            }
            GenResponse::WorldSaved { .. } => {
                params.dirty_tracker.clear();
            }
            GenResponse::WorldLoaded { .. } => {
                params.dirty_tracker.clear();
                // History is restored in LoadWorld handler, not here
            }
            GenResponse::SceneCleared { .. } => {
                params.dirty_tracker.clear();
                params.undo_stack.reset(wt::EditHistory::new());
            }
            _ => {}
        }

        if reply {
            let _ = channel_res.channels.resp_tx.send(response);
        } else if let GenResponse::Error { message } = &response {
            tracing::warn!("{message}");
        } else {
            tracing::info!("{response:?}");
        }
        if sky_call {
            break;
        }
    }
    // What a placing tool drew from memory and no spawn took.
    params.pending_gltf.end_frame();
}

/// The most frames a screenshot waits for mesh files still loading.
const SCREENSHOT_LOAD_WAIT_FRAMES: u32 = 120;

/// Whether a screenshot is taken this frame: once its own frames are done
/// and no mesh file is still loading, or it has waited the most it waits
/// for one (an undo's respawn loads its file a few frames late).
fn screenshot_ready(remaining: &mut u32, load_frames: &mut u32, loading: bool) -> bool {
    if *remaining > 0 {
        *remaining -= 1;
        return false;
    }
    if loading && *load_frames < SCREENSHOT_LOAD_WAIT_FRAMES {
        *load_frames += 1;
        return false;
    }
    true
}

/// Process pending screenshots that need frame delays.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn process_pending_screenshots(
    channel_res: ResMut<GenChannelRes>,
    mut pending: ResMut<PendingScreenshots>,
    current_skill: Res<CurrentWorldSkill>,
    mut commands: Commands,
    cameras: Query<Entity, With<Camera>>,
    mut camera_transforms: Query<&mut Transform, With<Camera>>,
    registry: Res<NameRegistry>,
    material_handles: Query<&MeshMaterial3d<StandardMaterial>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    gen_entities: Query<(&GenEntity, &Transform), Without<Camera>>,
    offscreen: Res<super::offscreen::OffscreenRenderTarget>,
    pending_gltf: Res<PendingGltfLoads>,
    asset_server: Res<AssetServer>,
    children: Query<&Children>,
    not_drawn: Query<(), super::generated::NotDrawn>,
) {
    use bevy::render::view::screenshot::ScreenshotCaptured;

    let mut completed = Vec::new();
    let loading = pending_gltf.loading(&asset_server);

    for (i, screenshot) in pending.queue.iter_mut().enumerate() {
        if screenshot_ready(
            &mut screenshot.frames_remaining,
            &mut screenshot.load_frames,
            loading,
        ) {
            completed.push(i);
        }
    }

    // Process completed screenshots in reverse order to preserve indices
    for i in completed.into_iter().rev() {
        let screenshot_req = pending.queue.remove(i);

        // --- WG4.1: Apply entity highlight ---
        let mut original_emissive = ScreenshotGlow::default();
        if let Some(ref entity_name) = screenshot_req.highlight_entity
            && let Some(entity) = registry.get_entity(entity_name)
        {
            let [r, g, b, _] = screenshot_req.highlight_color;
            let glow = LinearRgba::new(r * 3.0, g * 3.0, b * 3.0, 1.0);
            if let Ok(mat_handle) = material_handles.get(entity) {
                if let Some(mut mat) = materials.get_mut(&mat_handle.0) {
                    original_emissive.root = Some((entity, mat.emissive));
                    mat.emissive = glow;
                }
            } else {
                // Drawn by the nodes of a file below it: each glows
                // through a copy of its material, which may be shared.
                let nodes = super::generated::drawn_nodes(
                    entity,
                    &children,
                    |e| not_drawn.contains(e),
                    |e| material_handles.contains(e),
                );
                for node in nodes {
                    let Ok(h) = material_handles.get(node) else {
                        continue;
                    };
                    let own = materials.get(&h.0).map(|m| m.emissive).unwrap_or_default();
                    if let Some(copy) = super::generated::glow_copy(&h.0, glow, &mut materials) {
                        original_emissive
                            .nodes
                            .push((node, h.0.clone(), copy.id(), own));
                        commands.entity(node).insert(MeshMaterial3d(copy));
                    }
                }
            }
        }

        // --- WG4.1: Reposition camera for angle preset ---
        let mut original_camera_transform: Option<Transform> = None;
        if !matches!(screenshot_req.camera_angle, ScreenshotCameraAngle::Current) {
            // Compute scene center and extent from all GenEntities
            let (scene_center, scene_extent) = compute_scene_bounds(&gen_entities);

            if let Ok(mut cam_tf) = camera_transforms.single_mut() {
                original_camera_transform = Some(*cam_tf);

                match screenshot_req.camera_angle {
                    ScreenshotCameraAngle::TopDown => {
                        let height = scene_extent * 2.0 + 20.0;
                        cam_tf.translation =
                            Vec3::new(scene_center.x, scene_center.y + height, scene_center.z);
                        cam_tf.look_at(scene_center, Vec3::NEG_Z);
                    }
                    ScreenshotCameraAngle::Isometric => {
                        let dist = scene_extent * 1.8 + 15.0;
                        cam_tf.translation = Vec3::new(
                            scene_center.x + dist * 0.707,
                            scene_center.y + dist * 0.707,
                            scene_center.z + dist * 0.707,
                        );
                        cam_tf.look_at(scene_center, Vec3::Y);
                    }
                    ScreenshotCameraAngle::Front => {
                        let dist = scene_extent * 1.5 + 10.0;
                        cam_tf.translation =
                            Vec3::new(scene_center.x, scene_center.y + 2.0, scene_center.z + dist);
                        cam_tf.look_at(scene_center, Vec3::Y);
                    }
                    ScreenshotCameraAngle::EntityFocus => {
                        // Frame the highlighted entity with 2x bounding distance
                        if let Some(ref ename) = screenshot_req.highlight_entity
                            && let Some(ent) = registry.get_entity(ename)
                            && let Ok((_, etf)) = gen_entities.get(ent)
                        {
                            let focus = etf.translation;
                            let dist = 8.0; // Reasonable framing distance
                            cam_tf.translation = Vec3::new(
                                focus.x + dist * 0.5,
                                focus.y + dist * 0.5,
                                focus.z + dist * 0.5,
                            );
                            cam_tf.look_at(focus, Vec3::Y);
                        }
                    }
                    ScreenshotCameraAngle::Current => {}
                }
            }
        }

        // Determine output path(s)
        let paths: Vec<PathBuf> = if let Some(ref explicit_path) = screenshot_req.path {
            // User specified a path
            let mut paths = vec![explicit_path.clone()];
            // Also save to skill folder if requested and skill exists
            if screenshot_req.save_to_skill
                && let Some(skill_folder) = current_skill.screenshots_folder()
            {
                let filename = explicit_path
                    .file_name()
                    .unwrap_or(std::ffi::OsStr::new("screenshot.png"));
                paths.push(skill_folder.join(filename));
            }
            paths
        } else if screenshot_req.save_to_skill {
            // No explicit path, save to skill folder
            if let Some(skill_folder) = current_skill.screenshots_folder() {
                vec![skill_folder.join(current_skill.screenshot_filename())]
            } else {
                // No skill folder, use temp
                vec![std::env::temp_dir().join(format!(
                    "localgpt_screenshot_{}.png",
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis()
                ))]
            }
        } else {
            // Fallback to temp
            vec![std::env::temp_dir().join(format!(
                "localgpt_screenshot_{}.png",
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis()
            ))]
        };

        // Capture the window, or the offscreen image the camera renders to
        // when there is no window (headless). The file is written, the view
        // restored and the tool answered only once the frame has rendered.
        let target = offscreen.screenshot();
        if cameras.iter().next().is_none() {
            restore_screenshot_view(
                &original_emissive,
                original_camera_transform,
                &material_handles,
                &mut materials,
                &mut camera_transforms,
                &mut commands,
            );
            let _ = channel_res.channels.resp_tx.send(GenResponse::Error {
                message: "No camera in the scene to take a screenshot with".into(),
            });
            continue;
        }
        let resp_tx = channel_res.channels.resp_tx.clone();
        commands.spawn(target).observe(
            move |captured: On<ScreenshotCaptured>,
                  mut commands: Commands,
                  material_handles: Query<&MeshMaterial3d<StandardMaterial>>,
                  mut materials: ResMut<Assets<StandardMaterial>>,
                  mut camera_transforms: Query<&mut Transform, With<Camera>>| {
                restore_screenshot_view(
                    &original_emissive,
                    original_camera_transform,
                    &material_handles,
                    &mut materials,
                    &mut camera_transforms,
                    &mut commands,
                );
                let response = match save_screenshot(&captured.image, &paths) {
                    Ok(()) => GenResponse::Screenshot {
                        image_path: paths[0].to_string_lossy().into_owned(),
                    },
                    Err(message) => GenResponse::Error { message },
                };
                let _ = resp_tx.send(response);
                commands.entity(captured.entity).despawn();
            },
        );
    }
}

/// What a screenshot's highlight changed: the entity's own material's
/// emissive, or the drawn nodes it swapped a glowing copy onto (each with
/// its own material, the copy's id and its own material's emissive).
#[derive(Clone, Default)]
struct ScreenshotGlow {
    root: Option<(Entity, LinearRgba)>,
    nodes: Vec<(
        Entity,
        Handle<StandardMaterial>,
        AssetId<StandardMaterial>,
        LinearRgba,
    )>,
}

/// Put back the camera and highlight a screenshot changed.
fn restore_screenshot_view(
    original_emissive: &ScreenshotGlow,
    original_camera_transform: Option<Transform>,
    material_handles: &Query<&MeshMaterial3d<StandardMaterial>>,
    materials: &mut Assets<StandardMaterial>,
    camera_transforms: &mut Query<&mut Transform, With<Camera>>,
    commands: &mut Commands,
) {
    if let Some((entity, orig_emissive)) = original_emissive.root
        && let Ok(mat_handle) = material_handles.get(entity)
        && let Some(mut mat) = materials.get_mut(&mat_handle.0)
    {
        mat.emissive = orig_emissive;
    }
    for (node, original, copy, own) in &original_emissive.nodes {
        match material_handles.get(*node) {
            Ok(h) if h.0.id() == *copy => {
                commands
                    .entity(*node)
                    .try_insert(MeshMaterial3d(original.clone()));
            }
            // A recolour replaced the glowing copy with one of its own,
            // glow and all: the node's own emissive goes on it instead.
            Ok(h) => {
                if let Some(mut m) = materials.get_mut(&h.0) {
                    m.emissive = *own;
                }
            }
            Err(_) => {}
        }
    }
    if let Some(orig_tf) = original_camera_transform
        && let Ok(mut cam_tf) = camera_transforms.single_mut()
    {
        *cam_tf = orig_tf;
    }
}

/// Write a captured frame to every path (PNG, alpha dropped as Bevy's
/// `save_to_disk` does, since HDR stores brightness there).
fn save_screenshot(image: &Image, paths: &[PathBuf]) -> Result<(), String> {
    let rgb = image
        .clone()
        .try_into_dynamic()
        .map_err(|e| format!("Screenshot has an unsupported format: {e}"))?
        .to_rgb8();
    for path in paths {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Cannot create {}: {e}", parent.display()))?;
        }
        rgb.save_with_format(path, image::ImageFormat::Png)
            .map_err(|e| format!("Cannot save screenshot to {}: {e}", path.display()))?;
    }
    Ok(())
}

/// Compute the center and max extent of all GenEntities in the scene.
fn compute_scene_bounds(
    gen_entities: &Query<(&GenEntity, &Transform), Without<Camera>>,
) -> (Vec3, f32) {
    let mut min = Vec3::splat(f32::MAX);
    let mut max = Vec3::splat(f32::MIN);
    let mut count = 0u32;

    for (_, tf) in gen_entities.iter() {
        let p = tf.translation;
        min = min.min(p);
        max = max.max(p);
        count += 1;
    }

    if count == 0 {
        return (Vec3::ZERO, 10.0);
    }

    let center = (min + max) * 0.5;
    let extent = (max - min).length() * 0.5;
    (center, extent.max(5.0))
}

/// Compute scene bounds from separate GenEntity and Transform queries.
fn compute_scene_bounds_from_entities(
    gen_entities: &Query<&GenEntity>,
    transforms: &Query<&Transform>,
) -> (Vec3, f32) {
    let mut min = Vec3::splat(f32::MAX);
    let mut max = Vec3::splat(f32::MIN);
    let mut count = 0u32;

    for entity in gen_entities.iter() {
        let _ = entity; // Just need to iterate entities with GenEntity
    }
    // Use the transform query to get positions
    for (entity, _gen) in gen_entities.iter().enumerate() {
        let _ = entity;
    }

    // Simplified: iterate all transforms (GenEntity has same entities)
    for tf in transforms.iter() {
        let p = tf.translation;
        min = min.min(p);
        max = max.max(p);
        count += 1;
    }

    if count == 0 {
        return (Vec3::ZERO, 50.0);
    }

    let center = (min + max) * 0.5;
    let extent = (max - min).length() * 0.5;
    (center, extent.max(10.0))
}

/// Process pending glTF loads that are waiting for the asset server.
pub(crate) fn process_pending_gltf_loads(
    channel_res: Res<GenChannelRes>,
    asset_server: Res<AssetServer>,
    mut pending: ResMut<PendingGltfLoads>,
    mut commands: Commands,
    mut registry: ResMut<NameRegistry>,
    placeholders: Query<Option<&GltfSource>, With<GenEntity>>,
) {
    let mut completed = Vec::new();

    for (i, load) in pending.queue.iter().enumerate() {
        if asset_server.is_loaded_with_dependencies(&load.handle) {
            completed.push(i);
        }
    }

    // Process completed loads in reverse order to preserve indices
    for i in completed.into_iter().rev() {
        let load = pending.queue.remove(i);

        // Spawn the scene with source tracking
        // WG6.3: If segment=true, the mesh will be decomposed into sub-objects
        // after the scene finishes loading. The segmentation data model is in
        // worldgen/segment.rs; actual mesh decomposition requires post-spawn
        // access to vertex/index buffers which happens in a deferred system.
        let _segment = load.segment;
        let scene = (
            WorldAssetRoot(load.handle.clone()),
            GltfSource::new(load.path.clone()),
        );
        match load.target {
            // A world load: fill the placeholder, already registered under
            // its name and id.
            Some(target) if placeholders.contains(target) => {
                // A world entity has its source, the record's, from its
                // spawn: only the scene goes in, and only while the source
                // is still this file — a later edit's file is the one to
                // draw, whichever finishes loading last.
                match placeholders.get(target).ok().flatten() {
                    Some(source) if source.path == load.path => {
                        commands.entity(target).insert(scene.0);
                    }
                    Some(_) => {
                        tracing::debug!(
                            "glTF '{}' loaded after its entity moved to another file",
                            load.path
                        );
                        continue;
                    }
                    None => {
                        commands.entity(target).insert(scene);
                    }
                }
            }
            // Its placeholder is gone — the scene was cleared or the world
            // rebuilt while the asset loaded. Nothing to put it in.
            Some(_) => {
                tracing::debug!("glTF '{}' loaded after its entity was removed", load.name);
                continue;
            }
            None => {
                let entity = commands.spawn(scene).id();
                registry.insert(load.name.clone(), entity);
            }
        }

        // Send response if this was a tool request (not a startup load)
        if load.send_response {
            let response = GenResponse::GltfLoaded {
                name: load.name,
                path: load.path,
            };
            let _ = channel_res.channels.resp_tx.send(response);
        }
    }
}

/// After a world's glTF scene spawns, Bevy's scene spawner creates child
/// entities with `Name` components (from glTF node names). This system
/// scans for those named entities, registers them in `NameRegistry`, and
/// applies the deferred behaviors and audio emitters.
#[allow(clippy::too_many_arguments)]
fn process_pending_world_setup(
    mut pending: ResMut<PendingWorldSetup>,
    mut registry: ResMut<NameRegistry>,
    mut next_entity_id: ResMut<NextEntityId>,
    mut commands: Commands,
    transforms: Query<&Transform>,
    mut behavior_state: ResMut<BehaviorState>,
    mut audio_engine: ResMut<audio::AudioEngine>,
    named_entities: Query<(Entity, &Name), Without<GenEntity>>,
) {
    let Some(ref mut setup) = pending.active else {
        return;
    };

    setup.frames_waited += 1;

    // Collect all entity names we need to find.
    let needed: std::collections::HashSet<String> = setup
        .behaviors
        .iter()
        .map(|(name, _)| name.clone())
        .chain(setup.emitters.iter().filter_map(|e| e.entity.clone()))
        .collect();

    if needed.is_empty() {
        pending.active = None;
        return;
    }

    // Scan for newly spawned named entities from the glTF scene.
    // These won't have GenEntity yet (Bevy scene spawner adds Name but not our marker).
    let mut found_count = 0;
    for (entity, name) in named_entities.iter() {
        let name_str = name.as_str();
        if needed.contains(name_str) && registry.get_entity(name_str).is_none() {
            let wid = next_entity_id.alloc();
            registry.insert_with_id(name_str.to_string(), entity, wid);
            commands.entity(entity).insert(GenEntity {
                entity_type: GenEntityType::Mesh,
                world_id: wid,
            });
            found_count += 1;
        }
    }

    // If no entities found yet and we haven't waited too long, try again next frame.
    if found_count == 0 && setup.frames_waited < 120 {
        return;
    }

    // Apply behaviors to now-registered entities.
    for (entity_name, behavior_defs) in &setup.behaviors {
        if let Some(entity) = registry.get_entity(entity_name) {
            let base_transform = transforms.get(entity).copied().unwrap_or_default();
            let instances: Vec<behaviors::BehaviorInstance> = behavior_defs
                .iter()
                .map(|def| behaviors::BehaviorInstance {
                    id: behavior_state.next_id(),
                    def: def.clone(),
                    base_position: base_transform.translation,
                    base_rotation: base_transform.rotation,
                    base_scale: base_transform.scale,
                })
                .collect();
            commands.entity(entity).insert(EntityBehaviors {
                behaviors: instances,
            });
        }
    }

    // Apply audio emitters (which reference entities by name for spatial attachment).
    for emitter_cmd in &setup.emitters {
        audio::handle_spawn_audio_emitter(
            emitter_cmd.clone(),
            &mut audio_engine,
            &mut commands,
            &mut registry,
            &mut next_entity_id,
            None,
        );
    }

    pending.active = None;
}

// ---------------------------------------------------------------------------
// Command handlers
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn handle_scene_info(
    revision: u64,
    registry: &NameRegistry,
    transforms: &Query<&Transform>,
    gen_entities: &Query<&GenEntity>,
    material_handles: &Query<&MeshMaterial3d<StandardMaterial>>,
    material_assets: &Assets<StandardMaterial>,
    parametric_shapes: &Query<&ParametricShape>,
    directional_lights: &Query<&DirectionalLight>,
    point_lights: &Query<&PointLight>,
    spot_lights: &Query<&SpotLight>,
    behaviors_query: &Query<&mut EntityBehaviors>,
    audio_engine: &audio::AudioEngine,
    tier_q: &Query<&crate::worldgen::PlacementTier>,
    role_q: &Query<&crate::worldgen::SemanticRole>,
    gltf_sources: &Query<&GltfSource>,
) -> GenResponse {
    let mut entities = Vec::new();

    for (name, entity) in registry.all_names() {
        let position = transforms
            .get(entity)
            .map(|t| t.translation.to_array())
            .unwrap_or_default();
        let scale = transforms
            .get(entity)
            .map(|t| t.scale.to_array())
            .unwrap_or([1.0, 1.0, 1.0]);
        let entity_type = gen_entities
            .get(entity)
            .map(|g| g.entity_type.as_str().to_string())
            .unwrap_or_else(|_| "unknown".to_string());

        let shape = parametric_shapes
            .get(entity)
            .ok()
            .map(|p| p.shape.kind().to_string());

        let color = material_handles
            .get(entity)
            .ok()
            .and_then(|h| material_assets.get(&h.0))
            .map(|mat| {
                let c = mat.base_color.to_srgba();
                [c.red, c.green, c.blue, c.alpha]
            })
            // Drawn by a mesh file: the colour an override gives its nodes.
            .or_else(|| {
                gltf_sources
                    .get(entity)
                    .ok()
                    .and_then(|s| s.node_overrides.iter().find_map(|o| o.color))
            });

        // Light type
        let light = if directional_lights.get(entity).is_ok() {
            Some("directional".to_string())
        } else if point_lights.get(entity).is_ok() {
            Some("point".to_string())
        } else if spot_lights.get(entity).is_ok() {
            Some("spot".to_string())
        } else {
            None
        };

        // Audio
        let audio = audio_engine
            .emitter_meta
            .get(name)
            .map(|m| m.sound_type.clone());

        // Behavior count
        let behaviors = behaviors_query.get(entity).ok().map(|b| b.behaviors.len());

        // Tier and role
        let tier = tier_q.get(entity).ok().map(|t| t.as_str().to_string());
        let role = role_q.get(entity).ok().map(|r| r.as_str().to_string());

        entities.push(EntitySummary {
            name: name.to_string(),
            entity_type,
            shape,
            position,
            scale,
            color,
            light,
            audio,
            behaviors,
            tier,
            role,
        });
    }

    GenResponse::SceneInfo(SceneInfoData {
        revision,
        entity_count: entities.len(),
        entities,
    })
}

#[allow(clippy::too_many_arguments)]
fn handle_entity_info(
    name: &str,
    registry: &NameRegistry,
    transforms: &Query<&Transform>,
    gen_entities: &Query<&GenEntity>,
    names_query: &Query<&Name>,
    children_query: &Query<&Children>,
    parent_query: &Query<&ChildOf>,
    visibility_query: &Query<&Visibility>,
    material_handles: &Query<&MeshMaterial3d<StandardMaterial>>,
    material_assets: &Assets<StandardMaterial>,
    behaviors_query: &Query<&mut EntityBehaviors>,
    parametric_shapes: &Query<&ParametricShape>,
    directional_lights: &Query<&DirectionalLight>,
    point_lights: &Query<&PointLight>,
    spot_lights: &Query<&SpotLight>,
    gltf_sources: &Query<&GltfSource>,
    audio_engine: &audio::AudioEngine,
) -> GenResponse {
    let Some(entity) = registry.get_entity(name) else {
        return GenResponse::Error {
            message: format!("Entity '{}' not found", name),
        };
    };

    let transform = transforms.get(entity).copied().unwrap_or_default();
    let euler = transform.rotation.to_euler(EulerRot::XYZ);

    let entity_type = gen_entities
        .get(entity)
        .map(|g| g.entity_type.as_str().to_string())
        .unwrap_or_else(|_| "unknown".to_string());

    let visible = visibility_query
        .get(entity)
        .map(|v| *v != Visibility::Hidden)
        .unwrap_or(true);

    let shape_name = parametric_shapes
        .get(entity)
        .ok()
        .map(|p| p.shape.kind().to_string());

    let (
        color,
        metallic,
        roughness,
        emissive,
        alpha_mode_str,
        unlit_val,
        double_sided_val,
        reflectance_val,
    ) = material_handles
        .get(entity)
        .ok()
        .and_then(|h| material_assets.get(&h.0))
        .map(|mat| {
            let c = mat.base_color.to_srgba();
            let e = mat.emissive;
            let emissive_arr = [e.red, e.green, e.blue, e.alpha];
            let has_emissive = emissive_arr.iter().any(|&v| v > 0.0);
            let am = match mat.alpha_mode {
                AlphaMode::Opaque => None,
                AlphaMode::Mask(cutoff) => Some(format!("mask({:.2})", cutoff)),
                AlphaMode::Blend => Some("blend".to_string()),
                AlphaMode::Add => Some("add".to_string()),
                AlphaMode::Multiply => Some("multiply".to_string()),
                _ => None,
            };
            (
                Some([c.red, c.green, c.blue, c.alpha]),
                Some(mat.metallic),
                Some(mat.perceptual_roughness),
                if has_emissive {
                    Some(emissive_arr)
                } else {
                    None
                },
                am,
                if mat.unlit { Some(true) } else { None },
                if mat.double_sided { Some(true) } else { None },
                if (mat.reflectance - 0.5).abs() > f32::EPSILON {
                    Some(mat.reflectance)
                } else {
                    None
                },
            )
        })
        .unwrap_or((None, None, None, None, None, None, None, None));
    // An entity drawn by a mesh file has no material of its own: its colour
    // is the one an override gives its file's nodes, if any.
    let color = color.or_else(|| {
        gltf_sources
            .get(entity)
            .ok()
            .and_then(|s| s.node_overrides.iter().find_map(|o| o.color))
    });

    let light_info = if let Ok(dl) = directional_lights.get(entity) {
        let c = dl.color.to_srgba();
        let dir = transform.forward().as_vec3().to_array();
        Some(LightInfoData {
            light_type: "directional".to_string(),
            color: [c.red, c.green, c.blue, c.alpha],
            intensity: dl.illuminance,
            shadows: dl.shadow_maps_enabled,
            direction: Some(dir),
            range: None,
            outer_angle: None,
            inner_angle: None,
        })
    } else if let Ok(pl) = point_lights.get(entity) {
        let c = pl.color.to_srgba();
        Some(LightInfoData {
            light_type: "point".to_string(),
            color: [c.red, c.green, c.blue, c.alpha],
            intensity: pl.intensity,
            shadows: pl.shadow_maps_enabled,
            direction: None,
            range: Some(pl.range),
            outer_angle: None,
            inner_angle: None,
        })
    } else if let Ok(sl) = spot_lights.get(entity) {
        let c = sl.color.to_srgba();
        let dir = transform.forward().as_vec3().to_array();
        Some(LightInfoData {
            light_type: "spot".to_string(),
            color: [c.red, c.green, c.blue, c.alpha],
            intensity: sl.intensity,
            shadows: sl.shadow_maps_enabled,
            direction: Some(dir),
            range: Some(sl.range),
            outer_angle: Some(sl.outer_angle),
            inner_angle: Some(sl.inner_angle),
        })
    } else {
        None
    };

    let children: Vec<String> = children_query
        .get(entity)
        .map(|ch| {
            ch.iter()
                .filter_map(|c| {
                    registry
                        .get_name(c)
                        .map(|s| s.to_string())
                        .or_else(|| names_query.get(c).ok().map(|n| n.to_string()))
                })
                .collect()
        })
        .unwrap_or_default();

    let parent = parent_query
        .get(entity)
        .ok()
        .and_then(|p| registry.get_name(p.parent()).map(|s| s.to_string()));

    let behavior_summaries: Vec<BehaviorSummary> = behaviors_query
        .get(entity)
        .ok()
        .map(|b| {
            b.behaviors
                .iter()
                .map(behaviors::behavior_to_summary)
                .collect()
        })
        .unwrap_or_default();

    GenResponse::EntityInfo(Box::new(EntityInfoData {
        name: name.to_string(),
        entity_id: registry
            .get_id(entity)
            .map(|id| id.0)
            .unwrap_or(entity.to_bits()),
        entity_type,
        shape: shape_name,
        position: transform.translation.to_array(),
        rotation_degrees: [
            euler.0.to_degrees(),
            euler.1.to_degrees(),
            euler.2.to_degrees(),
        ],
        scale: transform.scale.to_array(),
        color,
        metallic,
        roughness,
        emissive,
        alpha_mode: alpha_mode_str,
        unlit: unlit_val,
        double_sided: double_sided_val,
        reflectance: reflectance_val,
        visible,
        light: light_info,
        children,
        parent,
        mesh_asset: gltf_sources.get(entity).ok().map(|s| s.path.clone()),
        audio: audio_engine
            .emitter_meta
            .get(name)
            .map(|m| m.sound_type.clone()),
        behaviors: behavior_summaries,
    }))
}

fn handle_spawn_primitive(
    cmd: SpawnPrimitiveCmd,
    commands: &mut Commands,
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<StandardMaterial>>,
    registry: &mut ResMut<NameRegistry>,
    next_id: &mut ResMut<NextEntityId>,
    pending: &mut PendingEdits,
) -> GenResponse {
    if registry.contains_name(&cmd.name) {
        return GenResponse::Error {
            message: format!("Entity '{}' already exists", cmd.name),
        };
    }
    if let Some(parent) = &cmd.parent
        && !registry.contains_name(parent)
    {
        return GenResponse::Error {
            message: format!(
                "'{}': parent '{}' not found; nothing was spawned",
                cmd.name, parent
            ),
        };
    }

    // One mesh mapping for every app (localgpt-world-bevy).
    let shape = compat::shape_from_primitive(cmd.shape, &cmd.dimensions);
    let mesh = meshes.add(localgpt_world_bevy::shape_mesh(&shape));

    let mut std_mat = StandardMaterial {
        base_color: Color::srgba(cmd.color[0], cmd.color[1], cmd.color[2], cmd.color[3]),
        metallic: cmd.metallic,
        perceptual_roughness: cmd.roughness,
        emissive: bevy::color::LinearRgba::new(
            cmd.emissive[0],
            cmd.emissive[1],
            cmd.emissive[2],
            cmd.emissive[3],
        ),
        ..default()
    };
    if let Some(ref am_str) = cmd.alpha_mode {
        std_mat.alpha_mode = parse_alpha_mode(am_str);
    }
    if let Some(unlit) = cmd.unlit {
        std_mat.unlit = unlit;
    }
    let material = materials.add(std_mat);

    let rotation = Quat::from_euler(
        EulerRot::XYZ,
        cmd.rotation_degrees[0].to_radians(),
        cmd.rotation_degrees[1].to_radians(),
        cmd.rotation_degrees[2].to_radians(),
    );

    let transform = Transform {
        translation: Vec3::from_array(cmd.position),
        rotation,
        scale: Vec3::from_array(cmd.scale),
    };

    let wid = next_id.alloc();
    // The record this entity is saved from.
    let mut record = wt::WorldEntity::new(wid.0, &cmd.name);
    record.transform = wt::WorldTransform {
        position: cmd.position,
        rotation_degrees: cmd.rotation_degrees,
        scale: cmd.scale,
        visible: true,
    };
    record.shape = Some(shape.clone());
    record.material = Some(wt::MaterialDef {
        color: cmd.color,
        metallic: cmd.metallic,
        roughness: cmd.roughness,
        emissive: cmd.emissive,
        alpha_mode: cmd
            .alpha_mode
            .as_deref()
            .map(|s| localgpt_world_bevy::alpha_mode_def(parse_alpha_mode(s))),
        unlit: cmd.unlit,
        ..Default::default()
    });
    record.parent = cmd
        .parent
        .as_deref()
        .and_then(|p| registry.get_entity(p))
        .and_then(|p| registry.get_id(p));

    // Store the parametric shape so it survives save/load cycles.
    let parametric = ParametricShape { shape };

    let entity = commands
        .spawn((
            Mesh3d(mesh),
            MeshMaterial3d(material),
            transform,
            Name::new(cmd.name.clone()),
            GenEntity {
                entity_type: GenEntityType::Primitive,
                world_id: wid,
            },
            parametric,
            crate::terrain::TerrainFollower,
            super::extras::Authored::new(record.clone()),
        ))
        .id();

    // Handle parenting
    let parent = cmd.parent.as_deref().and_then(|p| registry.get_entity(p));
    if let Some(parent_entity) = parent {
        attach_to_parent(commands, entity, parent_entity);
    }
    register_spawned(
        registry,
        pending,
        cmd.name.clone(),
        entity,
        wid,
        transform,
        parent,
    );
    // The whole record, shape and material included, for an undo or redo
    // record or an edit later this frame.
    pending.spawns.insert(entity, record.clone());
    pending
        .records
        .insert(entity, super::extras::Authored::new(record));
    pending.followers.insert(entity);

    GenResponse::Spawned {
        name: cmd.name,
        entity_id: wid.0,
    }
}

/// Gate a batch edit: refuse it whole if the scene moved past the revision
/// the caller planned against, or if any item would fail. Batches either
/// apply every item or none.
fn check_batch(
    current_revision: u64,
    expected_revision: Option<u64>,
    problems: Vec<String>,
) -> Result<(), String> {
    if let Some(expected) = expected_revision
        && expected != current_revision
    {
        return Err(format!(
            "Scene changed since revision {expected} (now {current_revision}); \
             nothing was applied. Re-read the scene with gen_scene_info and retry."
        ));
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Batch rejected; nothing was applied:\n{}",
            problems.join("\n")
        ))
    }
}

fn validate_spawn_batch(entities: &[SpawnPrimitiveCmd], registry: &NameRegistry) -> Vec<String> {
    let mut problems = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for cmd in entities {
        if cmd.name.is_empty() {
            problems.push("An entity has an empty name".to_string());
        } else if registry.contains_name(&cmd.name) {
            problems.push(format!("'{}': entity already exists", cmd.name));
        } else if !seen.insert(cmd.name.as_str()) {
            problems.push(format!("'{}': name appears twice in the batch", cmd.name));
        }
        if let Some(parent) = &cmd.parent
            && !registry.contains_name(parent)
            && !seen.contains(parent.as_str())
        {
            problems.push(format!(
                "'{}': parent '{}' not found (it must exist or be spawned earlier in the batch)",
                cmd.name, parent
            ));
        }
    }
    problems
}

/// `parent_of` is each entity's parent as of the edits made so far this
/// frame; the batch's own parent changes count on top of it.
fn validate_modify_batch(
    entities: &[ModifyEntityCmd],
    registry: &NameRegistry,
    parent_of: impl Fn(Entity) -> Option<Entity>,
) -> Vec<String> {
    let mut problems = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut batch_parents = std::collections::HashMap::new();
    for cmd in entities {
        if let Some(parent) = &cmd.parent
            && let Some(entity) = registry.get_entity(&cmd.name)
        {
            let new = parent.as_deref().and_then(|p| registry.get_entity(p));
            if let Some(new) = new
                && let Some(problem) = parent_cycle(entity, new, registry, |e| {
                    batch_parents
                        .get(&e)
                        .copied()
                        .unwrap_or_else(|| parent_of(e))
                })
            {
                problems.push(problem);
            } else if (new.is_some() || parent.is_none()) && new != Some(entity) {
                // Not an entity made its own parent: refused below, and
                // counted, it would send a later item's walk in a loop.
                batch_parents.insert(entity, new);
            }
        }
        if !registry.contains_name(&cmd.name) {
            problems.push(format!("'{}': entity not found", cmd.name));
        }
        // Edits are deferred to the end of the frame, so a second edit of the
        // same entity would read stale state and silently undo the first.
        if !seen.insert(cmd.name.as_str()) {
            problems.push(format!(
                "'{}': appears twice in the batch; merge the edits into one item",
                cmd.name
            ));
        }
        if let Some(Some(parent)) = &cmd.parent {
            if parent == &cmd.name {
                problems.push(format!("'{}': cannot be its own parent", cmd.name));
            } else if !registry.contains_name(parent) {
                problems.push(format!("'{}': parent '{}' not found", cmd.name, parent));
            }
        }
    }
    problems
}

/// The parent an entity has as of the edits made so far this frame: one an
/// earlier edit gave it, else the scene's.
fn parent_now(
    entity: Entity,
    pending: &PendingEdits,
    parent_query: &Query<&ChildOf>,
) -> Option<Entity> {
    match pending.parents.get(&entity) {
        Some(&parent) => parent,
        None => parent_query.get(entity).ok().map(|c| c.parent()),
    }
}

/// The named entities whose nearest named ancestor is `entity`, as of this
/// frame: what a despawn of `entity` would take with it that a record
/// names.
fn registered_children(
    entity: Entity,
    registry: &NameRegistry,
    pending: &PendingEdits,
    parent_query: &Query<&ChildOf>,
) -> Vec<Entity> {
    registry
        .all_names()
        .map(|(_, e)| e)
        .filter(|&e| {
            let mut up = parent_now(e, pending, parent_query);
            while let Some(p) = up {
                if p == entity {
                    return true;
                }
                if registry.get_name(p).is_some() {
                    return false;
                }
                up = parent_now(p, pending, parent_query);
            }
            false
        })
        .collect()
}

/// Why `entity` cannot go under `parent`, if `parent` is inside it: the
/// hierarchy would loop. `parent_of` gives each entity's parent. An entity
/// made its own parent is refused before this, with its own message.
fn parent_cycle(
    entity: Entity,
    parent: Entity,
    registry: &NameRegistry,
    parent_of: impl Fn(Entity) -> Option<Entity>,
) -> Option<String> {
    if entity == parent {
        return None;
    }
    let mut cursor = Some(parent);
    let mut steps = 0usize;
    while let Some(e) = cursor {
        if e == entity {
            let name = |e| registry.get_name(e).unwrap_or("?").to_string();
            return Some(format!(
                "'{}': cannot go under '{}', which is inside it; nothing was changed",
                name(entity),
                name(parent)
            ));
        }
        // A loop already in the scene: stop rather than spin.
        steps += 1;
        if steps > 100_000 {
            return None;
        }
        cursor = parent_of(e);
    }
    None
}

fn validate_delete_batch(names: &[String], registry: &NameRegistry) -> Vec<String> {
    let mut problems = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for name in names {
        if !registry.contains_name(name) {
            problems.push(format!("'{name}': entity not found"));
        } else if !seen.insert(name.as_str()) {
            problems.push(format!("'{name}': appears twice in the batch"));
        }
    }
    problems
}

/// One entity edit, as `gen_modify_entity` and each item of
/// `gen_modify_batch` apply it: the scene, the behaviors' bases, an NPC's
/// wander centre or patrol and, on a new parent, the change of frame.
/// Answers the response and, when it applied, the entity before and after
/// for the undo history, with an NPC's walk before and after, which the
/// entity's record does not hold.
#[allow(clippy::type_complexity)]
fn modify_entity(
    cmd: &ModifyEntityCmd,
    params: &mut GenCommandParams,
    commands: &mut Commands,
    pending: &mut PendingEdits,
) -> (
    GenResponse,
    Option<(wt::WorldEntity, wt::WorldEntity)>,
    Option<(NpcRestore, NpcRestore)>,
) {
    // An entity nothing is named: said first, whatever else is wrong.
    if !params.registry.contains_name(&cmd.name) {
        return (
            GenResponse::Error {
                message: format!("Entity '{}' not found", cmd.name),
            },
            None,
            None,
        );
    }
    // A parent nothing is named: refused before anything is queued, or the
    // rest of the edit would apply and the reparent silently not.
    if let Some(Some(parent_name)) = &cmd.parent
        && !params.registry.contains_name(parent_name)
    {
        return (
            GenResponse::Error {
                message: format!(
                    "'{}': parent '{}' not found; nothing was changed",
                    cmd.name, parent_name
                ),
            },
            None,
            None,
        );
    }
    // Under one of its own descendants, counting the parents earlier edits
    // this frame gave: refused before anything is queued.
    if let Some(Some(parent_name)) = &cmd.parent
        && let Some(entity) = params.registry.get_entity(&cmd.name)
        && let Some(parent) = params.registry.get_entity(parent_name)
        && let Some(message) = parent_cycle(entity, parent, &params.registry, |e| {
            parent_now(e, pending, &params.parent_query)
        })
    {
        return (GenResponse::Error { message }, None, None);
    }
    // An NPC's walk before the edit, from its start: an earlier edit this
    // frame changed the component in place, so it holds what that left.
    let npc_before = params
        .registry
        .get_entity(&cmd.name)
        .and_then(|e| npc_restore(params, pending, e));
    // Snapshot before modify so we can undo, with what an earlier edit or
    // the spawn this frame set: the scene does not hold it yet.
    let pre_snapshot = params.registry.get_entity(&cmd.name).and_then(|e| {
        let id = params.registry.get_id(e)?;
        Some(snapshot_now(&cmd.name, e, id, params, pending))
    });
    // A material edit of an entity drawn by a mesh file goes into its
    // reference, resolved once here, so the scene, the record and the undo
    // entry agree and a new file is written once.
    let mesh_edit = match pre_snapshot
        .as_ref()
        .map(|record| resolve_mesh_edit(cmd, record, params))
        .transpose()
    {
        Ok(edit) => edit.flatten(),
        Err(message) => return (GenResponse::Error { message }, None, None),
    };
    // A new parent: the frames the behaviors' authored transform
    // moves between, read before the reparent is applied. The
    // old parent is one an earlier edit this frame set, if any.
    let reframe = cmd.parent.as_ref().and_then(|parent| {
        let entity = params.registry.get_entity(&cmd.name)?;
        let old = match pending.parents.get(&entity) {
            Some(&pending) => pending,
            None => params.parent_query.get(entity).ok().map(|c| c.parent()),
        };
        let new = match parent {
            Some(name) => Some(params.registry.get_entity(name)?),
            None => None,
        };
        Some((entity, old, new))
    });
    // The same parent, or none before and after, is no change of
    // frame: a round trip through it could only blur a transform.
    let change = reframe
        .filter(|(_, old, new)| old != new)
        .map(|(_, old, new)| {
            let frame = |parent: Option<Entity>| {
                parent
                    .map(|e| world_now(e, pending, &params.transforms, &params.parent_query))
                    .unwrap_or(GlobalTransform::IDENTITY)
            };
            ParentChange {
                old: frame(old),
                new: frame(new),
                parent: new.and_then(|e| params.registry.get_id(e)),
            }
        });
    // Where the entity was authored, which a patrol's shift is measured
    // from: the record, not the scene, which holds the pose a walk reached;
    // in the new parent's frame on a parent change, as the edit is.
    let authored_position = params
        .registry
        .get_entity(&cmd.name)
        .and_then(|e| {
            pending
                .records
                .get(&e)
                .or_else(|| params.authored.get(e).ok())
        })
        .map(|record| record.entity.transform.position)
        .or(pre_snapshot.as_ref().map(|s| s.transform.position))
        .map(Vec3::from_array)
        .unwrap_or(Vec3::ZERO);
    let authored_position = change.as_ref().map_or(authored_position, |change| {
        change.carry_point(authored_position)
    });
    let resp = handle_modify_entity(
        cmd.clone(),
        change.as_ref(),
        mesh_edit.as_ref(),
        commands,
        pending,
        &params.registry,
        &mut params.materials,
        &params.material_handles,
        &params.transforms,
        &params.authored,
    );
    // The mesh file's side of the edit: an override applied to the nodes
    // drawn now, or the new file loaded in place of the old.
    if let GenResponse::Modified { .. } = &resp
        && let Some(edit) = &mesh_edit
        && let Some(entity) = params.registry.get_entity(&cmd.name)
    {
        if edit.new_file {
            swap_mesh_asset(
                entity,
                &cmd.name,
                Some(&edit.mesh_asset),
                None,
                commands,
                &params.children_query,
                &params.not_drawn,
                &mut params.pending_gltf,
                &params.asset_server,
            );
        } else {
            commands
                .entity(entity)
                .insert(GltfSource::of(&edit.mesh_asset));
            params
                .pending_gltf
                .sources
                .insert(entity, Some(GltfSource::of(&edit.mesh_asset)));
            if !edit.mesh_asset.node_overrides.is_empty() {
                commands
                    .entity(entity)
                    .insert(localgpt_world_bevy::nodes::NodeOverrides(
                        edit.mesh_asset.node_overrides.clone(),
                    ));
            }
        }
    }
    // The parent a later edit of this entity in this frame reframes from.
    if let GenResponse::Modified { .. } = &resp
        && let Some((entity, _, new)) = reframe
    {
        pending.parents.insert(entity, new);
    }
    // Reparented: keep where the behaviors' authored pose is in the
    // world, as the entity's transform keeps its place, so they animate
    // about it in the new parent's frame.
    if let GenResponse::Modified { .. } = &resp
        && let Some((entity, _, _)) = reframe
        && let Some(change) = &change
    {
        behaviors::edit_frame_behaviors(
            entity,
            commands,
            &mut params.behaviors_query,
            &mut pending.behavior_inserts,
            |list| {
                for bi in list {
                    let base = Transform {
                        translation: bi.base_position,
                        rotation: bi.base_rotation,
                        scale: bi.base_scale,
                    };
                    let moved = change.carry(base);
                    bi.base_position = moved.translation;
                    bi.base_rotation = moved.rotation;
                    bi.base_scale = moved.scale;
                }
            },
        );
    }
    // And an NPC's wander centre and patrol points, which its walk reads in
    // its parent's frame as it reads its own transform.
    if let GenResponse::Modified { .. } = &resp
        && let Some((entity, _, _)) = reframe
        && let Some(change) = &change
        && let Some(npc_beh) = npc_walk(params, pending, entity)
    {
        match npc_beh {
            crate::character::npc::NpcBehavior::Wander {
                spawn_position,
                target_position,
                ..
            } => {
                *spawn_position = change.carry_point(*spawn_position);
                if let Some(target) = target_position {
                    *target = change.carry_point(*target);
                }
            }
            crate::character::npc::NpcBehavior::Patrol { points, .. } => {
                for pt in points.iter_mut() {
                    *pt = change.carry_point(*pt);
                }
            }
            _ => {}
        }
    }
    // GAP-P0-02/04: Update behavior anchors + NPC wander center
    // when entity position/scale changes
    if let GenResponse::Modified { .. } = &resp
        && let Some(entity) = params.registry.get_entity(&cmd.name)
        && (cmd.position.is_some() || cmd.rotation_degrees.is_some() || cmd.scale.is_some())
    {
        // Update the behaviors' authored transform from the
        // edit itself: the new transform is a deferred insert,
        // so the query still holds the pose the last tick left.
        // A component inserted earlier in the frame is in
        // `pending.behavior_inserts`, where the edit reaches it too.
        behaviors::edit_frame_behaviors(
            entity,
            commands,
            &mut params.behaviors_query,
            &mut pending.behavior_inserts,
            |list| {
                for bi in list {
                    if let Some(p) = cmd.position {
                        bi.base_position = Vec3::from_array(p);
                    }
                    if let Some(r) = cmd.rotation_degrees {
                        bi.base_rotation = Quat::from_euler(
                            EulerRot::XYZ,
                            r[0].to_radians(),
                            r[1].to_radians(),
                            r[2].to_radians(),
                        );
                    }
                    if let Some(s) = cmd.scale {
                        bi.base_scale = Vec3::from_array(s);
                    }
                }
            },
        );
        // Update NPC wander center / patrol waypoints, the
        // center from the edit, not the pose the walk left.
        if let Some(new_pos) = cmd.position
            && let Some(npc_beh) = npc_walk(params, pending, entity)
        {
            match npc_beh {
                crate::character::npc::NpcBehavior::Wander {
                    spawn_position,
                    target_position,
                    ..
                } => {
                    *spawn_position = Vec3::from_array(new_pos);
                    *target_position = None; // reset target
                }
                crate::character::npc::NpcBehavior::Patrol {
                    points,
                    current_index,
                    ..
                } => {
                    // Shift all patrol points by the move from where it
                    // was authored.
                    let delta = Vec3::from_array(new_pos) - authored_position;
                    for pt in points.iter_mut() {
                        *pt += delta;
                    }
                    *current_index = 0;
                }
                _ => {}
            }
        }
    }
    // An NPC spawned this frame: its walk is a deferred insert, so the
    // edit's change to it goes in after.
    if let GenResponse::Modified { .. } = &resp
        && let Some(e) = params.registry.get_entity(&cmd.name)
        && let Some(restore) = pending.npcs.get(&e)
    {
        commands.entity(e).insert(restore.behavior.clone());
    }
    let record = match (&resp, pre_snapshot) {
        (GenResponse::Modified { .. }, Some(old_we)) => {
            let mut new_we = old_we.clone();
            apply_modify_to_snapshot(&mut new_we, cmd, change.as_ref(), mesh_edit.as_ref());
            params.dirty_tracker.mark_dirty(old_we.id);
            // One spawned this frame is, from here, as this edit left it.
            if let Some(e) = params.registry.get_entity(&cmd.name)
                && let Some(spawned) = pending.spawns.get_mut(&e)
            {
                *spawned = new_we.clone();
            }
            Some((old_we, new_we))
        }
        _ => None,
    };
    let npc = match (&record, npc_before) {
        (Some(_), Some(before)) => params
            .registry
            .get_entity(&cmd.name)
            .and_then(|e| npc_restore(params, pending, e))
            .map(|after| (before, after)),
        _ => None,
    };
    // What a new mesh file keeps as something else is said in the answer.
    let resp = match (resp, mesh_edit) {
        (GenResponse::Modified { name }, Some(edit)) if !edit.notes.is_empty() => {
            GenResponse::MeshModified {
                name,
                notes: edit.notes,
            }
        }
        (resp, _) => resp,
    };
    (resp, record, npc)
}

/// An NPC's walk for an edit to change: the pending one for an NPC
/// spawned this frame, whose component is a deferred insert.
fn npc_walk<'a>(
    params: &'a mut GenCommandParams,
    pending: &'a mut PendingEdits,
    entity: Entity,
) -> Option<&'a mut crate::character::npc::NpcBehavior> {
    match pending.npcs.get_mut(&entity) {
        Some(restore) => Some(&mut restore.behavior),
        None => params
            .npc_behaviors
            .get_mut(entity)
            .ok()
            .map(|walk| walk.into_inner()),
    }
}

/// What the edits this frame set, whose commands are still deferred: the
/// queries hold the frame's start, so a second edit of the same entity
/// starts from these instead.
#[derive(Default)]
pub(crate) struct PendingEdits {
    parents: std::collections::HashMap<Entity, Option<Entity>>,
    transforms: std::collections::HashMap<Entity, Transform>,
    records: std::collections::HashMap<Entity, super::extras::Authored>,
    /// Each entity spawned this frame as the frame has it: what its spawn
    /// knew, with the edits after it applied. An undo or redo record of it
    /// is taken from this, since the scene holds none of it yet.
    spawns: std::collections::HashMap<Entity, wt::WorldEntity>,
    /// What makes an NPC spawned this frame one.
    npcs: std::collections::HashMap<Entity, NpcRestore>,
    /// Behaviors set this frame, whose component may be a deferred insert.
    behaviors: std::collections::HashMap<Entity, Vec<wt::BehaviorDef>>,
    /// The behavior components `gen_add_behavior` inserted this frame, which
    /// the query does not hold until the commands apply.
    behavior_inserts: std::collections::HashMap<Entity, Vec<behaviors::BehaviorInstance>>,
    /// Dialogues set this frame.
    dialogues: std::collections::HashMap<Entity, crate::character::DialogueTree>,
    /// The role, tier and blockout region set this frame (by `gen_set_role`,
    /// `gen_set_tier`, or a respawn putting them back), whose inserts are
    /// deferred.
    marks: std::collections::HashMap<Entity, KeptMarks>,
    /// What a placing tool made an entity this frame, by its spawn or by a
    /// respawn putting it back ([`insert_runtime`]), whose insert is
    /// deferred.
    placed: std::collections::HashMap<Entity, Placed>,
    /// The primitives made terrain followers this frame (by
    /// `gen_spawn_primitive` or a respawn putting it back), whose insert is
    /// deferred.
    followers: std::collections::HashSet<Entity>,
}

impl PendingEdits {
    /// An entity spawned this frame: the transform and parent its spawn
    /// gave it, which the queries do not hold until the commands apply.
    fn spawned(&mut self, entity: Entity, transform: Transform, parent: Option<Entity>) {
        self.transforms.insert(entity, transform);
        self.parents.insert(entity, parent);
    }
}

/// A new id and the name a tool gives what it places when the caller
/// names nothing: its kind and the id, so two placed entities never share
/// a name. An id whose name another entity already holds (one a caller
/// chose in the same form) is passed over, never taken.
fn placed_id(
    kind: &str,
    registry: &NameRegistry,
    next_id: &mut NextEntityId,
) -> (wt::EntityId, String) {
    loop {
        let id = next_id.alloc();
        let name = format!("{kind}_{}", id.0);
        if !registry.contains_name(&name) {
            return (id, name);
        }
    }
}

/// Spawn what a placing tool placed from its record, the way every respawn
/// spawns it (undo, redo, a load), and return the entity.
fn spawn_placed(
    record: wt::WorldEntity,
    params: &mut GenCommandParams,
    commands: &mut Commands,
    pending: &mut PendingEdits,
) -> Entity {
    let id = record.id;
    spawn_world_entities(
        std::slice::from_ref(&record),
        commands,
        &mut params.meshes,
        &mut params.materials,
        &mut params.registry,
        &mut params.next_entity_id,
        &mut params.behavior_state,
        &params.asset_server,
        &mut params.pending_gltf,
        None,
        Some(pending),
    );
    params
        .registry
        .get_entity_by_id(&id)
        .expect("a placed record is spawned under its id")
}

/// Write what a placing tool generated as a mesh file in the workspace's
/// store. An error says the file could not be written, and then nothing is
/// placed: an entity whose file no folder holds would load empty
/// everywhere.
fn write_generated(
    mesh: Mesh,
    layout: super::mesh_file::Layout,
    material: &StandardMaterial,
    params: &mut GenCommandParams,
) -> Result<super::generated::Written, String> {
    let store = params
        .pending_gltf
        .store()
        .map(Path::to_path_buf)
        .ok_or_else(|| "there is no workspace store for its mesh file".to_string())?;
    super::generated::write(
        mesh,
        layout,
        material,
        &store,
        &mut params.meshes,
        &mut params.materials,
    )
}

/// Spawn a placed entity drawn by the mesh file `written`, from `record`
/// with its reference set: drawn now from memory, and from the file by
/// every respawn.
fn spawn_generated(
    mut record: wt::WorldEntity,
    written: &super::generated::Written,
    params: &mut GenCommandParams,
    commands: &mut Commands,
    pending: &mut PendingEdits,
) -> Entity {
    record.mesh_asset = Some(written.mesh_asset.clone());
    params
        .pending_gltf
        .draw_now(record.id, written.drawn.clone());
    spawn_placed(record, params, commands, pending)
}

/// What a material edit makes of an entity drawn by a mesh file. A file's
/// bytes never change: a colour alone is an override on the file's
/// top-level nodes, and anything else is a new file, with the material
/// changed and the geometry kept byte for byte, while the old file stays
/// for undo.
#[derive(Clone, Debug)]
struct MeshEdit {
    /// The entity's reference after the edit.
    mesh_asset: wt::MeshAssetRef,
    /// Whether the edit wrote a new file, which the entity then loads.
    new_file: bool,
    /// What of the edit the new file keeps as something else, in words.
    notes: Vec<String>,
}

/// Whether the edit sets any material field.
fn edits_material(cmd: &ModifyEntityCmd) -> bool {
    cmd.color.is_some() || edits_more_than_colour(cmd)
}

/// Whether the edit sets a material field other than the colour.
fn edits_more_than_colour(cmd: &ModifyEntityCmd) -> bool {
    cmd.metallic.is_some()
        || cmd.roughness.is_some()
        || cmd.emissive.is_some()
        || cmd.alpha_mode.is_some()
        || cmd.unlit.is_some()
        || cmd.double_sided.is_some()
        || cmd.reflectance.is_some()
}

/// `base` with the material fields the edit sets.
fn edited_material(base: StandardMaterial, cmd: &ModifyEntityCmd) -> StandardMaterial {
    StandardMaterial {
        base_color: cmd
            .color
            .map(|c| Color::srgba(c[0], c[1], c[2], c[3]))
            .unwrap_or(base.base_color),
        metallic: cmd.metallic.unwrap_or(base.metallic),
        perceptual_roughness: cmd.roughness.unwrap_or(base.perceptual_roughness),
        emissive: cmd
            .emissive
            .map(|e| bevy::color::LinearRgba::new(e[0], e[1], e[2], e[3]))
            .unwrap_or(base.emissive),
        alpha_mode: cmd
            .alpha_mode
            .as_deref()
            .map(parse_alpha_mode)
            .unwrap_or(base.alpha_mode),
        unlit: cmd.unlit.unwrap_or(base.unlit),
        double_sided: cmd.double_sided.unwrap_or(base.double_sided),
        reflectance: cmd.reflectance.unwrap_or(base.reflectance),
        ..base
    }
}

/// A refusal's reason without its closing "nothing was changed", for an
/// answer that says what was changed in its own words.
fn refusal_reason(message: &str) -> &str {
    message
        .strip_suffix("; nothing was changed")
        .unwrap_or(message)
}

/// Whether the edit `cmd` sets the field a note of what a file keeps
/// otherwise is about: an edit names only what it changed.
fn note_is_edited(note: &super::mesh_file::Dropped, cmd: &ModifyEntityCmd) -> bool {
    use super::mesh_file::Dropped;
    match note {
        Dropped::AlphaAdd | Dropped::AlphaMultiply => cmd.alpha_mode.is_some(),
        Dropped::Reflectance(_) | Dropped::Clamped("reflectance", _) => cmd.reflectance.is_some(),
        Dropped::Colour(_) => cmd.color.is_some(),
        Dropped::Clamped("metallic", _) => cmd.metallic.is_some(),
        Dropped::Clamped("roughness", _) => cmd.roughness.is_some(),
        Dropped::Clamped(..) => true,
    }
}

/// The checks a material edit `cmd` of the entity recorded as `record`
/// must pass, none of which writes anything: its mesh file read; for a
/// colour alone, top-level nodes with names an override can give (in a
/// binary or a text glTF); for anything more, a binary glTF, the only kind
/// that can be rewritten, with one material and nothing the file reads
/// from beside itself, which its copy in the store would lose. The file's
/// bytes when the edit is one of a mesh file's material.
fn read_mesh_edit(
    cmd: &ModifyEntityCmd,
    record: &wt::WorldEntity,
    params: &GenCommandParams,
) -> Result<Option<Vec<u8>>, String> {
    use super::mesh_file;
    let Some(mesh) = &record.mesh_asset else {
        return Ok(None);
    };
    if !edits_material(cmd) {
        return Ok(None);
    }
    let path = params
        .pending_gltf
        .resolve(params.current_world.path.as_deref(), &mesh.path);
    let bytes = std::fs::read(&path).map_err(|e| {
        format!(
            "'{}': its mesh file '{}' cannot be read ({e}); nothing was changed",
            cmd.name, mesh.path
        )
    })?;
    // A text glTF is JSON; anything else that is not a binary glTF is a
    // file that is not what its name says, or is cut short.
    let glb = mesh_file::is_glb(&bytes);
    if !glb && serde_json::from_slice::<serde_json::Value>(&bytes).is_err() {
        return Err(format!(
            "'{}' is drawn by '{}', which is not a readable binary glTF, so it cannot be \
             rewritten; nothing was changed",
            cmd.name, mesh.path
        ));
    }
    if !edits_more_than_colour(cmd) {
        if mesh_file::top_node_names(&bytes).is_empty() {
            return Err(format!(
                "'{}': the top-level nodes of its mesh file '{}' have no names, so no \
                 override can recolour them; nothing was changed",
                cmd.name, mesh.path
            ));
        }
        return Ok(Some(bytes));
    }
    if !glb {
        return Err(format!(
            "'{}' is drawn by '{}', a text glTF: only a binary glTF (.glb) can be \
             rewritten, so only its colour can be changed; nothing was changed",
            cmd.name, mesh.path
        ));
    }
    let count = mesh_file::material_count(&bytes);
    if count != 1 {
        return Err(format!(
            "'{}' is drawn by a mesh file with {count} materials: only its colour can be \
             changed; nothing was changed",
            cmd.name
        ));
    }
    let outside = mesh_file::external_uris(&bytes);
    if !outside.is_empty() {
        return Err(format!(
            "'{}' is drawn by a mesh file that reads {} from beside itself, which a new \
             file would lose: only its colour can be changed; nothing was changed",
            cmd.name,
            outside.join(", ")
        ));
    }
    Ok(Some(bytes))
}

/// What the material edit `cmd` makes of the entity recorded as `record`:
/// none when it edits no material or the entity names no mesh file. What
/// [`read_mesh_edit`] refuses is refused, as is a new file that cannot be
/// written.
fn resolve_mesh_edit(
    cmd: &ModifyEntityCmd,
    record: &wt::WorldEntity,
    params: &GenCommandParams,
) -> Result<Option<MeshEdit>, String> {
    use super::mesh_file;
    let Some(bytes) = read_mesh_edit(cmd, record, params)? else {
        return Ok(None);
    };
    let Some(mesh) = &record.mesh_asset else {
        return Ok(None);
    };
    let mut next = mesh.clone();
    if !edits_more_than_colour(cmd) {
        let color = cmd.color.expect("a colour edit");
        for node in mesh_file::top_node_names(&bytes) {
            match next.node_overrides.iter_mut().find(|o| o.node == node) {
                Some(o) => o.color = Some(color),
                None => next.node_overrides.push(wt::NodeOverride {
                    node,
                    visible: None,
                    color: Some(color),
                }),
            }
        }
        return Ok(Some(MeshEdit {
            mesh_asset: next,
            new_file: false,
            notes: Vec::new(),
        }));
    }
    let mut dropped = Vec::new();
    let rewritten = mesh_file::rematerial(&bytes, |m| {
        let (file, lost) =
            mesh_file::FileMaterial::from_standard(&edited_material(m.to_standard(), cmd));
        // Only what the edit sets, so the rest of the file's material
        // stays as it is, to the bit.
        if cmd.color.is_some() {
            m.base_color = file.base_color;
        }
        if cmd.metallic.is_some() {
            m.metallic = file.metallic;
        }
        if cmd.roughness.is_some() {
            m.roughness = file.roughness;
        }
        if cmd.emissive.is_some() {
            m.emissive = file.emissive;
            m.emissive_strength = file.emissive_strength;
        }
        if cmd.alpha_mode.is_some() {
            m.alpha = file.alpha;
        }
        if cmd.unlit.is_some() {
            m.unlit = file.unlit;
        }
        if cmd.double_sided.is_some() {
            m.double_sided = file.double_sided;
        }
        if cmd.reflectance.is_some() {
            m.reflectance = file.reflectance;
        }
        dropped = lost
            .into_iter()
            .filter(|d| note_is_edited(d, cmd))
            .collect();
    })
    .map_err(|e| format!("'{}': {e}; nothing was changed", cmd.name))?;
    let store = params.pending_gltf.store().ok_or_else(|| {
        format!(
            "'{}': there is no workspace store for its new mesh file",
            cmd.name
        )
    })?;
    let file = mesh_file::store(&rewritten, store).map_err(|e| {
        format!(
            "'{}': its new mesh file could not be written ({e}); nothing was changed",
            cmd.name
        )
    })?;
    next.path = file.name;
    next.sha256 = Some(file.sha256);
    // A colour given with the rest is in the new file: no override
    // recolours it any more.
    if cmd.color.is_some() {
        for o in &mut next.node_overrides {
            o.color = None;
        }
        next.node_overrides.retain(|o| o.visible.is_some());
    }
    Ok(Some(MeshEdit {
        mesh_asset: next,
        new_file: true,
        notes: super::generated::dropped_notes(&dropped),
    }))
}

/// Whether overrides `next` can go over `now` on what is drawn with no
/// reload: overrides only set what they name, so every node `now` sets
/// something on must keep an override that sets the same fields.
fn overrides_cover(now: &[wt::NodeOverride], next: &[wt::NodeOverride]) -> bool {
    now.iter().all(|o| {
        next.iter().any(|n| {
            n.node == o.node
                && (o.color.is_none() || n.color.is_some())
                && (o.visible.is_none() || n.visible.is_some())
        })
    })
}

/// Draw `entity` by another mesh file, or by none: the old scene's nodes
/// go (world entities and a label under it stay), with what said it drew
/// one, and the new file's scene fills it once the asset server has it,
/// recoloured by the reference's overrides. The same file with overrides
/// that cover the ones it has is only recoloured, with no reload;
/// `current` is the entity's source as a query shows it, which a swap
/// earlier this frame overrules.
#[allow(clippy::too_many_arguments)]
pub(crate) fn swap_mesh_asset(
    entity: Entity,
    name: &str,
    mesh: Option<&wt::MeshAssetRef>,
    current: Option<&GltfSource>,
    commands: &mut Commands,
    children: &Query<&Children>,
    not_drawn: &Query<(), super::generated::NotDrawn>,
    pending_gltf: &mut PendingGltfLoads,
    asset_server: &AssetServer,
) {
    let current = pending_gltf.source_now(entity, current);
    pending_gltf
        .sources
        .insert(entity, mesh.map(GltfSource::of));
    if let (Some(mesh), Some(current)) = (mesh, &current)
        && mesh.path == current.path
        && overrides_cover(&current.node_overrides, &mesh.node_overrides)
    {
        // Overrides only add to what is drawn; taking one away needs the
        // file's own back, which a reload gives.
        commands.entity(entity).insert(GltfSource::of(mesh));
        if !mesh.node_overrides.is_empty() {
            commands
                .entity(entity)
                .insert(localgpt_world_bevy::nodes::NodeOverrides(
                    mesh.node_overrides.clone(),
                ));
        }
        return;
    }
    // A newer file replaces whatever was on its way for this entity.
    pending_gltf.cancel_fills(entity);
    if let Some(node) = pending_gltf.drawn_nodes.remove(&entity) {
        commands.entity(node).despawn();
    }
    if let Ok(kids) = children.get(entity) {
        for kid in kids.iter().filter(|k| !not_drawn.contains(*k)) {
            commands.entity(kid).despawn();
        }
    }
    // With the mesh goes what said it was one, so a save does not project
    // the old file back, and an override still waiting for the old file's
    // nodes, which would recolour the new one.
    commands.entity(entity).remove::<(
        Mesh3d,
        MeshMaterial3d<StandardMaterial>,
        bevy::world_serialization::WorldAssetRoot,
        GltfSource,
        localgpt_world_bevy::nodes::NodeOverrides,
    )>();
    let Some(mesh) = mesh else {
        return;
    };
    // The new source at once, so a snapshot before the file loads keeps it.
    commands.entity(entity).insert(GltfSource::of(mesh));
    let path = pending_gltf.resolve(None, &mesh.path);
    if path.exists() {
        pending_gltf.used(&path);
        let asset_path = path.to_string_lossy().trim_start_matches('/').to_string();
        let handle = asset_server.load::<WorldAsset>(format!("{asset_path}#Scene0"));
        pending_gltf.fill(handle, name, &mesh.path, entity);
        if !mesh.node_overrides.is_empty() {
            commands
                .entity(entity)
                .insert(localgpt_world_bevy::nodes::NodeOverrides(
                    mesh.node_overrides.clone(),
                ));
        }
    } else {
        tracing::warn!(
            "Mesh asset '{}' not found; the entity stays empty",
            mesh.path
        );
    }
}

/// A record placed at `at`, with nothing else yet.
fn placed_record(id: wt::EntityId, name: &str, at: Vec3) -> wt::WorldEntity {
    let mut record = wt::WorldEntity::new(id.0, name);
    record.transform.position = at.to_array();
    record
}

/// What a terrain's parameters record about it.
fn terrain_component(p: &crate::terrain::TerrainParams) -> crate::terrain::Terrain {
    crate::terrain::Terrain {
        size: p.size,
        resolution: p.resolution,
        height_scale: p.height_scale,
        noise_type: p.noise_type,
        noise_frequency: p.noise_frequency,
        noise_octaves: p.noise_octaves,
        seed: p.resolved_seed(),
    }
}

/// Whether a plane of `size` (x, z) is within what the format lets a shape
/// be: a half-extent of at most 200 m, so a side of at most 400 m. Water
/// or a flat terrain wider than that is a mesh file, which is not held to
/// it.
pub(crate) fn fits_plane(size: Vec2) -> bool {
    fits_shape(&[size.x, size.y])
}

/// Whether a shape with these sides is within what the format lets a
/// shape be: a half-extent of at most 200 m on each.
fn fits_shape(sides: &[f32]) -> bool {
    let most = wt::WorldLimits::default().max_entity_extent;
    sides.iter().all(|s| s / 2.0 <= most)
}

/// The answer's words for an entity placed as a mesh file because it is
/// wider than a shape may be.
fn too_wide_note(name: &str, sides: &[f32]) -> String {
    let sides: Vec<String> = sides.iter().map(|s| format!("{s}")).collect();
    format!(
        "'{name}' ({} m) is a mesh file: a side over 400 m is wider than the format lets \
         a shape be",
        sides.join(" × ")
    )
}

/// Place a blockout volume: the format's box, or, with a side over
/// 400 m, a mesh file of the same box, which `notes` then names.
#[allow(clippy::too_many_arguments)]
fn place_blockout_box(
    id: wt::EntityId,
    name: &str,
    at: Vec3,
    size: [f32; 3],
    color: Color,
    params: &mut GenCommandParams,
    commands: &mut Commands,
    pending: &mut PendingEdits,
    notes: &mut Vec<String>,
) -> Result<Entity, String> {
    if fits_shape(&size) {
        let record = blockout_box(id, name, at, size, color);
        return Ok(spawn_placed(record, params, commands, pending));
    }
    let material = StandardMaterial {
        base_color: color,
        alpha_mode: AlphaMode::Blend,
        unlit: true,
        ..default()
    };
    let written = write_generated(
        Mesh::from(Cuboid::new(size[0], size[1], size[2])),
        super::mesh_file::Layout::Single,
        &material,
        params,
    )?;
    notes.push(too_wide_note(name, &size));
    Ok(spawn_generated(
        placed_record(id, name, at),
        &written,
        params,
        commands,
        pending,
    ))
}

/// A flat terrain: the format's plane at its position, in its colour.
fn spawn_flat_terrain(
    id: wt::EntityId,
    name: &str,
    p: &crate::terrain::TerrainParams,
    color: Color,
    params: &mut GenCommandParams,
    commands: &mut Commands,
    pending: &mut PendingEdits,
) -> Entity {
    let c = color.to_srgba();
    let mut record = wt::WorldEntity::new(id.0, name);
    record.transform.position = p.position.to_array();
    record.shape = Some(wt::Shape::Plane {
        x: p.size.x,
        z: p.size.y,
    });
    record.material = Some(wt::MaterialDef {
        color: [c.red, c.green, c.blue, c.alpha],
        roughness: 0.9,
        ..Default::default()
    });
    spawn_placed(record, params, commands, pending)
}

/// A blockout volume: the format's box, translucent and unlit.
fn blockout_box(
    id: wt::EntityId,
    name: &str,
    at: Vec3,
    size: [f32; 3],
    color: Color,
) -> wt::WorldEntity {
    let c = color.to_srgba();
    let mut record = wt::WorldEntity::new(id.0, name);
    record.transform.position = at.to_array();
    record.shape = Some(wt::Shape::Cuboid {
        x: size[0],
        y: size[1],
        z: size[2],
    });
    record.material = Some(wt::MaterialDef {
        color: [c.red, c.green, c.blue, c.alpha],
        alpha_mode: Some(wt::AlphaModeDef::Blend),
        unlit: Some(true),
        ..Default::default()
    });
    record
}

/// Register a named entity spawned this frame, and record the transform
/// and parent its spawn gave it, which a later edit in the frame reads:
/// every tool that registers a placed entity goes through here.
pub(crate) fn register_spawned(
    registry: &mut NameRegistry,
    pending: &mut PendingEdits,
    name: String,
    entity: Entity,
    id: wt::EntityId,
    transform: Transform,
    parent: Option<Entity>,
) {
    let mut record = wt::WorldEntity::new(id.0, &name);
    record.transform = world_transform(&transform);
    record.parent = parent.and_then(|p| registry.get_id(p));
    pending.spawns.insert(entity, record);
    registry.insert_with_id(name, entity, id);
    pending.spawned(entity, transform, parent);
}

/// A transform as the format holds it.
fn world_transform(t: &Transform) -> wt::WorldTransform {
    let (x, y, z) = t.rotation.to_euler(EulerRot::XYZ);
    wt::WorldTransform {
        position: t.translation.to_array(),
        rotation_degrees: [x.to_degrees(), y.to_degrees(), z.to_degrees()],
        scale: t.scale.to_array(),
        visible: true,
    }
}

/// An entity as the frame has it, for an undo or redo record: one spawned
/// this frame from what its spawn knew and the edits after it, since the
/// scene holds none of it until the commands apply; any other from the
/// scene, with the transform, parent and mesh file edits this frame set. Behaviors
/// set this frame count either way.
fn snapshot_now(
    name: &str,
    entity: Entity,
    id: wt::EntityId,
    params: &GenCommandParams,
    pending: &PendingEdits,
) -> wt::WorldEntity {
    let mut we = match pending.spawns.get(&entity) {
        Some(spawned) => spawned.clone(),
        None => {
            let mut we = snapshot_entity(name, entity, id, &snap_queries!(params));
            if let Some(record) = pending.records.get(&entity) {
                we.transform = record.entity.transform.clone();
            } else if let Some(t) = pending.transforms.get(&entity) {
                let visible = we.transform.visible;
                we.transform = world_transform(t);
                we.transform.visible = visible;
            }
            if let Some(&parent) = pending.parents.get(&entity) {
                we.parent = parent.and_then(|p| params.registry.get_id(p));
            }
            // A mesh file an edit set this frame, which the query does not
            // see yet.
            if let Some(source) = params.pending_gltf.sources.get(&entity) {
                we.mesh_asset = source.as_ref().map(GltfSource::mesh_asset);
            }
            we
        }
    };
    if let Some(behaviors) = pending.behaviors.get(&entity) {
        we.behaviors = behaviors.clone();
    }
    we
}

/// Where an entity is in the world as of the edits and spawns this frame:
/// its transform composed up its chain of parents, each read from the
/// pending map first. The global transforms are the last propagation's,
/// identity for an entity spawned this frame.
fn world_now(
    entity: Entity,
    pending: &PendingEdits,
    transforms: &Query<&Transform>,
    parent_query: &Query<&ChildOf>,
) -> GlobalTransform {
    let mut chain = vec![entity];
    while let Some(parent) = parent_now(chain[chain.len() - 1], pending, parent_query) {
        // A loop already in the scene: stop rather than spin.
        if chain.len() > 100_000 || chain.contains(&parent) {
            break;
        }
        chain.push(parent);
    }
    chain
        .iter()
        .rev()
        .fold(GlobalTransform::IDENTITY, |world, e| {
            // An edit's or a spawn's this frame, then the record of one an
            // undo or redo respawned this frame, then the scene's.
            let local = pending
                .transforms
                .get(e)
                .copied()
                .or_else(|| {
                    pending
                        .spawns
                        .get(e)
                        .map(|we| localgpt_world_bevy::transform(&we.transform))
                })
                .or_else(|| transforms.get(*e).ok().copied())
                .unwrap_or_default();
            world.mul_transform(local)
        })
}

/// A parent edit that changes the parent: the old and the new parent's
/// global transforms (identity for none), read before the edit applies,
/// and the new parent's id.
struct ParentChange {
    old: GlobalTransform,
    new: GlobalTransform,
    parent: Option<wt::EntityId>,
}

impl ParentChange {
    /// A transform local to the old parent, as the same place in the world
    /// local to the new one.
    fn carry(&self, local: Transform) -> Transform {
        self.old.mul_transform(local).reparented_to(&self.new)
    }

    /// A point in the old parent's frame, in the new one's.
    fn carry_point(&self, point: Vec3) -> Vec3 {
        self.new
            .affine()
            .inverse()
            .transform_point3(self.old.transform_point(point))
    }

    /// The same for a record's transform.
    fn carry_record(&self, t: &mut wt::WorldTransform) {
        let [x, y, z] = t.rotation_degrees.map(f32::to_radians);
        let moved = self.carry(Transform {
            translation: Vec3::from_array(t.position),
            rotation: Quat::from_euler(EulerRot::XYZ, x, y, z),
            scale: Vec3::from_array(t.scale),
        });
        let (x, y, z) = moved.rotation.to_euler(EulerRot::XYZ);
        t.position = moved.translation.to_array();
        t.rotation_degrees = [x.to_degrees(), y.to_degrees(), z.to_degrees()];
        t.scale = moved.scale.to_array();
    }
}

/// Apply an edit to the scene and the entity's record. With a parent
/// change, the edit's position, rotation and scale are local to the new
/// parent, as a spawn's and the saved record's are; what it leaves alone
/// keeps its place in the world.
#[allow(clippy::too_many_arguments)]
fn handle_modify_entity(
    cmd: ModifyEntityCmd,
    change: Option<&ParentChange>,
    mesh_edit: Option<&MeshEdit>,
    commands: &mut Commands,
    pending: &mut PendingEdits,
    registry: &NameRegistry,
    materials: &mut ResMut<Assets<StandardMaterial>>,
    material_handles: &Query<&MeshMaterial3d<StandardMaterial>>,
    transforms: &Query<&Transform>,
    authored: &Query<&super::extras::Authored>,
) -> GenResponse {
    let Some(entity) = registry.get_entity(&cmd.name) else {
        return GenResponse::Error {
            message: format!("Entity '{}' not found", cmd.name),
        };
    };
    if cmd.parent.as_ref().and_then(|p| p.as_deref()) == Some(cmd.name.as_str()) {
        return GenResponse::Error {
            message: format!("'{}': cannot be its own parent", cmd.name),
        };
    }

    let mut entity_commands = commands.entity(entity);

    // Update transform
    if cmd.position.is_some()
        || cmd.rotation_degrees.is_some()
        || cmd.scale.is_some()
        || change.is_some()
    {
        let current = pending
            .transforms
            .get(&entity)
            .copied()
            .or_else(|| transforms.get(entity).ok().copied())
            .unwrap_or_default();
        let current = change.map_or(current, |change| change.carry(current));
        let new_transform = Transform {
            translation: cmd
                .position
                .map(Vec3::from_array)
                .unwrap_or(current.translation),
            rotation: cmd
                .rotation_degrees
                .map(|r| {
                    Quat::from_euler(
                        EulerRot::XYZ,
                        r[0].to_radians(),
                        r[1].to_radians(),
                        r[2].to_radians(),
                    )
                })
                .unwrap_or(current.rotation),
            scale: cmd.scale.map(Vec3::from_array).unwrap_or(current.scale),
        };
        entity_commands.insert(new_transform);
        pending.transforms.insert(entity, new_transform);
    }

    // Update material if any material properties changed. An entity drawn
    // by a mesh file takes the edit in its reference instead (`MeshEdit`),
    // which the caller applies: a material on its root would draw nothing.
    if edits_material(&cmd) && mesh_edit.is_none() {
        // Get current material properties as defaults
        let base = material_handles
            .get(entity)
            .ok()
            .and_then(|h| materials.get(&h.0))
            .cloned()
            .unwrap_or_default();
        let new_material = materials.add(edited_material(base, &cmd));
        entity_commands.insert(MeshMaterial3d(new_material));
    }

    // Update visibility
    if let Some(visible) = cmd.visible {
        entity_commands.insert(if visible {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
    }

    // Update parent. The transform above is already local to it: a
    // reparent in place would recompute it from the stale global one and
    // drop the edit.
    if let Some(parent_opt) = &cmd.parent {
        match parent_opt {
            Some(parent_name) => {
                if let Some(parent_entity) = registry.get_entity(parent_name) {
                    commands.entity(entity).insert(ChildOf(parent_entity));
                }
            }
            None => {
                commands.entity(entity).remove::<ChildOf>();
            }
        }
    }

    // Keep the record in step: saving and undo read it.
    if let Some(record) = pending
        .records
        .get(&entity)
        .or_else(|| authored.get(entity).ok())
    {
        let mut record = record.clone();
        apply_modify_to_snapshot(&mut record.entity, &cmd, change, mesh_edit);
        commands.entity(entity).insert(record.clone());
        pending.records.insert(entity, record);
    }

    GenResponse::Modified { name: cmd.name }
}

/// `gen_define_creation`: turn named entities, with everything under them,
/// into a reusable creation; with `replace`, the originals become its first
/// instance, in the same place.
fn handle_define_creation(
    cmd: DefineCreationCmd,
    params: &mut GenCommandParams,
    commands: &mut Commands,
    pending: &mut PendingEdits,
) -> GenResponse {
    let error = |message: String| GenResponse::Error { message };
    if params.creation_library.by_name(&cmd.name).is_some() {
        return error(format!("A creation named '{}' already exists", cmd.name));
    }
    if cmd.entities.is_empty() {
        return error("List the entities the creation is made of".into());
    }
    let mut listed = Vec::new();
    for name in &cmd.entities {
        match params.registry.get_entity(name) {
            Some(e) => listed.push(e),
            None => return error(format!("Entity '{name}' not found")),
        }
    }
    // Under a listed entity as of this frame: a parent an edit earlier in
    // the frame gave it counts.
    let under_listed = |mut e: Entity| {
        for _ in 0..64 {
            let Some(parent) = parent_now(e, pending, &params.parent_query) else {
                return false;
            };
            e = parent;
            if listed.contains(&e) {
                return true;
            }
        }
        false
    };
    // The named entities, then everything under them (by id, so the
    // definition comes out the same every time).
    let mut members: Vec<(String, Entity, wt::EntityId)> = Vec::new();
    for &e in &listed {
        if let (Some(name), Some(id)) = (params.registry.get_name(e), params.registry.get_id(e))
            && !members.iter().any(|(_, m, _)| *m == e)
        {
            members.push((name.to_string(), e, id));
        }
    }
    let mut below: Vec<(String, Entity, wt::EntityId)> = params
        .registry
        .all_names()
        .filter(|(_, e)| !listed.contains(e) && under_listed(*e))
        .filter_map(|(name, e)| Some((name.to_string(), e, params.registry.get_id(e)?)))
        .collect();
    below.sort_by_key(|(_, _, id)| id.0);
    members.extend(below);
    if let Some((name, _, _)) = members.iter().find(|(_, e, _)| {
        params
            .authored
            .get(*e)
            .is_ok_and(|a| a.entity.instance_of.is_some() || a.part_of.is_some())
    }) {
        return error(format!(
            "'{name}' is already an instance or part of one; creations don't nest"
        ));
    }

    // As the frame has them: one spawned this frame is what its spawn set,
    // its mesh file included, which the scene does not hold yet.
    let snapshots: Vec<wt::WorldEntity> = members
        .iter()
        .map(|(name, e, id)| snapshot_now(name, *e, *id, params, pending))
        .collect();
    let id = params.creation_library.next_id();
    let (def, origin) =
        super::extras::creation_from(&cmd.name, id, cmd.category.as_deref(), &snapshots);
    let parts = def.parts.iter().map(|p| p.name.to_string()).collect();
    params.creation_library.creations.push(def.clone());

    let mut instance = None;
    if cmd.replace {
        let name = cmd
            .instance_name
            .unwrap_or_else(|| format!("{}_1", cmd.name));
        if params.registry.contains_name(&name) && !members.iter().any(|(n, _, _)| *n == name) {
            return error(format!("An entity named '{name}' already exists"));
        }
        let entities: Vec<(wt::EntityId, Entity)> =
            members.iter().map(|(_, e, id)| (*id, *e)).collect();
        let kept = Removed::of(params, pending, &entities);
        for (name, _, id) in &members {
            params.registry.remove_by_name(name);
            params.dirty_tracker.mark_dirty(*id);
        }
        for &e in listed.iter().filter(|e| !under_listed(**e)) {
            commands.entity(e).despawn();
        }
        let place = wt::WorldTransform {
            position: origin,
            ..Default::default()
        };
        let added = match spawn_instance(&name, &def, place, Vec::new(), params, commands, pending)
        {
            Ok(added) => added,
            Err(message) => return error(message),
        };
        // Undo puts the originals back (the creation stays defined).
        record_replace(params, snapshots, added, kept);
        instance = Some(name);
    }
    GenResponse::CreationDefined {
        name: cmd.name,
        parts,
        instance,
    }
}

/// Spawn an instance of `def` named `name`: the instance entity, then its
/// parts, expanded as every renderer expands them.
fn spawn_instance(
    name: &str,
    def: &wt::CreationDef,
    place: wt::WorldTransform,
    overrides: Vec<wt::PartOverride>,
    params: &mut GenCommandParams,
    commands: &mut Commands,
    pending: &mut PendingEdits,
) -> Result<Vec<wt::WorldEntity>, String> {
    if params.registry.contains_name(name) {
        return Err(format!("An entity named '{name}' already exists"));
    }
    let root_id = params.next_entity_id.alloc();
    let mut root = wt::WorldEntity::new(root_id.0, name);
    root.transform = place;
    root.instance_of = Some(wt::InstanceOf {
        creation: def.id,
        overrides,
    });
    let first = params.next_entity_id.alloc().0;
    let entities = wt::expand_instances(
        std::slice::from_ref(&root),
        std::slice::from_ref(def),
        first,
    );
    params
        .next_entity_id
        .ensure_at_least(first + def.parts.len() as u64);
    spawn_world_entities(
        &entities,
        commands,
        &mut params.meshes,
        &mut params.materials,
        &mut params.registry,
        &mut params.next_entity_id,
        &mut params.behavior_state,
        &params.asset_server,
        &mut params.pending_gltf,
        params.current_world.path.as_deref(),
        Some(pending),
    );
    Ok(entities)
}

/// `root` and every registered entity under it, parents before children.
fn subtree(
    root: Entity,
    registry: &NameRegistry,
    parent_query: &Query<&ChildOf>,
    pending: &PendingEdits,
) -> Vec<(String, Entity, wt::EntityId)> {
    let (Some(name), Some(id)) = (registry.get_name(root), registry.get_id(root)) else {
        return Vec::new();
    };
    let mut below: Vec<(usize, String, Entity, wt::EntityId)> = registry
        .all_names()
        .filter_map(|(name, e)| {
            let mut cursor = e;
            for depth in 1..=64 {
                cursor = parent_now(cursor, pending, parent_query)?;
                if cursor == root {
                    return Some((depth, name.to_string(), e, registry.get_id(e)?));
                }
            }
            None
        })
        .collect();
    below.sort_by_key(|(depth, _, _, id)| (*depth, id.0));
    std::iter::once((name.to_string(), root, id))
        .chain(below.into_iter().map(|(_, n, e, id)| (n, e, id)))
        .collect()
}

/// What an edit took out of the scene beside the records: the NPCs among
/// them and what a placing tool made them, for its undo to put back.
#[derive(Default)]
struct Removed {
    npcs: NpcRestores,
    kept: KeptRestores,
}

impl Removed {
    /// What `entities` hold beside their records, as this frame has it.
    fn of(
        params: &GenCommandParams,
        pending: &PendingEdits,
        entities: &[(wt::EntityId, Entity)],
    ) -> Self {
        Self {
            npcs: npc_restores(params, pending, entities.iter().copied()),
            kept: kept_restores(params, pending, entities.iter().copied()),
        }
    }

    fn extend(&mut self, other: Removed) {
        self.npcs.extend(other.npcs);
        self.kept.extend(other.kept);
    }
}

/// Delete `root` with everything under it (names included), returning
/// their records, parents first, for undo.
fn delete_subtree(
    root: Entity,
    params: &mut GenCommandParams,
    commands: &mut Commands,
    pending: &PendingEdits,
) -> (Vec<wt::WorldEntity>, Removed) {
    let members = subtree(root, &params.registry, &params.parent_query, pending);
    let records: Vec<wt::WorldEntity> = members
        .iter()
        .map(|(name, e, id)| snapshot_now(name, *e, *id, params, pending))
        .collect();
    let entities: Vec<(wt::EntityId, Entity)> =
        members.iter().map(|(_, e, id)| (*id, *e)).collect();
    let removed = Removed::of(params, pending, &entities);
    for (name, _, id) in &members {
        params.registry.remove_by_name(name);
        params.dirty_tracker.mark_dirty(*id);
    }
    commands.entity(root).despawn();
    (records, removed)
}

/// Update an entity's authored record through `edit`. An entity without a
/// record gets one snapshotted from the scene first, then edited — for
/// changes the snapshot can't see yet (deferred inserts), the edit is the
/// authority.
fn update_record(
    params: &GenCommandParams,
    pending: &mut PendingEdits,
    commands: &mut Commands,
    entity: Entity,
    edit: impl FnOnce(&mut wt::WorldEntity),
) {
    // What this frame set first: the record an earlier edit wrote, then
    // what a spawn this frame knew; the scene holds neither yet.
    let current = pending.records.get(&entity).cloned().or_else(|| {
        pending
            .spawns
            .get(&entity)
            .map(|we| super::extras::Authored::new(we.clone()))
    });
    let mut record = match current
        .map(Ok)
        .unwrap_or_else(|| params.authored.get(entity).cloned())
    {
        Ok(authored) => authored,
        Err(_) => {
            let (Some(name), Some(id)) = (
                params.registry.get_name(entity),
                params.registry.get_id(entity),
            ) else {
                return;
            };
            let we = snapshot_entity(name, entity, id, &snap_queries!(params));
            let part_of = part_link_in_scene(&we, &params.registry);
            super::extras::Authored {
                entity: we,
                part_of,
            }
        }
    };
    edit(&mut record.entity);
    pending.records.insert(entity, record.clone());
    commands.entity(entity).insert(record);
}

/// Record an edit that took `removed` out of the scene and put `added` in
/// (each parents first): undo takes `added` out and restores `removed`,
/// making the NPCs among them NPCs again and putting back what a placing
/// tool made them (`kept`).
fn record_replace(
    params: &mut GenCommandParams,
    removed: Vec<wt::WorldEntity>,
    added: Vec<wt::WorldEntity>,
    kept: Removed,
) {
    if removed.is_empty() && added.is_empty() {
        return;
    }
    let delete = |records: &[wt::WorldEntity]| {
        records
            .iter()
            .rev()
            .map(|we| wt::EditOp::delete(we.id))
            .collect::<Vec<_>>()
    };
    let spawn = |records: &[wt::WorldEntity]| {
        records
            .iter()
            .cloned()
            .map(wt::EditOp::spawn)
            .collect::<Vec<_>>()
    };
    let forward = [delete(&removed), spawn(&added)].concat();
    let inverse = [delete(&added), spawn(&removed)].concat();
    params.undo_stack.record(
        wt::EditOp::Batch { ops: forward },
        wt::EditOp::Batch { ops: inverse },
        None,
    );
    params.undo_stack.record_npcs(kept.npcs, NpcRestores::new());
    params
        .undo_stack
        .record_kept(kept.kept, KeptRestores::new());
}

fn handle_set_camera(
    cmd: CameraCmd,
    commands: &mut Commands,
    registry: &NameRegistry,
) -> GenResponse {
    let Some(camera_entity) = registry.get_entity("main_camera") else {
        return GenResponse::Error {
            message: "main_camera not found in registry".to_string(),
        };
    };

    // Update projection FOV
    let projection = Projection::Perspective(PerspectiveProjection {
        fov: cmd.fov_degrees.to_radians(),
        ..default()
    });
    commands.entity(camera_entity).insert(projection);

    // Set camera transform directly
    let transform = Transform::from_translation(Vec3::from_array(cmd.position))
        .looking_at(Vec3::from_array(cmd.look_at), Vec3::Y);
    commands.entity(camera_entity).insert(transform);

    GenResponse::CameraSet
}

fn handle_set_light(
    cmd: SetLightCmd,
    commands: &mut Commands,
    registry: &mut ResMut<NameRegistry>,
    next_id: &mut ResMut<NextEntityId>,
    pending: &mut PendingEdits,
) -> GenResponse {
    let color = Color::srgba(cmd.color[0], cmd.color[1], cmd.color[2], cmd.color[3]);

    // A light replaced under its name keeps its id, so whatever names it by
    // id (the sky's choice of sun among the scene's lights) still means it.
    // An id another entity has since been given (a world's own, over a light
    // kept through its load) stays with that entity, and the light takes a
    // new one.
    let kept_id = registry.get_entity(&cmd.name).and_then(|entity| {
        registry
            .get_id(entity)
            .filter(|id| registry.get_entity_by_id(id) == Some(entity))
    });
    if let Some(entity) = registry.get_entity(&cmd.name) {
        commands.entity(entity).despawn();
        registry.remove_by_name(&cmd.name);
    }

    let wid = kept_id.unwrap_or_else(|| next_id.alloc());
    let (entity, transform) = match cmd.light_type {
        LightType::Directional => {
            let dir = cmd.direction.unwrap_or([0.0, -1.0, -0.5]);
            let transform = Transform::from_translation(Vec3::new(0.0, 10.0, 0.0))
                .looking_at(Vec3::new(0.0, 10.0, 0.0) + Vec3::from_array(dir), Vec3::Y);
            let entity = commands
                .spawn((
                    DirectionalLight {
                        illuminance: cmd.intensity,
                        shadow_maps_enabled: cmd.shadows,
                        color,
                        ..default()
                    },
                    transform,
                    Name::new(cmd.name.clone()),
                    GenEntity {
                        entity_type: GenEntityType::Light,
                        world_id: wid,
                    },
                ))
                .id();
            (entity, transform)
        }
        LightType::Point => {
            let pos = cmd.position.unwrap_or([0.0, 5.0, 0.0]);
            let mut pl = PointLight {
                intensity: cmd.intensity,
                shadow_maps_enabled: cmd.shadows,
                color,
                ..default()
            };
            if let Some(r) = cmd.range {
                pl.range = r;
            }
            let transform = Transform::from_translation(Vec3::from_array(pos));
            let entity = commands
                .spawn((
                    pl,
                    transform,
                    Name::new(cmd.name.clone()),
                    GenEntity {
                        entity_type: GenEntityType::Light,
                        world_id: wid,
                    },
                ))
                .id();
            (entity, transform)
        }
        LightType::Spot => {
            let pos = cmd.position.unwrap_or([0.0, 5.0, 0.0]);
            let dir = cmd.direction.unwrap_or([0.0, -1.0, 0.0]);
            let transform = Transform::from_translation(Vec3::from_array(pos))
                .looking_at(Vec3::from_array(pos) + Vec3::from_array(dir), Vec3::Y);
            let mut sl = SpotLight {
                intensity: cmd.intensity,
                shadow_maps_enabled: cmd.shadows,
                color,
                ..default()
            };
            if let Some(r) = cmd.range {
                sl.range = r;
            }
            if let Some(oa) = cmd.outer_angle {
                sl.outer_angle = oa;
            }
            if let Some(ia) = cmd.inner_angle {
                sl.inner_angle = ia;
            }
            let entity = commands
                .spawn((
                    sl,
                    transform,
                    Name::new(cmd.name.clone()),
                    GenEntity {
                        entity_type: GenEntityType::Light,
                        world_id: wid,
                    },
                ))
                .id();
            (entity, transform)
        }
    };

    register_spawned(
        registry,
        pending,
        cmd.name.clone(),
        entity,
        wid,
        transform,
        None,
    );

    GenResponse::LightSet { name: cmd.name }
}

fn handle_set_environment(cmd: EnvironmentCmd, commands: &mut Commands) -> GenResponse {
    if let Some(color) = cmd.background_color {
        commands.insert_resource(ClearColor(Color::srgba(
            color[0], color[1], color[2], color[3],
        )));
    }

    if let Some(intensity) = cmd.ambient_light {
        let color = cmd
            .ambient_color
            .map(|c| Color::srgba(c[0], c[1], c[2], c[3]))
            .unwrap_or(Color::WHITE);
        commands.insert_resource(GlobalAmbientLight {
            color,
            brightness: intensity,
            affects_lightmapped_meshes: true,
        });
    }

    GenResponse::EnvironmentSet
}

fn handle_spawn_mesh(
    cmd: RawMeshCmd,
    params: &mut GenCommandParams,
    commands: &mut Commands,
    pending: &mut PendingEdits,
) -> GenResponse {
    let registry = &params.registry;
    if registry.contains_name(&cmd.name) {
        return GenResponse::Error {
            message: format!("Entity '{}' already exists", cmd.name),
        };
    }
    if let Some(parent) = &cmd.parent
        && !registry.contains_name(parent)
    {
        return GenResponse::Error {
            message: format!(
                "'{}': parent '{}' not found; nothing was spawned",
                cmd.name, parent
            ),
        };
    }

    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );

    // Positions
    let positions: Vec<[f32; 3]> = cmd.vertices.clone();
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);

    // Indices
    mesh.insert_indices(Indices::U32(cmd.indices));

    // Normals — use provided or compute flat normals
    if let Some(normals) = cmd.normals {
        mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    } else {
        mesh.duplicate_vertices();
        mesh.compute_flat_normals();
    }

    // UVs
    if let Some(uvs) = cmd.uvs {
        mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    }

    let mut std_mat = StandardMaterial {
        base_color: Color::srgba(cmd.color[0], cmd.color[1], cmd.color[2], cmd.color[3]),
        metallic: cmd.metallic,
        perceptual_roughness: cmd.roughness,
        emissive: bevy::color::LinearRgba::new(
            cmd.emissive[0],
            cmd.emissive[1],
            cmd.emissive[2],
            cmd.emissive[3],
        ),
        ..default()
    };
    if let Some(ref am_str) = cmd.alpha_mode {
        std_mat.alpha_mode = parse_alpha_mode(am_str);
    }
    if let Some(unlit) = cmd.unlit {
        std_mat.unlit = unlit;
    }
    if let Some(ds) = cmd.double_sided {
        std_mat.double_sided = ds;
    }
    if let Some(r) = cmd.reflectance {
        std_mat.reflectance = r;
    }
    // The triangles as given, as a mesh file.
    let written = match write_generated(mesh, super::mesh_file::Layout::Single, &std_mat, params) {
        Ok(w) => w,
        Err(e) => {
            return GenResponse::Error {
                message: format!("'{}' not spawned: {e}", cmd.name),
            };
        }
    };

    let wid = params.next_entity_id.alloc();
    let mut record = wt::WorldEntity::new(wid.0, &cmd.name);
    record.transform.position = cmd.position;
    record.transform.rotation_degrees = cmd.rotation_degrees;
    record.transform.scale = cmd.scale;
    record.parent = cmd
        .parent
        .as_deref()
        .and_then(|p| params.registry.get_entity(p))
        .and_then(|p| params.registry.get_id(p));
    spawn_generated(record, &written, params, commands, pending);

    GenResponse::MeshSpawned {
        name: cmd.name,
        entity_id: wid.0,
        notes: super::generated::dropped_notes(&written.dropped),
    }
}

// ---------------------------------------------------------------------------
// Spawn world entities from RON WorldManifest
// ---------------------------------------------------------------------------

/// Spawn all entities from a loaded RON `WorldManifest`.
///
/// Creates Bevy ECS entities through `WorldEntity` definitions, preserving:
/// - Parametric shapes (via `ParametricShape` component)
/// - Materials (via `StandardMaterial`)
/// - Lights (directional / point / spot)
/// - Behaviors (attached after spawn)
/// - Parent-child relationships (resolved after all entities are spawned)
#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_world_entities(
    world_entities: &[wt::WorldEntity],
    commands: &mut Commands,
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<StandardMaterial>>,
    registry: &mut ResMut<NameRegistry>,
    next_entity_id: &mut ResMut<NextEntityId>,
    behavior_state: &mut BehaviorState,
    asset_server: &Res<AssetServer>,
    pending_gltf: &mut ResMut<PendingGltfLoads>,
    world_dir: Option<&Path>,
    mut pending: Option<&mut PendingEdits>,
) {
    // Expanded parts of instances, so saving can fold them back.
    let part_links = wt::part_links(world_entities);

    // First pass: collect world_id → entity name for parent resolution
    let id_to_name: std::collections::HashMap<u64, String> = world_entities
        .iter()
        .map(|we| (we.id.0, we.name.as_str().to_string()))
        .collect();

    // Deferred parent assignments (child_name, parent_name)
    let mut parent_assignments: Vec<(String, String)> = Vec::new();

    for we in world_entities {
        let name = we.name.as_str().to_string();

        // Skip if already exists
        if registry.contains_name(&name) {
            tracing::warn!("Entity '{}' already exists, skipping", name);
            continue;
        }

        let transform = Transform {
            translation: Vec3::from_array(we.transform.position),
            rotation: Quat::from_euler(
                EulerRot::XYZ,
                we.transform.rotation_degrees[0].to_radians(),
                we.transform.rotation_degrees[1].to_radians(),
                we.transform.rotation_degrees[2].to_radians(),
            ),
            scale: Vec3::from_array(we.transform.scale),
        };

        let world_id = wt::EntityId(we.id.0);
        next_entity_id.ensure_at_least(we.id.0 + 1);

        // Determine what kind of entity to spawn based on component slots
        let bevy_entity = if let Some(ref shape) = we.shape {
            // Entity with a parametric shape → spawn mesh
            let mat = we.material.as_ref().cloned().unwrap_or_default();
            let mesh_handle = meshes.add(shape_mesh_for(shape, &mat));
            let (material, textures) = textured_material(&mat, world_dir, asset_server);
            let material_handle = materials.add(material);

            let parametric = ParametricShape {
                shape: shape.clone(),
            };

            let mut entity_cmd = commands.spawn((
                Mesh3d(mesh_handle),
                MeshMaterial3d(material_handle),
                transform,
                Name::new(name.clone()),
                GenEntity {
                    entity_type: GenEntityType::Primitive,
                    world_id,
                },
                parametric,
            ));
            if !textures.maps.is_empty() {
                entity_cmd.insert(textures);
            }

            // If entity also has a light, add it as a child or additional component
            if let Some(ref light) = we.light {
                insert_light_component(&mut entity_cmd, light);
            }

            entity_cmd.id()
        } else if let Some(ref light) = we.light {
            // Light-only entity (no shape)
            spawn_light_entity(light, &name, transform, world_id, commands)
        } else if let Some(ref mesh_ref) = we.mesh_asset {
            // Imported glTF mesh — resolve path (relative or absolute)
            if world_dir.is_none() && mesh_ref.path.starts_with("assets/") {
                tracing::warn!(
                    "Relative mesh path '{}' for entity '{}' but no world_dir provided",
                    mesh_ref.path,
                    name
                );
            }
            let mesh_path = pending_gltf.resolve(world_dir, &mesh_ref.path);

            // The entity itself, with everything the manifest gives it; the
            // glTF scene is filled into it once the asset server has it, so
            // it keeps its transform, id and components. (It used to land on
            // a fresh root at the origin, unscaled, with this left empty.)
            // Its source is there from the start, so a snapshot or a save
            // before the file loads keeps the mesh.
            let placeholder = commands
                .spawn((
                    transform,
                    Visibility::default(),
                    Name::new(name.clone()),
                    GenEntity {
                        entity_type: GenEntityType::Mesh,
                        world_id,
                    },
                    GltfSource::of(mesh_ref),
                ))
                .id();
            let p = mesh_path.as_path();
            let drawn = pending_gltf.take_drawn(world_id);
            if drawn.is_none()
                && p.exists()
                && let Some(digest) = pending_gltf.digest_differs(p, mesh_ref)
            {
                tracing::warn!(
                    "Mesh asset '{}' for entity '{}' is not the file the world was made with \
                     (sha256 {} expected, {} found)",
                    mesh_ref.path,
                    name,
                    mesh_ref.sha256.as_deref().unwrap_or_default(),
                    digest
                );
            }
            if let Some(drawn) = drawn {
                // Placed this frame: what the file holds is in memory.
                let node = super::generated::spawn_drawn(commands, placeholder, &drawn);
                pending_gltf.drawn_nodes.insert(placeholder, node);
            } else if p.exists() {
                pending_gltf.used(p);
                let asset_path = p.to_string_lossy().trim_start_matches('/').to_string();
                let handle = asset_server.load::<WorldAsset>(format!("{}#Scene0", asset_path));
                pending_gltf.queue.push(PendingGltfLoad {
                    handle,
                    name: name.clone(),
                    path: mesh_ref.path.clone(),
                    send_response: false,
                    segment: false,
                    target: Some(placeholder),
                });
            } else {
                tracing::warn!(
                    "Mesh asset '{}' for entity '{}' not found, spawning as group",
                    mesh_ref.path,
                    name
                );
            }
            placeholder
        } else {
            // Empty entity (group, audio-only, etc.)
            commands
                .spawn((
                    transform,
                    Name::new(name.clone()),
                    GenEntity {
                        entity_type: GenEntityType::Group,
                        world_id,
                    },
                ))
                .id()
        };

        // Visibility — applies to all entity types
        if !we.transform.visible {
            commands.entity(bevy_entity).insert(Visibility::Hidden);
        }

        // What a later edit this frame reads: the queries hold none of it
        // until the commands apply. The parent is set in the second pass.
        match pending.as_deref_mut() {
            Some(pending) => register_spawned(
                registry,
                pending,
                name.clone(),
                bevy_entity,
                world_id,
                transform,
                None,
            ),
            None => registry.insert_with_id(name.clone(), bevy_entity, world_id),
        }

        // The record itself, the source of truth for saving and undo; the
        // format's triggers and mesh node overrides run from it.
        {
            let part_of = part_links
                .get(&we.id)
                .cloned()
                .or_else(|| part_link_in_scene(we, registry));
            let mut ec = commands.entity(bevy_entity);
            if let Some(triggers) = localgpt_world_bevy::triggers::Triggers::of(we) {
                ec.insert(triggers);
            }
            if let Some(mesh) = we.mesh_asset.as_ref()
                && !mesh.node_overrides.is_empty()
            {
                ec.insert(localgpt_world_bevy::nodes::NodeOverrides(
                    mesh.node_overrides.clone(),
                ));
            }
            let authored = super::extras::Authored {
                entity: we.clone(),
                part_of,
            };
            if let Some(pending) = pending.as_deref_mut() {
                pending.spawns.insert(bevy_entity, we.clone());
                pending.records.insert(bevy_entity, authored.clone());
            }
            ec.insert(authored);
        }

        if let Some(modulated) = localgpt_world_bevy::modulation::modulated(we) {
            commands.entity(bevy_entity).insert(modulated);
        }

        // Attach behaviors
        if !we.behaviors.is_empty() {
            let mut behavior_instances: Vec<behaviors::BehaviorInstance> = Vec::new();
            for wt_behavior in &we.behaviors {
                let cmd_behavior: BehaviorDef = wt_behavior.into();
                behavior_instances.push(behaviors::BehaviorInstance {
                    id: behavior_state.next_id(),
                    def: cmd_behavior,
                    base_position: transform.translation,
                    base_rotation: transform.rotation,
                    base_scale: transform.scale,
                });
            }
            // A later command in the frame (an add, a remove, a move) finds
            // the deferred insert here.
            if let Some(pending) = pending.as_deref_mut() {
                pending
                    .behavior_inserts
                    .insert(bevy_entity, behavior_instances.clone());
            }
            commands
                .entity(bevy_entity)
                .insert(behaviors::EntityBehaviors {
                    behaviors: behavior_instances,
                });
        }

        // Record deferred parent assignment: a parent in this batch, else
        // one already in the scene (undo restoring a child on its own).
        if let Some(ref parent_id) = we.parent {
            if let Some(parent_name) = id_to_name.get(&parent_id.0) {
                parent_assignments.push((name, parent_name.clone()));
            } else if let Some(parent) = registry.get_entity_by_id(parent_id)
                && let Some(parent_name) = registry.get_name(parent)
            {
                parent_assignments.push((name, parent_name.to_string()));
            }
        }
    }

    // Second pass: resolve parent-child relationships (saved transforms are
    // local to the parent).
    for (child_name, parent_name) in &parent_assignments {
        if let (Some(child), Some(parent)) = (
            registry.get_entity(child_name),
            registry.get_entity(parent_name),
        ) {
            attach_to_parent(commands, child, parent);
            if let Some(pending) = pending.as_deref_mut() {
                pending.parents.insert(child, Some(parent));
            }
        }
    }
}

/// Attach a child spawned this frame to its parent, keeping its `Transform`
/// as the offset from the parent that the command or the saved world gave it.
/// `set_parent_in_place` keeps the *global* transform instead, which is still
/// identity for an entity spawned this frame, so it collapsed children onto
/// their parents.
fn attach_to_parent(commands: &mut Commands, child: Entity, parent: Entity) {
    commands.entity(child).insert(ChildOf(parent));
}

/// Parse an alpha mode string (e.g., "blend", "opaque", "mask:0.5").
fn parse_alpha_mode(s: &str) -> AlphaMode {
    match s.to_lowercase().as_str() {
        "opaque" => AlphaMode::Opaque,
        "blend" => AlphaMode::Blend,
        "add" => AlphaMode::Add,
        "multiply" => AlphaMode::Multiply,
        s if s.starts_with("mask") => {
            let cutoff = s
                .strip_prefix("mask:")
                .or_else(|| s.strip_prefix("mask(").and_then(|s| s.strip_suffix(')')))
                .and_then(|v| v.parse::<f32>().ok())
                .unwrap_or(0.5);
            AlphaMode::Mask(cutoff)
        }
        _ => AlphaMode::Opaque,
    }
}

/// A `MaterialDef` as a `StandardMaterial` with its texture maps loaded.
///
/// Texture paths resolve like mesh assets (relative to the world's `assets/`
/// folder, else absolute). Returns the material and the maps that were found
/// on disk, to attach as [`MaterialTextures`]; missing images are skipped with
/// a warning so the entity still renders with its scalar factors.
pub(crate) fn textured_material(
    mat: &wt::MaterialDef,
    world_dir: Option<&Path>,
    asset_server: &AssetServer,
) -> (StandardMaterial, MaterialTextures) {
    let mut material = localgpt_world_bevy::standard_material(mat);
    let mut textures = MaterialTextures::default();
    let mut found = mat.clone();
    for (slot, path) in mat.textures() {
        let resolved = resolve_mesh_asset_path(world_dir, path);
        if resolved.exists() {
            let resolved = resolved.canonicalize().unwrap_or(resolved);
            textures.set(slot, resolved.to_string_lossy().into_owned());
        } else {
            tracing::warn!("Texture '{}' not found; skipping it", path);
            *found.texture_mut(slot) = None;
        }
    }
    let sources: std::collections::HashMap<_, _> = textures.maps.iter().cloned().collect();
    localgpt_world_bevy::apply_textures(&mut material, &found, |slot, _| {
        let source = &sources[&slot];
        asset_server
            .load_builder()
            .with_settings(localgpt_world_bevy::texture_settings(slot))
            .load(source.trim_start_matches('/').to_string())
    });
    (material, textures)
}

/// The mesh for a shape, with tangents when the material has a normal map.
pub(crate) fn shape_mesh_for(shape: &wt::Shape, mat: &wt::MaterialDef) -> Mesh {
    let mut mesh = localgpt_world_bevy::shape_mesh(shape);
    if localgpt_world_bevy::needs_tangents(mat)
        && let Err(e) = mesh.generate_tangents()
    {
        tracing::warn!("Could not generate tangents for a normal-mapped mesh: {e}");
    }
    mesh
}

/// Insert a light component onto an existing entity command builder.
pub(crate) fn insert_light_component(
    entity_cmd: &mut bevy::ecs::system::EntityCommands,
    light: &wt::LightDef,
) {
    localgpt_world_bevy::insert_light(entity_cmd, light)
}

/// The way a standalone directional light with no direction of its own
/// shines: down and toward −Z.
const DEFAULT_LIGHT_BEAM: [f32; 3] = [0.0, -1.0, -0.5];

/// Spawn a standalone light entity (no shape).
fn spawn_light_entity(
    light: &wt::LightDef,
    name: &str,
    transform: Transform,
    world_id: wt::EntityId,
    commands: &mut Commands,
) -> bevy::ecs::entity::Entity {
    let color = Color::srgba(
        light.color[0],
        light.color[1],
        light.color[2],
        light.color[3],
    );
    match light.light_type {
        wt::LightType::Directional => {
            let dir = light.direction.unwrap_or(DEFAULT_LIGHT_BEAM);
            let light_transform = Transform::from_translation(transform.translation)
                .looking_at(transform.translation + Vec3::from_array(dir), Vec3::Y);
            commands
                .spawn((
                    DirectionalLight {
                        illuminance: light.intensity,
                        shadow_maps_enabled: light.shadows,
                        color,
                        ..default()
                    },
                    light_transform,
                    Name::new(name.to_string()),
                    GenEntity {
                        entity_type: GenEntityType::Light,
                        world_id,
                    },
                ))
                .id()
        }
        wt::LightType::Point => {
            let mut pl = PointLight {
                intensity: light.intensity,
                shadow_maps_enabled: light.shadows,
                color,
                ..default()
            };
            if let Some(r) = light.range {
                pl.range = r;
            }
            commands
                .spawn((
                    pl,
                    transform,
                    Name::new(name.to_string()),
                    GenEntity {
                        entity_type: GenEntityType::Light,
                        world_id,
                    },
                ))
                .id()
        }
        wt::LightType::Spot => {
            let dir = light.direction.unwrap_or([0.0, -1.0, 0.0]);
            let light_transform = Transform::from_translation(transform.translation)
                .looking_at(transform.translation + Vec3::from_array(dir), Vec3::Y);
            let mut sl = SpotLight {
                intensity: light.intensity,
                shadow_maps_enabled: light.shadows,
                color,
                ..default()
            };
            if let Some(r) = light.range {
                sl.range = r;
            }
            if let Some(oa) = light.outer_angle {
                sl.outer_angle = oa;
            }
            if let Some(ia) = light.inner_angle {
                sl.inner_angle = ia;
            }
            commands
                .spawn((
                    sl,
                    light_transform,
                    Name::new(name.to_string()),
                    GenEntity {
                        entity_type: GenEntityType::Light,
                        world_id,
                    },
                ))
                .id()
        }
    }
}

// ---------------------------------------------------------------------------
// Undo/Redo support
// ---------------------------------------------------------------------------

/// Borrows all the queries needed to snapshot entity state.
/// Avoids passing 12+ individual query parameters to `snapshot_entity`.
/// Read-only query bundle used to snapshot live entities into `wt::WorldEntity`.
pub(crate) struct SnapshotQueries<'a, 'w, 's> {
    pub(crate) transforms: &'a Query<'w, 's, &'static Transform>,
    pub(crate) parametric_shapes: &'a Query<'w, 's, &'static ParametricShape>,
    pub(crate) material_handles: &'a Query<'w, 's, &'static MeshMaterial3d<StandardMaterial>>,
    pub(crate) materials: &'a Assets<StandardMaterial>,
    pub(crate) visibility_query: &'a Query<'w, 's, &'static Visibility>,
    pub(crate) directional_lights: &'a Query<'w, 's, &'static DirectionalLight>,
    pub(crate) point_lights: &'a Query<'w, 's, &'static PointLight>,
    pub(crate) spot_lights: &'a Query<'w, 's, &'static SpotLight>,
    pub(crate) behaviors_query: Query<'w, 's, &'static EntityBehaviors>,
    pub(crate) audio_emitters: &'a Query<'w, 's, &'static audio::AudioEmitter>,
    pub(crate) parent_query: &'a Query<'w, 's, &'static ChildOf>,
    pub(crate) gltf_sources: &'a Query<'w, 's, &'static GltfSource>,
    /// Texture sources; `None` leaves texture paths out of the snapshot (the
    /// multiplayer host: paths on the host's disk mean nothing to a client).
    pub(crate) material_textures: Option<&'a Query<'w, 's, &'static MaterialTextures>>,
    /// Authored records (`None` rebuilds entities from the scene alone: the
    /// multiplayer host sends guests plain, expanded entities).
    pub(crate) authored: Option<&'a Query<'w, 's, &'static super::extras::Authored>>,
    /// NPCs, whose walk moves them at run time: like behaviors, their
    /// transform in the scene is not an edit (`None`: none are told apart).
    pub(crate) npc_behaviors: Option<Query<'w, 's, &'static crate::character::npc::NpcBehavior>>,
    pub(crate) registry: &'a NameRegistry,
}

/// Capture the current ECS state of an entity as a `wt::WorldEntity`.
///
/// Used to record the entity state before/after modifications for undo history,
/// and by the multiplayer host to derive replicated net components.
pub(crate) fn snapshot_entity(
    name: &str,
    entity: bevy::ecs::entity::Entity,
    id: wt::EntityId,
    sq: &SnapshotQueries,
) -> wt::WorldEntity {
    let mut we = wt::WorldEntity::new(id.0, name);

    if let Ok(transform) = sq.transforms.get(entity) {
        let euler = transform.rotation.to_euler(EulerRot::XYZ);
        we.transform = wt::WorldTransform {
            position: transform.translation.to_array(),
            rotation_degrees: [
                euler.0.to_degrees(),
                euler.1.to_degrees(),
                euler.2.to_degrees(),
            ],
            scale: transform.scale.to_array(),
            visible: sq
                .visibility_query
                .get(entity)
                .map(|v| *v != Visibility::Hidden)
                .unwrap_or(true),
        };
    }

    if let Ok(param) = sq.parametric_shapes.get(entity) {
        we.shape = Some(param.shape.clone());
    }

    if let Ok(mat_handle) = sq.material_handles.get(entity)
        && let Some(mat) = sq.materials.get(&mat_handle.0)
    {
        let c = mat.base_color.to_srgba();
        let e = mat.emissive;
        let alpha_mode = match mat.alpha_mode {
            AlphaMode::Opaque => None,
            AlphaMode::Mask(cutoff) => Some(wt::AlphaModeDef::Mask(cutoff)),
            AlphaMode::Blend => Some(wt::AlphaModeDef::Blend),
            AlphaMode::Add => Some(wt::AlphaModeDef::Add),
            AlphaMode::Multiply => Some(wt::AlphaModeDef::Multiply),
            _ => None,
        };
        we.material = Some(wt::MaterialDef {
            color: [c.red, c.green, c.blue, c.alpha],
            metallic: mat.metallic,
            roughness: mat.perceptual_roughness,
            emissive: [e.red, e.green, e.blue, e.alpha],
            alpha_mode,
            unlit: if mat.unlit { Some(true) } else { None },
            double_sided: if mat.double_sided { Some(true) } else { None },
            reflectance: if (mat.reflectance - 0.5).abs() > f32::EPSILON {
                Some(mat.reflectance)
            } else {
                None
            },
            ..Default::default()
        });
        if let (Some(q), Some(def)) = (sq.material_textures, we.material.as_mut())
            && let Ok(textures) = q.get(entity)
        {
            textures.apply_to(def, str::to_string);
        }
    }

    // Mesh asset (imported glTF)
    if let Ok(gltf_src) = sq.gltf_sources.get(entity) {
        we.mesh_asset = Some(gltf_src.mesh_asset());
    }

    // Light
    if let Ok(dl) = sq.directional_lights.get(entity) {
        let c = dl.color.to_srgba();
        let dir = sq
            .transforms
            .get(entity)
            .ok()
            .map(|t| t.forward().as_vec3().to_array());
        we.light = Some(wt::LightDef {
            light_type: wt::LightType::Directional,
            color: [c.red, c.green, c.blue, c.alpha],
            intensity: dl.illuminance,
            direction: dir,
            shadows: dl.shadow_maps_enabled,
            range: None,
            outer_angle: None,
            inner_angle: None,
        });
    } else if let Ok(pl) = sq.point_lights.get(entity) {
        let c = pl.color.to_srgba();
        we.light = Some(wt::LightDef {
            light_type: wt::LightType::Point,
            color: [c.red, c.green, c.blue, c.alpha],
            intensity: pl.intensity,
            direction: None,
            shadows: pl.shadow_maps_enabled,
            range: Some(pl.range),
            outer_angle: None,
            inner_angle: None,
        });
    } else if let Ok(sl) = sq.spot_lights.get(entity) {
        let c = sl.color.to_srgba();
        let dir = sq
            .transforms
            .get(entity)
            .ok()
            .map(|t| t.forward().as_vec3().to_array());
        we.light = Some(wt::LightDef {
            light_type: wt::LightType::Spot,
            color: [c.red, c.green, c.blue, c.alpha],
            intensity: sl.intensity,
            direction: dir,
            shadows: sl.shadow_maps_enabled,
            range: Some(sl.range),
            outer_angle: Some(sl.outer_angle),
            inner_angle: Some(sl.inner_angle),
        });
    }

    // Behaviors
    if let Ok(eb) = sq.behaviors_query.get(entity) {
        we.behaviors = eb
            .behaviors
            .iter()
            .map(|bi| wt::BehaviorDef::from(&bi.def))
            .collect();
    }

    // Audio
    if let Ok(ae) = sq.audio_emitters.get(entity) {
        we.audio = Some(wt::AudioDef {
            kind: wt::AudioKind::Sfx,
            source: ae.sound.clone(),
            volume: ae.volume,
            radius: Some(ae.radius),
            rolloff: wt::Rolloff::InverseSquare,
        });
    }

    // Parent
    if let Ok(child_of) = sq.parent_query.get(entity)
        && let Some(parent_id) = sq.registry.get_id(child_of.0)
    {
        we.parent = Some(parent_id);
    }

    // The authored record wins wherever the scene agrees with it.
    if let Some(q) = sq.authored
        && let Ok(authored) = q.get(entity)
    {
        // Nothing here reads modulations back from the scene.
        we.modulations = authored.entity.modulations.clone();
        let animated = !we.behaviors.is_empty()
            || !we.modulations.is_empty()
            || !authored.entity.triggers.is_empty()
            || sq
                .npc_behaviors
                .as_ref()
                .is_some_and(|q| q.contains(entity));
        let (mut out, drifted) = super::extras::reconcile(&authored.entity, &we, animated);
        if !drifted.is_empty() {
            tracing::debug!(
                "'{name}': {} changed without updating its record; taking the scene's",
                drifted.join(", ")
            );
        }
        // Texture paths as the scene resolved them, for undo and multiplayer.
        if let (Some(q), Some(def)) = (sq.material_textures, out.material.as_mut())
            && let Ok(textures) = q.get(entity)
        {
            textures.apply_to(def, str::to_string);
        }
        if let Some(link) = &authored.part_of {
            out.creation_id = Some(link.creation);
        }
        return out;
    }

    we
}

/// An expanded part spawned without its instance in the same batch (undo
/// restoring one part): its name is `<instance>/<part>` and its
/// `creation_id` is the instance's creation; the instance is in the scene.
fn part_link_in_scene(we: &wt::WorldEntity, registry: &NameRegistry) -> Option<wt::PartLink> {
    let creation = we.creation_id?;
    let (instance, part) = we.name.as_str().rsplit_once('/')?;
    let instance_entity = registry.get_entity(instance)?;
    Some(wt::PartLink {
        instance: registry.get_id(instance_entity)?,
        creation,
        part: wt::EntityName::new(part),
    })
}

/// Construct the expected post-modify state by applying a `ModifyEntityCmd`
/// to a pre-modify snapshot.  Used for undo/redo of modify operations and
/// for the entity's record. A parent change moves the transform into the
/// new parent's frame first, where the edit's own values then apply.
fn apply_modify_to_snapshot(
    we: &mut wt::WorldEntity,
    cmd: &ModifyEntityCmd,
    change: Option<&ParentChange>,
    mesh_edit: Option<&MeshEdit>,
) {
    // A mesh file's entity: the material edit is in its reference, and it
    // keeps no material of its own.
    if let Some(edit) = mesh_edit {
        we.mesh_asset = Some(edit.mesh_asset.clone());
    }
    if let Some(change) = change {
        change.carry_record(&mut we.transform);
        we.parent = change.parent;
    }
    if let Some(pos) = cmd.position {
        we.transform.position = pos;
    }
    if let Some(rot) = cmd.rotation_degrees {
        we.transform.rotation_degrees = rot;
    }
    if let Some(scale) = cmd.scale {
        we.transform.scale = scale;
    }
    if let Some(visible) = cmd.visible {
        we.transform.visible = visible;
    }
    if edits_material(cmd) && mesh_edit.is_none() {
        let mut mat = we.material.clone().unwrap_or_default();
        if let Some(color) = cmd.color {
            mat.color = color;
        }
        if let Some(metallic) = cmd.metallic {
            mat.metallic = metallic;
        }
        if let Some(roughness) = cmd.roughness {
            mat.roughness = roughness;
        }
        if let Some(emissive) = cmd.emissive {
            mat.emissive = emissive;
        }
        if let Some(ref am_str) = cmd.alpha_mode {
            mat.alpha_mode = Some(match am_str.to_lowercase().as_str() {
                "blend" => wt::AlphaModeDef::Blend,
                "add" => wt::AlphaModeDef::Add,
                "multiply" => wt::AlphaModeDef::Multiply,
                s if s.starts_with("mask") => {
                    let cutoff = s
                        .strip_prefix("mask:")
                        .or_else(|| s.strip_prefix("mask(").and_then(|s| s.strip_suffix(')')))
                        .and_then(|v| v.parse::<f32>().ok())
                        .unwrap_or(0.5);
                    wt::AlphaModeDef::Mask(cutoff)
                }
                _ => wt::AlphaModeDef::Opaque,
            });
        }
        if let Some(unlit) = cmd.unlit {
            mat.unlit = Some(unlit);
        }
        if let Some(ds) = cmd.double_sided {
            mat.double_sided = Some(ds);
        }
        if let Some(r) = cmd.reflectance {
            mat.reflectance = Some(r);
        }
        we.material = Some(mat);
    }
    // Parent — clear if explicitly set to None
    if let Some(ref parent_opt) = cmd.parent
        && parent_opt.is_none()
    {
        we.parent = None;
    }
}

/// Convert `world_types::AudioSource` to gen's `AmbientSound`.
fn convert_audio_source_to_ambient_sound(
    source: &wt::AudioSource,
) -> super::commands::AmbientSound {
    use super::commands::AmbientSound;
    match source {
        wt::AudioSource::Wind { speed, gustiness } => AmbientSound::Wind {
            speed: *speed,
            gustiness: *gustiness,
        },
        wt::AudioSource::Rain { intensity } => AmbientSound::Rain {
            intensity: *intensity,
        },
        wt::AudioSource::Forest { bird_density, wind } => AmbientSound::Forest {
            bird_density: *bird_density,
            wind: *wind,
        },
        wt::AudioSource::Ocean { wave_size } => AmbientSound::Ocean {
            wave_size: *wave_size,
        },
        wt::AudioSource::Cave {
            drip_rate,
            resonance,
        } => AmbientSound::Cave {
            drip_rate: *drip_rate,
            resonance: *resonance,
        },
        wt::AudioSource::Stream { flow_rate } => AmbientSound::Stream {
            flow_rate: *flow_rate,
        },
        wt::AudioSource::Silence => AmbientSound::Silence,
        // For non-ambient sources, default to silence (they shouldn't appear in ambience)
        wt::AudioSource::Water { .. }
        | wt::AudioSource::Fire { .. }
        | wt::AudioSource::Hum { .. }
        | wt::AudioSource::WindEmitter { .. }
        | wt::AudioSource::Custom { .. }
        | wt::AudioSource::Abc { .. }
        | wt::AudioSource::File { .. } => AmbientSound::Silence,
    }
}

/// Convert `world_types::AudioDef` to gen's `EmitterSound`.
pub(crate) fn convert_audio_def_to_emitter_sound(
    audio: &wt::AudioDef,
) -> super::commands::EmitterSound {
    use super::commands::EmitterSound;
    match &audio.source {
        wt::AudioSource::Water { turbulence } => EmitterSound::Water {
            turbulence: *turbulence,
        },
        wt::AudioSource::Fire { intensity, crackle } => EmitterSound::Fire {
            intensity: *intensity,
            crackle: *crackle,
        },
        wt::AudioSource::Hum { frequency, warmth } => EmitterSound::Hum {
            frequency: *frequency,
            warmth: *warmth,
        },
        wt::AudioSource::WindEmitter { pitch } => EmitterSound::Wind { pitch: *pitch },
        wt::AudioSource::Custom {
            waveform,
            filter_cutoff,
            filter_type,
        } => EmitterSound::Custom {
            waveform: convert_waveform_type(*waveform),
            filter_cutoff: *filter_cutoff,
            filter_type: convert_filter_type(*filter_type),
        },
        wt::AudioSource::File { path, looping } => EmitterSound::File {
            path: path.clone(),
            looping: *looping,
        },
        // For non-emitter sources, default to a hum
        wt::AudioSource::Wind { .. }
        | wt::AudioSource::Rain { .. }
        | wt::AudioSource::Forest { .. }
        | wt::AudioSource::Ocean { .. }
        | wt::AudioSource::Cave { .. }
        | wt::AudioSource::Stream { .. }
        | wt::AudioSource::Silence
        | wt::AudioSource::Abc { .. } => EmitterSound::Hum {
            frequency: 220.0,
            warmth: 0.5,
        },
    }
}

fn convert_waveform_type(wt: wt::WaveformType) -> super::commands::WaveformType {
    match wt {
        wt::WaveformType::Sine => super::commands::WaveformType::Sine,
        wt::WaveformType::Saw => super::commands::WaveformType::Saw,
        wt::WaveformType::Square => super::commands::WaveformType::Square,
        wt::WaveformType::WhiteNoise => super::commands::WaveformType::WhiteNoise,
        wt::WaveformType::PinkNoise => super::commands::WaveformType::PinkNoise,
        wt::WaveformType::BrownNoise => super::commands::WaveformType::BrownNoise,
    }
}

fn convert_filter_type(ft: wt::FilterType) -> super::commands::FilterType {
    match ft {
        wt::FilterType::Lowpass => super::commands::FilterType::Lowpass,
        wt::FilterType::Highpass => super::commands::FilterType::Highpass,
        wt::FilterType::Bandpass => super::commands::FilterType::Bandpass,
    }
}

/// Apply a single `EditOp` to the scene. Returns a human-readable description.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_edit_op(
    op: &wt::EditOp,
    commands: &mut Commands,
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<StandardMaterial>>,
    registry: &mut ResMut<NameRegistry>,
    next_entity_id: &mut ResMut<NextEntityId>,
    behavior_state: &mut BehaviorState,
    asset_server: &Res<AssetServer>,
    pending_gltf: &mut ResMut<PendingGltfLoads>,
    audio_engine: &mut audio::AudioEngine,
    mut pending: Option<&mut PendingEdits>,
) -> String {
    match op {
        wt::EditOp::DeleteEntity { id } => {
            if let Some(entity) = registry.get_entity_by_id(id) {
                let name = registry.get_name(entity).unwrap_or("unknown").to_string();
                registry.remove_by_entity(entity);
                commands.entity(entity).despawn();
                format!("deleted '{}'", name)
            } else {
                format!("entity id {} not found", id.0)
            }
        }
        wt::EditOp::SpawnEntity { entity } => {
            let name = entity.name.as_str().to_string();
            spawn_world_entities(
                std::slice::from_ref(entity),
                commands,
                meshes,
                materials,
                registry,
                next_entity_id,
                behavior_state,
                asset_server,
                pending_gltf,
                None, // No world_dir for undo/redo — paths are absolute
                pending,
            );
            format!("re-spawned '{}'", name)
        }
        wt::EditOp::ModifyEntity { id, patch } => {
            if let Some(entity) = registry.get_entity_by_id(id) {
                let name = registry.get_name(entity).unwrap_or("unknown").to_string();
                // Build a minimal WorldEntity from what we know, apply the patch,
                // then delete-and-respawn to apply all changes atomically.
                let mut we = wt::WorldEntity::new(id.0, &name);
                patch.apply(&mut we);
                // Delete old
                registry.remove_by_entity(entity);
                commands.entity(entity).despawn();
                // Spawn patched version
                spawn_world_entities(
                    std::slice::from_ref(&we),
                    commands,
                    meshes,
                    materials,
                    registry,
                    next_entity_id,
                    behavior_state,
                    asset_server,
                    pending_gltf,
                    None, // No world_dir for undo/redo — paths are absolute
                    pending,
                );
                format!("modified '{}'", name)
            } else {
                format!("entity id {} not found for modify", id.0)
            }
        }
        wt::EditOp::SetEnvironment { env } => {
            if let Some(color) = env.background_color {
                commands.insert_resource(ClearColor(Color::srgba(
                    color[0], color[1], color[2], color[3],
                )));
            }
            if let Some(intensity) = env.ambient_intensity {
                let color = env
                    .ambient_color
                    .map(|c| Color::srgba(c[0], c[1], c[2], c[3]))
                    .unwrap_or(Color::WHITE);
                commands.insert_resource(GlobalAmbientLight {
                    color,
                    brightness: intensity,
                    affects_lightmapped_meshes: true,
                });
            }
            "restored environment".to_string()
        }
        wt::EditOp::SetCamera { camera } => {
            if let Some(cam_entity) = registry.get_entity("main_camera") {
                let transform = Transform::from_translation(Vec3::from_array(camera.position))
                    .looking_at(Vec3::from_array(camera.look_at), Vec3::Y);
                commands.entity(cam_entity).insert(transform);
                commands.entity(cam_entity).insert(Projection::Perspective(
                    PerspectiveProjection {
                        fov: camera.fov_degrees.to_radians(),
                        ..default()
                    },
                ));
                "restored camera".to_string()
            } else {
                "main_camera not found".to_string()
            }
        }
        wt::EditOp::ModifyWorld { patch } => {
            // The scene-wide settings the live scene keeps resources for:
            // environment and camera apply like their Set* counterparts;
            // the rest is document state, re-read on reload.
            let mut applied = Vec::new();
            if let Some(Some(env)) = &patch.environment {
                if let Some(color) = env.background_color {
                    commands.insert_resource(ClearColor(Color::srgba(
                        color[0], color[1], color[2], color[3],
                    )));
                }
                if let Some(intensity) = env.ambient_intensity {
                    let color = env
                        .ambient_color
                        .map(|c| Color::srgba(c[0], c[1], c[2], c[3]))
                        .unwrap_or(Color::WHITE);
                    commands.insert_resource(GlobalAmbientLight {
                        color,
                        brightness: intensity,
                        affects_lightmapped_meshes: true,
                    });
                }
                applied.push("environment");
            }
            if let Some(Some(camera)) = &patch.camera
                && let Some(cam_entity) = registry.get_entity("main_camera")
            {
                let transform = Transform::from_translation(Vec3::from_array(camera.position))
                    .looking_at(Vec3::from_array(camera.look_at), Vec3::Y);
                commands.entity(cam_entity).insert(transform);
                commands.entity(cam_entity).insert(Projection::Perspective(
                    PerspectiveProjection {
                        fov: camera.fov_degrees.to_radians(),
                        ..default()
                    },
                ));
                applied.push("camera");
            }
            if applied.is_empty() {
                "modified world settings".to_string()
            } else {
                format!("restored {}", applied.join(" and "))
            }
        }
        wt::EditOp::Batch { ops } => {
            // Every delete first, then every spawn in one pass, which
            // places each under a parent spawned with it whatever the
            // order: a batch that lists a child before its parent would
            // otherwise put the respawned child under the old parent, and
            // that parent's despawn would take it.
            let mut flat = Vec::new();
            let mut stack: Vec<&wt::EditOp> = ops.iter().rev().collect();
            while let Some(op) = stack.pop() {
                match op {
                    wt::EditOp::Batch { ops } => stack.extend(ops.iter().rev()),
                    op => flat.push(op),
                }
            }
            let mut descriptions = Vec::new();
            for op in flat
                .iter()
                .filter(|op| matches!(op, wt::EditOp::DeleteEntity { .. }))
            {
                descriptions.push(apply_edit_op(
                    op,
                    commands,
                    meshes,
                    materials,
                    registry,
                    next_entity_id,
                    behavior_state,
                    asset_server,
                    pending_gltf,
                    audio_engine,
                    pending.as_deref_mut(),
                ));
            }
            let spawns: Vec<wt::WorldEntity> = flat
                .iter()
                .filter_map(|op| match op {
                    wt::EditOp::SpawnEntity { entity } => Some(entity.clone()),
                    _ => None,
                })
                .collect();
            if !spawns.is_empty() {
                spawn_world_entities(
                    &spawns,
                    commands,
                    meshes,
                    materials,
                    registry,
                    next_entity_id,
                    behavior_state,
                    asset_server,
                    pending_gltf,
                    None, // No world_dir for undo/redo — paths are absolute
                    pending.as_deref_mut(),
                );
                descriptions.extend(
                    spawns
                        .iter()
                        .map(|we| format!("re-spawned '{}'", we.name.as_str())),
                );
            }
            for op in flat.iter().filter(|op| {
                !matches!(
                    op,
                    wt::EditOp::DeleteEntity { .. } | wt::EditOp::SpawnEntity { .. }
                )
            }) {
                descriptions.push(apply_edit_op(
                    op,
                    commands,
                    meshes,
                    materials,
                    registry,
                    next_entity_id,
                    behavior_state,
                    asset_server,
                    pending_gltf,
                    audio_engine,
                    pending.as_deref_mut(),
                ));
            }
            descriptions.join("; ")
        }
        wt::EditOp::SetAmbience { ambience } => {
            // Convert from world-types AmbienceLayerDef to gen AmbienceLayerDef
            let layers: Vec<super::commands::AmbienceLayerDef> = ambience
                .iter()
                .map(|layer| super::commands::AmbienceLayerDef {
                    name: layer.name.clone(),
                    sound: convert_audio_source_to_ambient_sound(&layer.source),
                    volume: layer.volume,
                })
                .collect();

            let cmd = super::commands::AmbienceCmd {
                layers,
                master_volume: None,
                reverb: None,
            };

            audio::handle_set_ambience(cmd, audio_engine);
            "restored ambience".to_string()
        }
        wt::EditOp::SpawnAudioEmitter { name, audio } => {
            let cmd = super::commands::AudioEmitterCmd {
                name: name.clone(),
                sound: convert_audio_def_to_emitter_sound(audio),
                volume: audio.volume,
                radius: audio.radius.unwrap_or(10.0),
                entity: None,   // Entity attachment not preserved in AudioDef
                position: None, // Position not preserved in AudioDef
            };

            audio::handle_spawn_audio_emitter(
                cmd,
                audio_engine,
                commands,
                registry,
                next_entity_id,
                pending,
            );
            format!("re-spawned audio emitter '{}'", name)
        }
        wt::EditOp::RemoveAudioEmitter { name, audio: _ } => {
            audio::handle_remove_audio_emitter(name, audio_engine);
            format!("removed audio emitter '{}'", name)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_undo(
    parent_query: &Query<&ChildOf>,
    undo_stack: &mut ResMut<UndoStack>,
    commands: &mut Commands,
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<StandardMaterial>>,
    registry: &mut ResMut<NameRegistry>,
    next_entity_id: &mut ResMut<NextEntityId>,
    behavior_state: &mut BehaviorState,
    asset_server: &Res<AssetServer>,
    pending_gltf: &mut ResMut<PendingGltfLoads>,
    audio_engine: &mut audio::AudioEngine,
    pending: &mut PendingEdits,
    dialogues: &Query<&crate::character::DialogueTree>,
    marks: &MarkQueries,
) -> GenResponse {
    let op = match undo_stack.undo() {
        Some(op) => op,
        None => return GenResponse::NothingToUndo,
    };
    let kept_marks = live_marks(&op, registry, pending, marks);
    let live = live_dialogues(&op, registry, dialogues, pending);
    // An NPC the undo deletes (a spawn undone) comes back on redo saying
    // what it says now.
    let index = undo_stack.history.cursor;
    if let Some(redone) = undo_stack.npcs_mut(index, true) {
        keep_deleted_dialogues(&op, redone, registry, dialogues, pending);
    }
    let kept = keep_children(&op, registry, parent_query, pending, commands);

    let description = apply_edit_op(
        &op,
        commands,
        meshes,
        materials,
        registry,
        next_entity_id,
        behavior_state,
        asset_server,
        pending_gltf,
        audio_engine,
        Some(pending),
    );
    reattach_children(kept, registry, commands, pending);
    if let Some(sky) = undo_stack.undone_sky() {
        commands.insert_resource(sky);
    }
    restore_kept(&op, &undo_stack.undone_kept(), registry, commands, pending);
    restore_marks(kept_marks, registry, commands, pending);
    let npcs = with_live_dialogues(undo_stack.undone_npcs(), &live);
    restore_npcs(
        &op,
        &npcs,
        commands,
        meshes,
        materials,
        registry,
        asset_server,
        pending,
    );
    GenResponse::Undone { description }
}

#[allow(clippy::too_many_arguments)]
fn handle_redo(
    parent_query: &Query<&ChildOf>,
    undo_stack: &mut ResMut<UndoStack>,
    commands: &mut Commands,
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<StandardMaterial>>,
    registry: &mut ResMut<NameRegistry>,
    next_entity_id: &mut ResMut<NextEntityId>,
    behavior_state: &mut BehaviorState,
    asset_server: &Res<AssetServer>,
    pending_gltf: &mut ResMut<PendingGltfLoads>,
    audio_engine: &mut audio::AudioEngine,
    pending: &mut PendingEdits,
    dialogues: &Query<&crate::character::DialogueTree>,
    marks: &MarkQueries,
) -> GenResponse {
    let op = match undo_stack.redo() {
        Some(op) => op,
        None => return GenResponse::NothingToRedo,
    };
    let kept_marks = live_marks(&op, registry, pending, marks);
    let live = live_dialogues(&op, registry, dialogues, pending);
    // An NPC the redo deletes (a delete redone) comes back on undo saying
    // what it says now.
    if let Some(index) = undo_stack.history.cursor.checked_sub(1)
        && let Some(undone) = undo_stack.npcs_mut(index, false)
    {
        keep_deleted_dialogues(&op, undone, registry, dialogues, pending);
    }
    let kept = keep_children(&op, registry, parent_query, pending, commands);

    let description = apply_edit_op(
        &op,
        commands,
        meshes,
        materials,
        registry,
        next_entity_id,
        behavior_state,
        asset_server,
        pending_gltf,
        audio_engine,
        Some(pending),
    );
    reattach_children(kept, registry, commands, pending);
    if let Some(sky) = undo_stack.redone_sky() {
        commands.insert_resource(sky);
    }
    restore_kept(&op, &undo_stack.redone_kept(), registry, commands, pending);
    restore_marks(kept_marks, registry, commands, pending);
    let npcs = with_live_dialogues(undo_stack.redone_npcs(), &live);
    restore_npcs(
        &op,
        &npcs,
        commands,
        meshes,
        materials,
        registry,
        asset_server,
        pending,
    );
    GenResponse::Redone { description }
}

/// What an entity holds beside its record that a respawn would lose: the
/// role a bulk edit finds it by, its placement tier and the blockout's
/// marker. A label hung on it is not kept.
#[derive(Clone, Default)]
struct KeptMarks {
    role: Option<crate::worldgen::SemanticRole>,
    tier: Option<crate::worldgen::PlacementTier>,
    blockout: Option<(String, String)>,
}

impl KeptMarks {
    fn any(&self) -> bool {
        self.role.is_some() || self.tier.is_some() || self.blockout.is_some()
    }
}

/// The marks `entity` has as of this frame: those set or put back this
/// frame, else the scene's.
fn marks_now(entity: Entity, pending: &PendingEdits, q: &MarkQueries) -> KeptMarks {
    if let Some(marks) = pending.marks.get(&entity) {
        return marks.clone();
    }
    KeptMarks {
        role: q.role.get(entity).ok().copied(),
        tier: q.tier.get(entity).ok().copied(),
        blockout: q
            .blockout
            .get(entity)
            .ok()
            .map(|(_, b)| (b.region_id.clone(), b.pass.clone())),
    }
}

/// The queries [`live_marks`] reads.
struct MarkQueries<'a, 'w, 's> {
    role: &'a Query<'w, 's, &'static crate::worldgen::SemanticRole>,
    tier: &'a Query<'w, 's, &'static crate::worldgen::PlacementTier>,
    blockout: &'a Query<'w, 's, (Entity, &'static crate::worldgen::BlockoutGenerated)>,
}

/// The marks of each entity the op deletes and respawns under its id, read
/// before it goes: they are not in the history, so an undo or redo puts
/// back what the entity has now, an earlier respawn this frame included.
fn live_marks(
    op: &wt::EditOp,
    registry: &NameRegistry,
    pending: &PendingEdits,
    q: &MarkQueries,
) -> std::collections::HashMap<wt::EntityId, KeptMarks> {
    let (deleted, spawned) = deleted_and_spawned(op);
    deleted
        .intersection(&spawned)
        .filter_map(|id| {
            let marks = marks_now(registry.get_entity_by_id(id)?, pending, q);
            marks.any().then_some((*id, marks))
        })
        .collect()
}

/// Put the marks [`live_marks`] read on the entities respawned under
/// their ids, and keep them for a later respawn in the frame.
fn restore_marks(
    marks: std::collections::HashMap<wt::EntityId, KeptMarks>,
    registry: &NameRegistry,
    commands: &mut Commands,
    pending: &mut PendingEdits,
) {
    for (id, marks) in marks {
        let Some(entity) = registry.get_entity_by_id(&id) else {
            continue;
        };
        pending.marks.insert(entity, marks.clone());
        let mut e = commands.entity(entity);
        if let Some(role) = marks.role {
            e.insert(role);
        }
        if let Some(tier) = marks.tier {
            e.insert(tier);
        }
        if let Some((region_id, pass)) = marks.blockout {
            e.insert(crate::worldgen::BlockoutGenerated { region_id, pass });
        }
    }
}

/// The dialogue each entity the op respawns has now, by id, read before the
/// op despawns it: a dialogue is not in the history, so an undo or redo
/// keeps what the NPC says now. An id no live entity holds (a delete undone,
/// or the originals a creation replaced) is absent, and the dialogue the
/// entry captured stands.
fn live_dialogues(
    op: &wt::EditOp,
    registry: &NameRegistry,
    dialogues: &Query<&crate::character::DialogueTree>,
    pending: &PendingEdits,
) -> std::collections::HashMap<wt::EntityId, Option<crate::character::DialogueTree>> {
    let mut live = std::collections::HashMap::new();
    let mut ops = vec![op];
    while let Some(op) = ops.pop() {
        match op {
            wt::EditOp::Batch { ops: inner } => ops.extend(inner),
            wt::EditOp::SpawnEntity { entity: we } => {
                if let Some(tree) = live_dialogue(&we.id, registry, dialogues, pending) {
                    live.insert(we.id, tree);
                }
            }
            _ => {}
        }
    }
    live
}

/// The dialogue the entity holding `id` has now, read through this frame's
/// edits: `None` when no live entity holds the id, or when it was respawned
/// earlier this frame with no dialogue yet (as good as absent, so an
/// entry's own tree stands).
fn live_dialogue(
    id: &wt::EntityId,
    registry: &NameRegistry,
    dialogues: &Query<&crate::character::DialogueTree>,
    pending: &PendingEdits,
) -> Option<Option<crate::character::DialogueTree>> {
    let entity = registry.get_entity_by_id(id)?;
    match pending.dialogues.get(&entity) {
        Some(tree) => Some(Some(tree.clone())),
        None if pending.spawns.contains_key(&entity) => None,
        None => Some(dialogues.get(entity).ok().cloned()),
    }
}

/// For each NPC `op` deletes and does not respawn, read before it goes:
/// the restore that brings it back (`restores`, the other direction's)
/// takes the dialogue it has now, since a dialogue is not in the history.
fn keep_deleted_dialogues(
    op: &wt::EditOp,
    restores: &mut NpcRestores,
    registry: &NameRegistry,
    dialogues: &Query<&crate::character::DialogueTree>,
    pending: &PendingEdits,
) {
    let (deleted, spawned) = deleted_and_spawned(op);
    for id in deleted.difference(&spawned) {
        if let Some(restore) = restores.get_mut(id)
            && let Some(tree) = live_dialogue(id, registry, dialogues, pending)
        {
            restore.dialogue = tree;
        }
    }
}

/// The ids an op deletes and those it spawns, through its batches.
fn deleted_and_spawned(
    op: &wt::EditOp,
) -> (
    std::collections::HashSet<wt::EntityId>,
    std::collections::HashSet<wt::EntityId>,
) {
    let mut deleted = std::collections::HashSet::new();
    let mut spawned = std::collections::HashSet::new();
    let mut ops = vec![op];
    while let Some(op) = ops.pop() {
        match op {
            wt::EditOp::Batch { ops: inner } => ops.extend(inner),
            wt::EditOp::DeleteEntity { id } => {
                deleted.insert(*id);
            }
            wt::EditOp::SpawnEntity { entity: we } => {
                spawned.insert(we.id);
            }
            _ => {}
        }
    }
    (deleted, spawned)
}

/// The id each entity the op spawns has, by its name, through its batches.
fn spawned_names(op: &wt::EditOp) -> std::collections::HashMap<String, wt::EntityId> {
    let mut names = std::collections::HashMap::new();
    let mut ops = vec![op];
    while let Some(op) = ops.pop() {
        match op {
            wt::EditOp::Batch { ops: inner } => ops.extend(inner),
            wt::EditOp::SpawnEntity { entity: we } => {
                names.insert(we.name.as_str().to_string(), we.id);
            }
            _ => {}
        }
    }
    names
}

/// Before an undo or redo deletes and respawns an entity, take its named
/// children off it, so the despawn does not take them too: each, with the
/// id of the parent it goes back under. The children are those under it as
/// of this frame (an earlier undo, spawn or reparent in the frame counts).
/// An entity the op replaces with another of its name under another id (a
/// replaced light's undo or redo) hands its children to that one. A child
/// the op deletes itself goes.
fn keep_children(
    op: &wt::EditOp,
    registry: &NameRegistry,
    parent_query: &Query<&ChildOf>,
    pending: &PendingEdits,
    commands: &mut Commands,
) -> Vec<(wt::EntityId, Entity)> {
    let (deleted, spawned) = deleted_and_spawned(op);
    let mut respawned: std::collections::HashMap<Entity, wt::EntityId> = deleted
        .intersection(&spawned)
        .filter_map(|id| Some((registry.get_entity_by_id(id)?, *id)))
        .collect();
    let spawned_names = spawned_names(op);
    for id in deleted.difference(&spawned) {
        if let Some(entity) = registry.get_entity_by_id(id)
            && let Some(name) = registry.get_name(entity)
            && let Some(heir) = spawned_names.get(name)
        {
            respawned.insert(entity, *heir);
        }
    }
    let mut kept = Vec::new();
    for (_, child) in registry.all_names() {
        let Some(child_id) = registry.get_id(child) else {
            continue;
        };
        if deleted.contains(&child_id) {
            continue;
        }
        if let Some(parent) = parent_now(child, pending, parent_query)
            && let Some(parent_id) = respawned.get(&parent)
        {
            commands.entity(child).remove::<ChildOf>();
            kept.push((*parent_id, child));
        }
    }
    kept
}

/// Put the children [`keep_children`] took off back under their respawned
/// parents; their transforms are local to it, so they stay where they were.
fn reattach_children(
    kept: Vec<(wt::EntityId, Entity)>,
    registry: &NameRegistry,
    commands: &mut Commands,
    pending: &mut PendingEdits,
) {
    for (parent_id, child) in kept {
        if let Some(parent) = registry.get_entity_by_id(&parent_id) {
            commands.entity(child).insert(ChildOf(parent));
            pending.parents.insert(child, Some(parent));
            // A child spawned this frame is its record from here on: it
            // names the parent it now has (another id when a replaced
            // light hands it on).
            if let Some(spawned) = pending.spawns.get_mut(&child) {
                spawned.parent = Some(parent_id);
            }
        }
    }
}

/// `npcs` with each dialogue replaced by the live one, where there is one.
fn with_live_dialogues(
    mut npcs: NpcRestores,
    live: &std::collections::HashMap<wt::EntityId, Option<crate::character::DialogueTree>>,
) -> NpcRestores {
    for (id, restore) in npcs.iter_mut() {
        if let Some(dialogue) = live.get(id) {
            restore.dialogue = dialogue.clone();
        }
    }
    npcs
}

/// Make the entities an undone or redone op spawned NPCs again where the
/// edit recorded one: the op's records hold the place, the material and
/// the record, not the walk, the marker or the body.
#[allow(clippy::too_many_arguments)]
fn restore_npcs(
    op: &wt::EditOp,
    npcs: &NpcRestores,
    commands: &mut Commands,
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<StandardMaterial>>,
    registry: &NameRegistry,
    asset_server: &AssetServer,
    pending: &mut PendingEdits,
) {
    match op {
        wt::EditOp::Batch { ops } => {
            for op in ops {
                restore_npcs(
                    op,
                    npcs,
                    commands,
                    meshes,
                    materials,
                    registry,
                    asset_server,
                    pending,
                );
            }
        }
        wt::EditOp::SpawnEntity { entity: we } => {
            if let Some(restore) = npcs.get(&we.id)
                && let Some(entity) = registry.get_entity_by_id(&we.id)
            {
                if we.shape.is_some() || we.mesh_asset.is_some() {
                    // A body of its own, which the respawn drew.
                    crate::character::npc::make_character(
                        commands,
                        entity,
                        restore.npc.clone(),
                        restore.behavior.clone(),
                    );
                } else {
                    let mat = we.material.clone().unwrap_or_default();
                    let (material, _) = textured_material(&mat, None, asset_server);
                    crate::character::npc::make_npc(
                        commands,
                        entity,
                        meshes,
                        restore.npc.clone(),
                        restore.behavior.clone(),
                        materials.add(material),
                    );
                }
                if let Some(dialogue) = &restore.dialogue {
                    commands.entity(entity).insert(dialogue.clone());
                    pending.dialogues.insert(entity, dialogue.clone());
                }
                // A later undo, redo or edit in this frame reads these: the
                // components are deferred inserts.
                pending.npcs.insert(entity, restore.clone());
            }
        }
        _ => {}
    }
}

/// Make each loaded entity whose record holds an `ext-npc` block that
/// reads an NPC again: its walk, its ground, its dialogue and nameplate,
/// on the body its record drew. A block that is not an object makes no
/// character and rides along in the record; one that cannot be read in
/// part makes a character without that part (`ext_npc::read`).
fn make_loaded_npcs(
    world_entities: &[wt::WorldEntity],
    commands: &mut Commands,
    registry: &NameRegistry,
    pending: &mut PendingEdits,
) {
    use crate::character::ext_npc;
    for we in world_entities {
        let Some(block) = we.extra.get(ext_npc::EXTENSION) else {
            continue;
        };
        let Some(read) = ext_npc::read(block) else {
            tracing::warn!(
                "'{}': its {} is not an object, so it is no character; it is kept as written",
                we.name.as_str(),
                ext_npc::EXTENSION
            );
            continue;
        };
        // One skipped for a name already in the scene is not this record.
        let Some(entity) = registry
            .get_entity(we.name.as_str())
            .filter(|e| registry.get_id(*e) == Some(we.id))
        else {
            continue;
        };
        let (npc, behavior, dialogue) = crate::character::npc::from_block(
            block,
            read,
            we.name.as_str(),
            Vec3::from_array(we.transform.position),
            we.id.0,
        );
        crate::character::npc::make_character(commands, entity, npc.clone(), behavior.clone());
        if let Some(dialogue) = &dialogue {
            commands.entity(entity).insert(dialogue.clone());
            pending.dialogues.insert(entity, dialogue.clone());
        }
        // An edit later this frame reads these: the inserts are deferred.
        pending.npcs.insert(
            entity,
            NpcRestore {
                npc,
                behavior,
                dialogue,
            },
        );
    }
}

// ---------------------------------------------------------------------------
// Scene management
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_clear_scene(
    keep_camera: bool,
    keep_lights: bool,
    commands: &mut Commands,
    registry: &mut NameRegistry,
    gen_entities: &Query<&GenEntity>,
    audio_engine: &mut audio::AudioEngine,
    behavior_state: &mut BehaviorState,
    pending_world: &mut PendingWorldSetup,
) -> GenResponse {
    let mut removed = 0;
    let all_names: Vec<(String, bevy::ecs::entity::Entity)> = registry
        .all_names()
        .map(|(n, e)| (n.to_string(), e))
        .collect();

    for (name, entity) in &all_names {
        // Optionally keep cameras and lights
        if let Ok(gen_ent) = gen_entities.get(*entity) {
            if keep_camera && gen_ent.entity_type == GenEntityType::Camera {
                continue;
            }
            if keep_lights && gen_ent.entity_type == GenEntityType::Light {
                continue;
            }
        }

        commands.entity(*entity).despawn();
        registry.remove_by_name(name);
        removed += 1;
    }

    // Stop all audio
    audio_engine.stop_all();

    // Reset behavior state
    behavior_state.elapsed = 0.0;
    behavior_state.paused = false;

    // Clear any pending world setup
    pending_world.active = None;

    GenResponse::SceneCleared {
        removed_count: removed,
    }
}

// ---------------------------------------------------------------------------
// glTF/GLB export
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn handle_export_gltf(
    path: Option<&str>,
    workspace: &GenWorkspace,
    registry: &NameRegistry,
    transforms: &Query<&Transform>,
    gen_entities: &Query<&GenEntity>,
    parent_query: &Query<&ChildOf>,
    children: &Query<&Children>,
    labels: &Query<(), With<crate::ui::EntityLabel>>,
    material_handles: &Query<&MeshMaterial3d<StandardMaterial>>,
    material_assets: &Assets<StandardMaterial>,
    mesh_handles: &Query<&Mesh3d>,
    mesh_assets: &Assets<Mesh>,
) -> GenResponse {
    // Resolve output path: use provided path or default to {workspace}/exports/{datetime}.glb
    let output_path = match path {
        Some(p) if !p.is_empty() => {
            if std::path::Path::new(p).extension().is_some_and(|ext| {
                ext.eq_ignore_ascii_case("glb") || ext.eq_ignore_ascii_case("gltf")
            }) {
                p.to_string()
            } else {
                format!("{}.glb", p)
            }
        }
        _ => {
            let datetime = format_export_datetime();
            let exports_dir = workspace.path.join("exports");
            exports_dir
                .join(format!("{}.glb", datetime))
                .to_string_lossy()
                .into_owned()
        }
    };

    match super::gltf_export::export_glb(
        std::path::Path::new(&output_path),
        registry,
        transforms,
        gen_entities,
        parent_query,
        children,
        labels,
        material_handles,
        material_assets,
        mesh_handles,
        mesh_assets,
    ) {
        Ok(()) => GenResponse::Exported { path: output_path },
        Err(e) => GenResponse::Error { message: e },
    }
}

/// Export the current world to the export/ folder in the world skill directory.
/// Supports two formats: "glb" (binary, default) or "gltf" (JSON + BIN).
#[allow(clippy::too_many_arguments)]
fn handle_export_world(
    format: Option<&str>,
    workspace: &GenWorkspace,
    registry: &NameRegistry,
    transforms: &Query<&Transform>,
    gen_entities: &Query<&GenEntity>,
    parent_query: &Query<&ChildOf>,
    children: &Query<&Children>,
    labels: &Query<(), With<crate::ui::EntityLabel>>,
    material_handles: &Query<&MeshMaterial3d<StandardMaterial>>,
    material_assets: &Assets<StandardMaterial>,
    mesh_handles: &Query<&Mesh3d>,
    mesh_assets: &Assets<Mesh>,
) -> GenResponse {
    // Determine export format (default: glb)
    let export_format = format.unwrap_or("glb").to_lowercase();

    // Find the current world directory
    // First try the most recent saved/loaded world
    let world_dir = workspace
        .path
        .join("skills")
        .join("current") // We'll track this via CurrentWorld resource
        .canonicalize()
        .ok();

    // If no current world, try to find the most recently modified world
    let world_dir = match world_dir {
        Some(dir) => dir,
        None => {
            // Find the most recently modified world skill
            let skills_dir = workspace.path.join("skills");
            if !skills_dir.exists() {
                return GenResponse::Error {
                    message: "No skills directory found. Save a world first with gen_save_world."
                        .to_string(),
                };
            }

            let mut worlds: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
            if let Ok(entries) = std::fs::read_dir(&skills_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir()
                        && path.join("world.ron").exists()
                        && let Ok(modified) = entry.metadata().and_then(|m| m.modified())
                    {
                        worlds.push((modified, path));
                    }
                }
            }

            match worlds.iter().max_by_key(|(t, _)| *t) {
                Some((_, path)) => path.clone(),
                None => {
                    return GenResponse::Error {
                        message: "No saved worlds found. Save a world first with gen_save_world."
                            .to_string(),
                    };
                }
            }
        }
    };

    // Create export directory
    let export_dir = world_dir.join("export");
    if let Err(e) = std::fs::create_dir_all(&export_dir) {
        return GenResponse::Error {
            message: format!("Failed to create export directory: {}", e),
        };
    }

    match export_format.as_str() {
        "gltf" => {
            // Export as JSON + BIN
            match super::gltf_export::export_gltf(
                &world_dir,
                registry,
                transforms,
                gen_entities,
                parent_query,
                children,
                labels,
                material_handles,
                material_assets,
                mesh_handles,
                mesh_assets,
            ) {
                Ok(()) => GenResponse::Exported {
                    path: export_dir.to_string_lossy().into_owned(),
                },
                Err(e) => GenResponse::Error { message: e },
            }
        }
        _ => {
            // Export as GLB (default)
            let datetime = format_export_datetime();
            let output_path = export_dir.join(format!("{}.glb", datetime));
            match super::gltf_export::export_glb(
                &output_path,
                registry,
                transforms,
                gen_entities,
                parent_query,
                children,
                labels,
                material_handles,
                material_assets,
                mesh_handles,
                mesh_assets,
            ) {
                Ok(()) => GenResponse::Exported {
                    path: output_path.to_string_lossy().into_owned(),
                },
                Err(e) => GenResponse::Error { message: e },
            }
        }
    }
}

/// Export the current world as a self-contained HTML file using Three.js.
///
/// Reads the saved `world.ron` manifest and generates HTML with embedded
/// Three.js scene, procedural Web Audio, and animated behaviors.
fn handle_export_html(workspace: &GenWorkspace, current_world: &CurrentWorld) -> GenResponse {
    // Find the world directory — prefer current world, fallback to most recent
    let world_dir = current_world.path.clone().or_else(|| {
        let skills_dir = workspace.path.join("skills");
        let mut worlds: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&skills_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir()
                    && path.join("world.ron").exists()
                    && let Ok(modified) = entry.metadata().and_then(|m| m.modified())
                {
                    worlds.push((modified, path));
                }
            }
        }
        worlds
            .iter()
            .max_by_key(|(t, _)| *t)
            .map(|(_, p)| p.clone())
    });

    let Some(world_dir) = world_dir else {
        return GenResponse::Error {
            message: "No saved worlds found. Save a world first with gen_save_world.".to_string(),
        };
    };

    // Read the world manifest (RON format)
    let ron_path = world_dir.join("world.ron");
    if !ron_path.exists() {
        return GenResponse::Error {
            message: format!(
                "No world.ron found in {}. Save a world first with gen_save_world.",
                world_dir.display()
            ),
        };
    }

    let manifest: localgpt_world_types::WorldManifest = {
        let ron_content = match std::fs::read_to_string(&ron_path) {
            Ok(c) => c,
            Err(e) => {
                return GenResponse::Error {
                    message: format!("Failed to read world.ron: {}", e),
                };
            }
        };
        match ron::from_str(&ron_content) {
            Ok(m) => m,
            Err(e) => {
                return GenResponse::Error {
                    message: format!("Failed to parse world.ron: {}", e),
                };
            }
        }
    };

    // Generate HTML with the shared web viewer (localgpt-world-export).
    // The page is `<world>/export/index.html`: the world's files are one
    // folder up, and the viewer puts the base straight before a name.
    let html = localgpt_world_export::html::generate_html_with(
        &manifest,
        &localgpt_world_export::ExportOptions {
            asset_base: Some("../assets/".to_string()),
            ..Default::default()
        },
    );

    // Write to export directory
    let export_dir = world_dir.join("export");
    if let Err(e) = std::fs::create_dir_all(&export_dir) {
        return GenResponse::Error {
            message: format!("Failed to create export directory: {}", e),
        };
    }

    let output_path = export_dir.join("index.html");
    match std::fs::write(&output_path, &html) {
        Ok(()) => GenResponse::Exported {
            path: output_path.to_string_lossy().into_owned(),
        },
        Err(e) => GenResponse::Error {
            message: format!("Failed to write HTML: {}", e),
        },
    }
}

// ---------------------------------------------------------------------------
// Export helpers
// ---------------------------------------------------------------------------

/// Format current date/time for export filenames: YYYY-MM-DD_HH-MM-SS
fn format_export_datetime() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};

    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();

    // Convert to datetime components
    let total_secs = duration.as_secs();
    let days = total_secs / 86400;
    let secs_in_day = total_secs % 86400;

    // Unix epoch is January 1, 1970 (Thursday)
    // Calculate year, month, day
    let (year, month, day) = unix_days_to_ymd(days as i64);
    let hour = secs_in_day / 3600;
    let minute = (secs_in_day % 3600) / 60;
    let second = secs_in_day % 60;

    format!(
        "{:04}-{:02}-{:02}_{:02}-{:02}-{:02}",
        year, month, day, hour, minute, second
    )
}

/// Convert Unix days since epoch to (year, month, day)
fn unix_days_to_ymd(days: i64) -> (i32, u32, u32) {
    // Unix epoch: January 1, 1970
    let mut year = 1970i32;
    let mut remaining_days = days;

    loop {
        let days_in_year = if is_leap_year(year) { 366 } else { 365 };
        if remaining_days < days_in_year as i64 {
            break;
        }
        remaining_days -= days_in_year as i64;
        year += 1;
    }

    let days_in_months = if is_leap_year(year) {
        [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
    } else {
        [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
    };

    let mut month = 1u32;
    for &days_in_month in &days_in_months {
        if remaining_days < days_in_month as i64 {
            break;
        }
        remaining_days -= days_in_month as i64;
        month += 1;
    }

    let day = (remaining_days + 1) as u32; // 1-indexed

    (year, month, day)
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

/// A panorama world's name: the moment it was planned, as
/// `panorama_YYYYMMDD_HHMMSS` — the shape chrono's
/// `Utc::now().format("%Y%m%d_%H%M%S")` always gave it. A `jiff::Timestamp`
/// carries no zone and formats as UTC, so the name never depends on the
/// machine's local time.
fn panorama_world_name(now: jiff::Timestamp) -> String {
    format!("panorama_{}", now.strftime("%Y%m%d_%H%M%S"))
}

// ---------------------------------------------------------------------------
// glTF path resolution
// ---------------------------------------------------------------------------

/// Where a world's mesh asset is on disk. The format keeps asset paths
/// relative to the world's `assets/` folder (worlds from Verse, the web and
/// `--world` imports); worlds Gen saved earlier store `assets/...` relative
/// to the world folder itself. Anything else is absolute or relative to the
/// working directory.
pub fn resolve_mesh_asset_path(world_dir: Option<&Path>, path: &str) -> PathBuf {
    let expanded = PathBuf::from(shellexpand::tilde(path).into_owned());
    if let Some(dir) = world_dir
        && expanded.is_relative()
    {
        let in_assets = dir.join("assets").join(&expanded);
        if in_assets.exists() {
            return in_assets;
        }
        if path.starts_with("assets/") {
            return dir.join(&expanded);
        }
    }
    expanded
}

/// Resolve a glTF file path with the following fallback logic:
/// 1. Expand `~` and try as-is
/// 2. Try `{workspace}/{path}`
/// 3. Try `{workspace}/exports/{path}`
/// 4. Walk workspace directory tree looking for a file whose name matches the basename
/// 5. Return None if nothing found
pub fn resolve_gltf_path(path: &str, workspace: &PathBuf) -> Option<PathBuf> {
    // 1. Expand ~ and try as-is
    let expanded = shellexpand::tilde(path).into_owned();
    let p = std::path::Path::new(&expanded);
    if p.exists() {
        return p.canonicalize().ok();
    }

    // 2. {workspace}/{path}
    let wp = workspace.join(&expanded);
    if wp.exists() {
        return wp.canonicalize().ok();
    }

    // 3. {workspace}/exports/{path}
    let ep = workspace.join("exports").join(&expanded);
    if ep.exists() {
        return ep.canonicalize().ok();
    }

    // 4. Walk workspace for matching basename
    let needle = std::path::Path::new(&expanded).file_name()?;
    find_in_dir(workspace, needle)
}

fn find_in_dir(dir: &PathBuf, needle: &OsStr) -> Option<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return None;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_in_dir(&path, needle) {
                return Some(found);
            }
        } else if path.file_name() == Some(needle) {
            return path.canonicalize().ok();
        }
    }

    None
}

// ---------------------------------------------------------------------------
// Fly camera systems
// ---------------------------------------------------------------------------

/// WASD + Space/Q movement relative to camera orientation. Shift is not
/// the camera's: it is the canvas's selection modifier (Shift-click adds),
/// and a key that also flew made the click land on a moving scene.
fn fly_cam_movement(
    keys: Res<ButtonInput<KeyCode>>,
    time: Res<Time>,
    config: Res<FlyCamConfig>,
    mut query: Query<&mut Transform, With<FlyCam>>,
) {
    let Ok(mut transform) = query.single_mut() else {
        return;
    };
    // Cmd/Ctrl + a letter is a command (Cmd+D duplicates), not a step.
    if keys.any_pressed([
        KeyCode::SuperLeft,
        KeyCode::SuperRight,
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
    ]) {
        return;
    }

    let forward = transform.forward().as_vec3();
    let right = transform.right().as_vec3();

    let mut velocity = Vec3::ZERO;
    if keys.pressed(KeyCode::KeyW) {
        velocity += forward;
    }
    if keys.pressed(KeyCode::KeyS) {
        velocity -= forward;
    }
    if keys.pressed(KeyCode::KeyA) {
        velocity -= right;
    }
    if keys.pressed(KeyCode::KeyD) {
        velocity += right;
    }
    if keys.pressed(KeyCode::Space) {
        velocity += Vec3::Y;
    }
    if keys.pressed(KeyCode::KeyQ) {
        velocity -= Vec3::Y;
    }

    if velocity != Vec3::ZERO {
        transform.translation += velocity.normalize() * config.move_speed * time.delta_secs();
    }
}

/// Right-click + mouse drag to rotate the camera (yaw and pitch) — in
/// place, or with Alt held, around the selected entity: an orbit, which
/// keeps the selection where it is on screen while the view swings round.
fn fly_cam_look(
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    config: Res<FlyCamConfig>,
    mut motion_reader: MessageReader<MouseMotion>,
    selection: Option<Res<crate::inspector::InspectorSelection>>,
    globals: Query<&GlobalTransform>,
    mut query: Query<&mut Transform, With<FlyCam>>,
) {
    let delta: Vec2 = motion_reader.read().map(|e| e.delta).sum();
    if delta == Vec2::ZERO || !mouse.pressed(MouseButton::Right) {
        return;
    }

    let Ok(mut transform) = query.single_mut() else {
        return;
    };

    let yaw = -delta.x * config.look_sensitivity;
    let pitch = -delta.y * config.look_sensitivity;
    let max_pitch = 89.0_f32.to_radians();

    // Alt: the selected entity is the pivot. Eye and view turn together
    // about it, so it stays put on screen.
    let pivot = keys
        .any_pressed([KeyCode::AltLeft, KeyCode::AltRight])
        .then(|| selection.as_ref()?.entity)
        .flatten()
        .and_then(|entity| globals.get(entity).ok())
        .map(|global| global.translation());
    if let Some(pivot) = pivot {
        transform.rotate_around(pivot, Quat::from_rotation_y(yaw));
        let right = transform.right().as_vec3();
        let pitched = Quat::from_axis_angle(right, pitch);
        let new_forward = pitched * transform.forward().as_vec3();
        if new_forward.y.asin().abs() < max_pitch {
            transform.rotate_around(pivot, pitched);
        }
        return;
    }

    // Apply yaw (rotate around global Y axis)
    transform.rotate_y(yaw);

    // Apply pitch (rotate around local X axis) with clamping
    let right = transform.right().as_vec3();
    let new_rotation = Quat::from_axis_angle(right, pitch) * transform.rotation;

    // Clamp pitch: check the angle between the camera's forward and the horizontal plane
    let new_forward = new_rotation * Vec3::NEG_Z;
    let pitch_angle = new_forward.y.asin();

    if pitch_angle.abs() < max_pitch {
        transform.rotation = new_rotation;
    }
}

/// Scroll wheel adjusts movement speed.
fn fly_cam_scroll_speed(
    mut scroll_reader: MessageReader<MouseWheel>,
    mut config: ResMut<FlyCamConfig>,
) {
    for event in scroll_reader.read() {
        config.move_speed = (config.move_speed * (1.0 + event.y * 0.1)).clamp(0.5, 100.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::world::CommandQueue;

    mod sky;

    /// A loaded world saves with nothing invented: spawn the instances
    /// conformance world into a real scene, snapshot every entity the way a
    /// save does (scene rebuilt, then reconciled with its record), fold the
    /// parts back — and get the file's overrides exactly.
    #[test]
    fn loaded_instances_save_their_overrides_unchanged() {
        use bevy::ecs::system::RunSystemOnce;
        let text = include_str!("../../../world-types/conformance/instances.json");
        let original: wt::WorldManifest = serde_json::from_str(text).unwrap();
        let mut expanded = original.clone();
        expanded.expand_instances();

        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::asset::AssetPlugin {
                file_path: "/".to_string(),
                ..default()
            },
            bevy::image::ImagePlugin::default(),
        ))
        .init_asset::<StandardMaterial>()
        .init_asset::<Mesh>()
        .init_asset::<WorldAsset>()
        .init_resource::<NameRegistry>()
        .init_resource::<NextEntityId>()
        .init_resource::<BehaviorState>()
        .init_resource::<PendingGltfLoads>();

        let entities = expanded.entities.clone();
        app.world_mut()
            .run_system_once(
                move |mut commands: Commands,
                      mut meshes: ResMut<Assets<Mesh>>,
                      mut materials: ResMut<Assets<StandardMaterial>>,
                      mut registry: ResMut<NameRegistry>,
                      mut next: ResMut<NextEntityId>,
                      mut behavior_state: ResMut<BehaviorState>,
                      asset_server: Res<AssetServer>,
                      mut pending: ResMut<PendingGltfLoads>| {
                    spawn_world_entities(
                        &entities,
                        &mut commands,
                        &mut meshes,
                        &mut materials,
                        &mut registry,
                        &mut next,
                        &mut behavior_state,
                        &asset_server,
                        &mut pending,
                        None,
                        None,
                    );
                },
            )
            .unwrap();
        app.update();

        type Scene<'w, 's> = (
            Query<'w, 's, &'static Transform>,
            Query<'w, 's, &'static ParametricShape>,
            Query<'w, 's, &'static MeshMaterial3d<StandardMaterial>>,
            Res<'w, Assets<StandardMaterial>>,
            Query<'w, 's, &'static Visibility>,
            Query<'w, 's, &'static DirectionalLight>,
            Query<'w, 's, &'static PointLight>,
            Query<'w, 's, &'static SpotLight>,
            Query<'w, 's, &'static EntityBehaviors>,
            Query<'w, 's, &'static audio::AudioEmitter>,
            Query<'w, 's, &'static ChildOf>,
            Query<'w, 's, &'static GltfSource>,
            Query<'w, 's, &'static MaterialTextures>,
            Query<'w, 's, &'static super::super::extras::Authored>,
            Res<'w, NameRegistry>,
        );
        let saved = app
            .world_mut()
            .run_system_once(|scene: Scene| {
                let (tr, ps, mh, mats, vis, dl, pl, sl, bq, ae, pq, gs, mt, au, reg) = &scene;
                let sq = SnapshotQueries {
                    transforms: tr,
                    parametric_shapes: ps,
                    material_handles: mh,
                    materials: mats,
                    visibility_query: vis,
                    directional_lights: dl,
                    point_lights: pl,
                    spot_lights: sl,
                    behaviors_query: bq.as_readonly(),
                    audio_emitters: ae,
                    parent_query: pq,
                    gltf_sources: gs,
                    material_textures: Some(mt),
                    authored: Some(au),
                    npc_behaviors: None,
                    registry: reg,
                };
                reg.all_names()
                    .map(|(name, e)| {
                        let we = snapshot_entity(name, e, reg.get_id(e).unwrap(), &sq);
                        let part_of = au.get(e).ok().and_then(|a| a.part_of.clone());
                        (we, part_of)
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap();

        let mut roots = Vec::new();
        let mut parts: std::collections::HashMap<_, Vec<_>> = Default::default();
        for (we, part_of) in saved {
            match part_of {
                Some(link) => parts
                    .entry(link.instance)
                    .or_default()
                    .push((link.part, we)),
                None => roots.push(we),
            }
        }
        let library = super::super::extras::CreationLibrary {
            creations: original.creations.clone(),
        };
        library.fold_parts(&mut roots, &parts);
        for want in original.entities.iter().filter(|e| e.instance_of.is_some()) {
            let got = roots
                .iter()
                .find(|e| e.id == want.id)
                .expect("instance saved");
            assert_eq!(
                got.instance_of, want.instance_of,
                "{}: overrides changed by a load and save",
                want.name
            );
            assert_eq!(got.transform, want.transform, "{}", want.name);
        }
    }

    fn registry_with(names: &[&str]) -> NameRegistry {
        let mut registry = NameRegistry::default();
        for (i, name) in names.iter().enumerate() {
            registry.insert_with_id(
                name.to_string(),
                Entity::from_bits(i as u64 + 1),
                wt::EntityId(i as u64 + 1),
            );
        }
        registry
    }

    /// An item that makes an entity its own parent is refused for that, and
    /// a later item's cycle through the same entity is still reported.
    #[test]
    fn a_self_parent_item_does_not_hide_a_later_cycle() {
        let registry = registry_with(&["a", "b"]);
        let a = registry.get_entity("a").unwrap();
        let b = registry.get_entity("b").unwrap();
        let mut first = modify_cmd("b");
        first.parent = Some(Some("b".into()));
        let mut second = modify_cmd("a");
        second.parent = Some(Some("b".into()));
        // b is under a.
        let problems =
            validate_modify_batch(&[first, second], &registry, |e| (e == b).then_some(a));
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems[0].contains("its own parent"), "{problems:?}");
        assert!(
            problems[1].contains("'a'") && problems[1].contains("'b'"),
            "{problems:?}"
        );
    }

    /// An edit of an entity that does not exist says so first, whatever
    /// else is wrong with it.
    #[test]
    fn a_missing_entity_is_reported_before_its_parent() {
        let (mut app, mut link) = dock_and_bobbing_boat("missing-first", [1.0, 1.0, 1.0]);
        let mut cmd = modify_cmd("ghost");
        cmd.parent = Some(Some("nowhere".into()));
        match link.send(&mut app, GenCommand::ModifyEntity(cmd)) {
            GenResponse::Error { message } => {
                assert_eq!(message, "Entity 'ghost' not found")
            }
            other => panic!("{other:?}"),
        }
    }

    fn spawn_cmd(name: &str, parent: Option<&str>) -> SpawnPrimitiveCmd {
        serde_json::from_value(serde_json::json!({
            "name": name, "shape": "Cuboid", "parent": parent,
        }))
        .unwrap()
    }

    fn modify_cmd(name: &str) -> ModifyEntityCmd {
        serde_json::from_value(serde_json::json!({ "name": name })).unwrap()
    }

    /// The Bevy side with its command channel, on a workspace dir, ready to
    /// drive with [`send`]. No default scene, no window: only what
    /// `process_gen_commands` needs.
    use tokio::sync::mpsc;

    fn command_app(workspace: &Path) -> (App, CommandLink) {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (resp_tx, resp_rx) = mpsc::unbounded_channel();
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::asset::AssetPlugin {
                file_path: "/".to_string(),
                ..default()
            },
            bevy::image::ImagePlugin::default(),
        ))
        .init_asset::<StandardMaterial>()
        .init_asset::<Mesh>()
        .init_asset::<WorldAsset>()
        .insert_resource(GenChannelRes::new(GenChannels {
            cmd_rx,
            resp_tx,
            cmd_tx: cmd_tx.clone(),
        }))
        .insert_resource(GenWorkspace {
            path: workspace.to_path_buf(),
        })
        .insert_resource(GenInitialScene { path: None })
        .init_resource::<GenInitialWorld>()
        .init_resource::<NameRegistry>()
        .init_resource::<NextEntityId>()
        .init_resource::<DirtyTracker>()
        .init_resource::<UndoStack>()
        .init_resource::<PendingScreenshots>()
        .init_resource::<PendingGltfLoads>()
        .init_resource::<PendingWorldSetup>()
        .init_resource::<WorldTours>()
        .init_resource::<CurrentWorld>()
        .init_resource::<BehaviorState>()
        .init_resource::<avatar::CameraMode>()
        .init_resource::<crate::worldgen::NavMeshOverrides>()
        .init_resource::<crate::gen3d::pending_writes::PendingWrites>()
        .init_resource::<crate::gen3d::generation_log::GenerationLog>()
        .init_resource::<crate::gen3d::region_dirty::RegionDirtyFlags>()
        .init_resource::<ReferenceBoard>()
        .init_resource::<crate::gen3d::extras::CreationLibrary>()
        .init_resource::<localgpt_world_bevy::modulation::Soundtrack>()
        .add_systems(Startup, (init_mesh_store, audio::init_audio_engine))
        .add_systems(Update, process_gen_commands);
        app.update(); // Startup: the audio engine, if any.
        (
            app,
            CommandLink {
                tx: cmd_tx,
                rx: resp_rx,
            },
        )
    }

    /// A command channel into a [`command_app`].
    struct CommandLink {
        tx: mpsc::UnboundedSender<GenCommand>,
        rx: mpsc::UnboundedReceiver<GenResponse>,
    }

    impl CommandLink {
        fn send(&mut self, app: &mut App, cmd: GenCommand) -> GenResponse {
            self.tx.send(cmd).unwrap();
            for _ in 0..60 {
                app.update();
                if let Ok(resp) = self.rx.try_recv() {
                    return resp;
                }
            }
            panic!("the Bevy side never answered");
        }
    }

    /// The full tool path, as an agent drives it: build entities, define a
    /// creation, place instances (one with a part override), add a trigger,
    /// save, clear, reload, save again — and the two saves agree, the parts
    /// are named, and the trigger is back and running.
    #[test]
    fn define_instance_trigger_survive_save_and_reload() {
        fn read_world(dir: &Path) -> wt::WorldManifest {
            let text = std::fs::read_to_string(dir.join("world.ron")).unwrap();
            let manifest: wt::WorldManifest = ron::from_str(&text).unwrap();
            manifest.check_version().unwrap();
            manifest
        }

        let workspace = std::env::temp_dir().join(format!("gen-smoke-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&workspace);
        std::fs::create_dir_all(workspace.join("skills")).unwrap();

        let (mut app, mut link) = command_app(&workspace);

        fn spawn(
            name: &str,
            shape: PrimitiveShape,
            dims: &[(&str, f32)],
            at: [f32; 3],
            parent: Option<&str>,
        ) -> GenCommand {
            GenCommand::SpawnPrimitive(SpawnPrimitiveCmd {
                name: name.into(),
                shape,
                dimensions: dims.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
                position: at,
                rotation_degrees: [0.0, 0.0, 0.0],
                scale: [1.0, 1.0, 1.0],
                color: [0.5, 0.5, 0.5, 1.0],
                metallic: 0.0,
                roughness: 0.8,
                emissive: [0.0, 0.0, 0.0, 0.0],
                alpha_mode: None,
                unlit: None,
                parent: parent.map(str::to_string),
            })
        }

        // Build: ground, a trunk with leaves on it.
        link.send(
            &mut app,
            spawn(
                "ground",
                PrimitiveShape::Plane,
                &[("x", 20.0), ("z", 20.0)],
                [0.0, 0.0, 0.0],
                None,
            ),
        );
        link.send(
            &mut app,
            spawn(
                "trunk",
                PrimitiveShape::Cylinder,
                &[("radius", 0.2), ("height", 2.0)],
                [0.0, 1.0, 0.0],
                None,
            ),
        );
        link.send(
            &mut app,
            spawn(
                "leaves",
                PrimitiveShape::Sphere,
                &[("radius", 1.0)],
                [0.0, 1.5, 0.0],
                Some("trunk"),
            ),
        );

        // Define a creation from the trunk (its child comes along); the
        // originals become its first instance.
        let resp = link.send(
            &mut app,
            GenCommand::DefineCreation(DefineCreationCmd {
                name: "tree".into(),
                entities: vec!["trunk".into()],
                category: Some("vegetation".into()),
                replace: true,
                instance_name: None,
            }),
        );
        let GenResponse::CreationDefined {
            instance: Some(instance),
            parts,
            ..
        } = resp
        else {
            panic!("{resp:?}");
        };
        assert_eq!(instance, "tree_1");
        assert_eq!(parts, ["trunk", "leaves"]);

        // Two more copies: red leaves, and a taller trunk.
        fn instance_cmd(name: &str, at: [f32; 3], overrides: Vec<wt::PartOverride>) -> GenCommand {
            GenCommand::SpawnInstance(SpawnInstanceCmd {
                creation: "tree".into(),
                name: name.into(),
                position: at,
                rotation_degrees: [0.0, 0.0, 0.0],
                scale: [1.0, 1.0, 1.0],
                overrides,
            })
        }
        let red = wt::PartOverride {
            part: wt::EntityName::new("leaves"),
            removed: false,
            patch: wt::EntityPatch {
                material: Some(Some(wt::MaterialDef {
                    color: [0.8, 0.2, 0.1, 1.0],
                    ..Default::default()
                })),
                ..Default::default()
            },
        };
        let tall = wt::PartOverride {
            part: wt::EntityName::new("trunk"),
            removed: false,
            patch: wt::EntityPatch {
                transform: Some(wt::WorldTransform {
                    position: [0.0, 1.5, 0.0],
                    rotation_degrees: [0.0, 0.0, 0.0],
                    scale: [1.0, 1.5, 1.0],
                    visible: true,
                }),
                ..Default::default()
            },
        };
        link.send(
            &mut app,
            instance_cmd("tree_2", [3.0, 0.0, 0.0], vec![red.clone()]),
        );
        link.send(
            &mut app,
            instance_cmd("tree_big", [-3.0, 0.0, 0.0], vec![tall.clone()]),
        );

        // A trigger on one instance.
        let resp = link.send(
            &mut app,
            GenCommand::AddTrigger(crate::interaction::AddTriggerParams {
                entity_id: "tree_2".into(),
                trigger_type: crate::interaction::TriggerType::Click,
                action: crate::interaction::TriggerAction::Disable,
                radius: None,
                cooldown: None,
                interval: None,
                max_distance: Some(8.0),
                prompt_text: Some("Chop".into()),
                once: false,
                destination: None,
                text: None,
                amount: None,
                state_key: None,
                category: None,
                duration: None,
                volume: None,
                requires_item: None,
            }),
        );
        assert!(matches!(resp, GenResponse::Modified { .. }), "{resp:?}");

        // Save.
        let resp = link.send(
            &mut app,
            GenCommand::SaveWorld(SaveWorldCmd {
                name: "smoke_a".into(),
                description: None,
                path: None,
            }),
        );
        let GenResponse::WorldSaved {
            path: saved_a,
            warnings,
            ..
        } = resp
        else {
            panic!("{resp:?}");
        };
        assert!(warnings.is_empty(), "{warnings:?}");
        let first = read_world(Path::new(&saved_a));
        assert_eq!(first.creations.len(), 1);
        assert_eq!(first.creations[0].name, "tree");
        assert_eq!(first.creations[0].parts.len(), 2);
        let names: Vec<&str> = first.entities.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(
            names,
            ["ground", "tree_1", "tree_2", "tree_big"],
            "{names:?}"
        );
        // Deterministic order: by entity id, whatever the registry iterates.
        let tree_2 = first
            .entities
            .iter()
            .find(|e| e.name.as_str() == "tree_2")
            .unwrap();
        assert_eq!(tree_2.instance_of.as_ref().unwrap().overrides, vec![red]);
        assert_eq!(tree_2.triggers.len(), 1);
        let tree_big = first
            .entities
            .iter()
            .find(|e| e.name.as_str() == "tree_big")
            .unwrap();
        assert_eq!(tree_big.instance_of.as_ref().unwrap().overrides, vec![tall]);

        // Clear, reload: the parts are named entities, the trigger runs.
        link.send(
            &mut app,
            GenCommand::ClearScene {
                keep_camera: true,
                keep_lights: true,
            },
        );
        let resp = link.send(
            &mut app,
            GenCommand::LoadWorld {
                path: saved_a.clone(),
                clear: true,
            },
        );
        let GenResponse::WorldLoaded { entities, .. } = resp else {
            panic!("{resp:?}");
        };
        // ground + three instances + two parts each.
        assert_eq!(entities, 10);
        for _ in 0..3 {
            app.update();
        }
        use bevy::ecs::system::RunSystemOnce;
        let (parts_named, click_triggers) = app
            .world_mut()
            .run_system_once(
                |registry: Res<NameRegistry>,
                 clicks: Query<(), With<localgpt_world_bevy::triggers::Triggers>>| {
                    (
                        registry.get_entity("tree_2/leaves").is_some(),
                        clicks.iter().count(),
                    )
                },
            )
            .unwrap();
        assert!(parts_named, "the instance's parts are named entities");
        assert_eq!(
            click_triggers, 1,
            "the reloaded trigger is back on the runtime"
        );

        // Save again; the world is the same world.
        let resp = link.send(
            &mut app,
            GenCommand::SaveWorld(SaveWorldCmd {
                name: "smoke_b".into(),
                description: None,
                path: None,
            }),
        );
        let GenResponse::WorldSaved { path: saved_b, .. } = resp else {
            panic!("{resp:?}");
        };
        let second = read_world(Path::new(&saved_b));
        let shape = |m: &wt::WorldManifest| {
            let mut out: Vec<_> = m
                .entities
                .iter()
                .map(|e| (e.name.clone(), e.instance_of.clone(), e.triggers.clone()))
                .collect();
            out.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
            out
        };
        assert_eq!(shape(&first), shape(&second));
        assert_eq!(first.creations, second.creations);
        // Each load expands parts at fresh ids, so the counter only grows.
        assert!(second.next_entity_id >= first.next_entity_id);

        let _ = std::fs::remove_dir_all(&workspace);
    }

    /// A save localizes an imported mesh into `assets/meshes/`; a second
    /// save of the same scene reuses that copy instead of adding another
    /// under a suffixed name (which used to rename the mesh on every save).
    #[test]
    fn saving_twice_keeps_one_mesh_copy() {
        use bevy::ecs::system::RunSystemOnce;
        let workspace = std::env::temp_dir().join(format!("gen-mesh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&workspace);
        std::fs::create_dir_all(workspace.join("imports")).unwrap();
        std::fs::write(
            workspace.join("imports/rock.glb"),
            b"not a real glb, only bytes",
        )
        .unwrap();
        let rock = workspace
            .join("imports/rock.glb")
            .to_string_lossy()
            .into_owned();

        let (mut app, mut link) = command_app(&workspace);
        let rock = rock.clone(); // moved into the system, cloned out per run
        app.world_mut()
            .run_system_once(
                move |mut commands: Commands,
                      mut registry: ResMut<NameRegistry>,
                      mut next: ResMut<NextEntityId>| {
                    let id = next.alloc();
                    let entity = commands
                        .spawn((
                            Transform::from_translation(Vec3::new(2.0, 0.5, 0.0)),
                            Name::new("rock"),
                            GenEntity {
                                entity_type: GenEntityType::Mesh,
                                world_id: id,
                            },
                            GltfSource::new(rock.clone()),
                        ))
                        .id();
                    registry.insert_with_id("rock".into(), entity, id);
                },
            )
            .unwrap();
        app.update();

        let read_mesh = |dir: &Path| -> String {
            let text = std::fs::read_to_string(dir.join("world.ron")).unwrap();
            let manifest: wt::WorldManifest = ron::from_str(&text).unwrap();
            manifest
                .entities
                .iter()
                .find(|e| e.name.as_str() == "rock")
                .unwrap()
                .mesh_asset
                .as_ref()
                .unwrap()
                .path
                .clone()
        };
        for name in ["smoke_a", "smoke_b"] {
            let resp = link.send(
                &mut app,
                GenCommand::SaveWorld(SaveWorldCmd {
                    name: name.into(),
                    description: None,
                    path: None,
                }),
            );
            let GenResponse::WorldSaved { path, .. } = resp else {
                panic!("{resp:?}");
            };
            assert_eq!(read_mesh(Path::new(&path)), "assets/meshes/rock.glb");
            let meshes: Vec<_> = std::fs::read_dir(Path::new(&path).join("assets/meshes"))
                .unwrap()
                .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
                .collect();
            assert_eq!(meshes, ["rock.glb"], "one copy, one name");
        }

        let _ = std::fs::remove_dir_all(&workspace);
    }

    /// Every conformance world spawns in Gen, through the same path a world
    /// load uses: parse, expand instances, spawn — and the scene holds
    /// exactly those entities. The web viewer renders these worlds in CI;
    /// this holds the Bevy side to the same files.
    #[test]
    fn conformance_worlds_spawn_in_gen() {
        use bevy::ecs::system::RunSystemOnce;
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../world-types/conformance")
            .canonicalize()
            .unwrap();
        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .collect();
        files.sort();
        assert!(
            files.len() >= 9,
            "no conformance worlds in {}",
            dir.display()
        );

        for file in files {
            let name = file.file_name().unwrap().to_string_lossy().into_owned();
            let text = std::fs::read_to_string(&file).unwrap();
            let mut manifest: wt::WorldManifest =
                serde_json::from_str(&text).unwrap_or_else(|e| panic!("{name}: {e}"));
            manifest.expand_instances();
            let expected: std::collections::BTreeSet<String> = manifest
                .entities
                .iter()
                .map(|e| e.name.as_str().to_string())
                .collect();
            let entities = manifest.entities.clone();
            let world_dir = dir.clone();

            let workspace = std::env::temp_dir().join(format!("gen-conf-{}", std::process::id()));
            std::fs::create_dir_all(&workspace).unwrap();
            let (mut app, _link) = command_app(&workspace);
            app.world_mut()
                .run_system_once(
                    move |mut commands: Commands,
                          mut meshes: ResMut<Assets<Mesh>>,
                          mut materials: ResMut<Assets<StandardMaterial>>,
                          mut registry: ResMut<NameRegistry>,
                          mut next: ResMut<NextEntityId>,
                          mut behavior_state: ResMut<BehaviorState>,
                          asset_server: Res<AssetServer>,
                          mut pending: ResMut<PendingGltfLoads>| {
                        spawn_world_entities(
                            &entities,
                            &mut commands,
                            &mut meshes,
                            &mut materials,
                            &mut registry,
                            &mut next,
                            &mut behavior_state,
                            &asset_server,
                            &mut pending,
                            Some(&world_dir),
                            None,
                        );
                    },
                )
                .unwrap();
            for _ in 0..3 {
                app.update();
            }
            let names: std::collections::BTreeSet<String> = app
                .world_mut()
                .run_system_once(
                    |registry: Res<NameRegistry>| -> std::collections::BTreeSet<String> {
                        registry.all_names().map(|(n, _)| n.to_string()).collect()
                    },
                )
                .unwrap();
            assert_eq!(names, expected, "{name}");
            if name == "triggers.json" {
                let clicks = app
                    .world_mut()
                    .run_system_once(
                        |q: Query<(), With<localgpt_world_bevy::triggers::Triggers>>| {
                            q.iter().count()
                        },
                    )
                    .unwrap();
                assert!(clicks >= 1, "the runtime trigger components came back");
            }
            let _ = std::fs::remove_dir_all(&workspace);
        }
    }

    /// The conformance textures load through the asset server the way a
    /// world load asks for them: resolved in `assets/`, colour maps as sRGB
    /// and data maps as linear.
    #[test]
    fn world_textures_load_in_their_colour_space() {
        use bevy::render::render_resource::TextureFormat;
        let world_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../world-types/conformance")
            .canonicalize()
            .unwrap();
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::asset::AssetPlugin {
                file_path: "/".to_string(),
                ..default()
            },
            bevy::image::ImagePlugin::default(),
        ));
        // The render plugin normally registers the image loader.
        app.register_asset_loader(bevy::image::ImageLoader::new(
            bevy::image::CompressedImageFormats::empty(),
        ));
        let def = wt::MaterialDef {
            base_color_texture: Some("textures/checker_albedo.png".into()),
            normal_map_texture: Some("textures/checker_normal.png".into()),
            metallic_roughness_texture: Some("textures/missing.png".into()),
            ..Default::default()
        };
        let asset_server = app.world().resource::<AssetServer>().clone();
        let (material, textures) = textured_material(&def, Some(&world_dir), &asset_server);
        assert_eq!(textures.maps.len(), 2, "the missing map is skipped");
        assert!(material.metallic_roughness_texture.is_none());
        let albedo = material.base_color_texture.clone().unwrap();
        let normal = material.normal_map_texture.clone().unwrap();

        for _ in 0..500 {
            app.update();
            let images = app.world().resource::<Assets<Image>>();
            if images.contains(&albedo) && images.contains(&normal) {
                break;
            }
            assert!(
                !matches!(
                    asset_server.load_state(&albedo),
                    bevy::asset::LoadState::Failed(_)
                ),
                "albedo failed to load"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let images = app.world().resource::<Assets<Image>>();
        let state = asset_server.load_state(&albedo);
        let albedo = images
            .get(&albedo)
            .unwrap_or_else(|| panic!("albedo not loaded: {state:?}"));
        let normal = images.get(&normal).expect("normal map loaded");
        assert_eq!(
            albedo.texture_descriptor.format,
            TextureFormat::Rgba8UnormSrgb
        );
        assert_eq!(normal.texture_descriptor.format, TextureFormat::Rgba8Unorm);
        assert_eq!(albedo.size().x, 64);
    }

    #[test]
    fn a_batch_with_one_bad_item_is_rejected_whole() {
        let registry = registry_with(&["tower"]);
        let spawn = vec![spawn_cmd("a", None), spawn_cmd("tower", None)];
        let problems = validate_spawn_batch(&spawn, &registry);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(check_batch(0, None, problems).is_err());

        let modify = vec![modify_cmd("tower"), modify_cmd("missing")];
        assert_eq!(validate_modify_batch(&modify, &registry, |_| None).len(), 1);

        let delete = vec!["tower".to_string(), "missing".to_string()];
        assert_eq!(validate_delete_batch(&delete, &registry).len(), 1);
    }

    #[test]
    fn a_spawn_batch_may_parent_to_an_earlier_item() {
        let registry = registry_with(&[]);
        let ok = vec![spawn_cmd("base", None), spawn_cmd("roof", Some("base"))];
        assert!(validate_spawn_batch(&ok, &registry).is_empty());
        let backwards = vec![spawn_cmd("roof", Some("base")), spawn_cmd("base", None)];
        assert_eq!(validate_spawn_batch(&backwards, &registry).len(), 1);
    }

    #[test]
    fn a_batch_rejects_duplicate_names() {
        let registry = registry_with(&["tower"]);
        let modify = vec![modify_cmd("tower"), modify_cmd("tower")];
        assert_eq!(validate_modify_batch(&modify, &registry, |_| None).len(), 1);
        let spawn = vec![spawn_cmd("a", None), spawn_cmd("a", None)];
        assert_eq!(validate_spawn_batch(&spawn, &registry).len(), 1);
    }

    #[test]
    fn a_stale_revision_rejects_the_batch() {
        assert!(check_batch(4, Some(4), Vec::new()).is_ok());
        assert!(check_batch(4, None, Vec::new()).is_ok());
        let err = check_batch(5, Some(4), Vec::new()).unwrap_err();
        assert!(err.contains("revision 4"), "{err}");
    }

    #[test]
    fn the_revision_advances_on_every_edit_undo_redo_and_reset() {
        let mut stack = UndoStack::default();
        let entity = wt::WorldEntity::new(1, "cube");
        stack.record(
            wt::EditOp::spawn(entity.clone()),
            wt::EditOp::delete(entity.id),
            None,
        );
        assert_eq!(stack.revision(), 1);
        assert!(stack.undo().is_some());
        assert_eq!(stack.revision(), 2);
        assert!(stack.undo().is_none());
        assert_eq!(stack.revision(), 2, "a no-op undo is not an edit");
        assert!(stack.redo().is_some());
        assert_eq!(stack.revision(), 3);
        stack.reset(wt::EditHistory::new());
        assert_eq!(stack.revision(), 4, "a reset never rewinds the revision");
    }

    /// An entity a committed op spawns starts its own sound, as a world load
    /// does — a file in the world's `assets/`, the path kept as written — and
    /// one it deletes takes its sound with it.
    #[test]
    fn applied_ops_start_and_stop_an_entitys_sound_file() {
        #[derive(Resource, Default)]
        struct Ops(Vec<wt::EditOp>);
        fn apply(mut ops: ResMut<Ops>, mut applier: super::super::ops_apply::OpsApplier) {
            let ops = std::mem::take(&mut ops.0);
            if !ops.is_empty() {
                applier.set_world_dir(Path::new("/w"));
                applier.apply_ops(&ops);
            }
        }
        let workspace = std::env::temp_dir().join(format!("gen-sound-{}", std::process::id()));
        let (mut app, _link) = command_app(&workspace);
        app.init_resource::<Ops>().add_systems(Update, apply);

        let mut drums = wt::WorldEntity::new(5, "drums");
        drums.audio = Some(wt::AudioDef {
            kind: wt::AudioKind::Sfx,
            source: wt::AudioSource::File {
                path: "stems/song/drums.wav".into(),
                looping: true,
            },
            volume: 1.0,
            radius: Some(30.0),
            rolloff: Default::default(),
        });
        let run = |app: &mut App, ops: Vec<wt::EditOp>| {
            app.world_mut().resource_mut::<Ops>().0 = ops;
            app.update();
        };

        run(
            &mut app,
            vec![wt::EditOp::SpawnEntity {
                entity: drums.clone(),
            }],
        );
        let engine = app.world().resource::<audio::AudioEngine>();
        let sound = &engine
            .emitter_meta
            .get("drums")
            .expect("its sound started")
            .sound;
        assert!(
            matches!(sound, wt::AudioSource::File { path, looping: true } if path == "stems/song/drums.wav"),
            "the scene keeps the path as written: {sound:?}"
        );
        assert!(
            matches!(engine.playable(sound), wt::AudioSource::File { path, .. } if path == "/w/assets/stems/song/drums.wav"),
            "the audio thread gets it in the world's assets/"
        );

        // Announced again (a resumed entity), it is not started twice.
        run(&mut app, vec![wt::EditOp::SpawnEntity { entity: drums }]);
        assert_eq!(
            app.world()
                .resource::<audio::AudioEngine>()
                .emitter_meta
                .len(),
            1
        );

        run(
            &mut app,
            vec![wt::EditOp::DeleteEntity {
                id: wt::EntityId(5),
            }],
        );
        let engine = app.world().resource::<audio::AudioEngine>();
        assert!(
            !engine.emitter_names.contains("drums"),
            "its sound went with it"
        );
    }

    /// The first behavior's authored transform: what every frame starts from.
    fn behavior_base(app: &App, entity: Entity) -> (Vec3, Quat, Vec3) {
        let behaviors = app.world().get::<EntityBehaviors>(entity).unwrap();
        let first = &behaviors.behaviors[0];
        (first.base_position, first.base_rotation, first.base_scale)
    }

    fn entity_named(app: &App, name: &str) -> Entity {
        app.world()
            .resource::<NameRegistry>()
            .get_entity(name)
            .unwrap()
    }

    /// Editing an entity whose behaviors are animating it edits what they
    /// start from: the new values, with what the edit left alone kept as
    /// the behaviors already started from, not the pose a tick left.
    #[test]
    fn modifying_an_animated_entity_moves_its_behaviors_base() {
        let workspace = std::env::temp_dir().join(format!("gen-modify-{}", std::process::id()));
        let (mut app, mut link) = command_app(&workspace);
        link.send(
            &mut app,
            GenCommand::SpawnPrimitive(
                serde_json::from_value(serde_json::json!({
                    "name": "buoy", "shape": "Cuboid", "position": [1.0, 0.0, 0.0],
                }))
                .unwrap(),
            ),
        );
        let resp = link.send(
            &mut app,
            GenCommand::AddBehavior(AddBehaviorCmd {
                entity: "buoy".into(),
                behavior_id: None,
                behavior: BehaviorDef::Bob {
                    axis: [0.0, 1.0, 0.0],
                    amplitude: 0.5,
                    frequency: 1.0,
                    phase: 0.0,
                },
            }),
        );
        assert!(
            matches!(resp, GenResponse::BehaviorAdded { .. }),
            "{resp:?}"
        );
        let buoy = entity_named(&app, "buoy");
        // Where a tick left it: up its bob and, for the test, turned.
        *app.world_mut().get_mut::<Transform>(buoy).unwrap() =
            Transform::from_xyz(1.0, 0.4, 0.0).with_rotation(Quat::from_rotation_y(1.0));

        let mut cmd = modify_cmd("buoy");
        cmd.position = Some([4.0, 0.0, -2.0]);
        let resp = link.send(&mut app, GenCommand::ModifyEntity(cmd));
        assert!(matches!(resp, GenResponse::Modified { .. }), "{resp:?}");
        app.update();

        let (position, rotation, scale) = behavior_base(&app, buoy);
        assert_eq!(position, Vec3::new(4.0, 0.0, -2.0), "the edit is the base");
        assert_eq!(rotation, Quat::IDENTITY, "the authored rotation is kept");
        assert_eq!(scale, Vec3::ONE);

        // A turn and a size: the bases are what the command set the
        // transform to, and the position it left alone stays the base.
        *app.world_mut().get_mut::<Transform>(buoy).unwrap() =
            Transform::from_xyz(4.0, 0.3, -2.0).with_scale(Vec3::splat(0.7));
        let mut cmd = modify_cmd("buoy");
        cmd.rotation_degrees = Some([10.0, 90.0, -20.0]);
        cmd.scale = Some([2.0, 1.0, 3.0]);
        let resp = link.send(&mut app, GenCommand::ModifyEntity(cmd));
        assert!(matches!(resp, GenResponse::Modified { .. }), "{resp:?}");
        app.update();
        let set = *app.world().get::<Transform>(buoy).unwrap();
        let (position, rotation, scale) = behavior_base(&app, buoy);
        assert_eq!(position, Vec3::new(4.0, 0.0, -2.0), "not the bob's height");
        assert_eq!(rotation, set.rotation, "the rotation the command set");
        assert!(
            rotation.abs_diff_eq(
                Quat::from_euler(
                    EulerRot::XYZ,
                    10f32.to_radians(),
                    90f32.to_radians(),
                    -20f32.to_radians()
                ),
                1e-6
            ),
            "{rotation}"
        );
        assert_eq!(scale, Vec3::new(2.0, 1.0, 3.0));
        assert_eq!(scale, set.scale);

        // And the next ticks pose it about the edit.
        app.add_systems(Update, behaviors::behavior_tick);
        for _ in 0..3 {
            app.update();
        }
        let at = app.world().get::<Transform>(buoy).unwrap().translation;
        assert!(
            at.xz() == Vec2::new(4.0, -2.0) && at.y.abs() <= 0.5,
            "bobbing about the edit, not undone: {at}"
        );
    }

    /// Moving a wandering NPC moves the centre it wanders about to the
    /// edit, not to wherever its walk had taken it; an edit that leaves the
    /// position alone keeps the centre.
    #[test]
    fn moving_a_wandering_npc_moves_its_wander_centre_to_the_edit() {
        use crate::character::npc::NpcBehavior;
        let workspace = std::env::temp_dir().join(format!("gen-wander-{}", std::process::id()));
        let (mut app, mut link) = command_app(&workspace);
        link.send(
            &mut app,
            GenCommand::SpawnPrimitive(
                serde_json::from_value(serde_json::json!({
                    "name": "guard", "shape": "Cuboid", "position": [1.0, 0.0, 0.0],
                }))
                .unwrap(),
            ),
        );
        let guard = entity_named(&app, "guard");
        app.world_mut()
            .entity_mut(guard)
            .insert(NpcBehavior::Wander {
                spawn_position: Vec3::new(1.0, 0.0, 0.0),
                radius: 5.0,
                target_position: Some(Vec3::new(3.0, 0.0, 2.0)),
                speed: 1.0,
                wait_timer: 0.0,
            });
        // Where its walk had taken it.
        *app.world_mut().get_mut::<Transform>(guard).unwrap() = Transform::from_xyz(2.5, 0.0, 1.5);

        let wander_centre = |app: &App| match app.world().get::<NpcBehavior>(guard).unwrap() {
            NpcBehavior::Wander { spawn_position, .. } => *spawn_position,
            other => panic!("{other:?}"),
        };

        let mut cmd = modify_cmd("guard");
        cmd.position = Some([10.0, 0.0, -4.0]);
        let resp = link.send(&mut app, GenCommand::ModifyEntity(cmd));
        assert!(matches!(resp, GenResponse::Modified { .. }), "{resp:?}");
        app.update();
        assert_eq!(wander_centre(&app), Vec3::new(10.0, 0.0, -4.0));

        // A turn only: the centre stays where the last edit put it.
        *app.world_mut().get_mut::<Transform>(guard).unwrap() =
            Transform::from_xyz(11.0, 0.0, -3.0);
        let mut cmd = modify_cmd("guard");
        cmd.rotation_degrees = Some([0.0, 45.0, 0.0]);
        let resp = link.send(&mut app, GenCommand::ModifyEntity(cmd));
        assert!(matches!(resp, GenResponse::Modified { .. }), "{resp:?}");
        app.update();
        assert_eq!(wander_centre(&app), Vec3::new(10.0, 0.0, -4.0));
    }

    /// Moving a patrolling NPC shifts its patrol by the move from where it
    /// was authored, not from wherever its walk had taken it.
    #[test]
    fn moving_a_patrolling_npc_shifts_its_patrol_by_the_authored_move() {
        use crate::character::npc::NpcBehavior;
        let workspace = std::env::temp_dir().join(format!("gen-patrol-{}", std::process::id()));
        let (mut app, mut link) = command_app(&workspace);
        link.send(
            &mut app,
            GenCommand::SpawnPrimitive(
                serde_json::from_value(serde_json::json!({
                    "name": "guard", "shape": "Cuboid", "position": [1.0, 0.0, 0.0],
                }))
                .unwrap(),
            ),
        );
        let guard = entity_named(&app, "guard");
        app.world_mut()
            .entity_mut(guard)
            .insert(NpcBehavior::Patrol {
                points: vec![Vec3::new(1.0, 0.0, 0.0), Vec3::new(5.0, 0.0, 0.0)],
                speed: 1.0,
                current_index: 1,
                wait_timer: 0.0,
            });
        // Halfway along its walk.
        *app.world_mut().get_mut::<Transform>(guard).unwrap() = Transform::from_xyz(3.0, 0.0, 0.0);

        let mut cmd = modify_cmd("guard");
        cmd.position = Some([11.0, 0.0, 0.0]);
        let resp = link.send(&mut app, GenCommand::ModifyEntity(cmd));
        assert!(matches!(resp, GenResponse::Modified { .. }), "{resp:?}");
        app.update();
        match app.world().get::<NpcBehavior>(guard).unwrap() {
            NpcBehavior::Patrol {
                points,
                current_index,
                ..
            } => {
                assert_eq!(
                    points,
                    &[Vec3::new(11.0, 0.0, 0.0), Vec3::new(15.0, 0.0, 0.0)],
                    "shifted by the 10 the edit moved it from its authored place"
                );
                assert_eq!(*current_index, 0);
            }
            other => panic!("{other:?}"),
        }
    }

    /// A patrolling NPC made by `gen_add_npc`, at x = 1, walked to x = 3.
    fn walked_tool_npc(name: &str) -> (App, CommandLink, Entity) {
        let workspace = std::env::temp_dir().join(format!("gen-{name}-{}", std::process::id()));
        let (mut app, mut link) = command_app(&workspace);
        let params: crate::character::SpawnNpcParams = serde_json::from_value(serde_json::json!({
            "name": "guard", "position": [1.0, 0.0, 0.0], "behavior": "patrol",
            "patrol_points": [[1.0, 0.0, 0.0], [5.0, 0.0, 0.0]],
        }))
        .unwrap();
        let resp = link.send(&mut app, GenCommand::SpawnNpc(params));
        assert!(!matches!(resp, GenResponse::Error { .. }), "{resp:?}");
        app.update();
        let guard = entity_named(&app, "guard");
        *app.world_mut().get_mut::<Transform>(guard).unwrap() = Transform::from_xyz(3.0, 0.0, 0.0);
        (app, link, guard)
    }

    /// An NPC `gen_add_npc` made, moved mid-walk, shifts its patrol by
    /// the move from where it was placed.
    #[test]
    fn moving_a_tool_made_npc_shifts_its_patrol_from_where_it_was_placed() {
        use crate::character::npc::NpcBehavior;
        let (mut app, mut link, guard) = walked_tool_npc("tool-npc-move");
        let mut cmd = modify_cmd("guard");
        cmd.position = Some([11.0, 0.0, 0.0]);
        let resp = link.send(&mut app, GenCommand::ModifyEntity(cmd));
        assert!(matches!(resp, GenResponse::Modified { .. }), "{resp:?}");
        app.update();
        match app.world().get::<NpcBehavior>(guard).unwrap() {
            NpcBehavior::Patrol { points, .. } => assert_eq!(
                points,
                &[Vec3::new(11.0, 0.0, 0.0), Vec3::new(15.0, 0.0, 0.0)]
            ),
            other => panic!("{other:?}"),
        }
    }

    /// Undoing and redoing an edit of a walking NPC that left its position
    /// alone puts it back where it was placed, not where its walk was.
    #[test]
    fn an_undone_or_redone_npc_edit_keeps_where_it_was_placed() {
        let (mut app, mut link, _) = walked_tool_npc("tool-npc-undo");
        let mut cmd = modify_cmd("guard");
        cmd.color = Some([1.0, 0.0, 0.0, 1.0]);
        let resp = link.send(&mut app, GenCommand::ModifyEntity(cmd));
        assert!(matches!(resp, GenResponse::Modified { .. }), "{resp:?}");
        app.update();
        for (cmd, when) in [(GenCommand::Undo, "undone"), (GenCommand::Redo, "redone")] {
            let resp = link.send(&mut app, cmd);
            assert!(
                matches!(
                    resp,
                    GenResponse::Undone { .. } | GenResponse::Redone { .. }
                ),
                "{resp:?}"
            );
            app.update();
            let guard = entity_named(&app, "guard");
            let at = app.world().get::<Transform>(guard).unwrap().translation;
            assert_eq!(at, Vec3::new(1.0, 0.0, 0.0), "{when}");
        }
    }

    /// Undoing an NPC's edit brings back the NPC, not a plain entity: its
    /// `Npc`, its walk as it was before the edit, its record and its body,
    /// at where it was placed; redoing it, the walk as the edit left it.
    #[test]
    fn an_undone_or_redone_npc_edit_brings_back_the_npc() {
        use crate::character::npc::{Npc, NpcBehavior};
        let (mut app, mut link, _) = walked_tool_npc("tool-npc-undo-walk");
        let mut cmd = modify_cmd("guard");
        cmd.position = Some([11.0, 0.0, 0.0]);
        let resp = link.send(&mut app, GenCommand::ModifyEntity(cmd));
        assert!(matches!(resp, GenResponse::Modified { .. }), "{resp:?}");
        app.update();
        for (cmd, at, points) in [
            (GenCommand::Undo, 1.0, [1.0, 5.0]),
            (GenCommand::Redo, 11.0, [11.0, 15.0]),
        ] {
            let when = format!("{cmd:?}");
            let resp = link.send(&mut app, cmd);
            assert!(
                matches!(
                    resp,
                    GenResponse::Undone { .. } | GenResponse::Redone { .. }
                ),
                "{resp:?}"
            );
            app.update();
            let guard = entity_named(&app, "guard");
            let npc = app.world().get::<Npc>(guard).expect(&when);
            assert_eq!(npc.name, "guard", "{when}");
            match app.world().get::<NpcBehavior>(guard).expect(&when) {
                NpcBehavior::Patrol {
                    points: walk,
                    current_index,
                    ..
                } => {
                    assert_eq!(
                        walk,
                        &points.map(|x| Vec3::new(x, 0.0, 0.0)).to_vec(),
                        "{when}"
                    );
                    assert_eq!(*current_index, 0, "{when}");
                }
                other => panic!("{when}: {other:?}"),
            }
            assert!(app.world().get::<Mesh3d>(guard).is_some(), "{when}: a body");
            let start = Vec3::new(at, 0.0, 0.0);
            assert_eq!(record_position(&app, guard), start, "{when}");
            let here = app.world().get::<Transform>(guard).unwrap().translation;
            assert_eq!(here, start, "{when}");
        }
    }

    /// The guard is an NPC again, once: its marker, its patrol from the
    /// start, its body and nameplate, at x = 1 where it was placed.
    fn assert_guard_is_an_npc(app: &mut App, when: &str) {
        use crate::character::npc::{Npc, NpcBehavior, NpcNameplate};
        let guard = entity_named(app, "guard");
        assert!(app.world().get::<Npc>(guard).is_some(), "{when}: Npc");
        match app.world().get::<NpcBehavior>(guard) {
            Some(NpcBehavior::Patrol {
                points,
                current_index,
                ..
            }) => {
                assert_eq!(
                    points,
                    &[Vec3::new(1.0, 0.0, 0.0), Vec3::new(5.0, 0.0, 0.0)],
                    "{when}"
                );
                assert_eq!(*current_index, 0, "{when}");
            }
            other => panic!("{when}: {other:?}"),
        }
        assert!(app.world().get::<Mesh3d>(guard).is_some(), "{when}: a body");
        let here = app.world().get::<Transform>(guard).unwrap().translation;
        assert_eq!(here, Vec3::new(1.0, 0.0, 0.0), "{when}");
        let world = app.world_mut();
        let nameplates = world
            .query_filtered::<(), With<NpcNameplate>>()
            .iter(world)
            .count();
        assert_eq!(nameplates, 1, "{when}: one nameplate");
    }

    fn step(app: &mut App, link: &mut CommandLink, cmd: GenCommand) -> GenResponse {
        let resp = link.send(app, cmd);
        assert!(!matches!(resp, GenResponse::Error { .. }), "{resp:?}");
        app.update();
        resp
    }

    /// A bob for the guard.
    fn bob_the_guard() -> GenCommand {
        GenCommand::AddBehavior(AddBehaviorCmd {
            entity: "guard".into(),
            behavior_id: None,
            behavior: BehaviorDef::Bob {
                axis: [0.0, 1.0, 0.0],
                amplitude: 0.5,
                frequency: 1.0,
                phase: 0.0,
            },
        })
    }

    /// Undoing and redoing a behavior added to an NPC, and undoing one
    /// removed, brings back the NPC, not a plain entity.
    #[test]
    fn an_undone_or_redone_behavior_change_keeps_the_npc() {
        let (mut app, mut link, _) = walked_tool_npc("tool-npc-behavior-undo");
        step(&mut app, &mut link, bob_the_guard());
        step(&mut app, &mut link, GenCommand::Undo);
        assert_guard_is_an_npc(&mut app, "add undone");
        step(&mut app, &mut link, GenCommand::Redo);
        assert_guard_is_an_npc(&mut app, "add redone");

        // The removal straight after the add, so it has a behavior to
        // remove and makes an entry of its own.
        let (mut app, mut link, _) = walked_tool_npc("tool-npc-behavior-remove-undo");
        step(&mut app, &mut link, bob_the_guard());
        let undo_count = app.world().resource::<UndoStack>().history.undo_count();
        let resp = step(
            &mut app,
            &mut link,
            GenCommand::RemoveBehavior {
                entity: "guard".into(),
                behavior_id: None,
            },
        );
        assert!(
            matches!(resp, GenResponse::BehaviorRemoved { count: 1, .. }),
            "{resp:?}"
        );
        assert_eq!(
            app.world().resource::<UndoStack>().history.undo_count(),
            undo_count + 1,
            "the removal is an entry"
        );
        step(&mut app, &mut link, GenCommand::Undo);
        assert_guard_is_an_npc(&mut app, "remove undone");
    }

    /// Undoing the deletion of an NPC brings back the NPC.
    #[test]
    fn an_undone_delete_brings_back_the_npc() {
        let (mut app, mut link, _) = walked_tool_npc("tool-npc-delete-undo");
        step(
            &mut app,
            &mut link,
            GenCommand::DeleteEntity {
                name: "guard".into(),
            },
        );
        step(&mut app, &mut link, GenCommand::Undo);
        assert_guard_is_an_npc(&mut app, "delete undone");
        // And the delete redone, then undone again.
        step(&mut app, &mut link, GenCommand::Redo);
        assert!(
            app.world()
                .resource::<NameRegistry>()
                .get_entity("guard")
                .is_none()
        );
        step(&mut app, &mut link, GenCommand::Undo);
        assert_guard_is_an_npc(&mut app, "delete undone again");
    }

    /// An NPC brought back by undo or redo still has its dialogue: every
    /// dialogue system reads the tree on an NPC.
    #[test]
    fn an_undone_or_redone_npc_edit_keeps_its_dialogue() {
        use crate::character::DialogueTree;
        let (mut app, mut link, _) = walked_tool_npc("tool-npc-dialogue-undo");
        let dialogue: crate::character::SetDialogueParams =
            serde_json::from_value(serde_json::json!({
                "npc_id": "guard", "nodes": [{"id": "hi", "text": "Hello"}],
                "start_node": "hi",
            }))
            .unwrap();
        step(&mut app, &mut link, GenCommand::SetNpcDialogue(dialogue));
        let mut cmd = modify_cmd("guard");
        cmd.color = Some([1.0, 0.0, 0.0, 1.0]);
        step(&mut app, &mut link, GenCommand::ModifyEntity(cmd));
        for (cmd, when) in [(GenCommand::Undo, "undone"), (GenCommand::Redo, "redone")] {
            step(&mut app, &mut link, cmd);
            let guard = entity_named(&app, "guard");
            let tree = app
                .world()
                .get::<DialogueTree>(guard)
                .unwrap_or_else(|| panic!("{when}: no dialogue"));
            assert_eq!(tree.start_node, "hi", "{when}");
            assert!(tree.nodes.contains_key("hi"), "{when}");
        }
    }

    /// `gen_set_npc_dialogue` for the guard, one node saying `text`.
    fn say(text: &str) -> GenCommand {
        GenCommand::SetNpcDialogue(
            serde_json::from_value(serde_json::json!({
                "npc_id": "guard", "nodes": [{"id": "hi", "text": text}],
                "start_node": "hi",
            }))
            .unwrap(),
        )
    }

    /// What the guard's one dialogue node says, if it has a dialogue.
    fn guard_says(app: &App) -> Option<String> {
        app.world()
            .get::<crate::character::DialogueTree>(entity_named(app, "guard"))
            .map(|tree| tree.nodes["hi"].text.clone())
    }

    /// A move of the guard to x = 11.
    fn move_guard() -> GenCommand {
        let mut cmd = modify_cmd("guard");
        cmd.position = Some([11.0, 0.0, 0.0]);
        GenCommand::ModifyEntity(cmd)
    }

    /// A dialogue is not in the history: one set after an edit is still
    /// there once the edit is undone and redone.
    #[test]
    fn a_dialogue_set_after_an_npc_edit_survives_its_undo_and_redo() {
        let (mut app, mut link, _) = walked_tool_npc("dialogue-after-edit");
        step(&mut app, &mut link, move_guard());
        step(&mut app, &mut link, say("Hello"));
        for (cmd, when) in [(GenCommand::Undo, "undone"), (GenCommand::Redo, "redone")] {
            step(&mut app, &mut link, cmd);
            assert_eq!(guard_says(&app).as_deref(), Some("Hello"), "{when}");
        }
    }

    /// An undo and a redo of an edit bring back the dialogue the NPC has
    /// now, not the one it had when the edit was made.
    #[test]
    fn an_undone_and_redone_npc_edit_keeps_the_dialogue_it_has_now() {
        let (mut app, mut link, _) = walked_tool_npc("dialogue-replaced");
        step(&mut app, &mut link, say("Old"));
        step(&mut app, &mut link, move_guard());
        step(&mut app, &mut link, say("New"));
        for (cmd, when) in [(GenCommand::Undo, "undone"), (GenCommand::Redo, "redone")] {
            step(&mut app, &mut link, cmd);
            assert_eq!(guard_says(&app).as_deref(), Some("New"), "{when}");
        }
    }

    /// A behavior added to a walking NPC records where it was placed, not
    /// where its walk was.
    #[test]
    fn a_behavior_added_to_a_walking_npc_keeps_where_it_was_placed() {
        let (mut app, mut link, guard) = walked_tool_npc("tool-npc-behavior");
        let resp = link.send(
            &mut app,
            GenCommand::AddBehavior(AddBehaviorCmd {
                entity: "guard".into(),
                behavior_id: None,
                behavior: serde_json::from_value(
                    serde_json::json!({"type": "spin", "speed": 30.0}),
                )
                .unwrap(),
            }),
        );
        assert!(
            matches!(resp, GenResponse::BehaviorAdded { .. }),
            "{resp:?}"
        );
        app.update();
        assert_eq!(record_position(&app, guard), Vec3::new(1.0, 0.0, 0.0));
    }

    /// Moving an animated entity under another parent, and changing nothing
    /// else, moves what its behaviors start from into the new parent's frame,
    /// keeping where that authored pose is in the world, as the reparent
    /// keeps where the entity is; taking it out again brings them back.
    #[test]
    fn reparenting_an_animated_entity_moves_its_behaviors_base_into_the_new_frame() {
        let workspace = std::env::temp_dir().join(format!("gen-reparent-{}", std::process::id()));
        let (mut app, mut link) = command_app(&workspace);
        app.add_plugins(bevy::transform::TransformPlugin);
        for spawn in [
            serde_json::json!({
                "name": "dock", "shape": "Cuboid", "position": [10.0, 0.0, 0.0],
                "rotation_degrees": [0.0, 90.0, 0.0], "scale": [2.0, 2.0, 2.0],
            }),
            serde_json::json!({"name": "boat", "shape": "Cuboid", "position": [2.0, 0.0, 0.0]}),
        ] {
            let resp = link.send(
                &mut app,
                GenCommand::SpawnPrimitive(serde_json::from_value(spawn).unwrap()),
            );
            assert!(!matches!(resp, GenResponse::Error { .. }), "{resp:?}");
        }
        let resp = link.send(
            &mut app,
            GenCommand::AddBehavior(AddBehaviorCmd {
                entity: "boat".into(),
                behavior_id: None,
                behavior: BehaviorDef::Bob {
                    axis: [0.0, 1.0, 0.0],
                    amplitude: 0.5,
                    frequency: 1.0,
                    phase: 0.0,
                },
            }),
        );
        assert!(
            matches!(resp, GenResponse::BehaviorAdded { .. }),
            "{resp:?}"
        );
        let (dock, boat) = (entity_named(&app, "dock"), entity_named(&app, "boat"));
        // Where a tick left it: up its bob.
        *app.world_mut().get_mut::<Transform>(boat).unwrap() = Transform::from_xyz(2.0, 0.4, 0.0);
        app.update();
        let dock_global = *app.world().get::<GlobalTransform>(dock).unwrap();
        assert!(
            dock_global
                .translation()
                .abs_diff_eq(Vec3::new(10.0, 0.0, 0.0), 1e-5)
        );

        let mut cmd = modify_cmd("boat");
        cmd.parent = Some(Some("dock".into()));
        let resp = link.send(&mut app, GenCommand::ModifyEntity(cmd));
        assert!(matches!(resp, GenResponse::Modified { .. }), "{resp:?}");
        app.update();
        assert_eq!(app.world().get::<ChildOf>(boat).unwrap().parent(), dock);

        let authored_world = GlobalTransform::from(Transform::from_xyz(2.0, 0.0, 0.0));
        let expected = authored_world.reparented_to(&dock_global);
        let (position, rotation, scale) = behavior_base(&app, boat);
        assert!(
            position.abs_diff_eq(expected.translation, 1e-5),
            "{position} in the dock's frame, want {}",
            expected.translation
        );
        assert!(rotation.abs_diff_eq(expected.rotation, 1e-5), "{rotation}");
        assert!(scale.abs_diff_eq(expected.scale, 1e-5), "{scale}");
        // The same change of frame the reparent gave the posed transform:
        // the two differ by the bob alone, in the dock's frame.
        let local = *app.world().get::<Transform>(boat).unwrap();
        let bob_in_dock = dock_global
            .affine()
            .inverse()
            .transform_vector3(Vec3::Y * 0.4);
        assert!(
            (local.translation - position).abs_diff_eq(bob_in_dock, 1e-5),
            "posed {} and base {position}",
            local.translation
        );

        // Taken out again: back in the world's frame, where it was authored.
        let mut cmd = modify_cmd("boat");
        cmd.parent = Some(None);
        let resp = link.send(&mut app, GenCommand::ModifyEntity(cmd));
        assert!(matches!(resp, GenResponse::Modified { .. }), "{resp:?}");
        app.update();
        assert!(app.world().get::<ChildOf>(boat).is_none());
        let (position, rotation, scale) = behavior_base(&app, boat);
        assert!(
            position.abs_diff_eq(Vec3::new(2.0, 0.0, 0.0), 1e-4),
            "{position}"
        );
        assert!(rotation.abs_diff_eq(Quat::IDENTITY, 1e-5), "{rotation}");
        assert!(scale.abs_diff_eq(Vec3::ONE, 1e-5), "{scale}");
    }

    /// A Gen app with a `dock` at x = 10 and a root `boat` at x = 2 (with
    /// `boat_scale`) that bobs, its globals propagated.
    fn dock_and_bobbing_boat(name: &str, boat_scale: [f32; 3]) -> (App, CommandLink) {
        let workspace = std::env::temp_dir().join(format!("gen-{name}-{}", std::process::id()));
        let (mut app, mut link) = command_app(&workspace);
        app.add_plugins(bevy::transform::TransformPlugin);
        for spawn in [
            serde_json::json!({"name": "dock", "shape": "Cuboid", "position": [10.0, 0.0, 0.0]}),
            serde_json::json!({
                "name": "boat", "shape": "Cuboid", "position": [2.0, 0.0, 0.0],
                "scale": boat_scale,
            }),
        ] {
            let resp = link.send(
                &mut app,
                GenCommand::SpawnPrimitive(serde_json::from_value(spawn).unwrap()),
            );
            assert!(!matches!(resp, GenResponse::Error { .. }), "{resp:?}");
        }
        let resp = link.send(
            &mut app,
            GenCommand::AddBehavior(AddBehaviorCmd {
                entity: "boat".into(),
                behavior_id: None,
                behavior: BehaviorDef::Bob {
                    axis: [0.0, 1.0, 0.0],
                    amplitude: 0.5,
                    frequency: 1.0,
                    phase: 0.0,
                },
            }),
        );
        assert!(
            matches!(resp, GenResponse::BehaviorAdded { .. }),
            "{resp:?}"
        );
        app.update();
        (app, link)
    }

    fn reparent_cmd(name: &str, parent: Option<&str>) -> GenCommand {
        let mut cmd = modify_cmd(name);
        cmd.parent = Some(parent.map(str::to_string));
        GenCommand::ModifyEntity(cmd)
    }

    /// Two parent edits of one entity in one frame: the second moves the
    /// base from the parent the first gave it, not the one it had before.
    #[test]
    fn two_reparents_in_one_frame_reframe_from_the_first() {
        let (mut app, mut link) = dock_and_bobbing_boat("reparent-twice", [1.0, 1.0, 1.0]);
        let boat = entity_named(&app, "boat");
        link.tx.send(reparent_cmd("boat", Some("dock"))).unwrap();
        link.tx.send(reparent_cmd("boat", None)).unwrap();
        app.update();
        for _ in 0..2 {
            let resp = link
                .rx
                .try_recv()
                .expect("both edits answered in the frame");
            assert!(matches!(resp, GenResponse::Modified { .. }), "{resp:?}");
        }
        app.update();
        assert!(app.world().get::<ChildOf>(boat).is_none());
        let (position, _, _) = behavior_base(&app, boat);
        assert!(
            position.abs_diff_eq(Vec3::new(2.0, 0.0, 0.0), 1e-5),
            "back where it was authored: {position}"
        );
        // The transform and the record too: the second edit carries what
        // the first left, not what the frame started with.
        let local = *app.world().get::<Transform>(boat).unwrap();
        assert!(
            local
                .translation
                .abs_diff_eq(Vec3::new(2.0, 0.0, 0.0), 1e-5),
            "{local:?}"
        );
        let record = record_position(&app, boat);
        assert!(
            record.abs_diff_eq(Vec3::new(2.0, 0.0, 0.0), 1e-5),
            "record {record}"
        );
        // And the history: both undone, then both redone, it is back.
        for cmd in [GenCommand::Undo, GenCommand::Undo] {
            let resp = link.send(&mut app, cmd);
            assert!(matches!(resp, GenResponse::Undone { .. }), "{resp:?}");
        }
        for cmd in [GenCommand::Redo, GenCommand::Redo] {
            let resp = link.send(&mut app, cmd);
            assert!(matches!(resp, GenResponse::Redone { .. }), "{resp:?}");
        }
        app.update();
        let boat = entity_named(&app, "boat");
        assert!(app.world().get::<ChildOf>(boat).is_none());
        let local = *app.world().get::<Transform>(boat).unwrap();
        assert!(
            local
                .translation
                .abs_diff_eq(Vec3::new(2.0, 0.0, 0.0), 1e-4),
            "redone: {local:?}"
        );
    }

    fn record_position(app: &App, entity: Entity) -> Vec3 {
        let record = app
            .world()
            .get::<super::super::extras::Authored>(entity)
            .expect("a record");
        Vec3::from_array(record.entity.transform.position)
    }

    /// A reparent, then an edit with a position under the same parent in
    /// the same frame: what the second edit leaves alone is what the first
    /// left (its place in the world kept), not the old frame's.
    #[test]
    fn a_reparent_then_a_move_in_one_frame_keeps_the_first_edits_frame() {
        let (mut app, mut link) = turned_dock_and_boat("reparent-then-move");
        let (dock, boat) = (entity_named(&app, "dock"), entity_named(&app, "boat"));
        let dock_global = *app.world().get::<GlobalTransform>(dock).unwrap();
        link.tx.send(reparent_cmd("boat", Some("dock"))).unwrap();
        let mut cmd = modify_cmd("boat");
        cmd.parent = Some(Some("dock".into()));
        cmd.position = Some([1.0, 0.5, 0.0]);
        link.tx.send(GenCommand::ModifyEntity(cmd)).unwrap();
        app.update();
        for _ in 0..2 {
            let resp = link
                .rx
                .try_recv()
                .expect("both edits answered in the frame");
            assert!(matches!(resp, GenResponse::Modified { .. }), "{resp:?}");
        }
        app.update();
        assert_eq!(app.world().get::<ChildOf>(boat).unwrap().parent(), dock);
        let local = *app.world().get::<Transform>(boat).unwrap();
        let kept = GlobalTransform::IDENTITY.reparented_to(&dock_global);
        assert!(
            local
                .translation
                .abs_diff_eq(Vec3::new(1.0, 0.5, 0.0), 1e-5),
            "{local:?}"
        );
        assert!(local.rotation.abs_diff_eq(kept.rotation, 1e-5), "{local:?}");
        assert!(local.scale.abs_diff_eq(kept.scale, 1e-5), "{local:?}");
        let record = app
            .world()
            .get::<super::super::extras::Authored>(boat)
            .unwrap()
            .entity
            .transform
            .clone();
        assert!(
            Vec3::from_array(record.scale).abs_diff_eq(kept.scale, 1e-5),
            "record {record:?}"
        );
    }

    /// An entity cannot be its own parent: the edit is refused, as in a
    /// batch, and its behaviors keep their base.
    #[test]
    fn an_entity_made_its_own_parent_is_refused() {
        let (mut app, mut link) = dock_and_bobbing_boat("self-parent", [1.0, 1.0, 1.0]);
        let boat = entity_named(&app, "boat");
        let resp = link.send(&mut app, reparent_cmd("boat", Some("boat")));
        match resp {
            GenResponse::Error { message } => {
                assert!(message.contains("its own parent"), "{message}")
            }
            other => panic!("{other:?}"),
        }
        app.update();
        assert!(app.world().get::<ChildOf>(boat).is_none());
        assert_eq!(behavior_base(&app, boat).0, Vec3::new(2.0, 0.0, 0.0));
    }

    /// An entity cannot go under one of its own descendants: through either
    /// tool, counting a parent an earlier edit gave in the same batch or
    /// frame, the edit is refused, names both entities and changes nothing.
    #[test]
    fn an_entity_moved_under_its_own_descendant_is_refused() {
        fn names_both(message: &str) {
            assert!(
                message.contains("'dock'") && message.contains("'boat'"),
                "{message}"
            );
        }
        let refused_unchanged = |app: &App, dock: Entity| {
            assert!(
                app.world().get::<ChildOf>(dock).is_none(),
                "dock stays a root"
            );
            let local = *app.world().get::<Transform>(dock).unwrap();
            assert_eq!(local.translation, Vec3::new(10.0, 0.0, 0.0));
        };

        // The boat already under the dock: the single tool and a batch.
        let (mut app, mut link) = dock_and_bobbing_boat("cycle", [1.0, 1.0, 1.0]);
        let dock = entity_named(&app, "dock");
        let resp = link.send(&mut app, reparent_cmd("boat", Some("dock")));
        assert!(matches!(resp, GenResponse::Modified { .. }), "{resp:?}");
        app.update();
        let revision = app.world().resource::<UndoStack>().revision();
        match link.send(&mut app, reparent_cmd("dock", Some("boat"))) {
            GenResponse::Error { message } => names_both(&message),
            other => panic!("{other:?}"),
        }
        app.update();
        refused_unchanged(&app, dock);
        let mut cmd = modify_cmd("dock");
        cmd.parent = Some(Some("boat".into()));
        match link.send(&mut app, modify_batch(vec![cmd])) {
            GenResponse::Error { message } => names_both(&message),
            other => panic!("{other:?}"),
        }
        app.update();
        refused_unchanged(&app, dock);
        assert_eq!(
            app.world().resource::<UndoStack>().revision(),
            revision,
            "nothing recorded"
        );

        // The boat put under the dock earlier in the same batch.
        let (mut app, mut link) = dock_and_bobbing_boat("cycle-batch", [1.0, 1.0, 1.0]);
        let (dock, boat) = (entity_named(&app, "dock"), entity_named(&app, "boat"));
        let mut first = modify_cmd("boat");
        first.parent = Some(Some("dock".into()));
        let mut second = modify_cmd("dock");
        second.parent = Some(Some("boat".into()));
        match link.send(&mut app, modify_batch(vec![first, second])) {
            GenResponse::Error { message } => names_both(&message),
            other => panic!("{other:?}"),
        }
        app.update();
        refused_unchanged(&app, dock);
        assert!(
            app.world().get::<ChildOf>(boat).is_none(),
            "the batch is whole"
        );

        // And earlier in the same frame, by another edit.
        let (mut app, mut link) = dock_and_bobbing_boat("cycle-frame", [1.0, 1.0, 1.0]);
        let (dock, boat) = (entity_named(&app, "dock"), entity_named(&app, "boat"));
        link.tx.send(reparent_cmd("boat", Some("dock"))).unwrap();
        link.tx.send(reparent_cmd("dock", Some("boat"))).unwrap();
        app.update();
        let first = link.rx.try_recv().expect("the first edit answered");
        assert!(matches!(first, GenResponse::Modified { .. }), "{first:?}");
        match link.rx.try_recv().expect("the second edit answered") {
            GenResponse::Error { message } => names_both(&message),
            other => panic!("{other:?}"),
        }
        app.update();
        refused_unchanged(&app, dock);
        assert_eq!(app.world().get::<ChildOf>(boat).unwrap().parent(), dock);
    }

    /// A parent that does not exist is an error naming it, through either
    /// tool, and nothing of the edit applies: not its move, not its record.
    #[test]
    fn an_unknown_parent_is_refused() {
        let (mut app, mut link) = dock_and_bobbing_boat("unknown-parent", [1.0, 1.0, 1.0]);
        let boat = entity_named(&app, "boat");
        let revision = app.world().resource::<UndoStack>().revision();
        let mut cmd = modify_cmd("boat");
        cmd.parent = Some(Some("nowhere".into()));
        cmd.position = Some([5.0, 0.0, 0.0]);
        for batch in [false, true] {
            let sent = if batch {
                modify_batch(vec![cmd.clone()])
            } else {
                GenCommand::ModifyEntity(cmd.clone())
            };
            match link.send(&mut app, sent) {
                GenResponse::Error { message } => {
                    assert!(message.contains("'nowhere'"), "batch {batch}: {message}")
                }
                other => panic!("batch {batch}: {other:?}"),
            }
            app.update();
            assert!(app.world().get::<ChildOf>(boat).is_none());
            assert_eq!(record_position(&app, boat), Vec3::new(2.0, 0.0, 0.0));
            assert_eq!(behavior_base(&app, boat).0, Vec3::new(2.0, 0.0, 0.0));
            assert_eq!(
                app.world().resource::<UndoStack>().revision(),
                revision,
                "batch {batch}: nothing recorded"
            );
        }
    }

    /// An undo or redo that deletes and respawns a parent keeps its
    /// children: alive, registered, under the respawned parent and where
    /// they were in the world. An NPC child stays an NPC.
    #[test]
    fn an_undone_or_redone_parent_edit_keeps_its_children() {
        let (mut app, mut link) = turned_dock_and_boat("undo-keeps-children");
        let npc: crate::character::SpawnNpcParams = serde_json::from_value(serde_json::json!({
            "name": "guard", "position": [4.0, 0.0, 0.0], "behavior": "idle",
        }))
        .unwrap();
        step(&mut app, &mut link, GenCommand::SpawnNpc(npc));
        step(&mut app, &mut link, reparent_cmd("boat", Some("dock")));
        step(&mut app, &mut link, reparent_cmd("guard", Some("dock")));
        app.update();
        let guard_world = app
            .world()
            .get::<GlobalTransform>(entity_named(&app, "guard"))
            .unwrap()
            .compute_transform();
        let mut recolour = modify_cmd("dock");
        recolour.color = Some([1.0, 0.0, 0.0, 1.0]);
        step(&mut app, &mut link, GenCommand::ModifyEntity(recolour));
        for (cmd, when) in [(GenCommand::Undo, "undone"), (GenCommand::Redo, "redone")] {
            step(&mut app, &mut link, cmd);
            app.update();
            let dock = entity_named(&app, "dock");
            for child in ["boat", "guard"] {
                let e = entity_named(&app, child);
                assert!(app.world().get_entity(e).is_ok(), "{when}: {child} alive");
                assert_eq!(
                    app.world().get::<ChildOf>(e).map(|c| c.parent()),
                    Some(dock),
                    "{when}: {child} under the dock"
                );
            }
            assert_boat_kept_its_world_pose(&app, when);
            let guard = entity_named(&app, "guard");
            let world = app
                .world()
                .get::<GlobalTransform>(guard)
                .unwrap()
                .compute_transform();
            assert!(
                world.translation.abs_diff_eq(guard_world.translation, 1e-4),
                "{when}: guard {world:?}"
            );
            assert!(
                app.world()
                    .get::<crate::character::npc::Npc>(guard)
                    .is_some(),
                "{when}: guard is an NPC"
            );
        }
    }

    /// Where `name` is, local to its parent, and whether it has a mesh.
    fn pose_and_mesh(app: &App, name: &str) -> (Vec3, bool) {
        let e = entity_named(app, name);
        (
            app.world().get::<Transform>(e).unwrap().translation,
            app.world().get::<Mesh3d>(e).is_some(),
        )
    }

    /// A spawn undone and redone comes back where it was spawned, with its
    /// shape where its record holds one: every spawn tool, and the other
    /// placing tools as far as their records allow. A raw mesh and a
    /// teleporter come back as a place with no shape: the format has no
    /// field for a raw mesh's vertices or a teleporter's pad.
    #[test]
    fn a_redone_spawn_comes_back_where_it_was_spawned() {
        let at = Vec3::new(5.0, 0.0, 0.0);
        let box_at =
            || serde_json::json!({"name": "crate", "shape": "Cuboid", "position": [5.0, 0.0, 0.0]});
        let cases: Vec<(&str, Vec<GenCommand>, &str, bool)> = vec![
            (
                "primitive",
                vec![GenCommand::SpawnPrimitive(
                    serde_json::from_value(box_at()).unwrap(),
                )],
                "crate",
                true,
            ),
            (
                "batch",
                vec![GenCommand::SpawnBatch {
                    entities: vec![serde_json::from_value(box_at()).unwrap()],
                    expected_revision: None,
                }],
                "crate",
                true,
            ),
            (
                "mesh",
                vec![GenCommand::SpawnMesh(
                    serde_json::from_value(serde_json::json!({
                        "name": "crate",
                        "vertices": [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                        "indices": [0, 1, 2], "position": [5.0, 0.0, 0.0],
                    }))
                    .unwrap(),
                )],
                "crate",
                false,
            ),
            (
                "light",
                vec![GenCommand::SetLight(
                    serde_json::from_value(serde_json::json!({
                        "name": "crate", "light_type": "point", "position": [5.0, 0.0, 0.0],
                    }))
                    .unwrap(),
                )],
                "crate",
                false,
            ),
            (
                "teleporter",
                vec![GenCommand::AddTeleporter(
                    serde_json::from_value(serde_json::json!({
                        "label": "crate", "position": [5.0, 0.0, 0.0],
                        "destination": [0.0, 0.0, 0.0],
                    }))
                    .unwrap(),
                )],
                "crate",
                false,
            ),
        ];
        for (tool, cmds, name, mesh) in cases {
            let (mut app, mut link) = lone_boat(&format!("redo-spawn-{tool}"));
            for cmd in cmds {
                step(&mut app, &mut link, cmd);
            }
            assert_eq!(pose_and_mesh(&app, name).0, at, "{tool}: spawned");
            step(&mut app, &mut link, GenCommand::Undo);
            assert!(
                app.world()
                    .resource::<NameRegistry>()
                    .get_entity(name)
                    .is_none(),
                "{tool}: undone"
            );
            step(&mut app, &mut link, GenCommand::Redo);
            assert_eq!(pose_and_mesh(&app, name), (at, mesh), "{tool}: redone");
            if tool == "light" {
                assert!(
                    app.world()
                        .get::<PointLight>(entity_named(&app, name))
                        .is_some(),
                    "light: redone as a light"
                );
            }
        }
    }

    /// A dialogue set in the same frame as an undo of an edit to the NPC
    /// is the one the NPC comes back with.
    #[test]
    fn a_dialogue_set_in_the_frame_of_an_undo_is_kept() {
        let (mut app, mut link, _) = walked_tool_npc("dialogue-undo-frame");
        step(&mut app, &mut link, say("Old"));
        step(&mut app, &mut link, move_guard());
        one_frame(&mut app, &mut link, vec![say("New"), GenCommand::Undo]);
        assert_eq!(guard_says(&app).as_deref(), Some("New"));
        // Two undos in one frame: the second finds the NPC the first
        // respawned, and keeps its dialogue.
        step(&mut app, &mut link, GenCommand::Redo);
        step(&mut app, &mut link, move_guard());
        one_frame(
            &mut app,
            &mut link,
            vec![GenCommand::Undo, GenCommand::Undo],
        );
        assert_eq!(guard_says(&app).as_deref(), Some("New"), "[undo, undo]");
        one_frame(
            &mut app,
            &mut link,
            vec![GenCommand::Redo, GenCommand::Redo],
        );
        assert_eq!(guard_says(&app).as_deref(), Some("New"), "[redo, redo]");
    }

    /// An instance undone and redone comes back where it was placed, its
    /// parts with their shapes.
    #[test]
    fn a_redone_instance_comes_back_where_it_was_placed() {
        let (mut app, mut link) = lone_boat("redo-instance");
        step(
            &mut app,
            &mut link,
            GenCommand::SpawnPrimitive(
                serde_json::from_value(serde_json::json!({"name": "plank", "shape": "Cuboid"}))
                    .unwrap(),
            ),
        );
        step(
            &mut app,
            &mut link,
            GenCommand::DefineCreation(
                serde_json::from_value(
                    serde_json::json!({"name": "pier", "entities": ["plank"], "replace": false}),
                )
                .unwrap(),
            ),
        );
        step(
            &mut app,
            &mut link,
            GenCommand::SpawnInstance(
                serde_json::from_value(serde_json::json!({
                    "creation": "pier", "name": "pier_1", "position": [5.0, 0.0, 0.0],
                }))
                .unwrap(),
            ),
        );
        for cmd in [GenCommand::Undo, GenCommand::Redo] {
            step(&mut app, &mut link, cmd);
        }
        assert_eq!(pose_and_mesh(&app, "pier_1").0, Vec3::new(5.0, 0.0, 0.0));
        assert!(pose_and_mesh(&app, "pier_1/plank").1, "the part's shape");
    }

    /// An edit in the frame of the spawn is saved, and its undo brings the
    /// entity back with its shape where it was spawned.
    #[test]
    fn an_edit_in_the_frame_of_its_spawn_is_saved_and_undone_with_its_shape() {
        let (mut app, mut link) = lone_boat("edit-in-spawn-frame");
        let mut moved = modify_cmd("crate");
        moved.position = Some([7.0, 0.0, 0.0]);
        one_frame(
            &mut app,
            &mut link,
            vec![
                GenCommand::SpawnPrimitive(
                    serde_json::from_value(serde_json::json!({
                        "name": "crate", "shape": "Cuboid", "position": [5.0, 0.0, 0.0],
                    }))
                    .unwrap(),
                ),
                GenCommand::ModifyEntity(moved),
            ],
        );
        assert_eq!(
            pose_and_mesh(&app, "crate"),
            (Vec3::new(7.0, 0.0, 0.0), true)
        );
        let resp = link.send(
            &mut app,
            GenCommand::SaveWorld(SaveWorldCmd {
                name: "edit_in_spawn_frame".into(),
                description: None,
                path: None,
            }),
        );
        let GenResponse::WorldSaved { path, .. } = resp else {
            panic!("{resp:?}");
        };
        let text = std::fs::read_to_string(Path::new(&path).join("world.ron")).unwrap();
        let saved: wt::WorldManifest = ron::from_str(&text).unwrap();
        let crate_ = saved.entities.iter().find(|e| e.name.as_str() == "crate");
        assert_eq!(
            crate_.map(|e| e.transform.position),
            Some([7.0, 0.0, 0.0]),
            "saved where it was moved"
        );
        step(&mut app, &mut link, GenCommand::Undo);
        assert_eq!(
            pose_and_mesh(&app, "crate"),
            (Vec3::new(5.0, 0.0, 0.0), true),
            "the move undone"
        );
    }

    /// An NPC spawned and edited in the same frame takes the edit, its
    /// patrol included, and the edit undoes to the NPC.
    #[test]
    fn an_npc_spawned_and_edited_in_one_frame_takes_the_edit() {
        use crate::character::npc::NpcBehavior;
        let workspace =
            std::env::temp_dir().join(format!("gen-npc-spawn-frame-{}", std::process::id()));
        let (mut app, mut link) = command_app(&workspace);
        let params: crate::character::SpawnNpcParams = serde_json::from_value(serde_json::json!({
            "name": "guard", "position": [1.0, 0.0, 0.0], "behavior": "patrol",
            "patrol_points": [[1.0, 0.0, 0.0], [5.0, 0.0, 0.0]],
        }))
        .unwrap();
        one_frame(
            &mut app,
            &mut link,
            vec![GenCommand::SpawnNpc(params), move_guard()],
        );
        let guard = entity_named(&app, "guard");
        match app.world().get::<NpcBehavior>(guard) {
            Some(NpcBehavior::Patrol { points, .. }) => assert_eq!(
                points,
                &[Vec3::new(11.0, 0.0, 0.0), Vec3::new(15.0, 0.0, 0.0)]
            ),
            other => panic!("{other:?}"),
        }
        assert_eq!(record_position(&app, guard), Vec3::new(11.0, 0.0, 0.0));
        step(&mut app, &mut link, GenCommand::Undo);
        assert_guard_is_an_npc(&mut app, "the move undone");
    }

    /// A behavior added to an entity that had none, undone and redone, is
    /// back.
    #[test]
    fn a_redone_behavior_on_an_entity_without_any_is_back() {
        let (mut app, mut link) = lone_boat("redo-first-behavior");
        let bob = AddBehaviorCmd {
            entity: "boat".into(),
            behavior_id: None,
            behavior: BehaviorDef::Bob {
                axis: [0.0, 1.0, 0.0],
                amplitude: 0.5,
                frequency: 1.0,
                phase: 0.0,
            },
        };
        step(&mut app, &mut link, GenCommand::AddBehavior(bob));
        for cmd in [GenCommand::Undo, GenCommand::Redo] {
            step(&mut app, &mut link, cmd);
        }
        let count = app
            .world()
            .get::<EntityBehaviors>(entity_named(&app, "boat"))
            .map(|b| b.behaviors.len());
        assert_eq!(count, Some(1));
    }

    /// `gen_add_npc` undone and redone brings back the NPC: marker, walk,
    /// body and nameplate.
    #[test]
    fn a_redone_add_npc_brings_back_the_npc() {
        let (mut app, mut link, _) = walked_tool_npc("redo-add-npc");
        step(&mut app, &mut link, GenCommand::Undo);
        assert!(
            app.world()
                .resource::<NameRegistry>()
                .get_entity("guard")
                .is_none()
        );
        step(&mut app, &mut link, GenCommand::Redo);
        assert_guard_is_an_npc(&mut app, "redone");
        assert_eq!(
            app.world()
                .get::<Transform>(entity_named(&app, "guard"))
                .unwrap()
                .translation,
            Vec3::new(1.0, 0.0, 0.0)
        );
    }

    /// `gen_spawn_primitive` and `gen_spawn_mesh` refuse a parent that does
    /// not exist, as `gen_spawn_batch` does, and spawn nothing.
    #[test]
    fn a_spawn_under_an_unknown_parent_is_refused() {
        let (mut app, mut link) = lone_boat("spawn-unknown-parent");
        let revision = app.world().resource::<UndoStack>().revision();
        let primitive = serde_json::json!({
            "name": "crate", "shape": "Cuboid", "parent": "nowhere",
        });
        let mesh = serde_json::json!({
            "name": "crate", "vertices": [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            "indices": [0, 1, 2], "parent": "nowhere",
        });
        for (tool, cmd) in [
            (
                "primitive",
                GenCommand::SpawnPrimitive(serde_json::from_value(primitive).unwrap()),
            ),
            (
                "mesh",
                GenCommand::SpawnMesh(serde_json::from_value(mesh).unwrap()),
            ),
        ] {
            match link.send(&mut app, cmd) {
                GenResponse::Error { message } => {
                    assert!(message.contains("'nowhere'"), "{tool}: {message}")
                }
                other => panic!("{tool}: {other:?}"),
            }
            app.update();
            assert!(
                app.world()
                    .resource::<NameRegistry>()
                    .get_entity("crate")
                    .is_none(),
                "{tool}: nothing spawned"
            );
            assert_eq!(
                app.world().resource::<UndoStack>().revision(),
                revision,
                "{tool}: nothing recorded"
            );
        }
    }

    /// A parent spawned in the same frame is where its spawn put it, not at
    /// the origin: its global transform is not propagated yet. A boat moved
    /// under a turned, scaled dock spawned that frame keeps its world pose,
    /// through either tool.
    #[test]
    fn a_reparent_under_a_parent_spawned_that_frame_keeps_the_world_pose() {
        for batch in [false, true] {
            let workspace = std::env::temp_dir()
                .join(format!("gen-spawned-parent-{batch}-{}", std::process::id()));
            let (mut app, mut link) = command_app(&workspace);
            app.add_plugins(bevy::transform::TransformPlugin);
            let boat_spawn = serde_json::json!({
                "name": "boat", "shape": "Cuboid", "position": [2.0, 0.0, 0.0],
            });
            let resp = link.send(
                &mut app,
                GenCommand::SpawnPrimitive(serde_json::from_value(boat_spawn).unwrap()),
            );
            assert!(!matches!(resp, GenResponse::Error { .. }), "{resp:?}");
            app.update();
            let boat = entity_named(&app, "boat");

            let dock_spawn = serde_json::json!({
                "name": "dock", "shape": "Cuboid", "position": [10.0, 0.0, 0.0],
                "rotation_degrees": [0.0, 90.0, 0.0], "scale": [2.0, 2.0, 2.0],
            });
            link.tx
                .send(GenCommand::SpawnPrimitive(
                    serde_json::from_value(dock_spawn).unwrap(),
                ))
                .unwrap();
            let mut cmd = modify_cmd("boat");
            cmd.parent = Some(Some("dock".into()));
            link.tx
                .send(if batch {
                    modify_batch(vec![cmd])
                } else {
                    GenCommand::ModifyEntity(cmd)
                })
                .unwrap();
            app.update();
            for _ in 0..2 {
                let resp = link.rx.try_recv().expect("both answered in the frame");
                assert!(!matches!(resp, GenResponse::Error { .. }), "{resp:?}");
            }
            app.update();
            let dock = entity_named(&app, "dock");
            assert_eq!(app.world().get::<ChildOf>(boat).unwrap().parent(), dock);
            let world = app
                .world()
                .get::<GlobalTransform>(boat)
                .unwrap()
                .compute_transform();
            assert!(
                world
                    .translation
                    .abs_diff_eq(Vec3::new(2.0, 0.0, 0.0), 1e-4),
                "batch {batch}: {world:?}"
            );
            assert!(
                world.rotation.abs_diff_eq(Quat::IDENTITY, 1e-4),
                "batch {batch}: {world:?}"
            );
            assert!(
                world.scale.abs_diff_eq(Vec3::ONE, 1e-4),
                "batch {batch}: {world:?}"
            );
            // The record, local to the dock, says the same.
            let local = *app.world().get::<Transform>(boat).unwrap();
            assert!(
                record_position(&app, boat).abs_diff_eq(local.translation, 1e-4),
                "batch {batch}: record {} vs {local:?}",
                record_position(&app, boat)
            );
        }
    }

    /// Send the commands, run one frame, and take one answer for each:
    /// they all ran in that frame.
    fn one_frame(app: &mut App, link: &mut CommandLink, cmds: Vec<GenCommand>) {
        let count = cmds.len();
        for cmd in cmds {
            link.tx.send(cmd).unwrap();
        }
        app.update();
        for _ in 0..count {
            let resp = link.rx.try_recv().expect("answered in the frame");
            assert!(!matches!(resp, GenResponse::Error { .. }), "{resp:?}");
        }
        app.update();
    }

    /// The boat at (2, 0, 0), unturned and unscaled, in the world.
    fn assert_boat_kept_its_world_pose(app: &App, case: &str) {
        let world = app
            .world()
            .get::<GlobalTransform>(entity_named(app, "boat"))
            .unwrap()
            .compute_transform();
        assert!(
            world
                .translation
                .abs_diff_eq(Vec3::new(2.0, 0.0, 0.0), 1e-4)
                && world.rotation.abs_diff_eq(Quat::IDENTITY, 1e-4)
                && world.scale.abs_diff_eq(Vec3::ONE, 1e-4),
            "{case}: {world:?}"
        );
    }

    /// A parent placed by `gen_spawn_instance` in the same frame is where
    /// the instance put it, as a spawned primitive is.
    #[test]
    fn a_reparent_under_an_instance_placed_that_frame_keeps_the_world_pose() {
        let workspace =
            std::env::temp_dir().join(format!("gen-instance-parent-{}", std::process::id()));
        let (mut app, mut link) = command_app(&workspace);
        app.add_plugins(bevy::transform::TransformPlugin);
        for spawn in [
            serde_json::json!({"name": "plank", "shape": "Cuboid"}),
            serde_json::json!({"name": "boat", "shape": "Cuboid", "position": [2.0, 0.0, 0.0]}),
        ] {
            let resp = link.send(
                &mut app,
                GenCommand::SpawnPrimitive(serde_json::from_value(spawn).unwrap()),
            );
            assert!(!matches!(resp, GenResponse::Error { .. }), "{resp:?}");
        }
        let define: DefineCreationCmd = serde_json::from_value(
            serde_json::json!({"name": "pier", "entities": ["plank"], "replace": false}),
        )
        .unwrap();
        let resp = link.send(&mut app, GenCommand::DefineCreation(define));
        assert!(!matches!(resp, GenResponse::Error { .. }), "{resp:?}");
        app.update();
        let instance: SpawnInstanceCmd = serde_json::from_value(serde_json::json!({
            "creation": "pier", "name": "pier_1", "position": [10.0, 0.0, 0.0],
            "rotation_degrees": [0.0, 90.0, 0.0], "scale": [2.0, 2.0, 2.0],
        }))
        .unwrap();
        let mut cmd = modify_cmd("boat");
        cmd.parent = Some(Some("pier_1".into()));
        one_frame(
            &mut app,
            &mut link,
            vec![
                GenCommand::SpawnInstance(instance),
                GenCommand::ModifyEntity(cmd),
            ],
        );
        let pier = entity_named(&app, "pier_1");
        let boat = entity_named(&app, "boat");
        assert_eq!(app.world().get::<ChildOf>(boat).unwrap().parent(), pier);
        assert_boat_kept_its_world_pose(&app, "under the instance");
    }

    /// A parent an undo respawned in the same frame is where its record
    /// puts it.
    #[test]
    fn a_reparent_under_a_parent_an_undo_respawned_that_frame_keeps_the_world_pose() {
        let (mut app, mut link) = turned_dock_and_boat("undo-respawned-parent");
        let mut recolour = modify_cmd("dock");
        recolour.color = Some([1.0, 0.0, 0.0, 1.0]);
        let resp = link.send(&mut app, GenCommand::ModifyEntity(recolour));
        assert!(matches!(resp, GenResponse::Modified { .. }), "{resp:?}");
        app.update();
        let mut cmd = modify_cmd("boat");
        cmd.parent = Some(Some("dock".into()));
        one_frame(
            &mut app,
            &mut link,
            vec![GenCommand::Undo, GenCommand::ModifyEntity(cmd)],
        );
        let dock = entity_named(&app, "dock");
        let boat = entity_named(&app, "boat");
        assert_eq!(app.world().get::<ChildOf>(boat).unwrap().parent(), dock);
        assert_boat_kept_its_world_pose(&app, "under the respawned dock");
    }

    /// A boat at (2, 0, 0) and nothing else, with transforms propagated.
    fn lone_boat(case: &str) -> (App, CommandLink) {
        let workspace =
            std::env::temp_dir().join(format!("gen-lone-boat-{case}-{}", std::process::id()));
        let (mut app, mut link) = command_app(&workspace);
        app.add_plugins(bevy::transform::TransformPlugin);
        let spawn = serde_json::json!({
            "name": "boat", "shape": "Cuboid", "position": [2.0, 0.0, 0.0],
        });
        let resp = link.send(
            &mut app,
            GenCommand::SpawnPrimitive(serde_json::from_value(spawn).unwrap()),
        );
        assert!(!matches!(resp, GenResponse::Error { .. }), "{resp:?}");
        app.update();
        (app, link)
    }

    /// Put the boat under `parent` in the frame `spawn` runs, and check it
    /// stayed where it was in the world.
    fn reparent_in_the_spawn_frame(case: &str, spawn: GenCommand, parent: &str) {
        let (mut app, mut link) = lone_boat(case);
        app.world_mut()
            .resource_mut::<NextEntityId>()
            .ensure_at_least(1000);
        let mut cmd = modify_cmd("boat");
        cmd.parent = Some(Some(parent.into()));
        one_frame(
            &mut app,
            &mut link,
            vec![spawn, GenCommand::ModifyEntity(cmd)],
        );
        let parent = entity_named(&app, parent);
        let boat = entity_named(&app, "boat");
        assert_eq!(app.world().get::<ChildOf>(boat).unwrap().parent(), parent);
        assert_boat_kept_its_world_pose(&app, case);
    }

    /// A light set in the same frame is where `gen_set_light` put it.
    #[test]
    fn a_reparent_under_a_light_set_that_frame_keeps_the_world_pose() {
        let light: SetLightCmd = serde_json::from_value(serde_json::json!({
            "name": "lamp", "light_type": "point", "position": [10.0, 0.0, 0.0],
        }))
        .unwrap();
        reparent_in_the_spawn_frame("light", GenCommand::SetLight(light), "lamp");
    }

    /// A teleporter added in the same frame is where `gen_add_teleporter`
    /// put it.
    #[test]
    fn a_reparent_under_a_teleporter_added_that_frame_keeps_the_world_pose() {
        let gate: crate::interaction::TeleporterParams =
            serde_json::from_value(serde_json::json!({
                "label": "gate", "position": [10.0, 0.0, 0.0], "destination": [0.0, 0.0, 0.0],
            }))
            .unwrap();
        reparent_in_the_spawn_frame("teleporter", GenCommand::AddTeleporter(gate), "gate");
    }

    /// A blockout region volume placed in the same frame is where
    /// `gen_apply_blockout` put it, (10, 5, 0).
    #[test]
    fn a_reparent_under_a_blockout_region_placed_that_frame_keeps_the_world_pose() {
        let spec: crate::worldgen::BlockoutSpec = serde_json::from_value(serde_json::json!({
            "regions": [{"id": "yard", "bounds": {"center": [10.0, 0.0], "size": [4.0, 4.0]}}],
        }))
        .unwrap();
        reparent_in_the_spawn_frame(
            "blockout",
            GenCommand::ApplyBlockout {
                spec,
                show_debug_volumes: true,
                generate_terrain: false,
                generate_paths: false,
            },
            "blockout_region_yard_1000",
        );
    }

    /// A parent edit that keeps the parent it had (none, or the same one)
    /// leaves the base exactly as it was, a mirrored one included.
    #[test]
    fn a_reparent_to_the_same_parent_leaves_the_base_alone() {
        let mirrored = [1.0, 1.0, -1.0];
        let (mut app, mut link) = dock_and_bobbing_boat("same-parent", mirrored);
        let boat = entity_named(&app, "boat");
        let before = behavior_base(&app, boat);
        assert_eq!(before.2, Vec3::from_array(mirrored));

        let resp = link.send(&mut app, reparent_cmd("boat", None));
        assert!(matches!(resp, GenResponse::Modified { .. }), "{resp:?}");
        app.update();
        assert_eq!(behavior_base(&app, boat), before, "a root stays a root");

        let resp = link.send(&mut app, reparent_cmd("boat", Some("dock")));
        assert!(matches!(resp, GenResponse::Modified { .. }), "{resp:?}");
        app.update();
        let under_dock = behavior_base(&app, boat);
        let resp = link.send(&mut app, reparent_cmd("boat", Some("dock")));
        assert!(matches!(resp, GenResponse::Modified { .. }), "{resp:?}");
        app.update();
        assert_eq!(behavior_base(&app, boat), under_dock, "the same dock");
    }

    fn modify_batch(entities: Vec<ModifyEntityCmd>) -> GenCommand {
        GenCommand::ModifyBatch {
            entities,
            expected_revision: None,
        }
    }

    /// `gen_modify_batch` edits as `gen_modify_entity` does: a move sets
    /// the behaviors' base and a wandering NPC's centre from the edit, and a
    /// new parent moves the base into its frame.
    #[test]
    fn a_batch_edit_updates_bases_wander_and_frame_as_a_single_edit_does() {
        use crate::character::npc::NpcBehavior;
        let (mut app, mut link) = dock_and_bobbing_boat("batch-edit", [1.0, 1.0, 1.0]);
        let resp = link.send(
            &mut app,
            GenCommand::SpawnPrimitive(
                serde_json::from_value(serde_json::json!({
                    "name": "guard", "shape": "Cuboid", "position": [1.0, 0.0, 5.0],
                }))
                .unwrap(),
            ),
        );
        assert!(!matches!(resp, GenResponse::Error { .. }), "{resp:?}");
        let (dock, boat, guard) = (
            entity_named(&app, "dock"),
            entity_named(&app, "boat"),
            entity_named(&app, "guard"),
        );
        app.world_mut()
            .entity_mut(guard)
            .insert(NpcBehavior::Wander {
                spawn_position: Vec3::new(1.0, 0.0, 5.0),
                radius: 5.0,
                target_position: None,
                speed: 1.0,
                wait_timer: 0.0,
            });
        // Where a tick left them.
        *app.world_mut().get_mut::<Transform>(boat).unwrap() = Transform::from_xyz(2.0, 0.4, 0.0);
        *app.world_mut().get_mut::<Transform>(guard).unwrap() = Transform::from_xyz(2.5, 0.0, 6.0);
        app.update();

        let mut boat_cmd = modify_cmd("boat");
        boat_cmd.position = Some([3.0, 0.0, 1.0]);
        let mut guard_cmd = modify_cmd("guard");
        guard_cmd.position = Some([-4.0, 0.0, 2.0]);
        let resp = link.send(&mut app, modify_batch(vec![boat_cmd, guard_cmd]));
        assert!(matches!(resp, GenResponse::BatchResult { .. }), "{resp:?}");
        app.update();
        assert_eq!(behavior_base(&app, boat).0, Vec3::new(3.0, 0.0, 1.0));
        match app.world().get::<NpcBehavior>(guard).unwrap() {
            NpcBehavior::Wander { spawn_position, .. } => {
                assert_eq!(*spawn_position, Vec3::new(-4.0, 0.0, 2.0))
            }
            other => panic!("{other:?}"),
        }

        // A new parent: the base moves into the dock's frame.
        let mut cmd = modify_cmd("boat");
        cmd.parent = Some(Some("dock".into()));
        let resp = link.send(&mut app, modify_batch(vec![cmd]));
        assert!(matches!(resp, GenResponse::BatchResult { .. }), "{resp:?}");
        app.update();
        assert_eq!(app.world().get::<ChildOf>(boat).unwrap().parent(), dock);
        let (position, _, _) = behavior_base(&app, boat);
        assert!(
            position.abs_diff_eq(Vec3::new(-7.0, 0.0, 1.0), 1e-5),
            "in the dock's frame: {position}"
        );
    }

    /// A Gen app with a turned, scaled `dock` at x = 10 and a still root
    /// `boat` at x = 2, its globals propagated.
    fn turned_dock_and_boat(name: &str) -> (App, CommandLink) {
        let workspace = std::env::temp_dir().join(format!("gen-{name}-{}", std::process::id()));
        let (mut app, mut link) = command_app(&workspace);
        app.add_plugins(bevy::transform::TransformPlugin);
        for spawn in [
            serde_json::json!({
                "name": "dock", "shape": "Cuboid", "position": [10.0, 0.0, 0.0],
                "rotation_degrees": [0.0, 90.0, 0.0], "scale": [2.0, 2.0, 2.0],
            }),
            serde_json::json!({"name": "boat", "shape": "Cuboid", "position": [2.0, 0.0, 0.0]}),
        ] {
            let resp = link.send(
                &mut app,
                GenCommand::SpawnPrimitive(serde_json::from_value(spawn).unwrap()),
            );
            assert!(!matches!(resp, GenResponse::Error { .. }), "{resp:?}");
        }
        app.update();
        (app, link)
    }

    /// An edit that sets a position and a new parent together puts the
    /// entity at that position in the new parent's frame, as a spawn and
    /// the saved record read it; what the edit leaves alone keeps its
    /// place in the world. Through either tool.
    #[test]
    fn a_position_and_a_parent_in_one_edit_place_it_in_the_new_frame() {
        for batch in [false, true] {
            let (mut app, mut link) = turned_dock_and_boat("move-reparent");
            let (dock, boat) = (entity_named(&app, "dock"), entity_named(&app, "boat"));
            let dock_global = *app.world().get::<GlobalTransform>(dock).unwrap();

            let mut cmd = modify_cmd("boat");
            cmd.parent = Some(Some("dock".into()));
            cmd.position = Some([1.0, 0.5, 0.0]);
            let resp = if batch {
                link.send(&mut app, modify_batch(vec![cmd]))
            } else {
                link.send(&mut app, GenCommand::ModifyEntity(cmd))
            };
            assert!(!matches!(resp, GenResponse::Error { .. }), "{resp:?}");
            app.update();
            assert_eq!(app.world().get::<ChildOf>(boat).unwrap().parent(), dock);
            let local = *app.world().get::<Transform>(boat).unwrap();
            assert!(
                local
                    .translation
                    .abs_diff_eq(Vec3::new(1.0, 0.5, 0.0), 1e-5),
                "batch {batch}: the edit's position, in the dock's frame: {}",
                local.translation
            );
            // The rotation and scale it left alone keep the world's: none.
            let kept = GlobalTransform::IDENTITY.reparented_to(&dock_global);
            assert!(local.rotation.abs_diff_eq(kept.rotation, 1e-5), "{local:?}");
            assert!(local.scale.abs_diff_eq(kept.scale, 1e-5), "{local:?}");
            let global = app.world().get::<GlobalTransform>(boat).unwrap();
            assert!(
                global
                    .translation()
                    .abs_diff_eq(dock_global.transform_point(Vec3::new(1.0, 0.5, 0.0)), 1e-4),
                "{}",
                global.translation()
            );

            // A turn and a way out of the dock: the turn is the world's
            // now, and the position it left alone stays where it is.
            let before = app
                .world()
                .get::<GlobalTransform>(boat)
                .unwrap()
                .translation();
            let mut cmd = modify_cmd("boat");
            cmd.parent = Some(None);
            cmd.rotation_degrees = Some([0.0, 45.0, 0.0]);
            let resp = if batch {
                link.send(&mut app, modify_batch(vec![cmd]))
            } else {
                link.send(&mut app, GenCommand::ModifyEntity(cmd))
            };
            assert!(!matches!(resp, GenResponse::Error { .. }), "{resp:?}");
            app.update();
            assert!(app.world().get::<ChildOf>(boat).is_none());
            let local = *app.world().get::<Transform>(boat).unwrap();
            assert!(
                local
                    .rotation
                    .abs_diff_eq(Quat::from_rotation_y(45f32.to_radians()), 1e-5),
                "batch {batch}: {local:?}"
            );
            assert!(local.translation.abs_diff_eq(before, 1e-4), "{local:?}");
            assert!(local.scale.abs_diff_eq(Vec3::ONE, 1e-5), "{local:?}");
        }
    }

    /// A reparent moves a wandering NPC's centre and a patrolling NPC's
    /// points into the new parent's frame, keeping their place in the
    /// world; with a position too, the patrol then shifts by the move from
    /// where the NPC was authored, measured in the new frame.
    #[test]
    fn reparenting_an_npc_moves_its_wander_centre_and_patrol_into_the_new_frame() {
        use crate::character::npc::NpcBehavior;
        let (mut app, mut link) = turned_dock_and_boat("reparent-npc");
        for (name, at) in [("wanderer", [1.0, 0.0, 5.0]), ("guard", [1.0, 0.0, 0.0])] {
            let resp = link.send(
                &mut app,
                GenCommand::SpawnPrimitive(
                    serde_json::from_value(
                        serde_json::json!({"name": name, "shape": "Cuboid", "position": at}),
                    )
                    .unwrap(),
                ),
            );
            assert!(!matches!(resp, GenResponse::Error { .. }), "{resp:?}");
        }
        let (dock, wanderer, guard) = (
            entity_named(&app, "dock"),
            entity_named(&app, "wanderer"),
            entity_named(&app, "guard"),
        );
        app.world_mut()
            .entity_mut(wanderer)
            .insert(NpcBehavior::Wander {
                spawn_position: Vec3::new(1.0, 0.0, 5.0),
                radius: 5.0,
                target_position: None,
                speed: 1.0,
                wait_timer: 0.0,
            });
        let points = vec![Vec3::new(1.0, 0.0, 0.0), Vec3::new(5.0, 0.0, 0.0)];
        app.world_mut()
            .entity_mut(guard)
            .insert(NpcBehavior::Patrol {
                points: points.clone(),
                speed: 1.0,
                current_index: 0,
                wait_timer: 0.0,
            });
        app.update();
        let to_dock = app
            .world()
            .get::<GlobalTransform>(dock)
            .unwrap()
            .affine()
            .inverse();

        let resp = link.send(&mut app, reparent_cmd("wanderer", Some("dock")));
        assert!(matches!(resp, GenResponse::Modified { .. }), "{resp:?}");
        let resp = link.send(&mut app, reparent_cmd("guard", Some("dock")));
        assert!(matches!(resp, GenResponse::Modified { .. }), "{resp:?}");
        app.update();
        match app.world().get::<NpcBehavior>(wanderer).unwrap() {
            NpcBehavior::Wander { spawn_position, .. } => {
                let want = to_dock.transform_point3(Vec3::new(1.0, 0.0, 5.0));
                assert!(
                    spawn_position.abs_diff_eq(want, 1e-5),
                    "centre {spawn_position}, want {want}"
                );
            }
            other => panic!("{other:?}"),
        }
        let patrol = |app: &App| match app.world().get::<NpcBehavior>(guard).unwrap() {
            NpcBehavior::Patrol { points, .. } => points.clone(),
            other => panic!("{other:?}"),
        };
        for (got, world) in patrol(&app).iter().zip(&points) {
            let want = to_dock.transform_point3(*world);
            assert!(got.abs_diff_eq(want, 1e-5), "point {got}, want {want}");
        }

        // Out again, to a position: back in the world's frame, shifted by
        // the move from where it was authored, at x = 1.
        let mut cmd = modify_cmd("guard");
        cmd.parent = Some(None);
        cmd.position = Some([3.0, 0.0, 0.0]);
        let resp = link.send(&mut app, GenCommand::ModifyEntity(cmd));
        assert!(matches!(resp, GenResponse::Modified { .. }), "{resp:?}");
        app.update();
        for (got, world) in patrol(&app).iter().zip(&points) {
            let want = *world + Vec3::new(2.0, 0.0, 0.0);
            assert!(got.abs_diff_eq(want, 1e-4), "point {got}, want {want}");
        }
    }

    /// A reparent is in the record: a save holds the new parent and the
    /// transform in its frame, and undo and redo move the entity between
    /// the two parents with the transform each frame gives it.
    #[test]
    fn save_undo_and_redo_keep_a_reparent() {
        let (mut app, mut link) = dock_and_bobbing_boat("reparent-record", [1.0, 1.0, 1.0]);
        std::fs::create_dir_all(app.world().resource::<GenWorkspace>().path.join("skills"))
            .unwrap();
        let ids = |app: &App| {
            let registry = app.world().resource::<NameRegistry>();
            let id = |name| registry.get_id(registry.get_entity(name).unwrap()).unwrap();
            (id("dock"), id("boat"))
        };
        let (dock_id, _) = ids(&app);
        let resp = link.send(&mut app, reparent_cmd("boat", Some("dock")));
        assert!(matches!(resp, GenResponse::Modified { .. }), "{resp:?}");
        app.update();

        let saved_boat = |app: &mut App, link: &mut CommandLink, name: &str| {
            let resp = link.send(
                app,
                GenCommand::SaveWorld(SaveWorldCmd {
                    name: name.into(),
                    description: None,
                    path: None,
                }),
            );
            let GenResponse::WorldSaved { path, .. } = resp else {
                panic!("{resp:?}");
            };
            let text = std::fs::read_to_string(Path::new(&path).join("world.ron")).unwrap();
            let manifest: wt::WorldManifest = ron::from_str(&text).unwrap();
            manifest
                .entities
                .into_iter()
                .find(|e| e.name.as_str() == "boat")
                .unwrap()
        };
        let boat = saved_boat(&mut app, &mut link, "reparented");
        assert_eq!(boat.parent, Some(dock_id));
        assert!(
            Vec3::from_array(boat.transform.position).abs_diff_eq(Vec3::new(-8.0, 0.0, 0.0), 1e-4),
            "saved in the dock's frame: {:?}",
            boat.transform.position
        );

        let placed = |app: &App| {
            let boat = entity_named(app, "boat");
            (
                app.world().get::<ChildOf>(boat).map(|c| c.parent()),
                app.world().get::<Transform>(boat).unwrap().translation,
            )
        };
        let resp = link.send(&mut app, GenCommand::Undo);
        assert!(matches!(resp, GenResponse::Undone { .. }), "{resp:?}");
        app.update();
        let (parent, at) = placed(&app);
        assert_eq!(parent, None);
        assert!(at.abs_diff_eq(Vec3::new(2.0, 0.0, 0.0), 1e-4), "{at}");

        let resp = link.send(&mut app, GenCommand::Redo);
        assert!(matches!(resp, GenResponse::Redone { .. }), "{resp:?}");
        app.update();
        let (parent, at) = placed(&app);
        assert_eq!(
            parent,
            Some(entity_named(&app, "dock")),
            "redone under the dock"
        );
        assert!(at.abs_diff_eq(Vec3::new(-8.0, 0.0, 0.0), 1e-4), "{at}");
    }

    /// Committed ops into a [`command_app`], applied by the live canvas's
    /// applier, the way the canvas and a session apply them.
    #[derive(Resource, Default)]
    struct Ops {
        rebuild: Option<Vec<wt::WorldEntity>>,
        ops: Vec<wt::EditOp>,
    }

    fn apply_ops(mut ops: ResMut<Ops>, mut applier: super::super::ops_apply::OpsApplier) {
        if let Some(entities) = ops.rebuild.take() {
            applier.rebuild_scene(&entities);
        }
        let list = std::mem::take(&mut ops.ops);
        applier.apply_ops(&list);
    }

    fn world_entity(value: serde_json::Value) -> wt::WorldEntity {
        serde_json::from_value(value).unwrap()
    }

    /// A patch that replaces an animated entity's behaviors, and moves
    /// nothing, keeps the authored transform they start from.
    #[test]
    fn replacing_an_animated_entitys_behaviors_keeps_its_authored_transform() {
        let workspace = std::env::temp_dir().join(format!("gen-rebehave-{}", std::process::id()));
        let (mut app, _link) = command_app(&workspace);
        app.init_resource::<Ops>().add_systems(Update, apply_ops);
        app.world_mut().resource_mut::<Ops>().ops = vec![wt::EditOp::SpawnEntity {
            entity: world_entity(serde_json::json!({
                "id": 7, "name": "buoy", "transform": {"position": [1.0, 0.0, 0.0]},
                "behaviors": [{"Bob": {"axis": [0.0, 1.0, 0.0], "amplitude": 0.5, "frequency": 1.0}}]
            })),
        }];
        app.update();
        app.update();
        let buoy = entity_named(&app, "buoy");
        assert_eq!(behavior_base(&app, buoy).0, Vec3::new(1.0, 0.0, 0.0));
        // Where a tick left it.
        *app.world_mut().get_mut::<Transform>(buoy).unwrap() =
            Transform::from_xyz(1.0, 0.4, 0.0).with_rotation(Quat::from_rotation_y(1.0));

        let patch = wt::EntityPatch {
            behaviors: Some(vec![
                serde_json::from_value(
                    serde_json::json!({"Spin": {"axis": [0.0, 1.0, 0.0], "speed": 30.0}}),
                )
                .unwrap(),
            ]),
            ..Default::default()
        };
        app.world_mut().resource_mut::<Ops>().ops = vec![wt::EditOp::ModifyEntity {
            id: wt::EntityId(7),
            patch,
        }];
        app.update();
        let (position, rotation, scale) = behavior_base(&app, buoy);
        assert_eq!(position, Vec3::new(1.0, 0.0, 0.0), "not the bob's crest");
        assert_eq!(rotation, Quat::IDENTITY);
        assert_eq!(scale, Vec3::ONE);
    }

    /// A document's id reference means the document's entity, even where
    /// the camera Gen keeps through a load holds the same id.
    #[test]
    fn an_id_reference_resolves_to_the_documents_entity_not_the_kept_camera() {
        let workspace = std::env::temp_dir().join(format!("gen-idref-{}", std::process::id()));
        let (mut app, _link) = command_app(&workspace);
        app.init_resource::<Ops>()
            .add_systems(Update, (apply_ops, behaviors::behavior_tick).chain());

        // The default scene's camera, id 2, as `setup_default_scene` makes it.
        let camera_id = wt::EntityId(2);
        let camera = app
            .world_mut()
            .spawn((
                Transform::from_xyz(5.0, 5.0, 5.0),
                Name::new("main_camera"),
                GenEntity {
                    entity_type: GenEntityType::Camera,
                    world_id: camera_id,
                },
            ))
            .id();
        app.world_mut()
            .resource_mut::<NameRegistry>()
            .insert_with_id("main_camera".into(), camera, camera_id);

        // A world whose id 2 is a turning lantern, a moth orbiting it by id
        // and a sign looking at it by id. Loaded with clear, the camera stays.
        app.world_mut().resource_mut::<Ops>().rebuild = Some(vec![
            world_entity(serde_json::json!({
                "id": 2, "name": "lantern", "transform": {"position": [10.0, 0.0, 0.0]},
                "behaviors": [{"Spin": {"axis": [0.0, 1.0, 0.0], "speed": 30.0}}]
            })),
            world_entity(serde_json::json!({
                "id": 3, "name": "moth", "transform": {"position": [11.0, 0.0, 0.0]},
                "behaviors": [{"Orbit": {"center": 2, "radius": 1.0, "speed": 30.0}}]
            })),
            world_entity(serde_json::json!({
                "id": 4, "name": "sign", "transform": {"position": [16.0, 0.0, 0.0]},
                "behaviors": [{"LookAt": {"target": 2}}]
            })),
        ]);
        for _ in 0..4 {
            app.update();
        }
        assert!(
            app.world().get_entity(camera).is_ok(),
            "the load keeps the camera"
        );
        let at = |name: &str| {
            *app.world()
                .get::<Transform>(entity_named(&app, name))
                .unwrap()
        };
        let lantern = at("lantern").translation;
        let moth = at("moth").translation;
        assert!(
            (moth.distance(lantern) - 1.0).abs() < 1e-3,
            "the moth circles the lantern, not the camera: {moth}"
        );
        // Authored facing -Z, the sign turns west to the lantern; facing the
        // camera, or not turning at all, it would not face -X.
        let sign = at("sign");
        let toward = (lantern - sign.translation).normalize();
        assert!(toward.distance(Vec3::NEG_X) < 1e-3, "{toward}");
        assert!(
            sign.forward().as_vec3().distance(toward) < 1e-3,
            "the sign faces the lantern: {:?}",
            sign.forward()
        );
        // The camera still answers to its name at runtime.
        assert_eq!(
            app.world()
                .resource::<NameRegistry>()
                .get_entity("main_camera"),
            Some(camera)
        );
    }

    /// The default light, kept through a load, shares id 3 with the
    /// document's beacon; replacing the light by name leaves the id with the
    /// beacon, and a reference to 3 still means the beacon.
    #[test]
    fn an_id_reference_survives_replacing_the_kept_light() {
        let workspace = std::env::temp_dir().join(format!("gen-idlight-{}", std::process::id()));
        let (mut app, mut link) = command_app(&workspace);
        app.init_resource::<Ops>()
            .add_systems(Update, (apply_ops, behaviors::behavior_tick).chain());

        // The default scene's light, id 3, as `setup_default_scene` makes it.
        let light_id = wt::EntityId(3);
        let light = app
            .world_mut()
            .spawn((
                Transform::from_xyz(0.0, 10.0, 0.0),
                Name::new("main_light"),
                GenEntity {
                    entity_type: GenEntityType::Light,
                    world_id: light_id,
                },
            ))
            .id();
        app.world_mut()
            .resource_mut::<NameRegistry>()
            .insert_with_id("main_light".into(), light, light_id);
        app.world_mut()
            .resource_mut::<NextEntityId>()
            .ensure_at_least(4);

        // A world with no lights of its own: a still beacon, id 3, and a
        // moth orbiting it by id. The light stays.
        app.world_mut().resource_mut::<Ops>().ops = vec![
            wt::EditOp::SpawnEntity {
                entity: world_entity(serde_json::json!({
                    "id": 3, "name": "beacon", "transform": {"position": [10.0, 0.0, 0.0]}
                })),
            },
            wt::EditOp::SpawnEntity {
                entity: world_entity(serde_json::json!({
                    "id": 4, "name": "moth", "transform": {"position": [11.0, 0.0, 0.0]},
                    "behaviors": [{"Orbit": {"center": 3, "radius": 1.0, "speed": 30.0}}]
                })),
            },
        ];
        let around_the_beacon = |app: &App, when: &str| {
            let at = |name: &str| {
                app.world()
                    .get::<Transform>(entity_named(app, name))
                    .unwrap()
                    .translation
            };
            let (moth, beacon) = (at("moth"), at("beacon"));
            assert!(
                (moth.distance(beacon) - 1.0).abs() < 1e-3,
                "{when}, the moth circles the beacon: {moth}"
            );
        };
        for _ in 0..4 {
            app.update();
        }
        around_the_beacon(&app, "loaded");

        // `gen_set_light` replaces the light under its name.
        let resp = link.send(
            &mut app,
            GenCommand::SetLight(
                serde_json::from_value(serde_json::json!({"name": "main_light"})).unwrap(),
            ),
        );
        assert!(!matches!(resp, GenResponse::Error { .. }), "{resp:?}");
        for _ in 0..4 {
            app.update();
        }
        assert!(app.world().get_entity(light).is_err(), "the old light went");
        around_the_beacon(&app, "with the light replaced");
    }

    /// A child spawned in the same frame as its parent keeps its offset from
    /// the parent, as the spawn tools and the world loader attach it.
    #[test]
    fn a_child_spawned_with_its_parent_keeps_its_offset() {
        let mut app = App::new();
        app.add_plugins(bevy::transform::TransformPlugin);
        let parent = app
            .world_mut()
            .spawn(Transform::from_xyz(5.0, 0.0, 0.0))
            .id();
        let child = app
            .world_mut()
            .spawn(Transform::from_xyz(1.0, 2.0, 0.0).with_rotation(Quat::from_rotation_z(1.0)))
            .id();
        let mut queue = CommandQueue::default();
        {
            let mut commands = Commands::new(&mut queue, app.world());
            attach_to_parent(&mut commands, child, parent);
        }
        queue.apply(app.world_mut());
        app.update();

        let local = app.world().get::<Transform>(child).unwrap();
        assert_eq!(local.translation, Vec3::new(1.0, 2.0, 0.0));
        assert!(local.rotation.abs_diff_eq(Quat::from_rotation_z(1.0), 1e-6));
        let global = app.world().get::<GlobalTransform>(child).unwrap();
        assert!(
            global
                .translation()
                .abs_diff_eq(Vec3::new(6.0, 2.0, 0.0), 1e-5)
        );
    }

    #[test]
    fn panorama_world_names_are_utc() {
        // 2023-11-14T22:13:20Z — on a UTC+13 machine the local clock already
        // reads November 15, so a local-time name would differ here.
        let planned = jiff::Timestamp::new(1_700_000_000, 0).unwrap();
        assert_eq!(panorama_world_name(planned), "panorama_20231114_221320");
        // The UTC day boundary rolls the date: the last second of Nov 14 and
        // the first of Nov 15 UTC.
        assert_eq!(
            panorama_world_name(jiff::Timestamp::new(1_700_006_399, 0).unwrap()),
            "panorama_20231114_235959"
        );
        assert_eq!(
            panorama_world_name(jiff::Timestamp::new(1_700_006_400, 0).unwrap()),
            "panorama_20231115_000000"
        );
    }

    // Cases in one frame: edits, undos and redos the frame's commands
    // have not applied yet when the next one runs.

    macro_rules! frame_chk {
        ($v:expr, $cond:expr, $($arg:tt)*) => {
            if !($cond) {
                $v.push(format!($($arg)*));
            }
        };
    }

    fn frame_done(v: Vec<String>) {
        assert!(
            v.is_empty(),
            "{} problem(s):\n  - {}",
            v.len(),
            v.join("\n  - ")
        );
    }

    fn frame_q(v: Vec3) -> [i32; 3] {
        [
            (v.x * 1000.0).round() as i32,
            (v.y * 1000.0).round() as i32,
            (v.z * 1000.0).round() as i32,
        ]
    }

    fn frame_qr(q: Quat) -> [i32; 4] {
        let q = if q.w < 0.0 { -q } else { q };
        [
            (q.x * 1000.0).round() as i32,
            (q.y * 1000.0).round() as i32,
            (q.z * 1000.0).round() as i32,
            (q.w * 1000.0).round() as i32,
        ]
    }

    type FramePose = ([i32; 3], [i32; 4], [i32; 3]);

    #[derive(Debug, Clone, PartialEq)]
    struct FrameState {
        id: Option<u64>,
        alive: bool,
        named: usize,
        mesh: bool,
        parent: Option<String>,
        local: Option<FramePose>,
        world: Option<FramePose>,
        /// position, has a shape, parent id, behaviors
        record: Option<([i32; 3], bool, Option<u64>, usize)>,
        npc: bool,
    }

    /// Run one more frame, then say how `name` is.
    fn frame_state(app: &mut App, name: &str) -> FrameState {
        app.update();
        let named = {
            let mut q = app.world_mut().query::<&Name>();
            q.iter(app.world()).filter(|n| n.as_str() == name).count()
        };
        let world = app.world();
        let reg = world.resource::<NameRegistry>();
        let e = reg.get_entity(name);
        let tf = |t: Transform| {
            (
                frame_q(t.translation),
                frame_qr(t.rotation),
                frame_q(t.scale),
            )
        };
        FrameState {
            id: e.and_then(|e| reg.get_id(e)).map(|id| id.0),
            alive: e.is_some_and(|e| world.get_entity(e).is_ok()),
            named,
            mesh: e.is_some_and(|e| world.get::<Mesh3d>(e).is_some()),
            parent: e.and_then(|e| world.get::<ChildOf>(e)).map(|c| {
                reg.get_name(c.parent())
                    .unwrap_or("<unregistered>")
                    .to_string()
            }),
            local: e.and_then(|e| world.get::<Transform>(e)).map(|t| tf(*t)),
            world: e
                .and_then(|e| world.get::<GlobalTransform>(e))
                .map(|g| tf(g.compute_transform())),
            record: e
                .and_then(|e| world.get::<super::super::extras::Authored>(e))
                .map(|a| {
                    (
                        frame_q(Vec3::from_array(a.entity.transform.position)),
                        a.entity.shape.is_some(),
                        a.entity.parent.as_ref().map(|p| p.0),
                        a.entity.behaviors.len(),
                    )
                }),
            npc: e.is_some_and(|e| world.get::<crate::character::npc::Npc>(e).is_some()),
        }
    }

    fn frame_gone(s: &FrameState) -> bool {
        s.id.is_none() && s.named == 0 && !s.alive
    }

    /// Alive once, with a mesh, at x (local), its record there with a shape.
    fn frame_at(s: &FrameState, x: i32) -> bool {
        s.alive
            && s.named == 1
            && s.mesh
            && s.local.map(|l| l.0) == Some([x, 0, 0])
            && s.record.map(|r| (r.0, r.1)) == Some(([x, 0, 0], true))
    }

    fn frame_count<C: Component>(app: &mut App) -> usize {
        let mut q = app.world_mut().query_filtered::<Entity, With<C>>();
        q.iter(app.world()).count()
    }

    fn frame_npc_state(app: &mut App) -> String {
        let npcs = frame_count::<crate::character::npc::Npc>(app);
        let plates = frame_count::<crate::character::npc::NpcNameplate>(app);
        let world = app.world();
        let e = world.resource::<NameRegistry>().get_entity("guard");
        let walk = e
            .and_then(|e| world.get::<crate::character::npc::NpcBehavior>(e))
            .map(|b| match b {
                crate::character::npc::NpcBehavior::Patrol { points, .. } => {
                    format!(
                        "patrol {:?}",
                        points.iter().map(|p| p.x).collect::<Vec<_>>()
                    )
                }
                _ => "other".to_string(),
            });
        let says = e
            .and_then(|e| world.get::<crate::character::DialogueTree>(e))
            .map(|t| {
                t.nodes
                    .get("hi")
                    .map(|n| n.text.clone())
                    .unwrap_or_default()
            });
        let x = e
            .and_then(|e| world.get::<Transform>(e))
            .map(|t| t.translation.x);
        format!("npcs={npcs} plates={plates} x={x:?} walk={walk:?} says={says:?}")
    }

    fn frame_undo_count(app: &App) -> usize {
        app.world().resource::<UndoStack>().history.undo_count()
    }

    fn frame_prim(v: serde_json::Value) -> GenCommand {
        GenCommand::SpawnPrimitive(serde_json::from_value(v).unwrap())
    }

    fn frame_move(name: &str, x: f32) -> GenCommand {
        let mut c = modify_cmd(name);
        c.position = Some([x, 0.0, 0.0]);
        GenCommand::ModifyEntity(c)
    }

    fn frame_colour(name: &str) -> ModifyEntityCmd {
        let mut c = modify_cmd(name);
        c.color = Some([1.0, 0.0, 0.0, 1.0]);
        c
    }

    fn frame_bob(entity: &str, amplitude: f32) -> GenCommand {
        GenCommand::AddBehavior(AddBehaviorCmd {
            entity: entity.into(),
            behavior_id: None,
            behavior: BehaviorDef::Bob {
                axis: [0.0, 1.0, 0.0],
                amplitude,
                frequency: 1.0,
                phase: 0.0,
            },
        })
    }

    /// The bob amplitudes on the component (x1000), and the record's count.
    fn frame_behaviors(app: &App, name: &str) -> (Option<Vec<i32>>, Option<usize>) {
        let world = app.world();
        let Some(e) = world.resource::<NameRegistry>().get_entity(name) else {
            return (None, None);
        };
        (
            world.get::<EntityBehaviors>(e).map(|b| {
                b.behaviors
                    .iter()
                    .map(|bi| match &bi.def {
                        BehaviorDef::Bob { amplitude, .. } => (amplitude * 1000.0).round() as i32,
                        _ => -1,
                    })
                    .collect()
            }),
            world
                .get::<super::super::extras::Authored>(e)
                .map(|a| a.entity.behaviors.len()),
        )
    }

    fn frame_npc_cmd() -> GenCommand {
        let params: crate::character::SpawnNpcParams = serde_json::from_value(serde_json::json!({
            "name": "guard", "position": [1.0, 0.0, 0.0], "behavior": "patrol",
            "patrol_points": [[1.0, 0.0, 0.0], [5.0, 0.0, 0.0]],
        }))
        .unwrap();
        GenCommand::SpawnNpc(params)
    }

    /// Send all, run one frame, take one answer each (errors allowed), run one more.
    fn frame_run(app: &mut App, link: &mut CommandLink, cmds: Vec<GenCommand>) -> Vec<GenResponse> {
        let n = cmds.len();
        for c in cmds {
            link.tx.send(c).unwrap();
        }
        app.update();
        let out: Vec<_> = (0..n)
            .map(|i| {
                link.rx
                    .try_recv()
                    .unwrap_or_else(|_| panic!("answer {i} in the frame"))
            })
            .collect();
        app.update();
        out
    }

    fn frame_no_errors(out: &[GenResponse]) -> bool {
        out.iter().all(|r| !matches!(r, GenResponse::Error { .. }))
    }

    /// A spawn and two moves in one frame make three entries, each undone and redone to its own pose with the shape.
    #[test]
    fn a_spawn_and_two_edits_in_one_frame_undo_and_redo_in_order() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("frame-p2");
        let c0 = frame_undo_count(&app);
        let out = frame_run(
            &mut app,
            &mut link,
            vec![
                frame_prim(
                    serde_json::json!({"name": "crate", "shape": "Cuboid", "position": [5.0, 0.0, 0.0]}),
                ),
                frame_move("crate", 7.0),
                frame_move("crate", 9.0),
            ],
        );
        frame_chk!(v, frame_no_errors(&out), "{out:?}");
        let s = frame_state(&mut app, "crate");
        frame_chk!(v, frame_at(&s, 9000), "after the frame: {s:?}");
        frame_chk!(
            v,
            frame_undo_count(&app) == c0 + 3,
            "history {c0} -> {}",
            frame_undo_count(&app)
        );
        for (cmd, want, what) in [
            (GenCommand::Undo, Some(7000), "undo 1"),
            (GenCommand::Undo, Some(5000), "undo 2"),
            (GenCommand::Undo, None, "undo 3"),
            (GenCommand::Redo, Some(5000), "redo 1"),
            (GenCommand::Redo, Some(7000), "redo 2"),
            (GenCommand::Redo, Some(9000), "redo 3"),
        ] {
            step(&mut app, &mut link, cmd);
            let s = frame_state(&mut app, "crate");
            match want {
                Some(x) => frame_chk!(v, frame_at(&s, x), "{what}: want x={x}: {s:?}"),
                None => frame_chk!(v, frame_gone(&s), "{what}: want gone: {s:?}"),
            }
        }
        frame_done(v);
    }

    /// A behavior added in the frame of the spawn: the record, the save and the undo keep the spawn's place and shape.
    #[test]
    fn a_behavior_added_in_the_frame_of_its_spawn_keeps_the_record() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("frame-p7");
        let out = frame_run(
            &mut app,
            &mut link,
            vec![
                frame_prim(
                    serde_json::json!({"name": "crate", "shape": "Cuboid", "position": [5.0, 0.0, 0.0]}),
                ),
                frame_bob("crate", 0.5),
            ],
        );
        frame_chk!(v, frame_no_errors(&out), "{out:?}");
        let s = frame_state(&mut app, "crate");
        let b = frame_behaviors(&app, "crate");
        frame_chk!(
            v,
            s.alive && s.mesh && s.record == Some(([5000, 0, 0], true, None, 1)),
            "after the frame, the live record (want at 5 with a shape, 1 behavior): {s:?}"
        );
        frame_chk!(v, b.0 == Some(vec![500]), "after the frame: {b:?}");
        let resp = link.send(
            &mut app,
            GenCommand::SaveWorld(SaveWorldCmd {
                name: "frame_p7".into(),
                description: None,
                path: None,
            }),
        );
        match resp {
            GenResponse::WorldSaved { path, .. } => {
                let text = std::fs::read_to_string(Path::new(&path).join("world.ron")).unwrap();
                let saved: wt::WorldManifest = ron::from_str(&text).unwrap();
                let c = saved.entities.iter().find(|e| e.name.as_str() == "crate");
                let got = c.map(|e| (e.transform.position, e.shape.is_some(), e.behaviors.len()));
                frame_chk!(
                    v,
                    got == Some(([5.0, 0.0, 0.0], true, 1)),
                    "saved crate (position, shape, behaviors): {got:?}"
                );
            }
            other => v.push(format!("save: {other:?}")),
        }
        for (cmd, want, what) in [
            (GenCommand::Undo, 0usize, "undo the behavior"),
            (GenCommand::Redo, 1, "redo the behavior"),
        ] {
            step(&mut app, &mut link, cmd);
            let s = frame_state(&mut app, "crate");
            let b = frame_behaviors(&app, "crate");
            frame_chk!(
                v,
                s.alive
                    && s.mesh
                    && s.named == 1
                    && s.record.map(|r| (r.0, r.1, r.3)) == Some(([5000, 0, 0], true, want))
                    && b.0.as_ref().map(|c| c.len()).unwrap_or(0) == want,
                "{what}: {s:?} {b:?}"
            );
        }
        frame_done(v);
    }

    /// An NPC edited in the frame an undo respawned it takes the edit to its walk, and undoes and redoes as an NPC.
    #[test]
    fn an_npc_edited_in_the_frame_an_undo_respawned_it_takes_the_edit() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("frame-p9");
        step(&mut app, &mut link, frame_npc_cmd());
        step(&mut app, &mut link, frame_move("guard", 11.0));
        let out = frame_run(
            &mut app,
            &mut link,
            vec![GenCommand::Undo, frame_move("guard", 21.0)],
        );
        frame_chk!(v, frame_no_errors(&out), "{out:?}");
        app.update();
        let n = frame_npc_state(&mut app);
        frame_chk!(
            v,
            n == "npcs=1 plates=1 x=Some(21.0) walk=Some(\"patrol [21.0, 25.0]\") says=None",
            "after [undo, move to 21]: {n}"
        );
        step(&mut app, &mut link, GenCommand::Undo);
        app.update();
        let n = frame_npc_state(&mut app);
        frame_chk!(
            v,
            n == "npcs=1 plates=1 x=Some(1.0) walk=Some(\"patrol [1.0, 5.0]\") says=None",
            "the move to 21 undone: {n}"
        );
        step(&mut app, &mut link, GenCommand::Redo);
        app.update();
        let n = frame_npc_state(&mut app);
        frame_chk!(
            v,
            n == "npcs=1 plates=1 x=Some(21.0) walk=Some(\"patrol [21.0, 25.0]\") says=None",
            "the move to 21 redone: {n}"
        );
        frame_done(v);
    }

    fn frame_dock_boat_oar(name: &str) -> (App, CommandLink) {
        let (mut app, mut link) = turned_dock_and_boat(name);
        step(&mut app, &mut link, reparent_cmd("boat", Some("dock")));
        step(
            &mut app,
            &mut link,
            frame_prim(
                serde_json::json!({"name": "oar", "shape": "Cuboid", "position": [1.0, 0.0, 0.0], "parent": "boat"}),
            ),
        );
        (app, link)
    }

    /// An undo and a redo of a parent edit in one frame keep its children and grandchildren.
    #[test]
    fn an_undo_and_a_redo_of_a_parent_edit_in_one_frame_keep_its_children() {
        let mut v = Vec::new();
        let (mut app, mut link) = frame_dock_boat_oar("frame-p13a");
        let before = [frame_state(&mut app, "boat"), frame_state(&mut app, "oar")];
        step(
            &mut app,
            &mut link,
            GenCommand::ModifyEntity(frame_colour("dock")),
        );
        let out = frame_run(
            &mut app,
            &mut link,
            vec![GenCommand::Undo, GenCommand::Redo],
        );
        frame_chk!(v, frame_no_errors(&out), "{out:?}");
        for (i, n) in ["boat", "oar"].into_iter().enumerate() {
            let s = frame_state(&mut app, n);
            frame_chk!(
                v,
                s == before[i],
                "[undo, redo] in one frame: {n}\n      was {:?}\n      now {s:?}",
                before[i]
            );
        }
        frame_done(v);
    }

    /// Two undos of a parent's edits in one frame keep its children.
    #[test]
    fn two_undos_of_parent_edits_in_one_frame_keep_its_children() {
        let mut v = Vec::new();
        let (mut app, mut link) = frame_dock_boat_oar("frame-p13b");
        let before = [frame_state(&mut app, "boat"), frame_state(&mut app, "oar")];
        step(
            &mut app,
            &mut link,
            GenCommand::ModifyEntity(frame_colour("dock")),
        );
        step(&mut app, &mut link, frame_move("dock", 12.0));
        let out = frame_run(
            &mut app,
            &mut link,
            vec![GenCommand::Undo, GenCommand::Undo],
        );
        frame_chk!(v, frame_no_errors(&out), "{out:?}");
        for (i, n) in ["boat", "oar"].into_iter().enumerate() {
            let s = frame_state(&mut app, n);
            frame_chk!(
                v,
                s == before[i],
                "[undo, undo] of two dock edits in one frame: {n}\n      was {:?}\n      now {s:?}",
                before[i]
            );
        }
        frame_done(v);
    }

    /// Undoing a child's edit and then its parent's in one frame keeps the child and its own child.
    #[test]
    fn undoing_a_child_edit_then_its_parent_edit_in_one_frame_keeps_both() {
        let mut v = Vec::new();
        let (mut app, mut link) = frame_dock_boat_oar("frame-p14");
        let before = [frame_state(&mut app, "boat"), frame_state(&mut app, "oar")];
        step(
            &mut app,
            &mut link,
            GenCommand::ModifyEntity(frame_colour("dock")),
        );
        step(
            &mut app,
            &mut link,
            GenCommand::ModifyEntity(frame_colour("boat")),
        );
        let out = frame_run(
            &mut app,
            &mut link,
            vec![GenCommand::Undo, GenCommand::Undo],
        );
        frame_chk!(v, frame_no_errors(&out), "{out:?}");
        for (i, n) in ["boat", "oar"].into_iter().enumerate() {
            let s = frame_state(&mut app, n);
            frame_chk!(
                v,
                s == before[i],
                "[undo boat edit, undo dock edit] in one frame: {n}\n      was {:?}\n      now {s:?}",
                before[i]
            );
        }
        frame_done(v);
    }

    /// A child taken out from under its parent, then that and the parent's edit undone in one frame, is back under the parent.
    #[test]
    fn a_child_moved_away_and_back_by_undo_in_one_frame_is_kept() {
        let mut v = Vec::new();
        let (mut app, mut link) = frame_dock_boat_oar("frame-p15b");
        let before = [frame_state(&mut app, "boat"), frame_state(&mut app, "oar")];
        step(
            &mut app,
            &mut link,
            GenCommand::ModifyEntity(frame_colour("dock")),
        );
        let out = frame_run(
            &mut app,
            &mut link,
            vec![
                reparent_cmd("boat", None),
                GenCommand::Undo,
                GenCommand::Undo,
            ],
        );
        frame_chk!(v, frame_no_errors(&out), "{out:?}");
        for (i, n) in ["boat", "oar"].into_iter().enumerate() {
            let s = frame_state(&mut app, n);
            frame_chk!(
                v,
                s == before[i],
                "[unparent boat, undo, undo] in one frame: {n}\n      was {:?}\n      now {s:?}",
                before[i]
            );
        }
        frame_done(v);
    }

    /// A batch edit listing a child before its parent, or after, undoes and redoes with the hierarchy whole.
    #[test]
    fn a_batch_that_edits_a_child_before_its_parent_undoes_and_redoes() {
        let mut v = Vec::new();
        for (order, what) in [
            (["boat", "dock"], "child first"),
            (["dock", "boat"], "parent first"),
        ] {
            let (mut app, mut link) = frame_dock_boat_oar(&format!("frame-p16-{}", order[0]));
            let before = [frame_state(&mut app, "boat"), frame_state(&mut app, "oar")];
            let r = step(
                &mut app,
                &mut link,
                modify_batch(vec![frame_colour(order[0]), frame_colour(order[1])]),
            );
            frame_chk!(
                v,
                matches!(r, GenResponse::BatchResult { .. }),
                "{what}: {r:?}"
            );
            for (cmd, when) in [(GenCommand::Undo, "undone"), (GenCommand::Redo, "redone")] {
                step(&mut app, &mut link, cmd);
                for (i, n) in ["boat", "oar"].into_iter().enumerate() {
                    let s = frame_state(&mut app, n);
                    frame_chk!(
                        v,
                        s == before[i],
                        "batch ({what}) {when}: {n}\n      was {:?}\n      now {s:?}",
                        before[i]
                    );
                }
            }
        }
        frame_done(v);
    }

    /// Deleting a parent in the frame its child was spawned under it deletes, records and restores the child with it.
    #[test]
    fn deleting_a_parent_in_the_frame_its_child_was_spawned_takes_and_restores_both() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("frame-p23");
        let out = frame_run(
            &mut app,
            &mut link,
            vec![
                frame_prim(
                    serde_json::json!({"name": "pier", "shape": "Cuboid", "position": [10.0, 0.0, 0.0]}),
                ),
                frame_prim(
                    serde_json::json!({"name": "crate", "shape": "Cuboid", "position": [1.0, 0.0, 0.0], "parent": "pier"}),
                ),
                GenCommand::DeleteEntity {
                    name: "pier".into(),
                },
            ],
        );
        frame_chk!(v, frame_no_errors(&out), "{out:?}");
        let (p, c) = (
            frame_state(&mut app, "pier"),
            frame_state(&mut app, "crate"),
        );
        frame_chk!(v, frame_gone(&p), "pier: {p:?}");
        frame_chk!(
            v,
            !(c.id.is_some() && !c.alive),
            "crate is registered but dead: {c:?}"
        );
        step(&mut app, &mut link, GenCommand::Undo);
        let (p, c) = (
            frame_state(&mut app, "pier"),
            frame_state(&mut app, "crate"),
        );
        frame_chk!(v, frame_at(&p, 10000), "delete undone: pier {p:?}");
        frame_chk!(
            v,
            c.alive
                && c.parent.as_deref() == Some("pier")
                && c.world.map(|w| w.0) == Some([11000, 0, 0]),
            "delete undone: crate {c:?}"
        );
        frame_done(v);
    }

    /// An edit or a delete straight after an undo in one frame undoes to the entity with its shape.
    #[test]
    fn an_edit_or_delete_straight_after_an_undo_in_one_frame_undoes_to_the_shape() {
        let mut v = Vec::new();
        for delete in [false, true] {
            let (mut app, mut link) = lone_boat(&format!("frame-p25-{delete}"));
            step(
                &mut app,
                &mut link,
                frame_prim(
                    serde_json::json!({"name": "crate", "shape": "Cuboid", "position": [5.0, 0.0, 0.0]}),
                ),
            );
            step(&mut app, &mut link, frame_move("crate", 7.0));
            let second = if delete {
                GenCommand::DeleteEntity {
                    name: "crate".into(),
                }
            } else {
                frame_move("crate", 9.0)
            };
            let out = frame_run(&mut app, &mut link, vec![GenCommand::Undo, second]);
            frame_chk!(v, frame_no_errors(&out), "delete={delete}: {out:?}");
            let s = frame_state(&mut app, "crate");
            if delete {
                frame_chk!(v, frame_gone(&s), "[undo, delete]: {s:?}");
            } else {
                frame_chk!(v, frame_at(&s, 9000), "[undo, move to 9]: {s:?}");
            }
            step(&mut app, &mut link, GenCommand::Undo);
            let s = frame_state(&mut app, "crate");
            frame_chk!(
                v,
                frame_at(&s, 5000),
                "delete={delete}: the second command undone, want x=5 with its shape: {s:?}"
            );
        }
        frame_done(v);
    }

    /// A move and an added behavior in one frame, either order, both reach the record and the save.
    #[test]
    fn a_move_and_a_behavior_in_one_frame_both_reach_the_record() {
        let mut v = Vec::new();
        for bob_first in [false, true] {
            let (mut app, mut link) = lone_boat(&format!("frame-p28-{bob_first}"));
            let cmds = if bob_first {
                vec![frame_bob("boat", 0.5), frame_move("boat", 7.0)]
            } else {
                vec![frame_move("boat", 7.0), frame_bob("boat", 0.5)]
            };
            let out = frame_run(&mut app, &mut link, cmds);
            frame_chk!(v, frame_no_errors(&out), "{out:?}");
            let s = frame_state(&mut app, "boat");
            frame_chk!(
                v,
                s.record == Some(([7000, 0, 0], true, None, 1)),
                "bob_first={bob_first}: live record (want at 7, shape, 1 behavior): {:?}",
                s.record
            );
            let resp = link.send(
                &mut app,
                GenCommand::SaveWorld(SaveWorldCmd {
                    name: format!("frame_p28_{bob_first}"),
                    description: None,
                    path: None,
                }),
            );
            match resp {
                GenResponse::WorldSaved { path, .. } => {
                    let text = std::fs::read_to_string(Path::new(&path).join("world.ron")).unwrap();
                    let saved: wt::WorldManifest = ron::from_str(&text).unwrap();
                    let c = saved.entities.iter().find(|e| e.name.as_str() == "boat");
                    let got =
                        c.map(|e| (e.transform.position, e.shape.is_some(), e.behaviors.len()));
                    frame_chk!(
                        v,
                        got == Some(([7.0, 0.0, 0.0], true, 1)),
                        "bob_first={bob_first}: saved boat (position, shape, behaviors): {got:?}"
                    );
                }
                other => v.push(format!("save: {other:?}")),
            }
        }
        frame_done(v);
    }

    /// After a child-first batch edit is undone, the child answers an edit:
    /// it is alive under its name, not a dead entity the name still points at.
    #[test]
    fn the_child_of_an_undone_child_first_batch_answers_an_edit() {
        let (mut app, mut link) = frame_dock_boat_oar("child-first-batch-edit");
        step(
            &mut app,
            &mut link,
            modify_batch(vec![frame_colour("boat"), frame_colour("dock")]),
        );
        step(&mut app, &mut link, GenCommand::Undo);
        let r = step(&mut app, &mut link, frame_move("boat", 1.0));
        assert!(matches!(r, GenResponse::Modified { .. }), "{r:?}");
        let s = frame_state(&mut app, "boat");
        assert!(s.alive && s.parent.as_deref() == Some("dock"), "{s:?}");
    }

    /// Two behaviors added in one frame to an entity that had none are both
    /// on it and in its record; each call's entry holds the behaviors up to
    /// that call, so the first undoes to none and redoes to the first, and
    /// the second undoes to the first and redoes to both.
    #[test]
    fn two_behaviors_added_in_one_frame_are_both_kept() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("two-behaviors-one-frame");
        let c0 = frame_undo_count(&app);
        let out = frame_run(
            &mut app,
            &mut link,
            vec![frame_bob("boat", 0.5), frame_bob("boat", 0.25)],
        );
        frame_chk!(v, frame_no_errors(&out), "{out:?}");
        let b = frame_behaviors(&app, "boat");
        frame_chk!(
            v,
            b == (Some(vec![500, 250]), Some(2)),
            "after the frame: {b:?}"
        );
        frame_chk!(
            v,
            frame_undo_count(&app) == c0 + 2,
            "history {c0} -> {}",
            frame_undo_count(&app)
        );
        for (cmd, want, what) in [
            (GenCommand::Undo, (Some(vec![500]), Some(1)), "undo 1"),
            (GenCommand::Undo, (None, Some(0)), "undo 2"),
            (GenCommand::Redo, (Some(vec![500]), Some(1)), "redo 1"),
            (GenCommand::Redo, (Some(vec![500, 250]), Some(2)), "redo 2"),
        ] {
            step(&mut app, &mut link, cmd);
            app.update();
            let b = frame_behaviors(&app, "boat");
            frame_chk!(v, b == want, "{what}: {b:?}, want {want:?}");
        }
        frame_done(v);
    }

    /// The x of each behavior's authored base (x1000), in order.
    fn frame_bases(app: &App, name: &str) -> Vec<i32> {
        let world = app.world();
        world
            .resource::<NameRegistry>()
            .get_entity(name)
            .and_then(|e| world.get::<EntityBehaviors>(e))
            .map(|b| {
                b.behaviors
                    .iter()
                    .map(|bi| (bi.base_position.x * 1000.0).round() as i32)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn frame_remove_all(entity: &str) -> GenCommand {
        GenCommand::RemoveBehavior {
            entity: entity.into(),
            behavior_id: None,
        }
    }

    /// A behavior added in the frame an undo or redo brought the entity
    /// back with behaviors of its own joins them.
    #[test]
    fn an_add_after_a_respawn_in_the_frame_keeps_what_came_back() {
        let mut v = Vec::new();
        // The add of .5 redone, then .25 added, in one frame.
        let (mut app, mut link) = lone_boat("add-after-redo");
        step(&mut app, &mut link, frame_bob("boat", 0.5));
        step(&mut app, &mut link, GenCommand::Undo);
        let out = frame_run(
            &mut app,
            &mut link,
            vec![GenCommand::Redo, frame_bob("boat", 0.25)],
        );
        frame_chk!(v, frame_no_errors(&out), "{out:?}");
        let b = frame_behaviors(&app, "boat");
        frame_chk!(v, b == (Some(vec![500, 250]), Some(2)), "redo, add: {b:?}");
        step(&mut app, &mut link, GenCommand::Undo);
        app.update();
        let b = frame_behaviors(&app, "boat");
        frame_chk!(v, b == (Some(vec![500]), Some(1)), "then undo: {b:?}");
        // The removal of .5 undone, then .25 added, in one frame.
        let (mut app, mut link) = lone_boat("add-after-undone-removal");
        step(&mut app, &mut link, frame_bob("boat", 0.5));
        step(&mut app, &mut link, frame_remove_all("boat"));
        let out = frame_run(
            &mut app,
            &mut link,
            vec![GenCommand::Undo, frame_bob("boat", 0.25)],
        );
        frame_chk!(v, frame_no_errors(&out), "{out:?}");
        let b = frame_behaviors(&app, "boat");
        frame_chk!(
            v,
            b == (Some(vec![500, 250]), Some(2)),
            "undo the removal, add: {b:?}"
        );
        frame_done(v);
    }

    /// `gen_remove_behavior` in the frame of the first add removes what the
    /// add put on.
    #[test]
    fn a_remove_in_the_frame_of_the_first_add_removes_it() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("add-then-remove");
        let c0 = frame_undo_count(&app);
        let out = frame_run(
            &mut app,
            &mut link,
            vec![frame_bob("boat", 0.5), frame_remove_all("boat")],
        );
        frame_chk!(
            v,
            matches!(out[1], GenResponse::BehaviorRemoved { count: 1, .. }),
            "add, remove: {:?}",
            out[1]
        );
        let b = frame_behaviors(&app, "boat");
        frame_chk!(v, b == (Some(vec![]), Some(0)), "add, remove: {b:?}");
        frame_chk!(
            v,
            frame_undo_count(&app) == c0 + 2,
            "history {c0} -> {}",
            frame_undo_count(&app)
        );
        step(&mut app, &mut link, GenCommand::Undo);
        app.update();
        let b = frame_behaviors(&app, "boat");
        frame_chk!(v, b == (Some(vec![500]), Some(1)), "remove undone: {b:?}");

        let (mut app, mut link) = lone_boat("add-remove-add");
        frame_run(
            &mut app,
            &mut link,
            vec![
                frame_bob("boat", 0.5),
                frame_remove_all("boat"),
                frame_bob("boat", 0.25),
            ],
        );
        let b = frame_behaviors(&app, "boat");
        frame_chk!(
            v,
            b == (Some(vec![250]), Some(1)),
            "add, remove, add: {b:?}"
        );
        frame_done(v);
    }

    /// A behavior added in the frame of a spawn or a move starts from where
    /// the frame put the entity, not from where the frame found it.
    #[test]
    fn an_add_in_the_frame_of_a_spawn_or_a_move_starts_from_the_new_place() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("add-in-spawn-frame");
        frame_run(
            &mut app,
            &mut link,
            vec![
                frame_prim(
                    serde_json::json!({"name": "crate", "shape": "Cuboid", "position": [5.0, 0.0, 0.0]}),
                ),
                frame_bob("crate", 0.5),
                frame_bob("crate", 0.25),
            ],
        );
        let bases = frame_bases(&app, "crate");
        frame_chk!(v, bases == [5000, 5000], "spawn, add, add: bases {bases:?}");
        let (mut app, mut link) = lone_boat("add-after-move");
        frame_run(
            &mut app,
            &mut link,
            vec![
                frame_move("boat", 7.0),
                frame_bob("boat", 0.5),
                frame_bob("boat", 0.25),
            ],
        );
        let bases = frame_bases(&app, "boat");
        frame_chk!(v, bases == [7000, 7000], "move, add, add: bases {bases:?}");
        frame_done(v);
    }

    /// A move in the frame of the first add carries the bases of the
    /// behaviors that add put on, as it does those of earlier frames.
    #[test]
    fn a_move_after_an_add_in_the_frame_carries_its_base() {
        let mut v = Vec::new();
        for (mode, cmds) in [
            (
                "add, add, move",
                vec![
                    frame_bob("boat", 0.5),
                    frame_bob("boat", 0.25),
                    frame_move("boat", 7.0),
                ],
            ),
            (
                "add, move, add",
                vec![
                    frame_bob("boat", 0.5),
                    frame_move("boat", 7.0),
                    frame_bob("boat", 0.25),
                ],
            ),
        ] {
            let (mut app, mut link) = lone_boat(&format!("move-after-add-{}", mode.len()));
            let out = frame_run(&mut app, &mut link, cmds);
            frame_chk!(v, frame_no_errors(&out), "{mode}: {out:?}");
            let bases = frame_bases(&app, "boat");
            frame_chk!(v, bases == [7000, 7000], "{mode}: bases {bases:?}");
            let s = frame_state(&mut app, "boat");
            frame_chk!(
                v,
                s.record.map(|r| (r.0, r.3)) == Some(([7000, 0, 0], 2)),
                "{mode}: record {:?}",
                s.record
            );
        }
        frame_done(v);
    }

    /// `gen_add_collectible` in the frame of a spawn or a move bobs and
    /// spins about where the frame put the entity, and a behavior added
    /// after it in the frame starts there too.
    #[test]
    fn a_collectible_in_the_frame_of_a_spawn_or_a_move_starts_from_the_new_place() {
        let mut v = Vec::new();
        let collectible = |entity: &str| {
            GenCommand::AddCollectible(
                serde_json::from_value(serde_json::json!({ "entity_id": entity })).unwrap(),
            )
        };
        let (mut app, mut link) = lone_boat("collectible-in-spawn-frame");
        let out = frame_run(
            &mut app,
            &mut link,
            vec![
                frame_prim(
                    serde_json::json!({"name": "crate", "shape": "Cuboid", "position": [5.0, 0.0, 0.0]}),
                ),
                collectible("crate"),
                frame_bob("crate", 0.5),
            ],
        );
        frame_chk!(v, frame_no_errors(&out), "{out:?}");
        let bases = frame_bases(&app, "crate");
        frame_chk!(
            v,
            bases == [5000, 5000, 5000],
            "spawn, collectible, add: bases {bases:?}"
        );
        let (mut app, mut link) = lone_boat("collectible-after-move");
        let out = frame_run(
            &mut app,
            &mut link,
            vec![frame_move("boat", 7.0), collectible("boat")],
        );
        frame_chk!(v, frame_no_errors(&out), "{out:?}");
        let bases = frame_bases(&app, "boat");
        frame_chk!(
            v,
            bases == [7000, 7000],
            "move, collectible: bases {bases:?}"
        );
        frame_done(v);
    }

    fn frame_lamp(x: f32) -> GenCommand {
        GenCommand::SetLight(
            serde_json::from_value(serde_json::json!({
                "name": "lamp", "light_type": "point", "position": [x, 0.0, 0.0],
            }))
            .unwrap(),
        )
    }

    /// Where the one lamp stands (x1000) and how many point lights there are.
    fn frame_lamps(app: &mut App) -> (Option<i32>, usize, usize) {
        let s = frame_state(app, "lamp");
        let lights = frame_count::<PointLight>(app);
        (s.local.map(|l| l.0[0]), s.named, lights)
    }

    /// A light set over one of the same name, in a later frame or the same
    /// one, is undone to the light it replaced and redone to itself: one
    /// light each time.
    #[test]
    fn a_light_replacing_one_of_the_same_name_undoes_and_redoes() {
        let mut v = Vec::new();
        for same_frame in [false, true] {
            let (mut app, mut link) = lone_boat("light-replace");
            let c0 = frame_undo_count(&app);
            let out = if same_frame {
                frame_run(
                    &mut app,
                    &mut link,
                    vec![frame_lamp(10.0), frame_lamp(20.0)],
                )
            } else {
                step(&mut app, &mut link, frame_lamp(10.0));
                frame_run(&mut app, &mut link, vec![frame_lamp(20.0)])
            };
            frame_chk!(v, frame_no_errors(&out), "same_frame={same_frame}: {out:?}");
            frame_chk!(
                v,
                frame_undo_count(&app) == c0 + 2,
                "same_frame={same_frame}: history {c0} -> {}",
                frame_undo_count(&app)
            );
            let l = frame_lamps(&mut app);
            frame_chk!(
                v,
                l == (Some(20000), 1, 1),
                "same_frame={same_frame}: after: {l:?}"
            );
            for (cmd, want, what) in [
                (GenCommand::Undo, (Some(10000), 1, 1), "replace undone"),
                (GenCommand::Undo, (None, 0, 0), "first set undone"),
                (GenCommand::Redo, (Some(10000), 1, 1), "first set redone"),
                (GenCommand::Redo, (Some(20000), 1, 1), "replace redone"),
                (
                    GenCommand::Undo,
                    (Some(10000), 1, 1),
                    "replace undone again",
                ),
            ] {
                step(&mut app, &mut link, cmd);
                let l = frame_lamps(&mut app);
                frame_chk!(
                    v,
                    l == want,
                    "same_frame={same_frame}: {what}: {l:?}, want {want:?}"
                );
            }
        }
        frame_done(v);
    }

    /// Each registered name whose entity is gone.
    fn frame_dead_names(app: &App) -> Vec<String> {
        let world = app.world();
        world
            .resource::<NameRegistry>()
            .all_names()
            .filter(|(_, e)| world.get_entity(*e).is_err())
            .map(|(n, _)| n.to_string())
            .collect()
    }

    /// A light replaced under its name keeps its named children: they move
    /// under the new light, and stay through an edit of theirs and the
    /// replace's undo and redo, with no name left on a dead entity.
    #[test]
    fn a_replaced_light_keeps_its_named_children() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("light-replace-child");
        step(&mut app, &mut link, frame_lamp(10.0));
        step(
            &mut app,
            &mut link,
            frame_prim(serde_json::json!({
                "name": "shade", "shape": "Cuboid", "position": [1.0, 0.0, 0.0],
                "parent": "lamp",
            })),
        );
        let out = frame_run(&mut app, &mut link, vec![frame_lamp(20.0)]);
        frame_chk!(v, frame_no_errors(&out), "{out:?}");
        let r = step(&mut app, &mut link, frame_move("shade", 3.0));
        frame_chk!(v, matches!(r, GenResponse::Modified { .. }), "edit: {r:?}");
        for (cmd, lamp, shade_x, what) in [
            (None, 20000, 3000, "replaced and edited"),
            (Some(GenCommand::Undo), 20000, 1000, "edit undone"),
            (Some(GenCommand::Undo), 10000, 1000, "replace undone"),
            (Some(GenCommand::Redo), 20000, 1000, "replace redone"),
            (Some(GenCommand::Redo), 20000, 3000, "edit redone"),
        ] {
            if let Some(cmd) = cmd {
                step(&mut app, &mut link, cmd);
            }
            let l = frame_lamps(&mut app);
            let s = frame_state(&mut app, "shade");
            frame_chk!(v, l == (Some(lamp), 1, 1), "{what}: lamp {l:?}");
            frame_chk!(
                v,
                s.alive
                    && s.named == 1
                    && s.parent.as_deref() == Some("lamp")
                    && s.local.map(|l| l.0[0]) == Some(shade_x),
                "{what}: shade {s:?}"
            );
            let dead = frame_dead_names(&app);
            frame_chk!(v, dead.is_empty(), "{what}: dead names {dead:?}");
        }
        frame_done(v);
    }

    /// `gen_set_light` under a name an entity that is not a light holds is
    /// refused, naming it, and changes nothing.
    #[test]
    fn a_light_over_a_name_a_non_light_holds_is_refused() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("light-over-non-light");
        step(&mut app, &mut link, frame_npc_cmd());
        let c0 = frame_undo_count(&app);
        let revision = app.world().resource::<UndoStack>().revision();
        for name in ["guard", "boat"] {
            let r = link.send(
                &mut app,
                GenCommand::SetLight(
                    serde_json::from_value(serde_json::json!({
                        "name": name, "light_type": "point", "position": [9.0, 0.0, 0.0],
                    }))
                    .unwrap(),
                ),
            );
            frame_chk!(
                v,
                matches!(&r, GenResponse::Error { message } if message.contains(&format!("'{name}'"))),
                "{name}: {r:?}"
            );
        }
        app.update();
        frame_chk!(
            v,
            frame_count::<PointLight>(&mut app) == 0,
            "a light was made"
        );
        frame_chk!(v, frame_undo_count(&app) == c0, "history changed");
        frame_chk!(
            v,
            app.world().resource::<UndoStack>().revision() == revision,
            "revision changed"
        );
        let n = frame_npc_state(&mut app);
        frame_chk!(
            v,
            n.starts_with("npcs=1 plates=1 x=Some(1.0)"),
            "guard: {n}"
        );
        let b = frame_state(&mut app, "boat");
        frame_chk!(v, frame_at(&b, 2000), "boat: {b:?}");
        frame_done(v);
    }

    fn frame_shade() -> GenCommand {
        frame_prim(serde_json::json!({
            "name": "shade", "shape": "Cuboid", "position": [1.0, 0.0, 0.0], "parent": "lamp",
        }))
    }

    /// Whether the shade is alive under the lamp at x (x1000).
    fn frame_shade_under_lamp(app: &mut App, x: i32) -> Result<(), String> {
        let s = frame_state(app, "shade");
        let ok =
            s.alive && s.parent.as_deref() == Some("lamp") && s.local.map(|l| l.0[0]) == Some(x);
        let dead = frame_dead_names(app);
        if ok && dead.is_empty() {
            Ok(())
        } else {
            Err(format!("shade {s:?}, dead names {dead:?}"))
        }
    }

    /// A child spawned in the frame of the light's replace, then moved or
    /// deleted in that frame, is undone back under the light that holds
    /// the name: its record names the new light, not the replaced one.
    #[test]
    fn a_child_spawned_in_the_frame_of_a_light_replace_keeps_the_new_light() {
        let mut v = Vec::new();
        for (what, edit) in [
            ("move", frame_move("shade", 3.0)),
            (
                "delete",
                GenCommand::DeleteEntity {
                    name: "shade".into(),
                },
            ),
        ] {
            let (mut app, mut link) = lone_boat(&format!("light-replace-child-frame-{what}"));
            step(&mut app, &mut link, frame_lamp(10.0));
            let out = frame_run(
                &mut app,
                &mut link,
                vec![frame_shade(), frame_lamp(20.0), edit],
            );
            frame_chk!(v, frame_no_errors(&out), "{what}: {out:?}");
            step(&mut app, &mut link, GenCommand::Undo);
            let r = frame_shade_under_lamp(&mut app, 1000);
            frame_chk!(v, r.is_ok(), "{what} undone: {r:?}");
        }
        frame_done(v);
    }

    /// A child an undo respawned and handed back to the old light in one
    /// frame, then moved in that frame, is undone back under that light.
    #[test]
    fn a_child_handed_back_by_an_undo_then_moved_in_the_frame_keeps_the_light() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("light-replace-child-handed-back");
        step(&mut app, &mut link, frame_lamp(10.0));
        step(&mut app, &mut link, frame_shade());
        step(&mut app, &mut link, frame_lamp(20.0));
        step(&mut app, &mut link, frame_move("shade", 3.0));
        let out = frame_run(
            &mut app,
            &mut link,
            vec![GenCommand::Undo, GenCommand::Undo, frame_move("shade", 4.0)],
        );
        frame_chk!(v, frame_no_errors(&out), "{out:?}");
        let l = frame_lamps(&mut app);
        frame_chk!(v, l == (Some(10000), 1, 1), "after the frame: lamp {l:?}");
        let r = frame_shade_under_lamp(&mut app, 4000);
        frame_chk!(v, r.is_ok(), "after the frame: {r:?}");
        step(&mut app, &mut link, GenCommand::Undo);
        let r = frame_shade_under_lamp(&mut app, 1000);
        frame_chk!(v, r.is_ok(), "the move to 4 undone: {r:?}");
        frame_done(v);
    }

    /// A dialogue set on an NPC after `gen_add_npc`, or after an undone
    /// delete brought it back, comes back with it when the spawn is undone
    /// and redone, or the delete redone and undone: the history keeps an
    /// NPC's dialogue as it is now.
    #[test]
    fn a_dialogue_set_after_the_spawn_survives_its_undo_and_redo() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("dialogue-after-spawn");
        step(&mut app, &mut link, frame_npc_cmd());
        step(&mut app, &mut link, say("Hello"));
        let hello =
            "npcs=1 plates=1 x=Some(1.0) walk=Some(\"patrol [1.0, 5.0]\") says=Some(\"Hello\")";
        let gone = "npcs=0 plates=0 x=None walk=None says=None";
        for (cmd, want, what) in [
            (GenCommand::Undo, gone, "spawn undone"),
            (GenCommand::Redo, hello, "spawn redone"),
        ] {
            step(&mut app, &mut link, cmd);
            app.update();
            let n = frame_npc_state(&mut app);
            frame_chk!(v, n == want, "{what}: {n}");
        }
        // The other way round: deleted, the delete undone, a new line said,
        // then the delete redone and undone.
        step(
            &mut app,
            &mut link,
            GenCommand::DeleteEntity {
                name: "guard".into(),
            },
        );
        step(&mut app, &mut link, GenCommand::Undo);
        step(&mut app, &mut link, say("Welcome"));
        let welcome = hello.replace("Hello", "Welcome");
        for (cmd, want, what) in [
            (GenCommand::Redo, gone, "delete redone"),
            (GenCommand::Undo, welcome.as_str(), "delete undone again"),
        ] {
            step(&mut app, &mut link, cmd);
            app.update();
            let n = frame_npc_state(&mut app);
            frame_chk!(v, n == want, "{what}: {n}");
        }
        frame_done(v);
    }

    /// Whether `name` is an NPC, and what its dialogue's one node says.
    fn frame_npc_says(app: &mut App, name: &str) -> (bool, Option<String>) {
        let world = app.world();
        let Some(e) = world.resource::<NameRegistry>().get_entity(name) else {
            return (false, None);
        };
        (
            world.get::<crate::character::npc::Npc>(e).is_some(),
            world
                .get::<crate::character::DialogueTree>(e)
                .and_then(|t| t.nodes.get("hi").map(|n| n.text.clone())),
        )
    }

    /// Two NPCs deleted in one entry each come back with their own
    /// dialogue, also after one of them was given a new line between an
    /// undo and a redo of the delete.
    #[test]
    fn two_npcs_deleted_in_one_entry_keep_their_own_dialogues() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("two-npc-dialogues");
        let says = |npc: &str, text: &str| {
            GenCommand::SetNpcDialogue(
                serde_json::from_value(serde_json::json!({
                    "npc_id": npc, "nodes": [{"id": "hi", "text": text}],
                    "start_node": "hi",
                }))
                .unwrap(),
            )
        };
        step(&mut app, &mut link, frame_npc_cmd());
        step(
            &mut app,
            &mut link,
            GenCommand::SpawnNpc(
                serde_json::from_value(serde_json::json!({
                    "name": "merchant", "position": [3.0, 0.0, 0.0], "behavior": "idle",
                }))
                .unwrap(),
            ),
        );
        step(&mut app, &mut link, says("guard", "Halt"));
        step(&mut app, &mut link, says("merchant", "Wares"));
        let r = step(
            &mut app,
            &mut link,
            GenCommand::DeleteBatch {
                names: vec!["guard".into(), "merchant".into()],
                expected_revision: None,
            },
        );
        frame_chk!(v, !matches!(r, GenResponse::Error { .. }), "delete: {r:?}");
        let both = |guard: &str, merchant: &str| {
            [
                (true, Some(guard.to_string())),
                (true, Some(merchant.to_string())),
            ]
        };
        let gone = [(false, None), (false, None)];
        for (cmd, want, what) in [
            (None, gone.clone(), "deleted"),
            (
                Some(GenCommand::Undo),
                both("Halt", "Wares"),
                "delete undone",
            ),
            (
                Some(says("guard", "Pass")),
                both("Pass", "Wares"),
                "guard changed",
            ),
            (Some(GenCommand::Redo), gone.clone(), "delete redone"),
            (
                Some(GenCommand::Undo),
                both("Pass", "Wares"),
                "delete undone again",
            ),
            (Some(GenCommand::Redo), gone.clone(), "redone again"),
            (
                Some(GenCommand::Undo),
                both("Pass", "Wares"),
                "undone a third time",
            ),
        ] {
            if let Some(cmd) = cmd {
                step(&mut app, &mut link, cmd);
                app.update();
            }
            let got = [
                frame_npc_says(&mut app, "guard"),
                frame_npc_says(&mut app, "merchant"),
            ];
            frame_chk!(v, got == want, "{what}: {got:?}, want {want:?}");
        }
        frame_done(v);
    }

    // The placing tools: each names what it places by its id.

    /// Every placing tool that names its entity itself.
    const PLACED_KINDS: [&str; 8] = [
        "terrain",
        "water",
        "path",
        "foliage",
        "sign",
        "teleporter",
        "force",
        "gravity",
    ];

    /// One more of `kind`, placed at `x`.
    fn place(kind: &str, x: f32) -> GenCommand {
        use serde_json::json;
        fn de<T: serde::de::DeserializeOwned>(v: serde_json::Value) -> T {
            serde_json::from_value(v).unwrap()
        }
        match kind {
            "terrain" => GenCommand::AddTerrain(de(json!({
                "size": [4.0, 4.0], "resolution": 4, "seed": 3, "position": [x, 0.0, 0.0],
            }))),
            "water" => GenCommand::AddWater(de(json!({
                "size": [4.0, 4.0], "position": [x, 0.0, 0.0],
            }))),
            "path" => GenCommand::AddPath(de(json!({
                "points": [[x, 0.0, 0.0], [x, 0.0, 4.0]],
            }))),
            "foliage" => GenCommand::AddFoliage(de(json!({
                "foliage_type": "rock", "area": {"center": [x, 0.0, 0.0], "radius": 3.0},
                "density": 0.5, "seed": 7,
            }))),
            "sign" => GenCommand::AddSign(de(json!({
                "position": [x, 1.0, 0.0], "text": "Welcome to the harbour",
            }))),
            "teleporter" => GenCommand::AddTeleporter(de(json!({
                "position": [x, 0.0, 0.0], "destination": [0.0, 0.0, 9.0],
            }))),
            "force" => GenCommand::AddForce(de(json!({"position": [x, 0.0, 0.0]}))),
            "gravity" => GenCommand::SetGravity(de(json!({"zone_position": [x, 0.0, 0.0]}))),
            other => panic!("no placing tool '{other}'"),
        }
    }

    /// The name an answer to a placing tool reports.
    fn answer_name(r: &GenResponse) -> Option<String> {
        match r {
            GenResponse::Spawned { name, .. }
            | GenResponse::MeshSpawned { name, .. }
            | GenResponse::FoliageSpawned { name, .. } => Some(name.clone()),
            _ => None,
        }
    }

    /// The live entity `name` resolves to, if any.
    fn live_named(app: &App, name: &str) -> Option<Entity> {
        app.world()
            .resource::<NameRegistry>()
            .get_entity(name)
            .filter(|e| app.world().get_entity(*e).is_ok())
    }

    /// Place two of every kind, and the name each answer reported.
    fn place_two_of_each(app: &mut App, link: &mut CommandLink) -> Vec<(&'static str, String)> {
        let mut names = Vec::new();
        for kind in PLACED_KINDS {
            for x in [10.0, 20.0] {
                let r = step(app, link, place(kind, x));
                let name = answer_name(&r).unwrap_or_else(|| panic!("{kind}: {r:?}"));
                names.push((kind, name));
            }
        }
        names
    }

    /// Two of each placed kind have names of their own, both reachable by
    /// name and both saved, and both come back by an undo and a redo.
    #[test]
    fn two_of_each_placed_kind_have_names_of_their_own() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("placed-names");
        let names = place_two_of_each(&mut app, &mut link);
        let distinct: std::collections::HashSet<&String> = names.iter().map(|(_, n)| n).collect();
        frame_chk!(v, distinct.len() == names.len(), "names repeat: {names:?}");
        let mut entities = std::collections::HashSet::new();
        for (kind, name) in &names {
            match live_named(&app, name) {
                Some(e) => {
                    entities.insert(e);
                    let wid = app.world().get::<GenEntity>(e).map(|g| g.world_id.0);
                    frame_chk!(
                        v,
                        wid.is_some_and(|id| name.ends_with(&format!("_{id}"))),
                        "{kind} '{name}' is not named by its id {wid:?}"
                    );
                }
                None => v.push(format!("{kind} '{name}' is not reachable by name")),
            }
        }
        frame_chk!(
            v,
            entities.len() == names.len(),
            "{} entities",
            entities.len()
        );
        let resp = link.send(
            &mut app,
            GenCommand::SaveWorld(SaveWorldCmd {
                name: "placed_names".into(),
                description: None,
                path: None,
            }),
        );
        match resp {
            GenResponse::WorldSaved { path, .. } => {
                let text = std::fs::read_to_string(Path::new(&path).join("world.ron")).unwrap();
                let saved: wt::WorldManifest = ron::from_str(&text).unwrap();
                for (kind, name) in &names {
                    let n = saved
                        .entities
                        .iter()
                        .filter(|e| e.name.as_str() == name)
                        .count();
                    frame_chk!(v, n == 1, "{kind} '{name}' saved {n} times");
                }
            }
            other => v.push(format!("save: {other:?}")),
        }
        let undoable: Vec<_> = names.iter().collect();
        for _ in &undoable {
            step(&mut app, &mut link, GenCommand::Undo);
        }
        for (kind, name) in &undoable {
            frame_chk!(
                v,
                live_named(&app, name).is_none(),
                "{kind} '{name}' left by its undo"
            );
        }
        frame_chk!(v, live_named(&app, "boat").is_some(), "the boat went too");
        for _ in &undoable {
            step(&mut app, &mut link, GenCommand::Redo);
        }
        for (kind, name) in &undoable {
            frame_chk!(
                v,
                live_named(&app, name).is_some(),
                "{kind} '{name}' not redone"
            );
        }
        frame_done(v);
    }

    /// A teleporter keeps the label it is given as its name while the name
    /// is free, and is refused, placing nothing, when it is taken.
    #[test]
    fn a_teleporter_keeps_a_free_label_and_refuses_a_taken_one() {
        let (mut app, mut link) = lone_boat("teleporter-label");
        let gate = |label: &str| {
            GenCommand::AddTeleporter(
                serde_json::from_value(serde_json::json!({
                    "label": label, "position": [4.0, 0.0, 0.0], "destination": [0.0, 0.0, 9.0],
                }))
                .unwrap(),
            )
        };
        let r = step(&mut app, &mut link, gate("gate"));
        assert_eq!(answer_name(&r).as_deref(), Some("gate"), "{r:?}");
        for taken in ["gate", "boat"] {
            match link.send(&mut app, gate(taken)) {
                GenResponse::Error { message } => {
                    assert!(message.contains(&format!("'{taken}'")), "{message}")
                }
                other => panic!("a second '{taken}': {other:?}"),
            }
            app.update();
            let world = app.world_mut();
            let held = world
                .query::<&Name>()
                .iter(world)
                .filter(|n| n.as_str() == taken)
                .count();
            assert_eq!(held, 1, "'{taken}' held by {held} entities");
        }
    }

    /// How many entities, live or not yet despawned, carry `name`.
    fn named_count(app: &mut App, name: &str) -> usize {
        let world = app.world_mut();
        world
            .query::<&Name>()
            .iter(world)
            .filter(|n| n.as_str() == name)
            .count()
    }

    /// A placed name is never one another entity holds: a name of the same
    /// form a caller gave first is passed over, not taken.
    #[test]
    fn a_placed_name_passes_over_a_name_already_taken() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("placed-name-taken");
        app.world_mut()
            .resource_mut::<NextEntityId>()
            .ensure_at_least(1000);
        step(
            &mut app,
            &mut link,
            frame_prim(serde_json::json!({
                "name": "Path_1001", "shape": "Cuboid", "position": [6.0, 0.0, 0.0],
            })),
        );
        let user = entity_named(&app, "Path_1001");
        let r = step(&mut app, &mut link, place("path", 10.0));
        let path = answer_name(&r).unwrap();
        frame_chk!(
            v,
            path != "Path_1001",
            "the path took the caller's name: {r:?}"
        );
        let held = named_count(&mut app, "Path_1001");
        frame_chk!(v, held == 1, "{held} entities named 'Path_1001'");
        frame_chk!(
            v,
            live_named(&app, "Path_1001") == Some(user),
            "'Path_1001' is no longer the caller's"
        );
        frame_chk!(
            v,
            live_named(&app, &path).is_some(),
            "'{path}' not reachable"
        );
        let resp = link.send(
            &mut app,
            GenCommand::SaveWorld(SaveWorldCmd {
                name: "placed_name_taken".into(),
                description: None,
                path: None,
            }),
        );
        match resp {
            GenResponse::WorldSaved { path: dir, .. } => {
                let text = std::fs::read_to_string(Path::new(&dir).join("world.ron")).unwrap();
                let saved: wt::WorldManifest = ron::from_str(&text).unwrap();
                for name in ["Path_1001", path.as_str()] {
                    let n = saved
                        .entities
                        .iter()
                        .filter(|e| e.name.as_str() == name)
                        .count();
                    frame_chk!(v, n == 1, "'{name}' saved {n} times");
                }
            }
            other => v.push(format!("save: {other:?}")),
        }
        step(&mut app, &mut link, GenCommand::Undo);
        frame_chk!(
            v,
            live_named(&app, "Path_1001") == Some(user),
            "the path's undo took the caller's entity off its name"
        );
        frame_done(v);
    }

    /// Two unnamed spawn points, two HUD elements of one type and two
    /// joints between the same pair have names of their own, and all six
    /// come back by an undo and a redo.
    #[test]
    fn unnamed_spawn_points_huds_and_joints_have_names_of_their_own() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("unnamed-kinds");
        step(
            &mut app,
            &mut link,
            frame_prim(serde_json::json!({
                "name": "dock", "shape": "Cuboid", "position": [6.0, 0.0, 0.0],
            })),
        );
        let mut names = Vec::new();
        for x in [1.0, 5.0] {
            let spawn: crate::character::SpawnPointParams =
                serde_json::from_value(serde_json::json!({"position": [x, 0.0, 0.0]})).unwrap();
            let hud: crate::ui::HudParams =
                serde_json::from_value(serde_json::json!({"element_type": "score"})).unwrap();
            let joint: crate::physics::JointParams =
                serde_json::from_value(serde_json::json!({"entity_a": "boat", "entity_b": "dock"}))
                    .unwrap();
            for cmd in [
                GenCommand::SetSpawnPoint(spawn),
                GenCommand::AddHud(hud),
                GenCommand::AddJoint(joint),
            ] {
                let r = step(&mut app, &mut link, cmd);
                names.push(answer_name(&r).unwrap_or_else(|| panic!("{r:?}")));
            }
        }
        for name in &names {
            let n = named_count(&mut app, name);
            frame_chk!(v, n == 1, "{n} entities named '{name}': {names:?}");
        }
        for _ in &names {
            step(&mut app, &mut link, GenCommand::Undo);
        }
        for _ in &names {
            step(&mut app, &mut link, GenCommand::Redo);
        }
        for name in &names {
            let n = named_count(&mut app, name);
            frame_chk!(
                v,
                n == 1 && live_named(&app, name).is_some(),
                "after the undo and redo, {n} entities named '{name}'"
            );
        }
        frame_done(v);
    }

    /// With two terrains, the height query samples the one under each
    /// point, and the latest where none is.
    #[test]
    fn the_terrain_height_query_samples_the_terrain_under_the_point() {
        let (mut app, mut link) = lone_boat("two-terrains");
        for (x, y) in [(0.0, 1.0), (100.0, 5.0)] {
            let terrain = GenCommand::AddTerrain(
                serde_json::from_value(serde_json::json!({
                    "size": [10.0, 10.0], "resolution": 2, "noise_type": "flat",
                    "position": [x, y, 0.0],
                }))
                .unwrap(),
            );
            step(&mut app, &mut link, terrain);
        }
        let r = link.send(
            &mut app,
            GenCommand::QueryTerrainHeight {
                points: vec![[0.0, 0.0], [100.0, 0.0], [-50.0, 0.0]],
            },
        );
        match r {
            GenResponse::TerrainHeights { heights, .. } => {
                let ys: Vec<f32> = heights.iter().map(|h| h[1]).collect();
                assert_eq!(ys, vec![1.0, 5.0, 5.0], "{heights:?}");
            }
            other => panic!("{other:?}"),
        }
    }

    /// The entities with a mesh: the boat and what a foliage patch
    /// scattered.
    fn meshes_drawn(app: &mut App) -> usize {
        let world = app.world_mut();
        world.query::<&Mesh3d>().iter(world).count()
    }

    /// An undo straight after `gen_add_foliage` removes the patch and its
    /// instances and leaves the edit before it alone; the redo brings the
    /// group back, empty, since its record holds no instances.
    #[test]
    fn foliage_is_undone_by_the_undo_after_it() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("foliage-undo");
        let r = step(&mut app, &mut link, place("foliage", 10.0));
        let (name, instances) = match &r {
            GenResponse::FoliageSpawned {
                name, instances, ..
            } => (name.clone(), *instances),
            other => panic!("{other:?}"),
        };
        frame_chk!(v, instances > 0, "no instances: {r:?}");
        frame_chk!(
            v,
            meshes_drawn(&mut app) == 1 + instances,
            "before the undo"
        );
        match link.send(&mut app, GenCommand::Undo) {
            GenResponse::Undone { description } => frame_chk!(
                v,
                description == format!("deleted '{name}'"),
                "the undo: {description}"
            ),
            other => v.push(format!("the undo: {other:?}")),
        }
        app.update();
        frame_chk!(
            v,
            live_named(&app, &name).is_none(),
            "'{name}' left by its undo"
        );
        frame_chk!(v, live_named(&app, "boat").is_some(), "the boat went");
        let left = meshes_drawn(&mut app);
        frame_chk!(
            v,
            left == 1,
            "{left} meshes after the undo, want the boat's"
        );
        match link.send(&mut app, GenCommand::Redo) {
            GenResponse::Redone { description } => frame_chk!(
                v,
                description == format!("re-spawned '{name}'"),
                "the redo: {description}"
            ),
            other => v.push(format!("the redo: {other:?}")),
        }
        app.update();
        frame_chk!(v, live_named(&app, &name).is_some(), "'{name}' not redone");
        let left = meshes_drawn(&mut app);
        frame_chk!(
            v,
            left == 1,
            "{left} meshes after the redo, want the boat's"
        );
        frame_done(v);
    }

    /// The warnings `gen_save_world` answers with for the scene as it is.
    fn save_warnings(app: &mut App, link: &mut CommandLink, name: &str) -> Vec<String> {
        let resp = link.send(
            app,
            GenCommand::SaveWorld(SaveWorldCmd {
                name: name.into(),
                description: None,
                path: None,
            }),
        );
        match resp {
            GenResponse::WorldSaved { warnings, .. } => warnings,
            other => panic!("save: {other:?}"),
        }
    }

    /// An entity parented under a terrain, which is drawn by a mesh file
    /// Gen wrote, is no node of an imported scene: it is saved as its own
    /// record, and warned about for what it loads without.
    #[test]
    fn a_child_of_a_generated_mesh_keeps_its_save_warning() {
        let (mut app, mut link) = lone_boat("generated-child");
        let terrain = answer_name(&step(&mut app, &mut link, place("terrain", 0.0))).unwrap();
        let portal = answer_name(&step(&mut app, &mut link, place("teleporter", 9.0))).unwrap();
        let modify: ModifyEntityCmd = serde_json::from_value(serde_json::json!({
            "name": portal, "parent": terrain,
        }))
        .unwrap();
        step(&mut app, &mut link, GenCommand::ModifyEntity(modify));
        app.update();
        let warnings = save_warnings(&mut app, &mut link, "generated_child");
        assert!(
            warnings.iter().any(|w| w.contains(&portal)),
            "no warning for {portal}: {warnings:?}"
        );
        let world = app
            .world()
            .resource::<GenWorkspace>()
            .path
            .join("skills")
            .join("generated_child");
        let text = std::fs::read_to_string(world.join("world.ron")).unwrap();
        let manifest: wt::WorldManifest = ron::from_str(&text).unwrap();
        assert!(
            manifest.entities.iter().any(|e| e.name.as_str() == portal),
            "{portal} is not saved as its own record"
        );
    }

    /// A world with one of each placed kind warns once for each that it
    /// saves without what draws it, naming it. Water is a plane with its
    /// waves as behaviors, and a terrain, a path, a foliage patch and a raw
    /// mesh are mesh files, all of which the save keeps.
    #[test]
    fn a_save_warns_once_for_each_entity_that_will_load_empty() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("save-warns");
        let mut names = Vec::new();
        let mut kept = Vec::new();
        for kind in PLACED_KINDS {
            let r = step(&mut app, &mut link, place(kind, 10.0));
            let name = answer_name(&r).unwrap_or_else(|| panic!("{kind}: {r:?}"));
            if ["water", "terrain", "path", "foliage"].contains(&kind) {
                kept.push(name);
            } else {
                names.push(name);
            }
        }
        let hull: RawMeshCmd = serde_json::from_value(serde_json::json!({
            "name": "hull",
            "vertices": [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            "indices": [0, 1, 2],
        }))
        .unwrap();
        step(&mut app, &mut link, GenCommand::SpawnMesh(hull));
        kept.push("hull".into());
        let warnings = save_warnings(&mut app, &mut link, "save_warns");
        for name in &names {
            let n = warnings
                .iter()
                .filter(|w| w.contains(&format!("'{name}'")))
                .count();
            frame_chk!(v, n == 1, "'{name}' warned {n} times: {warnings:?}");
        }
        frame_chk!(
            v,
            warnings.len() == names.len(),
            "{} warnings for {} entities: {warnings:?}",
            warnings.len(),
            names.len()
        );
        for name in kept.iter().chain([&"boat".to_string()]) {
            frame_chk!(
                v,
                !warnings.iter().any(|w| w.contains(&format!("'{name}'"))),
                "'{name}' warned: {warnings:?}"
            );
        }
        frame_done(v);
    }

    /// A world of primitives saves with no warning.
    #[test]
    fn a_save_of_primitives_warns_nothing() {
        let (mut app, mut link) = lone_boat("save-primitives");
        let spawn = serde_json::json!({
            "name": "buoy", "shape": "Sphere", "position": [5.0, 0.0, 0.0],
        });
        step(
            &mut app,
            &mut link,
            GenCommand::SpawnPrimitive(serde_json::from_value(spawn).unwrap()),
        );
        let warnings = save_warnings(&mut app, &mut link, "save_primitives");
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    /// The blockout's flat terrain, volumes and hero slots save as shapes,
    /// and its paths and populated trees as mesh files: the save warns
    /// about none of them.
    #[test]
    fn a_save_of_a_blockout_warns_nothing() {
        let (mut app, mut link) = lone_boat("save-warns-blockout");
        let spec: crate::worldgen::BlockoutSpec = serde_json::from_value(serde_json::json!({
            "terrain": {"terrain_type": "flat"},
            "regions": [
                {"id": "a", "bounds": {"center": [10.0, 0.0], "size": [8.0, 8.0]},
                 "hero_slots": [{"position": [10.0, 0.0, 0.0], "role": "landmark"}]},
                {"id": "b", "bounds": {"center": [-10.0, 0.0], "size": [8.0, 8.0]}},
            ],
            "paths": [{"from": "a", "to": "b"}],
        }))
        .unwrap();
        step(
            &mut app,
            &mut link,
            GenCommand::ApplyBlockout {
                spec,
                show_debug_volumes: true,
                generate_terrain: true,
                generate_paths: true,
            },
        );
        app.update();
        step(
            &mut app,
            &mut link,
            GenCommand::PopulateRegion {
                region_id: "a".into(),
                style_hint: None,
                replace_existing: false,
            },
        );
        let resp = link.send(
            &mut app,
            GenCommand::SaveWorld(SaveWorldCmd {
                name: "save_warns_blockout".into(),
                description: None,
                path: None,
            }),
        );
        let GenResponse::WorldSaved { path, warnings, .. } = resp else {
            panic!("save: {resp:?}");
        };
        let text = std::fs::read_to_string(Path::new(&path).join("world.ron")).unwrap();
        let saved: wt::WorldManifest = ron::from_str(&text).unwrap();
        // The flat terrain and the boxes are the format's shapes; the paths
        // and trees are mesh files. None is warned about.
        let mut files = 0;
        for we in &saved.entities {
            let name = we.name.as_str();
            if ["blockout_terrain", "blockout_region", "blockout_hero"]
                .iter()
                .any(|p| name.starts_with(p))
            {
                assert!(we.shape.is_some(), "'{name}' saved without its shape");
            } else if ["blockout_path", "blockout_foliage"]
                .iter()
                .any(|p| name.starts_with(p))
            {
                assert!(we.mesh_asset.is_some(), "'{name}' saved without its file");
                files += 1;
            } else {
                continue;
            }
            assert!(
                !warnings.iter().any(|w| w.contains(&format!("'{name}'"))),
                "'{name}' warned: {warnings:?}"
            );
        }
        assert!(files >= 2, "the blockout drew too little: {saved:?}");
    }

    /// A spawn point and an imported glTF are left out of the save, and the
    /// save says so for each; an NPC is saved, as the format's `ext-npc`
    /// extension, and not warned about; the defaults the scene starts with
    /// are not warned about.
    #[test]
    fn a_save_warns_for_each_placed_entity_it_leaves_out() {
        let (mut app, mut link) = lone_boat("save-warns-skipped");
        step(&mut app, &mut link, frame_npc_cmd());
        let spawn: crate::character::SpawnPointParams = serde_json::from_value(
            serde_json::json!({"name": "start", "position": [3.0, 0.0, 0.0]}),
        )
        .unwrap();
        step(&mut app, &mut link, GenCommand::SetSpawnPoint(spawn));
        // What a finished `gen_load_gltf` leaves: the scene, by its source,
        // registered under its name without an id.
        let world = app.world_mut();
        let ship = world
            .spawn((
                Name::new("ship"),
                Transform::default(),
                GltfSource::new("ship.glb"),
            ))
            .id();
        world
            .resource_mut::<NameRegistry>()
            .insert("ship".into(), ship);
        let warnings = save_warnings(&mut app, &mut link, "save_warns_skipped");
        assert!(
            !warnings.iter().any(|w| w.contains("'guard'")),
            "{warnings:?}"
        );
        let saved = saved_manifest(&app, "save_warns_skipped");
        assert!(saved_named(&saved, "guard").extra.contains_key("ext-npc"));
        for name in ["start", "ship"] {
            let n = warnings
                .iter()
                .filter(|w| w.contains(&format!("'{name}'")) && w.contains("saved world"))
                .count();
            assert_eq!(n, 1, "'{name}' warned {n} times: {warnings:?}");
        }
        assert_eq!(warnings.len(), 2, "{warnings:?}");
    }

    /// A node of a glTF scene that is saved by its source comes back with
    /// that scene, so the save does not warn about it.
    #[test]
    fn a_save_does_not_warn_for_the_nodes_of_a_saved_gltf() {
        let (mut app, mut link) = lone_boat("save-gltf-nodes");
        let world = app.world_mut();
        let mesh = world.resource_mut::<Assets<Mesh>>().add(Cuboid::default());
        let root_id = world.resource_mut::<NextEntityId>().alloc();
        let node_id = world.resource_mut::<NextEntityId>().alloc();
        let root = world
            .spawn((
                Name::new("harbour"),
                Transform::default(),
                GltfSource::new("harbour.glb"),
                GenEntity {
                    entity_type: GenEntityType::Mesh,
                    world_id: root_id,
                },
            ))
            .id();
        let node = world
            .spawn((
                Name::new("crane"),
                Transform::default(),
                Mesh3d(mesh),
                GenEntity {
                    entity_type: GenEntityType::Mesh,
                    world_id: node_id,
                },
                ChildOf(root),
            ))
            .id();
        let mut registry = world.resource_mut::<NameRegistry>();
        registry.insert_with_id("harbour".into(), root, root_id);
        registry.insert_with_id("crane".into(), node, node_id);
        let warnings = save_warnings(&mut app, &mut link, "save_gltf_nodes");
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    // Placed geometry is local to the transform that places it.

    /// The positions of the mesh drawn on `e`.
    fn mesh_positions(app: &App, e: Entity) -> Vec<Vec3> {
        let world = app.world();
        // A mesh file's entity draws through its child `mesh`.
        let e = if world.get::<Mesh3d>(e).is_some() {
            e
        } else {
            drawn_under(app, e)[0]
        };
        let handle = &world.get::<Mesh3d>(e).expect("a mesh").0;
        let mesh = world
            .resource::<Assets<Mesh>>()
            .get(handle)
            .expect("its asset");
        mesh.attribute(Mesh::ATTRIBUTE_POSITION)
            .and_then(|a| a.as_float3())
            .expect("positions")
            .iter()
            .map(|p| Vec3::from_array(*p))
            .collect()
    }

    /// A terrain placed away from the origin keeps its offset in its
    /// transform alone: its vertices are centred on the origin in X and Z.
    #[test]
    fn a_terrain_is_placed_once_at_its_position() {
        let (mut app, mut link) = lone_boat("terrain-local");
        let terrain = GenCommand::AddTerrain(
            serde_json::from_value(serde_json::json!({
                "size": [8.0, 6.0], "resolution": 4, "seed": 3,
                "position": [10.0, 2.0, -5.0],
            }))
            .unwrap(),
        );
        let name = answer_name(&step(&mut app, &mut link, terrain)).unwrap();
        let e = live_named(&app, &name).unwrap();
        let at = app.world().get::<Transform>(e).unwrap().translation;
        assert_eq!(at, Vec3::new(10.0, 2.0, -5.0));
        let ps = mesh_positions(&app, e);
        let (lo, hi) = ps.iter().fold((Vec3::MAX, Vec3::MIN), |(lo, hi), p| {
            (lo.min(*p), hi.max(*p))
        });
        assert_eq!(
            (lo.x, hi.x, lo.z, hi.z),
            (-4.0, 4.0, -3.0, 3.0),
            "{lo} {hi}"
        );
        assert!(lo.y >= 0.0 && hi.y <= 20.0, "heights {lo} {hi}");
    }

    /// Each instance of a foliage patch sits at its point less the
    /// patch's centre, where the patch itself is placed.
    #[test]
    fn foliage_instances_are_placed_once_at_their_points() {
        let (mut app, mut link) = lone_boat("foliage-local");
        let params: crate::terrain::FoliageParams = serde_json::from_value(serde_json::json!({
            "foliage_type": "rock", "area": {"center": [10.0, 1.0, 0.0], "radius": 12.0},
            "density": 0.5, "seed": 7,
        }))
        .unwrap();
        let r = step(&mut app, &mut link, GenCommand::AddFoliage(params.clone()));
        let name = answer_name(&r).unwrap();
        let e = live_named(&app, &name).unwrap();
        let center = app.world().get::<Transform>(e).unwrap().translation;
        assert_eq!(center, Vec3::new(10.0, 1.0, 0.0));
        let want: Vec<Vec3> = crate::terrain::generate_foliage_points(&params)
            .into_iter()
            .map(|p| p - center)
            .collect();
        // The instances are the nodes under the patch's mesh file node.
        let mut got: Vec<Vec3> = drawn_under(&app, e)
            .into_iter()
            .map(|i| app.world().get::<Transform>(i).unwrap().translation)
            .collect();
        got.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.z.total_cmp(&b.z)));
        let mut want = want;
        want.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.z.total_cmp(&b.z)));
        assert!(want.len() > 1, "{want:?}");
        assert_eq!(got, want);
    }

    /// An unseeded terrain records the seed its mesh was drawn with.
    #[test]
    fn an_unseeded_terrain_records_the_seed_it_was_drawn_with() {
        let (mut app, mut link) = lone_boat("terrain-seed");
        let params: crate::terrain::TerrainParams = serde_json::from_value(serde_json::json!({
            "size": [8.0, 8.0], "resolution": 4,
        }))
        .unwrap();
        let name = answer_name(&step(
            &mut app,
            &mut link,
            GenCommand::AddTerrain(params.clone()),
        ))
        .unwrap();
        let e = live_named(&app, &name).unwrap();
        let seed = app.world().get::<crate::terrain::Terrain>(e).unwrap().seed;
        let again = crate::terrain::generate_terrain_mesh(&crate::terrain::TerrainParams {
            seed: Some(seed),
            ..params
        });
        let want: Vec<[f32; 3]> = again
            .attribute(Mesh::ATTRIBUTE_POSITION)
            .and_then(|a| a.as_float3())
            .unwrap()
            .to_vec();
        let got: Vec<[f32; 3]> = mesh_positions(&app, e)
            .iter()
            .map(|p| p.to_array())
            .collect();
        assert_eq!(got, want);
    }

    // Shapes the format has are records of those shapes.

    /// The record the entity named `name` carries.
    fn record_named(app: &App, name: &str) -> wt::WorldEntity {
        let e = live_named(app, name).unwrap_or_else(|| panic!("no '{name}'"));
        app.world()
            .get::<super::super::extras::Authored>(e)
            .unwrap_or_else(|| panic!("'{name}' has no record"))
            .entity
            .clone()
    }

    /// Save the scene as `world`, clear it and load it back.
    fn save_clear_load(app: &mut App, link: &mut CommandLink, world: &str) -> PathBuf {
        let resp = link.send(
            app,
            GenCommand::SaveWorld(SaveWorldCmd {
                name: world.into(),
                description: None,
                path: None,
            }),
        );
        let GenResponse::WorldSaved { path, .. } = resp else {
            panic!("save: {resp:?}");
        };
        link.send(
            app,
            GenCommand::ClearScene {
                keep_camera: true,
                keep_lights: true,
            },
        );
        let resp = link.send(
            app,
            GenCommand::LoadWorld {
                path: path.clone(),
                clear: true,
            },
        );
        assert!(
            matches!(resp, GenResponse::WorldLoaded { .. }),
            "load: {resp:?}"
        );
        app.update();
        PathBuf::from(path)
    }

    /// `gen_add_water` at (4, 9, 4) with its surface at height 2.
    fn water_cmd() -> GenCommand {
        GenCommand::AddWater(
            serde_json::from_value(serde_json::json!({
                "size": [6.0, 8.0], "height": 2.0, "position": [4.0, 9.0, 4.0],
                "wave_speed": 1.5, "wave_height": 0.5, "color": "#2389da", "opacity": 0.7,
            }))
            .unwrap(),
        )
    }

    /// The record of water at (4, 2, 4): a plane, a blend material and the
    /// two bobs its waves are.
    fn assert_water_record(we: &wt::WorldEntity, at: [f32; 3]) {
        assert_eq!(we.transform.position, at);
        assert_eq!(we.shape, Some(wt::Shape::Plane { x: 6.0, z: 8.0 }));
        assert!(we.mesh_asset.is_none());
        let mat = we.material.as_ref().expect("a material");
        assert_eq!(mat.alpha_mode, Some(wt::AlphaModeDef::Blend));
        assert!((mat.color[3] - 0.7).abs() < 1e-6, "{mat:?}");
        assert!((mat.roughness - 0.1).abs() < 1e-6, "{mat:?}");
        let tau = std::f32::consts::TAU;
        let want = [(0.6 * 0.5, 0.5 * 1.5 / tau), (0.4 * 0.5, 0.8 * 1.5 / tau)];
        assert_eq!(we.behaviors.len(), 2, "{:?}", we.behaviors);
        for (b, (amp, freq)) in we.behaviors.iter().zip(want) {
            match b {
                wt::BehaviorDef::Bob {
                    axis,
                    amplitude,
                    frequency,
                    phase,
                } => {
                    assert_eq!(*axis, [0.0, 1.0, 0.0]);
                    assert!((amplitude - amp).abs() < 1e-6, "{b:?}");
                    assert!((frequency - freq).abs() < 1e-6, "{b:?}");
                    assert_eq!(*phase, 0.0);
                }
                other => panic!("not a bob: {other:?}"),
            }
        }
    }

    /// Water is a plane at its height whose waves are two bobs, and it
    /// stays so through undo, redo, delete and a save and load.
    #[test]
    fn water_is_a_plane_with_bobbing_waves() {
        let (mut app, mut link) = lone_boat("water-plane");
        let name = answer_name(&step(&mut app, &mut link, water_cmd())).unwrap();
        app.update();
        let at = [4.0, 2.0, 4.0];
        assert_water_record(&record_named(&app, &name), at);
        let e = live_named(&app, &name).unwrap();
        assert!(app.world().get::<ParametricShape>(e).is_some());

        step(&mut app, &mut link, GenCommand::Undo);
        app.update();
        assert!(live_named(&app, &name).is_none());
        step(&mut app, &mut link, GenCommand::Redo);
        app.update();
        assert_water_record(&record_named(&app, &name), at);

        step(
            &mut app,
            &mut link,
            GenCommand::DeleteEntity { name: name.clone() },
        );
        app.update();
        step(&mut app, &mut link, GenCommand::Undo);
        app.update();
        assert_water_record(&record_named(&app, &name), at);
        let e = live_named(&app, &name).unwrap();
        assert!(app.world().get::<ParametricShape>(e).is_some());

        // A wave's crest in the scene is not what is saved.
        app.world_mut()
            .get_mut::<Transform>(e)
            .unwrap()
            .translation
            .y = 2.5;
        save_clear_load(&mut app, &mut link, "water_plane");
        assert_water_record(&record_named(&app, &name), at);
        let e = live_named(&app, &name).unwrap();
        assert!(app.world().get::<ParametricShape>(e).is_some());
    }

    /// Moving water moves it, and what its waves bob about.
    #[test]
    fn moved_water_stays_moved() {
        let (mut app, mut link) = lone_boat("water-move");
        let name = answer_name(&step(&mut app, &mut link, water_cmd())).unwrap();
        app.update();
        let modify: ModifyEntityCmd = serde_json::from_value(serde_json::json!({
            "name": name, "position": [1.0, 5.0, 1.0],
        }))
        .unwrap();
        step(&mut app, &mut link, GenCommand::ModifyEntity(modify));
        app.update();
        assert_water_record(&record_named(&app, &name), [1.0, 5.0, 1.0]);
        let e = live_named(&app, &name).unwrap();
        let bases: Vec<Vec3> = app
            .world()
            .get::<behaviors::EntityBehaviors>(e)
            .unwrap()
            .behaviors
            .iter()
            .map(|b| b.base_position)
            .collect();
        assert_eq!(bases, vec![Vec3::new(1.0, 5.0, 1.0); 2]);
    }

    /// Still water has no waves to bob.
    #[test]
    fn still_water_has_no_bobs() {
        let (mut app, mut link) = lone_boat("water-still");
        let cmd = GenCommand::AddWater(
            serde_json::from_value(serde_json::json!({"wave_height": 0.0})).unwrap(),
        );
        let name = answer_name(&step(&mut app, &mut link, cmd)).unwrap();
        app.update();
        assert!(record_named(&app, &name).behaviors.is_empty());
    }

    /// A flat terrain is a plane at its position, and still a terrain.
    #[test]
    fn a_flat_terrain_is_a_plane() {
        let (mut app, mut link) = lone_boat("terrain-flat");
        let cmd = GenCommand::AddTerrain(
            serde_json::from_value(serde_json::json!({
                "size": [10.0, 12.0], "noise_type": "flat", "position": [3.0, 1.0, 0.0],
            }))
            .unwrap(),
        );
        let name = answer_name(&step(&mut app, &mut link, cmd)).unwrap();
        app.update();
        let we = record_named(&app, &name);
        assert_eq!(we.shape, Some(wt::Shape::Plane { x: 10.0, z: 12.0 }));
        assert_eq!(we.transform.position, [3.0, 1.0, 0.0]);
        assert!(we.material.is_some());
        let e = live_named(&app, &name).unwrap();
        assert!(app.world().get::<crate::terrain::Terrain>(e).is_some());
        step(&mut app, &mut link, GenCommand::Undo);
        step(&mut app, &mut link, GenCommand::Redo);
        app.update();
        assert_eq!(
            record_named(&app, &name).shape,
            Some(wt::Shape::Plane { x: 10.0, z: 12.0 })
        );
    }

    /// The blockout's region volumes and hero slots are markers a player
    /// walks through: no collider, where a box placed by
    /// `gen_spawn_primitive` gets one.
    #[cfg(feature = "physics")]
    #[test]
    fn blockout_volumes_have_no_collider() {
        let (mut app, mut link) = lone_boat("blockout-no-collider");
        app.add_systems(
            Update,
            crate::physics::auto_collider_system.after(process_gen_commands),
        );
        let spec: crate::worldgen::BlockoutSpec = serde_json::from_value(serde_json::json!({
            "terrain": {"terrain_type": "flat"},
            "regions": [
                {"id": "a", "bounds": {"center": [10.0, 0.0], "size": [8.0, 6.0]},
                 "hero_slots": [{"position": [10.0, 0.0, 0.0], "size": [2.0, 3.0, 4.0],
                                 "role": "landmark"}]},
            ],
        }))
        .unwrap();
        step(
            &mut app,
            &mut link,
            GenCommand::ApplyBlockout {
                spec,
                show_debug_volumes: true,
                generate_terrain: false,
                generate_paths: false,
            },
        );
        step(
            &mut app,
            &mut link,
            GenCommand::SpawnPrimitive(spawn_cmd("crate", None)),
        );
        app.update();
        let names: Vec<String> = app
            .world()
            .resource::<NameRegistry>()
            .all_names()
            .map(|(n, _)| n.to_string())
            .filter(|n| n.starts_with("blockout_region_a") || n.starts_with("blockout_hero_a"))
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");
        for name in &names {
            let e = live_named(&app, name).unwrap();
            assert!(
                app.world().get::<avian3d::prelude::Collider>(e).is_none(),
                "{name} is solid"
            );
        }
        let e = live_named(&app, "crate").unwrap();
        assert!(app.world().get::<avian3d::prelude::Collider>(e).is_some());
    }

    /// The blockout's region volumes and hero slots are boxes, and keep
    /// their shape through an edit and its undo.
    #[test]
    fn blockout_volumes_are_boxes() {
        let (mut app, mut link) = lone_boat("blockout-boxes");
        let spec: crate::worldgen::BlockoutSpec = serde_json::from_value(serde_json::json!({
            "terrain": {"terrain_type": "flat"},
            "regions": [
                {"id": "a", "bounds": {"center": [10.0, 0.0], "size": [8.0, 6.0]},
                 "hero_slots": [{"position": [10.0, 0.0, 0.0], "size": [2.0, 3.0, 4.0],
                                 "role": "landmark"}]},
            ],
        }))
        .unwrap();
        step(
            &mut app,
            &mut link,
            GenCommand::ApplyBlockout {
                spec,
                show_debug_volumes: true,
                generate_terrain: false,
                generate_paths: false,
            },
        );
        app.update();
        let named = |app: &App, prefix: &str| {
            app.world()
                .resource::<NameRegistry>()
                .all_names()
                .map(|(n, _)| n.to_string())
                .find(|n| n.starts_with(prefix))
                .unwrap_or_else(|| panic!("no {prefix}*"))
        };
        let region = named(&app, "blockout_region_a");
        let hero = named(&app, "blockout_hero_a");
        let we = record_named(&app, &region);
        assert_eq!(
            we.shape,
            Some(wt::Shape::Cuboid {
                x: 8.0,
                y: 10.0,
                z: 6.0
            })
        );
        assert_eq!(we.transform.position, [10.0, 5.0, 0.0]);
        let mat = we.material.unwrap();
        assert_eq!(mat.alpha_mode, Some(wt::AlphaModeDef::Blend));
        assert_eq!(mat.unlit, Some(true));
        assert_eq!(
            record_named(&app, &hero).shape,
            Some(wt::Shape::Cuboid {
                x: 2.0,
                y: 3.0,
                z: 4.0
            })
        );
        let e = live_named(&app, &region).unwrap();
        assert!(
            app.world()
                .get::<crate::worldgen::BlockoutVolume>(e)
                .is_some()
        );
        let modify: ModifyEntityCmd = serde_json::from_value(serde_json::json!({
            "name": region, "position": [0.0, 5.0, 0.0],
        }))
        .unwrap();
        step(&mut app, &mut link, GenCommand::ModifyEntity(modify));
        step(&mut app, &mut link, GenCommand::Undo);
        app.update();
        let we = record_named(&app, &region);
        assert_eq!(we.transform.position, [10.0, 5.0, 0.0]);
        assert!(matches!(we.shape, Some(wt::Shape::Cuboid { .. })));
    }

    // A hash-named mesh file resolves through the workspace's store.

    /// A file in the workspace's store, named by its digest: its name and
    /// path.
    fn stored_file(app: &App, bytes: &[u8]) -> (String, PathBuf) {
        let workspace = app.world().resource::<GenWorkspace>().path.clone();
        let store = workspace.join("cache").join("assets");
        std::fs::create_dir_all(&store).unwrap();
        let digest = super::super::mesh_file::sha256_hex(bytes);
        let name = super::super::mesh_file::stored_name(&digest);
        std::fs::write(store.join(&name), bytes).unwrap();
        (
            name,
            store.join(super::super::mesh_file::stored_name(&digest)),
        )
    }

    /// A world folder holding one entity, `ground`, drawn by the mesh file
    /// `name`, recoloured; the file itself is not in the folder.
    fn world_naming(case: &str, name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gen-store-{case}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut ground = wt::WorldEntity::new(50, "ground");
        ground.transform.position = [1.0, 0.0, 2.0];
        ground.mesh_asset = Some(wt::MeshAssetRef {
            path: name.to_string(),
            node: None,
            sha256: super::super::mesh_file::digest_of(name).map(str::to_string),
            node_overrides: vec![wt::NodeOverride {
                node: "mesh".into(),
                visible: None,
                color: Some([1.0, 0.0, 0.0, 1.0]),
            }],
        });
        let mut manifest = wt::WorldManifest::new(case);
        manifest.entities = vec![ground];
        manifest.next_entity_id = 51;
        let text =
            ron::ser::to_string_pretty(&manifest, ron::ser::PrettyConfig::default()).unwrap();
        std::fs::write(dir.join("world.ron"), text).unwrap();
        dir
    }

    /// The files the queued glTF loads read, by the entity each fills.
    fn queued_loads(app: &App) -> Vec<(Option<Entity>, String)> {
        app.world()
            .resource::<PendingGltfLoads>()
            .queue
            .iter()
            .map(|l| {
                let path = l
                    .handle
                    .path()
                    .map(|p| p.path().to_string_lossy().into_owned())
                    .unwrap_or_default();
                (l.target, path)
            })
            .collect()
    }

    /// Whether a queued load fills `target` from the file at `file`.
    fn loads_from(app: &App, target: Entity, file: &Path) -> bool {
        let want = file.to_string_lossy().trim_start_matches('/').to_string();
        queued_loads(app)
            .iter()
            .any(|(t, p)| *t == Some(target) && p.trim_start_matches('/') == want)
    }

    /// A world that names a stored file draws it from the store; so do an
    /// undo of its deletion and a move's undo, which pass no world folder;
    /// and its record keeps the file's digest and recolour throughout.
    #[test]
    fn a_hash_named_mesh_resolves_through_the_store() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("store-resolve");
        let (name, file) = stored_file(&app, b"a stored mesh file");
        let world = world_naming("resolve", &name);
        let resp = link.send(
            &mut app,
            GenCommand::LoadWorld {
                path: world.to_string_lossy().into_owned(),
                clear: true,
            },
        );
        assert!(matches!(resp, GenResponse::WorldLoaded { .. }), "{resp:?}");
        let e = live_named(&app, "ground").unwrap();
        frame_chk!(
            v,
            loads_from(&app, e, &file),
            "the load: {:?}",
            queued_loads(&app)
        );
        let gltf = app.world().get::<GltfSource>(e);
        frame_chk!(
            v,
            gltf.is_some_and(|g| g.path == name && g.sha256.is_some()),
            "no source at spawn: {gltf:?}"
        );
        frame_chk!(
            v,
            app.world().get::<Visibility>(e).is_some(),
            "no visibility at spawn"
        );

        step(
            &mut app,
            &mut link,
            GenCommand::DeleteEntity {
                name: "ground".into(),
            },
        );
        step(&mut app, &mut link, GenCommand::Undo);
        app.update();
        let e = live_named(&app, "ground").unwrap();
        frame_chk!(
            v,
            loads_from(&app, e, &file),
            "the undo's load: {:?}",
            queued_loads(&app)
        );

        // A move before the file has loaded keeps the mesh in the record.
        let modify: ModifyEntityCmd = serde_json::from_value(serde_json::json!({
            "name": "ground", "position": [4.0, 0.0, 4.0],
        }))
        .unwrap();
        step(&mut app, &mut link, GenCommand::ModifyEntity(modify));
        app.update();
        let mesh = record_named(&app, "ground").mesh_asset;
        frame_chk!(
            v,
            mesh.as_ref().is_some_and(|m| m.path == name
                && m.sha256.as_deref() == super::super::mesh_file::digest_of(&name)
                && m.node_overrides.len() == 1),
            "after the move: {mesh:?}"
        );
        step(&mut app, &mut link, GenCommand::Undo);
        app.update();
        let e = live_named(&app, "ground").unwrap();
        let mesh = record_named(&app, "ground").mesh_asset;
        frame_chk!(
            v,
            mesh.is_some_and(|m| m.path == name && m.node_overrides.len() == 1),
            "after the move's undo"
        );
        frame_chk!(
            v,
            loads_from(&app, e, &file),
            "the move's undo: {:?}",
            queued_loads(&app)
        );
        frame_done(v);
    }

    /// A readable name is not looked for in the store.
    #[test]
    fn a_readable_mesh_name_is_not_looked_for_in_the_store() {
        let (mut app, mut link) = lone_boat("store-readable");
        let workspace = app.world().resource::<GenWorkspace>().path.clone();
        let store = workspace.join("cache").join("assets");
        std::fs::create_dir_all(&store).unwrap();
        std::fs::write(store.join("rock.glb"), b"rock").unwrap();
        let world = world_naming("readable", "rock.glb");
        link.send(
            &mut app,
            GenCommand::LoadWorld {
                path: world.to_string_lossy().into_owned(),
                clear: true,
            },
        );
        assert!(queued_loads(&app).is_empty(), "{:?}", queued_loads(&app));
    }

    /// A store copy whose bytes are not what its name promises loses to a
    /// good copy in a world's `assets/`, and a world copy that is wrong
    /// loses to a good store copy.
    #[test]
    fn a_wrong_copy_loses_to_a_right_one() {
        let (mut app, mut link) = lone_boat("store-corrupt");
        let good = b"the mesh file's own bytes";
        let (name, file) = stored_file(&app, good);
        std::fs::write(&file, b"truncated").unwrap();
        let world = world_naming("corrupt", &name);
        std::fs::create_dir_all(world.join("assets")).unwrap();
        let world_copy = world.join("assets").join(&name);
        std::fs::write(&world_copy, good).unwrap();
        link.send(
            &mut app,
            GenCommand::LoadWorld {
                path: world.to_string_lossy().into_owned(),
                clear: true,
            },
        );
        // An undo of a deletion passes no world folder: the store is first.
        step(
            &mut app,
            &mut link,
            GenCommand::DeleteEntity {
                name: "ground".into(),
            },
        );
        step(&mut app, &mut link, GenCommand::Undo);
        let e = live_named(&app, "ground").unwrap();
        assert!(
            loads_from(&app, e, &world_copy),
            "the bad store copy was chosen: {:?}",
            queued_loads(&app)
        );
        // The other way round: a good store copy beats a bad world copy.
        std::fs::write(&file, good).unwrap();
        std::fs::write(&world_copy, b"truncated").unwrap();
        let pending = app.world().resource::<PendingGltfLoads>();
        assert_eq!(pending.resolve(Some(&world), &name), file);
    }

    /// The web projection snapshots without records: the source alone
    /// gives the mesh's digest and recolour.
    #[test]
    fn a_snapshot_without_a_record_keeps_the_mesh_digest_and_recolour() {
        use bevy::ecs::system::RunSystemOnce;
        let (mut app, _link) = lone_boat("store-snapshot");
        let digest = super::super::mesh_file::sha256_hex(b"x");
        let overrides = vec![wt::NodeOverride {
            node: "mesh".into(),
            visible: Some(false),
            color: None,
        }];
        let world = app.world_mut();
        let id = world.resource_mut::<NextEntityId>().alloc();
        let e = world
            .spawn((
                Name::new("hill"),
                Transform::default(),
                GltfSource {
                    path: super::super::mesh_file::stored_name(&digest),
                    sha256: Some(digest.clone()),
                    node_overrides: overrides.clone(),
                },
                GenEntity {
                    entity_type: GenEntityType::Mesh,
                    world_id: id,
                },
            ))
            .id();
        world
            .resource_mut::<NameRegistry>()
            .insert_with_id("hill".into(), e, id);
        type Scene<'w, 's> = (
            Query<'w, 's, &'static Transform>,
            Query<'w, 's, &'static ParametricShape>,
            Query<'w, 's, &'static MeshMaterial3d<StandardMaterial>>,
            Res<'w, Assets<StandardMaterial>>,
            Query<'w, 's, &'static Visibility>,
            Query<'w, 's, &'static DirectionalLight>,
            Query<'w, 's, &'static PointLight>,
            Query<'w, 's, &'static SpotLight>,
            Query<'w, 's, &'static behaviors::EntityBehaviors>,
            Query<'w, 's, &'static audio::AudioEmitter>,
            Query<'w, 's, &'static ChildOf>,
            Query<'w, 's, &'static GltfSource>,
            Res<'w, NameRegistry>,
        );
        let we = app
            .world_mut()
            .run_system_once(move |scene: Scene| {
                let (tr, ps, mh, mats, vis, dl, pl, sl, bq, ae, pq, gs, reg) = &scene;
                let sq = SnapshotQueries {
                    transforms: tr,
                    parametric_shapes: ps,
                    material_handles: mh,
                    materials: mats,
                    visibility_query: vis,
                    directional_lights: dl,
                    point_lights: pl,
                    spot_lights: sl,
                    behaviors_query: bq.as_readonly(),
                    audio_emitters: ae,
                    parent_query: pq,
                    gltf_sources: gs,
                    material_textures: None,
                    authored: None,
                    npc_behaviors: None,
                    registry: reg,
                };
                snapshot_entity("hill", e, id, &sq)
            })
            .unwrap();
        let mesh = we.mesh_asset.unwrap();
        assert_eq!(mesh.sha256, Some(digest));
        assert_eq!(mesh.node_overrides, overrides);
    }

    /// The scene `gen_export_gltf` writes, as glTF JSON.
    fn exported_gltf(app: &mut App, link: &mut CommandLink, case: &str) -> serde_json::Value {
        let out =
            std::env::temp_dir().join(format!("gen-export-{case}-{}.glb", std::process::id()));
        let resp = link.send(
            app,
            GenCommand::ExportGltf {
                path: Some(out.to_string_lossy().into_owned()),
            },
        );
        assert!(matches!(resp, GenResponse::Exported { .. }), "{resp:?}");
        let bytes = std::fs::read(&out).unwrap();
        super::super::mesh_file::glb_json(&bytes).expect("a GLB")
    }

    /// An entity drawn by the nodes a mesh file put under it is exported
    /// with them, at their place under it; colours are linear.
    #[test]
    fn an_export_holds_the_meshes_under_a_mesh_file_entity() {
        let (mut app, mut link) = lone_boat("export-below");
        let world = app.world_mut();
        let ball = world
            .resource_mut::<Assets<Mesh>>()
            .add(Sphere::new(1.0).mesh().ico(1).unwrap());
        let red = world
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial {
                base_color: Color::srgb(0.5, 0.2, 0.1),
                ..default()
            });
        let id = world.resource_mut::<NextEntityId>().alloc();
        let root = world
            .spawn((
                Name::new("harbour"),
                Transform::from_xyz(5.0, 0.0, 0.0),
                GltfSource::new("harbour.glb"),
                GenEntity {
                    entity_type: GenEntityType::Mesh,
                    world_id: id,
                },
            ))
            .id();
        // The file's node, and a primitive under it, as the loader spawns.
        let node = world
            .spawn((
                Name::new("mesh"),
                Transform::from_xyz(0.0, 2.0, 0.0),
                ChildOf(root),
            ))
            .id();
        world.spawn((
            Mesh3d(ball),
            MeshMaterial3d(red),
            Transform::from_xyz(1.0, 0.0, 0.0),
            ChildOf(node),
        ));
        world
            .resource_mut::<NameRegistry>()
            .insert_with_id("harbour".into(), root, id);
        app.update();
        let gltf = exported_gltf(&mut app, &mut link, "below");
        let meshes = gltf["meshes"].as_array().map(Vec::len).unwrap_or(0);
        assert_eq!(meshes, 2, "the boat and the ball: {gltf}");
        let nodes = gltf["nodes"].as_array().unwrap();
        let harbour = nodes
            .iter()
            .find(|n| n["name"] == "harbour")
            .unwrap_or_else(|| panic!("no harbour node: {gltf}"));
        let kids = harbour["children"].as_array().expect("its children");
        assert_eq!(kids.len(), 1);
        let ball_node = &nodes[kids[0].as_u64().unwrap() as usize];
        assert_eq!(ball_node["translation"], serde_json::json!([1.0, 2.0, 0.0]));
        let mat = &gltf["materials"][ball_node_material(&gltf, ball_node)];
        let c = Color::srgb(0.5, 0.2, 0.1).to_linear();
        let factor: Vec<f32> = mat["pbrMetallicRoughness"]["baseColorFactor"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap() as f32)
            .collect();
        assert_eq!(factor, vec![c.red, c.green, c.blue, 1.0]);
    }

    /// A label hung on an entity is no part of what draws it: the export
    /// leaves its background out.
    #[test]
    fn an_export_leaves_out_a_label() {
        let (mut app, mut link) = lone_boat("export-label");
        let label = serde_json::json!({"entity_id": "boat", "text": "boat"});
        let r = link.send(
            &mut app,
            GenCommand::AddLabel(serde_json::from_value(label).unwrap()),
        );
        assert!(!matches!(r, GenResponse::Error { .. }), "{r:?}");
        app.update();
        let gltf = exported_gltf(&mut app, &mut link, "label");
        let meshes = gltf["meshes"].as_array().map(Vec::len).unwrap_or(0);
        assert_eq!(meshes, 1, "the boat alone: {gltf}");
    }

    /// The material index a node's mesh's first primitive uses.
    fn ball_node_material(gltf: &serde_json::Value, node: &serde_json::Value) -> usize {
        let mesh = node["mesh"].as_u64().expect("a mesh") as usize;
        gltf["meshes"][mesh]["primitives"][0]["material"]
            .as_u64()
            .unwrap() as usize
    }

    // The placing tools write what they generate as mesh files.

    /// The files in the workspace's store.
    fn store_files(app: &App) -> Vec<PathBuf> {
        let workspace = app.world().resource::<GenWorkspace>().path.clone();
        let mut files: Vec<PathBuf> = std::fs::read_dir(mesh_store_dir(&workspace))
            .map(|d| d.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        files.sort();
        files
    }

    /// The mesh file the entity `name` was placed with, checked: its record
    /// names a hash-named file by its digest and has no material or shape,
    /// and the store holds that file with those bytes. Its reference and
    /// the file's bytes.
    fn placed_file(app: &App, name: &str) -> (wt::MeshAssetRef, Vec<u8>) {
        use super::super::mesh_file;
        let record = record_named(app, name);
        let mesh = record
            .mesh_asset
            .clone()
            .unwrap_or_else(|| panic!("'{name}' names no mesh file: {record:?}"));
        assert!(mesh_file::is_hash_named(&mesh.path), "{mesh:?}");
        assert_eq!(mesh.sha256.as_deref(), mesh_file::digest_of(&mesh.path));
        assert!(
            mesh.node.is_none() && mesh.node_overrides.is_empty(),
            "{mesh:?}"
        );
        assert!(record.material.is_none(), "'{name}': {:?}", record.material);
        assert!(record.shape.is_none(), "'{name}': {:?}", record.shape);
        let workspace = app.world().resource::<GenWorkspace>().path.clone();
        let bytes = std::fs::read(mesh_store_dir(&workspace).join(&mesh.path))
            .unwrap_or_else(|e| panic!("'{name}': {} not stored: {e}", mesh.path));
        assert_eq!(
            Some(mesh_file::sha256_hex(&bytes).as_str()),
            mesh.sha256.as_deref(),
            "'{name}': the stored bytes are not the ones named"
        );
        (mesh, bytes)
    }

    /// How many vertices and triangles the file's mesh has, and how many
    /// nodes draw it.
    fn file_counts(bytes: &[u8]) -> (u64, u64, usize) {
        let json = super::super::mesh_file::glb_json(bytes).expect("a GLB");
        let prim = &json["meshes"][0]["primitives"][0];
        let accessor = |i: &serde_json::Value| {
            json["accessors"][i.as_u64().unwrap() as usize]["count"]
                .as_u64()
                .unwrap()
        };
        let vertices = accessor(&prim["attributes"]["POSITION"]);
        // A mesh with flat normals has its vertices unshared and no indices.
        let triangles = match prim.get("indices") {
            Some(i) => accessor(i) / 3,
            None => vertices / 3,
        };
        let drawing = json["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|n| n.get("mesh").is_some())
            .count();
        (vertices, triangles, drawing)
    }

    /// The child `mesh` the file's scene puts under `root`, and the
    /// entities under it that draw.
    fn drawn_under(app: &App, root: Entity) -> Vec<Entity> {
        let world = app.world();
        let node = world
            .get::<Children>(root)
            .into_iter()
            .flatten()
            .copied()
            .find(|c| world.get::<Name>(*c).is_some_and(|n| n.as_str() == "mesh"))
            .expect("a child named mesh");
        if world.get::<Mesh3d>(node).is_some() {
            return vec![node];
        }
        world
            .get::<Children>(node)
            .into_iter()
            .flatten()
            .copied()
            .filter(|c| world.get::<Mesh3d>(*c).is_some())
            .collect()
    }

    /// The vertex and triangle count of a mesh in memory.
    fn mesh_counts(app: &App, e: Entity) -> (u64, u64) {
        let world = app.world();
        let mesh = world
            .resource::<Assets<Mesh>>()
            .get(&world.get::<Mesh3d>(e).expect("a mesh").0)
            .expect("its asset");
        (
            mesh.count_vertices() as u64,
            mesh.indices()
                .map_or(mesh.count_vertices() as u64 / 3, |i| i.len() as u64 / 3),
        )
    }

    /// `name` was placed as a mesh file and draws it now: the root holds
    /// the source and no mesh of its own, its child `mesh` draws what the
    /// file holds, `instances` times. Returns the reference.
    fn assert_placed_as_file(
        v: &mut Vec<String>,
        app: &App,
        name: &str,
        instances: usize,
    ) -> wt::MeshAssetRef {
        let (mesh, bytes) = placed_file(app, name);
        let e = live_named(app, name).unwrap();
        let world = app.world();
        frame_chk!(
            v,
            world
                .get::<GltfSource>(e)
                .is_some_and(|g| g.path == mesh.path),
            "'{name}': {:?}",
            world.get::<GltfSource>(e)
        );
        frame_chk!(
            v,
            world.get::<Mesh3d>(e).is_none()
                && world.get::<MeshMaterial3d<StandardMaterial>>(e).is_none(),
            "'{name}' draws on its root"
        );
        frame_chk!(
            v,
            world
                .get::<GenEntity>(e)
                .is_some_and(|g| g.entity_type == GenEntityType::Mesh),
            "'{name}': {:?}",
            world.get::<GenEntity>(e).map(|g| g.entity_type)
        );
        let drawn = drawn_under(app, e);
        let (vertices, triangles, drawing) = file_counts(&bytes);
        frame_chk!(
            v,
            drawn.len() == instances && drawing == instances,
            "'{name}': {} drawn, {drawing} in the file, {instances} wanted",
            drawn.len()
        );
        if let Some(first) = drawn.first() {
            let (vm, tm) = mesh_counts(app, *first);
            frame_chk!(
                v,
                (vm, tm) == (vertices, triangles),
                "'{name}': {vm} vertices and {tm} triangles drawn, {vertices} and {triangles} in the file"
            );
        }
        mesh
    }

    /// `name`'s record and mesh file survive undo and redo of its spawn, a
    /// delete's undo and a move's undo and redo, each respawn loading the
    /// stored file into the entity, and none writes a file.
    fn assert_respawns_from_its_file(
        v: &mut Vec<String>,
        app: &mut App,
        link: &mut CommandLink,
        name: &str,
        spawn_undoable: bool,
    ) {
        let record = record_named(app, name);
        let mesh = record.mesh_asset.clone().unwrap();
        let workspace = app.world().resource::<GenWorkspace>().path.clone();
        let file = mesh_store_dir(&workspace).join(&mesh.path);
        let files = store_files(app);
        let check = |v: &mut Vec<String>, app: &App, when: &str| {
            let e = live_named(app, name).unwrap_or_else(|| panic!("'{name}' gone {when}"));
            let now = record_named(app, name);
            frame_chk!(
                v,
                now.mesh_asset.as_ref() == Some(&mesh),
                "'{name}' {when}: {:?}",
                now.mesh_asset
            );
            frame_chk!(
                v,
                loads_from(app, e, &file),
                "'{name}' {when}: {:?}",
                queued_loads(app)
            );
            frame_chk!(v, store_files(app) == files, "'{name}' {when} wrote a file");
        };
        if spawn_undoable {
            step(app, link, GenCommand::Undo);
            frame_chk!(
                v,
                live_named(app, name).is_none(),
                "'{name}' outlived its undo"
            );
            step(app, link, GenCommand::Redo);
            app.update();
            check(v, app, "after a redo");
            frame_chk!(
                v,
                record_named(app, name) == record,
                "'{name}' redone as another record"
            );
        }
        step(app, link, GenCommand::DeleteEntity { name: name.into() });
        step(app, link, GenCommand::Undo);
        app.update();
        check(v, app, "after a delete's undo");
        let modify: ModifyEntityCmd = serde_json::from_value(serde_json::json!({
            "name": name, "position": [3.0, 1.0, -2.0],
        }))
        .unwrap();
        step(app, link, GenCommand::ModifyEntity(modify));
        step(app, link, GenCommand::Undo);
        app.update();
        check(v, app, "after a move's undo");
        step(app, link, GenCommand::Redo);
        app.update();
        check(v, app, "after a move's redo");
    }

    /// A terrain, a path, a foliage patch and a raw mesh are each placed as
    /// one mesh file in the store, named by its digest, drawn at once from
    /// memory and by every respawn from the file.
    #[test]
    fn each_placing_tool_writes_its_geometry_as_a_mesh_file() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("generated-files");
        let raw: RawMeshCmd = serde_json::from_value(serde_json::json!({
            "name": "wedge",
            "vertices": [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            "indices": [0, 1, 2, 0, 2, 3],
            "color": [0.9, 0.2, 0.1, 1.0],
        }))
        .unwrap();
        let cases = [
            ("terrain", place("terrain", 10.0)),
            ("path", place("path", 10.0)),
            ("foliage", place("foliage", 10.0)),
            ("raw", GenCommand::SpawnMesh(raw)),
        ];
        for (kind, cmd) in cases {
            let r = step(&mut app, &mut link, cmd);
            app.update();
            let (name, instances) = match &r {
                GenResponse::FoliageSpawned {
                    name, instances, ..
                } => (name.clone(), *instances),
                other => (
                    answer_name(other).unwrap_or_else(|| panic!("{kind}: {other:?}")),
                    1,
                ),
            };
            frame_chk!(v, instances > 0, "{kind}: no instances");
            assert_placed_as_file(&mut v, &app, &name, instances);
            assert_respawns_from_its_file(&mut v, &mut app, &mut link, &name, true);
        }
        frame_done(v);
    }

    /// The respawn in the frame that placed it finds the file: a terrain,
    /// its undo and its redo sent together.
    #[test]
    fn a_respawn_in_the_placing_frame_finds_the_file() {
        let (mut app, mut link) = lone_boat("generated-one-frame");
        one_frame(
            &mut app,
            &mut link,
            vec![place("terrain", 4.0), GenCommand::Undo, GenCommand::Redo],
        );
        let name = app
            .world()
            .resource::<NameRegistry>()
            .all_names()
            .map(|(n, _)| n.to_string())
            .find(|n| n.starts_with("Terrain"))
            .expect("the terrain, redone");
        let (mesh, _) = placed_file(&app, &name);
        let e = live_named(&app, &name).unwrap();
        let workspace = app.world().resource::<GenWorkspace>().path.clone();
        assert!(
            loads_from(&app, e, &mesh_store_dir(&workspace).join(&mesh.path)),
            "{:?}",
            queued_loads(&app)
        );
    }

    /// What a placing tool made `name` beside its mesh, as the scene has it.
    fn runtime_of(app: &App, name: &str) -> String {
        let Some(e) = live_named(app, name) else {
            return format!("'{name}' gone");
        };
        let w = app.world();
        format!(
            "{:?} {:?} {:?}",
            w.get::<crate::terrain::Terrain>(e),
            w.get::<crate::terrain::Path>(e),
            w.get::<crate::terrain::Foliage>(e),
        )
    }

    /// A terrain, a path and a foliage patch keep what they do beside their
    /// mesh (the height query's terrain, a path's width, a patch's kind)
    /// through every respawn an undo or a redo makes: of a spawn, a delete,
    /// a move and a batch delete, and two in one frame.
    #[test]
    fn a_respawn_keeps_what_a_placing_tool_made() {
        let mut v = Vec::new();
        for kind in ["terrain", "path", "foliage"] {
            let (mut app, mut link) = lone_boat(&format!("placed-runtime-{kind}"));
            let name = answer_name(&step(&mut app, &mut link, place(kind, 10.0))).unwrap();
            app.update();
            let want = runtime_of(&app, &name);
            assert!(want.contains("Some"), "{kind}: {want}");
            let mut check = |app: &mut App, when: &str| {
                app.update();
                let now = runtime_of(app, &name);
                frame_chk!(v, now == want, "{kind} {when}: {now}, not {want}");
            };
            let move_to = |x: f32| modify(&name, serde_json::json!({"position": [x, 0.0, 1.0]}));
            step(&mut app, &mut link, GenCommand::Undo);
            step(&mut app, &mut link, GenCommand::Redo);
            check(&mut app, "after its spawn's undo and redo");
            step(
                &mut app,
                &mut link,
                GenCommand::DeleteEntity { name: name.clone() },
            );
            step(&mut app, &mut link, GenCommand::Undo);
            check(&mut app, "after a delete's undo");
            step(&mut app, &mut link, move_to(3.0));
            step(&mut app, &mut link, GenCommand::Undo);
            check(&mut app, "after a move's undo");
            step(&mut app, &mut link, GenCommand::Redo);
            check(&mut app, "after a move's redo");
            step(&mut app, &mut link, move_to(5.0));
            one_frame(
                &mut app,
                &mut link,
                vec![GenCommand::Undo, GenCommand::Undo],
            );
            check(&mut app, "after two undos in a frame");
            one_frame(
                &mut app,
                &mut link,
                vec![GenCommand::Redo, GenCommand::Redo],
            );
            check(&mut app, "after two redos in a frame");
            one_frame(
                &mut app,
                &mut link,
                vec![GenCommand::Undo, GenCommand::Redo],
            );
            check(&mut app, "after an undo and a redo in a frame");
            step(
                &mut app,
                &mut link,
                GenCommand::DeleteBatch {
                    names: vec![name.clone(), "boat".into()],
                    expected_revision: None,
                },
            );
            step(&mut app, &mut link, GenCommand::Undo);
            check(&mut app, "after a batch delete's undo");
            step(&mut app, &mut link, GenCommand::Redo);
            step(&mut app, &mut link, GenCommand::Undo);
            check(&mut app, "after a batch delete's redo and undo");
            let define: DefineCreationCmd = serde_json::from_value(serde_json::json!({
                "name": format!("kept_{kind}"), "entities": [name.clone()], "replace": true,
            }))
            .unwrap();
            step(&mut app, &mut link, GenCommand::DefineCreation(define));
            step(&mut app, &mut link, GenCommand::Undo);
            check(&mut app, "after a creation's replace undone");
        }
        frame_done(v);
    }

    /// Placed and edited in one frame, its parts still deferred: the
    /// edit's undo, and the spawn's undo and redo in that frame, keep what
    /// the tool made.
    #[test]
    fn a_respawn_keeps_what_a_placing_tool_made_in_its_frame() {
        let mut v = Vec::new();
        for kind in ["terrain", "path", "foliage"] {
            let (mut app, mut link) = lone_boat(&format!("placed-runtime-frame-{kind}"));
            app.world_mut()
                .resource_mut::<NextEntityId>()
                .ensure_at_least(1000);
            let name = match kind {
                "terrain" => "Terrain_1000",
                "path" => "Path_1000",
                _ => "Foliage_1000",
            };
            one_frame(
                &mut app,
                &mut link,
                vec![
                    place(kind, 10.0),
                    modify(name, serde_json::json!({"position": [3.0, 0.0, 1.0]})),
                ],
            );
            let want = runtime_of(&app, name);
            assert!(want.contains("Some"), "{kind}: {want}");
            step(&mut app, &mut link, GenCommand::Undo);
            app.update();
            let now = runtime_of(&app, name);
            frame_chk!(v, now == want, "{kind} after the move's undo: {now}");
            step(&mut app, &mut link, GenCommand::Undo);
            one_frame(
                &mut app,
                &mut link,
                vec![
                    GenCommand::Redo,
                    GenCommand::Redo,
                    GenCommand::Undo,
                    GenCommand::Redo,
                ],
            );
            let now = runtime_of(&app, name);
            frame_chk!(v, now == want, "{kind} after a frame of redos: {now}");
        }
        // Placed, undone and redone in one frame.
        let (mut app, mut link) = lone_boat("placed-runtime-one-frame");
        one_frame(
            &mut app,
            &mut link,
            vec![place("terrain", 4.0), GenCommand::Undo, GenCommand::Redo],
        );
        let name = first_named(&app, "Terrain_").expect("the terrain, redone");
        let now = runtime_of(&app, &name);
        frame_chk!(v, now.starts_with("Some"), "placed, undone, redone: {now}");
        frame_done(v);
    }

    /// The heights `gen_query_terrain_height` answers for `points`.
    fn terrain_heights(app: &mut App, link: &mut CommandLink, points: &[[f32; 2]]) -> Vec<f32> {
        match step(
            app,
            link,
            GenCommand::QueryTerrainHeight {
                points: points.to_vec(),
            },
        ) {
            GenResponse::TerrainHeights { heights, .. } => heights.iter().map(|h| h[1]).collect(),
            other => panic!("{other:?}"),
        }
    }

    /// With two terrains that overlap, a point both hold is the later
    /// one's, and a point only the earlier holds is the earlier one's;
    /// that stays so after an undo or a redo respawns either of them.
    #[test]
    fn the_height_query_keeps_two_terrains_through_respawns() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("placed-runtime-two-terrains");
        let terrain = |x: f32, seed: u32, height: f32| {
            GenCommand::AddTerrain(
                serde_json::from_value(serde_json::json!({
                    "size": [20.0, 20.0], "resolution": 8, "seed": seed,
                    "height_scale": height, "position": [x, 1.0, 0.0],
                }))
                .unwrap(),
            )
        };
        let early = answer_name(&step(&mut app, &mut link, terrain(0.0, 1, 30.0))).unwrap();
        let late = answer_name(&step(&mut app, &mut link, terrain(10.0, 2, 4.0))).unwrap();
        app.update();
        // Only the early one, both, only the late one: grid points of the
        // terrains that hold them (a cell is 2.5 m).
        let points = [[-7.5, 2.5], [5.0, -2.5], [17.5, 5.0]];
        // The height of the vertex the terrain's drawn mesh has at a point.
        let sample = |app: &App, name: &str, [x, z]: [f32; 2]| {
            let e = live_named(app, name).unwrap();
            let w = app.world();
            let at = w.get::<Transform>(e).unwrap().translation;
            let child = w.get::<Children>(e).unwrap()[0];
            let mesh = w
                .resource::<Assets<Mesh>>()
                .get(&w.get::<Mesh3d>(child).unwrap().0)
                .unwrap();
            let positions = mesh
                .attribute(Mesh::ATTRIBUTE_POSITION)
                .and_then(|a| a.as_float3())
                .unwrap();
            let p = positions
                .iter()
                .find(|p| (p[0] + at.x - x).abs() < 1e-4 && (p[2] + at.z - z).abs() < 1e-4)
                .expect("a grid point");
            p[1] + at.y
        };
        let want = terrain_heights(&mut app, &mut link, &points);
        let drawn = [
            sample(&app, &early, points[0]),
            sample(&app, &late, points[1]),
            sample(&app, &late, points[2]),
        ];
        for (got, drawn) in want.iter().zip(drawn) {
            assert!((got - drawn).abs() < 1e-4, "{want:?}, drawn {drawn}");
        }
        assert!(
            (sample(&app, &early, points[1]) - want[1]).abs() > 0.01,
            "the two differ"
        );
        let mut check = |app: &mut App, link: &mut CommandLink, when: &str| {
            app.update();
            let now = terrain_heights(app, link, &points);
            frame_chk!(v, now == want, "{when}: {now:?}, not {want:?}");
        };
        for name in [&early, &late] {
            step(
                &mut app,
                &mut link,
                GenCommand::DeleteEntity { name: name.clone() },
            );
            step(&mut app, &mut link, GenCommand::Undo);
            check(&mut app, &mut link, &format!("{name}'s delete undone"));
            step(
                &mut app,
                &mut link,
                modify(name, serde_json::json!({"color": [0.4, 0.3, 0.2, 1.0]})),
            );
            step(&mut app, &mut link, GenCommand::Undo);
            check(&mut app, &mut link, &format!("{name}'s recolour undone"));
            step(&mut app, &mut link, GenCommand::Redo);
            check(&mut app, &mut link, &format!("{name}'s recolour redone"));
        }
        step(
            &mut app,
            &mut link,
            GenCommand::DeleteBatch {
                names: vec![early.clone(), late.clone()],
                expected_revision: None,
            },
        );
        step(&mut app, &mut link, GenCommand::Undo);
        check(&mut app, &mut link, "both deleted in a batch, undone");
        frame_done(v);
    }

    /// The blockout's hilly terrain is the height query's after a delete's
    /// undo and a move's undo and redo.
    #[test]
    fn a_respawn_keeps_the_blockout_terrain() {
        let (mut app, mut link) = lone_boat("placed-runtime-blockout");
        let spec: crate::worldgen::BlockoutSpec = serde_json::from_value(serde_json::json!({
            "terrain": {"terrain_type": "hills", "noise_seed": 5},
            "regions": [{"id": "a", "bounds": {"center": [0.0, 0.0], "size": [24.0, 24.0]}}],
        }))
        .unwrap();
        step(
            &mut app,
            &mut link,
            GenCommand::ApplyBlockout {
                spec,
                show_debug_volumes: false,
                generate_terrain: true,
                generate_paths: false,
            },
        );
        app.update();
        let name = first_named(&app, "blockout_terrain").expect("a terrain");
        let want = runtime_of(&app, &name);
        assert!(want.starts_with("Some"), "{want}");
        let heights = terrain_heights(&mut app, &mut link, &[[2.0, 3.0]]);
        step(
            &mut app,
            &mut link,
            GenCommand::DeleteEntity { name: name.clone() },
        );
        step(&mut app, &mut link, GenCommand::Undo);
        app.update();
        assert_eq!(runtime_of(&app, &name), want, "after a delete's undo");
        assert_eq!(terrain_heights(&mut app, &mut link, &[[2.0, 3.0]]), heights);
        step(
            &mut app,
            &mut link,
            modify(&name, serde_json::json!({"position": [1.0, 0.0, 0.0]})),
        );
        step(&mut app, &mut link, GenCommand::Undo);
        app.update();
        assert_eq!(runtime_of(&app, &name), want, "after a move's undo");
        assert_eq!(terrain_heights(&mut app, &mut link, &[[2.0, 3.0]]), heights);
        step(&mut app, &mut link, GenCommand::Redo);
        app.update();
        assert_eq!(runtime_of(&app, &name), want, "after a move's redo");
    }

    /// Send the commands, run one frame, and take every answer, in order.
    fn frame_answers(
        app: &mut App,
        link: &mut CommandLink,
        cmds: Vec<GenCommand>,
    ) -> Vec<GenResponse> {
        let count = cmds.len();
        for cmd in cmds {
            link.tx.send(cmd).unwrap();
        }
        app.update();
        (0..count)
            .map(|_| link.rx.try_recv().expect("answered in the frame"))
            .collect()
    }

    /// The colliders on `root` and on every node under it.
    #[cfg(feature = "physics")]
    fn colliders_under(app: &App, root: Entity) -> usize {
        let mut stack = vec![root];
        let mut count = 0;
        while let Some(at) = stack.pop() {
            count += usize::from(app.world().get::<avian3d::prelude::Collider>(at).is_some());
            stack.extend(app.world().get::<Children>(at).into_iter().flatten());
        }
        count
    }

    /// The height on `mesh`, local to it, at (x, z): the triangle of its
    /// index buffer that holds the point, by barycentric weights.
    #[cfg(feature = "physics")]
    fn drawn_height(mesh: &Mesh, x: f32, z: f32) -> Option<f32> {
        let positions = mesh
            .attribute(Mesh::ATTRIBUTE_POSITION)
            .and_then(|a| a.as_float3())?;
        let Some(bevy::mesh::Indices::U32(indices)) = mesh.indices() else {
            return None;
        };
        indices.chunks(3).find_map(|tri| {
            let [a, b, c] = [tri[0], tri[1], tri[2]].map(|i| positions[i as usize]);
            let det = (b[2] - c[2]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[2] - c[2]);
            if det.abs() < f32::EPSILON {
                return None;
            }
            let wa = ((b[2] - c[2]) * (x - c[0]) + (c[0] - b[0]) * (z - c[2])) / det;
            let wb = ((c[2] - a[2]) * (x - c[0]) + (a[0] - c[0]) * (z - c[2])) / det;
            let wc = 1.0 - wa - wb;
            (wa >= -1e-5 && wb >= -1e-5 && wc >= -1e-5).then(|| wa * a[1] + wb * b[1] + wc * c[1])
        })
    }

    /// The first mesh drawn under `root`.
    #[cfg(feature = "physics")]
    fn drawn_mesh(app: &App, root: Entity) -> Option<Mesh> {
        let w = app.world();
        let mut stack: Vec<Entity> = w
            .get::<Children>(root)
            .into_iter()
            .flatten()
            .copied()
            .collect();
        while let Some(at) = stack.pop() {
            if let Some(m) = w.get::<Mesh3d>(at) {
                return w.resource::<Assets<Mesh>>().get(&m.0).cloned();
            }
            stack.extend(w.get::<Children>(at).into_iter().flatten());
        }
        None
    }

    /// Where a ray cast straight down at world (x, z) meets `e`'s collider,
    /// placed where `e` is in the world.
    #[cfg(feature = "physics")]
    fn collider_y(app: &App, e: Entity, x: f32, z: f32) -> Option<f32> {
        let w = app.world();
        let collider = w.get::<avian3d::prelude::Collider>(e)?;
        let at = w.get::<GlobalTransform>(e)?.compute_transform();
        let (toi, _) = collider.cast_ray(
            at.translation,
            at.rotation,
            Vec3::new(x, 1000.0, z),
            Vec3::NEG_Y,
            5000.0,
            false,
        )?;
        Some(1000.0 - toi)
    }

    /// A terrain with heights is solid, with one collider on the terrain
    /// itself whose surface is the drawn mesh's, where it is placed and
    /// after every respawn an undo or a redo makes, before its mesh file
    /// has loaded.
    #[cfg(feature = "physics")]
    #[test]
    fn a_terrain_is_solid_at_placement_and_after_a_respawn() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("terrain-collider");
        app.add_systems(
            Update,
            (
                crate::physics::gltf_mesh_collider_system.after(process_gen_commands),
                crate::terrain::terrain_collider_system.after(process_gen_commands),
            ),
        );
        let name = answer_name(&step(&mut app, &mut link, place("terrain", 10.0))).unwrap();
        app.update();
        // The mesh drawn at placement; a respawn draws the file, which does
        // not load here.
        let mesh = drawn_mesh(&app, live_named(&app, &name).unwrap()).expect("drawn at placement");
        let mut check = |app: &mut App, when: &str| {
            app.update();
            app.update();
            let e = live_named(app, &name).unwrap();
            let count = colliders_under(app, e);
            frame_chk!(v, count == 1, "{when}: {count} colliders");
            let at = app.world().get::<GlobalTransform>(e).unwrap().translation();
            // The terrain is 4 m a side.
            for [dx, dz] in [
                [-1.9, -1.9],
                [1.9, 1.9],
                [0.3, -1.1],
                [-1.4, 0.7],
                [1.7, -0.2],
            ] {
                let want = drawn_height(&mesh, dx, dz).map(|h| h + at.y);
                let got = collider_y(app, e, at.x + dx, at.z + dz);
                frame_chk!(
                    v,
                    matches!((got, want), (Some(g), Some(w)) if (g - w).abs() < 1e-3),
                    "{when}: at ({dx}, {dz}) from its centre the collider is at {got:?}, \
                     the drawn mesh at {want:?}"
                );
            }
        };
        check(&mut app, "placed");
        step(&mut app, &mut link, GenCommand::Undo);
        step(&mut app, &mut link, GenCommand::Redo);
        check(&mut app, "its spawn undone and redone");
        step(
            &mut app,
            &mut link,
            GenCommand::DeleteEntity { name: name.clone() },
        );
        step(&mut app, &mut link, GenCommand::Undo);
        check(&mut app, "its delete undone");
        step(
            &mut app,
            &mut link,
            modify(&name, serde_json::json!({"position": [3.0, 0.0, 1.0]})),
        );
        check(&mut app, "moved");
        step(&mut app, &mut link, GenCommand::Undo);
        check(&mut app, "its move undone");
        step(&mut app, &mut link, GenCommand::Redo);
        check(&mut app, "its move redone");
        frame_done(v);
    }

    /// A terrain despawned in the frame its collider is built, the build's
    /// commands applied after the despawn's (the two systems are not
    /// ordered in the app), is let go without a panic.
    #[cfg(feature = "physics")]
    #[test]
    fn a_terrain_despawned_as_its_collider_is_built_is_let_go() {
        let (mut app, mut link) = lone_boat("terrain-collider-race");
        app.edit_schedule(Update, |s| {
            s.set_build_settings(bevy::ecs::schedule::ScheduleBuildSettings {
                auto_insert_apply_deferred: false,
                ..default()
            });
        });
        app.add_systems(
            Update,
            crate::terrain::terrain_collider_system.after(process_gen_commands),
        );
        link.tx.send(place("terrain", 0.0)).unwrap();
        app.update();
        let name = answer_name(&link.rx.try_recv().unwrap()).unwrap();
        link.tx
            .send(GenCommand::DeleteEntity { name: name.clone() })
            .unwrap();
        app.update();
        assert!(live_named(&app, &name).is_none());
    }

    /// A flat terrain is solid out to its corners, with one collider of two
    /// triangles on the terrain, which the plane's own box does not race.
    #[cfg(feature = "physics")]
    #[test]
    fn a_flat_terrain_is_solid_to_its_corners() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("flat-terrain-collider");
        app.add_systems(
            Update,
            (
                crate::physics::gltf_mesh_collider_system.after(process_gen_commands),
                crate::physics::auto_collider_system.after(process_gen_commands),
                crate::terrain::terrain_collider_system.after(process_gen_commands),
            ),
        );
        let flat = GenCommand::AddTerrain(
            serde_json::from_value(serde_json::json!({
                "size": [10.0, 10.0], "resolution": 64, "noise_type": "flat",
                "position": [0.0, 1.0, 0.0],
            }))
            .unwrap(),
        );
        let name = answer_name(&step(&mut app, &mut link, flat)).unwrap();
        for _ in 0..3 {
            app.update();
        }
        let e = live_named(&app, &name).unwrap();
        frame_chk!(
            v,
            colliders_under(&app, e) == 1,
            "{} colliders",
            colliders_under(&app, e)
        );
        let triangles = app
            .world()
            .get::<avian3d::prelude::Collider>(e)
            .and_then(|c| c.shape().as_trimesh().map(|t| t.indices().len()));
        frame_chk!(
            v,
            triangles == Some(2),
            "the collider's triangles: {triangles:?}"
        );
        for [x, z] in [
            [4.9, 4.9],
            [-4.9, 4.9],
            [-4.9, -4.9],
            [4.9, -4.9],
            [0.0, 0.0],
        ] {
            let y = collider_y(&app, e, x, z);
            frame_chk!(
                v,
                y.is_some_and(|y| (y - 1.0).abs() < 1e-3),
                "at ({x}, {z}) the collider is at {y:?}, not 1"
            );
        }
        frame_done(v);
    }

    /// A box and a cylinder `gen_spawn_primitive` places are solid to the
    /// edges they are drawn with and no further: a ray cast straight down
    /// meets a 4 × 1 × 4 box's top a decimetre inside its edge, a cylinder's
    /// cap a decimetre inside its rim, and nothing a decimetre beyond either.
    #[cfg(feature = "physics")]
    #[test]
    fn a_placed_primitive_is_solid_to_its_drawn_edges() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("primitive-collider");
        app.add_systems(
            Update,
            crate::physics::auto_collider_system.after(process_gen_commands),
        );
        let placed = |name: &str, kind: &str, dimensions: serde_json::Value, at: [f32; 3]| {
            GenCommand::SpawnPrimitive(
                serde_json::from_value(serde_json::json!({
                    "name": name, "shape": kind, "dimensions": dimensions, "position": at,
                }))
                .unwrap(),
            )
        };
        step(
            &mut app,
            &mut link,
            placed(
                "slab",
                "Cuboid",
                serde_json::json!({"x": 4.0, "y": 1.0, "z": 4.0}),
                [0.0, 0.0, 10.0],
            ),
        );
        step(
            &mut app,
            &mut link,
            placed(
                "pillar",
                "Cylinder",
                serde_json::json!({"radius": 1.0, "height": 2.0}),
                [10.0, 0.0, 0.0],
            ),
        );
        app.update();
        let (slab, pillar) = (
            live_named(&app, "slab").unwrap(),
            live_named(&app, "pillar").unwrap(),
        );
        for (e, x, z, top, place) in [
            (
                slab,
                1.9,
                11.9,
                Some(0.5),
                "the slab's top, a decimetre inside its edge",
            ),
            (slab, 2.1, 10.0, None, "a decimetre beyond the slab's edge"),
            (
                pillar,
                10.9,
                0.0,
                Some(1.0),
                "the pillar's cap, a decimetre inside its rim",
            ),
            (
                pillar,
                11.1,
                0.0,
                None,
                "a decimetre beyond the pillar's rim",
            ),
        ] {
            let got = collider_y(&app, e, x, z);
            let ok = match (got, top) {
                (Some(g), Some(w)) => (g - w).abs() < 1e-3,
                (None, None) => true,
                _ => false,
            };
            frame_chk!(v, ok, "{place}: {got:?}");
        }
        frame_done(v);
    }

    /// `gen_add_terrain` refuses noise settings its noise cannot draw, and
    /// says why; a seed at the top of its range is placed lower.
    #[test]
    fn a_terrain_whose_noise_cannot_be_drawn_is_refused() {
        let (mut app, mut link) = lone_boat("terrain-noise-range");
        let add = |v: serde_json::Value| GenCommand::AddTerrain(serde_json::from_value(v).unwrap());
        // 1e39 is past f32, so infinity once read.
        for (fields, word) in [
            (
                serde_json::json!({"noise_frequency": 1e39}),
                "noise_frequency",
            ),
            (
                serde_json::json!({"noise_frequency": 1e18}),
                "noise_frequency",
            ),
            (serde_json::json!({"height_scale": 1e39}), "height_scale"),
            (serde_json::json!({"height_scale": -1e39}), "height_scale"),
        ] {
            let mut spec = serde_json::json!({"size": [10.0, 10.0], "resolution": 8, "seed": 1});
            spec.as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());
            let r = link.send(&mut app, add(spec));
            assert!(
                matches!(&r, GenResponse::Error { message } if message.contains(word)),
                "{fields}: {r:?}"
            );
        }
        let r = link.send(
            &mut app,
            add(serde_json::json!({
                "size": [10.0, 10.0], "resolution": 8, "seed": u32::MAX, "noise_octaves": 32,
            })),
        );
        let name = answer_name(&r).unwrap_or_else(|| panic!("{r:?}"));
        app.update();
        let seed = app
            .world()
            .get::<crate::terrain::Terrain>(live_named(&app, &name).unwrap())
            .unwrap()
            .seed;
        // The most noise-0.9 builds its 32 octaves' sources from.
        assert_eq!(seed, u32::MAX - 31);
    }

    /// The height query answers the points it can and refuses, with why,
    /// a point that is not a number or lies beyond where the noise is
    /// defined.
    #[test]
    fn the_height_query_refuses_a_point_it_cannot_answer() {
        let (mut app, mut link) = lone_boat("terrain-far-point");
        step(&mut app, &mut link, place("terrain", 0.0));
        app.update();
        let r = link.send(
            &mut app,
            GenCommand::QueryTerrainHeight {
                points: vec![[1.0, 1.0], [f32::INFINITY, 0.0], [1e30, 0.0], [0.0, -1e30]],
            },
        );
        let GenResponse::TerrainHeights { heights, .. } = &r else {
            panic!("{r:?}");
        };
        assert_eq!(heights.len(), 1, "{r:?}");
        assert_eq!([heights[0][0], heights[0][2]], [1.0, 1.0]);
        let said = format!("{r:?}");
        assert!(said.contains("finite") && said.contains("beyond"), "{said}");
    }

    /// A blockout from `spec`'s terrain, on one region.
    fn blockout_of(terrain: serde_json::Value) -> GenCommand {
        let spec: crate::worldgen::BlockoutSpec = serde_json::from_value(serde_json::json!({
            "terrain": terrain,
            "regions": [{"id": "a", "bounds": {"center": [0.0, 0.0], "size": [24.0, 24.0]}}],
        }))
        .unwrap();
        GenCommand::ApplyBlockout {
            spec,
            show_debug_volumes: false,
            generate_terrain: true,
            generate_paths: false,
        }
    }

    /// The terrains in the scene.
    fn terrains_in(app: &mut App) -> Vec<crate::terrain::Terrain> {
        let mut q = app.world_mut().query::<&crate::terrain::Terrain>();
        q.iter(app.world()).cloned().collect()
    }

    /// The blockout's terrain takes any seed: one its noise cannot build
    /// all its octaves from is clamped, kept so, and the answer says so.
    #[test]
    fn the_blockout_terrain_takes_any_seed() {
        let (mut app, mut link) = lone_boat("blockout-top-seed");
        let r = step(
            &mut app,
            &mut link,
            blockout_of(serde_json::json!({"terrain_type": "mountains", "noise_seed": u32::MAX})),
        );
        let GenResponse::BlockoutApplied { notes, .. } = &r else {
            panic!("{r:?}");
        };
        assert!(
            notes
                .iter()
                .any(|n| n.contains("clamped") && n.contains(&u32::MAX.to_string())),
            "{notes:?}"
        );
        app.update();
        let seeds: Vec<u32> = terrains_in(&mut app).iter().map(|t| t.seed).collect();
        assert_eq!(seeds, [crate::terrain::MAX_SEED]);
    }

    /// A blockout whose terrain's noise cannot be drawn, its verticality or
    /// its roughness past what the noise takes, places nothing and says why.
    #[test]
    fn a_blockout_terrain_its_noise_cannot_draw_is_refused() {
        let (mut app, mut link) = lone_boat("blockout-noise-range");
        for (terrain, word) in [
            (
                serde_json::json!({"terrain_type": "hills", "verticality": 1e39}),
                "verticality",
            ),
            (
                serde_json::json!({"terrain_type": "hills", "roughness": 1e39}),
                "roughness",
            ),
            (
                serde_json::json!({"terrain_type": "hills", "roughness": 1e20}),
                "roughness",
            ),
            (
                serde_json::json!({"terrain_type": "mountains", "roughness": -1e39}),
                "roughness",
            ),
        ] {
            let r = link.send(&mut app, blockout_of(terrain.clone()));
            assert!(
                matches!(&r, GenResponse::Error { message } if message.contains(word)),
                "{terrain}: {r:?}"
            );
            app.update();
            assert!(terrains_in(&mut app).is_empty(), "{terrain}");
            assert!(
                app.world()
                    .get_resource::<crate::worldgen::CurrentBlockout>()
                    .is_none(),
                "{terrain}"
            );
        }
        // A flat one reads no noise.
        let r = step(
            &mut app,
            &mut link,
            blockout_of(serde_json::json!({"terrain_type": "flat", "roughness": 1e39})),
        );
        assert!(!matches!(r, GenResponse::Error { .. }), "{r:?}");
    }

    /// The height query and a primitive that follows the terrain read where
    /// the terrain is in the world: put under a parent that leaves it where
    /// it was, it answers the same heights.
    #[test]
    fn the_height_query_reads_where_the_terrain_is_in_the_world() {
        let (mut app, mut link) = lone_boat("terrain-world-position");
        app.add_systems(
            Update,
            crate::terrain::terrain_follow_system.after(process_gen_commands),
        );
        let terrain = GenCommand::AddTerrain(
            serde_json::from_value(serde_json::json!({
                "size": [20.0, 20.0], "resolution": 8, "seed": 4,
                "height_scale": 10.0, "position": [0.0, 1.0, 0.0],
            }))
            .unwrap(),
        );
        let name = answer_name(&step(&mut app, &mut link, terrain)).unwrap();
        app.update();
        let points = [[3.0, 2.0], [-6.0, 5.0]];
        let before = terrain_heights(&mut app, &mut link, &points);
        let group: SpawnPrimitiveCmd = serde_json::from_value(serde_json::json!({
            "name": "grp", "shape": "Cuboid", "position": [50.0, 0.0, 0.0],
        }))
        .unwrap();
        step(&mut app, &mut link, GenCommand::SpawnPrimitive(group));
        step(
            &mut app,
            &mut link,
            modify(&name, serde_json::json!({"parent": "grp"})),
        );
        app.update();
        assert_eq!(terrain_heights(&mut app, &mut link, &points), before);
        let pebble: SpawnPrimitiveCmd = serde_json::from_value(serde_json::json!({
            "name": "pebble", "shape": "Cuboid", "position": [3.0, 9.0, 2.0],
        }))
        .unwrap();
        step(&mut app, &mut link, GenCommand::SpawnPrimitive(pebble));
        app.update();
        app.update();
        let y = app
            .world()
            .get::<Transform>(live_named(&app, "pebble").unwrap())
            .unwrap()
            .translation
            .y;
        assert!(
            (y - before[0]).abs() < 1e-4,
            "the pebble at {y}, not {}",
            before[0]
        );
    }

    /// Where `name` is in the world, as the transforms propagated last.
    fn world_at(app: &App, name: &str) -> Vec3 {
        let e = live_named(app, name).unwrap();
        app.world().get::<GlobalTransform>(e).unwrap().translation()
    }

    /// A terrain under a primitive that follows the terrain stays where it
    /// is when the primitive or the terrain is moved: the primitive does
    /// not follow a terrain it carries, which would lift both a little
    /// every frame.
    #[test]
    fn a_terrain_under_a_follower_stays_where_it_is() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("terrain-under-follower");
        app.add_systems(
            Update,
            crate::terrain::terrain_follow_system.after(process_gen_commands),
        );
        let terrain = GenCommand::AddTerrain(
            serde_json::from_value(serde_json::json!({
                "size": [20.0, 20.0], "resolution": 8, "seed": 4,
                "height_scale": 10.0, "position": [0.0, 1.0, 0.0],
            }))
            .unwrap(),
        );
        let name = answer_name(&step(&mut app, &mut link, terrain)).unwrap();
        let group: SpawnPrimitiveCmd = serde_json::from_value(serde_json::json!({
            "name": "grp", "shape": "Cuboid", "position": [50.0, 0.0, 0.0],
        }))
        .unwrap();
        step(&mut app, &mut link, GenCommand::SpawnPrimitive(group));
        app.update();
        step(
            &mut app,
            &mut link,
            modify(&name, serde_json::json!({"parent": "grp"})),
        );
        // Where the primitive's and the terrain's own transforms put the
        // terrain, which nothing should change once they are set.
        let placed = |app: &App| {
            let y = |n: &str| {
                app.world()
                    .get::<Transform>(live_named(app, n).unwrap())
                    .unwrap()
                    .translation
                    .y
            };
            y("grp") + y(&name)
        };
        let settle = |app: &mut App, v: &mut Vec<String>, when: &str| {
            app.update();
            let want = placed(app);
            let ys: Vec<f32> = (0..6)
                .map(|_| {
                    app.update();
                    world_at(app, &name).y
                })
                .collect();
            frame_chk!(
                v,
                ys.iter().all(|y| (y - want).abs() < 1e-4),
                "{when}: the terrain's world y per frame {ys:?}, not {want}"
            );
        };
        settle(&mut app, &mut v, "put under the primitive");
        // Put under it, the terrain kept where it was in the world.
        let kept = (world_at(&app, &name).y - 1.0).abs() < 1e-4;
        frame_chk!(
            v,
            kept,
            "put under the primitive, the terrain moved to {}",
            world_at(&app, &name)
        );
        for at in [[53.0, 0.0, 2.0], [47.0, 0.0, -3.0], [50.0, 0.0, 0.0]] {
            step(
                &mut app,
                &mut link,
                modify("grp", serde_json::json!({"position": at})),
            );
            settle(&mut app, &mut v, &format!("the primitive moved to {at:?}"));
            // The carrier keeps the height its move gave it: it does not
            // follow the terrain it carries, not even for a frame.
            let carrier_y = app
                .world()
                .get::<Transform>(live_named(&app, "grp").unwrap())
                .unwrap()
                .translation
                .y;
            let kept = carrier_y == at[1];
            frame_chk!(
                v,
                kept,
                "the primitive moved to {at:?}: its y is {carrier_y}"
            );
        }
        let local = app
            .world()
            .get::<Transform>(live_named(&app, &name).unwrap())
            .unwrap()
            .translation;
        step(
            &mut app,
            &mut link,
            modify(
                &name,
                serde_json::json!({"position": [local.x + 4.0, local.y, local.z + 3.0]}),
            ),
        );
        settle(&mut app, &mut v, "the terrain moved under it");
        frame_done(v);
    }

    /// A primitive under a primitive placed away from the origin, both
    /// following the terrain, stands on the surface under where it is in
    /// the world, as its parent does.
    #[test]
    fn a_follower_under_a_follower_stands_on_the_surface() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("follower-under-follower");
        app.add_systems(
            Update,
            crate::terrain::terrain_follow_system.after(process_gen_commands),
        );
        let terrain = GenCommand::AddTerrain(
            serde_json::from_value(serde_json::json!({
                "size": [40.0, 40.0], "resolution": 8, "seed": 4,
                "height_scale": 10.0, "position": [0.0, 1.0, 0.0],
            }))
            .unwrap(),
        );
        step(&mut app, &mut link, terrain);
        for spawn in [
            serde_json::json!({"name": "base", "shape": "Cuboid", "position": [5.0, 0.0, 5.0]}),
            serde_json::json!({"name": "top", "shape": "Cuboid", "position": [3.0, 2.0, 3.0],
                               "parent": "base"}),
        ] {
            step(
                &mut app,
                &mut link,
                GenCommand::SpawnPrimitive(serde_json::from_value(spawn).unwrap()),
            );
        }
        for _ in 0..4 {
            app.update();
        }
        for who in ["base", "top"] {
            let at = world_at(&app, who);
            let want = terrain_heights(&mut app, &mut link, &[[at.x, at.z]])[0];
            let on_it = (at.y - want).abs() < 1e-3;
            frame_chk!(
                v,
                on_it,
                "{who} at world y {}, the surface under it at {want}",
                at.y
            );
        }
        frame_done(v);
    }

    /// Followers stand on the surface in the frame their parents, or the
    /// terrain's carrier, move: each reads where everything is this frame,
    /// not where the last frame drew it.
    #[test]
    fn followers_stand_on_the_surface_in_the_frame_anything_moves() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("follow-in-the-frame");
        app.add_systems(
            Update,
            crate::terrain::terrain_follow_system.after(process_gen_commands),
        );
        let terrain = GenCommand::AddTerrain(
            serde_json::from_value(serde_json::json!({
                "size": [40.0, 40.0], "resolution": 8, "seed": 4,
                "height_scale": 10.0, "position": [0.0, 1.0, 0.0],
            }))
            .unwrap(),
        );
        let terrain = answer_name(&step(&mut app, &mut link, terrain)).unwrap();
        for spawn in [
            serde_json::json!({"name": "carrier", "shape": "Cuboid", "position": [0.0, 0.0, 0.0]}),
            serde_json::json!({"name": "g", "shape": "Cuboid", "position": [6.0, 0.0, -4.0]}),
            serde_json::json!({"name": "f1", "shape": "Cuboid", "position": [1.0, 2.0, 0.0],
                               "parent": "g"}),
            serde_json::json!({"name": "f2", "shape": "Cuboid", "position": [0.0, 3.0, 1.0],
                               "parent": "f1"}),
            serde_json::json!({"name": "f3", "shape": "Cuboid", "position": [-1.0, 1.0, 1.0],
                               "parent": "f2"}),
            serde_json::json!({"name": "w", "shape": "Cuboid", "position": [-5.0, 0.0, 3.0]}),
        ] {
            step(
                &mut app,
                &mut link,
                GenCommand::SpawnPrimitive(serde_json::from_value(spawn).unwrap()),
            );
        }
        step(
            &mut app,
            &mut link,
            modify(&terrain, serde_json::json!({"parent": "carrier"})),
        );
        for _ in 0..4 {
            app.update();
        }
        // Each follower against the surface under where it is drawn, read
        // from the terrain itself so that no frame passes.
        let check = |app: &App, v: &mut Vec<String>, when: &str| {
            let t = live_named(app, &terrain).unwrap();
            let sampler = app
                .world()
                .get::<crate::terrain::Terrain>(t)
                .unwrap()
                .sampler();
            let origin = world_at(app, &terrain);
            for who in ["g", "f1", "f2", "f3", "w"] {
                let at = world_at(app, who);
                let want = sampler.height(at, origin);
                let on_it = (at.y - want).abs() < 1e-3;
                frame_chk!(
                    v,
                    on_it,
                    "{when}: {who} at world y {}, the surface under it at {want}",
                    at.y
                );
            }
        };
        check(&app, &mut v, "settled");
        for (g_at, carrier_at) in [
            ([9.0, 0.0, -2.0], [2.0, 0.5, 1.0]),
            ([3.0, 0.0, -7.0], [-1.0, -0.5, 2.0]),
            ([6.0, 0.0, -4.0], [0.0, 0.0, 0.0]),
        ] {
            link.send(&mut app, modify("g", serde_json::json!({"position": g_at})));
            check(&app, &mut v, &format!("the frame g moved to {g_at:?}"));
            link.send(
                &mut app,
                modify("carrier", serde_json::json!({"position": carrier_at})),
            );
            check(
                &app,
                &mut v,
                &format!("the frame the terrain's carrier moved to {carrier_at:?}"),
            );
        }
        frame_done(v);
    }

    /// The height query sees a terrain in the frame an undo brings it back,
    /// and in the frame it is placed.
    #[test]
    fn the_height_query_sees_a_terrain_in_the_frame_it_appears() {
        let query = || GenCommand::QueryTerrainHeight {
            points: vec![[0.5, 0.5], [-1.0, 1.5]],
        };
        let heights = |r: &GenResponse| match r {
            GenResponse::TerrainHeights { heights, .. } => heights.clone(),
            other => panic!("{other:?}"),
        };
        let (mut app, mut link) = lone_boat("terrain-query-undo-frame");
        let name = answer_name(&step(&mut app, &mut link, place("terrain", 0.0))).unwrap();
        app.update();
        let want = heights(&step(&mut app, &mut link, query()));
        step(
            &mut app,
            &mut link,
            GenCommand::DeleteEntity { name: name.clone() },
        );
        let answers = frame_answers(&mut app, &mut link, vec![GenCommand::Undo, query()]);
        assert_eq!(heights(&answers[1]), want, "in the undo's frame");
        let (mut app, mut link) = lone_boat("terrain-query-place-frame");
        let answers = frame_answers(&mut app, &mut link, vec![place("terrain", 0.0), query()]);
        app.update();
        assert_eq!(heights(&answers[1]), want, "in the placement's frame");
        assert_eq!(
            heights(&step(&mut app, &mut link, query())),
            want,
            "after it"
        );
    }

    /// A creation that replaces a terrain placed in the same frame keeps the
    /// terrain's mesh file for the undo that brings it back.
    #[test]
    fn a_creation_replacing_a_terrain_in_its_frame_keeps_its_file() {
        let (mut app, mut link) = lone_boat("terrain-define-frame");
        app.world_mut()
            .resource_mut::<NextEntityId>()
            .ensure_at_least(3000);
        let name = "Terrain_3000";
        let define: DefineCreationCmd = serde_json::from_value(serde_json::json!({
            "name": "hill", "entities": [name], "replace": true,
        }))
        .unwrap();
        one_frame(
            &mut app,
            &mut link,
            vec![place("terrain", 0.0), GenCommand::DefineCreation(define)],
        );
        step(&mut app, &mut link, GenCommand::Undo);
        app.update();
        let we = record_named(&app, name);
        assert!(we.mesh_asset.is_some(), "{we:?}");
        assert!(runtime_of(&app, name).starts_with("Some"));
    }

    /// `gen_define_creation` with `replace` takes its members as the frame
    /// has them: one placed that frame with what it draws, one moved that
    /// frame where it now is, one moved out from under a listed entity
    /// that frame not at all, and one put under a listed entity that frame
    /// once; and its undo brings each back as it was.
    #[test]
    fn a_creation_takes_its_members_as_the_frame_has_them() {
        let mut v = Vec::new();
        let prim = |spec: serde_json::Value| {
            GenCommand::SpawnPrimitive(serde_json::from_value(spec).unwrap())
        };
        let define = |entities: &[&str]| {
            GenCommand::DefineCreation(
                serde_json::from_value(serde_json::json!({
                    "name": "thing", "entities": entities, "replace": true,
                }))
                .unwrap(),
            )
        };
        let spheres = |app: &mut App| {
            app.world_mut()
                .query::<&crate::gen3d::registry::ParametricShape>()
                .iter(app.world())
                .filter(|p| matches!(p.shape, wt::Shape::Sphere { .. }))
                .count()
        };
        let parent_of = |app: &App, name: &str| {
            live_named(app, name).and_then(|e| app.world().get::<ChildOf>(e).map(|c| c.parent()))
        };

        // Placed in the frame: drawn in the creation and after its undo.
        let (mut app, mut link) = lone_boat("define-placed-frame");
        one_frame(
            &mut app,
            &mut link,
            vec![
                prim(
                    serde_json::json!({"name": "A", "shape": "Sphere", "position": [3.0, 0.0, 0.0]}),
                ),
                define(&["A"]),
            ],
        );
        app.update();
        frame_chk!(
            v,
            spheres(&mut app) == 1,
            "placed: {} spheres in the creation",
            spheres(&mut app)
        );
        step(&mut app, &mut link, GenCommand::Undo);
        app.update();
        let shape = record_named(&app, "A").shape;
        frame_chk!(v, shape.is_some(), "placed: after the undo A has no shape");

        // Moved in the frame: where it now is, after the undo too.
        let (mut app, mut link) = lone_boat("define-moved-frame");
        step(
            &mut app,
            &mut link,
            prim(serde_json::json!({"name": "A", "shape": "Sphere", "position": [3.0, 0.0, 0.0]})),
        );
        one_frame(
            &mut app,
            &mut link,
            vec![
                modify("A", serde_json::json!({"position": [7.0, 0.0, 1.0]})),
                define(&["A"]),
            ],
        );
        step(&mut app, &mut link, GenCommand::Undo);
        app.update();
        let at = live_named(&app, "A")
            .and_then(|e| app.world().get::<Transform>(e))
            .map(|t| t.translation);
        frame_chk!(
            v,
            at == Some(Vec3::new(7.0, 0.0, 1.0)),
            "moved: after the undo A at {at:?}"
        );

        // Moved out from under a listed entity in the frame: not taken.
        let (mut app, mut link) = lone_boat("define-out-frame");
        step(
            &mut app,
            &mut link,
            prim(serde_json::json!({"name": "A", "shape": "Cuboid", "position": [0.0, 0.0, 0.0]})),
        );
        step(
            &mut app,
            &mut link,
            prim(
                serde_json::json!({"name": "B", "shape": "Sphere", "position": [3.0, 0.0, 0.0],
                                    "parent": "A"}),
            ),
        );
        let mut out = modify_cmd("B");
        out.parent = Some(None);
        let answers = frame_answers(
            &mut app,
            &mut link,
            vec![GenCommand::ModifyEntity(out), define(&["A"])],
        );
        app.update();
        let parts = match &answers[1] {
            GenResponse::CreationDefined { parts, .. } => parts.clone(),
            other => vec![format!("{other:?}")],
        };
        frame_chk!(
            v,
            !parts.contains(&"B".to_string()) && live_named(&app, "B").is_some(),
            "out: parts {parts:?}, B live {}",
            live_named(&app, "B").is_some()
        );
        frame_chk!(
            v,
            spheres(&mut app) == 1,
            "out: {} spheres",
            spheres(&mut app)
        );
        step(&mut app, &mut link, GenCommand::Undo);
        app.update();
        frame_chk!(
            v,
            live_named(&app, "B").is_some() && parent_of(&app, "B").is_none(),
            "out: after the undo B under {:?}",
            parent_of(&app, "B")
        );

        // Put under a listed entity in the frame: taken once, brought back.
        let (mut app, mut link) = lone_boat("define-in-frame");
        step(
            &mut app,
            &mut link,
            prim(serde_json::json!({"name": "A", "shape": "Cuboid", "position": [0.0, 0.0, 0.0]})),
        );
        step(
            &mut app,
            &mut link,
            prim(serde_json::json!({"name": "B", "shape": "Sphere", "position": [3.0, 0.0, 0.0]})),
        );
        let mut into = modify_cmd("B");
        into.parent = Some(Some("A".into()));
        let answers = frame_answers(
            &mut app,
            &mut link,
            vec![GenCommand::ModifyEntity(into), define(&["A"])],
        );
        app.update();
        let parts = match &answers[1] {
            GenResponse::CreationDefined { parts, .. } => parts.clone(),
            other => vec![format!("{other:?}")],
        };
        let named = app.world().resource::<NameRegistry>().contains_name("B");
        frame_chk!(
            v,
            parts.contains(&"B".to_string()) && !named,
            "in: parts {parts:?}, B still named {named}"
        );
        frame_chk!(
            v,
            spheres(&mut app) == 1,
            "in: {} spheres",
            spheres(&mut app)
        );
        step(&mut app, &mut link, GenCommand::Undo);
        app.update();
        let a = live_named(&app, "A");
        frame_chk!(
            v,
            a.is_some() && parent_of(&app, "B") == a,
            "in: after the undo B under {:?}, A is {a:?}",
            parent_of(&app, "B")
        );
        frame_done(v);
    }

    /// The role, tier and blockout region a terrain has as `(role, tier,
    /// region)`.
    fn marks_of(app: &App, name: &str) -> String {
        let Some(e) = live_named(app, name) else {
            return format!("'{name}' gone");
        };
        let w = app.world();
        format!(
            "{:?} {:?} {:?}",
            w.get::<crate::worldgen::SemanticRole>(e),
            w.get::<crate::worldgen::PlacementTier>(e),
            w.get::<crate::worldgen::BlockoutGenerated>(e)
                .map(|b| (b.region_id.clone(), b.pass.clone())),
        )
    }

    /// A blockout terrain whose delete is undone keeps its role, its tier
    /// and its region, so a bulk edit by role still finds it.
    #[test]
    fn an_undone_delete_keeps_the_role_tier_and_region() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("terrain-marks-delete");
        let spec: crate::worldgen::BlockoutSpec = serde_json::from_value(serde_json::json!({
            "terrain": {"terrain_type": "hills", "noise_seed": 5},
            "regions": [{"id": "a", "bounds": {"center": [0.0, 0.0], "size": [24.0, 24.0]}}],
        }))
        .unwrap();
        step(
            &mut app,
            &mut link,
            GenCommand::ApplyBlockout {
                spec,
                show_debug_volumes: false,
                generate_terrain: true,
                generate_paths: false,
            },
        );
        app.update();
        let name = first_named(&app, "blockout_terrain").expect("a terrain");
        step(
            &mut app,
            &mut link,
            GenCommand::SetTier {
                entity_name: name.clone(),
                tier: crate::worldgen::PlacementTier::Hero,
            },
        );
        app.update();
        let want = marks_of(&app, &name);
        assert!(want.contains("Ground") && want.contains("Hero"), "{want}");
        step(
            &mut app,
            &mut link,
            GenCommand::DeleteEntity { name: name.clone() },
        );
        step(&mut app, &mut link, GenCommand::Undo);
        app.update();
        let now = marks_of(&app, &name);
        frame_chk!(v, now == want, "after a delete's undo: {now}, not {want}");
        step(&mut app, &mut link, GenCommand::Redo);
        step(&mut app, &mut link, GenCommand::Undo);
        app.update();
        let now = marks_of(&app, &name);
        frame_chk!(v, now == want, "after its redo and undo: {now}, not {want}");
        step(
            &mut app,
            &mut link,
            GenCommand::DeleteBatch {
                names: vec![name.clone()],
                expected_revision: None,
            },
        );
        step(&mut app, &mut link, GenCommand::Undo);
        app.update();
        let now = marks_of(&app, &name);
        frame_chk!(
            v,
            now == want,
            "after a batch delete's undo: {now}, not {want}"
        );
        frame_done(v);
    }

    /// A primitive that follows the terrain still does after every respawn
    /// an undo or a redo makes of it.
    #[test]
    fn a_respawned_primitive_still_follows_the_terrain() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("follower-respawn");
        let mut check = |app: &mut App, when: &str| {
            app.update();
            let follows = live_named(app, "boat").is_some_and(|e| {
                app.world()
                    .get::<crate::terrain::TerrainFollower>(e)
                    .is_some()
            });
            frame_chk!(v, follows, "the boat {when} does not follow the terrain");
        };
        check(&mut app, "as spawned");
        step(
            &mut app,
            &mut link,
            modify("boat", serde_json::json!({"color": [0.2, 0.3, 0.4, 1.0]})),
        );
        step(&mut app, &mut link, GenCommand::Undo);
        check(&mut app, "after a recolour's undo");
        step(&mut app, &mut link, GenCommand::Redo);
        check(&mut app, "after a recolour's redo");
        step(
            &mut app,
            &mut link,
            GenCommand::DeleteEntity {
                name: "boat".into(),
            },
        );
        step(&mut app, &mut link, GenCommand::Undo);
        check(&mut app, "after a delete's undo");
        // Back to before the recolour, then before the spawn, and forward.
        step(&mut app, &mut link, GenCommand::Undo);
        step(&mut app, &mut link, GenCommand::Undo);
        step(&mut app, &mut link, GenCommand::Redo);
        check(&mut app, "after its spawn's undo and redo");
        frame_done(v);
    }

    /// A primitive `gen_spawn_batch` placed follows the terrain, and still
    /// does after the batch's undo and redo.
    #[test]
    fn a_batch_primitive_still_follows_the_terrain_after_its_redo() {
        let (mut app, mut link) = lone_boat("batch-follower");
        let rock: SpawnPrimitiveCmd = serde_json::from_value(serde_json::json!({
            "name": "rock", "shape": "Cuboid", "position": [4.0, 0.0, 0.0],
        }))
        .unwrap();
        step(
            &mut app,
            &mut link,
            GenCommand::SpawnBatch {
                entities: vec![rock],
                expected_revision: None,
            },
        );
        app.update();
        let follows = |app: &App| {
            live_named(app, "rock").map(|e| {
                app.world()
                    .get::<crate::terrain::TerrainFollower>(e)
                    .is_some()
            })
        };
        assert_eq!(follows(&app), Some(true), "as placed");
        step(&mut app, &mut link, GenCommand::Undo);
        step(&mut app, &mut link, GenCommand::Redo);
        app.update();
        assert_eq!(follows(&app), Some(true), "after the batch's undo and redo");
    }

    /// The other edits whose undo and redo respawn what a placing tool made
    /// keep it: a material edit that writes a new mesh file, a modify batch,
    /// a behavior added and removed, and a bulk recolour by role.
    #[test]
    fn every_edit_that_respawns_keeps_what_a_placing_tool_made() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("placed-runtime-edits");
        let name = answer_name(&step(&mut app, &mut link, place("terrain", 10.0))).unwrap();
        app.update();
        let want = runtime_of(&app, &name);
        let check = |v: &mut Vec<String>, app: &mut App, when: &str| {
            app.update();
            let now = runtime_of(app, &name);
            frame_chk!(v, now == want, "{when}: {now}, not {want}");
        };
        let undo_redo = |v: &mut Vec<String>, app: &mut App, link: &mut CommandLink, what: &str| {
            step(app, link, GenCommand::Undo);
            check(v, app, &format!("after {what}'s undo"));
            step(app, link, GenCommand::Redo);
            check(v, app, &format!("after {what}'s redo"));
        };
        step(
            &mut app,
            &mut link,
            modify(&name, serde_json::json!({"metallic": 0.7})),
        );
        undo_redo(&mut v, &mut app, &mut link, "a metallic edit");
        let item: ModifyEntityCmd = serde_json::from_value(
            serde_json::json!({"name": name.clone(), "position": [4.0, 0.0, 0.0]}),
        )
        .unwrap();
        let boat: ModifyEntityCmd = serde_json::from_value(
            serde_json::json!({"name": "boat", "position": [2.0, 1.0, 0.0]}),
        )
        .unwrap();
        step(
            &mut app,
            &mut link,
            GenCommand::ModifyBatch {
                entities: vec![item, boat],
                expected_revision: None,
            },
        );
        undo_redo(&mut v, &mut app, &mut link, "a modify batch");
        step(
            &mut app,
            &mut link,
            GenCommand::AddBehavior(AddBehaviorCmd {
                entity: name.clone(),
                behavior_id: None,
                behavior: BehaviorDef::Bob {
                    axis: [0.0, 1.0, 0.0],
                    amplitude: 0.5,
                    frequency: 1.0,
                    phase: 0.0,
                },
            }),
        );
        undo_redo(&mut v, &mut app, &mut link, "a behavior added");
        step(
            &mut app,
            &mut link,
            GenCommand::RemoveBehavior {
                entity: name.clone(),
                behavior_id: None,
            },
        );
        undo_redo(&mut v, &mut app, &mut link, "a behavior removed");
        step(
            &mut app,
            &mut link,
            GenCommand::SetRole {
                entity_name: name.clone(),
                role: crate::worldgen::SemanticRole::Ground,
            },
        );
        step(
            &mut app,
            &mut link,
            recolour_by(crate::worldgen::SemanticRole::Ground, [0.4, 0.3, 0.2, 1.0]),
        );
        undo_redo(&mut v, &mut app, &mut link, "a bulk recolour");
        frame_done(v);
    }

    /// What a placing tool made stays on it under a parent: through the
    /// reparent, and the parent's delete, move, batch delete and creation
    /// replace, each undone.
    #[test]
    fn what_a_placing_tool_made_stays_under_a_parent() {
        let mut v = Vec::new();
        for kind in ["terrain", "path", "foliage"] {
            let (mut app, mut link) = lone_boat(&format!("placed-runtime-group-{kind}"));
            let name = answer_name(&step(&mut app, &mut link, place(kind, 10.0))).unwrap();
            app.update();
            let want = runtime_of(&app, &name);
            let group: SpawnPrimitiveCmd =
                serde_json::from_value(serde_json::json!({"name": "grp", "shape": "Cuboid"}))
                    .unwrap();
            step(&mut app, &mut link, GenCommand::SpawnPrimitive(group));
            step(
                &mut app,
                &mut link,
                modify(&name, serde_json::json!({"parent": "grp"})),
            );
            let mut check = |app: &mut App, when: &str| {
                app.update();
                let now = runtime_of(app, &name);
                frame_chk!(v, now == want, "{kind} {when}: {now}, not {want}");
            };
            step(&mut app, &mut link, GenCommand::Undo);
            check(&mut app, "after the reparent's undo");
            step(&mut app, &mut link, GenCommand::Redo);
            check(&mut app, "after the reparent's redo");
            step(
                &mut app,
                &mut link,
                GenCommand::DeleteEntity { name: "grp".into() },
            );
            step(&mut app, &mut link, GenCommand::Undo);
            check(&mut app, "after the parent's delete undone");
            step(
                &mut app,
                &mut link,
                modify("grp", serde_json::json!({"position": [1.0, 0.0, 0.0]})),
            );
            step(&mut app, &mut link, GenCommand::Undo);
            check(&mut app, "after the parent's move undone");
            step(
                &mut app,
                &mut link,
                GenCommand::DeleteBatch {
                    names: vec!["grp".into(), name.clone()],
                    expected_revision: None,
                },
            );
            step(&mut app, &mut link, GenCommand::Undo);
            check(&mut app, "after a batch delete of both undone");
            let define: DefineCreationCmd = serde_json::from_value(serde_json::json!({
                "name": format!("group_{kind}"), "entities": ["grp"], "replace": true,
            }))
            .unwrap();
            step(&mut app, &mut link, GenCommand::DefineCreation(define));
            step(&mut app, &mut link, GenCommand::Undo);
            check(&mut app, "after the parent's creation replace undone");
        }
        frame_done(v);
    }

    /// A terrain with a side of 0, or one not finite, is refused with why.
    #[test]
    fn a_terrain_without_area_is_refused() {
        let (mut app, mut link) = lone_boat("terrain-zero-side");
        for size in [[0.0, 10.0], [10.0, 0.0], [-4.0, 10.0]] {
            let r = link.send(
                &mut app,
                GenCommand::AddTerrain(
                    serde_json::from_value(serde_json::json!({ "size": size })).unwrap(),
                ),
            );
            assert!(
                matches!(&r, GenResponse::Error { message } if message.contains("size")),
                "{size:?}: {r:?}"
            );
        }
    }
    /// The blockout's hilly terrain, its paths and the trees a region is
    /// populated with are mesh files too; the trees share one.
    #[test]
    fn the_blockout_writes_its_terrain_paths_and_trees_as_mesh_files() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("generated-blockout");
        let spec: crate::worldgen::BlockoutSpec = serde_json::from_value(serde_json::json!({
            "terrain": {"terrain_type": "hills", "noise_seed": 5},
            "regions": [
                {"id": "a", "bounds": {"center": [14.0, 0.0], "size": [24.0, 24.0]},
                 "decorative_density": 1.0},
                {"id": "b", "bounds": {"center": [-10.0, 0.0], "size": [8.0, 8.0]}},
            ],
            "paths": [{"from": "a", "to": "b"}],
        }))
        .unwrap();
        step(
            &mut app,
            &mut link,
            GenCommand::ApplyBlockout {
                spec,
                show_debug_volumes: false,
                generate_terrain: true,
                generate_paths: true,
            },
        );
        app.update();
        step(
            &mut app,
            &mut link,
            GenCommand::PopulateRegion {
                region_id: "a".into(),
                style_hint: None,
                replace_existing: false,
            },
        );
        app.update();
        let names: Vec<String> = app
            .world()
            .resource::<NameRegistry>()
            .all_names()
            .map(|(n, _)| n.to_string())
            .collect();
        let of = |prefix: &str| -> Vec<&String> {
            names.iter().filter(|n| n.starts_with(prefix)).collect()
        };
        let (terrain, paths, trees) = (
            of("blockout_terrain"),
            of("blockout_path"),
            of("blockout_foliage"),
        );
        frame_chk!(
            v,
            terrain.len() == 1 && !paths.is_empty() && trees.len() >= 2,
            "{names:?}"
        );
        for name in terrain.iter().chain(&paths).chain(&trees) {
            assert_placed_as_file(&mut v, &app, name, 1);
        }
        let tree_files: std::collections::HashSet<String> = trees
            .iter()
            .map(|n| record_named(&app, n).mesh_asset.unwrap().path)
            .collect();
        frame_chk!(
            v,
            tree_files.len() == 1,
            "the trees name {} files",
            tree_files.len()
        );
        // The blockout tools make no history entry of their own, so their
        // pieces respawn by a delete's undo and a move's.
        let terrain = terrain[0].clone();
        let tree = trees[0].clone();
        for name in [terrain, tree] {
            assert_respawns_from_its_file(&mut v, &mut app, &mut link, &name, false);
        }
        frame_done(v);
    }

    /// A terrain asked for at a resolution above 512 is placed at 512.
    #[test]
    fn a_terrain_resolution_is_capped_at_512() {
        let (mut app, mut link) = lone_boat("generated-cap");
        let r = step(
            &mut app,
            &mut link,
            GenCommand::AddTerrain(
                serde_json::from_value(serde_json::json!({
                    "size": [10.0, 10.0], "resolution": 2000, "seed": 1,
                }))
                .unwrap(),
            ),
        );
        let name = answer_name(&r).expect("placed");
        let e = live_named(&app, &name).unwrap();
        let resolution = app
            .world()
            .get::<crate::terrain::Terrain>(e)
            .map(|t| t.resolution);
        assert_eq!(resolution, Some(crate::terrain::MAX_RESOLUTION));
        let (_, bytes) = placed_file(&app, &name);
        assert_eq!(file_counts(&bytes).0, 513 * 513);
    }

    /// Water and flat terrain wider than the format lets a shape be (a
    /// half-extent of 200 m) are mesh files, so the saved world validates
    /// with no error; within it they stay planes.
    #[test]
    fn water_and_flat_terrain_over_400m_are_mesh_files() {
        let (mut app, mut link) = lone_boat("generated-wide");
        let water = |x: f32| {
            GenCommand::AddWater(
                serde_json::from_value(serde_json::json!({"size": [x, 50.0]})).unwrap(),
            )
        };
        let flat = |x: f32| {
            GenCommand::AddTerrain(
                serde_json::from_value(serde_json::json!({
                    "size": [50.0, x], "noise_type": "flat", "resolution": 4,
                }))
                .unwrap(),
            )
        };
        let wide_water = answer_name(&step(&mut app, &mut link, water(500.0))).unwrap();
        let wide_flat = answer_name(&step(&mut app, &mut link, flat(500.0))).unwrap();
        let small_water = answer_name(&step(&mut app, &mut link, water(400.0))).unwrap();
        let small_flat = answer_name(&step(&mut app, &mut link, flat(400.0))).unwrap();
        app.update();
        for name in [&wide_water, &wide_flat] {
            let we = record_named(&app, name);
            assert!(
                we.shape.is_none() && we.mesh_asset.is_some(),
                "{name}: {:?}",
                we.shape
            );
        }
        let we = record_named(&app, &wide_water);
        assert_eq!(we.behaviors.len(), 2, "the waves stay");
        assert!((we.transform.position[1] - 0.0).abs() < 1e-6);
        for name in [&small_water, &small_flat] {
            assert!(
                matches!(
                    record_named(&app, name).shape,
                    Some(wt::Shape::Plane { .. })
                ),
                "{name}"
            );
        }
        let resp = link.send(
            &mut app,
            GenCommand::SaveWorld(SaveWorldCmd {
                name: "wide".into(),
                description: None,
                path: None,
            }),
        );
        let GenResponse::WorldSaved { path, warnings, .. } = resp else {
            panic!("save: {resp:?}");
        };
        assert!(
            !warnings.iter().any(|w| w.contains("exceeds")),
            "{warnings:?}"
        );
        let text = std::fs::read_to_string(Path::new(&path).join("world.ron")).unwrap();
        let manifest: wt::WorldManifest = ron::from_str(&text).unwrap();
        let errors: Vec<_> = wt::validate_manifest(&manifest, &wt::WorldLimits::default())
            .into_iter()
            .filter(|i| i.severity == wt::Severity::Error)
            .map(|i| i.message)
            .collect();
        assert!(errors.is_empty(), "{errors:?}");
    }

    /// The errors the format finds in the world saved as `world`.
    fn saved_errors(app: &mut App, link: &mut CommandLink, world: &str) -> Vec<String> {
        let resp = link.send(
            app,
            GenCommand::SaveWorld(SaveWorldCmd {
                name: world.into(),
                description: None,
                path: None,
            }),
        );
        let GenResponse::WorldSaved { path, .. } = resp else {
            panic!("save: {resp:?}");
        };
        let text = std::fs::read_to_string(Path::new(&path).join("world.ron")).unwrap();
        let manifest: wt::WorldManifest = ron::from_str(&text).unwrap();
        wt::validate_manifest(&manifest, &wt::WorldLimits::default())
            .into_iter()
            .filter(|i| i.severity == wt::Severity::Error)
            .map(|i| i.message)
            .collect()
    }

    /// A blockout's region box, hero slot and flat terrain wider than a
    /// shape may be are mesh files, which its answer names, and so is a
    /// region added or resized that wide: the saved world validates.
    #[test]
    fn wide_blockout_boxes_are_mesh_files() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("blockout-wide");
        let spec: crate::worldgen::BlockoutSpec = serde_json::from_value(serde_json::json!({
            "terrain": {"terrain_type": "flat"},
            "regions": [
                {"id": "big", "bounds": {"center": [0.0, 0.0], "size": [500.0, 500.0]},
                 "hero_slots": [{"position": [0.0, 0.0, 0.0], "size": [450.0, 5.0, 5.0]}]},
                {"id": "small", "bounds": {"center": [0.0, 0.0], "size": [20.0, 20.0]}},
            ],
        }))
        .unwrap();
        let r = step(
            &mut app,
            &mut link,
            GenCommand::ApplyBlockout {
                spec,
                show_debug_volumes: true,
                generate_terrain: true,
                generate_paths: false,
            },
        );
        let notes = match &r {
            GenResponse::BlockoutApplied { notes, .. } => notes.join("; "),
            _ => String::new(),
        };
        for want in [
            "blockout_region_big",
            "blockout_hero_big",
            "blockout_terrain",
        ] {
            frame_chk!(v, notes.contains(want), "no note for {want}: {r:?}");
        }
        frame_chk!(
            v,
            !notes.contains("blockout_region_small"),
            "a small box is noted: {notes}"
        );
        let r = step(
            &mut app,
            &mut link,
            GenCommand::ModifyBlockout {
                action: BlockoutEditAction::AddRegion {
                    region: serde_json::from_value(serde_json::json!({
                        "id": "long", "bounds": {"center": [0.0, 0.0], "size": [600.0, 10.0]},
                    }))
                    .unwrap(),
                },
                auto_regenerate: false,
            },
        );
        frame_chk!(
            v,
            matches!(&r, GenResponse::BlockoutModified { notes, .. } if notes.len() == 1),
            "{r:?}"
        );
        let r = step(
            &mut app,
            &mut link,
            GenCommand::ModifyBlockout {
                action: BlockoutEditAction::ResizeRegion {
                    region_id: "small".into(),
                    center: [0.0, 0.0],
                    size: [450.0, 20.0],
                },
                auto_regenerate: false,
            },
        );
        frame_chk!(
            v,
            matches!(&r, GenResponse::BlockoutModified { notes, .. } if notes.len() == 1),
            "{r:?}"
        );
        app.update();
        for prefix in [
            "blockout_region_big",
            "blockout_hero_big",
            "blockout_region_long",
            "blockout_region_small",
        ] {
            let name = app
                .world()
                .resource::<NameRegistry>()
                .all_names()
                .map(|(n, _)| n.to_string())
                .find(|n| n.starts_with(prefix));
            let we = name.as_deref().map(|n| record_named(&app, n));
            frame_chk!(
                v,
                we.as_ref()
                    .is_some_and(|we| we.shape.is_none() && we.mesh_asset.is_some()),
                "{prefix}: {:?}",
                we.map(|we| we.shape)
            );
        }
        let errors = saved_errors(&mut app, &mut link, "blockout_wide");
        frame_chk!(v, errors.is_empty(), "{errors:?}");
        frame_done(v);
    }

    /// A blockout box drawn by a mesh file is still a marker a player
    /// walks through: nothing under it gets a collider.
    #[cfg(feature = "physics")]
    #[test]
    fn a_wide_blockout_box_has_no_collider() {
        let (mut app, mut link) = lone_boat("blockout-wide-no-collider");
        app.add_systems(
            Update,
            crate::physics::gltf_mesh_collider_system.after(process_gen_commands),
        );
        let spec: crate::worldgen::BlockoutSpec = serde_json::from_value(serde_json::json!({
            "terrain": {"terrain_type": "flat"},
            "regions": [{"id": "big", "bounds": {"center": [0.0, 0.0], "size": [500.0, 500.0]}}],
        }))
        .unwrap();
        step(
            &mut app,
            &mut link,
            GenCommand::ApplyBlockout {
                spec,
                show_debug_volumes: true,
                generate_terrain: false,
                generate_paths: false,
            },
        );
        app.update();
        app.update();
        let name = app
            .world()
            .resource::<NameRegistry>()
            .all_names()
            .map(|(n, _)| n.to_string())
            .find(|n| n.starts_with("blockout_region_big"))
            .unwrap();
        let root = live_named(&app, &name).unwrap();
        let mut stack = vec![root];
        let mut drawn = 0;
        while let Some(at) = stack.pop() {
            drawn += usize::from(app.world().get::<Mesh3d>(at).is_some());
            assert!(
                app.world().get::<avian3d::prelude::Collider>(at).is_none(),
                "{name} is solid"
            );
            stack.extend(app.world().get::<Children>(at).into_iter().flatten());
        }
        assert_eq!(drawn, 1, "the box is not drawn");
    }

    /// A world entity put under a wide blockout box is not the box: what
    /// draws it keeps its collider.
    #[cfg(feature = "physics")]
    #[test]
    fn a_mesh_under_a_wide_box_keeps_its_collider() {
        let (mut app, mut link) = lone_boat("blockout-wide-child-collider");
        app.add_systems(
            Update,
            crate::physics::gltf_mesh_collider_system.after(process_gen_commands),
        );
        let spec: crate::worldgen::BlockoutSpec = serde_json::from_value(serde_json::json!({
            "terrain": {"terrain_type": "flat"},
            "regions": [{"id": "big", "bounds": {"center": [0.0, 0.0], "size": [500.0, 500.0]}}],
        }))
        .unwrap();
        step(
            &mut app,
            &mut link,
            GenCommand::ApplyBlockout {
                spec,
                show_debug_volumes: true,
                generate_terrain: false,
                generate_paths: false,
            },
        );
        app.update();
        let name = app
            .world()
            .resource::<NameRegistry>()
            .all_names()
            .map(|(n, _)| n.to_string())
            .find(|n| n.starts_with("blockout_region_big"))
            .unwrap();
        let root = live_named(&app, &name).unwrap();
        // An imported scene under the box, as its loader spawns it.
        let world = app.world_mut();
        let cube = world
            .resource_mut::<Assets<Mesh>>()
            .add(Mesh::from(Cuboid::new(1.0, 1.0, 1.0)));
        let id = world.resource_mut::<NextEntityId>().alloc();
        let crate_root = world
            .spawn((
                Name::new("crate"),
                Transform::default(),
                GenEntity {
                    entity_type: GenEntityType::Mesh,
                    world_id: id,
                },
                ChildOf(root),
            ))
            .id();
        let node = world
            .spawn((Mesh3d(cube), Transform::default(), ChildOf(crate_root)))
            .id();
        world
            .resource_mut::<NameRegistry>()
            .insert_with_id("crate".into(), crate_root, id);
        app.update();
        assert!(
            app.world()
                .get::<avian3d::prelude::Collider>(node)
                .is_some(),
            "the crate under the box has no collider"
        );
    }

    /// The name of the entity whose name starts with `prefix`.
    fn named_like(app: &App, prefix: &str) -> Option<String> {
        app.world()
            .resource::<NameRegistry>()
            .all_names()
            .map(|(n, _)| n.to_string())
            .find(|n| n.starts_with(prefix))
    }

    /// A region box resized across 400 m, either way, is placed again
    /// under its id and name, and what is named under it stays, under it;
    /// the registry names nothing dead.
    #[test]
    fn a_resized_box_keeps_what_is_under_it() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("blockout-resize-children");
        let spec: crate::worldgen::BlockoutSpec = serde_json::from_value(serde_json::json!({
            "terrain": {"terrain_type": "flat"},
            "regions": [{"id": "r", "bounds": {"center": [50.0, 0.0], "size": [20.0, 20.0]}}],
        }))
        .unwrap();
        step(
            &mut app,
            &mut link,
            GenCommand::ApplyBlockout {
                spec,
                show_debug_volumes: true,
                generate_terrain: false,
                generate_paths: false,
            },
        );
        app.update();
        let name = named_like(&app, "blockout_region_r_").expect("region r's box");
        let id = record_named(&app, &name).id;
        step(
            &mut app,
            &mut link,
            GenCommand::SpawnPrimitive(spawn_cmd("flag", None)),
        );
        let reparent = serde_json::json!({"name": "flag", "parent": name});
        step(
            &mut app,
            &mut link,
            GenCommand::ModifyEntity(serde_json::from_value(reparent).unwrap()),
        );
        app.update();
        for (x, wide) in [(450.0f32, true), (20.0, false)] {
            let r = step(
                &mut app,
                &mut link,
                GenCommand::ModifyBlockout {
                    action: BlockoutEditAction::ResizeRegion {
                        region_id: "r".into(),
                        center: [50.0, 0.0],
                        size: [x, 20.0],
                    },
                    auto_regenerate: false,
                },
            );
            frame_chk!(
                v,
                matches!(&r, GenResponse::BlockoutModified { .. }),
                "{x}: {r:?}"
            );
            app.update();
            let Some(e) = live_named(&app, &name) else {
                v.push(format!("{x}: no live '{name}'"));
                continue;
            };
            let we = record_named(&app, &name);
            frame_chk!(v, we.id == id, "{x}: id {:?} -> {:?}", id, we.id);
            frame_chk!(
                v,
                we.mesh_asset.is_some() == wide,
                "{x}: mesh {:?}",
                we.mesh_asset
            );
            let flag = live_named(&app, "flag");
            frame_chk!(v, flag.is_some(), "{x}: the flag under the box is gone");
            if let Some(f) = flag {
                frame_chk!(
                    v,
                    app.world().get::<ChildOf>(f).map(|c| c.parent()) == Some(e),
                    "{x}: the flag is not under the box"
                );
                frame_chk!(
                    v,
                    record_named(&app, "flag").parent == Some(id),
                    "{x}: the flag's record names {:?}",
                    record_named(&app, "flag").parent
                );
            }
            let dead: Vec<String> = app
                .world()
                .resource::<NameRegistry>()
                .all_names()
                .filter(|(_, e)| app.world().get_entity(*e).is_err())
                .map(|(n, _)| n.to_string())
                .collect();
            frame_chk!(v, dead.is_empty(), "{x}: the registry names dead {dead:?}");
        }
        frame_done(v);
    }

    /// A region box resized across 400 m keeps the role, the tier and the
    /// parent it was given.
    #[test]
    fn a_resized_box_keeps_its_role_tier_and_parent() {
        use crate::worldgen::{PlacementTier, SemanticRole};
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("blockout-resize-marks");
        let spec: crate::worldgen::BlockoutSpec = serde_json::from_value(serde_json::json!({
            "terrain": {"terrain_type": "flat"},
            "regions": [{"id": "r", "bounds": {"center": [0.0, 0.0], "size": [20.0, 20.0]}}],
        }))
        .unwrap();
        step(
            &mut app,
            &mut link,
            GenCommand::ApplyBlockout {
                spec,
                show_debug_volumes: true,
                generate_terrain: false,
                generate_paths: false,
            },
        );
        app.update();
        let name = named_like(&app, "blockout_region_r_").expect("region r's box");
        step(
            &mut app,
            &mut link,
            GenCommand::SpawnPrimitive(spawn_cmd("site", None)),
        );
        let reparent = serde_json::json!({"name": name, "parent": "site"});
        step(
            &mut app,
            &mut link,
            GenCommand::ModifyEntity(serde_json::from_value(reparent).unwrap()),
        );
        step(
            &mut app,
            &mut link,
            GenCommand::SetRole {
                entity_name: name.clone(),
                role: SemanticRole::Structure,
            },
        );
        step(
            &mut app,
            &mut link,
            GenCommand::SetTier {
                entity_name: name.clone(),
                tier: PlacementTier::Hero,
            },
        );
        app.update();
        let site_id = record_named(&app, "site").id;
        for x in [450.0f32, 20.0] {
            step(
                &mut app,
                &mut link,
                GenCommand::ModifyBlockout {
                    action: BlockoutEditAction::ResizeRegion {
                        region_id: "r".into(),
                        center: [0.0, 0.0],
                        size: [x, 20.0],
                    },
                    auto_regenerate: false,
                },
            );
            app.update();
            let Some(e) = live_named(&app, &name) else {
                v.push(format!("{x}: no live '{name}'"));
                continue;
            };
            let role = app.world().get::<SemanticRole>(e).copied();
            let tier = app.world().get::<PlacementTier>(e).copied();
            frame_chk!(
                v,
                role == Some(SemanticRole::Structure),
                "{x}: role {role:?}"
            );
            frame_chk!(v, tier == Some(PlacementTier::Hero), "{x}: tier {tier:?}");
            let site = live_named(&app, "site");
            frame_chk!(
                v,
                app.world().get::<ChildOf>(e).map(|c| c.parent()) == site,
                "{x}: the box is not under the site"
            );
            frame_chk!(
                v,
                record_named(&app, &name).parent == Some(site_id),
                "{x}: the box's record names {:?}",
                record_named(&app, &name).parent
            );
        }
        frame_done(v);
    }

    /// Put a file where the mesh store's folder should be, so nothing can
    /// be stored; the guard takes it away again.
    struct BlockedStore(std::path::PathBuf);

    impl BlockedStore {
        fn new(app: &App) -> Self {
            let workspace = app.world().resource::<GenWorkspace>().path.clone();
            let store = mesh_store_dir(&workspace);
            let _ = std::fs::remove_dir_all(&store);
            std::fs::create_dir_all(store.parent().unwrap()).unwrap();
            std::fs::write(&store, b"not a folder").unwrap();
            Self(store)
        }
    }

    impl Drop for BlockedStore {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// A blockout whose wide box or hero slot cannot be stored stops there
    /// and says how many entities it placed before it, which stay.
    #[test]
    fn a_blockout_stopped_by_its_store_says_what_it_placed() {
        for (case, regions, want) in [
            (
                "region",
                serde_json::json!([
                    {"id": "small", "bounds": {"center": [0.0, 0.0], "size": [20.0, 20.0]}},
                    {"id": "big", "bounds": {"center": [0.0, 0.0], "size": [500.0, 500.0]}},
                ]),
                "Blockout stopped at region 'big'",
            ),
            (
                "hero",
                serde_json::json!([
                    {"id": "small", "bounds": {"center": [0.0, 0.0], "size": [20.0, 20.0]},
                     "hero_slots": [{"position": [0.0, 0.0, 0.0], "size": [450.0, 5.0, 5.0]}]},
                ]),
                "Blockout stopped at a hero slot of region 'small'",
            ),
        ] {
            let (mut app, mut link) = lone_boat(&format!("blockout-stopped-{case}"));
            let spec: crate::worldgen::BlockoutSpec = serde_json::from_value(serde_json::json!({
                "terrain": {"terrain_type": "flat"},
                "regions": regions,
            }))
            .unwrap();
            let blocked = BlockedStore::new(&app);
            let r = link.send(
                &mut app,
                GenCommand::ApplyBlockout {
                    spec,
                    show_debug_volumes: true,
                    generate_terrain: false,
                    generate_paths: false,
                },
            );
            drop(blocked);
            let GenResponse::Error { message } = &r else {
                panic!("{case}: {r:?}");
            };
            assert!(message.starts_with(want), "{case}: {message}");
            assert!(
                message.ends_with("1 entities were placed before it"),
                "{case}: {message}"
            );
            app.update();
            assert!(
                named_like(&app, "blockout_region_small").is_some(),
                "{case}: the small box is gone"
            );
        }
    }

    /// A resize whose box cannot be stored leaves the region as it was:
    /// its box and its bounds, and says so.
    #[test]
    fn a_resize_whose_box_cannot_be_placed_leaves_the_region() {
        let (mut app, mut link) = lone_boat("blockout-resize-blocked");
        let spec: crate::worldgen::BlockoutSpec = serde_json::from_value(serde_json::json!({
            "terrain": {"terrain_type": "flat"},
            "regions": [{"id": "r", "bounds": {"center": [0.0, 0.0], "size": [20.0, 20.0]}}],
        }))
        .unwrap();
        step(
            &mut app,
            &mut link,
            GenCommand::ApplyBlockout {
                spec,
                show_debug_volumes: true,
                generate_terrain: false,
                generate_paths: false,
            },
        );
        app.update();
        let name = named_like(&app, "blockout_region_r_").expect("region r's box");
        let blocked = BlockedStore::new(&app);
        let r = link.send(
            &mut app,
            GenCommand::ModifyBlockout {
                action: BlockoutEditAction::ResizeRegion {
                    region_id: "r".into(),
                    center: [0.0, 0.0],
                    size: [450.0, 20.0],
                },
                auto_regenerate: false,
            },
        );
        drop(blocked);
        let GenResponse::Error { message } = &r else {
            panic!("{r:?}");
        };
        assert!(
            message.starts_with("Region 'r' not resized: its box could not be placed"),
            "{message}"
        );
        assert!(!message.contains("resized without"), "{message}");
        app.update();
        assert!(live_named(&app, &name).is_some(), "the old box is gone");
        assert!(matches!(
            record_named(&app, &name).shape,
            Some(wt::Shape::Cuboid { .. })
        ));
        let spec = &app
            .world()
            .resource::<crate::worldgen::CurrentBlockout>()
            .spec;
        let r = spec.regions.iter().find(|r| r.id == "r").unwrap();
        assert_eq!(r.bounds.size, [20.0, 20.0]);
    }

    /// Water's opacity is within 0..1 whether it is a plane or a mesh
    /// file.
    #[test]
    fn water_opacity_is_clamped_as_a_plane_too() {
        let (mut app, mut link) = lone_boat("water-opacity");
        let r = step(
            &mut app,
            &mut link,
            GenCommand::AddWater(
                serde_json::from_value(serde_json::json!({"size": [50.0, 50.0], "opacity": 1.5}))
                    .unwrap(),
            ),
        );
        let name = answer_name(&r).unwrap();
        app.update();
        let alpha = record_named(&app, &name).material.unwrap().color[3];
        assert!((0.0..=1.0).contains(&alpha), "{alpha}");
    }

    /// A screenshot's glow on a drawn node comes off even when a recolour
    /// replaced the glowing copy before the capture: the replacement keeps
    /// the node's own emissive, not the glow it was copied from.
    #[test]
    fn a_screenshot_glow_comes_off_a_replaced_material() {
        use bevy::ecs::system::RunSystemOnce;
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<StandardMaterial>();
        let glow = LinearRgba::new(3.0, 0.0, 0.0, 1.0);
        let (original, copy, replacement) = {
            let mut m = app.world_mut().resource_mut::<Assets<StandardMaterial>>();
            let original = m.add(StandardMaterial::default());
            let copy = m.add(StandardMaterial {
                emissive: glow,
                ..default()
            });
            let replacement = m.add(StandardMaterial {
                base_color: Color::srgb(0.0, 1.0, 0.0),
                emissive: glow,
                ..default()
            });
            (original, copy, replacement)
        };
        let node = app
            .world_mut()
            .spawn(MeshMaterial3d(replacement.clone()))
            .id();
        let lit = ScreenshotGlow {
            root: None,
            nodes: vec![(node, original.clone(), copy.id(), LinearRgba::BLACK)],
        };
        app.world_mut()
            .run_system_once(
                move |handles: Query<&MeshMaterial3d<StandardMaterial>>,
                      mut materials: ResMut<Assets<StandardMaterial>>,
                      mut cameras: Query<&mut Transform, With<Camera>>,
                      mut commands: Commands| {
                    restore_screenshot_view(
                        &lit,
                        None,
                        &handles,
                        &mut materials,
                        &mut cameras,
                        &mut commands,
                    );
                },
            )
            .unwrap();
        let m = app.world().resource::<Assets<StandardMaterial>>();
        assert_eq!(m.get(&replacement).unwrap().emissive, LinearRgba::BLACK);
    }

    /// A terrain asked for at resolution 0 is placed at 1: one cell, four
    /// vertices, and positions with bounds a reader accepts.
    #[test]
    fn a_terrain_resolution_is_at_least_1() {
        let (mut app, mut link) = lone_boat("generated-floor");
        let r = step(
            &mut app,
            &mut link,
            GenCommand::AddTerrain(
                serde_json::from_value(serde_json::json!({
                    "size": [10.0, 10.0], "resolution": 0, "seed": 1,
                }))
                .unwrap(),
            ),
        );
        let name = answer_name(&r).expect("placed");
        let (_, bytes) = placed_file(&app, &name);
        assert_eq!(file_counts(&bytes).0, 4);
        let root = super::super::mesh_file::glb_json(&bytes).unwrap();
        let pos = &root["accessors"][0];
        for k in ["min", "max"] {
            let finite = pos[k]
                .as_array()
                .unwrap()
                .iter()
                .all(|v| v.as_f64().is_some_and(|x| x.abs() < 1e6));
            assert!(finite, "{k}: {}", pos[k]);
        }
    }

    /// A placing tool whose file cannot be stored places nothing and says
    /// why.
    #[test]
    fn a_mesh_file_that_cannot_be_stored_places_nothing() {
        let (mut app, mut link) = lone_boat("generated-unwritable");
        let workspace = app.world().resource::<GenWorkspace>().path.clone();
        let store = mesh_store_dir(&workspace);
        let _ = std::fs::remove_dir_all(&store);
        std::fs::create_dir_all(store.parent().unwrap()).unwrap();
        // A file where the store's folder should be.
        std::fs::write(&store, b"not a folder").unwrap();
        let before = app.world().resource::<NameRegistry>().all_names().count();
        let r = link.send(&mut app, place("terrain", 0.0));
        let _ = std::fs::remove_file(&store);
        assert!(
            matches!(&r, GenResponse::Error { message } if message.contains("mesh file")),
            "{r:?}"
        );
        assert_eq!(
            app.world().resource::<NameRegistry>().all_names().count(),
            before
        );
    }

    /// A raw mesh whose material asks for more than a file can hold is
    /// placed, and its answer says what was kept as what.
    #[test]
    fn a_raw_mesh_answer_names_what_its_file_dropped() {
        let (mut app, mut link) = lone_boat("generated-dropped");
        let raw: RawMeshCmd = serde_json::from_value(serde_json::json!({
            "name": "glow",
            "vertices": [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            "indices": [0, 1, 2],
            "alpha_mode": "add",
            "reflectance": 0.9,
        }))
        .unwrap();
        let r = step(&mut app, &mut link, GenCommand::SpawnMesh(raw));
        let GenResponse::MeshSpawned { notes, .. } = &r else {
            panic!("{r:?}");
        };
        assert!(notes.iter().any(|n| n.contains("'add'")), "{notes:?}");
        assert!(notes.iter().any(|n| n.contains("0.9")), "{notes:?}");
    }

    /// A creation made of a terrain keeps its mesh file in its part, and an
    /// instance of it loads that file.
    #[test]
    fn a_creation_of_a_terrain_keeps_its_mesh_file() {
        let (mut app, mut link) = lone_boat("generated-creation");
        let r = step(&mut app, &mut link, place("terrain", 0.0));
        let name = answer_name(&r).expect("placed");
        let (mesh, _) = placed_file(&app, &name);
        let define: DefineCreationCmd = serde_json::from_value(serde_json::json!({
            "name": "hill", "entities": [name], "replace": true,
        }))
        .unwrap();
        let r = step(&mut app, &mut link, GenCommand::DefineCreation(define));
        let GenResponse::CreationDefined { instance, .. } = &r else {
            panic!("{r:?}");
        };
        let instance = instance.clone().expect("an instance");
        app.update();
        let workspace = app.world().resource::<GenWorkspace>().path.clone();
        let file = mesh_store_dir(&workspace).join(&mesh.path);
        let loading: Vec<Entity> = queued_loads(&app)
            .iter()
            .filter(|(_, p)| {
                p.trim_start_matches('/') == file.to_string_lossy().trim_start_matches('/')
            })
            .filter_map(|(t, _)| *t)
            .collect();
        assert!(
            !loading.is_empty(),
            "instance '{instance}': {:?}",
            queued_loads(&app)
        );
    }

    // A save carries the mesh files its world and its history name.

    /// Every mesh reference an edit names, op and inverse, through batches.
    fn op_mesh_refs(op: &wt::EditOp, out: &mut Vec<wt::MeshAssetRef>) {
        match op {
            wt::EditOp::SpawnEntity { entity } => out.extend(entity.mesh_asset.clone()),
            wt::EditOp::ModifyEntity { patch, .. } => {
                if let Some(Some(mesh)) = &patch.mesh_asset {
                    out.push(mesh.clone());
                }
            }
            wt::EditOp::ModifyWorld { patch } => out.extend(
                patch
                    .creations
                    .iter()
                    .flatten()
                    .flat_map(|c| &c.parts)
                    .filter_map(|p| p.mesh_asset.clone()),
            ),
            wt::EditOp::Batch { ops } => ops.iter().for_each(|o| op_mesh_refs(o, out)),
            _ => {}
        }
    }

    /// The mesh references of a saved world: its entities and creations'
    /// parts (`true`, which must record a digest), then every op and inverse
    /// in its history (`false`).
    fn saved_mesh_refs(world: &Path) -> Vec<(wt::MeshAssetRef, bool)> {
        let text = std::fs::read_to_string(world.join("world.ron")).unwrap();
        let manifest: wt::WorldManifest = ron::from_str(&text).unwrap();
        let mut refs: Vec<(wt::MeshAssetRef, bool)> = manifest
            .entities
            .iter()
            .chain(manifest.creations.iter().flat_map(|c| &c.parts))
            .filter_map(|e| e.mesh_asset.clone())
            .map(|m| (m, true))
            .collect();
        let history = std::fs::read_to_string(world.join("history.jsonl")).unwrap_or_default();
        for line in history.lines().filter(|l| !l.starts_with("{\"_cursor\"")) {
            let edit: wt::WorldEdit = serde_json::from_str(line).unwrap();
            let mut found = Vec::new();
            op_mesh_refs(&edit.op, &mut found);
            op_mesh_refs(&edit.inverse, &mut found);
            refs.extend(found.into_iter().map(|m| (m, false)));
        }
        refs
    }

    /// Every mesh reference a saved world and its history hold is a flat,
    /// hash-named file in its `assets/`, whose bytes have the digest its
    /// name and its record say; and nothing went under `assets/meshes/`.
    fn assert_assets_conform(world: &Path) {
        use super::super::mesh_file;
        for (mesh, in_world) in saved_mesh_refs(world) {
            let r = mesh.path.as_str();
            assert!(!r.is_empty(), "an empty reference");
            assert!(
                !r.starts_with('/') && !r.contains('\\') && !r.contains(':'),
                "'{r}' is not a relative path"
            );
            assert!(
                r.split('/').all(|s| !s.is_empty() && s != "." && s != ".."),
                "'{r}' has an empty, '.' or '..' segment"
            );
            assert!(!r.starts_with("assets/"), "'{r}' names the assets folder");
            assert!(
                mesh_file::is_hash_named(r) && !r.contains('/'),
                "'{r}' is not hash-named and flat"
            );
            let bytes = std::fs::read(world.join("assets").join(r))
                .unwrap_or_else(|e| panic!("'{r}' is not in the world's assets/: {e}"));
            let digest = mesh_file::sha256_hex(&bytes);
            assert_eq!(
                mesh_file::digest_of(r),
                Some(digest.as_str()),
                "'{r}': its bytes"
            );
            match &mesh.sha256 {
                Some(s) => assert_eq!(*s, digest, "'{r}': its recorded digest"),
                None => assert!(!in_world, "'{r}' saved with no digest"),
            }
        }
        let meshes = world.join("assets").join("meshes");
        let copied: Vec<_> = std::fs::read_dir(&meshes)
            .map(|d| d.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        assert!(copied.is_empty(), "copied under assets/meshes/: {copied:?}");
    }

    /// A save copies into the world every mesh file its entities and its
    /// history name, an undone placement's too, under its own name; the
    /// world loads and undoes from those copies with the store gone.
    #[test]
    fn a_saved_world_carries_its_mesh_files() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("carry-files");
        let mut names = Vec::new();
        for kind in ["terrain", "path", "foliage"] {
            names.push(answer_name(&step(&mut app, &mut link, place(kind, 10.0))).unwrap());
        }
        // A path placed and undone: only the history's redo names its file.
        let undone = answer_name(&step(&mut app, &mut link, place("path", 30.0))).unwrap();
        let undone_file = record_named(&app, &undone).mesh_asset.unwrap().path;
        step(&mut app, &mut link, GenCommand::Undo);
        let files: Vec<String> = names
            .iter()
            .map(|n| record_named(&app, n).mesh_asset.unwrap().path)
            .collect();

        let resp = link.send(
            &mut app,
            GenCommand::SaveWorld(SaveWorldCmd {
                name: "carry_files".into(),
                description: None,
                path: None,
            }),
        );
        let GenResponse::WorldSaved { path, warnings, .. } = resp else {
            panic!("save: {resp:?}");
        };
        let world = PathBuf::from(path);
        frame_chk!(v, warnings.is_empty(), "{warnings:?}");
        assert_assets_conform(&world);
        for file in files.iter().chain([&undone_file]) {
            frame_chk!(
                v,
                world.join("assets").join(file).is_file(),
                "{file} not carried"
            );
        }
        let text = std::fs::read_to_string(world.join("world.ron")).unwrap();
        for file in &files {
            frame_chk!(
                v,
                text.contains(&format!("\"{file}\"")),
                "world.ron does not name {file}"
            );
        }

        // With the store gone, the world draws from its own copies.
        let workspace = app.world().resource::<GenWorkspace>().path.clone();
        std::fs::remove_dir_all(mesh_store_dir(&workspace)).unwrap();
        link.send(
            &mut app,
            GenCommand::ClearScene {
                keep_camera: true,
                keep_lights: true,
            },
        );
        let resp = link.send(
            &mut app,
            GenCommand::LoadWorld {
                path: world.to_string_lossy().into_owned(),
                clear: true,
            },
        );
        frame_chk!(
            v,
            matches!(resp, GenResponse::WorldLoaded { .. }),
            "{resp:?}"
        );
        app.update();
        for (name, file) in names.iter().zip(&files) {
            let e = live_named(&app, name).unwrap();
            frame_chk!(
                v,
                loads_from(&app, e, &world.join("assets").join(file)),
                "'{name}' on load: {:?}",
                queued_loads(&app)
            );
        }
        // The history came back with it: a redo respawns the undone path
        // from the world's copy.
        step(&mut app, &mut link, GenCommand::Redo);
        app.update();
        let e = live_named(&app, &undone).expect("the undone path, redone");
        frame_chk!(
            v,
            loads_from(&app, e, &world.join("assets").join(&undone_file)),
            "the redo: {:?}",
            queued_loads(&app)
        );
        frame_done(v);
    }

    /// A redo tail a new edit cut is not carried by the next save.
    #[test]
    fn a_cut_redo_tail_is_not_carried() {
        let (mut app, mut link) = lone_boat("carry-cut");
        let cut = answer_name(&step(&mut app, &mut link, place("path", 30.0))).unwrap();
        let cut_file = record_named(&app, &cut).mesh_asset.unwrap().path;
        step(&mut app, &mut link, GenCommand::Undo);
        let kept = answer_name(&step(&mut app, &mut link, place("terrain", 0.0))).unwrap();
        let kept_file = record_named(&app, &kept).mesh_asset.unwrap().path;
        let world = save_clear_load(&mut app, &mut link, "carry_cut");
        assert_assets_conform(&world);
        assert!(world.join("assets").join(&kept_file).is_file());
        assert!(
            !world.join("assets").join(&cut_file).exists(),
            "the cut path's file was carried"
        );
    }

    /// A mesh file the save cannot find anywhere is named in a warning.
    #[test]
    fn a_save_warns_of_a_mesh_file_it_cannot_find() {
        let (mut app, mut link) = lone_boat("carry-missing");
        let name = answer_name(&step(&mut app, &mut link, place("terrain", 0.0))).unwrap();
        let file = record_named(&app, &name).mesh_asset.unwrap().path;
        let workspace = app.world().resource::<GenWorkspace>().path.clone();
        std::fs::remove_file(mesh_store_dir(&workspace).join(&file)).unwrap();
        let warnings = save_warnings(&mut app, &mut link, "carry_missing");
        assert!(warnings.iter().any(|w| w.contains(&file)), "{warnings:?}");
    }

    // A material edit on a mesh file's entity: an override, or a new file.

    /// `gen_modify_entity` on `name` with `fields` besides its name.
    fn modify(name: &str, fields: serde_json::Value) -> GenCommand {
        let mut v = fields;
        v["name"] = serde_json::json!(name);
        GenCommand::ModifyEntity(serde_json::from_value(v).unwrap())
    }

    /// A terrain placed as a mesh file: its name and its reference.
    fn placed_terrain(app: &mut App, link: &mut CommandLink) -> (String, wt::MeshAssetRef) {
        let name = answer_name(&step(app, link, place("terrain", 0.0))).unwrap();
        app.update();
        let mesh = record_named(app, &name).mesh_asset.unwrap();
        (name, mesh)
    }

    /// A colour edit is an override on the file's node: the record keeps
    /// its file and has no material, no file is written, and undo and redo
    /// take the override away and back.
    #[test]
    fn a_colour_edit_on_a_mesh_file_is_an_override() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("edit-colour");
        let (name, mesh) = placed_terrain(&mut app, &mut link);
        let files = store_files(&app);
        let red = [1.0, 0.0, 0.0, 1.0];
        step(
            &mut app,
            &mut link,
            modify(&name, serde_json::json!({"color": red})),
        );
        app.update();
        let want = vec![wt::NodeOverride {
            node: "mesh".into(),
            visible: None,
            color: Some(red),
        }];
        let record = record_named(&app, &name);
        let now = record.mesh_asset.clone().unwrap();
        frame_chk!(
            v,
            now.path == mesh.path && now.sha256 == mesh.sha256,
            "{now:?}"
        );
        frame_chk!(v, now.node_overrides == want, "{:?}", now.node_overrides);
        frame_chk!(v, record.material.is_none(), "{:?}", record.material);
        frame_chk!(v, store_files(&app) == files, "a file was written");
        let e = live_named(&app, &name).unwrap();
        frame_chk!(
            v,
            app.world()
                .get::<GltfSource>(e)
                .is_some_and(|g| g.node_overrides == want),
            "{:?}",
            app.world().get::<GltfSource>(e)
        );
        frame_chk!(
            v,
            app.world()
                .get::<MeshMaterial3d<StandardMaterial>>(e)
                .is_none(),
            "a material on the root"
        );
        let info = step(
            &mut app,
            &mut link,
            GenCommand::EntityInfo { name: name.clone() },
        );
        frame_chk!(
            v,
            matches!(&info, GenResponse::EntityInfo(i) if i.color == Some(red)
                && i.mesh_asset.as_deref() == Some(mesh.path.as_str())),
            "{info:?}"
        );

        step(&mut app, &mut link, GenCommand::Undo);
        app.update();
        let undone = record_named(&app, &name).mesh_asset.unwrap();
        frame_chk!(v, undone.node_overrides.is_empty(), "{undone:?}");
        step(&mut app, &mut link, GenCommand::Redo);
        app.update();
        let redone = record_named(&app, &name).mesh_asset.unwrap();
        frame_chk!(v, redone.node_overrides == want, "{redone:?}");
        frame_chk!(v, store_files(&app) == files, "undo or redo wrote a file");
        frame_done(v);
    }

    /// A roughness edit writes one new file whose geometry is the old one's
    /// byte for byte; the entity names it and loads it, the old file stays,
    /// and an undo names the old one again.
    #[test]
    fn a_roughness_edit_writes_one_new_file() {
        use super::super::mesh_file;
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("edit-roughness");
        let (name, mesh) = placed_terrain(&mut app, &mut link);
        let files = store_files(&app);
        step(
            &mut app,
            &mut link,
            modify(&name, serde_json::json!({"roughness": 0.2})),
        );
        app.update();
        let after = store_files(&app);
        frame_chk!(v, after.len() == files.len() + 1, "{files:?} → {after:?}");
        let record = record_named(&app, &name);
        let now = record.mesh_asset.clone().unwrap();
        frame_chk!(v, now.path != mesh.path, "the same file");
        frame_chk!(v, record.material.is_none(), "{:?}", record.material);
        let workspace = app.world().resource::<GenWorkspace>().path.clone();
        let store = mesh_store_dir(&workspace);
        let old = std::fs::read(store.join(&mesh.path)).unwrap();
        let new = std::fs::read(store.join(&now.path)).unwrap();
        frame_chk!(
            v,
            Some(mesh_file::sha256_hex(&new).as_str()) == now.sha256.as_deref(),
            "the new file's digest"
        );
        frame_chk!(
            v,
            mesh_file::split_glb(&old).map(|s| s.1) == mesh_file::split_glb(&new).map(|s| s.1),
            "the binary chunk changed"
        );
        let material =
            mesh_file::material_from_json(&mesh_file::glb_json(&new).unwrap()["materials"][0]);
        frame_chk!(
            v,
            (material.roughness - 0.2).abs().total_cmp(&1e-6).is_lt(),
            "{material:?}"
        );
        let e = live_named(&app, &name).unwrap();
        frame_chk!(
            v,
            loads_from(&app, e, &store.join(&now.path)),
            "{:?}",
            queued_loads(&app)
        );
        frame_chk!(
            v,
            app.world()
                .get::<GltfSource>(e)
                .is_some_and(|g| g.path == now.path),
            "{:?}",
            app.world().get::<GltfSource>(e)
        );

        step(&mut app, &mut link, GenCommand::Undo);
        app.update();
        let undone = record_named(&app, &name).mesh_asset.unwrap();
        frame_chk!(v, undone.path == mesh.path, "{undone:?}");
        frame_chk!(v, store.join(&mesh.path).is_file(), "the old file went");
        frame_done(v);
    }

    /// A colour edited with the roughness goes into the new file, not an
    /// override, and replaces an override the entity had.
    #[test]
    fn a_colour_with_roughness_goes_into_the_new_file() {
        use super::super::mesh_file;
        let (mut app, mut link) = lone_boat("edit-colour-roughness");
        let (name, _) = placed_terrain(&mut app, &mut link);
        step(
            &mut app,
            &mut link,
            modify(&name, serde_json::json!({"color": [0.0, 0.0, 1.0, 1.0]})),
        );
        step(
            &mut app,
            &mut link,
            modify(
                &name,
                serde_json::json!({"color": [1.0, 0.0, 0.0, 1.0], "roughness": 0.3}),
            ),
        );
        let now = record_named(&app, &name).mesh_asset.unwrap();
        assert!(
            now.node_overrides.iter().all(|o| o.color.is_none()),
            "{now:?}"
        );
        let workspace = app.world().resource::<GenWorkspace>().path.clone();
        let bytes = std::fs::read(mesh_store_dir(&workspace).join(&now.path)).unwrap();
        let material =
            mesh_file::material_from_json(&mesh_file::glb_json(&bytes).unwrap()["materials"][0]);
        let red = Color::srgb(1.0, 0.0, 0.0).to_linear();
        assert!(
            (material.base_color[0] - red.red).abs() < 1e-5
                && material.base_color[1].abs() < 1e-5
                && material.base_color[2].abs() < 1e-5,
            "{material:?}"
        );
        assert!((material.roughness - 0.3).abs() < 1e-6, "{material:?}");
    }

    /// A stored file with two materials whose top node is `hull`.
    fn two_material_file() -> Vec<u8> {
        use super::super::mesh_file::{self, FileMaterial, Layout};
        let (material, _) = FileMaterial::from_standard(&StandardMaterial::default());
        let bytes =
            mesh_file::encode_glb(&Mesh::from(Cuboid::default()), &Layout::Single, &material)
                .unwrap();
        let (json, bin) = mesh_file::split_glb(&bytes).unwrap();
        let mut json: serde_json::Value = serde_json::from_slice(json).unwrap();
        let second = json["materials"][0].clone();
        json["materials"].as_array_mut().unwrap().push(second);
        json["nodes"][0]["name"] = serde_json::json!("hull");
        mesh_file::frame_glb(serde_json::to_vec(&json).unwrap(), bin.to_vec())
    }

    /// A one-material file with `edit` made to its JSON, loaded as the
    /// entity `ground` of a world.
    fn ground_from_file(
        app: &mut App,
        link: &mut CommandLink,
        case: &str,
        edit: impl FnOnce(&mut serde_json::Value),
    ) -> String {
        use super::super::mesh_file::{self, FileMaterial, Layout};
        let (material, _) = FileMaterial::from_standard(&StandardMaterial::default());
        let bytes =
            mesh_file::encode_glb(&Mesh::from(Cuboid::default()), &Layout::Single, &material)
                .unwrap();
        let (json, bin) = mesh_file::split_glb(&bytes).unwrap();
        let mut json: serde_json::Value = serde_json::from_slice(json).unwrap();
        edit(&mut json);
        let bytes = mesh_file::frame_glb(serde_json::to_vec(&json).unwrap(), bin.to_vec());
        let (file, _) = stored_file(app, &bytes);
        let world = world_naming(case, &file);
        link.send(
            app,
            GenCommand::LoadWorld {
                path: world.to_string_lossy().into_owned(),
                clear: true,
            },
        );
        app.update();
        file
    }

    /// A non-colour edit of a file that reads an image from beside itself
    /// is refused, since its copy in the store would lose the image.
    #[test]
    fn a_file_reading_beside_itself_takes_only_a_colour() {
        let (mut app, mut link) = lone_boat("edit-external");
        let file = ground_from_file(&mut app, &mut link, "external", |j| {
            j["images"] = serde_json::json!([{ "uri": "atlas.png" }]);
        });
        let r = link.send(
            &mut app,
            modify("ground", serde_json::json!({"roughness": 0.2})),
        );
        assert!(
            matches!(&r, GenResponse::Error { message } if message.contains("atlas.png")),
            "{r:?}"
        );
        app.update();
        assert_eq!(record_named(&app, "ground").mesh_asset.unwrap().path, file);
    }

    /// A colour edit of a file whose top-level nodes have no names, which
    /// an override could name, is refused rather than answered and lost.
    #[test]
    fn a_colour_edit_of_unnamed_nodes_is_refused() {
        let (mut app, mut link) = lone_boat("edit-unnamed");
        ground_from_file(&mut app, &mut link, "unnamed", |j| {
            j["nodes"][0].as_object_mut().unwrap().remove("name");
        });
        let r = link.send(
            &mut app,
            modify("ground", serde_json::json!({"color": [0.0, 1.0, 0.0, 1.0]})),
        );
        assert!(
            matches!(&r, GenResponse::Error { message } if message.contains("no names")),
            "{r:?}"
        );
    }

    /// What a new file keeps as something else is named in the answer.
    #[test]
    fn a_material_edit_names_what_its_file_keeps_otherwise() {
        let (mut app, mut link) = lone_boat("edit-notes");
        let (name, _) = placed_terrain(&mut app, &mut link);
        let r = step(
            &mut app,
            &mut link,
            modify(
                &name,
                serde_json::json!({"alpha_mode": "add", "reflectance": 0.9}),
            ),
        );
        let GenResponse::MeshModified { notes, .. } = &r else {
            panic!("{r:?}");
        };
        let all = notes.join("; ");
        assert!(all.contains("'add'") && all.contains("0.9"), "{all}");
        // An edit the file keeps whole answers as before.
        let r = step(
            &mut app,
            &mut link,
            modify(&name, serde_json::json!({"roughness": 0.3})),
        );
        assert!(matches!(r, GenResponse::Modified { .. }), "{r:?}");
    }

    /// A batch whose one item's mesh edit can be refused without writing
    /// anything is refused whole: nothing in it applies.
    #[test]
    fn a_batch_with_a_refusable_mesh_edit_changes_nothing() {
        let (mut app, mut link) = lone_boat("edit-batch");
        let (file, _) = stored_file(&app, &two_material_file());
        let world = world_naming("batch", &file);
        link.send(
            &mut app,
            GenCommand::LoadWorld {
                path: world.to_string_lossy().into_owned(),
                clear: true,
            },
        );
        app.update();
        let (terrain, mesh) = placed_terrain(&mut app, &mut link);
        let item = |name: &str| -> ModifyEntityCmd {
            serde_json::from_value(serde_json::json!({"name": name, "roughness": 0.2})).unwrap()
        };
        let r = link.send(
            &mut app,
            GenCommand::ModifyBatch {
                entities: vec![item(&terrain), item("ground")],
                expected_revision: None,
            },
        );
        assert!(
            matches!(&r, GenResponse::Error { message } if message.contains("ground")),
            "{r:?}"
        );
        app.update();
        assert_eq!(record_named(&app, &terrain).mesh_asset.unwrap(), mesh);
    }

    /// A patch that changes only a mesh file's overrides, as a session or
    /// the live canvas sends, recolours the nodes drawn now, with no reload.
    #[test]
    fn an_override_patch_recolours_without_a_reload() {
        let (mut app, mut link) = lone_boat("edit-ops-override");
        app.init_resource::<Ops>().add_systems(Update, apply_ops);
        let (name, mut mesh) = placed_terrain(&mut app, &mut link);
        let e = live_named(&app, &name).unwrap();
        let node = drawn_under(&app, e)[0];
        let id = record_named(&app, &name).id;
        mesh.node_overrides = vec![wt::NodeOverride {
            node: "mesh".into(),
            visible: None,
            color: Some([1.0, 0.0, 0.0, 1.0]),
        }];
        app.world_mut().resource_mut::<Ops>().ops = vec![wt::EditOp::ModifyEntity {
            id,
            patch: wt::EntityPatch {
                mesh_asset: Some(Some(mesh.clone())),
                ..Default::default()
            },
        }];
        app.update();
        assert!(
            app.world()
                .get::<localgpt_world_bevy::nodes::NodeOverrides>(e)
                .is_some()
                || drawn_colour(&app, node) == Some([1.0, 0.0, 0.0, 1.0]),
            "the overrides were not put on"
        );
        assert!(
            app.world().get_entity(node).is_ok(),
            "the file was reloaded"
        );
        assert!(queued_loads(&app).is_empty(), "{:?}", queued_loads(&app));
    }

    /// The sRGB colour a drawn node's material has.
    fn drawn_colour(app: &App, node: Entity) -> Option<[f32; 4]> {
        let h = &app.world().get::<MeshMaterial3d<StandardMaterial>>(node)?.0;
        let c = app
            .world()
            .resource::<Assets<StandardMaterial>>()
            .get(h)?
            .base_color
            .to_srgba();
        Some([c.red, c.green, c.blue, c.alpha])
    }

    /// Two file edits of one entity leave only the last file queued for
    /// it, so an earlier file finishing later is not drawn over it.
    #[test]
    fn a_later_file_edit_drops_the_earlier_load() {
        let (mut app, mut link) = lone_boat("edit-order");
        let (name, _) = placed_terrain(&mut app, &mut link);
        step(
            &mut app,
            &mut link,
            modify(&name, serde_json::json!({"roughness": 0.2})),
        );
        step(
            &mut app,
            &mut link,
            modify(&name, serde_json::json!({"roughness": 0.4})),
        );
        let e = live_named(&app, &name).unwrap();
        let last = record_named(&app, &name).mesh_asset.unwrap().path;
        let loads: Vec<_> = queued_loads(&app)
            .into_iter()
            .filter(|(t, _)| *t == Some(e))
            .collect();
        assert_eq!(loads.len(), 1, "{loads:?}");
        assert!(loads[0].1.ends_with(&last), "{loads:?}");
    }

    /// A placement and a file edit of it in one frame: the mesh drawn from
    /// memory goes with the old file, so it is not drawn under the new one.
    #[test]
    fn a_file_edit_in_the_placing_frame_drops_the_drawn_mesh() {
        let (mut app, mut link) = lone_boat("edit-same-frame");
        let name = "lantern";
        let raw: RawMeshCmd = serde_json::from_value(serde_json::json!({
            "name": name,
            "vertices": [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            "indices": [0, 1, 2],
        }))
        .unwrap();
        one_frame(
            &mut app,
            &mut link,
            vec![
                GenCommand::SpawnMesh(raw),
                modify(name, serde_json::json!({"roughness": 0.2})),
            ],
        );
        app.update();
        let e = live_named(&app, name).unwrap();
        let mut meshes = 0;
        let mut stack = vec![e];
        while let Some(at) = stack.pop() {
            if at != e && app.world().get::<Mesh3d>(at).is_some() {
                meshes += 1;
            }
            stack.extend(app.world().get::<Children>(at).into_iter().flatten());
        }
        assert_eq!(meshes, 0, "the old mesh is still drawn");
    }

    /// A bulk recolour reaches an entity drawn by a mesh file, as a colour
    /// override, counts it, and is undone as one edit.
    #[test]
    fn a_bulk_recolour_overrides_mesh_files_and_undoes() {
        let (mut app, mut link) = lone_boat("edit-bulk");
        let spec: crate::worldgen::BlockoutSpec = serde_json::from_value(serde_json::json!({
            "terrain": {"terrain_type": "hills"},
            "regions": [{"id": "a", "bounds": {"center": [0.0, 0.0], "size": [8.0, 8.0]}}],
        }))
        .unwrap();
        step(
            &mut app,
            &mut link,
            GenCommand::ApplyBlockout {
                spec,
                show_debug_volumes: false,
                generate_terrain: true,
                generate_paths: false,
            },
        );
        app.update();
        let terrain = app
            .world()
            .resource::<NameRegistry>()
            .all_names()
            .map(|(n, _)| n.to_string())
            .find(|n| record_named(&app, n).mesh_asset.is_some())
            .expect("a blockout terrain drawn by a file");
        let red = [1.0, 0.0, 0.0, 1.0];
        let r = step(
            &mut app,
            &mut link,
            GenCommand::BulkModify {
                role: crate::worldgen::SemanticRole::Ground,
                region_id: None,
                action: BulkAction::Recolor { color: red },
            },
        );
        assert!(
            matches!(r, GenResponse::BulkModified { affected, .. } if affected >= 1),
            "{r:?}"
        );
        app.update();
        let mesh = record_named(&app, &terrain).mesh_asset.unwrap();
        assert!(
            mesh.node_overrides.iter().any(|o| o.color == Some(red)),
            "{mesh:?}"
        );
        let info = step(&mut app, &mut link, GenCommand::SceneInfo);
        let GenResponse::SceneInfo(data) = info else {
            panic!("{info:?}");
        };
        let summary = data.entities.iter().find(|s| s.name == terrain).unwrap();
        assert_eq!(summary.color, Some(red), "scene info has no colour");
        step(&mut app, &mut link, GenCommand::Undo);
        app.update();
        let mesh = record_named(&app, &terrain).mesh_asset.unwrap();
        assert!(mesh.node_overrides.is_empty(), "{mesh:?}");
    }

    fn close(a: Option<[f32; 4]>, b: [f32; 4]) -> bool {
        a.is_some_and(|a| a.iter().zip(b.iter()).all(|(x, y)| (x - y).abs() < 1e-4))
    }

    /// A bulk recolour of a primitive and a mesh file is one edit: an undo
    /// takes back both, a redo brings back both. An entity whose colour
    /// edit is refused is named in the answer, with the reason.
    #[test]
    fn a_bulk_recolour_undoes_primitives_and_mesh_files_together() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("edit-bulk-mixed");
        ground_from_file(&mut app, &mut link, "bulk-unnamed", |j| {
            j["nodes"][0].as_object_mut().unwrap().remove("name");
        });
        step(
            &mut app,
            &mut link,
            GenCommand::SpawnPrimitive(spawn_cmd("crate", None)),
        );
        let (terrain, _) = placed_terrain(&mut app, &mut link);
        for n in ["crate", terrain.as_str(), "ground"] {
            step(
                &mut app,
                &mut link,
                GenCommand::SetRole {
                    entity_name: n.to_string(),
                    role: crate::worldgen::SemanticRole::Ground,
                },
            );
        }
        app.update();
        let before = drawn_colour(&app, live_named(&app, "crate").unwrap()).unwrap();
        let red = [1.0, 0.0, 0.0, 1.0];
        let r = step(
            &mut app,
            &mut link,
            GenCommand::BulkModify {
                role: crate::worldgen::SemanticRole::Ground,
                region_id: None,
                action: BulkAction::Recolor { color: red },
            },
        );
        frame_chk!(
            v,
            matches!(&r, GenResponse::BulkModified { affected: 2, skipped, .. }
                if skipped.len() == 1 && skipped[0].contains("ground")),
            "{r:?}"
        );
        app.update();
        frame_chk!(
            v,
            close(drawn_colour(&app, live_named(&app, "crate").unwrap()), red),
            "the primitive is not red"
        );
        step(&mut app, &mut link, GenCommand::Undo);
        app.update();
        frame_chk!(
            v,
            record_named(&app, &terrain)
                .mesh_asset
                .unwrap()
                .node_overrides
                .is_empty(),
            "undo: the terrain keeps its override"
        );
        let now = drawn_colour(&app, live_named(&app, "crate").unwrap());
        frame_chk!(
            v,
            close(now, before),
            "undo: the primitive keeps the recolour: {now:?}, was {before:?}"
        );
        step(&mut app, &mut link, GenCommand::Redo);
        app.update();
        frame_chk!(
            v,
            close(drawn_colour(&app, live_named(&app, "crate").unwrap()), red),
            "redo: the primitive is not red"
        );
        frame_chk!(
            v,
            record_named(&app, &terrain)
                .mesh_asset
                .unwrap()
                .node_overrides
                .iter()
                .any(|o| o.color == Some(red)),
            "redo: the terrain has no red override"
        );
        frame_done(v);
    }

    /// A patch that keeps the file but drops what an override set (here a
    /// node's `visible`) reloads the file, since an override cannot give
    /// back the file's own.
    #[test]
    fn a_patch_dropping_an_override_field_reloads() {
        let (mut app, mut link) = lone_boat("edit-ops-shorter");
        app.init_resource::<Ops>().add_systems(Update, apply_ops);
        let (name, mut mesh) = placed_terrain(&mut app, &mut link);
        let e = live_named(&app, &name).unwrap();
        let id = record_named(&app, &name).id;
        let patch = |mesh: &wt::MeshAssetRef| wt::EditOp::ModifyEntity {
            id,
            patch: wt::EntityPatch {
                mesh_asset: Some(Some(mesh.clone())),
                ..Default::default()
            },
        };
        mesh.node_overrides = vec![wt::NodeOverride {
            node: "mesh".into(),
            visible: Some(false),
            color: Some([1.0, 0.0, 0.0, 1.0]),
        }];
        app.world_mut().resource_mut::<Ops>().ops = vec![patch(&mesh)];
        app.update();
        assert!(queued_loads(&app).is_empty(), "{:?}", queued_loads(&app));
        mesh.node_overrides[0].visible = None;
        app.world_mut().resource_mut::<Ops>().ops = vec![patch(&mesh)];
        app.update();
        assert!(
            queued_loads(&app).iter().any(|(t, _)| *t == Some(e)),
            "the hidden node stays hidden: no reload {:?}",
            queued_loads(&app)
        );
    }

    /// A file edit that writes a new file takes away an override still
    /// waiting for the old file's nodes, which would recolour the new one.
    #[test]
    fn a_new_file_drops_a_waiting_override() {
        let (mut app, mut link) = lone_boat("edit-waiting-override");
        ground_from_file(&mut app, &mut link, "waiting", |_| {});
        let e = live_named(&app, "ground").unwrap();
        assert!(
            app.world()
                .get::<localgpt_world_bevy::nodes::NodeOverrides>(e)
                .is_some(),
            "the world's red override waits for its nodes"
        );
        step(
            &mut app,
            &mut link,
            modify(
                "ground",
                serde_json::json!({"color": [0.0, 1.0, 0.0, 1.0], "roughness": 0.2}),
            ),
        );
        app.update();
        let e = live_named(&app, "ground").unwrap();
        let waiting = app
            .world()
            .get::<localgpt_world_bevy::nodes::NodeOverrides>(e)
            .map(|o| o.0.clone());
        assert!(
            waiting
                .as_ref()
                .is_none_or(|w| w.iter().all(|o| o.color.is_none())),
            "{waiting:?}"
        );
    }

    /// Two patches of one entity in one apply: a new file, then the old
    /// file with overrides. The second reads the first's file, not the
    /// one a query still shows, so the old file is loaded again.
    #[test]
    fn two_file_patches_in_one_apply_load_the_last() {
        let (mut app, mut link) = lone_boat("edit-ops-two");
        app.init_resource::<Ops>().add_systems(Update, apply_ops);
        let (name, mesh) = placed_terrain(&mut app, &mut link);
        let e = live_named(&app, &name).unwrap();
        let id = record_named(&app, &name).id;
        let (other, _) = stored_file(&app, &two_material_file());
        let patch = |mesh: wt::MeshAssetRef| wt::EditOp::ModifyEntity {
            id,
            patch: wt::EntityPatch {
                mesh_asset: Some(Some(mesh)),
                ..Default::default()
            },
        };
        let mut back = mesh.clone();
        back.node_overrides = vec![wt::NodeOverride {
            node: "mesh".into(),
            visible: None,
            color: Some([1.0, 0.0, 0.0, 1.0]),
        }];
        app.world_mut().resource_mut::<Ops>().ops = vec![
            patch(wt::MeshAssetRef {
                path: other.clone(),
                node: None,
                sha256: super::super::mesh_file::digest_of(&other).map(str::to_string),
                node_overrides: Vec::new(),
            }),
            patch(back),
        ];
        app.update();
        let loads: Vec<_> = queued_loads(&app)
            .into_iter()
            .filter(|(t, _)| *t == Some(e))
            .collect();
        assert!(
            loads.len() == 1 && loads[0].1.ends_with(&mesh.path),
            "{loads:?}"
        );
    }

    /// A material edit that writes a new file keeps a label hung on the
    /// entity: only the old file's nodes go.
    #[test]
    fn a_new_file_keeps_the_entitys_label() {
        let (mut app, mut link) = lone_boat("edit-label");
        let (name, _) = placed_terrain(&mut app, &mut link);
        step(
            &mut app,
            &mut link,
            GenCommand::AddLabel(
                serde_json::from_value(serde_json::json!({"entity_id": name, "text": "hills"}))
                    .unwrap(),
            ),
        );
        app.update();
        let e = live_named(&app, &name).unwrap();
        let label = |app: &App| {
            app.world()
                .get::<Children>(e)
                .into_iter()
                .flatten()
                .find(|c| app.world().get::<crate::ui::EntityLabel>(**c).is_some())
                .copied()
        };
        assert!(label(&app).is_some(), "no label to keep");
        step(
            &mut app,
            &mut link,
            modify(&name, serde_json::json!({"roughness": 0.2})),
        );
        app.update();
        assert!(label(&app).is_some(), "the label went with the old file");
    }

    /// A text glTF import takes a colour as an override on its named
    /// nodes, and refuses anything more with the true reason: only a
    /// binary glTF can be rewritten.
    #[test]
    fn a_text_gltf_takes_a_colour_and_refuses_more() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("edit-text-gltf");
        let reference = "assets/meshes/boat.gltf";
        let world = world_naming("text-gltf", reference);
        std::fs::create_dir_all(world.join("assets/meshes")).unwrap();
        let text = serde_json::json!({
            "asset": {"version": "2.0"},
            "scene": 0,
            "scenes": [{"nodes": [0]}],
            "nodes": [{"name": "hull"}],
            "materials": [{}],
        });
        std::fs::write(world.join(reference), serde_json::to_vec(&text).unwrap()).unwrap();
        link.send(
            &mut app,
            GenCommand::LoadWorld {
                path: world.to_string_lossy().into_owned(),
                clear: true,
            },
        );
        app.update();
        let green = [0.0, 1.0, 0.0, 1.0];
        let r = step(
            &mut app,
            &mut link,
            modify("ground", serde_json::json!({"color": green})),
        );
        frame_chk!(v, matches!(r, GenResponse::Modified { .. }), "{r:?}");
        let mesh = record_named(&app, "ground").mesh_asset.unwrap();
        frame_chk!(
            v,
            mesh.node_overrides
                .iter()
                .any(|o| o.node == "hull" && o.color == Some(green)),
            "{mesh:?}"
        );
        let r = link.send(
            &mut app,
            modify("ground", serde_json::json!({"roughness": 0.2})),
        );
        frame_chk!(
            v,
            matches!(&r, GenResponse::Error { message }
                if message.contains("binary") && !message.contains("0 materials")),
            "{r:?}"
        );
        frame_done(v);
    }

    /// A file that is neither a binary glTF nor JSON is not called a text
    /// glTF when an edit is refused.
    #[test]
    fn a_broken_glb_is_not_called_a_text_gltf() {
        let (mut app, mut link) = lone_boat("edit-broken-glb");
        let reference = "assets/meshes/boat.glb";
        let world = world_naming("broken-glb", reference);
        std::fs::create_dir_all(world.join("assets/meshes")).unwrap();
        std::fs::write(world.join(reference), b"glTF\x02\x00\x00\x00cut short").unwrap();
        link.send(
            &mut app,
            GenCommand::LoadWorld {
                path: world.to_string_lossy().into_owned(),
                clear: true,
            },
        );
        app.update();
        for edit in [
            serde_json::json!({"roughness": 0.2}),
            serde_json::json!({"color": [1.0, 0.0, 0.0, 1.0]}),
        ] {
            let r = link.send(&mut app, modify("ground", edit.clone()));
            assert!(
                matches!(&r, GenResponse::Error { message }
                    if message.contains("not a readable binary glTF")
                        && !message.contains("text glTF")),
                "{edit}: {r:?}"
            );
        }
    }

    /// Two respawns of one entity in a frame (two undos, an undo and a
    /// redo), and a role set in the frame of an undo: the entity keeps the
    /// role and tier it has, as when the commands come a frame apart.
    #[test]
    fn marks_survive_two_respawns_in_a_frame() {
        use crate::worldgen::{PlacementTier::Hero, SemanticRole};
        let mut v = Vec::new();
        for case in ["apart", "undo-undo", "undo-redo", "role-then-undo"] {
            let (mut app, mut link) = lone_boat(&format!("frame-marks-{case}"));
            step(
                &mut app,
                &mut link,
                GenCommand::SpawnPrimitive(spawn_cmd("crate", None)),
            );
            step(
                &mut app,
                &mut link,
                GenCommand::SetRole {
                    entity_name: "crate".into(),
                    role: SemanticRole::Ground,
                },
            );
            step(
                &mut app,
                &mut link,
                GenCommand::SetTier {
                    entity_name: "crate".into(),
                    tier: Hero,
                },
            );
            app.update();
            for color in [[1.0, 0.0, 0.0, 1.0], [0.0, 0.0, 1.0, 1.0]] {
                step(
                    &mut app,
                    &mut link,
                    modify("crate", serde_json::json!({ "color": color })),
                );
            }
            app.update();
            let mut want = SemanticRole::Ground;
            match case {
                "apart" => {
                    step(&mut app, &mut link, GenCommand::Undo);
                    step(&mut app, &mut link, GenCommand::Undo);
                }
                "undo-undo" => one_frame(
                    &mut app,
                    &mut link,
                    vec![GenCommand::Undo, GenCommand::Undo],
                ),
                "undo-redo" => one_frame(
                    &mut app,
                    &mut link,
                    vec![GenCommand::Undo, GenCommand::Redo],
                ),
                _ => {
                    want = SemanticRole::Prop;
                    one_frame(
                        &mut app,
                        &mut link,
                        vec![
                            GenCommand::SetRole {
                                entity_name: "crate".into(),
                                role: want,
                            },
                            GenCommand::Undo,
                        ],
                    )
                }
            }
            app.update();
            let e = live_named(&app, "crate");
            let role = e.and_then(|e| app.world().get::<SemanticRole>(e).copied());
            let tier = e.and_then(|e| {
                app.world()
                    .get::<crate::worldgen::PlacementTier>(e)
                    .copied()
            });
            frame_chk!(v, role == Some(want), "{case}: role {role:?}");
            frame_chk!(v, tier == Some(Hero), "{case}: tier {tier:?}");
        }
        frame_done(v);
    }

    /// The name the registry gives the entity whose name starts with
    /// `prefix`.
    fn first_named(app: &App, prefix: &str) -> Option<String> {
        app.world()
            .resource::<NameRegistry>()
            .all_names()
            .map(|(n, _)| n.to_string())
            .find(|n| n.starts_with(prefix))
    }

    fn recolour_by(role: crate::worldgen::SemanticRole, color: [f32; 4]) -> GenCommand {
        GenCommand::BulkModify {
            role,
            region_id: None,
            action: BulkAction::Recolor { color },
        }
    }

    /// An NPC a bulk recolour reached is an NPC again after its undo and
    /// its redo, as after a single colour edit's.
    #[test]
    fn a_bulk_recolour_undo_keeps_an_npc() {
        use crate::worldgen::SemanticRole::Character;
        let (mut app, mut link) = lone_boat("bulk-npc");
        let npc: crate::character::SpawnNpcParams = serde_json::from_value(serde_json::json!({
            "name": "guard", "position": [4.0, 0.0, 0.0], "behavior": "idle",
        }))
        .unwrap();
        step(&mut app, &mut link, GenCommand::SpawnNpc(npc));
        step(
            &mut app,
            &mut link,
            GenCommand::SetRole {
                entity_name: "guard".into(),
                role: Character,
            },
        );
        app.update();
        let is_npc = |app: &App| {
            live_named(app, "guard")
                .is_some_and(|e| app.world().get::<crate::character::npc::Npc>(e).is_some())
        };
        assert!(is_npc(&app), "precondition");
        let r = step(
            &mut app,
            &mut link,
            recolour_by(Character, [1.0, 0.0, 0.0, 1.0]),
        );
        assert!(
            matches!(r, GenResponse::BulkModified { affected: 1, .. }),
            "{r:?}"
        );
        app.update();
        step(&mut app, &mut link, GenCommand::Undo);
        app.update();
        assert!(is_npc(&app), "undo: guard is no longer an NPC");
        step(&mut app, &mut link, GenCommand::Redo);
        app.update();
        assert!(is_npc(&app), "redo: guard is no longer an NPC");
    }

    /// The undo and redo of a recolour, bulk or single, bring back each
    /// entity with its role, its tier and its blockout marker, so a second
    /// recolour by the role finds them again.
    #[test]
    fn a_recolour_undo_keeps_roles_and_markers() {
        use crate::worldgen::SemanticRole::Ground;
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("bulk-role");
        let spec: crate::worldgen::BlockoutSpec = serde_json::from_value(serde_json::json!({
            "terrain": {"terrain_type": "flat"},
            "regions": [{"id": "small", "bounds": {"center": [0.0, 0.0], "size": [20.0, 20.0]}}],
        }))
        .unwrap();
        step(
            &mut app,
            &mut link,
            GenCommand::ApplyBlockout {
                spec,
                show_debug_volumes: false,
                generate_terrain: true,
                generate_paths: false,
            },
        );
        app.update();
        let terrain = first_named(&app, "blockout_terrain").expect("a blockout terrain");
        step(
            &mut app,
            &mut link,
            GenCommand::SpawnPrimitive(spawn_cmd("crate", None)),
        );
        step(
            &mut app,
            &mut link,
            GenCommand::SetRole {
                entity_name: "crate".into(),
                role: Ground,
            },
        );
        app.update();
        let crate_e = live_named(&app, "crate").unwrap();
        app.world_mut()
            .entity_mut(crate_e)
            .insert(crate::worldgen::PlacementTier::Hero);
        let check = |app: &App, v: &mut Vec<String>, when: &str| {
            for n in [terrain.as_str(), "crate"] {
                let role = live_named(app, n)
                    .and_then(|e| app.world().get::<crate::worldgen::SemanticRole>(e));
                if role != Some(&Ground) {
                    v.push(format!("{when}: '{n}' has role {role:?}"));
                }
            }
            if !live_named(app, &terrain).is_some_and(|e| {
                app.world()
                    .get::<crate::worldgen::BlockoutGenerated>(e)
                    .is_some()
            }) {
                v.push(format!("{when}: '{terrain}' lost its blockout marker"));
            }
            let tier = live_named(app, "crate")
                .and_then(|e| app.world().get::<crate::worldgen::PlacementTier>(e));
            if tier != Some(&crate::worldgen::PlacementTier::Hero) {
                v.push(format!("{when}: the crate has tier {tier:?}"));
            }
        };
        let r = step(
            &mut app,
            &mut link,
            recolour_by(Ground, [1.0, 0.0, 0.0, 1.0]),
        );
        frame_chk!(
            v,
            matches!(r, GenResponse::BulkModified { affected: 2, .. }),
            "recolour: {r:?}"
        );
        app.update();
        for (when, cmd) in [
            ("bulk undo", GenCommand::Undo),
            ("bulk redo", GenCommand::Redo),
        ] {
            step(&mut app, &mut link, cmd);
            app.update();
            check(&app, &mut v, when);
        }
        let r = step(
            &mut app,
            &mut link,
            recolour_by(Ground, [0.0, 0.0, 1.0, 1.0]),
        );
        frame_chk!(
            v,
            matches!(r, GenResponse::BulkModified { affected: 2, .. }),
            "a second recolour by the role: {r:?}"
        );
        step(
            &mut app,
            &mut link,
            modify("crate", serde_json::json!({"color": [0.0, 1.0, 0.0, 1.0]})),
        );
        step(&mut app, &mut link, GenCommand::Undo);
        app.update();
        check(&app, &mut v, "single undo");
        frame_done(v);
    }

    /// Two material edits of one mesh-file entity in one frame, a
    /// roughness edit then a colour (by `gen_modify_entity` or by
    /// `gen_bulk_modify`): the second builds on the first's new file, and
    /// the entity loads it.
    #[test]
    fn two_material_edits_in_one_frame_keep_the_first() {
        use crate::worldgen::SemanticRole::Ground;
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("edit-twice-frame");
        let red = [1.0, 0.0, 0.0, 1.0];
        for (case, bulk) in [("modify", false), ("bulk", true)] {
            let (name, before) = placed_terrain(&mut app, &mut link);
            step(
                &mut app,
                &mut link,
                GenCommand::SetRole {
                    entity_name: name.clone(),
                    role: Ground,
                },
            );
            app.update();
            let then = if bulk {
                recolour_by(Ground, red)
            } else {
                modify(&name, serde_json::json!({"color": red}))
            };
            one_frame(
                &mut app,
                &mut link,
                vec![modify(&name, serde_json::json!({"roughness": 0.2})), then],
            );
            app.update();
            let Some(e) = live_named(&app, &name) else {
                v.push(format!("{case}: '{name}' is gone"));
                continue;
            };
            let now = record_named(&app, &name).mesh_asset.unwrap();
            frame_chk!(
                v,
                now.path != before.path,
                "{case}: the roughness edit's file is lost: {:?}",
                now.path
            );
            frame_chk!(
                v,
                now.node_overrides.iter().any(|o| o.color == Some(red)),
                "{case}: no red override {:?}",
                now.node_overrides
            );
            let src = app.world().get::<GltfSource>(e).map(|g| g.path.clone());
            frame_chk!(
                v,
                src.as_deref() == Some(now.path.as_str()),
                "{case}: source {src:?}, record {:?}",
                now.path
            );
            let loading = queued_loads(&app)
                .iter()
                .any(|(t, p)| *t == Some(e) && p.ends_with(now.path.as_str()));
            frame_chk!(
                v,
                loading,
                "{case}: the new file is not loading: {:?}",
                queued_loads(&app)
            );
            // The next case's recolour by the role reaches this one alone.
            step(
                &mut app,
                &mut link,
                GenCommand::SetRole {
                    entity_name: name.clone(),
                    role: crate::worldgen::SemanticRole::Untagged,
                },
            );
        }
        frame_done(v);
    }

    /// A file edit names only what it sets: a roughness edit on a file
    /// whose metallic is out of range does not report the metallic, which
    /// the new file keeps as it was.
    #[test]
    fn a_file_edit_notes_only_the_fields_it_sets() {
        let (mut app, mut link) = lone_boat("edit-notes-own");
        ground_from_file(&mut app, &mut link, "notes-own", |j| {
            j["materials"][0]["pbrMetallicRoughness"]["metallicFactor"] = serde_json::json!(1.5);
        });
        let r = step(
            &mut app,
            &mut link,
            modify("ground", serde_json::json!({"roughness": 0.3})),
        );
        assert!(matches!(r, GenResponse::Modified { .. }), "{r:?}");
    }

    /// A refused batch says once that nothing was changed.
    #[test]
    fn a_refused_batch_says_so_once() {
        let (mut app, mut link) = lone_boat("edit-batch-once");
        let (file, _) = stored_file(&app, &two_material_file());
        let world = world_naming("batch-once", &file);
        link.send(
            &mut app,
            GenCommand::LoadWorld {
                path: world.to_string_lossy().into_owned(),
                clear: true,
            },
        );
        app.update();
        let r = link.send(
            &mut app,
            GenCommand::ModifyBatch {
                entities: vec![
                    serde_json::from_value(serde_json::json!({"name": "ground", "roughness": 0.2}))
                        .unwrap(),
                ],
                expected_revision: None,
            },
        );
        let GenResponse::Error { message } = &r else {
            panic!("{r:?}");
        };
        assert_eq!(message.matches("nothing").count(), 1, "{message}");
    }

    /// On a file with more than one material only the colour can change: a
    /// roughness edit is refused and changes nothing, and a colour is an
    /// override on each of its top-level nodes.
    #[test]
    fn a_file_with_two_materials_takes_only_a_colour() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("edit-two-materials");
        let (file, _) = stored_file(&app, &two_material_file());
        let world = world_naming("two-materials", &file);
        link.send(
            &mut app,
            GenCommand::LoadWorld {
                path: world.to_string_lossy().into_owned(),
                clear: true,
            },
        );
        app.update();
        let before = record_named(&app, "ground");
        let r = link.send(
            &mut app,
            modify("ground", serde_json::json!({"roughness": 0.2})),
        );
        frame_chk!(
            v,
            matches!(&r, GenResponse::Error { message } if message.contains("colour")),
            "{r:?}"
        );
        app.update();
        let unchanged = record_named(&app, "ground");
        frame_chk!(
            v,
            unchanged.mesh_asset == before.mesh_asset,
            "{unchanged:?}"
        );
        let green = [0.0, 1.0, 0.0, 1.0];
        step(
            &mut app,
            &mut link,
            modify("ground", serde_json::json!({"color": green})),
        );
        let mesh = record_named(&app, "ground").mesh_asset.unwrap();
        frame_chk!(
            v,
            mesh.path == file
                && mesh
                    .node_overrides
                    .iter()
                    .any(|o| o.node == "hull" && o.color == Some(green)),
            "{mesh:?}"
        );
        frame_done(v);
    }

    // Small readers of mesh files, and the store's sweep.

    /// A screenshot waits its frames, then while a mesh file is loading, for
    /// at most 120 frames more.
    #[test]
    fn a_screenshot_waits_while_a_mesh_file_loads() {
        let mut frames = 0;
        let mut waited = 0;
        // Its own frames first.
        let mut remaining = 3;
        while !screenshot_ready(&mut remaining, &mut waited, true) {
            frames += 1;
            assert!(frames < 1000, "never ready");
        }
        assert_eq!(frames, 3 + SCREENSHOT_LOAD_WAIT_FRAMES as usize);
        // Nothing loading: ready once its frames are done.
        let (mut remaining, mut waited) = (3, 0);
        let mut frames = 0;
        while !screenshot_ready(&mut remaining, &mut waited, false) {
            frames += 1;
        }
        assert_eq!(frames, 3);
    }

    /// The HTML export reads mesh files from the world's `assets/`, one
    /// folder up from the page.
    #[test]
    fn the_html_export_reads_assets_beside_its_folder() {
        let (mut app, mut link) = lone_boat("html-assets");
        step(&mut app, &mut link, place("terrain", 0.0));
        let world = save_clear_load(&mut app, &mut link, "html_assets");
        let r = step(&mut app, &mut link, GenCommand::ExportHtml);
        let GenResponse::Exported { path } = r else {
            panic!("{r:?}");
        };
        assert!(Path::new(&path).starts_with(world.join("export")), "{path}");
        let html = std::fs::read_to_string(&path).unwrap();
        assert!(
            html.contains("assetBase: \"../assets/\""),
            "no ../assets/ base"
        );
    }

    /// A store file a load draws, or a save copies into a world, is used:
    /// a sweep at the next start keeps it, however old it was before.
    #[test]
    fn a_store_file_loaded_or_saved_is_kept_by_the_sweep() {
        let month = std::time::SystemTime::now() - std::time::Duration::from_secs(31 * 24 * 3600);
        let age = |file: &Path| {
            std::fs::File::options()
                .append(true)
                .open(file)
                .unwrap()
                .set_modified(month)
                .unwrap();
        };
        let (mut app, mut link) = lone_boat("store-touch");
        let workspace = app.world().resource::<GenWorkspace>().path.clone();
        // Loaded by a world that names it.
        let (loaded, loaded_file) = stored_file(&app, b"a file a world loads");
        age(&loaded_file);
        let world = world_naming("touch", &loaded);
        link.send(
            &mut app,
            GenCommand::LoadWorld {
                path: world.to_string_lossy().into_owned(),
                clear: true,
            },
        );
        // Copied into a world by a save.
        let (name, _) = placed_terrain(&mut app, &mut link);
        let (_, saved_file) = {
            let mesh = record_named(&app, &name).mesh_asset.unwrap();
            let path = mesh_store_dir(&workspace).join(&mesh.path);
            (mesh, path)
        };
        age(&saved_file);
        save_warnings(&mut app, &mut link, "store_touch");
        drop(app);
        let (mut next, _link) = command_app(&workspace);
        next.update();
        assert!(loaded_file.exists(), "the loaded file was swept");
        assert!(saved_file.exists(), "the saved file was swept");
    }

    /// The store sweep at startup removes what nothing has used for 30
    /// days, and keeps what was used since.
    #[test]
    fn the_store_is_swept_of_old_files_at_startup() {
        use super::super::mesh_file;
        let workspace =
            std::env::temp_dir().join(format!("gen-store-sweep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&workspace);
        let store = mesh_store_dir(&workspace);
        std::fs::create_dir_all(&store).unwrap();
        let old = mesh_file::store(b"old", &store).unwrap();
        let new = mesh_file::store(b"new", &store).unwrap();
        let month = std::time::SystemTime::now() - std::time::Duration::from_secs(31 * 24 * 3600);
        std::fs::File::options()
            .append(true)
            .open(store.join(&old.name))
            .unwrap()
            .set_modified(month)
            .unwrap();
        let (mut app, _link) = command_app(&workspace);
        app.update();
        assert!(!store.join(&old.name).exists(), "the old file stayed");
        assert!(store.join(&new.name).exists(), "the new file went");
    }

    // A mesh file through Bevy's own glTF loader.

    /// The mesh and material Bevy's glTF loader makes of the file `name` in
    /// `dir`, as a world load draws it: the loader alone, with the PBR
    /// crate's own conversion of a glTF material, since no renderer runs
    /// here.
    fn loaded_by_bevy(dir: &Path, name: &str) -> (Mesh, StandardMaterial) {
        use bevy::gltf::{Gltf, GltfMaterial, GltfMesh};
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin {
                file_path: dir.to_string_lossy().into_owned(),
                ..default()
            },
            bevy::image::ImagePlugin::default(),
            bevy::mesh::MeshPlugin,
            bevy::world_serialization::WorldSerializationPlugin,
            bevy::gltf::GltfPlugin::default(),
        ))
        .init_asset::<bevy::animation::AnimationClip>();
        app.finish();
        app.cleanup();
        let handle: Handle<Gltf> = app.world().resource::<AssetServer>().load(name.to_string());
        for _ in 0..2000 {
            app.update();
            let server = app.world().resource::<AssetServer>();
            if server.is_loaded_with_dependencies(&handle) {
                break;
            }
            if let bevy::asset::LoadState::Failed(e) = server.load_state(&handle) {
                panic!("'{name}' did not load: {e}");
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let world = app.world();
        let gltf = world
            .resource::<Assets<Gltf>>()
            .get(&handle)
            .expect("loaded");
        let material = world
            .resource::<Assets<GltfMaterial>>()
            .get(&gltf.materials[0])
            .expect("its material");
        let mesh = world
            .resource::<Assets<GltfMesh>>()
            .get(&gltf.meshes[0])
            .expect("its mesh");
        let mesh = world
            .resource::<Assets<Mesh>>()
            .get(&mesh.primitives[0].mesh)
            .expect("its primitive")
            .clone();
        (
            mesh,
            bevy::pbr::gltf::standard_material_from_gltf_material(material),
        )
    }

    /// What `name`'s child `mesh` draws now, from memory.
    fn drawn_now(app: &App, name: &str) -> (Mesh, StandardMaterial) {
        let e = live_named(app, name).unwrap();
        let node = drawn_under(app, e)[0];
        let world = app.world();
        let mesh = world
            .resource::<Assets<Mesh>>()
            .get(&world.get::<Mesh3d>(node).unwrap().0)
            .unwrap()
            .clone();
        let material = world
            .resource::<Assets<StandardMaterial>>()
            .get(
                &world
                    .get::<MeshMaterial3d<StandardMaterial>>(node)
                    .unwrap()
                    .0,
            )
            .unwrap()
            .clone();
        (mesh, material)
    }

    /// A terrain and a raw mesh with a full material, placed by Gen, load
    /// through Bevy's glTF loader as the same mesh and the same material
    /// Gen drew them with at placement: what a respawn draws is what was
    /// drawn first, in linear colour.
    #[test]
    fn a_mesh_file_loads_through_bevys_gltf_loader_as_gen_drew_it() {
        let mut v = Vec::new();
        let (mut app, mut link) = lone_boat("draw-gltf");
        let terrain = answer_name(&step(&mut app, &mut link, place("terrain", 0.0))).unwrap();
        let raw: RawMeshCmd = serde_json::from_value(serde_json::json!({
            "name": "lantern",
            "vertices": [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            "indices": [0, 1, 2, 0, 2, 3],
            "normals": [[0.0, 0.0, 1.0], [0.0, 0.0, 1.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]],
            "uvs": [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]],
            "color": [0.9, 0.6, 0.2, 0.5], "metallic": 0.3, "roughness": 0.4,
            "emissive": [2.0, 1.0, 0.5, 1.0], "alpha_mode": "blend",
            "double_sided": true, "reflectance": 0.25,
        }))
        .unwrap();
        step(&mut app, &mut link, GenCommand::SpawnMesh(raw));
        app.update();
        let workspace = app.world().resource::<GenWorkspace>().path.clone();
        let store = mesh_store_dir(&workspace);
        for name in [terrain.as_str(), "lantern"] {
            let file = record_named(&app, name).mesh_asset.unwrap().path;
            let (mesh_now, mat_now) = drawn_now(&app, name);
            let (mesh, mat) = loaded_by_bevy(&store, &file);
            frame_chk!(
                v,
                mesh.count_vertices() == mesh_now.count_vertices(),
                "'{name}': {} vertices loaded, {} drawn",
                mesh.count_vertices(),
                mesh_now.count_vertices()
            );
            frame_chk!(
                v,
                mesh.indices().map(|i| i.len()) == mesh_now.indices().map(|i| i.len()),
                "'{name}': the indices differ"
            );
            let close = |a: f32, b: f32| (a - b).abs().total_cmp(&1e-4).is_lt();
            let (a, b) = (mat.base_color.to_linear(), mat_now.base_color.to_linear());
            frame_chk!(
                v,
                close(a.red, b.red)
                    && close(a.green, b.green)
                    && close(a.blue, b.blue)
                    && close(a.alpha, b.alpha),
                "'{name}': base colour {a:?} loaded, {b:?} drawn"
            );
            let (ea, eb) = (mat.emissive, mat_now.emissive);
            frame_chk!(
                v,
                close(ea.red, eb.red) && close(ea.green, eb.green) && close(ea.blue, eb.blue),
                "'{name}': emissive {ea:?} loaded, {eb:?} drawn"
            );
            frame_chk!(
                v,
                close(mat.perceptual_roughness, mat_now.perceptual_roughness)
                    && close(mat.metallic, mat_now.metallic)
                    && close(mat.reflectance, mat_now.reflectance),
                "'{name}': roughness, metallic or reflectance: {mat:?} loaded, {mat_now:?} drawn"
            );
            frame_chk!(
                v,
                mat.alpha_mode == mat_now.alpha_mode
                    && mat.unlit == mat_now.unlit
                    && mat.double_sided == mat_now.double_sided
                    && mat.cull_mode == mat_now.cull_mode,
                "'{name}': alpha, unlit, sides or culling: {mat:?} loaded, {mat_now:?} drawn"
            );
        }
        frame_done(v);
    }

    // NPCs saved and loaded as the format's `ext-npc` extension.

    /// What makes `name` an NPC, as the scene has it after a frame: its
    /// marker, its walk from its start, its dialogue, and how many
    /// nameplates hang under it.
    fn npc_of(
        app: &mut App,
        name: &str,
    ) -> (
        crate::character::Npc,
        crate::character::NpcBehavior,
        Option<crate::character::DialogueTree>,
        usize,
    ) {
        use crate::character::npc::{Npc, NpcBehavior, NpcNameplate};
        app.update();
        let e = live_named(app, name).unwrap_or_else(|| panic!("no '{name}'"));
        let world = app.world();
        let npc = world
            .get::<Npc>(e)
            .unwrap_or_else(|| panic!("'{name}' is no NPC"))
            .clone();
        let walk = world.get::<NpcBehavior>(e).unwrap().restarted();
        let dialogue = world.get::<crate::character::DialogueTree>(e).cloned();
        let plates = world
            .get::<Children>(e)
            .map(|c| {
                c.iter()
                    .filter(|c| world.get::<NpcNameplate>(*c).is_some())
                    .count()
            })
            .unwrap_or(0);
        (npc, walk, dialogue, plates)
    }

    /// The manifest saved under `world` in the workspace's skills.
    fn saved_manifest(app: &App, world: &str) -> wt::WorldManifest {
        let dir = app
            .world()
            .resource::<GenWorkspace>()
            .path
            .join("skills")
            .join(world);
        ron::from_str(&std::fs::read_to_string(dir.join("world.ron")).unwrap()).unwrap()
    }

    fn saved_named<'a>(manifest: &'a wt::WorldManifest, name: &str) -> &'a wt::WorldEntity {
        manifest
            .entities
            .iter()
            .find(|e| e.name.as_str() == name)
            .unwrap_or_else(|| panic!("'{name}' is not saved"))
    }

    fn add_npc(app: &mut App, link: &mut CommandLink, spec: serde_json::Value) {
        let resp = step(
            app,
            link,
            GenCommand::SpawnNpc(serde_json::from_value(spec).unwrap()),
        );
        assert!(matches!(resp, GenResponse::Spawned { .. }), "{resp:?}");
    }

    /// One NPC of each walk, the idle one with a dialogue.
    fn three_npcs(case: &str) -> (App, CommandLink) {
        let (mut app, mut link) = lone_boat(case);
        add_npc(
            &mut app,
            &mut link,
            serde_json::json!({"name": "keeper", "position": [0.0, 0.0, 3.0]}),
        );
        add_npc(
            &mut app,
            &mut link,
            serde_json::json!({"name": "guard", "position": [1.0, 0.0, 0.0],
                "behavior": "patrol", "patrol_speed": 2.5,
                "patrol_points": [[1.0, 0.0, 0.0], [5.0, 0.0, 0.0], [5.0, 0.0, 4.0]]}),
        );
        add_npc(
            &mut app,
            &mut link,
            serde_json::json!({"name": "goat", "position": [-4.0, 0.0, 2.0],
                "behavior": "wander", "patrol_speed": 2.0}),
        );
        let dialogue: crate::character::SetDialogueParams =
            serde_json::from_value(serde_json::json!({
                "npc_id": "keeper", "start_node": "hello", "trigger": "proximity",
                "trigger_radius": 4.0,
                "nodes": [
                    {"id": "hello", "text": "Mind the steps.",
                     "choices": [{"text": "Which steps?", "next_node_id": "steps"},
                                 {"text": "Bye."}]},
                    {"id": "steps", "speaker": "Keeper", "text": "The ones by the water."}],
            }))
            .unwrap();
        step(&mut app, &mut link, GenCommand::SetNpcDialogue(dialogue));
        app.update();
        (app, link)
    }

    /// Saved and loaded back, each NPC is the same NPC: the same walk kind
    /// and values, ground, dialogue and one nameplate, field by field.
    #[test]
    fn an_npc_saves_and_loads_back_as_the_same_npc() {
        let (mut app, mut link) = three_npcs("npc-round-trip");
        let before: Vec<_> = ["keeper", "guard", "goat"]
            .map(|name| npc_of(&mut app, name))
            .into();
        save_clear_load(&mut app, &mut link, "npc_round_trip");
        for (name, (npc, walk, dialogue, _)) in ["keeper", "guard", "goat"].into_iter().zip(before)
        {
            let (loaded, loaded_walk, loaded_dialogue, plates) = npc_of(&mut app, name);
            assert_eq!(loaded.name, npc.name, "{name}");
            assert_eq!(loaded.follows_ground, npc.follows_ground, "{name}");
            assert_eq!(loaded.ground_offset, npc.ground_offset, "{name}");
            assert_eq!(loaded_walk, walk, "{name}");
            assert_eq!(loaded_dialogue, dialogue, "{name}");
            assert_eq!(plates, 1, "{name}: one nameplate");
            assert!(loaded.loaded.is_some(), "{name}: the block rides on it");
            let e = entity_named(&app, name);
            assert!(
                app.world()
                    .get::<crate::terrain::TerrainFollower>(e)
                    .is_some(),
                "{name} follows the ground"
            );
        }
        let (_, _, dialogue, _) = npc_of(&mut app, "keeper");
        let dialogue = dialogue.expect("the keeper talks");
        assert_eq!(
            dialogue.trigger,
            crate::character::DialogueTrigger::Proximity
        );
        assert_eq!(dialogue.trigger_radius, 4.0);
        assert_eq!(dialogue.nodes["steps"].speaker.as_deref(), Some("Keeper"));
        // And saved again unchanged, the blocks are the same blocks.
        let first = saved_manifest(&app, "npc_round_trip");
        let path = save_clear_load(&mut app, &mut link, "npc_round_trip_again");
        assert!(path.exists());
        let again = saved_manifest(&app, "npc_round_trip_again");
        for name in ["keeper", "guard", "goat"] {
            assert_eq!(
                saved_named(&again, name).extra,
                saved_named(&first, name).extra,
                "{name}"
            );
        }
    }

    /// Each walk `gen_add_npc` makes is saved in the page's shape, on a
    /// capsule body with the NPC's colour, with no warning.
    #[test]
    fn each_walk_kind_is_saved_in_the_ext_npc_shape() {
        let (mut app, mut link) = three_npcs("npc-shapes");
        let warnings = save_warnings(&mut app, &mut link, "npc_shapes");
        assert!(warnings.is_empty(), "{warnings:?}");
        let manifest = saved_manifest(&app, "npc_shapes");
        let block = |name: &str| saved_named(&manifest, name).extra["ext-npc"].clone();
        assert_eq!(
            block("keeper"),
            serde_json::json!({
                "walk": {"kind": "idle", "radius": 10.0},
                "follows_ground": true, "ground_offset": 0.9,
                "dialogue": {"start": "hello",
                    "trigger": {"event": "proximity", "radius": 4.0},
                    "nodes": [
                        {"id": "hello", "text": "Mind the steps.",
                         "choices": [{"text": "Which steps?", "next": "steps"},
                                     {"text": "Bye.", "next": null}]},
                        {"id": "steps", "speaker": "Keeper",
                         "text": "The ones by the water."}]}})
        );
        assert_eq!(
            block("guard")["walk"],
            serde_json::json!({"kind": "patrol",
                "points": [[1.0, 0.0, 0.0], [5.0, 0.0, 0.0], [5.0, 0.0, 4.0]],
                "speed": 2.5, "wait": 1.0, "mode": "loop", "phase": 0.0})
        );
        let goat = saved_named(&manifest, "goat");
        assert_eq!(
            block("goat")["walk"],
            serde_json::json!({"kind": "wander", "center": [-4.0, 0.0, 2.0],
                "radius": 8.0, "speed": 1.2, "wait": [2.0, 5.0], "seed": goat.id.0,
                "legs": 64, "phase": 0.0})
        );
        for name in ["keeper", "guard", "goat"] {
            let we = saved_named(&manifest, name);
            assert_eq!(
                we.shape,
                Some(wt::Shape::Capsule {
                    radius: 0.3,
                    half_length: 0.6
                }),
                "{name}"
            );
            assert_eq!(
                we.material.as_ref().map(|m| m.color),
                Some(crate::character::npc::NPC_COLOR),
                "{name}"
            );
        }
        // Where the walk has taken it is not where it was placed.
        assert_eq!(goat.transform.position, [-4.0, 0.0, 2.0]);
    }

    /// The saved world passes the format's Strict Mode and the world lint
    /// with no error; the same world with the key misspelt `ext-npx` fails
    /// Strict Mode, and the lint names the extension meant.
    #[test]
    fn a_saved_npc_passes_strict_mode_and_a_misspelt_key_fails_it() {
        let (mut app, mut link) = three_npcs("npc-strict");
        save_warnings(&mut app, &mut link, "npc_strict");
        let manifest = saved_manifest(&app, "npc_strict");
        let text = serde_json::to_string(&manifest).unwrap();
        assert!(text.contains("\"ext-npc\""));
        openworldformat::strict::parse_manifest_strict(&text)
            .unwrap_or_else(|e| panic!("strict: {e}"));
        // The lint has no warning about a character: what it says of one
        // is a note.
        let report = localgpt_world_agent::lint::lint(&manifest);
        let npcs = ["keeper", "guard", "goat"];
        assert!(
            report.diagnostics.iter().all(|d| {
                d.severity != localgpt_world_agent::lint::Severity::Warning
                    || !d.entities.iter().any(|e| npcs.contains(&e.as_str()))
            }),
            "{:?}",
            report.diagnostics
        );
        let misspelt = text.replace("\"ext-npc\"", "\"ext-npx\"");
        let refused = openworldformat::strict::parse_manifest_strict(&misspelt)
            .expect_err("ext-npx is no registered extension");
        assert!(refused.to_string().contains("ext-npx"), "{refused}");
        let misspelt: wt::WorldManifest = serde_json::from_str(&misspelt).unwrap();
        let report = localgpt_world_agent::lint::lint(&misspelt);
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.message.contains("did you mean `ext-npc`")),
            "{:?}",
            report.diagnostics
        );
    }

    /// Loaded, an NPC stays the NPC it was through every history step
    /// after the load: an edit of it undone and redone, an edit of another
    /// entity undone, its deletion undone. One nameplate throughout, and
    /// the block it was loaded from still rides on it.
    #[test]
    fn undo_after_a_load_keeps_the_npcs() {
        let (mut app, mut link) = three_npcs("npc-undo-after-load");
        save_clear_load(&mut app, &mut link, "npc_undo_after_load");
        let names = ["keeper", "guard", "goat"];
        let loaded: Vec<_> = names.map(|name| npc_of(&mut app, name)).into();
        let same = |app: &mut App, when: &str| {
            for (name, (npc, walk, dialogue, _)) in names.iter().zip(&loaded) {
                let (now, now_walk, now_dialogue, plates) = npc_of(app, name);
                assert_eq!(&now_walk, walk, "{when}: {name}'s walk");
                assert_eq!(&now_dialogue, dialogue, "{when}: {name}'s dialogue");
                assert_eq!(now.follows_ground, npc.follows_ground, "{when}: {name}");
                assert_eq!(now.ground_offset, npc.ground_offset, "{when}: {name}");
                assert_eq!(
                    now.loaded.as_ref().map(|l| &l.0),
                    npc.loaded.as_ref().map(|l| &l.0),
                    "{when}: {name}'s block"
                );
                assert_eq!(plates, 1, "{when}: {name}'s nameplates");
            }
        };
        let mut recolour = modify_cmd("keeper");
        recolour.color = Some([1.0, 0.0, 0.0, 1.0]);
        step(&mut app, &mut link, GenCommand::ModifyEntity(recolour));
        same(&mut app, "keeper recoloured");
        step(&mut app, &mut link, GenCommand::Undo);
        same(&mut app, "recolour undone");
        step(&mut app, &mut link, GenCommand::Redo);
        same(&mut app, "recolour redone");
        let mut moved = modify_cmd("boat");
        moved.position = Some([3.0, 0.0, 0.0]);
        step(&mut app, &mut link, GenCommand::ModifyEntity(moved));
        step(&mut app, &mut link, GenCommand::Undo);
        same(&mut app, "the boat's move undone");
        for name in names {
            step(
                &mut app,
                &mut link,
                GenCommand::DeleteEntity { name: name.into() },
            );
            step(&mut app, &mut link, GenCommand::Undo);
        }
        same(&mut app, "the deletes undone");
        // And saved, each is written as it was loaded.
        let first = saved_manifest(&app, "npc_undo_after_load");
        save_warnings(&mut app, &mut link, "npc_undo_after_load_saved");
        let again = saved_manifest(&app, "npc_undo_after_load_saved");
        for name in names {
            assert_eq!(
                saved_named(&again, name).extra["ext-npc"],
                saved_named(&first, name).extra["ext-npc"],
                "{name}"
            );
        }
    }

    /// Write `entities` as a world named `world` and load it.
    fn load_entities(
        app: &mut App,
        link: &mut CommandLink,
        world: &str,
        entities: Vec<wt::WorldEntity>,
    ) {
        let dir = app
            .world()
            .resource::<GenWorkspace>()
            .path
            .join("skills")
            .join(world);
        std::fs::create_dir_all(&dir).unwrap();
        let mut manifest = wt::WorldManifest::new(world);
        manifest.entities = entities;
        std::fs::write(
            dir.join("world.ron"),
            ron::ser::to_string_pretty(&manifest, ron::ser::PrettyConfig::default()).unwrap(),
        )
        .unwrap();
        let resp = link.send(
            app,
            GenCommand::LoadWorld {
                path: dir.to_string_lossy().into_owned(),
                clear: true,
            },
        );
        assert!(matches!(resp, GenResponse::WorldLoaded { .. }), "{resp:?}");
        app.update();
    }

    fn capsule(id: u64, name: &str, block: Option<serde_json::Value>) -> wt::WorldEntity {
        let mut we = wt::WorldEntity::new(id, name);
        we.transform.position = [id as f32, 0.0, 0.0];
        we.shape = Some(crate::character::npc::npc_shape());
        if let Some(block) = block {
            we.extra.insert("ext-npc".into(), block);
        }
        we
    }

    /// An entity without the block loads as before: the same record, and
    /// no NPC made of it.
    #[test]
    fn an_entity_without_the_block_loads_unchanged() {
        let (mut app, mut link) = lone_boat("npc-no-block");
        let plain = capsule(1, "statue", None);
        load_entities(&mut app, &mut link, "npc_no_block", vec![plain.clone()]);
        let e = entity_named(&app, "statue");
        assert!(app.world().get::<crate::character::Npc>(e).is_none());
        assert!(
            app.world()
                .get::<crate::terrain::TerrainFollower>(e)
                .is_none()
        );
        assert_eq!(record_named(&app, "statue"), plain);
        save_warnings(&mut app, &mut link, "npc_no_block_saved");
        let saved = saved_manifest(&app, "npc_no_block_saved");
        let statue = saved_named(&saved, "statue");
        assert!(statue.extra.is_empty(), "{:?}", statue.extra);
        assert_eq!(statue.shape, plain.shape);
        assert_eq!(statue.transform.position, plain.transform.position);
    }

    /// Blocks Gen cannot read in part load as the page's "Reading" table
    /// says, without a panic, and a save writes each block back unchanged:
    /// an unknown walk kind and a seed that is no integer stand still; a
    /// dialogue whose start names no node says nothing; a key the page
    /// does not name rides along; a block that is no object is no NPC.
    #[test]
    fn blocks_gen_cannot_read_load_as_the_page_says_and_save_unchanged() {
        use crate::character::NpcBehavior;
        let (mut app, mut link) = lone_boat("npc-unreadable");
        let blocks = [
            (
                "flyer",
                serde_json::json!({"walk": {"kind": "fly", "height": 3}}),
            ),
            (
                "gambler",
                serde_json::json!({"walk": {"kind": "wander", "seed": 12.5}}),
            ),
            (
                "mute",
                serde_json::json!({"walk": {"kind": "idle", "radius": 3},
                    "dialogue": {"start": "bye", "nodes": [{"id": "hello", "text": "Hi."}]}}),
            ),
            (
                "moody",
                serde_json::json!({"walk": {"kind": "idle", "radius": 2}, "mood": "grumpy",
                    "follows_ground": false}),
            ),
            ("word", serde_json::json!("guard")),
        ];
        let entities = blocks
            .iter()
            .enumerate()
            .map(|(i, (name, block))| capsule(i as u64 + 1, name, Some(block.clone())))
            .collect();
        load_entities(&mut app, &mut link, "npc_unreadable", entities);
        let still = NpcBehavior::Idle { radius: 0.0 };
        for name in ["flyer", "gambler"] {
            let (_, walk, dialogue, plates) = npc_of(&mut app, name);
            assert_eq!(walk, still, "{name} stands and does not turn");
            assert!(dialogue.is_none());
            assert_eq!(plates, 1);
        }
        let (_, walk, dialogue, _) = npc_of(&mut app, "mute");
        assert_eq!(walk, NpcBehavior::Idle { radius: 3.0 });
        assert!(dialogue.is_none(), "a start that names no node");
        let (npc, walk, _, _) = npc_of(&mut app, "moody");
        assert_eq!(walk, NpcBehavior::Idle { radius: 2.0 });
        assert!(!npc.follows_ground);
        let moody = entity_named(&app, "moody");
        assert!(
            app.world()
                .get::<crate::terrain::TerrainFollower>(moody)
                .is_none()
        );
        let word = entity_named(&app, "word");
        assert!(app.world().get::<crate::character::Npc>(word).is_none());

        save_warnings(&mut app, &mut link, "npc_unreadable_saved");
        let saved = saved_manifest(&app, "npc_unreadable_saved");
        for (name, block) in &blocks {
            assert_eq!(
                saved_named(&saved, name).extra.get("ext-npc"),
                Some(block),
                "{name}"
            );
        }
    }

    /// Loaded walks Gen cannot play, run for five seconds of frames by the
    /// walk systems: a wander of radius 0, -3 or beyond `f32`, a patrol or
    /// wander of speed 0 or -1, and a patrol with a point beyond `f32` each
    /// stand where they were loaded; a wander of radius 1.5 walks within
    /// it; nothing panics and no transform is not finite. A patrol at speed
    /// 1 walks, which shows the systems ran.
    #[test]
    fn loaded_walks_gen_cannot_play_stand_without_a_panic() {
        use crate::character::npc::{NpcBehavior, npc_patrol_system, npc_wander_system};
        let (mut app, mut link) = lone_boat("npc-walks-held");
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(100),
        ))
        .add_systems(Update, (npc_patrol_system, npc_wander_system));
        let patrol = |x: f64, speed: f64| {
            serde_json::json!({"walk": {"kind": "patrol", "speed": speed,
                "points": [[x, 0.0, 0.0], [x + 4.0, 0.0, 0.0]]}})
        };
        let wander = |radius: f64, speed: f64| {
            serde_json::json!({"walk": {"kind": "wander", "radius": radius, "speed": speed,
                "wait": [0.0, 0.0], "seed": 3}})
        };
        let walks = [
            ("ring0", wander(0.0, 1.0), true),
            ("ring_small", wander(1.5, 2.0), false),
            ("ring_negative", wander(-3.0, 1.0), true),
            ("ring_huge", wander(1e39, 1.0), true),
            ("drifter", wander(4.0, -1.0), true),
            ("idler", wander(4.0, 0.0), true),
            ("backwards", patrol(7.0, -1.0), true),
            ("stopped", patrol(8.0, 0.0), true),
            (
                "far_point",
                serde_json::json!({"walk": {"kind": "patrol", "points": [[9, 0, 0], [1e39, 0, 0]]}}),
                true,
            ),
            ("walker", patrol(10.0, 1.0), false),
        ];
        let entities = walks
            .iter()
            .enumerate()
            .map(|(i, (name, block, _))| {
                let mut we = capsule(i as u64 + 1, name, Some(block.clone()));
                we.transform.position = [i as f32 + 1.0, 0.0, 0.0];
                we
            })
            .collect();
        load_entities(&mut app, &mut link, "npc_walks_held", entities);
        // Unreadable beyond f32: no walk, standing without turning.
        for name in ["ring_huge", "far_point"] {
            let (_, walk, _, _) = npc_of(&mut app, name);
            assert_eq!(walk, NpcBehavior::Idle { radius: 0.0 }, "{name}");
        }
        let start: Vec<Vec3> = walks
            .iter()
            .map(|(name, _, _)| {
                app.world()
                    .get::<Transform>(entity_named(&app, name))
                    .unwrap()
                    .translation
            })
            .collect();
        for _ in 0..50 {
            app.update();
        }
        for ((name, _, holds), from) in walks.iter().zip(start) {
            let t = *app
                .world()
                .get::<Transform>(entity_named(&app, name))
                .unwrap();
            assert!(
                t.translation.is_finite() && t.rotation.is_finite() && t.scale.is_finite(),
                "{name}: {t:?}"
            );
            if *holds {
                assert_eq!(t.translation, from, "{name} stands");
            }
        }
        let walker = app
            .world()
            .get::<Transform>(entity_named(&app, "walker"))
            .unwrap()
            .translation;
        assert!(walker.x > 10.5, "the walk systems ran: {walker:?}");
        let small = app
            .world()
            .get::<Transform>(entity_named(&app, "ring_small"))
            .unwrap()
            .translation;
        assert!(
            small.distance(Vec3::new(2.0, 0.0, 0.0)) <= 1.5 + 0.2,
            "within its radius: {small:?}"
        );
    }
}
