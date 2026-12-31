//! `localgpt world mcp` — an MCP server for the world an app has open.
//!
//! The agent stays outside the window: a world is a folder, an app holds it
//! open and serves a localhost API, and agents change the world by sending
//! batches of ops to that API. Any agent that speaks MCP can
//! do that through this shim, which is why it is the cheapest way to make
//! Claude Code or Codex a first-class editor of a live world: no terminal
//! emulator, no pane, no new protocol.
//!
//! The shim is deliberately thin. It owns no world state and no format
//! semantics: it reads `.live/endpoint.json` to find the open app, and every
//! tool is one HTTP call to it. The authority stays the app — it ingests the
//! batch strictly, binds names to ids, commits whole or refuses with a reason
//! per op, and writes `manifest.json`. A refusal comes back to the agent
//! verbatim, because that is what lets it correct itself.
//!
//! Started by the agent, as MCP servers are, so it inherits only what the
//! agent was started with: the world folder comes from the argument, else
//! `$LOCALGPT_WORLD_DIR` (an agent's tab in the app has it), else the
//! working directory, as for every `localgpt world` command.

use std::path::{Path, PathBuf};

use anyhow::Result;
use async_trait::async_trait;
use localgpt_world_agent::agent_env::Endpoint;
use localgpt_world_agent::generate::SeedAsk;
use localgpt_world_agent::mcp::Tool;
use localgpt_world_agent::mcp::{ToolOutput, ToolSchema, run_mcp_stdio_server};
use localgpt_world_agent::{lint, next, shots};
use serde_json::{Value, json};

use super::world_api::Api;
use super::world_seed;

/// Serve the world in `dir` (or the one the agent is in) over stdio MCP.
pub async fn run(dir: Option<PathBuf>) -> Result<()> {
    let dir = super::world::world_dir(dir)?;
    // Fail at startup rather than per call: an agent that gets a server with
    // no world behind it will keep trying tools that cannot work.
    let endpoint = Endpoint::read(&dir).map_err(|e| {
        anyhow::anyhow!(
            "no open world at {} ({e})\n\
             Open it first: localgpt-app --world {}",
            dir.display(),
            dir.display()
        )
    })?;

    #[cfg(feature = "audio")]
    let audio = audio_tools(&dir);
    #[allow(unused_mut)] // without `audio`, nothing is added
    let mut tools = tools(Api::new(endpoint, dir));
    #[cfg(feature = "audio")]
    tools.extend(audio);
    run_mcp_stdio_server(tools, "localgpt-world").await
}

/// The world's own tools, each one call to the open app (or, for the
/// reading ones, to the package): what the shim serves and its tests check.
fn tools(api: Api) -> Vec<Box<dyn Tool>> {
    vec![
        Box::new(SubmitTool(api.clone())),
        Box::new(UndoTool(api.clone())),
        Box::new(LogTool(api.clone())),
        Box::new(TipsTool(api.clone())),
        Box::new(ShowTool(api.clone())),
        Box::new(GotoTool(api.clone())),
        Box::new(BookmarkTool(api.clone())),
        Box::new(VerifyTool(api.clone())),
        Box::new(LintTool(api.clone())),
        Box::new(ScreenshotTool(api.clone())),
        Box::new(SelectionTool(api.clone())),
        Box::new(FindTool(api.clone())),
        Box::new(ShotsTool(api.clone())),
        Box::new(SeedTool(api.clone())),
        Box::new(LinkTool(api)),
    ]
}

/// The tools of the audio models installed on this machine (`localgpt audio
/// install`, or the app). What they make goes into the world's `assets/`,
/// where its ops can reference it.
#[cfg(feature = "audio")]
fn audio_tools(world: &Path) -> Vec<Box<dyn Tool>> {
    let Some(models) = localgpt_audio_models::models_dir() else {
        return Vec::new();
    };
    localgpt_audio_models::tools::installed(&localgpt_audio_models::tools::ToolContext {
        models,
        base: world.to_path_buf(),
        out: world.join("assets"),
    })
}

/// The guide an agent should read first, named in every tool's description so
/// it is discoverable without a prompt telling it to look.
fn guide_hint(dir: &Path) -> String {
    format!("{}/AGENTS.md describes this world's ops.", dir.display())
}

macro_rules! simple_tool {
    ($name:ident, $tool:literal, $desc:expr, $method:ident, $path:literal) => {
        struct $name(Api);

        #[async_trait]
        impl Tool for $name {
            fn name(&self) -> &str {
                $tool
            }
            fn schema(&self) -> ToolSchema {
                ToolSchema {
                    name: $tool.to_string(),
                    description: $desc.to_string(),
                    parameters: json!({"type": "object", "properties": {}}),
                }
            }
            async fn execute(&self, _arguments: &str) -> Result<String> {
                self.0.call(reqwest::Method::$method, $path, None).await
            }
        }
    };
}

simple_tool!(
    LogTool,
    "world_log",
    "Every batch committed to this world, oldest first: its id, the entry it builds on (parent), revision, author, message, changes and how many entities the world holds there — which entry is the head, and the bookmarks (name to entry id).",
    GET,
    "/log"
);
simple_tool!(
    TipsTool,
    "world_tips",
    "Where this world's history ends: every branch tip, which one is the head (what manifest.json holds, where a batch lands by default), and which entry the window is showing (`current`). Pass an id from here as world_submit's `at` to build on it.",
    GET,
    "/tips"
);
simple_tool!(
    VerifyTool,
    "world_verify",
    "Check this world's integrity: that folding the log over the base equals manifest.json, and every placed entity's mesh and texture matches its hash.",
    GET,
    "/verify"
);
simple_tool!(
    SelectionTool,
    "world_selection",
    "What the person has selected in the app right now — the entities they are looking at.",
    GET,
    "/selection"
);

/// The arguments as an object, or the reason they are not one.
fn arguments(arguments: &str) -> Result<Value> {
    let args: Value = serde_json::from_str(arguments)
        .map_err(|e| anyhow::anyhow!("the arguments aren't JSON: {e}"))?;
    Ok(if args.is_null() { json!({}) } else { args })
}

/// The optional `time_s`: a number of seconds, zero or more, when sent. A
/// `null` is not sent, as a client that fills every optional field sends it.
fn optional_time(args: &Value) -> Result<Option<f64>> {
    match args.get("time_s") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let time_s = value
                .as_f64()
                .ok_or_else(|| anyhow::anyhow!("{}", lint::TIME_RULE))?;
            super::world::checked_time(Some(time_s))
        }
    }
}

/// The optional `camera`, when sent (`null` is not sent): a string, which
/// [`find::referenced`](localgpt_world_agent::find::referenced) reads. A
/// JSON number is refused with both of a string's forms, never dropped.
fn optional_camera(args: &Value) -> Result<Option<&str>> {
    match args.get("camera") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(camera)) => Ok(Some(camera)),
        Some(_) => Err(anyhow::anyhow!(
            "camera is a string: an entity's name, or its id as \"#5\"; a bare number such as \
             \"5\" that is no entity's name is read as an id"
        )),
    }
}

/// How the `camera` argument names an entity, in the words of the CLI's
/// `--camera` and the package guide.
const CAMERA: &str = "its name, or its id as `#5` (quote it in a shell: `'#5'`); a bare number that is no entity's name is read as an id";

/// The `at` every reading tool takes.
const AT: &str = "The entry to read: an id (from world_tips or world_log), `current` for what the window shows, or `base`.";

struct ScreenshotTool(Api);

#[async_trait]
impl Tool for ScreenshotTool {
    fn name(&self) -> &str {
        "world_screenshot"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "world_screenshot".to_string(),
            description:
                "Take a screenshot of the open world: the person's view, now. With `time_s`, \
                 `camera` or both, the world at that second (the playhead's, when only `camera` is \
                 given) through that camera, or from where the person's camera stands when no \
                 camera is given; the playhead, the shot on screen and the person's camera are \
                 left where they were. Returns the PNG's path and which entry it shows, and for a \
                 sampled view its `time_s` and `camera` (`{id, name}`, or null for the person's \
                 view); with `inline`, the picture itself as well. Use it after world_lint, which \
                 says in numbers what a picture leaves you to judge."
                    .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "inline": {
                        "type": "boolean",
                        "description": "Also return the picture itself, as image content. For an agent that cannot read the path, or to save the second call."
                    },
                    "time_s": {"type": "number", "minimum": 0, "description": "The second to draw, zero or more. Alone, it is drawn from where the person's camera stands."},
                    "camera": {"type": "string", "description": format!("The camera entity to look through: {CAMERA}. Its parents, aim and focus are taken at the same second. Alone, at the playhead's second.")}
                }
            }),
        }
    }

    async fn execute(&self, arguments: &str) -> Result<String> {
        let args = self::arguments(arguments)?;
        // Refused here, before the app is asked anything.
        let query = super::world::screenshot_query(optional_time(&args)?, optional_camera(&args)?)?;
        let query: Vec<(&str, &str)> = query.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let reply = self
            .0
            .call_with(reqwest::Method::GET, "/screenshot", &query, None)
            .await?;
        // Before `call` attaches any picture: one of the person's view now
        // is not the moment asked for.
        let read = serde_json::from_str::<Value>(&reply).unwrap_or(Value::Null);
        if super::world::took_its_own_view(&query, &read) {
            anyhow::bail!("{}", super::world::OWN_VIEW);
        }
        Ok(reply)
    }

    async fn call(&self, arguments: &str) -> Result<ToolOutput> {
        let inline = self::arguments(arguments)?["inline"] == true;
        let reply = self.execute(arguments).await?;
        let path = serde_json::from_str::<Value>(&reply)
            .ok()
            .and_then(|shot| shot["path"].as_str().map(PathBuf::from));
        Ok(match path {
            Some(path) if inline => ToolOutput::text(reply).with_png(&path),
            _ => ToolOutput::text(reply),
        })
    }
}

struct ShowTool(Api);

#[async_trait]
impl Tool for ShowTool {
    fn name(&self) -> &str {
        "world_show"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "world_show".to_string(),
            description: "What is in this world, as `localgpt world show` prints it: a line per \
                 entity with its id, name, what it is, where it stands and what it is in. With \
                 `grouped`, the entities grouped by what the package says they are (the creation \
                 they belong to, their mesh, their shape kind, else a light, audio or nothing), as \
                 the app's outliner groups them: a line a group with its count and its size in \
                 metres (the smallest to the largest where members differ), its members beneath. \
                 With `json`, the manifest itself; with both, the groups as JSON."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "at": {"type": "string", "description": format!("{AT} Leave it out for the head.")},
                    "grouped": {"type": "boolean", "description": "Group the entities, with each group's count and size, its members beneath."},
                    "json": {"type": "boolean", "description": "The manifest as JSON; with `grouped`, the groups as JSON: each one's kind, label, count, size (`min` and `max` per axis in metres, absent where it has none) and members' ids and names."}
                }
            }),
        }
    }

    fn annotations(&self) -> Option<Value> {
        Some(json!({"readOnlyHint": true}))
    }

    async fn execute(&self, arguments: &str) -> Result<String> {
        let args = self::arguments(arguments)?;
        let lines = super::world::shown(
            self.0.dir(),
            args["at"].as_str(),
            args["grouped"] == true,
            args["json"] == true,
        )
        .await?;
        Ok(lines.join("\n"))
    }
}

struct LintTool(Api);

#[async_trait]
impl Tool for LintTool {
    fn name(&self) -> &str {
        "world_lint"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "world_lint".to_string(),
            description: "What each camera in this world sees, in numbers, and what is probably a \
                 mistake: a camera inside a wall, a subject hidden behind something, a shot and its \
                 reverse on opposite sides of the line, a figure sunk into the floor, a trigger this \
                 app keeps and never runs. `shots` lists what is in each camera's frame and the \
                 share of the frame it covers; each of `diagnostics` has a stable `code`, the \
                 `entities` it is about and a `hint`. Nothing is rendered, so it is cheap: run it \
                 after a batch, before asking anyone to look."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "at": {"type": "string", "description": format!("{AT} Leave it out for the head.")},
                    "time_s": {"type": "number", "minimum": 0, "description": "Lint the world at this second, zero or more, once each entity's track and then its behaviors have run. Adds `time_s`, every entity's pose (`poses`: its local transform and its origin in the world) and each camera's `position`, `forward`, `up` and `focus_distance_m`."}
                }
            }),
        }
    }

    fn annotations(&self) -> Option<Value> {
        Some(json!({"readOnlyHint": true}))
    }

    async fn execute(&self, arguments: &str) -> Result<String> {
        let args = self::arguments(arguments)?;
        let time_s = optional_time(&args)?;
        let report = super::world::lint_report(self.0.dir(), args["at"].as_str(), time_s).await?;
        Ok(report.to_json().to_string())
    }
}

struct FindTool(Api);

#[async_trait]
impl Tool for FindTool {
    fn name(&self) -> &str {
        "world_find"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "world_find".to_string(),
            description: "Which entities a phrase means — \"the red chair on the left\", \"both \
                 lamps\", \"every wall except the back one\" — as the person looking at the world \
                 would mean it: left, right, front and back are read from their view. Resolved by \
                 rule (names, shape and colour words, sides, height, size, counts, ordinals, lists, \
                 \"except\"), with no guess: `matches` holds the entities only when the phrase picks \
                 them out; when it could mean several, `candidates` and a `question` to put to the \
                 person; words outside the rules come back in `unknown` for you to settle. \
                 world_selection is what they clicked; this is what they said."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "phrase": {"type": "string", "description": "The words the person used for the thing."},
                    "camera": {"type": "string", "description": format!("Read sides and distance through this camera entity instead of the person's view: {CAMERA}. The answer's `view` names the entity and its id.")},
                    "at": {"type": "string", "description": format!("{AT} Leave it out for what the window shows.")}
                },
                "required": ["phrase"]
            }),
        }
    }

    fn annotations(&self) -> Option<Value> {
        Some(json!({"readOnlyHint": true}))
    }

    async fn execute(&self, arguments: &str) -> Result<String> {
        let args = self::arguments(arguments)?;
        let phrase = args["phrase"]
            .as_str()
            .filter(|phrase| !phrase.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!("`phrase` is the words to resolve"))?;
        let found = super::world::found(
            self.0.dir(),
            phrase,
            optional_camera(&args)?,
            args["at"].as_str(),
        )
        .await?;
        Ok(found.to_json().to_string())
    }
}

/// The arguments of each `kind` of `world_shots`, and the ones both take.
const COVERAGE_ARGS: [&str; 7] = ["a", "b", "scene", "in_s", "out_s", "side", "time_s"];
const REVERSE_ARGS: [&str; 2] = ["camera", "partner"];

struct ShotsTool(Api);

impl ShotsTool {
    /// The ask the arguments make, or the reason they make none: an
    /// argument of the other kind is refused by name, never ignored.
    fn ask(args: &Value) -> Result<shots::Ask> {
        let kind = args["kind"].as_str().unwrap_or_default();
        let (other, other_kind) = match kind {
            "coverage" => (&REVERSE_ARGS[..], "reverse"),
            "reverse" => (&COVERAGE_ARGS[..], "coverage"),
            _ => anyhow::bail!("`kind` is `coverage` or `reverse`"),
        };
        let given = |key: &str| args.get(key).is_some_and(|value| !value.is_null());
        if let Some(key) = other.iter().find(|key| given(key)) {
            anyhow::bail!("`{key}` is an argument of kind {other_kind}");
        }
        let string = |key: &str| -> Result<Option<String>> {
            match args.get(key) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(text)) => Ok(Some(text.clone())),
                Some(_) => anyhow::bail!("`{key}` is a string"),
            }
        };
        let number = |key: &str| -> Result<Option<f64>> {
            match args.get(key) {
                None | Some(Value::Null) => Ok(None),
                Some(value) => value
                    .as_f64()
                    .map(Some)
                    .ok_or_else(|| anyhow::anyhow!("`{key}` is a number of seconds")),
            }
        };
        let needed = |key: &str, value: Option<String>| {
            value.ok_or_else(|| anyhow::anyhow!("kind {kind} needs `{key}`"))
        };
        Ok(if kind == "coverage" {
            shots::Ask::Coverage(shots::Coverage {
                a: needed("a", string("a")?)?,
                b: needed("b", string("b")?)?,
                scene: needed("scene", string("scene")?)?,
                in_s: number("in_s")?
                    .ok_or_else(|| anyhow::anyhow!("kind coverage needs `in_s`"))?,
                out_s: number("out_s")?
                    .ok_or_else(|| anyhow::anyhow!("kind coverage needs `out_s`"))?,
                side: string("side")?,
                time_s: number("time_s")?,
            })
        } else {
            shots::Ask::Reverse(shots::Reverse {
                camera: needed("camera", string("camera")?)?,
                partner: string("partner")?,
            })
        })
    }
}

#[async_trait]
impl Tool for ShotsTool {
    fn name(&self) -> &str {
        "world_shots"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "world_shots".to_string(),
            description: "Dialogue shots worked out from where two people stand, so the side \
                 of the line, the mirror and the lens distances are arithmetic, not guesses. \
                 `coverage`: five cameras on two subjects — a 24 mm master (WS), an \
                 over-the-shoulder on each (OTS, 50 mm), a single on each (MCU, 50 mm) — named \
                 with the five letters after the scene's highest in use. `reverse`: one shot \
                 mirrored across the line onto its partner, on the same side and as high above \
                 the partner as the shot is above its subject. A subject with a child \
                 `<name>.head` is aimed at by its head. Every camera stands on one side of the \
                 line: `side`'s, else the scene's first shot on either figure's, else the right \
                 of `a` looking at `b`. Returns the batch of ordinary SpawnEntity ops \
                 (`message`, `ops`) for world_submit; with `submit`, commits it and returns the \
                 receipt. A refusal is one line naming what to change."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "kind": {"type": "string", "enum": ["coverage", "reverse"], "description": "`coverage` (five shots of two people) or `reverse` (the reverse of one shot)."},
                    "a": {"type": "string", "description": "coverage: the first subject, a name or `#id`."},
                    "b": {"type": "string", "description": "coverage: the second subject, a name or `#id`."},
                    "scene": {"type": "string", "description": "coverage: the scene, letters and digits (`[0-9A-Za-z]+`), as a string: the shots are named `<scene>A`, `<scene>B`, …"},
                    "in_s": {"type": "number", "minimum": 0, "description": "coverage: when the shots start, in seconds."},
                    "out_s": {"type": "number", "minimum": 0, "description": "coverage: when they end, in seconds."},
                    "side": {"type": "string", "description": "coverage: stand on this camera's side of the line."},
                    "time_s": {"type": "number", "minimum": 0, "description": "coverage: read where the subjects stand at this second instead of at `in_s`."},
                    "camera": {"type": "string", "description": "reverse: the shot to reverse, a name or `#id`. It must aim at an entity and carry a shot, with no parent and no track."},
                    "partner": {"type": "string", "description": "reverse: whom the reverse looks at; else the one subject of another figure the scene's other shots aim at."},
                    "submit": {"type": "boolean", "description": "Commit the batch, as world_submit does, and return the receipt. Default false: the batch is returned and nothing is written."},
                    "at": {"type": "string", "description": format!("{AT} Leave it out for the head. With `submit`, the batch is committed at that entry, as world_submit's `at` does.")}
                },
                "required": ["kind"]
            }),
        }
    }

    async fn execute(&self, arguments: &str) -> Result<String> {
        let args = self::arguments(arguments)?;
        let ask = Self::ask(&args)?;
        let submit = match args.get("submit") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(submit)) => *submit,
            Some(_) => anyhow::bail!("`submit` is true or false"),
        };
        let at = match args.get("at") {
            None | Some(Value::Null) => None,
            Some(Value::String(at)) => Some(at.as_str()),
            Some(_) => anyhow::bail!("`at` is an entry id, `current`, `head` or `base`"),
        };
        let proposal = super::world::proposed(self.0.dir(), &ask, at)
            .await?
            .map_err(|reason| anyhow::anyhow!("{reason}"))?;
        if !submit {
            // The command's stdout, byte for byte.
            return Ok(proposal.batch().to_string());
        }
        let mut body = proposal.batch();
        if let Some(at) = at {
            body["at"] = json!(at);
        }
        Ok(for_tools(
            self.0
                .call(reqwest::Method::POST, "/ops", Some(body))
                .await?,
        ))
    }
}

/// A commit's receipt as a tool hands it back: the app's, with its next
/// steps named as this server's tools rather than as the commands; any
/// other reply (a proposal) as it came.
fn for_tools(reply: String) -> String {
    match serde_json::from_str::<Value>(&reply) {
        Ok(mut receipt) if receipt["result"] == "committed" => {
            let steps = next::after_commit(&receipt, next::Surface::Tool);
            if let Some(fields) = receipt.as_object_mut() {
                fields.remove(next::KEY);
            }
            next::json(&receipt, &steps)
        }
        _ => reply,
    }
}

struct SeedTool(Api);

impl SeedTool {
    /// The ask the arguments make; `None` when they make none, which asks
    /// for the guide.
    fn ask(args: &Value) -> Result<Option<SeedAsk>> {
        let string = |key: &str| -> Result<Option<String>> {
            match args.get(key) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(text)) => Ok(Some(text.clone())),
                Some(_) => anyhow::bail!("`{key}` is a string"),
            }
        };
        let flag = |key: &str| -> Result<bool> {
            match args.get(key) {
                None | Some(Value::Null) => Ok(false),
                Some(value) => value
                    .as_bool()
                    .ok_or_else(|| anyhow::anyhow!("`{key}` is true or false")),
            }
        };
        let (world, code) = (string("world")?, string("code")?);
        if world.is_some() && code.is_some() {
            anyhow::bail!("`world` or `code`, not both");
        }
        let mut ask = SeedAsk {
            what: world.or(code),
            fresh: flag("fresh")?,
            anyway: flag("anyway")?,
            ..SeedAsk::default()
        };
        match args.get("number") {
            None | Some(Value::Null) => {}
            Some(n) => {
                let n = n
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or_else(|| {
                        anyhow::anyhow!("`number` is a whole number from 0 to {}", u32::MAX)
                    })?;
                ask.number = Some(n);
            }
        }
        match args.get("set") {
            None | Some(Value::Null) => {}
            Some(Value::Object(set)) => {
                for (name, value) in set {
                    let value = match value {
                        Value::String(text) => text.clone(),
                        value => value.to_string(),
                    };
                    ask.change(name, &value)
                        .map_err(|reason| anyhow::anyhow!("{reason}"))?;
                }
            }
            Some(_) => anyhow::bail!("`set` is an object: {{\"relief\": 60}}"),
        }
        let some = ask.what.is_some() || ask.number.is_some() || !ask.set.is_empty();
        Ok(some.then_some(ask))
    }
}

#[async_trait]
impl Tool for SeedTool {
    fn name(&self) -> &str {
        "world_seed"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "world_seed".to_string(),
            description: "Make a whole place from an idea: land, buildings, plants, light and \
                 sound out of settings and a small program you write, the same place every time \
                 for the same text and number. Call it with no arguments first: it returns the \
                 guide to writing one, the seed world that stands here as a file to change, and \
                 the ones made before with their share codes. Then send `world` (the whole text: \
                 settings, a line of `---`, the program), or a share `code`; `number` alone is a \
                 variation of the place that stands, and `set` changes its settings. It is \
                 committed as one entry. Made again, what a person changed by hand since stays \
                 changed, and what the new plan no longer has is kept and named."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "world": {"type": "string", "description": "The seed file's text: one JSON object of settings, a line holding only ---, then the program."},
                    "code": {"type": "string", "description": "A share code (w1-… or w2-…) to rebuild, in place of `world`."},
                    "number": {"type": "integer", "minimum": 0, "description": "The number to make it with. Alone, the standing place with another number: a variation."},
                    "set": {"type": "object", "description": "Changes to the place that stands (or to `world`): settings by name, or numbers its program names at its top, e.g. {\"relief\": 60, \"houses\": 12}."},
                    "message": {"type": "string", "description": "The idea, in the person's words. It is the entry's message in the history."},
                    "fresh": {"type": "boolean", "description": "Put this in the standing place's stead, dropping what was changed by hand in it. Default false."},
                    "anyway": {"type": "boolean", "description": "Commit a program that stops partway: what it made by then stands. Default false: it is refused, naming the line."}
                }
            }),
        }
    }

    async fn execute(&self, arguments: &str) -> Result<String> {
        let args = self::arguments(arguments)?;
        let rows = world_seed::runs(self.0.dir()).await?;
        let Some(ask) = Self::ask(&args)? else {
            return Ok(world_seed::about(&rows));
        };
        let message = args["message"].as_str().map(str::to_string);
        let (batch, work) = world_seed::batch_of(&rows, &ask, message)
            .map_err(|reason| anyhow::anyhow!("{reason}"))?;
        let reply = self
            .0
            .call(reqwest::Method::POST, "/ops", Some(batch))
            .await?;
        Ok(
            match serde_json::from_str::<Value>(&for_tools(reply.clone())) {
                Ok(mut receipt) if receipt.is_object() => {
                    receipt["seed_world"] = world_seed::facts(&work);
                    receipt.to_string()
                }
                _ => reply,
            },
        )
    }
}

struct LinkTool(Api);

#[async_trait]
impl Tool for LinkTool {
    fn name(&self) -> &str {
        "world_link"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "world_link".to_string(),
            description: "This world as a link that opens in a browser. The whole manifest rides \
                 in the link's fragment, which a browser never sends to a server: nothing is \
                 uploaded or stored. A world that needs files (meshes, textures, a recording) is \
                 refused, naming them."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "at": {"type": "string", "description": format!("{AT} Leave it out for the head.")}
                }
            }),
        }
    }

    fn annotations(&self) -> Option<Value> {
        Some(json!({"readOnlyHint": true}))
    }

    async fn execute(&self, arguments: &str) -> Result<String> {
        let args = self::arguments(arguments)?;
        let (link, world) = super::world::linked(self.0.dir(), args["at"].as_str(), None).await?;
        Ok(json!({
            "link": link,
            "characters": link.len(),
            "entities": world["entities"].as_array().map_or(0, Vec::len),
        })
        .to_string())
    }
}

struct SubmitTool(Api);

#[async_trait]
impl Tool for SubmitTool {
    fn name(&self) -> &str {
        "world_submit"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "world_submit".to_string(),
            description: format!(
                "Change the open world by committing a batch of edit ops. \
                 The batch applies whole or not at all: if any op is refused you get a \
                 reason per op and the world is untouched, so fix the batch and send it \
                 again. Entity names may be used where ids go, and a new entity may omit \
                 its id to be given one. Unknown fields are refused rather than ignored. {}",
                guide_hint(self.0.dir())
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "ops": {
                        "type": "array",
                        "description": "The edit ops, e.g. [{\"SpawnEntity\": {\"entity\": {\"name\": \"lamp\"}}}]",
                        "items": {"type": "object"}
                    },
                    "message": {
                        "type": "string",
                        "description": "What this batch is for — a commit message, kept in the world's history"
                    },
                    "author": {
                        "type": "string",
                        "description": "Who is making the change. Defaults to the agent's own name."
                    },
                    "at": {
                        "type": "string",
                        "description": "The id of the entry to build on (from world_tips or world_log); leave it out to build on the head. An earlier entry starts a branch and leaves the head as it was; the reply's `id` is the branch's new tip, to pass as `at` next time."
                    }
                },
                "required": ["ops"]
            }),
        }
    }

    async fn execute(&self, arguments: &str) -> Result<String> {
        let args: Value = serde_json::from_str(arguments)
            .map_err(|e| anyhow::anyhow!("the arguments aren't JSON: {e}"))?;
        let ops = args
            .get("ops")
            .filter(|ops| ops.is_array())
            .ok_or_else(|| anyhow::anyhow!("`ops` must be an array of edit ops"))?
            .clone();
        let mut body = json!({"ops": ops});
        // The author rides in the batch, as the API expects; the app decides
        // what to do with it and the git commit carries it.
        for key in ["author", "message", "at"] {
            if let Some(value) = args.get(key).and_then(Value::as_str) {
                body[key] = json!(value);
            }
        }
        Ok(for_tools(
            self.0
                .call(reqwest::Method::POST, "/ops", Some(body))
                .await?,
        ))
    }
}

struct UndoTool(Api);

#[async_trait]
impl Tool for UndoTool {
    fn name(&self) -> &str {
        "world_undo"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "world_undo".to_string(),
            description: "Take back the head's newest edit by appending its inverse. \
                 The log never rewinds, so an undo is itself a committed batch."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "author": {
                        "type": "string",
                        "description": "Who is undoing — recorded as the undo's author."
                    },
                    "at": {
                        "type": "string",
                        "description": "Undo on the path to this entry (from world_tips) instead of the head's. Off main the undo is a branch commit; the head stays."
                    }
                }
            }),
        }
    }

    async fn execute(&self, arguments: &str) -> Result<String> {
        let args: Value = serde_json::from_str(arguments).unwrap_or(json!({}));
        let mut body = json!({});
        for key in ["author", "at"] {
            if let Some(value) = args.get(key).and_then(Value::as_str) {
                body[key] = json!(value);
            }
        }
        Ok(for_tools(
            self.0
                .call(reqwest::Method::POST, "/undo", Some(body))
                .await?,
        ))
    }
}

struct GotoTool(Api);

#[async_trait]
impl Tool for GotoTool {
    fn name(&self) -> &str {
        "world_goto"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "world_goto".to_string(),
            description: "Show an entry of this world's history in the app's window — the person \
                 sees it. Nothing is written: this moves the view, not the world. Use it to \
                 show a branch you made, a version someone bookmarked, or an earlier state \
                 before a screenshot. Give exactly one of `tip` and `bookmark`."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "tip": {
                        "type": ["string", "null"],
                        "description": "The entry's id (from world_tips or world_log), or null for the world before any entry."
                    },
                    "bookmark": {
                        "type": "string",
                        "description": "Or a bookmark's name (world_log lists them): the entry it names."
                    }
                }
            }),
        }
    }

    async fn execute(&self, arguments: &str) -> Result<String> {
        let args: Value = serde_json::from_str(arguments)
            .map_err(|e| anyhow::anyhow!("the arguments aren't JSON: {e}"))?;
        let body = goto_body(&args)?;
        self.0
            .call(reqwest::Method::POST, "/goto", Some(body))
            .await
    }
}

/// What `world_goto` posts: a tip or a bookmark, exactly one.
fn goto_body(args: &Value) -> Result<Value> {
    match (args.get("tip"), args.get("bookmark")) {
        (Some(_), Some(_)) => anyhow::bail!("give `tip` or `bookmark`, not both"),
        (None, None) => {
            anyhow::bail!("give `tip` (an entry id, or null for the base) or `bookmark` (a name)")
        }
        (Some(tip @ (Value::String(_) | Value::Null)), None) => Ok(json!({ "tip": tip })),
        (Some(_), None) => anyhow::bail!("`tip` is an entry id, or null for the base"),
        (None, Some(Value::String(name))) => Ok(json!({ "bookmark": name })),
        (None, Some(_)) => anyhow::bail!("`bookmark` is a bookmark's name"),
    }
}

struct BookmarkTool(Api);

#[async_trait]
impl Tool for BookmarkTool {
    fn name(&self) -> &str {
        "world_bookmark"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "world_bookmark".to_string(),
            description: "Name a version of this world so a person or an agent can come back to \
                 it: a bookmark stays on its entry while the head moves. Written to \
                 package.json alone, never the log, and the window's history panel shows it. \
                 Give `name` (and `at`, else the head), or `name` with `rename_to`, or \
                 `name` with `remove`."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "The bookmark's name: 1 to 64 characters, not \"main\"."
                    },
                    "at": {
                        "type": "string",
                        "description": "The entry to name, an id from world_log; the head when absent."
                    },
                    "rename_to": {
                        "type": "string",
                        "description": "Give the bookmark `name` this name instead; it stays on its entry."
                    },
                    "remove": {
                        "type": "boolean",
                        "description": "Remove the bookmark `name`; its entry stays in the log."
                    }
                },
                "required": ["name"]
            }),
        }
    }

    async fn execute(&self, arguments: &str) -> Result<String> {
        let args: Value = serde_json::from_str(arguments)
            .map_err(|e| anyhow::anyhow!("the arguments aren't JSON: {e}"))?;
        let body = bookmark_body(&args)?;
        let reply = self
            .0
            .call(reqwest::Method::POST, "/bookmark", Some(body))
            .await?;
        Ok(match serde_json::from_str::<Value>(&reply) {
            Ok(receipt) => {
                // The shim serves an open app, so going to it shows it.
                let steps = next::after_bookmark(&receipt, next::Surface::Tool, true);
                next::json(&receipt, &steps)
            }
            Err(_) => reply,
        })
    }
}

/// What `world_bookmark` posts to the app.
fn bookmark_body(args: &Value) -> Result<Value> {
    let Some(name) = args.get("name").and_then(Value::as_str) else {
        anyhow::bail!("`name` is the bookmark's name");
    };
    // A member of the wrong type is refused, never read as absent: a
    // `"remove": "true"` would otherwise make the bookmark it meant to
    // remove. Null is absent, as a client that fills every field sends it.
    let text = |key: &str| -> Result<Option<&str>> {
        match args.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(text)) => Ok(Some(text)),
            Some(other) => anyhow::bail!("`{key}` is a string, not {other}"),
        }
    };
    let rename_to = text("rename_to")?;
    let at = text("at")?;
    let remove = match args.get("remove") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(remove)) => *remove,
        Some(other) => anyhow::bail!("`remove` is true or false, not {other}"),
    };
    Ok(match (rename_to, remove, at) {
        (Some(_), true, _) => anyhow::bail!("rename or remove, not both"),
        (Some(_), _, Some(_)) | (_, true, Some(_)) => {
            anyhow::bail!("`at` is for a new bookmark; a rename or a remove keeps its entry")
        }
        (Some(to), false, None) => json!({ "rename": [name, to] }),
        (None, true, None) => json!({ "remove": name }),
        (None, false, at) => json!({ "name": name, "at": at }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn api() -> Api {
        Api::new(
            Endpoint {
                url: "http://127.0.0.1:51734/".into(),
                token: "t".into(),
                pid: None,
            },
            PathBuf::from("/worlds/harbour.world"),
        )
    }

    /// `AGENTS.md`'s table of the shim's tools lists each of them, and
    /// nothing the shim does not serve.
    #[test]
    fn the_catalog_lists_every_tool_the_shim_serves() {
        const CATALOG: &str = include_str!("../../../../AGENTS.md");
        let mut cataloged: Vec<&str> = CATALOG
            .lines()
            .filter(|line| line.starts_with("| `world_"))
            .flat_map(|line| {
                let first = line.split('|').nth(1).unwrap_or_default();
                first
                    .split('`')
                    .filter(|word| word.starts_with("world_"))
                    .collect::<Vec<_>>()
            })
            .collect();
        cataloged.sort_unstable();
        let tools = tools(api());
        let mut served: Vec<&str> = tools.iter().map(|t| t.name()).collect();
        served.sort_unstable();
        assert_eq!(
            cataloged, served,
            "AGENTS.md's shim table and the shim's tools"
        );
    }

    #[test]
    fn goto_takes_a_tip_or_a_bookmark_and_never_both() {
        assert_eq!(
            goto_body(&json!({"tip": "e1"})).unwrap(),
            json!({"tip": "e1"})
        );
        assert_eq!(
            goto_body(&json!({"tip": null})).unwrap(),
            json!({"tip": null})
        );
        assert_eq!(
            goto_body(&json!({"bookmark": "moat"})).unwrap(),
            json!({"bookmark": "moat"})
        );
        assert!(goto_body(&json!({"tip": "e1", "bookmark": "moat"})).is_err());
        assert!(goto_body(&json!({})).is_err());
    }

    #[test]
    fn a_bookmark_tool_call_is_the_apps_bookmark_body() {
        assert_eq!(
            bookmark_body(&json!({"name": "moat"})).unwrap(),
            json!({"name": "moat", "at": null})
        );
        assert_eq!(
            bookmark_body(&json!({"name": "moat", "at": "e1"})).unwrap(),
            json!({"name": "moat", "at": "e1"})
        );
        assert_eq!(
            bookmark_body(&json!({"name": "moat", "rename_to": "keep"})).unwrap(),
            json!({"rename": ["moat", "keep"]})
        );
        assert_eq!(
            bookmark_body(&json!({"name": "moat", "remove": true})).unwrap(),
            json!({"remove": "moat"})
        );
        assert!(bookmark_body(&json!({"name": "moat", "remove": true, "rename_to": "x"})).is_err());
        assert!(bookmark_body(&json!({"name": "moat", "remove": true, "at": "e1"})).is_err());
        assert!(bookmark_body(&json!({})).is_err());
        // A member of the wrong type is refused, saying which.
        for (args, said) in [
            (
                json!({"name": "moat", "remove": "true"}),
                "`remove` is true or false",
            ),
            (
                json!({"name": "moat", "remove": 1}),
                "`remove` is true or false",
            ),
            (
                json!({"name": "moat", "rename_to": 5}),
                "`rename_to` is a string",
            ),
            (json!({"name": "moat", "at": ["e1"]}), "`at` is a string"),
        ] {
            let refused = bookmark_body(&args).unwrap_err().to_string();
            assert!(refused.starts_with(said), "{args}: {refused}");
        }
        assert_eq!(
            bookmark_body(&json!({"name": "moat", "remove": false, "at": null})).unwrap(),
            json!({"name": "moat", "at": null})
        );
    }

    #[tokio::test]
    async fn a_bookmark_the_app_refuses_reaches_the_agent_with_its_reason() {
        use localgpt_world_agent::mcp::tool_result;
        use std::io::{BufRead as _, BufReader, Read as _, Write as _};

        let refusal = json!({"result": "rejected",
                             "errors": ["\"moat\" already names 1a2b3c4 (r1): remove it first, or choose another name"]})
        .to_string();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let said = refusal.clone();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0;
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|n| n > 0) && line != "\r\n" {
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap_or(0);
                }
                line.clear();
            }
            let mut body = vec![0; length];
            let _ = reader.read_exact(&mut body);
            let _ = write!(
                stream,
                "HTTP/1.1 422 Unprocessable Entity\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{said}",
                said.len()
            );
        });
        let tool = BookmarkTool(Api::new(
            Endpoint {
                url,
                token: "t".into(),
                pid: None,
            },
            PathBuf::from("/worlds/harbour.world"),
        ));
        let answer = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            tool_result(&tool, &json!({"name": "moat"})),
        )
        .await
        .expect("the app answered");
        assert_eq!(answer["isError"], true, "{answer}");
        let text = answer["content"][0]["text"].as_str().unwrap();
        assert_eq!(text, format!("Error: {refusal}"));
    }

    #[test]
    fn every_tool_is_named_and_described_for_an_agent_that_has_not_been_told_about_worlds() {
        let tools = tools(api());
        let mut names: Vec<&str> = tools.iter().map(|t| t.name()).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "world_bookmark",
                "world_find",
                "world_goto",
                "world_link",
                "world_lint",
                "world_log",
                "world_screenshot",
                "world_seed",
                "world_selection",
                "world_shots",
                "world_show",
                "world_submit",
                "world_tips",
                "world_undo",
                "world_verify"
            ]
        );
        for tool in &tools {
            let schema = tool.schema();
            assert_eq!(schema.name, tool.name());
            assert!(
                schema.description.len() > 40,
                "{} needs a description an agent can act on",
                tool.name()
            );
            // A line continued without its backslash keeps the next line's
            // indent, and an agent reads the run of spaces.
            assert!(
                !schema.description.contains("  "),
                "{}'s description has a run of spaces",
                tool.name()
            );
            assert!(schema.parameters.get("type").is_some());
        }
    }

    #[tokio::test]
    async fn submit_requires_ops_and_says_so_rather_than_sending_nothing() {
        let tool = SubmitTool(api());
        for bad in [
            r#"{}"#,
            r#"{"ops": "not an array"}"#,
            r#"{"message": "hi"}"#,
        ] {
            let err = tool.execute(bad).await.expect_err(bad);
            assert!(err.to_string().contains("`ops`"), "{bad} -> {err}");
        }
        let err = tool.execute("not json").await.expect_err("not json");
        assert!(err.to_string().contains("aren't JSON"), "{err}");
    }

    /// The app's `/screenshot` answers with the picture's path; asked for
    /// `inline`, the tool hands back the picture too. Asked for a moment and
    /// a camera, it sends the app exactly those and hands back the app's
    /// reply as it came; arguments that are not a time or a camera are
    /// refused before the app is asked, and the app's own refusal is an
    /// error with no picture. Asked the way a client asks, against something
    /// that answers as the app does.
    #[tokio::test]
    async fn a_screenshot_sends_the_moment_and_camera_and_hands_back_the_apps_reply() {
        use localgpt_world_agent::mcp::tool_result;
        use std::io::{BufRead as _, BufReader, Write as _};

        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("shot-1.png");
        std::fs::write(&png, b"\x89PNG not really").unwrap();
        let reply =
            json!({"path": png, "revision": 3, "tip": "sha256:aa", "at_head": true}).to_string();
        let sampled = json!({"path": png, "revision": 2, "tip": "sha256:bb", "at_head": true,
                             "time_s": 2.0, "camera": {"id": 5, "name": "dolly"}})
        .to_string();
        let refusal = json!({"error": "no camera entity 'ghost'"}).to_string();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (plain_reply, sampled_reply, refused_reply) =
            (reply.clone(), sampled.clone(), refusal.clone());
        let (requests, asked) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                if reader.read_line(&mut first).unwrap_or(0) == 0 {
                    continue;
                }
                // The rest of the head, to its blank line: a GET has no body.
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|n| n > 0) && line != "\r\n" {
                    line.clear();
                }
                let target = first
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or_default()
                    .to_string();
                let (status, said) = if target.contains("camera=ghost") {
                    ("404 Not Found", &refused_reply)
                } else if target.contains("camera=older") {
                    // As an app that takes no moment or camera answers.
                    ("200 OK", &plain_reply)
                } else if target.contains('?') {
                    ("200 OK", &sampled_reply)
                } else {
                    ("200 OK", &plain_reply)
                };
                let _ = requests.send(target);
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{said}",
                    said.len()
                );
            }
        });
        let tool = ScreenshotTool(Api::new(
            Endpoint {
                url,
                token: "t".into(),
                pid: None,
            },
            dir.path().to_path_buf(),
        ));

        // What reached the app, in order: the fake answers only after it
        // has said what it was asked, so a call that returned has been heard.
        let next = || {
            asked
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("the app was asked")
        };

        let plain = tool_result(&tool, &json!({})).await;
        assert_eq!(plain.get("isError"), None, "{plain}");
        let content = plain["content"].as_array().unwrap();
        assert_eq!(content.len(), 1, "unasked, the app's reply alone: {plain}");
        assert_eq!(content[0]["text"], reply);
        assert_eq!(next(), "/screenshot");

        let inline = tool_result(&tool, &json!({"inline": true})).await;
        assert_eq!(inline.get("isError"), None, "{inline}");
        let content = inline["content"].as_array().unwrap();
        assert_eq!(content.len(), 2, "the reply, then the picture: {inline}");
        assert_eq!(content[0]["text"], reply);
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["mimeType"], "image/png");
        assert_eq!(content[1]["data"], "iVBORyBub3QgcmVhbGx5");
        assert_eq!(next(), "/screenshot");

        // A moment through a camera: exactly those are asked for, and the
        // app's reply (its time and camera with it) comes back whole.
        let selected = tool_result(
            &tool,
            &json!({"camera": "dolly", "time_s": 2.0, "inline": true}),
        )
        .await;
        assert_eq!(selected.get("isError"), None, "{selected}");
        let content = selected["content"].as_array().unwrap();
        assert_eq!(content.len(), 2, "{selected}");
        assert_eq!(content[0]["text"], sampled);
        assert_eq!(content[1]["type"], "image");
        assert_eq!(next(), "/screenshot?time_s=2&camera=dolly");
        for (args, target) in [
            (json!({"camera": "#5"}), "/screenshot?camera=%235"),
            (json!({"time_s": 0}), "/screenshot?time_s=0"),
            // A client that fills every field sends null for one not given.
            (json!({"time_s": null, "camera": null}), "/screenshot"),
            (
                json!({"time_s": 1.5, "camera": null}),
                "/screenshot?time_s=1.5",
            ),
        ] {
            let said = tool_result(&tool, &args).await;
            assert_eq!(said.get("isError"), None, "{args}: {said}");
            assert_eq!(next(), target, "{args}");
        }

        // Not a time, not a camera: refused here, the app never asked.
        for bad in [
            json!({"time_s": -1}),
            json!({"time_s": "2"}),
            json!({"camera": 5}),
            json!({"camera": ""}),
            json!({"time_s": 2, "at": "head"}),
        ] {
            let refused = tool_result(&tool, &bad).await;
            assert_eq!(refused["isError"], true, "{bad}: {refused}");
        }
        let refused = tool_result(&tool, &json!({"time_s": -0.5})).await;
        assert_eq!(
            refused["content"][0]["text"],
            format!("Error: {}", lint::TIME_RULE)
        );
        assert_eq!(asked.try_iter().count(), 0, "nothing reached the app");

        // The app's refusal: an error, its reason verbatim, no picture.
        let refused = tool_result(&tool, &json!({"camera": "ghost", "inline": true})).await;
        assert_eq!(refused["isError"], true, "{refused}");
        let content = refused["content"].as_array().unwrap();
        assert_eq!(content.len(), 1, "{refused}");
        assert_eq!(content[0]["text"], format!("Error: {refusal}"));
        assert_eq!(next(), "/screenshot?camera=ghost");

        // An app older than the moment and the camera draws the person's
        // view now and says nothing of either: an error, and no picture.
        let older = tool_result(&tool, &json!({"camera": "older", "inline": true})).await;
        assert_eq!(older["isError"], true, "{older}");
        let content = older["content"].as_array().unwrap();
        assert_eq!(content.len(), 1, "{older}");
        assert_eq!(
            content[0]["text"],
            format!("Error: {}", super::super::world::OWN_VIEW)
        );
        assert_eq!(next(), "/screenshot?camera=older");
    }

    /// `world_find` reads `camera` as `world_screenshot` does: a string
    /// naming the entity, and a JSON number refused with both forms shown,
    /// never dropped for the person's view.
    #[tokio::test]
    async fn find_takes_a_camera_as_the_screenshot_does() {
        use localgpt_world_agent::mcp::tool_result;

        let tool = FindTool(api());
        let refused = tool_result(&tool, &json!({"phrase": "the chair", "camera": 5})).await;
        assert_eq!(refused["isError"], true, "{refused}");
        let said = refused["content"][0]["text"].as_str().unwrap();
        assert!(said.contains("\"#5\"") && said.contains("\"5\""), "{said}");
        let schema = tool.schema().parameters;
        let screenshot = ScreenshotTool(api()).schema().parameters;
        for described in [
            &schema["properties"]["camera"]["description"],
            &screenshot["properties"]["camera"]["description"],
        ] {
            assert!(described.as_str().unwrap().contains(CAMERA), "{described}");
        }
    }

    /// `world_lint` with `time_s` is the command's timed report, read from
    /// the package: no app has to answer for it.
    #[tokio::test]
    async fn a_timed_lint_over_mcp_is_the_commands_report() {
        use localgpt_world_agent::headless::{self, Command};
        use localgpt_world_agent::mcp::tool_result;

        let dir = tempfile::tempdir().unwrap();
        let world = dir.path().join("keyed.world");
        std::fs::create_dir_all(&world).unwrap();
        headless::run(&world, Command::Init { git: false }).unwrap();
        let scene: Value = serde_json::from_str(
            &std::fs::read_to_string(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../world-agent/tests/tracked-dolly.json"),
            )
            .unwrap(),
        )
        .unwrap();
        for batch in ["stage", "keys"] {
            headless::run(
                &world,
                Command::Submit {
                    batch: json!({"ops": scene[batch]["ops"]}),
                    author: "test".into(),
                    message: None,
                    at: None,
                },
            )
            .unwrap();
        }
        let tool = LintTool(Api::new(
            Endpoint {
                url: "http://127.0.0.1:9/".into(),
                token: "t".into(),
                pid: None,
            },
            world.clone(),
        ));
        let said = tool_result(&tool, &json!({"time_s": 2})).await;
        assert_eq!(said.get("isError"), None, "{said}");
        let text = said["content"][0]["text"].as_str().unwrap();
        let manifest: Value = serde_json::from_str(
            &std::fs::read_to_string(world.join(localgpt_world_agent::live::MANIFEST)).unwrap(),
        )
        .unwrap();
        // Text against text: read back, a float can land an ulp away.
        let expected = lint::lint_json_at(&manifest, Some(2.0)).unwrap().to_json();
        assert_eq!(text, expected.to_string());
        let report: Value = serde_json::from_str(text).unwrap();
        assert_eq!(report["time_s"], 2.0);
        assert_eq!(report["poses"].as_array().map(Vec::len), Some(5));

        for bad in [json!({"time_s": -2}), json!({"time_s": "2"})] {
            let refused = tool_result(&tool, &bad).await;
            assert_eq!(refused["isError"], true, "{bad}: {refused}");
        }
        // With an entry beside the time: the same world, the same report.
        let at_head = tool_result(&tool, &json!({"at": "head", "time_s": 2})).await;
        assert_eq!(at_head.get("isError"), None, "{at_head}");
        assert_eq!(at_head["content"][0]["text"], text);
        let unset = tool_result(&tool, &json!({"time_s": null})).await;
        assert_eq!(unset.get("isError"), None, "{unset}");
        // Without one, the report as it always was.
        let said = tool_result(&tool, &json!({})).await;
        let report: Value =
            serde_json::from_str(said["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(report.get("time_s"), None);
        assert_eq!(report.get("poses"), None);
    }

    #[tokio::test]
    async fn a_world_nothing_has_open_fails_at_startup_not_per_call() {
        // An agent handed a server with no world behind it would keep trying
        // tools that cannot work, so this refuses up front and says how to
        // open the world.
        let err = run(Some(PathBuf::from("/definitely/not/a/world")))
            .await
            .expect_err("no open world");
        let text = err.to_string();
        assert!(text.contains("no open world"), "{text}");
        assert!(
            text.contains("localgpt-app --world"),
            "it should say how to open one: {text}"
        );
    }

    #[test]
    fn the_submit_tool_points_an_agent_at_the_worlds_guide() {
        // An agent that has never heard of this format should be able to find
        // the rules from the tool description alone.
        let description = SubmitTool(api()).schema().description;
        assert!(
            description.contains("/worlds/harbour.world/AGENTS.md"),
            "{description}"
        );
    }

    /// A receipt through a tool names this server's tools as its next steps,
    /// last, and each name is a tool it serves.
    #[test]
    fn a_receipt_through_a_tool_names_the_tools_it_can_call_next() {
        let served: Vec<String> = tools(api()).iter().map(|t| t.name().to_string()).collect();
        let app = json!({"result": "committed", "revision": 7, "id": "sha256:aa", "parent": null,
            "branch": false, "head": "sha256:aa", "on_screen": true, "changes": ["spawn #12 lamp"],
            "spawned": {"lamp": 12}, "stored": {}, "warnings": [],
            "next_steps": ["localgpt world lint checks what you built and names each problem"]});
        let reply = for_tools(app.to_string());
        assert!(
            reply.ends_with(
                r#""next_steps":["world_lint checks what you built and names each problem","world_screenshot shows it as the person sees it"]}"#
            ),
            "{reply}"
        );
        let warned = json!({"result": "committed", "revision": 8, "id": "sha256:bb",
            "parent": "sha256:aa", "branch": true, "head": "sha256:aa", "on_screen": false,
            "changes": [], "spawned": {}, "stored": {}, "warnings": ["gone"]});
        let mut steps = next::read(&reply);
        steps.extend(next::read(&for_tools(warned.to_string())));
        assert_eq!(steps.len(), 3, "{steps:?}");
        for step in &steps {
            let names = next::names(step);
            assert!(!names.is_empty(), "{step}");
            for name in names {
                assert!(served.contains(&name), "{step} names {name}, not a tool");
            }
        }
        // A proposal goes through as the app wrote it.
        let proposed = r#"{"result":"proposed","proposal":3}"#;
        assert_eq!(for_tools(proposed.to_string()), proposed);
    }

    /// Every tool that commits hands back the receipt with its next steps
    /// named as this server's tools, asked as a client asks against
    /// something that answers as the app does (whose receipt names the
    /// commands). A tool added later that hands the app's receipt back as it
    /// came fails here.
    #[tokio::test]
    async fn every_committing_tool_names_the_tools_it_serves_as_next_steps() {
        use localgpt_world_agent::headless::{self, Command};
        use localgpt_world_agent::mcp::tool_result;
        use std::io::{BufRead as _, BufReader, Read as _, Write as _};

        // A package with two figures, read from disk, for `world_shots`.
        let dir = tempfile::tempdir().unwrap();
        headless::run(dir.path(), Command::Init { git: false }).unwrap();
        headless::run(
            dir.path(),
            Command::Submit {
                batch: json!({"ops": [
                    {"SpawnEntity": {"entity": {"name": "ground", "shape": {"Plane": {"x": 20.0, "z": 20.0}}}}},
                    {"SpawnEntity": {"entity": {"name": "MAYA", "transform": {"position": [-0.7, 0, 0]}}}},
                    {"SpawnEntity": {"entity": {"name": "KAI", "transform": {"position": [0.7, 0, 0]}}}}
                ]}),
                author: "test".into(),
                message: None,
                at: None,
            },
        )
        .unwrap();

        let receipt = json!({"result": "committed", "revision": 7, "id": "sha256:aa",
        "parent": "sha256:99", "branch": false, "head": "sha256:aa", "on_screen": true,
        "changes": ["spawn #12 lamp"], "spawned": {"lamp": 12}, "stored": {}, "warnings": [],
        "next_steps": [
            "localgpt world lint checks what you built and names each problem",
            "localgpt world screenshot shows it as the person sees it"
        ]})
        .to_string();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut length = 0;
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|n| n > 0) && line != "\r\n" {
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                    line.clear();
                }
                let mut body = vec![0; length];
                let _ = reader.read_exact(&mut body);
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{receipt}",
                    receipt.len()
                );
            }
        });
        let api = Api::new(
            Endpoint {
                url,
                token: "secret".into(),
                pid: None,
            },
            dir.path().to_path_buf(),
        );
        let served = tools(api.clone());
        let names: Vec<&str> = served.iter().map(|t| t.name()).collect();
        for (tool, args) in [
            (
                "world_submit",
                json!({"ops": [{"SpawnEntity": {"entity": {"name": "lamp"}}}]}),
            ),
            ("world_undo", json!({})),
            (
                "world_shots",
                json!({"kind": "coverage", "a": "MAYA", "b": "KAI", "scene": "4",
                       "in_s": 0, "out_s": 6, "submit": true}),
            ),
        ] {
            let found = served.iter().find(|t| t.name() == tool).unwrap();
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                tool_result(found.as_ref(), &args),
            )
            .await
            .unwrap_or_else(|_| panic!("{tool} answered within five seconds"));
            assert_ne!(result["isError"], true, "{tool}: {result}");
            let text = result["content"][0]["text"].as_str().unwrap();
            assert!(!text.contains("localgpt world"), "{tool}: {text}");
            let steps = next::read(text);
            assert_eq!(steps.len(), 2, "{tool}: {text}");
            for step in &steps {
                for name in next::names(step) {
                    assert!(
                        names.contains(&name.as_str()),
                        "{tool}: {step} names {name}"
                    );
                }
            }
        }
    }

    /// `world_shots` declares every argument of both kinds, and refuses an
    /// argument of the other kind by name before anything is read.
    #[tokio::test]
    async fn world_shots_declares_both_kinds_and_refuses_the_others_arguments_by_name() {
        use localgpt_world_agent::mcp::tool_result;

        let tool = ShotsTool(api());
        let schema = tool.schema().parameters;
        let mut declared: Vec<&str> = schema["properties"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        declared.sort_unstable();
        let mut expected: Vec<&str> = COVERAGE_ARGS
            .iter()
            .chain(REVERSE_ARGS.iter())
            .copied()
            .chain(["kind", "submit", "at"])
            .collect();
        expected.sort_unstable();
        assert_eq!(declared, expected);
        assert_eq!(schema["required"], json!(["kind"]));
        assert_eq!(
            schema["properties"]["kind"]["enum"],
            json!(["coverage", "reverse"])
        );
        assert_eq!(schema["properties"]["scene"]["type"], "string");

        for (args, said) in [
            (
                json!({"kind": "coverage", "camera": "4A", "a": "MAYA", "b": "KAI", "scene": "9", "in_s": 0, "out_s": 6}),
                "Error: `camera` is an argument of kind reverse",
            ),
            (
                json!({"kind": "reverse", "camera": "4B", "scene": "9"}),
                "Error: `scene` is an argument of kind coverage",
            ),
            (
                json!({"kind": "reverse", "camera": "4B", "time_s": 1}),
                "Error: `time_s` is an argument of kind coverage",
            ),
            (
                json!({"kind": "wide"}),
                "Error: `kind` is `coverage` or `reverse`",
            ),
            (
                json!({"kind": "coverage", "a": "MAYA", "b": "KAI", "scene": 9, "in_s": 0, "out_s": 6}),
                "Error: `scene` is a string",
            ),
            (
                json!({"kind": "reverse"}),
                "Error: kind reverse needs `camera`",
            ),
        ] {
            let refused = tool_result(&tool, &args).await;
            assert_eq!(refused["isError"], true, "{args}: {refused}");
            assert_eq!(refused["content"][0]["text"], said, "{args}");
        }
        // A client that fills every field sends null for the other kind's.
        let nulls =
            ShotsTool::ask(&json!({"kind": "reverse", "camera": "4B", "a": null, "scene": null}));
        assert!(nulls.is_ok(), "{nulls:?}");
    }

    /// The tool's text is what `localgpt world show` prints, with and
    /// without `grouped`, read from the same package.
    #[tokio::test]
    async fn world_show_returns_the_commands_lines() {
        use localgpt_world_agent::headless::{self, Command};
        use localgpt_world_agent::mcp::tool_result;

        let dir = tempfile::tempdir().unwrap();
        let world = dir.path().join("yard.world");
        std::fs::create_dir_all(&world).unwrap();
        headless::run(&world, Command::Init { git: false }).unwrap();
        headless::run(
            &world,
            Command::Submit {
                batch: json!({"ops": [
                    {"SpawnEntity": {"entity": {"name": "crate", "shape": {"Cuboid": {"x": 1, "y": 2, "z": 0.5}}}}},
                    {"SpawnEntity": {"entity": {"name": "chest", "shape": {"Cuboid": {"x": 3, "y": 2, "z": 0.5}}}}},
                    {"SpawnEntity": {"entity": {"name": "lamp", "light": {}}}}
                ]}),
                author: "test".into(),
                message: None,
                at: None,
            },
        )
        .unwrap();
        let tool = ShowTool(Api::new(
            Endpoint {
                url: "http://127.0.0.1:9/".into(),
                token: "t".into(),
                pid: None,
            },
            world.clone(),
        ));
        for (args, grouped, json) in [
            (json!({}), false, false),
            (json!({"grouped": true}), true, false),
            (json!({"grouped": true, "json": true}), true, true),
            (json!({"at": "head", "grouped": null}), false, false),
        ] {
            let said =
                tokio::time::timeout(std::time::Duration::from_secs(5), tool_result(&tool, &args))
                    .await
                    .expect("answered in time");
            assert_eq!(said.get("isError"), None, "{said}");
            let text = said["content"][0]["text"].as_str().unwrap();
            let command = super::super::world::shown(&world, None, grouped, json)
                .await
                .unwrap()
                .join("\n");
            assert_eq!(text, command, "{args}");
        }
        let grouped = tool_result(&tool, &json!({"grouped": true})).await;
        let text = grouped["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains("\ncuboid × 2  1–3 × 2 × 0.5 m\n  #"),
            "{text}"
        );
        assert!(text.contains("\nlight × 1\n"), "{text}");
    }

    /// The tool's batch is the command's stdout, byte for byte, read from
    /// the same package; a refusal is the helpers' one line.
    #[tokio::test]
    async fn world_shots_returns_the_commands_batch() {
        use localgpt_world_agent::headless::{self, Command};
        use localgpt_world_agent::mcp::tool_result;

        let dir = tempfile::tempdir().unwrap();
        let world = dir.path().join("talk.world");
        std::fs::create_dir_all(&world).unwrap();
        headless::run(&world, Command::Init { git: false }).unwrap();
        headless::run(
            &world,
            Command::Submit {
                batch: json!({"ops": [
                    {"SpawnEntity": {"entity": {"name": "MAYA", "transform": {"position": [-0.7, 0, 0]}}}},
                    {"SpawnEntity": {"entity": {"name": "MAYA.head", "parent": "MAYA", "transform": {"position": [0, 1.6, 0]}}}},
                    {"SpawnEntity": {"entity": {"name": "KAI", "transform": {"position": [0.7, 0, 0]}}}},
                    {"SpawnEntity": {"entity": {"name": "KAI.head", "parent": "KAI", "transform": {"position": [0, 1.6, 0]}}}}
                ]}),
                author: "test".into(),
                message: None,
                at: None,
            },
        )
        .unwrap();
        let tool = ShotsTool(Api::new(
            Endpoint {
                url: "http://127.0.0.1:9/".into(),
                token: "t".into(),
                pid: None,
            },
            world.clone(),
        ));
        let said = tool_result(
            &tool,
            &json!({"kind": "coverage", "a": "MAYA", "b": "KAI", "scene": "9", "in_s": 0, "out_s": 6}),
        )
        .await;
        assert_eq!(said.get("isError"), None, "{said}");
        let text = said["content"][0]["text"].as_str().unwrap();
        let manifest: Value = serde_json::from_str(
            &std::fs::read_to_string(world.join(localgpt_world_agent::live::MANIFEST)).unwrap(),
        )
        .unwrap();
        let ask = shots::Ask::Coverage(shots::Coverage {
            a: "MAYA".into(),
            b: "KAI".into(),
            scene: "9".into(),
            in_s: 0.0,
            out_s: 6.0,
            side: None,
            time_s: None,
        });
        let expected = shots::propose_json(&manifest, &ask)
            .unwrap()
            .batch()
            .to_string();
        assert_eq!(text, expected);
        let batch: Value = serde_json::from_str(text).unwrap();
        let names: Vec<&str> = batch["ops"]
            .as_array()
            .unwrap()
            .iter()
            .map(|op| op["SpawnEntity"]["entity"]["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["9A", "9B", "9C", "9D", "9E"]);

        let refused = tool_result(
            &tool,
            &json!({"kind": "coverage", "a": "MAYA", "b": "MAYA.head", "scene": "9", "in_s": 0, "out_s": 6}),
        )
        .await;
        assert_eq!(refused["isError"], true, "{refused}");
        assert!(
            refused["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("one figure")
        );
    }
}
