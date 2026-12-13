# localgpt-relay

Internet reach for LocalGPT collaborative rooms. A host behind NAT connects
out to the relay; browser guests open `<relay>/r/<code>/#t=<token>`. The
relay forwards WebSocket frames between them by room code and keeps no world
state, but it encrypts nothing, so whoever runs it can read its rooms.
`docs/gen/multiplayer.md` (Internet guests) is the reference.

## What it serves

- `POST /rooms`: a new room, `{code, host_secret}`.
- `GET /rooms/<code>/host?secret=…`: the host's one WebSocket.
- `GET /r/<code>/`: the join page; `/r/<code>` redirects there.
- `GET /r/<code>/session`: a guest's WebSocket.
- `GET /r/<code>/<file>`: one of the page's files, the fixed list
  `localgpt-world-export`'s `JOIN_PAGE_FILES` (the page's script, the viewer
  and the vendored three.js with its addons), as `text/javascript`.
- `GET /healthz`: `ok`.

Anything else is not found. A `<code>` must look like a room code (six of
the code's letters) for the page or its files to be served.

The page and its files are compiled in from `localgpt-world-export`, so a
relay serves the page of the commit it was built from. A change to the join
page or its script (`crates/world-export/js/session-client.js`) reaches
guests through a relay only once that relay is rebuilt and restarted.

## Build and run

The relay is one binary with no configuration file, no environment
variables of its own and no secrets: it takes the port as its only argument
(default 9911) and listens on every interface. `RUST_LOG` sets its log
filter (default `localgpt_relay=info`).

```bash
cargo build --release -p localgpt-relay     # target/release/localgpt-relay
localgpt-relay 9911                         # on a machine with a public address
```

Put a TLS terminator (any reverse proxy that passes WebSocket upgrades) in
front of it, so the link is `https://` and the sockets `wss://`; the page's
SHA-256 check of mesh files needs a secure page. Hosts then use
`localgpt-gen --host --relay https://<relay-host>`, or the relay field of
Share in the desktop app.

## Redeploying

Nothing in this repository deploys a relay: `cargo xtask deploy` publishes
the three websites only, no workflow builds or ships the relay, and the
crate is not published (`publish = false`). Whoever runs a relay redeploys
it by hand, on the machine (or image) it runs on:

1. check out the commit to deploy and build it:
   `cargo build --release -p localgpt-relay`;
2. replace the running binary with `target/release/localgpt-relay` and
   restart it with the same port (rooms are in memory, so a restart closes
   every open room; hosts register a new room when they reconnect);
3. check it: `curl -s https://<relay-host>/healthz` answers `ok`, and
   `curl -sI https://<relay-host>/r/AAAAAA/session-client.js` answers `200`
   with `text/javascript`.

What it needs is a login to that machine (or to wherever its image is built
and run) and the TLS terminator's own setup in front of it; the relay itself
holds no key or token.
