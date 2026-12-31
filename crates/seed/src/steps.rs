//! Feet on the ground, one step at a time, out of noise and a low thump:
//! what a step sounds like on what is underfoot. Nothing of it is in a
//! world's document, so it uses the standard library's arithmetic.

use std::f64::consts::TAU;

use crate::ears::Foot;
use crate::maths::{Pcg, stream};

/// Samples a second.
pub const RATE: u32 = 22050;

/// A burst of noise through a band that slides.
struct Burst {
    at: f64,
    from: f64,
    to: f64,
    /// How narrow the band is.
    narrow: f64,
    long: f64,
    loud: f64,
    rise: f64,
}

fn burst(out: &mut [f64], r: &mut Pcg, b: Burst) {
    let rate = f64::from(RATE);
    let first = (b.at * rate) as usize;
    let count = (b.long * rate) as usize;
    let (mut low, mut band) = (0.0, 0.0);
    for i in 0..count.min(out.len().saturating_sub(first)) {
        let t = i as f64 / rate;
        let k = t / b.long;
        let f = 2.0 * (TAU / 2.0 * (b.from * (b.to / b.from).powf(k)) / rate).sin();
        // A state-variable filter: its band is what is heard.
        low += f * band;
        let high = (r.f() * 2.0 - 1.0) - low - band / b.narrow;
        band += f * high;
        let level = if t < b.rise {
            t / b.rise
        } else {
            0.002f64.powf((t - b.rise) / (b.long - b.rise))
        };
        out[first + i] += band / b.narrow.max(1.0).sqrt() * level * b.loud;
    }
}

fn thump(out: &mut [f64], f: f64, long: f64, loud: f64) {
    let rate = f64::from(RATE);
    let mut phase = 0.0;
    for (i, o) in out.iter_mut().enumerate().take((long * rate) as usize) {
        let t = i as f64 / rate;
        let pitch = f * (1.0 + 0.5 * (1.0 - t / (long * 0.4)).max(0.0));
        phase += pitch / rate;
        let level = (t / 0.004).min(1.0) * 0.002f64.powf(t / long);
        *o += (phase * TAU).sin() * level * loud;
    }
}

/// One step, mono. Another `n` is another step of the same feet.
pub fn step(on: Foot, n: u32) -> Vec<f32> {
    let mut out = vec![0.0; (0.45 * f64::from(RATE)) as usize];
    let mut r = stream(n, "a step");
    let v = 0.9 + 0.22 * r.f();
    let mut noise = |at, from: f64, to, narrow, long, loud, rise| {
        burst(
            &mut out,
            &mut r,
            Burst {
                at,
                from: from * v,
                to,
                narrow,
                long,
                loud,
                rise,
            },
        );
    };
    let low = match on {
        Foot::Grass => {
            noise(0.0, 2400.0, 1500.0, 0.7, 0.15, 0.5, 0.03);
            Some((62.0, 0.09, 0.10))
        }
        Foot::Sand => {
            noise(0.0, 900.0, 480.0, 0.6, 0.2, 0.75, 0.035);
            None
        }
        Foot::Snow => {
            noise(0.0, 1500.0, 2500.0, 1.3, 0.1, 0.65, 0.03);
            noise(0.085, 2300.0, 1100.0, 1.2, 0.13, 0.55, 0.02);
            None
        }
        Foot::Gravel => {
            for (i, from) in [2100.0, 3300.0, 1600.0, 2700.0].into_iter().enumerate() {
                noise(i as f64 * 0.022, from, 1300.0, 2.2, 0.045, 0.7, 0.004);
            }
            Some((74.0, 0.07, 0.12))
        }
        Foot::Stone => {
            noise(0.0, 2100.0, 1500.0, 1.6, 0.045, 0.8, 0.004);
            Some((105.0, 0.07, 0.2))
        }
        Foot::Ice => {
            noise(0.0, 2600.0, 1700.0, 1.8, 0.045, 0.7, 0.004);
            Some((190.0, 0.07, 0.2))
        }
        Foot::Water => {
            noise(0.0, 620.0, 1900.0, 0.8, 0.32, 0.9, 0.05);
            noise(0.1, 1900.0, 900.0, 1.6, 0.2, 0.4, 0.04);
            None
        }
        Foot::Deck => {
            noise(0.0, 900.0, 520.0, 2.0, 0.07, 0.6, 0.004);
            Some((128.0, 0.13, 0.3))
        }
        Foot::Dirt => {
            noise(0.0, 800.0, 380.0, 0.5, 0.11, 0.8, 0.01);
            Some((70.0, 0.08, 0.12))
        }
    };
    if let Some((f, long, loud)) = low {
        thump(&mut out, f * v, long, loud);
    }
    // Every ground's step is as loud as another's, before how hard it is.
    let most = out.iter().fold(1e-9f64, |m, x| m.max(x.abs()));
    out.iter().map(|x| (x / most * 0.6) as f32).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_ground_has_a_step_of_its_own() {
        let all = [
            Foot::Grass,
            Foot::Dirt,
            Foot::Sand,
            Foot::Stone,
            Foot::Gravel,
            Foot::Snow,
            Foot::Ice,
            Foot::Water,
            Foot::Deck,
        ];
        let steps: Vec<Vec<f32>> = all.iter().map(|&f| step(f, 1)).collect();
        for (i, s) in steps.iter().enumerate() {
            let loud = s.iter().fold(0f32, |m, v| m.max(v.abs()));
            assert!((loud - 0.6).abs() < 1e-3, "{:?} peaks at {loud}", all[i]);
            assert!(s.iter().all(|v| v.is_finite()));
            // It ends quiet, so nothing clicks.
            assert!(s[s.len() - 50..].iter().all(|v| v.abs() < 0.01));
            assert!(steps[..i].iter().all(|o| o != s));
        }
        assert_ne!(step(Foot::Grass, 1), step(Foot::Grass, 2));
        assert_eq!(step(Foot::Grass, 1), step(Foot::Grass, 1));
    }
}
