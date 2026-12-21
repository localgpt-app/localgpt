//! The world authority without an app: the commands a script, a CI job or a
//! terminal runs against a `.world` package.
//!
//! This is the logic behind `localgpt world` and the `live` example. It lives
//! here, once, because [`crate::live::LiveWorld`] is the authority and a
//! second implementation of commit is the drift this workspace has paid for
//! before (`docs/rfcs/authoring/world-editor-stack.md`).
//!
//! Nothing here prints, exits or reads stdin: a [`Command`] goes in and a
//! [`Report`] of lines comes out, so the caller formats and the tests assert.
//!
//! ## One authority at a time
//!
//! A package open in an app is that app's to write — it holds the fold, it
//! guards `manifest.json`, and a second writer would commit behind its back.
//! So a write refuses while an app *answers* at the folder's endpoint, and
//! says where to send it instead. An app that was killed leaves its
//! `endpoint.json` behind, and a stale file must not lock a world forever, so
//! the check is whether something is listening, not whether the file exists.

use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use localgpt_world_types as wt;

use crate::live::{self, LiveWorld};

/// How long to wait for an app to answer before treating its endpoint as
/// stale. Local, so a listening socket answers in microseconds.
const ANSWER_TIMEOUT: Duration = Duration::from_millis(300);

/// What to do to a package.
#[derive(Debug, Clone)]
pub enum Command {
    /// Open the folder as a package, creating one if it isn't yet.
    Init { git: bool },
    /// Commit a batch of ops, whole or not at all.
    Submit {
        batch: Value,
        author: String,
        message: Option<String>,
        /// The entry to build on; `None` is the head. An earlier entry
        /// starts a branch, and leaves the head where it is.
        at: Option<String>,
    },
    /// Take back the newest edit by appending its inverse.
    Undo {
        author: String,
        /// Undo on the path to this entry instead of the head's: off main
        /// the undo is a branch commit, and the head stays.
        at: Option<String>,
        /// The author's own newest, skipping others'.
        own: bool,
    },
    /// Take the newest undo back, by appending the undo's inverse.
    Redo {
        author: String,
        at: Option<String>,
        own: bool,
    },
    /// Every committed batch.
    Log,
    /// Check that the fold still equals the head, and the placed entities'
    /// meshes and textures their hashes.
    Verify,
    /// The git history, when the package is in git.
    History { rev: Option<String> },
    /// Make, rename or remove a bookmark: a ref in `package.json` that names
    /// a version and stays there.
    Bookmark(BookmarkChange),
}

/// What a [`Command::Bookmark`] does.
#[derive(Debug, Clone, PartialEq)]
pub enum BookmarkChange {
    /// Name an entry (`None`: the head).
    Make { name: String, at: Option<String> },
    /// Give a bookmark another name; it stays on its entry.
    Rename { from: String, to: String },
    /// Remove a bookmark; its entry stays in the log.
    Remove { name: String },
}

impl Command {
    /// True when this would write the package, and so needs the folder to
    /// itself.
    pub fn writes(&self) -> bool {
        matches!(
            self,
            Self::Submit { .. } | Self::Undo { .. } | Self::Redo { .. } | Self::Bookmark(_)
        )
    }
}

/// Lines for the caller to print, and for a commit the receipt the open
/// app's API would have replied with ([`live::receipt`]).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Report {
    pub lines: Vec<String>,
    pub receipt: Option<Value>,
}

impl Report {
    fn one(line: impl Into<String>) -> Self {
        Self {
            lines: vec![line.into()],
            receipt: None,
        }
    }

    fn committed(lines: Vec<String>, done: &live::Committed, world: &LiveWorld) -> Self {
        Self {
            lines,
            receipt: Some(live::receipt(done, world.main_tip(), None)),
        }
    }
}

/// Why a command could not run.
#[derive(Debug)]
pub enum HeadlessError {
    /// An app answers at this folder's endpoint; the URL to send to instead.
    Open { url: String, send_to: String },
    /// The batch was refused, with a reason per problem.
    Refused(Vec<String>),
    /// `verify` found problems.
    Invalid(Vec<String>),
    /// Anything else — unreadable package, bad JSON, git not present.
    Failed(String),
}

impl std::fmt::Display for HeadlessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Open { url, send_to } => write!(
                f,
                "an app has this world open — send it there: POST {url}/{send_to}"
            ),
            Self::Refused(errors) => write!(f, "rejected: {}", errors.join("; ")),
            Self::Invalid(problems) => write!(f, "{}", problems.join("; ")),
            Self::Failed(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for HeadlessError {}

impl From<live::LiveError> for HeadlessError {
    fn from(e: live::LiveError) -> Self {
        Self::Failed(e.to_string())
    }
}

/// The URL of an app that answers for this folder, if one does.
///
/// `None` covers both "no endpoint file" and "a file left behind by an app
/// that died" — the second is removed, because a crash must not lock a world.
pub fn holder(dir: &Path) -> Option<String> {
    let endpoint = dir.join(live::LIVE).join("endpoint.json");
    let bytes = std::fs::read(&endpoint).ok()?;
    let open: Value = serde_json::from_slice(&bytes).ok()?;
    let url = open["url"].as_str().unwrap_or_default().to_string();
    let answers = url
        .trim_start_matches("http://")
        .parse::<std::net::SocketAddr>()
        .ok()
        .and_then(|addr| std::net::TcpStream::connect_timeout(&addr, ANSWER_TIMEOUT).ok())
        .is_some();
    if answers {
        Some(url)
    } else {
        let _ = std::fs::remove_file(&endpoint);
        None
    }
}

/// Write a minimal `manifest.json` when the folder has none.
///
/// The name comes from the folder, with a `.world` suffix dropped, so
/// `harbour.world/` is "harbour".
fn seed_manifest(dir: &Path) -> Result<(), HeadlessError> {
    let manifest = dir.join(live::MANIFEST);
    if manifest.exists() {
        return Ok(());
    }
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "world".into());
    let name = name.strip_suffix(".world").unwrap_or(&name).to_string();
    let seed = serde_json::json!({
        "version": wt::WORLD_SCHEMA_VERSION,
        "meta": {"name": name},
        "entities": [],
    });
    std::fs::create_dir_all(dir).map_err(|e| HeadlessError::Failed(e.to_string()))?;
    std::fs::write(&manifest, openworldformat::package::manifest_text(&seed))
        .map_err(|e| HeadlessError::Failed(format!("{}: {e}", manifest.display())))
}

/// Run `command` against the package in `dir`.
pub fn run(dir: &Path, command: Command) -> Result<Report, HeadlessError> {
    if command.writes()
        && let Some(url) = holder(dir)
    {
        return Err(HeadlessError::Open {
            url,
            send_to: match command {
                Command::Undo { .. } => "undo".into(),
                Command::Redo { .. } => "redo".into(),
                Command::Bookmark(_) => "bookmark".into(),
                _ => "ops".into(),
            },
        });
    }

    match command {
        Command::Init { git } => {
            // The authority opens a package; it does not invent one, and
            // `LiveWorld::open` needs a manifest to fold from. A CLI `init`
            // on an empty folder should still work, so seed the smallest
            // valid world — the schema version, a name from the folder, no
            // entities — and let the authority take it from there. An
            // existing manifest is never touched.
            seed_manifest(dir)?;
            let world = LiveWorld::open(dir)?;
            if git {
                live::init_git(dir).map_err(HeadlessError::from)?;
            }
            Ok(Report::one(format!(
                "{} is live at revision {} ({} entities){}",
                dir.display(),
                world.revision(),
                world.head().len(),
                if world.is_git() { ", in git" } else { "" }
            )))
        }
        Command::Submit {
            batch,
            author,
            message,
            at,
        } => {
            let mut world = LiveWorld::open(dir)?;
            match world.submit_at(at.as_deref(), &batch, &author, message.as_deref()) {
                Ok(done) if done.forked => {
                    let lines = vec![
                        format!(
                            "committed revision {} on a branch: {}",
                            done.revision,
                            live::describe_ops(&done.ops).join(" · ")
                        ),
                        // The id is what continues the branch; main is
                        // untouched, so say so.
                        format!(
                            "its tip is {} (from {}); the head is still revision {}",
                            done.entry.id.as_deref().unwrap_or("?"),
                            done.entry.parent.as_deref().unwrap_or("the base"),
                            world.revision()
                        ),
                    ];
                    Ok(Report::committed(lines, &done, &world))
                }
                Ok(done) => {
                    let line = format!(
                        "committed revision {}: {}",
                        done.revision,
                        live::describe_ops(&done.ops).join(" · ")
                    );
                    Ok(Report::committed(vec![line], &done, &world))
                }
                Err(refused) => Err(HeadlessError::Refused(refused.errors)),
            }
        }
        Command::Bookmark(change) => {
            let mut world = LiveWorld::open(dir)?;
            let done = match &change {
                BookmarkChange::Make { name, at } => world.bookmark(name, at.as_deref()),
                BookmarkChange::Rename { from, to } => world.rename_bookmark(from, to),
                BookmarkChange::Remove { name } => world.remove_bookmark(name),
            }
            .map_err(|refused| HeadlessError::Refused(refused.errors))?;
            Ok(Report {
                lines: vec![bookmark_line(&done)],
                receipt: Some(live::bookmark_receipt(&done)),
            })
        }
        Command::Undo { author, at, own } => take_back(dir, &author, at.as_deref(), own, false),
        Command::Redo { author, at, own } => take_back(dir, &author, at.as_deref(), own, true),
        Command::Log => {
            let world = LiveWorld::open(dir)?;
            Ok(Report {
                receipt: None,
                lines: world
                    .entries()
                    .iter()
                    .map(|entry| {
                        format!(
                            "r{:<3} {:<10} {}",
                            entry.revision,
                            entry.author.name,
                            live::describe_ops(&entry.edit_ops()).join(" · ")
                        )
                    })
                    .collect(),
            })
        }
        Command::Verify => {
            let world = LiveWorld::open(dir)?;
            let problems = world.verify();
            if problems.is_empty() {
                Ok(Report::one(format!(
                    "ok: fold(base, {} entries) == manifest.json, and every placed entity's mesh and texture matches its hash",
                    world.entries().len()
                )))
            } else {
                Err(HeadlessError::Invalid(problems))
            }
        }
        Command::History { rev } => {
            let steps = live::git_history(dir, rev.as_deref())
                .map_err(|e| HeadlessError::Failed(e.to_string()))?;
            Ok(Report {
                receipt: None,
                lines: steps
                    .iter()
                    .map(|s| {
                        format!(
                            "{} {:<10} {:<40} {} entities",
                            &s.commit[..7.min(s.commit.len())],
                            s.author,
                            s.subject,
                            s.manifest.entities.len()
                        )
                    })
                    .collect(),
            })
        }
    }
}

/// What a bookmark change did, in a line.
fn bookmark_line(done: &live::Bookmarked) -> String {
    let at = match done.revision {
        Some(revision) => format!("{} (r{revision})", done.at),
        None => done.at.clone(),
    };
    match (done.result, &done.was) {
        ("renamed", Some(was)) => {
            format!("renamed bookmark \"{was}\" to \"{}\", at {at}", done.name)
        }
        ("removed", _) => format!("removed bookmark \"{}\"; it named {at}", done.name),
        _ => format!("bookmarked {at} as \"{}\"", done.name),
    }
}

/// An undo, or a redo: the newest on the path to `at` (the head's when
/// `None`) — or the author's own newest — taken back by appending its
/// inverse, as the open app's `/undo` and `/redo` do.
fn take_back(
    dir: &Path,
    author: &str,
    at: Option<&str>,
    own: bool,
    redo: bool,
) -> Result<Report, HeadlessError> {
    let scope = if own {
        live::UndoScope::Own
    } else {
        live::UndoScope::Anyone
    };
    let mut world = LiveWorld::open(dir)?;
    let outcome = if redo {
        world.redo_at(at, author, scope)
    } else {
        world.undo_scoped(at, author, scope)
    };
    match outcome {
        Ok(done) => {
            let line = format!(
                "committed revision {}: {}",
                done.revision,
                done.warnings.join(" ")
            );
            Ok(Report::committed(vec![line], &done, &world))
        }
        Err(refused) => Err(HeadlessError::Refused(refused.errors)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn undo(author: &str) -> Command {
        Command::Undo {
            author: author.into(),
            at: None,
            own: false,
        }
    }

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lga-headless-{}-{name}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn init_makes_a_package_out_of_an_empty_folder() {
        let dir = temp("init");
        let report = run(&dir, Command::Init { git: false }).expect("init");
        assert!(report.lines[0].contains("revision 0"), "{:?}", report.lines);
        assert!(dir.join(live::PACKAGE).is_file(), "package.json");
        assert!(dir.join(live::MANIFEST).is_file(), "manifest.json");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_batch_commits_and_shows_up_in_the_log() {
        let dir = temp("submit");
        run(&dir, Command::Init { git: false }).unwrap();

        let batch = json!({"ops": [{"SpawnEntity": {"entity": {"name": "lamp"}}}]});
        let report = run(
            &dir,
            Command::Submit {
                batch,
                author: "test".into(),
                message: Some("hang a lamp".into()),
                at: None,
            },
        )
        .expect("the batch commits");
        assert!(report.lines[0].contains("revision 1"), "{:?}", report.lines);

        let log = run(&dir, Command::Log).expect("log");
        assert_eq!(log.lines.len(), 1);
        assert!(log.lines[0].contains("test"), "{:?}", log.lines);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_unknown_field_is_refused_whole_with_a_reason() {
        let dir = temp("refuse");
        run(&dir, Command::Init { git: false }).unwrap();
        let batch = json!({"ops": [
            {"SpawnEntity": {"entity": {"name": "good"}}},
            {"SpawnEntity": {"entity": {"name": "bad", "colour": "red"}}}
        ]});
        let err = run(
            &dir,
            Command::Submit {
                batch,
                author: "test".into(),
                message: None,
                at: None,
            },
        )
        .expect_err("refused");
        match err {
            HeadlessError::Refused(errors) => {
                assert!(
                    errors.iter().any(|e| e.contains("colour")),
                    "the reason should name the field: {errors:?}"
                );
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
        // Nothing was committed: the valid op in the batch must not apply.
        let log = run(&dir, Command::Log).unwrap();
        assert!(log.lines.is_empty(), "{:?}", log.lines);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn verify_holds_after_a_commit() {
        let dir = temp("verify");
        run(&dir, Command::Init { git: false }).unwrap();
        run(
            &dir,
            Command::Submit {
                batch: json!({"ops": [{"SpawnEntity": {"entity": {"name": "lamp"}}}]}),
                author: "test".into(),
                message: None,
                at: None,
            },
        )
        .unwrap();
        let report = run(&dir, Command::Verify).expect("verify");
        assert!(report.lines[0].starts_with("ok:"), "{:?}", report.lines);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn undo_appends_an_inverse_rather_than_removing_the_entry() {
        let dir = temp("undo");
        run(&dir, Command::Init { git: false }).unwrap();
        run(
            &dir,
            Command::Submit {
                batch: json!({"ops": [{"SpawnEntity": {"entity": {"name": "lamp"}}}]}),
                author: "test".into(),
                message: None,
                at: None,
            },
        )
        .unwrap();
        run(&dir, undo("test")).expect("undo");

        let log = run(&dir, Command::Log).unwrap();
        assert_eq!(log.lines.len(), 2, "the log grew: {:?}", log.lines);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_commit_hands_back_the_receipt_the_open_app_would() {
        let dir = temp("receipt");
        run(&dir, Command::Init { git: false }).unwrap();
        let report = run(
            &dir,
            Command::Submit {
                batch: json!({"ops": [{"SpawnEntity": {"entity": {"name": "lamp"}}}]}),
                author: "test".into(),
                message: Some("hang a lamp".into()),
                at: None,
            },
        )
        .unwrap();
        let receipt = report.receipt.expect("a commit has a receipt");
        assert_eq!(receipt["result"], "committed");
        assert_eq!(receipt["revision"], 1);
        assert_eq!(receipt["branch"], false);
        // The head is the entry just written, and the spawn is named.
        assert_eq!(receipt["head"], receipt["id"], "{receipt}");
        assert!(receipt["spawned"]["lamp"].is_u64(), "{receipt}");
        assert!(
            receipt["changes"][0].as_str().unwrap().contains("lamp"),
            "{receipt}"
        );
        // Reads have none.
        assert!(run(&dir, Command::Log).unwrap().receipt.is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn redo_takes_an_undo_back_and_own_undo_skips_others() {
        let dir = temp("redo");
        run(&dir, Command::Init { git: false }).unwrap();
        for (author, name) in [("ann", "lamp"), ("bo", "bench")] {
            run(
                &dir,
                Command::Submit {
                    batch: json!([{"SpawnEntity": {"entity": {"name": name}}}]),
                    author: author.into(),
                    message: None,
                    at: None,
                },
            )
            .unwrap();
        }
        // Ann's own undo takes back her lamp, past Bo's newer bench.
        let undone = run(
            &dir,
            Command::Undo {
                author: "ann".into(),
                at: None,
                own: true,
            },
        )
        .expect("ann's own undo");
        let receipt = undone.receipt.unwrap();
        assert_eq!(
            receipt["warnings"],
            json!(["undid revision 1"]),
            "{receipt}"
        );
        assert_eq!(receipt["changes"], json!(["delete #1"]), "{receipt}");

        let redone = run(
            &dir,
            Command::Redo {
                author: "ann".into(),
                at: None,
                own: true,
            },
        )
        .expect("redo");
        let receipt = redone.receipt.unwrap();
        assert_eq!(receipt["revision"], 4, "{receipt}");
        assert!(receipt["changes"].to_string().contains("lamp"), "{receipt}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The package's head as a closed command reads it, without the id
    /// floor (ids are never reused, so an undo does not lower it).
    fn head_state(dir: &Path) -> Value {
        let world = LiveWorld::open(dir).unwrap();
        let mut state = serde_json::to_value(world.head().to_manifest()).unwrap();
        state.as_object_mut().unwrap().remove("next_entity_id");
        state
    }

    fn redo(author: &str) -> Command {
        Command::Redo {
            author: author.into(),
            at: None,
            own: false,
        }
    }

    #[test]
    fn a_take_on_a_rig_undoes_and_redoes_whole() {
        // A camera, then one batch that spawns a rig with a track, moves the
        // camera under it and gives it a track and a new lens: undo gives
        // back the camera as it was, block and all, and redo the take.
        let dir = temp("take");
        run(&dir, Command::Init { git: false }).unwrap();
        submit(
            &dir,
            json!([{"SpawnEntity": {"entity": {"name": "HAND",
                "transform": {"position": [0.0, 1.6, 4.0]},
                "ext-cinematography": {"camera": {"focal_length_mm": 50.0},
                    "aim": [0.0, 1.0, 0.0]}}}}]),
        )
        .unwrap();
        let before = head_state(&dir);
        let channel = |to: [f64; 3]| {
            json!({"clip": {"start_s": 0.0, "end_s": 4.0}, "channels": {"rotation": [
                {"time_s": 0.0, "value": [0.0, 0.0, 0.0]}, {"time_s": 4.0, "value": to}]}})
        };
        submit(
            &dir,
            json!([
                {"SpawnEntity": {"entity": {"name": "HAND-rig",
                    "transform": {"position": [0.0, 1.6, 4.0]},
                    "ext-cinematography": {"track": channel([0.0, 60.0, 0.0])}}}},
                {"ModifyEntity": {"id": "HAND", "patch": {"parent": "HAND-rig",
                    "transform": {"position": [0.0, 0.0, 0.0]},
                    "ext-cinematography": {"camera": {"focal_length_mm": 35.0},
                        "track": channel([-10.0, 0.0, 0.0])}}}}
            ]),
        )
        .unwrap();
        let taken = head_state(&dir);
        assert_ne!(taken, before);

        run(&dir, undo("test")).expect("undo");
        assert_eq!(head_state(&dir), before, "the undo left part of the take");
        run(&dir, redo("test")).expect("redo");
        assert_eq!(
            head_state(&dir),
            taken,
            "the redo did not give the take back"
        );
        run(&dir, undo("test")).expect("undo the redo");
        assert_eq!(head_state(&dir), before);
        assert!(LiveWorld::open(&dir).unwrap().verify().is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn only_writes_need_the_folder_to_themselves() {
        assert!(
            Command::Submit {
                batch: json!([]),
                author: "a".into(),
                message: None,
                at: None,
            }
            .writes()
        );
        assert!(undo("a").writes());
        assert!(
            Command::Redo {
                author: "a".into(),
                at: None,
                own: false
            }
            .writes()
        );
        for read_only in [
            Command::Log,
            Command::Verify,
            Command::Init { git: false },
            Command::History { rev: None },
        ] {
            assert!(!read_only.writes(), "{read_only:?} should not be a write");
        }
    }

    /// One of the tracked-dolly scene's batches (`tests/tracked-dolly.json`).
    fn tracked(batch: &str) -> Value {
        let scene: Value =
            serde_json::from_str(include_str!("../tests/tracked-dolly.json")).unwrap();
        scene[batch].clone()
    }

    fn submit(dir: &Path, batch: Value) -> Result<Report, HeadlessError> {
        run(
            dir,
            Command::Submit {
                batch,
                author: "test".into(),
                message: None,
                at: None,
            },
        )
    }

    /// The lint of the package nothing holds, at 0, 2 and 4 seconds: from
    /// `manifest.json` as a file, which is what `localgpt world lint` reads.
    fn closed_lint(dir: &Path) -> [Value; 3] {
        let text = std::fs::read_to_string(dir.join(live::MANIFEST)).unwrap();
        let world: Value = serde_json::from_str(&text).unwrap();
        [0.0, 2.0, 4.0].map(|time| {
            crate::lint::lint_json_at(&world, Some(time))
                .unwrap()
                .to_json()
        })
    }

    fn package_bytes(dir: &Path) -> [Vec<u8>; 3] {
        [live::MANIFEST, live::LOG, live::PACKAGE]
            .map(|file| std::fs::read(dir.join(file)).unwrap())
    }

    #[test]
    fn a_keyed_world_is_the_same_numbers_closed_and_a_bad_key_refuses_its_batch_whole() {
        let dir = temp("tracks");
        run(&dir, Command::Init { git: false }).unwrap();

        // Staged by spawns alone: five names, and every reference an id.
        let staged = submit(&dir, tracked("stage")).unwrap().receipt.unwrap();
        assert_eq!(staged["revision"], 1, "{staged}");
        let spawned = staged["spawned"].as_object().unwrap().clone();
        assert_eq!(spawned.len(), 5, "{staged}");
        let (actor, head) = (&spawned["actor"], &spawned["actor.head"]);
        let world = LiveWorld::open(&dir).unwrap();
        let entity = |name: &str| {
            let entity = world.head().get_by_name(name);
            serde_json::to_value(entity.unwrap_or_else(|| panic!("no {name}"))).unwrap()
        };
        assert_eq!(&entity("actor.head")["parent"], actor);
        assert_eq!(&entity("actor.body")["parent"], actor);
        let camera = &entity("dolly")["ext-cinematography"]["camera"];
        assert_eq!(&camera["aim_entity"], head, "{camera}");
        assert_eq!(&camera["focus_entity"], head, "{camera}");
        // In the log too: a committed op carries ids, never names.
        let logged = serde_json::to_value(world.entries()).unwrap().to_string();
        for field in ["aim_entity", "focus_entity"] {
            assert!(logged.contains(&format!("\"{field}\":{head}")), "{logged}");
        }
        assert!(logged.contains(&format!("\"parent\":{actor}")), "{logged}");
        drop(world);

        // Keyed by patches alone: the tracks are in the world, as written,
        // and the dolly's camera and shot came through the patch that
        // replaced its block.
        let keyed = submit(&dir, tracked("keys")).unwrap().receipt.unwrap();
        assert_eq!(keyed["revision"], 2, "{keyed}");
        let world = LiveWorld::open(&dir).unwrap();
        let entity = |name: &str| serde_json::to_value(world.head().get_by_name(name)).unwrap();
        let track = &entity("actor")["ext-cinematography"]["track"];
        assert_eq!(
            track,
            &tracked("keys")["ops"][0]["ModifyEntity"]["patch"]["ext-cinematography"]["track"]
        );
        let dolly = &entity("dolly")["ext-cinematography"];
        assert_eq!(dolly["camera"]["focal_length_mm"], 35, "{dolly}");
        assert_eq!(dolly["shot"]["description"], "Tracked dolly", "{dolly}");
        assert_eq!(
            dolly["track"]["channels"]["translation"][1]["value"],
            json!([2, 2, 6])
        );
        // Nothing was baked into behaviors to make it move.
        assert!(
            world
                .head_manifest()
                .entities
                .iter()
                .all(|e| e.behaviors.is_empty())
        );
        drop(world);

        // No app holds the folder, and the numbers are the scene's own
        // (its `what` works them out).
        let before = closed_lint(&dir);
        let focus = 40.16_f64.sqrt();
        for (report, x) in before.iter().zip([0.0, 2.0, 4.0]) {
            let pose = |name: &str| {
                let poses = report["poses"].as_array().unwrap();
                poses.iter().find(|pose| pose["name"] == name).unwrap()
            };
            let near = |value: &Value, expected: [f64; 3]| {
                for axis in 0..3 {
                    let got = value[axis].as_f64().unwrap();
                    assert!(
                        (got - expected[axis]).abs() <= 1e-6,
                        "{value} is not {expected:?}"
                    );
                }
            };
            assert_eq!(report["time_s"], x);
            near(&pose("actor")["local"]["position"], [x, 0.0, 0.0]);
            near(
                &pose("actor")["local"]["rotation_degrees"],
                [0.0, x * 45.0, 0.0],
            );
            near(&pose("actor")["local"]["scale"], [1.0; 3]);
            near(&pose("actor.head")["origin"], [x, 1.6, 0.0]);
            near(&pose("dolly")["origin"], [x - 2.0, 2.0, 6.0]);
            let shot = &report["shots"][0];
            assert_eq!(shot["aims_at"], "actor.head");
            near(&shot["position"], [x - 2.0, 2.0, 6.0]);
            let distance = shot["focus_distance_m"].as_f64().unwrap();
            assert!((distance - focus).abs() <= 1e-6, "{distance}");
        }
        // The authority's own fold says the same, to the last digit.
        let world = LiveWorld::open(&dir).unwrap();
        for (report, time) in before.iter().zip([0.0, 2.0, 4.0]) {
            let folded = crate::lint::lint_at(world.head_manifest(), Some(time)).unwrap();
            assert_eq!(&folded.to_json(), report);
        }
        drop(world);
        let verified = run(&dir, Command::Verify).expect("the keyed package verifies");
        assert!(
            verified.lines[0].starts_with("ok: fold(base, 2 entries)"),
            "{:?}",
            verified.lines
        );

        // A right op beside a track with two keys at one time: refused
        // whole, naming the op and the key, and the folder is as it was.
        let files = package_bytes(&dir);
        let refused = match submit(&dir, tracked("refused")) {
            Err(HeadlessError::Refused(errors)) => errors,
            other => panic!("expected a refusal, got {other:?}"),
        };
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert!(refused[0].starts_with("op 1: "), "{refused:?}");
        assert!(
            refused[0].contains("/ext-cinematography/track/channels/translation/1/time_s"),
            "{refused:?}"
        );
        assert_eq!(package_bytes(&dir), files, "a refused batch writes nothing");
        let world = LiveWorld::open(&dir).unwrap();
        assert_eq!(world.revision(), 2);
        let ground = world.head().get_by_name("ground").unwrap();
        assert_eq!(
            ground.material.as_ref().unwrap().color,
            [0.25, 0.28, 0.32, 1.0]
        );
        drop(world);
        run(&dir, Command::Verify).expect("and it still verifies");

        // Asked again, after all of that: the same numbers, exactly.
        assert_eq!(closed_lint(&dir), before);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_stale_endpoint_does_not_lock_the_world() {
        // An app that was killed leaves endpoint.json behind. If the file
        // alone were taken as "open", the world would be unwritable forever.
        let dir = temp("stale");
        run(&dir, Command::Init { git: false }).unwrap();
        let live_dir = dir.join(live::LIVE);
        std::fs::create_dir_all(&live_dir).unwrap();
        // Port 1 on loopback: nothing listens there.
        std::fs::write(
            live_dir.join("endpoint.json"),
            br#"{"url": "http://127.0.0.1:1", "token": "x"}"#,
        )
        .unwrap();

        assert!(holder(&dir).is_none(), "a dead endpoint is not a holder");
        assert!(
            !live_dir.join("endpoint.json").exists(),
            "and it is cleaned up"
        );
        run(
            &dir,
            Command::Submit {
                batch: json!({"ops": [{"SpawnEntity": {"entity": {"name": "lamp"}}}]}),
                author: "test".into(),
                message: None,
                at: None,
            },
        )
        .expect("writing works once the stale endpoint is gone");
        std::fs::remove_dir_all(&dir).ok();
    }
}
