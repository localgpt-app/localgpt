//! Behavior system — declarative, data-driven entity behaviors.
//!
//! Each behavior is a serializable definition that the tick system evaluates
//! every frame. Behaviors modify entity transforms (position, rotation, scale)
//! based on elapsed time, producing continuous animation from pure data.
//!
//! The format's rule (spec/world.md "Behavior and triggers"): a behavior is a
//! function of folded time from the entity's authored transform, an entity's
//! behaviors apply in array order, each from what the ones before it left,
//! and a spin, pulse or swing acts about a pivot that stays where the
//! authored transform put it. Every frame starts from the authored transform
//! again, so nothing accumulates and a seek lands where the clock says.
//!
//! The arithmetic is not here: a behavior runs through [`Pose::run`]
//! (`localgpt_world_agent::presentation`), the one evaluator the lint and a
//! live package's sampled world use too. This module is the Bevy side of it: the
//! components, the commands, and the ticks.
//!
//! A world loaded into Gen runs on [`BehaviorState::elapsed`] ([`behavior_tick`]),
//! and an orbit's `center` or a look-at's `target` is read where that
//! entity was drawn the frame before. A live package runs on the
//! [`PresentationClock`] instead ([`present_tick`]): its tracks and its
//! behaviors are one function of that time, which the desktop timeline
//! plays, pauses and seeks, and which runs by itself when nothing keeps it;
//! a `center` or a `target` is read where that entity is at the same time,
//! as the lint reads it.

use bevy::prelude::*;
use localgpt_world_agent::presentation::{Pose, Sampler};
use localgpt_world_types as wt;
use std::collections::{HashMap, HashSet};

use super::commands::*;
use super::registry::{GenEntity, NameRegistry};

/// The systems that pose the scene for the frame: [`behavior_tick`], and on a
/// live package [`present_tick`]. What reads a pose (a shot's look-through,
/// its thumbnail, a screenshot) runs after them; what sets the clock, before.
/// A live canvas poses once more in a frame in which it applied something
/// after them (`LivePresentation::pose`).
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct Present;

/// The time a live package is shown at, in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PresentationClock {
    pub at: f64,
    /// Whether it runs: one nothing keeps advances by frame time while it
    /// does.
    pub playing: bool,
    /// Something keeps it — the desktop timeline, for a world with a running
    /// time — and sets `at` and `playing` every frame; Gen leaves it alone.
    /// Kept by nothing (standalone, or a world whose timeline has no length),
    /// it runs by itself, so a world of behaviors alone still moves.
    pub kept: bool,
}

impl Default for PresentationClock {
    fn default() -> Self {
        Self {
            at: 0.0,
            playing: true,
            kept: false,
        }
    }
}

/// A live package as shown: the document on screen, sampled at the clock's
/// time ([`Sampler`]): its tracks, then its behaviors. The actors the scene
/// draws, the shot a person looks through and the thumbnails all come from
/// this one sample — the actors less any behavior a person has hidden on the
/// timeline, which the shots do not leave out.
#[derive(Resource)]
pub struct LivePresentation {
    pub clock: PresentationClock,
    sampler: Sampler,
    /// Counts every change to [`LivePresentation::sampled`]: a frame that
    /// moved something, a seek, another document.
    generation: u64,
    /// The last sampling failure, said once rather than every frame.
    failed: Option<String>,
    /// The entities the last pose put ([`LivePresentation::pose`], by the
    /// tick or by the canvas again): the ones the time moves now.
    drawn: HashSet<Entity>,
}

impl LivePresentation {
    pub fn new(source: wt::WorldManifest) -> Self {
        let mut presentation = Self {
            clock: PresentationClock::default(),
            sampler: Sampler::new(source),
            generation: 0,
            failed: None,
            drawn: HashSet::new(),
        };
        presentation.sample();
        presentation
    }

    /// Show another document (an edit, a seek through the history): sampled
    /// afresh at the clock's time. The same document again changes nothing.
    pub fn show(&mut self, source: wt::WorldManifest) {
        if *self.sampler.source() == source {
            return;
        }
        self.sampler = Sampler::new(source);
        self.generation += 1;
        self.sample();
    }

    /// The document shown, as authored.
    pub fn source(&self) -> &wt::WorldManifest {
        self.sampler.source()
    }

    /// The document at the clock's time.
    pub fn sampled(&self) -> &wt::WorldManifest {
        self.sampler.sampled()
    }

    /// The sampler, at the clock's time.
    pub fn sampler(&self) -> &Sampler {
        &self.sampler
    }

    /// Changes whenever [`LivePresentation::sampled`] does.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether the time moves this entity now: the last pose put it.
    pub(crate) fn draws(&self, entity: Entity) -> bool {
        self.drawn.contains(&entity)
    }

    /// Sample at the clock's time. An entity whose track does not read
    /// stands where it was authored, its behaviors still running, and the
    /// rest of the world plays ([`Sampler::drawn_at`]); the track is named
    /// once. A time that is not one leaves the last sample standing.
    pub(crate) fn sample(&mut self) {
        let (changed, why) = match self.sampler.drawn_at(self.clock.at) {
            Ok((changed, unread)) => (changed, unread.join("; ")),
            Err(e) => (false, e.to_string()),
        };
        if changed {
            self.generation += 1;
        }
        if why.is_empty() {
            self.failed = None;
        } else if self.failed.as_ref() != Some(&why) {
            warn!(
                "the world is drawn at {} s without a track: {why}",
                self.clock.at
            );
            self.failed = Some(why);
        }
    }

    /// Put the scene where the sample has it: every entity the time moves
    /// ([`pose_scene`]), and one that stopped depending on the time (an edit
    /// took its track or its last behavior away, or a person hid them) back
    /// where the document stands it, once. Nothing else is written: an
    /// entity that stands still is left to the person's hand mid-drag.
    /// [`present_tick`] does this every frame; a live canvas does it once
    /// more in a frame in which it wrote the scene after the tick. Nothing
    /// is sampled here.
    pub(crate) fn pose(&mut self, scene: &mut Query<Presented, Staged>) {
        // The time the sample holds: a time that is not one keeps the last.
        let t = self.sampler.time().unwrap_or(self.clock.at);
        let mut now = HashSet::with_capacity(self.drawn.len());
        pose_scene(&self.sampler, t, scene, |entity| {
            now.insert(entity);
        });
        for &entity in self.drawn.difference(&now) {
            if let Ok((_, mut transform, Some(tag), _)) = scene.get_mut(entity)
                && let Some(authored) = self.sampler.entity(tag.world_id.0)
            {
                transform.set_if_neq(localgpt_world_bevy::transform(&authored.transform));
            }
        }
        self.drawn = now;
    }
}

// ---------------------------------------------------------------------------
// Bevy components & resources
// ---------------------------------------------------------------------------

/// A single active behavior instance on an entity.
#[derive(Clone, Debug)]
pub struct BehaviorInstance {
    pub id: String,
    pub def: BehaviorDef,
    /// The authored position, captured when the behavior was added and kept
    /// in step by every edit: where each frame starts from.
    pub base_position: Vec3,
    /// The authored rotation, likewise: a spin or a swing composes onto it.
    pub base_rotation: Quat,
    /// The authored scale, likewise: a pulse scales it.
    pub base_scale: Vec3,
}

impl BehaviorInstance {
    /// The authored transform the behaviors start from.
    pub fn base(&self) -> Transform {
        Transform {
            translation: self.base_position,
            rotation: self.base_rotation,
            scale: self.base_scale,
        }
    }
}

/// Component holding all behaviors for a gen entity.
#[derive(Component, Default, Clone, Debug)]
pub struct EntityBehaviors {
    pub behaviors: Vec<BehaviorInstance>,
}

/// Global behavior state.
#[derive(Resource)]
pub struct BehaviorState {
    pub paused: bool,
    /// Monotonic time accumulator (seconds). Not wall-clock — pauses freeze it.
    pub elapsed: f64,
    /// Counter for generating unique behavior IDs.
    next_id: u64,
}

impl Default for BehaviorState {
    fn default() -> Self {
        Self {
            paused: false,
            elapsed: 0.0,
            next_id: 1,
        }
    }
}

impl BehaviorState {
    pub fn next_id(&mut self) -> String {
        let id = format!("b{}", self.next_id);
        self.next_id += 1;
        id
    }
}

// ---------------------------------------------------------------------------
// Behavior tick system
// ---------------------------------------------------------------------------

/// Advance behavior time and apply all behaviors to their entities. A
/// `center` or a `target` is where that entity was drawn the frame before
/// (this frame's poses are written after every position is read). On a live
/// package [`present_tick`] does this on the presentation clock.
pub fn behavior_tick(
    time: Res<Time>,
    mut state: ResMut<BehaviorState>,
    live: Option<Res<LivePresentation>>,
    registry: Res<NameRegistry>,
    mut query: Query<(
        Entity,
        &mut Transform,
        &mut EntityBehaviors,
        Option<&GenEntity>,
    )>,
    targets: Query<(Entity, &Transform, &GenEntity), Without<EntityBehaviors>>,
) {
    if state.paused || live.is_some() {
        return;
    }

    state.elapsed += time.delta_secs_f64();
    let t = state.elapsed;

    // Where every world entity stands, under its name and under its id key
    // (`__id_<n>`, what an id-form reference converts to). The format's log
    // carries ids, so a world loaded from disk or edited live refers to its
    // targets by id, never by name: keyed by name alone, every such orbit
    // circled the origin and every such look-at did nothing. Entities with
    // no behaviors are targets too — the lantern a moon orbits — so the
    // second query covers them. Two entities can carry one id: a load keeps
    // Gen's camera and default lights, whose ids (2, 3) a loaded document's
    // entities may also have. Of those this frame, the one the registry
    // holds the id for wins (the load registers the document's entity
    // last); if it holds none of them — the id's new entity is not spawned
    // yet — the last one seen does, as when ids were keyed by tag alone.
    let mut center_positions: HashMap<String, Vec3> = HashMap::new();
    let mut by_id: HashMap<u64, (Entity, Vec3)> = HashMap::new();
    let mut note = |entity: Entity, tag: Option<&GenEntity>, at: Vec3| {
        if let Some(name) = registry.get_name(entity) {
            center_positions.insert(name.to_string(), at);
        }
        if let Some(tag) = tag {
            let held = registry.get_entity_by_id(&tag.world_id);
            match by_id.get(&tag.world_id.0) {
                Some((seen, _)) if held == Some(*seen) => {}
                _ => {
                    by_id.insert(tag.world_id.0, (entity, at));
                }
            }
        }
    };
    for (entity, transform, _, tag) in query.iter() {
        note(entity, tag, transform.translation);
    }
    for (entity, transform, tag) in targets.iter() {
        note(entity, Some(tag), transform.translation);
    }
    for (id, (_, at)) in by_id {
        center_positions.insert(super::compat::id_key(id), at);
    }

    for (_entity, mut transform, behaviors, _) in query.iter_mut() {
        pose(&behaviors.behaviors, t, &center_positions, &mut transform);
    }
}

/// What [`present_tick`] reads and writes, and a sampled screenshot poses:
/// everything the scene draws for a world entity, and anything with
/// behaviors ([`Staged`]).
pub(crate) type Presented = (
    Entity,
    &'static mut Transform,
    Option<&'static GenEntity>,
    Option<&'static EntityBehaviors>,
);

/// The entities time may move: a world entity, or anything else with
/// behaviors, which would move on the same clock (a live canvas spawns
/// nothing of the kind today: it draws no placed copy's parts) — never the
/// person's camera, whose `GenEntity` id is Gen's own and may be a document
/// entity's too.
pub(crate) type Staged = (
    Or<(With<GenEntity>, With<EntityBehaviors>)>,
    Without<super::plugin::FlyCam>,
);

/// A live package's pose for the frame. The clock moves, when nothing keeps
/// it; the document is sampled at its time; and every entity whose pose
/// depends on the time is put where the sample says
/// (`LivePresentation::pose`).
pub fn present_tick(
    time: Res<Time>,
    state: Res<BehaviorState>,
    mut live: ResMut<LivePresentation>,
    mut scene: Query<Presented, Staged>,
) {
    let live = &mut *live;
    if !live.clock.kept && live.clock.playing && !state.paused {
        live.clock.at += time.delta_secs_f64();
    }
    live.sample();
    live.pose(&mut scene);
}

/// Put every entity of `scene` the time moves where `sampler`'s sample has
/// it, with the behaviors the entity carries now: the document's, less any a
/// person has hidden on the timeline. A document entity is drawn where
/// [`Sampler::shown`] puts it — with nothing hidden, the sample's own pose,
/// and what reads it follows it where it is drawn. Anything else with
/// behaviors (an entity `sampler`'s document does not hold: on a live
/// canvas, for one, an entity spawned after a timed screenshot took its
/// document; never a placed copy's part, which a canvas does not draw) runs
/// them at `t` from its own base, reading the document's entities where they
/// are shown. `posed` hears of every entity put.
pub(crate) fn pose_scene(
    sampler: &Sampler,
    t: f64,
    scene: &mut Query<Presented, Staged>,
    mut posed: impl FnMut(Entity),
) {
    let mut instead = HashMap::new();
    for (_, _, tag, behaviors) in scene.iter() {
        let Some(authored) = tag.and_then(|tag| sampler.entity(tag.world_id.0)) else {
            continue;
        };
        let carried: Vec<wt::BehaviorDef> = behaviors.map_or_else(Vec::new, |b| {
            b.behaviors.iter().map(|b| as_format(&b.def)).collect()
        });
        if carried != authored.behaviors {
            instead.insert(authored.id.0, carried);
        }
    }
    let shown = sampler.shown(&instead);
    for (entity, mut transform, tag, behaviors) in scene.iter_mut() {
        let pose = match tag.and_then(|tag| sampler.entity(tag.world_id.0)) {
            Some(authored) => shown
                .transform(authored.id.0)
                .map(localgpt_world_bevy::transform),
            None => behaviors.and_then(|b| {
                let first = b.behaviors.first()?;
                Some(self::posed(
                    first.base(),
                    b.behaviors.iter().map(|b| &b.def),
                    t,
                    &|r| shown.position(&super::compat::entity_ref(r)),
                ))
            }),
        };
        if let Some(pose) = pose {
            transform.set_if_neq(pose);
            posed(entity);
        }
    }
}

/// A behavior as the format holds it: Gen spells a reference by id as an
/// `__id_<n>` name, which is the id again here.
fn as_format(def: &BehaviorDef) -> wt::BehaviorDef {
    let mut def = wt::BehaviorDef::from(def);
    match &mut def {
        wt::BehaviorDef::Orbit {
            center: Some(reference),
            ..
        }
        | wt::BehaviorDef::LookAt { target: reference } => {
            *reference = super::compat::entity_ref(reference);
        }
        _ => {}
    }
    def
}

/// Pose an entity at folded time `t`: its authored transform, then every
/// behavior in array order, each from what the ones before it left — so two
/// spins compose, a bob rides a wheel, and a seek lands where the clock says.
/// The authored transform is the first instance's base (the edits keep every
/// instance's base in step). Nothing to do without a behavior.
pub fn pose(
    behaviors: &[BehaviorInstance],
    t: f64,
    centers: &HashMap<String, Vec3>,
    transform: &mut Transform,
) {
    let Some(first) = behaviors.first() else {
        return;
    };
    *transform = posed(first.base(), behaviors.iter().map(|b| &b.def), t, &|r| {
        nearby(centers, r)
    });
}

/// One behavior at `t` from what `transform` holds.
#[cfg(test)]
fn apply_behavior(
    def: &BehaviorDef,
    t: f64,
    centers: &HashMap<String, Vec3>,
    transform: &mut Transform,
) {
    *transform = posed(*transform, [def], t, &|r| nearby(centers, r));
}

/// Where the entity a reference names stands among Gen's own `centers`: a
/// name, or an id as its `__id_<n>` key.
fn nearby(centers: &HashMap<String, Vec3>, reference: &wt::EntityRef) -> Option<[f64; 3]> {
    let at = match reference {
        wt::EntityRef::Name(name) => centers.get(name.as_str()),
        wt::EntityRef::Id(id) => centers.get(&super::compat::id_key(id.0)),
    };
    at.map(|at| at.to_array().map(f64::from))
}

/// `base` after `behaviors` at `t`, in array order, each from what the ones
/// before it left: [`Pose::run`], the shared evaluator. What no behavior
/// touched is `base`'s, bit for bit.
fn posed<'a>(
    base: Transform,
    behaviors: impl IntoIterator<Item = &'a BehaviorDef>,
    t: f64,
    target: &dyn Fn(&wt::EntityRef) -> Option<[f64; 3]>,
) -> Transform {
    let mut pose = Pose {
        position: base.translation.to_array().map(f64::from),
        rotation: base.rotation.to_array().map(f64::from),
        scale: base.scale.to_array().map(f64::from),
    };
    let mut turned = false;
    for def in behaviors {
        turned |= pose.run(&wt::BehaviorDef::from(def), t, target);
    }
    Transform {
        translation: Vec3::from_array(pose.position.map(|v| v as f32)),
        rotation: if turned {
            Quat::from_array(pose.rotation.map(|v| v as f32)).normalize()
        } else {
            base.rotation
        },
        scale: Vec3::from_array(pose.scale.map(|v| v as f32)),
    }
}

// ---------------------------------------------------------------------------
// Command handlers
// ---------------------------------------------------------------------------

/// The behaviors of `entity` as this frame has them, for an edit: a
/// component this frame inserted (in `inserted`, re-inserted after the
/// edit, since the insert is deferred and the query does not see it), else
/// the query's. False when it has none.
pub fn edit_frame_behaviors(
    entity: Entity,
    commands: &mut Commands,
    behaviors_query: &mut Query<&mut EntityBehaviors>,
    inserted: &mut std::collections::HashMap<Entity, Vec<BehaviorInstance>>,
    edit: impl FnOnce(&mut Vec<BehaviorInstance>),
) -> bool {
    if let Some(list) = inserted.get_mut(&entity) {
        edit(list);
        commands.entity(entity).insert(EntityBehaviors {
            behaviors: list.clone(),
        });
        true
    } else if let Ok(mut behaviors) = behaviors_query.get_mut(entity) {
        edit(&mut behaviors.behaviors);
        true
    } else {
        false
    }
}

/// `gen_add_behavior`. `authored` is the entity's transform as this frame
/// has it (a spawn or a move earlier in the frame counts), which a first
/// behavior starts from; a later one starts from the first's.
pub fn handle_add_behavior(
    cmd: AddBehaviorCmd,
    state: &mut BehaviorState,
    commands: &mut Commands,
    registry: &NameRegistry,
    authored: Transform,
    behaviors_query: &mut Query<&mut EntityBehaviors>,
    inserted: &mut std::collections::HashMap<Entity, Vec<BehaviorInstance>>,
) -> GenResponse {
    let Some(entity) = registry.get_entity(&cmd.entity) else {
        return GenResponse::Error {
            message: format!("Entity '{}' not found", cmd.entity),
        };
    };

    let behavior_id = cmd.behavior_id.unwrap_or_else(|| state.next_id());
    let mut instance = Some(BehaviorInstance {
        id: behavior_id.clone(),
        def: cmd.behavior,
        base_position: authored.translation,
        base_rotation: authored.rotation,
        base_scale: authored.scale,
    });
    // The behaviors an entity has share one authored transform: the
    // first's, since its transform right now is mid-animation.
    edit_frame_behaviors(entity, commands, behaviors_query, inserted, |list| {
        if let Some(mut instance) = instance.take() {
            if let Some(first) = list.first() {
                instance.base_position = first.base_position;
                instance.base_rotation = first.base_rotation;
                instance.base_scale = first.base_scale;
            }
            list.push(instance);
        }
    });
    if let Some(instance) = instance {
        // None yet: the component is a deferred insert, which a later
        // command in the frame finds in `inserted`.
        inserted.insert(entity, vec![instance.clone()]);
        commands.entity(entity).insert(EntityBehaviors {
            behaviors: vec![instance],
        });
    }

    GenResponse::BehaviorAdded {
        entity: cmd.entity,
        behavior_id,
    }
}

pub fn handle_remove_behavior(
    entity_name: &str,
    behavior_id: Option<&str>,
    registry: &NameRegistry,
    commands: &mut Commands,
    behaviors_query: &mut Query<&mut EntityBehaviors>,
    inserted: &mut std::collections::HashMap<Entity, Vec<BehaviorInstance>>,
) -> GenResponse {
    let Some(entity) = registry.get_entity(entity_name) else {
        return GenResponse::Error {
            message: format!("Entity '{}' not found", entity_name),
        };
    };

    let mut removed = 0;
    edit_frame_behaviors(entity, commands, behaviors_query, inserted, |list| {
        let before = list.len();
        if let Some(id) = behavior_id {
            list.retain(|b| b.id != id);
        } else {
            list.clear();
        }
        removed = before - list.len();
    });

    GenResponse::BehaviorRemoved {
        entity: entity_name.to_string(),
        count: removed,
    }
}

pub fn handle_list_behaviors(
    entity_filter: Option<&str>,
    state: &BehaviorState,
    registry: &NameRegistry,
    behaviors_query: &Query<&mut EntityBehaviors>,
) -> GenResponse {
    let mut entities_summary = Vec::new();

    for (name, entity) in registry.all_names() {
        if let Some(filter) = entity_filter
            && name != filter
        {
            continue;
        }

        let Ok(behaviors) = behaviors_query.get(entity) else {
            continue;
        };

        if behaviors.behaviors.is_empty() {
            continue;
        }

        let summaries: Vec<BehaviorSummary> = behaviors
            .behaviors
            .iter()
            .map(behavior_to_summary)
            .collect();

        entities_summary.push(EntityBehaviorsSummary {
            entity: name.to_string(),
            behaviors: summaries,
        });
    }

    GenResponse::BehaviorList(BehaviorListResponse {
        paused: state.paused,
        entities: entities_summary,
    })
}

/// Convert a BehaviorInstance to a BehaviorSummary for reporting.
pub fn behavior_to_summary(instance: &BehaviorInstance) -> BehaviorSummary {
    BehaviorSummary {
        id: instance.id.clone(),
        behavior_type: behavior_type_name(&instance.def),
        description: behavior_description(&instance.def),
    }
}

fn behavior_type_name(def: &BehaviorDef) -> String {
    match def {
        BehaviorDef::Orbit { .. } => "orbit".to_string(),
        BehaviorDef::Spin { .. } => "spin".to_string(),
        BehaviorDef::Bob { .. } => "bob".to_string(),
        BehaviorDef::LookAt { .. } => "look_at".to_string(),
        BehaviorDef::Pulse { .. } => "pulse".to_string(),
        BehaviorDef::Swing { .. } => "swing".to_string(),
        BehaviorDef::PathFollow { .. } => "path_follow".to_string(),
        BehaviorDef::Bounce { .. } => "bounce".to_string(),
        BehaviorDef::Other(_) => "unknown".to_string(),
    }
}

/// " about [x,y,z]" for a pivot off the origin, else nothing.
fn about(pivot: &[f32; 3]) -> String {
    if *pivot == [0.0; 3] {
        String::new()
    } else {
        format!(" about [{:.2},{:.2},{:.2}]", pivot[0], pivot[1], pivot[2])
    }
}

fn behavior_description(def: &BehaviorDef) -> String {
    match def {
        BehaviorDef::Orbit {
            center,
            center_point,
            radius,
            speed,
            ..
        } => {
            let around = center
                .as_deref()
                .map(|s| format!("'{}'", s))
                .or_else(|| center_point.map(|p| format!("[{},{},{}]", p[0], p[1], p[2])))
                .unwrap_or_else(|| "origin".to_string());
            format!(
                "Orbit around {} at radius {:.1}, {:.1} deg/s",
                around, radius, speed
            )
        }
        BehaviorDef::Spin {
            axis, speed, pivot, ..
        } => {
            format!(
                "Spin [{:.1},{:.1},{:.1}] at {:.1} deg/s{}",
                axis[0],
                axis[1],
                axis[2],
                speed,
                about(pivot)
            )
        }
        BehaviorDef::Bob {
            amplitude,
            frequency,
            ..
        } => format!("Bob amp={:.2} freq={:.2}Hz", amplitude, frequency),
        BehaviorDef::LookAt { target } => format!("Look at '{}'", target),
        BehaviorDef::Pulse {
            min_scale,
            max_scale,
            frequency,
            pivot,
            ..
        } => format!(
            "Pulse {:.2}-{:.2}x at {:.2}Hz{}",
            min_scale,
            max_scale,
            frequency,
            about(pivot)
        ),
        BehaviorDef::Swing {
            axis,
            amplitude,
            frequency,
            pivot,
            ..
        } => format!(
            "Swing [{:.1},{:.1},{:.1}] ±{:.1}° at {:.2}Hz{}",
            axis[0],
            axis[1],
            axis[2],
            amplitude,
            frequency,
            about(pivot)
        ),
        BehaviorDef::PathFollow {
            waypoints,
            speed,
            mode,
            ..
        } => format!(
            "PathFollow {} waypoints at {:.1} u/s ({:?})",
            waypoints.len(),
            speed,
            mode
        ),
        BehaviorDef::Bounce {
            height,
            gravity,
            damping,
            ..
        } => format!(
            "Bounce h={:.1} g={:.1} damp={:.2}",
            height, gravity, damping
        ),
        BehaviorDef::Other(value) => format!(
            "A behavior this version does not know ({}), carried and not run",
            value
                .get("type")
                .and_then(|t| t.as_str())
                .unwrap_or("no type")
        ),
    }
}

// ---------------------------------------------------------------------------
// Serialization helpers (for world save/load)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_behavior_state_next_id() {
        let mut state = BehaviorState::default();
        assert!(!state.paused);
        assert_eq!(state.next_id(), "b1");
        assert_eq!(state.next_id(), "b2");
        assert_eq!(state.next_id(), "b3");
    }

    #[test]
    fn test_behavior_type_name() {
        assert_eq!(
            behavior_type_name(&BehaviorDef::Spin {
                axis: [0.0, 1.0, 0.0],
                speed: 90.0,
                phase: 0.0,
                pivot: [0.0; 3],
            }),
            "spin"
        );
        assert_eq!(
            behavior_type_name(&BehaviorDef::Swing {
                axis: [0.0, 0.0, 1.0],
                amplitude: 30.0,
                frequency: 0.5,
                phase: 0.0,
                pivot: [0.0, 0.6, 0.0],
            }),
            "swing"
        );
        assert_eq!(
            behavior_type_name(&BehaviorDef::Bob {
                axis: [0.0, 1.0, 0.0],
                amplitude: 0.5,
                frequency: 1.0,
                phase: 0.0
            }),
            "bob"
        );
        assert_eq!(
            behavior_type_name(&BehaviorDef::LookAt {
                target: "player".to_string()
            }),
            "look_at"
        );
        assert_eq!(
            behavior_type_name(&BehaviorDef::Bounce {
                height: 3.0,
                gravity: 9.8,
                damping: 0.7,
                surface_y: 0.0
            }),
            "bounce"
        );
    }

    #[test]
    fn test_behavior_description_orbit() {
        let desc = behavior_description(&BehaviorDef::Orbit {
            center: Some("Sun".to_string()),
            center_point: None,
            radius: 5.0,
            speed: 36.0,
            axis: [0.0, 1.0, 0.0],
            phase: 0.0,
            tilt: 0.0,
        });
        assert!(desc.contains("'Sun'"));
        assert!(desc.contains("5.0"));
    }

    #[test]
    fn test_behavior_description_path_follow() {
        let desc = behavior_description(&BehaviorDef::PathFollow {
            waypoints: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]],
            speed: 2.0,
            mode: PathMode::PingPong,
            orient_to_path: false,
        });
        assert!(desc.contains("3 waypoints"));
        assert!(desc.contains("PingPong"));
    }

    #[test]
    fn test_behavior_to_summary() {
        let instance = BehaviorInstance {
            id: "b1".to_string(),
            def: BehaviorDef::Pulse {
                min_scale: 0.9,
                max_scale: 1.1,
                frequency: 0.5,
                phase: 0.0,
                pivot: [0.0, -0.5, 0.0],
            },
            base_position: Vec3::ZERO,
            base_rotation: Quat::IDENTITY,
            base_scale: Vec3::ONE,
        };
        let summary = behavior_to_summary(&instance);
        assert_eq!(summary.id, "b1");
        assert_eq!(summary.behavior_type, "pulse");
        assert!(summary.description.contains("0.90"));
        assert!(summary.description.contains("1.10"));
        assert!(summary.description.contains("about [0.00,-0.50,0.00]"));
    }

    /// An instance at an authored transform, as a load or an add captures it.
    fn instance(def: BehaviorDef, at: Transform) -> BehaviorInstance {
        BehaviorInstance {
            id: "b".to_string(),
            def,
            base_position: at.translation,
            base_rotation: at.rotation,
            base_scale: at.scale,
        }
    }

    fn near(actual: Vec3, expected: Vec3) {
        assert!(
            actual.distance(expected) < 1e-4,
            "{actual} is not {expected}"
        );
    }

    #[test]
    fn test_apply_spin_behavior() {
        let def = BehaviorDef::Spin {
            axis: [0.0, 1.0, 0.0],
            speed: 90.0,
            phase: 0.0,
            pivot: [0.0; 3],
        };
        let centers = HashMap::new();
        let mut transform = Transform::IDENTITY;

        // After 1 second at 90 deg/s, rotation should be ~90 degrees around Y
        apply_behavior(&def, 1.0, &centers, &mut transform);
        let (_, angle) = transform.rotation.to_axis_angle();
        assert!((angle - std::f32::consts::FRAC_PI_2).abs() < 0.01);
        near(transform.translation, Vec3::ZERO);
    }

    #[test]
    fn a_spin_composes_onto_the_authored_rotation_and_phase_is_time_already_spent() {
        let centers = HashMap::new();
        let tilted = Transform::from_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2));
        let spin = |phase| BehaviorDef::Spin {
            axis: [0.0, 1.0, 0.0],
            speed: 90.0,
            phase,
            pivot: [0.0; 3],
        };
        // About its own Y, wherever the authored rotation laid that.
        let mut at_one = tilted;
        apply_behavior(&spin(0.0), 1.0, &centers, &mut at_one);
        let expected = tilted.rotation * Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        assert!(
            at_one.rotation.dot(expected).abs() > 0.9999,
            "{:?}",
            at_one.rotation
        );
        // Ninety degrees of phase at time zero is the same pose.
        let mut ahead = tilted;
        apply_behavior(&spin(90.0), 0.0, &centers, &mut ahead);
        assert!(ahead.rotation.dot(at_one.rotation).abs() > 0.9999);
    }

    #[test]
    fn a_spin_about_its_base_keeps_the_base_on_the_hub_and_sweeps_the_tip() {
        // A blade 2 m tall standing on a hub at y = 0.5 (conformance/behaviors.json).
        let def = BehaviorDef::Spin {
            axis: [0.0, 0.0, 1.0],
            speed: 90.0,
            phase: 0.0,
            pivot: [0.0, -1.0, 0.0],
        };
        let centers = HashMap::new();
        let authored = Transform::from_xyz(9.0, 1.5, 0.0);
        for t in [0.0, 0.5, 1.0, 2.3, 7.25] {
            let mut transform = authored;
            apply_behavior(&def, t, &centers, &mut transform);
            near(
                transform.transform_point(Vec3::new(0.0, -1.0, 0.0)),
                Vec3::new(9.0, 0.5, 0.0),
            );
        }
        // A quarter turn about +Z takes the tip from above the hub to its left.
        let mut transform = authored;
        apply_behavior(&def, 1.0, &centers, &mut transform);
        near(
            transform.transform_point(Vec3::new(0.0, 1.0, 0.0)),
            Vec3::new(7.0, 0.5, 0.0),
        );
    }

    #[test]
    fn a_swing_hangs_from_its_top_and_rocks_to_its_amplitude() {
        // A sign 1.2 m tall hung from a hook at y = 2 (conformance/behaviors.json).
        let def = BehaviorDef::Swing {
            axis: [0.0, 0.0, 1.0],
            amplitude: 30.0,
            frequency: 0.5,
            phase: 0.0,
            pivot: [0.0, 0.6, 0.0],
        };
        let centers = HashMap::new();
        let authored = Transform::from_xyz(0.0, 1.4, 0.0);
        for t in [0.0, 0.5, 1.0, 1.5, 3.3] {
            let mut transform = authored;
            apply_behavior(&def, t, &centers, &mut transform);
            near(
                transform.transform_point(Vec3::new(0.0, 0.6, 0.0)),
                Vec3::new(0.0, 2.0, 0.0),
            );
        }
        // A quarter period in, the full amplitude; at the half, back through plumb.
        let mut transform = authored;
        apply_behavior(&def, 0.5, &centers, &mut transform);
        let (axis, angle) = transform.rotation.to_axis_angle();
        assert!(
            (angle - 30f32.to_radians()).abs() < 1e-4 && axis.z > 0.99,
            "{axis} {angle}"
        );
        let mut transform = authored;
        apply_behavior(&def, 1.0, &centers, &mut transform);
        assert!(transform.rotation.to_axis_angle().1.abs() < 1e-3);
    }

    #[test]
    fn a_pulse_about_its_base_breathes_on_the_ground() {
        let def = BehaviorDef::Pulse {
            min_scale: 0.7,
            max_scale: 1.3,
            frequency: 0.8,
            phase: 90.0,
            pivot: [0.0, -0.5, 0.0],
        };
        let centers = HashMap::new();
        let authored = Transform::from_xyz(3.0, 0.5, 0.0);
        for t in [0.0, 0.3, 0.625, 1.0, 4.1] {
            let mut transform = authored;
            apply_behavior(&def, t, &centers, &mut transform);
            near(
                transform.transform_point(Vec3::new(0.0, -0.5, 0.0)),
                Vec3::new(3.0, 0.0, 0.0),
            );
        }
        // Ninety degrees of phase: full at time zero.
        let mut transform = authored;
        apply_behavior(&def, 0.0, &centers, &mut transform);
        near(transform.scale, Vec3::splat(1.3));
    }

    #[test]
    fn test_apply_bob_behavior() {
        let def = BehaviorDef::Bob {
            axis: [0.0, 1.0, 0.0],
            amplitude: 1.0,
            frequency: 1.0,
            phase: 0.0,
        };
        let centers = HashMap::new();
        let mut transform = Transform::from_translation(Vec3::new(0.0, 5.0, 0.0));

        // At t=0.25 (quarter period at 1Hz), sin(2π * 1.0 * 0.25) = sin(π/2) = 1.0
        apply_behavior(&def, 0.25, &centers, &mut transform);
        assert!((transform.translation.y - 6.0).abs() < 0.01); // base 5.0 + amplitude 1.0
    }

    #[test]
    fn pose_starts_from_the_authored_transform_and_applies_in_array_order() {
        // A wheel that bobs on its axle: the quarter turn about the base moves
        // the centre a metre left, the bob's crest lifts it half a metre from
        // there — and a second frame at the same time lands on the same pose.
        let authored = Transform::from_xyz(9.0, 1.5, 0.0);
        let behaviors = [
            instance(
                BehaviorDef::Spin {
                    axis: [0.0, 0.0, 1.0],
                    speed: 90.0,
                    phase: 0.0,
                    pivot: [0.0, -1.0, 0.0],
                },
                authored,
            ),
            instance(
                BehaviorDef::Bob {
                    axis: [0.0, 1.0, 0.0],
                    amplitude: 0.5,
                    frequency: 0.25,
                    phase: 0.0,
                },
                authored,
            ),
        ];
        let centers = HashMap::new();
        let mut transform = Transform::from_xyz(-4.0, -4.0, -4.0);
        pose(&behaviors, 1.0, &centers, &mut transform);
        near(transform.translation, Vec3::new(8.0, 1.0, 0.0));
        pose(&behaviors, 1.0, &centers, &mut transform);
        near(transform.translation, Vec3::new(8.0, 1.0, 0.0));
        pose(&behaviors, 0.0, &centers, &mut transform);
        near(transform.translation, authored.translation);
        assert_eq!(transform.rotation, authored.rotation);
        // Without a behavior the transform is left alone.
        pose(&[], 1.0, &centers, &mut transform);
        near(transform.translation, authored.translation);
    }

    #[test]
    fn a_kind_this_version_does_not_know_is_carried_and_never_run() {
        let value = serde_json::json!({"type": "wobble", "how": 3});
        let def: BehaviorDef = serde_json::from_value(value.clone()).unwrap();
        assert!(matches!(def, BehaviorDef::Other(_)));
        assert_eq!(behavior_type_name(&def), "unknown");
        assert!(behavior_description(&def).contains("wobble"));
        assert_eq!(serde_json::to_value(&def).unwrap(), value);
        let centers = HashMap::new();
        let mut transform = Transform::from_xyz(1.0, 2.0, 3.0);
        apply_behavior(&def, 5.0, &centers, &mut transform);
        assert_eq!(transform, Transform::from_xyz(1.0, 2.0, 3.0));
    }

    #[test]
    fn a_spin_without_the_new_fields_reads_their_defaults_and_writes_none() {
        let def: BehaviorDef =
            serde_json::from_str(r#"{"type":"spin","axis":[0,1,0],"speed":45}"#).unwrap();
        assert!(
            matches!(def, BehaviorDef::Spin { phase, pivot, .. } if phase == 0.0 && pivot == [0.0; 3])
        );
        let json = serde_json::to_string(&def).unwrap();
        assert!(!json.contains("phase") && !json.contains("pivot"), "{json}");
    }

    /// A path's length as the behavior sums it, in single precision.
    fn path_length(waypoints: &[[f32; 3]]) -> f32 {
        waypoints
            .windows(2)
            .map(|w| Vec3::from_array(w[0]).distance(Vec3::from_array(w[1])))
            .sum()
    }

    fn path(waypoints: &[[f32; 3]], mode: PathMode, orient_to_path: bool) -> BehaviorDef {
        BehaviorDef::PathFollow {
            waypoints: waypoints.to_vec(),
            speed: 1.0,
            mode,
            orient_to_path,
        }
    }

    #[test]
    fn a_once_path_ends_on_its_last_waypoint_facing_along_the_last_leg() {
        // The f32 sum of these legs rounds so that the walk's remainder is
        // a hair over the last leg at the end of the path.
        let waypoints = [[0.0, 0.0, 0.0], [1.0, 0.0, 2.0], [2.0, 0.0, 5.0]];
        let centers = HashMap::new();
        let end = Vec3::new(2.0, 0.0, 5.0);
        let leg = (end - Vec3::new(1.0, 0.0, 2.0)).normalize();
        for t in [path_length(&waypoints) as f64, 10.0, 1000.0] {
            let mut transform = Transform::IDENTITY;
            apply_behavior(
                &path(&waypoints, PathMode::Once, false),
                t,
                &centers,
                &mut transform,
            );
            near(transform.translation, end);

            let mut transform = Transform::IDENTITY;
            apply_behavior(
                &path(&waypoints, PathMode::Once, true),
                t,
                &centers,
                &mut transform,
            );
            near(transform.translation, end);
            near(transform.forward().as_vec3(), leg);

            // A repeated last waypoint adds a leg with no length: it still
            // faces along the last leg that has one.
            let repeated = [waypoints[0], waypoints[1], waypoints[2], waypoints[2]];
            let mut transform = Transform::IDENTITY;
            apply_behavior(
                &path(&repeated, PathMode::Once, true),
                t,
                &centers,
                &mut transform,
            );
            near(transform.translation, end);
            near(transform.forward().as_vec3(), leg);
        }
        // Ping-pong turns at the same distance.
        let mut transform = Transform::IDENTITY;
        apply_behavior(
            &path(&waypoints, PathMode::PingPong, false),
            path_length(&waypoints) as f64,
            &centers,
            &mut transform,
        );
        near(transform.translation, end);
    }

    #[test]
    fn a_loop_path_is_at_its_last_waypoint_just_before_it_wraps() {
        // The last distance below one lap: the walk's remainder rounds a
        // hair over the last leg.
        let waypoints = [
            [3.0, 0.0, 1.0],
            [1.0, 0.0, 4.0],
            [9.0, 0.0, 2.0],
            [7.0, 0.0, 0.0],
        ];
        let lap = path_length(&waypoints);
        let just_before = f32::from_bits(lap.to_bits() - 1);
        let centers = HashMap::new();
        let mut transform = Transform::IDENTITY;
        apply_behavior(
            &path(&waypoints, PathMode::Loop, false),
            just_before as f64,
            &centers,
            &mut transform,
        );
        near(transform.translation, Vec3::new(7.0, 0.0, 0.0));
        // At the lap itself it is back on the first.
        apply_behavior(
            &path(&waypoints, PathMode::Loop, false),
            lap as f64,
            &centers,
            &mut transform,
        );
        near(transform.translation, Vec3::new(3.0, 0.0, 1.0));
    }

    /// An id the registry gives to an entity not in this frame yet — a
    /// delete and a spawn under the same id, the new one reserved and not
    /// spawned — still resolves to the entity that carries it now.
    #[test]
    fn an_id_whose_registered_entity_is_not_here_yet_resolves_to_the_one_that_is() {
        use super::super::registry::GenEntityType;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<NameRegistry>()
            .init_resource::<BehaviorState>()
            .add_systems(Update, behavior_tick);
        let id = localgpt_world_types::EntityId(5);
        app.world_mut().spawn((
            Transform::from_xyz(10.0, 0.0, 0.0),
            GenEntity {
                entity_type: GenEntityType::Primitive,
                world_id: id,
            },
        ));
        let reserved = app.world_mut().spawn_empty().id();
        app.world_mut()
            .resource_mut::<NameRegistry>()
            .insert_with_id("rock".into(), reserved, id);
        let orbit = BehaviorDef::Orbit {
            center: Some(super::super::compat::id_key(5)),
            center_point: None,
            radius: 1.0,
            speed: 30.0,
            axis: [0.0, 1.0, 0.0],
            phase: 0.0,
            tilt: 0.0,
        };
        let moth = app
            .world_mut()
            .spawn((
                Transform::IDENTITY,
                EntityBehaviors {
                    behaviors: vec![instance(orbit, Transform::IDENTITY)],
                },
            ))
            .id();
        app.update();
        let at = app.world().get::<Transform>(moth).unwrap().translation;
        assert!(
            (at.distance(Vec3::new(10.0, 0.0, 0.0)) - 1.0).abs() < 1e-3,
            "the moth circles the rock, not the origin: {at}"
        );
    }

    /// A planet keyed along X that bobs, a moon that orbits it, and a rock
    /// nothing moves — in a Bevy world as a live package's scene holds them,
    /// with [`present_tick`] posing it.
    fn presented() -> (App, wt::WorldManifest, [Entity; 3]) {
        let manifest: wt::WorldManifest = serde_json::from_value(serde_json::json!({
            "version": 3, "meta": {"name": "presented"},
            "entities": [
                {"id": 1, "name": "planet",
                 "behaviors": [{"Bob": {"amplitude": 1, "frequency": 0.125}}],
                 "ext-cinematography": {"track": {"channels": {"translation": [
                    {"time_s": 0, "value": [0, 0, 0]}, {"time_s": 4, "value": [4, 0, 0]}]}}}},
                {"id": 2, "name": "moon", "transform": {"position": [0, 3, 0]},
                 "behaviors": [{"Orbit": {"center": 1, "radius": 1, "speed": 30}},
                               {"LookAt": {"target": 1}}]},
                {"id": 3, "name": "rock", "transform": {"position": [5, 0, 0]}}
            ]
        }))
        .unwrap();
        let (app, spawned) = presenting(&manifest);
        (app, manifest, [spawned[0], spawned[1], spawned[2]])
    }

    /// A live package's scene of `manifest`, with [`present_tick`] posing it.
    fn presenting(manifest: &wt::WorldManifest) -> (App, Vec<Entity>) {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<BehaviorState>()
            .insert_resource(LivePresentation::new(manifest.clone()))
            .add_systems(Update, present_tick.in_set(Present));
        let spawned = manifest.entities.iter().map(|authored| {
            let at = localgpt_world_bevy::transform(&authored.transform);
            let mut entity = app.world_mut().spawn((
                at,
                GenEntity {
                    entity_type: super::super::registry::GenEntityType::Primitive,
                    world_id: authored.id,
                },
            ));
            if !authored.behaviors.is_empty() {
                entity.insert(EntityBehaviors {
                    behaviors: authored
                        .behaviors
                        .iter()
                        .map(|def| instance(BehaviorDef::from(def), at))
                        .collect(),
                });
            }
            entity.id()
        });
        let spawned: Vec<Entity> = spawned.collect();
        (app, spawned)
    }

    #[test]
    fn one_track_that_does_not_read_stops_nothing_else_on_the_canvas() {
        // The actor's track has two keys at one time; the prop bobs.
        let manifest: wt::WorldManifest = serde_json::from_value(serde_json::json!({
            "version": 3, "meta": {"name": "broken"},
            "entities": [
                {"id": 1, "name": "actor", "transform": {"position": [1, 0, 0]},
                 "ext-cinematography": {"track": {"channels": {"translation": [
                    {"time_s": 0, "value": [0, 0, 0]}, {"time_s": 0, "value": [4, 0, 0]}]}}}},
                {"id": 2, "name": "prop", "transform": {"position": [0, 0, 3]},
                 "behaviors": [{"Bob": {"amplitude": 1, "frequency": 0.125}}]}
            ]
        }))
        .unwrap();
        let (mut app, spawned) = presenting(&manifest);
        held(&mut app, 2.0);
        app.update();
        near(
            drawn(&app, spawned[1]).translation,
            Vec3::new(0.0, 1.0, 3.0),
        );
        near(
            drawn(&app, spawned[0]).translation,
            Vec3::new(1.0, 0.0, 0.0),
        );
        held(&mut app, 6.0);
        app.update();
        near(
            drawn(&app, spawned[1]).translation,
            Vec3::new(0.0, -1.0, 3.0),
        );
        // The lint and a timed picture still refuse it.
        assert!(localgpt_world_agent::presentation::sample_at(&manifest, 2.0).is_err());
    }

    fn held(app: &mut App, at: f64) {
        app.world_mut().resource_mut::<LivePresentation>().clock = PresentationClock {
            at,
            playing: false,
            kept: true,
        };
    }

    fn drawn(app: &App, entity: Entity) -> Transform {
        *app.world().get::<Transform>(entity).unwrap()
    }

    #[test]
    fn a_live_package_is_drawn_where_its_sample_says_and_only_what_time_moves_is_touched() {
        let (mut app, manifest, [planet, moon, rock]) = presented();
        // The person's camera keeps the id Gen gave it, which here is the
        // keyed planet's: it is still the person's, never posed as the planet.
        let eye = Transform::from_xyz(5.0, 5.0, 5.0).looking_at(Vec3::ZERO, Vec3::Y);
        let person = app
            .world_mut()
            .spawn((
                eye,
                super::super::plugin::FlyCam,
                GenEntity {
                    entity_type: super::super::registry::GenEntityType::Camera,
                    world_id: wt::EntityId(1),
                },
            ))
            .id();
        for t in [0.0, 1.5, 2.0, 4.0, 0.25] {
            held(&mut app, t);
            // The rock is mid-drag in the person's hand: nothing time does
            // may put it back.
            let hand = Transform::from_xyz(5.0, 0.0, t as f32);
            *app.world_mut().get_mut::<Transform>(rock).unwrap() = hand;
            app.update();
            let sampled = localgpt_world_agent::presentation::sample_at(&manifest, t).unwrap();
            for (entity, authored) in [planet, moon].into_iter().zip(&sampled.entities) {
                let expected = localgpt_world_bevy::transform(&authored.transform);
                let got = drawn(&app, entity);
                near(got.translation, expected.translation);
                assert!(
                    got.rotation.dot(expected.rotation).abs() > 1.0 - 1e-5,
                    "{} at {t}: {:?} is not {:?}",
                    authored.name,
                    got.rotation,
                    expected.rotation
                );
            }
            assert_eq!(drawn(&app, rock), hand, "at {t}");
            assert_eq!(drawn(&app, person), eye, "at {t}");
        }
        // Two seconds in: the planet is 2 m along its keys and at the bob's
        // crest, sin(2π × 0.125 × 2) = 1; the moon circles the planet where
        // it is drawn, bob and all, and faces it.
        held(&mut app, 2.0);
        app.update();
        near(drawn(&app, planet).translation, Vec3::new(2.0, 1.0, 0.0));
        let from_centre = drawn(&app, moon).translation - Vec3::new(2.0, 1.0, 0.0);
        assert!((from_centre.length() - 1.0).abs() < 1e-4, "{from_centre}");
        assert!(drawn(&app, moon).forward().dot(-from_centre.normalize()) > 1.0 - 1e-4);
    }

    #[test]
    fn a_follower_is_drawn_where_the_timed_lint_puts_it() {
        // The lint and the canvas at one second agree on every entity the
        // time moves, the moon that reads the bobbing planet among them.
        let (mut app, manifest, [planet, moon, _]) = presented();
        for t in [0.0, 0.7, 2.0, 3.3] {
            held(&mut app, t);
            app.update();
            let report = localgpt_world_agent::lint::lint_at(&manifest, Some(t)).unwrap();
            for (entity, id) in [(planet, 1), (moon, 2)] {
                let pose = report.poses.iter().find(|pose| pose.id == id).unwrap();
                assert_eq!(
                    drawn(&app, entity),
                    localgpt_world_bevy::transform(&pose.local),
                    "#{id} at {t}"
                );
            }
        }
    }

    #[test]
    fn a_hidden_behavior_is_not_drawn_and_what_stops_moving_goes_back_once() {
        let (mut app, _, [planet, moon, _]) = presented();
        held(&mut app, 2.0);
        app.update();
        near(drawn(&app, planet).translation, Vec3::new(2.0, 1.0, 0.0));
        // The person hides the bob on the timeline: the keys still walk it,
        // and the moon follows it where it is drawn, not where it would bob.
        let mut shown = app.world_mut().get_mut::<EntityBehaviors>(planet).unwrap();
        shown.behaviors.clear();
        app.update();
        near(drawn(&app, planet).translation, Vec3::new(2.0, 0.0, 0.0));
        held(&mut app, 3.0);
        app.update();
        near(drawn(&app, planet).translation, Vec3::new(3.0, 0.0, 0.0));
        let from_centre = drawn(&app, moon).translation - Vec3::new(3.0, 0.0, 0.0);
        assert!((from_centre.length() - 1.0).abs() < 1e-4, "{from_centre}");

        // The moon's behaviors are hidden too: nothing moves it now, so it
        // goes back where the document stands it — once, and then it is the
        // person's to drag.
        app.world_mut()
            .get_mut::<EntityBehaviors>(moon)
            .unwrap()
            .behaviors
            .clear();
        app.update();
        assert_eq!(drawn(&app, moon), Transform::from_xyz(0.0, 3.0, 0.0));
        let hand = Transform::from_xyz(7.0, 7.0, 7.0);
        *app.world_mut().get_mut::<Transform>(moon).unwrap() = hand;
        held(&mut app, 3.5);
        app.update();
        assert_eq!(drawn(&app, moon), hand);
    }

    #[test]
    fn the_clock_runs_by_itself_unless_something_keeps_it_or_it_is_paused() {
        let (mut app, _, [planet, ..]) = presented();
        let clock = |app: &App| app.world().resource::<LivePresentation>().clock;
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(500));
        // Kept by nothing, playing: frame time moves it, and the keys with it.
        app.world_mut().resource_mut::<LivePresentation>().clock = PresentationClock {
            at: 1.0,
            playing: true,
            kept: false,
        };
        app.update();
        assert_eq!(clock(&app).at, 1.5);
        assert_eq!(drawn(&app, planet).translation.x, 1.5);
        // Gen's pause holds it.
        app.world_mut().resource_mut::<BehaviorState>().paused = true;
        app.update();
        assert_eq!(clock(&app).at, 1.5);
        app.world_mut().resource_mut::<BehaviorState>().paused = false;
        // So does a stop.
        app.world_mut()
            .resource_mut::<LivePresentation>()
            .clock
            .playing = false;
        app.update();
        assert_eq!(clock(&app).at, 1.5);
        // And a clock something keeps is that keeper's to move.
        app.world_mut().resource_mut::<LivePresentation>().clock = PresentationClock {
            at: 2.0,
            playing: true,
            kept: true,
        };
        app.update();
        assert_eq!(clock(&app).at, 2.0);
        assert_eq!(drawn(&app, planet).translation.x, 2.0);
    }

    #[test]
    fn test_apply_bounce_settled() {
        let def = BehaviorDef::Bounce {
            height: 3.0,
            gravity: 9.8,
            damping: 0.5,
            surface_y: 0.0,
        };
        let centers = HashMap::new();
        let mut transform = Transform::IDENTITY;

        // After a very long time, should be settled at surface_y
        apply_behavior(&def, 100.0, &centers, &mut transform);
        assert_eq!(transform.translation.y, 0.0);
    }
}
