//! localgpt-relay — internet reach for LocalGPT collaborative rooms.
//!
//! A host runs behind NAT and connects OUT to the relay; guests connect to
//! the relay with a room code from the invite link. The relay forwards
//! WebSocket frames between them, wrapped in a tiny envelope. It never parses
//! them or keeps world state, but it encrypts nothing: a guest's hello with
//! the invite token, every op and every chat line pass through it in the
//! clear, and it serves the join page, so whoever runs a relay can read its
//! rooms. The end-to-end layer is `docs/rfcs/authoring/rooms-and-the-channel.md`'s.
//!
//! Endpoints:
//! - `POST /rooms` → create a room: `{code, host_secret}`
//! - `GET  /rooms/<code>/host?secret=…` (WS) — the host's one connection
//! - `GET  /r/<code>/` — the join page (same client a host serves), and
//!   beside it the fixed set of files it loads (`JOIN_PAGE_FILES`);
//!   `/r/<code>` redirects there
//! - `GET  /r/<code>/session` (WS) — a guest connection
//!
//! Envelope on the host connection (JSON text frames):
//! `{"type":"open"|"close","conn":N}` and `{"type":"frame","conn":N,"data":"…"}`
//! where `data` is the room protocol's raw message, passed on unparsed. The
//! relay says `open` and `close` as guests come and go; the host sends
//! frames, and a `close` to end a guest's connection (a refused hello), as
//! it would close a direct socket.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::http::header::CONTENT_TYPE;
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use futures::{SinkExt, StreamExt};
use localgpt_world_export::html as export_html;
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, mpsc};

/// Largest frame the relay forwards.
const MAX_FRAME_BYTES: usize = 1024 * 1024;
/// Most guests per room.
const MAX_GUESTS: usize = 64;
/// Most live rooms.
const MAX_ROOMS: usize = 256;
/// Most bytes waiting for one guest's socket. A guest whose frames pile up
/// past it (it stopped reading, or reads slower than its room talks) is
/// disconnected: what the relay holds for a guest stays bounded whatever
/// the guest tells the host. A guest on a slow link may have both of its
/// mesh-file windows waiting here (two transfers of four chunks, about
/// 5.6 MB of frames), and room frames queue behind them in the same order;
/// sixteen MiB leaves room beside them for a burst of the largest room
/// frames (1 MiB each, as a world load sends), so an honest slow guest is
/// not dropped for one.
const MAX_GUEST_QUEUE_BYTES: usize = 16 * 1024 * 1024;

/// One live room.
struct Room {
    host: mpsc::UnboundedSender<String>,
    host_secret: String,
    guests: HashMap<u64, Guest>,
    next_conn: u64,
}

/// A guest's end, as the host's connection sends to it.
#[derive(Clone)]
struct Guest {
    tx: mpsc::UnboundedSender<String>,
    /// Bytes handed to the guest's socket task and not yet written.
    queued: Arc<AtomicUsize>,
    /// Told when the guest is dropped for a full queue.
    overflow: Arc<Notify>,
}

impl Guest {
    /// Queue `data` for the guest's socket; `false`, and nothing queued,
    /// when it would take the guest past [`MAX_GUEST_QUEUE_BYTES`].
    fn push(&self, data: String) -> bool {
        let n = data.len();
        if self.queued.fetch_add(n, Ordering::SeqCst) + n > MAX_GUEST_QUEUE_BYTES {
            self.queued.fetch_sub(n, Ordering::SeqCst);
            return false;
        }
        let _ = self.tx.send(data);
        true
    }
}

#[derive(Clone, Default)]
struct RelayState {
    rooms: Arc<RwLock<HashMap<String, Room>>>,
}

#[derive(Serialize)]
struct CreateRoomResponse {
    code: String,
    host_secret: String,
}

/// The host-connection envelope.
#[derive(Serialize, Deserialize)]
struct Envelope {
    #[serde(rename = "type")]
    kind: String,
    conn: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    data: Option<String>,
}

impl Envelope {
    fn open(conn: u64) -> String {
        serde_json::to_string(&Envelope {
            kind: "open".into(),
            conn,
            data: None,
        })
        .expect("envelope")
    }
    fn close(conn: u64) -> String {
        serde_json::to_string(&Envelope {
            kind: "close".into(),
            conn,
            data: None,
        })
        .expect("envelope")
    }
    fn frame(conn: u64, data: String) -> String {
        serde_json::to_string(&Envelope {
            kind: "frame".into(),
            conn,
            data: Some(data),
        })
        .expect("envelope")
    }
}

/// The letters of a room code: unambiguous (no 0/O, 1/I/L).
const ROOM_CODE_ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";

fn room_code() -> String {
    let bytes: [u8; 6] = rand::random();
    bytes
        .iter()
        .map(|b| ROOM_CODE_ALPHABET[(b % ROOM_CODE_ALPHABET.len() as u8) as usize] as char)
        .collect()
}

fn host_secret() -> String {
    let bytes: [u8; 16] = rand::random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "localgpt_relay=info".into()),
        )
        .init();

    let port: u16 = std::env::args()
        .nth(1)
        .and_then(|a| a.parse().ok())
        .unwrap_or(9911);

    let app = router(RelayState::default());

    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port);
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("relay bind");
    tracing::info!(
        "localgpt-relay listening on {addr} — hosts POST /rooms, guests open /r/<code>/"
    );
    axum::serve(listener, app).await.expect("relay serve");
}

/// The relay's routes over its rooms. Under a room's path it serves the
/// join page and the fixed set of files the page loads beside itself
/// ([`export_html::JOIN_PAGE_FILES`]), each at its own route; any other
/// path is not found, so nothing else (no folder, no `..`, no other file)
/// can be named.
fn router(state: RelayState) -> axum::Router {
    let mut router = axum::Router::new()
        .route("/rooms", post(create_room))
        .route("/rooms/{code}/host", get(host_ws))
        .route("/r/{code}/", get(join_page))
        .route("/r/{code}", get(to_join_page))
        .route("/r/{code}/session", get(guest_ws));
    for (path, body) in export_html::JOIN_PAGE_FILES {
        router = router.route(
            &format!("/r/{{code}}/{path}"),
            get(move |Path(code): Path<String>| async move {
                if !is_room_code(&code) {
                    return StatusCode::NOT_FOUND.into_response();
                }
                ([(CONTENT_TYPE, export_html::JS_CONTENT_TYPE)], body).into_response()
            }),
        );
    }
    router
        .route("/healthz", get(|| async { "ok" }))
        .with_state(state)
}

async fn create_room(State(state): State<RelayState>) -> impl IntoResponse {
    let mut rooms = state.rooms.write().expect("rooms lock");
    if rooms.len() >= MAX_ROOMS {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "too many rooms — try again later",
        )
            .into_response();
    }
    let (code, host_secret) = loop {
        let code = room_code();
        if !rooms.contains_key(&code) {
            break (code, host_secret());
        }
    };
    let (host_tx, _host_rx) = mpsc::unbounded_channel::<String>();
    rooms.insert(
        code.clone(),
        Room {
            host: host_tx.clone(),
            host_secret: host_secret.clone(),
            guests: HashMap::new(),
            next_conn: 1,
        },
    );
    tracing::info!("room {code} created");
    // The sender half is replaced by the real host connection; this one
    // only holds the slot until then.
    drop(host_tx);
    axum::Json(CreateRoomResponse { code, host_secret }).into_response()
}

#[derive(Deserialize)]
struct HostAuth {
    secret: Option<String>,
}

async fn host_ws(
    ws: WebSocketUpgrade,
    State(state): State<RelayState>,
    Path(code): Path<String>,
    Query(auth): Query<HostAuth>,
) -> Response {
    let Some(host_secret) = ({
        let rooms = state.rooms.read().expect("rooms lock");
        rooms.get(&code).map(|r| r.host_secret.clone())
    }) else {
        return (StatusCode::NOT_FOUND, "no such room").into_response();
    };
    if auth.secret.as_deref() != Some(host_secret.as_str()) {
        return (StatusCode::FORBIDDEN, "bad host secret").into_response();
    }
    ws.max_message_size(MAX_FRAME_BYTES)
        .on_upgrade(move |socket| run_host(code, socket, state))
}

/// The host's one connection: guests open/close/frame through here.
async fn run_host(code: String, socket: WebSocket, state: RelayState) {
    let (host_tx, mut host_rx) = mpsc::unbounded_channel::<String>();
    // Install the real host sender, closing every guest from a previous
    // host connection (reconnect = a fresh room).
    let guest_conns: Vec<u64> = {
        let mut rooms = state.rooms.write().expect("rooms lock");
        let Some(room) = rooms.get_mut(&code) else {
            return;
        };
        room.host = host_tx.clone();
        room.guests.keys().copied().collect()
    };
    {
        let mut rooms = state.rooms.write().expect("rooms lock");
        if let Some(room) = rooms.get_mut(&code) {
            room.guests.clear();
        }
    }
    tracing::info!("room {code}: host connected");

    let (mut sink, mut stream) = socket.split();
    let writer = tokio::spawn(async move {
        while let Some(text) = host_rx.recv().await {
            if sink.send(Message::Text(text.into())).await.is_err() {
                break;
            }
        }
    });

    while let Some(Ok(msg)) = stream.next().await {
        let Message::Text(text) = msg else {
            continue;
        };
        let Ok(env) = serde_json::from_str::<Envelope>(&text) else {
            continue;
        };
        match env.kind.as_str() {
            "frame" => {
                let Some(data) = env.data else {
                    continue;
                };
                let guest = {
                    let rooms = state.rooms.read().expect("rooms lock");
                    rooms
                        .get(&code)
                        .and_then(|room| room.guests.get(&env.conn).cloned())
                };
                if let Some(guest) = guest
                    && !guest.push(data)
                {
                    // Too much waiting for it: it is dropped, and its
                    // socket task tells the host it closed.
                    tracing::info!("room {code}: guest {} fell behind — dropped", env.conn);
                    if let Some(room) = state.rooms.write().expect("rooms lock").get_mut(&code) {
                        room.guests.remove(&env.conn);
                    }
                    guest.overflow.notify_one();
                }
            }
            // The host ends a guest's connection (a refused hello): its
            // sender goes, and `run_guest` closes the socket once what was
            // sent before is written.
            "close" => {
                let mut rooms = state.rooms.write().expect("rooms lock");
                if let Some(room) = rooms.get_mut(&code)
                    && room.guests.remove(&env.conn).is_some()
                {
                    tracing::debug!("room {code}: host closed guest {}", env.conn);
                }
            }
            _ => {}
        }
    }

    // Host gone: close the room and every guest.
    tracing::info!("room {code}: host disconnected — closing room");
    let guests = {
        let mut rooms = state.rooms.write().expect("rooms lock");
        rooms
            .remove(&code)
            .map(|room| room.guests.into_values().collect::<Vec<Guest>>())
    };
    if let Some(guests) = guests {
        for tx in guests {
            drop(tx);
        }
    }
    writer.abort();
    let _ = guest_conns;
}

async fn guest_ws(
    ws: WebSocketUpgrade,
    State(state): State<RelayState>,
    Path(code): Path<String>,
) -> Response {
    let (host_tx, conn_id) = {
        let mut rooms = state.rooms.write().expect("rooms lock");
        match rooms.get_mut(&code) {
            Some(room) if room.guests.len() < MAX_GUESTS => {
                let id = room.next_conn;
                room.next_conn += 1;
                (room.host.clone(), id)
            }
            _ => return (StatusCode::NOT_FOUND, "no such room (or it is full)").into_response(),
        }
    };
    ws.max_message_size(MAX_FRAME_BYTES)
        .on_upgrade(move |socket| run_guest(code, conn_id, socket, state, host_tx))
}

async fn run_guest(
    code: String,
    conn: u64,
    socket: WebSocket,
    state: RelayState,
    host: mpsc::UnboundedSender<String>,
) {
    let (guest_tx, mut guest_rx) = mpsc::unbounded_channel::<String>();
    let queued = Arc::new(AtomicUsize::new(0));
    let overflow = Arc::new(Notify::new());
    {
        let mut rooms = state.rooms.write().expect("rooms lock");
        let Some(room) = rooms.get_mut(&code) else {
            return;
        };
        room.guests.insert(
            conn,
            Guest {
                tx: guest_tx,
                queued: queued.clone(),
                overflow: overflow.clone(),
            },
        );
    }
    let _ = host.send(Envelope::open(conn));
    tracing::debug!("room {code}: guest {conn} connected");

    let (mut sink, mut stream) = socket.split();
    // The guest's socket is written by a task of its own, so its frames
    // (acknowledgements) are read while a long frame is being written.
    let mut writer = tokio::spawn(async move {
        loop {
            tokio::select! {
                // Dropped for a full queue: at once, unwritten frames and all.
                () = overflow.notified() => break,
                out = guest_rx.recv() => match out {
                    Some(text) => {
                        let n = text.len();
                        // A guest that stopped reading holds this send; the
                        // overflow ends it.
                        let sent = tokio::select! {
                            sent = sink.send(Message::Text(text.into())) => sent.is_ok(),
                            () = overflow.notified() => false,
                        };
                        queued.fetch_sub(n, Ordering::SeqCst);
                        if !sent {
                            break;
                        }
                    }
                    // The sender went: the host closed this guest, or the
                    // room closed. End the socket once what was sent is
                    // written.
                    None => {
                        let _ = sink.close().await;
                        break;
                    }
                },
            }
        }
    });
    loop {
        tokio::select! {
            // The writer ended: overflow, a failed write, or closed.
            _ = &mut writer => break,
            msg = stream.next() => match msg {
                Some(Ok(Message::Text(text))) => {
                    let _ = host.send(Envelope::frame(conn, text.to_string()));
                }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(_)) => {}
            },
        }
    }
    writer.abort();

    {
        let mut rooms = state.rooms.write().expect("rooms lock");
        if let Some(room) = rooms.get_mut(&code) {
            room.guests.remove(&conn);
        }
    }
    let _ = host.send(Envelope::close(conn));
    tracing::debug!("room {code}: guest {conn} disconnected");
}

// ---------------------------------------------------------------------------
// The join page + statics (the same client a host serves itself)
// ---------------------------------------------------------------------------

/// Whether `code` could name a room: as [`room_code`] makes them.
fn is_room_code(code: &str) -> bool {
    code.len() == 6 && code.bytes().all(|b| ROOM_CODE_ALPHABET.contains(&b))
}

/// The join page, for a path a room code could name. Its files are named
/// relative to it, so it is served only at the folder's path.
async fn join_page(Path(code): Path<String>) -> Response {
    if !is_room_code(&code) {
        return StatusCode::NOT_FOUND.into_response();
    }
    Html(export_html::SESSION_JOIN_PAGE_HTML).into_response()
}

/// `/r/<code>` to `/r/<code>/`, where the page's relative paths resolve
/// under the room (a browser keeps the link's `#t=…` across it).
async fn to_join_page(Path(code): Path<String>) -> Response {
    if !is_room_code(&code) {
        return StatusCode::NOT_FOUND.into_response();
    }
    Redirect::permanent(&format!("/r/{code}/")).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::tungstenite::Message as WsMessage;

    type Socket = tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >;

    /// The relay on a free port with one room: its address, the room's code
    /// and the host's secret.
    async fn relay_with_a_room() -> (SocketAddr, String, String) {
        let state = RelayState::default();
        let (code, secret) = (room_code(), host_secret());
        let (host_tx, _) = mpsc::unbounded_channel();
        state.rooms.write().unwrap().insert(
            code.clone(),
            Room {
                host: host_tx,
                host_secret: secret.clone(),
                guests: HashMap::new(),
                next_conn: 1,
            },
        );
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router(state)).await.unwrap() });
        (addr, code, secret)
    }

    /// A GET through the relay's own router: the status, the content type
    /// and the body.
    async fn get_path(path: &str) -> (StatusCode, String, String, Option<String>) {
        use tower::ServiceExt as _;
        let request = axum::http::Request::get(path)
            .body(axum::body::Body::empty())
            .unwrap();
        let response = router(RelayState::default())
            .oneshot(request)
            .await
            .unwrap();
        let header = |name| {
            response
                .headers()
                .get(name)
                .map(|v: &axum::http::HeaderValue| v.to_str().unwrap().to_string())
        };
        let (content_type, location) = (
            header(CONTENT_TYPE).unwrap_or_default(),
            header(axum::http::header::LOCATION),
        );
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            content_type,
            String::from_utf8(body.to_vec()).unwrap(),
            location,
        )
    }

    /// A browser guest opening a relay link gets the page, and every file
    /// a browser asks for to load it (the page's script, the viewer and
    /// three.js with its addons, as their imports name them) under the
    /// room, as JavaScript. A page that named a file from the site's root,
    /// or a file the relay stopped serving, fails here.
    #[tokio::test]
    async fn a_relay_link_serves_the_join_page_and_everything_it_loads() {
        let code = room_code();
        let page = format!("/r/{code}/");
        let (status, content_type, body, _) = get_path(&page).await;
        assert_eq!(status, StatusCode::OK);
        assert!(content_type.starts_with("text/html"), "{content_type}");
        assert_eq!(body, export_html::SESSION_JOIN_PAGE_HTML);

        let asked = export_html::join_page_requests(&page);
        assert_eq!(asked.len(), export_html::JOIN_PAGE_FILES.len(), "{asked:?}");
        for url in asked {
            let (status, content_type, body, _) = get_path(&url).await;
            assert_eq!(status, StatusCode::OK, "{url}");
            assert_eq!(content_type, "text/javascript; charset=utf-8", "{url}");
            let (_, want) = export_html::JOIN_PAGE_FILES
                .iter()
                .find(|(path, _)| url == format!("{page}{path}"))
                .unwrap();
            assert_eq!(body, *want, "{url}");
        }

        // A link without the closing slash goes to the page's folder, where
        // its relative paths resolve under the room.
        let (status, _, _, location) = get_path(&format!("/r/{code}")).await;
        assert_eq!(status, StatusCode::PERMANENT_REDIRECT);
        assert_eq!(location.as_deref(), Some(page.as_str()));
    }

    /// The relay serves nothing but the page and its fixed files: not the
    /// files from the site's root, not a folder, not a path climbing out
    /// with `..`, not a name a room code could not be.
    #[tokio::test]
    async fn a_path_outside_the_page_and_its_files_is_not_found() {
        let code = room_code();
        for path in [
            "/".to_string(),
            "/session-client.js".into(),
            "/vendor/three.module.js".into(),
            "/r/".into(),
            format!("/r/{code}/vendor/"),
            format!("/r/{code}/vendor/three/addons/"),
            format!("/r/{code}/vendor/three/addons/controls/"),
            format!("/r/{code}/index.html"),
            format!("/r/{code}/session-info"),
            format!("/r/{code}/../../Cargo.toml"),
            format!("/r/{code}/vendor/../../{code}/session-client.js"),
            format!("/r/{code}/%2e%2e/%2e%2e/etc/passwd"),
            format!("/r/{code}/vendor/three/addons/controls/..%2f..%2f..%2fsession-client.js"),
            format!("/r/{code}/session-client.js/x"),
            "/r/not-a-room/".into(),
            "/r/not-a-room".into(),
            "/r/..%2f..%2f/session-client.js".into(),
            "/r/abcdef/session-client.js".into(),
            "/r/Q8QJV0/".into(),
            "/rooms".into(),
        ] {
            let (status, _, body, location) = get_path(&path).await;
            assert!(
                status == StatusCode::NOT_FOUND || status == StatusCode::METHOD_NOT_ALLOWED,
                "{path}: {status} {location:?} ({} bytes)",
                body.len()
            );
            assert!(body.len() < 64, "{path}: {body}");
        }
    }

    /// The next envelope the host is sent.
    async fn envelope(host: &mut Socket) -> Envelope {
        let msg = host.next().await.unwrap().unwrap();
        serde_json::from_str(msg.into_text().unwrap().as_str()).unwrap()
    }

    #[tokio::test]
    async fn a_close_from_the_host_ends_the_guests_socket() {
        let (addr, code, secret) = relay_with_a_room().await;
        let (mut host, _) = tokio_tungstenite::connect_async(format!(
            "ws://{addr}/rooms/{code}/host?secret={secret}"
        ))
        .await
        .unwrap();
        let (mut guest, _) =
            tokio_tungstenite::connect_async(format!("ws://{addr}/r/{code}/session"))
                .await
                .unwrap();

        // The guest's opening and its first message reach the host, wrapped.
        let open = envelope(&mut host).await;
        assert_eq!((open.kind.as_str(), open.conn), ("open", 1));
        guest.send(WsMessage::Text("hello".into())).await.unwrap();
        let frame = envelope(&mut host).await;
        assert_eq!(
            (frame.kind.as_str(), frame.conn, frame.data.as_deref()),
            ("frame", 1, Some("hello"))
        );

        // The host refuses and closes: the guest reads the refusal, then its
        // socket ends, and the host hears the close back.
        host.send(WsMessage::Text(Envelope::frame(1, "refused".into()).into()))
            .await
            .unwrap();
        host.send(WsMessage::Text(Envelope::close(1).into()))
            .await
            .unwrap();
        let refused = guest.next().await.unwrap().unwrap();
        assert_eq!(refused.into_text().unwrap().as_str(), "refused");
        assert!(matches!(
            guest.next().await,
            Some(Ok(WsMessage::Close(_))) | None
        ));
        let close = envelope(&mut host).await;
        assert_eq!((close.kind.as_str(), close.conn), ("close", 1));
    }

    /// A guest that stops reading is dropped once what waits for it passes
    /// the bound, and the host hears it closed: the relay never holds more
    /// than that for it, whatever the host sends.
    #[tokio::test]
    async fn a_guest_that_stops_reading_is_dropped_at_the_bound() {
        let (addr, code, secret) = relay_with_a_room().await;
        let (mut host, _) = tokio_tungstenite::connect_async(format!(
            "ws://{addr}/rooms/{code}/host?secret={secret}"
        ))
        .await
        .unwrap();
        use std::time::Duration;
        // The guest connects, and reads nothing until the end.
        let (mut guest, _) =
            tokio_tungstenite::connect_async(format!("ws://{addr}/r/{code}/session"))
                .await
                .unwrap();
        let open = tokio::time::timeout(Duration::from_secs(5), envelope(&mut host))
            .await
            .expect("the guest's opening in time");
        assert_eq!((open.kind.as_str(), open.conn), ("open", 1));

        // Frames one at a time, each given a moment for the close to come
        // back, so the frames sent before it say what the relay held.
        const F: usize = 900 * 1024;
        let frame = Envelope::frame(1, "x".repeat(F));
        let run = async {
            // Up to far more than the bound and every socket buffer between.
            for sent in 1..=(4 * MAX_GUEST_QUEUE_BYTES / F) {
                host.send(WsMessage::Text(frame.clone().into()))
                    .await
                    .unwrap();
                if let Ok(env) =
                    tokio::time::timeout(Duration::from_millis(50), envelope(&mut host)).await
                {
                    assert_eq!((env.kind.as_str(), env.conn), ("close", 1));
                    return Some(sent);
                }
            }
            None
        };
        let sent = tokio::time::timeout(Duration::from_secs(15), run)
            .await
            .expect("the frames were sent in time")
            .expect("the guest was never dropped");
        // One close, and nothing more about it.
        let more = tokio::time::timeout(Duration::from_millis(500), envelope(&mut host)).await;
        assert!(
            more.is_err(),
            "more after the close: {:?}",
            more.map(|e| e.kind)
        );
        // The guest's socket ends, after what was already written to it.
        let received = tokio::time::timeout(Duration::from_secs(5), async {
            let mut frames = 0usize;
            loop {
                match guest.next().await {
                    Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => return frames,
                    Some(Ok(_)) => frames += 1,
                }
            }
        })
        .await
        .expect("the dropped guest's socket never ended");
        assert!(
            received * F <= MAX_GUEST_QUEUE_BYTES + F,
            "{received} frames reached it"
        );
        // What the relay held for it when it was dropped: every frame sent
        // before the one that did not fit, less what was written. Within a
        // frame of the bound (one frame more for a close heard a frame
        // late).
        let held = (sent - 1 - received) * F;
        assert!(
            held + F > MAX_GUEST_QUEUE_BYTES && held <= MAX_GUEST_QUEUE_BYTES + F,
            "dropped holding {held} bytes ({sent} sent, {received} received)"
        );
    }

    /// The relay writes a guest more than the loopback socket holds while
    /// the guest reads nothing, so a write is held; the frame the guest
    /// sends meanwhile (its acknowledgement) still reaches the host.
    #[tokio::test]
    async fn a_guest_frame_reaches_the_host_while_a_write_to_it_is_held() {
        use std::time::Duration;
        let (addr, code, secret) = relay_with_a_room().await;
        let (mut host, _) = tokio_tungstenite::connect_async(format!(
            "ws://{addr}/rooms/{code}/host?secret={secret}"
        ))
        .await
        .unwrap();
        let (mut guest, _) =
            tokio_tungstenite::connect_async(format!("ws://{addr}/r/{code}/session"))
                .await
                .unwrap();
        let open = tokio::time::timeout(Duration::from_secs(5), envelope(&mut host))
            .await
            .unwrap();
        assert_eq!((open.kind.as_str(), open.conn), ("open", 1));
        // 20 frames of 700 KB (14 MB): under the 16 MiB bound, more than
        // the loopback socket holds.
        const F: usize = 700 * 1024;
        let frame = Envelope::frame(1, "x".repeat(F));
        for _ in 0..20 {
            host.send(WsMessage::Text(frame.clone().into()))
                .await
                .unwrap();
        }
        tokio::time::sleep(Duration::from_millis(700)).await;
        guest.send(WsMessage::Text("ack".into())).await.unwrap();
        let heard = tokio::time::timeout(Duration::from_secs(3), envelope(&mut host))
            .await
            .expect("the guest's frame waited behind the held write");
        assert_eq!(
            (heard.kind.as_str(), heard.data.as_deref()),
            ("frame", Some("ack"))
        );
    }
}
