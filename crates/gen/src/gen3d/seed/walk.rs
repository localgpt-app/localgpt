//! Walking in a seed world: the camera is a person's eyes, their feet on
//! the ground, on decks and on stairs. Tab lifts off, and lands again.

use bevy::prelude::*;
use localgpt_seed::walk::Steer;

use super::Seed;
use crate::gen3d::plugin::FlyCam;

/// Whether the camera walks, where there is a seed world to walk in.
#[derive(Resource, Debug)]
pub struct Walking {
    on: bool,
    /// Where walking last left the eyes: a camera found elsewhere was moved
    /// by something else.
    left_at: Option<Vec3>,
}

impl Default for Walking {
    fn default() -> Self {
        Self {
            on: true,
            left_at: None,
        }
    }
}

impl Walking {
    pub fn on(&self) -> bool {
        self.on
    }

    /// Set down on the ground, or lift off it.
    pub fn set(&mut self, on: bool) {
        self.on = on;
        self.left_at = None;
    }
}

/// Run condition: the camera's own flight has it.
pub(crate) fn flying(seed: Option<Res<Seed>>, walking: Option<Res<Walking>>) -> bool {
    let place = seed.is_some_and(|s| s.place.is_some());
    !(place && walking.is_some_and(|w| w.on))
}

/// Tab: between walking and flying.
pub(super) fn toggle(
    keys: Res<ButtonInput<KeyCode>>,
    seed: Res<Seed>,
    player: Query<(), With<crate::character::Player>>,
    mut walking: ResMut<Walking>,
) {
    if keys.just_pressed(KeyCode::Tab) && seed.place.is_some() && player.is_empty() {
        let on = !walking.on;
        walking.set(on);
    }
}

pub(super) fn walk(
    mut seed: ResMut<Seed>,
    mut walking: ResMut<Walking>,
    keys: Res<ButtonInput<KeyCode>>,
    time: Res<Time>,
    mode: Res<crate::gen3d::avatar::CameraMode>,
    looking: Option<Res<crate::gen3d::shots::ShotView>>,
    mut camera: Query<&mut Transform, With<FlyCam>>,
) {
    let elsewhere = *mode != crate::gen3d::avatar::CameraMode::FreeFly
        || !crate::gen3d::shots::not_looking_through(looking);
    let (Some(place), Ok(mut eyes)) = (seed.place.as_mut(), camera.single_mut()) else {
        walking.left_at = None;
        return;
    };
    if !walking.on || elsewhere {
        walking.left_at = None;
        return;
    }
    let ahead = eyes.forward().as_vec3();
    let me = &mut place.walker.me;
    me.yaw = f64::from(ahead.x.atan2(ahead.z));
    me.pitch = f64::from(ahead.y.clamp(-1.0, 1.0).asin());
    me.flying = false;
    // Started, or moved by something else: stand on the ground there.
    if walking
        .left_at
        .is_none_or(|at| at.distance(eyes.translation) > 0.05)
    {
        let at = eyes.translation;
        place.walker.go(f64::from(at.x), f64::from(at.z));
    }
    let command = keys.any_pressed([
        KeyCode::SuperLeft,
        KeyCode::SuperRight,
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
    ]);
    let pull = |on: KeyCode, off: KeyCode| {
        f64::from(i8::from(keys.pressed(on)) - i8::from(keys.pressed(off)))
    };
    let steer = if command {
        Steer::default()
    } else {
        Steer {
            right: pull(KeyCode::KeyD, KeyCode::KeyA),
            forward: pull(KeyCode::KeyW, KeyCode::KeyS),
            up: 0.0,
            run: keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]),
            jump: keys.pressed(KeyCode::Space),
        }
    };
    place.walker.step(f64::from(time.delta_secs()), steer);
    let at = place.walker.me.eyes().map(|v| v as f32);
    let at = Vec3::from_array(at);
    if eyes.translation != at {
        eyes.translation = at;
    }
    walking.left_at = Some(at);
}
