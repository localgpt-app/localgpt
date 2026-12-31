//! A number and a recipe become a world: heights, pieces, plants and lamps,
//! all whole numbers, the same on every machine that builds it.

use crate::land::{FAR_GRID, FAR_HALF, FAR_STEP, GRID, HALF, Land, STEP, between};
use crate::lang::{self, Oops};
use crate::maths::{
    Dice, TAU, abs, atan2, clamp, cos, lerp, noise, round, sin, sqrt, stream, to_i32,
};
use crate::recipe::{Plants, Recipe, SEAS, at};
use crate::run::{Machine, Program, compile, fixed};
use crate::site::{Group, Phase, Site, part};

/// This core's version. A change that alters any world, or the text the
/// codes are packed against, is a new version beside this one, not an edit:
/// every code already shared was made by the old.
pub const VERSION: u32 = 1;

/// The version that is 1 with two more words in its language, both about
/// random numbers ([`lang::Stmt::Mark`], [`lang::Stmt::Apart`]), so that a
/// changed program can leave everything else where it was. A program with
/// neither word stays version 1, and so does its code.
pub const NEWEST: u32 = 2;

/// Steps for the program's own lines, for all of `land()`, and for one call
/// of it.
const BUILD_STEPS: i64 = 1_500_000;
const LAND_STEPS: i64 = 9_000_000;
const LAND_CALL_STEPS: i64 = 3000;
const PEEK_STEPS: i64 = 20_000;
/// The core's own work is not the program's to pay for.
const FREE: i64 = 1_000_000_000;
const MAX_PLANTS: usize = 6500;

/// Numbers in a plant's record.
pub mod plant {
    pub const LEN: usize = 7;
    /// Which of the world's kinds of plant.
    pub const SPEC: usize = 0;
    /// Centimetres.
    pub const X: usize = 1;
    pub const Y: usize = 2;
    pub const Z: usize = 3;
    /// How it is turned, in 1/1024 of a turn.
    pub const YAW: usize = 4;
    /// Thousandths.
    pub const SIZE: usize = 5;
    /// 0 to 255: how light it is among its kind.
    pub const TINT: usize = 6;
}

/// Something the core had to say about the program: it did not read, or it
/// stopped partway. The world is what was built before that.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub oops: Oops,
    /// `read`, `land` or `build`.
    pub stage: &'static str,
}

/// Where a person starts: x and z in centimetres, which way they look and
/// how far up in 1/4096 (of a turn; of a radian), and the ground's height in
/// centimetres.
pub type Spawn = [i32; 5];

#[derive(Clone, Debug)]
pub struct World {
    pub number: u32,
    pub recipe: Recipe,
    /// The recipe's plants, and after them the kinds the program planted
    /// that the recipe did not name.
    pub plant_specs: Vec<Plants>,
    /// Colours a program painted on the ground; `paint` holds their places
    /// from 1, with 0 for bare ground.
    pub paints: Vec<i32>,
    /// Centimetres, row by row from the north-west: [`GRID`] points a side.
    pub heights: Vec<i32>,
    /// The land beyond, [`FAR_GRID`] points a side.
    pub far: Vec<i32>,
    pub paint: Vec<u8>,
    pub parts: Vec<[i32; part::LEN]>,
    pub plants: Vec<[i32; plant::LEN]>,
    /// x, y, z and reach in centimetres, then a colour.
    pub lamps: Vec<[i32; 5]>,
    pub spawn: Spawn,
    pub notes: Vec<Note>,
    /// Steps the program took.
    pub steps: i64,
    /// Eight letters over everything above: two machines that agree on them
    /// built the same world.
    pub print: String,
    /// How the program was organised, for picking the world up again.
    /// Outside the fingerprint.
    pub groups: Vec<Group>,
    pub part_groups: Vec<Option<u32>>,
    pub lamp_groups: Vec<Option<u32>>,
}

impl World {
    /// The sea's kind, `none` for a dry world.
    pub fn sea(&self) -> &'static str {
        SEAS[self.recipe.set.0[at::SEA] as usize]
    }

    /// The sea's height in metres, when there is one.
    pub fn sea_level(&self) -> Option<f64> {
        (self.recipe.set.0[at::SEA] > 0).then(|| self.recipe.set.f(at::SEA_LEVEL))
    }

    /// The ground's height at a spot, in metres.
    pub fn height(&self, x: f64, z: f64) -> f64 {
        between(&self.heights, x, z)
    }
}

/// A grid point near a spot; `None` where the spot is no number.
fn cell(x: f64, z: f64) -> Option<usize> {
    let side = |v: f64| clamp(round((v + HALF) / STEP), 0.0, GRID as f64 - 1.0);
    let (i, j) = (side(x), side(z));
    (!i.is_nan() && !j.is_nan()).then(|| j as usize * GRID + i as usize)
}

/// Build the world of this number and recipe.
///
/// It runs on a thread with room to spare: a program may nest signs and
/// calls as deep as the language allows, which is more than a small stack
/// holds.
pub fn build(number: u32, recipe: &Recipe) -> World {
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .name("seed-world".into())
            .stack_size(128 << 20)
            .spawn_scoped(s, || build_here(number, recipe))
            .expect("a thread to build on")
            .join()
            .expect("the builder does not panic")
    })
}

fn build_here(number: u32, recipe: &Recipe) -> World {
    let set = &recipe.set;
    let wet = set.0[at::SEA] > 0;
    let level = set.f(at::SEA_LEVEL);
    let sea = if wet { level } else { -1000.0 };
    let base = Land::new(set, stream(number, "land").u32());
    let mut notes = Vec::new();
    let site = Site::new(
        sea,
        stream(number, "program noise").u32(),
        Dice::new(number, "land"),
    );

    // 1. Read the program.
    let program = match read(recipe, if wet { sea } else { -40.0 }) {
        Ok(p) => p,
        Err(oops) => {
            notes.push(Note {
                oops,
                stage: "read",
            });
            Program::default()
        }
    };
    let mut m = Machine::new(&program, site);

    // 2. Shape the ground, letting land(x, z, h) change it.
    let mut shape = program.function("land");
    if shape.is_some() {
        // It may read names the top lines set, so those run once before it;
        // anything that builds waits, and stops them here.
        m.site.left = PEEK_STEPS;
        let _ = m.main();
        m.reset();
        m.site.random = Dice::new(number, "land");
    }
    let mut left = LAND_STEPS;
    let mut height = |x: f64, z: f64| {
        let mut h = base.at(x, z);
        if let Some(f) = shape {
            let was = LAND_CALL_STEPS.min(left);
            m.site.left = was;
            match m.call(f, &[x, z, h]) {
                Ok(v) => h = v.unwrap_or(h),
                Err(oops) => {
                    notes.push(Note {
                        oops,
                        stage: "land",
                    });
                    shape = None;
                    m.reset();
                }
            }
            left -= was - m.site.left;
        }
        to_i32(clamp(round(h * 100.0), -6000.0, 22000.0))
    };
    let mut heights = Vec::with_capacity(GRID * GRID);
    for j in 0..GRID {
        for i in 0..GRID {
            heights.push(height(i as f64 * STEP - HALF, j as f64 * STEP - HALF));
        }
    }
    let mut far = Vec::with_capacity(FAR_GRID * FAR_GRID);
    for j in 0..FAR_GRID {
        for i in 0..FAR_GRID {
            far.push(height(
                i as f64 * FAR_STEP - FAR_HALF,
                j as f64 * FAR_STEP - FAR_HALF,
            ));
        }
    }
    m.site.heights = heights;

    // 3. Run the program's building part.
    m.site.phase = Phase::Build;
    m.site.random = Dice::new(number, "build");
    m.site.left = BUILD_STEPS;
    if let Err(oops) = m.main() {
        notes.push(Note {
            oops,
            stage: "build",
        });
    }
    let steps = BUILD_STEPS - m.site.left;
    let mut site = m.site;

    // 4. Keep plants out of buildings.
    for i in 0..site.parts.len() {
        let p = site.parts[i];
        if p[part::SOLID] == 0.0 {
            continue;
        }
        let (x, y, z) = (p[1] / 100.0, p[2] / 100.0, p[3] / 100.0);
        let wide = if p[part::SX] > p[part::SZ] {
            p[part::SX]
        } else {
            p[part::SZ]
        };
        let r = wide / 200.0;
        if abs(x) > HALF || abs(z) > HALF || y > site.height(x, z) + 3.0 || r > 40.0 {
            continue;
        }
        for k in free_area(&mut site, x, z, r + 0.8) {
            site.keep[k] = true;
            site.full[k] = true;
        }
    }

    let spawn = find_spawn(&mut site, set.0[at::SEA], sea);
    let (plants, plant_specs) = grow(number, recipe, &mut site, wet, sea);
    let mut world = World {
        number,
        recipe: recipe.clone(),
        plant_specs,
        paints: site.paints.iter().map(|&c| to_i32(c)).collect(),
        heights: site.heights,
        far,
        paint: site.paint,
        parts: site.parts.iter().map(|p| p.map(to_i32)).collect(),
        plants,
        lamps: site.lamps.iter().map(|l| l.map(to_i32)).collect(),
        spawn,
        notes,
        steps,
        print: String::new(),
        groups: site.groups,
        part_groups: site.part_groups,
        lamp_groups: site.lamp_groups,
    };
    world.print = fingerprint(&world);
    world
}

fn read(recipe: &Recipe, sea: f64) -> Result<Program, Oops> {
    if recipe.program.is_empty() {
        return Ok(Program::default());
    }
    compile(&lang::parse(&recipe.program, recipe.version)?, &fixed(sea))
}

fn free_area(site: &mut Site, x: f64, z: f64, r: f64) -> Vec<usize> {
    site.left = FREE;
    let found = site.area(x, z, r).unwrap_or_default();
    found.into_iter().map(|(k, _)| k).collect()
}

/// Where the player begins: the spot the program wished for, or the nearest
/// dry, open one that sees the place it faces.
fn find_spawn(site: &mut Site, sea_kind: i32, sea: f64) -> Spawn {
    let wet = sea_kind > 0;
    let (mut mx, mut mz, mut mn) = (0.0, 0.0, 0.0);
    for p in &site.parts {
        let w = p[part::SY] / 100.0;
        mx += p[part::X] / 100.0 * w;
        mz += p[part::Z] / 100.0 * w;
        mn += w;
    }
    let built = mn != 0.0 && !mn.is_nan();
    if built {
        mx = clamp(mx / mn, -170.0, 170.0);
        mz = clamp(mz / mn, -170.0, 170.0);
    }
    let wish = site
        .start
        .unwrap_or([mx, if built { mz + 34.0 } else { mz }, mx, mz, 5.0]);
    let (fx, fz) = (clamp(wish[2], -300.0, 300.0), clamp(wish[3], -300.0, 300.0));

    let spot = {
        let site = &*site;
        let height = |x, z| site.height(x, z);
        let full = |x: f64, z: f64| cell(x, z).is_some_and(|k| site.full[k]);
        let floor = if wet && sea_kind != 2 {
            sea + 0.4
        } else {
            -1000.0
        };
        let dry = |x, z| height(x, z) > floor;
        let open = |x: f64, z: f64| {
            // Said this way round so that a NaN is open, as it always was.
            if !dry(x, z) || site.slope(x, z) > 0.6 || full(x, z) {
                return false;
            }
            let h = height(x, z) + 2.4;
            height(x + 4.0, z) < h
                && height(x - 4.0, z) < h
                && height(x, z + 4.0) < h
                && height(x, z - 4.0) < h
        };
        let far = sqrt((wish[0] - fx) * (wish[0] - fx) + (wish[1] - fz) * (wish[1] - fz)) * 0.6;
        let room = if far < 16.0 { far } else { 16.0 };
        let sees = |x: f64, z: f64| {
            let away = (x - fx) * (x - fx) + (z - fz) * (z - fz);
            if away < room * room {
                return false;
            }
            let y = height(x, z) + 1.7;
            let ty = height(fx, fz) + wish[4];
            let long = sqrt(away);
            let mut i = 2.0;
            while i < 14.0 && i < long * 0.7 {
                if full(lerp(x, fx, i / long), lerp(z, fz, i / long)) {
                    return false;
                }
                i += 1.0;
            }
            for i in 1..14 {
                let t = f64::from(i) / 15.0;
                if height(lerp(x, fx, t), lerp(z, fz, t)) > lerp(y, ty, t) {
                    return false;
                }
            }
            true
        };
        // A deck, a step or a roof counts as ground too, if there is
        // headroom above it.
        let deck = |x: f64, z: f64| -> Option<f64> {
            let mut l: Vec<(f64, f64)> = Vec::new();
            for p in &site.parts {
                if p[part::SOLID] == 0.0
                    || p[part::SHAPE] > 1.0
                    || abs(p[part::QX]) > 160.0
                    || abs(p[part::QX + 2]) > 160.0
                {
                    continue;
                }
                let px = x - p[part::X] / 100.0;
                let pz = z - p[part::Z] / 100.0;
                let hx = p[part::SX] / 200.0;
                let hz = p[part::SZ] / 200.0;
                if hx < 0.7 || hz < 0.7 || abs(px) > hx + hz || abs(pz) > hx + hz {
                    continue;
                }
                let qy = p[part::QX + 1] / 8192.0;
                let qw = p[part::QX + 3] / 8192.0;
                let c = qw * qw - qy * qy;
                let s = 2.0 * qw * qy;
                let u = px * c - pz * s;
                let v = px * s + pz * c;
                let outside = if p[part::SHAPE] != 0.0 {
                    u * u + v * v > hx * hx
                } else {
                    abs(u) > hx || abs(v) > hz
                };
                if outside {
                    continue;
                }
                let y = p[part::Y];
                l.push((y / 100.0, (y + p[part::SY]) / 100.0));
            }
            let low = if dry(x, z) {
                height(x, z)
            } else if wet {
                sea
            } else {
                -1000.0
            };
            let mut best: Option<f64> = None;
            for &(_, top) in &l {
                if top > low + 0.05
                    && top < low + 2.2
                    && best.is_none_or(|b| top < b)
                    && !l.iter().any(|o| o.1 > top + 0.6 && o.0 < top + 2.0)
                {
                    best = Some(top);
                }
            }
            best
        };
        let tests: [&dyn Fn(f64, f64) -> Option<f64>; 3] = [
            &|x, z| {
                if open(x, z) && sees(x, z) {
                    Some(height(x, z))
                } else {
                    deck(x, z)
                }
            },
            &|x, z| open(x, z).then(|| height(x, z)),
            &|x, z| dry(x, z).then(|| height(x, z)),
        ];
        tests
            .iter()
            .find_map(|test| {
                (0..700).find_map(|i| {
                    let n = f64::from(i);
                    let a = n * 2.399963;
                    let r = if i < 60 {
                        1.1 * sqrt(n)
                    } else {
                        3.1 * sqrt(n - 53.0)
                    };
                    let x = clamp(wish[0] + cos(a) * r, -176.0, 176.0);
                    let z = clamp(wish[1] + sin(a) * r, -176.0, 176.0);
                    test(x, z).map(|y| [x, z, y])
                })
            })
            .unwrap_or_else(|| {
                let y = if wet { sea } else { height(wish[0], wish[1]) };
                [wish[0], wish[1], y]
            })
    };

    let [sx, sz, y] = spot;
    let (mut dx, mut dz) = (fx - sx, fz - sz);
    let mut long = sqrt(dx * dx + dz * dz);
    if long < 0.5 {
        (dx, dz, long) = (0.0, -1.0, 1.0);
    }
    let cm = |v: f64, a: f64, b: f64| clamp(round(v * 100.0), a, b);
    let faced = site.height(fx, fz);
    let faced = if faced > sea { faced } else { sea };
    let up = clamp(atan2(faced + wish[4] - y - 1.7, long) * 0.8, -0.5, 0.35);
    let spawn = [
        cm(sx, -18000.0, 18000.0),
        cm(sz, -18000.0, 18000.0),
        round(atan2(dx, dz) / TAU * 4096.0),
        round(up * 4096.0),
        cm(y, -20000.0, 60000.0),
    ];
    // Nothing grows in the first view.
    for i in 0..9 {
        let far = f64::from(i) * 2.4;
        if far < long {
            let r = if i < 2 { 5.0 } else { 3.4 };
            for k in free_area(site, sx + dx / long * far, sz + dz / long * far, r) {
                site.keep[k] = true;
            }
        }
    }
    spawn.map(to_i32)
}

/// Plants, each kind from its own stream, then the ones the program placed.
fn grow(
    number: u32,
    recipe: &Recipe,
    site: &mut Site,
    wet: bool,
    sea: f64,
) -> (Vec<[i32; plant::LEN]>, Vec<Plants>) {
    let set = &recipe.set;
    let mut plants: Vec<[i32; plant::LEN]> = Vec::new();
    let put = |site: &Site, spec: usize, x: f64, z: f64, yaw: f64, s: f64, tint: f64| {
        let cm = |v: f64| clamp(round(v * 100.0), -20000.0, 20000.0);
        [
            spec as f64,
            cm(x),
            round(site.height(x, z) * 100.0),
            cm(z),
            yaw,
            clamp(round(s * 1000.0), 50.0, 60000.0),
            tint,
        ]
        .map(to_i32)
    };
    for (idx, p) in recipe.plants.iter().enumerate() {
        if p.amount() == 0 {
            continue;
        }
        let mut r = stream(number, &format!("plants {idx}"));
        let cell_size = 5.2 + (100.0 - f64::from(p.amount())) * 0.2;
        let n = (2.0 * HALF / cell_size).floor() as i32;
        let clumps = r.u32() as i32;
        let small = (8..=11).contains(&p.kind());
        let steepest = if p.kind() >= 13 {
            1.6
        } else if small {
            0.95
        } else {
            0.8
        };
        for j in 0..n {
            for i in 0..n {
                let x = -HALF + (f64::from(i) + r.f()) * cell_size;
                let z = -HALF + (f64::from(j) + r.f()) * cell_size;
                let yaw = r.int(0.0, 1023.0);
                let s = f64::from(p.size()) / 100.0 * (0.7 + 0.65 * r.f());
                let tint = r.int(0.0, 255.0);
                let luck = r.f();
                if plants.len() >= MAX_PLANTS || abs(x) > 188.0 || abs(z) > 188.0 {
                    continue;
                }
                let clump = noise(x / 46.0, z / 46.0, clumps);
                if luck > 0.62 + clump * 0.9 || cell(x, z).is_some_and(|k| site.keep[k]) {
                    continue;
                }
                let up = site.height(x, z) - if wet { sea } else { 0.0 };
                if site.slope(x, z) > steepest {
                    continue;
                }
                let place = p.place();
                if place == "underwater" {
                    if !wet || up > -0.8 {
                        continue;
                    }
                } else if wet && up < (if place == "shore" { -0.35 } else { 0.7 }) {
                    continue;
                }
                let relief = set.f(at::RELIEF);
                if (place == "shore" && up > 3.2)
                    || (place == "low" && up > relief * 0.3 + 3.0)
                    || (place == "high" && up < relief * 0.32)
                {
                    continue;
                }
                plants.push(put(site, idx, x, z, yaw, s, tint));
            }
        }
    }
    let mut specs = recipe.plants.clone();
    // Kinds as the program gave them: one that is no number equals nothing,
    // so each of its plants brings a kind of its own.
    let mut kinds: Vec<f64> = specs.iter().map(|p| f64::from(p.kind())).collect();
    let mut r = stream(number, "planted");
    for [kind, x, z, s] in std::mem::take(&mut site.planted) {
        let i = kinds.iter().position(|k| *k == kind).unwrap_or_else(|| {
            kinds.push(kind);
            specs.push(Plants::of_kind(to_i32(kind)));
            specs.len() - 1
        });
        if abs(x) < 190.0 && abs(z) < 190.0 {
            let (yaw, tint) = (r.int(0.0, 1023.0), r.int(0.0, 255.0));
            plants.push(put(site, i, x, z, yaw, s, tint));
        }
    }
    (plants, specs)
}

// ---------------------------------------------------------------------------
// The fingerprint
// ---------------------------------------------------------------------------

/// Crockford's base 32: no I, L, O or U to misread.
const LETTERS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Two 32-bit sums over a world's whole numbers, and how many there were.
struct Sum {
    a: u32,
    b: u32,
    n: u32,
}

impl Sum {
    fn eat(&mut self, v: i32) {
        let v = v as u32;
        self.a = (self.a ^ v).wrapping_mul(0x85eb_ca6b).rotate_left(13);
        self.b = (self.b ^ v.wrapping_add(self.n))
            .wrapping_mul(0xc2b2_ae35)
            .rotate_left(15);
        self.a = self.a.wrapping_add(self.b.wrapping_mul(5));
        self.n = self.n.wrapping_add(1);
    }

    fn all(&mut self, len: usize, values: impl IntoIterator<Item = i32>) {
        self.eat(len as i32);
        for v in values {
            self.eat(v);
        }
    }
}

/// Eight letters over the world's contents, not its picture.
pub fn fingerprint(w: &World) -> String {
    let mut s = Sum {
        a: 0x9e37_79b9,
        b: 0x7f4a_7c15,
        n: 0,
    };
    s.eat(w.recipe.version as i32);
    s.eat(w.number as i32);
    for v in w.recipe.set.0 {
        s.eat(v);
    }
    s.eat(w.plant_specs.len() as i32);
    for p in &w.plant_specs {
        for v in p.0 {
            s.eat(v);
        }
    }
    s.all(w.paints.len(), w.paints.iter().copied());
    s.all(w.heights.len(), w.heights.iter().copied());
    s.all(w.far.len(), w.far.iter().copied());
    s.all(w.paint.len(), w.paint.iter().map(|&p| i32::from(p)));
    s.all(w.parts.len() * part::LEN, w.parts.iter().flatten().copied());
    s.all(
        w.plants.len() * plant::LEN,
        w.plants.iter().flatten().copied(),
    );
    s.all(w.lamps.len() * 5, w.lamps.iter().flatten().copied());
    s.all(w.spawn.len(), w.spawn);
    for i in 0..4 {
        s.eat(i);
    }
    let a = s.a ^ (s.a >> 15);
    let b = s.b ^ (s.b >> 13);
    [a, b]
        .into_iter()
        .flat_map(|v| (0..4).map(move |i| LETTERS[(v >> (5 * i)) as usize & 31] as char))
        .collect()
}
