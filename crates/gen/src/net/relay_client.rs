//! Relay client (`--relay`): reach guests beyond the LAN through a
//! `localgpt-relay`.
//!
//! The host POSTs `/rooms`, connects OUT to the relay (no port forwarding),
//! and every relay guest becomes a peer in the same [`WebBridge`] local
//! sockets use — frames ride the relay's envelope and the room protocol
//! inside is unchanged. A relayed guest is let in by the invite token
//! alone, never the session PIN (anyone with the room code can open a
//! relayed connection), and a refused hello ends its connection as it ends
//! a direct one. The token and everything else still cross the relay in
//! the clear, so the relay can read them. Local LAN guests keep working
//! alongside relay guests.

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};

use localgpt_world_sync::{ClientMsg, PeerId};
use tokio::sync::mpsc;

use super::web::{ConnFrames, InboundEvent, WebBridge, conn_channels};

/// The relay's envelope on the host connection (kept in sync with
/// `crates/relay/src/main.rs`).
#[derive(serde::Serialize, serde::Deserialize)]
struct Envelope {
    #[serde(rename = "type")]
    kind: String,
    conn: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    data: Option<String>,
}

impl Envelope {
    fn frame(conn: u64, data: String) -> String {
        serde_json::to_string(&Envelope {
            kind: "frame".into(),
            conn,
            data: Some(data),
        })
        .expect("envelope")
    }

    /// Ends a guest's connection at the relay.
    fn close(conn: u64) -> String {
        serde_json::to_string(&Envelope {
            kind: "close".into(),
            conn,
            data: None,
        })
        .expect("envelope")
    }
}

#[derive(serde::Deserialize)]
struct CreateRoomResponse {
    code: String,
    host_secret: String,
}

/// What the relay client has to say, for a window to show: the internet
/// invite link once the relay has given a room, or why there is none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RelayState {
    pub link: Option<String>,
    pub error: Option<String>,
}

/// The relay client's [`RelayState`], shared with the thread it runs on.
#[derive(Clone, Default)]
pub struct RelayStatus(Arc<StdMutex<RelayState>>);

impl RelayStatus {
    pub fn get(&self) -> RelayState {
        self.0.lock().map(|s| s.clone()).unwrap_or_default()
    }

    fn set_link(&self, link: String) {
        if let Ok(mut state) = self.0.lock() {
            state.link = Some(link);
            state.error = None;
        }
    }

    /// The relay failed or went: said, and no link any more.
    fn fail(&self, error: String) {
        eprintln!("relay: {error}");
        if let Ok(mut state) = self.0.lock() {
            state.link = None;
            state.error = Some(error);
        }
    }
}

/// A relay client on its thread. Dropping it ends the host's connection to
/// the relay, and with it every internet guest's.
pub struct RelayClient {
    /// Its other end ends the client when this one goes.
    _stop: tokio::sync::oneshot::Sender<()>,
    status: RelayStatus,
}

impl RelayClient {
    pub fn status(&self) -> RelayStatus {
        self.status.clone()
    }
}

/// Start the relay client on a background thread. Prints the internet
/// invite link (the room code inside the page URL plus the invite token),
/// and keeps it in the handle's [`RelayStatus`].
pub fn start_relay_client(
    bridge: WebBridge,
    relay_url: &str,
    token: Option<String>,
) -> RelayClient {
    let relay_url = relay_url.to_string();
    let status = RelayStatus::default();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let said = status.clone();
    std::thread::Builder::new()
        .name("gen-relay-client".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    said.fail(format!("runtime failed: {e}"));
                    return;
                }
            };
            rt.block_on(async move {
                tokio::select! {
                    () = run(bridge, relay_url, token, said) => {}
                    // The session ended: returning drops the runtime, and
                    // with it the relay's socket.
                    _ = stopped => {}
                }
            });
        })
        .expect("spawn relay client");
    RelayClient {
        _stop: stop,
        status,
    }
}

async fn run(bridge: WebBridge, relay_url: String, token: Option<String>, status: RelayStatus) {
    use futures::{SinkExt, StreamExt};

    let http_base = relay_url.trim_end_matches('/');
    // Register the room.
    let room: CreateRoomResponse = match reqwest::Client::new()
        .post(format!("{http_base}/rooms"))
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
    {
        Ok(resp) => match resp.json().await {
            Ok(room) => room,
            Err(e) => {
                status.fail(format!("bad /rooms reply from {http_base}: {e}"));
                return;
            }
        },
        Err(e) => {
            status.fail(format!("couldn't reach {http_base} ({e})"));
            return;
        }
    };

    let ws_base = http_base
        .replacen("https://", "wss://", 1)
        .replacen("http://", "ws://", 1);
    let ws_url = format!(
        "{ws_base}/rooms/{}/host?secret={}",
        room.code, room.host_secret
    );
    let (ws, _) = match tokio_tungstenite::connect_async(&ws_url).await {
        Ok(ok) => ok,
        Err(e) => {
            status.fail(format!("host socket failed: {e}"));
            return;
        }
    };

    let page_url = format!("{http_base}/r/{}/", room.code);
    let link = match &token {
        Some(token) => format!("{page_url}#t={token}"),
        None => page_url,
    };
    match &token {
        Some(_) => eprintln!("\n  Internet guests: {link}\n"),
        None => eprintln!("\n  Internet guests: {link}  (open session)\n"),
    }
    status.set_link(link);

    // Relay conn id ↔ bridge peer id, and each peer's frame sender.
    let peers: Arc<StdMutex<HashMap<u64, PeerId>>> = Arc::new(StdMutex::new(HashMap::new()));
    // However this ends, every relay guest leaves the room as a direct
    // guest whose socket closed does.
    let _leave = LeaveAll {
        peers: peers.clone(),
        bridge: bridge.clone(),
    };
    // The room's frames headed to the relay, wrapped per guest.
    let (relay_out_tx, mut relay_out_rx) = mpsc::unbounded_channel::<String>();
    // Mesh-file chunks headed to the relay, for every guest: a few in all,
    // sent only when no room frame waits. A guest's forwarder waits here,
    // and its file server's reader waits behind it, when the uplink is
    // behind.
    let (relay_chunks_tx, mut relay_chunks_rx) = mpsc::channel::<String>(RELAY_CHUNK_FRAMES);

    // The socket is written by a task of its own, so a guest's frame (an
    // acknowledgement) is read while a long frame is being written.
    let (mut sink, mut stream) = ws.split();
    let mut writer = tokio::spawn(async move {
        // The room's frames first; a chunk only when none waits.
        while let Some(text) = next_for_relay(&mut relay_out_rx, &mut relay_chunks_rx).await {
            let frame = tokio_tungstenite::tungstenite::Message::Text(text.into());
            if sink.send(frame).await.is_err() {
                return false;
            }
        }
        true
    });
    let _writer = AbortOnDrop(writer.abort_handle());

    loop {
        tokio::select! {
            msg = stream.next() => {
                match msg {
                    Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text))) => {
                        let Ok(env) = serde_json::from_str::<Envelope>(&text) else {
                            continue;
                        };
                        match env.kind.as_str() {
                            "open" => {
                                let peer = bridge.alloc_peer_id();
                                let (frame_tx, assets_tx, frame_rx) = conn_channels();
                                bridge.insert_conn(peer, frame_tx, assets_tx);
                                peers.lock().expect("peers").insert(env.conn, peer);
                                let _ = bridge.send_inbound(InboundEvent::Connected { id: peer });
                                tokio::spawn(forward_guest(
                                    env.conn,
                                    peer,
                                    frame_rx,
                                    ToRelay {
                                        frames: relay_out_tx.clone(),
                                        chunks: relay_chunks_tx.clone(),
                                    },
                                    peers.clone(),
                                    bridge.clone(),
                                ));
                            }
                            "frame" => {
                                let Some(data) = env.data else { continue };
                                let Some(peer) = peers.lock().expect("peers").get(&env.conn).copied() else {
                                    continue;
                                };
                                match serde_json::from_str::<ClientMsg>(&data) {
                                    Ok(msg) => {
                                        let _ = bridge.send_inbound(InboundEvent::Message { id: peer, msg });
                                    }
                                    Err(e) => {
                                        tracing::warn!("relay guest frame didn't parse: {e}");
                                    }
                                }
                            }
                            "close" => {
                                if let Some(peer) = peers.lock().expect("peers").remove(&env.conn) {
                                    bridge.remove_conn(peer);
                                    let _ = bridge.send_inbound(InboundEvent::Disconnected { id: peer });
                                }
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(tokio_tungstenite::tungstenite::Message::Close(_))) | None => {
                        status.fail("connection closed — internet guests disconnected".into());
                        return;
                    }
                    Some(Err(e)) => {
                        status.fail(format!("socket error: {e}"));
                        return;
                    }
                    Some(Ok(_)) => {}
                }
            }
            wrote = &mut writer => {
                // Every room frame sender gone ends it quietly, as before.
                if !matches!(wrote, Ok(true)) {
                    status.fail("the relay stopped taking frames — internet guests disconnected".into());
                }
                return;
            }
        }
    }
}

/// Ends the link's writer when the link ends, however it ends.
struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Mesh-file chunks waiting for the relay socket, across every guest.
const RELAY_CHUNK_FRAMES: usize = 4;

/// The next frame for the relay socket: a room frame whenever one waits,
/// else a chunk. `None` once no room frame can come.
async fn next_for_relay(
    frames: &mut mpsc::UnboundedReceiver<String>,
    chunks: &mut mpsc::Receiver<String>,
) -> Option<String> {
    tokio::select! {
        biased;
        frame = frames.recv() => frame,
        Some(chunk) = chunks.recv() => Some(chunk),
    }
}

/// Where a relay guest's forwarder puts its frames.
struct ToRelay {
    frames: mpsc::UnboundedSender<String>,
    chunks: mpsc::Sender<String>,
}

/// Every relay guest still in the room leaves it when the relay link ends.
struct LeaveAll {
    peers: Arc<StdMutex<HashMap<u64, PeerId>>>,
    bridge: WebBridge,
}

impl Drop for LeaveAll {
    fn drop(&mut self) {
        let peers: Vec<PeerId> = match self.peers.lock() {
            Ok(mut peers) => peers.drain().map(|(_, p)| p).collect(),
            Err(_) => return,
        };
        for peer in peers {
            self.bridge.remove_conn(peer);
            let _ = self
                .bridge
                .send_inbound(InboundEvent::Disconnected { id: peer });
        }
    }
}

/// Forward one relay guest's outbound frames to the relay: its room frames
/// at once, its mesh-file chunks through the relay link's few places for
/// them, one at a time, so a guest whose chunks wait never holds up its own
/// room frames and the host never holds more than its own queues for it,
/// whatever the guest acknowledges. A frame that closes the connection (a
/// refused hello) is followed by a close envelope, so the relay ends the
/// guest's socket as the host ends a direct one; and the guest is forgotten
/// on this side at once, so a relay that ignores the close can't keep it
/// talking to the room.
/// A forwarder's wait for a place in the relay link's chunk queue.
type Reserving = std::pin::Pin<
    Box<
        dyn std::future::Future<
                Output = Result<mpsc::OwnedPermit<String>, mpsc::error::SendError<()>>,
            > + Send,
    >,
>;

async fn forward_guest(
    conn: u64,
    peer: PeerId,
    frames: ConnFrames,
    to: ToRelay,
    peers: Arc<StdMutex<HashMap<u64, PeerId>>>,
    bridge: WebBridge,
) {
    let ConnFrames {
        frames: mut room,
        mut assets,
    } = frames;
    // A chunk taken from the guest's file channel, waiting for a place.
    let mut held: Option<String> = None;
    // The wait for that place, kept across turns: a room frame sent
    // meanwhile does not lose the guest its turn in the link's queue.
    let mut reserving: Option<Reserving> = None;
    loop {
        if held.is_some() && reserving.is_none() {
            reserving = Some(Box::pin(to.chunks.clone().reserve_owned()));
        }
        tokio::select! {
            biased;
            frame = room.recv() => {
                let Some(frame) = frame else { return };
                let _ = to.frames.send(Envelope::frame(conn, frame.text));
                if frame.close {
                    let _ = to.frames.send(Envelope::close(conn));
                    peers.lock().expect("peers").remove(&conn);
                    bridge.remove_conn(peer);
                    let _ = bridge.send_inbound(InboundEvent::Disconnected { id: peer });
                    return;
                }
            }
            place = async { reserving.as_mut().expect("a wait for a place").await },
                if reserving.is_some() =>
            {
                reserving = None;
                let Ok(place) = place else { return };
                if let Some(chunk) = held.take() {
                    place.send(chunk);
                }
            }
            chunk = async { assets.as_mut()?.recv().await }, if held.is_none() && assets.is_some() => {
                match chunk {
                    Some(chunk) => held = Some(Envelope::frame(conn, chunk.text)),
                    None => assets = None,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::asset_serve::{Conn, FILE_CHANNEL_FRAMES, FileServer, tests::file_in};
    use super::super::web::OutboundFrame;
    use super::*;
    use localgpt_world_sync::ServerMsg;
    use localgpt_world_sync::assets::{ASSET_CHUNK_BYTES, ASSET_WINDOW_CHUNKS};
    use std::time::{Duration, Instant};

    /// A relay guest's forwarder on its own, and the relay link's two
    /// queues as the socket writer would read them.
    struct Relayed {
        peer: PeerId,
        conn: Conn,
        frames: mpsc::UnboundedReceiver<String>,
        chunks: mpsc::Receiver<String>,
        bridge: WebBridge,
        inbound: mpsc::UnboundedReceiver<InboundEvent>,
    }

    fn relayed_guest() -> Relayed {
        let (bridge, inbound) = WebBridge::new(None, "test");
        let peer = bridge.alloc_peer_id();
        let (frame_tx, assets_tx, frames_rx) = conn_channels();
        bridge.insert_conn(peer, frame_tx.clone(), assets_tx.clone());
        let peers = Arc::new(StdMutex::new(HashMap::from([(3, peer)])));
        let (relay_out, frames) = mpsc::unbounded_channel();
        let (relay_chunks, chunks) = mpsc::channel(RELAY_CHUNK_FRAMES);
        tokio::spawn(forward_guest(
            3,
            peer,
            frames_rx,
            ToRelay {
                frames: relay_out,
                chunks: relay_chunks,
            },
            peers,
            bridge.clone(),
        ));
        Relayed {
            peer,
            conn: Conn {
                control: frame_tx,
                files: assets_tx,
            },
            frames,
            chunks,
            bridge,
            inbound,
        }
    }

    fn unwrap_envelope(text: &str) -> ServerMsg {
        let env: Envelope = serde_json::from_str(text).unwrap();
        assert_eq!((env.kind.as_str(), env.conn), ("frame", 3));
        serde_json::from_str(env.data.as_deref().unwrap()).unwrap()
    }

    /// The next message on a relay queue, within a few seconds.
    async fn next_on<R: Recv>(rx: &mut R) -> ServerMsg {
        let text = tokio::time::timeout(Duration::from_secs(5), rx.next())
            .await
            .expect("nothing relayed in time")
            .unwrap();
        unwrap_envelope(&text)
    }

    async fn nothing_for<R: Recv>(rx: &mut R, ms: u64) -> bool {
        tokio::time::timeout(Duration::from_millis(ms), rx.next())
            .await
            .is_err()
    }

    trait Recv {
        async fn next(&mut self) -> Option<String>;
    }
    impl Recv for mpsc::UnboundedReceiver<String> {
        async fn next(&mut self) -> Option<String> {
            self.recv().await
        }
    }
    impl Recv for mpsc::Receiver<String> {
        async fn next(&mut self) -> Option<String> {
            self.recv().await
        }
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
    }

    #[test]
    fn a_closing_frame_ends_the_relayed_connection_on_both_sides() {
        runtime().block_on(async {
            let mut g = relayed_guest();
            g.conn
                .control
                .send(OutboundFrame {
                    text: "{\"type\":\"error\"}".into(),
                    close: true,
                })
                .unwrap();
            let mut sent = Vec::new();
            for _ in 0..2 {
                let text = tokio::time::timeout(Duration::from_secs(5), g.frames.recv())
                    .await
                    .unwrap()
                    .unwrap();
                let env: Envelope = serde_json::from_str(&text).unwrap();
                sent.push((env.kind, env.conn, env.data));
            }
            assert_eq!(
                sent,
                [
                    ("frame".into(), 3, Some("{\"type\":\"error\"}".into())),
                    ("close".into(), 3, None)
                ]
            );
            let event = tokio::time::timeout(Duration::from_secs(5), g.inbound.recv())
                .await
                .unwrap();
            assert!(matches!(event, Some(InboundEvent::Disconnected { id }) if id == g.peer));
        });
    }

    /// A file to a relayed guest goes a window at a time, on the relay
    /// link's chunk queue: the read keeps its place until the end, and a
    /// guest that goes quiet is told it timed out, with the room's frames,
    /// and its place freed.
    #[test]
    fn a_relayed_file_is_paced_by_the_guests_acknowledgements() {
        runtime().block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let (digest, bytes) = file_in(dir.path(), ASSET_CHUNK_BYTES * 8 + 5, 3);
            let server = FileServer::with_limits(4, Duration::from_millis(400));
            let mut g = relayed_guest();
            server
                .request(g.peer, &digest, 5, vec![dir.path().into()], g.conn.clone())
                .unwrap();
            let offset = |m: &ServerMsg| match m {
                ServerMsg::AssetChunk { offset, req: 5, .. } => *offset,
                other => panic!("{other:?}"),
            };
            let chunk = ASSET_CHUNK_BYTES as u64;

            // A window, and the sender waits.
            for i in 0..ASSET_WINDOW_CHUNKS {
                assert_eq!(offset(&next_on(&mut g.chunks).await), i * chunk);
            }
            assert!(nothing_for(&mut g.chunks, 150).await, "past the window");

            // Each acknowledgement lets one more chunk go.
            for i in ASSET_WINDOW_CHUNKS..ASSET_WINDOW_CHUNKS + 2 {
                server.ack(g.peer, &digest, 5, (i - ASSET_WINDOW_CHUNKS + 1) * chunk);
                assert_eq!(offset(&next_on(&mut g.chunks).await), i * chunk);
                assert!(nothing_for(&mut g.chunks, 100).await);
            }
            assert_eq!(server.in_use(), 1, "the read holds its place");

            // The guest goes quiet: told so, and the place is freed.
            match next_on(&mut g.frames).await {
                ServerMsg::AssetUnavailable {
                    sha256,
                    req,
                    reason,
                    ..
                } => {
                    assert_eq!((sha256.as_str(), req), (digest.as_str(), 5));
                    assert_eq!(reason, "timed out");
                }
                other => panic!("{other:?}"),
            }
            assert_eq!(server.in_use(), 0);
            assert!(bytes.len() as u64 > (ASSET_WINDOW_CHUNKS + 2) * chunk);
        });
    }

    /// A relay guest that acknowledges everything it was sent, at once and
    /// again and again, and asks for the file again whenever it can, on a
    /// relay link that takes nothing: what waits on the host for it stays
    /// within the host's own queues, and the reader holds its place there.
    #[test]
    fn a_relay_guest_acking_ahead_cannot_grow_the_hosts_memory() {
        runtime().block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let (digest, _) = file_in(dir.path(), ASSET_CHUNK_BYTES * 24, 7);
            let server = FileServer::with_limits(4, Duration::from_millis(800));
            let g = relayed_guest();
            let start = Instant::now();
            let mut asked = 0;
            while start.elapsed() < Duration::from_millis(400) {
                if server.in_use() == 0 {
                    asked += 1;
                    server
                        .request(
                            g.peer,
                            &digest,
                            asked,
                            vec![dir.path().into()],
                            g.conn.clone(),
                        )
                        .unwrap();
                }
                server.ack(g.peer, &digest, asked, u64::MAX);
                tokio::time::sleep(Duration::from_millis(3)).await;
            }
            let in_file_channel = g.conn.files.max_capacity() - g.conn.files.capacity();
            assert_eq!(
                g.chunks.len(),
                RELAY_CHUNK_FRAMES,
                "the link's queue is full"
            );
            assert_eq!(
                in_file_channel, FILE_CHANNEL_FRAMES,
                "and the guest's channel"
            );
            // Every chunk handed over is in one of those, or the one the
            // forwarder holds: nothing grows past them.
            assert_eq!(asked, 1, "the reader holds its place");
            assert_eq!(server.readers(), 1);
            assert_eq!(server.in_use(), 1);
            let _ = &g.frames;
            server.forget(g.peer);
            drop(g.bridge);
        });
    }

    /// The relay socket sends the room's frames before any chunk waiting,
    /// and a guest whose chunks wait for the link still gets its room
    /// frames on at once.
    #[test]
    fn room_frames_go_to_the_relay_before_waiting_chunks() {
        runtime().block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let (digest, _) = file_in(dir.path(), ASSET_CHUNK_BYTES * 12, 9);
            let server = FileServer::default();
            let mut g = relayed_guest();
            server
                .request(g.peer, &digest, 1, vec![dir.path().into()], g.conn.clone())
                .unwrap();
            // A window of chunks fills the link's chunk queue.
            let deadline = Instant::now() + Duration::from_secs(5);
            while g.chunks.len() < RELAY_CHUNK_FRAMES {
                assert!(Instant::now() < deadline, "no chunks queued");
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            g.conn
                .control
                .send(OutboundFrame {
                    text: "{\"type\":\"pong\",\"t\":1.0}".into(),
                    close: false,
                })
                .unwrap();
            // The guest's room frame passes its own waiting chunks.
            let text = tokio::time::timeout(Duration::from_secs(5), g.frames.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(unwrap_envelope(&text), ServerMsg::Pong { .. }));
            // And the socket writer takes it first, every time.
            for round in 0..64 {
                g.conn
                    .control
                    .send(OutboundFrame {
                        text: format!("{{\"type\":\"pong\",\"t\":{round}.0}}"),
                        close: false,
                    })
                    .unwrap();
                tokio::time::sleep(Duration::from_millis(1)).await;
                let first = tokio::time::timeout(
                    Duration::from_secs(5),
                    next_for_relay(&mut g.frames, &mut g.chunks),
                )
                .await
                .unwrap()
                .unwrap();
                assert!(
                    matches!(unwrap_envelope(&first), ServerMsg::Pong { .. }),
                    "round {round}"
                );
                assert_eq!(g.chunks.len(), RELAY_CHUNK_FRAMES, "round {round}");
            }
            // With no room frame waiting, a chunk goes.
            let next = next_for_relay(&mut g.frames, &mut g.chunks).await.unwrap();
            assert!(matches!(
                unwrap_envelope(&next),
                ServerMsg::AssetChunk { .. }
            ));
            server.forget(g.peer);
        });
    }

    /// The relay link ends: every relay guest leaves the room, as a direct
    /// guest whose socket closed does, so its transfers end and its
    /// waiting requests are dropped at once.
    #[test]
    fn a_lost_relay_link_takes_its_guests_out_of_the_room() {
        let (bridge, mut inbound) = WebBridge::new(None, "test");
        let mut ids = Vec::new();
        let mut peers = HashMap::new();
        for conn in [3, 4] {
            let peer = bridge.alloc_peer_id();
            let (frame_tx, assets_tx, _frames) = conn_channels();
            bridge.insert_conn(peer, frame_tx, assets_tx);
            peers.insert(conn, peer);
            ids.push(peer);
        }
        drop(LeaveAll {
            peers: Arc::new(StdMutex::new(peers)),
            bridge: bridge.clone(),
        });
        let mut left: Vec<PeerId> = std::iter::from_fn(|| inbound.try_recv().ok())
            .map(|e| match e {
                InboundEvent::Disconnected { id } => id,
                _ => panic!("only leaving"),
            })
            .collect();
        left.sort();
        assert_eq!(left, ids);
    }

    /// Two relay guests always have a chunk ready and the link takes one
    /// at a time; one of them hears room frames far more often than the
    /// link takes a chunk. Its wait for a place is kept across them, so
    /// the two share the link instead of the quiet one taking it all.
    #[test]
    fn room_frames_do_not_cost_a_relay_guest_its_turn_for_chunks() {
        runtime().block_on(async {
            let (bridge, _inbound) = WebBridge::new(None, "test");
            let (relay_out, mut frames) = mpsc::unbounded_channel::<String>();
            let (relay_chunks, mut chunks) = mpsc::channel::<String>(RELAY_CHUNK_FRAMES);
            let peers = Arc::new(StdMutex::new(HashMap::new()));
            let mut talkers = Vec::new();
            for conn in [3u64, 4] {
                let peer = bridge.alloc_peer_id();
                let (frame_tx, assets_tx, frames_rx) = conn_channels();
                bridge.insert_conn(peer, frame_tx.clone(), assets_tx.clone());
                peers.lock().unwrap().insert(conn, peer);
                tokio::spawn(forward_guest(
                    conn,
                    peer,
                    frames_rx,
                    ToRelay {
                        frames: relay_out.clone(),
                        chunks: relay_chunks.clone(),
                    },
                    peers.clone(),
                    bridge.clone(),
                ));
                // A reader that always has the next chunk ready.
                tokio::spawn(async move {
                    while assets_tx
                        .send(OutboundFrame {
                            text: format!("chunk for {conn}"),
                            close: false,
                        })
                        .await
                        .is_ok()
                    {}
                });
                talkers.push(frame_tx);
            }
            let talk = talkers[0].clone();
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    let pong = OutboundFrame {
                        text: "{\"type\":\"pong\",\"t\":0.0}".into(),
                        close: false,
                    };
                    if talk.send(pong).is_err() {
                        break;
                    }
                }
            });
            let mut count: HashMap<u64, u32> = HashMap::new();
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(1200) {
                tokio::time::sleep(Duration::from_millis(20)).await;
                while frames.try_recv().is_ok() {}
                if let Ok(text) = chunks.try_recv() {
                    let env: Envelope = serde_json::from_str(&text).unwrap();
                    *count.entry(env.conn).or_default() += 1;
                }
            }
            drop(talkers);
            let (talked, quiet) = (count[&3], count[&4]);
            assert!(
                talked * 2 >= quiet && quiet * 2 >= talked,
                "the link took {talked} of the talker's chunks and {quiet} of the other's"
            );
        });
    }
}
