//! What `gen_set_sky` changes in the scene, a part for each part a call
//! names: the scene's own sun, which it turns and brightens (or adds, when
//! the scene has none), the ambient light, and the fog it leaves on the
//! cameras. The sun and the ambient are the world's and are saved; the fog
//! is Gen's own and is not. A part the call does not name is left exactly
//! as it was.

use super::*;
use crate::terrain::{AMBIENT_SCALE, SUN_LUX, SkyConfig, SkyParams, sun_lux, toward_sun};

/// The azimuth a call that gives only the altitude keeps when the sun it
/// turns shines straight up or down, which has no compass direction to
/// read: due south, where the day preset's sun stands. It is fixed, never
/// read from a sky asked for earlier.
const AZIMUTH_OF_A_VERTICAL_SUN: f32 = 180.0;

/// A brightness as the scene keeps it: −0, which the refusal lets through
/// as no less than 0, becomes plain 0, so neither a save nor an answer
/// writes "-0".
fn plain(brightness: f32) -> f32 {
    if brightness == 0.0 { 0.0 } else { brightness }
}

/// The scene's sun as it is drawn: its record, its light and its
/// transform, all read from the scene, since a sky call is handled first in
/// its frame, before any other command's deferred edits.
struct Sun {
    entity: Entity,
    record: wt::WorldEntity,
    light: DirectionalLight,
    transform: Transform,
}

/// The scene's sun as Gen picks it until the format's sun blocks reach it:
/// among the entities with a directional light, no parent, no shape and no
/// mesh file, the one with the lowest id. A light on a shape or a mesh would
/// turn its mesh with it, and a parented light's direction is in its
/// parent's frame, so neither is driven.
fn find_sun(params: &GenCommandParams) -> Option<Sun> {
    // Nothing earlier in the frame: the scene's components are the scene.
    let none = PendingEdits::default();
    let mut sun: Option<Sun> = None;
    for (name, entity) in params.registry.all_names() {
        let Ok(light) = params.directional_lights.get(entity) else {
            continue;
        };
        let (Some(id), Ok(transform)) = (
            params.registry.get_id(entity),
            params.transforms.get(entity),
        ) else {
            continue;
        };
        let record = snapshot_now(name, entity, id, params, &none);
        if record.parent.is_some() || record.shape.is_some() || record.mesh_asset.is_some() {
            continue;
        }
        if sun.as_ref().is_none_or(|s| record.id.0 < s.record.id.0) {
            sun = Some(Sun {
                entity,
                record,
                light: *light,
                transform: *transform,
            });
        }
    }
    sun
}

/// The sun's altitude and azimuth in degrees, read from the way its light
/// travels: the azimuth clockwise from north at −Z, none when the light is
/// straight up or down.
fn angles_of(beam: Vec3) -> Option<(f32, Option<f32>)> {
    let toward = (-beam).normalize_or_zero();
    if toward == Vec3::ZERO {
        return None;
    }
    let altitude = toward.y.clamp(-1.0, 1.0).asin().to_degrees();
    let azimuth = (toward.x.hypot(toward.z) > 1e-4)
        .then(|| toward.x.atan2(-toward.z).to_degrees().rem_euclid(360.0));
    Some((altitude, azimuth))
}

/// `transform` turned so that its light travels from a sun at `altitude`
/// and `azimuth`.
fn aimed(mut transform: Transform, altitude: f32, azimuth: f32) -> Transform {
    let beam = -toward_sun(altitude, azimuth);
    if beam != Vec3::ZERO {
        transform.rotation = Transform::IDENTITY.looking_to(beam, Vec3::Y).rotation;
    }
    transform
}

/// The light a scene with no sun of its own is given: a root directional
/// light named `sun` (`sun_2`, … when the name is taken), white, casting
/// shadows, above the origin.
fn new_sun(params: &GenCommandParams, id: wt::EntityId) -> wt::WorldEntity {
    let mut name = "sun".to_string();
    let mut n = 2;
    while params.registry.contains_name(&name) {
        name = format!("sun_{n}");
        n += 1;
    }
    let mut sun = wt::WorldEntity::new(id.0, &name);
    sun.transform.position = [0.0, 10.0, 0.0];
    sun.light = Some(wt::LightDef {
        light_type: wt::LightType::Directional,
        color: [1.0, 1.0, 1.0, 1.0],
        shadows: true,
        ..Default::default()
    });
    sun
}

/// One sky call's edit, as one undo entry.
#[derive(Default)]
struct Edit {
    forward: Vec<wt::EditOp>,
    inverse: Vec<wt::EditOp>,
}

/// Drive the scene's sun `entity` by what the call names of it. With a
/// preset, the preset's angles and brightness, each replaced by a value the
/// call gives. With none, only what the call gives: the brightness, else
/// the light's own lux; one angle, with the other read from the beam the
/// light is drawn with. A call that gives the altitude or the brightness
/// leaves no light from a sun at or below the horizon; one that gives only
/// the azimuth leaves the brightness alone. A transform no angle was given
/// for, and the position, colour and shadows, stay the light's own.
///
/// What it changes is written as commands only: the command loop ends the
/// frame after a sky call, so no later command reads the frame before they
/// apply.
fn drive(
    sun: Sun,
    p: &SkyParams,
    params: &mut GenCommandParams,
    commands: &mut Commands,
    edit: &mut Edit,
) -> SunEdit {
    let Sun {
        entity,
        record: before,
        mut light,
        transform: drawn,
    } = sun;
    let preset = p.preset_values();
    let read = angles_of(*drawn.forward());
    let altitude = p
        .sun_altitude
        .or(preset.as_ref().map(|v| v.sun_altitude))
        .or(read.map(|(altitude, _)| altitude))
        .unwrap_or(SkyConfig::day().sun_altitude);
    let azimuth = p
        .sun_azimuth
        .or(preset.as_ref().map(|v| v.sun_azimuth))
        .or(read.and_then(|(_, azimuth)| azimuth))
        .unwrap_or(AZIMUTH_OF_A_VERTICAL_SUN);
    let turned = preset.is_some() || p.sun_altitude.is_some() || p.sun_azimuth.is_some();

    let lux_before = light.illuminance;
    let mut lux = match (p.sun_intensity, preset.as_ref()) {
        (Some(intensity), _) => intensity * SUN_LUX,
        (None, Some(v)) => v.sun_intensity * SUN_LUX,
        (None, None) => lux_before,
    };
    if preset.is_some() || p.sun_altitude.is_some() || p.sun_intensity.is_some() {
        lux = sun_lux(altitude, lux);
    }
    let lux = plain(lux);

    let mut after = before.clone();
    if let Some(light) = after.light.as_mut() {
        light.intensity = lux;
    }
    light.illuminance = lux;
    let mut entity_commands = commands.entity(entity);
    entity_commands.insert(light);
    if turned {
        let transform = aimed(drawn, altitude, azimuth);
        entity_commands.insert(transform);
        let visible = after.transform.visible;
        after.transform = world_transform(&transform);
        after.transform.visible = visible;
        if let Some(light) = after.light.as_mut() {
            light.direction = Some(transform.forward().as_vec3().to_array());
        }
    }
    // What was authored takes what the sky changed, so a save, which
    // writes the record where the scene agrees with it, writes it too, even
    // where the record gave no direction.
    if let Ok(mut record) = params.authored.get(entity).cloned() {
        if turned {
            record.entity.transform = after.transform.clone();
        }
        record.entity.light = after.light.clone();
        commands.entity(entity).insert(record);
    }
    params.dirty_tracker.mark_dirty(after.id);
    let sun = SunEdit {
        name: after.name.as_str().to_string(),
        id: after.id.0,
        added: false,
        lux_before,
        lux_after: lux,
        above_horizon: altitude.to_radians().sin() > 0.0,
    };
    edit.forward
        .extend([wt::EditOp::delete(after.id), wt::EditOp::spawn(after)]);
    edit.inverse
        .extend([wt::EditOp::delete(before.id), wt::EditOp::spawn(before)]);
    sun
}

/// Give a scene with no sun a `sun`: the preset's values, or with none
/// `day`'s, each replaced by a value the call gives. The undo deletes it.
fn add(
    p: &SkyParams,
    params: &mut GenCommandParams,
    commands: &mut Commands,
    edit: &mut Edit,
) -> SunEdit {
    let sky = p
        .preset_values()
        .unwrap_or_else(SkyConfig::day)
        .with_overrides(p);
    let lux = plain(sky.sun_illuminance());
    let id = params.next_entity_id.alloc();
    let mut added = new_sun(params, id);
    let transform = aimed(
        localgpt_world_bevy::transform(&added.transform),
        sky.sun_altitude,
        sky.sun_azimuth,
    );
    added.transform = world_transform(&transform);
    if let Some(light) = added.light.as_mut() {
        light.direction = Some(transform.forward().as_vec3().to_array());
        light.intensity = lux;
    }
    apply_edit_op(
        &wt::EditOp::spawn(added.clone()),
        commands,
        &mut params.meshes,
        &mut params.materials,
        &mut params.registry,
        &mut params.next_entity_id,
        &mut params.behavior_state,
        &params.asset_server,
        &mut params.pending_gltf,
        &mut params.audio_engine,
        // The frame ends after a sky call: no later command reads it.
        None,
    );
    params.dirty_tracker.mark_dirty(id);
    let sun = SunEdit {
        name: added.name.as_str().to_string(),
        id: id.0,
        added: true,
        lux_before: 0.0,
        lux_after: lux,
        above_horizon: sky.sun_altitude.to_radians().sin() > 0.0,
    };
    edit.forward.push(wt::EditOp::spawn(added));
    edit.inverse.push(wt::EditOp::delete(id));
    sun
}

/// Set the ambient light to what the call names of it: the preset's colour
/// and brightness, each replaced by a value the call gives; with no preset,
/// only the value given, the other kept exactly as it is.
fn set_ambient(
    p: &SkyParams,
    params: &GenCommandParams,
    commands: &mut Commands,
    edit: &mut Edit,
) -> f32 {
    let now = params.ambient_light.as_deref().cloned().unwrap_or_default();
    let mut after = now.clone();
    if let Some(preset) = p.preset_values() {
        let [r, g, b] = preset.ambient_color;
        after.color = Color::srgb(r, g, b);
        after.brightness = preset.ambient_intensity * AMBIENT_SCALE;
    }
    if let Some([r, g, b]) = p
        .ambient_color
        .as_deref()
        .and_then(crate::terrain::parse_hex_color_to_rgb)
    {
        after.color = Color::srgb(r, g, b);
    }
    if let Some(intensity) = p.ambient_intensity {
        after.brightness = plain(intensity * AMBIENT_SCALE);
    }
    let env = |ambient: &GlobalAmbientLight| {
        let c = ambient.color.to_srgba();
        wt::EditOp::SetEnvironment {
            env: wt::EnvironmentDef {
                ambient_intensity: Some(ambient.brightness),
                ambient_color: Some([c.red, c.green, c.blue, c.alpha]),
                ..Default::default()
            },
        }
    };
    edit.forward.push(env(&after));
    edit.inverse.push(env(&now));
    let brightness = after.brightness;
    commands.insert_resource(after);
    brightness
}

/// `gen_set_sky`: change the parts of the sky the call names (the sun, the
/// ambient light, the fog), each as [`drive`], [`add`], [`set_ambient`]
/// and [`crate::terrain::SkyFog::asked`] say, as one edit that one undo
/// takes back. A call that names nothing changes nothing and records
/// nothing.
pub(super) fn set_sky(
    p: SkyParams,
    params: &mut GenCommandParams,
    commands: &mut Commands,
) -> GenResponse {
    if let Some(why) = p.refusal() {
        return GenResponse::Error { message: why };
    }
    let (names_sun, names_ambient, names_fog) = (p.names_sun(), p.names_ambient(), p.names_fog());
    if !(names_sun || names_ambient || names_fog) {
        return GenResponse::SkySet {
            sun: None,
            ambient: None,
            fog: None,
        };
    }
    let mut edit = Edit::default();
    let sun = names_sun.then(|| match find_sun(params) {
        Some(sun) => drive(sun, &p, params, commands, &mut edit),
        None => add(&p, params, commands, &mut edit),
    });
    let ambient = names_ambient.then(|| set_ambient(&p, params, commands, &mut edit));
    let fog = names_fog.then(|| {
        let before = params.sky.as_deref().cloned().unwrap_or_default();
        (before.clone(), before.asked(&p))
    });
    params.undo_stack.record(
        wt::EditOp::Batch { ops: edit.forward },
        wt::EditOp::Batch { ops: edit.inverse },
        None,
    );
    let drawn = fog.map(|(before, after)| {
        let enabled = after.enabled;
        params
            .undo_stack
            .record_sky(Some(before), Some(after.clone()));
        commands.insert_resource(after);
        enabled
    });
    GenResponse::SkySet {
        sun,
        ambient,
        fog: drawn,
    }
}
