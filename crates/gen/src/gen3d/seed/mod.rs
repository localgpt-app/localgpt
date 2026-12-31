//! A seed world on the live canvas: what its document cannot say, and a
//! person inside it.
//!
//! The document is an ordinary world, which any reader of the format draws:
//! the land, everything built, the plants, the lamps, the sun and the
//! sounds. Here the history also says what made it (`localgpt-seed`'s run,
//! [`localgpt_world_agent::generate`]), so the place is built again beside
//! it and shown as it was meant: the sky and its weather, moving water,
//! grass, the glow around lamps, feet on the ground, and sound that changes
//! with where one stands. None of this is written to the world, and nothing
//! of it is an entity of the scene: what a hand changes is the document's,
//! and the dressing follows it.
//!
//! - [`material`]: the two shaders' materials.
//! - [`grass`]: tufts near the eye.
//! - [`walk`]: walking, and Tab to fly.
//! - [`sound`]: how much of each sound is heard here, and footsteps.

use std::sync::Mutex;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::NoFrustumCulling;
use bevy::ecs::system::SystemParam;
use bevy::light::NotShadowCaster;
use bevy::mesh::PrimitiveTopology;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use localgpt_seed::ears::Ears;
use localgpt_seed::lang::knobs;
use localgpt_seed::look::Look;
use localgpt_seed::made::{self, name};
use localgpt_seed::recipe::at;
use localgpt_seed::soup::{V3, add, light_of, place_of, scale, turn};
use localgpt_seed::walk::{Moved, Walker};
use localgpt_seed::world::World as SeedWorld;
use localgpt_seed::{Recipe, build};
use localgpt_world_agent::generate::{Run, seed_code, seed_recipe};
use localgpt_world_agent::live::message_of;
use localgpt_world_types as wt;
use serde::Serialize;
use serde_json::{Value, json};

use super::audio::AudioEngine;
use super::live::Live;
use super::plugin::FlyCam;
use super::registry::NameRegistry;

mod grass;
mod material;
mod sound;
mod walk;

use material::{Dress, DressUniform, Part, Wind, WindUniform, Windy};

pub use walk::Walking;
pub(crate) use walk::flying;

/// How far a camera sees in a seed world, in metres: past its far land, to
/// where the haze takes the sea.
const FAR: f32 = 6500.0;

pub struct SeedPlugin;

impl Plugin for SeedPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(material::MaterialsPlugin)
            .init_resource::<Seed>()
            .init_resource::<Walking>()
            .init_resource::<sound::Feet>()
            .add_systems(
                Update,
                (
                    follow_history.after(super::live::live_world),
                    dress,
                    see_far,
                    grow_grass,
                    light_water,
                )
                    .chain(),
            )
            .add_systems(Update, (walk::toggle, walk::walk).chain().before(dress))
            .add_systems(Update, sound::listen.after(walk::walk));
    }
}

/// The seed world that stands where the canvas is, and what dresses it.
#[derive(Resource, Default)]
pub struct Seed {
    /// Where the history was read: the entry on screen, and how many there
    /// are.
    read_at: Option<(Option<String>, usize)>,
    building: Option<(Run, Mutex<Receiver<Place>>)>,
    pub(crate) place: Option<Place>,
    view: SeedView,
}

impl Seed {
    /// For a panel: what stands here, and every seed world the history has.
    pub fn view(&self) -> &SeedView {
        &self.view
    }

    /// Read again: what a panel shows of what stands.
    fn show(&mut self, live: &Live) {
        self.view.here = self.place.as_ref().map(|place| Standing {
            name: place.world.recipe.name.clone(),
            number: place.world.number,
            code: place.code.clone(),
            settings: knobs(&place.world.recipe.program),
            kept: place
                .run
                .kept
                .iter()
                .filter_map(|id| live.name_of(*id))
                .collect(),
            notes: place
                .world
                .notes
                .iter()
                .map(|n| n.oops.to_string())
                .collect(),
        });
    }
}

/// See [`Seed::view`].
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct SeedView {
    pub here: Option<Standing>,
    /// Another is being built, to be shown in a moment.
    pub building: bool,
    /// Oldest first.
    pub made: Vec<MadeRow>,
}

/// The seed world that stands where the canvas is.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Standing {
    pub name: String,
    pub number: u32,
    /// The code that rebuilds it anywhere.
    pub code: String,
    /// The numbers its program names at the top, to turn.
    pub settings: Vec<(String, f64)>,
    /// What a hand had changed and the program no longer makes: it stands
    /// on, by its name.
    pub kept: Vec<String>,
    pub notes: Vec<String>,
}

/// A seed world the history holds.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MadeRow {
    pub entry: String,
    pub name: String,
    pub number: u32,
    pub author: String,
    /// The idea it was made from, or what was changed.
    pub message: Option<String>,
    pub at_ms: u64,
    /// The one on the canvas.
    pub here: bool,
}

/// What the live canvas reports of the person in a seed world.
#[derive(SystemParam)]
pub(crate) struct Here<'w> {
    seed: Option<Res<'w, Seed>>,
    walking: Option<Res<'w, Walking>>,
    feet: Option<Res<'w, sound::Feet>>,
    audio: Option<Res<'w, AudioEngine>>,
}

impl Here<'_> {
    pub fn report(&self) -> Value {
        let Some(place) = self.seed.as_ref().and_then(|s| s.place.as_ref()) else {
            return Value::Null;
        };
        let me = &place.walker.me;
        let walking = self.walking.as_ref().is_some_and(|w| w.on());
        let heard: serde_json::Map<String, Value> = self
            .audio
            .iter()
            .flat_map(|audio| audio.held_levels())
            .map(|(name, level)| {
                (
                    name.to_string(),
                    json!((f64::from(level) * 1000.0).round() / 1000.0),
                )
            })
            .collect();
        json!({
            "name": place.world.recipe.name,
            "number": place.world.number,
            "walking": walking,
            "on_ground": walking && me.on_ground,
            "steps": self.feet.as_ref().map_or(0, |f| f.count()),
            "heard": heard,
        })
    }
}

/// A seed world built again, beside the document it made.
pub(crate) struct Place {
    run: Run,
    code: String,
    world: SeedWorld,
    look: Look,
    ears: Ears,
    walker: Walker,
    /// Each group's name in the document, less the run's prefix.
    groups: Vec<Option<String>>,
    /// Where each group stood when it was made.
    feet: Vec<V3>,
    /// The sky and the air, which follow nothing in the scene.
    loose: Vec<Entity>,
    /// What still waits for its entity in the scene.
    waiting: Vec<Waiting>,
    sea: Option<Handle<Dress>>,
    grass: grass::Grass,
    grass_material: Option<Handle<Windy>>,
    /// The plants' entities, a kind each, and how far each leans in the
    /// wind: their leaves move once their meshes are in.
    plants: Vec<(Entity, f32)>,
    /// The standard materials already given wind, by what they were.
    windy: HashMap<(AssetId<StandardMaterial>, u32), Handle<Windy>>,
    /// Whether the hand-made changes were read since the last commit.
    fitted: bool,
}

/// Dressing that hangs on an entity of the scene.
struct Waiting {
    on: String,
    mesh: Handle<Mesh>,
    material: Handle<Dress>,
    /// The entity's own drawing is hidden: this stands for it.
    instead: bool,
}

/// Marks what dresses a seed world: no entity of the world's, and nothing
/// the pointer finds.
#[derive(Component)]
#[require(Pickable::IGNORE)]
pub(crate) struct Dressing;

/// Marks an entity whose own drawing the dressing replaces.
#[derive(Component)]
struct Redrawn;

fn place(run: Run, number: u32, recipe: &Recipe) -> Place {
    let world = build(number, recipe);
    let groups = made::group_names(&world);
    let feet = (0..world.groups.len())
        .map(|g| {
            let of = |l: &[Option<u32>]| -> Vec<usize> {
                (0..l.len()).filter(|&i| l[i] == Some(g as u32)).collect()
            };
            made::foot_of(&world, &of(&world.part_groups), &of(&world.lamp_groups))
        })
        .collect();
    Place {
        code: seed_code(&run).unwrap_or_default(),
        look: Look::new(&world),
        ears: Ears::new(&world),
        walker: Walker::new(&world, |_| None),
        run,
        world,
        groups,
        feet,
        loose: Vec::new(),
        waiting: Vec::new(),
        sea: None,
        grass: grass::Grass::default(),
        grass_material: None,
        plants: Vec::new(),
        windy: HashMap::default(),
        fitted: false,
    }
}

/// How far a kind of plant leans, in metres for each metre up, by its
/// entity's name (`old-mill/plants/reed`).
fn lean_of(name: &str) -> f32 {
    let last = name.rsplit('/').next().unwrap_or(name);
    let kind = last.split('-').next().unwrap_or(last);
    match kind {
        "flower" | "reed" | "fern" => 0.05,
        "crystal" | "rock" | "boulder" | "cactus" | "mushroom" => 0.0,
        _ => 0.008,
    }
}

/// Read what stands where the canvas is, and build it when it is another
/// place than the one shown.
pub(super) fn follow_history(
    mut seed: ResMut<Seed>,
    live: Option<Res<Live>>,
    mut commands: Commands,
) {
    let Some(live) = live else { return };
    let seed = &mut *seed;
    let at = live.entry_on_screen();
    if seed.read_at.as_ref() != Some(&at) {
        let run = live.seed_run();
        seed.view.made = live
            .seed_runs()
            .into_iter()
            .filter_map(|(entry, made)| {
                let (number, recipe) = seed_recipe(&made)?;
                Some(MadeRow {
                    entry: entry.id.clone()?,
                    name: recipe.name,
                    number,
                    author: entry.author.name.clone(),
                    message: message_of(entry),
                    at_ms: entry.timestamp_ms,
                    here: run.as_ref() == Some(&made),
                })
            })
            .collect();
        seed.read_at = Some(at);
        seed.show(&live);
        let shown = seed.place.as_ref().map(|p| &p.run);
        let same =
            |a: &Run, b: &Run| (&a.inputs, &a.prefix, a.root) == (&b.inputs, &b.prefix, b.root);
        match run {
            None => {
                seed.building = None;
                undress(seed.place.take(), &mut commands);
            }
            Some(run) if shown.is_some_and(|s| same(s, &run)) => {
                if let Some(place) = &mut seed.place {
                    place.run = run;
                    place.fitted = false;
                }
            }
            Some(run) => {
                if let Some((number, recipe)) = seed_recipe(&run) {
                    let (tx, rx) = channel();
                    let of = run.clone();
                    // A breath's work, off the canvas's thread.
                    std::thread::spawn(move || {
                        let _ = tx.send(place(of, number, &recipe));
                    });
                    seed.building = Some((run, Mutex::new(rx)));
                }
            }
        }
    }
    let built =
        seed.building
            .as_ref()
            .and_then(|(_, rx)| match rx.lock().map(|rx| rx.try_recv()) {
                Ok(Ok(place)) => Some(Some(place)),
                Ok(Err(TryRecvError::Empty)) => None,
                _ => Some(None),
            });
    if let Some(built) = built {
        seed.building = None;
        if built.is_some() {
            undress(seed.place.take(), &mut commands);
            seed.place = built;
        }
        seed.show(&live);
    }
    if seed.view.building != seed.building.is_some() {
        seed.view.building = seed.building.is_some();
    }
}

fn undress(place: Option<Place>, commands: &mut Commands) {
    let Some(place) = place else { return };
    for entity in place.loose {
        commands.entity(entity).try_despawn();
    }
}

/// Everything the scene draws: with what material, and whether the dressing
/// put it there or stands in for it.
type Drawn = (
    Entity,
    Option<&'static MeshMaterial3d<StandardMaterial>>,
    Has<Dressing>,
    Has<Redrawn>,
);

/// The camera's own haze, and whether it is a seed world's.
type Seeing = (
    Entity,
    &'static mut Projection,
    Option<&'static bevy::pbr::DistanceFog>,
    Has<Hazy>,
);

/// What the scene shows of the dressing that hangs on its entities.
#[derive(bevy::ecs::system::SystemParam)]
struct Scene<'w, 's> {
    registry: Res<'w, NameRegistry>,
    children: Query<'w, 's, &'static Children>,
    globals: Query<'w, 's, &'static GlobalTransform>,
    drawn: Query<'w, 's, Drawn, With<Mesh3d>>,
    /// Drawn, and as the pointer finds anything.
    found: Query<'w, 's, (), (With<Mesh3d>, Without<Pickable>)>,
}

impl Scene<'_, '_> {
    /// Everything under an entity, itself first.
    fn under(&self, entity: Entity) -> Vec<Entity> {
        let mut out = vec![entity];
        let mut i = 0;
        while i < out.len() {
            if let Ok(children) = self.children.get(out[i]) {
                out.extend(children.iter());
            }
            i += 1;
        }
        out
    }
}

/// Put the dressing on: the sky and the air at once, the rest on the
/// entities they belong to, as those come into the scene.
#[allow(clippy::too_many_arguments)] // a Bevy system; the repo's convention
fn dress(
    mut seed: ResMut<Seed>,
    live: Option<Res<Live>>,
    scene: Scene,
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut dresses: ResMut<Assets<Dress>>,
    mut windy: ResMut<Assets<Windy>>,
    standard: Res<Assets<StandardMaterial>>,
) {
    let Some(place) = seed.place.as_mut() else {
        return;
    };
    let env = live.as_ref().and_then(|l| l.environment());
    if place.loose.is_empty() {
        let look = DressUniform::new(
            &place.world,
            &place.look,
            haze_of(env.as_ref(), &place.look),
        );
        put_on(
            place,
            look,
            env,
            &mut commands,
            &mut meshes,
            &mut dresses,
            &mut windy,
        );
    }

    // What hangs on an entity goes on when the entity is there: a mesh that
    // is still loading fills in under it.
    let prefix = place.run.prefix.clone();
    if place.plants.is_empty()
        && let Some(all) = scene
            .registry
            .get_entity(&format!("{prefix}{}", name::PLANTS))
        && let Ok(kinds) = scene.children.get(all)
    {
        for stand in kinds.iter() {
            let kind = scene.registry.get_name(stand).unwrap_or_default();
            place.plants.push((stand, lean_of(kind)));
        }
    }
    place.waiting.retain(|w| {
        let Some(on) = scene.registry.get_entity(&format!("{prefix}{}", w.on)) else {
            return true;
        };
        let dressing = commands
            .spawn((
                Mesh3d(w.mesh.clone()),
                MeshMaterial3d(w.material.clone()),
                Transform::default(),
                Visibility::default(),
                NoFrustumCulling,
                NotShadowCaster,
                Dressing,
                ChildOf(on),
            ))
            .id();
        place.loose.push(dressing);
        if w.instead {
            commands.entity(on).insert(Redrawn);
        }
        false
    });
    // The ground and the sea are what one stands on and looks across: a
    // click on them is a click on nothing, and a drag moves neither. The
    // outliner selects them still.
    for ground in [name::LAND, name::SEA] {
        let Some(ground) = scene.registry.get_entity(&format!("{prefix}{ground}")) else {
            continue;
        };
        for entity in scene.under(ground) {
            if scene.found.contains(entity) {
                commands.entity(entity).insert(Pickable {
                    should_block_lower: true,
                    is_hoverable: false,
                });
            }
        }
    }
    // The document's own sea lies still under the moving one.
    if let Some(sea) = scene.registry.get_entity(&format!("{prefix}{}", name::SEA))
        && place.sea.is_some()
    {
        for entity in scene.under(sea) {
            if let Ok((entity, _, false, false)) = scene.drawn.get(entity) {
                commands
                    .entity(entity)
                    .insert((Visibility::Hidden, Redrawn));
            }
        }
    }
    // Leaves move once their meshes are in.
    for i in 0..place.plants.len() {
        let (stand, lean) = place.plants[i];
        if lean == 0.0 {
            continue;
        }
        for entity in scene.under(stand) {
            let Ok((entity, Some(material), false, _)) = scene.drawn.get(entity) else {
                continue;
            };
            let Some(base) = standard.get(&material.0) else {
                continue;
            };
            let moved = place
                .windy
                .entry((material.0.id(), lean.to_bits()))
                .or_insert_with(|| {
                    windy.add(Windy {
                        base: base.clone(),
                        extension: Wind {
                            how: WindUniform {
                                lean,
                                reach: 0.0,
                                feet: Vec2::MAX,
                            },
                        },
                    })
                });
            commands
                .entity(entity)
                .remove::<MeshMaterial3d<StandardMaterial>>()
                .insert(MeshMaterial3d(moved.clone()));
        }
    }

    // Where a hand has put things is where they are walked on and into.
    if !place.fitted {
        place.fitted = true;
        let me = place.walker.me.clone();
        let moved = |g: usize| -> Option<Option<Moved>> {
            let name = place.groups[g].as_ref()?;
            let Some(entity) = scene.registry.get_entity(&format!("{prefix}{name}")) else {
                return Some(None);
            };
            let now = scene.globals.get(entity).ok()?.compute_transform();
            // Not yet placed by the engine: as made.
            if now == Transform::IDENTITY {
                return None;
            }
            let from = place.feet[g];
            let to = now.translation.as_dvec3().to_array();
            let q = now.rotation.as_dquat();
            let size = f64::from(now.scale.max_element());
            let same = (0..3).all(|i| (from[i] - to[i]).abs() < 0.02)
                && q.w.abs() > 0.9999
                && (size - 1.0).abs() < 0.001;
            (!same).then_some(Some(Moved {
                from,
                to,
                turn: [q.x, q.y, q.z, q.w],
                scale: size,
            }))
        };
        let walker = Walker::new(&place.world, moved);
        place.walker = walker;
        place.walker.me = me;
    }
}

/// How thick the air is, per metre: as the document has it now.
fn haze_of(env: Option<&wt::EnvironmentDef>, look: &Look) -> f32 {
    env.and_then(|e| e.fog_density)
        .unwrap_or((look.haze * 0.8) as f32)
}

#[allow(clippy::too_many_arguments)] // a Bevy system's half; the repo's convention
fn put_on(
    place: &mut Place,
    look: DressUniform,
    env: Option<wt::EnvironmentDef>,
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    dresses: &mut Assets<Dress>,
    windy: &mut Assets<Windy>,
) {
    let w = &place.world;
    let set = &w.recipe.set;
    let mut dress = |part| dresses.add(Dress { look, part });
    let mut loose = |mesh: Handle<Mesh>, material: Handle<Dress>| {
        commands
            .spawn((
                Mesh3d(mesh),
                MeshMaterial3d(material),
                Transform::default(),
                Visibility::default(),
                NoFrustumCulling,
                NotShadowCaster,
                Dressing,
            ))
            .id()
    };

    // A background someone chose by hand is the background.
    let made = made::environment(&place.look);
    let own = env.is_none_or(|e| e.background_color == made.background_color);
    if own {
        let triangle = vec![[-1.0, -1.0, 0.0], [3.0, -1.0, 0.0], [-1.0, 3.0, 0.0]];
        let mesh = meshes.add(triangles(triangle));
        place.loose.push(loose(mesh, dress(Part::Sky)));
    }
    let much = set.f(at::AIR_AMOUNT);
    let kind = set.0[at::AIR];
    let count = if kind == 0 {
        0
    } else {
        (much * if kind == 5 { 3.0 } else { 16.0 }).round() as usize
    };
    if count > 0 {
        let mut which = Vec::with_capacity(count * 6);
        let mut corners = Vec::with_capacity(count * 6);
        for i in 0..count {
            for corner in SQUARE {
                which.push([i as f32, 0.0, 0.0]);
                corners.push(corner);
            }
        }
        let mesh = triangles(which).with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, corners);
        let mesh = meshes.add(mesh);
        place.loose.push(loose(mesh, dress(Part::Air)));
    }
    if place.loose.is_empty() {
        // Something to say it is dressed.
        place.loose.push(commands.spawn(Dressing).id());
    }

    if w.sea_level().is_some() {
        let cells = made::sea_cells(w);
        let corner = |c: &made::SeaCorner| c.0.map(|v| v as f32);
        let points = cells.iter().flatten().map(corner).collect();
        let deep: Vec<[f32; 2]> = cells.iter().flatten().map(|c| [c.1 as f32, 0.0]).collect();
        let mesh = triangles(points).with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, deep);
        let material = dress(Part::Sea);
        place.sea = Some(material.clone());
        place.waiting.push(Waiting {
            on: name::SEA.into(),
            mesh: meshes.add(mesh),
            material,
            instead: true,
        });
    }

    let halo = dress(Part::Halo);
    for (on, dots) in halos(w, &place.groups, &place.feet) {
        place.waiting.push(Waiting {
            on,
            mesh: meshes.add(dots),
            material: halo.clone(),
            instead: false,
        });
    }

    place.grass_material = Some(windy.add(Windy {
        base: StandardMaterial {
            base_color: Color::WHITE,
            perceptual_roughness: 1.0,
            reflectance: 0.1,
            double_sided: true,
            cull_mode: None,
            ..default()
        },
        extension: Wind {
            how: WindUniform {
                lean: 0.0,
                reach: grass::REACH as f32,
                feet: Vec2::MAX,
            },
        },
    }));
}

/// Two triangles' corners across a square.
const SQUARE: [[f32; 2]; 6] = [
    [-1.0, -1.0],
    [1.0, -1.0],
    [1.0, 1.0],
    [-1.0, -1.0],
    [1.0, 1.0],
    [-1.0, 1.0],
];

fn triangles(points: Vec<[f32; 3]>) -> Mesh {
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, points)
}

/// The glow around everything that shines, a mesh for each group, so it goes
/// where a hand takes the thing.
fn halos(w: &SeedWorld, groups: &[Option<String>], feet: &[V3]) -> Vec<(String, Mesh)> {
    use localgpt_seed::site::part;
    struct Dot {
        at: V3,
        size: f64,
        color: V3,
        phase: f64,
    }
    let mut of: std::collections::BTreeMap<usize, Vec<Dot>> = std::collections::BTreeMap::new();
    let mut dot = |group: Option<u32>, dot: Dot| {
        // What goes with the rest has no thing of its own to follow; it is
        // drawn where it was made.
        let g = group.map_or(usize::MAX, |g| g as usize);
        let g = if groups.get(g).is_some_and(Option::is_some) {
            g
        } else {
            usize::MAX
        };
        let dots = of.entry(g).or_default();
        if dots.len() < 500 {
            dots.push(dot);
        }
    };
    for (i, (p, group)) in w.parts.iter().zip(&w.part_groups).enumerate() {
        let glow = f64::from(p[part::GLOW]) / 255.0;
        let (at, q, size) = place_of(p);
        if glow <= 0.35 || size[0].max(size[2]) >= 30.0 || size[1] >= 30.0 {
            continue;
        }
        let up = if matches!(p[part::SHAPE], 2 | 3) {
            0.0
        } else {
            size[1] / 2.0
        };
        dot(
            *group,
            Dot {
                at: add(at, turn(q, [0.0, up, 0.0])),
                size: ((size[0] * size[1] * size[2]).cbrt() * 2.6).max(0.7),
                color: scale(light_of(p[part::COLOR]), glow * 0.5),
                phase: (i % 97) as f64 / 97.0,
            },
        );
    }
    for (l, group) in w.lamps.iter().zip(&w.lamp_groups) {
        let m = |i: usize| f64::from(l[i]) / 100.0;
        dot(
            *group,
            Dot {
                at: [m(0), m(1), m(2)],
                size: (0.9 + m(3) * 0.2).min(5.0),
                color: light_of(l[4]),
                phase: (m(0) * 7.0 + m(2) * 3.0).rem_euclid(1.0),
            },
        );
    }
    of.into_iter()
        .map(|(g, dots)| {
            // The land stands at the middle of everything, unmoved.
            let (on, from) = match groups.get(g) {
                Some(Some(name)) => (name.clone(), feet[g]),
                _ => (name::LAND.to_string(), [0.0; 3]),
            };
            let (mut at, mut corners) = (Vec::new(), Vec::new());
            let (mut sizes, mut colors) = (Vec::new(), Vec::new());
            for d in &dots {
                for corner in SQUARE {
                    at.push(std::array::from_fn(|i| (d.at[i] - from[i]) as f32));
                    corners.push(corner);
                    sizes.push([d.size as f32, d.phase as f32]);
                    colors.push([d.color[0] as f32, d.color[1] as f32, d.color[2] as f32, 1.0]);
                }
            }
            let mesh = triangles(at)
                .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, corners)
                .with_inserted_attribute(Mesh::ATTRIBUTE_UV_1, sizes)
                .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, colors);
            (on, mesh)
        })
        .collect()
}

/// The world's haze on every camera, and eyes that reach past its far land;
/// taken off again when it goes.
fn see_far(
    seed: Res<Seed>,
    live: Option<Res<Live>>,
    mut cameras: Query<Seeing, With<Camera3d>>,
    mut commands: Commands,
) {
    let Some(place) = &seed.place else {
        for (camera, _, _, hazy) in &cameras {
            if hazy {
                commands
                    .entity(camera)
                    .remove::<(bevy::pbr::DistanceFog, Hazy)>();
            }
        }
        return;
    };
    let env = live.as_ref().and_then(|l| l.environment());
    for (camera, mut projection, fog, _) in &mut cameras {
        if let Projection::Perspective(p) = &*projection
            && p.far < FAR
            && let Projection::Perspective(p) = &mut *projection
        {
            p.far = FAR;
        }
        let Some(want) = localgpt_world_bevy::distance_fog(env.as_ref()) else {
            continue;
        };
        let stands = fog.is_some_and(|f| {
            f.color == want.color && format!("{:?}", f.falloff) == format!("{:?}", want.falloff)
        });
        if !stands {
            let sun = scale(place.look.sun_color, 0.35 * place.look.day);
            commands.entity(camera).insert((
                bevy::pbr::DistanceFog {
                    directional_light_color: Color::linear_rgb(
                        sun[0] as f32,
                        sun[1] as f32,
                        sun[2] as f32,
                    ),
                    directional_light_exponent: 24.0,
                    ..want
                },
                Hazy,
            ));
        }
    }
}

/// A camera whose fog is a seed world's.
#[derive(Component)]
struct Hazy;

fn grow_grass(
    mut seed: ResMut<Seed>,
    camera: Query<&Transform, With<FlyCam>>,
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut windy: ResMut<Assets<Windy>>,
) {
    let (Some(place), Ok(eye)) = (seed.place.as_mut(), camera.single()) else {
        return;
    };
    let Some(material) = place.grass_material.clone() else {
        return;
    };
    let eye = eye.translation;
    let at = [f64::from(eye.x), f64::from(eye.z)];
    for (square, tufts) in place.grass.wanted(at, &place.world, &place.look) {
        let tufts = tufts.map(|mesh| {
            let mesh = Mesh3d(meshes.add(mesh));
            let drawn = (mesh, MeshMaterial3d(material.clone()));
            commands.spawn((drawn, grass::blade_parts(), Dressing)).id()
        });
        place.loose.extend(tufts);
        place.grass.stands(square, tufts);
    }
    for entity in place.grass.mown(at) {
        place.loose.retain(|e| *e != entity);
        commands.entity(entity).try_despawn();
    }
    // Blades bend away from whoever stands in them.
    let ground = place.walker.land(f64::from(eye.x), f64::from(eye.z));
    let feet = if f64::from(eye.y) - ground < 2.5 {
        eye.xz()
    } else {
        Vec2::MAX
    };
    let moved = windy
        .get(&material)
        .is_some_and(|m| m.extension.how.feet.distance_squared(feet) > 0.0004);
    if moved && let Some(mut m) = windy.get_mut(&material) {
        m.extension.how.feet = feet;
    }
}

/// The lamps nearest the eye glint on the water.
fn light_water(
    seed: Res<Seed>,
    camera: Query<&Transform, With<FlyCam>>,
    lamps: Query<(&GlobalTransform, &PointLight)>,
    mut dresses: ResMut<Assets<Dress>>,
) {
    let (Some(place), Ok(eye)) = (&seed.place, camera.single()) else {
        return;
    };
    let Some(sea) = &place.sea else { return };
    let mut near: Vec<(f32, Vec4, Vec4)> = lamps
        .iter()
        .map(|(at, lamp)| {
            // The document's range is past where the light is seen to end.
            let reach = lamp.range / 1.4;
            let c = lamp.color.to_linear();
            (
                at.translation().distance(eye.translation) / reach.max(0.1),
                at.translation().extend(reach),
                Vec4::new(c.red, c.green, c.blue, 0.0),
            )
        })
        .collect();
    near.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut at = [Vec4::ZERO; 8];
    let mut colors = [Vec4::ZERO; 8];
    for (i, (_, lamp, color)) in near.into_iter().take(8).enumerate() {
        at[i] = lamp;
        colors[i] = color;
    }
    let stale = dresses
        .get(sea)
        .is_some_and(|d| d.look.lamps != at || d.look.lamp_colors != colors);
    if stale && let Some(mut dress) = dresses.get_mut(sea) {
        dress.look.lamps = at;
        dress.look.lamp_colors = colors;
    }
}
