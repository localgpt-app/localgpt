//! What a program works on: the ground, the pen that places pieces, and the
//! steps it has left.

use crate::land::{GRID, HALF, STEP, between};
use crate::lang::Oops;
use crate::maths::{
    self, Dice, abs, atan, atan2, clamp, cos, exp, lerp, log, pow, round, sin, smooth, sqrt, to_i32,
};
use crate::recipe::KINDS;
use crate::run::{Api, Numbers};

pub const MAX_PARTS: usize = 6000;
pub const MAX_LAMPS: usize = 80;
const MAX_PLANTED: usize = 600;
const MAX_PUSHES: usize = 64;
const MAX_PAINTS: usize = 24;

/// Numbers in a piece's record, in the order a fingerprint reads them.
pub mod part {
    pub const LEN: usize = 24;
    /// 0 box, 1 cylinder or cone, 2 ball, 3 ring, 4 gem, 5 roof.
    pub const SHAPE: usize = 0;
    /// Centimetres.
    pub const X: usize = 1;
    pub const Y: usize = 2;
    pub const Z: usize = 3;
    pub const SX: usize = 4;
    pub const SY: usize = 5;
    pub const SZ: usize = 6;
    /// A quaternion's x, y, z, w in 1/8192.
    pub const QX: usize = 7;
    /// The top's size, in thousandths of the foot's.
    pub const TAPER: usize = 11;
    pub const COLOR: usize = 12;
    /// 0 to 255.
    pub const GLOW: usize = 13;
    pub const SOLID: usize = 14;
    /// What it turns around, in centimetres.
    pub const PX: usize = 15;
    /// The way it turns, in 1/1024.
    pub const AX: usize = 18;
    /// Turns a minute, in hundredths.
    pub const SPIN: usize = 21;
    /// How far it floats up and down, in centimetres, and how long one
    /// float takes, in milliseconds.
    pub const BOB: usize = 22;
    pub const BOB_MS: usize = 23;
}

/// Where in a build the program is, which decides what it may do.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// `land(x, z, h)`, or the lines run once before it so it can read the
    /// names they set.
    Land,
    Build,
}

/// The pen: where, how turned, which colour.
#[derive(Clone)]
struct Pen {
    x: f64,
    y: f64,
    z: f64,
    /// A quaternion's x, y, z and w.
    a: f64,
    b: f64,
    c: f64,
    w: f64,
    s: f64,
    color: f64,
    glow: f64,
    solid: f64,
    px: f64,
    py: f64,
    pz: f64,
    ax: f64,
    ay: f64,
    az: f64,
    spin: f64,
    bob: f64,
    bob_ms: f64,
}

/// What a run of pieces belongs to: a call of one of the program's own
/// functions, or everything between an outermost `push()` and its `pop()`.
/// It says how the program was organised, so the world can be picked up
/// house by house; it is no part of what a fingerprint covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    /// The function's name; empty for a `push()`.
    pub name: String,
}

pub struct Site {
    pub heights: Vec<i32>,
    pub paint: Vec<u8>,
    /// Where no plant grows, and where something stands.
    pub keep: Vec<bool>,
    pub full: Vec<bool>,
    pub parts: Vec<[f64; part::LEN]>,
    /// Which of `groups` each piece is in.
    pub part_groups: Vec<Option<u32>>,
    /// And each lamp.
    pub lamp_groups: Vec<Option<u32>>,
    pub groups: Vec<Group>,
    pub lamps: Vec<[f64; 5]>,
    pub paints: Vec<f64>,
    /// Plants the program placed: kind, x, z, size.
    pub planted: Vec<[f64; 4]>,
    pub start: Option<[f64; 5]>,
    pub random: Dice,
    pub phase: Phase,
    /// The line being run, for a refusal.
    pub line: u32,
    /// Steps left.
    pub left: i64,
    noise: i32,
    sea: f64,
    pen: Pen,
    stack: Vec<Pen>,
    group: Option<u32>,
    /// A function's group is open, so a `push()` in it starts none.
    called: bool,
}

/// JavaScript's idea of a number that counts as yes.
fn truthy(v: f64) -> bool {
    v != 0.0 && !v.is_nan()
}

/// Metres to centimetres, within `a` and `b`.
fn cm(v: f64, a: f64, b: f64) -> f64 {
    clamp(round(v * 100.0), a, b)
}

fn channel(c: f64, shift: u32) -> f64 {
    f64::from((to_i32(c) >> shift) & 255)
}

/// Two colours mixed, channel by channel.
pub fn mix(a: f64, b: f64, t: f64) -> f64 {
    let (a, b) = (
        clamp(a.floor(), 0.0, 16777215.0),
        clamp(b.floor(), 0.0, 16777215.0),
    );
    let t = clamp(t, 0.0, 1.0);
    let mut o = 0.0;
    for shift in [16, 8, 0] {
        o = o * 256.0
            + clamp(
                round(lerp(channel(a, shift), channel(b, shift), t)),
                0.0,
                255.0,
            );
    }
    o
}

impl Site {
    pub fn new(sea: f64, noise: u32, random: Dice) -> Self {
        Self {
            heights: vec![0; GRID * GRID],
            paint: vec![0; GRID * GRID],
            keep: vec![false; GRID * GRID],
            full: vec![false; GRID * GRID],
            parts: Vec::new(),
            part_groups: Vec::new(),
            lamp_groups: Vec::new(),
            groups: Vec::new(),
            lamps: Vec::new(),
            paints: Vec::new(),
            planted: Vec::new(),
            start: None,
            random,
            phase: Phase::Land,
            line: 0,
            left: 0,
            noise: noise as i32,
            sea,
            pen: Pen {
                x: 0.0,
                y: 0.0,
                z: 0.0,
                a: 0.0,
                b: 0.0,
                c: 0.0,
                w: 1.0,
                s: 1.0,
                color: f64::from(0xcccccc),
                glow: 0.0,
                solid: 1.0,
                px: 0.0,
                py: 0.0,
                pz: 0.0,
                ax: 0.0,
                ay: 1024.0,
                az: 0.0,
                spin: 0.0,
                bob: 0.0,
                bob_ms: 4000.0,
            },
            stack: Vec::new(),
            group: None,
            called: false,
        }
    }

    pub fn spend(&mut self, steps: i64, line: u32) -> Result<(), Oops> {
        self.left -= steps;
        if self.left < 0 {
            self.left = 0;
            return Err(Oops::new("The program ran too long", line));
        }
        Ok(())
    }

    fn open_group(&mut self, name: &str) {
        self.groups.push(Group { name: name.into() });
        self.group = Some(self.groups.len() as u32 - 1);
    }

    pub fn begin_group(&mut self, name: &str) {
        if self.phase == Phase::Build {
            self.called = true;
            self.open_group(name);
        }
    }

    pub fn end_group(&mut self) {
        self.called = false;
        self.group = None;
    }

    // -- the ground -------------------------------------------------------

    pub fn height(&self, x: f64, z: f64) -> f64 {
        between(&self.heights, x, z)
    }

    pub fn slope(&self, x: f64, z: f64) -> f64 {
        let dx = self.height(x + 1.5, z) - self.height(x - 1.5, z);
        let dz = self.height(x, z + 1.5) - self.height(x, z - 1.5);
        sqrt(dx * dx + dz * dz) / 3.0
    }

    /// Every grid point within `r` metres and how far it is, paid for in
    /// steps.
    pub fn area(&mut self, x: f64, z: f64, r: f64) -> Result<Vec<(usize, f64)>, Oops> {
        let edge = GRID as f64 - 1.0;
        let r = clamp(r, 0.0, 200.0);
        let low = |v: f64| clamp(((v - r + HALF) / STEP).floor(), 0.0, edge);
        let high = |v: f64| clamp(((v + r + HALF) / STEP).floor() + 1.0, 0.0, edge);
        let (i0, i1, j0, j1) = (low(x), high(x), low(z), high(z));
        self.spend(
            i64::from(to_i32((i1 - i0 + 1.0) * (j1 - j0 + 1.0)) >> 2),
            self.line,
        )?;
        let mut out = Vec::new();
        if [i0, i1, j0, j1].iter().any(|v| v.is_nan()) {
            return Ok(out);
        }
        for j in j0 as usize..=j1 as usize {
            for i in i0 as usize..=i1 as usize {
                let dx = i as f64 * STEP - HALF - x;
                let dz = j as f64 * STEP - HALF - z;
                let d = sqrt(dx * dx + dz * dz);
                if d <= r {
                    out.push((j * GRID + i, d));
                }
            }
        }
        Ok(out)
    }

    fn set_height(&mut self, k: usize, v: f64) {
        self.heights[k] = to_i32(clamp(round(v), -6000.0, 22000.0));
    }

    /// The colour's place among the paints, from 1; past the last, the last.
    fn ink(&mut self, c: f64) -> u8 {
        let c = clamp(c.floor(), 0.0, 16777215.0);
        // A NaN equals nothing, so it takes a new place each time.
        let i = self.paints.iter().position(|p| *p == c).unwrap_or_else(|| {
            if self.paints.len() < MAX_PAINTS {
                self.paints.push(c);
            }
            self.paints.len() - 1
        });
        i as u8 + 1
    }

    // -- the pen ----------------------------------------------------------

    fn turned(&self, x: f64, y: f64, z: f64) -> [f64; 3] {
        let &Pen { a, b, c, w, .. } = &self.pen;
        let ix = w * x + b * z - c * y;
        let iy = w * y + c * x - a * z;
        let iz = w * z + a * y - b * x;
        let iw = -a * x - b * y - c * z;
        [
            ix * w - iw * a - iy * c + iz * b,
            iy * w - iw * b - iz * a + ix * c,
            iz * w - iw * c - ix * b + iy * a,
        ]
    }

    /// A point of the pen's own, scaled and turned but not yet moved.
    fn offset(&self, x: f64, y: f64, z: f64) -> [f64; 3] {
        let s = self.pen.s;
        self.turned(x * s, y * s, z * s)
    }

    fn twist(&mut self, a: f64, b: f64, c: f64, w: f64) {
        let q = &mut self.pen;
        let na = q.w * a + q.a * w + q.b * c - q.c * b;
        let nb = q.w * b - q.a * c + q.b * w + q.c * a;
        let nc = q.w * c + q.a * b - q.b * a + q.c * w;
        let nw = q.w * w - q.a * a - q.b * b - q.c * c;
        let long = sqrt(na * na + nb * nb + nc * nc + nw * nw);
        let m = 1.0 / (if long == 0.0 { 1.0 } else { long });
        (q.a, q.b, q.c, q.w) = (na * m, nb * m, nc * m, nw * m);
    }

    #[allow(clippy::too_many_arguments)]
    fn piece(
        &mut self,
        shape: f64,
        x: f64,
        y: f64,
        z: f64,
        sx: f64,
        sy: f64,
        sz: f64,
        taper: f64,
    ) -> Result<(), Oops> {
        self.building()?;
        if self.parts.len() >= MAX_PARTS {
            return Err(Oops::new(
                format!("Too many pieces (the limit is {MAX_PARTS})"),
                self.line,
            ));
        }
        let o = self.offset(x, y, z);
        let t = &self.pen;
        let size = |v: f64| cm(abs(v) * t.s, 1.0, 60000.0);
        let q = |v: f64| clamp(round(v * 8192.0), -8192.0, 8192.0);
        let still = !truthy(t.spin) && !truthy(t.bob);
        self.parts.push([
            shape,
            cm(t.x + o[0], -100000.0, 100000.0),
            cm(t.y + o[1], -20000.0, 60000.0),
            cm(t.z + o[2], -100000.0, 100000.0),
            size(sx),
            size(sy),
            size(sz),
            q(t.a),
            q(t.b),
            q(t.c),
            q(t.w),
            clamp(round(taper * 1000.0), 0.0, 3000.0),
            t.color,
            t.glow,
            if truthy(t.solid) && still { 1.0 } else { 0.0 },
            t.px,
            t.py,
            t.pz,
            t.ax,
            t.ay,
            t.az,
            t.spin,
            t.bob,
            t.bob_ms,
        ]);
        self.part_groups.push(self.group);
        Ok(())
    }

    fn building(&self) -> Result<(), Oops> {
        if self.phase == Phase::Build {
            return Ok(());
        }
        Err(Oops::new(
            "That command does not work inside land()",
            self.line,
        ))
    }

    /// Run one command. What gives nothing back gives 0.
    pub fn command(&mut self, api: Api, n: &Numbers) -> Result<f64, Oops> {
        let at = |i| n.at(i);
        // A bound for noise, whose cells are 32-bit integers.
        let wide = |v: f64| clamp(v, -1e6, 1e6);
        Ok(match api {
            Api::Sin => sin(at(0)),
            Api::Cos => cos(at(0)),
            Api::Tan => {
                let c = cos(at(0));
                sin(at(0)) / (if truthy(c) { c } else { 1e-9 })
            }
            Api::Atan2 => atan2(at(0), at(1)),
            Api::Atan => atan(at(0)),
            Api::Sqrt => sqrt(at(0)),
            Api::Abs => abs(at(0)),
            Api::Floor => at(0).floor(),
            Api::Ceil => -(-at(0)).floor(),
            Api::Round => round(at(0)),
            Api::Pow => pow(at(0), at(1)),
            Api::Exp => exp(at(0)),
            Api::Log => log(at(0)),
            Api::Min => n
                .all()
                .iter()
                .fold(n.or(0, 0.0), |x, &y| if x < y { x } else { y }),
            Api::Max => n
                .all()
                .iter()
                .fold(n.or(0, 0.0), |x, &y| if x > y { x } else { y }),
            Api::Sign => {
                if at(0) > 0.0 {
                    1.0
                } else if at(0) < 0.0 {
                    -1.0
                } else {
                    0.0
                }
            }
            Api::Trunc => {
                if at(0) < 0.0 {
                    -(-at(0)).floor()
                } else {
                    at(0).floor()
                }
            }
            Api::Hypot => {
                let (a, b, c) = (at(0), at(1), n.or(2, 0.0));
                sqrt(a * a + b * b + c * c)
            }
            Api::Clamp => clamp(at(0), n.or(1, 0.0), n.or(2, 1.0)),
            Api::Lerp => lerp(at(0), at(1), at(2)),
            Api::Smooth => smooth(at(0), at(1), at(2)),
            Api::Mod => {
                if at(1) == 0.0 {
                    0.0
                } else {
                    at(0) - at(1) * (at(0) / at(1)).floor()
                }
            }
            Api::Rnd => {
                let r = self.random.here().f();
                match (n.given(0), n.given(1)) {
                    (false, _) => r,
                    (_, false) => at(0) * r,
                    _ => at(0) + (at(1) - at(0)) * r,
                }
            }
            Api::Irnd => {
                let (mut a, mut b) = (at(0), n.or(1, 0.0));
                if b < a {
                    std::mem::swap(&mut a, &mut b);
                }
                let a = a.floor();
                a + (self.random.here().f() * (b.floor() - a + 1.0)).floor()
            }
            Api::Chance => {
                if self.random.here().f() < at(0) {
                    1.0
                } else {
                    0.0
                }
            }
            // The machine's own: it can hand back a list.
            Api::Pick => 0.0,
            Api::Noise => maths::noise(wide(at(0)), wide(n.or(1, 0.0)), self.noise),
            Api::Ridge => {
                1.0 - abs(maths::noise(
                    wide(at(0)),
                    wide(n.or(1, 0.0)),
                    self.noise ^ 99,
                ))
            }
            Api::Ground => {
                self.building()?;
                self.height(at(0), at(1))
            }
            Api::Slope => {
                self.building()?;
                self.slope(at(0), at(1))
            }
            Api::Wet => {
                self.building()?;
                if self.height(at(0), at(1)) < self.sea {
                    1.0
                } else {
                    0.0
                }
            }
            Api::Mix => mix(at(0), at(1), at(2)),
            Api::Shade => {
                if at(1) < 0.0 {
                    mix(at(0), 0.0, -at(1))
                } else {
                    mix(at(0), 16777215.0, at(1))
                }
            }
            Api::Flatten => {
                self.building()?;
                let (x, z, r) = (at(0), at(1), at(2));
                let y = (if n.given(3) { at(3) } else { self.height(x, z) }) * 100.0;
                for (k, d) in self.area(x, z, r * 1.6)? {
                    let h = f64::from(self.heights[k]);
                    self.set_height(k, lerp(y, h, smooth(r, r * 1.6, d)));
                }
                0.0
            }
            Api::Raise => {
                self.building()?;
                let (r, h) = (at(2), at(3));
                for (k, d) in self.area(at(0), at(1), r)? {
                    let t = 1.0 - smooth(0.0, r, d);
                    self.set_height(k, f64::from(self.heights[k]) + h * 100.0 * t);
                }
                0.0
            }
            Api::Paint => {
                self.building()?;
                let i = self.ink(at(3));
                for (k, _) in self.area(at(0), at(1), at(2))? {
                    self.paint[k] = i;
                }
                0.0
            }
            Api::Trail => {
                self.building()?;
                let (x, z, w) = (at(0), at(1), n.or(4, 3.0));
                let i = self.ink(n.or(5, f64::from(0xb9a27a)));
                let (dx, dz) = (at(2) - x, at(3) - z);
                let steps = clamp((sqrt(dx * dx + dz * dz) / 2.0).floor(), 1.0, 300.0);
                let mut q = 0.0;
                while q <= steps {
                    let t = q / steps;
                    for (k, _) in self.area(x + dx * t, z + dz * t, w / 2.0 + 0.7)? {
                        self.paint[k] = i;
                        self.keep[k] = true;
                    }
                    q += 1.0;
                }
                0.0
            }
            Api::Clear => {
                self.building()?;
                for (k, _) in self.area(at(0), at(1), at(2))? {
                    self.keep[k] = true;
                }
                0.0
            }
            Api::Push => {
                if self.stack.len() >= MAX_PUSHES {
                    return Err(Oops::new("push() without pop()", self.line));
                }
                if self.stack.is_empty() && !self.called && self.phase == Phase::Build {
                    self.open_group("");
                }
                self.stack.push(self.pen.clone());
                0.0
            }
            Api::Pop => {
                if let Some(pen) = self.stack.pop() {
                    self.pen = pen;
                    if self.stack.is_empty() && !self.called {
                        self.group = None;
                    }
                }
                0.0
            }
            Api::Move => {
                let o = self.offset(at(0), n.or(1, 0.0), n.or(2, 0.0));
                let t = &mut self.pen;
                t.x = clamp(t.x + o[0], -1000.0, 1000.0);
                t.y = clamp(t.y + o[1], -200.0, 600.0);
                t.z = clamp(t.z + o[2], -1000.0, 1000.0);
                0.0
            }
            Api::Turn => {
                self.twist(0.0, sin(at(0) / 2.0), 0.0, cos(at(0) / 2.0));
                0.0
            }
            Api::Tilt => {
                self.twist(sin(at(0) / 2.0), 0.0, 0.0, cos(at(0) / 2.0));
                0.0
            }
            Api::Roll => {
                self.twist(0.0, 0.0, sin(at(0) / 2.0), cos(at(0) / 2.0));
                0.0
            }
            Api::Grow => {
                self.pen.s = clamp(self.pen.s * abs(at(0)), 0.01, 100.0);
                0.0
            }
            Api::Color => {
                self.pen.color = clamp(at(0).floor(), 0.0, 16777215.0);
                0.0
            }
            Api::Glow => {
                self.pen.glow = clamp(round(at(0) * 255.0), 0.0, 255.0);
                0.0
            }
            Api::Solid => {
                self.pen.solid = if at(0) != 0.0 { 1.0 } else { 0.0 };
                0.0
            }
            Api::Spin => {
                let o = self.turned(0.0, 1.0, 0.0);
                let t = &mut self.pen;
                t.px = cm(t.x, -100000.0, 100000.0);
                t.py = cm(t.y, -20000.0, 60000.0);
                t.pz = cm(t.z, -100000.0, 100000.0);
                t.ax = round(o[0] * 1024.0);
                t.ay = round(o[1] * 1024.0);
                t.az = round(o[2] * 1024.0);
                t.spin = clamp(round(at(0) * 100.0), -12000.0, 12000.0);
                0.0
            }
            Api::Bob => {
                self.pen.bob = clamp(round(at(0) * 100.0), 0.0, 3000.0);
                self.pen.bob_ms = clamp(round(n.or(1, 4.0) * 1000.0), 300.0, 60000.0);
                0.0
            }
            Api::Box => {
                let taper = n.or(6, 1.0);
                self.piece(0.0, at(0), at(1), at(2), at(3), at(4), at(5), taper)?;
                0.0
            }
            Api::Cyl => {
                let (d, taper) = (at(3) * 2.0, n.or(5, 1.0));
                self.piece(1.0, at(0), at(1), at(2), d, at(4), d, taper)?;
                0.0
            }
            Api::Cone => {
                let d = at(3) * 2.0;
                self.piece(1.0, at(0), at(1), at(2), d, at(4), d, 0.0)?;
                0.0
            }
            Api::Ball => {
                let d = at(3) * 2.0;
                let tall = n.or(4, at(3)) * 2.0;
                self.piece(2.0, at(0), at(1), at(2), d, tall, d, 1.0)?;
                0.0
            }
            Api::Ring => {
                let (r, t) = (at(3), n.or(4, 0.3));
                let thick = clamp(abs(t / (if truthy(r) { r } else { 1.0 })), 0.005, 1.0);
                let d = r * 2.0;
                self.piece(3.0, at(0), at(1), at(2), d, d, d, thick)?;
                0.0
            }
            Api::Gem => {
                let d = at(3) * 2.0;
                self.piece(4.0, at(0), at(1), at(2), d, at(4), d, 1.0)?;
                0.0
            }
            Api::Roof => {
                self.piece(5.0, at(0), at(1), at(2), at(3), at(4), at(5), 1.0)?;
                0.0
            }
            Api::Lamp => {
                self.building()?;
                if self.lamps.len() < MAX_LAMPS {
                    let o = self.offset(at(0), at(1), at(2));
                    let t = &self.pen;
                    self.lamps.push([
                        cm(t.x + o[0], -30000.0, 30000.0),
                        cm(t.y + o[1], -20000.0, 60000.0),
                        cm(t.z + o[2], -30000.0, 30000.0),
                        cm(n.or(3, 8.0), 100.0, 6000.0),
                        clamp(n.or(4, t.color).floor(), 0.0, 16777215.0),
                    ]);
                    self.lamp_groups.push(self.group);
                }
                0.0
            }
            Api::Plant => {
                self.building()?;
                let o = self.offset(at(1), 0.0, at(2));
                self.planted.push([
                    clamp(at(0).floor(), 0.0, KINDS.len() as f64 - 1.0),
                    self.pen.x + o[0],
                    self.pen.z + o[2],
                    clamp(n.or(3, 1.0), 0.1, 12.0),
                ]);
                if self.planted.len() > MAX_PLANTED {
                    return Err(Oops::new(
                        format!("Too many planted plants (the limit is {MAX_PLANTED})"),
                        self.line,
                    ));
                }
                0.0
            }
            Api::Start => {
                self.building()?;
                self.start = Some([
                    clamp(at(0), -180.0, 180.0),
                    clamp(at(1), -180.0, 180.0),
                    n.or(2, 0.0),
                    n.or(3, 0.0),
                    clamp(n.or(4, 5.0), -20.0, 120.0),
                ]);
                0.0
            }
        })
    }
}
