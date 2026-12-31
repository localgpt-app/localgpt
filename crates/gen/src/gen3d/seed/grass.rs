//! Grass near the eye: tufts whose places, heights and colours the world's
//! number decides, a square of eight metres at a time.

use std::collections::HashMap;

use bevy::asset::RenderAssetUsages;
use bevy::light::NotShadowCaster;
use bevy::mesh::PrimitiveTopology;
use bevy::prelude::*;
use localgpt_seed::land::{GRID, HALF, STEP};
use localgpt_seed::look::Look;
use localgpt_seed::maths::{hash2, noise};
use localgpt_seed::recipe::at;
use localgpt_seed::soup::{V3, light_of, mix3, scale, tuft};
use localgpt_seed::world::World as SeedWorld;

/// Metres to a side of the squares it grows in.
const SQUARE: f64 = 8.0;
/// How far from the eye it grows, in metres.
pub const REACH: f64 = 52.0;
/// How many squares grow in one frame: a walk needs a few, a jump fills in.
const A_FRAME: usize = 24;

type Square = (i32, i32);

/// The grass standing now.
#[derive(Default)]
pub struct Grass {
    grown: HashMap<Square, Option<Entity>>,
}

impl Grass {
    /// What is far from eyes at `x`, `z`, no longer kept: to be mown.
    pub fn mown(&mut self, eyes: [f64; 2]) -> Vec<Entity> {
        let mut mown = Vec::new();
        self.grown.retain(|&s, tufts| {
            let keep = far(eyes, s) < REACH + SQUARE * 2.0;
            if !keep {
                mown.extend(*tufts);
            }
            keep
        });
        mown
    }

    /// The squares that came near, a few a frame, nearest first, each with
    /// its tufts: `None` where none grow. Say what stands of one with
    /// [`Self::stands`].
    pub fn wanted(
        &self,
        [x, z]: [f64; 2],
        w: &SeedWorld,
        look: &Look,
    ) -> Vec<(Square, Option<Mesh>)> {
        if w.recipe.set.0[at::GRASS] == 0 {
            return Vec::new();
        }
        let far = |s: Square| far([x, z], s);
        let square = |v: f64| (v / SQUARE).floor() as i32;
        let n = (REACH / SQUARE).ceil() as i32;
        let (i0, j0) = (square(x), square(z));
        let mut want: Vec<Square> = (j0 - n..=j0 + n)
            .flat_map(|j| (i0 - n..=i0 + n).map(move |i| (i, j)))
            .filter(|s| far(*s) < REACH + 6.0 && !self.grown.contains_key(s))
            .collect();
        want.sort_by(|a, b| far(*a).total_cmp(&far(*b)));
        want.into_iter()
            .take(A_FRAME)
            .map(|s| (s, square_of(s, w, look)))
            .collect()
    }

    /// A square is grown: by this entity, or bare.
    pub fn stands(&mut self, square: Square, tufts: Option<Entity>) {
        self.grown.insert(square, tufts);
    }
}

/// How far a square's middle is from eyes at `x`, `z`.
fn far([x, z]: [f64; 2], s: Square) -> f64 {
    let mid = |i: i32| (f64::from(i) + 0.5) * SQUARE;
    (mid(s.0) - x).hypot(mid(s.1) - z)
}

/// What a blade is drawn with, beside its mesh: it casts no shadow.
pub fn blade_parts() -> impl Bundle {
    (Transform::default(), Visibility::default(), NotShadowCaster)
}

/// One square's grass; `None` where none grows.
fn square_of((i, j): Square, w: &SeedWorld, look: &Look) -> Option<Mesh> {
    let set = &w.recipe.set;
    let much = set.f(at::GRASS);
    let tall = 0.22 + set.f(at::GRASS_TALL) / 100.0 * 0.95;
    let color = light_of(set.0[at::GRASS_COLOR]);
    let shore = w.sea_level().map_or(f64::MIN, |level| level + 0.6);
    let blades = tuft();
    let mut at_: Vec<[f32; 3]> = Vec::new();
    let mut colors: Vec<[f32; 4]> = Vec::new();
    let mut feet: Vec<[f32; 2]> = Vec::new();
    let mut heights: Vec<[f32; 2]> = Vec::new();
    for q in 0..(much * 0.95).round() as i32 {
        let h = hash2(
            i.wrapping_mul(997).wrapping_add(q),
            j.wrapping_mul(991),
            w.number as i32,
        );
        let g = hash2(
            j.wrapping_mul(577).wrapping_add(q),
            i.wrapping_mul(563),
            (w.number ^ 77) as i32,
        );
        let x = (f64::from(i) + f64::from(h & 0xffff) / 65536.0) * SQUARE;
        let z = (f64::from(j) + f64::from(h >> 16) / 65536.0) * SQUARE;
        if x.abs() > HALF - 1.0 || z.abs() > HALF - 1.0 {
            continue;
        }
        let y = w.height(x, z);
        if y < shore {
            continue;
        }
        let near = |v: f64| ((v + HALF) / STEP).round().clamp(0.0, GRID as f64 - 1.0) as usize;
        if w.paint[near(z) * GRID + near(x)] > 0 {
            continue;
        }
        if (w.height(x + 1.0, z) - y).hypot(w.height(x, z + 1.0) - y) > 0.8 {
            continue;
        }
        if noise(x / 13.0, z / 13.0, 31) < -0.42 + (100.0 - much) * 0.006 {
            continue;
        }
        let part = |shift: u32| f64::from(g >> shift & 255) / 255.0;
        let ink = scale(
            mix3(color, look.ground(x, z, y, 0), 0.28),
            0.8 + 0.4 * part(0),
        );
        let size = tall * (0.6 + 0.8 * part(8));
        let (s, c) = (part(16) * std::f64::consts::TAU).sin_cos();
        let foot = [x, y - 0.03, z];
        for b in &blades {
            let turned: V3 = [b[0] * c - b[2] * s, b[1], b[0] * s + b[2] * c];
            // A low tuft is a narrow one.
            let wide = 0.45 + 0.55 * size;
            at_.push([
                (foot[0] + turned[0] * wide) as f32,
                (foot[1] + turned[1] * size) as f32,
                (foot[2] + turned[2] * wide) as f32,
            ]);
            let k = 0.55 + 0.6 * b[1];
            colors.push([
                (ink[0] * k) as f32,
                (ink[1] * k) as f32,
                (ink[2] * k) as f32,
                b[1] as f32,
            ]);
            feet.push([foot[0] as f32, foot[2] as f32]);
            heights.push([foot[1] as f32, 0.0]);
        }
    }
    if at_.is_empty() {
        return None;
    }
    let up = vec![[0.0, 1.0, 0.0]; at_.len()];
    Some(
        Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, at_)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, up)
        .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, colors)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, feet)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_1, heights),
    )
}
