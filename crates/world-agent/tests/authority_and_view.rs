//! The authority and the view agree.
//!
//! `LiveWorld` owns the package and the commit; `localgpt-world-editor`'s
//! `Editor` is the non-linear view over the same log — tips, forks, seeks and
//! deltas. The split only works if the two never disagree about what the world
//! is, which is what this asserts: after every commit the view's document
//! matches the authority's head, and after a seek it matches what the log says
//! that point was.
//!
//! The view is built from the authority's own parts — `base()` and
//! `entries()` — so there is one fold, not two.

use std::path::PathBuf;

use localgpt_world_agent::headless::{self, Command};
use localgpt_world_agent::live::{Bookmarked, LiveWorld, Rejected};
use localgpt_world_editor::Editor;
use serde_json::json;

fn temp(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("lga-authority-view-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    headless::run(&dir, Command::Init { git: false }).expect("init");
    dir
}

fn spawn(name: &str) -> serde_json::Value {
    json!({"ops": [{"SpawnEntity": {"entity": {"name": name}}}]})
}

/// A view over the authority's current fold.
fn view_of(live: &LiveWorld) -> Editor {
    Editor::open(live.base().clone(), live.entries().to_vec()).expect("the view opens")
}

fn names(doc: &openworldformat::doc::WorldDoc) -> Vec<String> {
    let mut out: Vec<String> = doc.entities().map(|e| e.name.0.clone()).collect();
    out.sort();
    out
}

#[test]
fn the_view_follows_every_commit_and_agrees_with_the_head() {
    let dir = temp("follows");
    let mut live = LiveWorld::open(&dir).expect("open");
    let mut view = view_of(&live);

    for name in ["lighthouse", "jetty", "buoy"] {
        let done = live.submit(&spawn(name), "test", None).expect(name);
        // The authority hands over the entry; the view follows it.
        let delta = view.committed(done.entry).expect("the view follows");
        assert_eq!(delta.len(), 1, "one spawn is one op");
        assert_eq!(
            names(view.doc()),
            names(live.head()),
            "the view disagreed with the head after committing {name}"
        );
    }
    assert_eq!(view.revision(), live.revision());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_view_can_seek_back_while_the_authority_stays_at_the_head() {
    let dir = temp("seek");
    let mut live = LiveWorld::open(&dir).expect("open");
    let mut view = view_of(&live);

    let first = live.submit(&spawn("lighthouse"), "test", None).unwrap();
    view.committed(first.entry).unwrap();
    let first_id = view.tip().map(str::to_string);
    let second = live.submit(&spawn("jetty"), "test", None).unwrap();
    view.committed(second.entry).unwrap();

    assert_eq!(names(view.doc()), ["jetty", "lighthouse"]);

    // Seeking is a view change only: the authority is untouched, and nothing
    // was appended.
    let entries_before = live.entries().len();
    let delta = view.goto(first_id.as_deref()).expect("seek back");
    assert_eq!(delta.len(), 1, "one entity has to go");
    assert_eq!(names(view.doc()), ["lighthouse"]);
    assert_eq!(
        names(live.head()),
        ["jetty", "lighthouse"],
        "the head moved"
    );
    assert_eq!(live.entries().len(), entries_before, "a seek wrote nothing");

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_refused_batch_leaves_the_view_and_the_authority_where_they_were() {
    let dir = temp("refused");
    let mut live = LiveWorld::open(&dir).expect("open");
    let mut view = view_of(&live);
    let done = live.submit(&spawn("lighthouse"), "test", None).unwrap();
    view.committed(done.entry).unwrap();

    let before_view = names(view.doc());
    let before_head = names(live.head());
    let refused = live.submit(
        &json!({"ops": [{"ModifyEntity": {"id": 1, "patch": {"colour": "red"}}}]}),
        "test",
        None,
    );
    assert!(refused.is_err(), "a typo should be refused");

    // Nothing to follow, so nothing moved on either side.
    assert_eq!(names(view.doc()), before_view);
    assert_eq!(names(live.head()), before_head);
    assert_eq!(view.revision(), live.revision());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn an_undo_is_a_commit_the_view_follows_like_any_other() {
    let dir = temp("undo");
    let mut live = LiveWorld::open(&dir).expect("open");
    let mut view = view_of(&live);

    let done = live.submit(&spawn("lighthouse"), "test", None).unwrap();
    view.committed(done.entry).unwrap();
    assert_eq!(names(view.doc()), ["lighthouse"]);

    let undone = live.undo("test").expect("undo");
    let delta = view
        .committed(undone.entry)
        .expect("the view follows an undo");
    assert_eq!(delta.len(), 1, "the inverse deletes what was spawned");
    assert!(names(view.doc()).is_empty());
    assert_eq!(names(view.doc()), names(live.head()));
    // The log grew; it did not rewind.
    assert_eq!(live.entries().len(), 2);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_view_reopened_from_the_package_sees_what_the_authority_wrote() {
    // The restart case: a view built from the log on disk must reach the same
    // world as the one that followed the commits live.
    let dir = temp("reopen");
    {
        let mut live = LiveWorld::open(&dir).expect("open");
        for name in ["lighthouse", "jetty"] {
            live.submit(&spawn(name), "test", None).unwrap();
        }
    }
    let live = LiveWorld::open(&dir).expect("reopen");
    let view = view_of(&live);
    assert_eq!(names(view.doc()), ["jetty", "lighthouse"]);
    assert_eq!(names(view.doc()), names(live.head()));
    assert_eq!(view.history().len(), 2);
    assert_eq!(view.tips().len(), 1, "a linear log has one tip");
    std::fs::remove_dir_all(&dir).ok();
}

/// One of the tracked-dolly scene's batches (`tests/tracked-dolly.json`).
fn tracked(batch: &str) -> serde_json::Value {
    let scene: serde_json::Value =
        serde_json::from_str(include_str!("tracked-dolly.json")).unwrap();
    scene[batch].clone()
}

/// A world at 0, 2 and 4 seconds, as the lint reports it: every pose, and
/// every camera's view and focus.
fn sampled(manifest: &openworldformat::WorldManifest) -> [serde_json::Value; 3] {
    [0.0, 2.0, 4.0].map(|time| {
        localgpt_world_agent::lint::lint_at(manifest, Some(time))
            .unwrap()
            .to_json()
    })
}

/// Tracks ride the entity's extension data through ordinary ops, so the
/// view folds them like anything else, and a time gives the view, the
/// authority and a reopened package the same world to the last digit.
#[test]
fn a_keyed_world_samples_the_same_for_the_view_the_authority_and_a_reopened_package() {
    let dir = temp("tracks");
    let (before, staged) = {
        let mut live = LiveWorld::open(&dir).expect("open");
        let mut view = view_of(&live);
        let staged = live.submit(&tracked("stage"), "test", None).expect("stage");
        let staged_id = staged.entry.id.clone().expect("an id");
        view.committed(staged.entry).expect("the view follows");
        let keyed = live.submit(&tracked("keys"), "test", None).expect("keys");
        view.committed(keyed.entry).expect("the view follows");
        let before = sampled(live.head_manifest());
        assert_eq!(sampled(&view.doc().to_manifest()), before);
        (before, staged_id)
    };
    // The middle of the move, by the scene's keys: the actor 2 m along and a
    // quarter turned, its head carried with it, the dolly level with it,
    // √(4 + 0.16 + 36) m from the head.
    let middle = &before[1];
    let pose = |name: &str| {
        let poses = middle["poses"].as_array().unwrap();
        poses.iter().find(|pose| pose["name"] == name).unwrap()
    };
    let near = |value: &serde_json::Value, expected: [f64; 3]| {
        for axis in 0..3 {
            let got = value[axis].as_f64().unwrap();
            assert!(
                (got - expected[axis]).abs() <= 1e-6,
                "{value} is not {expected:?}"
            );
        }
    };
    near(&pose("actor")["local"]["position"], [2.0, 0.0, 0.0]);
    near(
        &pose("actor")["local"]["rotation_degrees"],
        [0.0, 90.0, 0.0],
    );
    near(&pose("actor.head")["origin"], [2.0, 1.6, 0.0]);
    near(&middle["shots"][0]["position"], [0.0, 2.0, 6.0]);
    let focus = middle["shots"][0]["focus_distance_m"].as_f64().unwrap();
    assert!((focus - 40.16_f64.sqrt()).abs() <= 1e-6, "{focus}");

    // Closed and opened again: the fold is the head, and the numbers are
    // the ones from before, exactly.
    let mut live = LiveWorld::open(&dir).expect("reopen");
    assert!(live.verify().is_empty(), "{:?}", live.verify());
    headless::run(&dir, Command::Verify).expect("the closed package verifies");
    assert_eq!(sampled(live.head_manifest()), before);

    // A view over the reopened log, sought back to the staging: nothing is
    // keyed there, so at any second everything stands where it was staged.
    let mut view = view_of(&live);
    view.goto(Some(&staged)).expect("seek back");
    let unkeyed = sampled(&view.doc().to_manifest());
    for report in &unkeyed {
        let poses = report["poses"].as_array().unwrap();
        let actor = poses.iter().find(|pose| pose["name"] == "actor").unwrap();
        near(&actor["origin"], [0.0, 0.0, 0.0]);
        near(&report["shots"][0]["position"], [-2.0, 2.0, 6.0]);
    }
    // And forward again, the keys are back.
    view.goto(live.main_tip().as_deref())
        .expect("seek to the head");
    assert_eq!(sampled(&view.doc().to_manifest()), before);

    // A batch the authority refuses leaves all of it where it was.
    let refused = live
        .submit(&tracked("refused"), "test", None)
        .expect_err("two keys at one time");
    assert_eq!(refused.errors.len(), 1, "{:?}", refused.errors);
    assert!(
        refused.errors[0].starts_with("op 1: ")
            && refused.errors[0]
                .contains("/ext-cinematography/track/channels/translation/1/time_s"),
        "{:?}",
        refused.errors
    );
    assert_eq!(live.revision(), 2);
    assert_eq!(sampled(live.head_manifest()), before);
    assert!(live.verify().is_empty(), "{:?}", live.verify());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn every_new_entry_carries_its_content_hash_parent_and_message() {
    let dir = temp("identity");
    let mut live = LiveWorld::open(&dir).expect("open");
    let mut view = view_of(&live);

    let first = live
        .submit(&spawn("lighthouse"), "test", Some("light the coast"))
        .unwrap();
    let second = live.submit(&spawn("jetty"), "test", None).unwrap();

    let (a, b) = (&first.entry, &second.entry);
    // The id is the format's content hash of the entry as written — so
    // recomputing it from the entry gives the same answer.
    for e in [a, b] {
        let id = e.id.as_deref().expect("an id on every new entry");
        assert!(id.starts_with("sha256:"), "{id}");
        assert_eq!(
            Some(id.to_string()),
            openworldformat::oplog::compute_entry_id(e).ok(),
            "the id is not the content hash of the entry"
        );
    }
    // The chain is explicit: the second names the first.
    assert_eq!(
        b.parent, a.id,
        "the parent should be the previous entry's id"
    );
    assert_eq!(a.parent, None, "the first builds on the base");
    // Draft 0.3: the message is the entry's own field.
    assert_eq!(a.message.as_deref(), Some("light the coast"));
    assert_eq!(b.message, None, "no message given, none invented");

    // The bug class this guards: what the authority hands over must be what
    // it wrote, or the view would name entries differently from the file.
    view.committed(first.entry.clone()).unwrap();
    view.committed(second.entry.clone()).unwrap();
    let on_disk: Vec<_> = LiveWorld::open(&dir)
        .unwrap()
        .entries()
        .iter()
        .map(|e| e.id.clone())
        .collect();
    let in_view: Vec<_> = (0..view.history().len())
        .map(|n| view.history().id_at(n).map(str::to_string))
        .collect();
    assert_eq!(on_disk, in_view, "the view and the file disagree on ids");
    std::fs::remove_dir_all(&dir).ok();
}

/// A package whose log branches: e1 spawns A, then e2 (spawning B) and e3
/// (spawning C) both build on e1. The head is the last entry, e3, and the
/// world there is A and C — never B, which lives only on the other branch.
fn branched(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lga-branched-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("snapshots")).unwrap();
    let base = r#"{"version": 3, "meta": {"name": "branched"}, "entities": []}"#;
    std::fs::write(dir.join("manifest.json"), base).unwrap();
    std::fs::write(dir.join("snapshots/base.json"), base).unwrap();
    let entry = |id: &str, parent: Option<&str>, rev: u64, name: &str, eid: u64| {
        let mut e = json!({"revision": rev, "author": {"name": "test"}, "timestamp_ms": rev,
            "id": id, "ops": [{"SpawnEntity": {"entity": {"id": eid, "name": name}}}]});
        if let Some(p) = parent {
            e["parent"] = json!(p);
        }
        e.to_string()
    };
    let log = [
        entry("e1", None, 1, "A", 1),
        entry("e2", Some("e1"), 2, "B", 2),
        entry("e3", Some("e1"), 3, "C", 3),
    ]
    .join("\n");
    std::fs::write(dir.join("ops.jsonl"), log + "\n").unwrap();
    std::fs::write(
        dir.join("package.json"),
        r#"{"format_version": 2, "name": "branched", "base_revision": 0, "head_revision": 3}"#,
    )
    .unwrap();
    dir
}

#[test]
fn on_a_branched_log_the_head_is_the_fold_of_its_path_not_of_every_line() {
    // The bug this pins: folding every line in file order gives A, B and C —
    // a world that never existed on any branch — and the canvas drew it.
    let dir = branched("head");
    let live = LiveWorld::open(&dir).expect("open");
    let view = view_of(&live);

    assert_eq!(names(live.head()), ["A", "C"], "the authority's head");
    assert_eq!(names(view.doc()), ["A", "C"], "the view's head");
    assert_eq!(view.tip(), Some("e3"));

    // And what `open` wrote to manifest.json is that same world.
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("manifest.json")).unwrap()).unwrap();
    let mut written: Vec<&str> = manifest["entities"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["name"].as_str())
        .collect();
    written.sort();
    assert_eq!(written, ["A", "C"], "manifest.json");
    assert!(live.verify().is_empty(), "{:?}", live.verify());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn on_a_branched_log_undo_takes_back_the_heads_newest_not_the_files() {
    // e2 is on the other branch; undoing it would apply B's inverse to a
    // world that has no B.
    let dir = branched("undo");
    let mut live = LiveWorld::open(&dir).expect("open");
    let undone = live.undo("test").expect("undo on the head's path");
    assert_eq!(undone.warnings, ["undid revision 3"], "it took back e3");
    assert_eq!(names(live.head()), ["A"]);
    std::fs::remove_dir_all(&dir).ok();
}

/// `package.json`'s `refs.main`, as written.
fn main_ref(dir: &std::path::Path) -> Option<String> {
    let package: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("package.json")).unwrap()).unwrap();
    package["refs"]["main"].as_str().map(str::to_string)
}

/// The authority's head as a view would open it: at main's tip, which once a
/// branch exists is not the last line.
fn view_at_head(live: &LiveWorld) -> Editor {
    Editor::open_at(
        live.base().clone(),
        live.entries().to_vec(),
        live.main_tip().as_deref(),
    )
    .expect("the view opens at the head")
}

#[test]
fn a_batch_at_an_earlier_entry_starts_a_branch_and_leaves_the_head_alone() {
    let dir = temp("fork");
    let mut live = LiveWorld::open(&dir).expect("open");
    let first = live.submit(&spawn("lighthouse"), "test", None).unwrap();
    let second = live.submit(&spawn("jetty"), "test", None).unwrap();
    let (e1, e2) = (first.entry.id.unwrap(), second.entry.id.unwrap());
    assert_eq!(main_ref(&dir), None, "a linear log needs no ref");
    let manifest_before = std::fs::read(dir.join("manifest.json")).unwrap();

    let fork = live
        .submit_at(Some(&e1), &spawn("buoy"), "test", Some("a buoy instead"))
        .expect("a batch at an earlier entry");

    assert!(fork.forked);
    assert_eq!(fork.entry.parent.as_deref(), Some(e1.as_str()));
    assert_eq!(
        fork.revision, 3,
        "revisions stay the authority's total order"
    );
    // The head did not move: main is still e2, on disk and in memory.
    assert_eq!(names(live.head()), ["jetty", "lighthouse"]);
    assert_eq!(live.revision(), 2);
    assert_eq!(live.main_tip().as_deref(), Some(e2.as_str()));
    assert_eq!(
        std::fs::read(dir.join("manifest.json")).unwrap(),
        manifest_before,
        "manifest.json is main's, and main did not move"
    );
    // The trap: the branch entry is the last line, so without a ref the
    // format's fallback would make it main.
    assert_eq!(main_ref(&dir).as_deref(), Some(e2.as_str()));

    // Both worlds exist: the view sees two tips, each its own world.
    let mut view = view_at_head(&live);
    let mut tips: Vec<String> = view.tips().into_iter().map(str::to_string).collect();
    tips.sort();
    let mut expected = vec![e2.clone(), fork.entry.id.clone().unwrap()];
    expected.sort();
    assert_eq!(tips, expected);
    assert_eq!(names(view.doc()), ["jetty", "lighthouse"]);
    view.goto(fork.entry.id.as_deref()).unwrap();
    assert_eq!(names(view.doc()), ["buoy", "lighthouse"]);

    assert!(live.verify().is_empty(), "{:?}", live.verify());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_commit_on_main_after_a_branch_builds_on_main_and_moves_its_ref() {
    let dir = temp("main-after-fork");
    let mut live = LiveWorld::open(&dir).expect("open");
    let e1 = live
        .submit(&spawn("lighthouse"), "test", None)
        .unwrap()
        .entry
        .id
        .unwrap();
    let e2 = live
        .submit(&spawn("jetty"), "test", None)
        .unwrap()
        .entry
        .id
        .unwrap();
    let fork = live
        .submit_at(Some(&e1), &spawn("buoy"), "test", None)
        .unwrap();

    let main = live.submit(&spawn("pier"), "test", None).unwrap();

    assert!(!main.forked);
    assert_eq!(
        main.entry.parent.as_deref(),
        Some(e2.as_str()),
        "main builds on main's tip, not on the last line (the branch's)"
    );
    let e4 = main.entry.id.clone().unwrap();
    assert_eq!(
        main_ref(&dir).as_deref(),
        Some(e4.as_str()),
        "the ref moved"
    );
    assert_eq!(names(live.head()), ["jetty", "lighthouse", "pier"]);
    let revisions: Vec<u64> = live.entries().iter().map(|e| e.revision).collect();
    assert_eq!(revisions, [1, 2, 3, 4], "no revision taken twice");
    // One authority never mints an entity id twice, on any branch.
    assert_ne!(
        fork.spawned["buoy"], main.spawned["pier"],
        "two branches spawned the same id"
    );

    // Undo takes back main's newest, never the branch's.
    let undone = live.undo("test").unwrap();
    assert_eq!(undone.warnings, ["undid revision 4"]);
    assert_eq!(names(live.head()), ["jetty", "lighthouse"]);
    assert_eq!(undone.revision, 5);
    assert!(live.verify().is_empty(), "{:?}", live.verify());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn reopening_a_package_whose_last_line_is_a_branch_keeps_main_as_the_head() {
    // On the fixture, main is e3 (the last line, no ref yet). Extend the
    // other branch, e2: its entry becomes the last line.
    let dir = branched("reopen-fork");
    {
        let mut live = LiveWorld::open(&dir).expect("open");
        let fork = live
            .submit_at(Some("e2"), &spawn("D"), "test", None)
            .unwrap();
        assert!(fork.forked);
        assert_eq!(main_ref(&dir).as_deref(), Some("e3"));
    }
    let live = LiveWorld::open(&dir).expect("reopen");
    assert_eq!(live.main_tip().as_deref(), Some("e3"));
    assert_eq!(
        names(live.head()),
        ["A", "C"],
        "main, not the newest branch"
    );
    let view = view_at_head(&live);
    assert_eq!(names(view.doc()), names(live.head()));
    assert!(live.verify().is_empty(), "{:?}", live.verify());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_batch_names_where_it_builds_as_it_names_its_author() {
    let dir = temp("at-in-body");
    let mut live = LiveWorld::open(&dir).expect("open");
    // On an empty log, null is the head said out loud: there is no history
    // yet for the base to differ from.
    let e1 = live
        .submit(
            &json!({"at": null, "ops": [{"SpawnEntity": {"entity": {"name": "lighthouse"}}}]}),
            "test",
            None,
        )
        .unwrap()
        .entry
        .id
        .unwrap();
    live.submit(&spawn("jetty"), "test", None).unwrap();

    let body = json!({"at": e1, "ops": [{"SpawnEntity": {"entity": {"name": "buoy"}}}]});
    let fork = live.submit(&body, "test", None).unwrap();
    assert!(fork.forked);
    assert_eq!(fork.entry.parent.as_deref(), Some(e1.as_str()));

    // With history, null is the base, as it is for a seek — which can't be
    // built on, and a batch meant for it must not land on main instead.
    // Naming main's tip is committing on main.
    let body = json!({"at": null, "ops": [{"SpawnEntity": {"entity": {"name": "pier"}}}]});
    let refused = live.submit(&body, "test", None).unwrap_err();
    assert!(refused.errors[0].contains("base"), "{:?}", refused.errors);
    let tip = live.main_tip().unwrap();
    let on_tip = live
        .submit_at(Some(&tip), &spawn("crane"), "test", None)
        .unwrap();
    assert!(!on_tip.forked);
    assert_eq!(names(live.head()), ["crane", "jetty", "lighthouse"]);

    let refused = live
        .submit(
            &json!({"at": 7, "ops": [{"SpawnEntity": {"entity": {"name": "x"}}}]}),
            "test",
            None,
        )
        .unwrap_err();
    assert!(refused.errors[0].contains("\"at\""), "{:?}", refused.errors);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_branch_from_nowhere_or_from_an_entry_without_an_id_is_refused() {
    let dir = temp("refuse-fork");
    let mut live = LiveWorld::open(&dir).expect("open");
    live.submit(&spawn("lighthouse"), "test", None).unwrap();
    let refused = live
        .submit_at(Some("sha256:nope"), &spawn("buoy"), "test", None)
        .unwrap_err();
    assert!(
        refused.errors[0].contains("no entry"),
        "{:?}",
        refused.errors
    );
    std::fs::remove_dir_all(&dir).ok();

    // A log from before ids: e1 carries one, the line after it does not, so
    // main's tip is the synthesized `line-1`, which a ref cannot name.
    let dir = branched("legacy");
    let log = std::fs::read_to_string(dir.join("ops.jsonl")).unwrap();
    let first = log.lines().next().unwrap();
    let legacy = r#"{"revision": 2, "author": {"name": "test"}, "timestamp_ms": 2, "ops": [{"SpawnEntity": {"entity": {"id": 2, "name": "B"}}}]}"#;
    std::fs::write(dir.join("ops.jsonl"), format!("{first}\n{legacy}\n")).unwrap();
    std::fs::write(
        dir.join("package.json"),
        r#"{"format_version": 2, "name": "legacy", "base_revision": 0, "head_revision": 2}"#,
    )
    .unwrap();
    let mut live = LiveWorld::open(&dir).expect("open");
    assert_eq!(live.main_tip().as_deref(), Some("line-1"));

    let refused = live.submit_at(Some("line-1"), &spawn("C"), "test", None);
    // `line-1` is main's tip, so naming it is a commit on main — allowed.
    assert!(!refused.unwrap().forked);
    let fresh = live.main_tip().unwrap();
    assert!(
        fresh.starts_with("sha256:"),
        "the new entry has an id: {fresh}"
    );

    // The id-less line is now history: no branch may name it as a parent.
    let refused = live
        .submit_at(Some("line-1"), &spawn("D"), "test", None)
        .unwrap_err();
    assert!(
        refused.errors[0].contains("has no id"),
        "{:?}",
        refused.errors
    );

    // e1 has an id and main's tip now does too: the branch is fine.
    let fork = live
        .submit_at(Some("e1"), &spawn("D"), "test", None)
        .unwrap();
    assert!(fork.forked);
    assert_eq!(main_ref(&dir).as_deref(), Some(fresh.as_str()));
    assert_eq!(names(live.head()), ["A", "B", "C"]);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_view_at_the_head_does_not_jump_to_a_branch_it_was_not_on() {
    let dir = temp("observe");
    let mut live = LiveWorld::open(&dir).expect("open");
    let mut view = view_of(&live);
    let first = live.submit(&spawn("lighthouse"), "test", None).unwrap();
    view.observe(first.entry.clone()).unwrap();
    let second = live.submit(&spawn("jetty"), "test", None).unwrap();
    view.observe(second.entry).unwrap();

    let e1 = first.entry.id.unwrap();
    let fork = live
        .submit_at(Some(&e1), &spawn("buoy"), "test", None)
        .unwrap();
    assert!(
        view.observe(fork.entry.clone()).unwrap().is_none(),
        "stayed put"
    );
    assert_eq!(names(view.doc()), names(live.head()));

    // From the fork point, the person sees the branch they asked for.
    view.goto(Some(&e1)).unwrap();
    let more = live
        .submit_at(Some(&e1), &spawn("bell"), "test", None)
        .unwrap();
    assert!(view.observe(more.entry).unwrap().is_some(), "followed");
    assert_eq!(names(view.doc()), ["bell", "lighthouse"]);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn undo_at_a_branch_takes_back_the_branchs_newest_and_leaves_the_head() {
    let dir = temp("undo-at");
    let mut live = LiveWorld::open(&dir).expect("open");
    let e1 = live
        .submit(&spawn("lighthouse"), "test", None)
        .unwrap()
        .entry
        .id
        .unwrap();
    live.submit(&spawn("jetty"), "test", None).unwrap();
    let b1 = live
        .submit_at(Some(&e1), &spawn("buoy"), "test", None)
        .unwrap();
    let b1_id = b1.entry.id.clone().unwrap();
    let head_before = names(live.head());

    let undone = live
        .undo_at(Some(&b1_id), "test")
        .expect("undo on the branch");
    assert!(undone.forked, "off main, an undo is a branch commit");
    assert_eq!(undone.warnings, [format!("undid revision {}", b1.revision)]);
    assert_eq!(undone.entry.parent.as_deref(), Some(b1_id.as_str()));
    assert_eq!(names(live.head()), head_before, "the head did not move");

    // The branch's world is back to its fork point's.
    let mut view = view_at_head(&live);
    view.goto(undone.entry.id.as_deref()).unwrap();
    assert_eq!(names(view.doc()), ["lighthouse"]);

    // Undo again on the branch: the buoy's undo is not undone, and the
    // lighthouse (shared with main) is next.
    let again = live.undo_at(undone.entry.id.as_deref(), "test").unwrap();
    assert_eq!(again.warnings, ["undid revision 1"]);
    view.observe(again.entry.clone()).unwrap();
    assert!(names(view.doc()).is_empty(), "{:?}", names(view.doc()));
    assert_eq!(names(live.head()), head_before, "main still has both");

    // At main's tip, undo_at is plain undo.
    let tip = live.main_tip();
    let on_main = live.undo_at(tip.as_deref(), "test").unwrap();
    assert!(!on_main.forked);
    assert_eq!(names(live.head()), ["lighthouse"]);
    assert!(live.verify().is_empty(), "{:?}", live.verify());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_batch_that_names_the_revision_it_read_is_refused_once_the_world_moved() {
    let dir = temp("expected-revision");
    let mut live = LiveWorld::open(&dir).expect("open");
    let batch = |name: &str, expected: u64| {
        json!({"ops": [{"SpawnEntity": {"entity": {"name": name}}}],
               "expected_revision": expected})
    };

    let first = live.submit(&spawn("lighthouse"), "test", None).unwrap();
    // The author read the head and says so: the world is where they left it.
    let second = live
        .submit(&batch("jetty", first.revision), "test", None)
        .expect("the world is at the revision the author read");
    assert_eq!(live.revision(), second.revision);

    // Someone else moved it since: refused whole, naming both revisions.
    let refused = live
        .submit(&batch("buoy", first.revision), "test", None)
        .expect_err("a stale batch is refused");
    assert_eq!(refused.errors.len(), 1, "{:?}", refused.errors);
    assert!(
        refused.errors[0].contains(&format!(
            "revision {}, not {}",
            second.revision, first.revision
        )),
        "{:?}",
        refused.errors
    );
    assert_eq!(names(live.head()), ["jetty", "lighthouse"]);

    // Building on an earlier entry, the revision to name is that entry's.
    let first_id = first.entry.id.clone().expect("entries carry ids");
    let branched = live
        .submit_at(
            Some(&first_id),
            &batch("buoy", first.revision),
            "test",
            None,
        )
        .expect("the fork point is at the revision the author read");
    assert!(branched.forked);
    let stale = live
        .submit_at(
            Some(&first_id),
            &batch("crane", second.revision),
            "test",
            None,
        )
        .expect_err("the head's revision is not the fork point's");
    assert!(stale.errors[0].contains("not"), "{:?}", stale.errors);

    // Not a number: refused before anything is read.
    let odd = live
        .submit(
            &json!({"ops": [{"SpawnEntity": {"entity": {"name": "crane"}}}],
                    "expected_revision": "latest"}),
            "test",
            None,
        )
        .expect_err("a revision is a number");
    assert!(
        odd.errors[0].contains("expected_revision"),
        "{:?}",
        odd.errors
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn deleting_a_behaviors_target_is_taken_and_warned_about_on_the_receipt() {
    let dir = temp("dangling-target");
    let mut live = LiveWorld::open(&dir).expect("open");
    live.submit(&spawn("sun"), "test", None).unwrap();
    live.submit(
        &json!({"ops": [{"SpawnEntity": {"entity": {"name": "flower",
                 "behaviors": [{"LookAt": {"target": "sun"}}]}}}]}),
        "test",
        None,
    )
    .expect("a flower that looks at the sun");

    // The delete is what the batch asked for: it lands, and the receipt
    // says what it left looking at nothing.
    let done = live
        .submit(
            &json!({"ops": [{"DeleteEntity": {"id": "sun"}}]}),
            "test",
            None,
        )
        .expect("the delete lands");
    // The warning is the format's (openworldformat 0.3.6 validates a
    // behavior whose target is gone); the receipt carries it, naming the
    // target by the id it was bound to.
    assert!(
        done.warnings.iter().any(|w| w.contains("'flower'")
            && w.contains("look_at behavior targeting entity 1")
            && w.contains("not in the world")),
        "{:?}",
        done.warnings
    );
    assert_eq!(names(live.head()), ["flower"]);
    std::fs::remove_dir_all(&dir).ok();
}

/// Name a ref in `package.json` the way another process would: read the
/// file, add the ref, write it back, while the authority has it open.
fn name_ref_on_disk(dir: &std::path::Path, name: &str, id: &str) {
    let path = dir.join("package.json");
    let mut package: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    package["refs"][name] = json!(id);
    std::fs::write(&path, serde_json::to_vec_pretty(&package).unwrap()).unwrap();
}

/// `package.json`'s refs, as written.
fn refs_on_disk(dir: &std::path::Path) -> serde_json::Value {
    let package: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("package.json")).unwrap()).unwrap();
    package["refs"].clone()
}

#[test]
fn a_ref_named_in_the_package_after_it_was_opened_survives_the_next_commits() {
    for git in [false, true] {
        let dir = temp(if git { "late-ref-git" } else { "late-ref" });
        if git {
            headless::run(&dir, Command::Init { git: true }).expect("init git");
        }
        let mut live = LiveWorld::open(&dir).expect("open");
        let first = live.submit(&spawn("lighthouse"), "test", None).unwrap();
        let e1 = first.entry.id.unwrap();

        // Another process names e1 while this one holds the package.
        name_ref_on_disk(&dir, "before the jetty", &e1);

        live.submit(&spawn("jetty"), "test", None).unwrap();
        assert_eq!(
            refs_on_disk(&dir)["before the jetty"],
            json!(e1),
            "a commit to main dropped a ref it did not read (git: {git})"
        );
        live.submit_at(Some(&e1), &spawn("buoy"), "test", None)
            .unwrap();
        live.undo("test").unwrap();
        let refs = refs_on_disk(&dir);
        assert_eq!(refs["before the jetty"], json!(e1), "{refs} (git: {git})");
        // Main stays the authority's: named by the branch commit, moved by
        // the undo.
        assert_eq!(refs["main"].as_str(), live.main_tip().as_deref());
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[test]
fn a_package_json_that_does_not_read_keeps_the_bookmarks_held_in_memory() {
    let dir = temp("unreadable-package");
    let mut live = LiveWorld::open(&dir).expect("open");
    let e1 = live
        .submit(&spawn("lighthouse"), "test", None)
        .unwrap()
        .entry
        .id
        .unwrap();
    live.bookmark("before the jetty", Some(&e1)).unwrap();

    // Something else overwrites package.json with what is not JSON while
    // this process holds the package.
    std::fs::write(dir.join("package.json"), b"{ not json").unwrap();

    let next = live.submit(&spawn("jetty"), "test", None);
    assert!(next.is_ok(), "{:?}", next.err());
    let refs = refs_on_disk(&dir);
    assert_eq!(refs["before the jetty"], json!(e1), "{refs}");
    // The commit wrote the file whole again: a fresh open reads it.
    let reopened = LiveWorld::open(&dir).unwrap();
    assert_eq!(reopened.bookmarks()["before the jetty"], e1);
    assert_eq!(reopened.main_tip(), live.main_tip());
    std::fs::remove_dir_all(&dir).ok();
}

/// The files a bookmark must leave alone, as bytes.
fn log_and_manifest(dir: &std::path::Path) -> (Vec<u8>, Vec<u8>) {
    (
        std::fs::read(dir.join("ops.jsonl")).unwrap(),
        std::fs::read(dir.join("manifest.json")).unwrap(),
    )
}

#[test]
fn a_bookmark_stays_on_its_version_while_main_moves_and_a_branch_grows_from_it() {
    let dir = temp("bookmark");
    let mut live = LiveWorld::open(&dir).expect("open");
    let e1 = live
        .submit(&spawn("lighthouse"), "test", None)
        .unwrap()
        .entry
        .id
        .unwrap();
    let e2 = live
        .submit(&spawn("jetty"), "test", None)
        .unwrap()
        .entry
        .id
        .unwrap();

    let files = log_and_manifest(&dir);
    let done = live.bookmark("  before the jetty ", Some(&e1)).unwrap();
    assert_eq!(done.name, "before the jetty", "stored trimmed");
    assert_eq!((done.at.as_str(), done.revision), (e1.as_str(), Some(1)));
    assert_eq!(
        log_and_manifest(&dir),
        files,
        "a bookmark appends no entry and leaves manifest.json's bytes"
    );
    // The head by default.
    live.bookmark("jetty", None).unwrap();
    assert_eq!(refs_on_disk(&dir)["jetty"], json!(e2));
    // Read back by a fresh open.
    let reopened = LiveWorld::open(&dir).unwrap();
    assert_eq!(reopened.bookmarks()["before the jetty"], e1);
    drop(reopened);

    // A commit to main moves main, not a bookmark; a branch off the
    // bookmarked entry leaves it there too.
    let e3 = live
        .submit(&spawn("buoy"), "test", None)
        .unwrap()
        .entry
        .id
        .unwrap();
    live.submit_at(Some(&e1), &spawn("bell"), "test", None)
        .unwrap();
    let refs = refs_on_disk(&dir);
    assert_eq!(refs["before the jetty"], json!(e1), "{refs}");
    assert_eq!(refs["jetty"], json!(e2), "{refs}");
    assert_eq!(refs["main"], json!(e3), "{refs}");

    // Renamed, it stays on its entry; removed, its entry stays in the log.
    let renamed = live.rename_bookmark("jetty", "the jetty").unwrap();
    assert_eq!(
        (renamed.was.as_deref(), renamed.at.as_str()),
        (Some("jetty"), e2.as_str())
    );
    let removed = live.remove_bookmark("the jetty").unwrap();
    assert_eq!(removed.at, e2);
    let refs = refs_on_disk(&dir);
    assert!(
        refs.get("jetty").is_none() && refs.get("the jetty").is_none(),
        "{refs}"
    );
    assert!(live.entries().iter().any(|e| e.id.as_deref() == Some(&e2)));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_bookmark_is_refused_a_name_it_cannot_have_and_an_entry_it_cannot_name() {
    let dir = temp("bookmark-refused");
    let mut live = LiveWorld::open(&dir).expect("open");
    let refused = |result: Result<_, localgpt_world_agent::live::Rejected>| match result {
        Ok(done) => panic!("not refused: {done:?}"),
        Err(rejected) => rejected.errors.join("; "),
    };
    // The base, before any entry.
    assert!(refused(live.bookmark("start", None)).contains("the base is none"));
    let e1 = live
        .submit(&spawn("lighthouse"), "test", None)
        .unwrap()
        .entry
        .id
        .unwrap();
    assert!(refused(live.bookmark("main", None)).contains("names the head"));
    assert!(refused(live.bookmark("   ", None)).contains("needs a name"));
    assert!(refused(live.bookmark(&"a".repeat(65), None)).contains("at most 64"));
    live.bookmark(&"a".repeat(64), None).expect("64 is allowed");
    // Characters, not bytes: 64 of a two-byte letter are taken, 65 not.
    live.bookmark(&"é".repeat(64), None)
        .expect("64 characters of two bytes each");
    assert!(refused(live.bookmark(&"é".repeat(65), None)).contains("this one has 65"));
    assert!(refused(live.bookmark("one\ttwo", None)).contains("control"));
    assert!(refused(live.bookmark("x", Some("nope"))).contains("no entry 'nope'"));
    assert!(refused(live.bookmark("x", Some("base"))).contains("the base is none"));
    // Taken: the same name in another normal form, saying where it points.
    live.bookmark("café", None).unwrap();
    let taken = refused(live.bookmark("cafe\u{301}", None));
    let short = &e1["sha256:".len().."sha256:".len() + 7];
    assert_eq!(
        taken,
        format!("\"café\" already names {short} (r1): remove it first, or choose another name")
    );
    // Main is not a bookmark to rename or remove.
    assert!(refused(live.remove_bookmark("main")).contains("not a bookmark"));
    assert!(refused(live.rename_bookmark("main", "trunk")).contains("not a bookmark"));
    assert!(refused(live.remove_bookmark("nothing")).contains("no bookmark named"));
    std::fs::remove_dir_all(&dir).ok();

    // An entry without an id (a log written before ids) cannot be named.
    let dir = temp("bookmark-line");
    headless::run(
        &dir,
        Command::Submit {
            batch: spawn("old"),
            author: "old".into(),
            message: None,
            at: None,
        },
    )
    .unwrap();
    let log = dir.join("ops.jsonl");
    let mut entry: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&log).unwrap()).unwrap();
    entry.as_object_mut().unwrap().remove("id");
    std::fs::write(&log, format!("{entry}\n")).unwrap();
    let mut live = LiveWorld::open(&dir).expect("an old log opens");
    assert_eq!(live.entries().len(), 1, "the old entry reads");
    let said = refused(live.bookmark("old", Some("line-0")));
    assert!(said.contains("has no id"), "{said}");
    assert!(refused(live.bookmark("old", None)).contains("has no id"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_rename_is_refused_the_names_a_bookmark_is_refused() {
    let dir = temp("bookmark-rename");
    let mut live = LiveWorld::open(&dir).expect("open");
    let refused = |result: Result<_, localgpt_world_agent::live::Rejected>| match result {
        Ok(done) => panic!("not refused: {done:?}"),
        Err(rejected) => rejected.errors.join("; "),
    };
    let e1 = live
        .submit(&spawn("lighthouse"), "test", None)
        .unwrap()
        .entry
        .id
        .unwrap();
    live.submit(&spawn("jetty"), "test", None).unwrap();
    live.bookmark("café", Some(&e1)).unwrap();
    live.bookmark("jetty", None).unwrap();
    let before = refs_on_disk(&dir);
    let short = &e1["sha256:".len().."sha256:".len() + 7];
    // Onto a name another bookmark holds, as written and in another form.
    assert_eq!(
        refused(live.rename_bookmark("jetty", "café")),
        format!("\"café\" already names {short} (r1): remove it first, or choose another name")
    );
    assert!(refused(live.rename_bookmark("jetty", "cafe\u{301}")).contains("already names"));
    // Onto the head's name, or one too long.
    assert!(refused(live.rename_bookmark("jetty", "main")).contains("names the head"));
    assert!(refused(live.rename_bookmark("jetty", &"a".repeat(65))).contains("at most 64"));
    assert_eq!(refs_on_disk(&dir), before, "nothing written");
    // Onto its own name in another form: its own, not another's.
    live.rename_bookmark("café", "cafe\u{301}").unwrap();
    assert_eq!(live.bookmarks()["café"], e1);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn two_bookmarks_that_read_the_same_are_asked_for_by_their_exact_characters() {
    let dir = temp("bookmark-alike");
    let mut live = LiveWorld::open(&dir).expect("open");
    let e1 = live
        .submit(&spawn("lighthouse"), "test", None)
        .unwrap()
        .entry
        .id
        .unwrap();
    let e2 = live
        .submit(&spawn("jetty"), "test", None)
        .unwrap()
        .entry
        .id
        .unwrap();
    // Another tool wrote "Å" twice: the angstrom sign and A with a ring
    // above, which both read as U+00C5 in NFC.
    let (sign, combined) = ("\u{212B}", "A\u{30A}");
    name_ref_on_disk(&dir, sign, &e1);
    name_ref_on_disk(&dir, combined, &e2);
    live.bookmark("jetty", None).unwrap();
    // The name they read as is taken, made or renamed onto, in any form.
    let taken = |result: Result<Bookmarked, Rejected>| match result {
        Ok(done) => panic!("not refused: {done:?}"),
        Err(rejected) => rejected.errors.join("; "),
    };
    assert!(taken(live.bookmark("\u{C5}", None)).contains("already names"));
    assert!(taken(live.rename_bookmark("jetty", "\u{C5}")).contains("already names"));
    // Asked for in the third spelling, neither is guessed at.
    let said = match live.remove_bookmark("\u{C5}") {
        Ok(done) => panic!("not refused: {done:?}"),
        Err(rejected) => rejected.errors.join("; "),
    };
    assert_eq!(
        said,
        "2 bookmarks read the same as \"\u{C5}\", written with different characters \
         (another tool wrote them): name one exactly as `localgpt world log` prints it"
    );
    assert_eq!(live.bookmark_at("\u{C5}"), Err(said));
    // Each answers to its own characters.
    assert_eq!(live.bookmark_at(sign).as_deref(), Ok(e1.as_str()));
    assert_eq!(live.bookmark_at(combined).as_deref(), Ok(e2.as_str()));
    live.remove_bookmark(sign).unwrap();
    // One left that reads so: found in any spelling.
    assert_eq!(live.bookmark_at("\u{C5}").as_deref(), Ok(e2.as_str()));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn in_git_a_bookmark_git_refuses_leaves_the_refs_the_file_and_the_index_as_they_were() {
    let dir = temp("bookmark-hook");
    headless::run(&dir, Command::Init { git: true }).expect("init git");
    let mut live = LiveWorld::open(&dir).expect("open");
    let e1 = live
        .submit(&spawn("lighthouse"), "test", None)
        .unwrap()
        .entry
        .id
        .unwrap();
    live.bookmark("kept", Some(&e1)).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&dir)
            .args(args)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    // A hook that refuses every commit, at once.
    let hook = dir.join(".git/hooks/pre-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let held = |live: &LiveWorld| {
        (
            live.bookmarks(),
            std::fs::read_to_string(dir.join("package.json")).unwrap(),
            git(&["ls-files", "--stage", "--", "package.json"]),
            git(&["diff", "--cached", "--name-only"]),
        )
    };
    let before = held(&live);
    assert!(before.3.is_empty(), "nothing staged: {}", before.3);
    let commits = git(&["rev-list", "--count", "HEAD"]);
    type Change = fn(&mut LiveWorld) -> Result<Bookmarked, Rejected>;
    let changes: [(&str, Change); 3] = [
        ("make", |live| live.bookmark("new", None)),
        ("rename", |live| live.rename_bookmark("kept", "other")),
        ("remove", |live| live.remove_bookmark("kept")),
    ];
    for (what, change) in changes {
        let said = match change(&mut live) {
            Ok(done) => panic!("{what}: not refused: {done:?}"),
            Err(rejected) => rejected.errors.join("; "),
        };
        // The words only the commit step gives: the hook refused it.
        assert!(
            said.contains("couldn't write the package: git commit"),
            "{what}: {said}"
        );
        assert_eq!(held(&live), before, "{what}: all or nothing");
    }
    assert_eq!(git(&["rev-list", "--count", "HEAD"]), commits);
    // The next commit takes no refused bookmark along.
    std::fs::remove_file(&hook).unwrap();
    live.submit(&spawn("jetty"), "test", None).unwrap();
    let refs = refs_on_disk(&dir);
    assert_eq!(refs["kept"], json!(e1), "{refs}");
    assert!(
        refs.get("new").is_none() && refs.get("other").is_none(),
        "{refs}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn in_git_a_refused_bookmark_leaves_package_json_out_of_an_index_that_never_held_it() {
    // A person's own `git init`, nothing committed: git holds no entry
    // for package.json.
    let dir = temp("bookmark-untracked");
    let mut live = LiveWorld::open(&dir).expect("open");
    live.submit(&spawn("lighthouse"), "test", None).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    git(&["init", "--quiet"]);
    let hook = dir.join(".git/hooks/pre-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut live = LiveWorld::open(&dir).expect("open in git");
    assert!(git(&["ls-files", "--stage", "--", "package.json"]).is_empty());
    let bytes = std::fs::read(dir.join("package.json")).unwrap();
    let said = match live.bookmark("x", None) {
        Ok(done) => panic!("not refused: {done:?}"),
        Err(rejected) => rejected.errors.join("; "),
    };
    assert!(
        said.contains("couldn't write the package: git commit"),
        "{said}"
    );
    assert_eq!(
        git(&["ls-files", "--stage", "--", "package.json"]),
        "",
        "out of the index, as it was"
    );
    assert_eq!(std::fs::read(dir.join("package.json")).unwrap(), bytes);
    assert!(live.bookmarks().is_empty());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn in_git_a_bookmark_is_refused_while_a_checkout_waits_to_be_read() {
    let dir = temp("bookmark-checkout");
    headless::run(&dir, Command::Init { git: true }).expect("init git");
    let mut live = LiveWorld::open(&dir).expect("open");
    live.submit(&spawn("lighthouse"), "test", None).unwrap();
    live.submit(&spawn("jetty"), "test", None).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
        out.stdout
    };
    git(&["checkout", "--quiet", "-b", "other", "HEAD~1"]);
    let package = git(&["show", "other:package.json"]);
    // What this handle holds is the old checkout's: nothing of it is
    // written over the new one.
    let said = match live.bookmark("x", None) {
        Ok(done) => panic!("not refused: {done:?}"),
        Err(rejected) => rejected.errors.join("; "),
    };
    assert!(said.contains("checkout moved"), "{said}");
    assert_eq!(git(&["show", "other:package.json"]), package);
    assert_eq!(std::fs::read(dir.join("package.json")).unwrap(), package);
    assert!(live.git_moved(), "still a checkout to follow");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_ref_another_tool_wrote_is_kept_as_written_and_removed_by_its_name() {
    let dir = temp("bookmark-foreign");
    let mut live = LiveWorld::open(&dir).expect("open");
    let e1 = live
        .submit(&spawn("lighthouse"), "test", None)
        .unwrap()
        .entry
        .id
        .unwrap();
    // Another tool names e1 in NFD, a form LocalGPT would not write.
    let nfd = "cafe\u{301}";
    name_ref_on_disk(&dir, nfd, &e1);
    live.bookmark("jetty", None).unwrap();
    let refs = refs_on_disk(&dir);
    assert_eq!(refs[nfd], json!(e1), "kept as written: {refs}");
    assert!(refs.get("café").is_none(), "never rewritten: {refs}");
    // Removed by its bytes; and named in NFC, the one ref that reads so.
    live.remove_bookmark(nfd).unwrap();
    assert!(refs_on_disk(&dir).get(nfd).is_none());
    name_ref_on_disk(&dir, nfd, &e1);
    live.remove_bookmark("café").unwrap();
    assert!(refs_on_disk(&dir).get(nfd).is_none());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn in_git_a_bookmark_is_one_commit_of_package_json_and_not_a_checkout() {
    let dir = temp("bookmark-git");
    headless::run(&dir, Command::Init { git: true }).expect("init git");
    let mut live = LiveWorld::open(&dir).expect("open");
    let e1 = live
        .submit(&spawn("lighthouse"), "test", None)
        .unwrap()
        .entry
        .id
        .unwrap();
    live.submit(&spawn("jetty"), "test", None).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&dir)
            .args(args)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let steps = |dir: &std::path::Path| -> Vec<(String, usize)> {
        localgpt_world_agent::live::git_history(dir, None)
            .unwrap()
            .into_iter()
            .map(|s| (s.commit, s.manifest.entities.len()))
            .collect()
    };
    let before = steps(&dir);
    let commits = git(&["rev-list", "--count", "HEAD"]);

    live.bookmark("before the jetty", Some(&e1)).unwrap();
    assert_eq!(
        git(&["rev-list", "--count", "HEAD"])
            .trim()
            .parse::<u32>()
            .unwrap(),
        commits.trim().parse::<u32>().unwrap() + 1,
        "one commit"
    );
    assert_eq!(
        git(&["show", "--name-only", "--format=%s", "HEAD"]).trim(),
        "bookmark \"before the jetty\"\n\npackage.json"
    );
    assert!(!live.git_moved(), "the app's own commit is not a checkout");
    assert_eq!(steps(&dir), before, "a bookmark is no keyframe");
    assert!(git(&["tag"]).trim().is_empty(), "no git tag");

    live.remove_bookmark("before the jetty").unwrap();
    assert!(!live.git_moved());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_bookmark_is_a_write_sent_to_the_app_that_holds_the_world() {
    use localgpt_world_agent::headless::{BookmarkChange, HeadlessError};
    let dir = temp("bookmark-held");
    let make = || {
        Command::Bookmark(BookmarkChange::Make {
            name: "here".into(),
            at: None,
        })
    };
    assert!(make().writes());
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::fs::create_dir_all(dir.join(".live")).unwrap();
    std::fs::write(
        dir.join(".live/endpoint.json"),
        json!({ "url": url }).to_string(),
    )
    .unwrap();
    match headless::run(&dir, make()) {
        Err(HeadlessError::Open { send_to, .. }) => assert_eq!(send_to, "bookmark"),
        other => panic!("expected the app's, got {other:?}"),
    }
    drop(listener);
    // With no app, it is written here, with a receipt.
    headless::run(
        &dir,
        Command::Submit {
            batch: spawn("lighthouse"),
            author: "test".into(),
            message: None,
            at: None,
        },
    )
    .unwrap();
    let report = headless::run(&dir, make()).expect("no app holds it now");
    let receipt = report.receipt.unwrap();
    assert_eq!(receipt["result"], "bookmarked");
    assert_eq!(receipt["bookmarks"]["here"], receipt["at"]);
    assert_eq!(receipt["revision"], 1);
    std::fs::remove_dir_all(&dir).ok();
}
