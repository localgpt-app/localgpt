---
title: "Gen Tools Reference"
---

# Gen Tools Reference

Gen serves 88 tools over [MCP](/docs/gen/mcp-server), the same set over stdio, the HTTP transport and the relay; none calls a model or a service. The core scene tools are below, organized by category; characters, interactions, terrain, UI, physics, the [WorldGen pipeline](/docs/gen/worldgen), multi-file worlds and image input are catalogued in the repository's [AGENTS.md](https://github.com/localgpt-app/localgpt/blob/main/AGENTS.md).

## Scene Query

| Tool | Description |
|------|-------------|
| `gen_scene_info` | Get complete scene hierarchy |
| `gen_screenshot` | Capture viewport screenshot |
| `gen_entity_info` | Get detailed info about a named entity |

## Entity Creation

| Tool | Description |
|------|-------------|
| `gen_spawn_primitive` | Spawn a parametric shape: cuboid, sphere, cylinder, cone, capsule, torus, plane, pyramid, tetrahedron, icosahedron or wedge |
| `gen_spawn_batch` | Spawn multiple primitives in one call; all or nothing |
| `gen_spawn_mesh` | Spawn custom mesh geometry from raw vertex data, stored as a mesh file |
| `gen_load_gltf` | Load entities from a glTF/GLB file |

## Entity Modification

| Tool | Description |
|------|-------------|
| `gen_modify_entity` | Modify entity transform, material, or visibility (on a mesh file's entity, a colour recolours its nodes and other material fields write a new file) |
| `gen_modify_batch` | Modify multiple entities in one call; all or nothing, but for a new mesh file that cannot be written, which fails its item alone |
| `gen_delete_entity` | Remove an entity and its children |
| `gen_delete_batch` | Delete multiple entities in one call; all or nothing |

Batch tools check every item before applying any: one missing entity or
duplicate name rejects the whole batch. `gen_scene_info` reports the scene
`revision`, a counter that only goes up and advances on every edit, undo,
redo, load and clear. Pass it as `expected_revision` to a batch tool and the
batch is refused if the scene changed after you read it.

Both edit tools take `parent`: a name to move the entity under, or null to
make it a root. With a new parent, `position`, `rotation_degrees` and `scale`
given in the same edit are relative to the new parent; what the edit leaves
out keeps its place in the world. An entity cannot go under itself or one of
its own descendants: the edit is refused, naming both. A parent nothing is
named is refused too, naming it; in either case nothing of the edit applies.

`gen_spawn_primitive`, `gen_spawn_mesh` and `gen_spawn_batch` refuse a
`parent` that does not exist in the same way, and spawn nothing.

## Reusable Creations

| Tool | Description |
|------|-------------|
| `gen_define_creation` | Turn entities (and their children) into a reusable creation; the originals become its first instance |
| `gen_spawn_instance` | Place a copy of a creation, optionally changing single parts |

An instance's parts are named `<instance>/<part>` and can be modified like
any entity. Saving stores the creation once and, per instance, only what
differs from it. See [World Skills](/docs/gen/world-skills#reusable-creations).

## Camera & Environment

| Tool | Description |
|------|-------------|
| `gen_set_camera` | Position and orient the camera |
| `gen_set_light` | Configure scene lighting |
| `gen_set_environment` | Set background color and ambient light |

## Export

| Tool | Description |
|------|-------------|
| `gen_export_screenshot` | Export high-res image to file |
| `gen_export_gltf` | Export scene as glTF/GLB file |
| `gen_export_world` | Export world with localized mesh assets for portability |
| `gen_export_html` | Export world as self-contained HTML with Three.js (includes procedural audio via Web Audio API) |

## Behaviors

Data-driven animations that stack on entities — no scripting required. See [Behaviors](/docs/gen/behaviors) for details.

| Tool | Description |
|------|-------------|
| `gen_add_behavior` | Add a behavior (orbit, spin, bob, look_at, pulse, swing, path_follow, bounce); spin, pulse and swing take a pivot and a phase |
| `gen_remove_behavior` | Remove a behavior from an entity |
| `gen_list_behaviors` | List all behaviors on an entity |
| `gen_pause_behaviors` | Pause or resume all behaviors globally |

## Audio

Procedural environmental audio with spatial emitters. See [Audio](/docs/gen/audio) for details.

| Tool | Description |
|------|-------------|
| `gen_set_ambience` | Set ambient soundscape (wind, rain, forest, ocean, cave, stream) |
| `gen_audio_emitter` | Attach a sound emitter to an entity |
| `gen_modify_audio` | Modify an existing audio emitter |
| `gen_audio_info` | Get audio system status |

## World Skills

Save and load complete worlds as reusable skills. See [World Skills](/docs/gen/world-skills) for details.

| Tool | Description |
|------|-------------|
| `gen_save_world` | Save scene, behaviors, and audio to a skill directory |
| `gen_load_world` | Load a saved world (clears existing scene by default) |
| `gen_clear_scene` | Clear all entities, behaviors, and audio |

## Undo/Redo

| Tool | Description |
|------|-------------|
| `gen_undo` | Undo the last scene edit (spawn, delete, or modify) |
| `gen_redo` | Redo a previously undone edit |
| `gen_undo_info` | Show undo stack status and available operations |
