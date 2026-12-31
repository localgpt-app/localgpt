---
slug: "/app"
title: "The desktop app"
description: "LocalGPT's one desktop app: a Markdown document, a song or a .world package opens as a world in the same window, with the history, the document, the timeline and your own coding agents around it — the modes, the agents' tabs, the keys, and how to build LocalGPT.app."
---

# The desktop app

There is one LocalGPT desktop app, `localgpt-app`, and its modes are the apps that used to be separate: a world from a **Markdown document** (Document), from a **song** (Verse), or any **`.world` package** opened as a live canvas, which agents change from outside. The world is Gen's Bevy viewport; around it is one interface — the document and its outline, the history and its playback, the timeline of the world's clock — and, in tabs, the coding agents you already use, each in a full terminal.

```bash
# from a checkout of the repository
(cd crates/app/ui && npm ci && npm run build)         # a phone's page, once (node 22)
cargo run -p localgpt-app                             # reopens what was opened last
cargo run -p localgpt-app -- --doc notes.md            # a document as a world
cargo run -p localgpt-app -- --song track.mp3         # a song as a world that performs it
cargo run -p localgpt-app -- --world scene-1.world    # a package, opened live
cargo run -p localgpt-app -- --replay castle          # a session played back as a time-lapse
cargo run -p localgpt-app -- --join 192.168.1.5       # someone's shared session, as a guest
cargo run -p localgpt-app -- gen mcp-server --headless # Gen's MCP / CLI mode (`localgpt gen …` forwards here)
```

**Open…** at the top of the window takes a document, a song or a world file. With nothing given and nothing remembered, the app opens a starter song from the CC0 pack. The app is not on crates.io; it ships as a build — see [Installation](/docs/installation/#the-macos-app-bundle) for `LocalGPT.app`.

The app draws its interface itself, in Rust (egui), so it is not tied to a web view: the panels below are the same on macOS, Windows and Linux, though on the last two they are new and less tried. A paired [phone or tablet](#phone) gets a web page of its own, until the same panels are built for the browser.

## The window {#window}

What is open has its panel on the left — a document, or a package's history with its [outliner](#outliner) in a tab beside it — the world is in the middle, the agents are on the right, and the [timeline](#timeline) runs across the foot of all three. A click in the world gives it the mouse and the keys; a click in a panel or a terminal gives them back to the panels. Every panel is a tile with a tab, the world and the timeline too: drag a tab beside another panel, over it as one more tab, or off on its own, and drag the gaps between them to resize. A tab's × hides its panel, and **Panels** in the top bar shows it again, or puts every panel back where it began. The – at the right of a tab bar, or a double click on a tab, folds the panels under it: in a column to the bar alone, in a row to a strip of their names. A click on the strip or on the bar's box unfolds them, and so does dragging a folded panel's edge. The panels come back as you left them at the next launch (`app-layout.json` beside the app's other state).

## The modes {#modes}

### A document {#document}

A Markdown file opens with its panel: the file's outline, the selected section's place, and the text in an editor. Every `##` section is a place along a path. The file saves and the world rebuilds shortly after typing stops, **in place**: only the sections whose text changed are replaced, so the place you are standing in does not move. The file stays the source of truth: an edit made in another editor reloads the panel when it has no unsaved typing of its own, and is flagged rather than overwritten when it has.

The rule-based draft is the first frame. What a section's place looks like beyond that comes from Document's sidecar next to the document (`<doc>.world.json`), keyed by each section's content hash: a build or a recipe an agent authored for it. The app runs no model and never writes the sidecar; the agent in the terminal beside the world does, working on the file, and a section keeps what was authored for it until its text changes. A ```` ```world ```` fence in the file itself overrides both.

The text and the world map onto each other: the outline labels each section with where its place came from (fence, build, recipe, draft); a click on a section, or the cursor moving into one (**Follow cursor**), flies the camera there; the place card shows the build's description and what the place is made of, and a click on a thing selects it in the world and flies to it; clicking a thing in the world selects its section and brings its heading into view.

### A song {#song}

A song opens as the world Verse builds for it. The on-device analysis — tempo, a beat grid, section boundaries, an energy curve, a mood — picks the world and furnishes it from the shared CC0 pack; nothing is uploaded and no model is involved. The soundtrack plays on the shared audio engine and the world's **modulations** follow it: the heroes' scale breathes with the energy, the glow follows the beat. The song is on the [timeline](#timeline), its waveform over its bars and sections, and it is played, paused and moved through there. The analysis is cached as a content-keyed sidecar, so a track is analyzed once.

### A package {#package}

A folder holding a `.world`'s `manifest.json` opens as a **live canvas**: the window holds the world's authority and serves the folder's local API, and no agent runs in the window. Agents — Claude Code, Codex, `localgpt world`, a script — change the world through batches of ops, each committed whole or refused with a reason; you edit by hand with handles in the viewport. The history panel draws the log as a graph, newest at the top and one lane per branch, with **main**'s head marked; a click on an entry shows the world as it was then, and the transport under the graph steps through the entries in the order they were written, or plays them. Moving through history writes nothing. Each entry says how many entities the world holds there, and how that moved from the version before; the canvas counts them when it opens, quickly for a history that seldom branches, and for up to a few seconds for one with thousands of forks over a large world. A right-click on an entry bookmarks it — **Bookmark this version…**, a name that stays on that version while main moves — or renames or removes a bookmark on it; a refused name stays in the field with the reason under it. The name is written to the package's `package.json`, never its log, and shows as a badge on its entry. A paired phone or tablet's history shows neither the counts nor the bookmarks, and has no control for them. A previs package's shots are on the [timeline](#timeline), where they are trimmed and moved like clips. This is the mode previs boards open in; the whole of it is on the [Live canvas](/docs/gen/live-canvas/) page, and its editing keys are under [Keys](#keys).

## The timeline {#timeline}

Across the foot of the window runs the world's clock, in every mode: the shots, the song and what the song moves, on one ruler of bars and sections. Each track is read from the world's document, not kept beside it:

- **Shots** — the cameras that carry a shot, a previs package's coverage, each from its in point to its out point with its frame rendered from its own camera. Coverage that overlaps its master stacks under it.
- **Camera** — a tour's stops, timed by its speed and the pause at each.
- **Soundtrack** — the song's waveform; its stems fold out under it when the analysis separated them.
- **Modulations** and **behaviors** — what the song moves, and what loops. Things moved alike, every boulder breathing with the energy, share one track.
- **Ambience** — the world's ambient layers and emitters.

The clock is the song while one plays; otherwise the app keeps it, and a previs with no song runs on its shot list. Where the playhead stands is when the world is shown: paused, the modulations hold there, and a click or a drag on the ruler moves it. On a [live canvas](/docs/gen/live-canvas/#tracks) the actors and cameras move on the same clock while the world has a running time — a song, a shot list, a tour, or keyed tracks, whose length is the latest end of their clips, or last key: their tracks and their behaviors follow the playhead, hold still while it is paused, and a world with no song opens paused at its start. Under a song the playhead follows the song as the audio reports it, and waits for it rather than run back when the song goes quiet. A world of behaviors alone has no running time, and its behaviors run by themselves. Double-click a shot to look through it from its in point; while you look through a shot, moving the playhead cuts to the shot under it, so playing plays the cut. The toolbar plays and pauses, steps from cut to cut, loops the selected shot (else the section under the playhead) and zooms; a pinch, or ⌘ with the wheel, zooms about the pointer, and a sideways swipe pans. **S** and the speaker solo and mute the song and the ambience; the eye hides what a modulation or behavior track moves, and it stands still where the world puts it — like a mute, the world is not changed.

On a live canvas the timeline edits the world. Drag a shot to move it, or an edge to trim it; where two shots meet, the cut between them rolls. The song's sections are the ruler's § band: drag a section's start along it to recut the song, double-click the band to start a section there, or drag a start onto its neighbour to join the two. Drag the end of a tour stop's hold, and the camera waits longer there while the stops after it come later by as much. The lock keeps a track's drags off. A drag snaps to beats, sections or cuts as the toolbar says (hold **⌥** to drag freely), draws a ghost while it is held, and writes nothing until it is let go — then it is one entry in the history, through the same authority the agents use, so it undoes like any other edit. **Esc** lets go without writing. With review on (`LOCALGPT_REVIEW=1`), an agent's proposal waits in the timeline too: the toolbar asks, and the shots it moves wait dashed under its name until you accept or reject it.

## The outliner and the inspector {#outliner}

On a live canvas the left panel has a second tab, **Outliner**: the world's things as a tree — what holds what, what kind each is, what moves it (a behavior, the song) and a camera's shot — read from the world's document, so a lantern pulsing on the beat shows the glow it was given and the timeline shows what the song does to it. Find a thing by name, or keep only shapes, meshes, lights, cameras, sounds or groups. **Grouped**, beside the search, lists the things by what each is — the creation it places or belongs to, else its model file, else its shape, else a light, a sound or nothing — each group with how many it holds and, where it has one, a size (a creation's stated box or each shape's own, before any scale; `1–3 × 2 × 0.5 m` where they differ). A group opens on its members, which select as rows do, and the group holding the selection is marked while it is closed. Names never group; the search finds a thing by its name or kind, and a group by its label only where that is a creation's name or a kind. The eye on a row hides it in the window alone; the world keeps it. A click selects, as a click in the world does, and Shift or ⌘ adds to the selection; a double-click, or **Fly to**, takes the camera to it, and a shot's **Look through** looks through its camera. Drag a row onto another to put it inside, or beside one to join what holds that row (at the edge of a top-level row, out to the top): it stays where it stands, or keeps its offset with **⌥** held, and a selected row carries the selection. A row an agent just changed says who, for a couple of minutes, and the inspector marks the fields it changed; what a waiting proposal would change is dashed under its author's name.

Under the tree the inspector shows the selected thing part by part. Its name, transform and visibility, a shape's sizes, a material's colour, roughness, metallic and glow, a light's colour, intensity, range, cone and shadows, a camera's lens and aim, a shot's place on the clock, and a sound's volume and reach edit: drag a number to scrub it, the world following (Shift for a tenth as fast), or click it to type one; a slider sets where it is pressed, and a colour opens a picker. Letting go is one entry in the history for every selected thing that has the field, through the same authority the agents use — a drag moves each by as much as the one shown, a typed value is every one's — and **Esc** before then puts the world back. A refusal, such as a name another thing has, is said under the field, and the field shows the world's value again. A behavior's **×** takes it off; what the song moves links to its track on the timeline. Adding a behavior, a behavior's own fields and another kind of shape or light come next.

## The agents {#agents}

**+** at the top of the right-hand panel opens a terminal: your login shell, started in the folder of what is open — the package, the document's folder, or the song's world. Run whatever agent you have in it — `claude`, `codex`, `gemini`, `opencode`, or none — and it is a full terminal: the agent's own interface, its approvals, `/commands` and sign-in. An agent finds a package's `AGENTS.md` and `.live/endpoint.json` from where it starts, and the guide teaches it [`localgpt world`](/docs/cli-commands/#world), which sends each command to the open window. A tab opened on a package also carries the folder as `LOCALGPT_WORLD_DIR`, so those commands find the world from any folder the agent goes to; `--author`, or `LOCALGPT_WORLD_AUTHOR` in the agent's own environment, puts its name on its batches. `localgpt world mcp` gives an MCP agent the same calls as tools.

**Audio**, in the top bar, installs optional [audio models](/docs/audio-models/): once one is, an agent's `localgpt world mcp` also has its tool — splitting a song into stems, hearing its notes, labelling its sounds, matching it to a description, writing down what is said — and writes what it makes into the world's `assets/`.

**MCP**, in the top bar, serves [Gen's tools](/docs/gen/mcp-server/) over the world in the window, for an agent whose MCP server is `localgpt gen mcp-server --connect` (the panel has the line to copy, and the configuration an MCP client takes). It is Gen's [relay](/docs/gen/cli-mode/): off until you turn it on, on localhost only, and gone when you turn it off or close the window. A document's, a song's or a world file's scene takes it; a package opened live does not, because a live world changes only through its API — there the agent's MCP server is `localgpt world mcp`, as above — and neither do a replay or a guest's window, whose worlds a log and a room drive.

The app knows no agent by name: no keys, no language models, no settings, no presets — those stay with the agent, and a tab is labelled with what the program in it calls itself in its terminal title and nothing else. A link in a terminal opens in your browser. **Shift+Enter** sends a new line the way the agents' prompts expect one. A tab whose program has ended stays open to read; close it with its **×**.

## Voice {#voice}

**Shift+⌘E** (Ctrl+Shift+E off a Mac), or the microphone beside a terminal's **+**, and you speak instead of typing: to the agent in the terminal, or into the document, a search, any text field. What you say is typed where you were typing, a phrase at a time: each appears when you pause after it. Press the key again when you are done; or hold it down, and letting go ends it.

- **Nothing is sent for you.** The words wait at the agent's prompt, or in the field, until you have read them and press **Enter** yourself. The terminal tab they go to is the one you started in, even if you look at another meanwhile. If it closed, or runs a program that would take the words as commands, they go to the clipboard and the app says so.
- **It stays on your computer.** The sound is held in memory while it is written down, never in a file, and goes to no service: the model that hears it runs in the `localgpt` beside the app. Nothing listens until you start it, a line at the foot of the window shows while it does, and a minute of silence ends it.
- **It is off until you install it.** **Voice**, in the top bar, has the model: Parakeet, by NVIDIA, a 670 MB download, [pinned and checked](/docs/audio-models/#install) like the other audio models. It writes 25 European languages, English among them, and tells them apart itself; it does not write Chinese, Japanese, Korean, Hindi or Arabic. The same panel picks the microphone.

The first phrase waits a second or so for the model to load, and what you say meanwhile is kept. While it is loaded it takes about 1.2 GB of memory, given back five minutes after you last spoke. "Um" and "uh" are left out. It can mishear, names above all, and it hears a song playing beside you too: pause it first.

macOS asks once whether LocalGPT may use the microphone. If you said no, turn it on in **System Settings › Privacy & Security › Microphone**; for an app started with `cargo run`, the name there is your terminal's. Voice runs [where the audio models do](/docs/audio-models/#platforms), which is not on an Intel Mac.

## A phone or a tablet {#phone}

**Phone**, at the right of the top bar, lets a phone or a tablet on the same network use the window. Turn it on and it shows a QR code. Scan the code with the device's camera, and its browser opens the app's page, paired. On a phone the page has three views at the thumb:

- **Terminals**: each tab's terminal, the agent's own. Under it are **esc**, **⇥**, **⇧⇥**, the arrows, **^C** and **⏎**, and a box to write or dictate a prompt.
- **World**: the world as the window shows it, the shots to look through, and the song to play or pause.
- **History**: the history, with its transport.

A tablet shows the world and the terminals at once: side by side when it is turned, as the window has them, and the world over the terminals when it is upright. Under the world's frame, a tab each holds the history and the shots. A page narrower than 600 pixels, such as an iPad's in Split View, gets the phone's views.

A waiting proposal can be accepted or rejected from any view. A tab started on the phone shows up in the window too.

A terminal has one size. The window or the device that last typed into it or clicked into it sets the size, and the other draws the terminal scaled to fit.

The code works once, for ten minutes. The device keeps a key of its own, and the app keeps only the key's hash, in `~/.local/state/localgpt/app-remote.json`. The panel lists the paired devices and can forget any of them, and the button names a device while it is attached.

The connection is plain HTTP on port 9880. A paired device can type into the terminals, which makes it a shell on your Mac, so use this on a network you trust or over a VPN you run. `LOCALGPT_APP_REMOTE=on` turns it on at launch and prints a pairing link to the terminal; `off` keeps it off whatever was remembered.

## Share {#share}

**Share**, in the top bar, lets other people into the world in the window — Gen's [collaborative session](/docs/gen/multiplayer/), hosted by the app. Give it a name, choose whether browsers on this network may join, and give it a [relay](/docs/gen/multiplayer/) for people elsewhere if you run one; **Start sharing** then shows the session's PIN, the link for a browser on this network, the address another LocalGPT joins at, and, once the relay has given a room, the link for anyone. A click copies each. The button counts the guests while it lasts, and **Stop sharing** ends it: the listener, the relay and every guest's connection.

Guests watch, walk and talk; none of them edits. On a package opened live, an edit of theirs would change the world outside the one authority it has, so editing guests wait for a room that commits through it; the agents keep editing through the world's API as before. The session is plain HTTP with a PIN, for a network you trust, and a relay can read what passes through it.

Under it, **Join a session** takes an address, or finds the sessions on this network, and the PIN when the session asks for one. The app asks the host first, so a session that is gone, or wants a PIN not typed, is said in the panel; the session then opens in a window of its own (`localgpt-app --join`). The PIN goes to that window in its environment, never on a command line.

**Sessions** lists the sessions shared from this computer, each kept as a package in Gen's workspace (`sessions/`): **Replay** plays one back as a time-lapse in a window of its own (`localgpt-app --replay`, `--replay-speed` for its pace), and **Export…** saves it as one `.world` file, as `localgpt gen --export-session` does. A session shared under a name already used gets a folder of its own, so the earlier one's history stays as it was.

## Keys {#keys}

**Keys** in the bar, or **?** wherever nothing is being typed, opens this list in the app, and a quiet line under the panels shows the few keys that apply to what has the keys now. ⌘ is Command.

**What's new**, beside **Keys** in the top bar (and at the foot of the key list), shows a few lines per release on what changed for a person using the app, newest first; it is opened only when asked.

| Where | Key | What it does |
|-------|-----|--------------|
| Anywhere | **?** | Open or close this list of keys (Esc closes it too); not while a field, the document or a terminal has the keys |
| Anywhere | **Shift+⌘E** | Speak, in every panel: your words are typed in the terminal or the field you were in, and never sent. Again ends it; held down, letting go does |
| World | **W A S D** | Fly forward, left, back and right (not while looking through a shot) |
| World | **Space**, **Q** | Rise, descend |
| World | **Right-drag** | Look around |
| World | **⌥ + right-drag** | Orbit the camera around the selection |
| World | **Wheel** | Fly faster or slower |
| World | **Click**, **Shift-click**, **⌘-click** | Select a thing; with Shift or ⌘, add it to the selection or take it out |
| World | **Esc** | Clear the selection |
| Live canvas | **Enter**, **Esc** | Accept or reject an agent's proposal, with review on (LOCALGPT_REVIEW=1) |
| Live canvas | **1–9** | Look through a shot by its number; Esc hands the free camera back |
| Live canvas | **Drag** | Move what is dragged along the ground; with ⌥ held, up and down |
| Live canvas | **Drag on nothing**, **Shift-drag** | Select what the box encloses; with Shift, add it to the selection |
| Live canvas | **Drag a handle** | Move along an axis (an arrow), turn about one (a ring), scale (the cube) |
| Live canvas | **⌥-drag an arrow** | Scale along the thing's own matching axis |
| Live canvas | **⌘ while dragging** | Snap the other way from Y |
| Live canvas | **← → ↑ ↓** | Nudge the selection one grid step, along the axis nearest the view |
| Live canvas | **PgUp**, **PgDn** | Nudge the selection up, down |
| Live canvas | **,**, **.** | Turn the selection one angle step left, right |
| Live canvas | **-**, **=** | Scale the selection down, up by one step (÷1.1, ×1.1) |
| Live canvas | **Delete**, **Backspace** | Delete the selection, with what is under it |
| Live canvas | **⌘D** | Duplicate the selection beside it |
| Live canvas | **⌘G** | Group the selection under a new empty at its centre |
| Live canvas | **Y** | Snapping to the grid and the angle step, on or off |
| Live canvas | **L** | The handles along the world's axes, or the thing's own |
| Live canvas | **⌘Z** | Undo your own newest change on the branch on screen |
| Live canvas | **⌥⌘Z** | Undo anyone's newest change |
| Live canvas | **Shift+⌘Z** | Redo your newest undo |
| Timeline | **Space** | Play, pause |
| Timeline | **←**, **→** | A beat back or on (a second with no beat grid) |
| Timeline | **Shift+←**, **Shift+→** | To the cut before, the cut after |
| Timeline | **Home**, **End** | To the start, to the end |
| Timeline | **Enter**, **Esc** | Accept or reject an agent's proposal, with review on (LOCALGPT_REVIEW=1) |
| Timeline | **Esc** | Let go of the selected shot; during a drag, let go without writing |
| Timeline | **⌥ while dragging** | No snapping |
| Timeline | **⌘ + wheel** | Zoom about the pointer |
| Document | **⌘F** | Find in the text |
| Find bar | **Enter**, **Shift+Enter** | The next match, the one before |
| Find bar | **Esc** | Close the find bar, back to the text |
| Text fields | **⌘C**, **⌘X**, **⌘V** | Copy, cut, paste |
| Text fields | **⌘A** | Select all |
| Text fields | **⌘Z**, **Shift+⌘Z** | Undo, redo |
| Terminal | **Shift+Enter** | A new line, the way an agent's prompt expects one |
| Terminal | **⌘C**, **⌘V** | Copy the selected text, paste; every other key goes to the program |

The keys go where the last click went: typing in a panel or a terminal never moves the world, and keys in the world never reach a panel.

## Logs and settings {#logs}

Launched from a terminal the app logs to stderr (`RUST_LOG` sets the level, `warn` by default); opened from Finder it logs to `~/.local/state/localgpt/logs/localgpt-app.log`. Its settings and the last-opened file are in Gen's `gen-settings.json`; the worlds it builds go to Gen's workspace.

## Build LocalGPT.app {#build}

```bash
cargo xtask bundle             # release build → apps/app-desktop/dist/LocalGPT.app
cargo xtask bundle --dmg       # also dist/LocalGPT-<version>.dmg
cargo xtask bundle --debug     # a quick bundle of the debug build
```

The script builds a phone's page first (`crates/app/ui`, which needs node 22) and the release binary carries it inside. Without credentials the bundle is ad-hoc signed and runs on the Mac that built it. Given `APPLE_SIGNING_IDENTITY` and `APPLE_NOTARY_PROFILE`, the script signs with a Developer ID, enables the hardened runtime and notarizes. The asset pack is not in the bundle: `cargo xtask fetch-assets` fetches it once per machine. The four CC0 starter tracks are, so a first launch opens a song; the script takes them from a `localgpt-world-assets` checkout beside the repository, the pack, or the asset root `LOCALGPT_STARTER_MUSIC` names. No model is in the bundle; the optional [audio models](/docs/audio-models/), Voice's among them, are installed from the app when wanted. The bundle carries the line macOS shows when it asks for the microphone, and a signed one the entitlement to ask.

To try [Voice](#voice) from a checkout, build the command line with its models beside the app, in a command of its own so that the app does not link them: `cargo build -p localgpt --features audio`, then `cargo run -p localgpt-app`.

For work on the interface itself: it is `crates/app/src/shell`, and `LOCALGPT_APP_SHELL_DRIVE` plays it a script of clicks, keys and pictures for a check without a hand; `LOCALGPT_APP_UI_OPEN=terminal` starts with a terminal open (`outliner` starts the left column on its Outliner tab), and `LOCALGPT_APP_VOICE_FILE` names a recording for Voice to hear in place of a microphone. A phone's page is `crates/app/ui`: a debug build reads it from disk, so after `npm run build` a reload on the phone shows a change, and `npm run design` serves its design sheet with stand-in data.

`localgpt-gen` stays a binary of its own for the MCP server and headless generation where the app is not installed, and `cargo install localgpt-gen` keeps working; it takes no prompt of its own — an agent outside drives it over MCP or through a live package's API — and there is no second desktop bundle. What it does that the window did not — hosting, joining, replaying and exporting sessions, the MCP relay — the window now does too ([Share](#share), [MCP](#agents)).

## What is next {#next}

A phone's page becomes the same panels built for the browser; adding a behavior and its fields, and another kind of shape or light, in the inspector. `docs/rfcs/authoring/all-rust.md` in the repository records the decision and the order.
