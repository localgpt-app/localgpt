//! What `gen_set_sky` changes in the scene: the scene's own sun, which it
//! turns and brightens, the ambient light, and the fog it leaves on the
//! cameras. The sun and the ambient are the world's and are saved; the fog
//! is Gen's own and is not.

use super::*;
use crate::terrain::{SkyConfig, SkyParams};

/// The scene's sun as Gen picks it until the format's sun blocks reach it:
/// among the entities with a directional light, no parent, no shape and no
/// mesh file, the one with the lowest id. A light on a shape or a mesh would
/// turn its mesh with it, and a parented light's direction is in its
/// parent's frame, so neither is driven.
fn find_sun(
    params: &GenCommandParams,
    pending: &PendingEdits,
) -> Option<(Entity, wt::WorldEntity)> {
    let mut sun: Option<(Entity, wt::WorldEntity)> = None;
    for (name, entity) in params.registry.all_names() {
        if !is_light_now(entity, params, pending) {
            continue;
        }
        let Some(id) = params.registry.get_id(entity) else {
            continue;
        };
        let we = snapshot_now(name, entity, id, params, pending);
        let directional = we
            .light
            .as_ref()
            .is_some_and(|l| l.light_type == wt::LightType::Directional);
        if !directional || we.parent.is_some() || we.shape.is_some() || we.mesh_asset.is_some() {
            continue;
        }
        if sun.as_ref().is_none_or(|(_, s)| we.id.0 < s.id.0) {
            sun = Some((entity, we));
        }
    }
    sun
}

/// `entity` as the sky leaves it: turned so its light travels along the
/// sky's beam, as bright as the sky's sun, its position, colour and shadows
/// its own.
fn driven(before: &wt::WorldEntity, sky: &SkyConfig) -> (wt::WorldEntity, Transform) {
    let mut transform = localgpt_world_bevy::transform(&before.transform);
    let beam = -sky.sun_direction();
    if beam != Vec3::ZERO {
        transform.rotation = Transform::IDENTITY.looking_to(beam, Vec3::Y).rotation;
    }
    let mut after = before.clone();
    let visible = after.transform.visible;
    after.transform = world_transform(&transform);
    after.transform.visible = visible;
    if let Some(light) = after.light.as_mut() {
        light.direction = Some(transform.forward().as_vec3().to_array());
        light.intensity = sky.sun_illuminance();
    }
    (after, transform)
}

/// `gen_set_sky`: drive the scene's sun, set the ambient, and put the fog
/// on the cameras; the answer names the sun it drove.
pub(super) fn set_sky(
    p: SkyParams,
    params: &mut GenCommandParams,
    commands: &mut Commands,
    pending: &mut PendingEdits,
) -> GenResponse {
    let sky = SkyConfig::from_params(&p);
    let sky_before = params.sky.as_deref().cloned();
    let env_before = environment_now(params);
    // One record for the whole call: the light whole (a respawn from its
    // record puts back every field), then the environment.
    let mut forward = Vec::new();
    let mut inverse = Vec::new();
    let mut sun = None;
    if let Some((entity, before)) = find_sun(params, pending) {
        let (after, transform) = driven(&before, &sky);
        sun = Some(SunEdit {
            name: after.name.as_str().to_string(),
            id: after.id.0,
            lux_before: before.light.as_ref().map_or(0.0, |l| l.intensity),
            lux_after: after.light.as_ref().map_or(0.0, |l| l.intensity),
        });
        let light = after.light.clone().unwrap_or_default();
        commands.entity(entity).insert((
            DirectionalLight {
                illuminance: light.intensity,
                shadow_maps_enabled: light.shadows,
                color: Color::srgba(
                    light.color[0],
                    light.color[1],
                    light.color[2],
                    light.color[3],
                ),
                ..default()
            },
            transform,
        ));
        pending.transforms.insert(entity, transform);
        // What was authored takes the sky's beam and brightness, so a save,
        // which writes the record where the scene agrees with it, writes
        // them too, even where the record gave no direction.
        let record = pending
            .records
            .get(&entity)
            .cloned()
            .or_else(|| params.authored.get(entity).ok().cloned());
        if let Some(mut record) = record {
            record.entity.transform = after.transform.clone();
            record.entity.light = after.light.clone();
            pending.records.insert(entity, record.clone());
            commands.entity(entity).insert(record);
        }
        if let Some(spawned) = pending.spawns.get_mut(&entity) {
            *spawned = after.clone();
        }
        params.dirty_tracker.mark_dirty(after.id);
        forward.extend([wt::EditOp::delete(after.id), wt::EditOp::spawn(after)]);
        inverse.extend([wt::EditOp::delete(before.id), wt::EditOp::spawn(before)]);
    }

    let [r, g, b] = sky.ambient_color;
    let ambient = GlobalAmbientLight {
        color: Color::srgb(r, g, b),
        brightness: sky.ambient_intensity * crate::terrain::AMBIENT_SCALE,
        affects_lightmapped_meshes: true,
    };
    let c = ambient.color.to_srgba();
    let env_after = wt::EnvironmentDef {
        ambient_intensity: Some(ambient.brightness),
        ambient_color: Some([c.red, c.green, c.blue, c.alpha]),
        ..env_before.clone()
    };
    forward.push(wt::EditOp::SetEnvironment { env: env_after });
    inverse.push(wt::EditOp::SetEnvironment { env: env_before });
    let brightness = ambient.brightness;
    commands.insert_resource(ambient);

    let fog = sky.fog_enabled;
    params.undo_stack.record(
        wt::EditOp::Batch { ops: forward },
        wt::EditOp::Batch { ops: inverse },
        None,
    );
    params.undo_stack.record_sky(sky_before, Some(sky.clone()));
    commands.insert_resource(sky);
    GenResponse::SkySet {
        sun,
        ambient: brightness,
        fog,
    }
}

/// The environment as drawn now, for the undo of an edit of it.
fn environment_now(params: &GenCommandParams) -> wt::EnvironmentDef {
    let srgba = |c: Color| {
        let c = c.to_srgba();
        [c.red, c.green, c.blue, c.alpha]
    };
    wt::EnvironmentDef {
        background_color: params.clear_color.as_ref().map(|c| srgba(c.0)),
        ambient_intensity: params.ambient_light.as_ref().map(|a| a.brightness),
        ambient_color: params.ambient_light.as_ref().map(|a| srgba(a.color)),
        ..Default::default()
    }
}
