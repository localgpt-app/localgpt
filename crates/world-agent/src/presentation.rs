//! A world at one moment.
//!
//! A `.world` moves in two layers, and both are functions of one time. An
//! entity's `ext-cinematography.track` keys its local translation, rotation
//! and scale: OpenWorldFormat's evaluator ([`cinema::sample_world_at`]) is
//! the only track maths there is, and this module calls it. The entity's
//! `behaviors` then run in array order from what the track left, each from
//! what the ones before it left. [`sample_at`] is that composition for a
//! whole document. What it returns is a manifest like any other, so the
//! extension's own `world_origin`, `view_in` and `focus_distance_of` answer
//! for the moment sampled: the lint reads it, and Gen draws it.
//!
//! Nothing here keeps a clock, a frame count or the last answer: the same
//! document and the same time give the same numbers, which is what lets a
//! seek, a reopened package and a second call agree.
//!
//! A behavior that reads another entity — an orbit's `center`, a look-at's
//! `target` — reads where that entity stands at the same moment: its local
//! position once its own track and its own behaviors have run. So a moon
//! follows the planet it circles while the planet circles the sun.
//! Positions are found first, an entity after the ones it reads. An orbit's
//! `center` is read for a position, and so is the `target` of a look-at
//! followed in its list by a spin, a swing or a pulse with a pivot (the only
//! behaviors that move an entity by its rotation; the list as written
//! decides, never the moment). Entities joined round a ring of such
//! readings (two that orbit each other, one that orbits itself) have no
//! first among them: each reads where the others' tracks put them, before
//! any behavior. Every other look-at only turns its entity, so it closes no
//! ring: it faces where its target ends up, whatever ring the two are in
//! and when the target is its own entity, from where its list has taken it
//! so far. None of this looks at the order entities come in, or at any
//! earlier moment.
//!
//! The position read is local: where the entity stands in its own parent's
//! frame. What a behavior writes is in its own entity's parent's frame, so a
//! look-at or an orbit meets its target only when the two share a parent; a
//! camera aims across parents with its `aim_entity`.
//!
//! A behavior is worked in `f64` and written to the format's `f32` at the
//! end, like a track. A component no behavior touches is the track stage's
//! bit for bit: a bob leaves the keyed rotation as it was keyed. A behavior
//! that turns the entity (a spin, a swing, a look-at, a path it faces along)
//! leaves a rotation with no one spelling in Euler degrees, so the degrees
//! reported are one decomposition of it (the Y turn within ±90°).
//!
//! The arithmetic of a behavior is only here: Gen runs every behavior
//! through [`Pose::run`], a world loaded from a folder as much as a live
//! package. Tracks play on a live canvas, in a timed lint and in a timed
//! screenshot: what a live package draws is [`Sampler::shown`], this
//! module's answer with the behaviors a person has hidden left out. A world
//! loaded from a folder, and the exported web viewer, show the authored
//! transform and the behaviors, no track: there Gen's own tick poses each
//! entity, reading a `center` or a `target` where that entity was drawn the
//! frame before.

use std::collections::HashMap;
use std::f64::consts::TAU;

use localgpt_world_types as wt;
use wt::cinematography::{self as cinema, TrackError};
use wt::{BehaviorDef, PathMode, WorldTransform};

type V3 = [f64; 3];

/// A rotation: a unit quaternion, `[x, y, z, w]`.
pub type Rotation = [f64; 4];

const X: V3 = [1.0, 0.0, 0.0];
const Y: V3 = [0.0, 1.0, 0.0];
const Z: V3 = [0.0, 0.0, 1.0];

// ---------------------------------------------------------------------------
// The whole document
// ---------------------------------------------------------------------------

/// `manifest` at `time_s`: every entity's authored local transform, then its
/// track, then its behaviors in array order. Ids, names, parents, components
/// and extension data are as they were; only `transform` differs.
///
/// A behavior that reads another entity (an orbit's `center`, a look-at's
/// `target`) reads that entity's local position as this returns it, and in a
/// ring of position readings its position after the tracks; a look-at that
/// only turns its entity is in no ring (the module's rule).
///
/// The error is a track that does not read, with the pointer to the field,
/// or a time that is not finite: never a quiet authored pose.
pub fn sample_at(
    manifest: &wt::WorldManifest,
    time_s: f64,
) -> Result<wt::WorldManifest, TrackError> {
    let mut sampled = cinema::sample_world_at(manifest, time_s)?;
    let roll = Roll::of(&sampled);
    let cast = Cast::of(
        &roll,
        sampled
            .entities
            .iter()
            .enumerate()
            .filter(|(_, entity)| !entity.behaviors.is_empty())
            .map(|(place, entity)| (place, &entity.behaviors[..])),
    );
    let posed = {
        let entities = &sampled.entities;
        cast.perform(
            &roll,
            time_s,
            &|place| &entities[place].transform,
            &|place| &entities[place].behaviors,
        )
    };
    for (&place, transform) in cast.order.iter().zip(posed) {
        sampled.entities[place].transform = transform;
    }
    Ok(sampled)
}

/// A sampling error as an author reads it: the pointer is rooted at an
/// entity, so the entity is named — `entity "actor" (#2):
/// /ext-cinematography/track/…: …`.
pub fn explain(manifest: &wt::WorldManifest, error: &TrackError) -> String {
    match manifest
        .entities
        .iter()
        .find(|entity| cinema::track_of(entity).is_err())
    {
        Some(entity) => format!("entity \"{}\" (#{}): {error}", entity.name, entity.id.0),
        None => error.to_string(),
    }
}

/// The entities of a document as a reference reaches them: by place, its
/// index in `entities`. Two entities with one id or one name: the first in
/// the document answers, as it does for a camera's `aim_entity`.
#[derive(Debug, Clone, Default)]
struct Roll {
    by_id: HashMap<u64, usize>,
    by_name: HashMap<String, usize>,
}

impl Roll {
    fn of(manifest: &wt::WorldManifest) -> Self {
        let mut roll = Self::default();
        for (place, entity) in manifest.entities.iter().enumerate() {
            roll.by_id.entry(entity.id.0).or_insert(place);
            roll.by_name
                .entry(entity.name.as_str().to_string())
                .or_insert(place);
        }
        roll
    }

    /// The place of the entity a reference names, when the document has it.
    fn place(&self, reference: &wt::EntityRef) -> Option<usize> {
        match reference {
            wt::EntityRef::Id(id) => self.by_id.get(&id.0).copied(),
            wt::EntityRef::Name(name) => self.by_name.get(name.as_str()).copied(),
        }
    }
}

/// How far into a list a look-at is bound: one past the last spin, swing or
/// pulse with a pivot other than the origin, the only behaviors that move an
/// entity by its rotation. A look-at before that index can move its entity
/// through that behavior; one at or after it only turns it. Read from the
/// list as written, never from what a behavior does at some moment, so a
/// look-at is one or the other for good.
fn bound_until(behaviors: &[BehaviorDef]) -> usize {
    behaviors
        .iter()
        .rposition(|behavior| match behavior {
            BehaviorDef::Spin { pivot, .. }
            | BehaviorDef::Swing { pivot, .. }
            | BehaviorDef::Pulse { pivot, .. } => *pivot != [0.0; 3],
            _ => false,
        })
        .map_or(0, |last| last + 1)
}

/// Whether the behavior at `index` is a look-at that only turns its entity:
/// a free look-at, which reads its target where the target ends up.
fn free_look(behaviors: &[BehaviorDef], index: usize) -> bool {
    matches!(behaviors.get(index), Some(BehaviorDef::LookAt { .. }))
        && index >= bound_until(behaviors)
}

/// The entities a list reads for its position: an orbit's `center`, and the
/// `target` of a look-at a later behavior moves the entity by (a bound one).
/// A free look-at's target is no position reference: what the entity faces
/// moves no one, so it closes no ring.
fn position_reads(behaviors: &[BehaviorDef]) -> impl Iterator<Item = &wt::EntityRef> {
    let bound = bound_until(behaviors);
    behaviors
        .iter()
        .enumerate()
        .filter_map(move |(index, behavior)| match behavior {
            BehaviorDef::Orbit { center, .. } => center.as_ref(),
            BehaviorDef::LookAt { target } if index < bound => Some(target),
            _ => None,
        })
}

/// The order a set of entities' behaviors run in: an entity after every one
/// it reads for its position, except those in a ring with it, which it reads
/// at their track stage. Which entities read which depends on the document
/// alone, so a [`Sampler`] works this out once.
#[derive(Debug, Clone, Default)]
struct Cast {
    /// The places of the entities with behaviors, in the order they run.
    order: Vec<usize>,
    /// For each of `order`, the ring it is in: entities that read one
    /// another's position, directly or through others, share one.
    ring: Vec<usize>,
    /// A place to its index in `order`.
    turn: HashMap<usize, usize>,
}

impl Cast {
    /// The cast of `behaving`: each entity's place and the behaviors it runs.
    fn of<'a>(roll: &Roll, behaving: impl IntoIterator<Item = (usize, &'a [BehaviorDef])>) -> Self {
        let behaving: Vec<(usize, &[BehaviorDef])> = behaving.into_iter().collect();
        let node: HashMap<usize, usize> = behaving
            .iter()
            .enumerate()
            .map(|(node, &(place, _))| (place, node))
            .collect();
        // Who reads whose position, among the entities that move by
        // behaviors: one that does not is where its track puts it, whatever
        // the order.
        let edges: Vec<Vec<usize>> = behaving
            .iter()
            .map(|(_, behaviors)| {
                position_reads(behaviors)
                    .filter_map(|reference| node.get(&roll.place(reference)?).copied())
                    .collect()
            })
            .collect();
        let (order, ring) = rings(&edges);
        Self {
            turn: order
                .iter()
                .enumerate()
                .map(|(turn, &node)| (behaving[node].0, turn))
                .collect(),
            ring: order.iter().map(|&node| ring[node]).collect(),
            order: order.into_iter().map(|node| behaving[node].0).collect(),
        }
    }

    /// Every entity of the cast posed at `time_s`, in [`Cast::order`]:
    /// `stage` is where an entity's track puts it (its authored transform,
    /// with none), `behaviors` what it runs.
    ///
    /// Positions first: each entity in turn, reading what it reads for its
    /// position where that entity ends up, or at its track stage within its
    /// ring. No position depends on where a free look-at faces, so every
    /// position is final after that run. Each list with a free look-at then
    /// runs again whole, its free look-ats reading where their targets ended
    /// up (the entity itself too) and every other behavior reading what it
    /// read the first time; its rotation and scale are that second run's.
    fn perform<'a>(
        &self,
        roll: &Roll,
        time_s: f64,
        stage: &dyn Fn(usize) -> &'a WorldTransform,
        behaviors: &dyn Fn(usize) -> &'a [BehaviorDef],
    ) -> Vec<WorldTransform> {
        let mut posed: Vec<WorldTransform> = Vec::with_capacity(self.order.len());
        for (turn, &place) in self.order.iter().enumerate() {
            let list = behaviors(place);
            let transform = behaved(stage(place), list, time_s, &|index, reference| {
                if free_look(list, index) {
                    // It turns on the second run, once every position is known.
                    return None;
                }
                self.read(roll, turn, reference, &posed, stage, false)
            });
            posed.push(transform);
        }
        let again: Vec<(usize, WorldTransform)> = self
            .order
            .iter()
            .enumerate()
            .filter_map(|(turn, &place)| {
                let list = behaviors(place);
                (0..list.len())
                    .any(|index| free_look(list, index))
                    .then(|| {
                        let transform = behaved(stage(place), list, time_s, &|index, reference| {
                            self.read(roll, turn, reference, &posed, stage, free_look(list, index))
                        });
                        (turn, transform)
                    })
            })
            .collect();
        for (turn, transform) in again {
            posed[turn] = transform;
        }
        posed
    }

    /// Where the entity at `turn` reads `reference`: where that entity ends
    /// up when it is outside this one's ring, which the order has posed
    /// already, or when `finished` asks for it (a free look-at, once every
    /// position is known); otherwise, within the ring or for an entity no
    /// behavior moves, where its track puts it.
    fn read<'a>(
        &self,
        roll: &Roll,
        turn: usize,
        reference: &wt::EntityRef,
        posed: &[WorldTransform],
        stage: &dyn Fn(usize) -> &'a WorldTransform,
        finished: bool,
    ) -> Option<[f64; 3]> {
        let read = roll.place(reference)?;
        let at = match self.turn.get(&read) {
            Some(&other) if finished || self.ring[other] != self.ring[turn] => posed.get(other),
            _ => None,
        }
        .unwrap_or_else(|| stage(read));
        Some(at.position.map(f64::from))
    }
}

/// The strongly connected components of a graph, by Tarjan's algorithm
/// without recursion, so a long chain of followers cannot run the stack out.
/// `edges[v]` are the nodes `v` reads. Returns every node in an order where
/// a node comes after every node it reads outside its own component, and
/// each node's component.
fn rings(edges: &[Vec<usize>]) -> (Vec<usize>, Vec<usize>) {
    const UNSEEN: usize = usize::MAX;
    let count = edges.len();
    let mut index = vec![UNSEEN; count];
    let mut low = vec![0; count];
    let mut on_stack = vec![false; count];
    let mut stack = Vec::new();
    let mut ring = vec![UNSEEN; count];
    let mut order = Vec::with_capacity(count);
    let (mut next, mut rings) = (0, 0);
    // The walk's own stack: a node, and the next of its edges to follow.
    let mut walk: Vec<(usize, usize)> = Vec::new();
    for root in 0..count {
        if index[root] != UNSEEN {
            continue;
        }
        index[root] = next;
        low[root] = next;
        next += 1;
        stack.push(root);
        on_stack[root] = true;
        walk.push((root, 0));
        while let Some(&(node, edge)) = walk.last() {
            if let Some(&read) = edges[node].get(edge) {
                if let Some(top) = walk.last_mut() {
                    top.1 += 1;
                }
                if index[read] == UNSEEN {
                    index[read] = next;
                    low[read] = next;
                    next += 1;
                    stack.push(read);
                    on_stack[read] = true;
                    walk.push((read, 0));
                } else if on_stack[read] {
                    low[node] = low[node].min(index[read]);
                }
                continue;
            }
            walk.pop();
            if let Some(&(caller, _)) = walk.last() {
                low[caller] = low[caller].min(low[node]);
            }
            if low[node] == index[node] {
                // A component is closed only once every one it reads is:
                // it joins the order after them.
                while let Some(member) = stack.pop() {
                    on_stack[member] = false;
                    ring[member] = rings;
                    order.push(member);
                    if member == node {
                        break;
                    }
                }
                rings += 1;
            }
        }
    }
    (order, ring)
}

/// `base` after `behaviors`, in array order, at `time_s`, a reference read
/// through `target`, which is told the index of the behavior reading: one
/// list can read one entity two ways. What no behavior touched is `base`'s,
/// bit for bit.
fn behaved(
    base: &WorldTransform,
    behaviors: &[BehaviorDef],
    time_s: f64,
    target: &dyn Fn(usize, &wt::EntityRef) -> Option<[f64; 3]>,
) -> WorldTransform {
    let mut pose = Pose {
        position: base.position.map(f64::from),
        rotation: rotation_of(base.rotation_degrees),
        scale: base.scale.map(f64::from),
    };
    let mut turned = false;
    for (index, behavior) in behaviors.iter().enumerate() {
        turned |= pose.run(behavior, time_s, &|reference| target(index, reference));
    }
    WorldTransform {
        position: pose.position.map(|v| v as f32),
        rotation_degrees: if turned {
            degrees_of(pose.rotation).map(|v| v as f32)
        } else {
            base.rotation_degrees
        },
        scale: pose.scale.map(|v| v as f32),
        visible: base.visible,
    }
}

/// One document sampled again and again: what a renderer holds while a
/// clock runs. Only the entities a track or a behavior moves are worked on,
/// so a world that stands still costs nothing per frame, and an entity
/// nothing moves is never written. [`sample_at`] is the same answer,
/// computed whole.
#[derive(Debug, Clone)]
pub struct Sampler {
    source: wt::WorldManifest,
    sampled: wt::WorldManifest,
    roll: Roll,
    /// The places of the entities with a track — or one that does not read,
    /// which sampling then says.
    tracked: Vec<usize>,
    /// Their track stages at the time last sampled: where each track put
    /// its entity, before any behavior. By place.
    staged: HashMap<usize, WorldTransform>,
    /// The document's behaviors, in the order they run.
    cast: Cast,
    at: Option<f64>,
    /// The tracks the last sample stood an entity at its authored place for,
    /// because they do not read ([`Sampler::drawn_at`]).
    unread: Vec<String>,
}

impl Sampler {
    /// A sampler over `source`. Until [`Sampler::at`] is called, what it
    /// holds is the document as authored.
    pub fn new(source: wt::WorldManifest) -> Self {
        let tracked: Vec<usize> = source
            .entities
            .iter()
            .enumerate()
            .filter(|(_, entity)| !matches!(cinema::track_of(entity), Ok(None)))
            .map(|(place, _)| place)
            .collect();
        let roll = Roll::of(&source);
        let cast = Cast::of(
            &roll,
            source
                .entities
                .iter()
                .enumerate()
                .filter(|(_, entity)| !entity.behaviors.is_empty())
                .map(|(place, entity)| (place, &entity.behaviors[..])),
        );
        let staged = tracked
            .iter()
            .map(|&place| (place, source.entities[place].transform.clone()))
            .collect();
        Self {
            sampled: source.clone(),
            source,
            roll,
            tracked,
            staged,
            cast,
            at: None,
            unread: Vec::new(),
        }
    }

    /// The document being sampled.
    pub fn source(&self) -> &wt::WorldManifest {
        &self.source
    }

    /// The document at the time last sampled.
    pub fn sampled(&self) -> &wt::WorldManifest {
        &self.sampled
    }

    /// The time last sampled.
    pub fn time(&self) -> Option<f64> {
        self.at
    }

    /// The document's entity with this id, as authored.
    pub fn entity(&self, id: u64) -> Option<&wt::WorldEntity> {
        Some(&self.source.entities[*self.roll.by_id.get(&id)?])
    }

    /// Where an entity's track puts it at the time last sampled; its
    /// authored transform, with no track.
    fn stage(&self, place: usize) -> &WorldTransform {
        self.staged
            .get(&place)
            .unwrap_or(&self.source.entities[place].transform)
    }

    /// Whether a track or a behavior of the document moves this entity.
    fn moves(&self, place: usize) -> bool {
        self.staged.contains_key(&place) || self.cast.turn.contains_key(&place)
    }

    /// Sample at `time_s`. `true` when any entity's transform changed. An
    /// error leaves what was sampled before as it was.
    pub fn at(&mut self, time_s: f64) -> Result<bool, TrackError> {
        self.sample(time_s, true).map(|(changed, _)| changed)
    }

    /// Sample at `time_s` as a canvas draws it: an entity whose track does
    /// not read stands where it was authored, its behaviors still running,
    /// and every other entity is what [`Sampler::at`] gives. With `true`
    /// when any entity's transform changed, the tracks that did not read,
    /// each with its entity named as [`explain`] names it. A time that is
    /// not one is still an error. The lint and a timed picture use
    /// [`Sampler::at`], which refuses instead.
    pub fn drawn_at(&mut self, time_s: f64) -> Result<(bool, Vec<String>), TrackError> {
        self.sample(time_s, false)
    }

    fn sample(&mut self, time_s: f64, strict: bool) -> Result<(bool, Vec<String>), TrackError> {
        // The same time again is the same answer, unless an entity stood in
        // for a track that does not read and this asks for a refusal.
        if self.at == Some(time_s) && !(strict && !self.unread.is_empty()) {
            return Ok((false, self.unread.clone()));
        }
        if !time_s.is_finite() {
            // The format's own refusal, word for word.
            return cinema::sample_world_at(&self.source, time_s).map(|_| (false, Vec::new()));
        }
        let mut staged = Vec::with_capacity(self.tracked.len());
        let mut unread = Vec::new();
        for &place in &self.tracked {
            let entity = &self.source.entities[place];
            match cinema::transform_at(entity, time_s) {
                Ok(stage) => staged.push(stage),
                Err(error) if !strict => {
                    unread.push(format!(
                        "entity \"{}\" (#{}): {error}",
                        entity.name, entity.id.0
                    ));
                    staged.push(entity.transform.clone());
                }
                Err(error) => return Err(error),
            }
        }
        self.unread.clone_from(&unread);
        for (&place, stage) in self.tracked.iter().zip(staged) {
            self.staged.insert(place, stage);
        }
        let posed = self
            .cast
            .perform(&self.roll, time_s, &|place| self.stage(place), &|place| {
                &self.source.entities[place].behaviors
            });
        let mut changed = false;
        let mut write = |place: usize, transform: WorldTransform| {
            let held = &mut self.sampled.entities[place].transform;
            if *held != transform {
                *held = transform;
                changed = true;
            }
        };
        for &place in &self.tracked {
            if !self.cast.turn.contains_key(&place) {
                write(place, self.staged[&place].clone());
            }
        }
        for (&place, transform) in self.cast.order.iter().zip(posed) {
            write(place, transform);
        }
        self.at = Some(time_s);
        Ok((changed, unread))
    }

    /// The world at the time last sampled as a renderer shows it when some
    /// entities run other behaviors than the document gives them — a person
    /// has hidden some on a timeline. `instead` holds those entities' ids and
    /// the behaviors they run; one it does not hold runs the document's.
    /// What reads a hidden behavior's entity reads it where it is shown, by
    /// the same rule as [`sample_at`]. Nothing sampled yet: the document as
    /// authored.
    pub fn shown(&self, instead: &HashMap<u64, Vec<BehaviorDef>>) -> Shown<'_> {
        let instead: HashMap<usize, &[BehaviorDef]> = instead
            .iter()
            .filter_map(|(id, behaviors)| {
                let place = *self.roll.by_id.get(id)?;
                (self.source.entities[place].behaviors != *behaviors)
                    .then_some((place, &behaviors[..]))
            })
            .collect();
        let Some(time_s) = self.at.filter(|_| !instead.is_empty()) else {
            return Shown {
                sampler: self,
                moved: None,
            };
        };
        let mut behaving: HashMap<usize, &[BehaviorDef]> = self
            .cast
            .order
            .iter()
            .filter(|place| !instead.contains_key(place))
            .map(|&place| (place, &self.source.entities[place].behaviors[..]))
            .collect();
        behaving.extend(
            instead
                .into_iter()
                .filter(|(_, behaviors)| !behaviors.is_empty()),
        );
        // In the document's order, so that nothing about the answer rests on
        // how a map happens to iterate this frame.
        let mut cast_list: Vec<(usize, &[BehaviorDef])> = behaving
            .iter()
            .map(|(&place, &behaviors)| (place, behaviors))
            .collect();
        cast_list.sort_unstable_by_key(|&(place, _)| place);
        let cast = Cast::of(&self.roll, cast_list);
        let posed = cast.perform(&self.roll, time_s, &|place| self.stage(place), &|place| {
            behaving[&place]
        });
        let mut moved = self.staged.clone();
        moved.extend(cast.order.iter().copied().zip(posed));
        Shown {
            sampler: self,
            moved: Some(moved),
        }
    }
}

/// A [`Sampler`]'s world as a renderer shows it ([`Sampler::shown`]).
#[derive(Debug)]
pub struct Shown<'a> {
    sampler: &'a Sampler,
    /// By place, every entity a track or a shown behavior moves; `None` when
    /// what is shown is the sample itself.
    moved: Option<HashMap<usize, WorldTransform>>,
}

impl Shown<'_> {
    /// Where the document's entity with this id is shown, when the time
    /// moves it: `None` for one that stands where it was authored.
    pub fn transform(&self, id: u64) -> Option<&WorldTransform> {
        let place = *self.sampler.roll.by_id.get(&id)?;
        match &self.moved {
            None => self
                .sampler
                .moves(place)
                .then(|| &self.sampler.sampled.entities[place].transform),
            Some(moved) => moved.get(&place),
        }
    }

    /// The local position of the entity a reference names, as shown: what a
    /// behavior on a scene entity the document does not hold reads.
    pub fn position(&self, reference: &wt::EntityRef) -> Option<[f64; 3]> {
        let place = self.sampler.roll.place(reference)?;
        let transform = match &self.moved {
            None => &self.sampler.sampled.entities[place].transform,
            Some(moved) => moved
                .get(&place)
                .unwrap_or(&self.sampler.source.entities[place].transform),
        };
        Some(transform.position.map(f64::from))
    }
}

// ---------------------------------------------------------------------------
// One entity's behaviors
// ---------------------------------------------------------------------------

/// A local transform while behaviors run over it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    pub position: [f64; 3],
    pub rotation: Rotation,
    pub scale: [f64; 3],
}

impl Pose {
    /// Run one behavior at `time_s` from what the pose holds: the format's
    /// rule (spec/world.md, "Behavior and triggers"). `target` is where
    /// another entity stands, when the behavior reads one.
    ///
    /// `true` when it turned the rotation, so a caller that holds the
    /// rotation in another form knows whether its own still stands.
    pub fn run(
        &mut self,
        behavior: &BehaviorDef,
        time_s: f64,
        target: &dyn Fn(&wt::EntityRef) -> Option<[f64; 3]>,
    ) -> bool {
        let t = time_s;
        match behavior {
            BehaviorDef::Orbit {
                center,
                center_point,
                radius,
                speed,
                axis,
                phase,
                tilt,
            } => {
                // An entity and a point are alternatives: a centre that is
                // gone is the origin, never the point.
                let centre = match center {
                    Some(reference) => target(reference).unwrap_or([0.0; 3]),
                    None => center_point.map_or([0.0; 3], |point| point.map(f64::from)),
                };
                let angle = (f64::from(*speed) * t + f64::from(*phase)).to_radians();
                let axis = unit_or(axis.map(f64::from), Y);
                let (tangent, bitangent) = orthonormal_pair(axis);
                // The tilt turns the orbit's plane about its axis.
                let tilt = f64::from(*tilt).to_radians();
                let tangent = add(
                    scaled(tangent, tilt.cos()),
                    scaled(cross(axis, tangent), tilt.sin()),
                );
                let offset = add(scaled(tangent, angle.cos()), scaled(bitangent, angle.sin()));
                self.position = add(centre, scaled(offset, f64::from(*radius)));
                false
            }
            BehaviorDef::Spin {
                axis,
                speed,
                phase,
                pivot,
            } => {
                // Absolute in time, composed onto what the frame left, about
                // the pivot.
                let axis = unit_or(axis.map(f64::from), Y);
                let angle = (f64::from(*speed) * t + f64::from(*phase)).to_radians();
                let before = self.rotation;
                self.rotation = compose(before, about(axis, angle));
                self.hold_pivot(*pivot, before, self.scale);
                true
            }
            BehaviorDef::Bob {
                axis,
                amplitude,
                frequency,
                phase,
            } => {
                let axis = unit_or(axis.map(f64::from), Y);
                let offset = wave(*frequency, *phase, t) * f64::from(*amplitude);
                self.position = add(self.position, scaled(axis, offset));
                false
            }
            BehaviorDef::LookAt { target: reference } => {
                let Some(at) = target(reference) else {
                    return false;
                };
                let direction = sub(at, self.position);
                // On top of its target there is no way to face.
                if dot(direction, direction) <= 0.0001 {
                    return false;
                }
                self.rotation = facing(direction);
                true
            }
            BehaviorDef::Pulse {
                min_scale,
                max_scale,
                frequency,
                phase,
                pivot,
            } => {
                let (min, max) = (f64::from(*min_scale), f64::from(*max_scale));
                let factor = min + (max - min) * (wave(*frequency, *phase, t) * 0.5 + 0.5);
                let before = self.scale;
                self.scale = scaled(before, factor);
                self.hold_pivot(*pivot, self.rotation, before);
                false
            }
            BehaviorDef::Swing {
                axis,
                amplitude,
                frequency,
                phase,
                pivot,
            } => {
                // A pendulum about the hinge through the pivot.
                let hinge = unit_or(axis.map(f64::from), X);
                let angle = f64::from(*amplitude).to_radians() * wave(*frequency, *phase, t);
                let before = self.rotation;
                self.rotation = compose(before, about(hinge, angle));
                self.hold_pivot(*pivot, before, self.scale);
                true
            }
            BehaviorDef::PathFollow {
                waypoints,
                speed,
                mode,
                orient_to_path,
            } => {
                let Some((position, direction)) =
                    along_path(waypoints, f64::from(*speed) * t, *mode)
                else {
                    return false;
                };
                self.position = position;
                if *orient_to_path && dot(direction, direction) > 0.001 {
                    self.rotation = facing(direction);
                    return true;
                }
                false
            }
            BehaviorDef::Bounce {
                height,
                gravity,
                damping,
                surface_y,
            } => {
                self.position[1] = bounce(
                    f64::from(*height),
                    f64::from(*gravity),
                    f64::from(*damping),
                    f64::from(*surface_y),
                    t,
                );
                false
            }
            // Carried, never run: the entity stands where it was put.
            BehaviorDef::Other(_) => false,
        }
    }

    /// Keep a local point where it stood: the rotation or the scale just
    /// changed from (`rotation`, `scale`) to what the pose holds now, so move
    /// the entity by what that change did to `pivot`, a point in its own
    /// frame before its scale. At the origin nothing moves, and nothing is
    /// written.
    fn hold_pivot(&mut self, pivot: [f32; 3], rotation: Rotation, scale: V3) {
        if pivot == [0.0; 3] {
            return;
        }
        let pivot = pivot.map(f64::from);
        let before = turn(rotation, times(scale, pivot));
        let after = turn(self.rotation, times(self.scale, pivot));
        self.position = add(self.position, sub(before, after));
    }
}

/// `sin(2π × frequency × t + phase)`, the phase in degrees: the wave a bob,
/// a pulse and a swing ride.
fn wave(frequency: f32, phase_degrees: f32, t: f64) -> f64 {
    (TAU * f64::from(frequency) * t + f64::from(phase_degrees).to_radians()).sin()
}

/// Where `distance` along the waypoints is, and which way the path runs
/// there. `None` for a path with no length: fewer than two waypoints, or
/// all of them in one place.
fn along_path(waypoints: &[[f32; 3]], distance: f64, mode: PathMode) -> Option<(V3, V3)> {
    if waypoints.len() < 2 {
        return None;
    }
    let points: Vec<V3> = waypoints.iter().map(|point| point.map(f64::from)).collect();
    let lengths: Vec<f64> = points
        .windows(2)
        .map(|pair| length(sub(pair[1], pair[0])))
        .collect();
    let total: f64 = lengths.iter().sum();
    if total < 0.001 {
        return None;
    }
    let mut remaining = match mode {
        PathMode::Loop => distance % total,
        PathMode::PingPong => {
            let cycle = total * 2.0;
            let at = distance % cycle;
            if at <= total { at } else { cycle - at }
        }
        PathMode::Once => distance.min(total),
    };
    for (index, &segment) in lengths.iter().enumerate() {
        if remaining <= segment {
            let fraction = if segment > 0.001 {
                remaining / segment
            } else {
                0.0
            };
            let (a, b) = (points[index], points[index + 1]);
            return Some((
                add(a, scaled(sub(b, a), fraction)),
                unit_or(sub(b, a), [0.0; 3]),
            ));
        }
        remaining -= segment;
    }
    // The sum of the segments, less each of them, can be a rounding error
    // past the last one: that is the end of the path, not its start. It
    // faces along the last leg that has a length (a repeated last waypoint
    // has none).
    let direction = points
        .windows(2)
        .rev()
        .map(|leg| unit_or(sub(leg[1], leg[0]), [0.0; 3]))
        .find(|direction| *direction != [0.0; 3])
        .unwrap_or([0.0; 3]);
    Some((points[points.len() - 1], direction))
}

/// How high a ball dropped from `height` is `t` seconds on: a parabola per
/// bounce, each losing energy by `damping`, at rest after a hundred or once
/// it barely leaves the surface.
fn bounce(height: f64, gravity: f64, damping: f64, surface_y: f64, t: f64) -> f64 {
    let mut velocity = (2.0 * gravity * height).sqrt();
    let mut remaining = t;
    let mut bounces = 0u32;
    loop {
        if velocity < 0.01 || bounces > 100 {
            return surface_y;
        }
        let duration = 2.0 * velocity / gravity;
        if remaining <= duration {
            break;
        }
        remaining -= duration;
        // Damping is of the energy: its root, of the velocity.
        velocity *= damping.sqrt();
        bounces += 1;
    }
    let y = velocity * remaining - 0.5 * gravity * remaining * remaining;
    surface_y + y.max(0.0)
}

// ---------------------------------------------------------------------------
// Rotations
// ---------------------------------------------------------------------------

/// The format's rotation — intrinsic XYZ Euler degrees, R = Rx·Ry·Rz
/// (spec/world.md, "Conventions") — as a quaternion.
fn rotation_of(degrees: [f32; 3]) -> Rotation {
    let [x, y, z] = degrees.map(|d| f64::from(d).to_radians());
    compose(compose(about(X, x), about(Y, y)), about(Z, z))
}

/// A rotation as the format writes it: intrinsic XYZ Euler degrees, the Y
/// turn within ±90°. Straight up or down that turn, X and Z turn about one
/// axis and all of it is given to X.
fn degrees_of(rotation: Rotation) -> [f64; 3] {
    let [x, y, z, w] = rotation;
    // The matrix of R = Rx·Ry·Rz: its top row is [cy·cz, −cy·sz, sy], and
    // its right column [sy, −sx·cy, cx·cy].
    let m00 = 1.0 - 2.0 * (y * y + z * z);
    let m01 = 2.0 * (x * y - w * z);
    let m02 = 2.0 * (x * z + w * y);
    let m11 = 1.0 - 2.0 * (x * x + z * z);
    let m12 = 2.0 * (y * z - w * x);
    let m21 = 2.0 * (y * z + w * x);
    let m22 = 1.0 - 2.0 * (x * x + y * y);
    // An arc tangent is exact where an arc sine loses half its digits: at
    // the quarter turn a keyed 90° must come back as 90°.
    let cy = m00.hypot(m01);
    let ry = m02.atan2(cy);
    let (rx, rz) = if cy > 1e-9 {
        ((-m12).atan2(m22), (-m01).atan2(m00))
    } else {
        (m21.atan2(m11), 0.0)
    };
    // Adding zero turns a negative zero into zero: `-0.0` is not a number an
    // author wrote.
    [rx, ry, rz].map(|radians| radians.to_degrees() + 0.0)
}

/// `a`, then `b` in the frame `a` leaves: the Hamilton product `a·b`.
fn compose(a: Rotation, b: Rotation) -> Rotation {
    let [ax, ay, az, aw] = a;
    let [bx, by, bz, bw] = b;
    [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]
}

/// `v` turned by `rotation`.
fn turn(rotation: Rotation, v: V3) -> V3 {
    let u = [rotation[0], rotation[1], rotation[2]];
    let uv = cross(u, v);
    add(v, scaled(add(scaled(uv, rotation[3]), cross(u, uv)), 2.0))
}

/// A turn of `radians` about the unit vector `axis`.
fn about(axis: V3, radians: f64) -> Rotation {
    let (sin, cos) = (radians / 2.0).sin_cos();
    [axis[0] * sin, axis[1] * sin, axis[2] * sin, cos]
}

/// Facing along `direction` with +Y up: the entity's own −Z points there,
/// as a camera's and a figure's does. Straight up or down there is no level
/// right, and −Z is taken for it, as Gen's renderer always has.
fn facing(direction: V3) -> Rotation {
    let back = scaled(unit_or(direction, [0.0, 0.0, -1.0]), -1.0);
    let right = unit_or(cross(Y, back), [0.0, 0.0, -1.0]);
    let up = cross(back, right);
    from_axes(right, up, back)
}

/// The rotation that takes X, Y and Z to these three unit vectors, at right
/// angles to one another.
fn from_axes(x: V3, y: V3, z: V3) -> Rotation {
    // The matrix's columns are the axes; `m[row][column]` below.
    let (m00, m10, m20) = (x[0], x[1], x[2]);
    let (m01, m11, m21) = (y[0], y[1], y[2]);
    let (m02, m12, m22) = (z[0], z[1], z[2]);
    // Divide by the largest of the four components, which is never small.
    let trace = m00 + m11 + m22;
    if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [(m21 - m12) / s, (m02 - m20) / s, (m10 - m01) / s, s / 4.0]
    } else if m00 > m11 && m00 > m22 {
        let s = (1.0 + m00 - m11 - m22).sqrt() * 2.0;
        [s / 4.0, (m01 + m10) / s, (m02 + m20) / s, (m21 - m12) / s]
    } else if m11 > m22 {
        let s = (1.0 + m11 - m00 - m22).sqrt() * 2.0;
        [(m01 + m10) / s, s / 4.0, (m12 + m21) / s, (m02 - m20) / s]
    } else {
        let s = (1.0 + m22 - m00 - m11).sqrt() * 2.0;
        [(m02 + m20) / s, (m12 + m21) / s, s / 4.0, (m10 - m01) / s]
    }
}

/// Two unit vectors at right angles to the unit vector `n` and to each
/// other, with no branch and no axis it fails on (Duff et al., "Building an
/// Orthonormal Basis, Revisited", 2017). An orbit starts along the first:
/// about +Y that is +X, turning toward −Z.
fn orthonormal_pair(n: V3) -> (V3, V3) {
    let sign = n[2].signum();
    let a = -1.0 / (sign + n[2]);
    let b = n[0] * n[1] * a;
    (
        [1.0 + sign * n[0] * n[0] * a, sign * b, -sign * n[0]],
        [b, sign + n[1] * n[1] * a, -n[1]],
    )
}

fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scaled(a: V3, k: f64) -> V3 {
    [a[0] * k, a[1] * k, a[2] * k]
}

/// Component by component.
fn times(a: V3, b: V3) -> V3 {
    [a[0] * b[0], a[1] * b[1], a[2] * b[2]]
}

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn length(a: V3) -> f64 {
    dot(a, a).sqrt()
}

/// `v` at length one, or `fallback` when it has no direction.
fn unit_or(v: V3, fallback: V3) -> V3 {
    let recip = length(v).recip();
    if recip.is_finite() && recip > 0.0 {
        scaled(v, recip)
    } else {
        fallback
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wt::cinematography::CameraComponent;

    /// The tracked-dolly scene: an actor root keyed across the floor and round
    /// a half turn, its head parented to it, and a dolly that aims and
    /// focuses on the head while it tracks beside.
    fn staged() -> wt::WorldManifest {
        serde_json::from_value(json!({
            "version": 3,
            "meta": {"name": "staged"},
            "entities": [
                {"id": 2, "name": "actor",
                 "ext-cinematography": {"track": {
                    "clip": {"start_s": 0, "end_s": 4}, "pre": "hold", "post": "hold",
                    "channels": {
                        "translation": [
                            {"time_s": 0, "value": [0, 0, 0]},
                            {"time_s": 2, "value": [2, 0, 0]},
                            {"time_s": 4, "value": [4, 0, 0]}],
                        "rotation": [
                            {"time_s": 0, "value": [0, 0, 0]},
                            {"time_s": 2, "value": [0, 90, 0]},
                            {"time_s": 4, "value": [0, 180, 0]}]
                    }}}},
                {"id": 4, "name": "actor.head", "parent": 2,
                 "transform": {"position": [0, 1.6, 0]}},
                {"id": 5, "name": "dolly", "transform": {"position": [-2, 2, 6]},
                 "ext-cinematography": {
                    "camera": {"focal_length_mm": 35, "aim": [0, 1.6, 0], "aim_entity": 4,
                               "focus_distance_m": 6, "focus_entity": 4},
                    "track": {"clip": {"start_s": 0, "end_s": 4}, "channels": {"translation": [
                        {"time_s": 0, "value": [-2, 2, 6]},
                        {"time_s": 4, "value": [2, 2, 6]}]}}
                 }}
            ]
        }))
        .unwrap()
    }

    fn world(entities: serde_json::Value) -> wt::WorldManifest {
        serde_json::from_value(json!({
            "version": 3, "meta": {"name": "test"}, "entities": entities
        }))
        .unwrap()
    }

    fn entity<'a>(world: &'a wt::WorldManifest, name: &str) -> &'a wt::WorldEntity {
        world
            .entities
            .iter()
            .find(|entity| entity.name.as_str() == name)
            .unwrap_or_else(|| panic!("no entity named {name}"))
    }

    /// The format's conformance tolerance: metres, degrees, scale and unit
    /// vectors.
    const TOLERANCE: f64 = 1e-6;

    fn near(actual: [f64; 3], expected: [f64; 3]) {
        for axis in 0..3 {
            assert!(
                (actual[axis] - expected[axis]).abs() <= TOLERANCE,
                "{actual:?} is not {expected:?}"
            );
        }
    }

    fn local(world: &wt::WorldManifest, name: &str) -> [[f64; 3]; 3] {
        let transform = &entity(world, name).transform;
        [
            transform.position.map(f64::from),
            transform.rotation_degrees.map(f64::from),
            transform.scale.map(f64::from),
        ]
    }

    /// Which way an entity with these degrees faces and where its up is, by
    /// the format's own arithmetic: a camera with no aim looks down its −Z.
    fn frame(transform: &WorldTransform) -> ([f64; 3], [f64; 3]) {
        let mut probe = wt::WorldEntity::new(1, "probe");
        probe.transform = transform.clone();
        let view = cinema::view_of(&probe, &CameraComponent::default());
        (view.forward, view.up)
    }

    #[test]
    fn keyed_translation_rotation_and_scale_land_on_their_keys_and_between_them() {
        let world = staged();
        // Start, middle and end: the keys themselves, as written.
        for (time, x, turn) in [(0.0, 0.0, 0.0), (2.0, 2.0, 90.0), (4.0, 4.0, 180.0)] {
            let sampled = sample_at(&world, time).unwrap();
            let actor = &entity(&sampled, "actor").transform;
            assert_eq!(actor.position, [x, 0.0, 0.0], "at {time}");
            assert_eq!(actor.rotation_degrees, [0.0, turn, 0.0], "at {time}");
            assert_eq!(actor.scale, [1.0; 3], "no scale channel: the base's");
            assert_eq!(
                entity(&sampled, "dolly").transform.position,
                [x - 2.0, 2.0, 6.0]
            );
        }
        // Between keys, linear by default: a quarter of the way to the first.
        let sampled = sample_at(&world, 0.5).unwrap();
        assert_eq!(local(&sampled, "actor")[0], [0.5, 0.0, 0.0]);
        assert_eq!(local(&sampled, "actor")[1], [0.0, 22.5, 0.0]);
        // Past the clip, `hold`: the last key.
        let sampled = sample_at(&world, 9.0).unwrap();
        assert_eq!(local(&sampled, "actor")[0], [4.0, 0.0, 0.0]);
        // What is not a transform is as it was.
        assert_eq!(sampled.entities[0].extra, world.entities[0].extra);
        assert_eq!(sampled.entities[1].parent, world.entities[1].parent);
    }

    #[test]
    fn a_channel_the_track_lacks_keeps_the_authored_value() {
        // Only a rotation is keyed, over a base that is nowhere near the
        // defaults: the position and the scale stay the base's.
        let world = world(json!([{
            "id": 1, "name": "sign",
            "transform": {"position": [3, 1.5, -2], "rotation_degrees": [10, 20, 30], "scale": [2, 0.5, 4]},
            "ext-cinematography": {"track": {"channels": {"rotation": [
                {"time_s": 1, "value": [0, 0, 0]},
                {"time_s": 3, "value": [0, 0, 90]}]}}}
        }]));
        let sampled = sample_at(&world, 2.0).unwrap();
        assert_eq!(
            local(&sampled, "sign"),
            [[3.0, 1.5, -2.0], [0.0, 0.0, 45.0], [2.0, 0.5, 4.0]]
        );
        // `base` before the clip: the track is skipped whole.
        let based = world_with_pre_base();
        let sampled = sample_at(&based, 0.5).unwrap();
        assert_eq!(local(&sampled, "sign")[1], [10.0, 20.0, 30.0]);
    }

    fn world_with_pre_base() -> wt::WorldManifest {
        world(json!([{
            "id": 1, "name": "sign",
            "transform": {"rotation_degrees": [10, 20, 30]},
            "ext-cinematography": {"track": {"pre": "base", "channels": {"rotation": [
                {"time_s": 1, "value": [0, 0, 0]},
                {"time_s": 3, "value": [0, 0, 90]}]}}}
        }]))
    }

    #[test]
    fn the_same_time_gives_the_same_world_whatever_was_asked_before() {
        let mut world = staged();
        world.entities[0].behaviors = vec![BehaviorDef::Bob {
            axis: [0.0, 1.0, 0.0],
            amplitude: 0.25,
            frequency: 0.3,
            phase: 15.0,
        }];
        let first = sample_at(&world, 2.0).unwrap();
        for other in [0.0, 3.7, 1e6, 0.1] {
            sample_at(&world, other).unwrap();
            assert_eq!(sample_at(&world, 2.0).unwrap(), first);
        }
    }

    #[test]
    fn behaviors_run_after_the_track_in_array_order() {
        // A keyed walk, 1 m a second along X.
        let walk = json!({"track": {"channels": {"translation": [
            {"time_s": 0, "value": [0, 1, 0]}, {"time_s": 4, "value": [4, 1, 0]}]}}});
        // A quarter turn of orbit about [10, 0, 0] at radius 2 starts at +X
        // and has come round to −Z; a quarter period of bob is its crest.
        let orbit = json!({"Orbit": {"center_point": [10, 0, 0], "radius": 2, "speed": 90}});
        let bob = json!({"Bob": {"amplitude": 0.5, "frequency": 0.25}});
        let posed = |behaviors: serde_json::Value| {
            let world = world(json!([{
                "id": 1, "name": "walker", "behaviors": behaviors, "ext-cinematography": walk
            }]));
            local(&sample_at(&world, 1.0).unwrap(), "walker")[0]
        };
        // A bob rides the keyed pose: x from the track, y lifted from it.
        near(posed(json!([bob])), [1.0, 1.5, 0.0]);
        // An orbit is absolute: it replaces the keyed position.
        near(posed(json!([orbit])), [10.0, 0.0, -2.0]);
        // Order is the array's: the bob lifts the orbit, or is overwritten.
        near(posed(json!([orbit, bob])), [10.0, 0.5, -2.0]);
        near(posed(json!([bob, orbit])), [10.0, 0.0, -2.0]);
        // A path is absolute too, and no substitute for the keys: at 2 m/s
        // one second is two metres along it.
        let path = json!({"PathFollow": {"waypoints": [[0, 0, 0], [0, 0, 8]], "speed": 2, "mode": "once"}});
        near(posed(json!([path])), [0.0, 0.0, 2.0]);
    }

    #[test]
    fn a_behavior_that_does_not_turn_leaves_the_keyed_rotation_bit_for_bit() {
        let mut world = staged();
        world.entities[0].behaviors = vec![
            BehaviorDef::Bob {
                axis: [0.0, 1.0, 0.0],
                amplitude: 1.0,
                frequency: 0.125,
                phase: 0.0,
            },
            BehaviorDef::Pulse {
                min_scale: 2.0,
                max_scale: 2.0,
                frequency: 1.0,
                phase: 0.0,
                pivot: [0.0; 3],
            },
        ];
        // At two seconds the bob (an eighth of a hertz) is at its crest.
        let sampled = sample_at(&world, 2.0).unwrap();
        let actor = &entity(&sampled, "actor").transform;
        assert_eq!(actor.rotation_degrees, [0.0, 90.0, 0.0]);
        assert_eq!(actor.position, [2.0, 1.0, 0.0]);
        assert_eq!(actor.scale, [2.0; 3]);
    }

    #[test]
    fn a_turning_behavior_composes_onto_the_keyed_rotation() {
        // A quarter turn about its own Y onto a keyed quarter turn about Y
        // is a half turn: the entity faces +Z, upright.
        let mut world = staged();
        world.entities[0].behaviors = vec![BehaviorDef::Spin {
            axis: [0.0, 1.0, 0.0],
            speed: 45.0,
            phase: 0.0,
            pivot: [0.0; 3],
        }];
        let sampled = sample_at(&world, 2.0).unwrap();
        let actor = &entity(&sampled, "actor").transform;
        let (forward, up) = frame(actor);
        near(forward, [0.0, 0.0, 1.0]);
        near(up, [0.0, 1.0, 0.0]);
        assert_eq!(actor.position, [2.0, 0.0, 0.0], "no pivot: nothing moved");

        // About its own Y wherever the base laid that: lying on its back
        // (a quarter turn about X), a quarter spin faces it along −X with
        // its up along +Z.
        let tilted = world_of_one(
            json!({"rotation_degrees": [90, 0, 0]}),
            json!([
                {"Spin": {"axis": [0, 1, 0], "speed": 90}}
            ]),
        );
        let (forward, up) = frame(&entity(&sample_at(&tilted, 1.0).unwrap(), "thing").transform);
        near(forward, [-1.0, 0.0, 0.0]);
        near(up, [0.0, 0.0, 1.0]);
    }

    fn world_of_one(
        transform: serde_json::Value,
        behaviors: serde_json::Value,
    ) -> wt::WorldManifest {
        world(json!([{"id": 1, "name": "thing", "transform": transform, "behaviors": behaviors}]))
    }

    #[test]
    fn a_keyed_quarter_turn_survives_a_spin_of_nothing_as_ninety_degrees() {
        // The pole of the Euler angles, where an arc sine would give back
        // 89.98°: a spin of zero degrees must leave 90° at 90°.
        let mut world = staged();
        world.entities[0].behaviors = vec![BehaviorDef::Spin {
            axis: [0.0, 1.0, 0.0],
            speed: 0.0,
            phase: 0.0,
            pivot: [0.0; 3],
        }];
        let sampled = sample_at(&world, 2.0).unwrap();
        near(local(&sampled, "actor")[1], [0.0, 90.0, 0.0]);
        // And an ordinary angle comes back as itself.
        let turned = world_of_one(
            json!({"rotation_degrees": [10, 20, 30]}),
            json!([
                {"Spin": {"speed": 0}}
            ]),
        );
        near(
            local(&sample_at(&turned, 5.0).unwrap(), "thing")[1],
            [10.0, 20.0, 30.0],
        );
    }

    #[test]
    fn a_spin_about_a_pivot_keeps_the_pivot_where_the_track_put_it() {
        // A blade 2 m tall standing on a hub: a quarter turn about +Z through
        // its base takes its centre from above the hub to its left, and the
        // hub is wherever the track has carried the blade.
        let world = world(json!([{
            "id": 1, "name": "blade",
            "behaviors": [{"Spin": {"axis": [0, 0, 1], "speed": 90, "pivot": [0, -1, 0]}}],
            "ext-cinematography": {"track": {"channels": {"translation": [
                {"time_s": 0, "value": [9, 1.5, 0]}, {"time_s": 2, "value": [11, 1.5, 0]}]}}}
        }]));
        // After one second the track has it at x = 10, hub at [10, 0.5, 0].
        near(
            local(&sample_at(&world, 1.0).unwrap(), "blade")[0],
            [9.0, 0.5, 0.0],
        );
    }

    #[test]
    fn a_path_faces_along_itself_up_a_slope_and_ends_at_its_end() {
        // A 3-4-5 rise: facing along it is a rotation, so the entity's −Z
        // is the path's direction and its up is at right angles to it.
        let climb = json!([{"PathFollow": {
            "waypoints": [[0, 0, 0], [3, 4, 0]], "speed": 1, "mode": "once", "orient_to_path": true
        }}]);
        let world = world_of_one(json!({}), climb);
        let sampled = sample_at(&world, 2.5).unwrap();
        let thing = &entity(&sampled, "thing").transform;
        near(thing.position.map(f64::from), [1.5, 2.0, 0.0]);
        let (forward, up) = frame(thing);
        near(forward, [0.6, 0.8, 0.0]);
        near(up, [-0.8, 0.6, 0.0]);
        // Long after the end it is at the end, not back at the start.
        let done = sample_at(&world, 1e4).unwrap();
        near(local(&done, "thing")[0], [3.0, 4.0, 0.0]);
        // Segments whose lengths do not add exactly: the end all the same.
        let uneven = world_of_one(
            json!({}),
            json!([{"PathFollow": {
                "waypoints": [[0, 0, 0], [0.1, 0, 0], [0.1, 0.2, 0]], "speed": 1, "mode": "once"
            }}]),
        );
        near(
            local(&sample_at(&uneven, 60.0).unwrap(), "thing")[0],
            [f64::from(0.1_f32), f64::from(0.2_f32), 0.0],
        );
    }

    #[test]
    fn a_looping_path_starts_over_and_a_ping_pong_path_comes_back() {
        // Three waypoints, 3 m then 4 m: 7 m a lap, at 1 m/s.
        let path = |mode: &str| {
            world_of_one(
                json!({}),
                json!([{"PathFollow": {
                    "waypoints": [[0, 0, 0], [3, 0, 0], [3, 4, 0]], "speed": 1, "mode": mode
                }}]),
            )
        };
        let at = |world: &wt::WorldManifest, time: f64| {
            local(&sample_at(world, time).unwrap(), "thing")[0]
        };
        let looping = path("loop");
        // 9 m is 2 m into the second lap; 12.5 m is 2.5 m up the second leg.
        near(at(&looping, 9.0), [2.0, 0.0, 0.0]);
        near(at(&looping, 12.5), [3.0, 2.5, 0.0]);
        let ping_pong = path("ping_pong");
        // 9 m is 2 m back from the end; 16 m is 2 m out again; 20 m is 6 m
        // out, 3 m up the second leg.
        near(at(&ping_pong, 9.0), [3.0, 2.0, 0.0]);
        near(at(&ping_pong, 16.0), [2.0, 0.0, 0.0]);
        near(at(&ping_pong, 20.0), [3.0, 3.0, 0.0]);
    }

    #[test]
    fn an_orbit_turns_about_any_axis_with_its_tilt_and_phase() {
        let orbit = |behavior: serde_json::Value| world_of_one(json!({}), json!([behavior]));
        let at = |world: &wt::WorldManifest, time: f64| {
            local(&sample_at(world, time).unwrap(), "thing")[0]
        };
        // About +X from −Z towards +Y, round a point: an eighth of a turn
        // in half a second at 90°/s.
        let sideways = orbit(json!({"Orbit": {
            "center_point": [1, 1, 1], "radius": 2, "speed": 90, "axis": [1, 0, 0]
        }}));
        near(at(&sideways, 0.0), [1.0, 1.0, -1.0]);
        near(
            at(&sideways, 0.5),
            [1.0, 1.0 + 2.0_f64.sqrt(), 1.0 - 2.0_f64.sqrt()],
        );
        near(at(&sideways, 1.0), [1.0, 3.0, 1.0]);
        // About +Y, the start turned 30° about the axis and 90° on: at
        // 135° the offset is cos 135° (cos 30°, 0, −sin 30°) + sin 135°
        // (0, 0, −1), twice over.
        let tilted = orbit(json!({"Orbit": {
            "radius": 2, "speed": 90, "phase": 90, "tilt": 30
        }}));
        let (c, s) = (135.0_f64.to_radians().cos(), 135.0_f64.to_radians().sin());
        let (tc, ts) = (30.0_f64.to_radians().cos(), 30.0_f64.to_radians().sin());
        near(at(&tilted, 0.5), [2.0 * c * tc, 0.0, 2.0 * (-c * ts - s)]);
        // The phase alone: a quarter turn on at 0 s, along −Z.
        near(at(&tilted, 0.0), [0.0, 0.0, -2.0]);
    }

    #[test]
    fn a_keyed_scale_lands_between_its_keys_and_scales_the_children_through_a_turn() {
        // A rig turned a quarter about Z whose scale is keyed, and a lamp
        // on it at (1, 1, 1).
        let world = world(json!([
            {"id": 1, "name": "rig",
             "transform": {"position": [1, 0, 0], "rotation_degrees": [0, 0, 90]},
             "ext-cinematography": {"track": {"channels": {"scale": [
                {"time_s": 0, "value": [1, 1, 0.25]},
                {"time_s": 2, "value": [3, 1, 0.75]}]}}}},
            {"id": 2, "name": "lamp", "parent": 1, "transform": {"position": [1, 1, 1]}}
        ]));
        let sampled = sample_at(&world, 1.0).unwrap();
        let rig = local(&sampled, "rig");
        near(rig[2], [2.0, 1.0, 0.5]);
        // The keyed scale is the only thing changed.
        near(rig[0], [1.0, 0.0, 0.0]);
        near(rig[1], [0.0, 0.0, 90.0]);
        // p = P + R·(S ⊙ p): (2, 1, 0.5) turned a quarter about Z is
        // (−1, 2, 0.5).
        near(
            cinema::world_origin(entity(&sampled, "lamp"), &sampled),
            [0.0, 2.0, 0.5],
        );
    }

    #[test]
    fn a_look_at_faces_its_target_and_does_nothing_on_top_of_it() {
        let world = world(json!([
            {"id": 1, "name": "watcher", "behaviors": [{"LookAt": {"target": 2}}]},
            {"id": 2, "name": "lamp", "transform": {"position": [5, 0, 0]}},
            {"id": 3, "name": "idle", "transform": {"position": [5, 0, 0], "rotation_degrees": [0, 30, 0]},
             "behaviors": [{"LookAt": {"target": "lamp"}}]}
        ]));
        let sampled = sample_at(&world, 0.0).unwrap();
        // Its −Z toward +X is a quarter turn about Y, clockwise from above.
        near(local(&sampled, "watcher")[1], [0.0, -90.0, 0.0]);
        assert_eq!(
            entity(&sampled, "idle").transform.rotation_degrees,
            [0.0, 30.0, 0.0]
        );
    }

    #[test]
    fn an_origin_composes_through_a_parent_that_moves_turns_and_scales() {
        let mut world = staged();
        world.entities[0].transform.scale = [2.0; 3];
        world.entities.push(
            serde_json::from_value(json!({
                "id": 6, "name": "actor.hand", "parent": 2, "transform": {"position": [1, 0, 0]}
            }))
            .unwrap(),
        );
        for (time, head, hand) in [
            // p = P + R·(S ⊙ p): unturned, the hand is 2 m along +X.
            (0.0, [0.0, 3.2, 0.0], [2.0, 0.0, 0.0]),
            // A quarter turn about Y carries +X to −Z.
            (2.0, [2.0, 3.2, 0.0], [2.0, 0.0, -2.0]),
            // A half turn carries it to −X.
            (4.0, [4.0, 3.2, 0.0], [2.0, 0.0, 0.0]),
        ] {
            let sampled = sample_at(&world, time).unwrap();
            near(
                cinema::world_origin(entity(&sampled, "actor.head"), &sampled),
                head,
            );
            near(
                cinema::world_origin(entity(&sampled, "actor.hand"), &sampled),
                hand,
            );
            // The children's own transforms are untouched.
            assert_eq!(
                entity(&sampled, "actor.hand").transform,
                world.entities[3].transform
            );
        }
    }

    #[test]
    fn a_moving_camera_aims_and_focuses_on_a_moving_target_at_one_time() {
        let world = staged();
        // The head is always 2 m along X from the dolly, 0.4 below, 6 ahead:
        // √(4 + 0.16 + 36) = √40.16.
        let distance = 40.16_f64.sqrt();
        for (time, dolly_x) in [(0.0, -2.0), (2.0, 0.0), (4.0, 2.0)] {
            let sampled = sample_at(&world, time).unwrap();
            let dolly = entity(&sampled, "dolly");
            let camera = CameraComponent::of(dolly).unwrap();
            let view = cinema::view_in(dolly, &camera, &sampled);
            near(view.position, [dolly_x, 2.0, 6.0]);
            // The living aim entity wins over the fixed `aim` point.
            near(
                view.forward,
                [2.0 / distance, -0.4 / distance, -6.0 / distance],
            );
            let focus = cinema::focus_distance_of(dolly, &camera, &sampled).unwrap();
            assert!((focus - distance).abs() <= TOLERANCE, "{focus}");
        }
        // With the head gone the fixed point and the fixed distance apply.
        let mut headless = world.clone();
        headless.entities.remove(1);
        let sampled = sample_at(&headless, 2.0).unwrap();
        let dolly = entity(&sampled, "dolly");
        let camera = CameraComponent::of(dolly).unwrap();
        let to_aim = (0.16_f64 + 36.0).sqrt();
        near(
            cinema::view_in(dolly, &camera, &sampled).forward,
            [0.0, -0.4 / to_aim, -6.0 / to_aim],
        );
        assert_eq!(
            cinema::focus_distance_of(dolly, &camera, &sampled),
            Some(6.0)
        );
    }

    #[test]
    fn a_centre_is_where_its_entity_stands_once_its_own_track_and_behaviors_have_run() {
        // The moon orbits a planet that is keyed along X and bobs: the
        // centre is where the bob has lifted it, whichever of the two comes
        // first in the document.
        let planet = json!({
            "id": 1, "name": "planet",
            "behaviors": [{"Bob": {"amplitude": 1, "frequency": 0.125}}],
            "ext-cinematography": {"track": {"channels": {"translation": [
                {"time_s": 0, "value": [0, 0, 0]}, {"time_s": 4, "value": [4, 0, 0]}]}}}
        });
        let moon = json!({
            "id": 2, "name": "moon",
            "behaviors": [{"Orbit": {"center": 1, "radius": 1, "speed": 0}}]
        });
        for entities in [json!([planet, moon]), json!([moon, planet])] {
            let sampled = sample_at(&world(entities), 2.0).unwrap();
            // Two seconds into an eighth of a hertz is the bob's crest.
            near(local(&sampled, "planet")[0], [2.0, 1.0, 0.0]);
            near(local(&sampled, "moon")[0], [3.0, 1.0, 0.0]);
        }
        // A reference by name means the same entity as one by id.
        let named = json!({
            "id": 2, "name": "moon",
            "behaviors": [{"Orbit": {"center": "planet", "radius": 1, "speed": 0}}]
        });
        let sampled = sample_at(&world(json!([planet, named])), 2.0).unwrap();
        near(local(&sampled, "moon")[0], [3.0, 1.0, 0.0]);
        // A centre that is gone is the origin.
        let lost = json!({
            "id": 2, "name": "moon",
            "behaviors": [{"Orbit": {"center": 9, "center_point": [7, 7, 7], "radius": 1, "speed": 0}}]
        });
        let sampled = sample_at(&world(json!([lost])), 2.0).unwrap();
        near(local(&sampled, "moon")[0], [1.0, 0.0, 0.0]);
    }

    /// A sun, a planet that circles it a quarter turn a second, and a moon
    /// that stands a metre along +X from the planet.
    fn orrery() -> [serde_json::Value; 3] {
        [
            json!({"id": 1, "name": "sun"}),
            json!({"id": 2, "name": "planet", "transform": {"position": [5, 0, 0]},
                   "behaviors": [{"Orbit": {"center": "sun", "radius": 5, "speed": 90}}]}),
            json!({"id": 3, "name": "moon",
                   "behaviors": [{"Orbit": {"center": 2, "radius": 1, "speed": 0}}]}),
        ]
    }

    #[test]
    fn a_moon_follows_its_planet_round_the_sun() {
        let [sun, planet, moon] = orrery();
        for entities in [
            json!([sun, planet, moon]),
            json!([moon, planet, sun]),
            json!([planet, moon, sun]),
        ] {
            let world = world(entities);
            // An orbit about +Y starts along +X and turns toward −Z: a
            // quarter turn has the planet at −Z, a half turn at −X.
            for (time, planet) in [
                (0.0, [5.0, 0.0, 0.0]),
                (1.0, [0.0, 0.0, -5.0]),
                (2.0, [-5.0, 0.0, 0.0]),
            ] {
                let sampled = sample_at(&world, time).unwrap();
                near(local(&sampled, "planet")[0], planet);
                near(local(&sampled, "moon")[0], add(planet, X));
            }
        }
    }

    #[test]
    fn a_look_at_follows_an_entity_that_orbits() {
        // The format's behaviors scene has this: a watcher that turns to an
        // orbiter, which circles a hub at the watcher's feet.
        let world = world(json!([
            {"id": 1, "name": "watcher", "behaviors": [{"LookAt": {"target": "orbiter"}}]},
            {"id": 2, "name": "orbiter", "transform": {"position": [3, 0, 0]},
             "behaviors": [{"Orbit": {"center": "hub", "radius": 3, "speed": 90}}]},
            {"id": 3, "name": "hub"}
        ]));
        for (time, toward) in [(0.0, X), (1.0, [0.0, 0.0, -1.0]), (2.0, [-1.0, 0.0, 0.0])] {
            let sampled = sample_at(&world, time).unwrap();
            let (forward, up) = frame(&entity(&sampled, "watcher").transform);
            near(forward, toward);
            near(up, Y);
        }
    }

    #[test]
    fn entities_that_read_one_another_read_where_their_tracks_put_them() {
        // `a` circles `b` and `b` circles `a`, a ring with no first: each
        // reads the other's track stage. `c`, outside the ring, reads `a`
        // where it ends up; `d` circles itself, a ring of one, about where
        // it was authored.
        let a = json!({"id": 1, "name": "a",
            "behaviors": [{"Orbit": {"center": "b", "radius": 1, "speed": 0}}],
            "ext-cinematography": {"track": {"channels": {"translation": [
                {"time_s": 0, "value": [10, 0, 0]}, {"time_s": 4, "value": [14, 0, 0]}]}}}});
        let b = json!({"id": 2, "name": "b", "transform": {"position": [0, 5, 0]},
            "behaviors": [{"Orbit": {"center": 1, "radius": 2, "speed": 0}}]});
        let c = json!({"id": 3, "name": "c",
            "behaviors": [{"Orbit": {"center": "a", "radius": 0.5, "speed": 0}}]});
        let d = json!({"id": 4, "name": "d", "transform": {"position": [3, 0, 0]},
            "behaviors": [{"Orbit": {"center": 4, "radius": 1, "speed": 0}}]});
        for entities in [
            json!([a, b, c, d]),
            json!([d, c, b, a]),
            json!([b, c, a, d]),
        ] {
            let sampled = sample_at(&world(entities), 2.0).unwrap();
            // Two seconds along, the keys have `a` at [12, 0, 0].
            near(local(&sampled, "a")[0], [1.0, 5.0, 0.0]);
            near(local(&sampled, "b")[0], [14.0, 0.0, 0.0]);
            near(local(&sampled, "c")[0], [1.5, 5.0, 0.0]);
            near(local(&sampled, "d")[0], [4.0, 0.0, 0.0]);
        }
    }

    /// A scene as written, back to front, and turned round by one: the
    /// answer must not rest on the order the entities come in.
    fn in_three_orders(entities: &[serde_json::Value]) -> Vec<wt::WorldManifest> {
        let mut reversed = entities.to_vec();
        reversed.reverse();
        let mut turned = entities.to_vec();
        turned.rotate_left(1);
        [entities.to_vec(), reversed, turned]
            .into_iter()
            .map(|entities| world(json!(entities)))
            .collect()
    }

    fn facing_of(world: &wt::WorldManifest, name: &str) -> [f64; 3] {
        frame(&entity(world, name).transform).0
    }

    fn unit(v: [f64; 3]) -> [f64; 3] {
        unit_or(v, [0.0; 3])
    }

    /// A guard who watches the drone that circles them: the drone reads the
    /// guard's position, the guard only turns to the drone.
    fn guard_and_drone() -> [serde_json::Value; 2] {
        [
            json!({"id": 1, "name": "guard", "behaviors": [{"LookAt": {"target": "drone"}}]}),
            json!({"id": 2, "name": "drone", "transform": {"position": [3, 0, 0]},
                   "behaviors": [{"Orbit": {"center": "guard", "radius": 3, "speed": 90}}]}),
        ]
    }

    #[test]
    fn a_look_at_turns_to_what_circles_it() {
        for world in in_three_orders(&guard_and_drone()) {
            for (time, drone) in [
                (0.0, [3.0, 0.0, 0.0]),
                (1.0, [0.0, 0.0, -3.0]),
                (2.0, [-3.0, 0.0, 0.0]),
            ] {
                let sampled = sample_at(&world, time).unwrap();
                near(local(&sampled, "drone")[0], drone);
                near(facing_of(&sampled, "guard"), unit(drone));
            }
        }
    }

    #[test]
    fn two_walkers_who_look_at_each_other_turn_as_they_pass() {
        // `a` walks up +Z from the origin, `b` along −X from [5, 0, 0], a
        // metre a second each: the bearing between them swings round.
        let walkers = [
            json!({"id": 1, "name": "a", "behaviors": [
                {"PathFollow": {"waypoints": [[0, 0, 0], [0, 0, 10]], "speed": 1, "mode": "once"}},
                {"LookAt": {"target": "b"}}]}),
            json!({"id": 2, "name": "b", "behaviors": [
                {"PathFollow": {"waypoints": [[5, 0, 0], [-5, 0, 0]], "speed": 1, "mode": "once"}},
                {"LookAt": {"target": "a"}}]}),
        ];
        for world in in_three_orders(&walkers) {
            for time in [0.0, 2.0, 5.0] {
                let sampled = sample_at(&world, time).unwrap();
                let (a, b) = ([0.0, 0.0, time], [5.0 - time, 0.0, 0.0]);
                near(local(&sampled, "a")[0], a);
                near(local(&sampled, "b")[0], b);
                near(facing_of(&sampled, "a"), unit(sub(b, a)));
                near(facing_of(&sampled, "b"), unit(sub(a, b)));
            }
        }
    }

    #[test]
    fn a_ring_that_passes_through_a_look_at_is_no_ring() {
        // The guard watches the drone, the drone circles the hub, the hub
        // watches the guard. Only the orbit reads a position, so nothing
        // reads anything at its track stage: everything follows.
        let scene = [
            json!({"id": 1, "name": "guard", "behaviors": [{"LookAt": {"target": "drone"}}]}),
            json!({"id": 2, "name": "drone", "transform": {"position": [0, 0, -2]},
                   "behaviors": [{"Orbit": {"center": "hub", "radius": 3, "speed": 90}}]}),
            json!({"id": 3, "name": "hub", "transform": {"position": [3, 0, 4]},
                   "behaviors": [{"LookAt": {"target": "guard"}}]}),
        ];
        for world in in_three_orders(&scene) {
            for (time, drone) in [(0.0, [6.0, 0.0, 4.0]), (1.0, [3.0, 0.0, 1.0])] {
                let sampled = sample_at(&world, time).unwrap();
                near(local(&sampled, "drone")[0], drone);
                near(facing_of(&sampled, "guard"), unit(drone));
                near(facing_of(&sampled, "hub"), [-0.6, 0.0, -0.8]);
            }
        }
    }

    #[test]
    fn a_look_at_a_pivoted_turn_moves_by_stays_in_its_ring() {
        // The spin after the look-at moves the guard by the look-at's facing,
        // so the guard's position reads the drone's, and the drone's reads
        // the guard's: a ring, where each reads the other's track stage.
        let [_, drone] = guard_and_drone();
        let guard = json!({"id": 1, "name": "guard", "behaviors": [
            {"LookAt": {"target": "drone"}},
            {"Spin": {"axis": [0, 1, 0], "speed": 0, "pivot": [0, 0, -1]}}]});
        for world in in_three_orders(&[guard, drone]) {
            let sampled = sample_at(&world, 1.0).unwrap();
            near(local(&sampled, "drone")[0], [0.0, 0.0, -3.0]);
            near(facing_of(&sampled, "guard"), X);
        }
    }

    #[test]
    fn a_look_at_reads_where_its_target_ends_up_inside_a_ring_of_orbits() {
        // `a` and `b` circle each other, each about the other's track stage;
        // `a` also looks at `b`, and that look reads where `b` is drawn.
        let a = json!({"id": 1, "name": "a",
            "behaviors": [{"Orbit": {"center": "b", "radius": 1, "speed": 0}},
                          {"LookAt": {"target": "b"}}],
            "ext-cinematography": {"track": {"channels": {"translation": [
                {"time_s": 0, "value": [10, 0, 0]}, {"time_s": 4, "value": [14, 0, 0]}]}}}});
        let b = json!({"id": 2, "name": "b", "transform": {"position": [0, 5, 0]},
            "behaviors": [{"Orbit": {"center": "a", "radius": 2, "speed": 0}}]});
        for world in in_three_orders(&[a, b]) {
            let sampled = sample_at(&world, 0.0).unwrap();
            near(local(&sampled, "a")[0], [1.0, 5.0, 0.0]);
            near(local(&sampled, "b")[0], [12.0, 0.0, 0.0]);
            let facing = facing_of(&sampled, "a");
            near(facing, unit([11.0, -5.0, 0.0]));
            assert!((facing[0] - 0.9104).abs() < 1e-4 && (facing[1] + 0.4138).abs() < 1e-4);
        }
    }

    #[test]
    fn a_look_at_its_own_entity_faces_where_the_list_takes_it() {
        // Two metres out, turned 30°, bobbing a metre at an eighth of a
        // hertz: the crest at 2 s, the trough at 6 s. Looking at itself
        // before the bob, it faces where the bob takes it; after the bob,
        // it is already there and does not turn.
        let before = json!({"id": 1, "name": "before",
            "transform": {"position": [2, 0, 0], "rotation_degrees": [0, 30, 0]},
            "behaviors": [{"LookAt": {"target": "before"}},
                          {"Bob": {"axis": [0, 1, 0], "amplitude": 1, "frequency": 0.125}}]});
        let after = json!({"id": 2, "name": "after",
            "transform": {"position": [2, 0, 0], "rotation_degrees": [0, 30, 0]},
            "behaviors": [{"Bob": {"axis": [0, 1, 0], "amplitude": 1, "frequency": 0.125}},
                          {"LookAt": {"target": 2}}]});
        for world in in_three_orders(&[before, after]) {
            let crest = sample_at(&world, 2.0).unwrap();
            near(facing_of(&crest, "before"), Y);
            near(local(&crest, "after")[0], [2.0, 1.0, 0.0]);
            assert_eq!(
                entity(&crest, "after").transform.rotation_degrees,
                [0.0, 30.0, 0.0]
            );
            let trough = sample_at(&world, 6.0).unwrap();
            near(facing_of(&trough, "before"), [0.0, -1.0, 0.0]);
            // At rest, on top of itself: no way to face, no turn.
            let rest = sample_at(&world, 0.0).unwrap();
            assert_eq!(
                entity(&rest, "before").transform.rotation_degrees,
                [0.0, 30.0, 0.0]
            );
        }
    }

    #[test]
    fn one_list_reads_one_entity_two_ways() {
        // `[LookAt T, Spin{pivot}, LookAt T]`: the first look-at moves the
        // looker through the pivoted spin, so it reads T's track stage, in
        // their ring; the last only turns, so it reads where T is drawn.
        let looker = json!({"id": 1, "name": "looker", "behaviors": [
            {"LookAt": {"target": "t"}},
            {"Spin": {"axis": [0, 1, 0], "speed": 90, "pivot": [0, 0, -1]}},
            {"LookAt": {"target": "t"}}]});
        let t = json!({"id": 2, "name": "t", "transform": {"position": [3, 0, 0]},
            "behaviors": [{"Orbit": {"center": "looker", "radius": 3, "speed": 90}}]});
        for world in in_three_orders(&[looker, t]) {
            let sampled = sample_at(&world, 1.0).unwrap();
            // T circles the looker's track stage, the origin.
            near(local(&sampled, "t")[0], [0.0, 0.0, -3.0]);
            // Facing +X (T's stage), a quarter spin about [0, 0, −1] moves
            // the looker from +X to −Z of it: [1, 0, 1].
            near(local(&sampled, "looker")[0], [1.0, 0.0, 1.0]);
            near(facing_of(&sampled, "looker"), unit([-1.0, 0.0, -4.0]));
        }
    }

    #[test]
    fn hiding_an_unrelated_behavior_draws_the_guard_and_drone_as_sampled() {
        let [guard, drone] = guard_and_drone();
        let beacon = json!({"id": 3, "name": "beacon",
            "behaviors": [{"Spin": {"axis": [0, 1, 0], "speed": 45}}]});
        let world = world(json!([guard, drone, beacon]));
        let mut sampler = Sampler::new(world.clone());
        for time in [1.0, 2.0] {
            sampler.at(time).unwrap();
            let sampled = sample_at(&world, time).unwrap();
            // A map's order changes from call to call: many calls, one answer.
            for _ in 0..40 {
                let shown = sampler.shown(&HashMap::from([(3, Vec::new())]));
                for id in [1, 2] {
                    assert_eq!(
                        shown.transform(id),
                        Some(&entity_by_id(&sampled, id).transform),
                        "#{id} at {time}"
                    );
                }
                assert_eq!(shown.transform(3), None, "the beacon's spin is hidden");
            }
        }
    }

    #[test]
    fn hiding_a_pivoted_turn_frees_the_look_at_before_it_where_it_is_drawn() {
        // In the document the guard's look-at is bound: a spin about a pivot
        // follows it, so the guard and the drone that circles the guard are a
        // ring, and the drone circles the guard's track stage. With the spin
        // hidden the list drawn is [Bob, LookAt]: the look-at only turns the
        // guard, nothing is a ring, the drone circles the guard where the bob
        // has lifted it, and the guard faces the drone where it is drawn. A
        // look-at is bound or free by the list that is drawn.
        let guard = json!({"id": 1, "name": "guard", "behaviors": [
            {"Bob": {"amplitude": 1, "frequency": 0.125}},
            {"LookAt": {"target": "drone"}},
            {"Spin": {"axis": [0, 1, 0], "speed": 90, "pivot": [0, 0, -1]}}]});
        let drone = json!({"id": 2, "name": "drone", "transform": {"position": [3, 0, 0]},
            "behaviors": [{"Orbit": {"center": "guard", "radius": 3, "speed": 90}}]});
        for world in in_three_orders(&[guard, drone]) {
            let mut sampler = Sampler::new(world.clone());
            // Two seconds: the bob's crest, and half a turn of the drone.
            sampler.at(2.0).unwrap();
            // As sampled, the ring: the drone circles the guard's track stage.
            near(local(sampler.sampled(), "drone")[0], [-3.0, 0.0, 0.0]);
            let mut drawn = entity(&world, "guard").behaviors.clone();
            drawn.truncate(2);
            let shown = sampler.shown(&HashMap::from([(1, drawn)]));
            let guard = shown.transform(1).unwrap();
            near(guard.position.map(f64::from), [0.0, 1.0, 0.0]);
            near(
                shown.transform(2).unwrap().position.map(f64::from),
                [-3.0, 1.0, 0.0],
            );
            near(frame(guard).0, [-1.0, 0.0, 0.0]);
        }
    }

    #[test]
    fn only_a_later_turn_about_a_pivot_binds_a_look_at() {
        // The guard bobs, then looks at the drone; the drone circles the guard,
        // half a turn at two seconds, when the bob is at its crest. A look-at
        // that only turns the guard closes no ring: the drone circles the guard
        // where the bob has lifted it. A spin, a swing or a pulse about a pivot,
        // later in the list, binds the look-at: the two are a ring, and the
        // drone circles the guard's track stage.
        let bob = json!({"Bob": {"amplitude": 1, "frequency": 0.125}});
        let look = json!({"LookAt": {"target": "drone"}});
        let pivot = json!([0, 0, -1]);
        let free = [
            json!([bob, look]),
            json!([bob, look, {"Spin": {"speed": 90}}]),
            json!([bob, look, {"Swing": {"amplitude": 30, "frequency": 1}}]),
            json!([bob, look, {"Pulse": {"min_scale": 1, "max_scale": 2, "frequency": 1}}]),
            // A turn about a pivot before the look-at is not moved by it.
            json!([bob, {"Spin": {"speed": 0, "pivot": pivot}}, look]),
        ];
        let bound = [
            json!([bob, look, {"Spin": {"speed": 90, "pivot": pivot}}]),
            json!([bob, look, {"Swing": {"amplitude": 30, "frequency": 1, "pivot": pivot}}]),
            json!([bob, look,
                   {"Pulse": {"min_scale": 1, "max_scale": 2, "frequency": 1, "pivot": pivot}}]),
            // The last such turn decides, not the first.
            json!([bob, {"Spin": {"speed": 0, "pivot": pivot}}, look,
                   {"Swing": {"amplitude": 30, "frequency": 1, "pivot": pivot}}]),
        ];
        let [_, drone] = guard_and_drone();
        let drone_at = |behaviors: &serde_json::Value| -> Vec<[f64; 3]> {
            let guard = json!({"id": 1, "name": "guard", "behaviors": behaviors});
            in_three_orders(&[guard, drone.clone()])
                .iter()
                .map(|world| local(&sample_at(world, 2.0).unwrap(), "drone")[0])
                .collect()
        };
        for behaviors in &free {
            for at in drone_at(behaviors) {
                near(at, [-3.0, 1.0, 0.0]);
            }
        }
        for behaviors in &bound {
            for at in drone_at(behaviors) {
                near(at, [-3.0, 0.0, 0.0]);
            }
        }
    }

    #[test]
    fn a_long_line_of_followers_is_posed_from_its_head_whatever_the_order() {
        // Each entity a metre along +X from the one before, listed last to
        // first: a line two thousand long is walked without recursion.
        let length = 2000;
        let mut entities = vec![json!({"id": 1, "name": "head"})];
        entities.extend((2..=length).map(|id| {
            json!({"id": id, "name": format!("n{id}"),
                   "behaviors": [{"Orbit": {"center": id - 1, "radius": 1, "speed": 0}}]})
        }));
        entities.reverse();
        let sampled = sample_at(&world(json!(entities)), 1.0).unwrap();
        near(
            local(&sampled, &format!("n{length}"))[0],
            [f64::from(length - 1), 0.0, 0.0],
        );
    }

    #[test]
    fn what_reads_a_hidden_behaviors_entity_reads_it_where_it_is_shown() {
        let [sun, planet, moon] = orrery();
        let world = world(json!([sun, planet, moon]));
        let mut sampler = Sampler::new(world.clone());
        sampler.at(1.0).unwrap();
        let sample = |id: u64| entity_by_id(sampler.sampled(), id).transform.clone();
        // Nothing hidden, or the document's own list again: the sample.
        let same = HashMap::from([(3, entity(&world, "moon").behaviors.clone())]);
        for instead in [HashMap::new(), same] {
            let shown = sampler.shown(&instead);
            assert_eq!(shown.transform(2), Some(&sample(2)));
            assert_eq!(shown.transform(3), Some(&sample(3)));
            assert_eq!(shown.transform(1), None, "the sun stands still");
            near(
                shown
                    .position(&wt::EntityRef::Name("planet".into()))
                    .unwrap(),
                sample(2).position.map(f64::from),
            );
        }
        // The planet's orbit hidden: it stands where it was authored, which
        // is no move at all, and the moon circles it there.
        let shown = sampler.shown(&HashMap::from([(2, Vec::new())]));
        assert_eq!(shown.transform(2), None);
        near(
            shown.transform(3).unwrap().position.map(f64::from),
            [6.0, 0.0, 0.0],
        );
        near(
            shown.position(&wt::EntityRef::Id(wt::EntityId(2))).unwrap(),
            [5.0, 0.0, 0.0],
        );
        // An entity that runs behaviors the document does not give it moves.
        let spun = vec![BehaviorDef::Spin {
            axis: [0.0, 1.0, 0.0],
            speed: 90.0,
            phase: 0.0,
            pivot: [0.0; 3],
        }];
        let shown = sampler.shown(&HashMap::from([(1, spun)]));
        near(
            shown.transform(1).unwrap().rotation_degrees.map(f64::from),
            [0.0, 90.0, 0.0],
        );
        assert_eq!(shown.transform(3), Some(&sample(3)), "still the sample");
    }

    fn entity_by_id(world: &wt::WorldManifest, id: u64) -> &wt::WorldEntity {
        world.entities.iter().find(|e| e.id.0 == id).unwrap()
    }

    #[test]
    fn the_sampler_gives_what_sampling_whole_gives_in_any_order_of_asking() {
        let mut world = staged();
        world.entities[0].behaviors = vec![BehaviorDef::Bob {
            axis: [0.0, 1.0, 0.0],
            amplitude: 0.3,
            frequency: 0.4,
            phase: 0.0,
        }];
        world.entities.push(
            serde_json::from_value(json!({
                "id": 7, "name": "moon",
                "behaviors": [{"Orbit": {"center": "actor", "radius": 2, "speed": 30}},
                              {"LookAt": {"target": 2}}]
            }))
            .unwrap(),
        );
        let mut sampler = Sampler::new(world.clone());
        assert_eq!(sampler.sampled(), &world, "as authored until it is asked");
        for time in [2.0, 0.0, 4.0, 1.25, 4.0, 3.999, 0.0, 17.5] {
            sampler.at(time).unwrap();
            assert_eq!(
                sampler.sampled(),
                &sample_at(&world, time).unwrap(),
                "at {time}"
            );
            assert_eq!(sampler.time(), Some(time));
        }
        // The same time again changes nothing, and says so.
        assert!(!sampler.at(17.5).unwrap());
        assert!(sampler.at(1.0).unwrap());
        // The head is moved by its parent, not by time: it is never written,
        // and a renderer is told it stands where it was authored.
        let shown = sampler.shown(&HashMap::new());
        for (id, moves) in [(2, true), (4, false), (5, true), (7, true)] {
            assert_eq!(shown.transform(id).is_some(), moves, "#{id}");
        }
        // The actor's whole pose, its track and then its bob, is what the
        // moon reads: it circles 2 m from where the actor is drawn.
        let actor = shown.transform(2).unwrap().position.map(f64::from);
        let moon = shown.transform(7).unwrap().position.map(f64::from);
        assert!((length(sub(moon, actor)) - 2.0).abs() <= TOLERANCE);
        assert_ne!(
            actor,
            cinema::transform_at(entity(&world, "actor"), 1.0)
                .unwrap()
                .position
                .map(f64::from)
        );
    }

    #[test]
    fn a_world_nothing_moves_is_never_worked_on() {
        let still = world(json!([
            {"id": 1, "name": "floor", "shape": {"Plane": {"x": 4.0, "z": 4.0}}},
            {"id": 2, "name": "1A", "ext-cinematography": {"camera": {}, "shot": {"order": 1}}}
        ]));
        let mut sampler = Sampler::new(still.clone());
        assert!(!sampler.at(3.0).unwrap());
        assert_eq!(sampler.sampled(), &still);
        let shown = sampler.shown(&HashMap::new());
        assert!(shown.transform(1).is_none() && shown.transform(2).is_none());
    }

    #[test]
    fn a_time_that_is_not_one_and_a_track_that_does_not_read_are_errors() {
        let world = staged();
        assert!(sample_at(&world, f64::NAN).is_err());
        assert!(Sampler::new(world.clone()).at(f64::INFINITY).is_err());

        let mut broken = world;
        broken.entities[0].extra.insert(
            cinema::EXTENSION_NAME.to_string(),
            json!({"track": {"channels": {"translation": [
                {"time_s": 0, "value": [99, 0, 0]}, {"time_s": 0, "value": [100, 0, 0]}]}}}),
        );
        let pointer = "/ext-cinematography/track/channels/translation/1/time_s";
        assert_eq!(sample_at(&broken, 1.0).unwrap_err().pointer, pointer);
        // The sampler says the same, and keeps what it held.
        let mut sampler = Sampler::new(broken.clone());
        assert_eq!(sampler.at(1.0).unwrap_err().pointer, pointer);
        assert_eq!(sampler.sampled(), &broken);
        assert_eq!(sampler.time(), None);
    }

    #[test]
    fn a_canvas_draws_the_rest_when_one_track_does_not_read() {
        // The actor's track has two keys at one time; the dolly's reads, and
        // a prop bobs. Drawn, the actor stands where it was authored, bob
        // and all, and everything else moves; the sample refuses as before.
        let mut broken = staged();
        broken.entities[0].extra.insert(
            cinema::EXTENSION_NAME.to_string(),
            json!({"track": {"channels": {"translation": [
                {"time_s": 0, "value": [99, 0, 0]}, {"time_s": 0, "value": [100, 0, 0]}]}}}),
        );
        broken.entities[0].behaviors = vec![BehaviorDef::Bob {
            axis: [0.0, 1.0, 0.0],
            amplitude: 1.0,
            frequency: 0.125,
            phase: 0.0,
        }];
        let mut sampler = Sampler::new(broken.clone());
        let (changed, unread) = sampler.drawn_at(2.0).unwrap();
        assert!(changed);
        assert_eq!(unread.len(), 1);
        assert!(
            unread[0].starts_with("entity \"actor\" (#2): /ext-cinematography/track/"),
            "{}",
            unread[0]
        );
        near(local(sampler.sampled(), "actor")[0], [0.0, 1.0, 0.0]);
        near(local(sampler.sampled(), "dolly")[0], [0.0, 2.0, 6.0]);
        // Asked strictly at the same time, it refuses, whatever it drew.
        assert!(sampler.at(2.0).is_err());
        assert!(sample_at(&broken, 2.0).is_err());
        assert!(sampler.drawn_at(f64::NAN).is_err());
    }

    #[test]
    fn degrees_and_rotations_agree_with_the_formats_convention() {
        // Round trips away from the pole, and the pole's two sides.
        for degrees in [
            [0.0, 0.0, 0.0],
            [10.0, 20.0, 30.0],
            [-170.0, 45.0, 120.0],
            [35.0, -80.0, -15.0],
            [0.0, 90.0, 0.0],
            [0.0, -90.0, 0.0],
            [25.0, 90.0, 0.0],
        ] {
            let back = degrees_of(rotation_of(degrees));
            near(back, degrees.map(f64::from));
        }
        // Rz first, then Ry, then Rx, on the vector: a quarter turn about Z
        // and then one about X takes +X to +Y and on to +Z.
        let rotation = rotation_of([90.0, 0.0, 90.0]);
        near(turn(rotation, X), Z);
        // The format's own arithmetic agrees: an entity with these degrees
        // has its −Z where the quaternion puts it.
        let transform = WorldTransform {
            rotation_degrees: [20.0, -35.0, 50.0],
            ..WorldTransform::default()
        };
        let (forward, up) = frame(&transform);
        let rotation = rotation_of(transform.rotation_degrees);
        near(turn(rotation, [0.0, 0.0, -1.0]), forward);
        near(turn(rotation, Y), up);
        // No negative zero in what is reported.
        assert!(
            degrees_of(rotation_of([0.0, 45.0, 0.0]))
                .iter()
                .all(|v| v.is_sign_positive())
        );
    }

    #[test]
    fn an_unknown_behavior_is_carried_and_never_run() {
        let world = world_of_one(
            json!({"position": [1, 2, 3], "rotation_degrees": [4, 5, 6]}),
            json!([{"type": "wobble", "how": 3}]),
        );
        assert_eq!(sample_at(&world, 5.0).unwrap(), world);
    }

    #[test]
    fn a_bounce_falls_from_its_height_and_comes_to_rest() {
        // Launched to 5 m under 10 m/s²: v = √(2·10·5) = 10 m/s, a second up
        // and a second down, so the top is at one second.
        let world = world_of_one(
            json!({}),
            json!([
                {"Bounce": {"height": 5, "gravity": 10, "damping": 0.5, "surface_y": 1}}
            ]),
        );
        near(
            local(&sample_at(&world, 1.0).unwrap(), "thing")[0],
            [0.0, 6.0, 0.0],
        );
        near(
            local(&sample_at(&world, 0.0).unwrap(), "thing")[0],
            [0.0, 1.0, 0.0],
        );
        near(
            local(&sample_at(&world, 1e4).unwrap(), "thing")[0],
            [0.0, 1.0, 0.0],
        );
    }
}
