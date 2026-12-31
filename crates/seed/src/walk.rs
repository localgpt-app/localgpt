//! Walking in a world: feet on the ground, on decks and stairs, stopped by
//! walls. It reads the finished world and changes nothing in it, so it may
//! use the standard library's arithmetic.
//!
//! A person may have moved or removed something by hand since the world was
//! made; [`Walker::new`] takes where each group stands now.

use std::collections::HashMap;
use std::f64::consts::TAU;

use crate::land::between;
use crate::recipe::at;
use crate::site::part;
use crate::soup::{V3, add, place_of, scale, sub, turn};
use crate::world::World;

/// Metres to a side of the squares pieces are looked up by.
const CELL: f64 = 8.0;
/// How far from the middle a person may go.
pub const EDGE: f64 = 187.0;
const EYES: f64 = 1.62;

/// Where a group stands now, against where it was made.
#[derive(Clone, Copy, Debug)]
pub struct Moved {
    /// The point its turn and size are about, as made.
    pub from: V3,
    /// That point now.
    pub to: V3,
    /// x, y, z, w.
    pub turn: [f64; 4],
    pub scale: f64,
}

/// Something solid: a piece, in metres.
struct Solid {
    shape: i32,
    at: V3,
    half: [f64; 2],
    tall: f64,
    /// The turn that undoes the piece's own.
    back: [f64; 4],
    taper: f64,
    low: f64,
    high: f64,
}

impl Solid {
    fn holds(&self, x: f64, y: f64, z: f64) -> bool {
        if y < self.low || y > self.high {
            return false;
        }
        let [x, y, z] = turn(self.back, sub([x, y, z], self.at));
        let [sx, sz] = self.half;
        if self.shape == 2 {
            let square = |v: f64| v * v;
            return square(x / sx) + square(y * 2.0 / self.tall) + square(z / sz) < 1.0;
        }
        let h = y / self.tall;
        if !(0.0..=1.0).contains(&h) {
            return false;
        }
        let round = |k: f64| x * x + z * z < (sx * k) * (sx * k);
        match self.shape {
            5 => x.abs() < sx && z.abs() < sz * (1.0 - h),
            4 => round(if h < 0.28 {
                0.32 + h / 0.28 * 0.68
            } else {
                (1.0 - h) / 0.72
            }),
            _ => {
                let k = 1.0 + (self.taper - 1.0) * h;
                if self.shape == 0 {
                    x.abs() < sx * k && z.abs() < sz * k
                } else {
                    round(k)
                }
            }
        }
    }
}

/// What a person asks of their feet, once a frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct Steer {
    /// Right and forward, each -1 to 1.
    pub right: f64,
    pub forward: f64,
    /// Up and down, when flying.
    pub up: f64,
    pub run: bool,
    pub jump: bool,
}

/// The person.
#[derive(Clone, Debug)]
pub struct Me {
    pub x: f64,
    /// The height of their feet.
    pub y: f64,
    pub z: f64,
    /// Radians from +z towards +x, and up.
    pub yaw: f64,
    pub pitch: f64,
    pub flying: bool,
    pub on_ground: bool,
    /// Metres walked, for the pace of their steps.
    pub stride: f64,
    fall: f64,
    /// The feet's height as the eyes follow it, without stairs' jolts.
    eased: f64,
}

impl Me {
    /// Someone whose eyes are here, off the ground: a camera that flies.
    pub fn flying(eyes: V3, yaw: f64, pitch: f64) -> Self {
        let y = eyes[1] - EYES;
        Self {
            x: eyes[0],
            y,
            z: eyes[2],
            yaw,
            pitch,
            flying: true,
            on_ground: false,
            stride: 0.0,
            fall: 0.0,
            eased: y,
        }
    }

    pub fn eyes(&self) -> V3 {
        [self.x, self.eased + EYES, self.z]
    }

    /// The way they look.
    pub fn ahead(&self) -> V3 {
        [
            self.yaw.sin() * self.pitch.cos(),
            self.pitch.sin(),
            self.yaw.cos() * self.pitch.cos(),
        ]
    }
}

pub struct Walker {
    heights: Vec<i32>,
    solids: Vec<Solid>,
    cells: HashMap<(i32, i32), Vec<u32>>,
    sea: i32,
    level: f64,
    pub me: Me,
}

/// Points around a person's middle that a wall may not reach.
const AROUND: [[f64; 2]; 9] = [
    [0.0, 0.0],
    [0.32, 0.0],
    [-0.32, 0.0],
    [0.0, 0.32],
    [0.0, -0.32],
    [0.23, 0.23],
    [-0.23, 0.23],
    [0.23, -0.23],
    [-0.23, -0.23],
];

fn cell(v: f64) -> i32 {
    (v / CELL).floor() as i32
}

impl Walker {
    /// A person at the world's start. `now` says, for a group's place in
    /// [`World::groups`], where a hand has put it: `None` as made,
    /// `Some(None)` gone.
    pub fn new(w: &World, now: impl Fn(usize) -> Option<Option<Moved>>) -> Self {
        let mut solids = Vec::new();
        let mut cells: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
        for (p, group) in w.parts.iter().zip(&w.part_groups) {
            // A ring is a gate: it is walked through.
            if p[part::SOLID] == 0 || p[part::SHAPE] == 3 {
                continue;
            }
            let (mut at, mut q, mut size) = place_of(p);
            if size.iter().map(|s| s / 2.0).fold(size[1], f64::max) < 0.12 {
                continue;
            }
            match group.and_then(|g| now(g as usize)) {
                None => {}
                Some(None) => continue,
                Some(Some(m)) => {
                    at = add(turn(m.turn, scale(sub(at, m.from), m.scale)), m.to);
                    q = times(m.turn, q);
                    size = scale(size, m.scale);
                }
            }
            let half = [size[0] / 2.0, size[2] / 2.0];
            let tall = size[1];
            let taper = f64::from(p[part::TAPER]) / 1000.0;
            let across = half[0].hypot(half[1]) * taper.max(1.0);
            let upright = q[0].abs() + q[2].abs() < 0.03;
            let reach = if upright { across } else { across.hypot(tall) };
            let (down, up) = match p[part::SHAPE] {
                2 if upright => (tall / 2.0, tall / 2.0),
                _ if upright => (0.0, tall),
                _ => (reach, reach),
            };
            let n = solids.len() as u32;
            let (a0, a1) = (cell(at[0] - reach), cell(at[0] + reach));
            let (b0, b1) = (cell(at[2] - reach), cell(at[2] + reach));
            // Something this wide is scenery, not a wall.
            if i64::from(a1 - a0) * i64::from(b1 - b0) > 900 {
                continue;
            }
            for a in a0..=a1 {
                for b in b0..=b1 {
                    cells.entry((a, b)).or_default().push(n);
                }
            }
            solids.push(Solid {
                shape: p[part::SHAPE],
                at,
                half,
                tall,
                back: [-q[0], -q[1], -q[2], q[3]],
                taper,
                low: at[1] - down,
                high: at[1] + up,
            });
        }
        let y = f64::from(w.spawn[4]) / 100.0;
        Self {
            heights: w.heights.clone(),
            solids,
            cells,
            sea: w.recipe.set.0[at::SEA],
            level: w.recipe.set.f(at::SEA_LEVEL),
            me: Me {
                x: f64::from(w.spawn[0]) / 100.0,
                y,
                z: f64::from(w.spawn[1]) / 100.0,
                yaw: f64::from(w.spawn[2]) / 4096.0 * TAU,
                pitch: f64::from(w.spawn[3]) / 4096.0,
                flying: false,
                on_ground: true,
                stride: 0.0,
                fall: 0.0,
                eased: y,
            },
        }
    }

    /// The bare ground's height.
    pub fn land(&self, x: f64, z: f64) -> f64 {
        between(&self.heights, x, z)
    }

    fn near(&self, x: f64, z: f64) -> impl Iterator<Item = &Solid> {
        self.cells
            .get(&(cell(x), cell(z)))
            .into_iter()
            .flatten()
            .map(|&i| &self.solids[i as usize])
    }

    /// The highest thing to stand on that is not above `top`. A person
    /// wades no deeper than 1.15 m, and walks on ice, lava and cloud.
    pub fn floor(&self, x: f64, z: f64, top: f64) -> f64 {
        let mut best = self.land(x, z).max(match self.sea {
            0 => f64::MIN,
            1 => self.level - 1.15,
            _ => self.level,
        });
        for s in self.near(x, z) {
            if s.low > top || s.high < best {
                continue;
            }
            let mut y = top.min(s.high);
            let inside = |y: f64| s.holds(x, y, z);
            if inside(y - 1e-3) && s.high > top {
                continue;
            }
            let end = best.max(s.low).max(y - 6.0);
            let mut above = y;
            while y > end {
                if inside(y - 1e-3) {
                    let (mut a, mut b) = (y, above);
                    for _ in 0..7 {
                        let m = (a + b) / 2.0;
                        if inside(m) { a = m } else { b = m }
                    }
                    best = best.max(a);
                    break;
                }
                above = y;
                y -= 0.2;
            }
        }
        best
    }

    /// A wall where a person's knees, middle or head would be.
    pub fn blocked(&self, x: f64, y: f64, z: f64) -> bool {
        AROUND.iter().any(|[a, b]| {
            self.near(x + a, z + b).any(|s| {
                [0.72, 1.2, 1.7]
                    .iter()
                    .any(|h| s.holds(x + a, y + h, z + b))
            })
        })
    }

    /// How much of the sky just above is hidden by something built, 0 to 1.
    pub fn cover(&self, x: f64, y: f64, z: f64) -> f64 {
        let hidden = AROUND[..5]
            .iter()
            .filter(|[a, b]| {
                let (u, v) = (x + a * 4.0, z + b * 4.0);
                self.near(u, v).any(|s| {
                    let mut h = y.max(s.low);
                    let end = (y + 10.0).min(s.high);
                    while h <= end {
                        if s.holds(u, h, v) {
                            return true;
                        }
                        h += 0.3;
                    }
                    false
                })
            })
            .count();
        hidden as f64 / 5.0
    }

    /// Walk, or fly, for `dt` seconds.
    pub fn step(&mut self, dt: f64, steer: Steer) {
        let dt = dt.min(0.05);
        let (mut mx, mut mz) = (steer.right, steer.forward);
        let l = mx.hypot(mz);
        if l > 1.0 {
            (mx, mz) = (mx / l, mz / l);
        }
        let mut me = self.me.clone();
        let wading = self.sea == 1 && me.y < self.level - 0.7;
        let pace = if me.flying {
            15.0
        } else if wading {
            3.0
        } else {
            5.0
        } * if steer.run { 1.9 } else { 1.0 }
            * dt;
        let (s, c) = me.yaw.sin_cos();
        let (dx, dz) = ((mz * s - mx * c) * pace, (mz * c + mx * s) * pace);
        let kept = |v: f64| v.clamp(-EDGE, EDGE);
        if me.flying {
            me.x = kept(me.x + dx * me.pitch.cos());
            me.z = kept(me.z + dz * me.pitch.cos());
            me.y += mz * me.pitch.sin() * pace + steer.up * 12.0 * dt;
            let floor = self.floor(me.x, me.z, me.y + 0.5);
            me.y = me.y.max(floor).min(170.0);
            me.fall = 0.0;
            me.on_ground = false;
        } else {
            let stuck = self.blocked(me.x, me.y, me.z);
            let n = (pace / 0.2).ceil().max(1.0) as u32;
            for _ in 0..n {
                let can = |x: f64, z: f64| {
                    if self.blocked(x, me.y, z) {
                        return false;
                    }
                    let (a, b) = (self.land(me.x, me.z), self.land(x, z));
                    let d = (x - me.x).hypot(z - me.z);
                    // On bare ground, no slope steeper than 57 degrees.
                    !(me.on_ground && me.y - a < 0.3 && b - a > d * 1.55 + 0.002)
                };
                let (x, z) = (
                    kept(me.x + dx / f64::from(n)),
                    kept(me.z + dz / f64::from(n)),
                );
                if stuck || can(x, z) {
                    (me.x, me.z) = (x, z);
                } else if can(x, me.z) {
                    me.x = x;
                } else if can(me.x, z) {
                    me.z = z;
                }
                let floor = self.floor(me.x, me.z, me.y + 0.62);
                if me.on_ground && floor > me.y {
                    me.y = floor;
                }
            }
            if steer.jump && me.on_ground {
                me.fall = 6.4;
                me.on_ground = false;
            }
            let floor = self.floor(me.x, me.z, me.y + 0.62);
            if me.on_ground && me.y - floor < 0.62 && me.fall <= 0.0 {
                me.y = floor;
            } else {
                me.fall -= 17.0 * dt;
                let y = me.y + me.fall * dt;
                me.on_ground = y <= floor;
                if me.on_ground {
                    me.y = floor;
                    me.fall = 0.0;
                } else {
                    me.y = y;
                }
            }
            if me.on_ground && l > 0.05 {
                me.stride += dx.hypot(dz);
            }
        }
        let quick = if me.flying { 30.0 } else { 14.0 };
        me.eased += (me.y - me.eased) * (1.0 - (-dt * quick).exp());
        if (me.y - me.eased).abs() > 1.5 {
            me.eased = me.y + (me.eased - me.y).signum() * 1.5;
        }
        self.me = me;
    }

    /// Put the person somewhere, on whatever is there to stand on.
    pub fn go(&mut self, x: f64, z: f64) {
        self.me.x = x.clamp(-EDGE, EDGE);
        self.me.z = z.clamp(-EDGE, EDGE);
        self.me.y = self.floor(self.me.x, self.me.z, 200.0);
        self.me.eased = self.me.y;
        self.me.fall = 0.0;
        self.me.on_ground = true;
    }
}

/// One turn after another.
fn times(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [
        a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
        a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
        a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
        a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipe::Recipe;
    use crate::world::build;
    use serde_json::json;

    fn world(program: &str) -> World {
        let raw = json!({"land": "flat", "relief": 0, "grass": 0, "program": program});
        let w = build(1, &Recipe::read(raw.as_object().unwrap()).accept().unwrap());
        assert_eq!(w.notes, []);
        w
    }

    /// Walk forward for this many seconds.
    fn forward(w: &mut Walker, seconds: f64) {
        for _ in 0..(seconds * 60.0) as u32 {
            w.step(
                1.0 / 60.0,
                Steer {
                    forward: 1.0,
                    ..Default::default()
                },
            );
        }
    }

    #[test]
    fn a_wall_stops_and_steps_lift() {
        let w = world(
            "let y=ground(0,0);flatten(0,0,30,y);box(0,y,0,20,4,1);\
             for(let i=0;i<8;i++)box(40,y,-i*.5,4,.3*(i+1),.5);start(0,20,0,0)",
        );
        let mut a = Walker::new(&w, |_| None);
        let y = a.me.y;
        forward(&mut a, 6.0);
        assert!((a.me.z - 0.82).abs() < 0.12, "stopped at {}", a.me.z);
        assert!((a.me.y - y).abs() < 0.05);

        a.go(40.0, 4.0);
        a.me.yaw = std::f64::consts::PI;
        let y = a.me.y;
        forward(&mut a, 1.35);
        assert!(a.me.y > y + 1.8, "climbed {}", a.me.y - y);
    }

    #[test]
    fn what_a_hand_removed_or_moved_no_longer_stops() {
        let w = world(
            "let y=ground(0,0);flatten(0,0,40,y);\
             function wall(){box(0,y,0,20,4,1)} wall();start(0,20,0,0)",
        );
        assert_eq!(w.groups.len(), 1);
        let mut gone = Walker::new(&w, |_| Some(None));
        forward(&mut gone, 6.0);
        assert!(gone.me.z < -5.0);
        let moved = Moved {
            from: [0.0; 3],
            to: [0.0, 0.0, 6.0],
            turn: [0.0, 0.0, 0.0, 1.0],
            scale: 1.0,
        };
        let mut near = Walker::new(&w, |_| Some(Some(moved)));
        forward(&mut near, 6.0);
        assert!((near.me.z - 6.82).abs() < 0.12, "stopped at {}", near.me.z);
    }

    #[test]
    fn a_jump_comes_down_again() {
        let mut a = Walker::new(&world("start(0,20,0,0)"), |_| None);
        let y = a.me.y;
        let jump = Steer {
            jump: true,
            ..Default::default()
        };
        a.step(1.0 / 60.0, jump);
        let mut high = 0.0f64;
        for _ in 0..90 {
            a.step(1.0 / 60.0, Steer::default());
            high = high.max(a.me.y - y);
        }
        assert!((1.0..1.4).contains(&high), "{high}");
        assert!(a.me.on_ground && (a.me.y - y).abs() < 1e-9);
    }
}
