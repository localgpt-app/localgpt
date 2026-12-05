//! Shot helpers: the dialogue arithmetic an agent would otherwise do by
//! hand and get wrong — five-shot coverage of two people, and the reverse
//! of a shot.
//!
//! Like [`lint`](crate::lint) and [`find`](crate::find) this is arithmetic
//! over the document. It calls nothing and changes nothing: it hands back a
//! proposed batch of ordinary `SpawnEntity` ops, which commits through the
//! same authority as every other edit. There is no op kind of its own.
//!
//! - **Subjects.** Each of the two is named, or given as `#id`, and stands
//!   for its figure's head when it has a child named `<name>.head`. They are
//!   sampled at a second (the presentation's: the track, then the
//!   behaviors) and must be of two figures, at least [`MIN_APART_M`] apart
//!   on the ground.
//! - **The line** runs between the two on the ground and is never stored:
//!   it is derived from the subjects, as `line-crossed` derives it. Every
//!   new camera stands on one side of it: a named camera's, else the
//!   scene's first shot on either figure's, else the right of A looking at
//!   B (+Y up, right-handed: with B along +X, the right is +Z).
//! - **The reverse** mirrors a shot across the perpendicular bisector of
//!   the line and keeps its height above its subject, so it stands at the
//!   partner's height: it is the shot a coverage made for the partner.
//! - **Rounding.** Positions, aim points and the master's focus distance
//!   are rounded once, at the end, to 1 mm.

use std::collections::BTreeSet;

use localgpt_world_types as wt;
use serde_json::{Value, json};
use wt::cinematography as cinema;

use crate::find::referenced;
use crate::lint::{V3, dot, figure, length, sub};
use crate::presentation;

/// Two subjects nearer than this on the ground have no line between them.
pub const MIN_APART_M: f64 = 0.2;
/// A deciding camera this near the line stands on neither side of it.
const ON_LINE_M: f64 = 1e-6;
/// A reverse is a duplicate of a camera of the scene standing within this
/// many whole millimetres of it on every axis, aiming at the same subject.
const SAME_PLACE_MM: i64 = 1;

/// The master's lens, mm.
pub const MASTER_MM: f64 = 24.0;
/// The over-the-shoulders' and the singles' lens, mm.
pub const SINGLE_MM: f64 = 50.0;
/// The frame's crop.
pub const ASPECT: f64 = 2.39;
/// An over-the-shoulder stands this far behind the partner…
pub const OVER_BACK_M: f64 = 0.8;
/// …and this far to the side of them, m.
pub const OVER_SIDE_M: f64 = 0.6;
/// A single frames this much of its subject, top to bottom, m…
pub const SINGLE_FRAME_M: f64 = 0.6;
/// …from this far off the eyeline, degrees.
pub const SINGLE_OFF_DEG: f64 = 30.0;

/// What a scene is called: letters and digits, as the shot names are made of.
pub const SCENE_RULE: &str = "scene must match [0-9A-Za-z]+";

/// Five shots of two people talking.
#[derive(Debug, Clone, PartialEq)]
pub struct Coverage {
    /// The first subject: a name, or `#id`.
    pub a: String,
    /// The second.
    pub b: String,
    pub scene: String,
    pub in_s: f64,
    pub out_s: f64,
    /// The camera whose side of the line the new ones stand on.
    pub side: Option<String>,
    /// The second the subjects are read at; `in_s` when not given.
    pub time_s: Option<f64>,
}

/// The reverse of one shot.
#[derive(Debug, Clone, PartialEq)]
pub struct Reverse {
    /// The shot to reverse: a name, or `#id`.
    pub camera: String,
    /// The subject the reverse looks at; else the one the scene's other
    /// shots aim at.
    pub partner: Option<String>,
}

/// What is asked of the helpers.
#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    Coverage(Coverage),
    Reverse(Reverse),
}

/// A proposed batch, and how it was arrived at.
#[derive(Debug, Clone, PartialEq)]
pub struct Proposal {
    /// The batch's message: what it is, and which subjects it read.
    pub message: String,
    /// `SpawnEntity` ops, one per new camera.
    pub ops: Vec<Value>,
    /// The subjects as resolved: the names the cameras aim at.
    pub subjects: [String; 2],
    /// Which side of the line A → B the cameras stand on: 1 or −1 (0 for a
    /// reverse whose source stands on the line).
    pub side: i32,
    /// The subjects on the ground, rounded to 1 mm like the positions.
    pub line: [V3; 2],
}

impl Proposal {
    /// The batch, as `localgpt world submit` takes it.
    pub fn batch(&self) -> Value {
        json!({"message": self.message, "ops": self.ops})
    }

    /// The batch and what it was computed from.
    pub fn to_json(&self) -> Value {
        json!({
            "batch": self.batch(),
            "subjects": self.subjects,
            "side": self.side,
            "line": {"a": self.line[0], "b": self.line[1]},
        })
    }
}

/// [`propose`] for a world held as JSON: `manifest.json`, or the open app's
/// API.
pub fn propose_json(world: &Value, ask: &Ask) -> Result<Proposal, String> {
    let manifest: wt::WorldManifest = serde_json::from_value(world.clone())
        .map_err(|e| format!("that is not a world manifest: {e}"))?;
    propose(&manifest, ask)
}

/// The batch an ask makes of a world, or the one-line reason it makes none.
pub fn propose(manifest: &wt::WorldManifest, ask: &Ask) -> Result<Proposal, String> {
    match ask {
        Ask::Coverage(coverage) => self::coverage(manifest, coverage),
        Ask::Reverse(reverse) => self::reverse(manifest, reverse),
    }
}

// ---------------------------------------------------------------------------
// Reading the world
// ---------------------------------------------------------------------------

/// The world at a second: placed copies expanded, then each entity's track
/// and behaviors run, as the timed lint reads it.
fn sampled(manifest: &wt::WorldManifest, time_s: f64) -> Result<wt::WorldManifest, String> {
    let time_s = crate::lint::checked_time(time_s)?;
    let mut expanded = manifest.clone();
    if expanded.has_instances() {
        expanded.expand_instances();
    }
    presentation::sample_at(&expanded, time_s)
        .map_err(|error| presentation::explain(&expanded, &error))
}

/// One subject: the entity named, and the one the cameras look at.
struct Subject<'a> {
    /// As given, for the descriptions: the entity's own name.
    given: &'a wt::WorldEntity,
    /// Its head when it has one, else itself.
    aimed: &'a wt::WorldEntity,
    /// Where `aimed` is in the world.
    at: V3,
}

impl Subject<'_> {
    fn name(&self) -> &str {
        self.aimed.name.as_str()
    }

    /// `MAYA.head (from MAYA)`, or the name alone.
    fn said(&self) -> String {
        if self.given.id == self.aimed.id {
            self.name().to_string()
        } else {
            format!("{} (from {})", self.name(), self.given.name.as_str())
        }
    }

    fn ground(&self) -> V3 {
        [self.at[0], 0.0, self.at[2]]
    }
}

fn entity<'a>(
    world: &'a wt::WorldManifest,
    reference: &str,
) -> Result<&'a wt::WorldEntity, String> {
    referenced(world, reference).ok_or_else(|| format!("no entity is named \"{reference}\""))
}

/// An entity of the authored document, as the sampled `world` has it. A
/// placed copy's part exists only once the copies are expanded, and a batch
/// that names one is refused by the authority: it is refused here first.
fn authored<'w>(
    manifest: &wt::WorldManifest,
    world: &'w wt::WorldManifest,
    reference: &str,
) -> Result<&'w wt::WorldEntity, String> {
    let Some(given) = referenced(manifest, reference) else {
        return Err(match referenced(world, reference) {
            Some(part) => format!(
                "{} is a part of a placed copy, not an entity of the document: name an authored entity, such as the copy itself",
                part.name.as_str()
            ),
            None => format!("no entity is named \"{reference}\""),
        });
    };
    world
        .entities
        .iter()
        .find(|e| e.id == given.id)
        .ok_or_else(|| format!("no entity is named \"{reference}\""))
}

/// A subject resolved to its figure's head: the authored child named
/// `<name>.head`.
fn subject<'a>(
    manifest: &wt::WorldManifest,
    world: &'a wt::WorldManifest,
    given: &'a wt::WorldEntity,
) -> Subject<'a> {
    let head = format!("{}.head", given.name.as_str());
    let aimed = world
        .entities
        .iter()
        .find(|e| {
            e.parent == Some(given.id)
                && e.name.as_str() == head
                && manifest.entities.iter().any(|a| a.id == e.id)
        })
        .unwrap_or(given);
    Subject {
        given,
        aimed,
        at: cinema::world_origin(aimed, world),
    }
}

/// The line between two subjects on the ground: its direction and its
/// middle, or the refusal when they are of one figure or too near.
fn line(a: &Subject<'_>, b: &Subject<'_>) -> Result<(V3, V3), String> {
    if figure(a.name()) == figure(b.name()) {
        return Err(format!(
            "{} and {} are parts of one figure ({}): name two people",
            a.said(),
            b.said(),
            figure(a.name())
        ));
    }
    let (a0, b0) = (a.ground(), b.ground());
    let d = length(sub(b0, a0));
    if d < MIN_APART_M {
        return Err(format!(
            "{} and {} stand {d:.3} m apart on the ground, under {MIN_APART_M} m: there is no line between them",
            a.name(),
            b.name()
        ));
    }
    let u = [(b0[0] - a0[0]) / d, 0.0, (b0[2] - a0[2]) / d];
    let m = [(a0[0] + b0[0]) / 2.0, 0.0, (a0[2] + b0[2]) / 2.0];
    Ok((u, m))
}

/// The ground's right of a direction on it, +Y up: the side `+1` stands on.
/// Facing +X, it is +Z.
fn normal(u: V3) -> V3 {
    [-u[2], 0.0, u[0]]
}

/// An entity's `ext-cinematography.shot`, when it carries one.
fn shot_of(entity: &wt::WorldEntity) -> Option<&Value> {
    entity
        .extra
        .get(cinema::EXTENSION_NAME)?
        .get("shot")
        .filter(|shot| shot.is_object())
}

fn scene_of(entity: &wt::WorldEntity) -> Option<&str> {
    shot_of(entity)?.get("scene")?.as_str()
}

/// The cameras of a scene that are setups in its shot list, in the shot
/// list's order (by `order`, then id).
fn scene_shots<'a>(world: &'a wt::WorldManifest, scene: &str) -> Vec<&'a wt::WorldEntity> {
    cinema::shot_list(world)
        .into_iter()
        .filter_map(|entry| world.entities.iter().find(|e| e.id.0 == entry.id))
        .filter(|e| cinema::CameraComponent::of(e).is_some() && scene_of(e) == Some(scene))
        .collect()
}

/// What a camera aims at by entity, when it does and the entity exists.
fn aimed_at<'a>(
    camera: &wt::WorldEntity,
    world: &'a wt::WorldManifest,
) -> Option<&'a wt::WorldEntity> {
    let component = cinema::CameraComponent::of(camera)?;
    cinema::entity_of(component.aim_entity.as_ref()?, world)
}

fn valid_scene(scene: &str) -> Result<(), String> {
    if !scene.is_empty() && scene.chars().all(|c| c.is_ascii_alphanumeric()) {
        Ok(())
    } else {
        Err(format!("{SCENE_RULE}: \"{scene}\" does not"))
    }
}

// ---------------------------------------------------------------------------
// Names and order
// ---------------------------------------------------------------------------

/// `A` is 1, `Z` 26, `AA` 27: the letters after a scene in a shot's name.
fn letter_index(letters: &str) -> Option<u64> {
    if letters.is_empty() || !letters.chars().all(|c| c.is_ascii_uppercase()) {
        return None;
    }
    letters.bytes().try_fold(0_u64, |n, c| {
        n.checked_mul(26)?.checked_add(u64::from(c - b'A' + 1))
    })
}

/// The letters for an index: 1 is `A`, 27 `AA`.
fn letters(mut index: u64) -> String {
    let mut out = Vec::new();
    while index > 0 {
        index -= 1;
        out.push(b'A' + (index % 26) as u8);
        index /= 26;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// The next `count` shot names of a scene, after the highest letter in use,
/// and the next `count` orders after its highest; a name already taken by
/// any entity is refused, never skipped.
fn next_names(
    world: &wt::WorldManifest,
    scene: &str,
    count: u64,
) -> Result<(Vec<String>, i64), String> {
    let shots = scene_shots(world, scene);
    let highest = shots
        .iter()
        .filter_map(|e| letter_index(e.name.as_str().strip_prefix(scene)?))
        .max()
        .unwrap_or(0);
    let order = shots
        .iter()
        .filter_map(|e| shot_of(e)?.get("order")?.as_i64())
        .max()
        .unwrap_or(0);
    let names: Vec<String> = (1..=count)
        .map(|k| format!("{scene}{}", letters(highest + k)))
        .collect();
    for name in &names {
        if let Some(taken) = world.entities.iter().find(|e| e.name.as_str() == name) {
            return Err(format!(
                "the name {name} is taken by entity #{}: rename it, or use another scene",
                taken.id.0
            ));
        }
    }
    Ok((names, order + 1))
}

// ---------------------------------------------------------------------------
// The ops
// ---------------------------------------------------------------------------

/// To 1 mm, half away from zero, and never `-0`.
fn mm(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0 + 0.0
}

fn mm3(v: V3) -> V3 {
    v.map(mm)
}

/// A position on the millimetre grid, by the same rounding: whole
/// millimetres, so that no float decides a comparison.
fn grid(v: V3) -> [i64; 3] {
    v.map(|c| (c * 1000.0).round() as i64)
}

/// "Within 1 mm": on the millimetre grid, at most [`SAME_PLACE_MM`] apart on
/// every axis. A reverse rounds once after reflecting and after moving to
/// the partner's height, and so lands at most that far from the shot a
/// coverage made for the partner, on a line at any angle and with the
/// subjects at any heights (up to 1.414 mm in a straight line: the height
/// is exact).
fn within_mm(a: V3, b: V3) -> bool {
    let (a, b) = (grid(a), grid(b));
    (0..3).all(|axis| (a[axis] - b[axis]).abs() <= SAME_PLACE_MM)
}

fn name_ref(entity: &wt::WorldEntity) -> wt::EntityRef {
    wt::EntityRef::Name(entity.name.as_str().to_string())
}

/// A camera entity, spawned: its transform's position, the camera block,
/// the shot.
fn spawn(name: &str, position: V3, camera: Value, shot: Value) -> Value {
    json!({"SpawnEntity": {"entity": {
        "name": name,
        "transform": {"position": position, "rotation_degrees": [0.0, 0.0, 0.0]},
        (cinema::EXTENSION_NAME): {
            "camera": camera,
            "shot": shot,
        },
    }}})
}

/// A 50 mm on its subject: aimed and focused by entity, `aim` the point as
/// it stands for a reader without the entity.
fn on_subject(subject: &Subject<'_>) -> cinema::CameraComponent {
    cinema::CameraComponent {
        focal_length_mm: SINGLE_MM,
        aspect_ratio: Some(ASPECT),
        aim: Some(mm3(subject.at)),
        aim_entity: Some(name_ref(subject.aimed)),
        focus_entity: Some(name_ref(subject.aimed)),
        ..cinema::default_camera()
    }
}

// ---------------------------------------------------------------------------
// Coverage
// ---------------------------------------------------------------------------

fn coverage(manifest: &wt::WorldManifest, ask: &Coverage) -> Result<Proposal, String> {
    valid_scene(&ask.scene)?;
    let in_s = crate::lint::checked_time(ask.in_s)
        .map_err(|_| "in_s is a number of seconds, zero or more".to_string())?;
    let out_s = crate::lint::checked_time(ask.out_s)
        .map_err(|_| "out_s is a number of seconds, zero or more".to_string())?;
    if in_s > out_s {
        return Err(format!(
            "in_s ({in_s}) is after out_s ({out_s}): a shot ends after it starts"
        ));
    }
    let world = sampled(manifest, ask.time_s.unwrap_or(in_s))?;
    let a = subject(manifest, &world, authored(manifest, &world, &ask.a)?);
    let b = subject(manifest, &world, authored(manifest, &world, &ask.b)?);
    let (u, m) = line(&a, &b)?;
    let n = normal(u);
    let (a0, b0) = (a.ground(), b.ground());
    let d = length(sub(b0, a0));

    // The side: a named camera's, else the scene's first shot on either
    // figure's, else +1.
    let deciding = match &ask.side {
        Some(side) => {
            let camera = authored(manifest, &world, side)?;
            if cinema::CameraComponent::of(camera).is_none() {
                return Err(format!(
                    "side {} is not a camera: it carries no `{}.camera`",
                    camera.name.as_str(),
                    cinema::EXTENSION_NAME
                ));
            }
            Some(camera)
        }
        None => {
            let figures = [figure(a.name()), figure(b.name())];
            scene_shots(&world, &ask.scene).into_iter().find(|shot| {
                aimed_at(shot, &world).is_some_and(|s| figures.contains(&figure(s.name.as_str())))
            })
        }
    };
    let sigma = match deciding {
        None => 1.0,
        Some(camera) => {
            let c = cinema::world_origin(camera, &world);
            let s = dot(sub(c, a0), n);
            if s.abs() < ON_LINE_M {
                return Err(format!(
                    "{} stands on the line between {} and {}, so it decides no side: name a camera on the side to stand on (side)",
                    camera.name.as_str(),
                    a.name(),
                    b.name()
                ));
            }
            s.signum()
        }
    };

    let (names, order) = next_names(&world, &ask.scene, 5)?;
    let frame_h = cinema::frame_of(&cinema::CameraComponent {
        focal_length_mm: SINGLE_MM,
        aspect_ratio: Some(ASPECT),
        ..cinema::default_camera()
    })
    .height_mm;
    let master_w = cinema::frame_of(&cinema::CameraComponent {
        focal_length_mm: MASTER_MM,
        aspect_ratio: Some(ASPECT),
        ..cinema::default_camera()
    })
    .width_mm;
    let side = [n[0] * sigma, 0.0, n[2] * sigma];
    let shot = |k: usize, size: &str, description: String| {
        json!({
            "scene": ask.scene,
            "order": order + k as i64,
            "in_s": in_s,
            "out_s": out_s,
            "size": size,
            "description": description,
        })
    };
    let (a_given, b_given) = (a.given.name.as_str(), b.given.name.as_str());

    // The master: each subject half-way from the frame's centre to its edge.
    let mean_y = (a.at[1] + b.at[1]) / 2.0;
    let d_ws = (d / 2.0) / (0.5 * master_w / (2.0 * MASTER_MM));
    let master = cinema::CameraComponent {
        focal_length_mm: MASTER_MM,
        aspect_ratio: Some(ASPECT),
        aim: Some(mm3([m[0], mean_y, m[2]])),
        focus_distance_m: Some(mm(d_ws)),
        ..cinema::default_camera()
    };
    let master_at = [m[0] + side[0] * d_ws, mean_y, m[2] + side[2] * d_ws];

    // Over Y's shoulder on X: behind Y, away from X, and to the side.
    let over = |x: &Subject<'_>, y: &Subject<'_>| -> V3 {
        let (x0, y0) = (x.ground(), y.ground());
        let e = [(y0[0] - x0[0]) / d, 0.0, (y0[2] - x0[2]) / d];
        [
            y0[0] + OVER_BACK_M * e[0] + OVER_SIDE_M * side[0],
            x.at[1],
            y0[2] + OVER_BACK_M * e[2] + OVER_SIDE_M * side[2],
        ]
    };
    // A single on X: the frame 0.6 m tall at X, 30° off the eyeline.
    let d_s = SINGLE_FRAME_M * SINGLE_MM / frame_h;
    let (cos, sin) = (
        SINGLE_OFF_DEG.to_radians().cos(),
        SINGLE_OFF_DEG.to_radians().sin(),
    );
    let single = |x: &Subject<'_>, y: &Subject<'_>| -> V3 {
        let (x0, y0) = (x.ground(), y.ground());
        let e = [(y0[0] - x0[0]) / d, 0.0, (y0[2] - x0[2]) / d];
        [
            x0[0] + d_s * (cos * e[0] + sin * side[0]),
            x.at[1],
            x0[2] + d_s * (cos * e[2] + sin * side[2]),
        ]
    };

    let ops = vec![
        spawn(
            &names[0],
            mm3(master_at),
            cinema::camera_json(&master),
            shot(0, "WS", format!("Two-shot: {a_given} and {b_given}")),
        ),
        spawn(
            &names[1],
            mm3(over(&a, &b)),
            cinema::camera_json(&on_subject(&a)),
            shot(1, "OTS", format!("Over {b_given} on {a_given}")),
        ),
        spawn(
            &names[2],
            mm3(over(&b, &a)),
            cinema::camera_json(&on_subject(&b)),
            shot(2, "OTS", format!("Over {a_given} on {b_given}")),
        ),
        spawn(
            &names[3],
            mm3(single(&a, &b)),
            cinema::camera_json(&on_subject(&a)),
            shot(3, "MCU", format!("Single on {a_given}")),
        ),
        spawn(
            &names[4],
            mm3(single(&b, &a)),
            cinema::camera_json(&on_subject(&b)),
            shot(4, "MCU", format!("Single on {b_given}")),
        ),
    ];
    Ok(Proposal {
        message: format!(
            "coverage of scene {}, {} to {}: subjects {}, {}",
            ask.scene,
            names[0],
            names[4],
            a.said(),
            b.said()
        ),
        ops,
        subjects: [a.name().to_string(), b.name().to_string()],
        side: sigma as i32,
        line: [mm3(a0), mm3(b0)],
    })
}

// ---------------------------------------------------------------------------
// The reverse
// ---------------------------------------------------------------------------

fn reverse(manifest: &wt::WorldManifest, ask: &Reverse) -> Result<Proposal, String> {
    // What the source is, read from the document as authored.
    let source = entity(manifest, &ask.camera)?;
    let s_name = source.name.as_str();
    let Some(component) = cinema::CameraComponent::of(source) else {
        return Err(format!(
            "{s_name} is not a camera: it carries no `{}.camera`",
            cinema::EXTENSION_NAME
        ));
    };
    let Some(shot) = shot_of(source) else {
        return Err(format!(
            "{s_name} carries no shot: a reverse takes its scene, order and in_s from the shot it reverses"
        ));
    };
    let Some(scene) = shot.get("scene").and_then(Value::as_str) else {
        return Err(format!(
            "{s_name}'s shot has no scene: a reverse is named by it"
        ));
    };
    valid_scene(scene)?;
    if component.aim_entity.is_none() || aimed_at(source, manifest).is_none() {
        return Err(format!(
            "{s_name} aims at no entity: a reverse swaps the subject it aims at for its partner"
        ));
    }
    if source.parent.is_some() {
        return Err(format!(
            "{s_name} has a parent: a reverse mirrors a camera that stands on its own"
        ));
    }
    if source
        .extra
        .get(cinema::EXTENSION_NAME)
        .and_then(|ext| ext.get("track"))
        .is_some_and(|track| !track.is_null())
    {
        return Err(format!(
            "{s_name} has a track: a reverse mirrors a camera that stands still"
        ));
    }

    let in_s = shot.get("in_s").and_then(Value::as_f64).unwrap_or(0.0);
    let world = sampled(manifest, in_s)?;
    let source = world
        .entities
        .iter()
        .find(|e| e.id == source.id)
        .ok_or_else(|| format!("no entity is named \"{}\"", ask.camera))?;
    let x_entity = aimed_at(source, &world).ok_or_else(|| format!("{s_name} aims at no entity"))?;
    let x = Subject {
        given: x_entity,
        aimed: x_entity,
        at: cinema::world_origin(x_entity, &world),
    };
    let y = match &ask.partner {
        Some(partner) => subject(manifest, &world, authored(manifest, &world, partner)?),
        None => {
            // The one other figure the scene's other shots aim at, by the
            // lint's rule: a root and its head are one subject.
            let aimed: Vec<&wt::WorldEntity> = scene_shots(&world, scene)
                .into_iter()
                .filter(|shot| shot.id != source.id)
                .filter_map(|shot| aimed_at(shot, &world))
                .filter(|s| figure(s.name.as_str()) != figure(x.name()))
                .collect();
            let figures: BTreeSet<&str> = aimed.iter().map(|s| figure(s.name.as_str())).collect();
            if figures.len() != 1 {
                return Err(format!(
                    "scene {scene}'s other shots aim at {} subject{} besides {}: name the partner (partner)",
                    figures.len(),
                    if figures.len() == 1 { "" } else { "s" },
                    x.name()
                ));
            }
            // The figure's own entity stands for its head, as a given
            // partner does; else the one aimed at.
            let root = figures.first().and_then(|name| {
                manifest
                    .entities
                    .iter()
                    .find(|e| e.name.as_str() == *name)
                    .and_then(|e| world.entities.iter().find(|w| w.id == e.id))
            });
            match root {
                Some(root) => subject(manifest, &world, root),
                None => {
                    let first = aimed[0];
                    Subject {
                        given: first,
                        aimed: first,
                        at: cinema::world_origin(first, &world),
                    }
                }
            }
        }
    };
    let (u, m) = line(&x, &y)?;

    // The reflection across the perpendicular bisector, at the partner's
    // height: the camera keeps its height above its subject, so the reverse
    // is the shot a coverage made for the partner.
    let lift = y.at[1] - x.at[1];
    let reflect = |p: V3| -> V3 {
        let k = 2.0 * dot(sub(p, m), u);
        [p[0] - k * u[0], p[1] + lift, p[2] - k * u[2]]
    };
    let c = source.transform.position.map(f64::from);
    let stored = manifest
        .entities
        .iter()
        .find(|e| e.id == source.id)
        .map_or(c, |e| e.transform.position.map(f64::from));
    let at = mm3(reflect(stored));

    // A camera of the scene standing there already, on the partner.
    for other in scene_shots(&world, scene) {
        let standing = cinema::world_origin(other, &world);
        if aimed_at(other, &world).is_some_and(|s| s.id == y.aimed.id) && within_mm(standing, at) {
            return Err(format!(
                "{} already stands there, aiming at {}: it is {s_name}'s reverse",
                other.name.as_str(),
                y.name()
            ));
        }
    }

    let (names, order) = next_names(&world, scene, 1)?;
    // S's camera block as written, every key of it kept: only the aim, the
    // aim entity and (when it was X) the focus entity change.
    let mut camera = manifest
        .entities
        .iter()
        .find(|e| e.id == source.id)
        .and_then(|e| e.extra.get(cinema::EXTENSION_NAME)?.get("camera").cloned())
        .unwrap_or_else(|| cinema::camera_json(&component));
    let partner = json!(y.aimed.name.as_str());
    camera["aim_entity"] = partner.clone();
    let focus_on_x = component
        .focus_entity
        .as_ref()
        .and_then(|reference| cinema::entity_of(reference, &world))
        .is_some_and(|focus| focus.id == x.aimed.id);
    if focus_on_x {
        camera["focus_entity"] = partner;
    }
    if let Some(aim) = component.aim {
        camera["aim"] = json!(mm3(reflect(aim)));
    }
    let mut new_shot = shot.clone();
    new_shot["order"] = json!(order);
    new_shot["description"] = json!(format!("Reverse of {s_name}"));

    let n = normal(u);
    let s = dot(sub(c, x.ground()), n);
    let side = if s.abs() < ON_LINE_M {
        0
    } else {
        s.signum() as i32
    };
    Ok(Proposal {
        message: format!(
            "{}, the reverse of {s_name} in scene {scene}: subjects {}, {}",
            names[0],
            x.said(),
            y.said()
        ),
        ops: vec![spawn(&names[0], at, camera, new_shot)],
        subjects: [x.name().to_string(), y.name().to_string()],
        side,
        line: [mm3(x.ground()), mm3(y.ground())],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lint;

    fn bare(id: u64, name: &str, at: [f32; 3]) -> wt::WorldEntity {
        let mut e = wt::WorldEntity::new(id, name);
        e.transform.position = at;
        e
    }

    fn head(id: u64, name: &str, parent: u64, y: f32) -> wt::WorldEntity {
        let mut e = bare(id, name, [0.0, y, 0.0]).with_shape(wt::Shape::Sphere { radius: 0.12 });
        e.parent = Some(wt::EntityId(parent));
        e
    }

    fn world(entities: Vec<wt::WorldEntity>) -> wt::WorldManifest {
        let mut manifest = wt::WorldManifest::new("test");
        manifest.next_entity_id = entities.iter().map(|e| e.id.0).max().unwrap_or(0) + 1;
        manifest.entities = entities;
        manifest
    }

    /// Part A's stage (contract 1.4, step 2): two people 1.4 m apart, heads
    /// at 1.6 m, and a camera with no shot.
    fn stage() -> wt::WorldManifest {
        let mut ground =
            bare(1, "ground", [0.0; 3]).with_shape(wt::Shape::Plane { x: 20.0, z: 20.0 });
        ground.transform.position = [0.0; 3];
        let mut witness = bare(6, "WITNESS", [0.0, 1.6, -3.0]);
        witness.extra.insert(
            cinema::EXTENSION_NAME.into(),
            json!({"camera": {"focal_length_mm": 35, "aspect_ratio": 2.39, "aim_entity": "MAYA.head"}}),
        );
        world(vec![
            ground,
            bare(2, "MAYA", [-0.7, 0.0, 0.0]),
            head(3, "MAYA.head", 2, 1.6),
            bare(4, "KAI", [0.7, 0.0, 0.0]),
            head(5, "KAI.head", 4, 1.6),
            witness,
        ])
    }

    fn covered(a: &str, b: &str) -> Coverage {
        Coverage {
            a: a.into(),
            b: b.into(),
            scene: "4".into(),
            in_s: 0.0,
            out_s: 6.0,
            side: None,
            time_s: None,
        }
    }

    fn coverage_of(manifest: &wt::WorldManifest, ask: Coverage) -> Proposal {
        propose(manifest, &Ask::Coverage(ask)).expect("coverage")
    }

    fn reverse_of(
        manifest: &wt::WorldManifest,
        camera: &str,
        partner: Option<&str>,
    ) -> Result<Proposal, String> {
        propose(
            manifest,
            &Ask::Reverse(Reverse {
                camera: camera.into(),
                partner: partner.map(Into::into),
            }),
        )
    }

    /// The proposal committed: each spawn as an entity, with the next id.
    /// Names stay names, as the authority would bind them.
    fn applied(manifest: &wt::WorldManifest, proposal: &Proposal) -> wt::WorldManifest {
        let mut out = manifest.clone();
        for op in &proposal.ops {
            let mut entity = op["SpawnEntity"]["entity"].clone();
            entity["id"] = json!(out.next_entity_id);
            out.next_entity_id += 1;
            out.entities
                .push(serde_json::from_value(entity).expect("an entity"));
        }
        out
    }

    fn without(manifest: &wt::WorldManifest, name: &str) -> wt::WorldManifest {
        let mut out = manifest.clone();
        out.entities.retain(|e| e.name.as_str() != name);
        out
    }

    fn entity_json<'a>(proposal: &'a Proposal, name: &str) -> &'a Value {
        proposal
            .ops
            .iter()
            .map(|op| &op["SpawnEntity"]["entity"])
            .find(|e| e["name"] == name)
            .unwrap_or_else(|| panic!("no {name} in {:?}", proposal.ops))
    }

    fn v3(value: &Value) -> V3 {
        let v: Vec<f64> = value
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c.as_f64().unwrap())
            .collect();
        [v[0], v[1], v[2]]
    }

    fn near(actual: V3, expected: V3, tolerance: f64, what: &str) {
        for axis in 0..3 {
            assert!(
                (actual[axis] - expected[axis]).abs() <= tolerance,
                "{what}: {actual:?} is not {expected:?}"
            );
        }
    }

    fn position(proposal: &Proposal, name: &str) -> V3 {
        v3(&entity_json(proposal, name)["transform"]["position"])
    }

    fn camera<'a>(proposal: &'a Proposal, name: &str) -> &'a Value {
        &entity_json(proposal, name)[cinema::EXTENSION_NAME]["camera"]
    }

    fn shot<'a>(proposal: &'a Proposal, name: &str) -> &'a Value {
        &entity_json(proposal, name)[cinema::EXTENSION_NAME]["shot"]
    }

    /// B.1, the frame: 2.39 is wider than the sensor, so the width is the
    /// sensor's and the height is cut.
    #[test]
    fn the_frame_is_the_formats_super_35_cut_to_2_39() {
        let frame = cinema::frame_of(&on_subject(&Subject {
            given: &bare(1, "x", [0.0; 3]),
            aimed: &bare(1, "x", [0.0; 3]),
            at: [0.0; 3],
        }));
        assert!((frame.width_mm - 24.89).abs() < 1e-9, "{frame:?}");
        assert!((frame.height_mm - 10.414226).abs() < 1e-6, "{frame:?}");
        // D_ws for a 1.4 m pair on 24 mm, and D_s on 50 mm.
        let d_ws = 0.7 / (0.5 * frame.width_mm / 48.0);
        assert!((d_ws - 2.699879).abs() < 1e-6, "{d_ws}");
        let d_s = SINGLE_FRAME_M * SINGLE_MM / frame.height_mm;
        assert!((d_s - 2.880675).abs() < 1e-6, "{d_s}");
    }

    /// Part A, step 3: the five shots, every number of B.1.
    #[test]
    fn coverage_of_two_heads_is_the_five_shots_of_b1() {
        let proposal = coverage_of(&stage(), covered("MAYA.head", "KAI.head"));
        let names: Vec<&str> = proposal
            .ops
            .iter()
            .map(|op| op["SpawnEntity"]["entity"]["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["4A", "4B", "4C", "4D", "4E"]);
        let expected = [
            ("4A", 1, "WS", 24.0, [0.0, 1.6, 2.7]),
            ("4B", 2, "OTS", 50.0, [1.5, 1.6, 0.6]),
            ("4C", 3, "OTS", 50.0, [-1.5, 1.6, 0.6]),
            ("4D", 4, "MCU", 50.0, [1.795, 1.6, 1.44]),
            ("4E", 5, "MCU", 50.0, [-1.795, 1.6, 1.44]),
        ];
        for (name, order, size, lens, at) in expected {
            let s = shot(&proposal, name);
            assert_eq!(s["order"], order, "{name}");
            assert_eq!(s["size"], size, "{name}");
            assert_eq!(s["scene"], "4", "{name}");
            assert_eq!(s["in_s"], 0.0, "{name}");
            assert_eq!(s["out_s"], 6.0, "{name}");
            let c = camera(&proposal, name);
            assert_eq!(c["focal_length_mm"], lens, "{name}");
            assert_eq!(c["aspect_ratio"], 2.39, "{name}");
            // Rounded to the millimetre: the printed number is the number.
            assert_eq!(position(&proposal, name), at, "{name}");
            assert_eq!(
                entity_json(&proposal, name)["transform"]["rotation_degrees"],
                json!([0.0, 0.0, 0.0])
            );
        }
        let master = camera(&proposal, "4A");
        assert_eq!(v3(&master["aim"]), [0.0, 1.6, 0.0]);
        assert_eq!(master["focus_distance_m"], 2.7);
        assert!(master.get("aim_entity").is_none() && master.get("focus_entity").is_none());
        for (name, on, aim) in [
            ("4B", "MAYA.head", [-0.7, 1.6, 0.0]),
            ("4D", "MAYA.head", [-0.7, 1.6, 0.0]),
            ("4C", "KAI.head", [0.7, 1.6, 0.0]),
            ("4E", "KAI.head", [0.7, 1.6, 0.0]),
        ] {
            let c = camera(&proposal, name);
            assert_eq!(c["aim_entity"], on, "{name}");
            assert_eq!(c["focus_entity"], on, "{name}");
            assert_eq!(v3(&c["aim"]), aim, "{name}");
        }
        // Named as given: here the heads themselves.
        assert_eq!(
            shot(&proposal, "4A")["description"],
            "Two-shot: MAYA.head and KAI.head"
        );
        assert_eq!(
            shot(&proposal, "4B")["description"],
            "Over KAI.head on MAYA.head"
        );
        assert_eq!(shot(&proposal, "4E")["description"], "Single on KAI.head");
        assert!(
            proposal.message.contains("subjects MAYA.head, KAI.head"),
            "{}",
            proposal.message
        );

        // Again: the same bytes.
        let again = coverage_of(&stage(), covered("MAYA.head", "KAI.head"));
        assert_eq!(again.batch().to_string(), proposal.batch().to_string());
        let said = proposal.to_json();
        assert_eq!(said["subjects"], json!(["MAYA.head", "KAI.head"]));
        assert_eq!(said["side"], 1);
        near(v3(&said["line"]["a"]), [-0.7, 0.0, 0.0], 1e-6, "a'");
        near(v3(&said["line"]["b"]), [0.7, 0.0, 0.0], 1e-6, "b'");
        assert_eq!(said["batch"], proposal.batch());
    }

    /// Part A, step 4: what the timed lint reads of the committed coverage.
    #[test]
    fn the_lint_sees_the_coverage_as_b1_derives_it() {
        let manifest = applied(
            &stage(),
            &coverage_of(&stage(), covered("MAYA.head", "KAI.head")),
        );
        let report = lint::lint_at(&manifest, Some(0.0)).unwrap();
        let six = |v: f64| (v * 1e6).round() / 1e6;
        for (name, forward, focus, aims_at) in [
            ("4A", [0.0, 0.0, -1.0], 2.7, None),
            (
                "4B",
                [-0.964764, 0.0, -0.263117],
                2.280351,
                Some("MAYA.head"),
            ),
            ("4C", [0.964764, 0.0, -0.263117], 2.280351, Some("KAI.head")),
            (
                "4D",
                [-0.866099, 0.0, -0.499873],
                2.880733,
                Some("MAYA.head"),
            ),
            ("4E", [0.866099, 0.0, -0.499873], 2.880733, Some("KAI.head")),
        ] {
            let shot = report.shots.iter().find(|s| s.name == name).unwrap();
            assert_eq!(
                shot.view.forward.map(six).map(|v| v + 0.0),
                forward,
                "{name}"
            );
            assert_eq!(shot.view.focus_distance_m.map(six), Some(focus), "{name}");
            assert_eq!(shot.aims_at.as_deref(), aims_at, "{name}");
        }
        let sees = |name: &str| -> Vec<String> {
            let shot = report.shots.iter().find(|s| s.name == name).unwrap();
            shot.sees.iter().map(|f| f.name.clone()).collect()
        };
        assert!(
            !sees("4D").iter().any(|n| n.starts_with("KAI")),
            "{:?}",
            sees("4D")
        );
        assert!(
            !sees("4E").iter().any(|n| n.starts_with("MAYA")),
            "{:?}",
            sees("4E")
        );
        assert!(report.diagnostics.iter().all(|d| d.code != "line-crossed"));
    }

    /// Part A, steps 5 to 7: the refusals, the reverse that fills a gap, and
    /// the line the lint holds them to.
    #[test]
    fn a_reverse_mirrors_a_shot_and_refuses_one_that_stands_already() {
        let base = stage();
        let covered = applied(&base, &coverage_of(&base, covered("MAYA.head", "KAI.head")));
        let refused = |camera: &str| reverse_of(&covered, camera, None).unwrap_err();
        let said = refused("4D");
        assert!(said.contains("4E") && !said.contains('\n'), "{said}");
        assert!(refused("4B").contains("4C"), "{}", refused("4B"));
        assert!(
            refused("4A").contains("aims at no entity"),
            "{}",
            refused("4A")
        );
        assert!(
            refused("ground").contains("not a camera"),
            "{}",
            refused("ground")
        );
        let said = refused("WITNESS");
        assert!(
            said.contains("WITNESS") && said.contains("no shot"),
            "{said}"
        );

        // 4E deleted: its reverse is 4E again, but for its description.
        let gap = without(&covered, "4E");
        let reverse = reverse_of(&gap, "4D", None).unwrap();
        assert_eq!(reverse.ops.len(), 1);
        let new = entity_json(&reverse, "4E");
        let old = covered_entity_json(&base, "4E");
        assert_eq!(new["transform"], old["transform"]);
        assert_eq!(
            new[cinema::EXTENSION_NAME]["camera"],
            old[cinema::EXTENSION_NAME]["camera"]
        );
        let mut expected_shot = old[cinema::EXTENSION_NAME]["shot"].clone();
        expected_shot["description"] = json!("Reverse of 4D");
        assert_eq!(shot(&reverse, "4E"), &expected_shot);
        assert_eq!(shot(&reverse, "4E")["order"], 5);
        assert_eq!(position(&reverse, "4E"), [-1.795, 1.6, 1.44]);
        assert_eq!(
            reverse.subjects,
            ["MAYA.head".to_string(), "KAI.head".to_string()]
        );

        // 4C moved across the line: exactly the two pairs B.1 names.
        let mut crossed = applied(&gap, &reverse);
        crossed
            .entities
            .iter_mut()
            .find(|e| e.name.as_str() == "4C")
            .unwrap()
            .transform
            .position = [-1.5, 1.6, -0.6];
        let pairs: Vec<Vec<String>> = lint::lint(&crossed)
            .diagnostics
            .iter()
            .filter(|d| d.code == "line-crossed")
            .map(|d| d.entities.clone())
            .collect();
        assert_eq!(pairs, [vec!["4B", "4C"], vec!["4C", "4D"]]);
    }

    fn covered_entity_json(base: &wt::WorldManifest, name: &str) -> Value {
        entity_json(&coverage_of(base, covered("MAYA.head", "KAI.head")), name).clone()
    }

    /// Roots stand for their heads; the descriptions name them as given and
    /// the message says the resolution; an id is read as that entity.
    #[test]
    fn a_figures_root_stands_for_its_head_and_is_named_as_given() {
        let proposal = coverage_of(&stage(), covered("MAYA", "#4"));
        let heads = coverage_of(&stage(), covered("MAYA.head", "KAI.head"));
        for name in ["4A", "4B", "4C", "4D", "4E"] {
            assert_eq!(position(&proposal, name), position(&heads, name), "{name}");
            assert_eq!(camera(&proposal, name), camera(&heads, name), "{name}");
        }
        assert_eq!(camera(&proposal, "4B")["aim_entity"], "MAYA.head");
        assert!(
            proposal
                .message
                .contains("subjects MAYA.head (from MAYA), KAI.head (from KAI)"),
            "{}",
            proposal.message
        );
        for (name, description) in [
            ("4A", "Two-shot: MAYA and KAI"),
            ("4B", "Over KAI on MAYA"),
            ("4C", "Over MAYA on KAI"),
            ("4D", "Single on MAYA"),
            ("4E", "Single on KAI"),
        ] {
            assert_eq!(shot(&proposal, name)["description"], description);
        }
        assert_eq!(
            proposal.subjects,
            ["MAYA.head".to_string(), "KAI.head".to_string()]
        );
    }

    /// Over-the-shoulders and singles stand at their own subject's height,
    /// the master at the mean, aiming at the mean.
    #[test]
    fn subjects_at_different_heights_keep_their_own() {
        let mut manifest = stage();
        manifest
            .entities
            .iter_mut()
            .find(|e| e.name.as_str() == "KAI.head")
            .unwrap()
            .transform
            .position = [0.0, 1.2, 0.0];
        let proposal = coverage_of(&manifest, covered("MAYA", "KAI"));
        assert_eq!(position(&proposal, "4A"), [0.0, 1.4, 2.7]);
        assert_eq!(v3(&camera(&proposal, "4A")["aim"]), [0.0, 1.4, 0.0]);
        assert_eq!(position(&proposal, "4B")[1], 1.6);
        assert_eq!(position(&proposal, "4D")[1], 1.6);
        assert_eq!(position(&proposal, "4C")[1], 1.2);
        assert_eq!(position(&proposal, "4E")[1], 1.2);
        assert_eq!(v3(&camera(&proposal, "4C")["aim"]), [0.7, 1.2, 0.0]);
    }

    fn shot_camera(
        id: u64,
        name: &str,
        at: [f32; 3],
        aim: &str,
        scene: &str,
        order: i64,
    ) -> wt::WorldEntity {
        let mut e = bare(id, name, at);
        e.extra.insert(
            cinema::EXTENSION_NAME.into(),
            json!({"camera": {"focal_length_mm": 50, "aim_entity": aim},
                   "shot": {"scene": scene, "order": order, "in_s": 0, "out_s": 6}}),
        );
        e
    }

    /// The side is the scene's first shot on either figure — any part of
    /// it — else a named camera's; a shot of another scene or another
    /// figure decides nothing.
    #[test]
    fn the_side_is_the_scenes_first_shot_on_either_figure() {
        let mut manifest = stage();
        manifest.entities.push(bare(20, "LEE", [5.0, 0.0, 0.0]));
        // Order 1, but on another figure: it does not decide.
        manifest
            .entities
            .push(shot_camera(21, "XX1", [5.0, 1.6, 3.0], "LEE", "4", 1));
        // Another scene: it does not decide.
        manifest
            .entities
            .push(shot_camera(22, "9Z", [0.0, 1.6, 3.0], "KAI", "9", 1));
        // Order 2, on MAYA (the root, of her figure), below the line.
        manifest
            .entities
            .push(shot_camera(23, "4P", [0.0, 1.6, -2.0], "MAYA", "4", 2));
        // Order 3, above the line: later, so it does not decide.
        manifest
            .entities
            .push(shot_camera(24, "4Q", [0.0, 1.6, 2.0], "KAI.head", "4", 3));
        let proposal = coverage_of(&manifest, covered("MAYA", "KAI"));
        assert_eq!(proposal.side, -1);
        // After the highest letter in use (Q), after the highest order (3).
        assert_eq!(entity_json(&proposal, "4R")["name"], "4R");
        assert_eq!(shot(&proposal, "4R")["order"], 4);
        assert_eq!(position(&proposal, "4R"), [0.0, 1.6, -2.7]);
        assert_eq!(position(&proposal, "4S"), [1.5, 1.6, -0.6]);
        assert_eq!(position(&proposal, "4U"), [1.795, 1.6, -1.44]);

        // A named camera decides instead.
        let named = coverage_of(
            &manifest,
            Coverage {
                side: Some("4Q".into()),
                ..covered("MAYA", "KAI")
            },
        );
        assert_eq!(named.side, 1);
        assert_eq!(position(&named, "4R"), [0.0, 1.6, 2.7]);
        let not_a_camera = propose(
            &manifest,
            &Ask::Coverage(Coverage {
                side: Some("LEE".into()),
                ..covered("MAYA", "KAI")
            }),
        )
        .unwrap_err();
        assert!(not_a_camera.contains("LEE"), "{not_a_camera}");
    }

    /// A deciding shot on the line decides nothing: the call asks for a side.
    #[test]
    fn a_deciding_shot_on_the_line_asks_for_a_side() {
        let mut manifest = stage();
        manifest
            .entities
            .push(shot_camera(23, "4P", [3.0, 1.6, 0.0], "MAYA.head", "4", 1));
        let said = propose(&manifest, &Ask::Coverage(covered("MAYA", "KAI"))).unwrap_err();
        assert!(said.contains("4P") && said.contains("side"), "{said}");
        let given = coverage_of(
            &manifest,
            Coverage {
                side: Some("WITNESS".into()),
                ..covered("MAYA", "KAI")
            },
        );
        assert_eq!(given.side, -1);
        let on_line = propose(
            &manifest,
            &Ask::Coverage(Coverage {
                side: Some("4P".into()),
                ..covered("MAYA", "KAI")
            }),
        )
        .unwrap_err();
        assert!(on_line.contains("4P"), "{on_line}");
    }

    /// The scene, the times, the subjects and the names are refused with one
    /// line each, and a computed name already taken is refused, not skipped.
    #[test]
    fn what_coverage_refuses() {
        let manifest = stage();
        let refused = |ask: Coverage| propose(&manifest, &Ask::Coverage(ask)).unwrap_err();
        for scene in ["4 x", "", "4-1", "4é"] {
            let said = refused(Coverage {
                scene: scene.into(),
                ..covered("MAYA", "KAI")
            });
            assert!(said.contains(SCENE_RULE), "{scene}: {said}");
        }
        let said = refused(covered("MAYA.head", "MAYA"));
        assert_eq!(
            said,
            "MAYA.head and MAYA.head (from MAYA) are parts of one figure (MAYA): name two people"
        );
        let said = refused(covered("MAYA", "NOBODY"));
        assert!(said.contains("NOBODY"), "{said}");
        let said = refused(Coverage {
            in_s: 7.0,
            ..covered("MAYA", "KAI")
        });
        assert!(said.contains("in_s"), "{said}");
        let said = refused(Coverage {
            in_s: -1.0,
            ..covered("MAYA", "KAI")
        });
        assert!(said.contains("in_s"), "{said}");

        let mut near = stage();
        near.entities
            .iter_mut()
            .find(|e| e.name.as_str() == "KAI")
            .unwrap()
            .transform
            .position = [-0.55, 0.0, 0.0];
        let said = propose(&near, &Ask::Coverage(covered("MAYA", "KAI"))).unwrap_err();
        assert!(said.contains("0.2 m"), "{said}");

        // An entity that is no shot holds a name the coverage would take.
        let mut taken = stage();
        taken.entities.push(bare(30, "4C", [9.0, 0.0, 9.0]));
        let said = propose(&taken, &Ask::Coverage(covered("MAYA", "KAI"))).unwrap_err();
        assert!(said.contains("4C") && said.contains("#30"), "{said}");
        for said in [said] {
            assert!(!said.contains('\n'));
        }
    }

    /// Whole millimetres per axis: 1 on two axes is within, 2 on one is not,
    /// and a position off the grid is rounded before it is compared.
    #[test]
    fn within_a_millimetre_is_per_axis_on_the_grid() {
        assert!(within_mm([-1.321, 1.6, 0.087], [-1.322, 1.6, 0.088]));
        assert!(!within_mm([-1.320, 1.6, 0.087], [-1.322, 1.6, 0.087]));
        assert!(within_mm([0.0, 0.0, 0.0], [0.0014, -0.0014, 0.0]));
        assert!(!within_mm([0.0, 0.0, 0.0], [0.0015, 0.0, 0.0]));
        assert!(within_mm(
            [-1.795_f32 as f64, 1.6_f32 as f64, 1.44_f32 as f64],
            [-1.795, 1.6, 1.44]
        ));
    }

    #[test]
    fn letters_run_a_to_z_then_aa() {
        for (index, name) in [
            (1, "A"),
            (5, "E"),
            (26, "Z"),
            (27, "AA"),
            (28, "AB"),
            (52, "AZ"),
            (53, "BA"),
            (703, "AAA"),
        ] {
            assert_eq!(letters(index), name);
            assert_eq!(letter_index(name), Some(index));
        }
        assert_eq!(letter_index(""), None);
        assert_eq!(letter_index("a"), None);
        let mut manifest = stage();
        manifest
            .entities
            .push(shot_camera(30, "4Y", [0.0, 1.6, 3.0], "MAYA", "4", 7));
        let proposal = coverage_of(&manifest, covered("MAYA", "KAI"));
        let names: Vec<&str> = proposal
            .ops
            .iter()
            .map(|op| op["SpawnEntity"]["entity"]["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["4Z", "4AA", "4AB", "4AC", "4AD"]);
        assert_eq!(shot(&proposal, "4Z")["order"], 8);
    }

    /// A given partner is resolved to its head, and named as given nowhere
    /// but the message; with no partner, exactly one must be inferable.
    #[test]
    fn a_reverses_partner_is_given_or_the_one_the_scene_aims_at() {
        let base = stage();
        let covered = applied(&base, &coverage_of(&base, covered("MAYA", "KAI")));
        let gap = without(&without(&covered, "4E"), "4C");
        // 4B is on MAYA; 4D on MAYA; nothing aims at KAI: no partner to infer.
        let said = reverse_of(&gap, "4D", None).unwrap_err();
        assert!(said.contains("partner"), "{said}");
        let given = reverse_of(&gap, "4D", Some("KAI")).unwrap();
        // Letters in use are A, B and D: the next is E, the next order 5.
        assert_eq!(camera(&given, "4E")["aim_entity"], "KAI.head");
        assert_eq!(camera(&given, "4E")["focus_entity"], "KAI.head");
        assert_eq!(shot(&given, "4E")["description"], "Reverse of 4D");
        assert_eq!(shot(&given, "4E")["order"], 5);
        assert!(
            given.message.contains("KAI.head (from KAI)"),
            "{}",
            given.message
        );
        assert_eq!(position(&given, "4E"), [-1.795, 1.6, 1.44]);

        // Two of another figure: ambiguous.
        let mut crowd = gap.clone();
        crowd.entities.push(bare(40, "LEE", [3.0, 0.0, 0.0]));
        crowd
            .entities
            .push(shot_camera(41, "4X", [3.0, 1.6, 3.0], "LEE", "4", 9));
        crowd
            .entities
            .push(shot_camera(42, "4W", [0.7, 1.6, 3.0], "KAI.head", "4", 10));
        let said = reverse_of(&crowd, "4D", None).unwrap_err();
        assert!(
            said.contains("2 subjects") && said.contains("partner"),
            "{said}"
        );

        // A partner of the same figure, or one under 0.2 m away.
        let said = reverse_of(&gap, "4D", Some("MAYA")).unwrap_err();
        assert!(said.contains("one figure"), "{said}");
        let mut close = gap.clone();
        close
            .entities
            .iter_mut()
            .find(|e| e.name.as_str() == "KAI")
            .unwrap()
            .transform
            .position = [-0.6, 0.0, 0.1];
        let said = reverse_of(&close, "4D", Some("KAI")).unwrap_err();
        assert!(said.contains("0.2 m"), "{said}");
    }

    /// A reverse mirrors a camera standing on its own: one with a parent or
    /// a track is refused.
    #[test]
    fn a_reverse_refuses_a_camera_with_a_parent_or_a_track() {
        let base = stage();
        let covered = applied(&base, &coverage_of(&base, covered("MAYA", "KAI")));
        let mut parented = without(&covered, "4E");
        let rig = bare(50, "rig", [0.0; 3]);
        parented.entities.push(rig);
        parented
            .entities
            .iter_mut()
            .find(|e| e.name.as_str() == "4D")
            .unwrap()
            .parent = Some(wt::EntityId(50));
        let said = reverse_of(&parented, "4D", None).unwrap_err();
        assert!(said.contains("parent"), "{said}");
        let mut tracked = without(&covered, "4E");
        let d = tracked
            .entities
            .iter_mut()
            .find(|e| e.name.as_str() == "4D")
            .unwrap();
        d.extra.get_mut(cinema::EXTENSION_NAME).unwrap()["track"] = json!({
            "channels": {"translation": [{"time_s": 0, "value": [1.795, 1.6, 1.44]}]}
        });
        let said = reverse_of(&tracked, "4D", None).unwrap_err();
        assert!(said.contains("track"), "{said}");
    }

    /// On a line along no axis, a reverse lands within 1 mm on every axis of
    /// the shot the coverage made for the partner, and the duplicate is
    /// refused there. On this line the reverse of 4D is [-1.321, 1.6, 0.087]
    /// and 4E is [-1.322, 1.6, 0.088]: 1 mm off on x and z, 1.414 mm apart.
    #[test]
    fn on_a_slanted_line_a_reverse_is_the_coverages_partner_shot_within_a_millimetre() {
        let mut manifest = stage();
        for (name, at) in [("MAYA", [0.31_f32, 0.0, -0.27]), ("KAI", [1.43, 0.0, 0.94])] {
            manifest
                .entities
                .iter_mut()
                .find(|e| e.name.as_str() == name)
                .unwrap()
                .transform
                .position = at;
        }
        let proposal = coverage_of(&manifest, covered("MAYA", "KAI"));
        assert_eq!(position(&proposal, "4E"), [-1.322, 1.6, 0.088]);
        let covered = applied(&manifest, &proposal);
        let gap = without(&covered, "4E");
        assert_eq!(
            position(&reverse_of(&gap, "4D", None).unwrap(), "4E"),
            [-1.321, 1.6, 0.087]
        );
        for (source, partner_shot) in [("4D", "4E"), ("4B", "4C"), ("4E", "4D"), ("4C", "4B")] {
            let said = reverse_of(&covered, source, None).unwrap_err();
            assert!(said.contains(partner_shot), "{source}: {said}");
            let gap = without(&covered, partner_shot);
            let reverse = reverse_of(&gap, source, None).unwrap();
            let made = &reverse.ops[0]["SpawnEntity"]["entity"];
            let at = v3(&made["transform"]["position"]);
            near(at, position(&proposal, partner_shot), 1e-3 + 1e-9, source);
            let aim = v3(&made[cinema::EXTENSION_NAME]["camera"]["aim"]);
            near(
                aim,
                v3(&camera(&proposal, partner_shot)["aim"]),
                1e-3 + 1e-9,
                source,
            );
            assert_eq!(
                made[cinema::EXTENSION_NAME]["camera"]["aim_entity"],
                camera(&proposal, partner_shot)["aim_entity"]
            );
        }
    }

    /// The subjects are read where they stand at the second asked: a track
    /// that walks KAI away moves every camera with him.
    #[test]
    fn subjects_are_read_at_the_second_asked() {
        let mut manifest = stage();
        let kai = manifest
            .entities
            .iter_mut()
            .find(|e| e.name.as_str() == "KAI")
            .unwrap();
        kai.extra.insert(
            cinema::EXTENSION_NAME.into(),
            json!({"track": {"channels": {"translation": [
                {"time_s": 0, "value": [0.7, 0, 0]},
                {"time_s": 2, "value": [2.1, 0, 0]}
            ]}}}),
        );
        let at_zero = coverage_of(&manifest, covered("MAYA", "KAI"));
        assert_eq!(position(&at_zero, "4A"), [0.0, 1.6, 2.7]);
        let at_two = coverage_of(
            &manifest,
            Coverage {
                time_s: Some(2.0),
                ..covered("MAYA", "KAI")
            },
        );
        // d = 2.8: the master stands twice as far, at the new middle.
        assert_eq!(position(&at_two, "4A"), [0.7, 1.6, 5.4]);
        let from_in = coverage_of(
            &manifest,
            Coverage {
                in_s: 2.0,
                out_s: 6.0,
                ..covered("MAYA", "KAI")
            },
        );
        assert_eq!(position(&from_in, "4A"), [0.7, 1.6, 5.4]);
    }

    #[test]
    fn a_proposal_reads_a_world_held_as_json() {
        let world = serde_json::to_value(stage()).unwrap();
        let from_json = propose_json(&world, &Ask::Coverage(covered("MAYA", "KAI"))).unwrap();
        assert_eq!(from_json, coverage_of(&stage(), covered("MAYA", "KAI")));
        assert!(propose_json(&json!([]), &Ask::Coverage(covered("MAYA", "KAI"))).is_err());
    }

    fn set_position(manifest: &mut wt::WorldManifest, name: &str, at: [f32; 3]) {
        manifest
            .entities
            .iter_mut()
            .find(|e| e.name.as_str() == name)
            .unwrap()
            .transform
            .position = at;
    }

    /// With the heads at 1.6 and 1.2 on a line along no axis, each reverse
    /// stands at its partner's height: it is the coverage's partner shot to
    /// 1 mm on every axis, aim included, and so that shot is the duplicate it
    /// refuses.
    #[test]
    fn at_different_heights_a_reverse_is_the_partner_shot_and_its_duplicate_is_refused() {
        let mut manifest = stage();
        set_position(&mut manifest, "MAYA", [0.31, 0.0, -0.27]);
        set_position(&mut manifest, "KAI", [1.43, 0.0, 0.94]);
        set_position(&mut manifest, "KAI.head", [0.0, 1.2, 0.0]);
        let proposal = coverage_of(&manifest, covered("MAYA", "KAI"));
        assert_eq!(position(&proposal, "4C")[1], 1.2);
        assert_eq!(position(&proposal, "4E")[1], 1.2);
        let covered = applied(&manifest, &proposal);
        for (source, partner_shot) in [("4B", "4C"), ("4C", "4B"), ("4D", "4E"), ("4E", "4D")] {
            let said = reverse_of(&covered, source, None).unwrap_err();
            assert!(said.contains(partner_shot), "{source}: {said}");
            let reverse = reverse_of(&without(&covered, partner_shot), source, None).unwrap();
            let made = &reverse.ops[0]["SpawnEntity"]["entity"];
            let at = v3(&made["transform"]["position"]);
            let expected = position(&proposal, partner_shot);
            assert!(
                within_mm(at, expected),
                "{source}: {at:?} against {expected:?}"
            );
            assert_eq!(at[1], expected[1], "{source}: the height is exact");
            let aim = v3(&made[cinema::EXTENSION_NAME]["camera"]["aim"]);
            let partner_aim = v3(&camera(&proposal, partner_shot)["aim"]);
            assert!(within_mm(aim, partner_aim), "{source}: {aim:?}");
        }
    }

    /// A camera raised above its subject stays that far above the partner,
    /// and so does its aim point.
    #[test]
    fn a_reverse_keeps_its_height_above_its_subject() {
        let mut manifest = stage();
        set_position(&mut manifest, "KAI.head", [0.0, 1.2, 0.0]);
        let mut high = shot_camera(30, "4A", [1.795, 1.9, 1.44], "MAYA.head", "4", 1);
        high.extra.get_mut(cinema::EXTENSION_NAME).unwrap()["camera"]["aim"] =
            json!([-0.7, 1.9, 0.0]);
        manifest.entities.push(high);
        let reverse = reverse_of(&manifest, "4A", Some("KAI")).unwrap();
        // 0.3 m above MAYA's head at 1.6 is 0.3 m above KAI's at 1.2.
        assert_eq!(position(&reverse, "4B"), [-1.795, 1.5, 1.44]);
        assert_eq!(v3(&camera(&reverse, "4B")["aim"]), [0.7, 1.5, 0.0]);
    }

    /// A placed copy's part is not an entity of the document: a batch that
    /// names it would be refused, so it is refused as a subject, in a line.
    #[test]
    fn a_placed_copys_part_is_refused_as_a_subject() {
        let manifest: wt::WorldManifest = serde_json::from_value(json!({
            "version": 3,
            "meta": {"name": "placed"},
            "next_entity_id": 10,
            "creations": [{"id": 1, "name": "person", "bbox_half": [0.3, 0.9, 0.3], "parts": [
                {"id": 1, "name": "body", "transform": {"position": [0, 0.85, 0]},
                 "shape": {"Capsule": {"radius": 0.25, "half_length": 0.6}}},
                {"id": 2, "name": "head", "transform": {"position": [0, 1.6, 0]},
                 "shape": {"Sphere": {"radius": 0.12}}}
            ]}],
            "entities": [
                {"id": 3, "name": "MAYA", "instance_of": {"creation": 1},
                 "transform": {"position": [-0.7, 0, 0]}},
                {"id": 4, "name": "KAI", "instance_of": {"creation": 1},
                 "transform": {"position": [0.7, 0, 0]}}
            ]
        }))
        .unwrap();
        let said =
            propose(&manifest, &Ask::Coverage(covered("MAYA/head", "KAI/head"))).unwrap_err();
        assert_eq!(
            said,
            "MAYA/head is a part of a placed copy, not an entity of the document: name an authored entity, such as the copy itself"
        );
        // The copies themselves are authored, and accepted.
        let proposal = coverage_of(&manifest, covered("MAYA", "KAI"));
        assert_eq!(camera(&proposal, "4B")["aim_entity"], "MAYA");
    }

    /// A reverse copies its source's camera block whole: keys the typed
    /// component does not model are kept, and only the aim, the aim entity
    /// and the focus entity on X change.
    #[test]
    fn a_reverse_keeps_every_key_of_its_sources_camera() {
        let base = stage();
        let mut covered = without(
            &applied(&base, &coverage_of(&base, covered("MAYA", "KAI"))),
            "4E",
        );
        let block = covered
            .entities
            .iter_mut()
            .find(|e| e.name.as_str() == "4D")
            .unwrap()
            .extra
            .get_mut(cinema::EXTENSION_NAME)
            .unwrap();
        block["camera"]["lens_note"] = json!("vintage");
        block["camera"]["f_stop"] = json!(2.8);
        block["shot"]["take"] = json!(3);
        let reverse = reverse_of(&covered, "4D", None).unwrap();
        let made = camera(&reverse, "4E");
        assert_eq!(made["lens_note"], "vintage");
        assert_eq!(made["f_stop"], 2.8);
        assert_eq!(made["aim_entity"], "KAI.head");
        assert_eq!(made["focus_entity"], "KAI.head");
        assert_eq!(v3(&made["aim"]), [0.7, 1.6, 0.0]);
        assert_eq!(shot(&reverse, "4E")["take"], 3);
    }

    /// The scene's other shots aiming at KAI and at KAI.head aim at one
    /// subject, as the lint counts them: the partner is KAI's head.
    #[test]
    fn a_root_and_its_head_are_one_partner() {
        let base = stage();
        let mut gap = without(
            &applied(&base, &coverage_of(&base, covered("MAYA", "KAI"))),
            "4E",
        );
        gap.entities
            .push(shot_camera(40, "4F", [0.7, 1.6, 3.0], "KAI", "4", 6));
        let reverse = reverse_of(&gap, "4D", None).unwrap();
        assert_eq!(camera(&reverse, "4G")["aim_entity"], "KAI.head");
        assert_eq!(position(&reverse, "4G"), [-1.795, 1.6, 1.44]);
        // With only the root aimed at, the partner is still its head.
        let root_only = without(&gap, "4C");
        let reverse = reverse_of(&root_only, "4D", None).unwrap();
        assert_eq!(camera(&reverse, "4G")["aim_entity"], "KAI.head");
    }

    /// --in and --out are refused in their own names.
    #[test]
    fn a_bad_time_is_refused_in_its_own_name() {
        let refused = |in_s: f64, out_s: f64| {
            propose(
                &stage(),
                &Ask::Coverage(Coverage {
                    in_s,
                    out_s,
                    ..covered("MAYA", "KAI")
                }),
            )
            .unwrap_err()
        };
        assert_eq!(
            refused(-1.0, 6.0),
            "in_s is a number of seconds, zero or more"
        );
        assert_eq!(
            refused(0.0, f64::NAN),
            "out_s is a number of seconds, zero or more"
        );
    }
}
