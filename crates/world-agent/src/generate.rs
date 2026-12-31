//! Generators: a run of one is a change to a world like any other — one
//! batch, one entry, one undo — that keeps what made it.
//!
//! A run is a generator, its version, a seed, its settings and, for a
//! generator that takes one, a program. The same inputs make the same
//! things, byte for byte, so the entry can hold both: the record of the run,
//! as the log's `tool` op, and beside it the ordinary entities it made,
//! which every reader of the format draws without knowing any of this.
//!
//! Running again with other inputs keeps what a hand changed since. Nothing
//! about hand edits is stored: the old inputs are run again, and what stands
//! differently from what they make is what a hand did ([`plan`]). Each thing
//! is matched by its name, which is its place in the generator's plan
//! (`house-7`), so an edit to the seventh house stays on the seventh house.
//! An edited thing the new run no longer makes, a renamed one too, is kept,
//! never dropped, and listed ([`Run::kept`]). `tests.rs` beside this tries
//! mixes of the two by the hundred.
//!
//! The record's shape is a draft: the format has no place for it yet, and
//! its `tool` op is the one its log already has. When the format gives a
//! generated thing's root entity a record of its own, it moves there.
//!
//! No generator here calls a model or the network. What a model writes (a
//! program, some settings) is an input like any other, read as a stranger's.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use localgpt_world_sync::{OpLogEntry, SessionOp, ToolRecord, WorldDoc};
use localgpt_world_types as wt;
use openworldformat::sha256_hex;
use serde_json::{Map, Value, json};

mod seed;
#[cfg(test)]
mod tests;

pub use seed::{
    SEED_WORLD, SeedAsk, SeedWork, new_number, seed_ask, seed_code, seed_package, seed_recipe,
    seed_run,
};

/// The largest whole number every JSON reader keeps exactly.
const MAX_SEED: u64 = 9_007_199_254_740_991;
/// The longest program a record holds.
const MAX_PROGRAM: usize = 65_536;

/// What a generator is run with.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Inputs {
    pub seed: u64,
    pub params: Map<String, Value>,
    pub program: Option<String>,
}

/// What a run returns, before it is placed: a small world of its own, its
/// entities numbered from 1 with parents first, and the files they name.
pub struct Made {
    pub world: wt::WorldManifest,
    pub files: BTreeMap<String, Vec<u8>>,
    /// What the generator had to say, where it is not a refusal.
    pub notes: Vec<String>,
}

impl Made {
    /// The document's digest, over its canonical text: two machines that
    /// agree on it made the same things.
    pub fn sha256(&self) -> String {
        sha256_hex(openworldformat::package::manifest_text_of(&self.world).as_bytes())
    }
}

/// Something that makes part of a world, or all of it, from a seed.
pub trait Generator: Sync {
    /// Its name in a record, its producer's first. Never changed: records
    /// name it.
    fn name(&self) -> &'static str;
    /// The version it runs. A version never changes what it makes; a change
    /// is a new one, and the old goes on running.
    fn version(&self) -> u32;
    /// The inputs as they are recorded: checked, defaults filled in.
    fn read(&self, inputs: Inputs) -> Result<Inputs, String>;
    fn make(&self, inputs: &Inputs) -> Result<Made, String>;
}

/// The generators this build has.
pub fn generators() -> Vec<&'static dyn Generator> {
    vec![
        &SEED_WORLD,
        #[cfg(test)]
        &tests::BLOCKS,
    ]
}

/// A generator's name today. The seed world's records had a shorter one
/// before its producer's name went in front, and are read as if they had
/// not.
fn name_now(name: &str) -> &str {
    match name {
        "seed-world" => SEED_WORLD.name(),
        name => name,
    }
}

fn generator(name: &str) -> Result<&'static dyn Generator, String> {
    generators()
        .into_iter()
        .find(|g| g.name() == name_now(name))
        .ok_or_else(|| {
            let known: Vec<&str> = generators().iter().map(|g| g.name()).collect();
            format!(
                "no generator is named \"{name}\"; this app has: {}",
                known.join(", ")
            )
        })
}

/// A run that stands in a world: its record.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub generator: String,
    pub version: u32,
    pub inputs: Inputs,
    /// The entity everything it made hangs under.
    pub root: u64,
    /// What each thing's name starts with (`mill-village/`).
    pub prefix: String,
    /// The ids of what it made, in the run's own order; `None` for one a
    /// person removed.
    pub made: Vec<Option<u64>>,
    pub made_sha256: String,
    /// Things kept because a hand had changed them and the generator no
    /// longer makes them, with what hangs under them.
    pub kept: Vec<u64>,
}

impl Run {
    /// The record as the log's `tool` op.
    fn record(&self) -> ToolRecord {
        let mut args = Map::new();
        args.insert("version".into(), json!(self.version));
        args.insert("seed".into(), json!(self.inputs.seed));
        args.insert("params".into(), Value::Object(self.inputs.params.clone()));
        if let Some(program) = &self.inputs.program {
            args.insert("program".into(), json!(program));
        }
        args.insert("root".into(), json!(self.root));
        args.insert("prefix".into(), json!(self.prefix));
        args.insert("made".into(), json!(self.made));
        args.insert("made_sha256".into(), json!(self.made_sha256));
        if !self.kept.is_empty() {
            args.insert("kept".into(), json!(self.kept));
        }
        ToolRecord {
            tool: self.generator.clone(),
            args: Value::Object(args),
            result_hash: None,
            phase: None,
            timestamp_ms: None,
        }
    }

    /// Read back from an entry, when it is a run's.
    pub fn of(entry: &OpLogEntry) -> Option<Self> {
        entry.ops.iter().find_map(|op| match op {
            SessionOp::Tool(t) => Self::read(&t.tool, &t.args),
            _ => None,
        })
    }

    /// Read back from a `tool` op's name and arguments.
    pub fn read(generator: &str, args: &Value) -> Option<Self> {
        let args = args.as_object()?;
        let ids =
            |v: &Value| -> Option<Vec<u64>> { v.as_array()?.iter().map(Value::as_u64).collect() };
        Some(Self {
            generator: name_now(generator).to_string(),
            version: u32::try_from(args.get("version")?.as_u64()?).ok()?,
            inputs: Inputs {
                seed: args.get("seed")?.as_u64()?,
                params: args
                    .get("params")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default(),
                program: args
                    .get("program")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            },
            root: args.get("root")?.as_u64()?,
            prefix: args.get("prefix")?.as_str()?.to_string(),
            made: args
                .get("made")?
                .as_array()?
                .iter()
                .map(Value::as_u64)
                .collect(),
            made_sha256: args.get("made_sha256")?.as_str()?.to_string(),
            kept: args.get("kept").and_then(ids).unwrap_or_default(),
        })
    }

    /// For a receipt and for people: what ran, without its program.
    pub fn summary(&self) -> Value {
        json!({
            "generator": self.generator,
            "version": self.version,
            "seed": self.inputs.seed,
            "root": self.root,
            "made": self.made.iter().flatten().count(),
            "removed_by_hand": self.made.iter().filter(|id| id.is_none()).count(),
            "kept": self.kept,
        })
    }
}

/// The runs that stand after these entries, a path's, oldest first, given
/// the revisions on it that stand undone: the newest of each root that is
/// still in the world.
pub(crate) fn standing(path: &[&OpLogEntry], undone: &HashSet<u64>, doc: &WorldDoc) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    for entry in path {
        if undone.contains(&entry.revision) {
            continue;
        }
        if let Some(run) = Run::of(entry) {
            runs.retain(|r| r.root != run.root);
            runs.push(run);
        }
    }
    runs.retain(|r| doc.contains(r.root));
    runs
}

/// What an author asks: `{"generator", "seed", "params", "program", "root",
/// "fresh"}`.
///
/// With a `root` (an entity's id or name), that run is run again. Without
/// one, the newest standing run of the same generator is, or a new one is
/// placed where there is none. `fresh` places a new one and takes the
/// standing one out, hand edits and all.
#[derive(Clone, Debug)]
pub struct Request {
    generator: String,
    seed: Option<u64>,
    params: Option<Map<String, Value>>,
    program: Option<Option<String>>,
    root: Option<Value>,
    fresh: bool,
}

impl Request {
    pub fn read(raw: &Value) -> Result<Self, String> {
        let raw = raw
            .as_object()
            .ok_or("\"run\" is an object: {\"generator\", \"seed\", \"params\", \"program\"}")?;
        const KEYS: [&str; 6] = ["generator", "seed", "params", "program", "root", "fresh"];
        if let Some(key) = raw.keys().find(|k| !KEYS.contains(&k.as_str())) {
            return Err(format!(
                "a run has no \"{key}\"; it takes: {}",
                KEYS.join(", ")
            ));
        }
        let given = |key: &str| raw.get(key).filter(|v| !v.is_null());
        Ok(Self {
            generator: given("generator")
                .and_then(Value::as_str)
                .ok_or("a run names its \"generator\"")?
                .to_string(),
            seed: match given("seed") {
                None => None,
                Some(v) => Some(
                    v.as_u64()
                        .filter(|s| *s <= MAX_SEED)
                        .ok_or(format!("\"seed\" is a whole number from 0 to {MAX_SEED}"))?,
                ),
            },
            params: match given("params") {
                None => None,
                Some(Value::Object(p)) => Some(p.clone()),
                Some(_) => return Err("\"params\" is an object".into()),
            },
            program: match raw.get("program") {
                None => None,
                Some(Value::Null) => Some(None),
                Some(Value::String(p)) if p.len() <= MAX_PROGRAM => Some(Some(p.clone())),
                Some(Value::String(p)) => {
                    return Err(format!(
                        "the program is {} bytes, over the {MAX_PROGRAM} limit",
                        p.len()
                    ));
                }
                Some(_) => return Err("\"program\" is text".into()),
            },
            root: given("root").cloned(),
            fresh: match given("fresh") {
                None => false,
                Some(v) => v.as_bool().ok_or("\"fresh\" is true or false")?,
            },
        })
    }
}

/// A run worked out against a world: the batch that places it, and its
/// record.
pub struct Plan {
    pub ops: Vec<Value>,
    pub record: ToolRecord,
    pub run: Run,
    /// What a person should know: edits that won over the new run, things
    /// kept, what the generator said.
    pub notes: Vec<String>,
}

/// Work a run out against `doc`, whose standing runs these are. `next_id` is
/// the first id free on every branch. Writes the run's files into `assets`,
/// each named by its hash, so writing one twice changes nothing.
pub fn plan(
    doc: &WorldDoc,
    standing: &[Run],
    next_id: u64,
    assets: &Path,
    ask: &Request,
) -> Result<Plan, String> {
    let g = generator(&ask.generator)?;
    let named = match &ask.root {
        None => None,
        Some(root) => {
            let id = match root {
                Value::String(name) => doc
                    .get_by_name(name)
                    .map(|e| e.id.0)
                    .ok_or_else(|| format!("no entity is named \"{name}\""))?,
                other => other
                    .as_u64()
                    .ok_or("\"root\" is an entity's id or its name")?,
            };
            Some(
                standing
                    .iter()
                    .find(|r| r.root == id)
                    .ok_or_else(|| format!("entity {id} is not where a generator's run hangs"))?,
            )
        }
    };
    let old = named.or_else(|| standing.iter().rev().find(|r| r.generator == g.name()));
    if let Some(old) = old
        && old.generator != g.name()
    {
        return Err(format!(
            "that was made by \"{}\", not \"{}\"",
            old.generator,
            g.name()
        ));
    }
    // What the ask leaves out stays as the standing run had it.
    let was = old.filter(|_| !ask.fresh).map(|r| r.inputs.clone());
    let was = was.unwrap_or_default();
    let inputs = g.read(Inputs {
        seed: ask.seed.unwrap_or(was.seed),
        params: ask.params.clone().unwrap_or(was.params),
        program: ask.program.clone().unwrap_or(was.program),
    })?;
    let new = g.make(&inputs)?;
    std::fs::create_dir_all(assets).map_err(|e| format!("{}: {e}", assets.display()))?;
    for (name, bytes) in &new.files {
        let path = assets.join(name);
        if !path.exists() {
            crate::live::write_atomic(&path, bytes)
                .map_err(|e| format!("can't write {}: {e}", path.display()))?;
        }
    }

    let mut work = Work {
        doc,
        next_id,
        ops: Vec::new(),
        notes: new.notes.clone(),
    };
    let sha = new.sha256();
    let (root, prefix, made, kept) = match old {
        Some(old) if !ask.fresh => work.again(g, old, &new)?,
        _ => {
            let gone = old.map_or_else(HashSet::new, |old| work.take_out(g, old));
            work.place(&new, &gone)
        }
    };
    let run = Run {
        generator: g.name().into(),
        version: g.version(),
        inputs,
        root,
        prefix,
        made,
        made_sha256: sha,
        kept,
    };
    Ok(Plan {
        ops: work.ops,
        record: run.record(),
        run,
        notes: work.notes,
    })
}

struct Work<'a> {
    doc: &'a WorldDoc,
    next_id: u64,
    ops: Vec<Value>,
    notes: Vec<String>,
}

/// What a placed run is: its root, its names' prefix, the ids it made and
/// those kept.
type Placed = (u64, String, Vec<Option<u64>>, Vec<u64>);

/// The fields of an entity a hand's change is told apart in member by
/// member: a repainted house still moves with the plan.
const BY_MEMBER: [&str; 4] = ["transform", "material", "light", "audio"];
/// What a patch cannot carry, or a hand cannot change; and the name, which
/// the run never sets again and [`Thing::by_hand`] looks at by itself.
const NOT_COMPARED: [&str; 4] = ["id", "name", "chunk", "creation_id"];

/// A typed value as JSON, its floats the way they were written: through
/// text, so `0.1` is not `0.10000000149011612`.
fn as_json<T: serde::Serialize>(v: &T) -> Value {
    let text = serde_json::to_string(v).expect("a format type serializes");
    let mut value: Value = serde_json::from_str(&text).expect("its own JSON parses");
    if let Some(o) = value.as_object_mut() {
        o.retain(|_, v| !v.is_null());
    }
    value
}

/// An entity's name as a name for a run: lower case, dashes.
fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-');
    if out.is_empty() {
        "world".into()
    } else {
        out.into()
    }
}

/// One unit a hand can change: a field, or a member of one.
type Unit = (String, Option<String>);

/// The units in which `b` differs from `a`, two entities as JSON.
fn changed(a: &Map<String, Value>, b: &Map<String, Value>) -> Vec<Unit> {
    let mut out = Vec::new();
    let keys: HashSet<&String> = a.keys().chain(b.keys()).collect();
    let mut keys: Vec<&String> = keys.into_iter().collect();
    keys.sort();
    for key in keys {
        if NOT_COMPARED.contains(&key.as_str()) || a.get(key) == b.get(key) {
            continue;
        }
        match (a.get(key), b.get(key)) {
            (Some(Value::Object(x)), Some(Value::Object(y)))
                if BY_MEMBER.contains(&key.as_str()) =>
            {
                let members: HashSet<&String> = x.keys().chain(y.keys()).collect();
                let mut members: Vec<&String> = members.into_iter().collect();
                members.sort();
                for m in members {
                    if x.get(m) != y.get(m) {
                        out.push((key.clone(), Some(m.clone())));
                    }
                }
            }
            _ => out.push((key.clone(), None)),
        }
    }
    out
}

fn unit<'v>(of: &'v Map<String, Value>, (field, member): &Unit) -> Option<&'v Value> {
    let v = of.get(field)?;
    match member {
        None => Some(v),
        Some(m) => v.get(m),
    }
}

/// Put the hand's value of a unit on a thing.
fn put(on: &mut Map<String, Value>, (field, member): &Unit, value: Option<&Value>) {
    match (member, value) {
        (None, Some(v)) => {
            on.insert(field.clone(), v.clone());
        }
        (None, None) => {
            on.remove(field);
        }
        (Some(m), value) => {
            let whole = on.entry(field.clone()).or_insert_with(|| json!({}));
            if let Some(whole) = whole.as_object_mut() {
                match value {
                    Some(v) => whole.insert(m.clone(), v.clone()),
                    None => whole.remove(m),
                };
            }
        }
    }
}

fn say((field, member): &Unit) -> String {
    match member.as_deref() {
        Some("rotation_degrees") => "turn".into(),
        Some(m) if field == "transform" => m.into(),
        Some(m) => format!("{field} {}", m.replace('_', " ")),
        None => field.replace('_', " "),
    }
}

impl Work<'_> {
    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id - 1
    }

    fn spawn(&mut self, entity: Map<String, Value>) {
        self.ops.push(json!({"SpawnEntity": {"entity": entity}}));
    }

    /// The new run's things where nothing stands yet; `gone` is what this
    /// batch has already taken out, names and all.
    fn place(&mut self, new: &Made, gone: &HashSet<u64>) -> Placed {
        let taken = |name: &str| {
            self.doc
                .get_by_name(name)
                .is_some_and(|e| !gone.contains(&e.id.0))
        };
        let base = slug(&new.world.meta.name);
        let name = if taken(&base) {
            (2..)
                .map(|n| format!("{base}-{n}"))
                .find(|n| !taken(n))
                .expect("there is always another number")
        } else {
            base
        };
        let prefix = format!("{name}/");
        let mut names = Names::new(self.doc, new, &prefix);
        let root = self.id();
        self.spawn(Map::from_iter([
            ("id".into(), json!(root)),
            ("name".into(), json!(name)),
            ("transform".into(), json!({"position": [0.0, 0.0, 0.0]})),
        ]));
        let ids: Vec<Option<u64>> = new.world.entities.iter().map(|_| Some(self.id())).collect();
        for (e, id) in new.world.entities.iter().zip(&ids) {
            let mut thing = placed(e, &ids, root);
            thing.insert("id".into(), json!(id));
            thing.insert("name".into(), json!(names.free(e.name.as_str())));
            self.spawn(thing);
        }
        self.scene(new, None);
        (root, prefix, ids, Vec::new())
    }

    /// Take a run's things out with everything under them, and say what of
    /// a person's goes too.
    fn take_out(&mut self, g: &dyn Generator, old: &Run) -> HashSet<u64> {
        let gone: HashSet<u64> = under(old.root, &children(self.doc), |_| true)
            .into_iter()
            .collect();
        let ours: HashSet<u64> = old.made.iter().flatten().copied().collect();
        let mut hands = gone
            .iter()
            .filter(|id| **id != old.root && !ours.contains(id))
            .count();
        if let Ok((_, things)) = self.stands_as_made(g, old) {
            hands += things.iter().filter(|t| t.by_hand()).count();
        }
        if hands > 0 {
            self.notes.push(format!(
                "{} your hand had changed or added went with the world this replaces; undo \
                 brings it all back",
                count(hands, "thing")
            ));
        }
        self.ops.push(json!({"DeleteEntity": {"id": old.root}}));
        gone
    }

    /// What the old run made, each beside what stands of it now.
    fn stands_as_made(&self, g: &dyn Generator, old: &Run) -> Result<(Made, Vec<Thing>), String> {
        if old.version != g.version() {
            return Err(format!(
                "it was made by version {} of \"{}\" and this app runs version {}",
                old.version,
                old.generator,
                g.version()
            ));
        }
        let was = g.make(&old.inputs)?;
        if was.sha256() != old.made_sha256 || was.world.entities.len() != old.made.len() {
            return Err(format!(
                "what \"{}\" makes here is not what the record says it made",
                old.generator
            ));
        }
        let things = was
            .world
            .entities
            .iter()
            .zip(&old.made)
            .map(|(e, id)| {
                let stands = id.and_then(|id| self.doc.get(id));
                let full = format!("{}{}", old.prefix, e.name);
                Thing {
                    name: e.name.as_str().to_string(),
                    placed: placed(e, &old.made, old.root),
                    id: id.filter(|_| stands.is_some()),
                    renamed: stands
                        .map(|s| s.name.as_str())
                        .filter(|name| !same_name(name, &full))
                        .map(str::to_string),
                    stands: stands.and_then(|e| as_json(e).as_object().cloned()),
                }
            })
            .collect();
        Ok((was, things))
    }

    /// The new run over the old one, a hand's changes on top.
    fn again(&mut self, g: &dyn Generator, old: &Run, new: &Made) -> Result<Placed, String> {
        let (was_made, things) = self.stands_as_made(g, old).map_err(|why| {
            format!(
                "it can't be run again without losing what was changed by hand: {why}. Send \
                 \"fresh\": true to put a new one in its place"
            )
        })?;
        let was: HashMap<&str, &Thing> = things.iter().map(|t| (t.name.as_str(), t)).collect();
        let new_names: HashSet<&str> = new.world.entities.iter().map(|e| e.name.as_str()).collect();

        // What each new thing is: one that stands, one a hand removed, one
        // kept from before, or new.
        let mut made: Vec<Option<u64>> = Vec::with_capacity(new.world.entities.len());
        let mut fresh: HashSet<u64> = HashSet::new();
        let mut kept: Vec<u64> = old
            .kept
            .iter()
            .copied()
            .filter(|id| self.doc.contains(*id))
            .collect();
        let mut back = Vec::new();
        // Things whose new place is under one that a hand removed: they
        // keep the place they have.
        let mut settled: HashSet<u64> = HashSet::new();
        for e in &new.world.entities {
            let no_place = e.parent.is_some_and(|p| made[p.0 as usize - 1].is_none());
            let id = if let Some(t) = was.get(e.name.as_str()) {
                settled.extend(t.id.filter(|_| no_place));
                t.id
            } else {
                let full = format!("{}{}", old.prefix, e.name);
                let again = self
                    .doc
                    .get_by_name(&full)
                    .map(|e| e.id.0)
                    .filter(|id| kept.contains(id));
                if let Some(id) = again {
                    kept.retain(|k| *k != id);
                    back.push(e.name.to_string());
                    Some(id)
                } else if no_place {
                    None
                } else {
                    let id = self.id();
                    fresh.insert(id);
                    Some(id)
                }
            };
            made.push(id);
        }
        if !back.is_empty() {
            self.notes.push(format!(
                "{} made again, and stands as your hand left it",
                list(&back, "is", "are")
            ));
        }

        // What the new run no longer makes goes, unless a hand was on it or
        // on anything under it, or something has nowhere else to be: then
        // it stays, with all it had under it but what the run moves away.
        let children = children(self.doc);
        let ours: HashMap<u64, &Thing> = things.iter().filter_map(|t| Some((t.id?, t))).collect();
        let gone = |id: &u64| {
            ours.get(id)
                .is_some_and(|t| !new_names.contains(t.name.as_str()))
        };
        let held = |id: &u64| settled.contains(id) || ours.get(id).is_none_or(|t| t.by_hand());
        let mut orphans = Vec::new();
        let mut going: Vec<u64> = Vec::new();
        for t in &things {
            let Some(id) = t.id.filter(gone) else {
                continue;
            };
            let parent = self.doc.get(id).and_then(|e| e.parent);
            if parent.is_some_and(|p| gone(&p.0)) {
                continue;
            }
            if under(id, &children, |_| true).iter().any(held) {
                orphans.push(t.called(&old.prefix).to_string());
                kept.extend(under(id, &children, gone));
            } else {
                going.push(id);
            }
        }

        // New things first, parents before children, so what moves under
        // one finds it there; and who is under whom, as the batch goes on.
        let mut above: HashMap<u64, u64> = self
            .doc
            .entities()
            .filter_map(|e| Some((e.id.0, e.parent?.0)))
            .collect();
        let mut names = Names::new(self.doc, new, &old.prefix);
        for (e, id) in new.world.entities.iter().zip(&made) {
            let Some(id) = id.filter(|id| fresh.contains(id)) else {
                continue;
            };
            let mut thing = placed(e, &made, old.root);
            above.insert(id, parent_in(&thing).unwrap_or(old.root));
            thing.insert("id".into(), json!(id));
            thing.insert("name".into(), json!(names.free(e.name.as_str())));
            self.spawn(thing);
        }
        let (mut won, mut stayed) = (Vec::new(), Vec::new());
        for (e, id) in new.world.entities.iter().zip(&made) {
            let (Some(id), Some(t)) = (*id, was.get(e.name.as_str())) else {
                continue;
            };
            let Some(stands) = &t.stands else { continue };
            let mut will = placed(e, &made, old.root);
            let by_hand = changed(&t.placed, stands);
            // Where it goes is the run's to say, unless a hand said, or
            // there is no such place: it was removed, or is under this.
            let moved = by_hand.iter().any(|(field, _)| field == "parent");
            let into = parent_in(&will).filter(|_| !moved);
            if settled.contains(&id) || into.is_some_and(|p| line(p, &above).any(|a| a == id)) {
                for field in ["parent", "transform"] {
                    put(&mut will, &(field.into(), None), stands.get(field));
                }
                if by_hand.is_empty() {
                    stayed.push(t.called(&old.prefix).to_string());
                }
            }
            let mut target = will.clone();
            for u in by_hand {
                let hand = unit(stands, &u);
                if unit(&t.placed, &u) != unit(&will, &u) && unit(&will, &u) != hand {
                    won.push(format!("{} {}", t.called(&old.prefix), say(&u)));
                }
                put(&mut target, &u, hand);
            }
            match parent_in(&target) {
                Some(p) => above.insert(id, p),
                None => above.remove(&id),
            };
            if let Some(patch) = patch(stands, &target) {
                self.ops
                    .push(json!({"ModifyEntity": {"id": id, "patch": patch}}));
            }
        }
        if !won.is_empty() {
            self.notes.push(format!(
                "kept as your hand set {}, where the new run would have changed {}: {}",
                if won.len() == 1 { "it" } else { "them" },
                if won.len() == 1 { "it" } else { "them" },
                won.join(", ")
            ));
        }
        if !stayed.is_empty() {
            self.notes.push(format!(
                "{} left in place: your hand removed what the new run puts {} under",
                list(&stayed, "is", "are"),
                if stayed.len() == 1 { "it" } else { "them" }
            ));
        }

        // Out goes what is no longer made, once what moves has moved.
        for id in going {
            self.ops.push(json!({"DeleteEntity": {"id": id}}));
        }
        if !orphans.is_empty() {
            self.notes.push(format!(
                "{} no longer made, and kept because your hand was on {}: delete {} or leave {}",
                list(&orphans, "is", "are"),
                if orphans.len() == 1 { "it" } else { "them" },
                if orphans.len() == 1 { "it" } else { "them" },
                if orphans.len() == 1 { "it" } else { "them" },
            ));
        }
        kept.sort_unstable();
        self.scene(new, Some(&was_made));
        Ok((old.root, old.prefix.clone(), made, kept))
    }

    /// The sky, the camera and the avatar, for a run that makes a whole
    /// world: set, with what a hand changed since the last run left alone.
    fn scene(&mut self, new: &Made, was: Option<&Made>) {
        let mut patch = Map::new();
        let mut set =
            |field: &str, new: Option<Value>, was: Option<Value>, stands: Option<Value>| {
                let Some(Value::Object(mut target)) = new else {
                    return;
                };
                if let (Some(Value::Object(was)), Some(Value::Object(stands))) = (was, &stands) {
                    for key in was.keys().chain(stands.keys()) {
                        if was.get(key) != stands.get(key) {
                            put(&mut target, &(key.clone(), None), stands.get(key));
                        }
                    }
                }
                if let Some(Value::Object(stands)) = &stands {
                    if *stands == target {
                        return;
                    }
                    // The authority merges: what is to go is said.
                    for key in stands.keys() {
                        target.entry(key.clone()).or_insert(Value::Null);
                    }
                }
                patch.insert(field.into(), Value::Object(target));
            };
        let of = |m: &wt::WorldManifest| {
            (
                m.environment.as_ref().map(as_json),
                m.camera.as_ref().map(as_json),
                m.avatar.as_ref().map(as_json),
            )
        };
        let (env, camera, avatar) = of(&new.world);
        let (was_env, was_camera, was_avatar) = was.map_or((None, None, None), |w| of(&w.world));
        let doc = self.doc;
        set(
            "environment",
            env,
            was_env,
            doc.environment.as_ref().map(as_json),
        );
        set(
            "camera",
            camera,
            was_camera,
            doc.camera.as_ref().map(as_json),
        );
        set(
            "avatar",
            avatar,
            was_avatar,
            doc.avatar.as_ref().map(as_json),
        );
        // The world takes the run's name, unless a person named it.
        let meta = doc.meta();
        let ours = was.is_none_or(|w| w.world.meta.name == meta.name);
        if new.world.environment.is_some() && ours && meta.name != new.world.meta.name {
            let mut meta = as_json(&meta);
            meta["name"] = json!(new.world.meta.name);
            patch.insert("meta".into(), meta);
        }
        if !patch.is_empty() {
            self.ops.push(json!({"ModifyWorld": {"patch": patch}}));
        }
    }
}

/// One thing a run made: as it was placed, and as it stands.
struct Thing {
    /// The name it was made with, its place in the plan.
    name: String,
    placed: Map<String, Value>,
    /// `None` for one a hand removed.
    id: Option<u64>,
    stands: Option<Map<String, Value>>,
    /// The name a hand gave it.
    renamed: Option<String>,
}

impl Thing {
    /// It stands, and otherwise than it was placed.
    fn by_hand(&self) -> bool {
        let differs = |s| self.renamed.is_some() || !changed(&self.placed, s).is_empty();
        self.stands.as_ref().is_some_and(differs)
    }

    /// Its name for a person: the one it goes by, without the run's prefix.
    fn called(&self, prefix: &str) -> &str {
        match &self.renamed {
            Some(name) => name.strip_prefix(prefix).unwrap_or(name),
            None => &self.name,
        }
    }
}

/// `<name>-<n>`, from 2 up: what a name becomes where another thing has it.
/// It is the format's own rule for a branch that is folded in.
fn same_name(name: &str, made: &str) -> bool {
    let after = name.strip_prefix(made);
    after == Some("")
        || after
            .and_then(|rest| rest.strip_prefix('-'))
            .is_some_and(|n| {
                !n.starts_with('0') && n != "1" && n.parse::<u32>().is_ok_and(|n| n > 1)
            })
}

/// The names a run's new things take in a world where some may be taken.
struct Names<'a> {
    doc: &'a WorldDoc,
    prefix: &'a str,
    /// The plan's own, and those given out.
    spoken_for: HashSet<String>,
}

impl<'a> Names<'a> {
    fn new(doc: &'a WorldDoc, new: &Made, prefix: &'a str) -> Self {
        let full = |e: &wt::WorldEntity| format!("{prefix}{}", e.name);
        Self {
            doc,
            prefix,
            spoken_for: new.world.entities.iter().map(full).collect(),
        }
    }

    fn free(&mut self, name: &str) -> String {
        let full = format!("{}{name}", self.prefix);
        if self.doc.get_by_name(&full).is_none() {
            return full;
        }
        let next = (2..)
            .map(|n| format!("{full}-{n}"))
            .find(|n| self.doc.get_by_name(n).is_none() && !self.spoken_for.contains(n))
            .expect("there is always another number");
        self.spoken_for.insert(next.clone());
        next
    }
}

/// A made entity as it is placed: its parent and what it points at by the
/// ids given, everything with no parent under the root. Its own id and name
/// are left as made, for whoever places it.
fn placed(e: &wt::WorldEntity, ids: &[Option<u64>], root: u64) -> Map<String, Value> {
    let of = |id: u64| ids.get(id as usize - 1).copied().flatten().unwrap_or(root);
    let mut e = e.clone();
    e.parent = Some(wt::EntityId(e.parent.map_or(root, |p| of(p.0))));
    for b in &mut e.behaviors {
        match b {
            wt::BehaviorDef::Orbit {
                center: Some(wt::EntityRef::Id(id)),
                ..
            }
            | wt::BehaviorDef::LookAt {
                target: wt::EntityRef::Id(id),
            } => id.0 = of(id.0),
            _ => {}
        }
    }
    as_json(&e).as_object().cloned().unwrap_or_default()
}

/// The patch that makes what stands the target; `None` when it already is.
fn patch(stands: &Map<String, Value>, target: &Map<String, Value>) -> Option<Map<String, Value>> {
    let mut out = Map::new();
    for (field, _) in changed(stands, target) {
        if out.contains_key(&field) {
            continue;
        }
        let mut value = target.get(&field).cloned().unwrap_or(Value::Null);
        // The authority merges these: a member that is to go is said.
        if let (Value::Object(v), Some(Value::Object(now))) = (&mut value, stands.get(&field))
            && field != "audio"
        {
            for key in now.keys() {
                v.entry(key.clone()).or_insert(Value::Null);
            }
        }
        // A list is cleared by an empty one.
        if value.is_null() && matches!(field.as_str(), "behaviors" | "modulations" | "triggers") {
            value = json!([]);
        }
        out.insert(field, value);
    }
    (!out.is_empty()).then_some(out)
}

/// The parent a placed thing has, as JSON has it.
fn parent_in(thing: &Map<String, Value>) -> Option<u64> {
    thing.get("parent").and_then(Value::as_u64)
}

/// A thing and what it stands under, up to the top.
fn line(id: u64, above: &HashMap<u64, u64>) -> impl Iterator<Item = u64> + '_ {
    std::iter::successors(Some(id), |id| above.get(id).copied())
}

/// A thing and everything under it, going no further than what is `in_it`.
fn under(id: u64, children: &HashMap<u64, Vec<u64>>, in_it: impl Fn(&u64) -> bool) -> Vec<u64> {
    let mut all = vec![id];
    let mut next = 0;
    while let Some(id) = all.get(next) {
        next += 1;
        let more = children.get(id).into_iter().flatten().copied();
        all.extend(more.filter(&in_it));
    }
    all
}

fn children(doc: &WorldDoc) -> HashMap<u64, Vec<u64>> {
    let mut out: HashMap<u64, Vec<u64>> = HashMap::new();
    for e in doc.entities() {
        if let Some(p) = e.parent {
            out.entry(p.0).or_default().push(e.id.0);
        }
    }
    out
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// `a, b and c are`.
fn list(names: &[String], one: &str, many: &str) -> String {
    match names {
        [] => String::new(),
        [a] => format!("{a} {one}"),
        [most @ .., last] => format!("{} and {last} {many}", most.join(", ")),
    }
}
