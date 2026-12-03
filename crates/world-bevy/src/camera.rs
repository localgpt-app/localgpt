//! The camera-*entity* view: a camera carried by an entity
//! (`ext-cinematography.camera`, see [`wt::cinematography`]) turned
//! into a Bevy camera — where the scene-wide [`crate::perspective`]
//! maps the one `CameraDef` a manifest starts with, this maps any
//! number of setups: "12A, 24 mm on Super 35, cropped to 2.39".
//!
//! [`shot_camera`] is the pure mapping, so apps (Gen's live canvas
//! look-through, thumbnails) and tests share it; [`letterbox`] is the
//! viewport math for looking through a frame whose aspect is not the
//! window's, the way the extension's JS reference letterboxes the
//! canvas. The projection's vertical FOV and the frame aspect come
//! from the extension's derived frame, so every renderer agrees on
//! the numbers; Bevy's `camera_system` re-derives the projection's
//! aspect from the letterboxed viewport each frame.

use bevy::prelude::*;
use localgpt_world_types as wt;
use wt::cinematography::{self, CameraFrame};

/// A camera entity as a Bevy camera: the transform to place, the
/// projection to look through, and the frame it came from.
#[derive(Debug, Clone)]
pub struct ShotCamera {
    /// Where the camera stands and which way it looks (the entity's
    /// transform; `aim` overrides which way).
    pub transform: Transform,
    /// Vertical FOV from the extension's derived frame. The aspect is
    /// the frame's, but Bevy's `camera_system` overwrites it from the
    /// render target each frame — letterbox the viewport to
    /// [`Self::frame`]'s aspect to hold it.
    pub projection: PerspectiveProjection,
    /// The derived frame (crop-to-aspect already applied).
    pub frame: CameraFrame,
}

/// The Bevy camera for a camera entity: `None` when the entity carries
/// no `ext-cinematography.camera`. Placed by the entity's transform —
/// or, when the component carries an `aim`, looking at that world
/// point, +Y up — with the vertical FOV and frame aspect of the
/// extension's derived frame. An `aim_entity` needs the world to
/// resolve: see [`shot_camera_in`].
pub fn shot_camera(entity: &wt::WorldEntity) -> Option<ShotCamera> {
    let component = cinematography::CameraComponent::of(entity)?;
    let frame = cinematography::frame_of(&component);
    let mut transform = crate::transform(&entity.transform);
    if let Some(aim) = component.aim {
        transform.look_at(Vec3::from_array(aim.map(|v| v as f32)), Vec3::Y);
    }
    Some(ShotCamera {
        transform,
        projection: projection_of(&frame),
        frame,
    })
}

/// The Bevy camera for a camera entity, resolved in its world — the
/// extension's `view_in`: the camera stands at its origin through its
/// parents and looks at `aim_entity`'s origin while that entity
/// exists, else at `aim`, else down its rotation's −Z. This is the
/// form the live canvas and the thumbnails use, so a shot that tracks
/// an actor follows the actor.
pub fn shot_camera_in(
    entity: &wt::WorldEntity,
    manifest: &wt::WorldManifest,
) -> Option<ShotCamera> {
    let component = cinematography::CameraComponent::of(entity)?;
    let frame = cinematography::frame_of(&component);
    let view = cinematography::view_in(entity, &component, manifest);
    let as_vec = |v: [f64; 3]| Vec3::from_array(v.map(|c| c as f32));
    let transform = Transform::from_translation(as_vec(view.position))
        .looking_to(as_vec(view.forward), as_vec(view.up));
    Some(ShotCamera {
        transform,
        projection: projection_of(&frame),
        frame,
    })
}

/// The projection a frame gives: its vertical FOV and aspect.
fn projection_of(frame: &CameraFrame) -> PerspectiveProjection {
    PerspectiveProjection {
        fov: (frame.vfov_degrees as f32).to_radians(),
        aspect_ratio: frame.aspect as f32,
        ..default()
    }
}

/// The viewport rect — physical position and size — that letterboxes a
/// frame of `frame_aspect` inside a target of `target` pixels: the
/// largest rect of the frame's aspect, centered, black bars on the
/// sides it doesn't fill. `None` for a degenerate target or frame, or
/// when the frame fills the target already (no viewport to set).
pub fn letterbox(target: UVec2, frame_aspect: f32) -> Option<(UVec2, UVec2)> {
    if target.x == 0 || target.y == 0 || frame_aspect.is_nan() || frame_aspect <= 0.0 {
        return None;
    }
    let target_aspect = target.x as f32 / target.y as f32;
    if (target_aspect - frame_aspect).abs() < 1e-3 {
        return None;
    }
    let (w, h) = if target_aspect > frame_aspect {
        // Too wide: bars left and right.
        ((target.y as f32 * frame_aspect).round() as u32, target.y)
    } else {
        // Too tall: bars top and bottom.
        (target.x, (target.x as f32 / frame_aspect).round() as u32)
    };
    if w == 0 || h == 0 {
        return None;
    }
    Some((
        UVec2::new((target.x - w) / 2, (target.y - h) / 2),
        UVec2::new(w, h),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A camera entity: `transform` as written, `ext` the
    /// ext-cinematography block.
    fn entity(
        name: &str,
        position: [f32; 3],
        rotation: [f32; 3],
        ext: serde_json::Value,
    ) -> wt::WorldEntity {
        let mut entity = wt::WorldEntity::new(1, name);
        entity.transform = wt::WorldTransform {
            position,
            rotation_degrees: rotation,
            ..Default::default()
        };
        entity
            .extra
            .insert(cinematography::EXTENSION_NAME.to_string(), ext);
        entity
    }

    #[test]
    fn a_non_camera_entity_has_no_shot_camera() {
        let entity = wt::WorldEntity::new(1, "crate");
        assert!(shot_camera(&entity).is_none());
    }

    #[test]
    fn a_24_on_super_35_cropped_to_239_has_the_conformance_numbers() {
        // The extension's worked case: hfov ≈ 54.8172°, vfov ≈ 24.4827°.
        let entity = entity(
            "12A",
            [0.0, 1.6, 6.0],
            [0.0, 0.0, 0.0],
            json!({"camera": {"focal_length_mm": 24, "aspect_ratio": 2.39}}),
        );
        let shot = shot_camera(&entity).expect("a camera entity");
        assert!((shot.frame.hfov_degrees - 54.8172).abs() < 1e-3);
        assert!((shot.frame.vfov_degrees - 24.4827).abs() < 1e-3);
        assert!((shot.frame.aspect - 2.39).abs() < 1e-6);
        assert!((shot.projection.fov.to_degrees() - 24.4827).abs() < 1e-2);
        // Placed by the entity's transform; no aim, so it keeps the
        // entity's rotation (looking down local −Z here).
        assert_eq!(shot.transform.translation, Vec3::new(0.0, 1.6, 6.0));
        assert!(shot.transform.forward().dot(Vec3::NEG_Z) > 0.9999);
    }

    #[test]
    fn cropping_trims_and_never_widens_the_frame() {
        // No aspect: the whole sensor, and the widest frame.
        let bare = entity("a", [0.0; 3], [0.0; 3], json!({"camera": {}}));
        let bare = shot_camera(&bare).unwrap();
        assert!((bare.frame.width_mm - 24.89).abs() < 1e-9);
        // A 2.39 crop is shorter, never wider; a taller-than-sensor
        // aspect is narrower, never taller.
        let cropped = entity(
            "b",
            [0.0; 3],
            [0.0; 3],
            json!({"camera": {"aspect_ratio": 2.39}}),
        );
        let cropped = shot_camera(&cropped).unwrap();
        assert_eq!(cropped.frame.width_mm, bare.frame.width_mm);
        assert!(cropped.frame.height_mm < bare.frame.height_mm);
        let tall = entity(
            "c",
            [0.0; 3],
            [0.0; 3],
            json!({"camera": {"aspect_ratio": 1.0}}),
        );
        let tall = shot_camera(&tall).unwrap();
        assert_eq!(tall.frame.height_mm, bare.frame.height_mm);
        assert!(tall.frame.width_mm < bare.frame.width_mm);
    }

    #[test]
    fn the_aim_overrides_the_entity_rotation_and_centers_the_view() {
        let aim = [0.7, 1.6, 0.0];
        let entity = entity(
            "1B",
            [0.7, 1.6, 2.0],
            // A written rotation the aim must beat.
            [0.0, 90.0, 0.0],
            json!({"camera": {"focal_length_mm": 50, "aim": aim}}),
        );
        let shot = shot_camera(&entity).unwrap();
        let forward = shot.transform.forward().as_vec3();
        let want = (Vec3::from_array(aim) - Vec3::new(0.7, 1.6, 2.0)).normalize();
        assert!(
            (forward - want).length() < 1e-5,
            "forward {forward:?} != aim direction {want:?}"
        );
        // +Y up: no roll.
        assert!(shot.transform.up().dot(Vec3::Y) > 0.9999);
    }

    #[test]
    fn a_shot_resolved_in_its_world_tracks_its_aim_entity_through_parents() {
        // A pivot at x=1 carries the target at local [2, 1, 0]: its
        // origin is [3, 1, 0]. The camera at [3, 1, 5] aims at it by
        // entity, so the resolved view looks straight down −Z, where
        // the entity-only form (no world to resolve in) would fall back
        // to the camera's rotation.
        let mut manifest = wt::WorldManifest::new("t");
        let mut pivot = wt::WorldEntity::new(1, "pivot");
        pivot.transform.position = [1.0, 0.0, 0.0];
        let mut target = wt::WorldEntity::new(2, "target");
        target.parent = Some(wt::EntityId(1));
        target.transform.position = [2.0, 1.0, 0.0];
        let mut cam = wt::WorldEntity::new(3, "cam");
        cam.transform.position = [3.0, 1.0, 5.0];
        cam.transform.rotation_degrees = [0.0, 90.0, 0.0];
        cam.extra.insert(
            cinematography::EXTENSION_NAME.to_string(),
            json!({"camera": {"focal_length_mm": 50, "aim_entity": 2}}),
        );
        manifest.entities = vec![pivot, target, cam.clone()];

        let resolved = shot_camera_in(&cam, &manifest).unwrap();
        let forward = *resolved.transform.forward();
        assert!((forward - Vec3::NEG_Z).length() < 1e-5, "forward {forward}");
        assert!((resolved.transform.translation - Vec3::new(3.0, 1.0, 5.0)).length() < 1e-6);
        let alone = shot_camera(&cam).unwrap();
        assert!(
            (*alone.transform.forward() - Vec3::NEG_X).length() < 1e-5,
            "the rotation stands alone"
        );
    }

    #[test]
    fn a_keyed_camera_follows_a_keyed_target_at_the_moment_sampled() {
        // An actor walks 0 → 4 m along X over four seconds, turning half a
        // turn about Y; its head sits 1.6 m up and 0.5 m in front, so the
        // turn moves it. A dolly keyed −2 → 2 m along X aims at the head.
        let manifest: wt::WorldManifest = serde_json::from_value(json!({
            "version": 3,
            "meta": {"name": "keyed"},
            "entities": [
                {"id": 2, "name": "actor", "ext-cinematography": {"track": {"channels": {
                    "translation": [{"time_s": 0, "value": [0, 0, 0]},
                                    {"time_s": 4, "value": [4, 0, 0]}],
                    "rotation": [{"time_s": 0, "value": [0, 0, 0]},
                                 {"time_s": 2, "value": [0, 90, 0]},
                                 {"time_s": 4, "value": [0, 180, 0]}]
                }}}},
                {"id": 4, "name": "actor.head", "parent": 2,
                 "transform": {"position": [0, 1.6, 0.5]}},
                {"id": 5, "name": "dolly", "transform": {"position": [-2, 2, 6]},
                 "ext-cinematography": {
                    "camera": {"focal_length_mm": 35, "aim_entity": 4},
                    "track": {"channels": {"translation": [
                        {"time_s": 0, "value": [-2, 2, 6]},
                        {"time_s": 4, "value": [2, 2, 6]}]}}
                 }}
            ]
        }))
        .unwrap();
        let dolly = |world: &wt::WorldManifest| {
            let entity = world.entities.iter().find(|e| e.id.0 == 5).unwrap();
            shot_camera_in(entity, world).unwrap().transform
        };
        for t in [0.0_f32, 1.0, 2.0, 3.0, 4.0] {
            let sampled = cinematography::sample_world_at(&manifest, f64::from(t)).unwrap();
            let view = dolly(&sampled);
            // The dolly where its keys put it; the head where the walk and
            // the turn put it: the actor's place plus the head's offset
            // turned 45° a second about Y.
            let at = Vec3::new(-2.0 + t, 2.0, 6.0);
            let turn = (45.0 * t).to_radians();
            let head = Vec3::new(t + 0.5 * turn.sin(), 1.6, 0.5 * turn.cos());
            assert!((view.translation - at).length() < 1e-5, "at {t}: {view:?}");
            let towards = (head - at).normalize();
            assert!(
                (*view.forward() - towards).length() < 1e-5,
                "at {t}: looks {} not {towards}",
                view.forward()
            );
            // Aimed, never rolled: its right stays level.
            assert!(view.right().dot(Vec3::Y).abs() < 1e-5, "at {t}");
            assert!(view.up().dot(Vec3::Y) > 0.0, "at {t}");
        }
        // The view is the moment's, not the document's as authored: two
        // seconds in, the authored world still has the dolly at its start.
        let two = dolly(&cinematography::sample_world_at(&manifest, 2.0).unwrap());
        assert!((dolly(&manifest).translation - two.translation).length() > 1.0);
    }

    #[test]
    fn a_camera_with_no_level_right_looks_one_way_for_each_such_look() {
        // The format gives these looks no up; the picture's are pinned here,
        // and the lint reports the same three.
        let at = |position: [f32; 3], aim: [f32; 3]| {
            let cam = entity(
                "cam",
                position,
                [0.0, 30.0, 0.0],
                json!({"camera": {"aim": aim}}),
            );
            let mut manifest = wt::WorldManifest::new("t");
            manifest.entities = vec![cam.clone()];
            shot_camera_in(&cam, &manifest).unwrap().transform
        };
        let near = |got: Vec3, expected: Vec3| {
            assert!((got - expected).length() < 1e-6, "{got} is not {expected}");
        };
        // Straight above its aim: down, −X up, −Z right.
        let above = at([0.0, 6.0, 0.0], [0.0, 0.0, 0.0]);
        near(*above.forward(), Vec3::NEG_Y);
        near(*above.up(), Vec3::NEG_X);
        near(*above.right(), Vec3::NEG_Z);
        // Straight below: up, +X up, −Z right.
        let below = at([0.0, -6.0, 0.0], [0.0, 0.0, 0.0]);
        near(*below.forward(), Vec3::Y);
        near(*below.up(), Vec3::X);
        near(*below.right(), Vec3::NEG_Z);
        // On its aim: down −Z with +Y up, whatever its own rotation.
        let on = at([1.0, 2.0, 3.0], [1.0, 2.0, 3.0]);
        near(*on.forward(), Vec3::NEG_Z);
        near(*on.up(), Vec3::Y);
        near(*on.right(), Vec3::X);
    }

    #[test]
    fn letterboxing_centers_the_largest_rect_of_the_frame_aspect() {
        // A 2.39 frame in a 16:9 window: bars top and bottom.
        let (pos, size) = letterbox(UVec2::new(1920, 1080), 2.39).unwrap();
        assert_eq!(size.x, 1920);
        assert_eq!(size.y, (1920.0_f32 / 2.39).round() as u32);
        assert_eq!(pos.x, 0);
        assert_eq!(pos.y, (1080 - size.y) / 2);
        // A square frame in the same window: bars left and right.
        let (pos, size) = letterbox(UVec2::new(1920, 1080), 1.0).unwrap();
        assert_eq!(size, UVec2::new(1080, 1080));
        assert_eq!(pos, UVec2::new((1920 - 1080) / 2, 0));
        // A matching aspect needs no viewport; a degenerate one gets none.
        assert!(letterbox(UVec2::new(2390, 1000), 2.39).is_none());
        assert!(letterbox(UVec2::new(0, 1080), 2.39).is_none());
        assert!(letterbox(UVec2::new(1920, 1080), 0.0).is_none());
        assert!(letterbox(UVec2::new(1920, 1080), -1.0).is_none());
    }
}
