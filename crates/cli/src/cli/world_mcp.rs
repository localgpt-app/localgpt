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
use localgpt_world_agent::mcp::Tool;
use localgpt_world_agent::mcp::{ToolOutput, ToolSchema, run_mcp_stdio_server};
use serde_json::{Value, json};

use super::world_api::Api;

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
    let api = Api::new(endpoint, dir);
    #[allow(unused_mut)] // without `audio`, nothing is added
    let mut tools: Vec<Box<dyn Tool>> = vec![
        Box::new(SubmitTool(api.clone())),
        Box::new(UndoTool(api.clone())),
        Box::new(LogTool(api.clone())),
        Box::new(TipsTool(api.clone())),
        Box::new(GotoTool(api.clone())),
        Box::new(VerifyTool(api.clone())),
        Box::new(LintTool(api.clone())),
        Box::new(ScreenshotTool(api.clone())),
        Box::new(SelectionTool(api.clone())),
        Box::new(FindTool(api.clone())),
        Box::new(LinkTool(api)),
    ];
    #[cfg(feature = "audio")]
    tools.extend(audio);
    run_mcp_stdio_server(tools, "localgpt-world").await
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
    "Every batch committed to this world, oldest first: its id, the entry it builds on (parent), revision, author, message and changes — and which entry is the head.",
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
                "Take a screenshot of the open world: the person's view, now. Returns the \
                 PNG's path and which entry it shows; with `inline`, the picture itself as well. \
                 Use it to see what an edit actually did — after world_lint, which says in numbers \
                 what a picture leaves you to judge."
                    .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "inline": {
                        "type": "boolean",
                        "description": "Also return the picture itself, as image content. For an agent that cannot read the path, or to save the second call."
                    }
                }
            }),
        }
    }

    async fn execute(&self, _arguments: &str) -> Result<String> {
        self.0.call(reqwest::Method::GET, "/screenshot", None).await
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
        let report = super::world::lint_report(self.0.dir(), args["at"].as_str()).await?;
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
                    "camera": {"type": "string", "description": "Read sides and distance through this camera entity (a shot's name, or `#id`) instead of the person's view."},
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
            args["camera"].as_str(),
            args["at"].as_str(),
        )
        .await?;
        Ok(found.to_json().to_string())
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
        self.0.call(reqwest::Method::POST, "/ops", Some(body)).await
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
        self.0
            .call(reqwest::Method::POST, "/undo", Some(body))
            .await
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
                 show a branch you made, or to look at an earlier state before a screenshot."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "tip": {
                        "type": ["string", "null"],
                        "description": "The entry's id (from world_tips or world_log), or null for the world before any entry."
                    }
                },
                "required": ["tip"]
            }),
        }
    }

    async fn execute(&self, arguments: &str) -> Result<String> {
        let args: Value = serde_json::from_str(arguments)
            .map_err(|e| anyhow::anyhow!("the arguments aren't JSON: {e}"))?;
        let tip = match args.get("tip") {
            Some(tip @ (Value::String(_) | Value::Null)) => tip.clone(),
            _ => anyhow::bail!("`tip` is an entry id, or null for the base"),
        };
        self.0
            .call(reqwest::Method::POST, "/goto", Some(json!({"tip": tip})))
            .await
    }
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

    #[test]
    fn every_tool_is_named_and_described_for_an_agent_that_has_not_been_told_about_worlds() {
        let tools: Vec<Box<dyn Tool>> = vec![
            Box::new(SubmitTool(api())),
            Box::new(UndoTool(api())),
            Box::new(LogTool(api())),
            Box::new(TipsTool(api())),
            Box::new(GotoTool(api())),
            Box::new(VerifyTool(api())),
            Box::new(LintTool(api())),
            Box::new(ScreenshotTool(api())),
            Box::new(SelectionTool(api())),
            Box::new(FindTool(api())),
            Box::new(LinkTool(api())),
        ];
        let mut names: Vec<&str> = tools.iter().map(|t| t.name()).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "world_find",
                "world_goto",
                "world_link",
                "world_lint",
                "world_log",
                "world_screenshot",
                "world_selection",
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
    /// `inline`, the tool hands back the picture too. Asked the way a
    /// client asks, against something that answers as the app does.
    #[tokio::test]
    async fn a_screenshot_asked_for_inline_comes_back_as_a_picture() {
        use std::io::{BufRead as _, BufReader, Write as _};

        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("shot-1.png");
        std::fs::write(&png, b"\x89PNG not really").unwrap();
        let reply =
            json!({"path": png, "revision": 3, "tip": "sha256:aa", "at_head": true}).to_string();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let said = reply.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                // The request's head, to its blank line: a GET has no body.
                while reader.read_line(&mut line).is_ok_and(|n| n > 0) && line != "\r\n" {
                    line.clear();
                }
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{said}",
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
        use localgpt_world_agent::mcp::tool_result;

        let plain = tool_result(&tool, &json!({})).await;
        let content = plain["content"].as_array().unwrap();
        assert_eq!(content.len(), 1, "unasked, the app's reply alone: {plain}");
        assert_eq!(content[0]["text"], reply);

        let inline = tool_result(&tool, &json!({"inline": true})).await;
        let content = inline["content"].as_array().unwrap();
        assert_eq!(content.len(), 2, "the reply, then the picture: {inline}");
        assert_eq!(content[0]["text"], reply);
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["mimeType"], "image/png");
        assert_eq!(content[1]["data"], "iVBORyBub3QgcmVhbGx5");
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
}
