//! A non-player character as the format's `ext-npc` extension writes it
//! (spec/extensions/npc.md, version 0.1): a block under the `ext-npc` key
//! of an entity's `extra` that marks it as a character and holds its walk,
//! whether it follows the ground and what it says. The body and the name
//! stay the entity's core fields.
//!
//! [`read`] takes a block as the page's "Reading" table says: a part it
//! cannot read is skipped, the smallest that holds it, and never fails the
//! load. [`write`] makes the block from what Gen runs, and [`save_block`]
//! carries every part of a loaded block that Gen still runs as it was read,
//! word for word, so a field Gen does not run comes back unchanged.

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use super::dialogue::{DialogueChoice, DialogueNode, DialogueTree, DialogueTrigger};

/// The key the block rides under in an entity's `extra`.
pub const EXTENSION: &str = "ext-npc";

/// The idle radius, in metres, when the block gives none.
pub const IDLE_RADIUS: f64 = 10.0;
/// A dialogue trigger's distance, in metres, when the block gives none.
pub const TRIGGER_DISTANCE: f64 = 5.0;
/// The legs of a wander's round, when the block gives none.
pub const WANDER_LEGS: u32 = 64;

/// How a patrol walks its points.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PatrolMode {
    #[default]
    Loop,
    PingPong,
    Once,
}

impl PatrolMode {
    pub fn as_str(self) -> &'static str {
        match self {
            PatrolMode::Loop => "loop",
            PatrolMode::PingPong => "ping_pong",
            PatrolMode::Once => "once",
        }
    }
}

/// A walk as the page states it, every value read or defaulted.
#[derive(Clone, Debug, PartialEq)]
pub enum Walk {
    /// Stands and turns to a visitor within `radius`; 0 or less never turns.
    Idle { radius: f64 },
    Patrol {
        points: Vec<[f64; 3]>,
        speed: f64,
        wait: f64,
        mode: PatrolMode,
        phase: f64,
    },
    Wander {
        /// `None`: the entity's authored position.
        center: Option<[f64; 3]>,
        radius: f64,
        speed: f64,
        wait: [f64; 2],
        seed: u64,
        legs: u32,
        phase: f64,
    },
}

/// A block as read: `walk` is `None` when it could not be read, and the
/// character then stands at its authored transform without turning.
#[derive(Clone, Debug, PartialEq)]
pub struct Read {
    pub walk: Option<Walk>,
    pub follows_ground: bool,
    pub ground_offset: f64,
    /// `None` when absent or unreadable: the character says nothing.
    pub dialogue: Option<DialogueTree>,
}

/// A field whose value is `null` reads as absent.
fn field<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    object.get(key).filter(|v| !v.is_null())
}

/// A finite number, or why the walk cannot be read.
fn number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|n| n.is_finite())
}

/// A finite number that stays finite in the `f32` Gen runs it as: one
/// beyond that range (`1e39`) is read as the page reads one that is not
/// finite.
fn gen_number(value: &Value) -> Option<f64> {
    number(value).filter(|n| (*n as f32).is_finite())
}

fn point(value: &Value) -> Option<[f64; 3]> {
    match value.as_array()?.as_slice() {
        [x, y, z] => Some([gen_number(x)?, gen_number(y)?, gen_number(z)?]),
        _ => None,
    }
}

/// A walk field: absent gives `default`, a value of the wrong type or not
/// finite gives `Err`, and the walk is not read.
fn walk_field<T>(
    walk: &Map<String, Value>,
    key: &str,
    default: T,
    parse: impl Fn(&Value) -> Option<T>,
) -> Result<T, ()> {
    match field(walk, key) {
        None => Ok(default),
        Some(value) => parse(value).ok_or(()),
    }
}

/// The largest integer a JSON number carries exactly: a seed is 0..2⁵³−1.
const MAX_SEED: u64 = (1 << 53) - 1;

fn seed(value: &Value) -> Option<u64> {
    if let Some(n) = value.as_u64() {
        return (n <= MAX_SEED).then_some(n);
    }
    // `12.0` is an integer written as a float; `12.5` and `-1` are not seeds.
    let n = value.as_f64()?;
    (n.fract() == 0.0 && n >= 0.0 && n <= MAX_SEED as f64).then_some(n as u64)
}

/// The walk under `value`, or `None` for one the page says not to run.
fn read_walk(value: Option<&Value>) -> Option<Walk> {
    let Some(value) = value else {
        return Some(Walk::Idle {
            radius: IDLE_RADIUS,
        });
    };
    let walk = value.as_object()?;
    let walk_of = |walk: &Map<String, Value>| -> Result<Walk, ()> {
        match field(walk, "kind").and_then(Value::as_str).ok_or(())? {
            "idle" => Ok(Walk::Idle {
                radius: walk_field(walk, "radius", IDLE_RADIUS, gen_number)?,
            }),
            "patrol" => Ok(Walk::Patrol {
                points: walk_field(walk, "points", Vec::new(), |v| {
                    v.as_array()?.iter().map(point).collect()
                })?,
                speed: walk_field(walk, "speed", 1.4, gen_number)?,
                // Less than 0 reads as 0.
                wait: walk_field(walk, "wait", 1.0, number)?.max(0.0),
                // A mode it does not know reads as `loop`; one that is not
                // a string is a field of the wrong type.
                mode: walk_field(walk, "mode", PatrolMode::Loop, |v| {
                    Some(match v.as_str()? {
                        "ping_pong" => PatrolMode::PingPong,
                        "once" => PatrolMode::Once,
                        _ => PatrolMode::Loop,
                    })
                })?,
                phase: walk_field(walk, "phase", 0.0, number)?,
            }),
            "wander" => {
                let [min, max] = walk_field(walk, "wait", [1.0, 3.0], |v| {
                    match v.as_array()?.as_slice() {
                        [min, max] => Some([number(min)?, number(max)?]),
                        _ => None,
                    }
                })?;
                // Below 0 reads as 0, then a max below the min as the min.
                let min = min.max(0.0);
                let max = max.max(0.0).max(min);
                Ok(Walk::Wander {
                    center: walk_field(walk, "center", None, |v| point(v).map(Some))?,
                    radius: walk_field(walk, "radius", 8.0, gen_number)?,
                    speed: walk_field(walk, "speed", 1.0, gen_number)?,
                    wait: [min, max],
                    seed: walk_field(walk, "seed", 0, seed)?,
                    // Outside 2..1024 it is clamped; not an integer, it is
                    // a field of the wrong type.
                    legs: walk_field(walk, "legs", WANDER_LEGS, |v| {
                        let n = number(v)?;
                        (n.fract() == 0.0).then(|| n.clamp(2.0, 1024.0) as u32)
                    })?,
                    phase: walk_field(walk, "phase", 0.0, number)?,
                })
            }
            _ => Err(()),
        }
    };
    walk_of(walk).ok()
}

/// The dialogue under `value`, or `None` for none it can read.
fn read_dialogue(value: Option<&Value>) -> Option<DialogueTree> {
    let dialogue = value?.as_object()?;
    // Nodes and choices it cannot read go first, then ids and `start`.
    let mut order: Vec<String> = Vec::new();
    let mut nodes: HashMap<String, DialogueNode> = HashMap::new();
    for node in field(dialogue, "nodes")?.as_array()? {
        let Some(node) = node.as_object() else {
            continue;
        };
        let (Some(id), Some(text)) = (
            field(node, "id").and_then(Value::as_str),
            field(node, "text").and_then(Value::as_str),
        ) else {
            continue;
        };
        let choices = field(node, "choices")
            .and_then(Value::as_array)
            .map(|choices| {
                choices
                    .iter()
                    .filter_map(Value::as_object)
                    .filter_map(|choice| {
                        Some(DialogueChoice {
                            text: field(choice, "text")?.as_str()?.to_string(),
                            next_node_id: field(choice, "next")
                                .and_then(Value::as_str)
                                .map(str::to_string),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let read = DialogueNode {
            id: id.to_string(),
            text: text.to_string(),
            speaker: field(node, "speaker")
                .and_then(Value::as_str)
                .map(str::to_string),
            choices,
        };
        // Two nodes of one id: no dialogue.
        if nodes.insert(id.to_string(), read).is_some() {
            return None;
        }
        order.push(id.to_string());
    }
    let start = match field(dialogue, "start") {
        None => order.first()?.clone(),
        Some(start) => start.as_str()?.to_string(),
    };
    if !nodes.contains_key(&start) {
        return None;
    }
    // A `next` that names no node ends the conversation.
    for node in nodes.values_mut() {
        for choice in &mut node.choices {
            if choice
                .next_node_id
                .as_ref()
                .is_some_and(|next| !order.contains(next))
            {
                choice.next_node_id = None;
            }
        }
    }
    // A trigger that is not an object, or an event it does not know (one
    // that is not a string among them), is a click with its defaults; an
    // absent event is a click that reads its own fields; a field it cannot
    // read is its default.
    let trigger = field(dialogue, "trigger").and_then(Value::as_object);
    let event = trigger.map(|t| field(t, "event").map(Value::as_str));
    let (trigger_kind, distance_key) = match event {
        Some(Some(Some("proximity"))) => (DialogueTrigger::Proximity, Some("radius")),
        Some(None | Some(Some("click"))) => (DialogueTrigger::Click, Some("max_distance")),
        _ => (DialogueTrigger::Click, None),
    };
    let distance = trigger
        .zip(distance_key)
        .and_then(|(t, key)| field(t, key))
        .and_then(gen_number)
        .unwrap_or(TRIGGER_DISTANCE);
    Some(DialogueTree {
        nodes,
        start_node: start,
        trigger: trigger_kind,
        trigger_radius: distance as f32,
    })
}

/// Read an entity's block. `None` when it is not an object: the entity is
/// not a character, and the block rides along in its record unread.
pub fn read(block: &Value) -> Option<Read> {
    let block = block.as_object()?;
    Some(Read {
        walk: read_walk(field(block, "walk")),
        follows_ground: field(block, "follows_ground")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        ground_offset: field(block, "ground_offset")
            .and_then(gen_number)
            .unwrap_or(0.0),
        dialogue: read_dialogue(field(block, "dialogue")),
    })
}

/// A number as the block writes it: an `f32` that Gen holds, by its
/// shortest decimal, so `1.2` is written `1.2` and not `1.2000000476837158`.
fn num(n: f64) -> Value {
    let short: f64 = (n as f32).to_string().parse().unwrap_or(n);
    let n = if (short as f32) == (n as f32) {
        short
    } else {
        n
    };
    serde_json::Number::from_f64(n).map_or(Value::Null, Value::Number)
}

fn point_json(p: [f64; 3]) -> Value {
    Value::Array(p.into_iter().map(num).collect())
}

/// The walk as the page writes it, every field of its kind given.
pub fn walk_json(walk: &Walk) -> Value {
    match walk {
        Walk::Idle { radius } => json!({"kind": "idle", "radius": num(*radius)}),
        Walk::Patrol {
            points,
            speed,
            wait,
            mode,
            phase,
        } => json!({
            "kind": "patrol",
            "points": points.iter().map(|p| point_json(*p)).collect::<Vec<_>>(),
            "speed": num(*speed),
            "wait": num(*wait),
            "mode": mode.as_str(),
            "phase": num(*phase),
        }),
        Walk::Wander {
            center,
            radius,
            speed,
            wait,
            seed,
            legs,
            phase,
        } => {
            let mut walk = json!({
                "kind": "wander",
                "radius": num(*radius),
                "speed": num(*speed),
                "wait": [num(wait[0]), num(wait[1])],
                "seed": seed,
                "legs": legs,
                "phase": num(*phase),
            });
            if let Some(center) = center {
                walk["center"] = point_json(*center);
            }
            walk
        }
    }
}

/// The dialogue as the page writes it: the start node first, then the rest
/// by id, since Gen keeps its nodes by id and not in an order.
pub fn dialogue_json(dialogue: &DialogueTree) -> Value {
    let mut ids: Vec<&String> = dialogue.nodes.keys().collect();
    ids.sort_by_key(|id| (**id != dialogue.start_node, *id));
    let nodes: Vec<Value> = ids
        .into_iter()
        .map(|id| {
            let node = &dialogue.nodes[id];
            let mut out = json!({"id": node.id, "text": node.text});
            if let Some(speaker) = &node.speaker {
                out["speaker"] = json!(speaker);
            }
            if !node.choices.is_empty() {
                out["choices"] = node
                    .choices
                    .iter()
                    .map(|c| {
                        // A `next` that names no node would be refused at
                        // intake: it ends the conversation, as `null` does.
                        let next = c
                            .next_node_id
                            .as_ref()
                            .filter(|next| dialogue.nodes.contains_key(*next));
                        json!({"text": c.text, "next": next})
                    })
                    .collect();
            }
            out
        })
        .collect();
    let distance = num(dialogue.trigger_radius as f64);
    let trigger = match dialogue.trigger {
        DialogueTrigger::Click => json!({"event": "click", "max_distance": distance}),
        DialogueTrigger::Proximity => json!({"event": "proximity", "radius": distance}),
    };
    json!({"start": dialogue.start_node, "trigger": trigger, "nodes": nodes})
}

/// Whether Gen can write `dialogue` as the page reads it: a start node that
/// is one of its nodes. A dialogue that is not is left out of the block.
pub fn writable(dialogue: &DialogueTree) -> bool {
    dialogue.nodes.contains_key(&dialogue.start_node)
}

/// What Gen runs for a character, as the block writes it.
#[derive(Clone, Debug, PartialEq)]
pub struct Character {
    /// `None`: a walk the block holds and Gen did not read.
    pub walk: Option<Walk>,
    pub follows_ground: bool,
    pub ground_offset: f64,
    pub dialogue: Option<DialogueTree>,
}

impl From<Read> for Character {
    fn from(read: Read) -> Self {
        Self {
            walk: read.walk,
            follows_ground: read.follows_ground,
            ground_offset: read.ground_offset,
            dialogue: read.dialogue,
        }
    }
}

/// The block for a character Gen made, with no block loaded before it.
pub fn write(character: &Character) -> Value {
    let mut block = Map::new();
    if let Some(walk) = &character.walk {
        block.insert("walk".into(), walk_json(walk));
    }
    block.insert("follows_ground".into(), json!(character.follows_ground));
    block.insert("ground_offset".into(), num(character.ground_offset));
    if let Some(dialogue) = character.dialogue.as_ref().filter(|d| writable(d)) {
        block.insert("dialogue".into(), dialogue_json(dialogue));
    }
    Value::Object(block)
}

/// The block to save for a character: `write`'s, except that a part Gen
/// runs as it was loaded (`loaded`, what Gen made of the block `carried`)
/// is the loaded block's part word for word, and every key of the loaded
/// block that Gen does not run rides along. A walk Gen changed is written
/// whole from what Gen runs, keeping only the loaded walk's keys the page
/// does not name when it is of the same kind.
pub fn save_block(character: &Character, loaded: Option<(&Value, &Character)>) -> Value {
    let Some((Value::Object(carried), was)) = loaded else {
        return write(character);
    };
    let fresh = write(character);
    let mut block = carried.clone();
    let mut part = |key: &str, same: bool| {
        if same {
            return;
        }
        match fresh.get(key) {
            Some(value) => {
                block.insert(key.into(), value.clone());
            }
            None => {
                block.remove(key);
            }
        }
    };
    part(
        "follows_ground",
        character.follows_ground == was.follows_ground,
    );
    part(
        "ground_offset",
        character.ground_offset == was.ground_offset,
    );
    part("dialogue", character.dialogue == was.dialogue);
    if character.walk != was.walk {
        let mut walk = fresh.get("walk").cloned().unwrap_or(Value::Null);
        if let (Some(Value::Object(before)), Value::Object(now)) = (carried.get("walk"), &mut walk)
            && before.get("kind") == now.get("kind")
        {
            for (key, value) in before {
                now.entry(key.clone()).or_insert_with(|| value.clone());
            }
        }
        match walk {
            Value::Null => block.remove("walk"),
            walk => block.insert("walk".into(), walk),
        };
    }
    Value::Object(block)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_json(block: Value) -> Read {
        read(&block).expect("a character")
    }

    /// The page's own example block reads as written.
    #[test]
    fn the_pages_example_reads_as_written() {
        let read = read_json(json!({
            "walk": {"kind": "patrol", "points": [[4, 0.9, -2], [4, 0.9, 6], [-3, 0.9, 6]],
                     "speed": 1.2, "wait": 1.0, "mode": "ping_pong"},
            "follows_ground": true, "ground_offset": 0.9,
            "dialogue": {
                "start": "hello",
                "trigger": {"event": "click", "max_distance": 3.0, "prompt": "Talk"},
                "nodes": [
                    {"id": "hello", "text": "Evening. Looking for the ferry?",
                     "choices": [{"text": "Yes, where is it?", "next": "ferry"},
                                 {"text": "Just walking.", "next": null}]},
                    {"id": "ferry", "speaker": "Mara", "text": "Down the steps, past the lanterns."}]}}));
        assert_eq!(
            read.walk,
            Some(Walk::Patrol {
                points: vec![[4.0, 0.9, -2.0], [4.0, 0.9, 6.0], [-3.0, 0.9, 6.0]],
                speed: 1.2,
                wait: 1.0,
                mode: PatrolMode::PingPong,
                phase: 0.0,
            })
        );
        assert!(read.follows_ground);
        assert_eq!(read.ground_offset, 0.9);
        let dialogue = read.dialogue.expect("a dialogue");
        assert_eq!(dialogue.start_node, "hello");
        assert_eq!(dialogue.trigger, DialogueTrigger::Click);
        assert_eq!(dialogue.trigger_radius, 3.0);
        assert_eq!(
            dialogue.nodes["hello"].choices[0].next_node_id.as_deref(),
            Some("ferry")
        );
        assert_eq!(dialogue.nodes["hello"].choices[1].next_node_id, None);
        assert_eq!(dialogue.nodes["ferry"].speaker.as_deref(), Some("Mara"));
    }

    /// An empty block is a character that stands and turns within 10 m,
    /// with nothing to say; one that is not an object is no character.
    #[test]
    fn the_defaults_and_a_block_that_is_no_object() {
        let read = read_json(json!({}));
        assert_eq!(read.walk, Some(Walk::Idle { radius: 10.0 }));
        assert!(!read.follows_ground);
        assert_eq!(read.ground_offset, 0.0);
        assert!(read.dialogue.is_none());
        assert!(super::read(&json!("guard")).is_none());
        assert!(super::read(&json!(null)).is_none());
        assert!(super::read(&json!([1, 2])).is_none());
    }

    /// The "Reading" table, row by row: what cannot be read is skipped, the
    /// smallest part that holds it, and nothing panics.
    #[test]
    fn what_cannot_be_read_is_skipped_by_the_smallest_part() {
        let walk_of = |walk: Value| read_json(json!({"walk": walk})).walk;
        // No walk: an unknown kind, no kind, not an object.
        assert_eq!(walk_of(json!({"kind": "fly"})), None);
        assert_eq!(walk_of(json!({"speed": 2})), None);
        assert_eq!(walk_of(json!("patrol")), None);
        // A field of the wrong type, or not a finite number.
        assert_eq!(walk_of(json!({"kind": "patrol", "speed": "fast"})), None);
        assert_eq!(walk_of(json!({"kind": "idle", "radius": [1]})), None);
        assert_eq!(walk_of(json!({"kind": "patrol", "points": [[0, 0]]})), None);
        // A seed that is a number but no integer in 0..2⁵³−1.
        for seed in [json!(12.5), json!(-1), json!(1u64 << 60)] {
            assert_eq!(
                walk_of(json!({"kind": "wander", "seed": seed})),
                None,
                "{seed}"
            );
        }
        assert!(matches!(
            walk_of(json!({"kind": "wander", "seed": 12.0})),
            Some(Walk::Wander { seed: 12, .. })
        ));
        // An unknown mode is a loop; `legs` outside 2..1024 is clamped; a
        // negative wait is 0, and a wander's max below its min is its min.
        assert!(matches!(
            walk_of(json!({"kind": "patrol", "mode": "zigzag", "wait": -3})),
            Some(Walk::Patrol {
                mode: PatrolMode::Loop,
                wait: 0.0,
                ..
            })
        ));
        assert!(matches!(
            walk_of(json!({"kind": "wander", "legs": 5000, "wait": [3, 1]})),
            Some(Walk::Wander {
                legs: 1024,
                wait: [3.0, 3.0],
                ..
            })
        ));
        assert!(matches!(
            walk_of(json!({"kind": "wander", "legs": 1, "wait": [-2, -1]})),
            Some(Walk::Wander {
                legs: 2,
                wait: [0.0, 0.0],
                ..
            })
        ));
        // `null` reads as absent: the default.
        assert_eq!(walk_of(json!(null)), Some(Walk::Idle { radius: 10.0 }));
        assert_eq!(
            walk_of(json!({"kind": "idle", "radius": null})),
            Some(Walk::Idle { radius: 10.0 })
        );
        // A field the page does not name is ignored, the walk still read.
        assert_eq!(
            walk_of(json!({"kind": "idle", "radius": 4, "mood": "grumpy"})),
            Some(Walk::Idle { radius: 4.0 })
        );

        let dialogue_of = |dialogue: Value| {
            read_json(json!({"walk": {"kind": "idle"}, "dialogue": dialogue})).dialogue
        };
        let hello = json!({"id": "hello", "text": "Hi."});
        // A start that names no node: no dialogue, and the walk still runs.
        let read = read_json(json!({
            "walk": {"kind": "idle", "radius": 3},
            "dialogue": {"start": "bye", "nodes": [hello]}}));
        assert!(read.dialogue.is_none());
        assert_eq!(read.walk, Some(Walk::Idle { radius: 3.0 }));
        // Two nodes of one id; nodes that are not a list; no node left.
        assert!(dialogue_of(json!({"nodes": [hello, hello]})).is_none());
        assert!(dialogue_of(json!({"nodes": {"hello": hello}})).is_none());
        assert!(dialogue_of(json!({"nodes": [{"id": "x"}]})).is_none());
        assert!(dialogue_of(json!("hello")).is_none());
        // A node without text is dropped before `start` is checked, and a
        // choice without text, and a `next` that names no node ends it.
        let tree = dialogue_of(json!({"nodes": [
            {"id": "mute"},
            {"id": "hello", "text": "Hi.", "choices": [
                {"next": "hello"}, {"text": "Where?", "next": "mute"}]}]}))
        .expect("the readable node");
        assert_eq!(tree.start_node, "hello");
        assert_eq!(tree.nodes.len(), 1);
        assert_eq!(tree.nodes["hello"].choices.len(), 1);
        assert_eq!(tree.nodes["hello"].choices[0].next_node_id, None);
        // Choices that are not a list: the node has none.
        let tree = dialogue_of(json!({"nodes": [
            {"id": "hello", "text": "Hi.", "choices": "yes"}]}))
        .unwrap();
        assert!(tree.nodes["hello"].choices.is_empty());
        // A trigger it cannot read is a click with its defaults; a field of
        // the other event is ignored; a known event's unreadable field is
        // its default.
        for trigger in [
            json!("soon"),
            json!({"event": "gaze", "radius": 9}),
            json!({"event": "click", "radius": 9}),
            json!({"event": "click", "max_distance": "far"}),
        ] {
            let tree = dialogue_of(json!({"trigger": trigger, "nodes": [hello]})).unwrap();
            assert_eq!(tree.trigger, DialogueTrigger::Click, "{trigger}");
            assert_eq!(tree.trigger_radius, 5.0, "{trigger}");
        }
        let tree = dialogue_of(
            json!({"trigger": {"event": "proximity", "radius": 2.5}, "nodes": [hello]}),
        )
        .unwrap();
        assert_eq!(tree.trigger, DialogueTrigger::Proximity);
        assert_eq!(tree.trigger_radius, 2.5);
        // Wrong types at the top read as their defaults.
        let read = read_json(json!({"follows_ground": "yes", "ground_offset": "high"}));
        assert!(!read.follows_ground);
        assert_eq!(read.ground_offset, 0.0);
    }

    /// A value Gen runs as an `f32` that is beyond its range reads as one
    /// that is not finite: no walk, and a ground offset or a trigger
    /// distance at its default.
    #[test]
    fn values_beyond_f32_read_as_not_finite() {
        let walk_of = |walk: Value| read_json(json!({"walk": walk})).walk;
        // A value Gen runs that is beyond `f32` is read as one that is not
        // finite: no walk. One Gen does not run (a phase) is still read.
        assert_eq!(
            walk_of(json!({"kind": "patrol", "points": [[0, 0, 0], [1e39, 0, 0]]})),
            None
        );
        for (kind, key) in [
            ("patrol", "speed"),
            ("wander", "radius"),
            ("wander", "speed"),
            ("idle", "radius"),
        ] {
            assert_eq!(
                walk_of(json!({"kind": kind, key: 1e39, "seed": 1})),
                None,
                "{kind} {key}"
            );
        }
        assert_eq!(
            walk_of(json!({"kind": "wander", "center": [0, -1e39, 0], "seed": 1})),
            None
        );
        assert!(matches!(
            walk_of(json!({"kind": "patrol", "phase": 1e39})),
            Some(Walk::Patrol { .. })
        ));
        assert_eq!(
            read_json(json!({"ground_offset": -1e39})).ground_offset,
            0.0
        );
        let read = read_json(json!({"dialogue": {
            "trigger": {"event": "proximity", "radius": 1e39},
            "nodes": [{"id": "hello", "text": "Hi."}]}}));
        assert_eq!(read.dialogue.unwrap().trigger_radius, 5.0);
    }

    /// An event that is present and no string is one the page does not
    /// know: a click with its defaults; an absent event reads its own.
    #[test]
    fn an_event_that_is_no_string_is_a_click_with_its_defaults() {
        let hello = json!({"id": "hello", "text": "Hi."});
        let dialogue_of = |dialogue: Value| read_json(json!({"dialogue": dialogue})).dialogue;
        let tree =
            dialogue_of(json!({"trigger": {"event": 7, "max_distance": 9}, "nodes": [hello]}))
                .unwrap();
        assert_eq!(tree.trigger, DialogueTrigger::Click);
        assert_eq!(tree.trigger_radius, 5.0);
        let tree = dialogue_of(json!({"trigger": {"max_distance": 9}, "nodes": [hello]})).unwrap();
        assert_eq!(tree.trigger, DialogueTrigger::Click);
        assert_eq!(tree.trigger_radius, 9.0);
    }

    fn tree() -> DialogueTree {
        let node = |id: &str, text: &str, choices: Vec<DialogueChoice>| DialogueNode {
            id: id.into(),
            text: text.into(),
            speaker: None,
            choices,
        };
        DialogueTree {
            nodes: [
                node(
                    "hello",
                    "Mind the steps.",
                    vec![DialogueChoice {
                        text: "Which steps?".into(),
                        next_node_id: Some("steps".into()),
                    }],
                ),
                node("steps", "The ones by the water.", vec![]),
            ]
            .into_iter()
            .map(|n| (n.id.clone(), n))
            .collect(),
            start_node: "hello".into(),
            trigger: DialogueTrigger::Proximity,
            trigger_radius: 4.0,
        }
    }

    /// Each walk kind is written with every field of its kind, and only
    /// those, and reads back as it was written.
    #[test]
    fn each_walk_kind_writes_the_pages_shape() {
        let walks = [
            (
                Walk::Idle { radius: 10.0 },
                json!({"kind": "idle", "radius": 10.0}),
            ),
            (
                Walk::Patrol {
                    points: vec![[0.0, 0.0, 0.0], [6.0, 0.0, 0.0]],
                    speed: 1.4,
                    wait: 1.0,
                    mode: PatrolMode::Loop,
                    phase: 0.0,
                },
                json!({"kind": "patrol", "points": [[0.0, 0.0, 0.0], [6.0, 0.0, 0.0]],
                       "speed": 1.4, "wait": 1.0, "mode": "loop", "phase": 0.0}),
            ),
            (
                Walk::Wander {
                    center: Some([1.0, 0.0, 2.0]),
                    radius: 8.0,
                    speed: 1.8,
                    wait: [2.0, 5.0],
                    seed: 12,
                    legs: 64,
                    phase: 0.0,
                },
                json!({"kind": "wander", "center": [1.0, 0.0, 2.0], "radius": 8.0,
                       "speed": 1.8, "wait": [2.0, 5.0], "seed": 12, "legs": 64,
                       "phase": 0.0}),
            ),
        ];
        for (walk, shape) in walks {
            let character = Character {
                walk: Some(walk.clone()),
                follows_ground: true,
                ground_offset: 0.9,
                dialogue: None,
            };
            let block = write(&character);
            assert_eq!(block["walk"], shape);
            assert_eq!(block["follows_ground"], json!(true));
            assert_eq!(block["ground_offset"], json!(0.9));
            assert!(block.get("dialogue").is_none());
            assert_eq!(Character::from(read_json(block)), character);
        }
    }

    /// A dialogue writes its start, its trigger in the core's shape for its
    /// event, and its nodes start first, and reads back the same tree.
    #[test]
    fn a_dialogue_writes_and_reads_back() {
        let dialogue = tree();
        let block = dialogue_json(&dialogue);
        assert_eq!(
            block,
            json!({"start": "hello",
                   "trigger": {"event": "proximity", "radius": 4.0},
                   "nodes": [
                     {"id": "hello", "text": "Mind the steps.",
                      "choices": [{"text": "Which steps?", "next": "steps"}]},
                     {"id": "steps", "text": "The ones by the water."}]})
        );
        let read = read_json(json!({"dialogue": block}));
        assert_eq!(read.dialogue, Some(dialogue));
        // A start that is no node is not written: intake would refuse it.
        let mut broken = tree();
        broken.start_node = "gone".into();
        let block = write(&Character {
            walk: Some(Walk::Idle { radius: 10.0 }),
            follows_ground: false,
            ground_offset: 0.0,
            dialogue: Some(broken),
        });
        assert!(block.get("dialogue").is_none());
    }

    /// What Gen runs as it was loaded is saved word for word: a field Gen
    /// does not run (a prompt, a key the page does not name, a walk Gen
    /// could not read) comes back unchanged. What Gen changed is written,
    /// and a walk of the same kind keeps the fields Gen does not hold.
    #[test]
    fn a_loaded_block_is_carried_where_gen_did_not_change_it() {
        let carried = json!({
            "walk": {"kind": "fly", "altitude": 3},
            "follows_ground": true,
            "mood": "grumpy",
            "dialogue": {"trigger": {"event": "click", "prompt": "Talk"},
                         "nodes": [{"id": "hello", "text": "Hi."}]}});
        let was = Character::from(read_json(carried.clone()));
        assert_eq!(was.walk, None);
        assert_eq!(save_block(&was, Some((&carried, &was))), carried);

        // A new dialogue replaces the old one whole; the rest rides along.
        let mut now = was.clone();
        now.dialogue = Some(tree());
        let saved = save_block(&now, Some((&carried, &was)));
        assert_eq!(saved["walk"], carried["walk"]);
        assert_eq!(saved["mood"], json!("grumpy"));
        assert_eq!(saved["dialogue"], dialogue_json(&tree()));

        // A patrol moved is written from what Gen runs: its own mode.
        let carried = json!({"walk": {"kind": "patrol", "points": [[0, 0, 0], [2, 0, 0]],
                                      "mode": "once", "phase": 2.5}});
        let was = Character::from(read_json(carried.clone()));
        let mut now = was.clone();
        now.walk = Some(Walk::Patrol {
            points: vec![[1.0, 0.0, 0.0], [3.0, 0.0, 0.0]],
            speed: 1.4,
            wait: 1.0,
            mode: PatrolMode::Loop,
            phase: 0.0,
        });
        let saved = save_block(&now, Some((&carried, &was)));
        assert_eq!(
            saved["walk"]["points"],
            json!([[1.0, 0.0, 0.0], [3.0, 0.0, 0.0]])
        );
        assert_eq!(saved["walk"]["mode"], json!("loop"));
        // A walk changed to another kind drops the old kind's fields.
        now.walk = Some(Walk::Idle { radius: 2.0 });
        let saved = save_block(&now, Some((&carried, &was)));
        assert_eq!(saved["walk"], json!({"kind": "idle", "radius": 2.0}));
    }
}
