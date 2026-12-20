# Gen Multiplayer — One Protocol, Every Client

Gen's collaboration is built around one idea: **a world is a shared
document, and every change to it is an op.** The host runs the room
authority (`localgpt-world-sync`); native and browser clients connect over
one WebSocket and render the same document. See
`docs/rfcs/multiplayer/collaborative-world-engine-architecture.md` for the
full design.

## Quick start

```bash
localgpt-gen --host --web --mcp-relay      # a room, a browser invite link, and your agent building in it over MCP
localgpt-gen --join 192.168.1.5 --pin 482913
```

Every flag is in the user docs (`website/content/docs/gen/multiplayer.md`)
and parsed in `crates/gen/src/cli.rs`. What each side is:

- **Host:** the normal interactive gen window plus a session HTTP server on
  the session port (join page + WebSocket ops endpoint) and an mDNS
  announcement (`_localgpt-world._udp.local.`). The console shows the PIN.
- **Native client (`--join`):** the full gen scene — camera, behaviors,
  audio — driven by the room instead of tools. You see every guest as a
  colored capsule, and anything typed at the terminal is said to the room
  as chat. `/stats` shows the room; `/quit` exits.
- **Browser guests:** the world-export three.js viewer, live over the same
  protocol — see [Browser guests](#browser-guests---web).
- **Building:** no model runs for the room. The host's own agent builds —
  outside the window, over MCP (`--mcp-relay` beside `--host`) — and its
  edits reach every guest as the host's ops. A live canvas is not a way in:
  `--live` and `--replay` are modes of their own, and given with `--host`
  they run and no room is hosted.
- **Not from the desktop app:** `localgpt-app` hosts no room. Rooms in the
  app, over the `.world` it has open, are
  `docs/rfcs/authoring/rooms-and-the-channel.md`'s.

## Architecture

```
 host Gen ── projection (~4 Hz): scene → ops ─┐
                                              ▼
        localgpt-world-sync Authority  (the room: document, peers,
        check, order, op log, fan-out)   revisions, presence, jobs)
                                              │ ops, in commit order
            ┌──────────────────┬──────────────┴───────────────┐
            ▼                  ▼                              ▼
     native --join      browser guests                 the host's own
     (full gen scene)   (three.js viewer)              window (ops apply
                                                        doc→scene)
```

- **The document is the wire.** Messages carry world-types `EditOp`s
  (spawn/delete/modify/environment), never engine state — any renderer that
  reads the world format can join.
- **The host projects its scene into ops** a few times a second (the same
  snapshot the undo stack and save use), so every tool, the inspector and
  undo/redo sync without per-tool work. Behavior-animated entities project
  at their base transform; clients animate from the shared definitions.
- **Committed ops apply back into the host's scene** (undo, guest edits) —
  the projection can't heal them away.
- **Every committed batch lands in the op log**
  (`<workspace>/sessions/<name>/ops.jsonl`): resume a room later, undo per
  author, replay as a time-lapse.
- **A prompt from any client** is accepted by the authority (every peer sees
  it queued, as the protocol says) and failed at once with the reason: this
  room runs no AI. The prompt and job messages stay in the protocol for an
  agent of a guest's own, later.
- **Presence** (position and gaze) is sent on the same socket at ~5 Hz,
  fanned out to the other peers and never stored. The protocol has a
  `selected` field that neither client sends.

## Browser guests (`--web`)

Every hosted session serves a **join page** at `http://<host>:<port>/`;
what `--web` adds is the printed invite link, which carries the token unless
the session is `--open`. Guests can watch, walk and chat, and with
`--web-edit` they edit directly (the page's controls are in the user docs).
`--web-edit` gives every joiner the editor role, but only the page has
editing controls. Everything is served by the host (three.js is vendored):
a guest needs no install and no internet.

## History, undo & replay

Every session is a package: a base world (`world.ron`), the one log
(`ops.jsonl`), metadata (`session.json`) and keyframe snapshots
(`snapshots/rev-<N>.ron`), under `<workspace>/sessions/<name>/`. The log
holds every committed batch and some history beside it, which folds to
nothing because only edits change the document: score changes as host
state, and tool records from the generation log, which today records only
`gen_sync` and `gen_check_drift` calls (author `llm`). See
`docs/rfcs/multiplayer/session-package-format.md`.

`--resume`, `--replay` and `--export-session` are in the user docs. What
they leave out:

- **Undo** is the browser page's `/undo`. The authority applies the inverse
  of that peer's newest batch as a new commit, so undoing an undo redoes
  it. It keeps a peer's last 64 batches and drops them when the peer
  leaves. A native joiner's `/undo` goes out as chat.
- **Resume** (`--resume`, which requires `--web`) only chooses what is
  replayed before guests join. The room always appends to the log of its
  own session name (`--session-name`, default `<user>'s world`), resumed or
  not.
- **`<name>`** in the path is the session name in lowercase, with every run
  of other characters a single `-`, cut at 48 characters.
- **Snapshots** are written every 500 revisions.

## Internet guests (`--relay`)

A host behind NAT reaches guests through a `localgpt-relay` (`crates/relay`)
run anywhere with a public address; the commands are in the user docs. The
host connects out: it registers a room (`POST /rooms`), holds one WebSocket
to it, and prints an invite link with the room's code,
`<relay>/r/<code>/#t=<token>`.

The relay forwards frames by room code and keeps no world state, but it
encrypts nothing. The room's messages pass through it in the clear (a
guest's hello with the invite token, every op, chat line and prompt), and it
serves the join page itself, so whoever runs a relay can read its rooms and
could serve a page of its own. A TLS terminator in front of it protects the
hops to the relay, not the room from it: run your own. The host still checks
the invite token. Local LAN guests and relay guests share the same room.

The join page names every file it loads relative to itself (its import map,
its module script, `session-client.js`'s import of `./world-viewer.js`), so
one page loads at a host's `/` and at the relay's `/r/<code>/`. Both serve
the same fixed list beside it, `localgpt-world-export`'s `JOIN_PAGE_FILES`,
each at its own route as `text/javascript`: the relay serves nothing else
(no folder, no other path), and only under a name a room code could be;
`/r/<code>` redirects to `/r/<code>/`. `join_page_requests` lists what a
browser asks for, and each server's test requests all of it. The page and
its files are built into the relay, so a relay serves those of the release
it was built from; building and running one is in `crates/relay/README.md`.

## Trust model

- Rooms are guarded by **bearer secrets**: the PIN (native joiners) and the
  invite token (browser links) are checked at hello; `--open` skips both.
  Every guest presents a secret they all share and picks their own name, and
  the WebSocket is plaintext, on a LAN and through a relay alike. On a
  network you don't trust, treat the room as public.
- Through a relay, a hello is let in by the invite token alone: the PIN is
  not taken on a relayed connection, which anyone with the room's code can
  open, and a refused hello ends the connection. The room still crosses the
  relay in the clear, so relay only a world you would show anyone.
- A key per person and end-to-end encryption, for rooms in the desktop app
  and through the relay, are designed in
  `docs/rfcs/authoring/rooms-and-the-channel.md`.
- Browser sockets must come from the host's own page (Origin check) and
  guests can't edit the document directly unless they're editors. Nothing a
  guest sends runs a model or a tool on the host: a prompt is refused, and
  only ops change the world.
- Mesh files go to guests over the same socket, only to a peer the room
  let in (`fetch_asset` → `asset_chunk`s, acknowledged with `asset_ack`;
  `net/asset_serve.rs`). A guest names a digest and nothing else; the host
  answers only for one that a record of the document names as
  `<digest>.glb` with that `sha256`, checked before any disk access, and
  reads `<digest>.glb` only from where its own scene finds hash-named files
  (the workspace store, every world loaded or saved) and the open world's
  `assets/`: a regular file (no link, folder or device), checked by name
  and again on a handle opened with `O_NOFOLLOW | O_NONBLOCK`, read through
  a 64 MiB + 1 bound, and sent only if its bytes hash to the digest. A
  refusal names the digest, or `""` for a name that is not one. An editor
  can name any digest in a record, so a digest is a capability: a guest
  who knows one of the host's files can have it.
- What the host holds for files is bounded by its own measure, never by a
  guest's acknowledgements. Four reads run at once (four files of at most
  64 MiB in memory). A reader hands chunks to its connection's file channel,
  which holds eight (a window of four for each of the guest's two files)
  and goes after the room's own frames; a full channel makes the reader
  wait, never drop a chunk. Through a relay, a guest's chunks pass one at a
  time into the relay link's chunk queue, four for every guest together,
  which the link's writer sends only when no room frame waits; a guest
  keeps its turn for a place there while its room frames go. A relay
  deployed with this change drops a guest with more than 16 MiB waiting
  for it (both of a slow guest's windows and a burst of large room frames
  fit); the public relay has not been redeployed, and still queues for a
  guest without bound. Within those bounds `asset_ack` paces an honest
  guest: at most four chunks past its last acknowledgement are out. A guest
  that acknowledges what it was sent rather than what it received gains
  nothing but a full channel.
- A read holds its place until the guest acknowledges the whole file (the
  acknowledgement frees it, before the reader wakes, so the request a guest
  sends right behind it is never `busy`), cancels it (`asset_cancel`) or
  leaves. A guest with a file on its way that makes no progress on any of
  its files for 90 s (an acknowledgement of a whole chunk more, or of the
  end, of any of them), counted from when a reader first had one of them
  read and ready to send, has each of them ended with `timed out`; one
  file's progress keeps the other alive while its first chunk waits behind
  the first file's window. A guest one of whose
  transfers has gone on for twice those 90 s for each of its chunks, its
  window and one more, counted from the same moment and kept when the file
  is asked again, has them all ended the same way, whatever its progress on
  its other files. No speed floor: a slow link is slow but loses no file,
  as long as it carries a chunk every 90 s. An admitted guest can hold
  each of its two readers for at most about `(chunks + 5) × 3` minutes,
  about 6.6 h for a 64 MiB file. The host can end the session. Further
  requests wait in a first-come queue (at most 64), told `asset_queued`
  when queued and every 20 s until their first chunk goes (while queued,
  read, or behind another file's window); two per guest under way or
  waiting, and a reader whose ask was cancelled counts against its guest
  until it stops, so a guest past its two hears `busy` and no guest can
  hold the line or run more readers by asking and cancelling. Every ask
  carries the guest's number (`req`), echoed on its chunks, queue notes and
  refusals and carried by its acknowledgements and cancels, so a stale
  answer never ends a later ask and a stale acknowledgement or cancel
  changes nothing; a guest asking again for a file on its way takes over
  that ask, which starts over from its first chunk without a second read
  and keeps the transfer's progress and clock, so asking again buys no
  time.
  A stopped room or a lost relay link ends every transfer and drops the
  queue at once, and a request whose connection has gone is dropped
  unread.
- The authority validates every op from anyone: roles, schema, limits,
  revision. A full room (16 guests) declines joins.

## Limitations

- glTF mesh assets that are not mesh files named by their digest do not
  travel. A browser guest sees a placeholder; a native guest's entity stays
  empty unless the file is at the same path on its machine.
- The projection reads the registered entities, the background and the
  ambient light. The host's ambience layers, fog and camera are not
  projected, so they do not reach guests.
- Guests sync the whole document (no per-chunk interest management yet) —
  fine at room scale.
- Terrain with heights, paths, foliage, raw meshes, an import whose material
  was edited, and water, flat terrain and blockout boxes with a side over
  400 m are mesh files their records name: they sync as references, and
  the host sends the files on request (see the trust model). A native
  guest asks for each its store lacks, two at a time, acknowledges each
  chunk, hashes the whole file once on Bevy's async pool, writes it into
  its own `cache/assets/` and fills the waiting entity with its node
  overrides (`net/mesh_fetch.rs`); a wrong file is refused, logged and said
  on the panel, and the entity stays empty. A fetch refused, given up after
  a busy host, answered and then 120 s with no chunk and no
  `asset_queued` for any of the guest's fetches (a chunk of one file keeps
  the other alive; longer than the host's 90 s, so the host's clock runs out first; its
  `timed out` can wait behind a frame being written, and on a very slow link
  the guest's 120 s pass first and it says the file stopped arriving, with
  the same outcome), or unanswered for 10 min is forgotten, and one still on its way is cancelled at the host;
  it is asked again only on a new reference: a spawn naming the digest, a
  patch setting an entity's file to it (not one that only recolours the
  same file), or a whole world after a resync
  (`world-sync::assets::newly_referenced`). A chunk of a dropped ask is
  ignored before it is decoded, and an entity whose own load failed is
  filled when the right file arrives. After a disconnect (a failed write
  too) the guest asks for nothing more and says nothing more about files.
  A browser guest
  (`session-client.js`) does the same in memory: a three.js URL modifier
  maps `session-asset:/<digest>.glb` to the file's blob once it arrived,
  else to an empty `data:` URL, so the viewer keeps its wireframe box and
  nothing is fetched elsewhere; a redraw is a local `ModifyEntity` patch
  re-setting the entity's own `mesh_asset`, which touches neither the
  page's revision nor its edits, and moves a selection or a drag to the
  rebuilt record with the transform it has on screen. A file it cannot use
  is said on the page's status line, unless that shows a disconnect or a
  rejected edit; it gives a fetch up by the same clocks; after a
  disconnect the page asks for nothing more, and nothing replaces the
  line that says so. It checks the SHA-256 with
  `crypto.subtle` where the page has it (localhost, https); on plain http
  over a network it has none and draws a file whose chunks came in order
  and add up to `total`, since the page and its script arrive over the
  same unauthenticated channel as the bytes, and the host hashes each file
  before sending. Browser guests through a relay get files only from a
  relay deployed with this change, since the relay serves its own copy of
  `session-client.js`. `gen_save_world` keeps them whole. Water and
  flat terrain up to 400 m a side are the format's planes and sync whole.
  `gen_set_sky` drives the scene's own sun (or adds one) and sets the
  ambient light, which sync and save like any light. Not in the world
  format, so not synced: the sky tool's fog, a start and an end distance
  (the format's fog is a density, which the sky tool does not write),
  in-world UI (signs/HUD/labels), NPCs. `gen_save_world` saves signs
  without the parts that draw them, warning about each, and NPCs with the
  format's `ext-npc` extension; the sky tool's fog, HUD elements and
  labels it does not keep.
- The PIN is six digits. After five wrong ones the session stops taking it
  (the invite link still works; a new session gets a new PIN), so it can't
  be guessed, but anyone on the network reads it as a guest sends it. Don't
  host sensitive worlds on untrusted networks or through a relay.
- A guest's *own* agent building through the room — rather than through the
  host's window — is a follow-up the protocol is shaped for: the prompt and
  job messages are kept for it, and the room refuses them until then.

## Feature flag

`multiplayer` (default on): `--host`/`--join`, the ops room, mDNS discovery,
and the browser guest page. It is not an off switch today: `main.rs` and
`gen3d/{replay,generation_log,live}.rs` use `localgpt-world-sync` and
`net::web` outside the gate, and both come only with the feature.
