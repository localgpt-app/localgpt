//! A generator's run as a change to a world: one batch that keeps what made
//! it, run again under what a hand changed since.

use std::path::PathBuf;

use localgpt_seed::{Recipe, decode, lang};
use localgpt_world_agent::generate::{seed_code, seed_run};
use localgpt_world_agent::headless::{self, Command};
use localgpt_world_agent::live::{Committed, LiveWorld, Rejected, UndoScope};
use localgpt_world_types as wt;
use serde_json::{Value, json};

/// A folder of this test's own.
fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lg-generate-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    headless::run(&dir, Command::Init { git: false }).unwrap();
    dir
}

fn village(houses: u32) -> Recipe {
    let raw = json!({
        "name": "Mill village", "land": "flat", "relief": 0, "sea": "water", "seaLevel": -8,
        "sunHeight": 30, "grass": 0,
        "plants": [{"kind": "oak", "amount": 20}],
        "program": format!(
            "let houses={houses};\
             function house(x,z){{let y=ground(x,z);box(x,y,z,6,4,6);roof(x,y+4,z,7,3,7);\
             lamp(x,y+3,z+4,9,\"#ffd080\")}}\
             for(let i=0;i<houses;i++)house(-30+i*14,10);start(0,50,0,0)"
        ),
    });
    Recipe::read(raw.as_object().unwrap()).accept().unwrap()
}

fn run(live: &mut LiveWorld, number: u32, recipe: &Recipe) -> Result<Committed, Rejected> {
    let batch = json!({"run": seed_run(number, recipe, false), "message": "a village by a mill"});
    live.submit(&batch, "agent", None)
}

fn edit(live: &mut LiveWorld, name: &str, patch: Value) {
    live.submit(
        &json!([{"ModifyEntity": {"id": name, "patch": patch}}]),
        "yi",
        None,
    )
    .unwrap();
}

fn at(live: &LiveWorld, name: &str) -> Option<[f32; 3]> {
    Some(live.head().get_by_name(name)?.transform.position)
}

#[test]
fn a_run_is_one_entry_that_holds_what_made_it_and_what_it_made() {
    let dir = folder("place");
    let mut live = LiveWorld::open(&dir).unwrap();
    let done = run(&mut live, 7, &village(3)).unwrap();
    assert_eq!(live.entries().len(), 1);
    assert!(done.warnings.is_empty(), "{:?}", done.warnings);

    let head = live.head_manifest();
    assert_eq!(head.meta.name, "Mill village");
    assert!(head.environment.as_ref().unwrap().fog_density.is_some());
    let root = live.head().get_by_name("mill-village").unwrap().id;
    let house = live.head().get_by_name("mill-village/house-2").unwrap();
    assert_eq!(house.parent, Some(root));
    let lamp = live
        .head()
        .get_by_name("mill-village/house-2/lamp")
        .unwrap();
    assert_eq!(lamp.parent, Some(house.id));

    // Its record is the log's own `tool` op, which folds to nothing, and
    // names every entity it made.
    let text = std::fs::read_to_string(dir.join("ops.jsonl")).unwrap();
    let entry: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    let record = &entry["ops"][0];
    assert_eq!(record["tool"], "localgpt-seed-world");
    assert_eq!(record["args"]["seed"], 7);
    assert_eq!(record["args"]["params"]["sunHeight"], 30);
    assert_eq!(
        record["args"]["made"].as_array().unwrap().len() + 1,
        live.head().entities().count()
    );
    assert_eq!(entry["message"], "a village by a mill");
    // Any reader of the format takes the entry, and the strict one too.
    openworldformat::strict::decode_line_strict(text.lines().next().unwrap()).unwrap();

    // The files are named by their hash, and the package checks out, now
    // and opened again.
    drop(live);
    let report = headless::run(&dir, Command::Verify).unwrap();
    assert!(report.lines.join("\n").contains("ok"), "{report:?}");
    let live = LiveWorld::open(&dir).unwrap();
    let runs = live.runs();
    assert_eq!(runs.len(), 1);
    let code = decode(&seed_code(&runs[0]).unwrap()).unwrap();
    assert_eq!((code.number, code.recipe), (7, Some(village(3))));
}

#[test]
fn the_same_run_in_two_folders_is_the_same_world() {
    let made = |name| {
        let dir = folder(name);
        let mut live = LiveWorld::open(&dir).unwrap();
        let done = run(&mut live, 7, &village(3)).unwrap();
        let mut head = live.head_manifest().clone();
        head.meta.name.clear();
        (head, done.run)
    };
    assert_eq!(made("same-a"), made("same-b"));
}

#[test]
fn an_edit_by_hand_stays_on_the_right_house_when_the_plan_changes() {
    let dir = folder("again");
    let mut live = LiveWorld::open(&dir).unwrap();
    run(&mut live, 7, &village(3)).unwrap();
    let was = at(&live, "mill-village/house-2").unwrap();
    // A hand makes the second house bigger and turns it, and moves the sun.
    edit(
        &mut live,
        "mill-village/house-2",
        json!({"transform": {"scale": [2.0, 2.0, 2.0], "rotation_degrees": [0.0, 45.0, 0.0]}}),
    );
    live.submit(
        &json!([{"SetEnvironment": {"env": {"ambient_intensity": 900.0}}}]),
        "yi",
        None,
    )
    .unwrap();

    // The same village on higher ground, with two more houses.
    let mut higher = village(5);
    let raise = "function land(x,z,h){return h+12}";
    higher.program = lang::squeeze(&format!("{raise}\n{}", higher.program), 1).unwrap();
    let done = run(&mut live, 7, &higher).unwrap();
    assert!(done.warnings.is_empty(), "{:?}", done.warnings);

    let house = live.head().get_by_name("mill-village/house-2").unwrap();
    assert_eq!(house.transform.scale, [2.0; 3], "it is still big");
    assert_eq!(house.transform.rotation_degrees, [0.0, 45.0, 0.0]);
    let now = house.transform.position;
    assert!(
        (now[1] - was[1] - 12.0).abs() < 0.02,
        "and went up with the ground"
    );
    assert!(at(&live, "mill-village/house-5").is_some());
    assert_eq!(
        live.head()
            .get_by_name("mill-village/house-1")
            .unwrap()
            .transform
            .scale,
        [1.0; 3]
    );
    let env = live.head().environment.clone().unwrap();
    assert_eq!(env.ambient_intensity, Some(900.0));
    // One entity to a house, not two, and everything still by one id.
    assert_eq!(live.runs().len(), 1);
    assert!(live.verify().is_empty());

    // One undo takes the run back, and the edit is where it was.
    live.undo("yi").unwrap();
    let house = live.head().get_by_name("mill-village/house-2").unwrap();
    assert_eq!(
        (house.transform.position, house.transform.scale),
        (was, [2.0; 3])
    );
    assert!(at(&live, "mill-village/house-5").is_none());
    assert_eq!(live.runs()[0].inputs.program, Some(village(3).program));
    live.redo_at(None, "yi", UndoScope::Anyone).unwrap();
    assert!(at(&live, "mill-village/house-5").is_some());
    assert_eq!(live.runs()[0].inputs.program, Some(higher.program));
}

/// What is added in an `apart` draws from a stream of its own, so the houses
/// stand where they stood though it comes before them.
#[test]
fn what_is_set_apart_leaves_everything_else_where_it_was() {
    let village = |more: &str| {
        let raw = json!({"name": "Mill village", "land": "flat", "relief": 0});
        let mut recipe = Recipe::read(raw.as_object().unwrap());
        recipe.program = format!(
            "function house(x,z){{box(x,ground(x,z),z,6,4,6)}}\
             function tower(x,z){{box(x,ground(x,z),z,3,rnd(9,20),3)}}\
             {more}for(let i=0;i<4;i++)house(rnd(-60,60),rnd(-60,60))"
        );
        recipe.version = lang::version_of(&recipe.program);
        recipe.accept().unwrap()
    };
    let dir = folder("apart");
    let mut live = LiveWorld::open(&dir).unwrap();
    run(&mut live, 7, &village("")).unwrap();
    let houses = |live: &LiveWorld| {
        (1..5)
            .map(|i| at(live, &format!("mill-village/house-{i}")).unwrap())
            .collect::<Vec<_>>()
    };
    let before = houses(&live);
    edit(
        &mut live,
        "mill-village/house-2",
        json!({"transform": {"position": [80.0, 0.0, 80.0]}}),
    );
    let done = run(
        &mut live,
        7,
        &village("apart towers{tower(rnd(-60,60),rnd(9))}"),
    )
    .unwrap();
    assert!(done.warnings.is_empty(), "{:?}", done.warnings);
    let after = houses(&live);
    assert_eq!(after[1], [80.0, 0.0, 80.0]);
    for i in [0, 2, 3] {
        assert_eq!(after[i], before[i], "house {}", i + 1);
    }
    assert!(at(&live, "mill-village/tower-1").is_some());
    // The same words without it, and the houses are somewhere else.
    run(&mut live, 7, &village("tower(rnd(-60,60),rnd(9));")).unwrap();
    assert_ne!(houses(&live)[0], before[0]);
}

#[test]
fn where_both_changed_the_same_thing_the_hand_wins_and_the_receipt_says_so() {
    let mut live = LiveWorld::open(&folder("both")).unwrap();
    run(&mut live, 7, &village(3)).unwrap();
    edit(
        &mut live,
        "mill-village/house-1",
        json!({"transform": {"position": [70.0, 1.0, 70.0]}}),
    );
    let mut moved = village(3);
    moved.program = moved.program.replace("-30+", "-40+");
    let done = run(&mut live, 7, &moved).unwrap();
    assert_eq!(at(&live, "mill-village/house-1"), Some([70.0, 1.0, 70.0]));
    assert_eq!(at(&live, "mill-village/house-2").unwrap()[0], -26.0);
    assert_eq!(done.warnings.len(), 1, "{:?}", done.warnings);
    assert!(
        done.warnings[0].contains("house-1 position"),
        "{:?}",
        done.warnings
    );
}

#[test]
fn an_edited_house_the_plan_no_longer_has_is_kept_and_named() {
    let mut live = LiveWorld::open(&folder("orphan")).unwrap();
    run(&mut live, 7, &village(5)).unwrap();
    edit(
        &mut live,
        "mill-village/house-5",
        json!({"transform": {"scale": [3.0, 3.0, 3.0]}}),
    );
    // Someone hangs a sign on the fourth, which is otherwise as made.
    live.submit(
        &json!([{"SpawnEntity": {"entity": {
            "name": "sign", "parent": "mill-village/house-4",
            "shape": {"Cuboid": {"x": 1.0, "y": 1.0, "z": 0.1}}
        }}}]),
        "yi",
        None,
    )
    .unwrap();

    let done = run(&mut live, 7, &village(2)).unwrap();
    // The third, which nobody touched, is gone; the others stand, their
    // lamps with them, and the receipt names them.
    assert!(at(&live, "mill-village/house-3").is_none());
    for name in ["house-4", "house-4/lamp", "house-5", "house-5/lamp"] {
        assert!(
            at(&live, &format!("mill-village/{name}")).is_some(),
            "{name}"
        );
    }
    assert!(live.head().get_by_name("sign").is_some());
    let said = done.warnings.join("\n");
    assert!(
        said.contains("house-4 and house-5 are no longer made"),
        "{said}"
    );
    let run_now = live.runs().pop().unwrap();
    assert_eq!(run_now.kept.len(), 4);

    // Kept through another run, and taken back when the plan has it again.
    run(&mut live, 8, &village(2)).unwrap();
    assert_eq!(live.runs()[0].kept.len(), 4);
    let done = run(&mut live, 8, &village(5)).unwrap();
    let house = live.head().get_by_name("mill-village/house-5").unwrap();
    assert_eq!(house.transform.scale, [3.0; 3]);
    assert!(live.runs()[0].kept.is_empty(), "{:?}", done.warnings);
    assert!(live.verify().is_empty());
}

#[test]
fn a_renamed_house_is_a_changed_one() {
    let mut live = LiveWorld::open(&folder("renamed")).unwrap();
    run(&mut live, 7, &village(5)).unwrap();
    let id = live.runs()[0].made.clone();
    edit(
        &mut live,
        "mill-village/house-5",
        json!({"name": "Priya's house"}),
    );
    // A name alone, and the plan has no fifth house any more.
    let done = run(&mut live, 7, &village(2)).unwrap();
    let house = live.head().get_by_name("Priya's house").expect("it stands");
    assert!(id.contains(&Some(house.id.0)));
    assert!(live.runs()[0].kept.contains(&house.id.0));
    assert!(at(&live, "mill-village/house-5/lamp").is_some());
    let said = done.warnings.join("\n");
    assert!(said.contains("Priya's house is no longer made"), "{said}");

    // One that is still made keeps the name it was given, and moves.
    edit(
        &mut live,
        "mill-village/house-1",
        json!({"name": "The inn"}),
    );
    let mut moved = village(2);
    moved.program = moved.program.replace("-30+", "-40+");
    run(&mut live, 7, &moved).unwrap();
    assert_eq!(at(&live, "The inn").unwrap()[0], -40.0);
    assert!(at(&live, "mill-village/house-1").is_none());

    // A fifth house again is a new one: hers is hers. And a plan whose
    // name a person has used for something else takes the next.
    edit(
        &mut live,
        "mill-village/house-2",
        json!({"name": "mill-village/house-4"}),
    );
    run(&mut live, 7, &village(5)).unwrap();
    assert!(at(&live, "Priya's house").is_some());
    assert!(at(&live, "mill-village/house-5").is_some());
    assert!(at(&live, "mill-village/house-4-2").is_some());
    assert!(live.verify().is_empty());
    // The name it had to take is not a hand's change.
    run(&mut live, 7, &village(2)).unwrap();
    assert!(at(&live, "mill-village/house-4-2").is_none());
    assert!(at(&live, "mill-village/house-4").is_some());
}

/// The lamp is taken off the wall and the house pulled down. The plan still
/// has the lamp, on that house.
#[test]
fn what_stands_stays_on_the_list_when_what_it_belongs_under_is_gone() {
    let mut live = LiveWorld::open(&folder("off-the-wall")).unwrap();
    run(&mut live, 7, &village(3)).unwrap();
    edit(
        &mut live,
        "mill-village/house-2/lamp",
        json!({"parent": null, "transform": {"position": [3.0, 1.0, 3.0]}}),
    );
    live.submit(
        &json!([{"DeleteEntity": {"id": "mill-village/house-2"}}]),
        "yi",
        None,
    )
    .unwrap();
    let lamp = "mill-village/house-2/lamp";
    let id = live.head().get_by_name(lamp).unwrap().id.0;

    let mut moved = village(3);
    moved.program = moved.program.replace("-30+", "-40+");
    run(&mut live, 7, &moved).unwrap();
    assert_eq!(at(&live, lamp), Some([3.0, 1.0, 3.0]), "where it was put");
    assert!(live.runs()[0].made.contains(&Some(id)), "and still known");
    // So the plan that has no such house keeps it, and says so.
    let done = run(&mut live, 7, &village(1)).unwrap();
    assert_eq!(at(&live, lamp), Some([3.0, 1.0, 3.0]));
    assert_eq!(live.runs()[0].kept, [id]);
    assert!(
        done.warnings
            .join("\n")
            .contains("house-2/lamp is no longer made"),
        "{:?}",
        done.warnings
    );
    assert!(live.verify().is_empty());
}

#[test]
fn a_run_that_only_lets_go_of_what_a_hand_changed_is_recorded() {
    let mut live = LiveWorld::open(&folder("let-go")).unwrap();
    run(&mut live, 7, &village(3)).unwrap();
    edit(
        &mut live,
        "mill-village/house-3",
        json!({"transform": {"scale": [2.0, 2.0, 2.0]}}),
    );
    // The house stays, being a hand's now, so nothing looks different; and
    // still the plan is another one, and says so.
    let done = run(&mut live, 7, &village(2)).unwrap();
    assert!(done.warnings[0].contains("house-3"), "{:?}", done.warnings);
    let now = live.runs().pop().unwrap();
    assert!(!now.kept.is_empty());
    assert!(live.verify().is_empty());
    // The same again is nothing at all.
    let again = run(&mut live, 7, &village(2)).err().unwrap();
    assert!(again.errors[0].starts_with("nothing would change"));
    live.undo("yi").unwrap();
    assert!(live.runs()[0].kept.is_empty());
}

#[test]
fn what_a_hand_removed_stays_removed() {
    let mut live = LiveWorld::open(&folder("removed")).unwrap();
    run(&mut live, 7, &village(4)).unwrap();
    live.submit(
        &json!([{"DeleteEntity": {"id": "mill-village/house-2"}}]),
        "yi",
        None,
    )
    .unwrap();
    let done = run(&mut live, 9, &village(4)).unwrap();
    assert!(at(&live, "mill-village/house-2").is_none());
    assert!(at(&live, "mill-village/house-2/lamp").is_none());
    assert!(at(&live, "mill-village/house-3").is_some());
    // The house and its lamp, by name in the record.
    let run = done.run.unwrap();
    assert_eq!(run.made.iter().filter(|id| id.is_none()).count(), 2);
}

#[test]
fn a_fresh_world_takes_the_old_ones_place_and_says_what_went_with_it() {
    let mut live = LiveWorld::open(&folder("fresh")).unwrap();
    run(&mut live, 7, &village(3)).unwrap();
    edit(
        &mut live,
        "mill-village/house-1",
        json!({"transform": {"scale": [2.0, 1.0, 1.0]}}),
    );
    let batch = json!({"run": {"generator": "localgpt-seed-world", "seed": 42, "params": {},
        "program": null, "fresh": true}});
    let done = live.submit(&batch, "agent", None).unwrap();
    assert!(at(&live, "mill-village/house-1").is_none());
    assert_eq!(live.runs().len(), 1);
    assert!(
        done.warnings[0].starts_with("1 thing your hand"),
        "{:?}",
        done.warnings
    );
    // Nothing given but a number: the number's own world, by its short code.
    let code = seed_code(&live.runs()[0]).unwrap();
    assert_eq!(code, "w1-42-J9TY79B6");
    live.undo("yi").unwrap();
    assert_eq!(
        live.head()
            .get_by_name("mill-village/house-1")
            .unwrap()
            .transform
            .scale,
        [2.0, 1.0, 1.0]
    );
}

#[test]
fn a_run_that_cannot_be_read_or_reproduced_changes_nothing() {
    let dir = folder("refused");
    let mut live = LiveWorld::open(&dir).unwrap();
    let mut send = |run: Value| {
        let refused = live
            .submit(&json!({ "run": run }), "agent", None)
            .expect_err("it is refused");
        assert!(live.entries().is_empty());
        refused.errors.join("; ")
    };
    let e = send(json!({"generator": "riverside", "seed": 1}));
    assert!(e.contains("this app has: localgpt-seed-world"), "{e}");
    let e = send(json!({"generator": "localgpt-seed-world", "seed": 1, "program": "box(1,2"}));
    assert!(e.contains("doesn't read"), "{e}");
    let e = send(json!({"generator": "localgpt-seed-world", "seeds": 1}));
    assert!(e.contains("no \"seeds\""), "{e}");
    let e = send(json!({"generator": "localgpt-seed-world", "seed": 1u64 << 40}));
    assert!(e.contains("at most"), "{e}");

    // A record whose digest is not what this app makes: a hand's edits
    // could not be told from the run's own, so it is not run over.
    run(&mut live, 7, &village(3)).unwrap();
    drop(live);
    let log = dir.join("ops.jsonl");
    let text = std::fs::read_to_string(&log).unwrap();
    let mut entry: Value = serde_json::from_str(&text).unwrap();
    entry["ops"][0]["args"]["made_sha256"] = json!("0".repeat(64));
    std::fs::write(&log, format!("{entry}\n")).unwrap();
    let mut live = LiveWorld::open(&dir).unwrap();
    let e = run(&mut live, 8, &village(3))
        .unwrap_err()
        .errors
        .join("; ");
    assert!(e.contains("not what the record says"), "{e}");
    assert_eq!(live.entries().len(), 1);
}

/// The seed world was `seed-world` in the first records written.
#[test]
fn a_record_under_the_seed_worlds_first_name_is_still_its_record() {
    let dir = folder("first-name");
    let mut live = LiveWorld::open(&dir).unwrap();
    run(&mut live, 7, &village(3)).unwrap();
    drop(live);
    let log = dir.join("ops.jsonl");
    let text = std::fs::read_to_string(&log).unwrap();
    let now = "\"tool\":\"localgpt-seed-world\"";
    assert!(text.contains(now), "{text}");
    std::fs::write(&log, text.replace(now, "\"tool\":\"seed-world\"")).unwrap();

    let mut live = LiveWorld::open(&dir).unwrap();
    assert_eq!(live.runs()[0].generator, "localgpt-seed-world");
    assert!(seed_code(&live.runs()[0]).is_some());
    edit(
        &mut live,
        "mill-village/house-3",
        json!({"transform": {"scale": [2.0, 2.0, 2.0]}}),
    );
    run(&mut live, 7, &village(2)).unwrap();
    assert_eq!(live.runs().len(), 1);
    assert!(at(&live, "mill-village/house-3").is_some());
}

#[test]
fn the_newest_runs_make_a_world_within_the_formats_limits() {
    for number in [2, 5, 11, 100] {
        let mut live = LiveWorld::open(&folder(&format!("limits-{number}"))).unwrap();
        live.submit(
            &json!({"run": {"generator": "localgpt-seed-world", "seed": number}}),
            "agent",
            None,
        )
        .unwrap_or_else(|e| panic!("{number}: {:?}", e.errors));
        let issues = wt::validate_manifest(live.head_manifest(), &wt::WorldLimits::default());
        assert!(issues.is_empty(), "{number}: {issues:?}");
    }
}
