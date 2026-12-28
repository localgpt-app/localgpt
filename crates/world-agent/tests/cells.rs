//! A place pinned to map cells (`ext-h3`), opened, edited and saved: an
//! untouched save keeps every cell and integer, an edit changes the entity
//! it names and nothing else, and a place across several cells survives.
//!
//! The places are made up, in open ocean, and their cells are worked out
//! here. `conformance/h3.json` is the format's own scene for the extension,
//! run with real cell centres where the format's crate is given them as data.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use h3o::{LatLng, Resolution};
use localgpt_world_agent::lint;
use localgpt_world_agent::live::{self, LiveWorld};
use localgpt_world_types as wt;
use openworldformat::ext_h3::{self, ExtH3Placement, OutcomesDoc};
use serde_json::{Value, json};

const KEY: &str = "ext-h3";
/// The made-up place's middle: nothing is there but water.
const MIDDLE: (f64, f64) = (10.0, -40.0);

/// The cell `east` and `north` metres from the middle, near enough.
fn cell(east: f64, north: f64, resolution: u8) -> String {
    let degree = ext_h3::EARTH_RADIUS_M.to_radians();
    let point = LatLng::new(
        MIDDLE.0 + north / degree,
        MIDDLE.1 + east / (degree * MIDDLE.0.to_radians().cos()),
    )
    .unwrap();
    point
        .to_cell(Resolution::try_from(resolution).unwrap())
        .to_string()
}

fn centre(cell: &str) -> ext_h3::LatLng {
    let centre = LatLng::from(cell.parse::<h3o::CellIndex>().unwrap());
    ext_h3::LatLng {
        lat: centre.lat(),
        lng: centre.lng(),
    }
}

/// The transform a producer writes beside a placement in the made-up place.
fn derived(block: &Value) -> Value {
    let placement: ExtH3Placement = serde_json::from_value(block.clone()).unwrap();
    let origin = centre(&cell(0.0, 0.0, 15));
    let transform =
        ext_h3::derive_transform(Some(origin), centre(&placement.cell), &placement).unwrap();
    written(&transform)
}

/// A value as the package writes it: an `f32` in its shortest form.
fn written(value: &impl serde::Serialize) -> Value {
    serde_json::from_str(&live::to_pretty(value).unwrap()).unwrap()
}

fn pinned(id: u64, name: &str, block: Value) -> Value {
    json!({"id": id, "name": name, "transform": derived(&block),
           "shape": {"Cuboid": {"x": 0.4, "y": 0.4, "z": 0.4}}, KEY: block})
}

/// A quay across five cells of three resolutions: a crate in the origin
/// cell, a lamp next door, a buoy and a mast tens of metres off, a barge in a
/// far coarser cell; and a float nobody pinned.
fn quay() -> Value {
    json!({
        "version": 3,
        "meta": {"name": "quay"},
        "environment": {"ambient_intensity": 200.0,
            KEY: {"cell": cell(0.0, 0.0, 15), "resolution": 15}},
        "entities": [
            pinned(1, "crate", json!({"cell": cell(0.0, 0.0, 15), "resolution": 15, "body": "earth",
                "translation": [11, 34, -7], "rotation": [0, 3000, 0], "scale": [0, 0, 0]})),
            pinned(2, "lamp", json!({"cell": cell(1.4, 0.6, 15), "resolution": 15,
                "translation": [-3, 205, 9], "scale": [-1024, 37, -1024]})),
            pinned(3, "buoy", json!({"cell": cell(-38.0, 21.0, 15), "resolution": 15,
                "translation": [0, 1, 0], "rotation": [1, -17999, 18000]})),
            pinned(4, "mast", json!({"cell": cell(52.0, -44.0, 13), "resolution": 13,
                "translation": [13, 60, -21], "rotation": [0, -4501, 250]})),
            pinned(5, "barge", json!({"cell": cell(310.0, 260.0, 11), "resolution": 11,
                "translation": [-40, 2, 18], "scale": [1024, 0, 333]})),
            {"id": 6, "name": "float", "transform": {"position": [2.0, 0.2, 2.0]},
             "shape": {"Sphere": {"radius": 0.2}}}
        ],
        "next_entity_id": 7
    })
}

fn package(world: &Value) -> (PathBuf, LiveWorld) {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "localgpt-cells-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(live::MANIFEST),
        serde_json::to_vec_pretty(world).unwrap(),
    )
    .unwrap();
    let live = LiveWorld::open(&dir).unwrap();
    (dir, live)
}

fn on_disk(dir: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(dir.join(live::MANIFEST)).unwrap()).unwrap()
}

fn entity(world: &Value, name: &str) -> Value {
    let entities = world["entities"].as_array().unwrap();
    entities
        .iter()
        .find(|e| e["name"] == name)
        .unwrap_or_else(|| panic!("no {name}"))
        .clone()
}

/// Every block as the package holds it, by entity.
fn blocks(world: &Value) -> Vec<(String, Value)> {
    let entities = world["entities"].as_array().unwrap();
    entities
        .iter()
        .filter_map(|e| Some((e["name"].as_str()?.to_string(), e.get(KEY)?.clone())))
        .collect()
}

fn patch(live: &mut LiveWorld, name: &str, patch: Value) -> live::Committed {
    live.submit(
        &json!([{"ModifyEntity": {"id": name, "patch": patch}}]),
        "person",
        None,
    )
    .unwrap_or_else(|refused| panic!("{:#?}", refused.errors))
}

fn refusal(live: &mut LiveWorld, op: Value) -> String {
    let before = on_disk(live.dir());
    let refused = live.submit(&json!([op]), "person", None).unwrap_err();
    assert_eq!(on_disk(live.dir()), before, "a refusal changes nothing");
    refused.errors.join("; ")
}

/// Everything but `changed` is what it was, to the last field.
fn only_changed(before: &Value, after: &Value, changed: &str) {
    for was in before["entities"].as_array().unwrap() {
        let name = was["name"].as_str().unwrap();
        if name != changed {
            assert_eq!(&entity(after, name), was, "{name} was not named");
        }
    }
    assert_eq!(before["environment"], after["environment"]);
}

/// The package agrees with its history, and every entity's transform with
/// its placement.
fn sound(live: &LiveWorld) {
    assert!(live.verify().is_empty(), "{:?}", live.verify());
    let report = lint::lint(live.head_manifest());
    let off: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.code == lint::OFF_ITS_CELL)
        .collect();
    assert!(off.is_empty(), "{off:#?}");
}

#[test]
fn an_untouched_save_keeps_every_cell_and_integer() {
    let world = quay();
    let (dir, live) = package(&world);
    assert_eq!(blocks(&world).len(), 5);
    drop(live);

    // Opened and closed, twice.
    for _ in 0..2 {
        let live = LiveWorld::open(&dir).unwrap();
        sound(&live);
        assert_eq!(blocks(&on_disk(&dir)), blocks(&world));
    }

    // Written again, by a commit that names none of them.
    let opened = on_disk(&dir);
    let mut live = LiveWorld::open(&dir).unwrap();
    let done = patch(
        &mut live,
        "float",
        json!({"transform": {"position": [3.0, 0.2, 2.0]}}),
    );
    assert_eq!(done.warnings, Vec::<String>::new());
    assert_eq!(blocks(&on_disk(&dir)), blocks(&world));
    only_changed(
        &written(&live.base().to_manifest()),
        &on_disk(&dir),
        "float",
    );
    assert_eq!(opened["environment"][KEY], world["environment"][KEY]);
    sound(&live);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn moving_one_thing_changes_that_thing_alone_and_undo_gives_it_back() {
    let (dir, mut live) = package(&quay());
    patch(&mut live, "float", json!({"transform": {"visible": true}}));
    let before = on_disk(&dir);
    let crate_was = entity(&before, "crate");

    // Up by ten units, in the same cell.
    let unit = ext_h3::translation_unit_m(15).unwrap();
    let mut position = crate_was["transform"]["position"].clone();
    position[1] = json!(position[1].as_f64().unwrap() + 10.0 * unit);
    let done = patch(
        &mut live,
        "crate",
        json!({"transform": {"position": position}}),
    );
    assert_eq!(done.warnings.len(), 1, "{:?}", done.warnings);
    assert!(done.warnings[0].contains("5.8 mm"), "{:?}", done.warnings);

    let after = on_disk(&dir);
    only_changed(&before, &after, "crate");
    let mut expected = crate_was[KEY].clone();
    expected["translation"] = json!([11, 44, -7]);
    assert_eq!(entity(&after, "crate")[KEY], expected);
    sound(&live);

    live.undo("person").unwrap();
    assert_eq!(entity(&on_disk(&dir), "crate"), crate_was);
    live.redo_at(None, "person", live::UndoScope::Anyone)
        .unwrap();
    assert_eq!(entity(&on_disk(&dir), "crate")[KEY], expected);
    // And a closed package read again is the same one.
    drop(live);
    let live = LiveWorld::open(&dir).unwrap();
    assert_eq!(on_disk(&dir), after);
    sound(&live);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn an_edit_reaches_only_the_integers_it_is_about() {
    let (dir, mut live) = package(&quay());
    let was = entity(&on_disk(&dir), "lamp")[KEY].clone();

    // A colour, a name, being hidden: nothing of the placement.
    patch(
        &mut live,
        "lamp",
        json!({"material": {"color": [1.0, 0.0, 0.0, 1.0]}, "transform": {"visible": false}}),
    );
    assert_eq!(entity(&on_disk(&dir), "lamp")[KEY], was);

    // A turn is a rotation, wrapped into the half turn the schema allows,
    // and it leaves the thing hidden.
    patch(
        &mut live,
        "lamp",
        json!({"transform": {"rotation_degrees": [0.0, 270.0, 0.0]}}),
    );
    let mut expected = was.clone();
    expected["rotation"] = json!([0, -9000, 0]);
    let now = entity(&on_disk(&dir), "lamp");
    assert_eq!(now[KEY], expected);
    assert_eq!(now["transform"]["visible"], false);

    // A stretch is one axis of the scale.
    patch(
        &mut live,
        "lamp",
        json!({"transform": {"scale": [2.0, now["transform"]["scale"][1], now["transform"]["scale"][2]]}}),
    );
    expected["scale"] = json!([1024, 37, -1024]);
    assert_eq!(entity(&on_disk(&dir), "lamp")[KEY], expected);
    sound(&live);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_thing_carried_across_the_place_changes_cell_and_comes_back_to_its_own() {
    let (dir, mut live) = package(&quay());
    let before = on_disk(&dir);
    for (name, resolution) in [("crate", 15), ("lamp", 15), ("mast", 13)] {
        let was = entity(&before, name);
        let home = was["transform"]["position"].clone();
        let there = json!([
            home[0].as_f64().unwrap() + 75.0,
            home[1],
            home[2].as_f64().unwrap() - 120.0
        ]);
        let done = patch(&mut live, name, json!({"transform": {"position": there}}));
        let now = entity(&on_disk(&dir), name);
        assert_ne!(now[KEY]["cell"], was[KEY]["cell"], "{name}");
        assert_eq!(now[KEY]["resolution"], resolution);
        assert!(
            done.warnings[0].contains(now[KEY]["cell"].as_str().unwrap()),
            "{:?}",
            done.warnings
        );
        // It stands in the cell it is pinned to: within an edge or so.
        for axis in [0, 2] {
            let units = now[KEY]["translation"][axis].as_i64().unwrap();
            assert!(units.abs() <= 120, "{name}: {}", now[KEY]);
        }
        // Where it was sent, to half a unit.
        let half = ext_h3::translation_unit_m(resolution).unwrap() * 0.51;
        for axis in 0..3 {
            let off = now["transform"]["position"][axis].as_f64().unwrap()
                - there[axis].as_f64().unwrap();
            assert!(off.abs() <= half, "{name} is {off} m off on axis {axis}");
        }
        only_changed(&before, &on_disk(&dir), name);
        sound(&live);

        patch(&mut live, name, json!({"transform": {"position": home}}));
        assert_eq!(entity(&on_disk(&dir), name), was, "{name} came home");
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_thousand_placements_survive_being_moved_and_put_back() {
    const INSIDE: u64 = 700;
    // A fixed sequence, so a failure is the same failure twice.
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut draw = |low: i64, high: i64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        low + (state % (high - low + 1) as u64) as i64
    };
    let mut world = quay();
    world["entities"] = json!([]);
    let entities: Vec<Value> = (1..=1000)
        .map(|id| {
            let resolution = draw(10, 15) as u8;
            let at = cell(draw(-900, 900) as f64, draw(-900, 900) as f64, resolution);
            // Seven in ten stand well inside their cell; the rest may stand
            // outside the one they are pinned to, which the draft allows.
            let reach = if id <= INSIDE { 40 } else { 150 };
            let mut three = |low, high| json!([draw(low, high), draw(low, high), draw(low, high)]);
            let block = json!({"cell": at, "resolution": resolution,
                "translation": three(-reach, reach), "rotation": three(-18000, 18000),
                "scale": three(-3000, 3000)});
            pinned(id, &format!("thing-{id}"), block)
        })
        .collect();
    world["entities"] = json!(entities);
    world["next_entity_id"] = json!(1001);
    let (dir, mut live) = package(&world);
    assert_eq!(blocks(&on_disk(&dir)), blocks(&world));

    let before = on_disk(&dir);
    let mut away = Vec::new();
    let mut home = Vec::new();
    for e in before["entities"].as_array().unwrap() {
        let id = &e["id"];
        let at = &e["transform"]["position"];
        let to = json!([
            at[0].as_f64().unwrap() + draw(-40, 40) as f64,
            at[1],
            at[2].as_f64().unwrap() + draw(1, 40) as f64
        ]);
        away.push(json!({"ModifyEntity": {"id": id, "patch": {"transform": {"position": to}}}}));
        home.push(json!({"ModifyEntity": {"id": id, "patch": {"transform": {"position": at}}}}));
    }
    live.submit(&json!(away), "person", None).unwrap();
    sound(&live);
    let moved = blocks(&on_disk(&dir));
    let still = moved
        .iter()
        .zip(blocks(&world))
        .filter(|(now, was)| **now == *was)
        .count();
    assert_eq!(still, 0, "every one of them moved");
    live.submit(&json!(home), "person", None).unwrap();
    sound(&live);
    // One that stood in its cell is what it was, to the last integer. One
    // pinned to a cell it did not stand in may come back under the cell it
    // does stand in, since nothing says it ever was elsewhere: the same
    // place, to a unit, and an undo gives back the integers themselves.
    let after = on_disk(&dir);
    let mut renamed = 0;
    for was in before["entities"].as_array().unwrap() {
        let name = was["name"].as_str().unwrap();
        let now = entity(&after, name);
        if was["id"].as_u64().unwrap() <= INSIDE {
            assert_eq!(&now, was, "{name}");
            continue;
        }
        renamed += u32::from(now[KEY]["cell"] != was[KEY]["cell"]);
        let resolution = was[KEY]["resolution"].as_u64().unwrap() as u8;
        let unit = ext_h3::translation_unit_m(resolution).unwrap();
        for axis in 0..3 {
            let at = |e: &Value| e["transform"]["position"][axis].as_f64().unwrap();
            assert!(
                (at(&now) - at(was)).abs() <= unit,
                "{name}: {now} was {was}"
            );
        }
    }
    println!("{INSIDE} came back exactly; {renamed} of the other 300 under another cell");
    live.undo("person").unwrap();
    live.undo("person").unwrap();
    assert_eq!(
        blocks(&on_disk(&dir)),
        blocks(&world),
        "undo is exact for all"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_placement_sets_the_transform_and_a_copy_goes_where_it_is_put() {
    let (dir, mut live) = package(&quay());

    // A new thing by its cell alone; and one whose transform says otherwise.
    let block = json!({"cell": cell(6.0, 6.0, 15), "resolution": 15, "translation": [5, 6, 7]});
    let spawn = |name: &str, entity: Value| {
        let mut entity = entity;
        entity["name"] = json!(name);
        json!([{"SpawnEntity": {"entity": entity}}])
    };
    let done = live
        .submit(&spawn("post", json!({KEY: block})), "person", None)
        .unwrap();
    assert_eq!(done.warnings, Vec::<String>::new());
    let post = entity(&on_disk(&dir), "post");
    assert_eq!(post[KEY], block);
    assert_eq!(post["transform"], derived(&block));
    let liar = json!({KEY: {"cell": cell(9.0, 6.0, 15), "resolution": 15},
        "transform": {"position": [500.0, 0.0, 0.0]}});
    let done = live.submit(&spawn("liar", liar), "person", None).unwrap();
    assert!(done.warnings[0].contains("the placement"), "{done:?}");
    sound(&live);

    // The same by a patch, over the transform sent with it.
    let block = json!({"cell": cell(-6.0, 2.0, 15), "resolution": 15, "rotation": [0, 100, 0]});
    patch(&mut live, "post", json!({KEY: block}));
    assert_eq!(entity(&on_disk(&dir), "post")["transform"], derived(&block));

    // A copy as the canvas and an agent make one: everything the original
    // has, and a transform a metre along.
    let mut copy = entity(&on_disk(&dir), "crate");
    let was = copy[KEY].clone();
    copy.as_object_mut().unwrap().remove("id");
    let x = copy["transform"]["position"][0].as_f64().unwrap() + 1.0;
    copy["transform"]["position"][0] = json!(x);
    live.submit(&spawn("crate-2", copy), "person", None)
        .unwrap();
    let made = entity(&on_disk(&dir), "crate-2");
    assert_ne!(made[KEY], was);
    assert!((made["transform"]["position"][0].as_f64().unwrap() - x).abs() < 0.003);
    assert_eq!(entity(&on_disk(&dir), "crate")[KEY], was);
    sound(&live);

    // Unpinned, it moves like anything else.
    patch(
        &mut live,
        "post",
        json!({KEY: null, "transform": {"position": [1.0, 1.0, 1.0]}}),
    );
    let post = entity(&on_disk(&dir), "post");
    assert!(post.get(KEY).is_none());
    assert_eq!(post["transform"]["position"], json!([1.0, 1.0, 1.0]));

    // Two moves in one op: the second is read against the first.
    live.submit(
        &json!([{"Batch": {"ops": [
            {"ModifyEntity": {"id": "crate", "patch": {"transform": {"position": [30.0, 0.0, 0.0]}}}},
            {"ModifyEntity": {"id": "crate", "patch": {"transform": {"position": [0.0, 0.0, 30.0]}}}}
        ]}}]),
        "person",
        None,
    )
    .unwrap();
    let at = entity(&on_disk(&dir), "crate")["transform"]["position"].clone();
    assert!(at[0].as_f64().unwrap().abs() < 0.003, "{at}");
    assert!((at[2].as_f64().unwrap() - 30.0).abs() < 0.003, "{at}");
    sound(&live);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn what_the_extension_has_no_answer_for_is_refused_with_the_reason() {
    let (dir, mut live) = package(&quay());
    let here = cell(0.0, 0.0, 15);
    let set = |block: Value| json!({"ModifyEntity": {"id": "crate", "patch": {KEY: block}}});
    let turn = |t: Value| json!({"ModifyEntity": {"id": "crate", "patch": {"transform": t}}});
    let env = |env: Value| json!({"SetEnvironment": {"env": env}});
    for (op, said) in [
        (
            set(json!({"cell": here.to_uppercase(), "resolution": 15})),
            "/patch/ext-h3/cell",
        ),
        (
            set(json!({"cell": "8f0000000000fff", "resolution": 15})),
            "not a cell",
        ),
        (
            set(json!({"cell": here, "resolution": 14})),
            "/patch/ext-h3/resolution",
        ),
        (
            set(json!({"cell": here, "resolution": 15, "translation": [0.5, 0, 0]})),
            "/patch/ext-h3",
        ),
        (
            set(json!({"cell": here, "resolution": 15, "rotation": [0, 18001, 0]})),
            "/rotation/1",
        ),
        (turn(json!({"scale": [1.0, 0.0, 1.0]})), "logarithm"),
        (
            env(json!({KEY: {"cell": cell(90.0, 0.0, 15), "resolution": 15}})),
            "pinned already",
        ),
        (env(json!({KEY: null})), "pinned already"),
        (
            json!({"ModifyWorld": {"patch": {"environment": null}}}),
            "pinned already",
        ),
        // Under a parent that is somewhere: the derivation is the world's.
        (
            json!({"ModifyEntity": {"id": "crate", "patch": {"parent": "float"}}}),
            "hangs under float",
        ),
    ] {
        let why = refusal(&mut live, op.clone());
        assert!(why.contains(said), "{op}: {why}");
    }
    // The rest of the environment is no part of the frame.
    let done = live
        .submit(
            &json!([env(json!({"ambient_intensity": 90.0}))]),
            "person",
            None,
        )
        .unwrap();
    assert_eq!(done.warnings, Vec::<String>::new());

    // A parent with a pinned child stays where it is.
    live.submit(
        &json!([
            {"SpawnEntity": {"entity": {"name": "group"}}},
            {"ModifyEntity": {"id": "crate", "patch": {"parent": "group"}}}
        ]),
        "person",
        None,
    )
    .unwrap();
    let push =
        json!({"ModifyEntity": {"id": "group", "patch": {"transform": {"position": [1, 0, 0]}}}});
    assert!(refusal(&mut live, push).contains("crate under it"));

    // Another body has no units here: carried, and not moved.
    let moon = json!({"cell": here, "resolution": 15, "body": "moon"});
    patch(&mut live, "crate", json!({KEY: moon}));
    assert!(refusal(&mut live, turn(json!({"position": [9.0, 0.0, 0.0]}))).contains("moon"));
    assert_eq!(entity(&on_disk(&dir), "crate")[KEY], moon);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_lint_names_what_is_off_its_cell() {
    let mut world = quay();
    world["entities"][0]["transform"]["position"] = json!([4.0, 0.0, 0.0]);
    world["entities"][1][KEY]["resolution"] = json!(9);
    let world: wt::WorldManifest = serde_json::from_value(world).unwrap();
    for report in [
        lint::lint(&world),
        lint::lint_at(&world, Some(1.0)).unwrap(),
    ] {
        let off: Vec<_> = report
            .diagnostics
            .iter()
            .filter(|d| d.code == lint::OFF_ITS_CELL)
            .map(|d| d.entities[0].as_str())
            .collect();
        assert_eq!(off, ["crate", "lamp"]);
        let carried = report
            .diagnostics
            .iter()
            .any(|d| d.code == lint::CARRIED_NOT_RUN);
        assert!(!carried, "the app runs the extension now");
    }
}

/// The format's own outcomes, with the centres an H3 library gives: the
/// fixture's are data, which it says a runner with a library should verify.
#[test]
fn the_formats_conformance_scene_holds_with_real_cell_centres() {
    let conformance = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/conformance");
    let read = |path: &str| std::fs::read_to_string(conformance.join(path)).unwrap();
    let mut outcomes: OutcomesDoc = serde_json::from_str(&read("outcomes/h3.json")).unwrap();
    assert_eq!(outcomes.cell_centres.len(), 3);
    for (cell, stated) in &mut outcomes.cell_centres {
        let real = centre(cell);
        assert!((real.lat - stated.lat).abs() < 1e-9, "{cell}: {real:?}");
        assert!((real.lng - stated.lng).abs() < 1e-9, "{cell}: {real:?}");
        *stated = real;
    }
    let scene: Value = serde_json::from_str(&read("h3.json")).unwrap();
    let (dir, mut live) = package(&scene);
    assert_eq!(blocks(&on_disk(&dir)), blocks(&scene));
    // And after a commit has written it.
    patch(&mut live, "ground", json!({"material": {"roughness": 0.5}}));
    sound(&live);
    let result = ext_h3::run_outcomes(live.head_manifest(), &outcomes);
    assert!(result.ok, "{:#?}", result.failures);
    std::fs::remove_dir_all(&dir).ok();
}
