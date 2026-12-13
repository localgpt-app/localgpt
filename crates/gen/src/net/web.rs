//! Browser guests for hosted sessions (spec phases 1–3).
//!
//! A hosting Gen serves a join page and a WebSocket endpoint on the session
//! HTTP port (the same axum server as pairing and assets). A browser that
//! opens the invite link becomes a guest: it receives the world, sees every
//! later change as ops, shows up in presence, chats, and can prompt the
//! room's AI through the shared job queue.
//!
//! The room's state lives in a [`localgpt_world_sync::Authority`] (the
//! document, peers, revisions and jobs); this module is only the transport:
//! sockets on the session-HTTP thread, channels into Bevy, and a projection
//! that turns the live scene into ops (so every tool, the inspector and
//! undo/redo sync without per-tool instrumentation).

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use axum::extract::State;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use bevy::prelude::*;
use futures::{SinkExt, StreamExt};
use localgpt_world_agent::session;
use localgpt_world_sync as sync;
use localgpt_world_sync::{
    Authority, AuthorityEvent, ClientMsg, Limits, Outbound, PeerId, Recipients, Role, ServerMsg,
};
use localgpt_world_types as wt;
use tokio::sync::mpsc;

use crate::gen3d::audio::AudioEmitter;
use crate::gen3d::behaviors::EntityBehaviors;
use crate::gen3d::plugin::{SnapshotQueries, snapshot_entity};
use crate::gen3d::registry::{GenEntity, GenEntityType, GltfSource, NameRegistry, ParametricShape};

/// WebSocket endpoint path on the session HTTP server.
pub const SESSION_ROUTE: &str = "/session";

/// How often the live scene is projected into the document and diffed.
const PROJECTION_INTERVAL: Duration = Duration::from_millis(250);

/// Committed revisions between package snapshots (keyframes for seeking).
const SNAPSHOT_EVERY: u64 = 500;

/// Largest accepted WebSocket message (submit caps at 256 ops; the authority
/// rejects anything bigger at the document level anyway).
const MAX_WS_MESSAGE_BYTES: usize = 1024 * 1024;

/// Wrong PINs a session takes before it stops taking the PIN at all: six
/// digits can be guessed, and a connection costs nothing. The invite token
/// (128 bits) stays good, and a new session gets a new PIN.
const PIN_GUESSES: u32 = 5;

/// What a hello with the PIN is told once the session no longer takes it.
const PIN_LOCKED: &str = "the PIN is no longer taken: too many wrong ones";

// ---------------------------------------------------------------------------
// The bridge between the session-HTTP thread and Bevy
// ---------------------------------------------------------------------------

/// One frame to write to a connection's socket.
pub(crate) struct OutboundFrame {
    pub(crate) text: String,
    /// Close after sending (protocol errors).
    pub(crate) close: bool,
}

struct ConnTx {
    tx: mpsc::UnboundedSender<OutboundFrame>,
    /// Mesh-file chunks, bounded by the host
    /// ([`super::asset_serve::FILE_CHANNEL_FRAMES`]: a reader waits while
    /// it is full), and the writer sends any waiting room frame (ops,
    /// presence, a file's refusal) before the next chunk.
    assets: mpsc::Sender<OutboundFrame>,
    /// Came through `localgpt-relay`, where anyone with the room code can
    /// open one: it is let in by the invite token alone, never the PIN.
    via_relay: bool,
}

/// What one connection's writer sends: the room's frames first, then a
/// mesh-file chunk when none is waiting.
pub(crate) struct ConnFrames {
    pub(crate) frames: mpsc::UnboundedReceiver<OutboundFrame>,
    pub(crate) assets: Option<mpsc::Receiver<OutboundFrame>>,
}

impl ConnFrames {
    /// The next frame to write; `None` once the room has dropped the
    /// connection.
    pub(crate) async fn recv(&mut self) -> Option<OutboundFrame> {
        loop {
            let Some(assets) = self.assets.as_mut() else {
                return self.frames.recv().await;
            };
            tokio::select! {
                biased;
                frame = self.frames.recv() => return frame,
                chunk = assets.recv() => match chunk {
                    Some(chunk) => return Some(chunk),
                    None => self.assets = None,
                },
            }
        }
    }
}

/// A connection's two senders and its writer's end.
pub(crate) fn conn_channels() -> (
    mpsc::UnboundedSender<OutboundFrame>,
    mpsc::Sender<OutboundFrame>,
    ConnFrames,
) {
    let (tx, frames) = mpsc::unbounded_channel();
    let (assets_tx, assets) = mpsc::channel(super::asset_serve::FILE_CHANNEL_FRAMES);
    (
        tx,
        assets_tx,
        ConnFrames {
            frames,
            assets: Some(assets),
        },
    )
}

/// Events from socket tasks into Bevy.
pub enum InboundEvent {
    Connected { id: PeerId },
    Disconnected { id: PeerId },
    Message { id: PeerId, msg: ClientMsg },
}

/// Shared with the axum handlers on the session-HTTP thread. Cheap to clone.
#[derive(Clone)]
pub struct WebBridge {
    inbound: mpsc::UnboundedSender<InboundEvent>,
    conns: Arc<StdMutex<HashMap<PeerId, ConnTx>>>,
    next_conn: Arc<AtomicU64>,
    /// Invite-link bearer token; `None` for open sessions.
    token: Option<String>,
    /// Session name, for `/session-info`.
    session_name: String,
}

impl WebBridge {
    /// A bridge plus the receiver Bevy drains.
    pub fn new(
        token: Option<String>,
        session_name: &str,
    ) -> (Self, mpsc::UnboundedReceiver<InboundEvent>) {
        let (inbound, rx) = mpsc::unbounded_channel();
        (
            Self {
                inbound,
                conns: Arc::new(StdMutex::new(HashMap::new())),
                next_conn: Arc::new(AtomicU64::new(0)),
                token,
                session_name: session_name.to_string(),
            },
            rx,
        )
    }
}

impl WebBridge {
    /// Allocate a peer id for a connection arriving via the relay.
    pub(crate) fn alloc_peer_id(&self) -> PeerId {
        self.next_conn.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Register a relay guest's frame channel as a connection.
    pub(crate) fn insert_conn(
        &self,
        id: PeerId,
        tx: mpsc::UnboundedSender<OutboundFrame>,
        assets: mpsc::Sender<OutboundFrame>,
    ) {
        self.conns.lock().expect("conns lock poisoned").insert(
            id,
            ConnTx {
                tx,
                assets,
                via_relay: true,
            },
        );
    }

    /// Where the answers to a connection's mesh-file requests go.
    fn asset_conn(&self, id: PeerId) -> Option<super::asset_serve::Conn> {
        self.conns
            .lock()
            .expect("conns lock poisoned")
            .get(&id)
            .map(|conn| super::asset_serve::Conn {
                control: conn.tx.clone(),
                files: conn.assets.clone(),
            })
    }

    /// Whether a connection came through the relay.
    fn via_relay(&self, id: PeerId) -> bool {
        self.conns
            .lock()
            .expect("conns lock poisoned")
            .get(&id)
            .is_some_and(|conn| conn.via_relay)
    }

    /// Drop a relay guest's connection.
    pub(crate) fn remove_conn(&self, id: PeerId) {
        self.conns.lock().expect("conns lock poisoned").remove(&id);
    }

    /// Feed an inbound event (used by the relay adapter).
    pub(crate) fn send_inbound(
        &self,
        event: InboundEvent,
    ) -> Result<(), mpsc::error::SendError<InboundEvent>> {
        self.inbound.send(event)
    }
}

/// The room, as a Bevy resource. Inserted when a session starts with web
/// enabled; the systems below run only while it exists.
#[derive(Resource)]
pub struct WebRoom {
    pub authority: Authority,
    pub bridge: WebBridge,
    inbound_rx: StdMutex<mpsc::UnboundedReceiver<InboundEvent>>,
    projection_timer: Timer,
    warned_bad_projection: bool,
    /// The room's build history, appended on every committed batch.
    op_log: Option<OpLog>,
    /// The session's directory (the package), when its history persists.
    session_dir: Option<PathBuf>,
    /// The revision of the newest snapshot written for this session.
    last_snapshot_rev: u64,
    /// The score state as last recorded in the log.
    last_scores: BTreeMap<String, i32>,
    /// A replayed op log is waiting to be spawned into the scene.
    scene_rebuild_pending: bool,
    /// Browser guests join as editors (direct edits) instead of guests.
    pub web_edit: bool,
    /// The session PIN, when this isn't an open session. Native guests
    /// authenticate with it (browsers use the invite token).
    session_pin: Option<String>,
    /// Wrong PINs so far; at [`PIN_GUESSES`] the PIN is no longer taken.
    wrong_pins: u32,
    /// Where the host's mesh files are, first to last: where its own scene
    /// looks for a hash-named file (the workspace store, then every world
    /// loaded or saved), then the open world's `assets/`. Refreshed each
    /// frame.
    pub(crate) asset_dirs: Vec<PathBuf>,
    /// The file reads and transfers under way, and those waiting.
    pub(crate) files: super::asset_serve::FileServer,
}

/// A session that ends says where its log reached: `session.json`'s head is
/// otherwise refreshed only with a snapshot, every [`SNAPSHOT_EVERY`]
/// revisions, and a short session would read as empty in a list of them.
impl Drop for WebRoom {
    fn drop(&mut self) {
        // No file is read or sent for a room that has stopped.
        self.files.shutdown();
        if let Some(dir) = &self.session_dir
            && let Err(e) = session::refresh_meta(dir, self.authority.revision())
        {
            eprintln!("web session: session metadata unavailable ({e})");
        }
    }
}

impl WebRoom {
    pub fn new(
        session_name: &str,
        bridge: WebBridge,
        inbound_rx: mpsc::UnboundedReceiver<InboundEvent>,
        workspace: &std::path::Path,
        resume: Option<&str>,
        web_edit: bool,
        session_pin: Option<String>,
    ) -> Self {
        // Every guest is told files can be fetched: the room serves the
        // mesh files its document names to any peer it admitted.
        let mut authority = Authority::new(session_name, Limits::default());
        authority.set_asset_base(Some(super::asset_serve::ASSET_BASE));
        let mut room = Self {
            authority,
            bridge,
            inbound_rx: StdMutex::new(inbound_rx),
            projection_timer: Timer::new(PROJECTION_INTERVAL, TimerMode::Repeating),
            warned_bad_projection: false,
            op_log: None,
            session_dir: None,
            last_snapshot_rev: 0,
            last_scores: BTreeMap::new(),
            scene_rebuild_pending: false,
            web_edit,
            session_pin,
            wrong_pins: 0,
            asset_dirs: Vec::new(),
            files: Default::default(),
        };
        // History first: replay what a previous session left behind.
        if let Some(resume) = resume {
            let path = resolve_op_log_path(workspace, resume);
            room.replay_log(&path);
        }
        // The session is a package: a base world, metadata and snapshots
        // next to the log (docs/rfcs/multiplayer/session-package-format.md).
        // The package comes before the log, because opening the log creates
        // it, and a log on disk tells `ensure_package` the directory already
        // has history. Resuming its own package continues it; any other
        // session gets a folder of its own, since a second session under one
        // name would write its revisions after the first's and fold neither.
        let own = session_dir_path(workspace, session_name);
        let continuing = resume.is_some_and(|resume| resolve_op_log_path(workspace, resume) == own);
        let dir = if continuing {
            own
        } else {
            session::new_session_dir(workspace, session_name)
        };
        room.session_dir = Some(dir.clone());
        room.ensure_package();
        match OpLog::open(&dir.join(session::LOG_FILE)) {
            Ok(log) => room.op_log = Some(log),
            Err(e) => eprintln!("web session: op log unavailable ({e}) — history won't persist"),
        }
        room
    }

    /// Where this session's package is written.
    pub fn session_dir(&self) -> Option<&std::path::Path> {
        self.session_dir.as_deref()
    }

    /// The PIN has been guessed at too often to be taken any more.
    fn pin_locked(&self) -> bool {
        self.wrong_pins >= PIN_GUESSES
    }

    /// A hello with the PIN joins: the session has one and it isn't locked.
    fn pin_taken(&self) -> bool {
        self.session_pin.is_some() && !self.pin_locked()
    }

    /// Make the session directory a package: write the base and metadata
    /// when they're missing, then refresh the metadata's head revision.
    ///
    /// A fresh directory gets the current document as its base. A legacy
    /// directory (a log, no metadata) keeps its log and gets an empty base
    /// at revision 0 — exactly what those sessions folded from.
    fn ensure_package(&mut self) {
        let Some(dir) = self.session_dir.clone() else {
            return;
        };
        match localgpt_world_agent::session::read_meta(&dir) {
            Ok(meta) => {
                self.last_snapshot_rev = meta.base_revision;
            }
            Err(_) => {
                let fresh = !dir.join(localgpt_world_agent::session::LOG_FILE).exists();
                let base = if fresh {
                    self.authority.doc().to_manifest()
                } else {
                    // History exists; the base is what it started from.
                    wt::WorldManifest::new(self.authority.doc().name.clone())
                };
                let revision = if fresh { self.authority.revision() } else { 0 };
                match localgpt_world_agent::session::write_base(&dir, &base, "gen", None, revision)
                {
                    Ok(_) => {
                        self.last_snapshot_rev = revision;
                        eprintln!(
                            "web session: package base written at revision {revision} ({}), dir {}",
                            if fresh { "fresh" } else { "legacy log" },
                            dir.display()
                        );
                    }
                    Err(e) => {
                        eprintln!("web session: package base unavailable ({e}) — continuing")
                    }
                }
            }
        }
        if let Err(e) = localgpt_world_agent::session::refresh_meta(&dir, self.authority.revision())
        {
            eprintln!("web session: session metadata unavailable ({e})");
        }
    }

    /// Append one history op (a tool call, a state change) to the session
    /// log at the current revision. History never bumps the revision.
    fn record_history(&self, op: sync::SessionOp, author: &str) {
        let Some(log) = &self.op_log else { return };
        let _ = log.append(&sync::OpLogEntry {
            revision: self.authority.revision(),
            author: sync::Author {
                peer: None,
                name: author.into(),
                source: None,
            },
            ops: vec![op],
            timestamp_ms: now_ms(),
            id: None,
            parent: None,
            message: None,
        });
    }

    /// Replay a previous session into the authority: a `.world` archive,
    /// a package directory (base + log, folded by the reader), a legacy
    /// session directory (a log, no metadata), or a bare `ops.jsonl`.
    fn replay_log(&mut self, path: &std::path::Path) {
        // A .world archive: extract to a temp dir and read it as a package.
        if path.is_file() && path.extension().is_some_and(|e| e == "world") {
            match localgpt_world_agent::session::extract_zip(path) {
                Ok(temp) => self.replay_log(temp.path()),
                Err(e) => eprintln!("web session: {e} — starting fresh"),
            }
            return;
        }
        let mut path = path.to_path_buf();
        if path.is_dir() {
            match localgpt_world_agent::session::read_package(&path, None) {
                Ok(pkg) => {
                    let head = pkg
                        .entries
                        .last()
                        .map_or(pkg.base_revision, |e| e.revision.max(pkg.base_revision));
                    let entities = pkg.doc.len();
                    if pkg.skipped_lines > 0 {
                        eprintln!(
                            "web session: skipped {} unreadable log lines",
                            pkg.skipped_lines
                        );
                    }
                    self.authority.load_base(pkg.doc, head);
                    self.scene_rebuild_pending = true;
                    eprintln!(
                        "web session: resumed package {} — base revision {}, head revision {}, {} entities",
                        path.display(),
                        pkg.base_revision,
                        head,
                        entities
                    );
                    return;
                }
                Err(localgpt_world_agent::session::PackageError::MissingMeta) => {
                    // A legacy session directory: a log, no metadata. Read
                    // the log directly, the way the room always did.
                    path = path.join(localgpt_world_agent::session::LOG_FILE);
                }
                Err(e) => eprintln!(
                    "web session: package at {} unreadable ({e}) — starting fresh",
                    path.display()
                ),
            }
            if path.is_dir() {
                return;
            }
        }
        let Ok(content) = std::fs::read_to_string(&path) else {
            eprintln!(
                "web session: no op log at {} — starting fresh",
                path.display()
            );
            return;
        };
        let mut applied = 0usize;
        for (n, line) in content.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            match sync::decode_line(line) {
                Ok(entry) => {
                    if let Err(e) = self.authority.apply_replay(&entry.edit_ops()) {
                        eprintln!(
                            "web session: op log line {} no longer applies ({e}) — replay stops here",
                            n + 1
                        );
                        break;
                    }
                    applied += 1;
                }
                Err(e) => eprintln!("web session: skipping unreadable log line {}: {e}", n + 1),
            }
        }
        if applied > 0 {
            self.scene_rebuild_pending = true;
            eprintln!(
                "web session: restored {} batches from {} — revision {}, {} entities",
                applied,
                path.display(),
                self.authority.revision(),
                self.authority.doc().len()
            );
        }
    }
}

/// Ops committed by the authority that the scene hasn't seen yet — undo,
/// guest edits. The projection covers scene→doc; this queue covers doc→scene.
#[derive(Resource, Default)]
pub struct PendingSceneOps(Vec<wt::EditOp>);

/// The room's op log: `<workspace>/sessions/<slug>/ops.jsonl`, one JSON
/// entry per committed batch (spec phase 5).
struct OpLog {
    file: std::fs::File,
}

impl OpLog {
    fn open(path: &std::path::Path) -> std::io::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        Ok(Self { file })
    }

    fn append(&self, entry: &sync::OpLogEntry) -> std::io::Result<()> {
        use std::io::Write as _;
        let mut line = sync::encode_line(entry)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        line.push('\n');
        (&self.file).write_all(line.as_bytes())
    }
}

/// Where a session's package lives (`world-agent::session`, which the
/// command line and the desktop app read sessions by too).
fn session_dir_path(workspace: &std::path::Path, session_name: &str) -> std::path::PathBuf {
    session::session_dir(workspace, session_name)
}

/// Resolve `--resume` / `--replay`: a session name (its standard directory),
/// a package directory, or an explicit path to an `ops.jsonl`.
pub fn resolve_op_log_path(workspace: &std::path::Path, resume: &str) -> std::path::PathBuf {
    session::resolve(workspace, resume)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// A fresh invite token (128 bits, hex). The join page carries it in the
/// URL fragment, which browsers never send in the HTTP request.
pub fn generate_web_token() -> String {
    let bytes: [u8; 16] = rand::random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The host's primary LAN address, for printing the invite link. (The
/// connect trick picks the right interface without sending traffic.)
pub fn primary_lan_ip() -> Option<Ipv4Addr> {
    let sock = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    sock.connect((Ipv4Addr::new(8, 8, 8, 8), 80)).ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(v4) => Some(v4),
        IpAddr::V6(_) => None,
    }
}

// ---------------------------------------------------------------------------
// HTTP routes (join page, static JS, the WebSocket endpoint)
// ---------------------------------------------------------------------------

/// The web routes, merged into the session HTTP server.
/// The join page at `/` and the files it loads beside it
/// (`JOIN_PAGE_FILES`, the set the relay serves under a room), so the
/// page works with no internet.
pub fn web_router(bridge: WebBridge) -> axum::Router {
    use localgpt_world_export::html::{JOIN_PAGE_FILES, JS_CONTENT_TYPE};
    let mut router = axum::Router::new()
        .route("/", get(join_page))
        .route("/session-info", get(session_info));
    for (path, body) in JOIN_PAGE_FILES {
        router = router.route(
            &format!("/{path}"),
            get(move || async move { ([(header::CONTENT_TYPE, JS_CONTENT_TYPE)], body) }),
        );
    }
    router
        .route(SESSION_ROUTE, get(session_ws))
        .with_state(bridge)
}

/// The session's HTTP server, on a thread of its own. Dropping it stops the
/// server: the listener closes, and every guest's socket with it.
pub struct SessionHttp {
    /// Its other end ends the server when this one goes.
    _stop: tokio::sync::oneshot::Sender<()>,
}

/// Serve the session's HTTP routes on `addr` from a background thread until
/// the handle is dropped. Binds synchronously so the caller learns about
/// port conflicts.
pub fn spawn_session_http(
    router: axum::Router,
    addr: std::net::SocketAddr,
) -> std::io::Result<SessionHttp> {
    use std::future::IntoFuture as _;

    let listener = std::net::TcpListener::bind(addr)?;
    listener.set_nonblocking(true)?;
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    std::thread::Builder::new()
        .name("gen-session-http".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    eprintln!("Session HTTP runtime failed: {e}");
                    return;
                }
            };
            rt.block_on(async move {
                let Ok(listener) = tokio::net::TcpListener::from_std(listener) else {
                    return;
                };
                tokio::select! {
                    served = axum::serve(listener, router).into_future() => {
                        if let Err(e) = served {
                            eprintln!("Session HTTP server stopped: {e}");
                        }
                    }
                    // The session ended. Returning drops the runtime, and
                    // with it the guests' sockets.
                    _ = stopped => {}
                }
            });
        })?;
    Ok(SessionHttp { _stop: stop })
}

async fn join_page() -> impl IntoResponse {
    Html(localgpt_world_export::html::SESSION_JOIN_PAGE_HTML)
}

/// What a joiner needs to know before saying hello (protocol version,
/// session name, whether a secret is required).
async fn session_info(State(bridge): State<WebBridge>) -> impl IntoResponse {
    axum::Json(serde_json::json!({
        "protocol": sync::PROTOCOL_VERSION,
        "name": bridge.session_name,
        "secret_required": bridge.token.is_some(),
    }))
}

async fn session_ws(
    ws: WebSocketUpgrade,
    State(bridge): State<WebBridge>,
    headers: HeaderMap,
) -> Response {
    // Refuse cross-origin browser sockets: a page must come from this host's
    // own join page (or not be a browser at all), so a malicious site can't
    // drive a LAN session from a visitor's browser.
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        let origin_authority = origin
            .split("://")
            .nth(1)
            .unwrap_or(origin)
            .trim_end_matches('/');
        let host = headers
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if origin_authority != host {
            return (StatusCode::FORBIDDEN, "cross-origin sessions are refused").into_response();
        }
    }
    ws.max_message_size(MAX_WS_MESSAGE_BYTES)
        .on_upgrade(move |socket| handle_conn(socket, bridge))
}

async fn handle_conn(socket: WebSocket, bridge: WebBridge) {
    let id = bridge.next_conn.fetch_add(1, Ordering::Relaxed) + 1;
    let (tx, assets, mut rx) = conn_channels();
    bridge.conns.lock().expect("conns lock poisoned").insert(
        id,
        ConnTx {
            tx: tx.clone(),
            assets,
            via_relay: false,
        },
    );
    let _ = bridge.inbound.send(InboundEvent::Connected { id });

    let (mut sink, mut stream) = socket.split();
    let writer = tokio::spawn(async move {
        while let Some(frame) = rx.recv().await {
            let close = frame.close;
            if sink.send(WsMessage::Text(frame.text.into())).await.is_err() {
                break;
            }
            if close {
                let _ = sink.close().await;
                break;
            }
        }
    });

    while let Some(Ok(msg)) = stream.next().await {
        match msg {
            WsMessage::Text(text) => match serde_json::from_str::<ClientMsg>(&text) {
                Ok(msg) => {
                    let _ = bridge.inbound.send(InboundEvent::Message { id, msg });
                }
                Err(e) => {
                    let frame = OutboundFrame {
                        text: serde_json::to_string(&ServerMsg::Error {
                            reason: format!("bad message: {e}"),
                        })
                        .unwrap_or_default(),
                        close: true,
                    };
                    let _ = tx.send(frame);
                    break;
                }
            },
            WsMessage::Close(_) => break,
            _ => {}
        }
    }

    bridge
        .conns
        .lock()
        .expect("conns lock poisoned")
        .remove(&id);
    let _ = bridge.inbound.send(InboundEvent::Disconnected { id });
    writer.abort();
}

// ---------------------------------------------------------------------------
// Delivery: authority outbound messages → sockets
// ---------------------------------------------------------------------------

/// Send everything the authority produced. `Error` frames close the socket
/// after delivery.
pub(crate) fn deliver(room: &WebRoom, out: Vec<Outbound>) {
    if out.is_empty() {
        return;
    }
    let conns = room.bridge.conns.lock().expect("conns lock poisoned");
    for o in out {
        // Every committed batch lands in the op log — the room's history.
        if let ServerMsg::Ops {
            revision,
            author,
            ops,
            ..
        } = &o.msg
            && let Some(log) = &room.op_log
        {
            let _ = log.append(&sync::OpLogEntry {
                revision: *revision,
                author: author.clone(),
                ops: ops
                    .iter()
                    .cloned()
                    .map(|op| sync::SessionOp::Edit(Box::new(op)))
                    .collect(),
                timestamp_ms: now_ms(),
                id: None,
                parent: None,
                message: None,
            });
        }
        let close = matches!(o.msg, ServerMsg::Error { .. });
        let Ok(text) = serde_json::to_string(&o.msg) else {
            continue;
        };
        let targets: Vec<PeerId> = match o.to {
            Recipients::All => room.authority.peers().map(|p| p.id).collect(),
            Recipients::AllExcept(skip) => room
                .authority
                .peers()
                .map(|p| p.id)
                .filter(|p| *p != skip)
                .collect(),
            Recipients::One(id) => vec![id],
        };
        for id in targets {
            if let Some(conn) = conns.get(&id) {
                let _ = conn.tx.send(OutboundFrame {
                    text: text.clone(),
                    close,
                });
            }
        }
    }
}

/// A peer the room admitted asks for a mesh file. The name is checked, and
/// the document asked whether it names that file, before anything on disk
/// is looked at; then the file server reads the file (from where the
/// host's scene finds hash-named files, by the digest alone) and sends it,
/// paced by the guest's acknowledgements. Every refusal names the digest
/// asked for, or nothing when what was asked for is not one, and the
/// guest's number for the ask.
fn fetch_asset(room: &WebRoom, id: PeerId, sha256: String, req: u32) {
    use super::asset_serve::unavailable;
    let refuse = |reason: &str, retry: bool| {
        deliver(
            room,
            vec![Outbound {
                to: Recipients::One(id),
                msg: unavailable(&sha256, req, reason, retry),
            }],
        );
    };
    if !sync::assets::is_digest(&sha256) {
        return refuse("not a digest", false);
    }
    if !sync::assets::references_mesh_file(room.authority.doc(), &sha256) {
        return refuse("not in this session", false);
    }
    let Some(conn) = room.bridge.asset_conn(id) else {
        return;
    };
    if let Err(refusal) = room
        .files
        .request(id, &sha256, req, room.asset_dirs.clone(), conn)
    {
        refuse(refusal.reason, refusal.retry);
    }
}

fn error_to(id: PeerId, reason: impl Into<String>) -> Vec<Outbound> {
    vec![Outbound {
        to: Recipients::One(id),
        msg: ServerMsg::Error {
            reason: reason.into(),
        },
    }]
}

// ---------------------------------------------------------------------------
// Bevy systems
// ---------------------------------------------------------------------------

/// Drain socket events: joins, leaves, and client messages.
pub(crate) fn web_drain_inbound(
    mut room: ResMut<WebRoom>,
    mut pending: ResMut<PendingSceneOps>,
    gltf: Option<Res<crate::gen3d::plugin::PendingGltfLoads>>,
    current_world: Option<Res<crate::gen3d::plugin::CurrentWorld>>,
    live: Option<Res<crate::gen3d::live::Live>>,
) {
    let dirs = asset_dirs(
        gltf.as_deref().into_iter().flat_map(|g| g.mesh_dirs()),
        live.as_deref()
            .map(|l| l.package_dir())
            .or(current_world.as_deref().and_then(|w| w.path.as_deref())),
    );
    if room.asset_dirs != dirs {
        room.asset_dirs = dirs;
    }
    room.files.note_queued(std::time::Instant::now());
    let events: Vec<InboundEvent> = {
        let Ok(mut rx) = room.inbound_rx.lock() else {
            return;
        };
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    };
    for event in events {
        match event {
            InboundEvent::Connected { .. } => {}
            InboundEvent::Disconnected { id } => {
                room.files.forget(id);
                let out = room.authority.leave(id);
                deliver(&room, out);
            }
            InboundEvent::Message { id, msg } => {
                handle_client_msg(&mut room, &mut pending, id, msg)
            }
        }
    }
}

/// Where the host's mesh files are: where its scene looks for a hash-named
/// file (the store, then every world loaded or saved), then the open
/// world's (or live package's) `assets/`, each once. Only a digest's own
/// name is ever looked up in them.
fn asset_dirs<'a>(
    scene: impl Iterator<Item = &'a std::path::Path>,
    world: Option<&std::path::Path>,
) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for dir in scene
        .map(std::path::Path::to_path_buf)
        .chain(world.map(|w| w.join(localgpt_world_agent::live::ASSETS)))
    {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// Record the session's non-edit history: the model's tool calls, host
/// state changes, and package snapshots when the revisions pile up.
/// History entries carry the current revision; they never bump it.
pub(crate) fn web_session_history(
    mut room: ResMut<WebRoom>,
    mut generation_log: ResMut<crate::gen3d::generation_log::GenerationLog>,
    score: Res<crate::interaction::ScoreBoard>,
) {
    for record in generation_log.take_session_records() {
        room.record_history(sync::SessionOp::Tool(record), "llm");
    }

    let changed: BTreeMap<String, serde_json::Value> = score
        .scores
        .iter()
        .filter(|(k, v)| room.last_scores.get(*k) != Some(v))
        .map(|(k, v)| (k.clone(), serde_json::json!(v)))
        .collect();
    if !changed.is_empty() {
        room.last_scores = score.scores.iter().map(|(k, v)| (k.clone(), *v)).collect();
        room.record_history(
            sync::SessionOp::State(sync::StateRecord { state: changed }),
            "host",
        );
    }

    let revision = room.authority.revision();
    if revision >= room.last_snapshot_rev + SNAPSHOT_EVERY {
        let Some(dir) = room.session_dir.clone() else {
            return;
        };
        let manifest = room.authority.doc().to_manifest();
        match localgpt_world_agent::session::write_snapshot(&dir, revision, &manifest) {
            Ok(()) => {
                room.last_snapshot_rev = revision;
                if let Err(e) = localgpt_world_agent::session::refresh_meta(&dir, revision) {
                    eprintln!("web session: session metadata unavailable ({e})");
                }
            }
            Err(e) => eprintln!("web session: snapshot unavailable ({e})"),
        }
    }
}

fn handle_client_msg(
    room: &mut WebRoom,
    pending: &mut PendingSceneOps,
    id: PeerId,
    msg: ClientMsg,
) {
    match msg {
        ClientMsg::Hello {
            protocol,
            name,
            token,
            client,
        } => {
            if room.authority.peer(id).is_some() {
                return;
            }
            if protocol != sync::PROTOCOL_VERSION {
                deliver(
                    room,
                    error_to(
                        id,
                        format!(
                            "protocol {protocol} not supported (this session speaks {})",
                            sync::PROTOCOL_VERSION
                        ),
                    ),
                );
                return;
            }
            // Two bearer secrets open the room: the invite token (browser
            // links) and the session PIN (native --join). Both arrive in
            // the clear, on a LAN and through a relay, which reads them.
            // A connection through the relay is anyone's with the room
            // code, so it is let in by the 128-bit token alone, never the
            // six-digit PIN; and after a few wrong PINs the session stops
            // taking the PIN, so it can't be guessed on a LAN either. A
            // refused hello closes the connection, a relayed one included.
            let presented = token.as_deref().unwrap_or("");
            let via_relay = room.bridge.via_relay(id);
            let ok = match (&room.bridge.token, &room.session_pin) {
                (None, None) => true,
                (t, p) => {
                    t.as_deref() == Some(presented)
                        || (!via_relay && room.pin_taken() && p.as_deref() == Some(presented))
                }
            };
            if !ok {
                let pin_shaped =
                    presented.len() == 6 && presented.bytes().all(|b| b.is_ascii_digit());
                if !via_relay && pin_shaped && room.pin_taken() {
                    room.wrong_pins += 1;
                    if room.pin_locked() {
                        eprintln!(
                            "web session: {PIN_GUESSES} wrong PINs — the PIN is no longer taken \
                             (the invite link still is; a new session gets a new PIN)"
                        );
                    }
                }
                let reason = if via_relay {
                    "bad invite token"
                } else if pin_shaped && room.pin_locked() {
                    PIN_LOCKED
                } else {
                    "bad invite token or PIN"
                };
                deliver(room, error_to(id, reason));
                return;
            }
            let role = if room.web_edit {
                Role::Editor
            } else {
                Role::Guest
            };
            let out = room.authority.join(id, &name, role, client);
            deliver(room, out);
        }
        _ if room.authority.peer(id).is_none() => {
            deliver(room, error_to(id, "say hello first"));
        }
        ClientMsg::Presence(presence) => {
            let out = room.authority.presence(id, presence);
            deliver(room, out);
        }
        ClientMsg::Chat { text } => {
            let out = room.authority.chat(id, &text);
            deliver(room, out);
        }
        ClientMsg::Prompt {
            request_id,
            text,
            anchor,
        } => {
            // No model runs for the room, so a prompt is taken by the
            // authority (every peer sees it queued, as the protocol says)
            // and failed at once with the reason. A guest edits the world
            // through ops; an agent through the world's API.
            let (out, event) = room.authority.prompt(id, &request_id, &text, anchor);
            deliver(room, out);
            if let Some(AuthorityEvent::PromptAccepted { job_id, .. }) = event {
                let out = room.authority.job_finished(
                    job_id,
                    Some(
                        "this room runs no AI: edit the world directly, or with an agent \
                         through the world's API"
                            .to_string(),
                    ),
                );
                deliver(room, out);
            }
        }
        ClientMsg::Submit {
            client_seq,
            expected_revision,
            ops,
        } => {
            let out = room
                .authority
                .submit(id, client_seq, expected_revision, ops);
            queue_committed(&out, pending);
            deliver(room, out);
        }
        ClientMsg::Resync => {
            let out = room.authority.resync(id);
            deliver(room, out);
        }
        ClientMsg::Undo => {
            let out = room.authority.undo(id);
            queue_committed(&out, pending);
            deliver(room, out);
        }
        ClientMsg::FetchAsset { sha256, req } => fetch_asset(room, id, sha256, req),
        ClientMsg::AssetAck {
            sha256,
            req,
            received,
        } => room.files.ack(id, &sha256, req, received),
        ClientMsg::AssetCancel { sha256, req } => room.files.cancel(id, &sha256, req),
        ClientMsg::Ping { t } => {
            deliver(
                room,
                vec![Outbound {
                    to: Recipients::One(id),
                    msg: ServerMsg::Pong { t },
                }],
            );
        }
    }
}

/// Ops that committed through the authority must also land in the scene,
/// or the next projection would restore the pre-commit state.
fn queue_committed(out: &[Outbound], pending: &mut PendingSceneOps) {
    for o in out {
        if let ServerMsg::Ops { ops, .. } = &o.msg {
            pending.0.extend(ops.iter().cloned());
        }
    }
}

/// Apply queued authority ops to the scene, and rebuild the scene after an
/// op-log replay.
pub(crate) fn web_apply_scene_ops(
    mut pending: ResMut<PendingSceneOps>,
    mut room: ResMut<WebRoom>,
    mut applier: crate::gen3d::ops_apply::OpsApplier,
) {
    if room.scene_rebuild_pending {
        room.scene_rebuild_pending = false;
        let entities: Vec<wt::WorldEntity> = room.authority.doc().entities().cloned().collect();
        if !entities.is_empty() {
            applier.rebuild_scene(&entities);
            eprintln!(
                "web session: rebuilt {} entities from the op log",
                entities.len()
            );
        }
        if let Some(env) = room.authority.doc().environment.clone() {
            applier.apply_ops(&[wt::EditOp::SetEnvironment { env }]);
        }
    }
    if pending.0.is_empty() {
        return;
    }
    let ops = std::mem::take(&mut pending.0);
    applier.apply_ops(&ops);
}

/// Read-only ECS access for projecting the scene into world-types.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct ProjectionQueries<'w, 's> {
    transforms: Query<'w, 's, &'static Transform>,
    parametric_shapes: Query<'w, 's, &'static ParametricShape>,
    material_handles: Query<'w, 's, &'static MeshMaterial3d<StandardMaterial>>,
    materials: Res<'w, Assets<StandardMaterial>>,
    visibility_query: Query<'w, 's, &'static Visibility>,
    directional_lights: Query<'w, 's, &'static DirectionalLight>,
    point_lights: Query<'w, 's, &'static PointLight>,
    spot_lights: Query<'w, 's, &'static SpotLight>,
    behaviors_query: Query<'w, 's, &'static EntityBehaviors>,
    audio_emitters: Query<'w, 's, &'static AudioEmitter>,
    parent_query: Query<'w, 's, &'static ChildOf>,
    gltf_sources: Query<'w, 's, &'static GltfSource>,
    gen_entities: Query<'w, 's, &'static GenEntity>,
    registry: Res<'w, NameRegistry>,
}

/// Project the live scene into the document and broadcast the diff as ops.
///
/// Entities with behaviors are projected at their *base* transform (their
/// animation runs on every client from the shared behavior definitions), so
/// a spinning windmill doesn't generate 4 ops per second. Rotation can't be
/// recovered from behavior state, so behavior entities keep the document's
/// rotation.
#[allow(clippy::too_many_arguments)]
pub(crate) fn web_projection_sync(
    time: Res<Time>,
    mut room: ResMut<WebRoom>,
    clear_color: Option<Res<ClearColor>>,
    ambient_light: Option<Res<GlobalAmbientLight>>,
    params: ProjectionQueries,
) {
    if !room.projection_timer.tick(time.delta()).just_finished() {
        return;
    }
    let ProjectionQueries {
        transforms,
        parametric_shapes,
        material_handles,
        materials,
        visibility_query,
        directional_lights,
        point_lights,
        spot_lights,
        behaviors_query,
        audio_emitters,
        parent_query,
        gltf_sources,
        gen_entities,
        registry,
    } = params;
    let sq = SnapshotQueries {
        transforms: &transforms,
        parametric_shapes: &parametric_shapes,
        material_handles: &material_handles,
        materials: &materials,
        visibility_query: &visibility_query,
        directional_lights: &directional_lights,
        point_lights: &point_lights,
        spot_lights: &spot_lights,
        behaviors_query,
        audio_emitters: &audio_emitters,
        parent_query: &parent_query,
        gltf_sources: &gltf_sources,
        material_textures: None,
        authored: None,
        npc_behaviors: None,
        registry: &registry,
    };

    let mut projection = Vec::new();
    for (name, bevy_entity) in registry.all_names() {
        let Ok(gen_ent) = gen_entities.get(bevy_entity) else {
            continue;
        };
        if gen_ent.entity_type == GenEntityType::Camera {
            continue;
        }
        let mut we = snapshot_entity(name, bevy_entity, gen_ent.world_id, &sq);
        if let Ok(eb) = sq.behaviors_query.get(bevy_entity)
            && let Some(base) = eb.behaviors.first()
        {
            we.transform.position = base.base_position.to_array();
            we.transform.scale = base.base_scale.to_array();
            if let Some(old) = room.authority.doc().get(we.id.0) {
                we.transform.rotation_degrees = old.transform.rotation_degrees;
            }
        }
        projection.push(we);
    }

    // Background and ambient light come from the live render resources
    // (the same sources gen_save_world reads); fog isn't captured anywhere
    // live, so keep whatever the document already has.
    let doc_env = room.authority.doc().environment.clone();
    let env = wt::EnvironmentDef {
        background_color: clear_color.as_ref().map(|c| {
            let srgba = c.0.to_srgba();
            [srgba.red, srgba.green, srgba.blue, srgba.alpha]
        }),
        ambient_intensity: ambient_light.as_ref().map(|a| a.brightness),
        ambient_color: ambient_light.as_ref().map(|a| {
            let srgba = a.color.to_srgba();
            [srgba.red, srgba.green, srgba.blue, srgba.alpha]
        }),
        fog_density: doc_env.as_ref().and_then(|e| e.fog_density),
        fog_color: doc_env.and_then(|e| e.fog_color),

        extra: ::std::collections::BTreeMap::new(),
    };

    let ops = sync::diff_scene(room.authority.doc(), &projection, Some(&env));
    if ops.is_empty() {
        return;
    }
    match room.authority.record_local_ops("host", ops) {
        Ok(out) => deliver(&room, out),
        Err(e) => {
            // A projection should always apply; if one doesn't, skip this
            // cycle rather than corrupt the room (the next diff retries).
            if !room.warned_bad_projection {
                room.warned_bad_projection = true;
                tracing::warn!("web sync: projection didn't apply ({e}); will keep retrying");
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The join page
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Stopping a share from the desktop app drops this handle: the port is
    /// free again, for the next share.
    #[test]
    fn dropping_the_session_http_handle_stops_the_server() {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let http = spawn_session_http(axum::Router::new(), addr).unwrap();
        std::net::TcpStream::connect(addr).expect("it serves");

        drop(http);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::net::TcpStream::connect(addr).is_ok() {
            assert!(std::time::Instant::now() < deadline, "still serving");
            std::thread::sleep(Duration::from_millis(20));
        }
        // Free for the next session.
        drop(std::net::TcpListener::bind(addr).expect("the port is free again"));
    }

    /// A room frame waiting goes out before any file chunk waiting, every
    /// time (a fair pick between the two would lose one of these 64 rounds
    /// all but surely), and the file channel holds no more than a window.
    #[test]
    fn room_frames_go_before_file_chunks() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async {
            let frame = |text: &str| OutboundFrame {
                text: text.into(),
                close: false,
            };
            for round in 0..64 {
                let (tx, assets, mut frames) = conn_channels();
                for _ in 0..super::super::asset_serve::FILE_CHANNEL_FRAMES {
                    assets.try_send(frame("chunk")).unwrap();
                }
                assert!(
                    assets.try_send(frame("one too many")).is_err(),
                    "the channel holds its two windows and no more"
                );
                tx.send(frame("ops")).unwrap();
                let got = tokio::time::timeout(Duration::from_secs(5), frames.recv())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(got.text, "ops", "round {round}");
            }
        });
    }

    #[test]
    fn tokens_are_128_bits_of_hex() {
        let token = generate_web_token();
        assert_eq!(token.len(), 32);
        assert!(token.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(token, generate_web_token());
    }

    #[test]
    fn bridge_carries_events_and_frames() {
        let (bridge, mut rx) = WebBridge::new(Some("tok".into()), "test");
        let (tx, assets, _frames) = conn_channels();
        let id = 7;
        bridge.conns.lock().unwrap().insert(
            id,
            ConnTx {
                tx,
                assets,
                via_relay: false,
            },
        );
        bridge
            .inbound
            .send(InboundEvent::Message {
                id,
                msg: ClientMsg::Ping { t: 1.0 },
            })
            .unwrap();
        match rx.try_recv().unwrap() {
            InboundEvent::Message { id: got, .. } => assert_eq!(got, 7),
            _ => panic!("expected message"),
        }
        // The connection's frame channel is reachable from the bridge.
        assert!(bridge.conns.lock().unwrap().contains_key(&id));
    }

    /// A guest's browser on the host's own link gets the join page at `/`
    /// and every file a browser asks for to load it, as JavaScript, from
    /// the same table the relay serves under a room.
    #[test]
    fn a_hosts_link_serves_the_join_page_and_everything_it_loads() {
        use localgpt_world_export::html::{JOIN_PAGE_FILES, join_page_requests};
        let (bridge, _rx) = WebBridge::new(Some("tok".into()), "test");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                axum::serve(listener, web_router(bridge)).await.unwrap();
            });
            let client = reqwest::Client::new();
            let get = |path: String| {
                let client = client.clone();
                async move {
                    let response = tokio::time::timeout(
                        std::time::Duration::from_secs(5),
                        client.get(format!("http://{addr}{path}")).send(),
                    )
                    .await
                    .expect("an answer in time")
                    .unwrap();
                    let status = response.status().as_u16();
                    let content_type = response
                        .headers()
                        .get("content-type")
                        .map(|v| v.to_str().unwrap().to_string())
                        .unwrap_or_default();
                    (status, content_type, response.text().await.unwrap())
                }
            };
            let (status, content_type, body) = get("/".into()).await;
            assert_eq!(status, 200);
            assert!(content_type.starts_with("text/html"), "{content_type}");
            assert_eq!(body, localgpt_world_export::html::SESSION_JOIN_PAGE_HTML);
            let asked = join_page_requests("/");
            assert_eq!(asked.len(), JOIN_PAGE_FILES.len(), "{asked:?}");
            for url in asked {
                let (status, content_type, body) = get(url.clone()).await;
                assert_eq!(status, 200, "{url}");
                assert_eq!(content_type, "text/javascript; charset=utf-8", "{url}");
                assert!(
                    JOIN_PAGE_FILES
                        .iter()
                        .any(|(path, file)| url == format!("/{path}") && body == *file),
                    "{url}"
                );
            }
            server.abort();
        });
    }

    /// A PIN session with the invite token `tok`, its package in `workspace`.
    fn pin_room(pin: &str, workspace: &std::path::Path) -> WebRoom {
        let (bridge, rx) = WebBridge::new(Some("tok".into()), "test");
        WebRoom::new("test", bridge, rx, workspace, None, false, Some(pin.into()))
    }

    /// A connection to the room: its peer id and the frames sent to it.
    fn connect(
        room: &WebRoom,
        via_relay: bool,
    ) -> (PeerId, mpsc::UnboundedReceiver<OutboundFrame>) {
        let (id, rx, _assets) = connect_with_files(room, via_relay);
        (id, rx)
    }

    /// A connection, with the channel its mesh-file chunks arrive on.
    fn connect_with_files(
        room: &WebRoom,
        via_relay: bool,
    ) -> (
        PeerId,
        mpsc::UnboundedReceiver<OutboundFrame>,
        mpsc::Receiver<OutboundFrame>,
    ) {
        let id = room.bridge.alloc_peer_id();
        let (tx, rx) = mpsc::unbounded_channel();
        let (assets, assets_rx) = mpsc::channel(super::super::asset_serve::FILE_CHANNEL_FRAMES);
        room.bridge.conns.lock().unwrap().insert(
            id,
            ConnTx {
                tx,
                assets,
                via_relay,
            },
        );
        (id, rx, assets_rx)
    }

    /// The next message on a channel, waiting up to five seconds.
    fn next_msg(rx: &mut mpsc::Receiver<OutboundFrame>) -> ServerMsg {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match rx.try_recv() {
                Ok(frame) => return serde_json::from_str(&frame.text).unwrap(),
                Err(mpsc::error::TryRecvError::Empty) => {
                    assert!(std::time::Instant::now() < deadline, "timed out");
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => panic!("channel closed ({e})"),
            }
        }
    }

    /// Every message waiting on a room channel.
    fn drain(rx: &mut mpsc::UnboundedReceiver<OutboundFrame>) -> Vec<ServerMsg> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .map(|f| serde_json::from_str(&f.text).unwrap())
            .collect()
    }

    /// A room whose document names `bytes` as a mesh file, stored in a
    /// folder of the host's; and a guest admitted to it.
    fn room_with_file(
        workspace: &std::path::Path,
        store: &std::path::Path,
        bytes: &[u8],
    ) -> (
        WebRoom,
        String,
        PeerId,
        mpsc::UnboundedReceiver<OutboundFrame>,
        mpsc::Receiver<OutboundFrame>,
    ) {
        let mut room = pin_room("482913", workspace);
        let digest = crate::gen3d::mesh_file::sha256_hex(bytes);
        std::fs::write(store.join(format!("{digest}.glb")), bytes).unwrap();
        room.asset_dirs = vec![store.to_path_buf()];
        let mut e = wt::WorldEntity::new(1, "terrain");
        let mut mesh = wt::MeshAssetRef::new(format!("{digest}.glb"));
        mesh.sha256 = Some(digest.clone());
        e.mesh_asset = Some(mesh);
        room.authority
            .record_local_ops("host", vec![wt::EditOp::spawn(e)])
            .unwrap();
        let (id, mut rx, assets) = connect_with_files(&room, false);
        let mut pending = PendingSceneOps::default();
        handle_client_msg(&mut room, &mut pending, id, hello("tok"));
        assert!(room.authority.peer(id).is_some());
        drain(&mut rx);
        (room, digest, id, rx, assets)
    }

    fn fetch(room: &mut WebRoom, id: PeerId, name: &str) {
        let mut pending = PendingSceneOps::default();
        handle_client_msg(
            room,
            &mut pending,
            id,
            ClientMsg::FetchAsset {
                sha256: name.into(),
                req: 1,
            },
        );
    }

    #[test]
    fn a_guests_welcome_carries_the_asset_base_and_nothing_saves_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut room = pin_room("482913", dir.path());
        let mut pending = PendingSceneOps::default();
        let (id, mut rx) = connect(&room, false);
        handle_client_msg(
            &mut room,
            &mut pending,
            id,
            ClientMsg::Hello {
                protocol: sync::PROTOCOL_VERSION,
                name: "browser".into(),
                token: Some("tok".into()),
                client: sync::ClientKind::Web,
            },
        );
        let welcome = drain(&mut rx)
            .into_iter()
            .find_map(|m| match m {
                ServerMsg::Welcome { asset_base, .. } => Some(asset_base),
                _ => None,
            })
            .expect("a welcome");
        let base = welcome.expect("an asset base");
        assert_eq!(base, super::super::asset_serve::ASSET_BASE);
        assert!(base.ends_with('/'));
        // An edit lands in the log; the base is in no file of the package.
        room.authority
            .record_local_ops(
                "host",
                vec![wt::EditOp::spawn(wt::WorldEntity::new(1, "tower"))],
            )
            .map(|out| deliver(&room, out))
            .unwrap();
        let package = room.session_dir().unwrap().to_path_buf();
        drop(room);
        // Every file in the package, at any depth (snapshots too).
        let mut files = 0;
        let mut dirs = vec![package];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                } else {
                    files += 1;
                    let bytes = std::fs::read(&path).unwrap();
                    assert!(
                        !String::from_utf8_lossy(&bytes).contains("session-asset"),
                        "{} holds the asset base",
                        path.display()
                    );
                }
            }
        }
        assert!(files >= 3, "the package was written ({files} files)");
    }

    #[test]
    fn the_host_sends_a_referenced_file_to_an_admitted_guest() {
        let dir = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();
        let bytes = b"glTF a placed terrain".to_vec();
        let (mut room, digest, id, _rx, mut files) =
            room_with_file(dir.path(), store.path(), &bytes);
        fetch(&mut room, id, &digest);
        match next_msg(&mut files) {
            ServerMsg::AssetChunk {
                sha256,
                offset,
                total,
                data,
                ..
            } => {
                use base64::Engine as _;
                assert_eq!(sha256, digest);
                assert_eq!((offset, total), (0, bytes.len() as u64));
                let got = base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .unwrap();
                assert_eq!(got, bytes);
            }
            other => panic!("expected a chunk, got {other:?}"),
        }
    }

    #[test]
    fn the_host_refuses_any_other_name_before_looking() {
        let dir = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();
        let (mut room, digest, id, mut rx, mut files) =
            room_with_file(dir.path(), store.path(), b"glTF");
        // A file in the store the document does not name.
        let other = crate::gen3d::mesh_file::sha256_hex(b"another world's file");
        std::fs::write(
            store.path().join(format!("{other}.glb")),
            b"another world's file",
        )
        .unwrap();
        let cases = [
            (other.clone(), "not in this session"),
            ("../../etc/passwd".into(), "not a digest"),
            ("/etc/passwd".into(), "not a digest"),
            ("..".into(), "not a digest"),
            (format!("{digest}.glb"), "not a digest"),
            (digest.to_uppercase(), "not a digest"),
            (format!("../{}", &digest[3..]), "not a digest"),
        ];
        for (name, why) in &cases {
            fetch(&mut room, id, name);
            match drain(&mut rx).as_slice() {
                [
                    ServerMsg::AssetUnavailable {
                        sha256,
                        req: 1,
                        reason,
                        retry: false,
                    },
                ] => {
                    // A digest is named back; anything else never is.
                    let echoed = if *why == "not a digest" { "" } else { name };
                    assert_eq!(sha256, echoed, "{name}");
                    assert_eq!(reason, why, "{name}");
                }
                other => panic!("{name}: {other:?}"),
            }
        }
        // Nothing reached the file server: a read would answer on the
        // file channel, with the file or with why not.
        assert!(super::super::asset_serve::tests::quiet(
            &mut files,
            Duration::from_millis(200)
        ));
        assert_eq!(room.files.in_use(), 0);
    }

    #[test]
    fn a_digest_the_document_names_under_another_path_is_not_served() {
        let dir = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();
        let (mut room, _digest, id, mut rx, _files) =
            room_with_file(dir.path(), store.path(), b"glTF");
        // An editor controls `path`: a record naming a stored file's digest
        // under any other path does not make it served.
        let secret = crate::gen3d::mesh_file::sha256_hex(b"a private world's file");
        std::fs::write(
            store.path().join(format!("{secret}.glb")),
            b"a private world's file",
        )
        .unwrap();
        let mut e = wt::WorldEntity::new(2, "probe");
        let mut mesh = wt::MeshAssetRef::new("../../cache/assets/x.glb");
        mesh.sha256 = Some(secret.clone());
        e.mesh_asset = Some(mesh);
        room.authority
            .record_local_ops("host", vec![wt::EditOp::spawn(e)])
            .unwrap();
        fetch(&mut room, id, &secret);
        assert!(matches!(
            drain(&mut rx).as_slice(),
            [ServerMsg::AssetUnavailable { reason, .. }] if reason == "not in this session"
        ));
    }

    #[test]
    fn a_peer_not_admitted_gets_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();
        let (mut room, digest, _id, _rx, _files) =
            room_with_file(dir.path(), store.path(), b"glTF");
        let (stranger, mut rx, mut files) = connect_with_files(&room, false);
        fetch(&mut room, stranger, &digest);
        assert_eq!(refusal(&mut rx), Some(("say hello first".into(), true)));
        assert!(super::super::asset_serve::tests::quiet(
            &mut files,
            Duration::from_millis(200)
        ));
    }

    #[test]
    fn a_file_whose_bytes_changed_on_the_host_is_refused_not_sent() {
        let dir = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();
        let (mut room, digest, id, mut rx, mut files) =
            room_with_file(dir.path(), store.path(), b"glTF the true bytes");
        std::fs::write(
            store.path().join(format!("{digest}.glb")),
            b"glTF corrupted",
        )
        .unwrap();
        fetch(&mut room, id, &digest);
        assert!(super::super::asset_serve::tests::quiet(
            &mut files,
            Duration::from_millis(100)
        ));
        match super::super::asset_serve::tests::said(&mut rx) {
            ServerMsg::AssetUnavailable { reason, retry, .. } => {
                assert_eq!(reason, "its bytes are not the digest's");
                assert!(!retry);
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    /// The whole way a browser guest takes, over a real socket: the join
    /// page's server, a hello with the invite token, the welcome's base,
    /// a fetch, and the file back in chunks whose bytes hash to its digest.
    #[test]
    fn a_browser_shaped_guest_gets_a_file_over_the_session_socket() {
        use base64::Engine as _;
        use futures::{SinkExt as _, StreamExt as _};

        let dir = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();
        // Past the window, so the order of chunks and the pacing by
        // acknowledgements are exercised.
        let chunks = sync::assets::ASSET_WINDOW_CHUNKS as usize + 2;
        let bytes: Vec<u8> = (0..(sync::assets::ASSET_CHUNK_BYTES * chunks + 99))
            .map(|i| (i % 253) as u8)
            .collect();
        let (mut room, digest, _id, _rx, _files) = room_with_file(dir.path(), store.path(), &bytes);

        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let addr: std::net::SocketAddr = ([127, 0, 0, 1], port).into();
        let _http = spawn_session_http(web_router(room.bridge.clone()), addr).unwrap();

        let want = digest.clone();
        let guest = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let run = async {
                    let (mut ws, _) =
                        tokio_tungstenite::connect_async(format!("ws://{addr}/session"))
                            .await
                            .unwrap();
                    let send = |m: serde_json::Value| {
                        tokio_tungstenite::tungstenite::Message::Text(m.to_string().into())
                    };
                    ws.send(send(serde_json::json!({
                        "type": "hello", "protocol": sync::PROTOCOL_VERSION,
                        "name": "browser", "token": "tok", "client": "web"
                    })))
                    .await
                    .unwrap();
                    let mut base = None;
                    let mut got = Vec::new();
                    while let Some(Ok(msg)) = ws.next().await {
                        let tokio_tungstenite::tungstenite::Message::Text(text) = msg else {
                            continue;
                        };
                        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
                        match v["type"].as_str() {
                            Some("welcome") => {
                                base = v["asset_base"].as_str().map(str::to_string);
                                ws.send(send(serde_json::json!({
                                    "type": "fetch_asset", "sha256": want, "req": 1
                                })))
                                .await
                                .unwrap();
                            }
                            Some("asset_chunk") => {
                                assert_eq!(v["offset"].as_u64().unwrap(), got.len() as u64);
                                got.extend(
                                    base64::engine::general_purpose::STANDARD
                                        .decode(v["data"].as_str().unwrap())
                                        .unwrap(),
                                );
                                // Acknowledged, or the host stops at its
                                // window.
                                ws.send(send(serde_json::json!({
                                    "type": "asset_ack", "sha256": want, "req": 1,
                                    "received": got.len()
                                })))
                                .await
                                .unwrap();
                                if got.len() as u64 == v["total"].as_u64().unwrap() {
                                    return (base, got);
                                }
                            }
                            Some("asset_unavailable") => panic!("refused: {v}"),
                            _ => {}
                        }
                    }
                    panic!("the socket closed");
                };
                tokio::time::timeout(Duration::from_secs(5), run)
                    .await
                    .expect("timed out")
            })
        });

        // The room's side, as `web_drain_inbound` runs it each frame.
        let deadline = std::time::Instant::now() + Duration::from_secs(6);
        let mut pending = PendingSceneOps::default();
        while !guest.is_finished() {
            assert!(std::time::Instant::now() < deadline, "timed out");
            let events: Vec<InboundEvent> = {
                let mut rx = room.inbound_rx.lock().unwrap();
                std::iter::from_fn(|| rx.try_recv().ok()).collect()
            };
            for event in events {
                if let InboundEvent::Message { id, msg } = event {
                    handle_client_msg(&mut room, &mut pending, id, msg);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let (base, got) = guest.join().unwrap();
        assert_eq!(base.as_deref(), Some(super::super::asset_serve::ASSET_BASE));
        assert_eq!(got.len(), bytes.len());
        assert_eq!(crate::gen3d::mesh_file::sha256_hex(&got), digest);
    }

    #[test]
    fn a_guest_asking_for_more_than_two_at_once_hears_busy() {
        let dir = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();
        let (mut room, digest, id, mut rx, files) =
            room_with_file(dir.path(), store.path(), b"glTF");
        // Two other files on their way to the guest, unacknowledged: each
        // read keeps its place.
        let conn = room.bridge.asset_conn(id).unwrap();
        for seed in 1..=2 {
            let (other, _) = super::super::asset_serve::tests::file_in(store.path(), 10, seed);
            room.files
                .request(
                    id,
                    &other,
                    seed as u32,
                    vec![store.path().into()],
                    conn.clone(),
                )
                .unwrap();
        }
        fetch(&mut room, id, &digest);
        assert!(matches!(
            drain(&mut rx).as_slice(),
            [ServerMsg::AssetUnavailable { retry: true, sha256, .. }] if *sha256 == digest
        ));
        room.files.forget(id);
        drop(files);
    }

    /// A guest's two fetches share its one connection: the room's own file
    /// channel and writer's end, drained slower than the readers fill it.
    /// Both files arrive whole, and nothing is refused.
    #[test]
    fn two_fetches_through_one_connection_both_arrive() {
        use base64::Engine as _;
        let dir = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();
        let chunk = sync::assets::ASSET_CHUNK_BYTES;
        let mut room = pin_room("482913", dir.path());
        room.asset_dirs = vec![store.path().to_path_buf()];
        let mut files = Vec::new();
        for (i, len) in [chunk * 7 + 5, chunk * 6 + 9].into_iter().enumerate() {
            let (digest, bytes) =
                super::super::asset_serve::tests::file_in(store.path(), len, i as u8);
            let mut e = wt::WorldEntity::new(i as u64 + 1, format!("terrain{i}"));
            let mut mesh = wt::MeshAssetRef::new(format!("{digest}.glb"));
            mesh.sha256 = Some(digest.clone());
            e.mesh_asset = Some(mesh);
            room.authority
                .record_local_ops("host", vec![wt::EditOp::spawn(e)])
                .unwrap();
            files.push((digest, bytes));
        }
        let id = room.bridge.alloc_peer_id();
        let (tx, assets, mut writer) = conn_channels();
        room.bridge.conns.lock().unwrap().insert(
            id,
            ConnTx {
                tx,
                assets,
                via_relay: false,
            },
        );
        let mut pending = PendingSceneOps::default();
        handle_client_msg(&mut room, &mut pending, id, hello("tok"));
        assert!(room.authority.peer(id).is_some());
        for (req, (digest, _)) in files.iter().enumerate() {
            handle_client_msg(
                &mut room,
                &mut pending,
                id,
                ClientMsg::FetchAsset {
                    sha256: digest.clone(),
                    req: req as u32 + 1,
                },
            );
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let mut got: HashMap<String, Vec<u8>> = HashMap::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        // A writer slower than the readers: both windows are handed over
        // before it takes the first frame.
        std::thread::sleep(Duration::from_millis(100));
        while files
            .iter()
            .any(|(d, b)| got.get(d).map(Vec::len) != Some(b.len()))
        {
            assert!(std::time::Instant::now() < deadline, "timed out");
            let frame = rt
                .block_on(async {
                    tokio::time::timeout(Duration::from_secs(5), writer.recv()).await
                })
                .expect("a frame in time")
                .expect("the connection stays");
            match serde_json::from_str::<ServerMsg>(&frame.text).unwrap() {
                ServerMsg::AssetChunk {
                    sha256,
                    req,
                    offset,
                    data,
                    ..
                } => {
                    let have = got.entry(sha256.clone()).or_default();
                    assert_eq!(offset, have.len() as u64);
                    have.extend(
                        base64::engine::general_purpose::STANDARD
                            .decode(data)
                            .unwrap(),
                    );
                    let received = have.len() as u64;
                    handle_client_msg(
                        &mut room,
                        &mut pending,
                        id,
                        ClientMsg::AssetAck {
                            sha256,
                            req,
                            received,
                        },
                    );
                }
                ServerMsg::AssetUnavailable { reason, .. } => panic!("refused: {reason}"),
                _ => {}
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        for (digest, bytes) in &files {
            assert_eq!(&got[digest], bytes);
        }
        assert_eq!(room.files.in_use(), 0);
    }

    fn hello(secret: &str) -> ClientMsg {
        ClientMsg::Hello {
            protocol: sync::PROTOCOL_VERSION,
            name: "guest".into(),
            token: Some(secret.into()),
            client: sync::ClientKind::Gen,
        }
    }

    /// Why the room refused a hello, and whether the refusal closes the
    /// connection.
    fn refusal(rx: &mut mpsc::UnboundedReceiver<OutboundFrame>) -> Option<(String, bool)> {
        let frame = rx.try_recv().ok()?;
        match serde_json::from_str::<ServerMsg>(&frame.text) {
            Ok(ServerMsg::Error { reason }) => Some((reason, frame.close)),
            _ => None,
        }
    }

    #[test]
    fn a_relayed_hello_is_let_in_by_the_token_alone() {
        let dir = tempfile::tempdir().unwrap();
        let mut room = pin_room("482913", dir.path());
        let mut pending = PendingSceneOps::default();

        let (direct, _rx) = connect(&room, false);
        handle_client_msg(&mut room, &mut pending, direct, hello("482913"));
        assert!(
            room.authority.peer(direct).is_some(),
            "the PIN joins directly"
        );

        let (relayed, mut rx) = connect(&room, true);
        handle_client_msg(&mut room, &mut pending, relayed, hello("482913"));
        assert!(room.authority.peer(relayed).is_none());
        assert_eq!(refusal(&mut rx), Some(("bad invite token".into(), true)));

        let (relayed, _rx) = connect(&room, true);
        handle_client_msg(&mut room, &mut pending, relayed, hello("tok"));
        assert!(
            room.authority.peer(relayed).is_some(),
            "the token joins through the relay"
        );
    }

    #[test]
    fn wrong_pins_stop_the_pin_being_taken() {
        let dir = tempfile::tempdir().unwrap();
        let mut room = pin_room("482913", dir.path());
        let mut pending = PendingSceneOps::default();

        for wrong in ["000000", "111111", "222222", "333333"] {
            let (id, mut rx) = connect(&room, false);
            handle_client_msg(&mut room, &mut pending, id, hello(wrong));
            assert_eq!(
                refusal(&mut rx),
                Some(("bad invite token or PIN".into(), true))
            );
            assert!(room.pin_taken());
        }
        // The fifth wrong one locks the PIN, and is told so.
        let (id, mut rx) = connect(&room, false);
        handle_client_msg(&mut room, &mut pending, id, hello("444444"));
        assert_eq!(refusal(&mut rx), Some((PIN_LOCKED.into(), true)));
        assert!(!room.pin_taken());

        let (id, mut rx) = connect(&room, false);
        handle_client_msg(&mut room, &mut pending, id, hello("482913"));
        assert!(
            room.authority.peer(id).is_none(),
            "the right PIN no longer joins"
        );
        assert_eq!(refusal(&mut rx), Some((PIN_LOCKED.into(), true)));

        let (id, _rx) = connect(&room, false);
        handle_client_msg(&mut room, &mut pending, id, hello("tok"));
        assert!(
            room.authority.peer(id).is_some(),
            "the invite token still joins"
        );
    }

    #[test]
    fn only_a_pin_shaped_guess_on_a_direct_connection_counts() {
        let dir = tempfile::tempdir().unwrap();
        let mut room = pin_room("482913", dir.path());
        let mut pending = PendingSceneOps::default();

        for _ in 0..PIN_GUESSES {
            // Through the relay the PIN isn't taken, so a guess there isn't one.
            let (id, _rx) = connect(&room, true);
            handle_client_msg(&mut room, &mut pending, id, hello("000000"));
            // A wrong invite token isn't a PIN guess either.
            let (id, _rx) = connect(&room, false);
            handle_client_msg(&mut room, &mut pending, id, hello("not-the-token"));
        }
        assert_eq!(room.wrong_pins, 0);
        assert!(room.pin_taken());
    }

    #[test]
    fn a_second_session_under_one_name_gets_a_folder_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let open = |resume: Option<&str>| {
            let (bridge, rx) = WebBridge::new(None, "castle");
            WebRoom::new("castle", bridge, rx, dir.path(), resume, false, None)
        };
        let castle = session_dir_path(dir.path(), "castle");

        let mut first = open(None);
        assert_eq!(first.session_dir(), Some(castle.as_path()));
        let second = open(None);
        assert_eq!(
            second.session_dir(),
            Some(dir.path().join("sessions/castle-2").as_path()),
            "the second never writes into the first's history"
        );

        // A session that ends says where its log reached, short as it is.
        first
            .authority
            .apply_replay(&[wt::EditOp::spawn(wt::WorldEntity::new(1, "tower"))])
            .unwrap();
        assert_eq!(session::read_meta(&castle).unwrap().head_revision, 0);
        drop(first);
        assert_eq!(session::read_meta(&castle).unwrap().head_revision, 1);

        // Resuming its own package continues it, in its own folder.
        let resumed = open(Some("castle"));
        assert_eq!(resumed.session_dir(), Some(castle.as_path()));
    }

    #[test]
    fn a_session_resumed_under_a_new_name_has_its_base_at_the_resumed_head() {
        use localgpt_world_agent::session;
        let dir = tempfile::tempdir().unwrap();
        let old = session_dir_path(dir.path(), "old");
        session::write_base(
            &old,
            &wt::WorldManifest::new("old".to_string()),
            "gen",
            None,
            5,
        )
        .unwrap();
        std::fs::write(old.join(session::LOG_FILE), "").unwrap();

        let (bridge, rx) = WebBridge::new(Some("tok".into()), "new");
        let room = WebRoom::new("new", bridge, rx, dir.path(), Some("old"), false, None);
        assert_eq!(room.authority.revision(), 5);
        let meta = session::read_meta(&session_dir_path(dir.path(), "new")).unwrap();
        assert_eq!(
            meta.base_revision, 5,
            "the new log continues from revision 5, so the base must be there too"
        );
    }

    /// A fake relay's side of the host's link: open guest 1, send the
    /// guest's ping when `ping` is notified, and read nothing until `read`.
    async fn relay_that_stops_reading(
        mut socket: WebSocket,
        read: Arc<std::sync::atomic::AtomicBool>,
        ping: Arc<tokio::sync::Notify>,
    ) {
        socket
            .send(WsMessage::Text(
                r#"{"type":"open","conn":1}"#.to_string().into(),
            ))
            .await
            .unwrap();
        ping.notified().await;
        let env = serde_json::json!({
            "type": "frame",
            "conn": 1,
            "data": r#"{"type":"ping","t":1.0}"#,
        })
        .to_string();
        socket.send(WsMessage::Text(env.into())).await.unwrap();
        while !read.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        while let Some(Ok(_)) = socket.recv().await {}
    }

    /// The host's relay link writes a guest's frames to a relay that has
    /// stopped reading, more than the loopback socket holds, so a write is
    /// held; a frame the guest sends meanwhile is still heard by the room.
    #[test]
    fn the_relay_link_reads_a_guest_frame_while_a_write_is_held() {
        use std::sync::atomic::AtomicBool;
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let read = Arc::new(AtomicBool::new(false));
        let ping = Arc::new(tokio::sync::Notify::new());
        let (addr_tx, addr_rx) = std::sync::mpsc::channel();
        {
            let (read, ping) = (read.clone(), ping.clone());
            rt.spawn(async move {
                let app = axum::Router::new()
                    .route(
                        "/rooms",
                        axum::routing::post(|| async {
                            axum::Json(serde_json::json!({"code": "abc", "host_secret": "s"}))
                        }),
                    )
                    .route(
                        "/rooms/abc/host",
                        get(move |ws: WebSocketUpgrade| {
                            let (read, ping) = (read.clone(), ping.clone());
                            async move {
                                ws.on_upgrade(move |socket| {
                                    relay_that_stops_reading(socket, read, ping)
                                })
                            }
                        }),
                    );
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                addr_tx.send(listener.local_addr().unwrap()).unwrap();
                axum::serve(listener, app).await.unwrap();
            });
        }
        let addr = addr_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let (bridge, mut inbound) = WebBridge::new(None, "test");
        let _client = super::super::relay_client::start_relay_client(
            bridge.clone(),
            &format!("http://{addr}"),
            None,
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let peer = loop {
            assert!(
                std::time::Instant::now() < deadline,
                "the relay guest never opened"
            );
            if let Ok(InboundEvent::Connected { id }) = inbound.try_recv() {
                break id;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        // 30 room frames of 700 KB (21 MB): more than loopback holds.
        let conn = bridge.asset_conn(peer).unwrap();
        for _ in 0..30 {
            conn.control
                .send(OutboundFrame {
                    text: "x".repeat(700 * 1024),
                    close: false,
                })
                .unwrap();
        }
        std::thread::sleep(Duration::from_millis(700));
        ping.notify_one();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let heard = loop {
            if std::time::Instant::now() > deadline {
                break false;
            }
            if let Ok(InboundEvent::Message { .. }) = inbound.try_recv() {
                break true;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        read.store(true, Ordering::SeqCst);
        assert!(heard, "the guest's frame waited behind the held write");
        drop(rt);
    }
}
