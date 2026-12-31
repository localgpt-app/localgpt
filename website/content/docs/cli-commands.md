---
title: "CLI Commands"
---

# CLI Commands

Two binaries have a command line: `localgpt`, a `.world` package's, and `localgpt-gen`, the world builder's. Neither takes a model, a key or an agent's settings. The `.world` package is the [Open World Format](https://openworldformat.org)'s: the folder's layout, the log and the fold that `verify` checks are the format's rules, so a package made here opens in any viewer of the format.

## `localgpt`

```bash
localgpt <COMMAND>

Commands:
  world       Work on a .world package: commit batches, read the log, verify, serve its tools over MCP
  gen         Drive Gen's 3D world builder (`localgpt-app gen` / `localgpt-gen`): MCP server, live canvas, sessions
  previs      Stage a screenplay (.fountain, .fdx, .pdf, or .md) as per-scene .world packages, shotlist.csv, and board.html
  audio       The optional audio models: list, install and remove them, run them, serve them to an agent
  completion  Generate shell completion scripts
  help        Print help information

Options:
  -v, --verbose   Enable verbose logging (to stderr; stdout is the transport while `world mcp` serves)
```

## `localgpt world` {#world}

A `.world` package is a folder — `manifest.json` (the world now), `ops.jsonl` (every change), `assets/` — and `localgpt world` is its command line, whoever holds it. While an app has the world open, every command is a call to that app's localhost API: the app commits, and what only a window knows — what's on screen, the selection, a screenshot, a batch waiting for review — comes from it. With nothing open, the commands are the authority themselves, the same one the [live canvas](/docs/gen/live-canvas/) uses, for scripts and CI. One authority at a time, either way, and a commit prints the same receipt whichever made it.

This is how an agent in a terminal changes a world: no token or JSON quoting on its command line, short lines unless `--json`, and one command prefix to allow.

```bash
localgpt world init <dir> [--git]             # open a folder as a package, creating one if needed; --git: every batch a commit
localgpt world submit [<dir>] [<batch> | -]   # commit a batch of edit ops — whole, or not at all; stdin by default
    --author <name> --message <why>           #   attribution ($LOCALGPT_WORLD_AUTHOR; "cli" by default) and the commit message
    --at <entry-id>                           #   build on an earlier entry: a branch; the head stays where it is
    --expected-revision <n>                   #   refused if the world moved since you read it
localgpt world undo [<dir>] [--own] [--at <id>]   # take back the newest edit by appending its inverse
localgpt world redo [<dir>] [--own] [--at <id>]   # take the newest undo back
localgpt world log [<dir>] [--last <n>]       # every committed batch with ids, the head marked
                                              #   and how many entities the world holds at each: what show --at <id> counts
localgpt world tips [<dir>]                   # every branch end, the head marked
localgpt world show [<dir>] [--at <entry> | --bookmark <name>] [--grouped]   # the world in a line per entity; --at current, <id> or base
                                              #   --grouped: a line a group with its count and size, its members beneath
localgpt world get [<dir>] <entity>…          # entities by name or id, as JSON: what a patch changes
localgpt world verify [<dir>]                 # the fold of the log still equals the head; placed entities' meshes and textures match their hashes
localgpt world lint [<dir>] [--at <entry>] [--time-s <seconds>] [--strict]   # what each camera sees, in numbers, and what is probably a mistake
localgpt world find [<dir>] <phrase…> [--camera <entity>]   # which entities "the red chair on the left" means
localgpt world shots coverage [<dir>] <a> <b> --scene <s> --in <s> --out <s>   # five dialogue shots of two people, as a batch
    [--side <camera>] [--time-s <seconds>] [--at <entry>] [--submit] [--json]
localgpt world shots reverse [<dir>] <camera> [--partner <entity>] [--at <entry>] [--submit] [--json]   # a shot mirrored across the line
localgpt world seed <guide|check|make|number|set|code|file|list>   # a whole place from a seed file, a share code or a number, as one change
localgpt world link [<dir>] [--at <entry>]    # the world as a link that opens in a browser, nothing uploaded
localgpt world screenshot [<dir>] [--time-s <seconds>] [--camera <entity>]   # a PNG of the open app's view, or of a moment through a camera
localgpt world selection [<dir>]              # what the person has selected in the open app
localgpt world goto [<dir>] <entry>           # show an entry in the open app's window; nothing is written
localgpt world goto [<dir>] --bookmark <name> #   or the entry a bookmark names
localgpt world bookmark [<dir>] <name> [--at <entry>]   # name a version (the head by default): it stays there while the head moves
    --rename <old> <new> | --remove <name>    #   written to package.json alone, never the log; "main" is the head's and refused
localgpt world proposals [<dir>]              # with review on, the batches waiting for the person
localgpt world history [<dir>] [<rev>]        # the git history, when the world is in git
localgpt world mcp [<dir>]                    # serve the open canvas's tools over stdio (submit, undo, log, tips, show, goto, bookmark, verify, lint, find, shots, seed, link, screenshot, selection)
```

`localgpt world seed` makes a [seed world](/docs/gen/seed-worlds/): land, buildings, plants, light and sound from a page of settings, a small program and a number, the same every time. `make`, `number` and `set` take `-m`, `--author`, `--at` and `--json` as `submit` does.

The folder is the first argument when it's given; else `$LOCALGPT_WORLD_DIR`, which the desktop app sets in its terminals; else the folder you're in, or the nearest one above it that is a world. A bookmark's name that is also a world folder needs the world's folder before it: `localgpt world bookmark <dir> <name>`, with `.` as `<dir>` when you are in the world's own folder. A batch is JSON: `[op, …]` or `{"ops": [op, …]}`, inline, a file, or stdin, with the op kinds `SpawnEntity`, `ModifyEntity`, `DeleteEntity`, `SetEnvironment`, `SetCamera`, `ModifyWorld` (the world's scene-wide fields: its song, tours, environment) and `Batch`. Names bind wherever the format marks a reference and commit as ids; a refusal names the op and the reason, on stderr with exit status 1. The folder's `AGENTS.md` describes the same rules for an agent.

```bash
localgpt world submit -m "a lamp by the crate" <<'EOF'
[{"SpawnEntity": {"entity": {"name": "lamp", "transform": {"position": [2, 0.5, 1]}}}}]
EOF
claude mcp add world -- localgpt world mcp          # or: Claude Code edits the open world over MCP
```

A refusal says where: `op 0: /ModifyEntity/patch/material/color: invalid type: string "#ff0000", expected an array of length 4`, or `… /patch/materail is not a field of the format`. Every refused batch is also kept as it was sent, with its reasons, in the folder's `.live/rejected.jsonl`. A receipt's warnings are what did not stop the batch and is worth knowing; one that ends `(carried-not-run)` says the world kept something this app will not run — a trigger's host action it does not have, an extension nothing here reads, a misspelt `ext-…` key among them.

A result with a call worth making next says so: in text its last lines, one a step, each starting `Next: `; in JSON the key `next_steps`, a list (an MCP tool's result too, where the step names the tool: `world_lint` for `localgpt world lint`). A commit's receipt always names the lint, at the new tip when the commit made a branch, and then a screenshot when it has no warnings and the open app's window shows the commit:

```
$ localgpt world submit -m "a lamp by the crate" batch.json
committed revision 7: spawn #12 lamp
Next: localgpt world lint checks what you built and names each problem
Next: localgpt world screenshot shows it as the person sees it
```

### `world lint`: what the cameras see {#lint}

`verify` asks whether a package agrees with itself. `lint` asks whether the world is the one its author meant. It is arithmetic over the document — the shapes' boxes, the transforms, the cinematography extension's own projection — so it needs no window, no renderer and no app, and it is quick enough to run after every batch:

```bash
$ localgpt world lint scene-1.world
1A    WS      24 mm  sees KAI 5% · MAYA 5% · floor 24% · wall-left 6% (left) · +2 more
1B    MCU     50 mm  on MAYA.head 14% (centre) · KAI 22% (right) · MAYA 30% · wall-left 100% (centre)
1C    MCU     50 mm  on KAI.head 14% (centre) · MAYA 22% (left) · KAI 30% · wall-right 100% (centre)
ok: nothing to flag in 14 entities
```

That is a drafted scene. Put 1B straight behind KAI and MAYA at the height of her feet, and it says so:

```
1B    MCU     50 mm  on MAYA.head 13% (centre) · KAI 100% (centre) · MAYA 13% (centre) · wall-left 100% (centre)
warning[subject-hidden]: KAI is between 1B and MAYA.head, 0.64 m from the lens
    move 1B or KAI until the line from the lens to MAYA.head is clear
note[sunk]: MAYA is 0.85 m into floor
    a position is the shape's centre: y 0.85 stands it on floor
1 warning, 1 note in 14 entities
```

A line per camera says what the camera is on, when it aims at an entity, then what is in its frame from the nearest back, with the share of the frame each covers — an entity and its parts (`MAYA`, `MAYA.head`, `MAYA.face`) as one figure. `--json` has every entity with its share, its height in the frame, its rectangle and its distance. Then a line per finding, with what would change it under it. A share is the projected box's, not a silhouette's, and nothing is hidden behind anything: it is what stands in the frame's pyramid, which is why a wall behind everything reads 100%. A mesh asset, whose size the document does not state, is counted and not measured. `--strict` exits 1 when anything is a warning; notes never fail.

| Code | | What it means |
|---|---|---|
| `camera-inside` | warning | a camera, or the view a visitor opens on, stands inside a solid shape |
| `empty-frame` | warning | a camera, or the opening view, has no shape in its frame |
| `subject-hidden` | warning | something solid stands between a camera and the entity it aims at or focuses on |
| `focus-out-of-frame` | warning | a camera focuses on an entity that is outside its frame |
| `dangling-target` | warning | a camera's `aim_entity` or `focus_entity` is not in the world, so the fallback applies |
| `line-crossed` | warning | a shot and its reverse are on opposite sides of the line between their subjects |
| `shot-timing` | warning | a shot ends at or before the second it starts |
| `duplicate` | warning | two entities are the same shape in the same place |
| `tiny-world` | warning | the whole world is smaller than 5 cm: probably not authored in metres |
| `off-its-cell` | warning | an entity's `ext-h3` map cell placement does not read, or is not where its transform draws it, and the placement is what counts |
| `sunk` | note | a shape's centre is at the top of the ground under it, so half of it is below: a position is a shape's centre |
| `overlap` | note | two things that each rest on something share space: one was put into the other |
| `carried-not-run` | note | content the format carries and this app does not run: it is kept, and nothing happens |
| `nothing-to-draw` | note | no entity has a shape or a mesh |

`overlap` compares two things that each rest on something, a ground or another solid's top face, so it says nothing of a thing that floats, one sunk into what holds it, one wholly inside another, or a mesh; it compares cuboids, spheres, cylinders, capsules and cones only. Two unrotated cuboids say how deep (`chair is 0.25 m into table`); any other pair is decided on a fixed grid that reports only what it proves, so it is silent near its thresholds and says `partly inside`. The hint is what would clear it (`z 0.7 clears table: 0.25 m along +z`), since a joint can be meant.

A code is never renamed. The cinematography rules read the same fields the [previs](/docs/gen/previs/) draft writes, and a draft passes them.

With `--time-s 2`, lint reads the world as it stands two seconds in: each entity's track, then its behaviors in array order, on that one clock. An orbit's `center` or a look-at's `target` is that entity where it stands at the same second, its own track and behaviors run first, so a moon follows a planet that orbits, by the rule the [live canvas](/docs/gen/live-canvas/#tracks) draws with. The text opens with the second (`at 2 s`); JSON adds `time_s`; `poses`, sorted by numeric entity id, with each entity's unrounded local position, rotation and scale plus its origin through its parents; and every shot's resolved `position`, `forward`, `up` and nullable `focus_distance_m`. This works on a closed package too: it is still arithmetic, with no app or renderer. The time must be finite and nonnegative, and a track that does not read is an error naming the entity and the field, never a quiet base pose. Over MCP, `world_lint` takes the same optional `time_s` beside `at`.

### `world find`: which one {#find}

A person looking at a world says "the actor on the left"; `find` resolves the phrase to entities by rule: a whole name or a word of one (singular or plural), shape and colour words (a stand-in capsule is an actor), left, right, front and back as a view has them, height and size, a count, an ordinal, lists and "except".

```bash
$ localgpt world find the actor on the left --camera 1A
#6 MAYA
sides and distance as seen from shot 1A (#9)
$ localgpt world find the wall
Which one: wall-back, wall-left or wall-right?
$ localgpt world find the thing behind KAI
not understood: behind — settle it yourself
Next: localgpt world show lists every entity and its place, to settle the words not understood
```

Left and right are the person's while the app has the world open; with it closed, the world's opening view; `--camera 1A` reads them through a shot instead, named as for [`screenshot`](#screenshot), and the last line says which shot it was and its id. When a phrase could mean several it asks which, and a phrase it only half understands — a relation like "behind", a pointer like "this", a word it has no rule for where the noun should be — picks nothing and says which word. Both exit 1: a guess would be an edit to the wrong thing. `selection` is what the person clicked; this is what they said.

### `world shots`: coverage and reverses {#shots}

Where two people talk, the cameras' places follow from where they stand: the line between them, which side of it the shots stay on, how far a lens has to be to frame them. `shots` does that arithmetic and prints the result as a proposed batch of ordinary `SpawnEntity` ops, ready for `localgpt world submit <dir> -`; `--submit` commits it through the same authority, the way `submit` does, and prints the receipt. There is no op of its own, and nothing is rendered.

```bash
$ localgpt world shots coverage scene.world MAYA KAI --scene 4 --in 0 --out 6
{"message":"coverage of scene 4, 4A to 4E: subjects MAYA.head (from MAYA), KAI.head (from KAI)","ops":[…]}
$ localgpt world shots reverse scene.world 4D
4E already stands there, aiming at KAI.head: it is 4D's reverse
```

- **Subjects.** Two, by name or `#id`, each an entity of the document (a placed copy's part is refused: name the copy). One with a child named `<name>.head` is aimed at by its head; the message says so, and the descriptions name the subjects as given. Two parts of one figure, or two people under 0.2 m apart on the ground, are refused. They are read where they stand at `--in` (or `--time-s`), their tracks and behaviors run.
- **Coverage** is five cameras, named with the five letters after the scene's highest in use (`4A`…`4E`) and ordered after its highest `order`: a 24 mm master (`WS`), far enough back that each subject is half-way from the frame's centre to its edge, at their mean height, aimed at the middle and focused there; an over-the-shoulder on each (`OTS`, 50 mm), 0.8 m behind the partner and 0.6 m to the side; a single on each (`MCU`, 50 mm), the frame 0.6 m tall at the subject, 30° off the eyeline. The four aim and focus on their subject by entity. All five share `--in` and `--out`.
- **The side.** Every camera stands on one side of the line between the two: `--side <camera>`'s, else the scene's first shot on either figure's, else the right of A looking at B (the world is +Y up and right-handed: with B along +X from A, the cameras stand toward +Z). A deciding camera on the line is refused, asking for `--side`.
- **The reverse** mirrors a shot's camera across the line onto the partner, as high above the partner as it stood above its subject (and its aim point likewise): `--partner`, else the one other figure the scene's other shots aim at (a root and its head are one), by its head when it has one. It takes the scene's next letter and order, and its description is `Reverse of <shot>`. A camera that is not a shot, aims at no entity, or has a parent or a track is refused, and so is one whose reverse already stands there (the refusal names it).
- **Numbers.** Positions, aim points and the master's focus are rounded once, to 1 mm, so a reverse lands within 1 mm on each axis of the shot a coverage would have made for the partner, whatever the subjects' heights; a camera that near it, on the partner, is the duplicate it refuses. The scene is letters and digits; a name already used by any entity is refused, never skipped.

The document is the open app's when one holds the world (the head, or `--at`), else the package's. `--json` prints `{"batch", "subjects", "side", "line"}`; a refusal is one line on stderr with exit status 1. With `--submit` and `--at`, the batch is committed at that entry, as `submit --at` does. Over MCP the tool is `world_shots`.

### `world link`: a world in a link {#link}

```bash
$ localgpt world link scene-1.world
https://localgpt.world/world.html#world=z:1ZjvbuI4EMBfBfkziUggIfCt1zvtVXtdndSeTq…
```

The whole manifest rides in the link's fragment — compact JSON, raw DEFLATE, base64url — and a browser never sends a fragment to a server, so opening the link uploads nothing and stores nothing: the page reads the world out of its own address. A previs scene is about 1,600 characters. A world that needs files (meshes, textures, a recording) is refused, naming them: publish its package instead. `--viewer <url>` writes the link for another copy of the viewer page.

### `world screenshot`: a view without a view change {#screenshot}

With no arguments, `world screenshot` captures what the open app's window shows. `--time-s 2` takes the world as it stands two seconds in, from where the person stands; `--camera dolly` looks through a camera entity at the playhead's time; the two together take one moment through one camera, the same picture every time. A camera is named as `find --camera` names one: its name, or its id as `#5` (quote it in a shell: `'#5'`, since a shell reads a bare `#` as the start of a comment); a bare number that is no entity's name is read as an id. A name is matched exactly first, then in any case. The camera's parents, aim entity and focus entity are sampled at the same moment, so a dolly that follows an actor frames the actor where both are. The reply's JSON adds `time_s` and the camera's `{id, name}` (null from the person's view) beside the PNG's path and revision, and `--json` prints it as the app wrote it; MCP's `world_screenshot` takes the same `time_s` and `camera` and still supports `inline`.

The picture is drawn by an offscreen camera removed afterwards: nothing is committed, the history is not moved, and neither the playhead, the selected shot nor the person's camera changes, though for the few frames the picture takes the window shows the scene at the moment asked for; what a song's modulations drive stays at the playhead. A picture, plain or timed, shows the canvas as it is drawn, a proposal waiting for the person or a replay included, while `revision` and `tip` name the committed entry. An actor's behavior hidden on the timeline stays hidden in the picture, as on the canvas; the camera's own view, like the shot a person looks through, reads the document, and so does lint. A time that is not finite and nonnegative, or a blank camera, is refused (HTTP 400); an entity the world lacks or one with no camera (404); a track that does not read, naming the entity and the field (422) — each before anything is drawn. An app that does not take a time or a camera answers with the person's view now: the command then exits 1 and says the app took its own view (under `--json`, as `{"error": …}` on stdout). A screenshot needs the app open; lint at a time does not.

## `localgpt previs` {#previs}

Stages a screenplay — Fountain (`.fountain`), Final Draft (`.fdx`), PDF (`.pdf`), or Markdown script pages (`.md`) — deterministically, with no model and no network, using the same function [localgpt.md](https://localgpt.md) runs in the browser:

```bash
localgpt previs <script.fountain | script.fdx | script.pdf | pages.md> --out <dir>
# <dir>/scene-1.world/  <dir>/scene-2.world/  <dir>/shotlist.csv  <dir>/board.html
```

See [Previs](/docs/gen/previs/).

## `localgpt audio` {#audio}

The optional [audio models](/docs/audio-models/): nothing is installed until you install it, and an agent gets an installed model's tool in `localgpt world mcp`.

```bash
localgpt audio list                       # each model, its download and licence, installed or not
localgpt audio install <id>... | --all    # stems, notes, tags, match; each file checked against its pin
localgpt audio remove <id>...
localgpt audio mcp                        # the installed models' tools alone, over stdio

localgpt audio stems <file> [--out DIR]   # drums, bass, vocals and other WAVs
localgpt audio notes <file> [--json]      # the notes played (--start, --end, thresholds)
localgpt audio tags <file> [--json]       # AudioSet labels, overall and every 10 s
localgpt audio match <file> <description>...
```

These are in a `localgpt` built with its `audio` feature: the one inside `LocalGPT.app` on an Apple-silicon Mac, or `cargo install localgpt --features audio`. The one from npm and a plain `cargo install localgpt` leave the models and ONNX Runtime out, and `localgpt audio` there says [where a build with them is](/docs/audio-models/#platforms).

## `localgpt completion`

```bash
localgpt completion bash > /etc/bash_completion.d/localgpt
localgpt completion zsh > "${fpath[1]}/_localgpt"
localgpt completion fish > ~/.config/fish/completions/localgpt.fish
```

## `localgpt gen` / `localgpt-gen`

The world builder's window, driven from outside. `localgpt gen …` forwards to `localgpt-app gen …` when the desktop app is installed, or falls back to `localgpt-gen` (`localgpt-app mcp-server` also works directly). No prompt is typed into Gen itself.

Two of them need no window, and `localgpt` runs them itself, with nothing else installed: `mcp-server --connect`, which carries an MCP client's stdio to a window's relay — `localgpt gen --mcp-relay`, or **MCP** in the [desktop app's](/docs/app/#agents) bar — and `--export-session`. So `npx -y localgpt gen mcp-server --connect` is a whole MCP server entry for the window you are looking at.

```bash
localgpt gen                               # the window alone (nothing drives it: pass one of the flags below)
localgpt gen --mcp-relay                   # serve the MCP relay beside the window; an MCP client reaches it through `mcp-server --connect`
localgpt gen mcp-server                    # the window as an MCP client's own process, tools over stdio
localgpt gen mcp-server --mcp-http 8766    # and the streamable HTTP transport at http://127.0.0.1:8766/mcp
localgpt gen mcp-server --headless         # no window: CI and batch work over MCP
localgpt gen mcp-server --connect [PORT]   # the stdio end of a running window's relay (port auto-discovered); runs in localgpt
localgpt gen --live scene-1.world [--review]   # a .world package as a live canvas; --review holds each batch for Enter or Esc
localgpt gen --world <PATH|URL> | --scene <glb> # open a world, or a glTF scene, at start
localgpt gen --replay <session|dir|ops.jsonl|.world> [--replay-speed 4]   # a time-lapse of a history
localgpt gen --export-session <name|dir> [--out x.world]                  # zip a session package; runs in localgpt
localgpt gen --host [--session-name n] [--port 9879] [--open] [--web] [--web-edit] [--relay URL] [--resume x]
localgpt gen --join [host[:port]] [--pin PIN]   # join a session as a viewer; lines typed are chat
```

Invoking `localgpt-gen …` directly takes the exact same flags and subcommands. The desktop app does the session ones in its window too: **Share** hosts, joins, replays and exports, and `localgpt-app --join` and `--replay` open a guest's window and a replay ([The desktop app](/docs/app/#share)).

See [MCP Server](/docs/gen/mcp-server/), [MCP Relay](/docs/gen/cli-mode/), [Live canvas](/docs/gen/live-canvas/) and [Collaborative Sessions](/docs/gen/multiplayer/).

## Exit Codes

| Code | Meaning |
|------|---------|
| 0 | Success |
| 1 | An error, named on stderr |
