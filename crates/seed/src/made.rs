//! A world as the Open World Format has it: the land, each thing the
//! program built, the plants, lamps, light and sounds as ordinary entities,
//! with their meshes and sounds as files named by their hash.
//!
//! What stands here is what a run returns before it is placed: a small
//! world of its own, its entities numbered from 1 with parents first. A
//! thing's name is its place in the plan (`house-7`), never the order it was
//! drawn in, so an edit made to `house-7` by hand finds it again when the
//! generator runs with other settings.
//!
//! The same number and recipe give the same document and the same files,
//! byte for byte.

use std::collections::{BTreeMap, HashMap, HashSet};

use localgpt_world_types as wt;
use openworldformat::sha256_hex;
use wt::{AudioDef, AudioKind, AudioSource, BehaviorDef, LightDef, LightType, WorldEntity};

use crate::ears::{Climate, Rustle, Rustler, ShoreSpot, rustlers, shore};
use crate::glb::{self, Finish, Node, short};
use crate::land::{FAR_GRID, FAR_HALF, FAR_STEP, GRID, HALF, STEP};
use crate::look::{AMBIENT, LUX, Look, grid_at, grid_normal};
use crate::maths::{PI, clamp, cos, noise, pow, sin, smooth};
use crate::recipe::{AIRS, KINDS, LANDS, at};
use crate::site::part;
use crate::soup::{
    Pieces, Soup, V3, light_of, mix3, place_of, plant, scale, screen_of, stony, sub,
};
use crate::tune;
use crate::world::{World, plant as planted};

/// A run's result: the document, and the files its entities name.
pub struct Made {
    pub world: wt::WorldManifest,
    /// Each file's name in `assets/`, and its bytes.
    pub files: BTreeMap<String, Vec<u8>>,
}

/// Names no group of pieces may take: the generator's own.
pub mod name {
    pub const LAND: &str = "land";
    pub const FAR: &str = "land/far";
    pub const SEA: &str = "sea";
    pub const SUN: &str = "sun";
    pub const PLANTS: &str = "plants";
    pub const AIR: &str = "air";
    /// Everything in `air` that is heard all around.
    pub const WIND: &str = "air/wind";
    pub const RAIN: &str = "air/rain";
    pub const LEAVES: &str = "air/leaves";
    pub const INSECTS: &str = "air/insects";
}

/// The most groups that become entities of their own. A program that makes
/// more is not organised for picking up: the rest go together.
const MAX_GROUPS: usize = 600;

/// The sounds that play from a place, at most this many.
const MAX_SHORE: usize = 12;
const MAX_FLOCKS: usize = 6;
const MAX_HUMS: usize = 12;

struct Making<'w> {
    w: &'w World,
    look: Look,
    pieces: Pieces,
    entities: Vec<WorldEntity>,
    names: HashSet<String>,
    files: BTreeMap<String, Vec<u8>>,
    hums: usize,
}

fn at3(v: V3) -> [f32; 3] {
    v.map(|v| short(v, 0.01) as f32)
}

fn rgba(c: V3) -> [f32; 4] {
    let [r, g, b] = screen_of(c).map(|v| short(v, 0.001) as f32);
    [r, g, b, 1.0]
}

fn hex_rgba(c: i32) -> [f32; 4] {
    let c = |s: i32| short(f64::from(c >> s & 255) / 255.0, 0.001) as f32;
    [c(16), c(8), c(0), 1.0]
}

/// At six digits a 32-bit float reads back the same.
fn num(v: f64) -> f32 {
    short(v, if v.abs() < 10.0 { 1e-4 } else { 0.01 }) as f32
}

fn sound(source: AudioSource, volume: f64, radius: Option<f64>) -> AudioDef {
    AudioDef {
        kind: if radius.is_some() {
            AudioKind::Sfx
        } else {
            AudioKind::Ambient
        },
        source,
        volume: num(volume),
        radius: radius.map(num),
        rolloff: wt::Rolloff::default(),
    }
}

/// Make the document.
pub fn made(w: &World) -> Made {
    let mut m = Making {
        w,
        look: Look::new(w),
        pieces: Pieces::default(),
        entities: Vec::new(),
        names: HashSet::new(),
        files: BTreeMap::new(),
        hums: 0,
    };
    m.land();
    m.sea();
    m.sun();
    m.plants();
    m.built();
    m.sounds();

    let look = &m.look;
    let eyes = [
        f64::from(w.spawn[0]) / 100.0,
        f64::from(w.spawn[4]) / 100.0 + 1.62,
        f64::from(w.spawn[1]) / 100.0,
    ];
    let yaw = f64::from(w.spawn[2]) / 4096.0 * PI * 2.0;
    let pitch = f64::from(w.spawn[3]) / 4096.0;
    let ahead = [sin(yaw) * cos(pitch), sin(pitch), cos(yaw) * cos(pitch)];
    let toward: V3 = std::array::from_fn(|i| eyes[i] + ahead[i] * 20.0);
    let mut world = wt::WorldManifest::new(w.recipe.name.clone());
    world.environment = Some(environment(look));
    world.camera = Some(wt::CameraDef {
        position: at3(eyes),
        look_at: at3(toward),
        fov_degrees: 60.0,
    });
    world.avatar = Some(wt::AvatarDef {
        spawn_position: at3([eyes[0], eyes[1] - 1.62, eyes[2]]),
        spawn_look_at: at3(toward),
        pov: wt::PointOfView::FirstPerson,
        movement_speed: 5.0,
        height: 1.62,
        model_entity: None,
    });
    world.entities = m.entities;
    Made {
        world,
        files: m.files,
    }
}

/// The light and the haze a world stands in.
pub fn environment(look: &Look) -> wt::EnvironmentDef {
    let sky = look.sky_light.into_iter().fold(1e-6, f64::max);
    wt::EnvironmentDef {
        background_color: Some(rgba(mix3(look.sky_low, look.sky_top, 0.35))),
        ambient_intensity: Some(num(sky * AMBIENT)),
        ambient_color: Some(rgba(scale(look.sky_light, 1.0 / sky))),
        // The haze thickens faster than an exponential does; they agree
        // where half of a thing is gone.
        fog_density: Some(short(look.haze * 0.8, 1e-6) as f32),
        fog_color: Some(rgba(look.sky_low)),
        extra: BTreeMap::new(),
    }
}

impl Making<'_> {
    /// Add an entity; its id is its place in the list.
    fn add(&mut self, name: String, parent: Option<u64>, at: V3) -> &mut WorldEntity {
        let id = self.entities.len() as u64 + 1;
        self.names.insert(name.clone());
        let mut e = WorldEntity::new(id, name);
        e.parent = parent.map(wt::EntityId);
        e.transform.position = at3(at);
        self.entities.push(e);
        self.entities.last_mut().expect("just added")
    }

    /// A name nothing has yet.
    fn free(&self, name: String) -> String {
        if !self.names.contains(&name) {
            return name;
        }
        (2..)
            .map(|n| format!("{name}-{n}"))
            .find(|n| !self.names.contains(n))
            .expect("there is always another number")
    }

    fn file(&mut self, bytes: Vec<u8>, kind: &str) -> (String, String) {
        let hash = sha256_hex(&bytes);
        let path = format!("{hash}.{kind}");
        self.files.entry(path.clone()).or_insert(bytes);
        (path, hash)
    }

    fn mesh(&mut self, meshes: &[Vec<(Soup, Finish)>], nodes: &[Node]) -> wt::MeshAssetRef {
        let (path, hash) = self.file(glb::write(meshes, nodes), "glb");
        let mut r = wt::MeshAssetRef::new(path);
        r.sha256 = Some(hash);
        r
    }

    fn loop_of(&mut self, wav: Vec<u8>) -> AudioSource {
        let (path, _) = self.file(wav, "wav");
        AudioSource::File {
            path,
            looping: true,
        }
    }

    // -- the ground --------------------------------------------------------

    fn land(&mut self) {
        let w = self.w;
        let near = land_mesh(w, &self.look);
        let far = far_mesh(w, &self.look);
        let near = self.mesh(&[vec![(near, Finish::default())]], &[Node::of(0)]);
        self.add(name::LAND.into(), None, [0.0; 3]).mesh_asset = Some(near);
        let far = self.mesh(&[vec![(far, Finish::default())]], &[Node::of(0)]);
        self.add(name::FAR.into(), Some(1), [0.0; 3]).mesh_asset = Some(far);
    }

    fn sea(&mut self) {
        let Some(level) = self.w.sea_level() else {
            return;
        };
        let soup = sea_mesh(self.w, &self.look);
        let finish = match self.w.sea() {
            "water" => Finish {
                roughness: 0.12,
                clear: true,
                ..Finish::default()
            },
            "ice" => Finish {
                roughness: 0.35,
                ..Finish::default()
            },
            "lava" => Finish {
                roughness: 0.8,
                glow: scale(self.look.sea_color, 1.4),
                ..Finish::default()
            },
            _ => Finish {
                clear: true,
                ..Finish::default()
            },
        };
        let mesh = self.mesh(&[vec![(soup, finish)]], &[Node::of(0)]);
        self.add(name::SEA.into(), None, [0.0, level, 0.0])
            .mesh_asset = Some(mesh);
    }

    fn sun(&mut self) {
        let (key, light) = (self.look.key, self.look.key_light);
        let most = light.into_iter().fold(1e-6, f64::max);
        self.add(name::SUN.into(), None, scale(key, 150.0)).light = Some(LightDef {
            light_type: LightType::Directional,
            color: rgba(scale(light, 1.0 / most)),
            intensity: num(most * LUX),
            direction: Some(key.map(|v| num(-v))),
            shadows: true,
            range: None,
            outer_angle: None,
            inner_angle: None,
        });
    }

    // -- plants ------------------------------------------------------------

    /// One entity to a kind: a world has thousands of plants, and a hand
    /// edits a wood, not a tree.
    fn plants(&mut self) {
        let w = self.w;
        if w.plants.is_empty() {
            return;
        }
        let root = self.entities.len() as u64 + 1;
        self.add(name::PLANTS.into(), None, [0.0; 3]);
        let day = self.look.day;
        for (n, spec) in w.plant_specs.iter().enumerate() {
            let kind = spec.kind_name();
            let (first, second) = (light_of(spec.color()), light_of(spec.color2()));
            let glow = match kind {
                "crystal" => 0.9,
                "mushroom" => 0.28,
                _ => 0.0,
            } * if day > 0.4 { 0.25 } else { 0.8 };
            // Three shades of it, so a wood is not one flat green.
            const SHADES: usize = 3;
            let model = plant(kind);
            let meshes: Vec<Vec<(Soup, Finish)>> = (0..SHADES)
                .map(|i| {
                    let light = 0.84 + 0.32 * (i as f64 + 0.5) / SHADES as f64;
                    let (mut plain, mut lit) = (Soup::default(), Soup::default());
                    for t in &model.0 {
                        let soup = if glow > 0.0 && t[0].tone > 0.5 {
                            &mut lit
                        } else {
                            &mut plain
                        };
                        soup.tri(t.map(|c| {
                            let [r, g, b] = scale(mix3(second, first, c.tone), c.shade * light);
                            (c.at, [r, g, b, 1.0])
                        }));
                    }
                    let shining = Finish {
                        glow: scale(first, glow * 2.4),
                        ..Finish::default()
                    };
                    vec![(plain, Finish::default()), (lit, shining)]
                })
                .collect();
            let nodes: Vec<Node> = w
                .plants
                .iter()
                .filter(|p| p[planted::SPEC] as usize == n)
                .map(|p| {
                    let m = |i: usize| f64::from(p[i]) / 100.0;
                    let size = f64::from(p[planted::SIZE]) / 1000.0;
                    let t = f64::from(p[planted::TINT]) / 255.0;
                    let half = f64::from(p[planted::YAW]) / 1024.0 * PI;
                    let wide = size * (0.93 + 0.14 * t);
                    Node {
                        mesh: ((t * SHADES as f64) as usize).min(SHADES - 1),
                        at: [m(planted::X), m(planted::Y) - 0.06 * size, m(planted::Z)],
                        turn: [0.0, sin(half), 0.0, cos(half)],
                        scale: [wide, size * (1.07 - 0.14 * t), wide],
                    }
                })
                .collect();
            if nodes.is_empty() {
                continue;
            }
            let mesh = self.mesh(&meshes, &nodes);
            let name = self.free(format!("{}/{kind}", name::PLANTS));
            self.add(name, Some(root), [0.0; 3]).mesh_asset = Some(mesh);
        }
    }

    // -- what the program built --------------------------------------------

    fn built(&mut self) {
        let w = self.w;
        let names = group_names(w);
        // What each thing is made of, in the order the program made them.
        let mut order: Vec<Option<usize>> = Vec::new();
        let mut parts: HashMap<Option<usize>, (Vec<usize>, Vec<usize>)> = HashMap::new();
        let placed = |g: Option<u32>| g.map(|g| g as usize).filter(|&g| names[g].is_some());
        for (i, g) in w.part_groups.iter().enumerate() {
            let g = placed(*g);
            if !parts.contains_key(&g) {
                order.push(g);
            }
            parts.entry(g).or_default().0.push(i);
        }
        for (i, g) in w.lamp_groups.iter().enumerate() {
            let g = placed(*g);
            if !parts.contains_key(&g) {
                order.push(g);
            }
            parts.entry(g).or_default().1.push(i);
        }
        for group in order {
            let (pieces, lamps) = &parts[&group];
            let name = match group {
                Some(g) => names[g].clone().expect("only named groups are placed"),
                None => "rest".into(),
            };
            self.thing(name, pieces, lamps);
        }
    }

    /// One thing: its still pieces as a mesh, and under it what turns or
    /// floats, and its lamps.
    fn thing(&mut self, name: String, pieces: &[usize], lamps: &[usize]) {
        let w = self.w;
        let foot = foot_of(w, pieces, lamps);
        let id = self.entities.len() as u64 + 1;
        let name = self.free(name);
        self.add(name.clone(), None, foot);
        // Pieces that move together: around the same place, at one pace.
        type Motion = [i32; 9];
        let motion = |i: usize| -> Option<Motion> {
            let p = &w.parts[i];
            let spins = p[part::SPIN] != 0;
            let floats = p[part::BOB] != 0;
            (spins || floats).then(|| {
                let mut m = [0; 9];
                if spins {
                    m[..3].copy_from_slice(&p[part::PX..part::PX + 3]);
                    m[3..6].copy_from_slice(&p[part::AX..part::AX + 3]);
                    m[6] = p[part::SPIN];
                }
                if floats {
                    m[7] = p[part::BOB];
                    m[8] = p[part::BOB_MS];
                }
                m
            })
        };
        let still: Vec<usize> = pieces
            .iter()
            .copied()
            .filter(|&i| motion(i).is_none())
            .collect();
        if !still.is_empty() {
            let mesh = self.draw(&still, foot);
            self.entities[id as usize - 1].mesh_asset = Some(mesh);
        }
        let mut moving: Vec<(Motion, Vec<usize>)> = Vec::new();
        for &i in pieces {
            if let Some(m) = motion(i) {
                match moving.iter_mut().find(|(k, _)| *k == m) {
                    Some((_, l)) => l.push(i),
                    None => moving.push((m, vec![i])),
                }
            }
        }
        for (n, (m, l)) in moving.iter().enumerate() {
            let centre = if m[6] != 0 {
                std::array::from_fn(|i| f64::from(m[i]) / 100.0)
            } else {
                foot_of(w, l, &[])
            };
            let mesh = self.draw(l, centre);
            let reach = l
                .iter()
                .map(|&i| {
                    let (at, _, s) = place_of(&w.parts[i]);
                    crate::soup::length(sub(at, centre)) + s[0].max(s[2]) / 2.0
                })
                .fold(0.0, f64::max);
            let kind = if m[6] != 0 { "wheel" } else { "float" };
            let part = self.free(match n {
                0 => format!("{name}/{kind}"),
                n => format!("{name}/{kind}-{}", n + 1),
            });
            let e = self.add(part, Some(id), sub(centre, foot));
            e.mesh_asset = Some(mesh);
            if m[6] != 0 {
                e.behaviors.push(BehaviorDef::Spin {
                    axis: [3, 4, 5].map(|i| num(f64::from(m[i]) / 1024.0)),
                    // Hundredths of a turn a minute, as degrees a second.
                    speed: num(f64::from(m[6]) * 0.06),
                    phase: 0.0,
                    pivot: [0.0; 3],
                });
                // Something big turning sweeps the air.
                if reach > 1.6 {
                    e.audio = Some(sound(
                        AudioSource::WindEmitter {
                            pitch: num(clamp(900.0 / pow(reach, 0.5), 180.0, 700.0)),
                        },
                        clamp(0.1 + reach / 40.0, 0.1, 0.35),
                        Some(clamp(reach * 4.0, 12.0, 60.0)),
                    ));
                }
            }
            if m[7] != 0 {
                e.behaviors.push(BehaviorDef::Bob {
                    axis: [0.0, 1.0, 0.0],
                    amplitude: num(f64::from(m[7]) / 100.0),
                    frequency: num(1000.0 / f64::from(m[8])),
                    // Two things side by side do not float in step.
                    phase: ((id * 97 + n as u64 * 53) % 360) as f32,
                });
            }
        }
        for (n, &i) in lamps.iter().enumerate() {
            let l = &w.lamps[i];
            let centre: V3 = std::array::from_fn(|k| f64::from(l[k]) / 100.0);
            let reach = f64::from(l[3]) / 100.0;
            let hum = (self.hums < MAX_HUMS).then(|| {
                self.hums += 1;
                let low = if reach > 16.0 { 0 } else { 5 };
                let n = low + (hue(l[4]) * 4.999) as usize;
                sound(
                    AudioSource::Hum {
                        frequency: num(tune::note(tune::root(w.number), n)),
                        warmth: 0.3,
                    },
                    0.05,
                    Some(clamp(reach, 4.0, 24.0)),
                )
            });
            let part = self.free(match n {
                0 => format!("{name}/lamp"),
                n => format!("{name}/lamp-{}", n + 1),
            });
            let e = self.add(part, Some(id), sub(centre, foot));
            e.light = Some(LightDef {
                light_type: LightType::Point,
                color: hex_rgba(l[4]),
                // As bright as a white wall in shade, a third of the way to
                // where it ends.
                intensity: num(short(4200.0 * reach * reach, 1.0)),
                direction: None,
                shadows: false,
                range: Some(num(reach * 1.4)),
                outer_angle: None,
                inner_angle: None,
            });
            e.audio = hum;
        }
        // A thing's name says what it is, and so what it sounds like.
        if let Some(audio) = voice_of(&name)
            && self.entities[id as usize - 1].audio.is_none()
        {
            self.entities[id as usize - 1].audio = Some(audio);
        }
    }

    /// These pieces as one mesh, measured from `from`.
    fn draw(&mut self, pieces: &[usize], from: V3) -> wt::MeshAssetRef {
        let w = self.w;
        let mut plain = Soup::default();
        let mut lit: Vec<([i32; 2], Soup)> = Vec::new();
        for &i in pieces {
            let p = &w.parts[i];
            let c = light_of(p[part::COLOR]);
            // Two pieces a hair apart look a hair apart.
            let [r, g, b] = scale(c, 0.96 + 0.08 * f64::from(i as u32 * 37 % 11) / 10.0);
            let ink = [r, g, b, 1.0];
            if p[part::GLOW] == 0 {
                self.pieces.draw(&mut plain, p, from, ink);
                continue;
            }
            // A light's colour is its material's, so near ones share one.
            let key = [p[part::COLOR] & 0xf8f8f8, p[part::GLOW] >> 5];
            let k = lit.iter().position(|(k, _)| *k == key).unwrap_or_else(|| {
                lit.push((key, Soup::default()));
                lit.len() - 1
            });
            self.pieces.draw(&mut lit[k].1, p, from, ink);
        }
        let mut runs = vec![(plain, Finish::default())];
        for ([color, glow], soup) in lit {
            let strength = (f64::from(glow) + 0.5) / 8.0 * 2.4;
            runs.push((
                soup,
                Finish {
                    glow: scale(light_of(color), strength),
                    ..Finish::default()
                },
            ));
        }
        self.mesh(&[runs], &[Node::of(0)])
    }

    // -- sounds ------------------------------------------------------------

    fn sounds(&mut self) {
        let w = self.w;
        let set = &w.recipe.set;
        let climate = Climate::of(w);
        let air = AIRS[set.0[at::AIR] as usize];
        let amount = set.f(at::AIR_AMOUNT) / 100.0;
        let green = clamp(set.f(at::GRASS) / 70.0, 0.0, 1.0);
        let plants = rustlers(w);
        let count = |k: &[Rustle]| plants.iter().filter(|p| k.contains(&p.what)).count() as f64;
        let trees = count(&[Rustle::Leaves, Rustle::Needles]);
        let id = self.entities.len() as u64 + 1;
        self.add(name::AIR.into(), None, [0.0; 3]);

        // What is heard all around. The app turns each up and down by where
        // a person stands; elsewhere it plays as it is here.
        let open = match LANDS[set.0[at::LAND] as usize] {
            "dunes" | "plains" | "flat" => 0.12,
            "canyon" | "mesa" | "crater" => 0.08,
            _ if climate.cold => 0.12,
            _ => 0.0,
        };
        let mut around: Vec<(&str, AudioDef)> = vec![(
            name::WIND,
            sound(
                AudioSource::Wind {
                    speed: num(0.25 + open * 2.0),
                    gustiness: 0.6,
                },
                0.22 + open,
                None,
            ),
        )];
        if air == "rain" {
            let hard = 0.3 + 0.7 * amount;
            around.push((
                name::RAIN,
                sound(
                    AudioSource::Rain {
                        intensity: num(hard),
                    },
                    0.35 * hard,
                    None,
                ),
            ));
        }
        if trees > 20.0 {
            around.push((
                name::LEAVES,
                sound(
                    AudioSource::Forest {
                        bird_density: 0.0,
                        wind: num(0.4 + 0.5 * clamp(trees / 1500.0, 0.0, 1.0)),
                    },
                    0.5,
                    None,
                ),
            ));
        }
        if climate.alive() && climate.dusk && green + trees > 0.1 {
            let wav = self.loop_of(tune::crickets(w.number));
            around.push((
                name::INSECTS,
                sound(wav, if climate.night { 0.22 } else { 0.1 }, None),
            ));
        }
        for (name, audio) in around {
            self.add(name.into(), Some(id), [0.0; 3]).audio = Some(audio);
        }

        // What is heard from a place.
        let level = w.sea_level().unwrap_or(0.0);
        let start = [w.spawn[0], w.spawn[1]].map(|v| f64::from(v) / 100.0);
        for (n, s) in about(start, &shore(w), MAX_SHORE, 44.0)
            .into_iter()
            .enumerate()
        {
            let big = s.size;
            let audio = match w.sea() {
                "water" if big > 0.35 => sound(
                    AudioSource::Ocean {
                        wave_size: num(clamp(big, 0.3, 1.0)),
                    },
                    0.25 + 0.4 * big,
                    Some(150.0),
                ),
                "water" => sound(AudioSource::Water { turbulence: 0.35 }, 0.3, Some(70.0)),
                "lava" => sound(
                    AudioSource::Fire {
                        intensity: 0.9,
                        crackle: 0.5,
                    },
                    0.5,
                    Some(90.0),
                ),
                "cloud" => sound(AudioSource::WindEmitter { pitch: 420.0 }, 0.3, Some(90.0)),
                _ => sound(AudioSource::WindEmitter { pitch: 180.0 }, 0.25, Some(80.0)),
            };
            let at = [s.x + s.out[0] * 14.0, level + 0.5, s.z + s.out[1] * 14.0];
            self.add(format!("air/shore-{}", n + 1), Some(id), at).audio = Some(audio);
        }
        let from =
            |m: &mut Self, what: &[Rustle], name: &str, (most, apart): (usize, f64), up: f64| {
                let all: Vec<&Rustler> = plants.iter().filter(|p| what.contains(&p.what)).collect();
                let spots: Vec<ShoreSpot> = all
                    .iter()
                    .map(|p| ShoreSpot {
                        x: p.at[0],
                        z: p.at[2],
                        size: p.at[1] + up * p.size,
                        out: [0.0; 2],
                    })
                    .collect();
                about(start, &spots, most, apart)
                    .into_iter()
                    .enumerate()
                    .map(|(n, s)| {
                        let name = m.free(format!("air/{name}-{}", n + 1));
                        m.add(name, Some(id), [s.x, s.size, s.z]);
                        m.entities.len() - 1
                    })
                    .collect::<Vec<_>>()
            };
        if climate.alive() && !climate.night && trees > 5.0 {
            for (n, e) in from(
                self,
                &[Rustle::Leaves, Rustle::Needles],
                "birds",
                (MAX_FLOCKS, 60.0),
                4.5,
            )
            .into_iter()
            .enumerate()
            {
                let wav = self.loop_of(tune::birds(w.number, n as u32 % 3));
                self.entities[e].audio = Some(sound(wav, 0.45, Some(130.0)));
            }
        }
        if climate.alive() && climate.night && trees > 5.0 && air != "rain" {
            for e in from(
                self,
                &[Rustle::Leaves, Rustle::Needles],
                "owl",
                (1, 0.0),
                5.0,
            ) {
                let wav = self.loop_of(tune::owl(w.number));
                self.entities[e].audio = Some(sound(wav, 0.4, Some(160.0)));
            }
        }
        if climate.alive() && w.sea() == "water" && (climate.dusk || air == "rain") {
            for e in from(self, &[Rustle::Reeds], "frogs", (2, 50.0), 0.3) {
                let wav = self.loop_of(tune::frogs(w.number));
                self.entities[e].audio = Some(sound(wav, 0.35, Some(80.0)));
            }
        }
        for e in from(self, &[Rustle::Crystal], "crystals", (3, 40.0), 1.0) {
            let wav = self.loop_of(tune::chimes(w.number));
            self.entities[e].audio = Some(sound(wav, 0.3, Some(50.0)));
        }
        if air == "embers" {
            self.add("air/embers".into(), Some(id), [0.0; 3]).audio = Some(sound(
                AudioSource::Fire {
                    intensity: 0.3,
                    crackle: num(0.4 + 0.5 * amount),
                },
                0.2,
                None,
            ));
        }
    }
}

/// A colour's place around the wheel, 0 to 1.
fn hue(c: i32) -> f64 {
    let [r, g, b] = [c >> 16 & 255, c >> 8 & 255, c & 255].map(|v| f64::from(v) / 255.0);
    let (hi, lo) = (r.max(g).max(b), r.min(g).min(b));
    let d = hi - lo;
    if d < 0.02 {
        return 0.1;
    }
    let h = if hi == r {
        (g - b) / d + 6.0
    } else if hi == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h % 6.0) / 6.0
}

/// What a thing sounds like by its name, as the app would guess.
fn voice_of(name: &str) -> Option<AudioDef> {
    let word = name.rsplit('/').next().unwrap_or(name).to_lowercase();
    let has = |l: &[&str]| l.iter().any(|w| word.contains(w));
    if has(&[
        "campfire", "bonfire", "torch", "brazier", "hearth", "forge", "fire",
    ]) {
        return Some(sound(
            AudioSource::Fire {
                intensity: 0.6,
                crackle: 0.7,
            },
            0.5,
            Some(16.0),
        ));
    }
    if has(&["waterfall", "fountain", "spring", "cascade"]) {
        return Some(sound(
            AudioSource::Water { turbulence: 0.6 },
            0.5,
            Some(24.0),
        ));
    }
    if has(&["generator", "engine", "machine", "reactor", "portal"]) {
        return Some(sound(
            AudioSource::Hum {
                frequency: 60.0,
                warmth: 0.5,
            },
            0.3,
            Some(16.0),
        ));
    }
    None
}

/// Each group's name: the function that made it and which call of it that
/// was, `None` for one that goes with the rest.
pub fn group_names(w: &World) -> Vec<Option<String>> {
    let mut used = vec![false; w.groups.len()];
    for g in w.part_groups.iter().chain(&w.lamp_groups).flatten() {
        used[*g as usize] = true;
    }
    let mut calls: HashMap<&str, usize> = HashMap::new();
    let mut out = Vec::with_capacity(w.groups.len());
    let mut named = 0;
    for (g, used) in w.groups.iter().zip(used) {
        // A call counts whether or not it drew anything: the seventh call
        // is the seventh house even where the sixth found no ground.
        let n = calls.entry(&g.name).or_default();
        *n += 1;
        let kind = if g.name.is_empty() { "part" } else { &g.name };
        out.push((used && named < MAX_GROUPS).then(|| {
            named += 1;
            format!("{kind}-{n}")
        }));
    }
    out
}

/// Where a thing stands: the middle of its pieces, at the height of the
/// lowest.
pub fn foot_of(w: &World, pieces: &[usize], lamps: &[usize]) -> V3 {
    let mut lo = [f64::MAX; 3];
    let mut hi = [f64::MIN; 3];
    let spots = pieces.iter().map(|&i| place_of(&w.parts[i]).0).chain(
        lamps
            .iter()
            .map(|&i| std::array::from_fn(|k| f64::from(w.lamps[i][k]) / 100.0)),
    );
    for p in spots {
        for i in 0..3 {
            lo[i] = lo[i].min(p[i]);
            hi[i] = hi[i].max(p[i]);
        }
    }
    if lo[0] > hi[0] {
        return [0.0; 3];
    }
    [
        short((lo[0] + hi[0]) / 2.0, 0.01),
        short(lo[1], 0.01),
        short((lo[2] + hi[2]) / 2.0, 0.01),
    ]
}

/// Up to `most` of these, the nearest to where one starts first, each at
/// least `apart` metres from the others: closer, two sound as one.
fn about(start: [f64; 2], spots: &[ShoreSpot], most: usize, apart: f64) -> Vec<ShoreSpot> {
    let gap = |a: [f64; 2], b: &ShoreSpot| (a[0] - b.x).powi(2) + (a[1] - b.z).powi(2);
    let mut by_way: Vec<(f64, &ShoreSpot)> = spots.iter().map(|s| (gap(start, s), s)).collect();
    by_way.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<ShoreSpot> = Vec::new();
    for (_, spot) in by_way {
        if out.len() == most {
            break;
        }
        if out.iter().all(|o| gap([o.x, o.z], spot) >= apart * apart) {
            out.push(*spot);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// The ground and the sea
// ---------------------------------------------------------------------------

/// A little lighter or darker at each point, so the ground is not one sheet.
fn grain(x: f64, z: f64) -> f64 {
    0.96 + 0.05 * noise(x * 0.9, z * 0.9, 77) + 0.04 * noise(x / 5.0, z / 5.0, 78)
}

pub fn land_mesh(w: &World, look: &Look) -> Soup {
    let mut soup = Soup::default();
    let sea = if w.sea() == "water" {
        w.sea_level()
    } else {
        None
    };
    let point = |i: usize, j: usize| -> (V3, [f64; 4]) {
        let k = j * GRID + i;
        let (x, z) = (grid_at(i), grid_at(j));
        let h = f64::from(w.heights[k]) / 100.0;
        let paint = w.paint[k];
        let mut c = look.ground(x, z, h, paint);
        if paint == 0 {
            c = mix3(c, look.cliff, stony(grid_normal(&w.heights, i, j)[1]));
        }
        c = scale(c, grain(x, z));
        if let Some(sea) = sea {
            c = scale(c, 1.0 - 0.35 * (1.0 - smooth(sea + 0.05, sea + 0.7, h)));
        }
        ([x, h, z], [c[0], c[1], c[2], 1.0])
    };
    let grid: Vec<(V3, [f64; 4])> = (0..GRID * GRID)
        .map(|k| point(k % GRID, k / GRID))
        .collect();
    let at = |i: usize, j: usize| grid[j * GRID + i];
    for j in 0..GRID - 1 {
        for i in 0..GRID - 1 {
            soup.tri([at(i, j), at(i, j + 1), at(i + 1, j)]);
            soup.tri([at(i + 1, j), at(i, j + 1), at(i + 1, j + 1)]);
        }
    }
    // A skirt hides the seam where the finer ground meets the far one.
    let edge = GRID - 1;
    let down = |(p, c): (V3, [f64; 4])| ([p[0], p[1] - 26.0, p[2]], c);
    for n in 0..edge {
        for (a, b) in [
            (at(n, 0), at(n + 1, 0)),
            (at(n, edge), at(n + 1, edge)),
            (at(0, n), at(0, n + 1)),
            (at(edge, n), at(edge, n + 1)),
        ] {
            soup.tri([a, b, down(a)]);
            soup.tri([b, down(b), down(a)]);
        }
    }
    soup
}

/// The far land, with a hole where the near land is.
pub fn far_mesh(w: &World, look: &Look) -> Soup {
    let mut soup = Soup::default();
    let at = |i: usize, j: usize| -> (V3, [f64; 4]) {
        let (x, z) = (
            i as f64 * FAR_STEP - FAR_HALF,
            j as f64 * FAR_STEP - FAR_HALF,
        );
        let h = f64::from(w.far[j * FAR_GRID + i]) / 100.0;
        let c = scale(look.ground(x, z, h, 0), grain(x, z));
        ([x, h, z], [c[0], c[1], c[2], 1.0])
    };
    for j in 0..FAR_GRID - 1 {
        for i in 0..FAR_GRID - 1 {
            if near_land(i, j) {
                continue;
            }
            soup.tri([at(i, j), at(i, j + 1), at(i + 1, j)]);
            soup.tri([at(i + 1, j), at(i, j + 1), at(i + 1, j + 1)]);
        }
    }
    soup
}

/// A far square that the near land covers.
fn near_land(i: usize, j: usize) -> bool {
    let inside = |i: usize| (i as f64 * FAR_STEP - FAR_HALF + FAR_STEP / 2.0).abs() < HALF;
    inside(i) && inside(j)
}

/// A corner of the sea's surface, at height 0, and how deep it is there.
pub type SeaCorner = (V3, f64);

/// The sea's surface as triangles: over every hollow it fills, and on past
/// the far land to where the haze takes it.
pub fn sea_cells(w: &World) -> Vec<[SeaCorner; 3]> {
    let mut out = Vec::new();
    let level = w.sea_level().unwrap_or(0.0);
    let mut cells = |heights: &[i32], n: usize, step: f64, half: f64, hole: bool| {
        for j in 0..n - 1 {
            for i in 0..n - 1 {
                if hole && near_land(i, j) {
                    continue;
                }
                let corner = |i: usize, j: usize| {
                    let depth = level - f64::from(heights[j * n + i]) / 100.0;
                    ([i as f64 * step - half, 0.0, j as f64 * step - half], depth)
                };
                let c = [
                    corner(i, j),
                    corner(i, j + 1),
                    corner(i + 1, j),
                    corner(i + 1, j + 1),
                ];
                if c.iter().all(|c| c.1 < -0.3) {
                    continue;
                }
                let [a, b, d, e] = c;
                out.push([a, b, d]);
                out.push([d, b, e]);
            }
        }
    };
    cells(&w.heights, GRID, STEP, HALF, false);
    cells(&w.far, FAR_GRID, FAR_STEP, FAR_HALF, true);
    let (o, i) = (5200.0, FAR_HALF);
    for [a, b, c, d] in [
        [-o, -o, o, -i],
        [-o, i, o, o],
        [-o, -i, -i, i],
        [i, -i, o, i],
    ] {
        let p = |x: f64, z: f64| ([x, 0.0, z], 40.0);
        out.push([p(a, b), p(a, d), p(c, b)]);
        out.push([p(c, b), p(a, d), p(c, d)]);
    }
    out
}

/// The sea's surface at height 0, each corner's alpha how much of the ground
/// it hides there.
pub fn sea_mesh(w: &World, look: &Look) -> Soup {
    let mut soup = Soup::default();
    let color = look.sea_color;
    let clear = matches!(w.sea(), "water" | "cloud");
    let ink = |(p, depth): SeaCorner| {
        // Shallows are clear, and a metre or two down it hides the ground.
        let a = if clear {
            0.92 * smooth(-0.3, 3.0, depth)
        } else {
            1.0
        };
        (p, [color[0], color[1], color[2], a])
    };
    for corners in sea_cells(w) {
        soup.tri(corners.map(ink));
    }
    soup
}

/// The kinds of plant that sway.
pub fn sways(kind: i32) -> bool {
    !matches!(
        KINDS[kind as usize],
        "crystal" | "rock" | "boulder" | "cactus" | "mushroom"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::places::from_number;
    use crate::recipe::Recipe;
    use crate::world::build;
    use serde_json::json;

    fn village() -> World {
        let raw = json!({
            "name": "Mill village", "land": "hills", "relief": 20, "sea": "water",
            "sunHeight": 20,
            "plants": [{"kind": "oak", "amount": 40}],
            "program": "function house(x,z){let y=ground(x,z);flatten(x,z,6,y);box(x,y,z,6,4,6);\
                roof(x,y+4,z,7,3,7);lamp(x,y+3,z+4,9,\"#ffd080\")}\
                function mill(x,z){let y=ground(x,z);cyl(x,y,z,3,9);push();move(x,y+8,z+3.4);\
                tilt(PI/2);spin(8);box(0,0,0,.6,.3,14);box(0,0,0,14,.3,.6);pop()}\
                for(let i=0;i<5;i++)house(-30+i*14,10);mill(0,-20);box(9,0,9,1,20,1);start(0,50,0,0)",
        });
        let w = build(5, &Recipe::read(raw.as_object().unwrap()).accept().unwrap());
        assert_eq!(w.notes, []);
        w
    }

    #[test]
    fn a_run_is_a_small_world_whose_things_have_names() {
        let w = village();
        let m = made(&w);
        let names: Vec<&str> = m.world.entities.iter().map(|e| e.name.as_str()).collect();
        for name in [
            "land",
            "land/far",
            "sea",
            "sun",
            "plants",
            "plants/oak",
            "house-1",
            "house-5",
            "house-3/lamp",
            "mill-1",
            "mill-1/wheel",
            "rest",
            "air",
            "air/wind",
            "air/shore-1",
            "air/birds-1",
        ] {
            assert!(names.contains(&name), "no {name} in {names:?}");
        }
        assert_eq!(names.iter().collect::<HashSet<_>>().len(), names.len());
        // Numbered in order, parents first.
        for (i, e) in m.world.entities.iter().enumerate() {
            assert_eq!(e.id.0, i as u64 + 1);
            assert!(e.parent.is_none_or(|p| p.0 < e.id.0), "{}", e.name);
        }
        let house = &m.world.entities[names.iter().position(|n| *n == "house-3").unwrap()];
        assert_eq!(house.transform.position[0], -2.0);
        let wheel = &m.world.entities[names.iter().position(|n| *n == "mill-1/wheel").unwrap()];
        assert!(matches!(
            wheel.behaviors[..],
            [BehaviorDef::Spin { speed: 48.0, .. }]
        ));
        assert!(wheel.audio.is_some());
        // It folds, and it is within the format's limits.
        openworldformat_checks(&m);
    }

    fn openworldformat_checks(m: &Made) {
        let issues = wt::validate_manifest(&m.world, &wt::WorldLimits::default());
        assert!(
            issues.iter().all(|i| i.severity != wt::Severity::Error),
            "{issues:?}"
        );
        for e in &m.world.entities {
            if let Some(mesh) = &e.mesh_asset {
                let bytes = &m.files[&mesh.path];
                assert_eq!(Some(sha256_hex(bytes)), mesh.sha256);
                assert_eq!(&bytes[..4], b"glTF");
                assert_eq!(
                    bytes.len() as u32,
                    u32::from_le_bytes(bytes[8..12].try_into().unwrap())
                );
            }
            if let Some(AudioDef {
                source: AudioSource::File { path, .. },
                ..
            }) = &e.audio
            {
                assert_eq!(&m.files[path][..4], b"RIFF");
            }
        }
    }

    #[test]
    fn the_same_world_is_the_same_bytes() {
        let (a, b) = (made(&village()), made(&village()));
        assert_eq!(a.files, b.files);
        assert_eq!(a.world, b.world);
    }

    /// Every sort of place and every building in the core's own list, small
    /// enough to share and to commit.
    #[test]
    fn worlds_from_numbers_are_within_the_formats_limits() {
        for number in 0..12 {
            let w = build(number, &from_number(number));
            let m = made(&w);
            openworldformat_checks(&m);
            let bytes: usize = m.files.values().map(Vec::len).sum();
            assert!(bytes < 14 << 20, "world {number} is {} MB", bytes >> 20);
            assert!(m.world.entities.len() < 900);
        }
    }

    #[test]
    fn sounds_keep_apart() {
        let s = |x: f64| ShoreSpot {
            x,
            z: 0.0,
            size: x / 1000.0,
            out: [0.0; 2],
        };
        let spots: Vec<ShoreSpot> = (0..100).map(|i| s(f64::from(i))).collect();
        let x = |most, apart| -> Vec<f64> {
            let taken = about([40.0, 3.0], &spots, most, apart);
            taken.iter().map(|s| s.x).collect()
        };
        // The nearest to the start first, then outward from there.
        assert_eq!(x(9, 30.0), [40.0, 10.0, 70.0]);
        assert_eq!(x(2, 30.0), [40.0, 10.0]);
        assert!(about([0.0; 2], &[], 3, 1.0).is_empty());
    }
}
