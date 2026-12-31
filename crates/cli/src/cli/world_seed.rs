//! `localgpt world seed` — a world from an idea: a seed file an agent wrote,
//! a share code, or a number, run by the world's authority and committed as
//! one entry.
//!
//! The commands work an ask out here ([`localgpt_world_agent::generate::seed_ask`]),
//! which builds the world once to see that it does, and send the run the way
//! `submit` sends a batch: to the app that holds the world, else to the
//! package. The shim's `world_seed` tool goes through the same functions.

use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow, bail};
use clap::{Args, Subcommand};
use localgpt_world_agent::agent_env::AUTHOR_ENV;
use localgpt_world_agent::generate::{
    Run, SeedAsk, SeedWork, new_number, seed_ask, seed_code, seed_recipe,
};
use localgpt_world_agent::headless::{self, Command as WorldCommand};
use localgpt_world_agent::live::{self, LiveWorld};
use localgpt_world_agent::seed;
use serde_json::{Value, json};

use super::world::{Out, Said, envelope, folder_first, refusal_lines, submitted, world_dir};
use super::world_api::Api;

/// What `localgpt world seed` does.
#[derive(Subcommand)]
pub enum SeedCommands {
    /// How to write a seed file: every setting, every command, an example
    ///
    /// What an agent reads before it turns an idea into a world.
    Guide,
    /// Build a seed file and say what it makes, or which line is wrong
    ///
    /// Nothing is written. Exits 1 when the program doesn't read or stops
    /// partway, naming the line.
    Check {
        /// The seed file (settings, a line of `---`, the program), a share
        /// code, a number, or `-` for stdin
        #[arg(default_value = "-", value_name = "FILE")]
        what: String,
        /// Build it with this number
        #[arg(long, value_name = "N")]
        number: Option<u32>,
        #[command(flatten)]
        out: Out,
    },
    /// Make the world a seed file, a share code or a number describes
    ///
    /// One entry in the history: the file's settings, program and number, and
    /// everything they made. Where a seed world stands already it is made
    /// again, and what a hand changed since stays changed; `--fresh` puts a
    /// new one in its place. A folder that isn't a world yet becomes one.
    Make {
        /// The world folder; else $LOCALGPT_WORLD_DIR, else the one you're in
        dir: Option<PathBuf>,
        /// The seed file, a share code, a number, or `-` for stdin
        #[arg(value_name = "FILE|CODE|NUMBER")]
        what: Option<String>,
        /// The number to make it with; else the file's own, else the standing
        /// world's, else a new one
        #[arg(long, value_name = "N")]
        number: Option<u32>,
        /// Replace the standing seed world, and what was changed by hand in it
        #[arg(long)]
        fresh: bool,
        /// Commit a program that stops partway: what it made by then stands
        #[arg(long)]
        anyway: bool,
        #[command(flatten)]
        commit: SeedCommit,
    },
    /// The same place with another number: a variation, with nothing written
    Number {
        /// The world folder; else $LOCALGPT_WORLD_DIR, else the one you're in
        dir: Option<PathBuf>,
        /// The number; a new one when left out
        #[arg(value_name = "N")]
        number: Option<String>,
        #[command(flatten)]
        commit: SeedCommit,
    },
    /// Change settings and make it again: `set relief=60 houses=12`
    ///
    /// A setting of the guide's, `number`, or a number the program names at
    /// its top (`let houses=8;`). The world folder may come first.
    Set {
        /// [folder] and `name=value`, as many as there are to change
        #[arg(required = true, value_name = "NAME=VALUE")]
        words: Vec<String>,
        #[command(flatten)]
        commit: SeedCommit,
    },
    /// The standing seed world's share code, which rebuilds it anywhere
    ///
    /// The world as it was generated: what was changed by hand since is in
    /// the package, not in the code.
    Code {
        /// The world folder; else $LOCALGPT_WORLD_DIR, else the one you're in
        dir: Option<PathBuf>,
    },
    /// The standing seed world as a seed file, to change and make again
    File {
        /// The world folder; else $LOCALGPT_WORLD_DIR, else the one you're in
        dir: Option<PathBuf>,
    },
    /// Every seed world this history holds, newest first, with its code
    List {
        /// The world folder; else $LOCALGPT_WORLD_DIR, else the one you're in
        dir: Option<PathBuf>,
        #[command(flatten)]
        out: Out,
    },
}

/// How a seed command commits.
#[derive(Args, Default)]
pub struct SeedCommit {
    /// What the world is, in the words it was asked for
    #[arg(short, long, value_name = "IDEA")]
    message: Option<String>,
    /// Who is making it
    #[arg(long, env = AUTHOR_ENV, default_value = "cli")]
    author: String,
    /// The world must still be at this revision
    #[arg(long, value_name = "N")]
    expected_revision: Option<u64>,
    #[command(flatten)]
    out: Out,
}

pub(super) async fn say(command: SeedCommands) -> Result<Said> {
    use SeedCommands as C;
    Ok(match command {
        C::Guide => Said::out(seed::guide().lines().map(str::to_string).collect()),
        C::Check { what, number, out } => {
            let ask = SeedAsk {
                what: Some(read(&what)?),
                number,
                ..SeedAsk::default()
            };
            match seed_ask(None, &ask) {
                Ok(work) if out.json => Said::json(&facts(&work), false),
                Ok(work) => Said::out(made_lines(&work)),
                Err(reason) => wrong(reason, out),
            }
        }
        C::Make {
            dir,
            what,
            number,
            fresh,
            anyway,
            commit,
        } => {
            // One word is the thing to make, unless it is a world, which is
            // then made again.
            let (dir, what) = folder_first(dir, what);
            let dir = match dir {
                Some(dir) if !live::is_package(&dir) => made_package(dir)?,
                dir => world_dir(dir)?,
            };
            let ask = SeedAsk {
                what: what.as_deref().map(read).transpose()?,
                number,
                fresh,
                anyway,
                ..SeedAsk::default()
            };
            made(&dir, &ask, commit).await?
        }
        C::Number {
            dir,
            number,
            commit,
        } => {
            let (dir, number) = folder_first(dir, number);
            let number = match number {
                None => new_number(),
                Some(n) => n
                    .parse()
                    .map_err(|_| anyhow!("a number is from 0 to {}", u32::MAX))?,
            };
            let ask = SeedAsk {
                number: Some(number),
                ..SeedAsk::default()
            };
            made(&world_dir(dir)?, &ask, commit).await?
        }
        C::Set { mut words, commit } => {
            let dir = (!words[0].contains('=') || live::is_package(Path::new(&words[0])))
                .then(|| PathBuf::from(words.remove(0)));
            let mut ask = SeedAsk::default();
            for word in &words {
                let (name, value) = word
                    .split_once('=')
                    .ok_or_else(|| anyhow!("`{word}` is not name=value"))?;
                ask.change(name, value).map_err(|e| anyhow!("{e}"))?;
            }
            made(&world_dir(dir)?, &ask, commit).await?
        }
        C::Code { dir } => {
            let run = stands(&world_dir(dir)?).await?;
            Said::out(vec![seed_code(&run).unwrap_or_default()])
        }
        C::File { dir } => Said::out(
            file_of(&stands(&world_dir(dir)?).await?)
                .lines()
                .map(str::to_string)
                .collect(),
        ),
        C::List { dir, out } => {
            let rows = listed(&runs(&world_dir(dir)?).await?);
            if out.json {
                Said::json(&json!({ "seed_worlds": rows }), false)
            } else if rows.is_empty() {
                Said::out(vec!["no seed world has been made here yet".into()])
            } else {
                Said::out(rows.iter().flat_map(list_lines).collect())
            }
        }
    })
}

/// A seed file's text off the command line: a file, stdin, or the code or
/// number itself.
fn read(arg: &str) -> Result<String> {
    if arg == "-" {
        return Ok(std::io::read_to_string(std::io::stdin())?);
    }
    let path = Path::new(arg);
    if path.is_file() {
        return Ok(std::fs::read_to_string(path)?);
    }
    if arg.contains(['/', '\\']) || arg.ends_with(".seed") || arg.ends_with(".txt") {
        bail!("there is no file {arg}");
    }
    Ok(arg.to_string())
}

/// A folder made into a world, when it is new or empty.
fn made_package(dir: PathBuf) -> Result<PathBuf> {
    if dir.is_dir() && std::fs::read_dir(&dir)?.next().is_some() {
        bail!(
            "{} is a folder with other things in it, not a world: `localgpt world init` makes it one",
            dir.display()
        );
    }
    headless::run(&dir, WorldCommand::Init { git: false }).map_err(|e| anyhow!("{e}"))?;
    Ok(dir)
}

fn wrong(reason: String, out: Out) -> Said {
    if out.json {
        Said::json(&json!({"result": "rejected", "errors": [reason]}), true)
    } else {
        Said::failed(vec![reason])
    }
}

/// Every run in the world's history, as its rows, oldest first.
pub(super) async fn runs(dir: &Path) -> Result<Vec<Value>> {
    let report = match Api::holding(dir) {
        Some(api) => {
            let answer = api.get("/runs", &[]).await?;
            if !answer.ok() {
                bail!("{}", refusal_lines(&answer.body).join("\n"));
            }
            answer.body
        }
        None => LiveWorld::open(dir)
            .map_err(|e| anyhow!("{e}"))?
            .runs_report(),
    };
    Ok(match report {
        Value::Object(mut map) => match map.remove("runs") {
            Some(Value::Array(rows)) => rows,
            _ => Vec::new(),
        },
        _ => Vec::new(),
    })
}

fn run_of(row: &Value) -> Option<Run> {
    Run::read(row["generator"].as_str()?, &row["args"])
}

/// The seed world that stands in the head, among a history's rows.
fn standing(rows: &[Value]) -> Option<Run> {
    rows.iter()
        .rev()
        .filter(|row| row["stands"] == true)
        .filter_map(run_of)
        .find(|run| seed_recipe(run).is_some())
}

async fn stands(dir: &Path) -> Result<Run> {
    standing(&runs(dir).await?).ok_or_else(|| {
        anyhow!(
            "no seed world stands in {}: `localgpt world seed make` makes one",
            dir.display()
        )
    })
}

/// The standing world as a seed file.
pub(super) fn file_of(run: &Run) -> String {
    seed_recipe(run)
        .map(|(number, recipe)| seed::answer::write(&recipe, number))
        .unwrap_or_default()
}

/// The ask as the batch that commits it, and what it makes.
pub(super) fn batch_of(
    rows: &[Value],
    ask: &SeedAsk,
    message: Option<String>,
) -> Result<(Value, SeedWork), String> {
    let work = seed_ask(standing(rows).as_ref(), ask)?;
    let said = message.filter(|m| !m.trim().is_empty()).unwrap_or_else(|| {
        let changed: Vec<String> = ask.set.iter().map(|(k, v)| format!("{k} {v}")).collect();
        if changed.is_empty() {
            format!("{}, number {}", work.name, work.number)
        } else {
            format!("{}: {}", work.name, changed.join(", "))
        }
    });
    Ok((json!({"run": work.run, "message": said}), work))
}

/// What a seed world is and what stands here, for an agent that asks before
/// it writes one.
pub(super) fn about(rows: &[Value]) -> String {
    let mut text = seed::guide();
    if let Some(run) = standing(rows) {
        text += &format!("\n# The seed world that stands here\n\n{}", file_of(&run));
    }
    let made = listed(rows);
    if !made.is_empty() {
        text += "\n# Made here, newest first\n\n";
        for line in made.iter().flat_map(list_lines) {
            text += &line;
            text.push('\n');
        }
    }
    text
}

async fn made(dir: &Path, ask: &SeedAsk, commit: SeedCommit) -> Result<Said> {
    let out = commit.out;
    let rows = runs(dir).await?;
    let (batch, work) = match batch_of(&rows, ask, commit.message) {
        Ok(planned) => planned,
        Err(reason) => return Ok(wrong(reason, out)),
    };
    let batch = envelope(batch, &commit.author, None, None, commit.expected_revision)?;
    let mut said = submitted(dir, batch, commit.author, out).await?;
    if !out.json && !said.failed {
        // The world itself, over the receipt's own lines.
        said.out.splice(0..0, made_lines(&work));
    }
    Ok(said)
}

/// What an ask makes, as JSON.
pub(super) fn facts(work: &SeedWork) -> Value {
    json!({
        "name": work.name,
        "number": work.number,
        "world": work.line,
        "code": work.code,
        "notes": work.notes,
    })
}

fn made_lines(work: &SeedWork) -> Vec<String> {
    let mut lines = vec![work.line.clone()];
    lines.extend(work.notes.iter().map(|note| format!("  {note}")));
    lines.push(format!("code: {}", work.code));
    lines
}

/// The seed worlds of a history, newest first: a row a world, once each.
pub(super) fn listed(rows: &[Value]) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    rows.iter()
        .rev()
        .filter_map(|row| {
            let run = run_of(row)?;
            let (number, recipe) = seed_recipe(&run)?;
            let code = seed_code(&run)?;
            let stands = row["stands"] == true;
            (seen.insert(code.clone()) || stands).then(|| {
                json!({
                    "name": recipe.name,
                    "number": number,
                    "code": code,
                    "idea": row["message"],
                    "author": row["author"],
                    "revision": row["revision"],
                    "id": row["id"],
                    "stands": stands,
                })
            })
        })
        .collect()
}

fn list_lines(row: &Value) -> Vec<String> {
    let text = |key: &str| row[key].as_str().unwrap_or_default().to_string();
    vec![
        format!(
            "{} revision {} · {}, number {} · {}: {}",
            if row["stands"] == true { "*" } else { " " },
            row["revision"],
            text("name"),
            row["number"],
            text("author"),
            text("idea"),
        ),
        format!("    {}", text("code")),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    const WELL: &str = r##"{"name":"Quiet well","land":"hills","relief":10,"grass":0}
---
let stones=4;
function well(){for(let i=0;i<stones;i++)box(i*2,0,0,1,1,1)}
function hut(x){box(x,0,8,4,3,4);roof(x,3,8,5,2,5)}
well();hut(-6);hut(6);start(0,30)"##;

    fn commit(message: &str) -> SeedCommit {
        SeedCommit {
            message: Some(message.into()),
            author: "agent".into(),
            ..SeedCommit::default()
        }
    }

    fn put(dir: &Path, name: &str, text: &str) -> String {
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        path.display().to_string()
    }

    async fn make(dir: &Path, what: &str, commit: SeedCommit) -> Said {
        say(SeedCommands::Make {
            dir: Some(dir.to_path_buf()),
            what: Some(what.into()),
            number: None,
            fresh: false,
            anyway: false,
            commit,
        })
        .await
        .unwrap()
    }

    async fn code(dir: &Path) -> String {
        say(SeedCommands::Code {
            dir: Some(dir.to_path_buf()),
        })
        .await
        .unwrap()
        .out
        .remove(0)
    }

    #[tokio::test]
    async fn a_seed_file_becomes_a_world_and_its_code_the_same_one_elsewhere() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a.world"), tmp.path().join("b.world"));
        let file = put(tmp.path(), "well.seed", WELL);
        let said = make(&a, &file, commit("a quiet well")).await;
        assert!(!said.failed, "{said:?}");
        assert!(said.out[0].starts_with("Quiet well, number "), "{said:?}");
        assert!(said.out[0].contains("2 hut, well"), "{said:?}");
        let shared = code(&a).await;
        assert_eq!(said.out[1], format!("code: {shared}"));

        assert!(!make(&b, &shared, commit("from a friend")).await.failed);
        assert_eq!(code(&b).await, shared);
        let world = |dir: &Path| std::fs::read_to_string(dir.join("manifest.json")).unwrap();
        assert_eq!(world(&a), world(&b));
    }

    #[tokio::test]
    async fn a_setting_and_a_number_change_the_world_that_stands() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("a.world");
        let file = put(tmp.path(), "well.seed", WELL);
        make(&dir, &file, commit("a quiet well")).await;
        let set = |words: &[&str]| {
            let mut all = vec![dir.display().to_string()];
            all.extend(words.iter().map(|w| w.to_string()));
            say(SeedCommands::Set {
                words: all,
                commit: SeedCommit {
                    author: "yi".into(),
                    ..SeedCommit::default()
                },
            })
        };
        let said = set(&["stones=7", "relief=20", "number=5"]).await.unwrap();
        assert!(said.out[0].contains("number 5: 11 shapes"), "{said:?}");
        let run = stands(&dir).await.unwrap();
        let file = file_of(&run);
        assert!(file.contains("let stones = 7;"), "{file}");
        assert!(file.contains("\"relief\": 20"), "{file}");
        // A name that is nothing is said, with what there is; nothing is
        // written.
        let said = set(&["stonez=7"]).await.unwrap();
        assert!(said.failed && said.err[0].contains("stones"), "{said:?}");

        let said = say(SeedCommands::Number {
            dir: Some(dir.clone()),
            number: None,
            commit: SeedCommit::default(),
        })
        .await
        .unwrap();
        assert!(!said.failed, "{said:?}");
        assert_ne!(stands(&dir).await.unwrap().inputs.seed, 5);

        let rows = listed(&runs(&dir).await.unwrap());
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[2]["idea"], "a quiet well");
        assert_eq!(rows[1]["idea"], "Quiet well: stones 7, relief 20");
        assert_eq!(rows[0]["stands"], true);
        assert_eq!(rows[1]["stands"], false);
    }

    #[tokio::test]
    async fn a_program_that_stops_says_its_own_line_and_nothing_is_committed() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("a.world");
        let broken = WELL.replace("hut(6);", "hut(6);\nbox(0,0,0,1,1,1);house(3);");
        let file = put(tmp.path(), "broken.seed", &broken);
        let said = make(&dir, &file, commit("a quiet well")).await;
        assert!(said.failed);
        assert!(said.err[0].contains("Line 5"), "{said:?}");
        assert!(runs(&dir).await.unwrap().is_empty());
        let check = |what: String| {
            say(SeedCommands::Check {
                what,
                number: Some(3),
                out: Out::default(),
            })
        };
        assert!(check(file).await.unwrap().failed);
        let good = put(tmp.path(), "good.seed", WELL);
        let said = check(good).await.unwrap();
        assert!(said.out[0].contains("8 shapes"), "{said:?}");
    }

    #[test]
    fn a_folder_with_other_things_in_it_is_left_alone() {
        let tmp = tempfile::tempdir().unwrap();
        put(tmp.path(), "taxes.txt", "mine");
        assert!(made_package(tmp.path().to_path_buf()).is_err());
        assert!(!tmp.path().join("manifest.json").exists());
    }
}
