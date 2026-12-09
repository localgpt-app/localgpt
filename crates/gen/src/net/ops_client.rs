//! The native ops client (`--join`): a full Gen scene driven by the room.
//!
//! One WebSocket to the host's `/session`: the welcome brings the whole
//! world (spawned through the same `OpsApplier` undo and resume use), ops
//! stream in live, presence and chat flow both ways, and prompts enter the
//! room's job queue. Because the client runs the full gen3d app, behaviors
//! tick and audio plays exactly as on the host — no second scene runtime.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::Duration;

use bevy::prelude::*;
use localgpt_world_sync as sync;
use localgpt_world_sync::{ClientMsg, PeerId, PeerInfo, Presence, ServerMsg, WorldDoc};
use localgpt_world_types as wt;
use tokio::sync::mpsc;

use crate::gen3d::ops_apply::OpsApplier;
use crate::gen3d::plugin::PendingGltfLoads;
use crate::gen3d::registry::{GenEntity, GenEntityType};
use crate::net::mesh_fetch::{GuestFiles, Received, fill_arrived};

/// Options for the client plugin, built by `run_join_mode`.
pub struct OpsClientOptions {
    pub server_addr: SocketAddr,
    /// The session PIN (None for open sessions).
    pub pin: Option<String>,
    /// Display name shown to the room.
    pub name: String,
    /// Lines typed at the client REPL (or the desktop panel).
    pub prompt_rx: mpsc::UnboundedReceiver<String>,
}

/// One line in the client panel's log.
#[derive(Debug, Clone)]
pub enum ClientEntry {
    You(String),
    Chat { speaker: String, text: String },
    Status(String),
    Error(String),
}

/// The client panel's scrolling log (bounded).
#[derive(Resource, Default)]
pub struct ClientPanelLog {
    pub entries: std::collections::VecDeque<ClientEntry>,
}

impl ClientPanelLog {
    pub fn push(&mut self, entry: ClientEntry) {
        const MAX_ENTRIES: usize = 200;
        if self.entries.len() >= MAX_ENTRIES {
            self.entries.pop_front();
        }
        // The REPL client has no panel: print there too.
        match &entry {
            ClientEntry::You(text) => eprintln!("You: {text}"),
            ClientEntry::Chat { speaker, text } => eprintln!("[{speaker}] {text}"),
            ClientEntry::Status(text) => eprintln!("{text}"),
            ClientEntry::Error(text) => eprintln!("error: {text}"),
        }
        self.entries.push_back(entry);
    }
}

/// Everything the Bevy side knows about the connection.
#[derive(Resource)]
pub struct OpsClient {
    doc: WorldDoc,
    revision: u64,
    peer_id: Option<PeerId>,
    peers: HashMap<PeerId, PeerInfo>,
    /// WS task → Bevy.
    events: Mutex<mpsc::UnboundedReceiver<ClientEvent>>,
    /// Bevy → WS task.
    outbound: mpsc::UnboundedSender<ClientMsg>,
    prompt_rx: Mutex<mpsc::UnboundedReceiver<String>>,
    presence_timer: Timer,
    /// A fresh world to spawn next frame (welcome/snapshot).
    pending_world: bool,
    /// Ops to apply to the scene next frame.
    pending_ops: Vec<wt::EditOp>,
    /// Scaffold entity per running job.
    scaffolds: HashMap<u64, Entity>,
}

/// Lifecycle + messages from the WS task.
pub enum ClientEvent {
    Connected,
    Failed(String),
    Closed(String),
    Msg(ServerMsg),
}

pub struct OpsClientPlugin {
    pub options: Mutex<Option<OpsClientOptions>>,
}

impl Plugin for OpsClientPlugin {
    fn build(&self, app: &mut App) {
        let options = self
            .options
            .lock()
            .expect("OpsClientPlugin options lock poisoned")
            .take()
            .expect("OpsClientPlugin options consumed twice");

        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let (outbound_tx, outbound_rx) = mpsc::unbounded_channel();
        spawn_ws_task(
            options.server_addr,
            options.pin,
            options.name,
            event_tx,
            outbound_rx,
        );

        app.insert_resource(OpsClient {
            doc: WorldDoc::new("client"),
            revision: 0,
            peer_id: None,
            peers: HashMap::new(),
            events: Mutex::new(event_rx),
            outbound: outbound_tx,
            prompt_rx: Mutex::new(options.prompt_rx),
            presence_timer: Timer::new(Duration::from_millis(200), TimerMode::Repeating),
            pending_world: false,
            pending_ops: Vec::new(),
            scaffolds: HashMap::new(),
        })
        .init_resource::<crate::net::guest_avatars::GuestAvatars>()
        .init_resource::<ClientPanelLog>()
        .init_resource::<GuestFiles>()
        .add_systems(Update, (ops_prompts, ops_presence, ops_avatars));
        add_room_systems(app);
    }
}

/// The guest's room systems, in their order: what arrived, then the files
/// that arrived fill what was waiting for them before this frame's ops
/// spawn anything (which find a stored file themselves), then what to ask
/// for, then the ops.
pub(crate) fn add_room_systems(app: &mut App) {
    // After the glTF loads are processed (their commands applied), so
    // `fill_arrived` sees which entities a finished load has filled.
    app.add_systems(
        Update,
        (ops_inbound, fill_arrived, ops_fetch_files, ops_apply)
            .chain()
            .after(crate::gen3d::plugin::process_pending_gltf_loads),
    );
}

// ---------------------------------------------------------------------------
// The WebSocket task (its own thread + current-thread runtime)
// ---------------------------------------------------------------------------

fn spawn_ws_task(
    addr: SocketAddr,
    pin: Option<String>,
    name: String,
    events: mpsc::UnboundedSender<ClientEvent>,
    mut outbound: mpsc::UnboundedReceiver<ClientMsg>,
) {
    std::thread::Builder::new()
        .name("gen-ops-client".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = events.send(ClientEvent::Failed(format!("runtime: {e}")));
                    return;
                }
            };
            rt.block_on(async move {
                use futures::{SinkExt, StreamExt};
                let url = format!("ws://{addr}/session");
                let (mut ws, _) = match tokio_tungstenite::connect_async(&url).await {
                    Ok(ok) => ok,
                    Err(e) => {
                        let _ = events.send(ClientEvent::Failed(format!(
                            "couldn't connect to {url} ({e})"
                        )));
                        return;
                    }
                };
                let hello = ClientMsg::Hello {
                    protocol: sync::PROTOCOL_VERSION,
                    name,
                    token: pin,
                    client: sync::ClientKind::Gen,
                };
                let Ok(text) = serde_json::to_string(&hello) else {
                    return;
                };
                if let Err(e) = ws.send(text.into()).await {
                    let _ = events.send(ClientEvent::Failed(format!(
                        "couldn't greet {url} ({e})"
                    )));
                    return;
                }
                let _ = events.send(ClientEvent::Connected);
                loop {
                    tokio::select! {
                        msg = ws.next() => {
                            match msg {
                                Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text))) => {
                                    match serde_json::from_str::<ServerMsg>(&text) {
                                        Ok(m) => {
                                            if events.send(ClientEvent::Msg(m)).is_err() {
                                                return;
                                            }
                                        }
                                        Err(e) => {
                                            let _ = events.send(ClientEvent::Failed(format!("bad message: {e}")));
                                        }
                                    }
                                }
                                Some(Ok(tokio_tungstenite::tungstenite::Message::Close(_))) | None => {
                                    let _ = events.send(ClientEvent::Closed("session closed".into()));
                                    return;
                                }
                                Some(Err(e)) => {
                                    let _ = events.send(ClientEvent::Closed(format!("socket error: {e}")));
                                    return;
                                }
                                Some(Ok(_)) => {}
                            }
                        }
                        out = outbound.recv() => {
                            let Some(msg) = out else { return };
                            let Ok(text) = serde_json::to_string(&msg) else { continue };
                            // A write can be the first to find the socket
                            // gone: the guest hears it closed either way.
                            if let Err(e) = ws.send(text.into()).await {
                                let _ = events.send(ClientEvent::Closed(format!("socket error: {e}")));
                                return;
                            }
                        }
                    }
                }
            });
        })
        .expect("spawn ops client thread");
}

// ---------------------------------------------------------------------------
// Inbound: server messages → local document + scene
// ---------------------------------------------------------------------------

fn ops_inbound(
    mut client: ResMut<OpsClient>,
    mut log: ResMut<ClientPanelLog>,
    mut files: ResMut<GuestFiles>,
    gltf: Option<Res<PendingGltfLoads>>,
) {
    let events: Vec<ClientEvent> = {
        let Ok(mut rx) = client.events.lock() else {
            return;
        };
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    };
    let store = gltf.as_deref().and_then(|g| g.store());
    for event in events {
        match event {
            ClientEvent::Connected => log.push(ClientEntry::Status("connected".into())),
            ClientEvent::Failed(reason) => log.push(ClientEntry::Error(reason)),
            ClientEvent::Closed(reason) => {
                // Nothing more is asked for or said about files.
                files.close();
                log.push(ClientEntry::Status(format!("disconnected ({reason})")))
            }
            ClientEvent::Msg(msg) => {
                handle_server_msg(&mut client, &mut log, &mut files, store, msg)
            }
        }
    }
}

/// Ask the host for the files the guest wants, two at a time; end, and
/// cancel at the host, the fetches it went quiet on or that took too long;
/// and say which arrived files were refused by their check.
fn ops_fetch_files(
    client: Res<OpsClient>,
    mut files: ResMut<GuestFiles>,
    mut log: ResMut<ClientPanelLog>,
) {
    for why in files.take_refused() {
        log.push(ClientEntry::Error(format!(
            "a mesh file from the host was refused ({why})"
        )));
    }
    let now = std::time::Instant::now();
    for (sha256, req) in files.expire(now) {
        tracing::warn!("session file {sha256}: stopped arriving");
        let _ = client.outbound.send(ClientMsg::AssetCancel {
            sha256: sha256.clone(),
            req,
        });
        log.push(ClientEntry::Error(
            "a mesh file from the host stopped arriving".into(),
        ));
    }
    for (sha256, req) in files.requests(now) {
        let _ = client.outbound.send(ClientMsg::FetchAsset { sha256, req });
    }
}

fn handle_server_msg(
    client: &mut OpsClient,
    log: &mut ClientPanelLog,
    files: &mut GuestFiles,
    store: Option<&std::path::Path>,
    msg: ServerMsg,
) {
    match msg {
        ServerMsg::AssetChunk {
            sha256,
            req,
            offset,
            total,
            data,
        } => match files.chunk(
            store,
            &sha256,
            req,
            offset,
            total,
            &data,
            std::time::Instant::now(),
        ) {
            Ok(Received::Ack(received)) => {
                let _ = client.outbound.send(ClientMsg::AssetAck {
                    sha256,
                    req,
                    received,
                });
            }
            Ok(Received::Ignored) => {}
            Err(why) => {
                tracing::warn!("session file {sha256} refused: {why}");
                // The host stops sending it, and frees its place.
                let _ = client.outbound.send(ClientMsg::AssetCancel { sha256, req });
                log.push(ClientEntry::Error(format!(
                    "a mesh file from the host was refused ({why})"
                )));
            }
        },
        ServerMsg::AssetQueued { sha256, req } => {
            files.queued(&sha256, req, std::time::Instant::now())
        }
        ServerMsg::AssetUnavailable {
            sha256,
            req,
            reason,
            retry,
        } => match files.unavailable(&sha256, req, retry, std::time::Instant::now()) {
            // About nothing this guest is fetching: not the host's word on
            // any file of ours.
            None => tracing::debug!("session file {sha256}: unasked refusal ({reason})"),
            Some(false) => {}
            Some(true) => {
                tracing::warn!("session file {sha256} not sent: {reason}");
                log.push(ClientEntry::Error(format!(
                    "a mesh file was not sent by the host ({reason})"
                )));
            }
        },
        ServerMsg::Welcome {
            peer_id,
            session,
            revision,
            world,
            peers,
            asset_base,
            ..
        } => {
            if asset_base.is_some() {
                files.enable();
            }
            client.peer_id = Some(peer_id);
            client.revision = revision;
            client.peers = peers.into_iter().map(|p| (p.id, p)).collect();
            let count = world.entities.len();
            match WorldDoc::from_manifest(&world) {
                Ok(doc) => {
                    client.doc = doc;
                    client.pending_world = true;
                    files.note_world(&client.doc, store);
                }
                Err(e) => eprintln!("welcome world didn't load ({e})"),
            }
            log.push(ClientEntry::Status(format!(
                "joined '{}' — {} entities, rev {}, {} other guest(s)",
                session.name,
                count,
                revision,
                client.peers.len().saturating_sub(1)
            )));
        }
        ServerMsg::Snapshot { revision, world } => match WorldDoc::from_manifest(&world) {
            Ok(doc) => {
                client.doc = doc;
                client.revision = revision;
                client.pending_world = true;
                // Every entity is spawned afresh from it.
                files.note_world(&client.doc, store);
            }
            Err(e) => eprintln!("snapshot didn't load ({e})"),
        },
        ServerMsg::Ops {
            revision,
            ops,
            author,
            ..
        } => {
            if revision != client.revision + 1 {
                let _ = client.outbound.send(ClientMsg::Resync);
                return;
            }
            // Read against the document before them: a patch keeping an
            // entity's file names nothing afresh.
            files.note_ops(&client.doc, &ops, store);
            if let Err(e) = client.doc.apply_all(&ops) {
                eprintln!("ops didn't apply locally ({e}) — resyncing");
                let _ = client.outbound.send(ClientMsg::Resync);
                return;
            }
            client.revision = revision;
            let _ = author;
            client.pending_ops.extend(ops);
        }
        ServerMsg::PeerJoined { peer } => {
            log.push(ClientEntry::Status(format!("{} joined", peer.name)));
            client.peers.insert(peer.id, peer);
        }
        ServerMsg::PeerLeft { peer_id } => {
            if let Some(peer) = client.peers.remove(&peer_id) {
                log.push(ClientEntry::Status(format!("{} left", peer.name)));
            }
        }
        ServerMsg::Presence { peer_id, presence } => {
            if let Some(peer) = client.peers.get_mut(&peer_id) {
                peer.presence = Some(presence);
            }
        }
        ServerMsg::Job { job, .. } => {
            match &job.state {
                sync::JobState::Queued { position } => log.push(ClientEntry::Status(format!(
                    "queued (#{position}): {}",
                    job.prompt
                ))),
                sync::JobState::Running => {
                    log.push(ClientEntry::Status(format!("building: {}", job.prompt)))
                }
                sync::JobState::Done => {
                    log.push(ClientEntry::Status(format!("done: {}", job.prompt)))
                }
                sync::JobState::Failed { reason } => {
                    log.push(ClientEntry::Error(format!("build failed: {reason}")))
                }
                sync::JobState::Rejected { reason } => {
                    log.push(ClientEntry::Error(format!("prompt rejected: {reason}")))
                }
            }
            // Scaffold markers ride the job lifecycle.
            match job.state {
                sync::JobState::Queued { .. } | sync::JobState::Running => {
                    if let Some(anchor) = job.anchor {
                        client
                            .scaffolds
                            .entry(job.job_id)
                            .or_insert(Entity::PLACEHOLDER);
                        let _ = anchor;
                    }
                }
                _ => {
                    client.scaffolds.remove(&job.job_id);
                }
            }
        }
        ServerMsg::Chat { from, text, .. } => log.push(ClientEntry::Chat {
            speaker: from.name,
            text,
        }),
        ServerMsg::Reject { reason, .. } => {
            log.push(ClientEntry::Error(format!("edit rejected: {reason}")))
        }
        ServerMsg::Error { reason } => log.push(ClientEntry::Error(reason)),
        ServerMsg::Pong { .. } => {}
    }
}

/// Apply a fresh world or streamed ops to the scene.
fn ops_apply(mut client: ResMut<OpsClient>, mut applier: OpsApplier) {
    if client.pending_world {
        client.pending_world = false;
        let entities: Vec<wt::WorldEntity> = client.doc.entities().cloned().collect();
        applier.rebuild_scene(&entities);
        if let Some(env) = client.doc.environment.clone() {
            applier.apply_ops(&[wt::EditOp::SetEnvironment { env }]);
        }
    }
    if client.pending_ops.is_empty() {
        return;
    }
    let ops = std::mem::take(&mut client.pending_ops);
    applier.apply_ops(&ops);
}

// ---------------------------------------------------------------------------
// Outbound: REPL prompts, presence, editing (later)
// ---------------------------------------------------------------------------

/// The gen3d primary camera's transform, for presence and prompt anchors.
fn primary_camera_transform(
    cameras: &Query<(&Transform, &GenEntity), With<Camera>>,
) -> Option<Transform> {
    cameras
        .iter()
        .find(|(_, g)| g.entity_type == GenEntityType::Camera)
        .map(|(t, _)| *t)
}

fn ops_prompts(client: ResMut<OpsClient>, mut log: ResMut<ClientPanelLog>) {
    let lines: Vec<String> = {
        let Ok(mut rx) = client.prompt_rx.lock() else {
            return;
        };
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    };
    for line in lines {
        let line = line.trim().to_string();
        if line.is_empty() {
            continue;
        }
        if line == "/stats" {
            log.push(ClientEntry::Status(format!(
                "revision {} · {} entities · {} guest(s)",
                client.revision,
                client.doc.len(),
                client.peers.len()
            )));
            continue;
        }
        if line == "/quit" || line == "/exit" {
            std::process::exit(0);
        }
        if let Some(text) = line.strip_prefix("/chat ") {
            let _ = client.outbound.send(ClientMsg::Chat {
                text: text.to_string(),
            });
            continue;
        }
        // Anything else is said to the room: no model runs for it, so a
        // line is chat, not a prompt.
        log.push(ClientEntry::You(line.clone()));
        let _ = client.outbound.send(ClientMsg::Chat { text: line });
    }
}

fn ops_presence(
    time: Res<Time>,
    mut client: ResMut<OpsClient>,
    cameras: Query<(&Transform, &GenEntity), With<Camera>>,
) {
    if !client.presence_timer.tick(time.delta()).just_finished() {
        return;
    }
    let Some(t) = primary_camera_transform(&cameras) else {
        return;
    };
    let look = t.translation + t.forward() * 12.0;
    let _ = client.outbound.send(ClientMsg::Presence(Presence {
        position: t.translation.to_array(),
        look_at: look.to_array(),
        selected: None,
    }));
}

// ---------------------------------------------------------------------------
// Peer avatars (same visuals as the host's guest_avatars)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn ops_avatars(
    mut commands: Commands,
    client: Res<OpsClient>,
    mut avatars: ResMut<crate::net::guest_avatars::GuestAvatars>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut targets: Query<&mut crate::net::guest_avatars::GuestAvatarTarget>,
    mut transforms: Query<&mut Transform>,
    time: Res<Time>,
) {
    crate::net::guest_avatars::sync_avatars(
        &mut commands,
        client
            .peers
            .values()
            .filter(|p| Some(p.id) != client.peer_id)
            .filter_map(|p| p.presence.clone().map(|pr| (p.id, p.name.clone(), pr))),
        &mut avatars.entities,
        &mut meshes,
        &mut materials,
        &mut targets,
        &mut transforms,
        &time,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    fn client() -> OpsClient {
        client_wired().0
    }

    /// A client, the sender of what its socket would bring in, and what it
    /// sends out.
    fn client_wired() -> (
        OpsClient,
        mpsc::UnboundedSender<ClientEvent>,
        mpsc::UnboundedReceiver<ClientMsg>,
    ) {
        let (events_tx, events) = mpsc::unbounded_channel();
        let (outbound, outbound_rx) = mpsc::unbounded_channel();
        let (_prompt_tx, prompt_rx) = mpsc::unbounded_channel();
        let client = OpsClient {
            doc: WorldDoc::new("client"),
            revision: 0,
            peer_id: None,
            peers: HashMap::new(),
            events: Mutex::new(events),
            outbound,
            prompt_rx: Mutex::new(prompt_rx),
            presence_timer: Timer::new(Duration::from_millis(200), TimerMode::Repeating),
            pending_world: false,
            pending_ops: Vec::new(),
            scaffolds: HashMap::new(),
        };
        (client, events_tx, outbound_rx)
    }

    fn welcome(world: wt::WorldManifest, asset_base: Option<&str>) -> ServerMsg {
        ServerMsg::Welcome {
            protocol: sync::PROTOCOL_VERSION,
            peer_id: 2,
            role: sync::Role::Guest,
            session: sync::SessionInfo {
                name: "castle".into(),
            },
            revision: 1,
            world: Box::new(world),
            peers: Vec::new(),
            jobs: Vec::new(),
            asset_base: asset_base.map(str::to_string),
        }
    }

    fn world_naming(files: &[&[u8]]) -> (wt::WorldManifest, Vec<String>) {
        let mut world = wt::WorldManifest::new("castle");
        let mut digests = Vec::new();
        for (i, bytes) in files.iter().enumerate() {
            let digest = crate::gen3d::mesh_file::sha256_hex(bytes);
            let mut e = wt::WorldEntity::new(i as u64 + 1, format!("terrain{i}"));
            let mut mesh = wt::MeshAssetRef::new(format!("{digest}.glb"));
            mesh.sha256 = Some(digest.clone());
            e.mesh_asset = Some(mesh);
            world.entities.push(e);
            digests.push(digest);
        }
        (world, digests)
    }

    /// A whole file in one chunk, for ask `req`.
    fn chunk(digest: &str, req: u32, bytes: &[u8]) -> ServerMsg {
        ServerMsg::AssetChunk {
            sha256: digest.into(),
            req,
            offset: 0,
            total: bytes.len() as u64,
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
        }
    }

    #[test]
    fn a_guest_fetches_checks_and_stores_the_hosts_files() {
        let store = tempfile::tempdir().unwrap();
        let good: &[u8] = b"glTF the host's terrain";
        let other: &[u8] = b"glTF the host's path";
        let (world, digests) = world_naming(&[good, other]);
        let mut client = client();
        let mut log = ClientPanelLog::default();
        let mut files = GuestFiles::default();
        let s = Some(store.path());
        handle_server_msg(
            &mut client,
            &mut log,
            &mut files,
            s,
            welcome(world, Some("session-asset:/")),
        );
        assert_eq!(
            files.requests(std::time::Instant::now()),
            vec![(digests[0].clone(), 1), (digests[1].clone(), 2)]
        );

        // The first arrives whole and right: stored under its digest.
        handle_server_msg(
            &mut client,
            &mut log,
            &mut files,
            s,
            chunk(&digests[0], 1, good),
        );
        // The second arrives corrupted: refused, not written.
        handle_server_msg(
            &mut client,
            &mut log,
            &mut files,
            s,
            chunk(&digests[1], 2, b"glTF the hostXs path"),
        );
        let checked = crate::net::mesh_fetch::tests::finish_checks(&mut files);
        assert_eq!(checked.len(), 2);
        let stored = store.path().join(format!("{}.glb", digests[0]));
        assert_eq!(std::fs::read(&stored).unwrap(), good);
        assert!(!store.path().join(format!("{}.glb", digests[1])).exists());
        assert_eq!(files.take_arrived(), vec![(digests[0].clone(), stored)]);
        assert_eq!(files.take_refused().len(), 1, "for the panel");
    }

    #[test]
    fn a_busy_host_is_asked_a_few_times_then_the_guest_says_it_gave_up() {
        let store = tempfile::tempdir().unwrap();
        let (world, digests) = world_naming(&[b"glTF"]);
        let mut client = client();
        let mut log = ClientPanelLog::default();
        let mut files = GuestFiles::default();
        let s = Some(store.path());
        handle_server_msg(
            &mut client,
            &mut log,
            &mut files,
            s,
            welcome(world, Some("x/")),
        );
        let mut now = std::time::Instant::now();
        let busy = |req| ServerMsg::AssetUnavailable {
            sha256: digests[0].clone(),
            req,
            reason: "busy: ask again".into(),
            retry: true,
        };
        let mut asked = 0;
        for _ in 0..=sync::assets::FETCH_RETRIES {
            now += crate::net::mesh_fetch::RETRY_AFTER;
            let reqs = files.requests(now);
            asked += reqs.len();
            handle_server_msg(&mut client, &mut log, &mut files, s, busy(reqs[0].1));
        }
        assert_eq!(asked, sync::assets::FETCH_RETRIES as usize + 1);
        assert!(files.requests(now + Duration::from_secs(9)).is_empty());
        assert!(log.entries.iter().any(|e| matches!(
            e,
            ClientEntry::Error(text) if text.contains("not sent") && text.contains("busy")
        )));
    }

    #[test]
    fn an_unasked_refusal_changes_nothing() {
        let store = tempfile::tempdir().unwrap();
        let (world, digests) = world_naming(&[b"glTF the terrain"]);
        let (mut client, _events, mut outbound) = client_wired();
        let mut log = ClientPanelLog::default();
        let mut files = GuestFiles::default();
        let s = Some(store.path());
        handle_server_msg(
            &mut client,
            &mut log,
            &mut files,
            s,
            welcome(world, Some("x/")),
        );
        assert_eq!(files.requests(std::time::Instant::now()).len(), 1);
        let errors = log.entries.len();
        for sha256 in [String::new(), "f".repeat(64)] {
            handle_server_msg(
                &mut client,
                &mut log,
                &mut files,
                s,
                ServerMsg::AssetUnavailable {
                    sha256,
                    req: 1,
                    reason: "not in this session".into(),
                    retry: false,
                },
            );
        }
        // Nor one for an earlier ask of the same file.
        handle_server_msg(
            &mut client,
            &mut log,
            &mut files,
            s,
            ServerMsg::AssetUnavailable {
                sha256: digests[0].clone(),
                req: 0,
                reason: "timed out".into(),
                retry: false,
            },
        );
        assert_eq!(log.entries.len(), errors, "nothing said");
        // The fetch on its way still completes and is acknowledged.
        handle_server_msg(
            &mut client,
            &mut log,
            &mut files,
            s,
            chunk(&digests[0], 1, b"glTF the terrain"),
        );
        assert!(matches!(
            outbound.try_recv(),
            Ok(ClientMsg::AssetAck { received: 16, .. })
        ));
        crate::net::mesh_fetch::tests::finish_checks(&mut files);
        let arrived: Vec<String> = files.take_arrived().into_iter().map(|(d, _)| d).collect();
        assert_eq!(arrived, digests);
    }

    /// A guest as `OpsClientPlugin` runs it, minus the socket: its systems
    /// in their order, over a scene the ops applier builds.
    struct Guest {
        app: App,
        events: mpsc::UnboundedSender<ClientEvent>,
        outbound: mpsc::UnboundedReceiver<ClientMsg>,
        store: tempfile::TempDir,
    }

    /// A `.glb` loader that never finishes: a test's loads stay on their
    /// way, as a real file's do for a while, instead of failing at once.
    /// A file that begins [`CORRUPT`] fails to load, as a damaged one does.
    #[derive(bevy::reflect::TypePath)]
    struct StillLoading;

    const CORRUPT: &[u8] = b"not glTF";

    impl bevy::asset::AssetLoader for StillLoading {
        type Asset = bevy::world_serialization::WorldAsset;
        type Settings = ();
        type Error = std::io::Error;

        async fn load(
            &self,
            reader: &mut dyn bevy::asset::io::Reader,
            _settings: &(),
            _context: &mut bevy::asset::LoadContext<'_>,
        ) -> Result<Self::Asset, Self::Error> {
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).await?;
            if bytes.starts_with(CORRUPT) {
                return Err(std::io::Error::other("not a glTF file"));
            }
            std::future::pending().await
        }

        fn extensions(&self) -> &[&str] {
            &["glb"]
        }
    }

    impl Guest {
        fn new() -> Self {
            use crate::gen3d::{behaviors, plugin, registry};
            let store = tempfile::tempdir().unwrap();
            let (client, events, outbound) = client_wired();
            let mut app = App::new();
            app.add_plugins((
                MinimalPlugins,
                bevy::asset::AssetPlugin {
                    file_path: "/".to_string(),
                    ..default()
                },
                bevy::image::ImagePlugin::default(),
            ))
            .init_asset::<StandardMaterial>()
            .init_asset::<Mesh>()
            .init_asset::<bevy::world_serialization::WorldAsset>()
            .register_asset_loader(StillLoading)
            .init_resource::<registry::NameRegistry>()
            .init_resource::<registry::NextEntityId>()
            .init_resource::<behaviors::BehaviorState>()
            .init_resource::<plugin::PendingGltfLoads>()
            .init_resource::<plugin::PendingWorldSetup>()
            .init_resource::<ClientPanelLog>()
            .init_resource::<GuestFiles>()
            .insert_resource(client)
            .add_systems(Startup, crate::gen3d::audio::init_audio_engine);
            // The plugin's own room systems, in its own order.
            add_room_systems(&mut app);
            app.world_mut()
                .resource_mut::<plugin::PendingGltfLoads>()
                .set_store(store.path().to_path_buf());
            app.update();
            Self {
                app,
                events,
                outbound,
                store,
            }
        }

        fn send(&mut self, msg: ServerMsg) {
            self.events.send(ClientEvent::Msg(msg)).unwrap();
            self.app.update();
        }

        fn sent(&mut self) -> Vec<ClientMsg> {
            std::iter::from_fn(|| self.outbound.try_recv().ok()).collect()
        }

        fn fetches(&mut self) -> Vec<String> {
            self.sent()
                .into_iter()
                .filter_map(|m| match m {
                    ClientMsg::FetchAsset { sha256, .. } => Some(sha256),
                    _ => None,
                })
                .collect()
        }

        fn entity(&mut self, name: &str) -> Option<Entity> {
            let world = self.app.world_mut();
            let mut q = world.query::<(Entity, &Name)>();
            q.iter(world)
                .find(|(_, n)| n.as_str() == name)
                .map(|(e, _)| e)
        }

        /// The scene's load of the stored file, once one was asked for.
        fn loading(&self, digest: &str) -> bool {
            let path = self.store.path().join(format!("{digest}.glb"));
            let path = format!("{}#Scene0", path.to_string_lossy().trim_start_matches('/'));
            self.app
                .world()
                .resource::<AssetServer>()
                .get_handle::<bevy::world_serialization::WorldAsset>(path)
                .is_some()
        }

        /// Run frames until `done`, a few seconds at most.
        fn until(&mut self, what: &str, done: impl Fn(&mut Self) -> bool) {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while !done(self) {
                assert!(std::time::Instant::now() < deadline, "timed out: {what}");
                self.app.update();
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }

    /// Part of a file, for the guest's first ask.
    fn chunk_at(digest: &str, bytes: &[u8], from: usize, to: usize) -> ServerMsg {
        ServerMsg::AssetChunk {
            sha256: digest.into(),
            req: 1,
            offset: from as u64,
            total: bytes.len() as u64,
            data: base64::engine::general_purpose::STANDARD.encode(&bytes[from..to]),
        }
    }

    fn recoloured(digest: &str) -> wt::MeshAssetRef {
        let mut mesh = wt::MeshAssetRef::new(format!("{digest}.glb"));
        mesh.sha256 = Some(digest.to_string());
        mesh.node_overrides = vec![wt::NodeOverride {
            node: "roof".into(),
            visible: Some(false),
            color: Some([1.0, 0.0, 0.0, 1.0]),
        }];
        mesh
    }

    fn overrides(guest: &mut Guest, e: Entity) -> Option<Vec<wt::NodeOverride>> {
        guest
            .app
            .world()
            .get::<localgpt_world_bevy::nodes::NodeOverrides>(e)
            .map(|o| o.0.clone())
    }

    /// Welcome, fetch, acknowledged chunks, the check off the main thread,
    /// the fill of the entity spawned while the file was missing (with its
    /// overrides), and a later host op that names the file again, which
    /// is found in the store and not asked for.
    #[test]
    fn a_guest_fetches_acknowledges_stores_and_fills_in_its_frames() {
        let mut guest = Guest::new();
        let bytes = b"glTF the host's terrain, recoloured".to_vec();
        let digest = crate::gen3d::mesh_file::sha256_hex(&bytes);
        let mut world = wt::WorldManifest::new("castle");
        let mut e = wt::WorldEntity::new(1, "terrain");
        e.mesh_asset = Some(recoloured(&digest));
        world.entities.push(e);
        guest.send(welcome(world, Some("session-asset:/")));
        assert_eq!(guest.fetches(), vec![digest.clone()]);
        let terrain = guest.entity("terrain").expect("spawned while missing");
        assert!(!guest.loading(&digest));

        guest.send(chunk_at(&digest, &bytes, 0, 10));
        guest.send(chunk_at(&digest, &bytes, 10, bytes.len()));
        let acks: Vec<u64> = guest
            .sent()
            .into_iter()
            .filter_map(|m| match m {
                ClientMsg::AssetAck { received, .. } => Some(received),
                _ => None,
            })
            .collect();
        assert_eq!(acks, vec![10, bytes.len() as u64]);
        guest.until("the file fills its entity", |g| g.loading(&digest));
        assert_eq!(
            std::fs::read(guest.store.path().join(format!("{digest}.glb"))).unwrap(),
            bytes
        );
        assert_eq!(
            overrides(&mut guest, terrain),
            Some(recoloured(&digest).node_overrides)
        );

        // The host spawns another entity on the same file.
        let mut copy = wt::WorldEntity::new(2, "copy");
        copy.mesh_asset = Some(recoloured(&digest));
        guest.send(ServerMsg::Ops {
            revision: 2,
            author: sync::Author::named("host"),
            ops: vec![wt::EditOp::spawn(copy)],
            client_seq: None,
        });
        assert!(guest.entity("copy").is_some());
        assert!(guest.fetches().is_empty(), "in the store: not asked for");
    }

    /// A patch giving an entity a file the guest lacks: the swap draws
    /// nothing yet and leaves the overrides out; the fill puts them on.
    #[test]
    fn a_swap_to_a_missing_file_gets_its_overrides_when_the_file_arrives() {
        let mut guest = Guest::new();
        let bytes = b"glTF a house".to_vec();
        let digest = crate::gen3d::mesh_file::sha256_hex(&bytes);
        let mut world = wt::WorldManifest::new("castle");
        world.entities.push(wt::WorldEntity::new(1, "house"));
        guest.send(welcome(world, Some("session-asset:/")));
        assert!(guest.fetches().is_empty());
        guest.send(ServerMsg::Ops {
            revision: 2,
            author: sync::Author::named("host"),
            ops: vec![wt::EditOp::ModifyEntity {
                id: wt::EntityId(1),
                patch: wt::EntityPatch {
                    mesh_asset: Some(Some(recoloured(&digest))),
                    ..Default::default()
                },
            }],
            client_seq: None,
        });
        assert_eq!(guest.fetches(), vec![digest.clone()]);
        let house = guest.entity("house").unwrap();
        assert_eq!(overrides(&mut guest, house), None);
        guest.send(chunk_at(&digest, &bytes, 0, bytes.len()));
        guest.until("the file fills the house", |g| g.loading(&digest));
        assert_eq!(
            overrides(&mut guest, house),
            Some(recoloured(&digest).node_overrides)
        );
    }

    /// An entity deleted while its file is on its way: the file is still
    /// checked and stored, and nothing is filled.
    #[test]
    fn an_entity_deleted_while_its_file_is_on_its_way_is_not_filled() {
        let mut guest = Guest::new();
        let bytes = b"glTF a tent".to_vec();
        let (world, digests) = world_naming(&[&bytes]);
        guest.send(welcome(world, Some("session-asset:/")));
        assert_eq!(guest.fetches(), digests);
        guest.send(ServerMsg::Ops {
            revision: 2,
            author: sync::Author::named("host"),
            ops: vec![wt::EditOp::DeleteEntity {
                id: wt::EntityId(1),
            }],
            client_seq: None,
        });
        guest.app.update();
        assert!(guest.entity("terrain0").is_none());
        guest.send(chunk_at(&digests[0], &bytes, 0, bytes.len()));
        let path = guest.store.path().join(format!("{}.glb", digests[0]));
        guest.until("the file is stored", |_| path.is_file());
        for _ in 0..5 {
            guest.app.update();
        }
        assert!(!guest.loading(&digests[0]), "nothing to fill");
    }

    /// A snapshot after a fetch started respawns the entity, asks for
    /// nothing twice, and the rest of the file fills the new entity.
    #[test]
    fn a_snapshot_mid_fetch_asks_once_and_fills_the_respawned_entity() {
        let mut guest = Guest::new();
        let bytes = b"glTF a long bridge over the river".to_vec();
        let (world, digests) = world_naming(&[&bytes]);
        guest.send(welcome(world.clone(), Some("session-asset:/")));
        assert_eq!(guest.fetches(), digests);
        guest.send(chunk_at(&digests[0], &bytes, 0, 8));
        let before = guest.entity("terrain0").unwrap();
        guest.send(ServerMsg::Snapshot {
            revision: 5,
            world: Box::new(world),
        });
        guest.app.update();
        assert!(guest.fetches().is_empty(), "already on its way");
        let after = guest.entity("terrain0").expect("respawned");
        assert_ne!(before, after);
        guest.send(chunk_at(&digests[0], &bytes, 8, bytes.len()));
        guest.until("the respawned entity is filled", |g| g.loading(&digests[0]));
    }

    #[test]
    fn a_guest_of_a_host_that_serves_no_files_asks_for_none() {
        let store = tempfile::tempdir().unwrap();
        let (world, _) = world_naming(&[b"glTF"]);
        let mut client = client();
        let mut log = ClientPanelLog::default();
        let mut files = GuestFiles::default();
        handle_server_msg(
            &mut client,
            &mut log,
            &mut files,
            Some(store.path()),
            welcome(world, None),
        );
        assert!(files.requests(std::time::Instant::now()).is_empty());
    }

    fn panel_says(guest: &Guest, what: &str) -> bool {
        guest
            .app
            .world()
            .resource::<ClientPanelLog>()
            .entries
            .iter()
            .any(|e| matches!(e, ClientEntry::Error(text) if text.contains(what)))
    }

    /// A file whose bytes are not its digest's, found by the check off the
    /// main thread: not stored, and the panel says so.
    #[test]
    fn a_file_with_wrong_bytes_is_refused_on_the_panel() {
        let mut guest = Guest::new();
        let (world, digests) = world_naming(&[b"glTF the true bytes"]);
        guest.send(welcome(world, Some("session-asset:/")));
        assert_eq!(guest.fetches(), digests);
        guest.send(chunk(&digests[0], 1, b"glTF the fake bytes"));
        guest.until("the panel says it was refused", |g| {
            panel_says(g, "was refused")
        });
        assert!(
            !guest
                .store
                .path()
                .join(format!("{}.glb", digests[0]))
                .exists()
        );
        assert!(!guest.loading(&digests[0]));
    }

    /// A Gen guest's frame sends the last acknowledgement of one file and
    /// the request for the next together; against the host's own file
    /// server, no request is told busy and every file arrives.
    #[test]
    fn a_guest_with_many_files_is_never_told_busy_by_its_own_last_ack() {
        use super::super::asset_serve::{FileServer, tests::guest as conn};
        let mut guest = Guest::new();
        let host = tempfile::tempdir().unwrap();
        let bodies: Vec<Vec<u8>> = (0..8u8)
            .map(|i| format!("glTF file number {i}").into_bytes())
            .collect();
        for b in &bodies {
            let d = crate::gen3d::mesh_file::sha256_hex(b);
            std::fs::write(host.path().join(format!("{d}.glb")), b).unwrap();
        }
        let refs: Vec<&[u8]> = bodies.iter().map(Vec::as_slice).collect();
        let (world, digests) = world_naming(&refs);
        let server = FileServer::default();
        let mut wire = conn();
        guest.send(welcome(world, Some("session-asset:/")));
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        let stored = |g: &Guest| {
            digests
                .iter()
                .all(|d| g.store.path().join(format!("{d}.glb")).is_file())
        };
        while !stored(&guest) {
            assert!(std::time::Instant::now() < deadline, "timed out");
            for msg in guest.sent() {
                match msg {
                    ClientMsg::FetchAsset { sha256, req } => assert_eq!(
                        server.request(
                            1,
                            &sha256,
                            req,
                            vec![host.path().into()],
                            wire.conn.clone()
                        ),
                        Ok(()),
                        "told busy"
                    ),
                    ClientMsg::AssetAck {
                        sha256,
                        req,
                        received,
                    } => server.ack(1, &sha256, req, received),
                    other => panic!("{other:?}"),
                }
            }
            // What the host sent arrives, a frame's worth at a time.
            let frames: Vec<String> = std::iter::from_fn(|| wire.files.try_recv().ok())
                .chain(std::iter::from_fn(|| wire.control.try_recv().ok()))
                .map(|f| f.text)
                .collect();
            for text in frames {
                let msg: ServerMsg = serde_json::from_str(&text).unwrap();
                assert!(
                    !matches!(msg, ServerMsg::AssetUnavailable { .. }),
                    "{msg:?}"
                );
                guest.events.send(ClientEvent::Msg(msg)).unwrap();
            }
            guest.app.update();
            std::thread::sleep(Duration::from_millis(2));
        }
        server.forget(1);
    }

    /// A refused file is asked for again only when a spawn or a patch
    /// names it afresh: a patch that keeps the file and recolours a node
    /// does not.
    #[test]
    fn a_recolour_does_not_ask_again_for_a_refused_file() {
        let mut guest = Guest::new();
        let bytes = b"glTF a house the host lacks".to_vec();
        let digest = crate::gen3d::mesh_file::sha256_hex(&bytes);
        let mut world = wt::WorldManifest::new("castle");
        let mut e = wt::WorldEntity::new(1, "house");
        let mut mesh = wt::MeshAssetRef::new(format!("{digest}.glb"));
        mesh.sha256 = Some(digest.clone());
        e.mesh_asset = Some(mesh);
        world.entities.push(e);
        guest.send(welcome(world, Some("session-asset:/")));
        assert_eq!(guest.fetches(), vec![digest.clone()]);
        guest.send(ServerMsg::AssetUnavailable {
            sha256: digest.clone(),
            req: 1,
            reason: "the host does not have it".into(),
            retry: false,
        });
        let patch = |mesh: wt::MeshAssetRef| wt::EditOp::ModifyEntity {
            id: wt::EntityId(1),
            patch: wt::EntityPatch {
                mesh_asset: Some(Some(mesh)),
                ..Default::default()
            },
        };
        for revision in 2..5 {
            guest.send(ServerMsg::Ops {
                revision,
                author: sync::Author::named("host"),
                ops: vec![patch(recoloured(&digest))],
                client_seq: None,
            });
        }
        assert!(
            guest.fetches().is_empty(),
            "a recolour names nothing afresh"
        );
        let other = crate::gen3d::mesh_file::sha256_hex(b"glTF another house");
        guest.send(ServerMsg::Ops {
            revision: 5,
            author: sync::Author::named("host"),
            ops: vec![patch(recoloured(&other))],
            client_seq: None,
        });
        assert_eq!(guest.fetches(), vec![other]);
    }

    /// A guest that drops a fetch (a chunk it cannot take) cancels it at
    /// the host; a queued note keeps an ask alive; once disconnected, the
    /// guest asks for nothing and says nothing more about files.
    #[test]
    fn a_dropped_fetch_is_cancelled_and_a_closed_guest_asks_nothing() {
        let mut guest = Guest::new();
        let (world, digests) = world_naming(&[b"glTF one", b"glTF two", b"glTF three"]);
        guest.send(welcome(world, Some("session-asset:/")));
        assert_eq!(guest.fetches(), digests[..2].to_vec());
        // The host says the first waits in its queue: it is alive until a
        // while the host is heard from, and the second, unanswered, until
        // its own limit.
        guest.send(ServerMsg::AssetQueued {
            sha256: digests[0].clone(),
            req: 1,
        });
        {
            let mut files = guest.app.world_mut().resource_mut::<GuestFiles>();
            let now = std::time::Instant::now();
            assert!(files.expire(now + sync::assets::FETCH_IDLE / 2).is_empty());
            assert!(files.expire(now + sync::assets::FETCH_IDLE * 3).len() == 1);
        }
        // A chunk the guest cannot take: dropped, the host told, the panel
        // too.
        guest.send(ServerMsg::AssetChunk {
            sha256: digests[1].clone(),
            req: 2,
            offset: 5,
            total: 10,
            data: base64::engine::general_purpose::STANDARD.encode(b"abc"),
        });
        let sent = guest.sent();
        assert!(
            sent.iter().any(
                |m| matches!(m, ClientMsg::AssetCancel { sha256, .. } if *sha256 == digests[1])
            )
        );
        assert!(panel_says(&guest, "was refused"));
        // Disconnected: nothing more is asked for, or said about files.
        guest
            .events
            .send(ClientEvent::Closed("host left".into()))
            .unwrap();
        guest.app.update();
        let said = guest.app.world().resource::<ClientPanelLog>().entries.len();
        {
            let mut files = guest.app.world_mut().resource_mut::<GuestFiles>();
            let later = std::time::Instant::now() + sync::assets::FETCH_UNANSWERED;
            assert!(files.expire(later).is_empty());
            assert!(files.requests(later).is_empty());
        }
        for _ in 0..3 {
            guest.app.update();
        }
        assert!(guest.fetches().is_empty());
        assert_eq!(
            guest.app.world().resource::<ClientPanelLog>().entries.len(),
            said
        );
    }

    /// An entity spawned in the frame its file's check finishes loads the
    /// file once: by itself, as the file is in the store when the ops
    /// spawn it, and never filled a second time.
    #[test]
    fn a_spawn_in_the_frame_a_file_lands_loads_it_once() {
        let mut guest = Guest::new();
        let bytes = b"glTF a lighthouse".to_vec();
        let (world, digests) = world_naming(&[&bytes]);
        let d = digests[0].clone();
        guest.send(welcome(world, Some("session-asset:/")));
        assert_eq!(guest.fetches(), digests);
        let first = guest.entity("terrain0").unwrap();
        // The last chunk, handled in a frame; the check runs off it.
        guest
            .events
            .send(ClientEvent::Msg(chunk(&d, 1, &bytes)))
            .unwrap();
        guest.app.update();
        let path = guest.store.path().join(format!("{d}.glb"));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !path.is_file() {
            assert!(std::time::Instant::now() < deadline, "never stored");
            std::thread::sleep(Duration::from_millis(2));
        }
        std::thread::sleep(Duration::from_millis(50));
        // One frame: the check is done, and an op spawns a copy.
        let mut copy = wt::WorldEntity::new(2, "copy");
        let mut mesh = wt::MeshAssetRef::new(format!("{d}.glb"));
        mesh.sha256 = Some(d.clone());
        copy.mesh_asset = Some(mesh);
        guest.send(ServerMsg::Ops {
            revision: 2,
            author: sync::Author::named("host"),
            ops: vec![wt::EditOp::spawn(copy)],
            client_seq: None,
        });
        let copy = guest.entity("copy").expect("spawned");
        let pending = guest
            .app
            .world()
            .resource::<crate::gen3d::plugin::PendingGltfLoads>();
        assert_eq!(pending.fill_count(first), 1, "the waiting entity is filled");
        assert_eq!(pending.fill_count(copy), 1, "the copy loads it once");
        guest.app.update();
        let pending = guest
            .app
            .world()
            .resource::<crate::gen3d::plugin::PendingGltfLoads>();
        assert!(pending.fill_count(copy) <= 1, "and is not filled again");
    }

    #[test]
    fn a_file_stored_before_its_check_is_seen_fills_nothing_twice() {
        let mut guest = Guest::new();
        let bytes = b"glTF a windmill".to_vec();
        let (world, digests) = world_naming(&[&bytes]);
        let d = digests[0].clone();
        guest.send(welcome(world, Some("session-asset:/")));
        let first = guest.entity("terrain0").unwrap();
        guest
            .events
            .send(ClientEvent::Msg(chunk(&d, 1, &bytes)))
            .unwrap();
        guest.app.update();
        let path = guest.store.path().join(format!("{d}.glb"));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            guest.app.update();
            let pending = guest
                .app
                .world()
                .resource::<crate::gen3d::plugin::PendingGltfLoads>();
            if pending.fill_count(first) > 0 {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "never filled");
            std::thread::sleep(Duration::from_millis(2));
        }
        // A copy spawned once the file is on disk loads it by itself.
        let mut copy = wt::WorldEntity::new(2, "copy");
        let mut mesh = wt::MeshAssetRef::new(format!("{d}.glb"));
        mesh.sha256 = Some(d.clone());
        copy.mesh_asset = Some(mesh);
        guest.send(ServerMsg::Ops {
            revision: 2,
            author: sync::Author::named("host"),
            ops: vec![wt::EditOp::spawn(copy)],
            client_seq: None,
        });
        let copy = guest.entity("copy").expect("spawned");
        // The same file lands again, as a check finishing a frame after
        // the spawn found the file would: neither entity is filled twice.
        guest
            .app
            .world_mut()
            .resource_mut::<GuestFiles>()
            .land(&d, path);
        guest.app.update();
        let pending = guest
            .app
            .world()
            .resource::<crate::gen3d::plugin::PendingGltfLoads>();
        assert_eq!(pending.fill_count(first), 1, "the first entity once");
        assert_eq!(pending.fill_count(copy), 1, "the copy once");
    }

    /// An entity whose load failed (a bad copy of the file elsewhere) is
    /// filled when the right file arrives: the failed load does not count
    /// as one on its way, whether its file was missing or present but
    /// corrupt.
    #[test]
    fn a_failed_load_does_not_keep_the_right_file_out() {
        let bad = tempfile::tempdir().unwrap();
        let corrupt = bad.path().join("corrupt.glb");
        std::fs::write(&corrupt, CORRUPT).unwrap();
        // Under the harness's asset root, `/`.
        let corrupt = corrupt.strip_prefix("/").unwrap().display().to_string();
        for path in ["no/such/file.glb".to_string(), corrupt] {
            a_failed_load_lets_the_right_file_fill(&path);
        }
    }

    fn a_failed_load_lets_the_right_file_fill(path: &str) {
        let mut guest = Guest::new();
        let bytes = b"glTF a granary".to_vec();
        let (world, digests) = world_naming(&[&bytes]);
        let d = digests[0].clone();
        guest.send(welcome(world, Some("session-asset:/")));
        let first = guest.entity("terrain0").unwrap();
        // A load for it that can only fail.
        let handle = guest
            .app
            .world()
            .resource::<AssetServer>()
            .load::<bevy::world_serialization::WorldAsset>(format!("{path}#Scene0"));
        guest
            .app
            .world_mut()
            .resource_mut::<crate::gen3d::plugin::PendingGltfLoads>()
            .fill(handle.clone(), "terrain0", path, first);
        guest.until("the load fails", |g| {
            let world = g.app.world();
            let server = world.resource::<AssetServer>();
            !world
                .resource::<crate::gen3d::plugin::PendingGltfLoads>()
                .fills(first, server)
        });
        guest
            .events
            .send(ClientEvent::Msg(chunk(&d, 1, &bytes)))
            .unwrap();
        guest.until("the right file fills it", |g| {
            g.app
                .world()
                .resource::<crate::gen3d::plugin::PendingGltfLoads>()
                .fill_count(first)
                == 2
        });
    }
}
