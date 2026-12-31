//! Runs over a world that hands were on, with a plan small enough to try
//! every mix of the two.

use std::collections::{BTreeMap, HashMap, HashSet};

use localgpt_seed::maths::{Pcg, stream};
use localgpt_world_types as wt;
use serde_json::{Value, json};

use super::{Generator, Inputs, Made, Run, as_json, same_name};
use crate::headless::{self, Command};
use crate::live::{LiveWorld, UndoScope};

/// Coloured blocks, one to a line of its program: `name parent colour x`,
/// with `-` for no parent.
pub(super) struct Blocks;
pub(super) static BLOCKS: Blocks = Blocks;

impl Generator for Blocks {
    fn name(&self) -> &'static str {
        "test-blocks"
    }

    fn version(&self) -> u32 {
        1
    }

    fn read(&self, inputs: Inputs) -> Result<Inputs, String> {
        Ok(inputs)
    }

    fn make(&self, inputs: &Inputs) -> Result<Made, String> {
        let mut world = wt::WorldManifest::new("Blocks");
        let mut ids = HashMap::new();
        for (i, line) in inputs.program.iter().flat_map(|p| p.lines()).enumerate() {
            let [name, parent, colour, x] = line.split(' ').collect::<Vec<_>>()[..] else {
                return Err(format!("line {}: name parent colour x", i + 1));
            };
            let id = i as u64 + 1;
            ids.insert(name, id);
            let raw = json!({
                "id": id, "name": name, "parent": ids.get(parent),
                "transform": {"position": [x.parse::<f32>().map_err(|e| e.to_string())?, 0.0, 0.0]},
                "shape": {"Cuboid": {"x": 1.0, "y": 1.0, "z": 1.0}},
                "material": {"roughness": colour.parse::<f32>().map_err(|e| e.to_string())?},
            });
            world
                .entities
                .push(serde_json::from_value(raw).map_err(|e| e.to_string())?);
        }
        Ok(Made {
            world,
            files: BTreeMap::new(),
            notes: Vec::new(),
        })
    }
}

/// A plan of some of eight names, each under one before it or none: what
/// is under what changes from plan to plan.
fn some_plan(r: &mut Pcg) -> String {
    let mut names = ["a", "b", "c", "d", "e", "f", "g", "a-2"];
    for i in (1..names.len()).rev() {
        names.swap(i, r.pick(i + 1));
    }
    let many = 2 + r.pick(6);
    (0..many)
        .map(|i| {
            let parent = r.pick(i * 2 + 1).checked_sub(i);
            let parent = parent.filter(|p| *p < i).map_or("-", |p| names[p]);
            let colour = r.pick(90) as f64 / 100.0;
            format!("{} {parent} {colour} {}", names[i], r.pick(50))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn thing(live: &LiveWorld, id: u64) -> Option<Value> {
    live.head().get(id).map(as_json)
}

fn all(live: &LiveWorld) -> HashMap<u64, Value> {
    live.head()
        .entities()
        .map(|e| (e.id.0, as_json(e)))
        .collect()
}

/// What a hand sets, by where it is in a thing's JSON.
const HANDS: [&str; 4] = [
    "/name",
    "/parent",
    "/transform/position",
    "/material/roughness",
];

/// Whether a value is what the plan gave that field.
fn is_planned(plan: &str, run: &Run, id: u64, field: &str, value: &Value) -> bool {
    let at = |name: &str| plan.lines().position(|l| l.split(' ').next() == Some(name));
    let Some(line) = run.made.iter().position(|m| *m == Some(id)) else {
        return false;
    };
    let line: Vec<&str> = plan.lines().nth(line).unwrap().split(' ').collect();
    match field {
        "/parent" => {
            let over = at(line[1]).and_then(|i| run.made[i]).unwrap_or(run.root);
            value.as_u64() == Some(over)
        }
        "/name" => same_name(
            value.as_str().unwrap(),
            &format!("{}{}", run.prefix, line[0]),
        ),
        _ => false,
    }
}

/// Whatever hands do between runs, and however the plans differ: nothing a
/// hand was on goes, what it set stands as it set it, and the record knows
/// everything the runs made.
#[test]
fn no_mix_of_hands_and_plans_loses_what_a_hand_did() {
    for case in 150..250 {
        let r = &mut stream(case, "hands");
        let dir = std::env::temp_dir().join(format!("lg-hands-{case}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        headless::run(&dir, Command::Init { git: false }).unwrap();
        let mut live = LiveWorld::open(&dir).unwrap();
        // What hands set, by thing; which things are nobody's but a
        // person's; which were ever kept; which names were removed.
        let mut set: HashMap<(u64, &str), Value> = HashMap::new();
        let mut own: HashSet<u64> = HashSet::new();
        let mut ever_kept: HashSet<u64> = HashSet::new();
        let mut removed: HashSet<String> = HashSet::new();
        let mut told = Vec::new();
        for step in 0..8 {
            let plan = some_plan(r);
            told.push(format!("run\n{plan}"));
            let before = all(&live);
            let batch = json!({"run": {"generator": "test-blocks", "seed": step, "program": plan}});
            let done = live
                .submit(&batch, "agent", None)
                .unwrap_or_else(|e| panic!("{case}: {:?}\n{}", e.errors, told.join("\n")));
            let say = |what: String| {
                panic!(
                    "case {case}: {what}\n{}\n{:?}",
                    told.join("\n"),
                    done.warnings
                )
            };
            let run = live.runs().pop().unwrap();
            assert_eq!(live.runs().len(), 1);
            let after = all(&live);
            for id in own.iter().chain(set.keys().map(|(id, _)| id)) {
                if before.contains_key(id) && !after.contains_key(id) {
                    say(format!("{id} is gone"));
                }
            }
            for ((id, field), value) in &set {
                if let Some(now) = after.get(id)
                    && now.pointer(field).unwrap_or(&Value::Null) != value
                {
                    say(format!("{id}{field} was {value}: {now}"));
                }
            }
            let made: HashSet<u64> = run.made.iter().flatten().copied().collect();
            let kept: HashSet<u64> = run.kept.iter().copied().collect();
            if made.len() != run.made.iter().flatten().count() || !made.is_disjoint(&kept) {
                say(format!("listed twice: {:?} {:?}", run.made, run.kept));
            }
            let known: HashSet<u64> = made.iter().chain(&kept).chain(&own).copied().collect();
            for id in after.keys() {
                if *id != run.root && !known.contains(id) {
                    say(format!("{id} is on no list"));
                }
            }
            for id in made.iter().chain(&kept) {
                if !after.contains_key(id) {
                    say(format!("{id} is listed and gone"));
                }
            }
            ever_kept.extend(&kept);
            for (line, id) in plan.lines().zip(&run.made) {
                let parts: Vec<&str> = line.split(' ').collect();
                let Some(id) = id else {
                    let over = plan
                        .lines()
                        .position(|l| l.split(' ').next() == Some(parts[1]));
                    if !removed.contains(parts[0]) && over.is_none_or(|i| run.made[i].is_some()) {
                        say(format!("{} was not made, and nobody removed it", parts[0]));
                    }
                    // What would hang on a removed thing is as removed as it.
                    removed.insert(parts[0].to_string());
                    continue;
                };
                let now = &after[id];
                let name = now["name"].as_str().unwrap();
                if !set.contains_key(&(*id, "/name"))
                    && !same_name(name, &format!("{}{}", run.prefix, parts[0]))
                {
                    say(format!("{} is called {name}", parts[0]));
                }
                let colour: f64 = parts[2].parse().unwrap();
                if !set.contains_key(&(*id, "/material/roughness"))
                    && !ever_kept.contains(id)
                    && now["material"]["roughness"] != colour
                {
                    say(format!("{} is not as planned: {now}", parts[0]));
                }
            }
            // One undo, and it was never run.
            live.undo("agent").unwrap();
            assert_eq!(all(&live), before, "case {case}: undone");
            live.redo_at(None, "agent", UndoScope::Anyone).unwrap();
            assert_eq!(all(&live), after, "case {case}: done again");

            // Now the hands.
            for _ in 0..r.pick(4) {
                let mut there: Vec<u64> = after.keys().copied().collect();
                there.retain(|id| *id != run.root && thing(&live, *id).is_some());
                there.sort_unstable();
                if there.is_empty() {
                    break;
                }
                let id = there[r.pick(there.len())];
                let one = f64::from(r.u32() >> 12) / 1024.0;
                let what = r.pick(7);
                let op = match what {
                    0 => {
                        let name = if r.pick(2) == 0 {
                            format!("hers {one}")
                        } else {
                            // One a plan may want.
                            format!("blocks/{}", ["a", "c", "h", "a-3"][r.pick(4)])
                        };
                        json!({"ModifyEntity": {"id": id, "patch": {"name": name}}})
                    }
                    1 => json!({"ModifyEntity": {"id": id, "patch":
                        {"transform": {"position": [one, 1.0, 0.0]}}}}),
                    2 => json!({"ModifyEntity": {"id": id, "patch":
                        {"material": {"roughness": 0.9 + one / 1e8}}}}),
                    3 | 4 => {
                        let to = there[r.pick(there.len())];
                        let to = if r.pick(4) == 0 {
                            Value::Null
                        } else {
                            json!(to)
                        };
                        json!({"ModifyEntity": {"id": id, "patch": {"parent": to}}})
                    }
                    5 => json!({"DeleteEntity": {"id": id}}),
                    _ => json!({"SpawnEntity": {"entity": {
                        "name": format!("own {one}"), "parent": id,
                        "shape": {"Cuboid": {"x": 1.0, "y": 1.0, "z": 1.0}}}}}),
                };
                let was = all(&live);
                // A thing under itself, a name taken: the world says no.
                let Ok(done) = live.submit(&json!([op]), "yi", None) else {
                    continue;
                };
                told.push(op.to_string());
                own.extend(done.spawned.values());
                let now = all(&live);
                for (e, id) in plan.lines().zip(&run.made) {
                    if id.is_some_and(|id| !now.contains_key(&id)) {
                        removed.insert(e.split(' ').next().unwrap().to_string());
                    }
                }
                if let (Some(was), Some(now)) = (was.get(&id), now.get(&id)) {
                    for field in HANDS {
                        let at = |v: &Value| v.pointer(field).cloned().unwrap_or(Value::Null);
                        if at(was) != at(now) {
                            set.insert((id, field), at(now));
                        }
                    }
                }
            }
            // A hand's value that is the plan's as well is the plan's:
            // nothing tells the two apart.
            set.retain(|(id, field), value| !is_planned(&plan, &run, *id, field, value));
        }
        assert!(live.verify().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_name_with_the_next_number_is_the_same_name() {
    for (name, same) in [
        ("a/house-1", true),
        ("a/house-1-2", true),
        ("a/house-1-31", true),
        ("a/house-1-1", false),
        ("a/house-1-02", false),
        ("a/house-12", false),
        ("a/house-1-b", false),
        ("a/house", false),
        ("The inn", false),
    ] {
        assert_eq!(same_name(name, "a/house-1"), same, "{name}");
    }
}
