//! World skill save/load — serialize scenes as complete skill directories.
//!
//! ## Format (v1 — RON)
//!
//! ```text
//! world-name/
//!   SKILL.md           — Skill metadata + description
//!   world.ron          — WorldManifest with inline entities (parametric shapes preserved)
//!   history.jsonl      — Undo/redo history
//!   assets/
//!     meshes/
//!       tree.glb       — Copied mesh assets (relative paths in world.ron)
//!       rock.glb
//!   export/            — Generated on demand via gen_export_world tool
//!     scene.glb        — OR scene.gltf + scene.bin (format selectable)
//! ```

use std::path::{Path, PathBuf};

use bevy::prelude::*;

use crate::gen3d::plugin::resolve_gltf_path;
use localgpt_world_types as wt;

use super::audio::AudioEngine;
use super::behaviors::{BehaviorState, EntityBehaviors};
use super::commands::*;
use super::compat;
use super::plugin::GenWorkspace;
use super::registry::*;

// ---------------------------------------------------------------------------
// Environment snapshot (passed from plugin.rs which has access to Bevy resources)
// ---------------------------------------------------------------------------

pub struct EnvironmentSnapshot {
    pub background_color: Option<[f32; 4]>,
    pub ambient_intensity: Option<f32>,
    pub ambient_color: Option<[f32; 4]>,
}

// ---------------------------------------------------------------------------
// Save world (new RON format)
// ---------------------------------------------------------------------------

/// Copy a texture into the world's `assets/textures/` (once per source) and
/// return its manifest path, relative to `assets/`. A texture already inside
/// `assets/` keeps its place; one that can't be copied keeps its source path.
/// Whether two files have the same bytes (false when either can't be read).
fn files_equal(a: &Path, b: &Path) -> bool {
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn localize_texture(
    source: &str,
    assets_dir: &std::path::Path,
    done: &mut std::collections::HashMap<String, String>,
) -> String {
    if let Some(path) = done.get(source) {
        return path.clone();
    }
    let src = std::path::Path::new(source);
    let canonical_assets = assets_dir.canonicalize().ok();
    let relative = src.canonicalize().ok().and_then(|abs| {
        let base = canonical_assets.as_ref()?;
        abs.strip_prefix(base)
            .ok()
            .map(|r| r.to_string_lossy().replace('\\', "/"))
    });
    let path = relative.unwrap_or_else(|| {
        let textures_dir = assets_dir.join("textures");
        let Some(file_name) = src.file_name().map(|f| f.to_string_lossy().into_owned()) else {
            return source.to_string();
        };
        let mut target = file_name.clone();
        if textures_dir.join(&target).exists() {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            source.hash(&mut hasher);
            let stem = src
                .file_stem()
                .map(|s| s.to_string_lossy())
                .unwrap_or_default();
            let ext = src
                .extension()
                .map(|e| e.to_string_lossy())
                .unwrap_or_default();
            target = format!("{stem}_{:04}.{ext}", hasher.finish() % 10000);
        }
        let copied = std::fs::create_dir_all(&textures_dir)
            .and_then(|_| std::fs::copy(src, textures_dir.join(&target)));
        match copied {
            Ok(_) => format!("textures/{target}"),
            Err(e) => {
                tracing::warn!("Failed to copy texture '{}': {}", source, e);
                source.to_string()
            }
        }
    });
    done.insert(source.to_string(), path.clone());
    path
}

/// What the save reads to warn about what it does not keep: whether an
/// entity is drawn by a mesh, the markers of the placing tools whose parts
/// the format does not carry, and the markers of what the save leaves out.
pub type SaveMarks = (
    (
        Has<Mesh3d>,
        Has<crate::terrain::Terrain>,
        Has<crate::terrain::Path>,
        Has<crate::interaction::TeleportAction>,
        Has<crate::terrain::Foliage>,
        Has<crate::ui::Sign>,
        Has<crate::physics::ForceField>,
        Has<crate::physics::GravityZone>,
    ),
    (
        Has<crate::character::Npc>,
        Has<GltfSource>,
        Has<crate::character::Player>,
        Has<crate::character::SpawnPoint>,
    ),
);

/// The queries that make an entity an NPC, which a save reads.
pub struct NpcQueries<'a, 'w, 's> {
    pub npcs: &'a Query<'w, 's, &'static crate::character::Npc>,
    pub walks: &'a Query<'w, 's, &'static crate::character::NpcBehavior>,
    pub dialogues: &'a Query<'w, 's, &'static crate::character::DialogueTree>,
}

/// What makes an entity an NPC, as the scene has it.
pub struct NpcParts<'a> {
    pub npc: &'a crate::character::Npc,
    pub walk: &'a crate::character::NpcBehavior,
    pub dialogue: Option<&'a crate::character::DialogueTree>,
}

impl NpcQueries<'_, '_, '_> {
    pub fn of(&self, entity: Entity) -> Option<NpcParts<'_>> {
        Some(NpcParts {
            npc: self.npcs.get(entity).ok()?,
            walk: self.walks.get(entity).ok()?,
            dialogue: self.dialogues.get(entity).ok(),
        })
    }
}

/// Write an NPC as the `ext-npc` extension has it: its body as the core's
/// capsule when it has no shape or mesh of its own, and its walk, ground
/// and dialogue in the block. A patrol or wander is a walk that sets the
/// position, which the page forbids beside an orbit, a path follow or a
/// bounce: those are left out of the saved record, and the save says so,
/// as it does for a `dialogue_id`, which the format has no field for.
pub fn save_npc(we: &mut wt::WorldEntity, parts: &NpcParts, warnings: &mut Vec<String>) {
    use crate::character::NpcBehavior;
    if we.shape.is_none() && we.mesh_asset.is_none() {
        we.shape = Some(crate::character::npc::npc_shape());
    }
    let name = we.name.as_str().to_string();
    if matches!(
        parts.walk,
        NpcBehavior::Patrol { .. } | NpcBehavior::Wander { .. }
    ) {
        let before = we.behaviors.len();
        we.behaviors.retain(|b| {
            !matches!(
                b,
                wt::BehaviorDef::Orbit { .. }
                    | wt::BehaviorDef::PathFollow { .. }
                    | wt::BehaviorDef::Bounce { .. }
            )
        });
        if we.behaviors.len() < before {
            warnings.push(format!(
                "'{name}' is saved without its orbit, path_follow or bounce behaviors: \
                 they move a character that walks, which the ext-npc extension forbids"
            ));
        }
    }
    if let Some(id) = &parts.npc.dialogue_id {
        warnings.push(format!(
            "'{name}' is saved without its dialogue_id \"{id}\", which the format has no field for"
        ));
    }
    let block = crate::character::npc::save_block(parts.npc, parts.walk, parts.dialogue, we.id.0);
    we.extra
        .insert(crate::character::ext_npc::EXTENSION.to_string(), block);
}

/// What an entity saved as `saved` will load without: its warning for the
/// save's answer, or none when it comes back whole. An entity drawn by a
/// mesh warns when it is saved with neither a shape nor a mesh asset, unless
/// it is a node of a glTF scene saved by its source (`in_gltf`), which
/// comes back with that scene. A foliage patch is drawn by its mesh file's
/// nodes, so it warns only when saved without a mesh asset. A sign and the
/// force and gravity areas are drawn by parts that are not a mesh on the
/// entity, so their markers warn whatever is saved.
pub fn loads_empty(
    name: &str,
    marks: (bool, bool, bool, bool, bool, bool, bool, bool),
    saved: &wt::WorldEntity,
    in_gltf: bool,
) -> Option<String> {
    let (mesh, terrain, path, teleporter, foliage, sign, force, gravity) = marks;
    let drawn_bare = mesh && saved.shape.is_none() && saved.mesh_asset.is_none() && !in_gltf;
    let missing = if foliage && saved.mesh_asset.is_none() {
        "its foliage instances"
    } else if sign {
        "its text and background"
    } else if force {
        "its force field"
    } else if gravity {
        "its gravity zone"
    } else if !drawn_bare {
        return None;
    } else if terrain {
        "its terrain mesh, material and heights"
    } else if path {
        "its path mesh and material"
    } else if teleporter {
        "its portal mesh, material and teleport"
    } else {
        "its mesh and material"
    };
    Some(format!(
        "'{name}' will load without {missing}, which the save does not keep"
    ))
}

/// The warning for an entity a tool placed that the save leaves out
/// altogether (it has no `GenEntity`), by what marks it.
pub fn left_out(name: &str, marks: (bool, bool, bool, bool)) -> String {
    let (npc, gltf, player, spawn_point) = marks;
    let what = if npc {
        "an NPC"
    } else if gltf {
        "a glTF loaded with gen_load_gltf"
    } else if player {
        "the player"
    } else if spawn_point {
        "a spawn point"
    } else {
        "an entity the save does not keep"
    };
    format!("'{name}' will not be in the saved world: it is {what}, which the save does not keep")
}

/// Add the mesh file path of every reference an edit names, op by op
/// through batches: a spawned entity's, a patch's, and a creation's parts.
fn op_mesh_paths(op: &wt::EditOp, out: &mut std::collections::BTreeSet<String>) {
    match op {
        wt::EditOp::SpawnEntity { entity } => {
            out.extend(entity.mesh_asset.iter().map(|m| m.path.clone()));
        }
        wt::EditOp::ModifyEntity { patch, .. } => {
            if let Some(Some(mesh)) = &patch.mesh_asset {
                out.insert(mesh.path.clone());
            }
        }
        wt::EditOp::ModifyWorld { patch } => out.extend(
            patch
                .creations
                .iter()
                .flatten()
                .flat_map(|c| &c.parts)
                .filter_map(|p| p.mesh_asset.as_ref().map(|m| m.path.clone())),
        ),
        wt::EditOp::Batch { ops } => ops.iter().for_each(|o| op_mesh_paths(o, out)),
        _ => {}
    }
}

/// Copy the hash-named mesh file `name` into the world's `assets/`, from
/// wherever this session finds it, unless a copy with its digest is
/// already there.
fn carry_mesh_file(
    name: &str,
    assets_dir: &Path,
    pending_gltf: &super::plugin::PendingGltfLoads,
) -> Result<(), String> {
    let digest = super::mesh_file::digest_of(name).ok_or("its name is not a digest")?;
    let to = assets_dir.join(name);
    let from = pending_gltf.resolve(None, name);
    if !from.is_file() && !to.is_file() {
        return Err("no folder this session knows holds it".into());
    }
    let from = if from.is_file() { from } else { to.clone() };
    pending_gltf.used(&from);
    super::mesh_file::copy_verified(&from, &to, digest).map_err(|e| e.to_string())
}

/// Whether an ancestor of `entity` is a glTF scene saved by its source. A
/// mesh file named by its digest (one Gen wrote) holds no entity of the
/// world: what is parented under it is saved as its own record.
fn in_saved_gltf(
    entity: Entity,
    parents: &Query<&ChildOf>,
    gltf_sources: &Query<&GltfSource>,
) -> bool {
    let mut at = entity;
    while let Ok(child_of) = parents.get(at) {
        at = child_of.parent();
        if gltf_sources
            .get(at)
            .is_ok_and(|g| !super::mesh_file::is_hash_named(&g.path))
        {
            return true;
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_save_world(
    cmd: SaveWorldCmd,
    workspace: &GenWorkspace,
    registry: &NameRegistry,
    transforms: &Query<&Transform>,
    gen_entities: &Query<&GenEntity>,
    parent_query: &Query<&ChildOf>,
    material_handles: &Query<&MeshMaterial3d<StandardMaterial>>,
    material_assets: &Assets<StandardMaterial>,
    _mesh_handles: &Query<&Mesh3d>,
    _mesh_assets: &Assets<Mesh>,
    audio_engine: &AudioEngine,
    behaviors_query: &Query<&mut EntityBehaviors>,
    parametric_shapes: &Query<&ParametricShape>,
    gltf_sources: &Query<&GltfSource>,
    material_textures: &Query<&MaterialTextures>,
    visibility_query: &Query<&Visibility>,
    directional_lights: &Query<&DirectionalLight>,
    point_lights: &Query<&PointLight>,
    spot_lights: &Query<&SpotLight>,
    projections: &Query<&Projection>,
    env_snapshot: &EnvironmentSnapshot,
    avatar: Option<&AvatarDef>,
    tours: &[TourDef],
    edit_history: &wt::EditHistory,
    modulated: &Query<&localgpt_world_bevy::modulation::Modulated>,
    soundtrack: Option<&wt::SoundtrackDef>,
    authored: &Query<&super::extras::Authored>,
    creations: &super::extras::CreationLibrary,
    save_marks: &Query<SaveMarks>,
    pending_gltf: &super::plugin::PendingGltfLoads,
    npcs: &NpcQueries,
) -> GenResponse {
    // Resolve output directory
    let skill_dir = if let Some(ref path) = cmd.path {
        PathBuf::from(shellexpand::tilde(path).as_ref())
    } else {
        workspace.path.join("skills").join(&cmd.name)
    };

    if let Err(e) = std::fs::create_dir_all(&skill_dir) {
        return GenResponse::Error {
            message: format!("Failed to create skill directory: {}", e),
        };
    }

    // Create assets/meshes directory for localized mesh assets
    let meshes_dir = skill_dir.join("assets").join("meshes");
    if let Err(e) = std::fs::create_dir_all(&meshes_dir) {
        return GenResponse::Error {
            message: format!("Failed to create assets/meshes directory: {}", e),
        };
    }

    // Collect all external mesh paths and build path mapping. A hash-named
    // mesh file keeps its name: it is carried into `assets/` below.
    let mut asset_paths: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (_, entity) in registry.all_names() {
        if let Ok(gltf_src) = gltf_sources.get(entity)
            && !super::mesh_file::is_hash_named(&gltf_src.path)
        {
            asset_paths.insert(gltf_src.path.clone());
        }
    }

    // Copy each mesh to assets/meshes/ and build path mapping: original -> relative
    let mut path_map: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for original_path in asset_paths {
        let resolved = resolve_gltf_path(&original_path, &workspace.path);
        if let Some(resolved) = resolved {
            if let Some(filename) = resolved.file_name() {
                let filename_str = filename.to_string_lossy().into_owned();
                // The same asset localized by an earlier save is reused, not
                // renamed: a name is only taken by *different* content.
                let same_content = meshes_dir.join(&filename_str).is_file()
                    && files_equal(&resolved, &meshes_dir.join(&filename_str));
                // Generate unique filename if there's a conflict
                let unique_filename = if meshes_dir.join(&filename_str).exists() && !same_content {
                    // Add a unique suffix based on path hash to avoid collisions
                    use std::collections::hash_map::DefaultHasher;
                    use std::hash::{Hash, Hasher};
                    let mut hasher = DefaultHasher::new();
                    original_path.hash(&mut hasher);
                    let hash = hasher.finish();
                    let stem = std::path::Path::new(&filename_str)
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| filename_str.clone());
                    let ext = std::path::Path::new(&filename_str)
                        .extension()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "glb".to_string());
                    format!("{}_{}{}.{}", stem, hash % 10000, "", ext)
                } else {
                    filename_str
                };

                if same_content {
                    let relative_path = format!("assets/meshes/{}", unique_filename);
                    path_map.insert(original_path.clone(), relative_path);
                } else if let Err(e) = std::fs::copy(&resolved, meshes_dir.join(&unique_filename)) {
                    tracing::warn!("Failed to copy mesh asset '{}': {}", original_path, e);
                    // Keep original path if copy fails
                    path_map.insert(original_path.clone(), original_path);
                } else {
                    let relative_path = format!("assets/meshes/{}", unique_filename);
                    path_map.insert(original_path.clone(), relative_path);
                }
            } else {
                // Keep original path if we can't extract filename
                path_map.insert(original_path.clone(), original_path);
            }
        } else {
            // Keep original path if we can't resolve it
            path_map.insert(original_path.clone(), original_path);
        }
    }

    // Texture maps are copied into assets/textures/ as they are met below.
    let assets_dir = skill_dir.join("assets");
    let mut texture_map: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();

    // Collect all entities into WorldEntity objects
    let mut world_entities: Vec<wt::WorldEntity> = Vec::new();
    let mut next_id: u64 = 1;
    // Parts expanded under instances, by instance id: folded back into the
    // instances' overrides instead of being written.
    let mut instance_parts: std::collections::HashMap<
        wt::EntityId,
        Vec<(wt::EntityName, wt::WorldEntity)>,
    > = std::collections::HashMap::new();
    // Entities saved without the parts that draw them, for the answer.
    let mut loads_empty_warnings: Vec<String> = Vec::new();
    // Mesh files the save could not carry, for the answer.
    let mut warnings_carry: Vec<String> = Vec::new();

    for (name, bevy_entity) in registry.all_names() {
        let npc = npcs.of(bevy_entity);
        let entity_id = match gen_entities.get(bevy_entity) {
            // Skip camera — stored separately
            Ok(gen_ent) if gen_ent.entity_type == GenEntityType::Camera => continue,
            Ok(gen_ent) => gen_ent.world_id,
            Err(_) => match (&npc, registry.get_id(bevy_entity)) {
                // An NPC `gen_add_npc` placed is written under the id it
                // was registered with.
                (Some(_), Some(id)) => id,
                _ => {
                    // A live entity a tool placed (a glTF import, the
                    // player, a spawn point) has no id, so it is not
                    // written: say so.
                    if let Ok((_, left)) = save_marks.get(bevy_entity) {
                        loads_empty_warnings.push(left_out(name, left));
                    }
                    continue;
                }
            },
        };
        if entity_id.0 >= next_id {
            next_id = entity_id.0 + 1;
        }

        let transform = transforms.get(bevy_entity).copied().unwrap_or_default();
        let euler = transform.rotation.to_euler(EulerRot::XYZ);

        let mut we = wt::WorldEntity::new(entity_id.0, name);
        // Transforms, materials and lights read here are authored values:
        // modulation is taken back out before `Update` and only re-applied
        // for rendering (see world-bevy's `modulation`).
        if let Ok(modulated) = modulated.get(bevy_entity) {
            we.modulations = modulated.defs().cloned().collect();
        }
        we.transform = wt::WorldTransform {
            position: transform.translation.to_array(),
            rotation_degrees: [
                euler.0.to_degrees(),
                euler.1.to_degrees(),
                euler.2.to_degrees(),
            ],
            scale: transform.scale.to_array(),
            visible: visibility_query
                .get(bevy_entity)
                .map(|v| *v != Visibility::Hidden)
                .unwrap_or(true),
        };

        // Parent
        if let Ok(child_of) = parent_query.get(bevy_entity)
            && let Some(parent_name) = registry.get_name(child_of.parent())
            && let Some(parent_bevy) = registry.get_entity(parent_name)
            && let Some(parent_id) = gen_entities
                .get(parent_bevy)
                .map(|g| g.world_id)
                .ok()
                .or_else(|| registry.get_id(parent_bevy))
        {
            we.parent = Some(parent_id);
        }

        // Shape (from ParametricShape component — preserves dimensions!)
        if let Ok(param) = parametric_shapes.get(bevy_entity) {
            we.shape = Some(param.shape.clone());
        }

        // Mesh asset (imported glTF source path; localized below)
        if let Ok(gltf_src) = gltf_sources.get(bevy_entity) {
            we.mesh_asset = Some(gltf_src.mesh_asset());
        }

        // Material
        if let Ok(mat_handle) = material_handles.get(bevy_entity)
            && let Some(mat) = material_assets.get(&mat_handle.0)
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
            if let Ok(textures) = material_textures.get(bevy_entity)
                && let Some(def) = we.material.as_mut()
            {
                textures.apply_to(def, |source| {
                    localize_texture(source, &assets_dir, &mut texture_map)
                });
            }
        }

        // Light — extract from Bevy light components (any entity type can have a light)
        {
            if let Ok(dl) = directional_lights.get(bevy_entity) {
                let c = dl.color.to_srgba();
                let dir = transform.forward().as_vec3().to_array();
                we.light = Some(wt::LightDef {
                    light_type: wt::LightType::Directional,
                    color: [c.red, c.green, c.blue, c.alpha],
                    intensity: dl.illuminance,
                    direction: Some(dir),
                    shadows: dl.shadow_maps_enabled,
                    range: None,
                    outer_angle: None,
                    inner_angle: None,
                });
            } else if let Ok(pl) = point_lights.get(bevy_entity) {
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
            } else if let Ok(sl) = spot_lights.get(bevy_entity) {
                let c = sl.color.to_srgba();
                let dir = transform.forward().as_vec3().to_array();
                we.light = Some(wt::LightDef {
                    light_type: wt::LightType::Spot,
                    color: [c.red, c.green, c.blue, c.alpha],
                    intensity: sl.intensity,
                    direction: Some(dir),
                    shadows: sl.shadow_maps_enabled,
                    range: Some(sl.range),
                    outer_angle: Some(sl.outer_angle),
                    inner_angle: Some(sl.inner_angle),
                });
            }
        }

        // Behaviors
        if let Ok(eb) = behaviors_query.get(bevy_entity) {
            for inst in &eb.behaviors {
                we.behaviors.push((&inst.def).into());
            }
        }

        // Audio emitter (check if this entity has audio attached)
        // Audio emitters are tracked in AudioEngine.emitter_meta by name.
        if let Some(meta) = audio_engine.emitter_meta.get(name) {
            let source = meta.sound.clone();
            we.audio = Some(wt::AudioDef {
                kind: wt::AudioKind::Sfx,
                source,
                volume: meta.base_volume,
                radius: Some(meta.radius),
                rolloff: wt::Rolloff::InverseSquare,
            });
        }

        // The authored record wins wherever the scene agrees with it
        // (`extras::reconcile`): exact numbers, and everything the scene's
        // components can't hold.
        let mut part_of = None;
        if let Ok(record) = authored.get(bevy_entity) {
            // An NPC's walk moves it as behaviors do: where it stands now
            // is not an edit.
            let animated = !we.behaviors.is_empty()
                || !we.modulations.is_empty()
                || !record.entity.triggers.is_empty()
                || npc.is_some();
            let (out, drifted) = super::extras::reconcile(&record.entity, &we, animated);
            if !drifted.is_empty() {
                tracing::debug!(
                    "Save: '{name}': {} changed without updating its record; saving the scene's",
                    drifted.join(", ")
                );
            }
            we = out;
            part_of = record.part_of.clone();
        }
        // Texture maps copied into the world, meshes at their copied paths
        // (hashed below).
        if let (Ok(textures), Some(def)) =
            (material_textures.get(bevy_entity), we.material.as_mut())
        {
            textures.apply_to(def, |source| {
                localize_texture(source, &assets_dir, &mut texture_map)
            });
        }
        if let Some(mesh) = we.mesh_asset.as_mut() {
            if let Some(relative) = path_map.get(&mesh.path) {
                mesh.path = relative.clone();
            }
            mesh.sha256 = None;
        }
        if let Some(npc) = &npc {
            save_npc(&mut we, npc, &mut loads_empty_warnings);
        }
        if let Some(link) = part_of {
            instance_parts
                .entry(link.instance)
                .or_default()
                .push((link.part.clone(), we));
            continue;
        }

        if let Ok((marks, _)) = save_marks.get(bevy_entity)
            && let Some(warning) = loads_empty(
                name,
                marks,
                &we,
                in_saved_gltf(bevy_entity, parent_query, gltf_sources),
            )
        {
            loads_empty_warnings.push(warning);
        }
        world_entities.push(we);
    }

    // The reusable creations, with their parts' meshes at the paths this
    // save copied them to; then every mesh reference gets its file's hash,
    // and each instance's parts fold back into its overrides.
    let mut library = creations.clone();
    for part in library
        .creations
        .iter_mut()
        .flat_map(|c| c.parts.iter_mut())
    {
        if let Some(mesh) = part.mesh_asset.as_mut() {
            if let Some(relative) = path_map.get(&mesh.path) {
                mesh.path = relative.clone();
            }
            mesh.sha256 = None;
        }
    }
    // Every hash-named mesh file the world or its history names, carried
    // into `assets/` under its own name, so history at any revision finds
    // the bytes it used.
    {
        let mut carried = std::collections::BTreeSet::new();
        for we in world_entities
            .iter()
            .chain(instance_parts.values().flatten().map(|(_, we)| we))
            .chain(library.creations.iter().flat_map(|c| c.parts.iter()))
        {
            if let Some(mesh) = &we.mesh_asset {
                carried.insert(mesh.path.clone());
            }
        }
        for edit in &edit_history.edits {
            op_mesh_paths(&edit.op, &mut carried);
            op_mesh_paths(&edit.inverse, &mut carried);
        }
        carried.retain(|p| super::mesh_file::is_hash_named(p));
        for name in carried {
            if let Err(e) = carry_mesh_file(&name, &assets_dir, pending_gltf) {
                warnings_carry.push(format!("mesh file '{name}' is not in the saved world: {e}"));
            }
        }
    }
    let mut digests: std::collections::HashMap<String, Option<String>> =
        std::collections::HashMap::new();
    let mut hash = |mesh: &mut wt::MeshAssetRef| {
        mesh.sha256 = digests
            .entry(mesh.path.clone())
            .or_insert_with(|| {
                super::extras::file_sha256(&super::plugin::resolve_mesh_asset_path(
                    Some(&skill_dir),
                    &mesh.path,
                ))
                // A hash-named file the save could not carry still says
                // which bytes it names.
                .or_else(|| super::mesh_file::digest_of(&mesh.path).map(str::to_string))
            })
            .clone();
    };
    for we in world_entities
        .iter_mut()
        .chain(instance_parts.values_mut().flatten().map(|(_, we)| we))
        .chain(
            library
                .creations
                .iter_mut()
                .flat_map(|c| c.parts.iter_mut()),
        )
    {
        if let Some(mesh) = we.mesh_asset.as_mut() {
            hash(mesh);
        }
    }
    library.fold_parts(&mut world_entities, &instance_parts);
    // Only creations something still uses are kept.
    library.creations.retain(|c| {
        world_entities
            .iter()
            .any(|e| e.instance_of.as_ref().is_some_and(|i| i.creation == c.id))
    });

    // Collect ambient audio as root-level entities
    if let Some(ref ambience_cmd) = audio_engine.last_ambience {
        for layer in &ambience_cmd.layers {
            let source: wt::AudioSource = (&layer.sound).into();
            let mut we = wt::WorldEntity::new(next_id, format!("ambience_{}", layer.name));
            next_id += 1;
            we.audio = Some(wt::AudioDef {
                kind: wt::AudioKind::Ambient,
                source,
                volume: layer.volume,
                radius: None, // global
                rolloff: wt::Rolloff::InverseSquare,
            });
            world_entities.push(we);
        }
    }

    // Camera
    let camera_def = registry.get_entity("main_camera").and_then(|e| {
        transforms.get(e).ok().map(|t| {
            let forward = t.forward().as_vec3();
            let look_at = t.translation + forward * 10.0;
            let fov_degrees = projections
                .get(e)
                .ok()
                .and_then(|p| match p {
                    Projection::Perspective(pp) => Some(pp.fov.to_degrees()),
                    _ => None,
                })
                .unwrap_or(45.0);
            wt::CameraDef {
                position: t.translation.to_array(),
                look_at: look_at.to_array(),
                fov_degrees,
            }
        })
    });

    // Environment
    let environment =
        if env_snapshot.background_color.is_some() || env_snapshot.ambient_intensity.is_some() {
            Some(wt::EnvironmentDef {
                background_color: env_snapshot.background_color,
                ambient_intensity: env_snapshot.ambient_intensity,
                ambient_color: env_snapshot.ambient_color,
                fog_density: None,
                fog_color: None,

                extra: ::std::collections::BTreeMap::new(),
            })
        } else {
            None
        };

    // Build the manifest
    let manifest = wt::WorldManifest {
        version: wt::world::WORLD_SCHEMA_VERSION,
        meta: wt::WorldMeta {
            name: cmd.name.clone(),
            description: cmd.description.clone(),
            time_of_day: None,
            tags: None,
            source: None,
            variation_group: None,
            variation: None,
            style_ref: None,
            compliance: Some(wt::ComplianceMeta::default()),
            ext_provenance: None,
        },
        environment,
        camera: camera_def,
        avatar: avatar.map(|a| a.into()),
        tours: tours.iter().map(|t| t.into()).collect(),
        soundtrack: soundtrack.cloned(),
        ambience: Vec::new(),
        // By id, so the same scene saves byte-identically however the name
        // registry happened to iterate.
        entities: {
            let mut entities = world_entities;
            entities.sort_by_key(|e| e.id.0);
            entities
        },
        creations: library.creations,
        next_entity_id: next_id,
    };

    // Validate before saving
    let validation_issues =
        wt::validation::validate_manifest(&manifest, &wt::WorldLimits::default());
    let mut warnings: Vec<String> = validation_issues
        .iter()
        .map(|i| i.message.clone())
        .collect();
    loads_empty_warnings.sort();
    warnings.extend(loads_empty_warnings);
    warnings.extend(warnings_carry);
    for issue in &validation_issues {
        match issue.severity {
            wt::Severity::Warning => tracing::warn!("Save validation: {}", issue.message),
            wt::Severity::Error => tracing::error!("Save validation: {}", issue.message),
        }
    }

    // Write world.ron
    let ron_str = ron::ser::to_string_pretty(&manifest, ron::ser::PrettyConfig::default())
        .unwrap_or_else(|e| {
            tracing::error!("RON serialization failed: {}", e);
            String::new()
        });
    if let Err(e) = std::fs::write(skill_dir.join("world.ron"), &ron_str) {
        return GenResponse::Error {
            message: format!("Failed to write world.ron: {}", e),
        };
    }

    // Write SKILL.md
    let description = cmd.description.as_deref().unwrap_or("A generated 3D world");
    let skill_md = format!(
        r#"---
name: "{name}"
description: "{description}"
user-invocable: true
metadata:
  type: "world"
useWhen:
  - contains: "{name}"
---
# {name}

{description}

This is a gen world skill. Load it with `gen_load_world` to restore the 3D scene,
behaviors, audio, avatar, and tours.

To export for external viewers, use `gen_export_world` with format "glb" or "gltf".
"#,
        name = cmd.name,
        description = description,
    );
    if let Err(e) = std::fs::write(skill_dir.join("SKILL.md"), &skill_md) {
        return GenResponse::Error {
            message: format!("Failed to write SKILL.md: {}", e),
        };
    }

    // Write undo history as JSONL (one WorldEdit per line)
    if !edit_history.edits.is_empty() {
        let mut lines = String::new();
        for edit in &edit_history.edits {
            if let Ok(line) = serde_json::to_string(edit) {
                lines.push_str(&line);
                lines.push('\n');
            }
        }
        // Also store cursor position as a metadata line
        lines.push_str(&format!("{{\"_cursor\":{}}}\n", edit_history.cursor));
        if let Err(e) = std::fs::write(skill_dir.join("history.jsonl"), &lines) {
            // Non-fatal — undo history is optional
            tracing::warn!("Failed to write history.jsonl: {}", e);
        }
    }

    GenResponse::WorldSaved {
        path: skill_dir.to_string_lossy().into_owned(),
        skill_name: cmd.name,
        warnings,
    }
}

// ---------------------------------------------------------------------------
// Load world (RON format)
// ---------------------------------------------------------------------------

/// Result of parsing a world skill directory (returned to plugin.rs for ECS application).
pub struct WorldLoadResult {
    pub world_path: String,
    /// Entities to spawn directly from WorldManifest.
    pub world_entities: Vec<wt::WorldEntity>,
    pub ambience: Option<AmbienceCmd>,
    pub emitters: Vec<AudioEmitterCmd>,
    pub environment: Option<EnvironmentCmd>,
    pub camera: Option<CameraCmd>,
    pub avatar: Option<AvatarDef>,
    pub tours: Vec<TourDef>,
    pub entity_count: usize,
    pub behavior_count: usize,
    /// Restored edit history from history.jsonl (if present).
    pub edit_history: Option<wt::EditHistory>,
    /// The song the world performs: curves that drive its modulations, and
    /// the audio file when one ships with the world.
    pub soundtrack: Option<wt::SoundtrackDef>,
    /// The world's reusable creations; `world_entities` already has their
    /// instances expanded into parts.
    pub creations: Vec<wt::CreationDef>,
}

pub fn handle_load_world(
    path: &str,
    workspace: &GenWorkspace,
    _behavior_state: &mut BehaviorState,
) -> Result<WorldLoadResult, String> {
    let world_dir = resolve_world_path(path, &workspace.path)
        .ok_or_else(|| format!("World skill not found: {}", path))?;

    let ron_path = world_dir.join("world.ron");
    if !ron_path.exists() {
        return Err(format!(
            "No world.ron found in {}. Save a world first with gen_save_world.",
            world_dir.display()
        ));
    }
    load_ron_world(&world_dir, &ron_path)
}

/// Load a world from the new RON format.
fn load_ron_world(world_dir: &Path, ron_path: &Path) -> Result<WorldLoadResult, String> {
    let ron_str = std::fs::read_to_string(ron_path)
        .map_err(|e| format!("Failed to read world.ron: {}", e))?;
    let mut manifest: wt::WorldManifest =
        ron::from_str(&ron_str).map_err(|e| format!("Failed to parse world.ron: {}", e))?;

    // Check version compatibility
    if let Err(e) = manifest.check_version() {
        return Err(format!(
            "World '{}' is incompatible: {}. \
             Try regenerating the world or using an older version of localgpt-gen.",
            manifest.meta.name, e
        ));
    }

    // Multi-file detection: references live beside the manifest
    // (files.ron) or, legacy, inside its text — either way, entities
    // load from separate files instead of inline.
    let refs = file_refs_for(world_dir, &ron_str);
    if refs.is_multi_file() {
        return load_multi_file_world(world_dir, &manifest, &refs);
    }

    // Instances of reusable creations spawn as their parts.
    manifest.expand_instances();

    // Extract ambient audio from entities (kind == Ambient, radius == None)
    let mut ambience_layers: Vec<AmbienceLayerDef> = Vec::new();
    let mut emitters: Vec<AudioEmitterCmd> = Vec::new();
    let mut scene_entities: Vec<wt::WorldEntity> = Vec::new();

    for entity in &manifest.entities {
        if let Some(ref audio) = entity.audio {
            if audio.kind == wt::AudioKind::Ambient && audio.radius.is_none() {
                // This is an ambient layer — extract to legacy format for audio engine
                if let Some(ambient_sound) = compat::audio_source_to_ambient(&audio.source) {
                    ambience_layers.push(AmbienceLayerDef {
                        name: entity
                            .name
                            .as_str()
                            .strip_prefix("ambience_")
                            .unwrap_or(entity.name.as_str())
                            .to_string(),
                        sound: ambient_sound,
                        volume: audio.volume,
                    });
                }
                // Don't include ambient-only entities in scene spawn
                if entity.shape.is_none() && entity.light.is_none() {
                    continue;
                }
            } else if let Some(emitter_sound) = compat::audio_source_to_emitter(&audio.source) {
                // Spatial emitter
                emitters.push(AudioEmitterCmd {
                    name: entity.name.as_str().to_string(),
                    entity: Some(entity.name.as_str().to_string()),
                    position: Some(entity.transform.position),
                    sound: emitter_sound,
                    radius: audio.radius.unwrap_or(20.0),
                    volume: audio.volume,
                });
            }
        }
        scene_entities.push(entity.clone());
    }

    // Count behaviors across all entities
    let behavior_count: usize = scene_entities.iter().map(|e| e.behaviors.len()).sum();

    let ambience = if ambience_layers.is_empty() {
        None
    } else {
        Some(AmbienceCmd {
            layers: ambience_layers,
            master_volume: None,
            reverb: None,
        })
    };

    let environment = manifest.environment.as_ref().map(|e| EnvironmentCmd {
        background_color: e.background_color,
        ambient_light: e.ambient_intensity,
        ambient_color: e.ambient_color,
    });

    let camera = manifest.camera.as_ref().map(|c| CameraCmd {
        position: c.position,
        look_at: c.look_at,
        fov_degrees: c.fov_degrees,
    });

    let avatar = manifest.avatar.as_ref().map(|a| a.into());
    let tours: Vec<TourDef> = manifest.tours.iter().map(|t| t.into()).collect();
    let entity_count = scene_entities.len();

    // Load edit history from history.jsonl if present
    let edit_history = load_edit_history(&world_dir.join("history.jsonl"));

    Ok(WorldLoadResult {
        world_path: world_dir.to_string_lossy().into_owned(),
        world_entities: scene_entities,
        ambience,
        emitters,
        environment,
        camera,
        avatar,
        tours,
        entity_count,
        behavior_count,
        edit_history,
        soundtrack: manifest.soundtrack.clone(),
        creations: manifest.creations.clone(),
    })
}

/// Load edit history from a JSONL file. Returns None if file doesn't exist or has errors.
fn load_edit_history(path: &std::path::Path) -> Option<wt::EditHistory> {
    let content = std::fs::read_to_string(path).ok()?;
    let mut edits = Vec::new();
    let mut cursor = 0usize;

    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        // Check for cursor metadata line
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(line)
            && let Some(c) = val.get("_cursor").and_then(|v| v.as_u64())
        {
            cursor = c as usize;
            continue;
        }
        // Parse as WorldEdit
        match serde_json::from_str::<wt::WorldEdit>(line) {
            Ok(edit) => edits.push(edit),
            Err(e) => {
                tracing::warn!("Skipping malformed history line: {}", e);
            }
        }
    }

    if edits.is_empty() {
        return None;
    }

    // Clamp cursor to valid range
    let cursor = cursor.min(edits.len());

    Some(wt::EditHistory { edits, cursor })
}

// ---------------------------------------------------------------------------
// Multi-file world load (v2)
// ---------------------------------------------------------------------------

/// Load a world from the multi-file format where entities are in separate region files.
/// Gen's multi-file skill convention. Draft 0.3 took file references
/// out of the world manifest (a package is one directory, entities
/// inline); the region/behavior/audio/avatar files a large skill splits
/// into are named here instead — beside `world.ron` in `files.ron`, or
/// (legacy skills) embedded in `world.ron` itself, read by scanning the
/// raw text before the manifest parse drops them.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct GenFileRefs {
    pub layout_file: Option<String>,
    pub region_files: Option<Vec<String>>,
    pub behavior_files: Option<Vec<String>>,
    pub audio_files: Option<Vec<String>>,
    pub avatar_file: Option<String>,
}

impl GenFileRefs {
    /// True when any reference is present (the multi-file case).
    pub fn is_multi_file(&self) -> bool {
        self.layout_file.is_some()
            || self.region_files.is_some()
            || self.behavior_files.is_some()
            || self.audio_files.is_some()
            || self.avatar_file.is_some()
    }

    /// The sidecar's set references win over legacy embedded ones.
    pub fn overlay(&mut self, other: GenFileRefs) {
        fn set<T>(mine: &mut Option<T>, theirs: Option<T>) {
            if theirs.is_some() {
                *mine = theirs;
            }
        }
        let GenFileRefs {
            layout_file,
            region_files,
            behavior_files,
            audio_files,
            avatar_file,
        } = other;
        set(&mut self.layout_file, layout_file);
        set(&mut self.region_files, region_files);
        set(&mut self.behavior_files, behavior_files);
        set(&mut self.audio_files, audio_files);
        set(&mut self.avatar_file, avatar_file);
    }
}

/// Pull the five legacy reference keys out of a raw manifest text (RON
/// or JSON); the manifest parses from what remains, its own serde
/// dropping keys it no longer carries.
pub fn split_file_refs(raw: &str) -> GenFileRefs {
    let mut value: serde_json::Value = ron::from_str(raw)
        .or_else(|_| serde_json::from_str(raw))
        .unwrap_or_default();
    let mut taken = serde_json::Map::new();
    if let serde_json::Value::Object(map) = &mut value {
        for key in [
            "layout_file",
            "region_files",
            "behavior_files",
            "audio_files",
            "avatar_file",
        ] {
            if let Some(v) = map.remove(key) {
                taken.insert(key.to_string(), v);
            }
        }
    }
    serde_json::from_value(serde_json::Value::Object(taken)).unwrap_or_default()
}

/// A skill's file references: the sidecar (`files.ron`) when present,
/// overlaid on whatever a legacy manifest text embedded.
fn file_refs_for(world_dir: &Path, raw_manifest: &str) -> GenFileRefs {
    let mut refs = split_file_refs(raw_manifest);
    if let Ok(text) = std::fs::read_to_string(world_dir.join("files.ron"))
        && let Ok(sidecar) = ron::from_str::<GenFileRefs>(&text)
    {
        refs.overlay(sidecar);
    }
    refs
}

fn load_multi_file_world(
    world_dir: &Path,
    manifest: &wt::WorldManifest,
    refs: &GenFileRefs,
) -> Result<WorldLoadResult, String> {
    let mut all_entities: Vec<wt::WorldEntity> = Vec::new();

    // Load entities from region files
    if let Some(ref region_files) = refs.region_files {
        for rel_path in region_files {
            let path = world_dir.join(rel_path);
            let ron_str = std::fs::read_to_string(&path)
                .map_err(|e| format!("Failed to read {}: {}", rel_path, e))?;
            let region: wt::RegionEntities = ron::from_str(&ron_str)
                .map_err(|e| format!("Failed to parse {}: {}", rel_path, e))?;
            all_entities.extend(region.entities);
        }
    }

    // Also include any inline entities (hybrid format)
    all_entities.extend(manifest.entities.clone());

    // Instances of reusable creations spawn as their parts.
    let first_id = all_entities
        .iter()
        .map(|e| e.id.0 + 1)
        .max()
        .unwrap_or(1)
        .max(manifest.next_entity_id);
    let all_entities = wt::expand_instances(&all_entities, &manifest.creations, first_id);

    // Load behavior files (parsed for validation; behaviors are already on entities)
    if let Some(ref behavior_files) = refs.behavior_files {
        for rel_path in behavior_files {
            let path = world_dir.join(rel_path);
            let ron_str = std::fs::read_to_string(&path)
                .map_err(|e| format!("Failed to read {}: {}", rel_path, e))?;
            let _library: wt::BehaviorLibrary = ron::from_str(&ron_str)
                .map_err(|e| format!("Failed to parse {}: {}", rel_path, e))?;
            // Behaviors are applied after entity spawning; library stored for later use
        }
    }

    // Load audio files
    if let Some(ref audio_files) = refs.audio_files {
        for rel_path in audio_files {
            let path = world_dir.join(rel_path);
            let ron_str = std::fs::read_to_string(&path)
                .map_err(|e| format!("Failed to read {}: {}", rel_path, e))?;
            let _audio: wt::AudioSpec = ron::from_str(&ron_str)
                .map_err(|e| format!("Failed to parse {}: {}", rel_path, e))?;
            // Audio specs are converted to commands during entity spawning
        }
    }

    // Process entities for audio extraction (same logic as v1 path)
    let mut ambience_layers: Vec<AmbienceLayerDef> = Vec::new();
    let mut emitters: Vec<AudioEmitterCmd> = Vec::new();
    let mut scene_entities: Vec<wt::WorldEntity> = Vec::new();

    for entity in &all_entities {
        if let Some(ref audio) = entity.audio {
            if audio.kind == wt::AudioKind::Ambient && audio.radius.is_none() {
                if let Some(ambient_sound) = compat::audio_source_to_ambient(&audio.source) {
                    ambience_layers.push(AmbienceLayerDef {
                        name: entity
                            .name
                            .as_str()
                            .strip_prefix("ambience_")
                            .unwrap_or(entity.name.as_str())
                            .to_string(),
                        sound: ambient_sound,
                        volume: audio.volume,
                    });
                }
                if entity.shape.is_none() && entity.light.is_none() {
                    continue;
                }
            } else if let Some(emitter_sound) = compat::audio_source_to_emitter(&audio.source) {
                emitters.push(AudioEmitterCmd {
                    name: entity.name.as_str().to_string(),
                    entity: Some(entity.name.as_str().to_string()),
                    position: Some(entity.transform.position),
                    sound: emitter_sound,
                    radius: audio.radius.unwrap_or(20.0),
                    volume: audio.volume,
                });
            }
        }
        scene_entities.push(entity.clone());
    }

    let behavior_count: usize = scene_entities.iter().map(|e| e.behaviors.len()).sum();
    let entity_count = scene_entities.len();

    let ambience = if ambience_layers.is_empty() {
        None
    } else {
        Some(AmbienceCmd {
            layers: ambience_layers,
            master_volume: None,
            reverb: None,
        })
    };

    let environment = manifest.environment.as_ref().map(|e| EnvironmentCmd {
        background_color: e.background_color,
        ambient_light: e.ambient_intensity,
        ambient_color: e.ambient_color,
    });

    let camera = manifest.camera.as_ref().map(|c| CameraCmd {
        position: c.position,
        look_at: c.look_at,
        fov_degrees: c.fov_degrees,
    });

    let avatar = manifest.avatar.as_ref().map(|a| a.into());
    let tours: Vec<TourDef> = manifest.tours.iter().map(|t| t.into()).collect();

    let edit_history = load_edit_history(&world_dir.join("history.jsonl"));

    Ok(WorldLoadResult {
        world_path: world_dir.to_string_lossy().into_owned(),
        world_entities: scene_entities,
        ambience,
        emitters,
        environment,
        camera,
        avatar,
        tours,
        entity_count,
        behavior_count,
        edit_history,
        soundtrack: manifest.soundtrack.clone(),
        creations: manifest.creations.clone(),
    })
}

// ---------------------------------------------------------------------------
// Multi-file world save helpers
// ---------------------------------------------------------------------------

/// Save world in multi-file format, writing region files and a root manifest with file references.
#[allow(clippy::too_many_arguments)]
pub fn save_multi_file_world(
    skill_dir: &Path,
    cmd: &SaveWorldCmd,
    world_entities: Vec<wt::WorldEntity>,
    environment: Option<wt::EnvironmentDef>,
    camera_def: Option<wt::CameraDef>,
    avatar: Option<wt::AvatarDef>,
    tours: Vec<wt::TourDef>,
    next_id: u64,
    pending_writes: &mut super::pending_writes::PendingWrites,
    generation_log: &super::generation_log::GenerationLog,
) -> Result<(), String> {
    // Create subdirectories
    for subdir in &["regions", "layout", "behaviors", "audio", "avatar", "meta"] {
        let dir = skill_dir.join(subdir);
        std::fs::create_dir_all(&dir).map_err(|e| format!("Failed to create {}: {}", subdir, e))?;
    }

    // 1. Flush PendingWrites to disk
    if !pending_writes.is_empty() {
        pending_writes
            .flush_all(skill_dir)
            .map_err(|e| format!("Failed to flush pending writes: {}", e))?;
    }

    // 2. Group remaining entities by region_id (if they have one from BlockoutGenerated)
    // For now, put all entities in a single "main" region if no region grouping exists
    let mut region_groups: std::collections::HashMap<String, Vec<wt::WorldEntity>> =
        std::collections::HashMap::new();
    for entity in &world_entities {
        // Use entity name prefix as a heuristic for region grouping,
        // or "main" if no region info is available
        let region_id = "main".to_string();
        region_groups
            .entry(region_id)
            .or_default()
            .push(entity.clone());
    }

    // 3. Write region .ron files
    let mut region_paths: Vec<String> = Vec::new();
    for (region_id, entities) in &region_groups {
        let id_min = entities.iter().map(|e| e.id.0 as u32).min().unwrap_or(0);
        let id_max = entities
            .iter()
            .map(|e| e.id.0 as u32 + 1)
            .max()
            .unwrap_or(0);
        let region = wt::RegionEntities {
            region_id: region_id.clone(),
            bounds: None,
            id_range: (id_min, id_max),
            entities: entities.clone(),
        };
        let ron_str = ron::ser::to_string_pretty(&region, ron::ser::PrettyConfig::default())
            .map_err(|e| format!("Failed to serialize region {}: {}", region_id, e))?;
        let rel_path = format!("regions/{}.ron", region_id);
        std::fs::write(skill_dir.join(&rel_path), &ron_str)
            .map_err(|e| format!("Failed to write {}: {}", rel_path, e))?;
        region_paths.push(rel_path);
    }

    // 4. Write root world.ron with file references (empty entities — they're in region files)
    let description = cmd.description.as_deref().unwrap_or("A generated 3D world");
    let manifest = wt::WorldManifest {
        version: wt::world::WORLD_SCHEMA_VERSION,
        meta: wt::WorldMeta {
            name: cmd.name.clone(),
            description: Some(description.to_string()),
            time_of_day: None,
            tags: None,
            source: None,
            variation_group: None,
            variation: None,
            style_ref: None,
            compliance: Some(wt::ComplianceMeta::default()),
            ext_provenance: None,
        },
        environment,
        camera: camera_def,
        avatar: avatar.clone(),
        tours: tours.clone(),
        soundtrack: None,
        ambience: Vec::new(),
        entities: vec![], // Entities are in region files
        creations: Vec::new(),
        next_entity_id: next_id,
    };
    // Draft 0.3 took file references out of the manifest; the skill's
    // split lives in files.ron beside it (the loader reads legacy
    // embedded references from old world.ron texts too).
    let file_refs = GenFileRefs {
        layout_file: skill_dir
            .join("layout/blockout.ron")
            .exists()
            .then(|| "layout/blockout.ron".to_string()),
        region_files: Some(region_paths.clone()),
        behavior_files: None,
        audio_files: None,
        avatar_file: avatar.is_some().then(|| "avatar/player.ron".to_string()),
    };

    let ron_str = ron::ser::to_string_pretty(&manifest, ron::ser::PrettyConfig::default())
        .map_err(|e| format!("RON serialization failed: {}", e))?;
    std::fs::write(skill_dir.join("world.ron"), &ron_str)
        .map_err(|e| format!("Failed to write world.ron: {}", e))?;
    let refs_str = ron::ser::to_string_pretty(&file_refs, ron::ser::PrettyConfig::default())
        .map_err(|e| format!("RON serialization failed: {}", e))?;
    std::fs::write(skill_dir.join("files.ron"), &refs_str)
        .map_err(|e| format!("Failed to write files.ron: {}", e))?;

    // 5. Write rich SKILL.md
    let regions_info: Vec<(String, u32)> = region_groups
        .iter()
        .map(|(id, entities)| (id.clone(), entities.len() as u32))
        .collect();
    let skill_md = generate_skill_md(
        &cmd.name,
        description,
        "iterative-multi-file",
        &regions_info,
    );
    std::fs::write(skill_dir.join("SKILL.md"), &skill_md)
        .map_err(|e| format!("Failed to write SKILL.md: {}", e))?;

    // 6. Write generation log if present
    if !generation_log.entries.is_empty() {
        generation_log
            .write_jsonl(&skill_dir.join("meta/generation-log.jsonl"))
            .map_err(|e| format!("Failed to write generation log: {}", e))?;
    }

    // 7. Write .sync.ron placeholder
    let sync_placeholder = "(overall_status: Clean, domains: [])";
    std::fs::write(skill_dir.join("meta/.sync.ron"), sync_placeholder)
        .map_err(|e| format!("Failed to write .sync.ron: {}", e))?;

    Ok(())
}

/// Generate a rich SKILL.md with architecture index for multi-file worlds.
pub fn generate_skill_md(
    name: &str,
    description: &str,
    strategy: &str,
    regions: &[(String, u32)],
) -> String {
    let mut region_table = String::new();
    for (region_id, count) in regions {
        region_table.push_str(&format!(
            "| `regions/{}.ron` | Region | {} entities |\n",
            region_id, count
        ));
    }

    format!(
        r#"---
name: "{name}"
description: "{description}"
type: world
version: "2.0"
generation_strategy: "{strategy}"
user-invocable: true
metadata:
  type: "world"
useWhen:
  - contains: "{name}"
---
# {name}

{description}

## Architecture Index

| File | Domain | Contents |
|------|--------|----------|
| `world.ron` | Root | Manifest, environment, camera |
{region_table}| `layout/blockout.ron` | Layout | Spatial regions, terrain |
| `meta/generation-log.jsonl` | Meta | Tool invocation log |

## Generation Strategy

**Strategy:** `{strategy}`

This world was generated using the iterative multi-file pipeline.
Each region is stored in a separate file for incremental updates.

## Loading

Load with `gen_load_world` to restore the full 3D scene.
Export with `gen_export_world` for external viewers.

## Regeneration Notes

Individual regions can be regenerated without affecting others.
Use `gen_load_region` / `gen_unload_region` for selective editing.
"#,
        name = name,
        description = description,
        strategy = strategy,
        region_table = region_table,
    )
}

// ---------------------------------------------------------------------------
// Fork world
// ---------------------------------------------------------------------------

/// Copy a directory tree recursively.
fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Fork an existing world skill directory to a new name with attribution.
pub fn handle_fork_world(
    source: &str,
    new_name: &str,
    workspace: &GenWorkspace,
) -> Result<(String, Vec<String>), String> {
    let mut warnings: Vec<String> = Vec::new();

    // 1. Resolve source directory
    let source_dir = resolve_world_path(source, &workspace.path)
        .ok_or_else(|| format!("Source world skill not found: {}", source))?;

    // 2. Construct destination
    let dest_dir = workspace.path.join("skills").join(new_name);
    if dest_dir.exists() {
        return Err(format!(
            "Destination already exists: {}",
            dest_dir.display()
        ));
    }

    // 3. Copy entire directory recursively
    copy_dir_recursive(&source_dir, &dest_dir)
        .map_err(|e| format!("Failed to copy world directory: {}", e))?;

    // 4. Read and update world.ron
    let ron_path = dest_dir.join("world.ron");
    if ron_path.exists() {
        match std::fs::read_to_string(&ron_path) {
            Ok(ron_str) => match ron::from_str::<wt::WorldManifest>(&ron_str) {
                Ok(mut manifest) => {
                    let source_name = manifest.meta.name.clone();
                    manifest.meta.name = new_name.to_string();

                    // Add fork attribution to description
                    let fork_note = format!("Forked from: {}", source_name);
                    manifest.meta.description = Some(match manifest.meta.description {
                        Some(desc) => format!("{}\n\n{}", desc, fork_note),
                        None => fork_note,
                    });

                    let pretty = ron::ser::PrettyConfig::default();
                    match ron::ser::to_string_pretty(&manifest, pretty) {
                        Ok(ron_out) => {
                            if let Err(e) = std::fs::write(&ron_path, ron_out) {
                                warnings.push(format!("Failed to update world.ron: {}", e));
                            }
                        }
                        Err(e) => {
                            warnings.push(format!("Failed to serialize world.ron: {}", e));
                        }
                    }
                }
                Err(e) => {
                    warnings.push(format!(
                        "Failed to parse world.ron for update: {}. File copied as-is.",
                        e
                    ));
                }
            },
            Err(e) => {
                warnings.push(format!("Failed to read world.ron: {}", e));
            }
        }
    } else {
        warnings.push(
            "No world.ron found in source — directory copied without manifest update".to_string(),
        );
    }

    // 5. Update SKILL.md — replace title with new name
    let skill_md_path = dest_dir.join("SKILL.md");
    if skill_md_path.exists() {
        match std::fs::read_to_string(&skill_md_path) {
            Ok(content) => {
                // Derive source name from directory for replacement
                let source_skill_name = source_dir
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();

                let updated = content
                    .replace(
                        &format!("name: \"{}\"", source_skill_name),
                        &format!("name: \"{}\"", new_name),
                    )
                    .replace(
                        &format!("# {}", source_skill_name),
                        &format!("# {}", new_name),
                    )
                    .replace(
                        &format!("contains: \"{}\"", source_skill_name),
                        &format!("contains: \"{}\"", new_name),
                    );

                if let Err(e) = std::fs::write(&skill_md_path, updated) {
                    warnings.push(format!("Failed to update SKILL.md: {}", e));
                }
            }
            Err(e) => {
                warnings.push(format!("Failed to read SKILL.md: {}", e));
            }
        }
    }

    Ok((dest_dir.to_string_lossy().into_owned(), warnings))
}

/// Bundle the current world into a distributable ZIP file.
/// Resolve a world skill path by looking for `world.ron`.
fn resolve_world_path(path: &str, workspace: &Path) -> Option<PathBuf> {
    let expanded = shellexpand::tilde(path).into_owned();

    // 1. As-is
    let p = PathBuf::from(&expanded);
    if p.is_dir() && p.join("world.ron").exists() {
        return Some(p);
    }

    // 2. {workspace}/skills/{name}
    let skill_path = workspace.join("skills").join(&expanded);
    if skill_path.is_dir() && skill_path.join("world.ron").exists() {
        return Some(skill_path);
    }

    None
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_copies_textures_into_the_world_assets() {
        let tmp = tempfile::tempdir().unwrap();
        let assets = tmp.path().join("world").join("assets");
        std::fs::create_dir_all(assets.join("textures")).unwrap();
        let outside = tmp.path().join("generated").join("brick.png");
        std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
        std::fs::write(&outside, b"png").unwrap();
        let inside = assets.join("textures").join("moss.png");
        std::fs::write(&inside, b"png").unwrap();

        let mut done = std::collections::HashMap::new();
        let src = outside.to_str().unwrap();
        assert_eq!(
            localize_texture(src, &assets, &mut done),
            "textures/brick.png"
        );
        assert!(assets.join("textures/brick.png").exists());
        // Once per source: the second reference reuses the copy.
        assert_eq!(
            localize_texture(src, &assets, &mut done),
            "textures/brick.png"
        );
        assert_eq!(
            std::fs::read_dir(assets.join("textures")).unwrap().count(),
            2
        );
        // Already in the world: referenced in place.
        let in_place = localize_texture(inside.to_str().unwrap(), &assets, &mut done);
        assert_eq!(in_place, "textures/moss.png");
    }

    /// A world that performs a song keeps the song and each entity's
    /// modulations through loading, so the scene can play them.
    #[test]
    fn loading_keeps_the_soundtrack_and_modulations() {
        let tmp = tempfile::tempdir().unwrap();
        let mut beacon =
            wt::WorldEntity::new(1, "beacon").with_shape(wt::Shape::Sphere { radius: 1.0 });
        beacon.modulations.push(wt::ModulationDef::new(
            wt::ModulationTarget::Scale,
            wt::SignalSource::Beat,
            [1.0, 1.4],
        ));
        let mut manifest = wt::WorldManifest::new("song");
        manifest.entities.push(beacon);
        manifest.soundtrack = Some(wt::SoundtrackDef {
            title: Some("Amber Drift".into()),
            duration: 30.0,
            bpm: 120.0,
            energy: vec![0.5; 30],
            ..Default::default()
        });
        let ron_path = tmp.path().join("world.ron");
        std::fs::write(
            &ron_path,
            ron::ser::to_string_pretty(&manifest, Default::default()).unwrap(),
        )
        .unwrap();

        let loaded = load_ron_world(tmp.path(), &ron_path).unwrap();
        let soundtrack = loaded.soundtrack.expect("soundtrack kept");
        assert_eq!(soundtrack.bpm, 120.0);
        assert_eq!(soundtrack.title.as_deref(), Some("Amber Drift"));
        let beacon = loaded
            .world_entities
            .iter()
            .find(|e| e.name.as_str() == "beacon")
            .unwrap();
        assert_eq!(beacon.modulations.len(), 1);
        assert!(localgpt_world_bevy::modulation::modulated(beacon).is_some());
    }

    #[test]
    fn ron_manifest_roundtrip() {
        let mut manifest = wt::WorldManifest::new("test_world");
        manifest.meta.description = Some("A test".to_string());
        manifest.environment = Some(wt::EnvironmentDef {
            background_color: Some([0.1, 0.1, 0.2, 1.0]),
            ambient_intensity: Some(0.3),
            ambient_color: None,
            fog_density: None,
            fog_color: None,

            extra: ::std::collections::BTreeMap::new(),
        });
        manifest.camera = Some(wt::CameraDef::default());
        manifest.avatar = Some(wt::AvatarDef::default());
        manifest.entities.push(
            wt::WorldEntity::new(1, "cube").with_shape(wt::Shape::Cuboid {
                x: 2.0,
                y: 2.0,
                z: 2.0,
            }),
        );
        manifest.next_entity_id = 2;

        let ron_str =
            ron::ser::to_string_pretty(&manifest, ron::ser::PrettyConfig::default()).unwrap();
        let back: wt::WorldManifest = ron::from_str(&ron_str).unwrap();
        assert_eq!(back.meta.name, "test_world");
        assert_eq!(back.entities.len(), 1);
        assert_eq!(back.entities[0].name.as_str(), "cube");
        assert!(back.entities[0].shape.is_some());
    }

    #[test]
    fn ron_manifest_with_behaviors_and_audio() {
        let mut manifest = wt::WorldManifest::new("campfire_scene");

        // A campfire entity with shape + light + audio + behavior
        let campfire = wt::WorldEntity::new(1, "campfire")
            .at([5.0, 0.0, 3.0])
            .with_shape(wt::Shape::Cone {
                radius: 0.5,
                height: 1.0,
            })
            .with_material(wt::MaterialDef {
                color: [0.8, 0.3, 0.1, 1.0],
                ..Default::default()
            })
            .with_behavior(wt::BehaviorDef::Pulse {
                min_scale: 0.9,
                max_scale: 1.1,
                frequency: 0.5,
                phase: 0.0,
                pivot: [0.0; 3],
            })
            .with_audio(wt::AudioDef {
                kind: wt::AudioKind::Sfx,
                source: wt::AudioSource::Fire {
                    intensity: 0.8,
                    crackle: 0.5,
                },
                volume: 0.7,
                radius: Some(15.0),
                rolloff: wt::Rolloff::InverseSquare,
            });

        manifest.entities.push(campfire);
        manifest.next_entity_id = 2;

        let ron_str =
            ron::ser::to_string_pretty(&manifest, ron::ser::PrettyConfig::default()).unwrap();
        let back: wt::WorldManifest = ron::from_str(&ron_str).unwrap();
        let e = &back.entities[0];
        assert_eq!(e.name.as_str(), "campfire");
        assert!(e.shape.is_some());
        assert!(e.material.is_some());
        assert_eq!(e.behaviors.len(), 1);
        assert!(e.audio.is_some());
    }

    #[test]
    fn history_jsonl_roundtrip() {
        let mut history = wt::EditHistory::new();

        // Push a couple of edits
        let entity1 = wt::WorldEntity::new(1, "cube");
        history.push(
            wt::EditOp::spawn(entity1.clone()),
            wt::EditOp::delete(entity1.id),
            Some("test".to_string()),
        );

        let entity2 = wt::WorldEntity::new(2, "sphere");
        history.push(
            wt::EditOp::spawn(entity2.clone()),
            wt::EditOp::delete(entity2.id),
            None,
        );

        // Undo one to set cursor != edits.len()
        history.undo();
        assert_eq!(history.undo_count(), 1);
        assert_eq!(history.redo_count(), 1);

        // Serialize to JSONL format (same as save handler)
        let mut lines = String::new();
        for edit in &history.edits {
            let line = serde_json::to_string(edit).unwrap();
            lines.push_str(&line);
            lines.push('\n');
        }
        lines.push_str(&format!("{{\"_cursor\":{}}}\n", history.cursor));

        // Write to temp file and load back
        let dir = std::env::temp_dir().join("localgpt_test_history");
        let _ = std::fs::create_dir_all(&dir);
        let history_path = dir.join("history.jsonl");
        std::fs::write(&history_path, &lines).unwrap();

        let loaded = load_edit_history(&history_path).unwrap();
        assert_eq!(loaded.edits.len(), 2);
        assert_eq!(loaded.cursor, 1); // cursor restored
        assert_eq!(loaded.undo_count(), 1);
        assert_eq!(loaded.redo_count(), 1);

        // Cleanup
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Validate all starter template world.ron files parse as valid WorldManifest.
    #[test]
    fn starter_templates_parse() {
        let templates_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("templates");
        let template_names = [
            "medieval-village",
            "space-station",
            "island-paradise",
            "dungeon-crawler",
            "zen-garden",
        ];

        for name in &template_names {
            let ron_path = templates_dir.join(name).join("world.ron");
            assert!(
                ron_path.exists(),
                "Template world.ron not found: {}",
                ron_path.display()
            );

            let ron_str = std::fs::read_to_string(&ron_path)
                .unwrap_or_else(|e| panic!("Failed to read {}: {}", ron_path.display(), e));

            let manifest: wt::WorldManifest = ron::from_str(&ron_str)
                .unwrap_or_else(|e| panic!("Failed to parse {}: {}", ron_path.display(), e));

            // Basic sanity checks
            assert_eq!(
                manifest.meta.name, *name,
                "Template name mismatch in {}",
                name
            );
            assert!(manifest.version > 0, "Version should be > 0 in {}", name);
            assert!(
                !manifest.entities.is_empty(),
                "Template {} has no entities",
                name
            );
            assert!(
                manifest.environment.is_some(),
                "Template {} has no environment",
                name
            );
            assert!(manifest.camera.is_some(), "Template {} has no camera", name);
            assert!(manifest.avatar.is_some(), "Template {} has no avatar", name);
            assert!(!manifest.tours.is_empty(), "Template {} has no tours", name);

            // Check SKILL.md exists too
            let skill_path = templates_dir.join(name).join("SKILL.md");
            assert!(
                skill_path.exists(),
                "Template SKILL.md not found: {}",
                skill_path.display()
            );

            // Check that entity IDs are unique
            let ids: Vec<u64> = manifest.entities.iter().map(|e| e.id.0).collect();
            let mut sorted_ids = ids.clone();
            sorted_ids.sort();
            sorted_ids.dedup();
            assert_eq!(
                ids.len(),
                sorted_ids.len(),
                "Duplicate entity IDs in template {}",
                name
            );

            // Check next_entity_id is greater than all entity IDs
            let max_id = ids.iter().copied().max().unwrap_or(0);
            assert!(
                manifest.next_entity_id > max_id,
                "next_entity_id ({}) must be > max entity ID ({}) in {}",
                manifest.next_entity_id,
                max_id,
                name
            );
        }
    }
}
