---
title: "World Skills"
---

# World Skills

Save and load complete worlds as reusable skills. Worlds are stored as skill directories containing all scene data in a single RON manifest.

## World Format

A saved world consists of:

```
~/.local/share/localgpt/gen-workspace/skills/my-world/
├── SKILL.md          # What the world is, for the agent that loads it
├── world.ron         # WorldManifest (entities, materials, behaviors, audio, tours, camera, avatar)
├── history.jsonl     # Undo/redo edit history
└── assets/
    └── meshes/       # Copied mesh assets referenced by world.ron
        ├── tree.glb
        └── rock.glb
```

### world.ron

The `world.ron` file is a RON (Rusty Object Notation) manifest containing everything about the world inline — entities with parametric shapes, PBR materials, behaviors, audio, environment, camera, avatar, and tours. This format preserves full parametric shape data (unlike glTF exports which bake geometry).

Example structure (simplified):

```ron
(
    version: 3,
    meta: ( name: "forest-clearing", description: Some("A peaceful clearing") ),
    environment: Some((
        background_color: Some((0.53, 0.81, 0.92, 1.0)),
        ambient_intensity: Some(0.3),
    )),
    camera: Some(( position: (0.0, 5.0, 10.0), look_at: (0.0, 0.0, 0.0), fov_degrees: 45.0 )),
    avatar: Some((
        spawn_position: (0.0, 1.8, 5.0),
        spawn_look_at: (0.0, 0.0, 0.0),
        pov: first_person,
        movement_speed: 5.0,
        height: 1.8,
    )),
    tours: [
        (
            name: "overview",
            description: Some("A quick tour of the main areas"),
            speed: 3.0,
            mode: fly,
            waypoints: [
                ( position: (0.0, 3.0, 10.0), look_at: (0.0, 0.0, 0.0), description: Some("Welcome"), pause_duration: 3.0 ),
                ( position: (10.0, 2.0, 0.0), look_at: (0.0, 1.0, 0.0), description: Some("Main structure"), pause_duration: 5.0 ),
            ],
        ),
    ],
    entities: [
        (
            id: (1), name: ("ground"),
            shape: Some(Plane( x: 50.0, z: 50.0 )),
            material: Some(( color: (0.2, 0.5, 0.1, 1.0), roughness: 0.9 )),
        ),
    ],
)
```

Numbers follow the conventions stated at the top of the format's JSON Schema
(`crates/world-types/world.schema.json`): positions in world units with Y up,
rotations as XYZ Euler degrees, colours as RGBA in `0..=1` (sRGB-encoded,
except `emissive`, which is linear), directional light in lux, point and spot
lights in lumens.

### Reusable creations

A creation with `parts` is defined once and placed many times. Each part is
an entity in the creation's own coordinates; an entity with `instance_of`
places a copy, and its `overrides` change single parts of that copy only:

```ron
creations: [
    (
        id: (1), name: "tree", semantic_category: Some(vegetation),
        parts: [
            ( id: (1), name: ("trunk"), shape: Some(Cylinder( radius: 0.2, height: 2.0 )) ),
            ( id: (2), name: ("crown"), parent: Some((1)),
              transform: ( position: (0.0, 1.6, 0.0) ),
              shape: Some(Sphere( radius: 1.0 )) ),
        ],
    ),
],
entities: [
    ( id: (10), name: ("oak_1"), transform: ( position: (-3.0, 0.0, 0.0) ),
      instance_of: Some(( creation: (1) )) ),
    ( id: (11), name: ("oak_2"), transform: ( position: (3.0, 0.0, 0.0) ),
      instance_of: Some(( creation: (1), overrides: [
          ( part: ("crown"), patch: ( material: Some(Some(( color: (0.8, 0.3, 0.1, 1.0) ))) ) ),
      ] )) ),
],
```

On load, every instance expands into its parts, named `<instance>/<part>`
(`oak_2/crown`), which you can modify like any entity. Saving writes the
instance back with only what differs from the definition. Make creations with
`gen_define_creation` and place them with `gen_spawn_instance`.

### Triggers

`triggers` on an entity pair an event with an action on that entity. The
events are `start`, `click`, `proximity`, `area_enter`, `area_exit`,
`collision` and `timer`. The actions are `show_text`, `show`, `hide`,
`toggle`, `remove`, `animate`, `teleport` (moves the visitor) and `host`.
Every renderer runs the same core: Gen through `localgpt-world-bevy`'s trigger
runtime, localgpt.world through the web viewer. `host` actions are the ones
only an app understands; Gen runs `add_score`, `play_sound` and `set_state`,
and other renderers skip them.

An area is a volume in the entity's own frame, so it moves, turns and scales
with the entity, and it doesn't depend on what the entity looks like:

```ron
triggers: [
    (
        on: ( event: "area_enter", volume: Some(( shape: "box", half_extents: (1.5, 1.5, 1.5) )) ),
        action: ( action: "show_text", text: "Through the gate.", seconds: 4.0 ),
    ),
],
```

Without a `volume`, the area is the box of the entity's parametric shape, or a
sphere of radius 3 when it has none. Triggers added with `gen_add_trigger` are
saved with the world.

### Imported meshes

A `mesh_asset` can carry the file's `sha256`, which Gen fills in on save and
checks on load (a mismatch logs a warning), and `node_overrides` that hide or
recolour named nodes inside the glTF for this entity only.

## Saving Worlds

```json
gen_save_world({
  "name": "forest-clearing",
  "description": "A peaceful forest clearing with stream and campfire"
})
```

This saves the current scene to `~/.local/share/localgpt/gen-workspace/skills/forest-clearing/`.

A world saves what the format can say: an entity's transform, parametric
shape, material, mesh asset, behaviors, triggers and audio. An entity drawn by
something else is saved without the parts that draw it, and the answer warns
about each such entity, naming it and what it will load without:

- anything drawn by a mesh that is neither a parametric shape nor a mesh asset:
  a teleporter's portal (and its teleport);
- a sign's text, a force field and a gravity zone.

A raw mesh (`gen_spawn_mesh`), terrain that is not flat, a path, a foliage
patch and the blockout tools' terrain that is not flat, paths and populated
trees are written when placed as mesh files, binary glTF named by the SHA-256
of their bytes, kept in the workspace's `cache/assets/` until a save copies
them into the world's `assets/` (every file the world or its undo history
names, under the same name); each entity names its file as its mesh asset, so
undo, redo and a save keep what it draws. A foliage patch is one file whose
instances are its nodes, and the trees a region is populated with share one
file. A terrain's resolution is 1 to 512 cells per side (at most 513
vertices). A file in the store that nothing has used for 30 days (placed,
loaded or saved into a world) is removed when Gen starts, never while it runs
and never from a world's `assets/`: save a world to keep its files.

An undo or a redo brings a terrain, a path and a foliage patch back with what
their placing tool made beside the mesh, kept in memory beside the undo
history and not saved: the terrain's parameters, so `gen_query_terrain_height`
answers from that terrain, terrain followers (NPCs, and primitives placed with
`gen_spawn_primitive` or `gen_spawn_batch`, which follow the height of the
scene's only terrain) stand on it, and its collider is built from them, so it
is solid without waiting for its file to load; a path's `Path` marker with its
width and a patch's `Foliage` marker with its kind, which the save reads. A
loaded world does not get these: its terrain, paths and foliage patches draw
from their files, but the saved record holds none of the placing tool's
settings, so the height query and terrain followers do not see a loaded
terrain at all; one placed after the load is seen. A loaded terrain still
collides through what it draws: its mesh file once that loads, or a flat one's
plane, whose box collider for now covers only the middle half of each side.

Water, flat terrain and the blockout's region volumes and hero slots are the
format's own shapes (a plane, a box), so they are saved whole; water's waves
are two `bob` behaviors on its plane. Water, a flat terrain or a blockout box
with a side over 400 m is wider than the format lets a shape be, and is a mesh
file instead, which the placing tool's answer names.

A node of a glTF scene that is saved by its source comes back with the scene
and is not warned about, unless a material edit of the scene wrote it a new
file: that file is named by its digest, as the files Gen generates are, and
the save takes it for one of those and warns about the nodes, though they come
back with it. What the save leaves out altogether is warned about too, as not
in the saved world: a glTF loaded with `gen_load_gltf`, the player and a spawn
point.

An NPC is saved as its body, a capsule in its colour, with an `ext-npc` block
on the entity: the format's extension for non-player characters
([spec/extensions/npc.md](https://github.com/openworldformat/openworldformat/blob/rust-v0.6.1/spec/extensions/npc.md)).
The block holds its walk (`idle` with the radius it turns to the player
within; `patrol` with its points, speed, a one-second `wait` and `mode`
`loop`; `wander` with its centre, radius, speed, a `wait` of 2 to 5 seconds
and a `seed`), that it follows the ground 0.9 m above it, and its dialogue:
the start node, the trigger (`click` with `max_distance`, or `proximity` with
`radius`) and every node with its choices. Loading the world makes it the same
NPC again, with its nameplate, and a world without the block loads as before.
A block Gen cannot read in part loads as the page says: a walk it cannot read
stands still, a dialogue it cannot read is left out, and what Gen does not run
(a patrol's `phase`, a dialogue's `prompt`, a key the page does not name) is
saved back as it was loaded. Two things the save does not keep, and says so:
an NPC's `dialogue_id`, which the format has no field for, and an orbit, path
follow or bounce on an NPC that patrols or wanders, which the extension does
not allow beside a walk.

Gen plays a loaded walk its own way, not as the page computes it. A patrol
starts from where the NPC stands, loops, and waits one second at each point:
Gen does not play a loaded `mode`, `wait` or `phase`, and a patrol or wander
whose speed is 0 or less stands where it is (the page runs a negative patrol
speed backwards). A wander picks random stops within its radius, not the
page's seeded round, so an app that plays `ext-npc` as the page says walks the
same character elsewhere; a wander whose radius is 0 or less stands. A walk
whose points, centre, speed or radius are too large for the numbers Gen keeps
(beyond about 3.4 × 10³⁸) is read as one it cannot read, and the NPC stands.
Changing a loaded NPC's walk in Gen, by moving it for instance, rewrites those
fields from what Gen runs: `mode` `loop`, `wait` 1 for a patrol, and the
entity's id as a wander's `seed`.

## Loading Worlds

```json
gen_load_world({
  "path": "forest-clearing"
})
```

By default, loading a world clears the existing scene first. To preserve existing entities:

```json
gen_load_world({
  "path": "forest-clearing",
  "clear": false
})
```

You can also load by full path:

```json
gen_load_world({
  "path": "/path/to/world-skill-directory"
})
```

## Clearing Scenes

To clear all entities, behaviors, and audio without loading a new world:

```json
gen_clear_scene({
  "keep_camera": true,
  "keep_lights": true
})
```

## HTML Export

Export a world as a self-contained HTML file with Three.js rendering:

```json
gen_export_html()
```

The exported HTML includes:
- Full 3D scene with PBR materials and lighting
- WASD keyboard navigation and orbit controls
- Procedural audio synthesis (Web Audio API)
- Guided tour playback
- Embeddable via `<iframe>` with postMessage API for parent-frame control
- SEO metadata (Open Graph, JSON-LD structured data)

## Showcase

- **[localgpt.world](https://localgpt.world/)** — worlds from every LocalGPT app, playable in the browser; `localgpt-gen --world <url>` opens any of them to keep building
- **[Explorable World as Agent Skill](https://localgpt.rs/world-as-skill/)** — the devlog post on saving a whole world as a skill
