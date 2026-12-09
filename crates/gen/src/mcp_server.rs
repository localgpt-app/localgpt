//! Gen's tool server: every gen tool over MCP, for the agent outside the
//! window — a coding agent (Claude Code, Codex, Gemini CLI), an editor (VS
//! Code, Zed, Cursor), a script. Over stdio as `localgpt-gen mcp-server`,
//! over TCP through the relay (`gen3d::mcp_relay`), and over HTTP with
//! `--mcp-http`.
//!
//! No memory, web, shell or file tools: an MCP client that is a coding agent
//! has its own, and Gen is not an agent.

use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use serde_json::{Value, json};

use localgpt_world_agent::mcp::{Tool, ToolHandler, ToolOutput, ToolSchema, run_mcp_stdio_server};

use crate::gen3d::GenBridge;

/// Serve the gen tools over stdio until the client goes away.
pub async fn run_mcp_server(bridge: Arc<GenBridge>) -> Result<()> {
    run_mcp_stdio_server(create_mcp_tools(bridge), "localgpt-gen").await
}

/// Serve the gen tools over the MCP streamable HTTP transport at
/// `http://127.0.0.1:{port}/mcp`.
pub async fn run_mcp_http_server(bridge: Arc<GenBridge>, port: u16) -> Result<()> {
    let handler = Arc::new(ToolHandler::new("localgpt-gen", create_mcp_tools(bridge)));
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    localgpt_world_agent::mcp::http::run_mcp_http_server(handler, addr).await
}

/// Every gen tool, annotated for MCP: the scene basics and physics,
/// characters, interactions, terrain, UI, the WorldGen pipeline, multi-file
/// worlds and image input.
///
/// Each name is registered once. A call runs the first tool of its name, so
/// a second one would be listed and never run.
pub fn create_mcp_tools(bridge: Arc<GenBridge>) -> Vec<Box<dyn Tool>> {
    let mut tools: Vec<Box<dyn Tool>> = crate::gen3d::tools::create_gen_tools(bridge.clone());
    tools.extend(crate::mcp::avatar_tools::create_character_tools(
        bridge.clone(),
    ));
    tools.extend(crate::mcp::interaction_tools::create_interaction_tools(
        bridge.clone(),
    ));
    tools.extend(crate::mcp::terrain_tools::create_terrain_tools(
        bridge.clone(),
    ));
    tools.extend(crate::mcp::ui_tools::create_ui_tools(bridge.clone()));
    tools.extend(crate::mcp::worldgen_tools::create_worldgen_tools(
        bridge.clone(),
    ));
    tools.extend(crate::mcp::multifile_tools::create_multifile_tools(
        bridge.clone(),
    ));
    tools.extend(crate::mcp::multimodal_tools::create_multimodal_tools(
        bridge,
    ));
    tools.into_iter().map(annotate_tool).collect()
}

// ---------------------------------------------------------------------------
// MCP tool annotations
// ---------------------------------------------------------------------------

/// A tool with the annotations an MCP client reads (`readOnlyHint`,
/// `destructiveHint`, `idempotentHint`).
struct AnnotatedTool {
    inner: Box<dyn Tool>,
    tool_annotations: Value,
}

#[async_trait]
impl Tool for AnnotatedTool {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn schema(&self) -> ToolSchema {
        self.inner.schema()
    }

    fn annotations(&self) -> Option<Value> {
        Some(self.tool_annotations.clone())
    }

    async fn execute(&self, arguments: &str) -> Result<String> {
        self.inner.execute(arguments).await
    }

    /// The inner tool's whole answer. Left to the trait's default, this
    /// would be `execute`'s text alone, and a tool that hands back a
    /// picture (`gen_screenshot` with `inline`) would lose it here, behind
    /// every transport.
    async fn call(&self, arguments: &str) -> Result<ToolOutput> {
        self.inner.call(arguments).await
    }
}

fn annotate_tool(tool: Box<dyn Tool>) -> Box<dyn Tool> {
    let annotations = tool_annotations(tool.name());
    Box::new(AnnotatedTool {
        inner: tool,
        tool_annotations: annotations,
    })
}

/// The annotations for a tool, by its name.
///
/// - **read-only**: query/export/status tools that don't change the scene
/// - **destructive**: delete/clear tools that remove entities irreversibly
/// - **idempotent**: setters that give the same result when repeated
/// - **default**: mutating but neither destructive nor idempotent (spawns, adds)
fn tool_annotations(name: &str) -> Value {
    const READ_ONLY: &[&str] = &[
        "gen_scene_info",
        "gen_entity_info",
        "gen_screenshot",
        "gen_audio_info",
        "gen_list_behaviors",
        "gen_undo_info",
        "gen_export_screenshot",
        "gen_export_gltf",
        "gen_export_html",
        "gen_export_world",
        "gen_validate_navigability",
        "gen_render_depth",
        "gen_check_drift",
        "gen_query_terrain_height",
        "get_avatar_state",
    ];

    const DESTRUCTIVE: &[&str] = &[
        "gen_delete_entity",
        "gen_delete_batch",
        "gen_clear_scene",
        "gen_unload_region",
    ];

    const IDEMPOTENT: &[&str] = &[
        "gen_modify_entity",
        "gen_modify_batch",
        "gen_set_camera",
        "gen_set_camera_mode",
        "gen_set_light",
        "gen_set_environment",
        "gen_set_sky",
        "gen_set_ambience",
        "gen_modify_audio",
        "gen_set_physics",
        "gen_set_gravity",
        "gen_set_spawn_point",
        "gen_set_npc_dialogue",
        "gen_set_tier",
        "gen_set_role",
        "gen_modify_blockout",
        "gen_bulk_modify",
        "gen_edit_navmesh",
        "gen_match_style",
        "gen_pause_behaviors",
        "move_avatar",
        "look_avatar",
        "teleport_avatar",
    ];

    if READ_ONLY.contains(&name) {
        json!({
            "readOnlyHint": true,
            "destructiveHint": false,
        })
    } else if DESTRUCTIVE.contains(&name) {
        json!({
            "readOnlyHint": false,
            "destructiveHint": true,
        })
    } else if IDEMPOTENT.contains(&name) {
        json!({
            "readOnlyHint": false,
            "destructiveHint": false,
            "idempotentHint": true,
        })
    } else {
        json!({
            "readOnlyHint": false,
            "destructiveHint": false,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::*;
    use crate::gen3d::create_gen_channels;

    /// `AGENTS.md`, where an agent reads what a tool takes before it has the
    /// tool's schema.
    const CATALOG: &str = include_str!("../../../AGENTS.md");

    /// The number of tools `AGENTS.md` catalogs. When a tool is added or
    /// removed, update the catalog and the count wherever it is quoted
    /// (`git grep -nw 88`).
    const CATALOGED: usize = 88;

    fn tools() -> Vec<Box<dyn Tool>> {
        let (bridge, _channels) = create_gen_channels();
        create_mcp_tools(bridge)
    }

    /// A call runs the first tool of its name, so a name registered twice
    /// lists a tool that never runs.
    #[test]
    fn a_tool_is_registered_once() {
        let mut registered: BTreeMap<String, usize> = BTreeMap::new();
        for tool in tools() {
            *registered.entry(tool.name().to_string()).or_default() += 1;
        }
        let twice: Vec<&String> = registered
            .iter()
            .filter(|(_, times)| **times > 1)
            .map(|(name, _)| name)
            .collect();
        assert!(twice.is_empty(), "registered more than once: {twice:?}");
    }

    /// `tools/list` shows the schema's name and `tools/call` matches the
    /// tool's, so a tool listed under another name could not be called.
    #[test]
    fn a_tool_is_listed_under_the_name_it_answers_to() {
        for tool in tools() {
            assert_eq!(tool.schema().name, tool.name());
        }
    }

    #[test]
    fn the_catalog_counts_every_tool() {
        assert_eq!(
            tools().len(),
            CATALOGED,
            "AGENTS.md catalogs {CATALOGED} tools: update it, and the count \
             wherever it is quoted (`git grep -nw 88`)"
        );
    }

    /// A tool's row in the catalog, with the cell of the arguments it says
    /// a call must give and the cell of the ones it says a call may.
    struct Row {
        tool: &'static str,
        required: &'static str,
        optional: &'static str,
    }

    /// The catalog's rows for Gen's tools. A row reads
    /// `| tool | what it does | required | optional |`.
    fn catalog() -> Vec<Row> {
        CATALOG
            .lines()
            .filter(|line| line.starts_with("| `gen_"))
            .map(|line| {
                let cells: Vec<&str> = line.split('|').map(str::trim).collect();
                let [_, tool, _, required, optional, _] = cells[..] else {
                    panic!("AGENTS.md: a row has four cells, not this: {line}");
                };
                Row {
                    tool: tool.trim_matches('`'),
                    required,
                    optional,
                }
            })
            .collect()
    }

    /// The arguments a cell names: each is in backticks, and a note beside
    /// one is free.
    fn named(cell: &str) -> BTreeSet<&str> {
        cell.split('`').skip(1).step_by(2).collect()
    }

    #[test]
    fn the_catalog_has_a_row_for_each_tool() {
        let tools = tools();
        let served: BTreeSet<&str> = tools.iter().map(|tool| tool.name()).collect();
        let rows = catalog();
        let listed: BTreeSet<&str> = rows.iter().map(|row| row.tool).collect();
        assert_eq!(
            rows.len(),
            listed.len(),
            "AGENTS.md has two rows for a tool"
        );
        let missing: Vec<_> = served.difference(&listed).collect();
        let stale: Vec<_> = listed.difference(&served).collect();
        assert!(
            missing.is_empty() && stale.is_empty(),
            "AGENTS.md has no row for {missing:?}, and rows for {stale:?}, which are not tools"
        );
    }

    /// An agent writes a call from a tool's row before it has the schema, so
    /// a row names exactly the arguments the schema requires and exactly the
    /// others it has, with `--` for none. When an argument is added, removed
    /// or renamed, change the row.
    #[test]
    fn the_catalog_names_the_arguments_a_tool_takes() {
        let tools = tools();
        let mut wrong = Vec::new();
        for row in catalog() {
            let Some(tool) = tools.iter().find(|tool| tool.name() == row.tool) else {
                continue; // `the_catalog_has_a_row_for_each_tool` names it
            };
            let schema = tool.schema().parameters;
            let required: BTreeSet<&str> = schema["required"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let optional: BTreeSet<&str> = schema["properties"]
                .as_object()
                .into_iter()
                .flat_map(|properties| properties.keys())
                .map(String::as_str)
                .filter(|name| !required.contains(name))
                .collect();
            for (column, cell, takes) in [
                ("required", row.required, &required),
                ("optional", row.optional, &optional),
            ] {
                let names = named(cell);
                let lacks: Vec<_> = takes.difference(&names).collect();
                let adds: Vec<_> = names.difference(takes).collect();
                if !lacks.is_empty() || !adds.is_empty() {
                    wrong.push(format!(
                        "{}, {column}: the row lacks {lacks:?} and adds {adds:?}",
                        row.tool
                    ));
                } else if names.is_empty() && cell != "--" {
                    wrong.push(format!(
                        "{}, {column}: there are none, which is `--`, not {cell:?}",
                        row.tool
                    ));
                }
            }
        }
        assert!(
            wrong.is_empty(),
            "AGENTS.md and the tools' schemas disagree:\n{}",
            wrong.join("\n")
        );
    }

    /// A served tool is wrapped in its annotations, and a wrapper that
    /// forwards `execute` alone answers with text whatever the tool inside
    /// would have handed back. So this asks the tool as a client does:
    /// through the list a server serves, with the window's side faked.
    #[tokio::test]
    async fn a_screenshot_asked_for_inline_comes_back_as_a_picture_through_the_served_tool() {
        use crate::gen3d::commands::{GenCommand, GenResponse};

        let dir = std::env::temp_dir().join(format!("localgpt-gen-inline-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("shot.png");
        std::fs::write(&path, b"\x89PNG not really").unwrap();

        let (bridge, mut channels) = create_gen_channels();
        let saved = path.to_string_lossy().into_owned();
        // Bevy's side: every screenshot is the file above.
        tokio::spawn(async move {
            while let Some(cmd) = channels.cmd_rx.recv().await {
                let response = match cmd {
                    GenCommand::Screenshot { .. } => GenResponse::Screenshot {
                        image_path: saved.clone(),
                    },
                    _ => GenResponse::Error {
                        message: "only screenshots here".into(),
                    },
                };
                let _ = channels.resp_tx.send(response);
            }
        });
        let tools = create_mcp_tools(bridge);
        let screenshot = tools
            .iter()
            .find(|tool| tool.name() == "gen_screenshot")
            .expect("gen_screenshot is served");
        use localgpt_world_agent::mcp::tool_result;

        let plain = tool_result(screenshot.as_ref(), &json!({})).await;
        let content = plain["content"].as_array().unwrap();
        assert_eq!(content.len(), 1, "unasked, the path alone: {plain}");
        assert_eq!(
            content[0]["text"],
            format!("Screenshot saved to: {}", path.display())
        );

        let inline = tool_result(screenshot.as_ref(), &json!({"inline": true})).await;
        let content = inline["content"].as_array().unwrap();
        assert_eq!(content.len(), 2, "the path, then the picture: {inline}");
        assert_eq!(content[0]["text"], plain["content"][0]["text"]);
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["mimeType"], "image/png");
        assert_eq!(content[1]["data"], "iVBORyBub3QgcmVhbGx5");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Bevy's side as each tool that names a next step is answered there.
    fn answer(cmd: crate::gen3d::commands::GenCommand) -> crate::gen3d::commands::GenResponse {
        use crate::gen3d::commands::{GenCommand as C, GenResponse as R};
        use localgpt_world_types::{DomainDrift, DriftReport, SyncStatus};
        match cmd {
            C::ImageToLayout { .. } => R::ImageLayoutAnalysis {
                plan_json: "{}".into(),
                analysis_json: "{}".into(),
            },
            C::PanoramaToWorld { .. } => R::PanoramaWorldGenerated {
                world_name: "panorama".into(),
                regions_planned: 2,
                spawn_point: [0.0, 1.7, 0.0],
                analysis_json: "{}".into(),
                notes: "Layout planned. Nothing is in the scene yet.".into(),
            },
            C::MatchStyle { .. } => R::StyleMatched {
                changes_json: json!({"scope": "all", "intensity": 0.8}).to_string(),
            },
            C::ApplyBlockout { .. } => R::BlockoutApplied {
                entities_spawned: 9,
                regions: 2,
                paths: 1,
                notes: vec![],
            },
            C::BuildNavMesh { .. } => R::NavMeshBuilt {
                walkable_coverage: 80.0,
                component_count: 1,
                cell_count: 400,
            },
            C::CheckDrift { .. } => R::DriftReport(DriftReport {
                overall_status: SyncStatus::MdAhead,
                domains: [
                    SyncStatus::MdAhead,
                    SyncStatus::RonAhead,
                    SyncStatus::SceneAhead,
                    SyncStatus::Conflict,
                    SyncStatus::Unknown,
                ]
                .into_iter()
                .enumerate()
                .map(|(i, status)| DomainDrift {
                    domain: format!("regions/r{i}"),
                    status,
                    detail: None,
                    structural_diffs: vec![],
                })
                .collect(),
            }),
            C::Screenshot { .. } => R::Screenshot {
                image_path: "/tmp/shot.png".into(),
            },
            _ => R::Error {
                message: "not asked here".into(),
            },
        }
    }

    /// Every tool that names a next step names it one way — `next_steps`
    /// last in a JSON result, `Next: ` lines at the end of a text one — and
    /// every tool a step names is one this server registers, so a renamed
    /// tool cannot leave a stale suggestion behind.
    #[tokio::test]
    async fn a_result_names_its_next_steps_one_way_and_only_tools_that_exist() {
        use localgpt_world_agent::mcp::tool_result;
        use localgpt_world_agent::next;

        let (bridge, mut channels) = create_gen_channels();
        tokio::spawn(async move {
            while let Some(cmd) = channels.cmd_rx.recv().await {
                let _ = channels.resp_tx.send(answer(cmd));
            }
        });
        let tools = create_mcp_tools(bridge);
        let registered: BTreeSet<&str> = tools.iter().map(|tool| tool.name()).collect();
        let spec = serde_json::to_value(crate::worldgen::BlockoutSpec::from_prompt(
            "a village by a lake",
            [50.0, 50.0],
            Some(1),
        ))
        .unwrap();
        // Each tool, its arguments, and whether its result is JSON.
        let asks = [
            (
                "gen_image_to_layout",
                json!({"image": "/tmp/ref.png"}),
                true,
            ),
            (
                "gen_panorama_to_world",
                json!({"image": "/tmp/pano.png"}),
                true,
            ),
            ("gen_match_style", json!({"image": "/tmp/ref.png"}), true),
            (
                "gen_match_style",
                json!({"image": "/tmp/ref.png", "scope": "lighting"}),
                true,
            ),
            (
                "gen_match_style",
                json!({"image": "/tmp/ref.png", "scope": "materials"}),
                true,
            ),
            (
                "gen_match_style",
                json!({"image": "/tmp/ref.png", "scope": "atmosphere"}),
                true,
            ),
            ("gen_apply_blockout", json!({"spec": spec}), false),
            ("gen_auto_refine", json!({"max_iterations": 1}), true),
            ("gen_build_navmesh", json!({}), false),
            ("gen_check_drift", json!({}), true),
        ];
        let mut steps = Vec::new();
        for (name, args, is_json) in asks {
            let tool = tools
                .iter()
                .find(|tool| tool.name() == name)
                .unwrap_or_else(|| panic!("{name} is served"));
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                tool_result(tool.as_ref(), &args),
            )
            .await
            .unwrap_or_else(|_| panic!("{name} answered within five seconds"));
            assert_ne!(result["isError"], true, "{name}: {result}");
            let text = result["content"][0]["text"].as_str().unwrap().to_string();
            let these = next::read(&text);
            assert!(!these.is_empty(), "{name} names no next step: {text}");
            if is_json {
                let tail = &text[text.rfind("\"next_steps\"").expect("the key")..];
                let list = tail.trim_end().strip_suffix('}').unwrap();
                let list = list.split_once(':').unwrap().1;
                assert_eq!(
                    serde_json::from_str::<Vec<String>>(list).ok().as_deref(),
                    Some(these.as_slice()),
                    "{name}: `next_steps` is a list, last: {text}"
                );
                for old in ["\"next_step\"", "\"instructions\"", "\"suggestion\""] {
                    assert!(!text.contains(old), "{name} still says {old}: {text}");
                }
                // The facts stay and name no call: that is the steps' job.
                let mut facts: Value = serde_json::from_str(&text).unwrap();
                facts.as_object_mut().unwrap().remove(next::KEY);
                fn texts(value: &Value, out: &mut Vec<String>) {
                    match value {
                        Value::String(text) => out.push(text.clone()),
                        Value::Array(items) => items.iter().for_each(|v| texts(v, out)),
                        Value::Object(fields) => fields.values().for_each(|v| texts(v, out)),
                        _ => {}
                    }
                }
                let mut said = Vec::new();
                texts(&facts, &mut said);
                assert!(
                    said.iter().all(|text| next::names(text).is_empty()),
                    "{name}: a fact names a call: {facts}"
                );
                match name {
                    "gen_match_style" => assert!(
                        facts["notes"]
                            .as_str()
                            .is_some_and(|n| n.starts_with("Nothing in the scene is changed")),
                        "the result says nothing was applied: {facts}"
                    ),
                    "gen_auto_refine" => {
                        let guidance = facts["guidance"].as_str().unwrap_or_default();
                        for word in [
                            "style_consistency",
                            "spatial_coherence",
                            "density_balance",
                            "0.0",
                            "1.0",
                            "target_score",
                        ] {
                            assert!(
                                guidance.contains(word),
                                "the method keeps {word}: {guidance}"
                            );
                        }
                    }
                    _ => {}
                }
            } else {
                let lines: Vec<&str> = text.lines().collect();
                let first = lines.len() - these.len();
                assert!(
                    lines[first..]
                        .iter()
                        .all(|line| line.starts_with(next::PREFIX))
                        && !lines[..first].iter().any(|line| line.contains("gen_")),
                    "{name}: the facts, then a `Next: ` line a step: {text}"
                );
            }
            steps.extend(these);
        }
        for step in &steps {
            let names = next::names(step);
            assert!(
                names
                    .first()
                    .is_some_and(|first| step.starts_with(first.as_str())),
                "a step starts with the tool to call: {step}"
            );
            for name in names {
                assert!(
                    registered.contains(name.as_str()),
                    "{step} names {name}, which is not a registered tool"
                );
            }
        }
    }
}
