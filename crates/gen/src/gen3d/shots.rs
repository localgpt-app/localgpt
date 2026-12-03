//! Shot awareness in the live canvas: look through any shot, the shot
//! list with a thumbnail per shot, revise a shot's place by drag.
//!
//! The canvas holds a `.world` whose camera entities carry
//! `ext-cinematography` (the previs crate stages them). This module is
//! what a person does with that in the window:
//!
//! - **Look through** — press a shot's number (1–9), or ask with
//!   [`LookThrough`], and the free camera becomes the shot's camera:
//!   placed by the entity's transform (`aim` wins), vertical FOV and
//!   frame aspect from the extension's derived frame ([`shot_camera`],
//!   the same math the board and the conformance suite use),
//!   letterboxed to the frame. Esc returns the free camera as it was.
//! - **The shot list** — [`LiveShots`], the cameras with a `shot` in
//!   `shot.order` (ties by entity id), each with a thumbnail rendered
//!   through the offscreen path ([`ShotThumbs`]): what the app's
//!   timeline draws as its shot track. A reorder ([`reorder_ops`])
//!   goes through the authority as `ModifyEntity` patches on the
//!   ext-cinematography block — no new op kinds, one history entry,
//!   undoable like any edit.
//!
//! None of it owns state a panel could get out of step with: the list
//! is a snapshot the canvas publishes when the document on screen
//! changes (the same cadence as [`super::live::LiveHistory`]), and a
//! panel asks with messages — [`LookThrough`], [`ShotOps`] — which the
//! canvas serves, so a panel and the API cannot behave differently.
//!
//! [`shot_camera`]: localgpt_world_bevy::camera::shot_camera

use bevy::prelude::*;
use localgpt_world_bevy::camera::{self, ShotCamera};
use localgpt_world_types as wt;
use serde_json::{Value, json};

use super::behaviors::{LivePresentation, Present};
use super::offscreen;
use super::plugin::FlyCam;

/// The plugin: the canvas's shot systems. Registered by
/// [`super::live::setup_live`] — a world without the live authority
/// has no shot list.
pub struct ShotsPlugin;

impl Plugin for ShotsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<LiveShots>()
            .init_resource::<ShotView>()
            .init_resource::<ShotThumbs>()
            .init_resource::<ThumbsDirty>()
            .add_message::<LookThrough>()
            .add_message::<ShotOps>()
            .add_systems(
                Update,
                (
                    look_through_keys.run_if(super::avatar::in_freefly_mode),
                    apply_look_through,
                    drive_shot_view,
                    sync_shot_thumbs,
                )
                    .chain()
                    // The frame posed first: the shot and the scene at one time.
                    .after(Present),
            );
    }
}

/// The shot list's snapshot: the shots of the document on screen, in
/// `shot.order`, published by the canvas when that document changes.
#[derive(Resource, Debug, Clone, PartialEq)]
pub struct LiveShots {
    pub shots: Vec<ShotEntry>,
    /// The document the shots came from, as published, which the desktop
    /// timeline reads its rows and running time from. A shot's view is not
    /// resolved from it: the look-through and the thumbnails read the
    /// camera from the presentation's sample at the playhead's second.
    pub manifest: wt::WorldManifest,
}

impl Default for LiveShots {
    fn default() -> Self {
        Self {
            shots: Vec::new(),
            manifest: wt::WorldManifest::new(""),
        }
    }
}

/// One shot: the camera entity as the document has it, and the derived
/// row (name, size, lens, frame, clock) a shot track draws.
#[derive(Debug, Clone, PartialEq)]
pub struct ShotEntry {
    pub entity: wt::WorldEntity,
    pub row: localgpt_previs::ShotRow,
}

/// Set whenever the canvas applies ops — a commit, a seek, a replay
/// step — so thumbnails re-render even when the shot list itself is
/// unchanged (a prop moved inside a frame).
#[derive(Resource, Default)]
pub struct ThumbsDirty(pub bool);

/// Ask the canvas to look through a shot's camera entity (`None`: back
/// to the free camera — Esc). A panel and the number keys send these.
#[derive(Message, Debug, Clone)]
pub struct LookThrough(pub Option<u64>);

/// A shot-list edit from a panel (a drag to reorder), committed by
/// the canvas through the authority at the entry on screen — the same
/// path a person's gesture takes.
#[derive(Message, Debug, Clone)]
pub struct ShotOps {
    pub ops: Value,
    pub what: String,
}

/// The look-through state: which shot owns the camera, and the free
/// camera as it was, to hand back on Esc.
#[derive(Resource, Default)]
pub struct ShotView {
    /// The world entity being looked through.
    pub active: Option<u64>,
    saved: Option<SavedCamera>,
}

struct SavedCamera {
    transform: Transform,
    projection: Projection,
    viewport: Option<bevy::camera::Viewport>,
}

/// Run condition for the fly camera's own systems: it owns the camera
/// only while no shot does.
pub fn not_looking_through(view: Option<Res<ShotView>>) -> bool {
    view.is_none_or(|v| v.active.is_none())
}

/// The thumbnail size for a frame aspect: 384 px wide, the frame's
/// shape, capped so a portrait frame doesn't run away.
fn thumb_size(frame_aspect: f32) -> (u32, u32) {
    const WIDTH: u32 = 384;
    let height = (WIDTH as f32 / frame_aspect.max(0.1)).round() as u32;
    (WIDTH, height.clamp(1, 768))
}

// ---------------------------------------------------------------------------
// Look-through
// ---------------------------------------------------------------------------

/// The keys: a shot's number looks through it, Esc hands the camera
/// back. (A panel's shot cards are the mouse form of the same asks.)
fn look_through_keys(
    keys: Res<ButtonInput<KeyCode>>,
    shots: Res<LiveShots>,
    view: Res<ShotView>,
    mut looks: MessageWriter<LookThrough>,
) {
    if keys.just_pressed(KeyCode::Escape) && view.active.is_some() {
        looks.write(LookThrough(None));
        return;
    }
    const DIGITS: [KeyCode; 9] = [
        KeyCode::Digit1,
        KeyCode::Digit2,
        KeyCode::Digit3,
        KeyCode::Digit4,
        KeyCode::Digit5,
        KeyCode::Digit6,
        KeyCode::Digit7,
        KeyCode::Digit8,
        KeyCode::Digit9,
    ];
    for (index, key) in DIGITS.into_iter().enumerate() {
        if keys.just_pressed(key)
            && let Some(entry) = shots.shots.get(index)
        {
            looks.write(LookThrough(Some(entry.row.entity_id)));
        }
    }
}

/// The camera the shot asks for, applied: transform and projection
/// from the extension's math, the viewport letterboxed to the frame.
fn apply_shot(
    shot: &ShotCamera,
    transform: &mut Transform,
    projection: &mut Projection,
    camera: &mut Camera,
    window: Option<&Window>,
) {
    *transform = shot.transform;
    *projection = Projection::Perspective(shot.projection.clone());
    camera.viewport = window.and_then(|w| {
        camera::letterbox(w.physical_size(), shot.frame.aspect as f32).map(|(pos, size)| {
            bevy::camera::Viewport {
                physical_position: pos,
                physical_size: size,
                ..default()
            }
        })
    });
}

/// Hand the camera back as it was.
fn restore_free_camera(
    view: &mut ShotView,
    camera: &mut Query<(&mut Transform, &mut Projection, &mut Camera), With<FlyCam>>,
) {
    view.active = None;
    if let (Some(saved), Ok((mut transform, mut projection, mut camera))) =
        (view.saved.take(), camera.single_mut())
    {
        *transform = saved.transform;
        *projection = saved.projection;
        camera.viewport = saved.viewport;
    }
}

/// A shot of the list as its camera stands at the presentation clock's time:
/// the camera, its parents and its aim and focus entities all sampled at that
/// one moment, so a dolly that tracks an actor keeps it in frame.
fn sampled_shot(id: u64, shots: &LiveShots, presentation: &LivePresentation) -> Option<ShotCamera> {
    shots.shots.iter().find(|entry| entry.row.entity_id == id)?;
    let world = presentation.sampled();
    let entity = world.entities.iter().find(|entity| entity.id.0 == id)?;
    camera::shot_camera_in(entity, world)
}

/// Serve the asks: entering saves the free camera once, leaving
/// restores it.
fn apply_look_through(
    mut looks: MessageReader<LookThrough>,
    mut view: ResMut<ShotView>,
    shots: Res<LiveShots>,
    presentation: Res<LivePresentation>,
    mut camera: Query<(&mut Transform, &mut Projection, &mut Camera), With<FlyCam>>,
    windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
) {
    for look in looks.read() {
        let Some(id) = look.0 else {
            restore_free_camera(&mut view, &mut camera);
            continue;
        };
        let shot = sampled_shot(id, &shots, &presentation);
        let (Some(shot), Ok((mut transform, mut projection, mut camera))) =
            (shot, camera.single_mut())
        else {
            continue;
        };
        if view.active.is_none() {
            view.saved = Some(SavedCamera {
                transform: *transform,
                projection: projection.clone(),
                viewport: camera.viewport.clone(),
            });
        }
        view.active = Some(id);
        apply_shot(
            &shot,
            &mut transform,
            &mut projection,
            &mut camera,
            windows.single().ok(),
        );
    }
}

/// While a shot owns the camera it is re-derived every frame: the doc
/// may move the shot (an agent revising it, a seek), and the window
/// may resize under the letterbox. A shot the document on screen no
/// longer has hands the camera back.
fn drive_shot_view(
    mut view: ResMut<ShotView>,
    shots: Res<LiveShots>,
    presentation: Res<LivePresentation>,
    mut camera: Query<(&mut Transform, &mut Projection, &mut Camera), With<FlyCam>>,
    windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
) {
    let Some(id) = view.active else {
        return;
    };
    let shot = sampled_shot(id, &shots, &presentation);
    match shot {
        Some(shot) => {
            if let Ok((mut transform, mut projection, mut camera)) = camera.single_mut() {
                apply_shot(
                    &shot,
                    &mut transform,
                    &mut projection,
                    &mut camera,
                    windows.single().ok(),
                );
            }
        }
        None => restore_free_camera(&mut view, &mut camera),
    }
}

// ---------------------------------------------------------------------------
// Thumbnails
// ---------------------------------------------------------------------------

/// One thumbnail camera per shot, rendered through the offscreen path
/// into an image; active for a couple of frames whenever something the
/// frame shows could have changed.
#[derive(Resource, Default)]
pub struct ShotThumbs {
    thumbs: Vec<Thumb>,
    /// The presentation's [`LivePresentation::generation`] the thumbnails
    /// were last placed and rendered at.
    generation: u64,
    /// Seconds since then, and whether the clock was playing a frame ago.
    since: f32,
    was_playing: bool,
    /// Shots whose thumbnail finished a render since the last
    /// [`ShotThumbs::take_rendered`].
    rendered: Vec<u64>,
}

impl ShotThumbs {
    /// The rendered thumbnail of a shot's camera entity, when there is one.
    pub fn image_of(&self, entity_id: u64) -> Option<Handle<Image>> {
        self.thumbs
            .iter()
            .find(|t| t.entity_id == entity_id)
            .map(|t| t.image.clone())
    }

    /// The thumbnails rendered afresh since the last call, each with its
    /// shot's entity id — for a panel that reads the pixels back.
    pub fn take_rendered(&mut self) -> Vec<(u64, Handle<Image>)> {
        let ids = std::mem::take(&mut self.rendered);
        ids.into_iter()
            .filter_map(|id| Some((id, self.image_of(id)?)))
            .collect()
    }
}

struct Thumb {
    /// The shot's world entity id.
    entity_id: u64,
    /// The offscreen camera.
    camera: Entity,
    image: Handle<Image>,
    /// The document entity the last render was placed from.
    doc_entity: wt::WorldEntity,
    /// Where the camera stood for it — a shot that tracks an actor
    /// moves when the actor does, with its own entity unchanged.
    placed: Transform,
    frames_left: u8,
}

/// How often a playing clock's moving world re-renders the thumbnails.
const THUMB_REFRESH_S: f32 = 0.5;

/// Whether the thumbnails should catch up with the presentation now: it
/// changed, and the clock is not playing (a seek, an edit while paused), or
/// has just stopped, or played on long enough since the last refresh.
fn thumbs_due(moved: bool, playing: bool, was_playing: bool, since: f32) -> bool {
    moved && (!playing || !was_playing || since >= THUMB_REFRESH_S)
}

#[allow(clippy::too_many_arguments)] // a Bevy system; the repo's convention
fn sync_shot_thumbs(
    mut commands: Commands,
    time: Res<Time>,
    shots: Res<LiveShots>,
    presentation: Res<LivePresentation>,
    mut dirty: ResMut<ThumbsDirty>,
    mut thumbs: ResMut<ShotThumbs>,
    mut images: ResMut<Assets<Image>>,
    mut cameras: Query<&mut Camera>,
) {
    // Placed from, and rendering, the same sample the scene is posed at.
    let playing = presentation.clock.playing;
    thumbs.since += time.delta_secs();
    let due = thumbs_due(
        thumbs.generation != presentation.generation(),
        playing,
        thumbs.was_playing,
        thumbs.since,
    );
    thumbs.was_playing = playing;
    if due {
        thumbs.generation = presentation.generation();
        thumbs.since = 0.0;
        dirty.0 = true;
    }
    if shots.is_changed() || due {
        let want: Vec<u64> = shots.shots.iter().map(|e| e.row.entity_id).collect();
        thumbs.thumbs.retain(|t| {
            let keep = want.contains(&t.entity_id);
            if !keep {
                commands.entity(t.camera).despawn();
            }
            keep
        });
        let world = presentation.sampled();
        for entry in &shots.shots {
            let id = entry.row.entity_id;
            let Some(doc_entity) = world.entities.iter().find(|entity| entity.id.0 == id) else {
                continue;
            };
            let Some(shot) = camera::shot_camera_in(doc_entity, world) else {
                continue;
            };
            match thumbs.thumbs.iter_mut().find(|t| t.entity_id == id) {
                // Placed as before: nothing to re-place (what moved
                // inside the frame is the dirty flag's business).
                Some(thumb)
                    if thumb.doc_entity == *doc_entity && thumb.placed == shot.transform => {}
                // The shot changed, or its actor moved it: re-place, re-render.
                Some(thumb) => {
                    thumb.doc_entity = doc_entity.clone();
                    thumb.placed = shot.transform;
                    // Active on this frame and the next: the next is posed
                    // from the new sample whichever runs first this frame,
                    // this or a change of document.
                    thumb.frames_left = thumb.frames_left.max(3);
                    commands
                        .entity(thumb.camera)
                        .insert((shot.transform, Projection::Perspective(shot.projection)));
                }
                None => {
                    let (w, h) = thumb_size(shot.frame.aspect as f32);
                    let image = offscreen::create_offscreen_image(&mut images, w, h);
                    let camera = commands
                        .spawn((
                            Camera3d::default(),
                            Camera {
                                is_active: false,
                                ..default()
                            },
                            bevy::camera::RenderTarget::Image(image.clone().into()),
                            Projection::Perspective(shot.projection),
                            shot.transform,
                            Name::new(format!("shot thumb {}", entry.row.shot)),
                        ))
                        .id();
                    thumbs.thumbs.push(Thumb {
                        entity_id: id,
                        camera,
                        image,
                        doc_entity: doc_entity.clone(),
                        placed: shot.transform,
                        frames_left: 3,
                    });
                }
            }
        }
    }
    // Anything in a frame changed: re-render them all.
    if dirty.0 {
        dirty.0 = false;
        for thumb in &mut thumbs.thumbs {
            thumb.frames_left = thumb.frames_left.max(3);
        }
    }
    let thumbs = &mut *thumbs;
    for thumb in &mut thumbs.thumbs {
        if thumb.frames_left > 0 {
            thumb.frames_left -= 1;
            if let Ok(mut camera) = cameras.get_mut(thumb.camera) {
                camera.is_active = thumb.frames_left > 0;
            }
            // Its last active frame has rendered: the image holds the shot.
            if thumb.frames_left == 0 && !thumbs.rendered.contains(&thumb.entity_id) {
                thumbs.rendered.push(thumb.entity_id);
            }
        }
    }
}

/// The `ModifyEntity` ops a drag makes: the shots whose place changed,
/// each a patch carrying its full ext-cinematography block with
/// `shot.order` renumbered 1..=n (an `ext-*` patch replaces the whole
/// extension value, so the camera block rides along unchanged).
/// `zone` is the gap the row was dropped on: 0 before the first row,
/// `shots.len()` after the last. `None` when the drag changes nothing.
pub fn reorder_ops(entries: &[ShotEntry], from: usize, zone: usize) -> Option<Value> {
    let n = entries.len();
    if from >= n || zone > n || zone == from || zone == from + 1 {
        return None;
    }
    let mut ids: Vec<u64> = entries.iter().map(|e| e.row.entity_id).collect();
    let id = ids.remove(from);
    ids.insert(if zone > from { zone - 1 } else { zone }, id);
    let ops: Vec<Value> = ids
        .iter()
        .enumerate()
        .filter_map(|(place, id)| {
            let order = place as u64 + 1;
            let entry = entries.iter().find(|e| e.row.entity_id == *id)?;
            (u64::from(entry.row.order) != order).then(|| {
                json!({"ModifyEntity": {"id": id, "patch": {
                    wt::cinematography::EXTENSION_NAME: ext_block_with_order(&entry.entity, order),
                }}})
            })
        })
        .collect();
    (!ops.is_empty()).then(|| json!(ops))
}

/// An entity's ext-cinematography block with `shot.order` set, the
/// rest of the block carried over unchanged.
fn ext_block_with_order(entity: &wt::WorldEntity, order: u64) -> Value {
    let mut ext = entity
        .extra
        .get(wt::cinematography::EXTENSION_NAME)
        .cloned()
        .unwrap_or_else(|| json!({}));
    if let Some(obj) = ext.as_object_mut() {
        let shot = obj.entry("shot").or_insert_with(|| json!({}));
        if let Some(shot) = shot.as_object_mut() {
            shot.insert("order".into(), json!(order));
        }
    }
    ext
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shot entry with just an order and a camera block, as the
    /// strip would publish it.
    fn entry(id: u64, name: &str, order: u32) -> ShotEntry {
        let entity: wt::WorldEntity = serde_json::from_value(json!({
            "id": id,
            "name": name,
            "transform": {"position": [0.0, 1.6, 6.0]},
            "ext-cinematography": {
                "camera": {"focal_length_mm": 50, "aim": [0.0, 1.6, 0.0]},
                "shot": {"scene": "1", "order": order, "size": "MS"},
            },
        }))
        .unwrap();
        let row = localgpt_previs::shots::shot_list(&wt::WorldManifest {
            entities: vec![entity.clone()],
            ..wt::WorldManifest::new("test")
        })
        .remove(0);
        ShotEntry { entity, row }
    }

    /// The (id, order) pairs a reorder op patches, in op order.
    fn patched(ops: &Value) -> Vec<(u64, u64)> {
        ops.as_array()
            .unwrap()
            .iter()
            .map(|op| {
                let m = &op["ModifyEntity"];
                let order = m["patch"]["ext-cinematography"]["shot"]["order"]
                    .as_u64()
                    .unwrap();
                (m["id"].as_u64().unwrap(), order)
            })
            .collect()
    }

    #[test]
    fn a_drag_renumbers_only_the_shots_whose_place_changed() {
        let entries = vec![entry(1, "1A", 1), entry(2, "1B", 2), entry(3, "1C", 3)];
        // Drag the first after the last: 1B, 1C, 1A — all three move.
        let ops = reorder_ops(&entries, 0, 3).unwrap();
        assert_eq!(patched(&ops), [(2, 1), (3, 2), (1, 3)]);
        // The patch carries the whole extension block, camera included.
        assert_eq!(
            ops[0]["ModifyEntity"]["patch"]["ext-cinematography"]["camera"]["focal_length_mm"],
            json!(50)
        );
        // Drag the last up one: only 1B and 1C change places.
        let ops = reorder_ops(&entries, 2, 1).unwrap();
        assert_eq!(patched(&ops), [(3, 2), (2, 3)]);
    }

    #[test]
    fn a_drag_back_where_it_was_changes_nothing() {
        let entries = vec![entry(1, "1A", 1), entry(2, "1B", 2)];
        assert!(reorder_ops(&entries, 0, 0).is_none());
        assert!(
            reorder_ops(&entries, 0, 1).is_none(),
            "the gap after itself"
        );
        assert!(reorder_ops(&entries, 1, 2).is_none());
        assert!(reorder_ops(&entries, 5, 0).is_none(), "not a row");
        assert!(reorder_ops(&entries, 0, 3).is_none(), "not a gap");
    }

    #[test]
    fn a_shot_is_looked_through_where_the_playhead_has_it() {
        // A dolly keyed −2 → 2 m along X over four seconds, aiming at an
        // actor keyed 0 → 4 m: the view comes from the sample at the
        // clock's time, not from the document as authored.
        let manifest: wt::WorldManifest = serde_json::from_value(json!({
            "version": 3,
            "meta": {"name": "keyed"},
            "entities": [
                {"id": 1, "name": "actor", "ext-cinematography": {"track": {"channels": {
                    "translation": [{"time_s": 0, "value": [0, 0, 0]},
                                    {"time_s": 4, "value": [4, 0, 0]}]}}}},
                {"id": 2, "name": "1A", "transform": {"position": [-2, 2, 6]},
                 "ext-cinematography": {
                    "camera": {"aim_entity": 1},
                    "shot": {"scene": "1", "order": 1},
                    "track": {"channels": {"translation": [
                        {"time_s": 0, "value": [-2, 2, 6]},
                        {"time_s": 4, "value": [2, 2, 6]}]}}
                 }}
            ]
        }))
        .unwrap();
        let row = localgpt_previs::shots::shot_list(&manifest).remove(0);
        let shots = LiveShots {
            shots: vec![ShotEntry {
                entity: manifest.entities[1].clone(),
                row,
            }],
            manifest: manifest.clone(),
        };
        let mut presentation = LivePresentation::new(manifest);
        for t in [0.0, 2.0, 3.0] {
            presentation.clock.at = t;
            presentation.sample();
            let view = sampled_shot(2, &shots, &presentation).unwrap().transform;
            let t = t as f32;
            let dolly = Vec3::new(-2.0 + t, 2.0, 6.0);
            assert!(
                (view.translation - dolly).length() < 1e-5,
                "at {t}: {view:?}"
            );
            let towards = (Vec3::new(t, 0.0, 0.0) - dolly).normalize();
            assert!((*view.forward() - towards).length() < 1e-5, "at {t}");
        }
        // Only a shot in the list is looked through.
        assert!(sampled_shot(1, &shots, &presentation).is_none());
    }

    /// The document the canvas shows next, for a stand-in of `live_world`.
    #[derive(Resource, Default)]
    struct Next(Option<wt::WorldManifest>);

    fn show_next(mut next: ResMut<Next>, mut presentation: ResMut<LivePresentation>) {
        if let Some(document) = next.0.take() {
            presentation.show(document);
        }
    }

    #[test]
    fn a_thumbnail_renders_last_from_the_frame_the_new_document_is_posed() {
        use super::super::behaviors::{BehaviorState, PresentationClock, present_tick};
        use super::super::registry::{GenEntity, GenEntityType};
        // Paused at 2 s; a commit gives the actor its keys. The thumbnails
        // run after the document changes, in the same frame: the order the
        // schedule leaves open, and the one that went wrong.
        let still: wt::WorldManifest = serde_json::from_value(json!({
            "version": 3, "meta": {"name": "thumbs"},
            "entities": [
                {"id": 1, "name": "actor"},
                {"id": 2, "name": "1A", "transform": {"position": [0, 2, 6]},
                 "ext-cinematography": {"camera": {"aim_entity": 1},
                                        "shot": {"scene": "1", "order": 1}}}
            ]
        }))
        .unwrap();
        let mut keyed = still.clone();
        keyed.entities[0].extra.insert(
            "ext-cinematography".into(),
            json!({"track": {"channels": {"translation": [
                {"time_s": 0, "value": [0, 0, 0]}, {"time_s": 4, "value": [4, 0, 0]}]}}}),
        );
        let row = localgpt_previs::shots::shot_list(&still).remove(0);
        let mut presentation = LivePresentation::new(still.clone());
        presentation.clock = PresentationClock {
            at: 2.0,
            playing: false,
            kept: true,
        };
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::asset::AssetPlugin {
                file_path: "/".to_string(),
                ..default()
            },
            bevy::image::ImagePlugin::default(),
        ))
        .insert_resource(LiveShots {
            shots: vec![ShotEntry {
                entity: still.entities[1].clone(),
                row,
            }],
            manifest: still.clone(),
        })
        .insert_resource(presentation)
        .init_resource::<BehaviorState>()
        .init_resource::<ThumbsDirty>()
        .init_resource::<ShotThumbs>()
        .init_resource::<Next>()
        .add_systems(
            Update,
            (
                present_tick.in_set(Present),
                show_next.after(Present),
                sync_shot_thumbs.after(show_next),
            ),
        );
        let actor = app
            .world_mut()
            .spawn((
                Transform::default(),
                GenEntity {
                    entity_type: GenEntityType::Primitive,
                    world_id: wt::EntityId(1),
                },
            ))
            .id();
        for _ in 0..4 {
            app.update();
        }
        app.world_mut().resource_mut::<Next>().0 = Some(keyed);
        let mut last_active = None;
        for _ in 0..6 {
            app.update();
            let camera = app.world().resource::<ShotThumbs>().thumbs[0].camera;
            if app.world().get::<Camera>(camera).unwrap().is_active {
                last_active = Some(app.world().get::<Transform>(actor).unwrap().translation);
            }
        }
        let posed = last_active.expect("the thumbnail rendered again");
        assert!(
            (posed - Vec3::new(2.0, 0.0, 0.0)).length() < 1e-5,
            "its last frame drew the actor at {posed}"
        );
    }

    #[test]
    fn thumbnails_follow_a_jump_at_once_and_a_playing_clock_twice_a_second() {
        // Nothing changed: nothing to do, whatever the clock.
        assert!(!thumbs_due(false, false, false, 9.0));
        assert!(!thumbs_due(false, true, true, 9.0));
        // A seek or an edit while paused, and the moment play stops.
        assert!(thumbs_due(true, false, false, 0.0));
        assert!(thumbs_due(true, false, true, 0.0));
        // The first frame of play, then no more often than the refresh.
        assert!(thumbs_due(true, true, false, 0.0));
        assert!(!thumbs_due(true, true, true, THUMB_REFRESH_S - 0.01));
        assert!(thumbs_due(true, true, true, THUMB_REFRESH_S));
    }

    #[test]
    fn thumbnail_size_follows_the_frame_and_is_bounded() {
        assert_eq!(thumb_size(2.39), (384, 161));
        assert_eq!(thumb_size(1.0), (384, 384));
        // A portrait frame is capped rather than towering.
        assert_eq!(thumb_size(0.5), (384, 768));
        assert_eq!(thumb_size(0.0).1, 768);
    }
}
