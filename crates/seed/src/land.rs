//! The ground before a program touches it: ten shapes of land from the
//! settings and the number.

use crate::maths::{abs, clamp, fbm, hash2, lerp, noise, ridge, smooth, sqrt};
use crate::recipe::{Settings, at};

/// Half the walkable square, in metres.
pub const HALF: f64 = 192.0;
/// How far out the near land gives way to the horizon's.
const NEAR: f64 = 176.0;

pub struct Land {
    shape: &'static str,
    far: &'static str,
    scale: f64,
    relief: f64,
    rough: f64,
    gain: f64,
    a: i32,
    b: i32,
    c: i32,
    sea: f64,
}

impl Land {
    pub fn new(set: &Settings, seed: u32) -> Self {
        let rough = set.f(at::ROUGH) / 100.0;
        let s = seed as i32;
        Self {
            shape: set.word(at::LAND),
            far: set.word(at::FAR),
            scale: 45.0 + set.f(at::SIZE) * 1.7,
            relief: set.f(at::RELIEF),
            rough,
            gain: 0.32 + rough * 0.26,
            a: hash2(1, 0, s) as i32,
            b: hash2(2, 0, s) as i32,
            c: hash2(3, 0, s) as i32,
            sea: set.f(at::SEA_LEVEL),
        }
    }

    /// The height at a spot, in metres.
    pub fn at(&self, x: f64, z: f64) -> f64 {
        let &Self {
            scale,
            relief: r,
            rough: ro,
            gain,
            a,
            b,
            c,
            sea,
            ..
        } = self;
        let d = sqrt(x * x + z * z);
        let (u, v) = (x / scale, z / scale);
        let mut h = match self.shape {
            "hills" => r * 0.62 * fbm(u, v, a, 5, gain),
            "island" => {
                let e = d / HALF + 0.22 * noise(x / 90.0, z / 90.0, b);
                let k = 1.0 - smooth(0.42, 0.92, e);
                sea - 14.0
                    + k * (15.0 + r * (0.12 + 0.88 * k * (0.32 + 0.68 * fbm(u, v, a, 5, gain))))
            }
            "mountains" => {
                let w = noise(u * 0.7, v * 0.7, c) * 0.5;
                let k = smooth(24.0, 185.0, d + 40.0 * noise(x / 120.0, z / 120.0, b));
                r * (1.25 * k * ridge(u + w, v - w, a, 5, gain)
                    + 0.1 * fbm(u * 2.0, v * 2.0, b, 3, gain))
            }
            "dunes" => {
                let w = 0.55 * noise(u * 0.8, v * 0.8, b);
                let t = ridge(u * 0.9 + w, v * 0.42 + w, a, 2, 0.28);
                r * (0.72 * t * t + 0.16 * noise(u * 0.5, v * 0.5, c))
                    + ro * 1.2 * noise(x / 9.0, z / 9.0, c)
            }
            "canyon" => {
                let w = 0.35 * fbm(u * 1.4, v * 1.4, c, 3, gain);
                let n = abs(noise(u * 0.55 + w, v * 0.55 - w, a));
                let t = smooth(0.1, 0.34, n);
                let k = t * 4.0;
                let q = k.floor();
                r * 0.92 * (q + smooth(0.55, 0.95, k - q)) / 4.0
                    + r * 0.09 * ro * fbm(x / 30.0, z / 30.0, b, 4, gain)
            }
            "mesa" => {
                let n = fbm(u * 0.8, v * 0.8, a, 4, gain * 0.8);
                let t = smooth(0.06, 0.16, n) * 0.55 + smooth(0.24, 0.32, n) * 0.45;
                r * t + r * 0.1 * fbm(x / 34.0, z / 34.0, b, 4, gain)
            }
            "plains" => {
                r * 0.16 * fbm(u * 0.8, v * 0.8, a, 4, gain)
                    + ro * 1.4 * noise(x / 16.0, z / 16.0, b)
            }
            "archipelago" => {
                let n = fbm(u * 1.1, v * 1.1, a, 5, gain);
                let mut h = sea - 9.0
                    + if n > -0.08 {
                        9.5 * smooth(-0.08, 0.1, n)
                            + r * 1.1 * (if n > 0.06 { n - 0.06 } else { 0.0 })
                    } else {
                        30.0 * (n + 0.08)
                    };
                if d > 170.0 {
                    h -= (d - 170.0) * 0.12;
                }
                h
            }
            "crater" => {
                let q = d + 16.0 * noise(x / 60.0, z / 60.0, b);
                let rim = smooth(70.0, 138.0, q) * (1.0 - smooth(140.0, 230.0, q) * 0.72);
                r * (rim * (0.8 + 0.3 * ridge(u, v, a, 4, gain)) - 0.12)
                    + r * 0.06 * fbm(x / 26.0, z / 26.0, c, 4, gain)
            }
            _ => 0.0,
        };
        let out = if d > NEAR { d - NEAR } else { 0.0 };
        if out > 0.0 {
            match self.far {
                "peaks" => {
                    h += smooth(0.0, 520.0, out)
                        * (40.0 + r * 2.1)
                        * (0.25 + ridge(x / 260.0, z / 260.0, c, 4, 0.5));
                }
                "sea" => h = lerp(h, sea - 40.0, smooth(0.0, 210.0, out)),
                _ => {}
            }
        }
        h
    }
}

/// The height between a grid's points, on the same triangles its mesh is
/// drawn with, in metres. `heights` are centimetres.
pub fn between(heights: &[i32], x: f64, z: f64) -> f64 {
    let n = GRID as f64;
    let gx = clamp((x + HALF) / STEP, 0.0, n - 1.000001);
    let gz = clamp((z + HALF) / STEP, 0.0, n - 1.000001);
    let (i, j) = (gx.floor(), gz.floor());
    let (a, b) = (gx - i, gz - j);
    // A NaN lands on the first cell and stays NaN in the sum below.
    let k = j as usize * GRID + i as usize;
    let (p, q) = (f64::from(heights[k]), f64::from(heights[k + 1]));
    let (r, s) = (
        f64::from(heights[k + GRID]),
        f64::from(heights[k + GRID + 1]),
    );
    (if a + b <= 1.0 {
        p + (q - p) * a + (r - p) * b
    } else {
        s + (r - s) * (1.0 - a) + (q - s) * (1.0 - b)
    }) / 100.0
}

/// Points to a side of the walkable grid: 384 m a side, one every 2 m.
pub const GRID: usize = 193;
pub const STEP: f64 = 2.0;
/// The land beyond, only to look at: one point every 24 m.
pub const FAR_GRID: usize = 81;
pub const FAR_STEP: f64 = 24.0;
pub const FAR_HALF: f64 = 960.0;
