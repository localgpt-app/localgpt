//! What is heard where someone stands. The world's sounds are its
//! document's; here each one heard all around is turned up and down by the
//! place (wind on a ridge, leaves under trees, rain under a roof), and feet
//! are heard on what they walk on.

use std::collections::HashMap;
use std::f64::consts::{FRAC_PI_2, TAU};
use std::sync::Arc;

use bevy::prelude::*;
use localgpt_seed::ears::{Foot, Heard};
use localgpt_seed::made::name;
use localgpt_seed::steps;
use localgpt_seed::walk::Me;

use super::{Seed, Walking};
use crate::gen3d::audio::AudioEngine;
use crate::gen3d::plugin::FlyCam;

/// How often the ears look round, in seconds.
const LISTEN: f32 = 0.12;
/// How many steps each ground has before one comes again.
const STEPS: u32 = 5;

/// Where the feet are in their pace, and the steps made so far.
#[derive(Resource, Default)]
pub struct Feet {
    beat: Option<i64>,
    /// Seconds off the ground.
    aloft: f64,
    steps: HashMap<(Foot, u32), Arc<[f32]>>,
    count: u32,
    listened: f32,
    /// Where the ears were then, for how fast they move.
    last: Option<Vec3>,
    pub heard: Heard,
}

impl Feet {
    /// How many steps have been heard.
    pub fn count(&self) -> u32 {
        self.count
    }
}

/// How much of the volume the document gives each sound is heard here: 1 is
/// an ordinary place for it.
pub fn shares(h: &Heard) -> [(&'static str, f64); 4] {
    [
        (name::WIND, (h.wind / 0.3).min(2.8)),
        (name::LEAVES, h.leaves),
        (name::RAIN, h.rain),
        (name::INSECTS, h.insects),
    ]
}

pub(super) fn listen(
    seed: Res<Seed>,
    walking: Res<Walking>,
    time: Res<Time>,
    camera: Query<&Transform, With<FlyCam>>,
    audio: Option<ResMut<AudioEngine>>,
    mut feet: ResMut<Feet>,
) {
    let (Some(place), Ok(eyes), Some(mut audio)) = (&seed.place, camera.single(), audio) else {
        feet.beat = None;
        return;
    };
    let me = if walking.on() {
        place.walker.me.clone()
    } else {
        let ahead = eyes.forward().as_vec3();
        Me::flying(
            eyes.translation.as_dvec3().to_array(),
            f64::from(ahead.x.atan2(ahead.z)),
            f64::from(ahead.y.clamp(-1.0, 1.0).asin()),
        )
    };
    let dt = time.delta_secs();
    tread(&me, place, f64::from(dt), &mut feet, &mut audio);

    feet.listened += dt;
    if feet.listened < LISTEN {
        return;
    }
    let speed = feet
        .last
        .map_or(0.0, |last| last.distance(eyes.translation) / feet.listened);
    feet.last = Some(eyes.translation);
    feet.listened = 0.0;
    feet.heard = place
        .ears
        .hear(&me, &place.walker, f64::from(speed.min(60.0)));
    for (name, share) in shares(&feet.heard) {
        audio.share_layer(&format!("{}{name}", place.run.prefix), share as f32);
    }
}

/// A step at each dip of the walk, and a heavier one on landing.
fn tread(me: &Me, place: &super::Place, dt: f64, feet: &mut Feet, audio: &mut AudioEngine) {
    let now = ((me.stride * 1.9 + FRAC_PI_2) / TAU).floor() as i64;
    let last = feet.beat.replace(now);
    let landed = me.on_ground && feet.aloft > 0.3;
    feet.aloft = if me.on_ground || me.flying {
        0.0
    } else {
        feet.aloft + dt
    };
    if !(landed || me.on_ground && last.is_some_and(|l| l != now)) {
        return;
    }
    let Some(ground) = place.ears.foot(me, &place.walker) else {
        return;
    };
    feet.count = feet.count.wrapping_add(1);
    let n = feet.count.wrapping_mul(3) % STEPS;
    let step = feet
        .steps
        .entry((ground, n))
        .or_insert_with(|| steps::step(ground, n).into())
        .clone();
    let volume = if landed { 0.5 } else { 0.3 };
    let side = if feet.count.is_multiple_of(2) {
        0.18
    } else {
        -0.18
    };
    audio.play_once(step, steps::RATE, volume, side);
}
