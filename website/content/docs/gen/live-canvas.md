---
title: "Live canvas"
description: "A .world package opened as a live canvas: agents change it from outside through a local API while you watch, people edit it with handles, and every change is one entry in a history that branches — undo per author, review, replay, git."
---

# Live canvas

A `.world` is a folder, and LocalGPT can be its canvas: the window shows the world and **no agent runs in it**. Agents work from their own terminal — Claude Code, Codex, `localgpt`, a script — and send batches of edit ops to a small HTTP API served on localhost. One authority in the window checks each batch and commits it whole, or refuses it with a reason per op, and the canvas applies what was committed. You edit the same world by hand in the same window, through the same authority. Every change, from anyone, is one attributed entry in the history.

The pattern comes from image editors whose projects are folders that agents edit while the canvas updates. A world adds what those lack: the history is a tree, and every entry is validated, attributed and undoable.

## What a live world is {#folder}

```text
scene-1.world/
├── manifest.json      # the world now — written only by the committer
├── ops.jsonl          # every committed batch, append-only; the log
├── package.json       # the head revision and the hash of manifest.json's bytes
├── snapshots/         # base.json, the oldest state the log folds over
├── assets/            # meshes, textures and the soundtrack, stored by SHA-256; an entity's own sound by the name it was given
├── AGENTS.md          # how to change this world, for any agent that reads it
└── .live/
    ├── endpoint.json  # the API's URL and token while the canvas is open
    └── refusals.jsonl # direct writes that were put back, and why
```

The format is the [Open World Format](https://openworldformat.org): the state at any revision is a pure fold of the log over the base, and `manifest.json` is that fold at the head. That one rule is why rendering, undo, branches, replay and `verify` are all reads over one history.

## Open one {#open}

```bash
localgpt-gen --live scene-1.world          # the Gen binary
localgpt-app --world scene-1.world         # the desktop app recognizes a package and opens it live
localgpt-gen --live scene-1.world --review # an agent's batch shows before it commits; you accept or reject
```

The window prints the API:

```text
[live] scene-1.world · revision 0 · API http://127.0.0.1:57822 (see scene-1.world/AGENTS.md)
```

Any folder with a `manifest.json` will do — a previs draft from [localgpt.md](https://localgpt.md), a world Gen saved, an example from the format's repository. A package drafted elsewhere gets its `AGENTS.md` and `assets/` when it opens. A world with a soundtrack performs it, as a loaded world does: the file in its `assets/` plays, and the curves drive the modulations. To start from nothing:

```bash
localgpt world init demo.world --git       # a new package; --git makes every batch a commit
localgpt-gen --live demo.world
```

## Change it from outside {#api}

`AGENTS.md` in the folder tells an agent everything below; point any agent at the folder and it can work. An agent with a shell uses [`localgpt world`](#headless), which finds the open app through the folder and sends each command to its API:

```bash
cd scene-1.world
localgpt world submit --author claude -m "a lantern by the door" <<'EOF'
[
  {"SpawnEntity": {"entity": {"name": "lantern",
    "transform": {"position": [2.0, 0.5, 1.0]},
    "shape": {"Cylinder": {"radius": 0.1, "height": 1.0}},
    "material": {"color": [0.2, 0.2, 0.2, 1.0], "emissive": [4.0, 2.8, 1.2, 1.0]}}}},
  {"ModifyEntity": {"id": "bench", "patch": {"transform": {"position": [0.0, 0.0, 3.0]}}}},
  {"DeleteEntity": {"id": "torus"}}
]
EOF
```

A program calls the [API](#routes) itself: its URL and bearer token are in `.live/endpoint.json`, and `POST /ops` takes the same batch, with `author`, `message`, `at` and `expected_revision` beside `ops`.

- **A batch applies whole or not at all.** If any op is wrong, nothing changes and the reply says which op and why (HTTP 422, `errors`, one per failing op; from `localgpt world`, a `rejected:` line each and exit status 1). A refusal is worded so the agent can correct the batch and resend.
- **Names bind.** Use an entity's name wherever an id goes — an op's `id`, `parent`, a behavior's `target`, a camera's `aim_entity` — and it commits as the id. A name nothing has refuses the batch, naming it.
- **The reply is a receipt:** `revision`, the entry's `id` and `parent`, `head`, `branch`, one line per op under `changes`, `spawned` names and ids, `stored` assets, `warnings` (a behavior left without its target, say) and `on_screen`.
- **`expected_revision`** (`--expected-revision`) pins a batch to the world the agent read; if anyone moved it since, the batch is refused naming both revisions — read again, then decide again.
- **A `patch` holds only what changes.** `transform`, `material` and `light` merge; `behaviors`, `shape`, `parent`, `audio`, `mesh_asset` and `ext-*` blocks are replaced whole; `null` removes a field.
- **Assets are files.** Write a `.glb`, `.png` or sound into `assets/` under any name and reference it by that path in an op; for an entity's mesh, its material's textures and the world's soundtrack, the authority stores an immutable copy named by its hash and points the world there. New bytes make a new version; the old one stays for the history that used it. An entity's own sound file (`audio.source`'s `File` `path`) is not copied or renamed: the world uses it by the path as written.
- **Op kinds:** `SpawnEntity`, `ModifyEntity`, `DeleteEntity` (takes children with it), `SetEnvironment`, `SetCamera`, `ModifyWorld`, `Batch`. `ModifyWorld` changes the world's scene-wide fields — its `soundtrack`, `tours`, `environment`, `camera`, `avatar` — and a field that is one value merges, so `{"ModifyWorld": {"patch": {"soundtrack": {"sections": [0, 0.3, 0.7]}}}}` cuts the song again and leaves the rest. A song's file is written into `assets/` and stored by its hash, like a mesh or texture; `AGENTS.md` in the folder says which numbers the timeline draws from.
- **Review.** With `--review` on, the reply is `proposed` (HTTP 202) and the batch waits on the canvas for the person to accept (Enter) or reject (Esc); `GET /proposals` (`localgpt world proposals`) reports its status.

An agent that speaks MCP but has no shell gets the same calls as tools from the shim, which reads `.live/endpoint.json` and serves the open canvas over stdio — submit, undo, log, tips, goto, verify, lint, find, link, screenshot, selection — with every refusal handed back verbatim:

```bash
localgpt world mcp scene-1.world
claude mcp add scene -- localgpt world mcp scene-1.world    # Claude Code, then ask
```

Or start the agent in the folder and tell it to read `AGENTS.md`; the guide and the endpoint are files it can read. In the [desktop app](/docs/app/#agents), a terminal starts there with the folder in `LOCALGPT_WORLD_DIR`, so `localgpt world` finds the world from wherever the agent goes; `--author` puts the agent's name on its batches.

### Things pinned to map cells {#cells}

A world that lives on a globe can pin each entity to a cell of the [H3](https://h3geo.org) grid, with the Open World Format's proposed `ext-h3` extension: a cell and an integer translation, rotation and scale in it, which say where the entity is, beside the `transform` that follows from them. Move, turn or scale such an entity as you would any other, by hand or with a `transform` patch in local metres: the authority rewrites the integers the edit reaches, moves the entity to the cell it now stands over when it leaves its own, and says so on the receipt. The transform comes back rounded to the cell's unit, about 6 mm in the smallest cells. Everything you did not name keeps its cell and its integers, and an undo gives the old ones back exactly.

Sending an `ext-h3` block sets the transform from it, and `"ext-h3": null` unpins the entity. A pinned entity can't hang under a parent that is moved, turned or scaled, and the environment's own `ext-h3`, the world's origin, can't change once something is pinned: both are refused with the reason. Saving a Gen scene with `gen_save_world`, and editing in a hosted session, do not rewrite placements; `localgpt world lint` warns (`off-its-cell`) of a transform its placement disagrees with.

### Actor and camera tracks {#tracks}

An entity's `ext-cinematography.track` keys its own local translation, rotation (XYZ Euler degrees) and scale at given seconds. Stage a parented actor with ordinary `SpawnEntity` ops, then key the actor's root and a camera with ordinary `ModifyEntity` ops: a track is a field of the entity, with no op kind of its own, and a keyed path is a track, not a `path_follow` behavior. In each channel the key times increase strictly. A key says how it reaches the next — `linear` or `step` interpolation, and `linear`, `ease_in`, `ease_out` or `ease_in_out` easing — and the track's `clip`, `pre` and `post` (`hold`, `base` or `loop`) say what it does outside its keys, as the Open World Format's cinematography extension defines them.

An entity's behaviors run after its track, in array order, so a bob or a spin rides the keyed pose. An orbit's `center` and a look-at's `target` read that entity where it stands at the same second, its own track and behaviors already run, so a moon follows a planet that is itself orbiting. Positions are found first: an orbit's `center` is read for a position, and so is the `target` of a look-at followed in its list by a spin, a swing or a pulse with a `pivot` (the list as written decides, never the second). Entities joined round a ring of such readings read each other where their tracks put them. Every other look-at only turns its entity, and is turned once every position is found: it faces where its target ends up, whatever ring the two are in, and one that looks at its own entity faces where its list ends up taking it. The order the entities come in never matters, and the canvas, the lint and a screenshot at a time all pose a world by this one rule.

A `center` or `target` is read in that entity's own parent's frame, and what the behavior writes is in its own entity's parent's frame, so a look-at or an orbit meets its target only when the two share a parent: a look-at at `actor.head` from an entity outside the actor reads the head's offset from the actor, not where the head is. A camera aims across parents with its `aim_entity`.

Tracks play on a live canvas, in `localgpt world lint --time-s` and in `localgpt world screenshot --time-s`. Gen with a world loaded from a folder, and the exported web viewer, show the authored transform and the behaviors, with no track; Gen there runs behaviors on its own clock and reads a `center` or `target` where that entity was drawn the frame before. A live canvas does not draw a placed copy's parts (it never has), so a track on a creation's part, or in a copy's override, shows in the lint alone.

A track patch replaces the whole `ext-cinematography` block, like any other extension patch: keep the camera's `camera` and `shot` fields when you add its track. A track that does not read — two keys at one time, a rotation written as a quaternion, an easing the format lacks — refuses the whole batch, naming the op and the field's pointer, wherever the track is: on a spawned entity, in a patch, in an op inside a `Batch`, on a creation's part or in a placed copy's override, also when the copy or the creation is written as an array, which the format reads too. A key the block does not have (`trak`) is kept and flagged: the receipt warns of it in an entity's own block, and lint notes it (`carried-not-run`), on a creation's part once a copy is placed. Tracks are in the manifest and the log, so a world closed, verified and reopened poses the same at every second, with nothing baked. A track that does not read in a world that already holds it (a package written by hand, or brought back by an undo) stops nothing else on the canvas: that entity is drawn from its authored transform and its behaviors and the log names it once, while the lint and a timed screenshot refuse to sample it.

`localgpt world lint demo.world --time-s 2 --json` reports every pose and each camera's view at that second without a renderer, with the app open or not. While the app has the world open, `localgpt world screenshot demo.world --time-s 2 --camera dolly --json` draws the same moment through a temporary offscreen camera, without moving the playhead, the shot on screen or the person's camera; the actors on screen stand at that moment for the few frames it takes, and what the song's modulations drive stays at the playhead. A camera is named by its name, or its id as `#5` (quote it in a shell: `'#5'`); a bare number that is no entity's name is read as an id. A screenshot, plain or timed, shows the canvas as it is drawn, a proposal waiting for the person or a replay included, while its `revision` and `tip` name the committed entry; the lint reads the committed entry alone. A plain screenshot, and the `.live/preview.png` the canvas keeps, are taken after the timed screenshots already asked for. Over MCP, `world_lint` takes `time_s`, and `world_screenshot` takes `time_s` and `camera`; the shim and screenshots need the open app, and lint from the command line does not. An app that does not take a time or a camera answers with the person's view now, and the command and the tool then fail and say so.

The canvas shows the world at one clock's second. In the [desktop app](/docs/app/#timeline), while the world has a running time — a song, a shot list, a tour or tracks — the timeline keeps that clock: play, pause and seek move it, and while paused the world holds still, behaviors too. With nothing to keep it — Gen on its own, or a world of behaviors alone — the clock runs by itself, so the world still moves. The shot a person looks through and the shots' thumbnails are taken from the same sample. Hiding a behavior's row on the timeline leaves its motion out of what the canvas draws, and out of the actors in a screenshot; the document, and so lint, keeps it.

## Edit by hand {#hand}

The person has the same authority as the agents, and uses it through the window:

- **Handles** on the selection: three arrows move along an axis, three rings turn about one (red X, green Y, blue Z), a cube scales uniformly; Alt-drag an arrow to scale along that axis alone. **Y** toggles grid and angle snapping (Cmd/Ctrl held while dragging inverts it); **L** switches the handles to the entity's own axes.
- **Selection:** click; Shift- or Cmd/Ctrl-click adds a thing to the selection or takes it out; a drag from empty space (or a Shift-drag from anywhere) box-selects; **Esc**, or a click on nothing, deselects; Alt + right-drag orbits the camera around the selection. Dragging a thing moves it along the ground, and with Alt held, up and down.
- **Keys on the selection:** the arrow keys nudge it one grid step along the axis nearest the view, and Page Up and Page Down up and down; `,` and `.` turn it by the angle step, `=` and `-` scale it; Delete or Backspace deletes it, Cmd+D duplicates it, and Cmd+G groups two or more.

Every gesture is one batch through the same authority, so it lands in the history as one entry, is undone with Cmd+Z (your own newest change on the branch on screen; with Alt, anyone's; Cmd+Shift+Z redoes), and is rolled back when the authority refuses it. The fly camera descends with **Q** (Shift is the selection's). In the [desktop app](/docs/app/) the history, the [outliner and the inspector](/docs/app/#outliner) and your agents are panels around the world, and its [keys](/docs/app/#keys) are listed there and in the app (**Keys** in the bar, or `?`); a field let go of in the inspector is one batch the same way.

## History {#history}

The history is a tree, and the canvas can show any point in it without writing anything.

- **Undo is per author, with redo.** Cmd+Z takes back your own newest change, Cmd+Alt+Z anyone's, Cmd+Shift+Z redoes. An undo appends the inverse — nothing is ever removed from the log — and an own undo that a later batch built on is refused naming that entry. Over the API: `POST /undo` (with an `own` flag) and `POST /redo`; from the terminal, `localgpt world undo --own` and `localgpt world redo`.
- **Branches.** A batch sent `at` an earlier entry (`POST /ops?at=<id>`, an id from `GET /log` or `GET /tips`) starts a branch there; the head — `manifest.json`, main's tip — stays where it was. The canvas follows a commit that continues what is on screen and otherwise only grows the history, so an agent working on main never yanks a person off the point they chose.
- **The history panel** in the [desktop app](/docs/app/#package) draws the log as `git log --graph` does: newest at the top, one lane per branch, main's head and the entry on screen marked. Click an entry to seek there; the transport under it steps through the entries in write order, scrubs, and plays them, so you watch the world being made. Every move is a seek — `POST /goto` — so nothing is written. Each entry shows how many entities the world holds there, counted in one walk of the log when the canvas opens and again when it follows a git checkout, on the window's thread. Each fork costs a copy of the world: 10,000 entries in a line take under 7 ms, a branch every 10 entries over a 10,000-entity world about 1 s, and a full binary tree of 8,191 entries over one about 4 s. A right-click bookmarks an entry: a name in `package.json`'s `refs`, beside `main`, that stays on that version while main moves; `localgpt world bookmark`, `world_bookmark` and `POST /bookmark` make the same one, and `goto --bookmark` goes to it by name.
- **Replay.** `localgpt-gen --replay <ops.jsonl | package | .world archive>` rebuilds a world batch by batch in the window as a time-lapse, loading each commit's own assets.
- **Git.** In a package made with `--git`, every batch is a commit authored by whoever sent it; `localgpt world history` walks them, and a `git checkout` under the open app is followed within a moment. A bookmark is a commit of `package.json` alone, which the replay skips; it stays in `package.json` and is no git branch or tag, so a reader that looks only at git's own refs does not see it.
- **Verify.** `GET /verify` or `localgpt world verify` checks that folding the log gives the manifest, and that the meshes and textures of the world's placed entities match their hashes (a creation's parts, the soundtrack and an entity's own sound are not checked).
- **Guards.** A direct write to `manifest.json` is put back as it was and noted in `.live/refusals.jsonl` (`GET /refusals`) and in the history's status line: the world changes only through ops.

## The API at a glance {#routes}

| Route | What it does |
|---|---|
| `GET /world` | the world now (`?tip=<id>` for any tip, `?bookmark=<name>` for a bookmark's) |
| `POST /ops` | commit a batch (`?at=<id>` branches; `?author=` names the sender) |
| `POST /undo`, `POST /redo` | per-author undo and redo |
| `GET /log`, `GET /tips` | `/log`: every entry with its id and entity count, the head, `current` and the bookmarks; `/tips`: every branch end, the head and `current` |
| `POST /goto` | show any point in the history (`{"tip": id}`, or `{"bookmark": name}`) — a view move, not an edit |
| `POST /bookmark` | name a version (`{"name", "at"}`), or rename (`{"rename": [old, new]}`) or remove (`{"remove": name}`) a bookmark; writes `package.json` alone |
| `GET /verify`, `GET /refusals` | the fold against the head; direct writes put back |
| `GET /screenshot`, `GET /selection` | a PNG of the canvas as drawn (`?time_s=2&camera=dolly` for one moment through one camera, `camera=<name or id>`, `#5` written `%235` in a URL; 400, 404 or 422 with the reason when it can't be taken); what the person has selected, as drawn |
| `GET /board` | a previs package's printable board (`?tip=<a>&vs=<b>` compares two) |
| `GET /proposals` | batches waiting for review |
| `POST /replay` | play the history back in the window |
| `POST /input` | a synthesized hand, for driving the canvas from a test (`LOCALGPT_SYNTHETIC_INPUT=1`) |
| `GET /` | every route, described |

## From the terminal, open or not {#headless}

`localgpt world` is the world's command line, whoever holds it. While an app answers at the folder's endpoint, each command is a call to its API: the app commits, and the screenshot, the selection, `goto` and review are the window's. With nothing open, the commands are the same authority without a window — for a script, CI or the terminal. One authority at a time, either way, and a commit prints the same receipt whichever made it.

```bash
localgpt world init demo.world --git
localgpt world submit demo.world batch.json --author me --message "lift the cube"
localgpt world submit demo.world batch.json --at <entry-id>     # a branch
localgpt world log demo.world --last 5
localgpt world tips demo.world
localgpt world show demo.world --at current                    # what the window shows, a line per entity
localgpt world get demo.world lantern                          # one entity's fields, as JSON
localgpt world undo demo.world --own --author me
localgpt world redo demo.world --own --author me
localgpt world screenshot demo.world                           # the open app's view, as a PNG path
localgpt world verify demo.world
localgpt world history demo.world
localgpt world mcp demo.world                                  # the shim, for the open canvas
```

Run inside the folder, or with `LOCALGPT_WORLD_DIR` set, and the folder argument can go. See [CLI Commands](/docs/cli-commands/#world).

## Where this is going {#next}

The window has no agent of its own, and the [desktop app](/docs/app/#agents) hosts yours instead: Claude Code, Codex and the rest, each in a full terminal in a tab beside the world, started in the package's folder. There, the [timeline](/docs/app/#timeline) plays the world's clock and edits a package's shots, and the [outliner and inspector](/docs/app/#outliner) edit it field by field, through the same authority. Other people in the open world — a room the app hosts, each person committing under a key of their own — are designed next, in `docs/rfcs/authoring/rooms-and-the-channel.md` in the repository; the [previs](/docs/gen/previs/) walk is the live canvas in use.
