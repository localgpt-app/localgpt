//! CLI subcommand: `localgpt world` — the `.world` package's command line.
//!
//! A world is a folder: a manifest, an append-only log of the batches that
//! built it, hashed assets, and a guide an agent reads before changing it.
//! These commands change it and read it, whoever holds it:
//!
//! - **An app has it open** — something answers at the folder's endpoint —
//!   and every command is a call to that app's API ([`super::world_api`]):
//!   the app is the authority, so it commits, and what only a window knows
//!   (what is on screen, the selection, a screenshot, a batch waiting for
//!   review) comes from it. The CLI never opens the package then: opening
//!   one is what an authority does, and one authority at a time is the rule
//!   the live-editing design rests on.
//! - **Nothing has it open**, and the commands are the authority:
//!   [`localgpt_world_agent::headless`], shared with the `live` example,
//!   because `LiveWorld` is the one authority and a second implementation of
//!   commit is the drift this workspace has paid for before.
//!
//! Both hand back the same receipt for a commit, so a command prints the
//! same lines whoever made it. This is what an agent runs instead of the
//! API: no token in a command line, no JSON quoted for a shell, short lines
//! unless `--json`, and one prefix to allow.
//!
//! The folder is the first argument when it's given — a first argument that
//! isn't a world is the command's own; else `$LOCALGPT_WORLD_DIR`, which an
//! agent's tab in the app has; else the folder the shell is in, or the
//! nearest one above it that is a world.

use std::collections::{BTreeSet, HashMap};
use std::io::{IsTerminal as _, Read as _};
use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow, bail};
use clap::{Args, Subcommand};
use localgpt_world_agent::agent_env::{AUTHOR_ENV, WORLD_DIR_ENV};
use localgpt_world_agent::headless::{self, Command as WorldCommand, HeadlessError};
use localgpt_world_agent::live::{self, LiveWorld};
use localgpt_world_agent::{find, inventory, lint, next, shots};
use localgpt_world_editor::{Editor, History, counts};
use serde_json::{Value, json};

use super::world_api::{Answer, Api};
use super::world_link;

#[derive(Subcommand)]
pub enum WorldCommands {
    /// Open a folder as a world package, creating one if it isn't yet
    Init {
        /// The world folder
        dir: PathBuf,
        /// Also make it a git repository, so every batch is a commit
        #[arg(long)]
        git: bool,
    },
    /// Commit a batch of edit ops — whole, or not at all
    ///
    /// The batch is JSON, `[op, …]` or `{"ops": [op, …]}`: given inline, as a
    /// file, or on stdin (`-`, the default), where a heredoc spares it the
    /// shell's quoting. The world's AGENTS.md describes the ops.
    Submit {
        /// The world folder; else $LOCALGPT_WORLD_DIR, else the one you're in
        dir: Option<PathBuf>,
        /// The batch: JSON, a file holding it, or `-` for stdin
        batch: Option<String>,
        /// Who the batch is by
        #[arg(long, env = AUTHOR_ENV, default_value = "cli")]
        author: String,
        /// What the batch is for — a commit message
        #[arg(long, short)]
        message: Option<String>,
        /// The entry to build on (an id from `log` or `tips`) instead of the
        /// head. An earlier entry starts a branch; the head stays where it is
        #[arg(long)]
        at: Option<String>,
        /// The revision you read the world at: if it has moved since, the
        /// batch is refused, naming both
        #[arg(long, value_name = "REVISION")]
        expected_revision: Option<u64>,
        #[command(flatten)]
        out: Out,
    },
    /// Take back the newest edit, by appending its inverse
    Undo {
        /// The world folder; else $LOCALGPT_WORLD_DIR, else the one you're in
        dir: Option<PathBuf>,
        #[command(flatten)]
        take_back: TakeBack,
        #[command(flatten)]
        out: Out,
    },
    /// Take the newest undo back, by appending its inverse
    Redo {
        /// The world folder; else $LOCALGPT_WORLD_DIR, else the one you're in
        dir: Option<PathBuf>,
        #[command(flatten)]
        take_back: TakeBack,
        #[command(flatten)]
        out: Out,
    },
    /// Every committed batch, oldest first, with ids — the head marked
    Log {
        /// The world folder; else $LOCALGPT_WORLD_DIR, else the one you're in
        dir: Option<PathBuf>,
        /// Only the newest N entries
        #[arg(long, value_name = "N")]
        last: Option<usize>,
        #[command(flatten)]
        out: Out,
    },
    /// Every branch end in the history — what a branch rail would draw
    Tips {
        /// The world folder; else $LOCALGPT_WORLD_DIR, else the one you're in
        dir: Option<PathBuf>,
        #[command(flatten)]
        out: Out,
    },
    /// The world at an entry, a line per entity (`get` for its fields)
    ///
    /// With --grouped, the entities grouped by what the package says they
    /// are, as the app's outliner groups them: each group's count and size,
    /// then its members' lines beneath it. With --json too, the groups as
    /// JSON instead of the manifest.
    Show {
        /// The world folder; else $LOCALGPT_WORLD_DIR, else the one you're in
        dir: Option<PathBuf>,
        /// The entry: an id, `head` (the default), `current` (what the
        /// window shows) or `base`
        #[arg(long, value_name = "ENTRY")]
        at: Option<String>,
        /// Group the entities: a line a group with its count and size, its
        /// members beneath
        #[arg(long)]
        grouped: bool,
        /// The entry a bookmark names, by the bookmark's name (`log` lists
        /// them)
        #[arg(long, value_name = "NAME", conflicts_with = "at")]
        bookmark: Option<String>,
        #[command(flatten)]
        out: Out,
    },
    /// Entities by name or id, as the world holds them: what a patch changes
    ///
    /// One JSON object a line, without the fields an entity hasn't (null).
    /// The world folder may come first.
    Get {
        /// Names, or ids as `#12`
        #[arg(required = true, value_name = "ENTITY")]
        names: Vec<String>,
        /// The entry: an id, `head` (the default), `current` or `base`
        #[arg(long, value_name = "ENTRY")]
        at: Option<String>,
    },
    /// Check that the fold still equals the head, and the placed entities' meshes and textures their hashes
    Verify {
        /// The world folder; else $LOCALGPT_WORLD_DIR, else the one you're in
        dir: Option<PathBuf>,
        #[command(flatten)]
        out: Out,
    },
    /// What each camera sees, in numbers, and what is probably a mistake
    ///
    /// A line per camera — what is in its frame and how much of the frame
    /// each thing fills — then a line per finding with a hint under it: a
    /// camera inside a wall, a subject behind something, a shot and its
    /// reverse across the line, a figure sunk into the floor, a trigger this
    /// app keeps and never runs. Arithmetic over the document: no window, no
    /// renderer, no app needed.
    Lint {
        /// The world folder; else $LOCALGPT_WORLD_DIR, else the one you're in
        dir: Option<PathBuf>,
        /// The entry: an id, `head` (the default), `current` (what the
        /// window shows) or `base`
        #[arg(long, value_name = "ENTRY")]
        at: Option<String>,
        /// Lint the world at this second (zero or more): each entity's track,
        /// then its behaviors; with --json, adds every pose and each
        /// camera's view
        #[arg(long, value_name = "SECONDS", allow_hyphen_values = true)]
        time_s: Option<f64>,
        /// Exit 1 when anything is a warning (notes never fail)
        #[arg(long)]
        strict: bool,
        #[command(flatten)]
        out: Out,
    },
    /// Which entities a phrase means: "the red chair on the left"
    ///
    /// Names, shape and colour words, sides and distance, height and size,
    /// counts, ordinals, lists and "except" — resolved by rule. When the
    /// phrase could mean several it asks which, and exits 1 without a
    /// guess. Left and right are the person's, when the app has the world
    /// open; else the world's opening view. The world folder may come first.
    Find {
        /// The phrase
        #[arg(required = true, value_name = "PHRASE")]
        phrase: Vec<String>,
        /// Read left, right, front and back through this camera entity
        /// instead: its name, or its id as `#5` (quote it in a shell:
        /// `'#5'`); a bare number that is no entity's name is read as an id
        #[arg(long, value_name = "ENTITY")]
        camera: Option<String>,
        /// The entry: an id, `current` (the default: what the window
        /// shows), `head` or `base`
        #[arg(long, value_name = "ENTRY")]
        at: Option<String>,
        #[command(flatten)]
        out: Out,
    },
    /// The world as a link that opens in a browser, with nothing uploaded
    ///
    /// The whole manifest rides in the link's fragment, which a browser
    /// never sends to a server. A world that needs files (meshes, textures,
    /// a recording) is refused: publish its package instead.
    Link {
        /// The world folder; else $LOCALGPT_WORLD_DIR, else the one you're in
        dir: Option<PathBuf>,
        /// The entry: an id, `head` (the default), `current` or `base`
        #[arg(long, value_name = "ENTRY")]
        at: Option<String>,
        /// The viewer page the link opens, when it is not localgpt.world's
        #[arg(long, value_name = "URL")]
        viewer: Option<String>,
        #[command(flatten)]
        out: Out,
    },
    /// Render the open app's view, or a moment through a camera, and print
    /// the picture's path
    ///
    /// Nothing is committed, and the playhead, the shot on screen and the
    /// person's camera stay where they were.
    Screenshot {
        /// The world folder; else $LOCALGPT_WORLD_DIR, else the one you're in
        dir: Option<PathBuf>,
        /// Draw the world at this second (zero or more), without moving the
        /// playhead; alone, from where the person's camera stands
        #[arg(long, value_name = "SECONDS", allow_hyphen_values = true)]
        time_s: Option<f64>,
        /// Look through this camera entity: its name, or its id as `#5`
        /// (quote it in a shell: `'#5'`); a bare number that is no entity's
        /// name is read as an id. Alone, at the playhead's second
        #[arg(long, value_name = "ENTITY")]
        camera: Option<String>,
        #[command(flatten)]
        out: Out,
    },
    /// What the person has selected in the open app — what "this" means
    Selection {
        /// The world folder; else $LOCALGPT_WORLD_DIR, else the one you're in
        dir: Option<PathBuf>,
        #[command(flatten)]
        out: Out,
    },
    /// Show an entry in the open app's window; nothing is written
    Goto {
        /// The world folder; else $LOCALGPT_WORLD_DIR, else the one you're in
        dir: Option<PathBuf>,
        /// The entry: an id from `log` or `tips`, `head`, or `base`
        tip: Option<String>,
        /// Or the entry a bookmark names, by the bookmark's name
        #[arg(long, value_name = "NAME")]
        bookmark: Option<String>,
        #[command(flatten)]
        out: Out,
    },
    /// Name a version: a bookmark stays on its entry while the head moves
    ///
    /// Written to package.json alone, never the log. `goto --bookmark` and
    /// `show --bookmark` go to it by name; `log` lists it beside its entry.
    /// The world folder may come first; a name that is also a world folder
    /// needs the world's folder before it (`localgpt world bookmark <dir>
    /// <name>`, with `.` as `<dir>` when you are in the world's own folder).
    Bookmark {
        /// [folder] and the bookmark's name; the folder alone with --rename
        /// or --remove
        #[arg(value_name = "NAME", num_args = 0..=2)]
        words: Vec<String>,
        /// The entry to name: an id from `log`, `head` (the default) or
        /// `current` (what the window shows)
        #[arg(long, value_name = "ENTRY")]
        at: Option<String>,
        /// Give a bookmark another name; it stays on its entry
        #[arg(long, num_args = 2, value_names = ["OLD", "NEW"], conflicts_with_all = ["at", "remove"])]
        rename: Option<Vec<String>>,
        /// Remove a bookmark; its entry stays in the log
        #[arg(long, value_name = "NAME", conflicts_with = "at")]
        remove: Option<String>,
        #[command(flatten)]
        out: Out,
    },
    /// The batches sent while review is on in the open app, and what became of them
    Proposals {
        /// The world folder; else $LOCALGPT_WORLD_DIR, else the one you're in
        dir: Option<PathBuf>,
        #[command(flatten)]
        out: Out,
    },
    /// Dialogue shots worked out from where two people stand: coverage, or
    /// a reverse
    ///
    /// Prints a proposed batch of ordinary SpawnEntity ops, ready for
    /// `localgpt world submit DIR -`; `--submit` commits it the way `submit`
    /// does. Every camera stands on one side of the line between the two.
    /// Arithmetic over the document: nothing is rendered.
    Shots {
        #[command(subcommand)]
        kind: ShotsCommand,
    },
    /// A world from an idea: a seed file, a share code or a number
    ///
    /// Settings and a small program become a whole place, the same one every
    /// time: land, buildings, plants, light and sound, committed as one entry.
    /// `localgpt world seed guide` says how to write one.
    Seed {
        #[command(subcommand)]
        command: super::world_seed::SeedCommands,
    },
    /// Serve the open world's tools to any MCP agent (stdio)
    Mcp {
        /// The world folder; else $LOCALGPT_WORLD_DIR, else the one you're in
        dir: Option<PathBuf>,
    },
    /// The git history, when the world is in git
    History {
        /// The world folder; else $LOCALGPT_WORLD_DIR, else the one you're in
        dir: Option<PathBuf>,
        /// A branch or revision to walk instead of the current one
        rev: Option<String>,
    },
}

/// What `localgpt world shots` works out.
#[derive(Subcommand)]
pub enum ShotsCommand {
    /// Five shots of two people talking: a 24 mm master, an over-the-shoulder
    /// on each, a single on each
    ///
    /// Named with the five letters after the scene's highest in use, ordered
    /// after its highest order. A subject with a child `<name>.head` is aimed
    /// at by its head. The cameras stand on the side of the line that
    /// `--side`'s camera stands on, else the scene's first shot on either
    /// figure, else the right of A looking at B.
    #[command(
        override_usage = "localgpt world shots coverage [DIR] <A> <B> --scene <SCENE> --in <SECONDS> --out <SECONDS> [OPTIONS]"
    )]
    Coverage {
        /// The world folder (optional), then the two subjects: names, or ids
        /// as `#5`
        #[arg(required = true, num_args = 2..=3, value_name = "SUBJECT")]
        subjects: Vec<String>,
        /// The scene the shots are of, and named after: letters and digits
        #[arg(long)]
        scene: String,
        /// When the shots start, in seconds
        #[arg(long = "in", value_name = "SECONDS", allow_hyphen_values = true)]
        in_s: f64,
        /// When they end, in seconds
        #[arg(long = "out", value_name = "SECONDS", allow_hyphen_values = true)]
        out_s: f64,
        /// Stand on this camera's side of the line
        #[arg(long, value_name = "CAMERA")]
        side: Option<String>,
        /// Read where the subjects stand at this second (zero or more), not at
        /// --in
        #[arg(long, value_name = "SECONDS", allow_hyphen_values = true)]
        time_s: Option<f64>,
        #[command(flatten)]
        commit: ShotsCommit,
    },
    /// The reverse of a shot: its camera mirrored across the line, on the
    /// partner, on the same side
    ///
    /// The shot must aim at an entity, carry a shot, and have neither a
    /// parent nor a track. A camera of the scene already standing there on
    /// the partner is refused, by name. It stands as high above the partner
    /// as the shot stands above its subject.
    #[command(override_usage = "localgpt world shots reverse [DIR] <CAMERA> [OPTIONS]")]
    Reverse {
        /// The world folder (optional), then the shot camera: its name, or its
        /// id as `#5`
        #[arg(required = true, num_args = 1..=2, value_name = "CAMERA")]
        camera: Vec<String>,
        /// Whom the reverse looks at; else the one subject of another figure
        /// the scene's other shots aim at
        #[arg(long, value_name = "ENTITY")]
        partner: Option<String>,
        #[command(flatten)]
        commit: ShotsCommit,
    },
}

/// Where the shot helpers read, and whether they commit.
#[derive(Args)]
pub struct ShotsCommit {
    /// The entry to read, and with --submit to commit at: an id, `head` (the
    /// default), `current` or `base`
    #[arg(long, value_name = "ENTRY")]
    at: Option<String>,
    /// Commit the batch, as `submit` does, and print the receipt
    #[arg(long)]
    submit: bool,
    /// Print the batch with the subjects, the side and the line; with
    /// --submit, the receipt as JSON
    #[arg(long)]
    json: bool,
}

impl ShotsCommit {
    fn out(&self) -> Out {
        Out { json: self.json }
    }
}

/// What `undo` and `redo` take back.
#[derive(Args)]
pub struct TakeBack {
    /// Who is taking it back
    #[arg(long, env = AUTHOR_ENV, default_value = "cli")]
    author: String,
    /// On the path to this entry instead of the head's; off main it is a
    /// branch commit, and the head stays
    #[arg(long)]
    at: Option<String>,
    /// The author's own newest, skipping others'
    #[arg(long)]
    own: bool,
}

#[derive(Args, Clone, Copy, Default)]
pub struct Out {
    /// Print the reply as JSON, the shape the open app's API gives
    #[arg(long)]
    pub(super) json: bool,
}

/// Run a `localgpt world` subcommand.
pub async fn run(command: WorldCommands) -> Result<()> {
    // The shim serves the open app's tools for as long as the agent runs.
    if let WorldCommands::Mcp { dir } = command {
        return crate::cli::world_mcp::run(dir).await;
    }
    let said = say(command).await?;
    for line in &said.out {
        println!("{line}");
    }
    for line in &said.err {
        eprintln!("{line}");
    }
    // A refusal is the agent-facing contract — a reason per problem, so
    // whatever sent the batch can correct itself — and an exit code, so a
    // script notices. Not an anyhow chain.
    if said.failed {
        std::process::exit(1);
    }
    Ok(())
}

/// What a command prints, and whether it failed: a refusal or a problem
/// goes to stderr and the exit is non-zero.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Said {
    pub(super) out: Vec<String>,
    pub(super) err: Vec<String>,
    pub(super) failed: bool,
}

impl Said {
    pub(super) fn out(out: Vec<String>) -> Self {
        Self {
            out,
            ..Self::default()
        }
    }

    pub(super) fn failed(err: Vec<String>) -> Self {
        Self {
            err,
            failed: true,
            ..Self::default()
        }
    }

    /// A reply as JSON on stdout — a refusal's too, so a reader parses one
    /// stream — failing when it is one.
    pub(super) fn json(value: &Value, failed: bool) -> Self {
        Self {
            out: vec![value.to_string()],
            err: Vec::new(),
            failed,
        }
    }
}

async fn say(command: WorldCommands) -> Result<Said> {
    use WorldCommands as C;
    Ok(match command {
        C::Mcp { .. } => unreachable!("served by run"),
        C::Seed { command } => super::world_seed::say(command).await?,
        C::Init { dir, git } => match Api::holding(&dir) {
            // Opening the package is the authority's; it has one.
            Some(api) => Said::out(vec![format!(
                "{} is live already, open in an app at {}",
                dir.display(),
                api.url
            )]),
            None => headless_said(&dir, WorldCommand::Init { git })?,
        },
        C::History { dir, rev } => {
            // Git's history, read from git: no authority is opened.
            let (dir, rev) = folder_first(dir, rev);
            headless_said(&world_dir(dir)?, WorldCommand::History { rev })?
        }
        C::Submit {
            dir,
            batch,
            author,
            message,
            at,
            expected_revision,
            out,
        } => {
            let (dir, batch) = folder_first(dir, batch);
            let dir = world_dir(dir)?;
            let batch = read_batch(batch.as_deref().unwrap_or("-"))?;
            let batch = envelope(batch, &author, message, at, expected_revision)?;
            submitted(&dir, batch, author, out).await?
        }
        C::Shots { kind } => {
            let (dir, ask, commit) = shots_asked(kind);
            let dir = world_dir(dir)?;
            let proposal = match proposed(&dir, &ask, commit.at.as_deref()).await? {
                Ok(proposal) => proposal,
                // One line, exit 1: the reason, for whatever asked to fix.
                Err(reason) => return Ok(Said::failed(vec![reason])),
            };
            if !commit.submit {
                let printed = if commit.json {
                    proposal.to_json()
                } else {
                    proposal.batch()
                };
                return Ok(Said::out(vec![printed.to_string()]));
            }
            let author = std::env::var(AUTHOR_ENV)
                .ok()
                .filter(|author| !author.is_empty())
                .unwrap_or_else(|| "cli".to_string());
            let out = commit.out();
            let batch = envelope(proposal.batch(), &author, None, commit.at, None)?;
            submitted(&dir, batch, author, out).await?
        }
        C::Undo {
            dir,
            take_back,
            out,
        } => take_back_said(&world_dir(dir)?, take_back, false, out).await?,
        C::Redo {
            dir,
            take_back,
            out,
        } => take_back_said(&world_dir(dir)?, take_back, true, out).await?,
        C::Log { dir, last, out } => {
            let dir = world_dir(dir)?;
            let log = match Api::holding(&dir) {
                Some(api) => match api.get("/log", &[]).await? {
                    answer if answer.ok() => answer.body,
                    answer => return Ok(answered(answer, out, |_| Vec::new())),
                },
                None => offline_log(&dir)?,
            };
            if out.json {
                Said::json(&log, false)
            } else {
                Said::out(log_lines(&log, last))
            }
        }
        C::Tips { dir, out } => {
            let dir = world_dir(dir)?;
            let (tips, log) = match Api::holding(&dir) {
                Some(api) => {
                    let tips = api.get("/tips", &[]).await?;
                    if !tips.ok() {
                        return Ok(answered(tips, out, |_| Vec::new()));
                    }
                    // The revisions are the log's: a tip is named by its id.
                    (tips.body, api.get("/log", &[]).await?.body)
                }
                None => (offline_tips(&dir)?, offline_log(&dir)?),
            };
            if out.json {
                Said::json(&tips, false)
            } else {
                Said::out(tips_lines(&tips, &log))
            }
        }
        C::Show {
            dir,
            at,
            grouped,
            bookmark,
            out,
        } => {
            let dir = world_dir(dir)?;
            let at = match bookmark {
                Some(name) => Some(bookmark_entry(&dir, &name).await?),
                None => at,
            };
            Said::out(shown(&dir, at.as_deref(), grouped, out.json).await?)
        }
        C::Get { names, at } => {
            // The world folder first, when it's given: a first name that is
            // a world, with names after it.
            let mut names = names;
            let dir = (names.len() > 1 && live::is_package(Path::new(&names[0])))
                .then(|| PathBuf::from(names.remove(0)));
            let (world, which) = world_at(&world_dir(dir)?, at.as_deref()).await?;
            picked(&world, &names, &which)
        }
        C::Verify { dir, out } => {
            let dir = world_dir(dir)?;
            match Api::holding(&dir) {
                Some(api) => {
                    let answer = api.get("/verify", &[]).await?;
                    let ok = answer.body["ok"] == true;
                    if out.json {
                        Said::json(&answer.body, !ok)
                    } else if ok {
                        Said::out(vec![
                            "ok: the open app's fold equals manifest.json, and every placed entity's mesh and texture matches its hash"
                                .into(),
                        ])
                    } else {
                        Said::failed(refusal_lines(&answer.body))
                    }
                }
                None => match headless::run(&dir, WorldCommand::Verify) {
                    Ok(_) if out.json => Said::json(&json!({"ok": true, "problems": []}), false),
                    Ok(report) => Said::out(report.lines),
                    Err(e) => refused(e, out)?,
                },
            }
        }
        C::Lint {
            dir,
            at,
            time_s,
            strict,
            out,
        } => {
            let time_s = checked_time(time_s)?;
            let report = lint_report(&world_dir(dir)?, at.as_deref(), time_s).await?;
            let failed = strict && report.warnings() > 0;
            if out.json {
                Said::json(&report.to_json(), failed)
            } else {
                Said {
                    out: report.lines(),
                    err: Vec::new(),
                    failed,
                }
            }
        }
        C::Find {
            phrase,
            camera,
            at,
            out,
        } => {
            // The world folder first, when it's given, as for `get`.
            let mut phrase = phrase;
            let dir = (phrase.len() > 1 && live::is_package(Path::new(&phrase[0])))
                .then(|| PathBuf::from(phrase.remove(0)));
            let found = found(
                &world_dir(dir)?,
                &phrase.join(" "),
                camera.as_deref(),
                at.as_deref(),
            )
            .await?;
            // A phrase that picked nothing out — nothing fits, or several
            // do and it asks which — fails, so a script does not act on it.
            let failed = found.matches.is_empty();
            match (out.json, failed) {
                (true, _) => Said::json(&found.to_json(), failed),
                (false, false) => Said::out(found.lines()),
                (false, true) => Said::failed(found.lines()),
            }
        }
        C::Link {
            dir,
            at,
            viewer,
            out,
        } => {
            let (link, world) = linked(&world_dir(dir)?, at.as_deref(), viewer.as_deref()).await?;
            if out.json {
                Said::json(
                    &json!({
                        "link": link,
                        "characters": link.len(),
                        "entities": world["entities"].as_array().map_or(0, Vec::len),
                    }),
                    false,
                )
            } else {
                // The link alone, so `$(localgpt world link)` is the link.
                Said::out(vec![link])
            }
        }
        C::Screenshot {
            dir,
            time_s,
            camera,
            out,
        } => {
            let dir = world_dir(dir)?;
            // Refused here, before anything is asked of an app.
            let query = screenshot_query(time_s, camera.as_deref())?;
            let query: Vec<(&str, &str)> = query.iter().map(|(k, v)| (*k, v.as_str())).collect();
            let Some(api) = Api::holding(&dir) else {
                return Ok(needs_app("a screenshot", &dir));
            };
            let answer = api.get("/screenshot", &query).await?;
            if answer.ok() && took_its_own_view(&query, &answer.body) {
                return Ok(if out.json {
                    Said::json(&json!({"error": OWN_VIEW}), true)
                } else {
                    Said::failed(vec![OWN_VIEW.to_string()])
                });
            }
            match answer.json_line().filter(|_| out.json) {
                // The reply as the app wrote it: the time it read back is
                // the number printed, not one parsed and printed again.
                Some(line) => Said {
                    out: vec![line],
                    err: Vec::new(),
                    failed: !answer.ok(),
                },
                None => answered(answer, out, screenshot_lines),
            }
        }
        C::Selection { dir, out } => {
            let dir = world_dir(dir)?;
            let Some(api) = Api::holding(&dir) else {
                return Ok(needs_app("the selection", &dir));
            };
            let answer = api.get("/selection", &[]).await?;
            if out.json || !answer.ok() {
                answered(answer, out, |_| Vec::new())
            } else {
                // The rest of a selection arrives as ids; the world on
                // screen names them.
                let shown = api.get("/world", &[("tip", "current")]).await?;
                Said::out(selection_lines(&answer.body, &shown.body))
            }
        }
        C::Goto {
            dir,
            tip,
            bookmark,
            out,
        } => {
            // A first word that is no world is an entry, with --bookmark
            // too: an entry and a bookmark together are refused, never the
            // entry read as the folder.
            let (dir, tip) = folder_first(dir, tip);
            let body = match (tip, bookmark) {
                (Some(_), Some(_)) => {
                    bail!("name an entry or --bookmark, not both")
                }
                (None, Some(name)) => json!({ "bookmark": name }),
                (Some(tip), None) => match tip.as_str() {
                    "base" | "null" => json!({ "tip": null }),
                    tip => json!({ "tip": tip }),
                },
                (None, None) => bail!(
                    "name the entry to show: an id from `log` or `tips`, `head`, `base`, or --bookmark <name>"
                ),
            };
            let dir = world_dir(dir)?;
            let Some(api) = Api::holding(&dir) else {
                return Ok(needs_app("goto", &dir));
            };
            answered(api.post("/goto", body).await?, out, goto_lines)
        }
        C::Bookmark {
            words,
            at,
            rename,
            remove,
            out,
        } => {
            let mut words = words;
            let change = match (rename, remove) {
                (Some(pair), _) => {
                    let [from, to]: [String; 2] = pair
                        .try_into()
                        .map_err(|_| anyhow!("--rename takes the old name and the new"))?;
                    headless::BookmarkChange::Rename { from, to }
                }
                (None, Some(name)) => headless::BookmarkChange::Remove { name },
                (None, None) => headless::BookmarkChange::Make {
                    name: bookmark_name_word(&mut words)?,
                    at: None,
                },
            };
            // Only --rename and --remove leave two words here: the make
            // took its name already.
            if words.len() > 1 {
                bail!("{BOOKMARK_FLAG_WORDS}");
            }
            let dir = world_dir(words.pop().map(PathBuf::from))?;
            let api = Api::holding(&dir);
            // `head` is the default; `current` is what the window shows.
            let change = match change {
                headless::BookmarkChange::Make { name, .. } => {
                    let at = match (at.as_deref(), &api) {
                        (None | Some("head"), _) => None,
                        (Some("current"), Some(api)) => {
                            let log = api.get("/log", &[]).await?.body;
                            match log["current"].as_str() {
                                Some(id) => Some(id.to_string()),
                                None => bail!(
                                    "the window shows the base, the world before any edit, and a \
                                     bookmark names a version: pick one in the history panel, or \
                                     give its id with --at"
                                ),
                            }
                        }
                        // No window: the head is all there is on screen.
                        (Some("current"), None) => None,
                        (Some(id), _) => Some(id.to_string()),
                    };
                    headless::BookmarkChange::Make { name, at }
                }
                other => other,
            };
            match api {
                Some(api) => {
                    let body = match &change {
                        headless::BookmarkChange::Make { name, at } => {
                            json!({"name": name, "at": at})
                        }
                        headless::BookmarkChange::Rename { from, to } => {
                            json!({ "rename": [from, to] })
                        }
                        headless::BookmarkChange::Remove { name } => json!({ "remove": name }),
                    };
                    let answer = api.post("/bookmark", body).await?;
                    let failed = !answer.ok();
                    bookmark_said(answer.body, failed, true, out)
                }
                None => match headless::run(&dir, WorldCommand::Bookmark(change)) {
                    Ok(report) => {
                        bookmark_said(report.receipt.unwrap_or_default(), false, false, out)
                    }
                    Err(e) => refused(e, out)?,
                },
            }
        }
        C::Proposals { dir, out } => {
            let dir = world_dir(dir)?;
            match Api::holding(&dir) {
                Some(api) => answered(api.get("/proposals", &[]).await?, out, proposal_lines),
                None => needs_app("review", &dir),
            }
        }
    })
}

/// A bookmark's reply, said: its line and its next steps, or the reasons
/// it was refused. `held`: an app holds the world, so going to it shows it.
fn bookmark_said(receipt: Value, failed: bool, held: bool, out: Out) -> Said {
    if failed {
        return if out.json {
            Said::json(&receipt, true)
        } else {
            Said::failed(refusal_lines(&receipt))
        };
    }
    let steps = next::after_bookmark(&receipt, next::Surface::Command, held);
    if out.json {
        return Said {
            out: vec![next::json(&receipt, &steps)],
            ..Said::default()
        };
    }
    let at = match receipt["revision"].as_u64() {
        Some(revision) => format!("{} (r{revision})", text(&receipt["at"])),
        None => text(&receipt["at"]),
    };
    let name = text(&receipt["name"]);
    let mut lines = vec![match receipt["result"].as_str() {
        Some("renamed") => format!(
            "renamed bookmark \"{}\" to \"{name}\", at {at}",
            text(&receipt["was"])
        ),
        Some("removed") => format!("removed bookmark \"{name}\"; it named {at}"),
        _ => format!("bookmarked {at} as \"{name}\""),
    }];
    lines.extend(next::lines(&steps));
    Said::out(lines)
}

/// The refusal for words beside --rename or --remove beyond the folder.
const BOOKMARK_FLAG_WORDS: &str = "with --rename or --remove, only the world's folder comes \
     before the flag, and the names follow it: localgpt world bookmark [<dir>] --rename <old> \
     <new>, or localgpt world bookmark [<dir>] --remove <name>";

/// The new bookmark's name: the last of `bookmark`'s words, the folder
/// before it if one is given. One word that is a world folder is that folder
/// with the name forgotten, refused saying so; a name that reads like a
/// folder is given after the world's own folder (`<dir> harbour.world`).
fn bookmark_name_word(words: &mut Vec<String>) -> Result<String> {
    const USAGE: &str = "localgpt world bookmark [<dir>] <name> [--at <entry>]";
    if let [word] = words.as_slice()
        && live::is_package(Path::new(word))
    {
        bail!(
            "name the bookmark: \"{word}\" is a folder with a manifest.json, so it was read as \
             the world and no name is left. The name comes after the folder: localgpt world \
             bookmark <dir> <name>. A bookmark to be called like a folder needs the world's own \
             folder before it, as <dir>. Usage: {USAGE}"
        );
    }
    words
        .pop()
        .ok_or_else(|| anyhow!("name the bookmark: {USAGE}"))
}

/// The entry a bookmark names, found as the authority finds it: from the
/// open app's log when one holds the world, else from the package.
async fn bookmark_entry(dir: &Path, name: &str) -> Result<String> {
    let bookmarks: std::collections::BTreeMap<String, String> = match Api::holding(dir) {
        Some(api) => serde_json::from_value(api.get("/log", &[]).await?.body["bookmarks"].clone())
            .unwrap_or_default(),
        None => LiveWorld::open(dir)
            .map_err(|e| anyhow!("{e}"))?
            .bookmarks(),
    };
    let found = live::bookmark_named(&bookmarks, name)
        .map_err(|why| anyhow!("{why} (`localgpt world log` lists them)"))?;
    Ok(bookmarks.get(&found).cloned().unwrap_or_default())
}

/// The world a command acts on: the folder given; else
/// `$LOCALGPT_WORLD_DIR`, which an agent's tab in the app has; else the
/// folder the shell is in, or the nearest one above it that is a world.
pub fn world_dir(given: Option<PathBuf>) -> Result<PathBuf> {
    let here = std::env::current_dir()?;
    resolve(
        given,
        std::env::var_os(WORLD_DIR_ENV).map(PathBuf::from),
        &here,
    )
}

fn resolve(given: Option<PathBuf>, env: Option<PathBuf>, here: &Path) -> Result<PathBuf> {
    if let Some(dir) = given.or(env.filter(|dir| !dir.as_os_str().is_empty())) {
        return Ok(dir);
    }
    // Looking up from `assets/` finds the world. It takes the package's own
    // snapshot to count — a `manifest.json` alone is also a web project's,
    // and opening a folder as a world writes to it.
    here.ancestors()
        .find(|dir| live::is_package(dir) && dir.join(live::BASE).is_file())
        .map(Path::to_path_buf)
        .ok_or_else(|| {
            anyhow!(
                "no world here: name its folder, or run this inside one \
                 (neither {} nor a folder above it is a world package)",
                here.display()
            )
        })
}

/// The world folder comes first when it's given, so a first argument that
/// isn't a world, with nothing after it, is the command's own: a batch, a
/// revision, an entry.
pub(super) fn folder_first(
    dir: Option<PathBuf>,
    next: Option<String>,
) -> (Option<PathBuf>, Option<String>) {
    match (dir, next) {
        (Some(dir), None) if !live::is_package(&dir) => {
            (None, Some(dir.to_string_lossy().into_owned()))
        }
        other => other,
    }
}

/// `-` reads stdin, a file is read, and anything else is the JSON itself,
/// so `localgpt world submit '[{...}]'` works without a temporary file.
fn read_batch(arg: &str) -> Result<Value> {
    const GIVE: &str =
        "give the batch: JSON, a file holding it, or on stdin (a heredoc: <<'EOF' … EOF)";
    let path = Path::new(arg);
    let text = if arg == "-" {
        if std::io::stdin().is_terminal() {
            bail!("{GIVE}");
        }
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        if s.trim().is_empty() {
            bail!("no batch came on stdin: {GIVE}");
        }
        s
    } else if path.is_file() {
        std::fs::read_to_string(path)?
    } else if path.is_dir() {
        bail!("{arg} is a folder, but not a world: it has no manifest.json");
    } else {
        arg.to_string()
    };
    serde_json::from_str(&text).map_err(|e| anyhow!("the batch isn't JSON: {e}"))
}

/// The batch as the API takes it, `{"ops": […], …}`, with what the flags
/// say wherever the batch doesn't say it itself: a batch's own author,
/// message, `at` and `expected_revision` win, as they do at the authority.
pub(super) fn envelope(
    batch: Value,
    author: &str,
    message: Option<String>,
    at: Option<String>,
    expected_revision: Option<u64>,
) -> Result<Value> {
    let mut body = match batch {
        Value::Array(ops) => json!({ "ops": ops }),
        object @ Value::Object(_) => object,
        _ => bail!("a batch is [op, …] or {{\"ops\": [op, …]}}"),
    };
    let flags = [
        ("author", Some(json!(author))),
        ("message", message.map(Value::from)),
        ("at", at.map(Value::from)),
        ("expected_revision", expected_revision.map(Value::from)),
    ];
    for (key, value) in flags {
        if let Some(value) = value
            && body.get(key).is_none()
        {
            body[key] = value;
        }
    }
    Ok(body)
}

async fn take_back_said(dir: &Path, take_back: TakeBack, redo: bool, out: Out) -> Result<Said> {
    let TakeBack { author, at, own } = take_back;
    match Api::holding(dir) {
        Some(api) => {
            let mut body = json!({ "author": author });
            if let Some(at) = at {
                body["at"] = json!(at);
            }
            if own {
                body["own"] = json!(true);
            }
            let path = if redo { "/redo" } else { "/undo" };
            Ok(answered(api.post(path, body).await?, out, receipt_lines))
        }
        None => {
            let command = if redo {
                WorldCommand::Redo { author, at, own }
            } else {
                WorldCommand::Undo { author, at, own }
            };
            committed(headless::run(dir, command), out)
        }
    }
}

/// A batch in the API's envelope, committed by whoever holds the world: the
/// open app, else here. What `submit` and `shots --submit` share.
pub(super) async fn submitted(dir: &Path, batch: Value, author: String, out: Out) -> Result<Said> {
    Ok(match Api::holding(dir) {
        Some(api) => answered(api.post("/ops", batch).await?, out, receipt_lines),
        None => committed(
            headless::run(
                dir,
                WorldCommand::Submit {
                    batch,
                    author,
                    message: None,
                    at: None,
                },
            ),
            out,
        )?,
    })
}

/// The world folder, the ask and how to commit it, off `shots`'s command
/// line: the folder is there when one more word is than the ask takes.
fn shots_asked(kind: ShotsCommand) -> (Option<PathBuf>, shots::Ask, ShotsCommit) {
    let split = |mut words: Vec<String>, takes: usize| {
        let dir = (words.len() > takes).then(|| PathBuf::from(words.remove(0)));
        (dir, words)
    };
    match kind {
        ShotsCommand::Coverage {
            subjects,
            scene,
            in_s,
            out_s,
            side,
            time_s,
            commit,
        } => {
            let (dir, mut subjects) = split(subjects, 2);
            let b = subjects.pop().unwrap_or_default();
            let a = subjects.pop().unwrap_or_default();
            let ask = shots::Ask::Coverage(shots::Coverage {
                a,
                b,
                scene,
                in_s,
                out_s,
                side,
                time_s,
            });
            (dir, ask, commit)
        }
        ShotsCommand::Reverse {
            camera,
            partner,
            commit,
        } => {
            let (dir, mut camera) = split(camera, 1);
            let ask = shots::Ask::Reverse(shots::Reverse {
                camera: camera.pop().unwrap_or_default(),
                partner,
            });
            (dir, ask, commit)
        }
    }
}

/// What the shot helpers propose for the world at an entry (the head when
/// `None`): the open app's document when one holds it, else the package's.
/// The outer error is the world not read; the inner one the helpers'
/// refusal, one line. The command's and the shim's, so both say the same.
pub(crate) async fn proposed(
    dir: &Path,
    ask: &shots::Ask,
    at: Option<&str>,
) -> Result<Result<shots::Proposal, String>> {
    let world = world_read(dir, at).await?;
    Ok(shots::propose_json(&world, ask))
}

/// The open app's answer: its lines when it did it, its reasons when not.
fn answered(answer: Answer, out: Out, lines: fn(&Value) -> Vec<String>) -> Said {
    match (out.json, answer.ok()) {
        (true, ok) => Said::json(&answer.body, !ok),
        (false, true) => Said::out(lines(&answer.body)),
        (false, false) => Said::failed(refusal_lines(&answer.body)),
    }
}

/// A headless commit, said as the open app's would be.
fn committed(result: Result<headless::Report, HeadlessError>, out: Out) -> Result<Said> {
    match result {
        Ok(report) => {
            let receipt = report.receipt.unwrap_or_default();
            Ok(if out.json {
                Said::json(&receipt, false)
            } else {
                Said::out(receipt_lines(&receipt))
            })
        }
        Err(e) => refused(e, out),
    }
}

/// A headless refusal in the open app's shape, so it reads the same.
fn refused(e: HeadlessError, out: Out) -> Result<Said> {
    let body = match e {
        HeadlessError::Refused(errors) => json!({"result": "rejected", "errors": errors}),
        HeadlessError::Invalid(problems) => json!({"ok": false, "problems": problems}),
        // An app took the folder between the look and the write.
        e @ HeadlessError::Open { .. } => json!({"result": "rejected", "errors": [e.to_string()]}),
        HeadlessError::Failed(e) => bail!("{e}"),
    };
    Ok(if out.json {
        Said::json(&body, true)
    } else {
        Said::failed(refusal_lines(&body))
    })
}

fn headless_said(dir: &Path, command: WorldCommand) -> Result<Said> {
    match headless::run(dir, command) {
        Ok(report) => Ok(Said::out(report.lines)),
        Err(e) => refused(e, Out::default()),
    }
}

/// What only a window has, asked of a world no window holds.
fn needs_app(what: &str, dir: &Path) -> Said {
    Said::failed(vec![format!(
        "{what} needs the app, and nothing has {} open — open it with: localgpt-app --world {}",
        dir.display(),
        dir.display()
    )])
}

/// The lint's report on the world at an entry (the head when `None`): the
/// commands' and the shim's, so both say the same of the same world.
pub(crate) async fn lint_report(
    dir: &Path,
    at: Option<&str>,
    time_s: Option<f64>,
) -> Result<lint::Report> {
    let world = world_read(dir, at).await?;
    lint::lint_json_at(&world, time_s).map_err(|e| anyhow!("{e}"))
}

/// A time an author asked for, when one was: [`lint::checked_time`]'s rule
/// and words, so the command, the shim and the app refuse it alike.
pub(crate) fn checked_time(time_s: Option<f64>) -> Result<Option<f64>> {
    time_s
        .map(lint::checked_time)
        .transpose()
        .map_err(|e| anyhow!("{e}"))
}

/// What an app that does not take a moment or a camera is told it did. An
/// app older than `?time_s=` and `&camera=` renders the person's view now
/// and answers as it always has, so without this the picture would be the
/// wrong one with no word that it is.
pub(crate) const OWN_VIEW: &str =
    "the open app took its own view: it does not take a time or a camera (update it)";

/// Whether a successful `/screenshot` reply ignored the moment or the camera
/// asked for: every app that takes them says the second it drew.
pub(crate) fn took_its_own_view(asked: &[(&str, &str)], reply: &Value) -> bool {
    !asked.is_empty() && reply.get("time_s").is_none()
}

/// How a camera is named, in the words of every refusal that is about it.
pub(crate) const CAMERA_NAMING: &str = "camera is an entity's name, or its id as `#5` (quote it in a shell: `'#5'`); a bare number that is no entity's name is read as an id";

/// What `GET /screenshot` is asked: the moment and the camera, when given.
/// The time travels as its shortest exact spelling, so the app reads back
/// the number sent.
pub(crate) fn screenshot_query(
    time_s: Option<f64>,
    camera: Option<&str>,
) -> Result<Vec<(&'static str, String)>> {
    let mut query = Vec::new();
    if let Some(time_s) = checked_time(time_s)? {
        query.push(("time_s", time_s.to_string()));
    }
    if let Some(camera) = camera {
        if camera.trim().is_empty() {
            bail!("{CAMERA_NAMING}");
        }
        query.push(("camera", camera.to_string()));
    }
    Ok(query)
}

/// The world at an entry, for a command that only reads it and must leave
/// the folder as it found it. `world_at` opens the package when no app
/// holds it, and an authority completes what it opens — a published
/// package gets its base snapshot and its guide — which is right for a
/// command about to write and wrong for a check run over someone's
/// package. The head is `manifest.json` (the format's rule: it is the
/// world now), so it is read as a file; only an earlier entry needs the
/// fold, and so the authority.
async fn world_read(dir: &Path, at: Option<&str>) -> Result<Value> {
    let head = matches!(at, None | Some("head" | "current"));
    if head && Api::holding(dir).is_none() {
        let path = dir.join(live::MANIFEST);
        let text = std::fs::read_to_string(&path)
            .map_err(|e| anyhow!("no world at {}: {e}", dir.display()))?;
        return serde_json::from_str(&text)
            .map_err(|e| anyhow!("{} isn't a world manifest: {e}", path.display()));
    }
    Ok(world_at(dir, at).await?.0)
}

/// The entities `phrase` means in the world at an entry — what the window
/// shows, when `None`. Sides are read through `camera` when one is named;
/// else as the person sees the world, when an app that reports its view
/// holds it; else from the world's opening view.
pub(crate) async fn found(
    dir: &Path,
    phrase: &str,
    camera: Option<&str>,
    at: Option<&str>,
) -> Result<find::Found> {
    let world = world_read(dir, at.or(Some("current"))).await?;
    let app_view = match (camera, Api::holding(dir)) {
        (None, Some(api)) => api
            .get("/selection", &[])
            .await
            .ok()
            .filter(Answer::ok)
            .and_then(|answer| answer.body.get("view").cloned()),
        _ => None,
    };
    let viewpoint = match camera {
        Some(camera) => find::Viewpoint::Camera(camera),
        None => find::Viewpoint::App(app_view.as_ref()),
    };
    find::find_json(&world, phrase, viewpoint).map_err(|e| anyhow!("{e}"))
}

/// The link that opens the world at an entry (the head when `None`) in a
/// browser, and the world it carries.
pub(crate) async fn linked(
    dir: &Path,
    at: Option<&str>,
    viewer: Option<&str>,
) -> Result<(String, Value)> {
    let world = world_read(dir, at).await?;
    let link = world_link::link(&world, viewer.unwrap_or(world_link::VIEWER))?;
    Ok((link, world))
}

/// The world at an entry and what to call that entry: from the app when it
/// holds the world, else folded here.
async fn world_at(dir: &Path, at: Option<&str>) -> Result<(Value, String)> {
    let which = match at {
        None | Some("head") => "the head".to_string(),
        Some("current") => "the entry on screen".to_string(),
        Some("base" | "null") => "the base".to_string(),
        Some(id) => format!("entry {}", short(id)),
    };
    if let Some(api) = Api::holding(dir) {
        let tip = match at {
            None | Some("head") => None,
            Some("base") => Some("null"),
            Some(tip) => Some(tip),
        };
        let query: Vec<(&str, &str)> = tip.map(|tip| ("tip", tip)).into_iter().collect();
        let answer = api.get("/world", &query).await?;
        if !answer.ok() {
            bail!("{}", refusal_lines(&answer.body).join("\n"));
        }
        return Ok((answer.body, which));
    }
    let live = LiveWorld::open(dir).map_err(|e| anyhow!("{e}"))?;
    let manifest = match at {
        // No window, so nothing is on screen but the head.
        None | Some("head" | "current") => live.head_manifest().clone(),
        Some("base" | "null") => live.base().to_manifest(),
        Some(id) => live.manifest_at(id).map_err(|e| anyhow!("{e}"))?,
    };
    // Through text, as the API does, so an f32 reads as manifest.json has it.
    let world = serde_json::from_str(&serde_json::to_string(&manifest)?)?;
    let which = if at == Some("current") {
        "the head".to_string()
    } else {
        which
    };
    Ok((world, which))
}

/// The log in the API's shape, read from the folder.
fn offline_log(dir: &Path) -> Result<Value> {
    let live = LiveWorld::open(dir).map_err(|e| anyhow!("{e}"))?;
    // A log that will not open as a tree — a dangling parent, say — would
    // print without ids or counts: reading history should degrade, not fail.
    // Today `LiveWorld::open` refuses such a log first, since folding the
    // head reads the whole log as a tree by the same rules.
    let history = History::open(live.entries().to_vec()).ok();
    // Each entry's entity count, the number `world show --at <id>` prints
    // first: one walk of the tree, `null` where an entry's fold stops.
    let counts = history
        .as_ref()
        .map(|history| counts::entity_counts(live.base(), history).counts);
    let entries: Vec<Value> = live
        .entries()
        .iter()
        .enumerate()
        .map(|(n, entry)| {
            let id = history.as_ref().and_then(|h| h.id_at(n));
            let mut row = json!({
                "id": id,
                "parent": id.and_then(|id| history.as_ref()?.parent_of(id)),
                "revision": entry.revision,
                "author": entry.author.name,
                "message": live::message_of(entry),
                "changes": live::describe_ops(&entry.edit_ops()),
            });
            if let Some(counts) = &counts {
                row["entities"] = json!(counts[n]);
            }
            row
        })
        .collect();
    Ok(json!({
        "revision": live.revision(),
        "head": live.main_tip(),
        "bookmarks": live.bookmarks(),
        "entries": entries,
    }))
}

/// The tips in the API's shape, read from the folder. Tips and ids are the
/// *view's* vocabulary, so they are composed here: the authority
/// (`world-agent`) deliberately does not depend on its viewers.
fn offline_tips(dir: &Path) -> Result<Value> {
    let live = LiveWorld::open(dir).map_err(|e| anyhow!("{e}"))?;
    let view = Editor::open(live.base().clone(), live.entries().to_vec())
        .map_err(|e| anyhow!("the history doesn't open as a tree: {e}"))?;
    Ok(json!({
        "tips": view.tips(),
        "head": live.main_tip(),
        "revision": live.revision(),
    }))
}

/// One line an entry, oldest first, each prefixed with the entry's id — the
/// name a tip, `--at` and `goto` all use for a point in the history — and
/// the head marked, and what the window shows when one does.
fn log_lines(log: &Value, last: Option<usize>) -> Vec<String> {
    let entries = log["entries"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if entries.is_empty() {
        return vec!["no history yet — the base is the whole world".into()];
    }
    let head = log["head"].as_str();
    let current = log["current"].as_str();
    let mut lines: Vec<String> = entries
        .iter()
        .enumerate()
        .map(|(n, entry)| {
            let id = entry["id"].as_str();
            let what = match entry["message"].as_str().filter(|m| !m.is_empty()) {
                Some(message) => format!("\"{message}\" {}", joined(&entry["changes"])),
                None => joined(&entry["changes"]),
            };
            let mut line = format!(
                "r{:<3} {:<10} {what}",
                entry["revision"].as_u64().unwrap_or_default(),
                entry["author"].as_str().unwrap_or("?")
            );
            if let Some(id) = id {
                line = format!("{id} {line}");
            }
            // How many entities this version holds; a dash where its fold
            // stops. Absent from a log that carries no counts.
            match entry.get("entities") {
                Some(Value::Number(count)) => {
                    let count = count.as_u64().unwrap_or_default();
                    line += &format!(
                        "  {count} {}",
                        if count == 1 { "entity" } else { "entities" }
                    );
                }
                Some(Value::Null) => line += "  — entities (no longer folds)",
                _ => {}
            }
            // File order is not the chain once a log branches: say what an
            // entry builds on wherever it is not the line above.
            if let Some(parent) = entry["parent"].as_str()
                && n > 0
                && entries[n - 1]["id"].as_str() != Some(parent)
            {
                line += &format!("  (builds on {})", short(parent));
            }
            if id.is_some() && id == head {
                line += "  ← head";
            }
            if id.is_some() && id == current {
                line += "  ← on screen";
            }
            for name in bookmarks_on(log, id) {
                line += &format!("  ← bookmark \"{name}\"");
            }
            line
        })
        .collect();
    if let Some(n) = last {
        lines.drain(..lines.len().saturating_sub(n));
    }
    // A bookmark whose entry the log no longer holds (another tool
    // compacted it) is kept, and said once at the end.
    let held: std::collections::HashSet<&str> =
        entries.iter().filter_map(|e| e["id"].as_str()).collect();
    for (name, id) in log["bookmarks"].as_object().into_iter().flatten() {
        if id.as_str().is_none_or(|id| !held.contains(id)) {
            lines.push(format!("bookmark \"{name}\" names no entry in this log"));
        }
    }
    lines
}

/// The bookmarks a log's top level names `id` by, in name order.
fn bookmarks_on<'a>(log: &'a Value, id: Option<&str>) -> Vec<&'a str> {
    let Some(id) = id else {
        return Vec::new();
    };
    log["bookmarks"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, at)| at.as_str() == Some(id))
        .map(|(name, _)| name.as_str())
        .collect()
}

/// Every branch end, with its revision, the head marked — and, when a window
/// shows the world, the entry it shows.
///
/// "Head" is the format's: `refs.main`, else the last entry — the
/// authority's `main_tip`, since once a branch is committed the last line is
/// a branch's.
fn tips_lines(tips: &Value, log: &Value) -> Vec<String> {
    let ids: Vec<&str> = tips["tips"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if ids.is_empty() {
        return vec!["no history yet — the base is the whole world".into()];
    }
    let revision = |id: &str| {
        log["entries"]
            .as_array()
            .and_then(|entries| entries.iter().find(|e| e["id"] == id))
            .map_or(0, |e| e["revision"].as_u64().unwrap_or(0))
    };
    let head = tips["head"].as_str();
    // Only an app's answer has `current`: a CLI has no canvas.
    let current = tips.get("current");
    let on_screen = current.and_then(Value::as_str);
    let mut lines: Vec<String> = ids
        .iter()
        .map(|&tip| {
            let mut line = format!("{tip}  r{}", revision(tip));
            if Some(tip) == head {
                line += "  ← head";
            }
            if Some(tip) == on_screen {
                line += "  ← on screen";
            }
            for name in bookmarks_on(log, Some(tip)) {
                line += &format!("  ← bookmark \"{name}\"");
            }
            line
        })
        .collect();
    match (current, on_screen) {
        (Some(Value::Null), _) => lines.push("on screen: the base".into()),
        // The person has stepped back to an entry that is no branch's end.
        (_, Some(shown)) if !ids.contains(&shown) => {
            lines.push(format!("on screen: {shown}  r{}", revision(shown)))
        }
        _ => {}
    }
    lines
}

/// What `show` prints, a line an element: the command's stdout and the
/// shim's `world_show` text, so the two never differ.
pub(crate) async fn shown(
    dir: &Path,
    at: Option<&str>,
    grouped: bool,
    json: bool,
) -> Result<Vec<String>> {
    let (world, which) = world_at(dir, at).await?;
    Ok(match (grouped, json) {
        (false, false) => outline(&world, &which),
        (false, true) => vec![world.to_string()],
        (true, false) => grouped_outline(&world, &which)?,
        (true, true) => vec![grouped_json(&world)?.to_string()],
    })
}

/// The world's groups, as [`inventory`] makes them of the package.
fn groups(world: &Value) -> Result<Vec<inventory::Group>> {
    inventory::inventory_json(world).map_err(|e| anyhow!("{e}"))
}

/// The world grouped: the header `outline` prints with the group count
/// added, then a line a group (its label, count and size, as the outliner
/// writes them) with its members' lines beneath it, indented.
fn grouped_outline(world: &Value, which: &str) -> Result<Vec<String>> {
    let groups = groups(world)?;
    let entities = world["entities"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let names: HashMap<u64, &str> = entities
        .iter()
        .filter_map(|e| Some((e["id"].as_u64()?, e["name"].as_str()?)))
        .collect();
    let by_id: HashMap<u64, &Value> = entities
        .iter()
        .filter_map(|e| Some((e["id"].as_u64()?, e)))
        .collect();
    let mut lines = outline_head(world, which, entities.len());
    lines[0] += &format!(
        " in {} {}",
        groups.len(),
        if groups.len() == 1 { "group" } else { "groups" }
    );
    for group in &groups {
        let mut line = format!("{} × {}", group.label, group.count());
        if let Some(size) = group.size {
            line += &format!("  {size}");
        }
        lines.push(line);
        for member in &group.members {
            if let Some(entity) = by_id.get(&member.id) {
                lines.push(format!("  {}", entity_line(entity, &names)));
            }
        }
    }
    Ok(lines)
}

/// The world's groups as JSON: each one's kind, label and count, its
/// smallest and largest size per axis in metres when it has a size, and its
/// members' ids and names.
fn grouped_json(world: &Value) -> Result<Value> {
    use inventory::Kind;
    let groups: Vec<Value> = groups(world)?
        .into_iter()
        .map(|group| {
            let mut row = json!({
                "kind": match &group.kind {
                    Kind::Creation(_) => "creation",
                    Kind::Mesh(_) => "mesh",
                    Kind::Shape(_) => "shape",
                    Kind::Light => "light",
                    Kind::Audio => "audio",
                    Kind::Nothing => "nothing",
                },
                "label": group.label,
                "count": group.count(),
                "members": group.members.iter()
                    .map(|m| json!({"id": m.id, "name": m.name}))
                    .collect::<Vec<_>>(),
            });
            if let Some(size) = group.size {
                row["size"] = json!({"min": size.min, "max": size.max});
            }
            row
        })
        .collect();
    Ok(json!({ "groups": groups }))
}

/// The world in a line per entity: its id and name, what it is, where, and
/// what it's in.
fn outline(world: &Value, which: &str) -> Vec<String> {
    let entities = world["entities"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let names: HashMap<u64, &str> = entities
        .iter()
        .filter_map(|e| Some((e["id"].as_u64()?, e["name"].as_str()?)))
        .collect();
    let mut lines = outline_head(world, which, entities.len());
    for entity in entities {
        lines.push(entity_line(entity, &names));
    }
    lines
}

/// The world's name, the entry and how many entities, then its song when it
/// has one.
fn outline_head(world: &Value, which: &str, count: usize) -> Vec<String> {
    let mut lines = vec![format!(
        "{}, at {which}: {count} {}",
        world["meta"]["name"].as_str().unwrap_or("this world"),
        if count == 1 { "entity" } else { "entities" }
    )];
    if let Some(song) = world["soundtrack"].as_object() {
        let mut line = match song.get("title").and_then(Value::as_str) {
            Some(title) => format!("song: \"{title}\""),
            None => format!("song: {}", song.get("path").map_or("untitled".into(), text)),
        };
        if let Some(artist) = song.get("artist").and_then(Value::as_str) {
            line += &format!(" by {artist}");
        }
        if let Some(duration) = song.get("duration") {
            line += &format!(", {} s", number(duration));
        }
        lines.push(line);
    }
    lines
}

fn entity_line(entity: &Value, names: &HashMap<u64, &str>) -> String {
    let mut line = format!(
        "#{} {}",
        entity["id"],
        entity["name"].as_str().unwrap_or_default()
    );
    let kind = kind_of(entity);
    if !kind.is_empty() {
        line += &format!("  {kind}");
    }
    if let Some(at) = entity["transform"]["position"].as_array() {
        let at: Vec<String> = at.iter().map(number).collect();
        line += &format!("  at ({})", at.join(", "));
    }
    if let Some(parent) = entity["parent"].as_u64() {
        match names.get(&parent) {
            Some(name) => line += &format!("  in {name}"),
            None => line += &format!("  in #{parent}"),
        }
    }
    if entity["transform"]["visible"] == false {
        line += "  hidden";
    }
    let behaviors: Vec<&str> = entity["behaviors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|b| b.as_object()?.keys().next().map(String::as_str))
        .collect();
    if !behaviors.is_empty() {
        line += &format!("  · {}", behaviors.join(", "));
    }
    line
}

/// What an entity is: a shot or a camera, its shape or mesh, a light, a
/// sound — whichever it has.
fn kind_of(entity: &Value) -> String {
    let mut parts = Vec::new();
    let cinematography = &entity["ext-cinematography"];
    if cinematography["shot"].is_object() {
        parts.push("shot".to_string());
    } else if cinematography["camera"].is_object() {
        parts.push("camera".to_string());
    }
    if let Some(shape) = entity["shape"].as_object().and_then(|s| s.keys().next()) {
        parts.push(shape.clone());
    }
    match &entity["mesh_asset"] {
        Value::String(mesh) => parts.push(format!("mesh {mesh}")),
        Value::Object(_) => parts.push("mesh".to_string()),
        _ => {}
    }
    if let Some(light) = entity["light"].as_object() {
        let kind = light
            .get("light_type")
            .and_then(Value::as_str)
            .unwrap_or("a");
        parts.push(format!("{kind} light"));
    }
    if entity["audio"].is_object() {
        parts.push("sound".to_string());
    }
    parts.join(" + ")
}

/// The entities `names` pick — by name, or by id as `#12` or `12` — one JSON
/// object a line, each once; a name nothing has is a failure, said.
fn picked(world: &Value, names: &[String], which: &str) -> Said {
    let entities = world["entities"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut said = Said::default();
    let mut seen = BTreeSet::new();
    for name in names {
        let id = name.strip_prefix('#').unwrap_or(name).parse::<u64>().ok();
        let found: Vec<&Value> = entities
            .iter()
            .filter(|e| e["name"] == name.as_str() || (id.is_some() && e["id"].as_u64() == id))
            .collect();
        if found.is_empty() {
            said.err.push(format!("nothing called {name} at {which}"));
            said.failed = true;
        }
        for entity in found {
            if seen.insert(entity["id"].as_u64()) {
                // A field that is null is one the entity hasn't: left out,
                // it is half the line.
                let mut entity = entity.clone();
                if let Some(fields) = entity.as_object_mut() {
                    fields.retain(|_, value| !value.is_null());
                }
                said.out.push(entity.to_string());
            }
        }
    }
    said
}

/// A commit, or a proposal, from the receipt either authority hands back
/// (`live::receipt`), with what is worth knowing indented under it.
fn receipt_lines(receipt: &Value) -> Vec<String> {
    let changes = joined(&receipt["changes"]);
    let mut lines = match receipt["result"].as_str() {
        Some("proposed") => vec![format!(
            "proposed #{}: {changes} — it waits on the canvas for the person (`localgpt world proposals`)",
            receipt["proposal"]
        )],
        _ if receipt["branch"] == true => vec![
            format!(
                "committed revision {} on a branch: {changes}",
                receipt["revision"]
            ),
            // The id is what continues the branch; main is untouched.
            format!(
                "its tip is {} (pass it as --at to go on); the head stays at {}",
                receipt["id"].as_str().unwrap_or("?"),
                receipt["head"].as_str().map_or("the base", short)
            ),
        ],
        _ => vec![format!(
            "committed revision {}: {changes}",
            receipt["revision"]
        )],
    };
    for (asset, copy) in receipt["stored"].as_object().into_iter().flatten() {
        lines.push(format!("  stored {asset} as {}", text(copy)));
    }
    for warning in receipt["warnings"].as_array().into_iter().flatten() {
        lines.push(format!("  {}", text(warning)));
    }
    if receipt["on_screen"] == false {
        lines.push("  not on screen: the window shows another entry".into());
    }
    // Worked out from the receipt rather than read from it, so a receipt
    // reads the same whoever wrote it.
    lines.extend(next::lines(&next::after_commit(
        receipt,
        next::Surface::Command,
    )));
    lines
}

/// Why nothing happened: a reason per op, a busy canvas, or the problems
/// `verify` found — either authority's.
pub(super) fn refusal_lines(body: &Value) -> Vec<String> {
    if body["result"] == "busy" {
        return vec![format!(
            "busy: {}",
            body["why"]
                .as_str()
                .unwrap_or("the canvas is busy; try again")
        )];
    }
    if let Some(errors) = body["errors"].as_array() {
        return errors
            .iter()
            .map(|e| format!("rejected: {}", text(e)))
            .collect();
    }
    if let Some(problems) = body["problems"].as_array() {
        return problems.iter().map(text).collect();
    }
    match body["error"].as_str() {
        Some(error) => vec![error.to_string()],
        None => vec![text(body)],
    }
}

fn screenshot_lines(shot: &Value) -> Vec<String> {
    let mut lines = vec![
        text(&shot["path"]),
        format!(
            "of revision {}{}",
            shot["revision"],
            if shot["at_head"] == false {
                ", not the head: the window shows another entry"
            } else {
                ", the head"
            }
        ),
    ];
    // A sampled view says which moment, and through which camera.
    if let Some(time_s) = shot["time_s"].as_f64() {
        lines.push(match shot["camera"]["id"].as_u64() {
            Some(id) => format!(
                "at {time_s} s through #{id} {}",
                text(&shot["camera"]["name"])
            ),
            None => format!("at {time_s} s, from the person's view"),
        });
    }
    lines
}

fn selection_lines(selection: &Value, shown: &Value) -> Vec<String> {
    let name_of = |id: u64| {
        shown["entities"]
            .as_array()
            .and_then(|all| all.iter().find(|e| e["id"].as_u64() == Some(id)))
            .and_then(|e| e["name"].as_str())
            .map_or_else(|| format!("#{id}"), |name| format!("#{id} {name}"))
    };
    let picked = &selection["selected"];
    if picked.is_null() {
        return vec!["nothing is selected".into()];
    }
    let mut lines = vec![format!(
        "selected: #{} {}",
        picked["id"],
        picked["name"].as_str().unwrap_or_default()
    )];
    let others: Vec<String> = selection["others"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_u64)
        .map(name_of)
        .collect();
    if !others.is_empty() {
        lines.push(format!("and: {}", others.join(", ")));
    }
    lines
}

fn goto_lines(sought: &Value) -> Vec<String> {
    let applied = sought["changes"].as_array().map_or(0, Vec::len);
    vec![format!(
        "the window shows {} (revision {}): {applied} {} applied to get there",
        sought["tip"].as_str().map_or("the base", short),
        sought["revision"],
        if applied == 1 { "change" } else { "changes" }
    )]
}

fn proposal_lines(review: &Value) -> Vec<String> {
    let mut lines = vec![
        match (review["review"] == true, review["pending"].as_u64()) {
            (_, Some(n)) => format!("#{n} is on the canvas, waiting for the person"),
            (true, None) => "review is on, and nothing is waiting".to_string(),
            (false, None) => "review is off: batches commit as they arrive".to_string(),
        },
    ];
    for proposal in review["proposals"].as_array().into_iter().flatten() {
        let status = match proposal["status"].as_str() {
            Some("accepted") => format!("accepted as revision {}", proposal["revision"]),
            Some("rejected") => match proposal["why"].as_str() {
                Some(why) => format!("rejected ({why})"),
                None => "rejected".to_string(),
            },
            other => other.unwrap_or("?").to_string(),
        };
        lines.push(format!(
            "#{} {:<10} {status}: {}",
            proposal["proposal"],
            proposal["author"].as_str().unwrap_or("?"),
            joined(&proposal["changes"])
        ));
    }
    lines
}

/// A list of changes in a line.
fn joined(changes: &Value) -> String {
    let changes: Vec<String> = changes.as_array().into_iter().flatten().map(text).collect();
    if changes.is_empty() {
        "no change".into()
    } else {
        changes.join(" · ")
    }
}

/// A string as itself, anything else as JSON.
fn text(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_string)
}

/// A number as a person writes it: two decimals at most, none trailing.
fn number(value: &Value) -> String {
    let fixed = format!("{:.2}", value.as_f64().unwrap_or_default());
    let trimmed = fixed.trim_end_matches('0').trim_end_matches('.');
    let shown = if trimmed == "-0" { "0" } else { trimmed };
    shown.to_string()
}

/// An id short enough to read in a line: a content hash's first 12 hex
/// digits, anything else as it is.
fn short(id: &str) -> &str {
    match id.strip_prefix("sha256:") {
        Some(hex) if hex.len() > 12 => &id[..7 + 12],
        _ => id,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};

    fn package(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lg-world-cli-{}-{name}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        headless::run(&dir, WorldCommand::Init { git: false }).expect("init");
        dir
    }

    fn submit(dir: &Path, name: &str) {
        headless::run(
            dir,
            WorldCommand::Submit {
                batch: json!({"ops": [{"SpawnEntity": {"entity": {"name": name}}}]}),
                author: "test".into(),
                message: None,
                at: None,
            },
        )
        .expect(name);
    }

    fn first_word(line: &str) -> &str {
        line.split_whitespace().next().unwrap_or_default()
    }

    async fn lines(command: WorldCommands) -> Vec<String> {
        let said = say(command).await.expect("the command runs");
        assert!(!said.failed, "{said:?}");
        said.out
    }

    fn tips(dir: &Path) -> WorldCommands {
        WorldCommands::Tips {
            dir: Some(dir.to_path_buf()),
            out: Out::default(),
        }
    }

    fn log(dir: &Path) -> WorldCommands {
        WorldCommands::Log {
            dir: Some(dir.to_path_buf()),
            last: None,
            out: Out::default(),
        }
    }

    #[tokio::test]
    async fn an_empty_history_says_the_base_is_the_world() {
        let dir = package("empty");
        assert_eq!(
            lines(tips(&dir)).await,
            ["no history yet — the base is the whole world"]
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn a_linear_history_has_one_tip_and_it_is_the_head() {
        let dir = package("linear");
        submit(&dir, "lighthouse");
        submit(&dir, "jetty");
        let lines = lines(tips(&dir)).await;
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains(" r2"), "{lines:?}");
        assert!(lines[0].ends_with("← head"), "{lines:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn a_branch_committed_with_at_is_a_tip_and_the_head_stays_on_main() {
        let dir = package("branch");
        submit(&dir, "lighthouse");
        submit(&dir, "jetty");
        let log_before = lines(log(&dir)).await;
        let (first, second) = (first_word(&log_before[0]), first_word(&log_before[1]));

        let said = say(WorldCommands::Submit {
            dir: Some(dir.clone()),
            batch: Some(r#"[{"SpawnEntity": {"entity": {"name": "buoy"}}}]"#.into()),
            author: "test".into(),
            message: None,
            at: Some(first.to_string()),
            expected_revision: None,
            out: Out::default(),
        })
        .await
        .expect("a branch");
        assert!(said.out[0].contains("on a branch"), "{said:?}");
        assert!(
            said.out[1].ends_with(&format!("the head stays at {}", short(second))),
            "{said:?}"
        );

        let tips = lines(tips(&dir)).await;
        assert_eq!(tips.len(), 2, "{tips:?}");
        let head: Vec<&String> = tips.iter().filter(|l| l.ends_with("← head")).collect();
        assert_eq!(head.len(), 1, "{tips:?}");
        assert_eq!(first_word(head[0]), second, "main's tip, not the last line");

        // The log says where the branch builds, since file order no longer does.
        let log = lines(log(&dir)).await;
        assert!(
            log[2].ends_with(&format!("(builds on {})", short(first))),
            "{log:?}"
        );
        assert!(!log[1].contains("builds on"), "{log:?}");
        assert!(log[1].ends_with("← head"), "{log:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn the_log_names_each_entry_by_the_id_a_tip_would_use() {
        let dir = package("log");
        submit(&dir, "lighthouse");
        submit(&dir, "jetty");
        let lines_now = lines(log(&dir)).await;
        assert_eq!(lines_now.len(), 2, "{lines_now:?}");
        // The authority writes the format's content hash as each new
        // entry's id — `sha256:` and 64 hex characters — different per entry.
        for line in &lines_now {
            let id = first_word(line);
            let hex = id
                .strip_prefix("sha256:")
                .unwrap_or_else(|| panic!("{line}"));
            assert_eq!(hex.len(), 64, "{line}");
            assert!(hex.chars().all(|c| c.is_ascii_hexdigit()), "{line}");
        }
        assert_ne!(first_word(&lines_now[0]), first_word(&lines_now[1]));
        // The id a tip reports is the id the log shows for the same entry.
        let tip = lines(tips(&dir)).await;
        assert_eq!(first_word(&tip[0]), first_word(&lines_now[1]));
        // And --last keeps the newest.
        let last = lines(WorldCommands::Log {
            dir: Some(dir.clone()),
            last: Some(1),
            out: Out::default(),
        })
        .await;
        assert_eq!(last, lines_now[1..]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn each_entrys_count_in_the_log_is_what_show_prints_at_it() {
        let dir = package("log-counts");
        submit(&dir, "lighthouse");
        submit(&dir, "jetty");
        let first = offline_log(&dir).unwrap()["entries"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        // A branch off the first entry that takes the lighthouse away, then
        // adds two buoys: its counts differ from main's at every step.
        let branch = |batch: Value, at: String| {
            headless::run(
                &dir,
                WorldCommand::Submit {
                    batch,
                    author: "test".into(),
                    message: None,
                    at: Some(at),
                },
            )
            .expect("a branch")
        };
        branch(
            json!({"ops": [{"DeleteEntity": {"id": "lighthouse"}}]}),
            first,
        );
        let gone = offline_log(&dir).unwrap()["entries"][2]["id"]
            .as_str()
            .unwrap()
            .to_string();
        branch(
            json!({"ops": [{"SpawnEntity": {"entity": {"name": "buoy"}}},
                           {"SpawnEntity": {"entity": {"name": "bell"}}}]}),
            gone,
        );
        let logged: Value = serde_json::from_str(
            &lines(WorldCommands::Log {
                dir: Some(dir.clone()),
                last: None,
                out: Out { json: true },
            })
            .await[0],
        )
        .unwrap();
        let entries = logged["entries"].as_array().unwrap();
        let mut counts = Vec::new();
        for entry in entries {
            let id = entry["id"].as_str().unwrap();
            let shown: Value = serde_json::from_str(
                &lines(WorldCommands::Show {
                    dir: Some(dir.clone()),
                    at: Some(id.to_string()),
                    grouped: false,
                    bookmark: None,
                    out: Out { json: true },
                })
                .await[0],
            )
            .unwrap();
            let at_entry = shown["entities"].as_array().map_or(0, Vec::len);
            assert_eq!(entry["entities"], json!(at_entry), "{id}: {entry}");
            counts.push(at_entry);
        }
        // Main grows by one each time; the branch drops to zero and then
        // holds two.
        assert_eq!(counts, [1, 2, 0, 2], "{logged}");
        let text = lines(log(&dir)).await;
        assert!(text[0].ends_with("  1 entity"), "{text:?}");
        assert!(text[2].contains("  0 entities  (builds on"), "{text:?}");
        assert!(text[3].contains("  2 entities"), "{text:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn an_entry_off_main_whose_fold_stops_is_logged_without_a_count() {
        // The authority folds a batch on its parent before it appends it,
        // so LocalGPT never writes such an entry. Another tool can: a line
        // appended to ops.jsonl whose parent deleted the lighthouse and
        // which deletes it again. The package still opens, since only the
        // path to main has to fold.
        let dir = package("log-stops");
        submit(&dir, "lighthouse");
        submit(&dir, "jetty");
        let first = offline_log(&dir).unwrap()["entries"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        headless::run(
            &dir,
            WorldCommand::Submit {
                batch: json!({"ops": [{"DeleteEntity": {"id": "lighthouse"}}]}),
                author: "test".into(),
                message: None,
                at: Some(first),
            },
        )
        .expect("a branch");
        let log_path = dir.join("ops.jsonl");
        let text = std::fs::read_to_string(&log_path).unwrap();
        let mut again: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
        again["parent"] = again["id"].clone();
        again["id"] = json!("a-line-another-tool-wrote");
        again["revision"] = json!(again["revision"].as_u64().unwrap() + 1);
        std::fs::write(&log_path, format!("{text}{again}\n")).unwrap();

        let logged: Value = serde_json::from_str(
            &lines(WorldCommands::Log {
                dir: Some(dir.clone()),
                last: None,
                out: Out { json: true },
            })
            .await[0],
        )
        .unwrap();
        let counts: Vec<&Value> = logged["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| &e["entities"])
            .collect();
        assert_eq!(
            counts,
            [&json!(1), &json!(2), &json!(0), &Value::Null],
            "{logged}"
        );
        let text = lines(log(&dir)).await;
        assert!(
            text[3].contains("  — entities (no longer folds)"),
            "{text:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn with_no_app_a_batch_commits_here_and_says_what_it_did() {
        let dir = package("offline");
        let said = say(WorldCommands::Submit {
            dir: Some(dir.clone()),
            batch: Some(r#"{"ops": [{"SpawnEntity": {"entity": {"name": "lamp"}}}]}"#.into()),
            author: "claude".into(),
            message: Some("hang a lamp".into()),
            at: None,
            expected_revision: Some(0),
            out: Out::default(),
        })
        .await
        .unwrap();
        // No app drew it, so the lint alone.
        assert_eq!(
            said.out,
            [
                "committed revision 1: spawn #1 lamp",
                "Next: localgpt world lint checks what you built and names each problem",
            ]
        );
        let log = lines(log(&dir)).await;
        assert!(
            log[0].contains("claude") && log[0].contains("\"hang a lamp\""),
            "{log:?}"
        );

        // A stale read is refused, naming both revisions, and fails.
        let said = say(WorldCommands::Submit {
            dir: Some(dir.clone()),
            batch: Some(r#"[{"DeleteEntity": {"id": "lamp"}}]"#.into()),
            author: "claude".into(),
            message: None,
            at: None,
            expected_revision: Some(0),
            out: Out::default(),
        })
        .await
        .unwrap();
        assert!(said.failed, "{said:?}");
        assert!(said.err[0].starts_with("rejected: "), "{said:?}");
        assert!(said.err[0].contains("revision 1"), "{said:?}");

        // Reading one entity gives its fields, as a patch would change them.
        let said = say(WorldCommands::Get {
            names: vec![dir.to_string_lossy().into_owned(), "lamp".into()],
            at: None,
        })
        .await
        .unwrap();
        let lamp: Value = serde_json::from_str(&said.out[0]).unwrap();
        assert_eq!(lamp["name"], "lamp");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn what_only_a_window_knows_needs_the_app_and_says_so() {
        let dir = package("windowless");
        for command in [
            WorldCommands::Screenshot {
                dir: Some(dir.clone()),
                time_s: None,
                camera: None,
                out: Out::default(),
            },
            WorldCommands::Selection {
                dir: Some(dir.clone()),
                out: Out::default(),
            },
            WorldCommands::Proposals {
                dir: Some(dir.clone()),
                out: Out::default(),
            },
        ] {
            let said = say(command).await.unwrap();
            assert!(said.failed, "{said:?}");
            assert!(said.err[0].contains("needs the app"), "{said:?}");
            assert!(said.err[0].contains("localgpt-app --world"), "{said:?}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_world_is_the_folder_given_else_the_env_else_the_nearest_world_up() {
        let root = tempfile::tempdir().unwrap();
        let world = root.path().join("harbour.world");
        std::fs::create_dir_all(&world).unwrap();
        headless::run(&world, WorldCommand::Init { git: false }).unwrap();
        let inside = world.join("assets");
        std::fs::create_dir_all(&inside).unwrap();
        let (given, env) = (PathBuf::from("/a"), PathBuf::from("/b"));

        assert_eq!(
            resolve(Some(given.clone()), Some(env.clone()), &inside).unwrap(),
            given
        );
        assert_eq!(resolve(None, Some(env.clone()), &inside).unwrap(), env);
        assert_eq!(resolve(None, Some(PathBuf::new()), &inside).unwrap(), world);
        assert_eq!(resolve(None, None, &world).unwrap(), world);

        // A folder holding only a manifest.json — a web project's — is not
        // taken for a world on the way up, since opening one writes to it.
        let web = root.path().join("site");
        std::fs::create_dir_all(web.join("src")).unwrap();
        std::fs::write(web.join("manifest.json"), "{}").unwrap();
        let err = resolve(None, None, &web.join("src")).unwrap_err();
        assert!(err.to_string().contains("no world here"), "{err}");
    }

    #[test]
    fn a_first_argument_that_isnt_a_world_is_the_commands_own() {
        let world = package("first");
        assert_eq!(
            folder_first(Some(world.clone()), None),
            (Some(world.clone()), None)
        );
        assert_eq!(
            folder_first(Some(PathBuf::from("[{}]")), None),
            (None, Some("[{}]".to_string()))
        );
        assert_eq!(
            folder_first(Some(world.clone()), Some("main".into())),
            (Some(world.clone()), Some("main".to_string()))
        );
        std::fs::remove_dir_all(&world).ok();
    }

    #[test]
    fn every_command_and_flag_the_worlds_guide_names_is_one_this_cli_has() {
        // The guide is written into every live world; a command it names
        // that this CLI lacks would send an agent after nothing.
        let cli = WorldCommands::augment_subcommands(clap::Command::new("world"));
        let commands: Vec<&str> = cli.get_subcommands().map(|c| c.get_name()).collect();
        // A command's own subcommands' flags too: `shots coverage --scene`.
        let mut flags: Vec<String> = cli
            .get_subcommands()
            .flat_map(|c| std::iter::once(c).chain(c.get_subcommands()))
            .flat_map(|c| c.get_arguments())
            .filter_map(|a| a.get_long().map(|long| format!("--{long}")))
            .collect();
        // Clap's own, which a command has once it is built.
        flags.push("--help".into());
        let guide = live::AGENTS_GUIDE;
        let named: Vec<&str> = guide
            .split("localgpt world ")
            .skip(1)
            .filter_map(|rest| rest.split(|c: char| !c.is_ascii_lowercase()).next())
            .collect();
        assert!(named.len() > 10, "{named:?}");
        for command in named {
            assert!(commands.contains(&command), "the guide names `{command}`");
        }
        // The app's own flag, the one way the guide names its command line.
        let ours = guide.replace("localgpt-app --world", "");
        for word in ours.split(|c: char| c.is_whitespace() || "`()".contains(c)) {
            if let Some(flag) = word.strip_prefix("--") {
                let flag = format!(
                    "--{}",
                    flag.trim_end_matches(|c: char| !c.is_ascii_lowercase())
                );
                assert!(flags.contains(&flag), "the guide names `{flag}`");
            }
        }
    }

    #[test]
    fn the_worlds_guide_names_every_code_the_lint_can_give() {
        // An agent meets a code in `lint`'s output and looks for it in the
        // guide; and a code the guide names that the lint lost is a
        // promise it no longer keeps.
        let guide = live::AGENTS_GUIDE;
        let section = guide
            .split_once("`localgpt world lint`")
            .and_then(|(_, rest)| rest.split_once("\n- `localgpt world find"))
            .map(|(section, _)| section)
            .expect("the guide describes `localgpt world lint`");
        for rule in lint::RULES {
            assert!(
                section.contains(&format!("`{}`", rule.code)),
                "the guide does not name `{}`",
                rule.code
            );
        }
        // The other backticks are the example line, four flags, `show` and
        // the eight timed-output fields: no retired rule may hide among them.
        let named = section.matches('`').count() / 2;
        assert_eq!(named, lint::RULES.len() + 14, "{section}");
    }

    /// The user documentation's table of codes is the lint's own list: the
    /// same codes, in the same order, each a warning or a note as the lint
    /// has it and meaning what the lint says it means.
    #[test]
    fn the_user_docs_table_of_codes_is_the_lints_rules() {
        let page = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../website/content/docs/cli-commands.md");
        let docs = std::fs::read_to_string(&page).expect("the CLI's page in the user docs");
        let section = docs
            .split_once("### `world lint`")
            .and_then(|(_, rest)| rest.split_once("### `world find`"))
            .map(|(section, _)| section)
            .expect("the page describes `world lint`");
        let rows: Vec<(String, String, String)> = section
            .lines()
            .filter(|line| line.starts_with("| `"))
            .map(|line| {
                let cells: Vec<String> = line
                    .trim_matches('|')
                    .split('|')
                    .map(|cell| cell.trim().replace('`', ""))
                    .collect();
                assert_eq!(cells.len(), 3, "{line}");
                (cells[0].clone(), cells[1].clone(), cells[2].clone())
            })
            .collect();
        let rules: Vec<(String, String, String)> = lint::RULES
            .iter()
            .map(|rule| {
                (
                    rule.code.to_string(),
                    rule.severity.as_str().to_string(),
                    rule.what.to_string(),
                )
            })
            .collect();
        assert_eq!(rows, rules);
    }

    #[test]
    fn a_flag_fills_in_only_what_the_batch_does_not_say() {
        let body = envelope(
            json!({"ops": [], "author": "batch"}),
            "flag",
            Some("why".into()),
            Some("sha256:aa".into()),
            Some(3),
        )
        .unwrap();
        assert_eq!(
            body,
            json!({"ops": [], "author": "batch", "message": "why", "at": "sha256:aa", "expected_revision": 3})
        );
        assert!(envelope(json!("ops"), "a", None, None, None).is_err());
    }

    #[test]
    fn show_says_each_thing_in_a_line() {
        let world = json!({"meta": {"name": "harbour"}, "entities": [
            {"id": 2, "name": "jetty", "transform": {"position": [0.0, 0.5, -3.0]},
             "shape": {"Cuboid": {"x": 2, "y": 0.3, "z": 8}}},
            {"id": 3, "name": "lantern", "parent": 2,
             "transform": {"position": [2.0, 0.5, 1.25], "visible": false},
             "shape": {"Cylinder": {}}, "light": {"light_type": "point"},
             "behaviors": [{"Pulse": {}}]},
            {"id": 9, "name": "1A", "transform": {"position": [-0.004, 1.6, 4.0]},
             "ext-cinematography": {"camera": {}, "shot": {}}},
        ]});
        assert_eq!(
            outline(&world, "the head"),
            [
                "harbour, at the head: 3 entities",
                "#2 jetty  Cuboid  at (0, 0.5, -3)",
                "#3 lantern  Cylinder + point light  at (2, 0.5, 1.25)  in jetty  hidden  · Pulse",
                "#9 1A  shot  at (0, 1.6, 4)",
            ]
        );
    }

    /// Every command a step names is one this binary has, so a renamed
    /// command cannot leave a stale suggestion behind.
    #[test]
    fn every_command_a_next_step_names_is_a_world_command() {
        let commands = WorldCommands::augment_subcommands(clap::Command::new("world"));
        let receipt = |warnings: Value, on_screen: Value, branch: bool| {
            json!({"result": "committed", "revision": 2, "id": "sha256:cc", "parent": "sha256:bb",
                "branch": branch, "head": "sha256:bb", "changes": [], "spawned": {}, "stored": {},
                "warnings": warnings, "on_screen": on_screen})
        };
        let mut lines = Vec::new();
        for (warnings, on_screen, branch) in [
            (json!([]), json!(true), false),
            (json!(["gone"]), json!(true), false),
            (json!([]), json!(false), true),
            (json!([]), Value::Null, false),
        ] {
            lines.extend(receipt_lines(&receipt(warnings, on_screen, branch)));
        }
        let dir = package("next-steps");
        let world: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("manifest.json")).unwrap())
                .unwrap();
        std::fs::remove_dir_all(&dir).ok();
        lines.extend(
            find::find_json(&world, "the gizmo on the left", find::Viewpoint::App(None))
                .unwrap()
                .lines(),
        );
        let steps = next::read(&lines.join("\n"));
        assert!(steps.len() >= 6, "{steps:?}");
        for step in &steps {
            let names = next::names(step);
            assert!(!names.is_empty(), "{step} names nothing to call");
            for name in names {
                let command = name.strip_prefix("localgpt world ").unwrap_or(&name);
                assert!(
                    commands.find_subcommand(command).is_some(),
                    "{step} names {name}, which is no `localgpt world` command"
                );
            }
        }
    }

    /// A package with two cuboids of different sizes, a sphere, a light
    /// and an entity with nothing, committed here.
    fn mixed(name: &str) -> PathBuf {
        let dir = package(name);
        headless::run(
            &dir,
            WorldCommand::Submit {
                batch: json!({"ops": [
                    {"SpawnEntity": {"entity": {"name": "crate", "transform": {"position": [1, 0, 0]},
                        "shape": {"Cuboid": {"x": 1, "y": 2, "z": 0.5}}}}},
                    {"SpawnEntity": {"entity": {"name": "chest", "transform": {"position": [-1, 0, 0]},
                        "shape": {"Cuboid": {"x": 3, "y": 2, "z": 0.5}}}}},
                    {"SpawnEntity": {"entity": {"name": "ball", "shape": {"Sphere": {"radius": 0.25}}}}},
                    {"SpawnEntity": {"entity": {"name": "lamp", "light": {}}}},
                    {"SpawnEntity": {"entity": {"name": "marker"}}}
                ]}),
                author: "test".into(),
                message: None,
                at: None,
            },
        )
        .expect("mixed");
        dir
    }

    fn show(dir: &Path, grouped: bool, json: bool) -> WorldCommands {
        WorldCommands::Show {
            dir: Some(dir.to_path_buf()),
            at: None,
            grouped,
            bookmark: None,
            out: Out { json },
        }
    }

    #[tokio::test]
    async fn show_grouped_counts_and_sizes_each_group_with_its_members_beneath() {
        let dir = mixed("grouped");
        let plain = lines(show(&dir, false, false)).await;
        let grouped = lines(show(&dir, true, false)).await;
        // Each member's line is the one `show` prints for it, indented.
        let member = |name: &str| {
            let line = plain
                .iter()
                .find(|l| l.split_whitespace().nth(1) == Some(name))
                .unwrap_or_else(|| panic!("no {name} in {plain:?}"));
            format!("  {line}")
        };
        let name = dir.file_name().unwrap().to_str().unwrap().to_string();
        let header = plain[0].clone();
        assert!(header.ends_with(": 5 entities"), "{header}");
        assert_eq!(
            grouped,
            [
                format!("{header} in 4 groups"),
                "cuboid × 2  1–3 × 2 × 0.5 m".to_string(),
                member("crate"),
                member("chest"),
                "light × 1".to_string(),
                member("lamp"),
                "nothing to draw × 1".to_string(),
                member("marker"),
                "sphere × 1  0.5 × 0.5 × 0.5 m".to_string(),
                member("ball"),
            ],
            "{name}"
        );
        // At an entry: the base holds nothing.
        let base = lines(WorldCommands::Show {
            dir: Some(dir.clone()),
            at: Some("base".into()),
            grouped: true,
            bookmark: None,
            out: Out::default(),
        })
        .await;
        assert_eq!(base.len(), 1, "{base:?}");
        assert!(
            base[0].ends_with("at the base: 0 entities in 0 groups"),
            "{base:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn show_grouped_json_agrees_with_the_text_and_plain_json_is_the_manifest() {
        let dir = mixed("grouped-json");
        let text = lines(show(&dir, true, false)).await;
        let said = lines(show(&dir, true, true)).await;
        assert_eq!(said.len(), 1);
        let groups: Value = serde_json::from_str(&said[0]).unwrap();
        let groups = groups["groups"].as_array().unwrap();
        // A group line in the text is one not indented, after the header.
        let heads: Vec<&String> = text[1..].iter().filter(|l| !l.starts_with(' ')).collect();
        assert_eq!(groups.len(), heads.len());
        let mut members = text[1..].iter().filter(|l| l.starts_with("  "));
        for (group, head) in groups.iter().zip(heads) {
            let count = group["count"].as_u64().unwrap();
            assert!(
                head.starts_with(&format!("{} × {count}", group["label"].as_str().unwrap())),
                "{head} / {group}"
            );
            let ids = group["members"].as_array().unwrap();
            assert_eq!(ids.len() as u64, count);
            for id in ids {
                let line = members.next().unwrap();
                assert!(
                    line.starts_with(&format!("  #{} {}", id["id"], id["name"].as_str().unwrap())),
                    "{line} / {id}"
                );
            }
        }
        let cuboid = &groups[0];
        assert_eq!(cuboid["kind"], "shape");
        assert_eq!(
            cuboid["size"],
            json!({"min": [1.0, 2.0, 0.5], "max": [3.0, 2.0, 0.5]})
        );
        let light = groups.iter().find(|g| g["kind"] == "light").unwrap();
        assert!(light.get("size").is_none(), "{light}");
        // Without --grouped, --json is the manifest, as it was.
        let manifest = lines(show(&dir, false, true)).await;
        let manifest: Value = serde_json::from_str(&manifest[0]).unwrap();
        assert_eq!(manifest["entities"].as_array().unwrap().len(), 5);
        assert!(manifest.get("groups").is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_receipt_reads_the_same_whoever_committed() {
        let receipt = json!({"result": "committed", "revision": 4, "id": "sha256:0123456789abcdef0123",
            "parent": "sha256:ff", "branch": true, "head": "sha256:fedcba9876543210fedc",
            "changes": ["spawn #7 buoy"], "spawned": {"buoy": 7}, "stored": {"rope.png": "ab12.png"},
            "warnings": ["the bench it looks at is gone"], "on_screen": false});
        assert_eq!(
            receipt_lines(&receipt),
            [
                "committed revision 4 on a branch: spawn #7 buoy",
                "its tip is sha256:0123456789abcdef0123 (pass it as --at to go on); the head stays at sha256:fedcba987654",
                "  stored rope.png as ab12.png",
                "  the bench it looks at is gone",
                "  not on screen: the window shows another entry",
                "Next: localgpt world lint --at sha256:0123456789abcdef0123 checks what you built and names each problem",
            ]
        );
        let proposed =
            json!({"result": "proposed", "proposal": 3, "changes": ["delete #4"], "warnings": []});
        assert!(receipt_lines(&proposed)[0].starts_with("proposed #3: delete #4"));
        assert_eq!(
            receipt_lines(&proposed).len(),
            1,
            "a proposal suggests nothing"
        );
        assert_eq!(
            refusal_lines(&json!({"result": "busy", "why": "a replay is running"})),
            ["busy: a replay is running"]
        );
    }

    fn bookmark(dir: &Path, words: &[&str], at: Option<&str>) -> WorldCommands {
        let mut all = vec![dir.to_string_lossy().into_owned()];
        all.extend(words.iter().map(|w| w.to_string()));
        WorldCommands::Bookmark {
            words: all,
            at: at.map(str::to_string),
            rename: None,
            remove: None,
            out: Out::default(),
        }
    }

    #[tokio::test]
    async fn with_no_app_a_bookmark_is_made_listed_shown_renamed_and_removed() {
        let dir = package("bookmarks");
        submit(&dir, "lighthouse");
        submit(&dir, "jetty");
        let first = offline_log(&dir).unwrap()["entries"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();

        let said = lines(bookmark(&dir, &["before the jetty"], Some(&first))).await;
        assert_eq!(
            said,
            [
                format!("bookmarked {first} (r1) as \"before the jetty\""),
                // No window holds the world, so nothing to go to in it.
                "Next: localgpt world log lists it beside its entry".to_string(),
            ]
        );
        let log_now = lines(log(&dir)).await;
        assert!(
            log_now[0].ends_with("  ← bookmark \"before the jetty\""),
            "{log_now:?}"
        );
        assert!(!log_now[1].contains("bookmark"), "{log_now:?}");
        let tips_now = lines(tips(&dir)).await;
        assert!(
            !tips_now[0].contains("bookmark"),
            "e1 is no tip: {tips_now:?}"
        );

        // show --bookmark is show --at its entry.
        let by_name = lines(WorldCommands::Show {
            dir: Some(dir.clone()),
            at: None,
            grouped: false,
            bookmark: Some("before the jetty".into()),
            out: Out { json: true },
        })
        .await;
        let by_id = lines(WorldCommands::Show {
            dir: Some(dir.clone()),
            at: Some(first.clone()),
            grouped: false,
            bookmark: None,
            out: Out { json: true },
        })
        .await;
        assert_eq!(by_name, by_id);
        let unknown = say(WorldCommands::Show {
            dir: Some(dir.clone()),
            at: None,
            grouped: false,
            bookmark: Some("nowhere".into()),
            out: Out::default(),
        })
        .await;
        assert!(unknown.is_err(), "{unknown:?}");

        // The folder alone is a forgotten name: refused, nothing made. With
        // the folder first, a name that reads like a folder is a name.
        let forgotten = say(WorldCommands::Bookmark {
            words: vec![dir.to_string_lossy().into_owned()],
            at: None,
            rename: None,
            remove: None,
            out: Out::default(),
        })
        .await
        .map(|said| (said.out, said.err))
        .unwrap_err()
        .to_string();
        // What happened, then the fix: the name after the folder.
        assert!(
            forgotten.starts_with(&format!(
                "name the bookmark: \"{}\" is a folder with a manifest.json, so it was read as \
                 the world and no name is left. The name comes after the folder: localgpt \
                 world bookmark <dir> <name>.",
                dir.display()
            )),
            "{forgotten}"
        );
        let before = LiveWorld::open(&dir).unwrap().bookmarks();
        assert_eq!(before.len(), 1, "{before:?}");
        // Beside --rename or --remove, a name before the flag is refused
        // with what applies there, not taken for the folder.
        for (rename, remove) in [
            (Some(vec!["moat".to_string(), "keep".to_string()]), None),
            (None, Some("moat".to_string())),
        ] {
            let refused = say(WorldCommands::Bookmark {
                words: vec![dir.to_string_lossy().into_owned(), "moat".into()],
                at: None,
                rename,
                remove,
                out: Out::default(),
            })
            .await
            .map(|said| (said.out, said.err))
            .unwrap_err()
            .to_string();
            assert_eq!(
                refused,
                "with --rename or --remove, only the world's folder comes before the flag, \
                 and the names follow it: localgpt world bookmark [<dir>] --rename <old> <new>, \
                 or localgpt world bookmark [<dir>] --remove <name>"
            );
            assert_eq!(LiveWorld::open(&dir).unwrap().bookmarks(), before);
        }
        let named = lines(bookmark(&dir, &["harbour.world"], None)).await;
        assert!(named[0].ends_with("as \"harbour.world\""), "{named:?}");
        lines(WorldCommands::Bookmark {
            words: vec![dir.to_string_lossy().into_owned()],
            at: None,
            rename: None,
            remove: Some("harbour.world".into()),
            out: Out::default(),
        })
        .await;

        // With no window, what is on screen is the head.
        let current = lines(bookmark(&dir, &["now"], Some("current"))).await;
        let head = offline_log(&dir).unwrap()["head"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            current[0].starts_with(&format!("bookmarked {head} (r2)")),
            "{current:?}"
        );

        // Refused: main.
        let refused = say(bookmark(&dir, &["main"], None)).await.unwrap();
        assert!(refused.failed, "{refused:?}");
        assert!(refused.err[0].contains("names the head"), "{refused:?}");

        let renamed = lines(WorldCommands::Bookmark {
            words: vec![dir.to_string_lossy().into_owned()],
            at: None,
            rename: Some(vec!["before the jetty".into(), "first light".into()]),
            remove: None,
            out: Out::default(),
        })
        .await;
        assert_eq!(
            renamed,
            [format!(
                "renamed bookmark \"before the jetty\" to \"first light\", at {first} (r1)"
            )]
        );
        let removed = lines(WorldCommands::Bookmark {
            words: vec![dir.to_string_lossy().into_owned()],
            at: None,
            rename: None,
            remove: Some("first light".into()),
            out: Out::default(),
        })
        .await;
        assert_eq!(
            removed,
            [format!(
                "removed bookmark \"first light\"; it named {first} (r1)"
            )]
        );

        // A ref naming an entry the log does not hold is listed at the end.
        let path = dir.join("package.json");
        let mut package: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        package["refs"]["archived"] = json!("sha256:gone");
        std::fs::write(&path, package.to_string()).unwrap();
        let log_now = lines(log(&dir)).await;
        assert_eq!(
            log_now.last().unwrap(),
            "bookmark \"archived\" names no entry in this log"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn with_the_window_at_the_base_a_bookmark_of_what_it_shows_is_refused_here() {
        let app = fake_app(vec![(
            "GET",
            "/log",
            200,
            json!({"entries": [], "head": "sha256:aa", "current": null, "bookmarks": {}}),
        )]);
        let dir = app.dir.path().to_path_buf();
        let refused = say(bookmark(&dir, &["start"], Some("current")))
            .await
            .map(|said| (said.out, said.err))
            .unwrap_err()
            .to_string();
        assert!(
            refused.starts_with("the window shows the base, the world before any edit"),
            "{refused}"
        );
        let sent = app.sent.lock().unwrap();
        assert!(
            sent.iter().all(|s| s.method != "POST"),
            "nothing is asked of the app"
        );
    }

    #[tokio::test]
    async fn with_an_app_a_bookmark_is_its_and_goto_asks_for_it_by_name() {
        let app = fake_app(vec![
            (
                "POST",
                "/bookmark",
                200,
                json!({"result": "bookmarked", "name": "moat", "at": "sha256:aa",
                       "revision": 3, "bookmarks": {"moat": "sha256:aa"}}),
            ),
            (
                "POST",
                "/goto",
                200,
                json!({"result": "sought", "tip": "sha256:aa", "revision": 3, "changes": []}),
            ),
            (
                "GET",
                "/log",
                200,
                json!({"entries": [], "head": "sha256:aa", "current": "sha256:bb", "bookmarks": {}}),
            ),
        ]);
        let dir = app.dir.path().to_path_buf();
        let said = lines(bookmark(&dir, &["moat"], None)).await;
        assert_eq!(
            said,
            [
                "bookmarked sha256:aa (r3) as \"moat\"",
                "Next: localgpt world goto --bookmark \"moat\" shows it in the window",
                "Next: localgpt world log lists it beside its entry",
            ]
        );
        // The steps it names are real commands.
        for step in next::read(&said.join("\n")) {
            for name in next::names(&step) {
                assert!(
                    ["localgpt world goto", "localgpt world log"].contains(&name.as_str()),
                    "{name}"
                );
            }
        }
        lines(WorldCommands::Goto {
            dir: Some(dir.clone()),
            tip: None,
            bookmark: Some("moat".into()),
            out: Out::default(),
        })
        .await;
        let both = say(WorldCommands::Goto {
            dir: Some(dir.clone()),
            tip: Some("sha256:aa".into()),
            bookmark: Some("moat".into()),
            out: Out::default(),
        })
        .await;
        assert!(both.is_err(), "an entry and a bookmark: {both:?}");
        // `--at current` is the entry the window shows.
        lines(bookmark(&dir, &["here"], Some("current"))).await;
        let sent = app.sent.lock().unwrap();
        let posted: Vec<(&str, &Value)> = sent
            .iter()
            .filter(|s| s.method == "POST")
            .map(|s| (s.target.as_str(), &s.body))
            .collect();
        assert_eq!(
            posted,
            [
                ("/bookmark", &json!({"name": "moat", "at": null})),
                ("/goto", &json!({"bookmark": "moat"})),
                ("/bookmark", &json!({"name": "here", "at": "sha256:bb"})),
            ]
        );
    }

    /// What a stand-in for the open app was sent.
    #[derive(Debug, Clone)]
    struct Sent {
        method: String,
        target: String,
        auth: String,
        body: Value,
    }

    /// A stand-in for the open app: a world folder whose endpoint answers
    /// each `(method, path)` with a canned reply, keeping what it was sent.
    struct FakeApp {
        dir: tempfile::TempDir,
        sent: Arc<Mutex<Vec<Sent>>>,
    }

    fn fake_app(replies: Vec<(&'static str, &'static str, u16, Value)>) -> FakeApp {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".live")).unwrap();
        std::fs::write(dir.path().join("manifest.json"), "{}").unwrap();
        std::fs::write(
            dir.path().join(".live/endpoint.json"),
            json!({"url": url, "token": "secret"}).to_string(),
        )
        .unwrap();
        let sent = Arc::new(Mutex::new(Vec::new()));
        let keep = sent.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                // The holder's look connects and sends nothing.
                let Some(request) = read_request(&stream) else {
                    continue;
                };
                let path = request.target.split('?').next().unwrap_or_default();
                let (status, reply) = replies
                    .iter()
                    .find(|(m, p, ..)| *m == request.method && *p == path)
                    .map(|(.., status, reply)| (*status, reply.clone()))
                    .unwrap_or((404, json!({"error": "no such endpoint"})));
                keep.lock().unwrap().push(request);
                // A string is sent as written: a reply in the app's own
                // spelling, pretty-printed, numbers as it wrote them.
                let text = match reply {
                    Value::String(text) => text,
                    reply => reply.to_string(),
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                );
            }
        });
        FakeApp { dir, sent }
    }

    fn read_request(stream: &TcpStream) -> Option<Sent> {
        let mut reader = BufReader::new(stream.try_clone().ok()?);
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let mut words = line.split_whitespace();
        let (method, target) = (words.next()?.to_string(), words.next()?.to_string());
        let (mut length, mut auth) = (0, String::new());
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).ok()?;
            let header = header.trim_end();
            if header.is_empty() {
                break;
            }
            let (key, value) = header.split_once(':')?;
            match key.to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().ok()?,
                "authorization" => auth = value.trim().to_string(),
                _ => {}
            }
        }
        let mut body = vec![0; length];
        std::io::Read::read_exact(&mut reader, &mut body).ok()?;
        Some(Sent {
            method,
            target,
            auth,
            body: serde_json::from_slice(&body).unwrap_or_default(),
        })
    }

    #[tokio::test]
    async fn with_an_app_open_a_batch_goes_to_it_with_the_token_from_the_folder() {
        let app = fake_app(vec![(
            "POST",
            "/ops",
            200,
            json!({"result": "committed", "revision": 7, "id": "sha256:aa", "parent": null,
                   "branch": false, "head": "sha256:aa", "on_screen": true,
                   "changes": ["spawn #12 lamp"], "spawned": {"lamp": 12}, "stored": {}, "warnings": []}),
        )]);
        let said = say(WorldCommands::Submit {
            dir: Some(app.dir.path().to_path_buf()),
            batch: Some(r#"[{"SpawnEntity": {"entity": {"name": "lamp"}}}]"#.into()),
            author: "claude".into(),
            message: Some("a lamp by the crate".into()),
            at: None,
            expected_revision: Some(6),
            out: Out::default(),
        })
        .await
        .unwrap();
        assert_eq!(
            said.out,
            [
                "committed revision 7: spawn #12 lamp",
                "Next: localgpt world lint checks what you built and names each problem",
                "Next: localgpt world screenshot shows it as the person sees it",
            ]
        );
        let sent = app.sent.lock().unwrap();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0].auth, "Bearer secret");
        assert_eq!(
            sent[0].body,
            json!({"ops": [{"SpawnEntity": {"entity": {"name": "lamp"}}}], "author": "claude",
                   "message": "a lamp by the crate", "expected_revision": 6})
        );
    }

    #[tokio::test]
    async fn the_apps_refusals_and_proposals_are_said_and_a_refusal_fails() {
        let app = fake_app(vec![
            (
                "POST",
                "/ops",
                422,
                json!({"result": "rejected", "errors": ["op 1 (SpawnEntity): unknown field `colour`"]}),
            ),
            (
                "POST",
                "/undo",
                202,
                json!({"result": "proposed", "proposal": 2, "changes": ["delete #4"], "warnings": []}),
            ),
        ]);
        let dir = Some(app.dir.path().to_path_buf());
        let said = say(WorldCommands::Submit {
            dir: dir.clone(),
            batch: Some(r#"[{"SpawnEntity": {"entity": {"name": "x", "colour": 1}}}]"#.into()),
            author: "claude".into(),
            message: None,
            at: None,
            expected_revision: None,
            out: Out::default(),
        })
        .await
        .unwrap();
        assert!(said.failed);
        assert_eq!(
            said.err,
            ["rejected: op 1 (SpawnEntity): unknown field `colour`"]
        );

        let said = say(WorldCommands::Undo {
            dir,
            take_back: TakeBack {
                author: "claude".into(),
                at: None,
                own: true,
            },
            out: Out { json: true },
        })
        .await
        .unwrap();
        assert!(!said.failed, "a proposal is not a failure");
        let reply: Value = serde_json::from_str(&said.out[0]).unwrap();
        assert_eq!(reply["proposal"], 2);
        let sent = app.sent.lock().unwrap();
        assert_eq!(sent[1].body, json!({"author": "claude", "own": true}));
    }

    /// With an app open, the groups are made of the app's `/world` answer:
    /// the manifest as an app serializes it, here a real package's, which
    /// must read as a world. `--at current` asks the app for what its
    /// window shows; `shown` is what the shim's `world_show` returns.
    #[tokio::test]
    async fn show_grouped_reads_the_apps_world_when_one_is_open() {
        let package = mixed("grouped-app");
        let manifest: Value =
            serde_json::from_str(&std::fs::read_to_string(package.join(live::MANIFEST)).unwrap())
                .unwrap();
        std::fs::remove_dir_all(&package).ok();
        let app = fake_app(vec![("GET", "/world", 200, manifest)]);
        let dir = app.dir.path().to_path_buf();
        let ask = |at: Option<&str>| WorldCommands::Show {
            dir: Some(dir.clone()),
            at: at.map(str::to_string),
            grouped: true,
            bookmark: None,
            out: Out::default(),
        };
        let bounded = std::time::Duration::from_secs(5);
        let head = tokio::time::timeout(bounded, lines(ask(None)))
            .await
            .expect("answered in time");
        assert!(
            head[0].ends_with("at the head: 5 entities in 4 groups"),
            "{head:?}"
        );
        assert_eq!(head[1], "cuboid × 2  1–3 × 2 × 0.5 m");
        assert!(head.contains(&"sphere × 1  0.5 × 0.5 × 0.5 m".to_string()));

        let current = tokio::time::timeout(bounded, lines(ask(Some("current"))))
            .await
            .expect("answered in time");
        assert!(
            current[0].ends_with("at the entry on screen: 5 entities in 4 groups"),
            "{current:?}"
        );
        assert_eq!(current[1..], head[1..]);
        let tool = tokio::time::timeout(bounded, shown(&dir, Some("current"), true, false))
            .await
            .expect("answered in time")
            .unwrap();
        assert_eq!(tool, current);

        let sent = app.sent.lock().unwrap();
        let asked: Vec<&str> = sent.iter().map(|s| s.target.as_str()).collect();
        assert_eq!(
            asked,
            ["/world", "/world?tip=current", "/world?tip=current"]
        );
    }

    #[tokio::test]
    async fn with_an_app_open_reads_come_from_it_and_mark_what_it_shows() {
        let app = fake_app(vec![
            (
                "GET",
                "/log",
                200,
                json!({"revision": 2, "head": "sha256:bb", "current": "sha256:aa", "entries": [
                    {"id": "sha256:aa", "parent": null, "revision": 1, "author": "yi", "message": null, "changes": ["spawn #1 jetty"]},
                    {"id": "sha256:bb", "parent": "sha256:aa", "revision": 2, "author": "claude", "message": "a lamp", "changes": ["spawn #2 lamp"]},
                ]}),
            ),
            (
                "GET",
                "/world",
                200,
                json!({"meta": {"name": "harbour"}, "entities": [
                    {"id": 1, "name": "jetty", "transform": {"position": [0, 0, 0]}},
                    {"id": 2, "name": "lamp", "transform": {"position": [1, 2, 3]}},
                ]}),
            ),
        ]);
        let dir = app.dir.path().to_path_buf();
        let log = lines(log(&dir)).await;
        assert_eq!(
            log,
            [
                "sha256:aa r1   yi         spawn #1 jetty  ← on screen",
                "sha256:bb r2   claude     \"a lamp\" spawn #2 lamp  ← head",
            ]
        );

        let said = say(WorldCommands::Get {
            names: vec![
                dir.to_string_lossy().into_owned(),
                "#2".into(),
                "mast".into(),
            ],
            at: Some("current".into()),
        })
        .await
        .unwrap();
        assert_eq!(
            said.out,
            [r#"{"id":2,"name":"lamp","transform":{"position":[1,2,3]}}"#]
        );
        assert_eq!(said.err, ["nothing called mast at the entry on screen"]);
        assert!(said.failed);
        let sent = app.sent.lock().unwrap();
        assert_eq!(sent.last().unwrap().target, "/world?tip=current");
    }

    /// A room with two chairs, a figure, and a camera looking in from +Z.
    fn furnish(dir: &Path) {
        let chair = |name: &str, x: f32, colour: [f32; 4]| {
            json!({"SpawnEntity": {"entity": {"name": name,
                "transform": {"position": [x, 0.45, 0.0]},
                "shape": {"Cuboid": {"x": 0.5, "y": 0.9, "z": 0.5}},
                "material": {"color": colour}}}})
        };
        headless::run(
            dir,
            WorldCommand::Submit {
                batch: json!({"ops": [
                    {"SpawnEntity": {"entity": {"name": "floor",
                        "transform": {"position": [0.0, -0.05, 0.0]},
                        "shape": {"Cuboid": {"x": 8.0, "y": 0.1, "z": 6.0}}}}},
                    {"SpawnEntity": {"entity": {"name": "wall-back",
                        "transform": {"position": [0.0, 1.5, -3.05]},
                        "shape": {"Cuboid": {"x": 8.0, "y": 3.0, "z": 0.1}}}}},
                    chair("chair-a", -2.0, [0.8, 0.1, 0.1, 1.0]),
                    chair("chair-b", 2.0, [0.1, 0.2, 0.8, 1.0]),
                    {"SpawnEntity": {"entity": {"name": "1A",
                        "transform": {"position": [0.0, 1.6, 5.0]},
                        "ext-cinematography": {"camera": {"aim": [0.0, 1.0, 0.0]},
                            "shot": {"scene": "1", "order": 1, "size": "WS"}}}}},
                ]}),
                author: "test".into(),
                message: None,
                at: None,
            },
        )
        .expect("a room");
    }

    fn lint(dir: &Path, strict: bool, json: bool) -> WorldCommands {
        WorldCommands::Lint {
            dir: Some(dir.to_path_buf()),
            at: None,
            time_s: None,
            strict,
            out: Out { json },
        }
    }

    #[tokio::test]
    async fn lint_says_what_a_camera_sees_and_what_is_wrong_with_no_app_open() {
        let dir = package("lint");
        furnish(&dir);
        let said = lines(lint(&dir, true, false)).await;
        assert!(said[0].starts_with("1A    WS"), "{said:?}");
        assert!(
            said[0].contains("chair-a") && said[0].contains("chair-b"),
            "{said:?}"
        );
        assert_eq!(said.last().unwrap(), "ok: nothing to flag in 5 entities");

        // A figure placed at its feet, and the camera pushed into the wall.
        headless::run(
            &dir,
            WorldCommand::Submit {
                batch: json!({"ops": [
                    {"SpawnEntity": {"entity": {"name": "MAYA",
                        "shape": {"Capsule": {"radius": 0.18, "half_length": 0.67}}}}},
                    {"ModifyEntity": {"id": "1A", "patch": {"transform": {"position": [0.0, 1.6, -3.05]}}}},
                ]}),
                author: "test".into(),
                message: None,
                at: None,
            },
        )
        .expect("two mistakes");
        let said = lines(lint(&dir, false, false)).await;
        let at = |needle: &str| {
            said.iter()
                .position(|line| line == needle)
                .unwrap_or_else(|| panic!("no {needle:?} in {said:#?}"))
        };
        let inside = at("warning[camera-inside]: 1A is inside wall-back");
        assert!(
            said[inside + 1].starts_with("    move 1A out of wall-back"),
            "{said:?}"
        );
        let sunk = at("note[sunk]: MAYA is 0.85 m into floor");
        assert!(
            said[sunk + 1].contains("y 0.85 stands it on floor"),
            "{said:?}"
        );
        assert!(
            said.last()
                .unwrap()
                .starts_with("2 warnings, 1 note in 6 entities")
                || said
                    .last()
                    .unwrap()
                    .starts_with("1 warning, 1 note in 6 entities"),
            "{said:?}"
        );

        // Advice is not failure, unless it is asked to be.
        let strict = say(lint(&dir, true, false)).await.unwrap();
        assert!(strict.failed && strict.err.is_empty(), "{strict:?}");
        assert_eq!(strict.out, said, "the same lines, on stdout");
        let json = say(lint(&dir, false, true)).await.unwrap();
        let report: Value = serde_json::from_str(&json.out[0]).unwrap();
        assert_eq!(report["ok"], false);
        assert_eq!(report["shots"][0]["name"], "1A");
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == "sunk" && d["entities"] == json!(["MAYA", "floor"])),
            "{report}"
        );
        assert!(!json.failed);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// One of the tracked-dolly scene's batches (`stage`, `keys` or
    /// `refused`) as an author sends it: the fixture the world-agent crate's
    /// tests share (`tests/tracked-dolly.json`).
    fn tracked_dolly(batch: &str) -> String {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../world-agent/tests/tracked-dolly.json");
        let scene: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        json!({"ops": scene[batch]["ops"]}).to_string()
    }

    fn submitted(dir: &Path, batch: String) -> WorldCommands {
        WorldCommands::Submit {
            dir: Some(dir.to_path_buf()),
            batch: Some(batch),
            author: "test".into(),
            message: None,
            at: None,
            expected_revision: None,
            out: Out::default(),
        }
    }

    fn timed_lint(dir: &Path, time_s: f64) -> WorldCommands {
        WorldCommands::Lint {
            dir: Some(dir.to_path_buf()),
            at: None,
            time_s: Some(time_s),
            strict: false,
            out: Out { json: true },
        }
    }

    fn pose<'a>(report: &'a Value, name: &str) -> &'a Value {
        report["poses"]
            .as_array()
            .and_then(|poses| poses.iter().find(|pose| pose["name"] == name))
            .unwrap_or_else(|| panic!("no pose for {name}: {report}"))
    }

    /// Within the format's conformance tolerance, 1e-6, for metres and
    /// degrees.
    fn near(actual: &Value, expected: [f64; 3], what: &str) {
        for (axis, expected) in expected.into_iter().enumerate() {
            let value = actual[axis].as_f64().unwrap_or(f64::NAN);
            assert!(
                (value - expected).abs() <= 1e-6,
                "{what}: {actual} is not {expected} on axis {axis}"
            );
        }
    }

    /// The tracked-dolly scene through the commands, with no app: a
    /// parented actor and a dolly staged by spawns and keyed by patches,
    /// linted at the clip's start, middle and end; verified, and read again
    /// by a fresh command as a reopened package is; then a batch with a bad
    /// key refused whole, the files as they were.
    #[tokio::test]
    async fn a_keyed_package_lints_at_a_time_with_no_app_and_refuses_a_bad_key_whole() {
        let dir = package("timed-lint");
        for (batch, revision) in [("stage", 1), ("keys", 2)] {
            let said = say(submitted(&dir, tracked_dolly(batch))).await.unwrap();
            assert!(!said.failed, "{said:?}");
            let committed = format!("committed revision {revision}");
            assert!(said.out[0].starts_with(&committed), "{said:?}");
        }
        // The head is 2 m across from the lens, 0.4 m below it and 6 m
        // ahead all the way along: the dolly and the actor move together.
        let focus = (2.0_f64 * 2.0 + 0.4 * 0.4 + 6.0 * 6.0).sqrt();
        let mut reports = Vec::new();
        for (time_s, x, turn) in [(0.0, 0.0, 0.0), (2.0, 2.0, 90.0), (4.0, 4.0, 180.0)] {
            let said = say(timed_lint(&dir, time_s)).await.unwrap();
            assert!(!said.failed, "{said:?}");
            let report: Value = serde_json::from_str(&said.out[0]).unwrap();
            assert_eq!(report["time_s"], time_s);
            let actor = pose(&report, "actor");
            near(&actor["local"]["position"], [x, 0.0, 0.0], "actor");
            near(
                &actor["local"]["rotation_degrees"],
                [0.0, turn, 0.0],
                "turn",
            );
            near(&actor["local"]["scale"], [1.0; 3], "actor's scale");
            near(
                &pose(&report, "actor.head")["origin"],
                [x, 1.6, 0.0],
                "head",
            );
            near(
                &pose(&report, "dolly")["origin"],
                [x - 2.0, 2.0, 6.0],
                "dolly",
            );
            let shot = &report["shots"][0];
            assert_eq!(shot["aims_at"], "actor.head");
            near(&shot["position"], [x - 2.0, 2.0, 6.0], "the lens");
            let distance = shot["focus_distance_m"].as_f64().unwrap();
            assert!(
                (distance - focus).abs() <= 1e-6,
                "{distance} is not {focus}"
            );
            reports.push(report);
        }
        // In text, the second it was read at comes first, then the camera.
        let said = say(WorldCommands::Lint {
            dir: Some(dir.clone()),
            at: None,
            time_s: Some(2.0),
            strict: false,
            out: Out::default(),
        })
        .await
        .unwrap();
        assert!(!said.failed, "{said:?}");
        assert_eq!(said.out[0], "at 2 s", "{said:?}");
        assert!(said.out[1].contains("dolly"), "{said:?}");

        let files =
            || ["manifest.json", "ops.jsonl"].map(|file| std::fs::read(dir.join(file)).unwrap());
        let verified = say(WorldCommands::Verify {
            dir: Some(dir.clone()),
            out: Out::default(),
        })
        .await
        .unwrap();
        assert!(!verified.failed, "{verified:?}");
        // Read again by a fresh command over the files alone: the very
        // numbers, and nothing written.
        let before = files();
        let again = say(timed_lint(&dir, 2.0)).await.unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&again.out[0]).unwrap(),
            reports[1]
        );
        assert_eq!(files(), before, "a lint writes nothing");

        // A right op beside a key at a time already keyed: neither lands.
        let refused = say(submitted(&dir, tracked_dolly("refused")))
            .await
            .unwrap();
        assert!(refused.failed, "exit 1: {refused:?}");
        let [error] = &refused.err[..] else {
            panic!("one reason: {refused:?}")
        };
        assert!(
            error.starts_with(
                "rejected: op 1: /ModifyEntity/patch/ext-cinematography/track/channels/translation/1/time_s"
            ),
            "{error}"
        );
        assert_eq!(files(), before, "the refused batch wrote nothing");
        let again = say(timed_lint(&dir, 2.0)).await.unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&again.out[0]).unwrap(),
            reports[1]
        );
        let verified = say(WorldCommands::Verify {
            dir: Some(dir.clone()),
            out: Out::default(),
        })
        .await
        .unwrap();
        assert!(!verified.failed, "{verified:?}");

        // A time that is not one is refused before anything is read.
        for bad in [-1.0, f64::NAN, f64::INFINITY] {
            let error = say(timed_lint(&dir, bad)).await.expect_err("not a time");
            assert_eq!(error.to_string(), lint::TIME_RULE);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A track that does not read, in a package written by hand (the
    /// authority would have refused the batch): a timed lint is an error
    /// that names the entity and the field, never the base pose instead.
    #[tokio::test]
    async fn a_timed_lint_of_a_track_that_does_not_read_names_the_entity_and_the_field() {
        let dir = package("unreadable-track");
        let manifest = json!({"version": 3, "meta": {"name": "unreadable"}, "entities": [
            {"id": 1, "name": "walker", "ext-cinematography": {"track": {"channels": {
                "translation": [{"time_s": 0, "value": [0, 0, 0]},
                                {"time_s": 0, "value": [1, 0, 0]}]}}}}]});
        std::fs::write(
            dir.join(live::MANIFEST),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        let error = say(timed_lint(&dir, 1.0))
            .await
            .expect_err("a track that does not read")
            .to_string();
        assert!(error.starts_with("entity \"walker\" (#1): "), "{error}");
        assert!(
            error.contains("/ext-cinematography/track/channels/translation/1/time_s"),
            "{error}"
        );
        // Untimed, the lint reads no track, and reports as it always did.
        let said = say(WorldCommands::Lint {
            dir: Some(dir.clone()),
            at: None,
            time_s: None,
            strict: true,
            out: Out::default(),
        })
        .await
        .unwrap();
        assert!(!said.failed, "{said:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A screenshot's lines say the moment only when one was asked for:
    /// through a camera, from the person's view, or neither.
    #[test]
    fn a_screenshot_says_its_moment_only_when_it_was_asked_for_one() {
        let plain = json!({"path": "/w/.live/shot-1.png", "revision": 3, "tip": "sha256:aa",
                           "at_head": true});
        assert_eq!(
            screenshot_lines(&plain),
            ["/w/.live/shot-1.png", "of revision 3, the head"]
        );
        let mut timed = plain.clone();
        timed["at_head"] = json!(false);
        timed["time_s"] = json!(1.5);
        timed["camera"] = Value::Null;
        assert_eq!(
            screenshot_lines(&timed),
            [
                "/w/.live/shot-1.png",
                "of revision 3, not the head: the window shows another entry",
                "at 1.5 s, from the person's view"
            ]
        );
        timed["camera"] = json!({"id": 5, "name": "dolly"});
        assert_eq!(screenshot_lines(&timed)[2], "at 1.5 s through #5 dolly");
    }

    /// `world screenshot --time-s --camera` asks the open app for that moment
    /// through that camera, says which it got, and refuses a time that is
    /// not one before asking anything.
    #[tokio::test]
    async fn a_screenshot_asks_the_app_for_a_moment_and_a_camera_and_says_them() {
        let reply = json!({"path": "/w/.live/shot-1.png", "revision": 2, "tip": "sha256:aa",
                           "at_head": true, "time_s": 2.0, "camera": {"id": 5, "name": "dolly"}});
        let app = fake_app(vec![("GET", "/screenshot", 200, reply.clone())]);
        let dir = app.dir.path().to_path_buf();
        let shot = |time_s, camera: Option<&str>, json| WorldCommands::Screenshot {
            dir: Some(dir.clone()),
            time_s,
            camera: camera.map(str::to_string),
            out: Out { json },
        };
        let sent = || app.sent.lock().unwrap().clone();

        let said = say(shot(Some(2.0), Some("dolly"), false)).await.unwrap();
        assert_eq!(
            said.out,
            [
                "/w/.live/shot-1.png",
                "of revision 2, the head",
                "at 2 s through #5 dolly"
            ]
        );
        assert_eq!(
            sent().last().unwrap().target,
            "/screenshot?time_s=2&camera=dolly"
        );
        let said = say(shot(Some(0.25), Some("#5"), true)).await.unwrap();
        assert_eq!(serde_json::from_str::<Value>(&said.out[0]).unwrap(), reply);
        assert_eq!(
            sent().last().unwrap().target,
            "/screenshot?time_s=0.25&camera=%235"
        );
        // Neither: the person's view now, asked as it always was.
        say(shot(None, None, false)).await.unwrap();
        assert_eq!(sent().last().unwrap().target, "/screenshot");

        let asked = sent().len();
        for bad in [-1.0, f64::NAN, f64::NEG_INFINITY] {
            let error = say(shot(Some(bad), None, false))
                .await
                .expect_err("not a time");
            assert_eq!(error.to_string(), lint::TIME_RULE);
        }
        say(shot(None, Some(" "), false))
            .await
            .expect_err("no camera");
        assert_eq!(sent().len(), asked, "nothing reached the app");

        // The app's refusal is said as it said it, and exits 1.
        let app = fake_app(vec![(
            "GET",
            "/screenshot",
            404,
            json!({"error": "no camera entity 'ghost'"}),
        )]);
        let said = say(WorldCommands::Screenshot {
            dir: Some(app.dir.path().to_path_buf()),
            time_s: None,
            camera: Some("ghost".into()),
            out: Out::default(),
        })
        .await
        .unwrap();
        assert!(said.failed);
        assert_eq!(said.err, ["no camera entity 'ghost'"]);
        assert!(said.out.is_empty());
        // Under --json, the refusal on stdout as one line, and exit 1.
        let said = say(WorldCommands::Screenshot {
            dir: Some(app.dir.path().to_path_buf()),
            time_s: None,
            camera: Some("ghost".into()),
            out: Out { json: true },
        })
        .await
        .unwrap();
        assert!(said.failed, "{said:?}");
        assert_eq!(said.out, ["{\"error\":\"no camera entity 'ghost'\"}"]);
        assert!(said.err.is_empty(), "{said:?}");

        // An app older than the moment and the camera answers as it always
        // has, with the person's view now: that is not what was asked.
        let older = fake_app(vec![(
            "GET",
            "/screenshot",
            200,
            json!({"path": "/w/.live/shot-3.png", "revision": 2, "tip": "sha256:aa",
                   "at_head": true}),
        )]);
        let at = |time_s, camera: Option<&str>, json| WorldCommands::Screenshot {
            dir: Some(older.dir.path().to_path_buf()),
            time_s,
            camera: camera.map(str::to_string),
            out: Out { json },
        };
        for (time_s, camera) in [(Some(2.0), None), (None, Some("dolly"))] {
            let said = say(at(time_s, camera, false)).await.unwrap();
            assert!(said.failed, "{said:?}");
            assert_eq!(said.err, [OWN_VIEW]);
            assert!(said.out.is_empty(), "{said:?}");
            let said = say(at(time_s, camera, true)).await.unwrap();
            assert!(said.failed, "{said:?}");
            assert_eq!(said.out, [json!({"error": OWN_VIEW}).to_string()]);
            assert!(said.err.is_empty(), "{said:?}");
        }
        // Asked for nothing, it is the picture it always was.
        let said = say(at(None, None, false)).await.unwrap();
        assert!(!said.failed, "{said:?}");
        assert_eq!(said.out[0], "/w/.live/shot-3.png");

        // Under --json, the reply as the app wrote it, on one line: the
        // time it read back is the one printed, not one parsed again.
        let pretty = "{\n  \"at_head\": true,\n  \"camera\": null,\n  \"path\": \"/w/.live/shot 2.png\",\n  \"revision\": 2,\n  \"time_s\": 0.10\n}\n";
        let app = fake_app(vec![("GET", "/screenshot", 200, json!(pretty))]);
        let said = say(WorldCommands::Screenshot {
            dir: Some(app.dir.path().to_path_buf()),
            time_s: Some(0.1),
            camera: None,
            out: Out { json: true },
        })
        .await
        .unwrap();
        assert!(!said.failed, "{said:?}");
        assert_eq!(
            said.out,
            [
                "{\"at_head\":true,\"camera\":null,\"path\":\"/w/.live/shot 2.png\",\"revision\":2,\"time_s\":0.10}"
            ]
        );
    }

    /// Off a real command line: a negative time reaches the command, which
    /// refuses it in the words the shim and the app use, rather than being
    /// taken for a flag; a camera's `#id` arrives as written; a time that is
    /// not a number is clap's to refuse.
    #[test]
    fn a_time_and_a_camera_come_off_the_command_line_as_written() {
        use super::super::{Cli, Commands};
        use clap::Parser as _;

        let world = |argv: &[&str]| match Cli::try_parse_from(argv)
            .unwrap_or_else(|e| panic!("{argv:?}: {e}"))
            .command
        {
            Commands::World { command } => command,
            _ => panic!("{argv:?} is not `world`"),
        };
        let argv = [
            "localgpt", "world", "lint", "w.world", "--time-s", "-1", "--json",
        ];
        let WorldCommands::Lint {
            dir, time_s, out, ..
        } = world(&argv)
        else {
            panic!("{argv:?} is not `lint`")
        };
        assert_eq!(dir, Some(PathBuf::from("w.world")));
        assert_eq!(time_s, Some(-1.0));
        assert!(out.json);
        assert_eq!(
            checked_time(time_s).unwrap_err().to_string(),
            lint::TIME_RULE
        );

        let argv = [
            "localgpt",
            "world",
            "screenshot",
            "w.world",
            "--time-s",
            "2",
            "--camera",
            "#5",
        ];
        let WorldCommands::Screenshot {
            dir,
            time_s,
            camera,
            out,
        } = world(&argv)
        else {
            panic!("{argv:?} is not `screenshot`")
        };
        assert_eq!(dir, Some(PathBuf::from("w.world")));
        assert_eq!(time_s, Some(2.0));
        assert_eq!(camera.as_deref(), Some("#5"));
        assert!(!out.json);
        let argv = ["localgpt", "world", "screenshot", "--time-s=0.25"];
        let WorldCommands::Screenshot { dir, time_s, .. } = world(&argv) else {
            panic!("{argv:?} is not `screenshot`")
        };
        assert_eq!((dir, time_s), (None, Some(0.25)));

        for argv in [
            &["localgpt", "world", "lint", "--time-s", "abc"][..],
            &["localgpt", "world", "screenshot", "--time-s"],
            &["localgpt", "world", "screenshot", "--camera"],
        ] {
            assert!(Cli::try_parse_from(argv).is_err(), "{argv:?}");
        }
    }

    /// The words a bookmark is made from: one word that is no world folder
    /// is the name, whatever it reads like, and leaves no folder (so the
    /// world is found from where the command runs); of two, the last is
    /// the name. A path that does not exist, and a folder that holds no
    /// manifest, are both names.
    #[test]
    fn one_word_that_is_no_world_folder_is_the_bookmarks_name() {
        let base = std::env::temp_dir().join(format!("lg-bookmark-word-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let missing = base.join("harbour.world");
        let empty = base.join("empty.world");
        std::fs::create_dir_all(&empty).unwrap();
        for word in [&missing, &empty] {
            let word = word.display().to_string();
            let mut words = vec![word.clone()];
            assert_eq!(bookmark_name_word(&mut words).unwrap(), word);
            assert!(words.is_empty(), "{word}: no folder");
        }
        std::fs::remove_dir_all(&base).ok();
        let mut words = vec!["w.world".to_string(), "moat".to_string()];
        assert_eq!(bookmark_name_word(&mut words).unwrap(), "moat");
        assert_eq!(words, ["w.world"]);
        assert!(bookmark_name_word(&mut Vec::new()).is_err());
    }

    /// `bookmark` takes a folder and a name, or the folder alone beside
    /// --rename (two names) or --remove; `goto` and `show` take --bookmark.
    #[test]
    fn a_bookmark_comes_off_the_command_line_with_its_folder_and_names() {
        use super::super::{Cli, Commands};
        use clap::Parser as _;

        let world = |argv: &[&str]| match Cli::try_parse_from(argv)
            .unwrap_or_else(|e| panic!("{argv:?}: {e}"))
            .command
        {
            Commands::World { command } => command,
            _ => panic!("{argv:?} is not `world`"),
        };
        let WorldCommands::Bookmark { words, at, .. } = world(&[
            "localgpt",
            "world",
            "bookmark",
            "w.world",
            "before the moat",
            "--at",
            "sha256:aa",
        ]) else {
            panic!("not `bookmark`")
        };
        assert_eq!(words, ["w.world", "before the moat"]);
        assert_eq!(at.as_deref(), Some("sha256:aa"));
        let WorldCommands::Bookmark { words, rename, .. } =
            world(&["localgpt", "world", "bookmark", "--rename", "old", "new"])
        else {
            panic!("not `bookmark`")
        };
        assert!(words.is_empty());
        assert_eq!(rename.unwrap(), ["old", "new"]);
        let WorldCommands::Bookmark { words, remove, .. } = world(&[
            "localgpt", "world", "bookmark", "w.world", "--remove", "old",
        ]) else {
            panic!("not `bookmark`")
        };
        assert_eq!(
            (words.as_slice(), remove.as_deref()),
            (&["w.world".to_string()][..], Some("old"))
        );
        let WorldCommands::Goto {
            dir, tip, bookmark, ..
        } = world(&["localgpt", "world", "goto", "w.world", "--bookmark", "moat"])
        else {
            panic!("not `goto`")
        };
        assert_eq!(
            (dir, tip, bookmark.as_deref()),
            (Some(PathBuf::from("w.world")), None, Some("moat"))
        );
        // An entry and --bookmark with no folder: the entry is not read as
        // the folder, and the two together are refused.
        let goto = world(&[
            "localgpt",
            "world",
            "goto",
            "sha256:aa",
            "--bookmark",
            "moat",
        ]);
        let refused = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(say(goto))
            .map(|said| (said.out, said.err))
            .unwrap_err()
            .to_string();
        assert_eq!(refused, "name an entry or --bookmark, not both");
        let WorldCommands::Show { bookmark, .. } =
            world(&["localgpt", "world", "show", "--bookmark", "moat"])
        else {
            panic!("not `show`")
        };
        assert_eq!(bookmark.as_deref(), Some("moat"));
        for argv in [
            &["localgpt", "world", "bookmark", "--rename", "only-one"][..],
            &[
                "localgpt", "world", "bookmark", "x", "--remove", "y", "--at", "z",
            ],
            &["localgpt", "world", "show", "--bookmark", "a", "--at", "b"],
        ] {
            assert!(Cli::try_parse_from(argv).is_err(), "{argv:?}");
        }
    }

    /// A check must leave what it checks as it found it. An authority that
    /// opens a published package completes it — a base snapshot, the guide
    /// — which is right before a commit and wrong for `lint` run over
    /// someone's package: the head is `manifest.json`, read as a file.
    #[tokio::test]
    async fn the_reading_commands_write_nothing_into_a_published_package() {
        let dir = std::env::temp_dir().join(format!(
            "lg-world-cli-{}-published-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = json!({"version": 3, "meta": {"name": "published"}, "entities": [
            {"id": 1, "name": "floor", "transform": {"position": [0.0, -0.05, 0.0]},
             "shape": {"Cuboid": {"x": 8.0, "y": 0.1, "z": 6.0}}},
            {"id": 2, "name": "crate", "transform": {"position": [0.0, 0.5, 0.0]},
             "shape": {"Cuboid": {"x": 1.0, "y": 1.0, "z": 1.0}}},
        ], "next_entity_id": 3});
        std::fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
        let holds = |dir: &Path| {
            let mut names: Vec<String> = std::fs::read_dir(dir)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        };

        assert_eq!(
            lines(lint(&dir, true, false)).await,
            ["ok: nothing to flag in 2 entities"]
        );
        assert_eq!(lines(find(&dir, "the crate", None)).await, ["#2 crate"]);
        let link = lines(WorldCommands::Link {
            dir: Some(dir.clone()),
            at: None,
            viewer: None,
            out: Out::default(),
        })
        .await;
        assert_eq!(world_link::world_of(&link[0]).unwrap(), manifest);
        assert_eq!(holds(&dir), ["manifest.json"], "nothing was written");
        std::fs::remove_dir_all(&dir).ok();
    }

    fn find(dir: &Path, phrase: &str, camera: Option<&str>) -> WorldCommands {
        let mut words = vec![dir.to_string_lossy().into_owned()];
        words.extend(phrase.split(' ').map(str::to_string));
        WorldCommands::Find {
            phrase: words,
            camera: camera.map(str::to_string),
            at: None,
            out: Out::default(),
        }
    }

    #[tokio::test]
    async fn find_resolves_a_phrase_and_asks_rather_than_guesses() {
        let dir = package("find");
        furnish(&dir);
        // No app, and the world has no opening view: a shot is the view,
        // named by its name or its id, and the answer says which it was.
        for camera in ["1A", "#5", "5"] {
            assert_eq!(
                lines(find(&dir, "the chair on the left", Some(camera))).await,
                ["#3 chair-a", "sides and distance as seen from shot 1A (#5)"],
                "{camera}"
            );
        }
        assert_eq!(
            lines(find(&dir, "the blue chair", None)).await,
            ["#4 chair-b"]
        );
        assert_eq!(
            lines(find(&dir, "everything except the chairs", None)).await,
            ["#1 floor", "#2 wall-back"]
        );

        let asked = say(find(&dir, "the chair", None)).await.unwrap();
        assert!(asked.failed && asked.out.is_empty(), "{asked:?}");
        assert_eq!(asked.err, ["Which one: chair-a or chair-b?"]);
        let no_view = say(find(&dir, "the left chair", None)).await.unwrap();
        assert!(no_view.failed, "{no_view:?}");
        assert!(no_view.err[0].contains("need a view"), "{no_view:?}");
        let not_a_camera = say(find(&dir, "the left chair", Some("floor"))).await;
        assert!(
            not_a_camera
                .unwrap_err()
                .to_string()
                .contains("floor is not a camera"),
            "a camera that is not one is an error, not a guess"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn with_an_app_open_left_is_the_persons_left() {
        let world = json!({"version": 3, "meta": {"name": "room"}, "entities": [
            {"id": 1, "name": "chair-a", "transform": {"position": [-2, 0.45, 0]},
             "shape": {"Cuboid": {"x": 0.5, "y": 0.9, "z": 0.5}}},
            {"id": 2, "name": "chair-b", "transform": {"position": [2, 0.45, 0]},
             "shape": {"Cuboid": {"x": 0.5, "y": 0.9, "z": 0.5}}},
        ], "next_entity_id": 3});
        // The person stands behind the room, looking back at +Z.
        let app = fake_app(vec![
            ("GET", "/world", 200, world),
            (
                "GET",
                "/selection",
                200,
                json!({"selected": null, "others": [],
                       "view": {"position": [0, 1.6, -6], "forward": [0, 0, 1]}}),
            ),
        ]);
        let dir = app.dir.path().to_path_buf();
        assert_eq!(
            lines(find(&dir, "the chair on the left", None)).await,
            [
                "#2 chair-b",
                "sides and distance as seen from the app's view"
            ]
        );
        let sent = app.sent.lock().unwrap();
        assert!(
            sent.iter().any(|s| s.target == "/world?tip=current"),
            "what the window shows, not the head"
        );
        assert!(sent.iter().all(|s| s.auth == "Bearer secret"));
    }

    #[tokio::test]
    async fn link_is_the_world_itself_and_refuses_one_that_needs_files() {
        let dir = package("link");
        furnish(&dir);
        let command = |json| WorldCommands::Link {
            dir: Some(dir.clone()),
            at: None,
            viewer: None,
            out: Out { json },
        };
        let said = lines(command(false)).await;
        assert_eq!(said.len(), 1, "the link alone: {said:?}");
        assert!(said[0].starts_with("https://localgpt.world/world.html#world=z:"));
        let shown = lines(WorldCommands::Show {
            dir: Some(dir.clone()),
            at: None,
            grouped: false,
            bookmark: None,
            out: Out { json: true },
        })
        .await;
        assert_eq!(
            world_link::world_of(&said[0]).unwrap(),
            serde_json::from_str::<Value>(&shown[0]).unwrap(),
            "the link carries the head, whole"
        );
        let json: Value = serde_json::from_str(&lines(command(true)).await[0]).unwrap();
        assert_eq!(json["entities"], 5);
        assert_eq!(json["characters"], said[0].len());

        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(dir.join("assets/brick.png"), b"not a png, but a file").unwrap();
        headless::run(
            &dir,
            WorldCommand::Submit {
                batch: json!({"ops": [{"ModifyEntity": {"id": "wall-back",
                    "patch": {"material": {"base_color_texture": "brick.png"}}}}]}),
                author: "test".into(),
                message: None,
                at: None,
            },
        )
        .expect("a texture");
        let refused = say(command(false)).await.unwrap_err().to_string();
        assert!(
            refused.contains("uses 1 file") && refused.contains("publish the package"),
            "{refused}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    fn shots_coverage(
        dir: &Path,
        a: &str,
        b: &str,
        scene: &str,
        submit: bool,
        json: bool,
    ) -> WorldCommands {
        WorldCommands::Shots {
            kind: ShotsCommand::Coverage {
                subjects: vec![dir.display().to_string(), a.into(), b.into()],
                scene: scene.into(),
                in_s: 0.0,
                out_s: 6.0,
                side: None,
                time_s: None,
                commit: ShotsCommit {
                    at: None,
                    submit,
                    json,
                },
            },
        }
    }

    fn shots_reverse(dir: &Path, camera: &str, submit: bool) -> WorldCommands {
        WorldCommands::Shots {
            kind: ShotsCommand::Reverse {
                camera: vec![dir.display().to_string(), camera.into()],
                partner: None,
                commit: ShotsCommit {
                    at: None,
                    submit,
                    json: false,
                },
            },
        }
    }

    /// With no app open, `shots` prints a batch `submit` takes, prints the
    /// same bytes again, refuses in one line, and with `--submit` commits
    /// through the headless authority.
    #[tokio::test]
    async fn shots_print_a_batch_and_commit_it_on_submit() {
        let dir = package("shots");
        submit_batch(&dir, SHOTS_STAGE).await;
        let first = say(shots_coverage(&dir, "MAYA", "KAI", "4", false, false))
            .await
            .unwrap();
        assert!(!first.failed, "{first:?}");
        assert_eq!(first.out.len(), 1);
        let batch: Value = serde_json::from_str(&first.out[0]).unwrap();
        assert_eq!(batch["ops"].as_array().map(Vec::len), Some(5));
        assert!(
            batch["message"]
                .as_str()
                .unwrap()
                .contains("MAYA.head (from MAYA)")
        );
        let again = say(shots_coverage(&dir, "MAYA", "KAI", "4", false, false))
            .await
            .unwrap();
        assert_eq!(again.out, first.out, "byte-identical");

        let json = say(shots_coverage(&dir, "MAYA", "KAI", "4", false, true))
            .await
            .unwrap();
        let said: Value = serde_json::from_str(&json.out[0]).unwrap();
        assert_eq!(said["batch"], batch);
        assert_eq!(said["side"], 1);
        assert_eq!(said["subjects"], json!(["MAYA.head", "KAI.head"]));

        // Nothing was written by printing.
        assert_eq!(revision(&dir), 1);
        let refused = say(shots_coverage(&dir, "MAYA.head", "MAYA", "4", false, false))
            .await
            .unwrap();
        assert!(refused.failed && refused.out.is_empty(), "{refused:?}");
        assert_eq!(refused.err.len(), 1, "{refused:?}");
        let refused = say(shots_coverage(&dir, "MAYA", "KAI", "4 x", false, false))
            .await
            .unwrap();
        assert!(
            refused.failed && refused.err[0].contains("[0-9A-Za-z]+"),
            "{refused:?}"
        );

        let committed = say(shots_coverage(&dir, "MAYA", "KAI", "4", true, false))
            .await
            .unwrap();
        assert!(!committed.failed, "{committed:?}");
        assert_eq!(revision(&dir), 2);
        let refused = say(shots_reverse(&dir, "4D", false)).await.unwrap();
        assert!(
            refused.failed && refused.err[0].contains("4E"),
            "{refused:?}"
        );
        assert_eq!(revision(&dir), 2);

        submit_batch(&dir, r#"[{"DeleteEntity": {"id": "4E"}}]"#).await;
        let reverse = say(shots_reverse(&dir, "4D", true)).await.unwrap();
        assert!(!reverse.failed, "{reverse:?}");
        assert_eq!(revision(&dir), 4);
        let manifest: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join(live::MANIFEST)).unwrap())
                .unwrap();
        let made = manifest["entities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["name"] == "4E")
            .unwrap();
        assert_eq!(
            made["ext-cinematography"]["shot"]["description"],
            "Reverse of 4D"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// With `--submit` and `--at`, the batch is read at that entry and
    /// committed there, as `submit --at` does: a branch, the head left where
    /// it was.
    #[tokio::test]
    async fn shots_submitted_at_an_entry_commit_there_as_submit_does() {
        let dir = package("shots-at");
        submit_batch(&dir, SHOTS_STAGE).await;
        let staged = offline_log(&dir).unwrap()["entries"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        // Main moves on: KAI walks off, so the head's coverage would differ.
        submit_batch(
            &dir,
            r#"[{"ModifyEntity": {"id": "KAI", "patch": {"transform": {"position": [3.0, 0, 0]}}}}]"#,
        )
        .await;
        let at = |at: &str, submit: bool| WorldCommands::Shots {
            kind: ShotsCommand::Coverage {
                subjects: vec![dir.display().to_string(), "MAYA".into(), "KAI".into()],
                scene: "4".into(),
                in_s: 0.0,
                out_s: 6.0,
                side: None,
                time_s: None,
                commit: ShotsCommit {
                    at: Some(at.into()),
                    submit,
                    json: false,
                },
            },
        };
        let printed = say(at(&staged, false)).await.unwrap();
        let batch: Value = serde_json::from_str(&printed.out[0]).unwrap();
        // Read at the staged entry: KAI at 0.7, the master at [0, 1.6, 2.7].
        assert_eq!(
            batch["ops"][0]["SpawnEntity"]["entity"]["transform"]["position"],
            json!([0.0, 1.6, 2.7])
        );
        let committed = say(at(&staged, true)).await.unwrap();
        assert!(!committed.failed, "{committed:?}");
        let live = LiveWorld::open(&dir).unwrap();
        // Three entries: the stage, KAI's walk on main, the coverage beside it.
        assert_eq!(live.entries().len(), 3, "{committed:?}");
        // The head is main's tip, which has no 4A: the coverage is a branch.
        assert!(
            !live
                .head_manifest()
                .entities
                .iter()
                .any(|e| e.name.as_str() == "4A")
        );
        let branch = live.entries().last().unwrap();
        assert_eq!(
            live::message_of(branch).map(|m| m.contains("coverage")),
            Some(true)
        );
        drop(live);

        // An entry the history does not have is no world to read.
        let unknown = say(at("sha256:0000", true)).await;
        assert!(unknown.is_err(), "{unknown:?}");
        assert_eq!(LiveWorld::open(&dir).unwrap().entries().len(), 3);
        std::fs::remove_dir_all(&dir).ok();
    }

    const SHOTS_STAGE: &str = r#"[
      {"SpawnEntity": {"entity": {"name": "ground", "shape": {"Plane": {"x": 20.0, "z": 20.0}}}}},
      {"SpawnEntity": {"entity": {"name": "MAYA", "transform": {"position": [-0.7, 0, 0]}}}},
      {"SpawnEntity": {"entity": {"name": "MAYA.head", "parent": "MAYA", "transform": {"position": [0, 1.6, 0]}, "shape": {"Sphere": {"radius": 0.12}}}}},
      {"SpawnEntity": {"entity": {"name": "KAI", "transform": {"position": [0.7, 0, 0]}}}},
      {"SpawnEntity": {"entity": {"name": "KAI.head", "parent": "KAI", "transform": {"position": [0, 1.6, 0]}, "shape": {"Sphere": {"radius": 0.12}}}}}
    ]"#;

    async fn submit_batch(dir: &Path, batch: &str) {
        let said = say(WorldCommands::Submit {
            dir: Some(dir.to_path_buf()),
            batch: Some(batch.to_string()),
            author: "test".into(),
            message: None,
            at: None,
            expected_revision: None,
            out: Out::default(),
        })
        .await
        .unwrap();
        assert!(!said.failed, "{said:?}");
    }

    fn revision(dir: &Path) -> u64 {
        LiveWorld::open(dir).unwrap().revision()
    }
}
