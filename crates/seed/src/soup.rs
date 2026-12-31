//! Triangles with a colour at each corner, and the shapes a world is drawn
//! with. No normals are written: every reader of the format shades a mesh
//! without them flat, which is the look, and a third of the bytes.
//!
//! The arithmetic is the core's own ([`crate::maths`]), so a world's files
//! are the same bytes on every machine that makes them.

use std::collections::HashMap;

use crate::maths::{PI, TAU, abs, clamp, cos, pow, sin, smooth, sqrt, stream};
use crate::site::part;

pub type V3 = [f64; 3];

pub fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub fn scale(a: V3, k: f64) -> V3 {
    [a[0] * k, a[1] * k, a[2] * k]
}
pub fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
pub fn length(a: V3) -> f64 {
    sqrt(dot(a, a))
}
pub fn unit(a: V3) -> V3 {
    let l = length(a);
    if l > 0.0 { scale(a, 1.0 / l) } else { a }
}
pub fn mix3(a: V3, b: V3, t: f64) -> V3 {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

/// A vector turned by a quaternion (x, y, z, w).
pub fn turn(q: [f64; 4], v: V3) -> V3 {
    let u = [q[0], q[1], q[2]];
    let t = cross(u, v);
    let t = add(t, scale(v, q[3]));
    add(v, scale(cross(u, t), 2.0))
}

/// A 24-bit colour as light: each channel to the power 2.2.
pub fn light_of(color: i32) -> V3 {
    let c = |shift: i32| pow(f64::from(color >> shift & 255) / 255.0, 2.2);
    [c(16), c(8), c(0)]
}

/// The other way, 0 to 1 a channel, as the format writes a colour.
pub fn screen_of(light: V3) -> V3 {
    light.map(|v| clamp(pow(clamp(v, 0.0, 1.0), 1.0 / 2.2), 0.0, 1.0))
}

/// Triangles, corner by corner: where it is, and its colour as light, with
/// alpha.
#[derive(Clone, Debug, Default)]
pub struct Soup {
    pub at: Vec<[f32; 3]>,
    pub color: Vec<[u16; 4]>,
    /// Corners, three to a triangle.
    pub index: Vec<u32>,
    seen: HashMap<([u32; 3], [u16; 4]), u32>,
}

pub type Ink = [f64; 4];

/// A colour's channel in the file: 16 bits, so a dark shade keeps its steps.
fn channel(v: f64) -> u16 {
    (clamp(v, 0.0, 1.0) * 65535.0 + 0.5).floor() as u16
}

/// A tenth of a millimetre is finer than the core's centimetres and short
/// to write.
pub fn fine(v: f64) -> f32 {
    ((v * 10000.0 + 0.5).floor() / 10000.0) as f32
}

impl Soup {
    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    pub fn triangles(&self) -> usize {
        self.index.len() / 3
    }

    /// A corner, shared with an equal one.
    pub fn corner(&mut self, p: V3, c: Ink) -> u32 {
        let at = p.map(fine);
        let color = c.map(channel);
        let next = self.at.len() as u32;
        *self
            .seen
            .entry((at.map(f32::to_bits), color))
            .or_insert_with(|| {
                self.at.push(at);
                self.color.push(color);
                next
            })
    }

    pub fn tri(&mut self, corners: [(V3, Ink); 3]) {
        let i = corners.map(|(p, c)| self.corner(p, c));
        // A sliver with two corners in one place is nothing to draw.
        if i[0] != i[1] && i[1] != i[2] && i[2] != i[0] {
            self.index.extend(i);
        }
    }
}

// ---------------------------------------------------------------------------
// Plain shapes, each a list of triangles in its own unit frame
// ---------------------------------------------------------------------------

/// A corner of a model: where, how far it is the first colour rather than
/// the second, and how light.
#[derive(Clone, Copy, Debug)]
pub struct Corner {
    pub at: V3,
    pub tone: f64,
    pub shade: f64,
}

/// How a run of a model's triangles is coloured.
#[derive(Clone, Copy)]
struct Dye {
    tone: f64,
    /// The shade at the first height and at the second.
    shade: [f64; 2],
    over: [f64; 2],
}

const PLAIN: Dye = dye(1.0, 1.0);

const fn dye(tone: f64, shade: f64) -> Dye {
    Dye {
        tone,
        shade: [shade, shade],
        over: [0.0, 1.0],
    }
}

/// The first colour, from dark at `lo` metres to light at `hi`.
const fn rising(lo: f64, hi: f64, a: f64, b: f64) -> Dye {
    Dye {
        tone: 1.0,
        shade: [a, b],
        over: [lo, hi],
    }
}

impl Dye {
    fn corner(&self, at: V3) -> Corner {
        let t = clamp(
            (at[1] - self.over[0]) / (self.over[1] - self.over[0]),
            0.0,
            1.0,
        );
        Corner {
            at,
            tone: self.tone,
            shade: self.shade[0] + (self.shade[1] - self.shade[0]) * t,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Model(pub Vec<[Corner; 3]>);

impl Model {
    fn tri(&mut self, a: V3, b: V3, c: V3, d: Dye) {
        self.0.push([d.corner(a), d.corner(b), d.corner(c)]);
    }

    fn quad(&mut self, a: V3, b: V3, c: V3, e: V3, d: Dye) {
        self.tri(a, b, c, d);
        self.tri(a, c, e, d);
    }

    /// A tube from `p` to `q`, a cone when it ends in nothing.
    #[allow(clippy::too_many_arguments)]
    fn tube(&mut self, p: V3, q: V3, r0: f64, r1: f64, n: usize, d: Dye, cap: bool) {
        let along = unit(sub(q, p));
        let x = unit(cross(
            if abs(along[1]) > 0.9 {
                [1.0, 0.0, 0.0]
            } else {
                [0.0, 1.0, 0.0]
            },
            along,
        ));
        let y = cross(along, x);
        let at = |o: V3, r: f64, i: usize| {
            let a = (i % n) as f64 / n as f64 * TAU;
            let (c, s) = (cos(a) * r, sin(a) * r);
            add(o, add(scale(x, c), scale(y, s)))
        };
        for i in 0..n {
            let (a, b) = (at(p, r0, i), at(p, r0, i + 1));
            if r1 > 0.0 {
                let (c, e) = (at(q, r1, i + 1), at(q, r1, i));
                self.quad(a, b, c, e, d);
                if cap {
                    self.tri(e, c, q, d);
                }
            } else {
                self.tri(a, b, q, d);
            }
            if cap {
                self.tri(b, a, p, d);
            }
        }
    }

    /// A ball: an icosahedron, split `split` times. `rough` pushes its
    /// corners in and out by up to half that share.
    fn ball(&mut self, o: V3, r: V3, split: u32, d: Dye, mut rough: impl FnMut() -> f64) {
        let g = (1.0 + sqrt(5.0)) / 2.0;
        let mut corners: Vec<V3> = [
            [-1.0, g, 0.0],
            [1.0, g, 0.0],
            [-1.0, -g, 0.0],
            [1.0, -g, 0.0],
            [0.0, -1.0, g],
            [0.0, 1.0, g],
            [0.0, -1.0, -g],
            [0.0, 1.0, -g],
            [g, 0.0, -1.0],
            [g, 0.0, 1.0],
            [-g, 0.0, -1.0],
            [-g, 0.0, 1.0],
        ]
        .map(unit)
        .to_vec();
        let mut faces: Vec<[usize; 3]> = vec![
            [0, 11, 5],
            [0, 5, 1],
            [0, 1, 7],
            [0, 7, 10],
            [0, 10, 11],
            [1, 5, 9],
            [5, 11, 4],
            [11, 10, 2],
            [10, 7, 6],
            [7, 1, 8],
            [3, 9, 4],
            [3, 4, 2],
            [3, 2, 6],
            [3, 6, 8],
            [3, 8, 9],
            [4, 9, 5],
            [2, 4, 11],
            [6, 2, 10],
            [8, 6, 7],
            [9, 8, 1],
        ];
        for _ in 0..split {
            let mut middle: HashMap<(usize, usize), usize> = HashMap::new();
            let mut next = Vec::with_capacity(faces.len() * 4);
            for [a, b, c] in faces {
                let mut mid = |a: usize, b: usize| {
                    *middle.entry((a.min(b), a.max(b))).or_insert_with(|| {
                        corners.push(unit(add(corners[a], corners[b])));
                        corners.len() - 1
                    })
                };
                let (x, y, z) = (mid(a, b), mid(b, c), mid(c, a));
                next.extend([[a, x, z], [b, y, x], [c, z, y], [x, y, z]]);
            }
            faces = next;
        }
        let placed: Vec<V3> = corners
            .iter()
            .map(|p| {
                let k = 1.0 + rough();
                [
                    o[0] + p[0] * r[0] * k,
                    o[1] + p[1] * r[1] * k,
                    o[2] + p[2] * r[2] * k,
                ]
            })
            .collect();
        for [a, b, c] in faces {
            self.tri(placed[a], placed[b], placed[c], d);
        }
    }
}

/// Which plain shape, cut how finely.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Plain {
    Box,
    Tube(usize),
    Ball(u32),
    Gem,
    Roof,
}

fn plain(which: Plain) -> Model {
    let mut m = Model::default();
    match which {
        Plain::Box => {
            let p = |x: f64, y: f64, z: f64| [x - 0.5, y, z - 0.5];
            let c = |i: usize| p((i & 1) as f64, (i >> 1 & 1) as f64, (i >> 2 & 1) as f64);
            for [a, b, d, e] in [
                [4, 5, 7, 6],
                [1, 0, 2, 3],
                [5, 1, 3, 7],
                [0, 4, 6, 2],
                [6, 7, 3, 2],
                [0, 1, 5, 4],
            ] {
                m.quad(c(a), c(b), c(d), c(e), PLAIN);
            }
        }
        Plain::Tube(n) => m.tube([0.0; 3], [0.0, 1.0, 0.0], 0.5, 0.5, n, PLAIN, true),
        Plain::Ball(split) => m.ball([0.0; 3], [0.5; 3], split, PLAIN, || 0.0),
        Plain::Gem => {
            let waist = [0.0, 0.28, 0.0];
            m.tube(waist, [0.0, 1.0, 0.0], 0.5, 0.0, 6, PLAIN, false);
            m.tube(waist, [0.0; 3], 0.5, 0.16, 6, PLAIN, true);
        }
        Plain::Roof => {
            let (a, b) = ([-0.5, 0.0, 0.5], [0.5, 0.0, 0.5]);
            let (c, d) = ([0.5, 0.0, -0.5], [-0.5, 0.0, -0.5]);
            let (e, f) = ([-0.5, 1.0, 0.0], [0.5, 1.0, 0.0]);
            m.quad(a, b, f, e, PLAIN);
            m.quad(c, d, e, f, PLAIN);
            m.tri(b, c, f, PLAIN);
            m.tri(d, a, e, PLAIN);
            m.quad(d, c, b, a, PLAIN);
        }
    }
    m
}

/// Draws pieces, keeping each plain shape once it is cut.
#[derive(Default)]
pub struct Pieces {
    plain: HashMap<Plain, Model>,
}

/// Where a piece is, in metres, and how it is turned.
pub fn place_of(p: &[i32; part::LEN]) -> (V3, [f64; 4], V3) {
    let m = |i: usize| f64::from(p[i]) / 100.0;
    let q: [f64; 4] = std::array::from_fn(|i| f64::from(p[part::QX + i]) / 8192.0);
    let l = sqrt(q.iter().map(|v| v * v).sum());
    let l = if l > 0.0 { l } else { 1.0 };
    (
        [m(part::X), m(part::Y), m(part::Z)],
        q.map(|v| v / l),
        [m(part::SX), m(part::SY), m(part::SZ)],
    )
}

impl Pieces {
    /// Add a piece to `soup`, measured from `from`, in this colour.
    pub fn draw(&mut self, soup: &mut Soup, p: &[i32; part::LEN], from: V3, ink: Ink) {
        let (at, q, s) = place_of(p);
        let at = sub(at, from);
        let taper = f64::from(p[part::TAPER]) / 1000.0;
        let big = if s[0] > s[2] { s[0] } else { s[2] };
        if p[part::SHAPE] == 3 {
            return ring(soup, at, q, s, taper, big, ink);
        }
        let which = match p[part::SHAPE] {
            0 => Plain::Box,
            1 => Plain::Tube(if big < 0.7 {
                7
            } else if big < 7.0 {
                14
            } else {
                32
            }),
            2 => Plain::Ball(if big < 1.6 {
                1
            } else if big < 12.0 {
                2
            } else {
                3
            }),
            4 => Plain::Gem,
            _ => Plain::Roof,
        };
        let model = self.plain.entry(which).or_insert_with(|| plain(which));
        for t in &model.0 {
            soup.tri(t.map(|c| {
                let k = 1.0 + (taper - 1.0) * clamp(c.at[1], 0.0, 1.0);
                let v = [c.at[0] * k * s[0], c.at[1] * s[1], c.at[2] * k * s[2]];
                (add(turn(q, v), at), ink)
            }));
        }
    }
}

/// A ring lies flat; `thick` is its tube's size against its radius.
fn ring(soup: &mut Soup, at: V3, q: [f64; 4], s: V3, thick: f64, big: f64, ink: Ink) {
    let (n, m) = if big < 6.0 { (20, 6) } else { (48, 8) };
    let corner = |i: usize, j: usize| {
        let u = (i % n) as f64 / n as f64 * TAU;
        let w = (j % m) as f64 / m as f64 * TAU;
        let k = (1.0 + thick * cos(w)) * 0.5;
        let v = [
            cos(u) * k * s[0],
            sin(w) * thick * 0.5 * s[1],
            sin(u) * k * s[2],
        ];
        (add(turn(q, v), at), ink)
    };
    for i in 0..n {
        for j in 0..m {
            let (a, b, c, d) = (
                corner(i, j),
                corner(i, j + 1),
                corner(i + 1, j + 1),
                corner(i + 1, j),
            );
            soup.tri([a, b, c]);
            soup.tri([a, c, d]);
        }
    }
}

// ---------------------------------------------------------------------------
// Plants, each at its natural size in metres
// ---------------------------------------------------------------------------

/// A kind of plant's shape. Its first colour is the leaves, cap or stone,
/// its second the trunk, stem or spots.
pub fn plant(kind: &str) -> Model {
    // The same dice for every world: a pine is a pine.
    let mut dice = stream(1, "meshes");
    let mut m = Model::default();
    let (a, b) = (|shade: f64| dye(1.0, shade), |shade: f64| dye(0.0, shade));
    let o = [0.0; 3];
    match kind {
        "pine" => {
            m.tube(o, [0.0, 2.0, 0.0], 0.2, 0.15, 6, b(1.0), false);
            let mut y = 1.0;
            for i in 0..5 {
                let i = f64::from(i);
                let (r, h) = (1.75 - i * 0.32, 2.1 - i * 0.16);
                let foot = [(dice.f() - 0.5) * 0.12, y, (dice.f() - 0.5) * 0.12];
                m.tube(
                    foot,
                    [0.0, y + h, 0.0],
                    r,
                    0.0,
                    8,
                    rising(y, y + h, 0.62, 1.12),
                    false,
                );
                y += 1.12 - i * 0.06;
            }
        }
        "oak" => {
            m.tube(o, [0.12, 2.3, 0.05], 0.3, 0.2, 7, b(1.0), false);
            m.tube(
                [0.1, 1.7, 0.0],
                [1.1, 3.0, 0.3],
                0.13,
                0.08,
                5,
                b(1.0),
                false,
            );
            m.tube(
                [0.1, 1.9, 0.0],
                [-0.9, 3.1, -0.4],
                0.12,
                0.07,
                5,
                b(1.0),
                false,
            );
            for [x, y, z, r] in [
                [0.1, 3.9, 0.0, 1.55],
                [1.15, 3.35, 0.35, 1.05],
                [-1.05, 3.45, -0.4, 1.1],
                [0.2, 3.3, -1.1, 0.95],
                [-0.2, 3.2, 1.1, 0.95],
            ] {
                m.ball(
                    [x, y, z],
                    [r, r * 0.82, r],
                    1,
                    rising(2.3, 5.0, 0.6, 1.12),
                    || (dice.f() - 0.5) * 0.22,
                );
            }
        }
        "birch" => {
            m.tube(o, [0.15, 3.2, 0.1], 0.13, 0.09, 6, b(1.0), false);
            m.tube(
                [0.15, 3.2, 0.1],
                [0.05, 5.0, 0.0],
                0.09,
                0.04,
                5,
                b(1.0),
                false,
            );
            for [x, y, z, r] in [
                [0.1, 4.6, 0.0, 0.95],
                [0.5, 3.7, 0.3, 0.75],
                [-0.45, 3.9, -0.25, 0.75],
                [0.0, 5.5, 0.0, 0.62],
            ] {
                m.ball(
                    [x, y, z],
                    [r * 0.85, r, r * 0.85],
                    1,
                    rising(3.0, 6.0, 0.72, 1.12),
                    || (dice.f() - 0.5) * 0.25,
                );
            }
        }
        "palm" => {
            let mut p = o;
            for i in 1..=5 {
                let k = f64::from(i);
                let q = [k * k * 0.055, k * 1.08, k * 0.04];
                let shade = if i % 2 == 1 { 1.0 } else { 0.86 };
                m.tube(p, q, 0.22 - k * 0.02, 0.2 - k * 0.02, 6, b(shade), false);
                p = q;
            }
            for i in 0..9 {
                let t = f64::from(i) / 9.0 * TAU + 0.2;
                let (c, s) = (cos(t), sin(t));
                let k = 0.9 + dice.f() * 0.25;
                let q = [p[0] + c * 1.35 * k, p[1] + 0.55, p[2] + s * 1.35 * k];
                let e = [p[0] + c * 2.7 * k, p[1] - 0.75 * k, p[2] + s * 2.7 * k];
                let top = [q[0], q[1] + 0.12, q[2]];
                for (side, near, far) in [(1.0, 1.05, 0.95), (-1.0, 0.8, 0.7)] {
                    let l = [q[0] - s * 0.34 * side, q[1] - 0.16, q[2] + c * 0.34 * side];
                    m.tri(p, l, top, a(near));
                    m.tri(top, l, e, a(far));
                }
            }
            m.ball(
                [p[0] + 0.2, p[1] - 0.12, p[2]],
                [0.17; 3],
                0,
                b(0.8),
                || 0.0,
            );
            m.ball(
                [p[0] - 0.1, p[1] - 0.15, p[2] + 0.18],
                [0.16; 3],
                0,
                b(0.8),
                || 0.0,
            );
        }
        "willow" => {
            m.tube(o, [0.2, 2.5, 0.0], 0.34, 0.2, 7, b(1.0), false);
            m.ball(
                [0.2, 3.7, 0.0],
                [1.9, 1.1, 1.9],
                1,
                rising(2.8, 4.8, 0.7, 1.1),
                || (dice.f() - 0.5) * 0.2,
            );
            for i in 0..16 {
                let t = f64::from(i) / 16.0 * TAU;
                let r = 1.5 + 0.35 * dice.f();
                let (x, z) = (0.2 + cos(t) * r, sin(t) * r);
                let d = 1.5 + dice.f() * 1.1;
                m.tube(
                    [x, 3.6, z],
                    [x * 1.08, 3.6 - d, z * 1.08],
                    0.24,
                    0.05,
                    4,
                    rising(1.0, 3.6, 0.7, 1.0),
                    false,
                );
            }
        }
        "cactus" => {
            let body = rising(0.0, 3.0, 0.75, 1.08);
            m.tube(o, [0.0, 2.6, 0.0], 0.3, 0.28, 8, body, false);
            m.ball([0.0, 2.6, 0.0], [0.28, 0.3, 0.28], 1, a(1.08), || 0.0);
            for [s, y, h] in [[1.0, 1.1, 1.0], [-1.0, 1.5, 0.7]] {
                let x = s * 0.72;
                m.tube(
                    [0.0, y, 0.0],
                    [x, y + 0.1, 0.0],
                    0.17,
                    0.17,
                    6,
                    a(0.9),
                    false,
                );
                m.tube([x, y, 0.0], [x, y + h, 0.0], 0.18, 0.16, 7, a(1.0), false);
                m.ball([x, y + h, 0.0], [0.16; 3], 1, a(1.08), || 0.0);
            }
            m.ball([0.0, 2.92, 0.0], [0.13; 3], 0, b(1.2), || 0.0);
        }
        "deadtree" => {
            m.tube(o, [0.1, 2.2, 0.0], 0.26, 0.16, 6, a(1.0), false);
            for i in 0..4 {
                let i = f64::from(i);
                let t = i * 1.7;
                branch(
                    &mut m,
                    &mut dice,
                    [0.1, 1.5 + i * 0.22, 0.0],
                    unit([cos(t), 0.75, sin(t)]),
                    1.0,
                    0.1,
                    2,
                );
            }
        }
        "mushroom" => {
            m.tube(
                o,
                [0.05, 1.5, 0.0],
                0.2,
                0.13,
                7,
                Dye {
                    tone: 0.0,
                    shade: [0.8, 1.1],
                    over: [0.0, 1.5],
                },
                false,
            );
            let (n, y) = (10, 1.35);
            for i in 0..n {
                let t = |i: usize| (i % n) as f64 / n as f64 * TAU;
                let p = |g: f64, k: f64, y: f64| [0.05 + cos(g) * k, y, sin(g) * k];
                let (s, e) = (t(i), t(i + 1));
                m.tri(p(s, 0.0, y + 0.12), p(e, 1.0, y), p(s, 1.0, y), b(0.75));
                m.quad(
                    p(s, 1.0, y),
                    p(e, 1.0, y),
                    p(e, 0.72, y + 0.48),
                    p(s, 0.72, y + 0.48),
                    a(0.92),
                );
                m.tri(
                    p(s, 0.72, y + 0.48),
                    p(e, 0.72, y + 0.48),
                    p(0.0, 0.0, y + 0.72),
                    a(1.12),
                );
            }
            for [t, k, h, s] in [
                [0.4, 0.62, 0.55, 0.11],
                [2.2, 0.5, 0.6, 0.13],
                [3.9, 0.7, 0.48, 0.1],
                [5.2, 0.42, 0.62, 0.09],
            ] {
                m.ball(
                    [0.05 + cos(t) * k, y + h, sin(t) * k],
                    [s, s * 0.5, s],
                    0,
                    b(1.25),
                    || 0.0,
                );
            }
        }
        "bush" => {
            for [x, y, z, r] in [
                [0.0, 0.42, 0.0, 0.6],
                [0.5, 0.3, 0.2, 0.42],
                [-0.45, 0.32, -0.15, 0.45],
                [0.05, 0.3, -0.5, 0.4],
            ] {
                m.ball(
                    [x, y, z],
                    [r, r * 0.85, r],
                    1,
                    rising(0.0, 1.0, 0.6, 1.12),
                    || (dice.f() - 0.5) * 0.3,
                );
            }
            for ([x, y, z], r) in [
                ([0.2, 0.85, 0.1], 0.07),
                ([-0.4, 0.7, 0.1], 0.07),
                ([0.45, 0.6, 0.45], 0.06),
            ] {
                m.ball([x, y, z], [r; 3], 0, b(1.2), || 0.0);
            }
        }
        "fern" => {
            for i in 0..8 {
                let t = f64::from(i) / 8.0 * TAU + 0.3 * dice.f();
                let (c, s) = (cos(t), sin(t));
                let k = 0.8 + 0.4 * dice.f();
                let q = [c * 0.42 * k, 0.5 * k, s * 0.42 * k];
                let e = [c * 0.95 * k, 0.28 * k, s * 0.95 * k];
                let w = [-s * 0.13, 0.0, c * 0.13];
                m.tri([0.0, 0.02, 0.0], add(q, w), sub(q, w), a(0.8));
                m.tri(add(q, w), e, sub(q, w), a(1.1));
            }
        }
        "flower" => {
            for f in 0..3 {
                let x = (f64::from(f) - 1.0) * 0.22;
                let z = f64::from(f % 2) * 0.2;
                let h = 0.45 + 0.2 * dice.f();
                m.tube([x, 0.0, z], [x, h, z], 0.018, 0.014, 3, b(0.9), false);
                let p = |t: f64, r: f64, up: f64| [x + cos(t) * r, h + up, z + sin(t) * r];
                for i in 0..5 {
                    let t = f64::from(i) / 5.0 * TAU;
                    let tip = p(t, 0.19, 0.09);
                    m.tri([x, h, z], p(t - 0.62, 0.11, 0.05), tip, a(1.0));
                    m.tri([x, h, z], tip, p(t + 0.62, 0.11, 0.05), a(1.12));
                }
            }
        }
        "reed" => {
            for i in 0..7 {
                let k = f64::from(i);
                let (t, r) = (k * 2.4, 0.08 + 0.05 * k);
                let h = 1.1 + dice.f() * 0.7;
                let (x, z) = (cos(t) * r, sin(t) * r);
                let e = [x * 1.9, h, z * 1.9];
                m.tube(
                    [x, 0.0, z],
                    e,
                    0.022,
                    0.012,
                    3,
                    rising(0.0, 1.5, 0.7, 1.1),
                    false,
                );
                if i % 2 == 1 {
                    m.tube(
                        [e[0], h - 0.25, e[2]],
                        [e[0], h + 0.05, e[2]],
                        0.045,
                        0.04,
                        5,
                        b(1.0),
                        false,
                    );
                }
            }
        }
        "coral" => coral(&mut m, &mut dice, o, [0.0, 1.0, 0.0], 0.55, 0.15, 3),
        "crystal" => {
            for [x, z, h, w, tx, tz] in [
                [0.0, 0.0, 2.3, 0.34, 0.08, 0.05],
                [0.42, 0.15, 1.4, 0.24, 0.4, 0.1],
                [-0.38, 0.2, 1.6, 0.25, -0.35, 0.2],
                [0.1, -0.42, 1.15, 0.2, 0.1, -0.42],
            ] {
                let q = [x + tx * h * 0.7, h * 0.72, z + tz * h * 0.7];
                m.tube(
                    [x, 0.0, z],
                    q,
                    w * 0.8,
                    w,
                    6,
                    rising(0.0, h, 0.55, 1.05),
                    false,
                );
                m.tube(q, [x + tx * h, h, z + tz * h], w, 0.0, 6, a(1.25), false);
            }
        }
        "rock" => {
            m.ball(
                [0.0, 0.22, 0.0],
                [0.62, 0.42, 0.5],
                1,
                rising(-0.1, 0.7, 0.7, 1.1),
                || (dice.f() - 0.5) * 0.42,
            );
            m.ball([0.55, 0.1, 0.3], [0.28, 0.22, 0.3], 0, b(0.95), || {
                (dice.f() - 0.5) * 0.4
            });
        }
        _ => {
            m.ball(
                [0.0, 0.9, 0.0],
                [1.7, 1.45, 1.5],
                1,
                rising(-0.3, 2.4, 0.62, 1.1),
                || (dice.f() - 0.5) * 0.38,
            );
            m.ball([1.5, 0.35, 0.7], [0.75, 0.65, 0.7], 1, a(0.86), || {
                (dice.f() - 0.5) * 0.4
            });
            m.ball([-1.2, 0.3, 1.1], [0.5, 0.45, 0.55], 0, b(0.95), || {
                (dice.f() - 0.5) * 0.3
            });
        }
    }
    m
}

fn branch(m: &mut Model, dice: &mut crate::maths::Pcg, p: V3, d: V3, l: f64, w: f64, more: u32) {
    let q = add(p, scale(d, l));
    m.tube(p, q, w, w * 0.55, 4, dye(1.0, 0.95), false);
    if more > 0 {
        for _ in 0..2 {
            let way = unit([
                d[0] + (dice.f() - 0.5) * 1.5,
                d[1] * 0.7 + 0.25,
                d[2] + (dice.f() - 0.5) * 1.5,
            ]);
            branch(m, dice, q, way, l * 0.72, w * 0.55, more - 1);
        }
    }
}

fn coral(m: &mut Model, dice: &mut crate::maths::Pcg, p: V3, d: V3, l: f64, w: f64, more: u32) {
    let q = add(p, scale(d, l));
    m.tube(p, q, w, w * 0.7, 5, rising(0.0, 2.0, 0.75, 1.15), false);
    if more == 0 {
        return m.ball(q, [w * 1.15; 3], 0, dye(0.0, 1.15), || 0.0);
    }
    for _ in 0..(if more > 1 { 3 } else { 2 }) {
        let way = unit([
            d[0] + (dice.f() - 0.5) * 1.6,
            d[1] * 0.8 + 0.35,
            d[2] + (dice.f() - 0.5) * 1.6,
        ]);
        coral(m, dice, q, way, l * 0.74, w * 0.68, more - 1);
    }
}

/// The tuft grass is made of: five blades, three corners each, one metre
/// tall at most.
pub fn tuft() -> Vec<V3> {
    let mut out = Vec::with_capacity(15);
    for i in 0..5 {
        let a = f64::from(i) * 1.26 + 0.3;
        let (c, s) = (cos(a), sin(a));
        let r = 0.16 + 0.05 * f64::from(i % 3);
        let (x, z) = (c * r, s * r);
        let w = 0.045;
        let h = 0.75 + 0.25 * f64::from(i * 7 % 5) / 4.0;
        out.extend([
            [x - s * w, 0.0, z + c * w],
            [x + s * w, 0.0, z - c * w],
            [x * 1.9, h, z * 1.9],
        ]);
    }
    out
}

/// How steep a slope looks stony: 0 on the level, 1 on a cliff. `up` is a
/// unit normal's height.
pub fn stony(up: f64) -> f64 {
    1.0 - smooth(0.62, 0.80, up)
}

/// Degrees to radians.
pub fn radians(d: f64) -> f64 {
    d * PI / 180.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipe::KINDS;

    #[test]
    fn every_plant_has_a_shape_of_its_natural_size() {
        for kind in KINDS {
            let m = plant(kind);
            assert!((10..900).contains(&m.0.len()), "{kind}: {}", m.0.len());
            let high = m.0.iter().flatten().map(|c| c.at[1]).fold(0.0, f64::max);
            let low = m.0.iter().flatten().map(|c| c.at[1]).fold(9.0, f64::min);
            assert!((0.4..9.0).contains(&high), "{kind} stands {high} m");
            assert!(low > -1.0, "{kind} reaches {low} m down");
        }
    }

    #[test]
    fn a_box_is_where_the_pen_put_it_and_shares_its_corners() {
        let mut p = [0; part::LEN];
        p[part::X] = 100;
        p[part::SX..=part::SZ].copy_from_slice(&[200, 300, 400]);
        p[part::QX + 3] = 8192;
        p[part::TAPER] = 1000;
        let mut soup = Soup::default();
        Pieces::default().draw(&mut soup, &p, [0.0; 3], [0.5, 0.5, 0.5, 1.0]);
        assert_eq!((soup.at.len(), soup.triangles()), (8, 12));
        let x: Vec<f32> = soup.at.iter().map(|v| v[0]).collect();
        assert!(x.iter().all(|x| *x == 0.0 || *x == 2.0), "{x:?}");
        assert!(soup.at.iter().all(|v| v[1] == 0.0 || v[1] == 3.0));
    }

    #[test]
    fn a_colour_comes_back_from_light() {
        for c in [0x000000, 0x6f9a52, 0xffffff, 0x102030] {
            let back = screen_of(light_of(c));
            for (i, shift) in [16, 8, 0].into_iter().enumerate() {
                let v = f64::from(c >> shift & 255) / 255.0;
                assert!((back[i] - v).abs() < 1e-6, "{c:06x}");
            }
        }
    }
}
