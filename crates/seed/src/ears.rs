//! What can be heard at a place in a world. It reads the finished world and
//! makes no sound itself: levels are 0 to 1, and which voice plays each is
//! the app's.
//!
//! Everything comes from what the world already holds: water and its shore,
//! plants, weather, heights, and what a person stands on.

use crate::land::{GRID, HALF, STEP};
use crate::maths::{abs, clamp, sqrt};
use crate::recipe::{AIRS, KINDS, LANDS, at};
use crate::walk::{Me, Walker};
use crate::world::{World, plant};

/// A spot on the shore: where it is, how big the water behind it is, and
/// which way that water lies.
#[derive(Clone, Copy, Debug)]
pub struct ShoreSpot {
    pub x: f64,
    pub z: f64,
    pub size: f64,
    pub out: [f64; 2],
}

/// The edge of every piece of water, one spot to a grid point.
pub fn shore(w: &World) -> Vec<ShoreSpot> {
    let Some(level) = w.sea_level() else {
        return Vec::new();
    };
    let n = GRID;
    let wet: Vec<bool> = w
        .heights
        .iter()
        .map(|&h| f64::from(h) <= level * 100.0)
        .collect();
    // Which piece of water each wet point is in, from 1.
    let mut pool = vec![0usize; n * n];
    let mut sizes = vec![0.0];
    for start in 0..n * n {
        if pool[start] > 0 || !wet[start] {
            continue;
        }
        let id = sizes.len();
        let mut queue = vec![start];
        pool[start] = id;
        let (mut count, mut edge) = (0, false);
        while let Some(k) = queue.pop() {
            let (i, j) = (k % n, k / n);
            count += 1;
            edge |= i == 0 || j == 0 || i == n - 1 || j == n - 1;
            let mut reach = |m: usize| {
                if pool[m] == 0 && wet[m] {
                    pool[m] = id;
                    queue.push(m);
                }
            };
            if i > 0 {
                reach(k - 1);
            }
            if i < n - 1 {
                reach(k + 1);
            }
            if j > 0 {
                reach(k - n);
            }
            if j < n - 1 {
                reach(k + n);
            }
        }
        let open = f64::from(u8::from(edge));
        let far = f64::from(u8::from(w.recipe.set.0[at::FAR] == 2));
        let size = f64::from(count) / (n * n) as f64 * 9.0 + open * (0.25 + 0.3 * far);
        sizes.push(clamp(size, 0.06, 1.0));
    }
    let mut out = Vec::new();
    for j in 1..n - 1 {
        for i in 1..n - 1 {
            let k = j * n + i;
            if pool[k] == 0 {
                continue;
            }
            let dry = |m: usize| f64::from(u8::from(pool[m] == 0));
            let (a, b) = (dry(k - 1) - dry(k + 1), dry(k - n) - dry(k + n));
            let l = sqrt(a * a + b * b);
            if l > 0.0 || pool[k + 1] == 0 || pool[k + n] == 0 {
                out.push(ShoreSpot {
                    x: i as f64 * STEP - HALF,
                    z: j as f64 * STEP - HALF,
                    size: sizes[pool[k]],
                    out: if l > 0.0 { [a / l, b / l] } else { [0.0; 2] },
                });
            }
        }
    }
    out
}

/// What a plant sounds like when the wind is in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rustle {
    Leaves,
    Needles,
    Reeds,
    Bare,
    Crystal,
    Bush,
}

pub fn rustle(kind: i32) -> Option<Rustle> {
    Some(match KINDS[kind as usize] {
        "pine" => Rustle::Needles,
        "oak" | "birch" | "palm" | "willow" => Rustle::Leaves,
        "deadtree" => Rustle::Bare,
        "reed" => Rustle::Reeds,
        "crystal" => Rustle::Crystal,
        "bush" | "fern" => Rustle::Bush,
        _ => return None,
    })
}

/// A plant that can be heard, in metres.
#[derive(Clone, Copy, Debug)]
pub struct Rustler {
    pub what: Rustle,
    pub at: [f64; 3],
    pub size: f64,
}

pub fn rustlers(w: &World) -> Vec<Rustler> {
    w.plants
        .iter()
        .filter_map(|p| {
            let m = |i: usize| f64::from(p[i]) / 100.0;
            Some(Rustler {
                what: rustle(w.plant_specs[p[plant::SPEC] as usize].kind())?,
                at: [m(plant::X), m(plant::Y), m(plant::Z)],
                size: f64::from(p[plant::SIZE]) / 1000.0,
            })
        })
        .collect()
}

/// The world's weather and warmth, which decide what lives in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Climate {
    pub cold: bool,
    pub burnt: bool,
    pub night: bool,
    /// The sun is low or down.
    pub dusk: bool,
}

impl Climate {
    pub fn of(w: &World) -> Self {
        let set = &w.recipe.set;
        let pale = |c: i32| {
            let c = [c >> 16 & 255, c >> 8 & 255, c & 255];
            let (lo, hi) = (
                c.into_iter().min().unwrap_or(0),
                c.into_iter().max().unwrap_or(0),
            );
            lo > 183 && hi - lo < 41
        };
        let air = AIRS[set.0[at::AIR] as usize];
        Self {
            cold: air == "snow"
                || w.sea() == "ice"
                || pale(set.0[at::MID]) && pale(set.0[at::HIGH]),
            burnt: w.sea() == "lava" || air == "embers",
            night: set.0[at::SUN_HEIGHT] < 0,
            dusk: set.0[at::SUN_HEIGHT] < 7,
        }
    }

    /// Whether anything sings here.
    pub fn alive(&self) -> bool {
        !self.cold && !self.burnt
    }
}

/// What is underfoot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Foot {
    Grass,
    Dirt,
    Sand,
    Stone,
    Gravel,
    Snow,
    Ice,
    Water,
    /// Something built.
    Deck,
}

/// What is heard at a place.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Heard {
    pub wind: f64,
    /// The water's edge, all of it together, whatever the water is.
    pub shore: f64,
    /// Leaves, needles and reeds moving.
    pub leaves: f64,
    pub rain: f64,
    pub insects: f64,
    pub birds: f64,
    /// How much of the sky is hidden by something built.
    pub cover: f64,
}

pub struct Ears {
    shore: Vec<ShoreSpot>,
    plants: Vec<Rustler>,
    /// Which plants stand in each square of 16 m.
    boxes: Vec<Vec<u32>>,
    climate: Climate,
    sea: &'static str,
    level: f64,
    raining: bool,
    grass: f64,
    /// Sandy, stony ground.
    sandy: bool,
    stony: bool,
    painted: Vec<bool>,
    low: f64,
    span: f64,
    open: f64,
    cloudy: bool,
}

const BOX: f64 = 16.0;
const BOXES: usize = 24;

fn boxed(v: f64) -> usize {
    ((v + HALF) / BOX).floor().clamp(0.0, BOXES as f64 - 1.0) as usize
}

fn soft(x: f64) -> f64 {
    1.0 - (-x).exp()
}

impl Ears {
    pub fn new(w: &World) -> Self {
        let set = &w.recipe.set;
        let plants = rustlers(w);
        let mut boxes = vec![Vec::new(); BOXES * BOXES];
        for (i, p) in plants.iter().enumerate() {
            boxes[boxed(p.at[2]) * BOXES + boxed(p.at[0])].push(i as u32);
        }
        let mut sorted = w.heights.clone();
        sorted.sort_unstable();
        let part = |share: f64| f64::from(sorted[(sorted.len() as f64 * share) as usize]) / 100.0;
        let (low, top) = (part(0.2), part(0.98));
        let climate = Climate::of(w);
        let land = LANDS[set.0[at::LAND] as usize];
        Self {
            shore: shore(w),
            plants,
            boxes,
            climate,
            sea: w.sea(),
            level: w.sea_level().unwrap_or(-1e9),
            raining: AIRS[set.0[at::AIR] as usize] == "rain",
            grass: set.f(at::GRASS),
            sandy: land == "dunes",
            stony: matches!(land, "canyon" | "mesa"),
            painted: w.paint.iter().map(|&p| p > 0).collect(),
            low,
            span: (top - low).max(8.0),
            open: match land {
                "dunes" | "plains" | "flat" => 0.12,
                _ if climate.cold => 0.12,
                "canyon" | "mesa" | "crater" => 0.08,
                _ => 0.0,
            },
            cloudy: set.0[at::CLOUDS] > 70,
        }
    }

    /// What a person hears where they stand, or fly at `speed` m/s.
    pub fn hear(&self, me: &Me, walk: &Walker, speed: f64) -> Heard {
        let (x, y, z) = (me.x, me.y + 1.6, me.z);
        let ground = walk.land(x, z);
        let mut water = 0.0;
        for s in &self.shore {
            let (dx, dy, dz) = (s.x - x, self.level - me.y, s.z - z);
            let v = 1.0 / (1.0 + (dx * dx + dy * dy + dz * dz) / 49.0);
            if v > 0.0006 {
                water += v * (0.35 + 0.65 * s.size);
            }
        }
        let (mut leaf, mut perches) = (0.0, 0.0);
        let near = 46.0;
        for j in boxed(z - near)..=boxed(z + near) {
            for i in boxed(x - near)..=boxed(x + near) {
                for &p in &self.boxes[j * BOXES + i] {
                    let p = &self.plants[p as usize];
                    let d2 = (p.at[0] - x).powi(2)
                        + (p.at[1] + 4.0 * p.size - y).powi(2)
                        + (p.at[2] - z).powi(2);
                    let v = p.size / (1.0 + d2 / 64.0);
                    leaf += v * match p.what {
                        Rustle::Leaves | Rustle::Needles => 1.0,
                        Rustle::Reeds => 2.0,
                        Rustle::Bush => 0.25,
                        Rustle::Bare => 0.1,
                        Rustle::Crystal => 0.0,
                    };
                    if matches!(p.what, Rustle::Leaves | Rustle::Needles) && d2 > 49.0 {
                        perches += 1.0;
                    }
                }
            }
        }
        let leaves = soft(leaf / 9.0);
        // How far above its surroundings, and how high in this world.
        let ring: f64 = (0..8)
            .map(|i| {
                let a = f64::from(i) * std::f64::consts::FRAC_PI_4;
                let kept = |v: f64| v.clamp(-190.0, 190.0);
                walk.land(kept(x + a.cos() * 26.0), kept(z + a.sin() * 26.0))
            })
            .sum::<f64>()
            / 8.0;
        let above = ((me.y - ring.max(self.level)) / 14.0).clamp(-0.6, 1.4);
        let high = ((me.y - self.low) / (self.span + 6.0)).clamp(0.0, 1.6);
        let cover = walk.cover(x, me.y + 1.9, z);
        let shelter = if me.y - ground < 8.0 {
            1.0 - 0.45 * leaves
        } else {
            1.0
        };
        let wind = (0.2
            + self.open
            + 0.3 * high
            + 0.32 * above.max(0.0)
            + 0.12 * above.min(0.0)
            + if self.cloudy { 0.06 } else { 0.0 }
            + if me.flying { 0.012 * speed } else { 0.0 })
            * shelter
            * (1.0 - 0.6 * cover);
        let near = (1.0 - (me.y - ground - 7.0).max(0.0) / 30.0).max(0.0);
        let alive = if self.climate.alive() {
            near * (1.0 - 0.5 * cover)
        } else {
            0.0
        };
        let green = (self.grass / 70.0).min(1.0);
        let wet = if self.raining { 0.25 } else { 1.0 };
        Heard {
            wind: wind.clamp(0.0, 1.0),
            shore: soft(water / 7.0),
            leaves,
            rain: if self.raining { 1.0 - 0.5 * cover } else { 0.0 },
            insects: if self.climate.dusk {
                let most = if self.climate.night { 1.0 } else { 0.5 };
                alive * (most * (green * 0.8 + 0.35 * leaves)).min(1.0) * wet
            } else {
                0.0
            },
            birds: if self.climate.night {
                0.0
            } else {
                (0.15 + soft(perches / 30.0)).min(1.0) * alive * wet
            },
            cover,
        }
    }

    /// What a person walks on, when they do.
    pub fn foot(&self, me: &Me, walk: &Walker) -> Option<Foot> {
        if !me.on_ground {
            return None;
        }
        let ground = walk.land(me.x, me.z);
        let on_sea = !matches!(self.sea, "none" | "water") && abs(me.y - self.level) < 0.1;
        let side = |v: f64| ((v + HALF) / STEP).round().clamp(0.0, GRID as f64 - 1.0) as usize;
        Some(if self.sea == "water" && self.level - me.y > 0.03 {
            Foot::Water
        } else if me.y - ground > 0.14 && !on_sea {
            Foot::Deck
        } else if self.sea == "ice" && me.y <= self.level + 0.1 {
            Foot::Ice
        } else if self.climate.cold {
            Foot::Snow
        } else if self.painted[side(me.z) * GRID + side(me.x)] {
            Foot::Gravel
        } else if self.sandy || self.sea == "water" && me.y < self.level + 1.3 {
            Foot::Sand
        } else if self.stony || self.climate.burnt {
            Foot::Stone
        } else if self.grass > 28.0 {
            Foot::Grass
        } else {
            Foot::Dirt
        })
    }
}
