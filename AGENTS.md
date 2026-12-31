# AGENTS.md

> Agent and tool discovery document for LocalGPT, in the [AGENTS.md](https://agents.md/) format.
>
> **Changing this repository?** Read [CLAUDE.md](CLAUDE.md) first: the build commands, the architecture and the rules are there. This file is the catalog of the MCP servers and tools an agent finds when it drives LocalGPT.

## Project

**LocalGPT** is the desktop app where a document, a song, a screenplay or a prompt becomes a walkable `.world`, written in Rust: Gen, the world builder (Bevy, procedural audio, collaborative sessions), with its tools served over MCP to the coding agents you already use; the `localgpt` command line for `.world` packages; and the format crates. LocalGPT runs no language model and holds no key — the agents come from their makers, and this file is what they find.

- License: Apache 2.0
- Repository: <https://github.com/localgpt-app/localgpt>
- Language: Rust
- Contributor guidance: [CLAUDE.md](CLAUDE.md)

## MCP Servers

LocalGPT exposes three MCP servers, all JSON-RPC 2.0, all built on `localgpt-world-agent`'s `mcp` module.

### localgpt gen / localgpt-gen mcp-server (Gen)

The world builder's tools, with a Bevy window or without one. `localgpt gen …` forwards to `localgpt-app gen …` when the desktop app is installed (such as inside `LocalGPT.app`), or falls back to standalone `localgpt-gen`:

```bash
localgpt gen mcp-server                     # the agent's own process: a window plus the tools
localgpt gen mcp-server --headless          # no window: CI, batch generation
localgpt gen mcp-server --connect           # the tools of a window whose relay is on
localgpt gen mcp-server --mcp-http 8765     # also the streamable HTTP transport, at http://127.0.0.1:8765/mcp
```

`localgpt-app mcp-server` and `localgpt-gen mcp-server` accept the exact same flags. `--connect` is only a bridge to the window's relay, so `localgpt` runs it itself, with neither the app nor `localgpt-gen` installed; the relay is `localgpt gen --mcp-relay`, or **MCP** in the desktop app's bar (not on a live canvas, which agents change through `localgpt world mcp`).

**Exposed tools:** 88 `gen_*` tools for scene manipulation, audio, behaviors, world management, avatars and NPCs, physics, terrain, interactions, UI, the worldgen pipeline, multi-file worlds and image input — the same set over every transport. None calls a model or a service.

### localgpt world mcp (the shim)

An open `.world` package's tools over stdio, forwarded to the app that has the world open (`LOCALGPT_WORLD_DIR`, which the desktop app's terminals set, or the folder as the argument):

| Tool | What it does |
|------|--------------|
| `world_submit` | Commit a batch of edit ops, whole or not at all (`ops`; `message`, `author`, `at`) |
| `world_undo` | Take back the newest edit by appending its inverse (`author`, `at`) |
| `world_log`, `world_tips` | `world_log`: the history, every entry with its entity count, the head, the entry on screen and the bookmarks; `world_tips`: where it ends, every branch tip, the head and the entry on screen |
| `world_goto` | Show an entry in the app's window; nothing is written (`tip`, or `bookmark` by name) |
| `world_bookmark` | Name a version: a bookmark stays on its entry while the head moves, written to `package.json` alone (`name`; `at`, else the head; `rename_to`; `remove`) |
| `world_verify` | Whether the fold of the log still equals the head, and the placed entities' meshes and textures their hashes |
| `world_lint` | What each camera sees, in numbers, and what is probably a mistake, each finding with a stable `code` and a hint; nothing is rendered (`at`; `time_s` lints the world at that second and adds every entity's pose and each camera's position, direction and focus distance) |
| `world_show` | What is in the world, as `localgpt world show` prints it: a line per entity; with `grouped`, grouped as the app's outliner groups them, each group's count and size in metres, its members beneath (`at`, `grouped`; `json`: the manifest, or with `grouped` the groups) |
| `world_find` | Which entities a phrase means, as the person looking at the world means it — or the question to ask them (`phrase`; `camera`, named as for `world_screenshot`; `at`) |
| `world_shots` | Dialogue shots worked out from where two people stand, as a batch of ordinary `SpawnEntity` ops: `coverage` (five cameras on two subjects, every one on one side of the line) or `reverse` (one shot mirrored onto its partner); with `submit`, committed (`kind`; coverage: `a`, `b`, `scene`, `in_s`, `out_s`, `side`, `time_s`; reverse: `camera`, `partner`; both: `submit`, `at`; an argument of the other kind is refused by name) |
| `world_seed` | A whole place from an idea: settings and a small program become land, buildings, plants, light and sound, committed as one entry, the same place every time. With no arguments, the guide to writing one, the seed world that stands as a file, and those made before with their share codes (`world`, or `code`; `number`, alone a variation; `set`; `message`; `fresh`; `anyway`) |
| `world_link` | The world as a link that opens in a browser with nothing uploaded (`at`) |
| `world_screenshot` | The person's view now, as a PNG's path; with `inline`, the picture itself as image content. `time_s` alone draws that second from the person's view, `camera` alone (its name, or its id as `#5`; a bare number that is no entity's name is read as an id) looks through that camera at the playhead's second, and the reply then says `time_s` and `camera`; the picture is the canvas as drawn, a proposal or a replay included; the playhead, the shot on screen and the person's camera are left where they were |
| `world_selection` | What the person has selected, and where they are looking from |

```bash
localgpt world mcp [DIR]
```

It also serves the tools of the [audio models](#audio-models-installed-only) installed on this machine, writing what they make into the world's `assets/`.

An actor or a camera moves on keys: an entity's `ext-cinematography.track`, set with the ordinary `SpawnEntity` and `ModifyEntity` ops (there is no op kind of its own, and `PathFollow` is no stand-in for keys). A track keys the entity's local translation, rotation (XYZ Euler degrees) and scale in seconds; its behaviors then run from where the keys put it, at the same second. A patch of `ext-cinematography` replaces the whole block, so send its `camera` and `shot` again beside a new `track`. The package's generated `AGENTS.md` has the shapes of keys, clips and what happens before and after them.

### localgpt audio mcp (the audio models)

The installed audio models' tools alone, for an agent that is not working on a world; they write into the directory the server was started in. It refuses to start when no model is installed, and in a `localgpt` built without the models, which is what npm and a plain `cargo install localgpt` give: the one inside `LocalGPT.app` has them, and so does `cargo install localgpt --features audio`.

```bash
localgpt audio list                 # what can be installed, and what is
localgpt audio install stems notes  # or --all; the desktop app's Audio button does the same
localgpt audio mcp
```

A server lists its tools when it starts: after installing a model, restart the agent's MCP server to get its tool.

### Transport

| Transport | Status | Notes |
|-----------|--------|-------|
| stdio | Supported | JSON-RPC 2.0, one message per line |
| Streamable HTTP | Supported | `localgpt-gen mcp-server --mcp-http <port>`; JSON-RPC at `/mcp` |
| The relay | Supported | `localgpt gen --mcp-relay` beside a window, or MCP in the desktop app's bar; `localgpt gen mcp-server --connect` is its stdio end |

### Protocol Version

`2024-11-05`

### Client Configuration

Add to your MCP client config (using `localgpt` when `LocalGPT.app` is installed, or `"command": "localgpt-gen", "args": ["mcp-server"]` directly):

```json
{
  "mcpServers": {
    "localgpt-gen": {
      "command": "localgpt",
      "args": ["gen", "mcp-server"]
    }
  }
}
```

For the window you are looking at, run `localgpt gen --mcp-relay` (or turn on MCP in the desktop app's bar) and give the client `["gen", "mcp-server", "--connect"]` instead.

## Tool Catalog

A tool answers with one text block. The two that make a picture a client would look at, `gen_screenshot` and `world_screenshot`, answer with its path, and with `inline: true` the picture too, as an MCP `image` block: a path is only an answer to an agent that shares the server's files.

A result with a call worth making next says so, the same way for every tool and command: in JSON the key `next_steps`, a list of short sentences (a JSON object's key order means nothing, so none is promised); in text the last lines, one a step, each starting `Next: `. Each step starts with the tool or command to call and says what it gives, and names only tools that exist (a test holds them to the registered set). A result with nothing worth suggesting has neither. `world_submit`, `world_undo` and `world_shots` with `submit` hand back the commit's receipt, whose `next_steps` name `world_lint` (at the new tip, for a branch) and, when nothing warned and the window shows the commit, `world_screenshot`.

Every tool below is Gen's, except the audio models' at the end; the names are what `localgpt gen mcp-server` (or `localgpt-gen mcp-server`) lists. Each row names every argument its tool takes, the ones a call must give and the ones it may, and a test holds Gen's rows to the tools' schemas. A call that carries any other argument is refused and the tool is not run: the answer lists the arguments the tool takes. There are no memory, web or file tools: the agent brings its own.

### Gen: Scene Query

| Tool | Description | Required Params | Optional Params |
|------|-------------|-----------------|-----------------|
| `gen_scene_info` | Get complete scene hierarchy with all entities, transforms, and materials | -- | -- |
| `gen_entity_info` | Get detailed information about a specific entity | `name` | -- |
| `gen_screenshot` | Capture a screenshot with optional highlighting and annotations | -- | `width`, `height`, `highlight_entity`, `highlight_color`, `camera_angle` (current/top_down/isometric/front/entity_focus), `include_annotations`, `wait_frames`, `inline` (also return the picture itself, as image content) |

### Gen: Entity Manipulation

| Tool | Description | Required Params | Optional Params |
|------|-------------|-----------------|-----------------|
| `gen_spawn_primitive` | Spawn a 3D primitive shape (Cuboid, Sphere, Cylinder, Cone, Capsule, Torus, Plane, Pyramid, Tetrahedron, Icosahedron, Wedge) | `name`, `shape` | `dimensions`, `position`, `rotation_degrees`, `scale`, `color`, `metallic`, `roughness`, `emissive`, `alpha_mode`, `unlit`, `parent` |
| `gen_modify_entity` | Modify properties of an existing entity (partial update); on a mesh file's entity a colour is a node override and other material fields write a new file | `name` | `position`, `rotation_degrees`, `scale`, `color`, `metallic`, `roughness`, `emissive`, `alpha_mode`, `unlit`, `double_sided`, `reflectance`, `visible`, `parent` |
| `gen_delete_entity` | Delete an entity and all its children | `name` | -- |
| `gen_spawn_batch` | Spawn multiple primitives in a single call | `entities` (array) | `expected_revision` |
| `gen_modify_batch` | Modify multiple entities in a single call; all or nothing, but for a mesh file that cannot be written | `entities` (array) | `expected_revision` |
| `gen_delete_batch` | Delete multiple entities in a single call | `names` (array) | `expected_revision` |
| `gen_spawn_mesh` | Create custom geometry from raw vertex data, stored as a mesh file | `name`, `vertices`, `indices` | `normals`, `uvs`, `color`, `metallic`, `roughness`, `position`, `rotation_degrees`, `scale`, `parent`, `emissive`, `alpha_mode`, `unlit`, `double_sided`, `reflectance` |
| `gen_load_gltf` | Load a glTF/GLB file into the scene | `path` | `segment` (split into editable parts) |
| `gen_define_creation` | Make a reusable creation (a tree, a lamp post, a house) from entities you built | `name`, `entities` | `category`, `replace`, `instance_name` |
| `gen_spawn_instance` | Place a copy of a creation made with `gen_define_creation` | `creation`, `name` | `position`, `rotation_degrees`, `scale`, `overrides` |

### Gen: Camera, Lighting & Environment

| Tool | Description | Required Params | Optional Params |
|------|-------------|-----------------|-----------------|
| `gen_set_camera` | Set camera position and look-at target | -- | `position`, `look_at`, `fov_degrees` |
| `gen_set_light` | Add or update a light source (directional, point, spot) | `name` | `light_type`, `color`, `intensity`, `position`, `direction`, `shadows`, `range`, `outer_angle`, `inner_angle` |
| `gen_set_environment` | Set background color and ambient light | -- | `background_color`, `ambient_light`, `ambient_color` |

### Gen: Audio

| Tool | Description | Required Params | Optional Params |
|------|-------------|-----------------|-----------------|
| `gen_set_ambience` | Set global ambient soundscape (wind, rain, forest, ocean, cave, stream, silence) | `layers` (array) | `master_volume` |
| `gen_audio_emitter` | Create a spatial audio emitter (water, fire, hum, wind, custom waveforms, or a sound file in the world's `assets/`) | `name`, `sound` | `entity`, `position`, `radius`, `volume` |
| `gen_modify_audio` | Modify an existing audio emitter | `name` | `volume`, `radius`, `sound` |
| `gen_audio_info` | Get current audio state (layers, emitters, volumes) | -- | -- |

### Gen: Behaviors

| Tool | Description | Required Params | Optional Params |
|------|-------------|-----------------|-----------------|
| `gen_add_behavior` | Add a continuous behavior (orbit, spin, bob, look_at, pulse, swing, path_follow, bounce) | `entity`, `behavior` | `behavior_id` |
| `gen_remove_behavior` | Remove behaviors from an entity | `entity` | `behavior_id` (omit to remove all) |
| `gen_list_behaviors` | List all active behaviors | -- | `entity` (filter) |
| `gen_pause_behaviors` | Pause or resume all behaviors | `paused` | -- |

### Gen: World Management

| Tool | Description | Required Params | Optional Params |
|------|-------------|-----------------|-----------------|
| `gen_save_world` | Save scene as a world skill (world.ron + SKILL.md) | `name` | `description`, `path` |
| `gen_load_world` | Load a world skill, restoring scene, behaviors, audio, and camera | `path` | `clear` (default: true) |
| `gen_export_world` | Export world to glTF for external viewers | -- | `format` (glb/gltf) |
| `gen_export_html` | Export world as self-contained HTML with Three.js | -- | -- |
| `gen_export_screenshot` | Render a high-resolution image to a file | `path` | `width`, `height` |
| `gen_export_gltf` | Export the current scene as a glTF binary (.glb) | -- | `path` |
| `gen_fork_world` | Copy a world skill to a new name with attribution | `source`, `new_name` | -- |
| `gen_clear_scene` | Remove all entities, stop audio, reset behaviors | -- | `keep_camera`, `keep_lights` |
| `gen_undo` | Undo the last scene edit | -- | -- |
| `gen_redo` | Redo the last undone edit | -- | -- |
| `gen_undo_info` | Show undo/redo stack state | -- | -- |

### Gen: Avatar & Characters (P1)

| Tool | Description | Required Params | Optional Params |
|------|-------------|-----------------|-----------------|
| `gen_spawn_player` | Spawn a controllable player character with movement and collision | -- | `position`, `rotation`, `walk_speed`, `run_speed`, `jump_force`, `camera_mode`, `camera_distance`, `collision_radius`, `collision_height` |
| `gen_set_spawn_point` | Set a spawn/respawn location | `position` | `rotation`, `name`, `is_default` |
| `gen_add_npc` | Create an NPC with optional patrol or wander behavior; saved and loaded with its walk and dialogue as the format's `ext-npc` extension | `position`, `name` | `model`, `behavior` (idle/patrol/wander), `patrol_points`, `patrol_speed`, `dialogue_id` |
| `gen_set_npc_dialogue` | Attach a branching conversation tree to an NPC | `npc_id`, `nodes`, `start_node` | `trigger` (proximity/click), `trigger_radius` |
| `gen_set_camera_mode` | Switch camera mode (first_person, third_person, top_down, fixed) | `mode` | `distance`, `pitch`, `fov`, `transition_duration`, `fixed_position`, `fixed_look_at` |

### Gen: Interaction & Triggers (P2)

| Tool | Description | Required Params | Optional Params |
|------|-------------|-----------------|-----------------|
| `gen_add_trigger` | Add trigger+action to an entity (proximity, click, area, collision, timer) | `entity_id`, `trigger_type`, `action` | `radius`, `cooldown`, `interval`, `max_distance`, `prompt_text`, `once`, `destination`, `text`, `amount`, `state_key`, `category`, `requires_item`, `duration`, `volume` |
| `gen_add_teleporter` | Create a portal that teleports the player on contact | `position`, `destination` | `size`, `effect`, `sound`, `label` |
| `gen_add_collectible` | Make an entity collectible with score and pickup effects | `entity_id` | `value`, `category`, `pickup_sound`, `pickup_effect`, `respawn_time` |
| `gen_add_door` | Add interactive door with open/close and optional key requirement | `entity_id` | `trigger`, `open_angle`, `open_duration`, `auto_close`, `auto_close_delay`, `requires_key` |
| `gen_link_entities` | Wire one entity's event to trigger another entity's action | `source_id`, `source_event`, `target_id`, `target_action` | `condition` |

### Gen: Terrain & Landscape (P3)

| Tool | Description | Required Params | Optional Params |
|------|-------------|-----------------|-----------------|
| `gen_add_terrain` | Generate procedural terrain from noise with collision mesh; heights are a mesh file (a flat one over 400 m a side too), resolution 1 to 512 cells per side | -- | `size`, `resolution`, `height_scale`, `noise_type`, `noise_octaves`, `noise_frequency`, `seed`, `material`, `position` |
| `gen_add_water` | Create a transparent water plane whose waves are two bob behaviors; over 400 m a side, a mesh file | -- | `height`, `size`, `color`, `opacity`, `wave_speed`, `wave_height`, `position` |
| `gen_add_path` | Create walkable path between waypoints, stored as a mesh file | `points` | `width`, `material`, `curved`, `raised`, `border` |
| `gen_add_foliage` | Scatter vegetation via Poisson disk sampling (trees, bushes, grass, flowers, rocks), one mesh file per patch | `foliage_type` | `center`, `radius`, `density`, `scale_range`, `seed`, `avoid_paths`, `avoid_water`, `max_slope` |
| `gen_set_sky` | Set the scene's sun (the lowest-id directional light with no parent, shape or mesh file; in a scene with none, a call that gives a preset other than `custom`, or a sun value, adds one named `sun` (or `sun_2` and so on when that name is taken), with the preset's values, or day's where the call gives no preset, for what it does not give), the ambient light and the fog, each only when the call names it, as one undoable edit. A preset sets all three (sunset and overcast with fog) and a value given replaces the preset's; without a preset, or with `custom`, only the values given change. A `sun_intensity` of 1 is 10 000 lux, an `ambient_intensity` of 1 is 1000 in `gen_set_environment`'s brightness. The fog is not saved with the world | -- | `preset`, `sun_altitude`, `sun_azimuth`, `sun_intensity`, `ambient_color`, `ambient_intensity`, `fog_enabled`, `fog_color`, `fog_start`, `fog_end` |
| `gen_query_terrain_height` | Query terrain Y height at (x, z) coordinates | -- | `x`, `z`, `points` (several at once) |

### Gen: In-World UI (P4)

| Tool | Description | Required Params | Optional Params |
|------|-------------|-----------------|-----------------|
| `gen_add_sign` | Place readable text in the world as a sign or billboard | `position`, `text` | `font_size`, `color`, `background_color`, `billboard`, `max_width`, `rotation` |
| `gen_add_hud` | Add persistent screen-space HUD element (score, health, timer, text) | `element_type` | `position`, `label`, `initial_value`, `font_size`, `color`, `id` |
| `gen_add_label` | Attach a floating name label to an entity (billboards toward camera) | `entity_id`, `text` | `color`, `background_color`, `offset_y`, `font_size`, `visible_distance` |
| `gen_add_tooltip` | Add contextual tooltip shown on proximity or look-at | `entity_id`, `text` | `trigger`, `range`, `style`, `color`, `duration` |
| `gen_add_notification` | Show transient notification (toast, banner, achievement) | `text` | `style`, `position`, `duration`, `color`, `icon`, `sound` |

### Gen: Physics (P5)

| Tool | Description | Required Params | Optional Params |
|------|-------------|-----------------|-----------------|
| `gen_set_physics` | Enable physics on an entity (dynamic/static/kinematic) | `entity_id` | `body_type`, `mass`, `friction`, `restitution`, `gravity_scale`, `linear_damping`, `angular_damping`, `lock_rotation` |
| `gen_add_collider` | Add collision shape (box, sphere, capsule, cylinder, mesh) | `entity_id` | `shape`, `size`, `offset`, `is_trigger` (overlap only, no collision) |
| `gen_add_joint` | Create physical constraint between entities (fixed, revolute, spherical, prismatic, spring) | `entity_a`, `entity_b` | `joint_type`, `anchor_a`, `anchor_b`, `axis`, `limits`, `stiffness`, `damping` |
| `gen_add_force` | Create force field or impulse (directional, point_attract, point_repel, vortex, impulse) | `position` | `force_type`, `strength`, `radius`, `direction`, `falloff`, `affects_player`, `continuous` |
| `gen_set_gravity` | Set gravity for the scene, in a zone, or on one entity | -- | `direction`, `strength`, `entity_id`, `zone_position`, `zone_radius`, `transition_duration` |

### Gen: WorldGen Pipeline (WG)

| Tool | Description | Required Params | Optional Params |
|------|-------------|-----------------|-----------------|
| `gen_plan_layout` | Generate a world layout plan (BlockoutSpec) from text description | `prompt` | `size`, `seed` |
| `gen_apply_blockout` | Generate 3D blockout scene from a BlockoutSpec; a box or flat terrain over 400 m a side is a mesh file | `spec` | `show_debug_volumes`, `generate_terrain`, `generate_paths` |
| `gen_populate_region` | Fill a blockout region with 3D content | `region_id` | `style_hint`, `replace_existing` |
| `gen_set_tier` | Set entity placement tier (hero, medium, decorative) | `entity`, `tier` | -- |
| `gen_set_role` | Set entity semantic role (ground, structure, prop, vegetation, etc.) | `entity`, `role` | -- |
| `gen_bulk_modify` | Modify all entities matching a role (scale, recolor, remove, hide, show); a recolour is one undoable edit and names each entity whose recolour was refused | `role`, `action` | `region_id` |
| `gen_modify_blockout` | Add, remove, resize, or move blockout regions; a region box over 400 m a side is a mesh file | `action` | `auto_regenerate` |
| `gen_evaluate_scene` | Capture a screenshot and scene metadata for quality evaluation; the agent's own vision judges it | -- | `focus_entity`, `reference_prompt` |
| `gen_auto_refine` | Iteratively evaluate and refine the scene | -- | `max_iterations`, `target_score`, `reference_prompt` |
| `gen_build_navmesh` | Generate navigation mesh from scene geometry | -- | `agent_radius`, `agent_height`, `max_slope`, `step_height`, `cell_size` |
| `gen_validate_navigability` | Check scene traversability between points or overall | -- | `from`, `to`, `check_all_regions` |
| `gen_edit_navmesh` | Manually mark walkable/blocked areas on navmesh | `action`, `position` | `radius`, `connection_target`, `bidirectional` |
| `gen_regenerate` | Regenerate content in modified blockout regions | -- | `region_ids`, `preview_only`, `preserve_manual` |
| `gen_render_depth` | Render a depth map of the scene to a PNG, for an agent's own image tools | -- | `camera_angle`, `custom_position`, `custom_look_at`, `resolution`, `near_plane`, `far_plane`, `add_noise`, `output_path` |

### Gen: Multi-File WorldGen & Sync

| Tool | Description | Required Params | Optional Params |
|------|-------------|-----------------|-----------------|
| `gen_write_world_plan` | Create SKILL.md, world.md, and root world.ron from a structured plan | `name` | `generation_strategy`, `description`, `regions`, `constraints`, `environment`, `camera` |
| `gen_write_region` | Write a .md + .ron file pair for a region | `region_id` | `flush`, `design_intent`, `entities`, `bounds` |
| `gen_load_region` | Load a region .ron and spawn its entities into the scene | `region_id` | -- |
| `gen_unload_region` | Remove all entities belonging to a region from the scene | `region_id` | -- |
| `gen_persist_blockout` | Save BlockoutSpec to layout/blockout.md and layout/blockout.ron | -- | -- |
| `gen_write_behaviors` | Write a behavior library .md + .ron file pair | `name` | `behaviors` |
| `gen_write_audio` | Write an audio spec .md + .ron file pair | `name` | `ambience`, `emitters` |
| `gen_check_drift` | Compare .md, .ron, and live scene for inconsistencies | -- | `domain`, `detail_level` |
| `gen_sync` | Reconcile drift between .md, .ron, and live scene | `domain`, `source` | `preview`, `resolve_conflicts` |

### Gen: Multimodal Input (AI3)

| Tool | Description | Required Params | Optional Params |
|------|-------------|-----------------|-----------------|
| `gen_image_to_layout` | Analyze reference image and generate matching blockout layout | `image` | `prompt`, `scale`, `style` |
| `gen_match_style` | Adjust scene materials and lighting to match a reference image style | `image` | `scope`, `intensity`, `entities` |
| `gen_reference_board` | Manage reference images (mood board) for the generation session | `action` | `image`, `label`, `weight`, `ref_id` |
| `gen_panorama_to_world` | Generate explorable 3D world from a 360-degree panorama image | `image` | `prompt`, `generate_beyond` |

### Audio models (installed only)

Served by `localgpt world mcp` and `localgpt audio mcp`, in a `localgpt` built with the audio models (the one inside `LocalGPT.app`, or `cargo install localgpt --features audio`), each only once its model is installed (`localgpt audio install <id>` or the desktop app's Audio button). They run on this machine's CPU, offline. A relative `file` is from the world's folder.

| Tool | Model (id) | Description | Required Params | Optional Params |
|------|------------|-------------|-----------------|-----------------|
| `audio_stems` | Spleeter 4stems (`stems`) | Split a song into drums, bass, vocals and other WAVs, which sum back to the song, plus each stem's loudness per second (exactly a soundtrack's `stems` curves) | `file` | `out_dir` (default `stems/<name>/` in `assets/`) |
| `audio_notes` | basic-pitch (`notes`) | The notes played: pitch, name, start, end, velocity. Best on one instrument; on a band mix, run it on a stem | `file` | `start`, `end`, `onset_threshold`, `frame_threshold`, `min_note_ms`, `max_notes` |
| `audio_tags` | CED-tiny (`tags`) | What a sound or recording contains, from AudioSet's 527 labels, overall and per 10 s | `file` | `top`, `segments` |
| `audio_match` | CLAP (`match`) | Score a recording against descriptions in plain English; relative among the descriptions given | `file`, `descriptions` | -- |

## Authentication & Security

- **Local-only.** LocalGPT runs no language model, calls no generation service and holds no key. The only connections are the ones a person starts: `--world <URL>` fetches a world, `--host --relay`/`--join` reach a session's relay or host, and installing an audio model downloads its pinned files once.
- **No authentication for stdio MCP.** The MCP server inherits the user's OS-level permissions. The HTTP transport binds to localhost.
- **Scene tools only.** The MCP server exposes Gen's tools and nothing that reads or writes files outside the world, runs a shell or reaches the web: the agent provides those itself, under its own permissions. The audio tools read the recording they are given and write only what they make (stems), by default into the world's `assets/`.
- **A live world's API is local.** `localgpt-gen --live` and the desktop app serve a package's ops API on localhost, with a token in the folder's `.live/endpoint.json`.

## Capabilities

```json
{
  "tools": {}
}
```

The server advertises the `tools` capability. Resources and prompts are not currently exposed.

## Related Files

- `CLAUDE.md` -- Build commands, architecture, feature flags, key patterns
- `docs/gen/gen-audio.md` -- Audio system architecture and usage
- `website/content/docs/gen/mcp-server.md` -- The MCP server, the relay and the HTTP transport
- `docs/README.md` -- The small set of current internal references and active designs
- `docs/rfcs/authoring/all-rust.md` -- The native desktop architecture and its remaining work
