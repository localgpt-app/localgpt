//! What a world's settings mean as light: the sun or the moon, the sky's
//! share, the haze, and the ground's colour at every point.
//!
//! Colours here are light, not screen values ([`light_of`]). Brightness is
//! what a white wall facing it shows; [`LUX`] and [`AMBIENT`] put that in
//! the format's units.

use crate::land::{GRID, HALF, STEP};
use crate::maths::{PI, clamp, cos, fbm, pow, sin, smooth};
use crate::recipe::at;
use crate::soup::{V3, light_of, mix3, radians, scale, unit};
use crate::world::World;

/// The exposure the format's lights are written for: a white wall under
/// `998π` lux is as bright as the screen goes before the film curve.
const EXPOSED: f64 = 998.4;
/// Lux for a light of brightness 1.
pub const LUX: f64 = EXPOSED * PI;
/// The format's ambient intensity for a sky of brightness 1.
pub const AMBIENT: f64 = EXPOSED;

#[derive(Clone, Debug)]
pub struct Moon {
    pub toward: V3,
    /// Its half-width, in radians.
    pub size: f64,
}

#[derive(Clone, Debug)]
pub struct Look {
    pub sky_top: V3,
    pub sky_low: V3,
    pub sun_color: V3,
    /// Where the sun is, whether or not it is up.
    pub sun: V3,
    /// Where the light that casts shadows comes from: the sun, or at night
    /// the moon.
    pub key: V3,
    pub key_light: V3,
    pub sky_light: V3,
    /// Light the ground throws back up.
    pub bounce: V3,
    /// 0 at night to 1 by day.
    pub day: f64,
    /// How fast the air hides things: half of a thing's colour is gone at
    /// `0.86 / haze` metres.
    pub haze: f64,
    pub moons: Vec<Moon>,
    pub moon_color: V3,
    pub sea_color: V3,
    pub cliff: V3,
    ground: [V3; 3],
    paints: Vec<V3>,
    /// The height the ground's colours are counted from, how far up they
    /// go, and how much of the highest one shows.
    floor: f64,
    rise: f64,
    peak: f64,
}

/// How bright a colour looks.
fn weight(c: V3) -> f64 {
    c[0] * 0.3 + c[1] * 0.6 + c[2] * 0.1
}

impl Look {
    pub fn new(w: &World) -> Self {
        let set = &w.recipe.set;
        let color = |i: usize| light_of(set.0[i]);
        let height = set.f(at::SUN_HEIGHT);
        let (el, az) = (radians(height), radians(set.f(at::SUN_TURN)));
        let sun = [cos(el) * sin(az), sin(el), cos(el) * cos(az)];
        let day = clamp((height + 4.0) / 14.0, 0.0, 1.0);
        let (top, low, sun_color) = (color(at::SKY_TOP), color(at::SKY_LOW), color(at::SUN_COLOR));
        let strength = 0.45 + set.f(at::LIGHT) / 100.0 * 1.1;
        let up = day > 0.02;
        let key = if up {
            unit([sun[0], if sun[1] > 0.1 { sun[1] } else { 0.1 }, sun[2]])
        } else {
            unit([-sin(az) * 0.75, 0.72, -cos(az) * 0.75])
        };
        let key_light = if up {
            scale(sun_color, 0.9 + 1.5 * day)
        } else {
            let pale = [0.35, 0.5, 0.8];
            std::array::from_fn(|i| (sun_color[i] * 0.4 + pale[i] * 0.5) * 0.62)
        };
        let mut sky_light: V3 =
            std::array::from_fn(|i| (top[i] * 0.55 + low[i] * 0.45) * strength * 0.95);
        // Never so dark that nothing can be made out.
        let least = (0.15 + 0.07 * (1.0 - day)) * strength + 0.03;
        let short = least - weight(sky_light);
        if short > 0.0 {
            let night = [0.75, 0.95, 1.35];
            sky_light = std::array::from_fn(|i| sky_light[i] + short * night[i]);
        }
        let mid = color(at::MID);
        let bounce = std::array::from_fn(|i| {
            sky_light[i] * (0.28 + 0.5 * mid[i]) + key_light[i] * mid[i] * 0.10 * key[1]
        });

        // The ground's colours run from the shore, or the valley floor, to
        // all but the highest tops.
        let mut sample: Vec<i32> = (0..1500)
            .map(|i| w.heights[(i * 24821) % w.heights.len()])
            .collect();
        sample.sort_unstable();
        let metres = |i: usize| f64::from(sample[i]) / 100.0;
        let floor = w.sea_level().unwrap_or(metres(60));
        let ceiling = metres(1440).max(floor + 6.0);
        let relief = (set.f(at::RELIEF) * 0.55).max(6.0);
        let moons = [0.095, 0.05, 0.032];
        Self {
            sky_top: top,
            sky_low: low,
            sun_color,
            sun: unit(sun),
            key,
            key_light,
            sky_light,
            bounce,
            day,
            haze: 0.0005 + pow(set.f(at::HAZE) / 100.0, 1.8) * 0.0135,
            moons: moons
                .into_iter()
                .take(set.0[at::MOONS] as usize)
                .enumerate()
                .map(|(i, size)| {
                    let i = i as f64;
                    let t = az + 2.5 + i * 0.62;
                    Moon {
                        toward: unit([sin(t), 0.42 + i * 0.24, cos(t)]),
                        size,
                    }
                })
                .collect(),
            moon_color: {
                let white = [0.75, 0.78, 0.82];
                std::array::from_fn(|i| sun_color[i] * 0.45 + white[i] * 0.55)
            },
            sea_color: color(at::SEA_COLOR),
            cliff: color(at::CLIFF),
            ground: [color(at::LOW), mid, color(at::HIGH)],
            paints: w.paints.iter().map(|&c| light_of(c)).collect(),
            floor,
            rise: (ceiling - floor).max(relief),
            peak: if ceiling - floor > 5.0 { 1.0 } else { 0.35 },
        }
    }

    /// The ground's colour at a spot `h` metres up, painted or bare.
    pub fn ground(&self, x: f64, z: f64, h: f64, paint: u8) -> V3 {
        let n = fbm(x / 24.0, z / 24.0, 555, 3, 0.5);
        if let Some(&p) = usize::from(paint)
            .checked_sub(1)
            .and_then(|i| self.paints.get(i))
        {
            return scale(p, 1.0 + n * 0.12);
        }
        let up = h - self.floor;
        let low = smooth(0.5, 2.6, up + n * 1.6);
        let high = smooth(0.62, 0.82, up / self.rise + n * 0.16) * self.peak;
        let c = mix3(
            mix3(self.ground[0], self.ground[1], low),
            self.ground[2],
            high,
        );
        scale(c, 1.0 + n * 0.16)
    }
}

/// The ground's slope at a grid point, as its normal.
pub fn grid_normal(heights: &[i32], i: usize, j: usize) -> V3 {
    let h = |i: usize, j: usize| f64::from(heights[j * GRID + i]) / 100.0;
    let edge = GRID - 1;
    let (l, r) = (i.saturating_sub(1), (i + 1).min(edge));
    let (u, d) = (j.saturating_sub(1), (j + 1).min(edge));
    let dx = (h(r, j) - h(l, j)) / ((r - l) as f64 * STEP);
    let dz = (h(i, d) - h(i, u)) / ((d - u) as f64 * STEP);
    unit([-dx, 1.0, -dz])
}

/// A grid point's place along one side, in metres.
pub fn grid_at(i: usize) -> f64 {
    i as f64 * STEP - HALF
}
