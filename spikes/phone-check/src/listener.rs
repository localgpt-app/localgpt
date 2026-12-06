//! The Mac's side of the check: a stand-in for LocalGPT's listener with the
//! channel's responder (design 5.1), on its own port.
//!
//! - `GET /channel` only, a WebSocket of binary messages, under today's
//!   Origin rule and design 3.3's Host check (an IP address of this port, or
//!   `localhost`).
//! - It answers message 1 with the key in use. Swapped to the other key
//!   (`k`), it cannot read message 1 and closes with 4001 "handshake
//!   failed", as a LocalGPT whose key file was remade would; it then counts
//!   anything the phone still sends on that socket (the check wants none).
//! - Inside: `pair` with the one-time code (ten minutes, once, kept as a
//!   hash), or `hello` from a paired key; `remote.welcome` with
//!   `"scope": "camera"` and `"motion": 1`, or `remote.denied` with a
//!   `reason`. Then samples are decomposed as contract 3.3 does, each step is
//!   judged, and `check.verdict` goes back to the phone.
//! - It logs no key, code or message body: the log holds counts, angles,
//!   rates and the phone's own facts.

use std::collections::VecDeque;
use std::io::Write as _;
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tungstenite::protocol::CloseFrame;
use tungstenite::protocol::frame::coding::CloseCode;
use tungstenite::{Message, WebSocket};

use crate::channel::{
    self, CLOSE_HANDSHAKE_FAILED, CLOSE_REASON, Keypair, Session, hex, short_key, unhex,
};
use crate::decompose::Decomposer;
use crate::wire::{self, Sample};

pub const PORT: u16 = 9890;
const PAIRING: Duration = Duration::from_secs(600);
const HELLO: Duration = Duration::from_secs(10);
const PING: Duration = Duration::from_secs(5);
const SILENT: Duration = Duration::from_secs(15);

pub struct Config {
    pub bind: IpAddr,
    pub port: u16,
    /// Where the keys and the paired phones are kept (mode 0600); `None`
    /// keeps them in memory (tests).
    pub state: Option<PathBuf>,
    /// `phone-check-log.jsonl`, or none.
    pub log: Option<PathBuf>,
    /// Print what happens to stdout.
    pub print: bool,
}

/// What survives a restart: two key pairs and the paired phones. Never in
/// the repository, never in the log.
#[derive(Serialize, Deserialize, Default)]
struct Saved {
    main: String,
    other: String,
    devices: Vec<Device>,
}

#[derive(Serialize, Deserialize, Clone)]
struct Device {
    id: String,
    public: String,
    name: String,
}

/// What the connections and the console share.
struct State {
    main: Keypair,
    other: Keypair,
    using_other: bool,
    devices: Vec<Device>,
    /// The code on show: its hash and until when.
    code: Option<(String, Instant)>,
    path: Option<PathBuf>,
    log: Option<std::fs::File>,
    print: bool,
    started: Instant,
    counters: Counters,
    judge: Judge,
    next_conn: u64,
}

/// What the tests and step 2 count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    pub connections: u64,
    /// First messages that could not be read: each closed with 4001.
    pub handshake_failed: u64,
    /// Messages a phone sent on such a socket after its first (none wanted).
    pub sent_after_failure: u64,
    pub paired: u64,
    pub welcomed: u64,
    pub denied: u64,
    pub samples: u64,
    /// Sockets closed because a message failed to open.
    pub broken: u64,
}

impl State {
    fn key(&self) -> &Keypair {
        if self.using_other {
            &self.other
        } else {
            &self.main
        }
    }

    fn log(&mut self, event: &str, mut fields: Value) {
        let at_ms = self.started.elapsed().as_millis() as u64;
        if let Some(map) = fields.as_object_mut() {
            map.insert("at_ms".into(), json!(at_ms));
            map.insert("event".into(), json!(event));
        }
        if let Some(file) = self.log.as_mut() {
            let _ = writeln!(file, "{fields}");
        }
    }

    fn say(&self, line: &str) {
        if self.print {
            println!("{line}");
        }
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let saved = Saved {
            main: hex(&self.main.private),
            other: hex(&self.other.private),
            devices: self.devices.clone(),
        };
        if let Err(e) = write_private(
            path,
            &serde_json::to_string_pretty(&saved).unwrap_or_default(),
        ) {
            self.say(&format!("listener: couldn't save its keys: {e}"));
        }
    }
}

fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(&tmp)?.write_all(text.as_bytes())?;
    std::fs::rename(&tmp, path)
}

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("the system's randomness");
    b
}

fn sha(text: &str) -> String {
    hex(&Sha256::digest(text.as_bytes()))
}

pub struct Listener {
    state: Arc<Mutex<State>>,
    pub port: u16,
    stop: Arc<AtomicBool>,
}

impl Listener {
    pub fn start(config: Config) -> std::io::Result<Listener> {
        let saved: Option<Saved> = config
            .state
            .as_deref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str(&t).ok());
        let pair = |hexed: Option<&str>| {
            hexed
                .and_then(unhex::<32>)
                .map(Keypair::from_private)
                .unwrap_or_else(Keypair::generate)
        };
        let main = pair(saved.as_ref().map(|s| s.main.as_str()));
        let other = pair(saved.as_ref().map(|s| s.other.as_str()));
        let log = match &config.log {
            Some(p) => Some(
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(p)?,
            ),
            None => None,
        };
        let state = State {
            main,
            other,
            using_other: false,
            devices: saved.map(|s| s.devices).unwrap_or_default(),
            code: None,
            path: config.state.clone(),
            log,
            print: config.print,
            started: Instant::now(),
            counters: Counters::default(),
            judge: Judge::default(),
            next_conn: 0,
        };
        state.save();
        let socket = TcpListener::bind((config.bind, config.port))?;
        let port = socket.local_addr()?.port();
        let state = Arc::new(Mutex::new(state));
        let stop = Arc::new(AtomicBool::new(false));
        {
            let state = Arc::clone(&state);
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                for stream in socket.incoming() {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    let Ok(stream) = stream else { continue };
                    let state = Arc::clone(&state);
                    std::thread::spawn(move || serve(stream, port, state));
                }
            });
        }
        let listener = Listener { state, port, stop };
        {
            // One guard: a second lock in the same statement would deadlock.
            let mut s = listener.state();
            let phones = s.devices.len();
            s.log("start", json!({"port": port, "paired_phones": phones}));
        }
        Ok(listener)
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().expect("state")
    }

    /// Swaps the key in use for the other one; true while the other is in use.
    pub fn swap_key(&self) -> bool {
        let mut s = self.state();
        s.using_other = !s.using_other;
        let using_other = s.using_other;
        s.log(
            "key",
            json!({"in_use": if using_other { "other" } else { "own" }}),
        );
        using_other
    }

    /// A fresh one-time code; the old one stops working.
    pub fn new_code(&self) -> String {
        let code = hex(&random::<16>());
        let mut s = self.state();
        s.code = Some((sha(&code), Instant::now() + PAIRING));
        s.log("code", json!({"minutes": 10}));
        code
    }

    /// The listener's own public key (the one the link carries).
    pub fn public(&self) -> [u8; 32] {
        self.state().main.public
    }

    pub fn link(&self, ip: IpAddr, code: &str) -> String {
        let host = match ip {
            IpAddr::V6(v6) => format!("[{v6}]"),
            v4 => v4.to_string(),
        };
        format!(
            "http://{host}:{}/#camera={code}&key={}",
            self.port,
            hex(&self.public())
        )
    }

    pub fn counters(&self) -> Counters {
        self.state().counters
    }

    /// Lines for the console, once a second: rate, pan, tilt, roll, screen
    /// and the sticks.
    pub fn second(&self) -> Option<String> {
        let mut s = self.state();
        let line = s.judge.second()?;
        let (text, fields) = line;
        s.log("second", fields);
        Some(text)
    }

    pub fn forget_phones(&self) {
        let mut s = self.state();
        s.devices.clear();
        s.save();
        s.log("forgot", json!({}));
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Wakes the accept loop so it sees the stop.
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

/// Today's rule: refused when an `Origin` is sent and is not this `Host`.
fn foreign(origin: Option<&str>, host: &str) -> bool {
    let Some(origin) = origin else { return false };
    origin
        .split("://")
        .nth(1)
        .unwrap_or(origin)
        .trim_end_matches('/')
        != host
}

/// Design 3.3: `Host` names this port at an IP address or at `localhost`.
pub fn host_ok(host: &str, port: u16) -> bool {
    if let Ok(addr) = host.parse::<SocketAddr>() {
        return addr.port() == port;
    }
    host.strip_prefix("localhost:")
        .and_then(|p| p.parse::<u16>().ok())
        .is_some_and(|p| p == port)
}

type Ws = WebSocket<TcpStream>;

fn serve(stream: TcpStream, port: u16, state: Arc<Mutex<State>>) {
    let peer = stream.peer_addr().ok();
    let mut head = [0u8; 16];
    let n = stream.peek(&mut head).unwrap_or(0);
    if !head[..n].starts_with(b"GET /channel") {
        let mut stream = stream;
        let _ = stream
            .write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
        return;
    }
    let check = |request: &Request, response: Response| -> Result<Response, ErrorResponse> {
        let get = |name: &str| request.headers().get(name).and_then(|v| v.to_str().ok());
        let host = get("host").unwrap_or("");
        if foreign(get("origin"), host) || !host_ok(host, port) {
            let mut refused = ErrorResponse::new(None);
            *refused.status_mut() = tungstenite::http::StatusCode::FORBIDDEN;
            return Err(refused);
        }
        Ok(response)
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let Ok(mut ws) = tungstenite::accept_hdr(stream, check) else {
        state
            .lock()
            .expect("state")
            .log("refused", json!({"why": "origin, host or upgrade"}));
        return;
    };
    let conn = {
        let mut s = state.lock().expect("state");
        s.next_conn += 1;
        s.counters.connections += 1;
        let conn = s.next_conn;
        let from = peer.map(|p| p.ip().to_string()).unwrap_or_default();
        s.log("connection", json!({"conn": conn, "from": from}));
        conn
    };
    let deadline = Instant::now() + HELLO;
    let Some(msg1) = read_binary(&mut ws, deadline) else {
        let _ = ws.close(None);
        return;
    };
    let key = state.lock().expect("state").key().clone();
    let (mut session, msg2) = match channel::respond(&key, &msg1) {
        Ok(ok) => ok,
        Err(_) => {
            refuse_handshake(&mut ws, conn, &state);
            return;
        }
    };
    if ws.send(Message::Binary(msg2.into())).is_err() {
        return;
    }
    let first = match read_sealed(&mut ws, &mut session, deadline) {
        Ok(Some(v)) => v,
        _ => {
            let _ = ws.close(None);
            return;
        }
    };
    let phone = hex(&session.remote_static());
    let welcomed = {
        let mut s = state.lock().expect("state");
        match wire::kind(&first) {
            "pair" => {
                let code = first["code"].as_str().unwrap_or_default();
                let current = s
                    .code
                    .as_ref()
                    .is_some_and(|(hash, until)| *hash == sha(code) && Instant::now() < *until);
                if current {
                    s.code = None;
                    let name = wire::clean_name(first["name"].as_str().unwrap_or_default());
                    let name = if name.is_empty() {
                        "A phone".to_string()
                    } else {
                        name
                    };
                    let id = hex(&random::<4>());
                    s.devices.retain(|d| d.public != phone);
                    s.devices.push(Device {
                        id: id.clone(),
                        public: phone.clone(),
                        name: name.clone(),
                    });
                    s.save();
                    s.counters.paired += 1;
                    s.log("paired", json!({"conn": conn, "device": id, "name": name}));
                    s.say(&format!(
                        "listener: paired with {name} ({id}) over the channel"
                    ));
                    Ok((id, name, true))
                } else {
                    Err((
                        "bad-code",
                        "That code is used or expired: show a new one on the computer.",
                    ))
                }
            }
            "hello" => match s.devices.iter().find(|d| d.public == phone) {
                Some(d) => Ok((d.id.clone(), d.name.clone(), false)),
                None => Err((
                    "unknown",
                    "This computer forgot this phone: paste a new link.",
                )),
            },
            _ => Err(("bad-code", "Say hello or pair first.")),
        }
    };
    let (device, name, paired_now) = match welcomed {
        Ok(ok) => ok,
        Err((reason, why)) => {
            let mut s = state.lock().expect("state");
            s.counters.denied += 1;
            s.log("denied", json!({"conn": conn, "reason": reason}));
            s.say(&format!("listener: denied a phone ({reason})"));
            drop(s);
            let _ = send_sealed(
                &mut ws,
                &mut session,
                &json!({"t": "remote.denied", "why": why, "reason": reason}),
            );
            let _ = ws.close(None);
            let _ = ws.flush();
            return;
        }
    };
    {
        let mut s = state.lock().expect("state");
        s.counters.welcomed += 1;
        s.judge.connected(conn, paired_now);
        s.log("welcome", json!({"conn": conn, "device": device, "by": if paired_now { "pair" } else { "hello" }}));
        if !paired_now {
            s.say(&format!("listener: {name} ({device}) said hello"));
        }
    }
    let welcome = json!({"t": "remote.welcome", "device": device, "name": name, "scope": "camera", "motion": 1});
    if send_sealed(&mut ws, &mut session, &welcome).is_err() {
        return;
    }
    let why = session_loop(&mut ws, &mut session, conn, &state);
    let mut s = state.lock().expect("state");
    s.log("closed", json!({"conn": conn, "why": why}));
    s.say(&format!("listener: connection {conn} closed ({why})"));
}

/// The first message did not read: close with 4001, then count whatever
/// the phone still sends before it closes too.
fn refuse_handshake(ws: &mut Ws, conn: u64, state: &Arc<Mutex<State>>) {
    let frame = CloseFrame {
        code: CloseCode::from(CLOSE_HANDSHAKE_FAILED),
        reason: CLOSE_REASON.into(),
    };
    let _ = ws.close(Some(frame));
    let _ = ws.flush();
    let mut after = 0u64;
    let until = Instant::now() + Duration::from_millis(500);
    while Instant::now() < until {
        match ws.read() {
            Ok(Message::Binary(_)) | Ok(Message::Text(_)) => after += 1,
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break,
        }
    }
    let mut s = state.lock().expect("state");
    s.counters.handshake_failed += 1;
    s.counters.sent_after_failure += after;
    let in_use = if s.using_other { "other" } else { "own" };
    s.log(
        "handshake_failed",
        json!({"conn": conn, "key_in_use": in_use, "sent_after": after}),
    );
    s.say(&format!(
        "listener: couldn't read a first message with the {in_use} key: closed with \"handshake failed\" ({after} sent after)"
    ));
}

fn read_binary(ws: &mut Ws, deadline: Instant) -> Option<Vec<u8>> {
    while Instant::now() < deadline {
        match ws.read() {
            Ok(Message::Binary(b)) => return Some(b.to_vec()),
            Ok(Message::Text(_)) | Ok(Message::Close(_)) => return None,
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return None,
        }
    }
    None
}

fn send_sealed(ws: &mut Ws, session: &mut Session, v: &Value) -> Result<(), String> {
    let bytes = serde_json::to_vec(v).map_err(|e| e.to_string())?;
    for piece in session.seal(&bytes).map_err(|e| e.to_string())? {
        ws.send(Message::Binary(piece.into()))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn read_sealed(
    ws: &mut Ws,
    session: &mut Session,
    deadline: Instant,
) -> Result<Option<Value>, String> {
    while Instant::now() < deadline {
        match ws.read() {
            Ok(Message::Binary(piece)) => {
                if let Some(bytes) = session.open(&piece).map_err(|e| e.to_string())? {
                    return serde_json::from_slice(&bytes)
                        .map(Some)
                        .map_err(|e| e.to_string());
                }
            }
            Ok(Message::Text(_)) | Ok(Message::Close(_)) => return Err("closed".into()),
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(None)
}

/// After the welcome: pings, samples, steps, until the phone goes.
fn session_loop(
    ws: &mut Ws,
    session: &mut Session,
    conn: u64,
    state: &Arc<Mutex<State>>,
) -> String {
    let _ = ws
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(250)));
    let mut last_heard = Instant::now();
    let mut last_ping = Instant::now();
    loop {
        if last_ping.elapsed() >= PING {
            last_ping = Instant::now();
            if ws.send(Message::Ping(Vec::new().into())).is_err() {
                return "the phone went".into();
            }
        }
        if last_heard.elapsed() >= SILENT {
            let _ = ws.close(None);
            return "silent for 15 s".into();
        }
        match ws.read() {
            Ok(Message::Binary(piece)) => {
                last_heard = Instant::now();
                match session.open(&piece) {
                    Ok(Some(bytes)) => {
                        let Ok(v) = serde_json::from_slice::<Value>(&bytes) else {
                            let _ = ws.close(None);
                            return "a message did not parse".into();
                        };
                        let replies = {
                            let mut s = state.lock().expect("state");
                            handle(&mut s, conn, &v)
                        };
                        for r in replies {
                            if send_sealed(ws, session, &r).is_err() {
                                return "the phone went".into();
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(e) => {
                        state.lock().expect("state").counters.broken += 1;
                        let _ = ws.close(None);
                        let _ = ws.flush();
                        return e.to_string();
                    }
                }
            }
            Ok(Message::Text(_)) => {
                let _ = ws.close(None);
                return "plain text on the channel".into();
            }
            Ok(Message::Close(_)) => return "closed by the phone".into(),
            Ok(_) => last_heard = Instant::now(),
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(tungstenite::Error::ConnectionClosed) => return "closed".into(),
            Err(e) => return e.to_string(),
        }
    }
}

/// One message from a welcomed phone; the replies to send.
fn handle(s: &mut State, conn: u64, v: &Value) -> Vec<Value> {
    match wire::kind(v) {
        "ready" => {
            s.log("ready", json!({"conn": conn}));
            vec![]
        }
        "motion.samples" => {
            let samples: Vec<Sample> = v
                .get("samples")
                .cloned()
                .and_then(|s| serde_json::from_value(s).ok())
                .unwrap_or_default();
            s.counters.samples += samples.len() as u64;
            for sample in &samples {
                s.judge.sample(conn, sample);
            }
            vec![]
        }
        "check.facts" => {
            s.log("facts", scrub(v.get("facts").cloned().unwrap_or_default()));
            s.say("listener: the phone's facts are in the log");
            vec![]
        }
        "check.step" | "check.record" => {
            let counters = s.counters;
            let verdicts = s.judge.step(conn, v, counters);
            let mut replies = Vec::new();
            for verdict in verdicts {
                let line = format!(
                    "listener: step {} {}: {}",
                    verdict.step,
                    if verdict.pass {
                        "passes"
                    } else if verdict.recorded {
                        "recorded"
                    } else {
                        "FAILS"
                    },
                    verdict.why
                );
                s.say(&line);
                s.log(
                    "step",
                    json!({"step": verdict.step, "pass": verdict.pass, "recorded": verdict.recorded, "why": verdict.why, "numbers": verdict.numbers}),
                );
                replies.push(json!({"t": "check.verdict", "step": verdict.step, "pass": verdict.pass, "recorded": verdict.recorded, "why": verdict.why}));
            }
            replies
        }
        other => {
            s.log("unknown", json!({"conn": conn, "t": other}));
            vec![]
        }
    }
}

/// Drops any field that could hold a secret, whatever the phone sent.
fn scrub(mut v: Value) -> Value {
    if let Some(map) = v.as_object_mut() {
        map.retain(|k, _| !matches!(k.as_str(), "key" | "code" | "link" | "private"));
        for value in map.values_mut() {
            *value = scrub(value.take());
        }
    }
    v
}

/// One sample as the judge keeps it.
#[derive(Clone, Copy, Debug)]
struct Rec {
    seq: u64,
    s: f64,
    pan: f64,
    tilt: f64,
    roll: f64,
    alpha: f64,
    screen: u16,
    mv: [f64; 3],
}

pub struct Verdict {
    pub step: u32,
    pub pass: bool,
    /// Measured and kept, with no threshold (drift).
    pub recorded: bool,
    pub why: String,
    pub numbers: Value,
}

/// The run sheet's judge (README.md, design 5.2).
#[derive(Default)]
struct Judge {
    conn: u64,
    decomposer: Decomposer,
    /// Samples of this connection, the last two minutes.
    recs: VecDeque<Rec>,
    first_seq: Option<u64>,
    paired_now: bool,
    step4_pan: Option<f64>,
    step4_screen: Option<u16>,
    step2_failed_before: Option<(u64, u64)>,
    phases: Vec<(String, Rec, String)>,
    conn_at_12: Option<u64>,
    printed: Option<Instant>,
}

fn mean(values: impl Iterator<Item = f64>) -> f64 {
    let (sum, n) = values.fold((0.0, 0usize), |(s, n), v| (s + v, n + 1));
    if n == 0 { f64::NAN } else { sum / n as f64 }
}

fn wrap180(a: f64) -> f64 {
    let mut a = (a + 180.0).rem_euclid(360.0) - 180.0;
    if a <= -180.0 {
        a += 360.0;
    }
    a
}

impl Judge {
    fn connected(&mut self, conn: u64, paired_now: bool) {
        self.conn = conn;
        self.decomposer = Decomposer::default();
        self.recs.clear();
        self.first_seq = None;
        self.paired_now = paired_now;
        self.phases.clear();
    }

    fn sample(&mut self, conn: u64, sample: &Sample) {
        if conn != self.conn {
            return;
        }
        self.first_seq.get_or_insert(sample.seq);
        let pose = self.decomposer.push(sample.o, sample.screen as f64);
        let alpha = match self.recs.back() {
            Some(prev) => prev.alpha + wrap180(sample.o[0] - wrap180(prev.alpha)),
            None => sample.o[0],
        };
        self.recs.push_back(Rec {
            seq: sample.seq,
            s: sample.s,
            pan: pose.pan,
            tilt: pose.tilt,
            roll: pose.roll,
            alpha,
            screen: sample.screen,
            mv: sample.mv,
        });
        while self
            .recs
            .front()
            .is_some_and(|r| sample.s - r.s > 120_000.0)
        {
            self.recs.pop_front();
        }
    }

    /// The last second, for the console and the log.
    fn second(&mut self) -> Option<(String, Value)> {
        if self
            .printed
            .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
        {
            return None;
        }
        let last = *self.recs.back()?;
        self.printed = Some(Instant::now());
        let window: Vec<&Rec> = self
            .recs
            .iter()
            .filter(|r| last.s - r.s <= 1000.0)
            .collect();
        let rate = rate(&window);
        let text = format!(
            "rate {rate:5.1}/s  pan {:7.1}  tilt {:6.1}  roll {:6.1}  screen {:3}  move [{:.2}, {:.2}, {:.2}]",
            last.pan, last.tilt, last.roll, last.screen, last.mv[0], last.mv[1], last.mv[2]
        );
        let fields = json!({"rate": round2(rate), "pan": round2(last.pan), "tilt": round2(last.tilt), "roll": round2(last.roll), "screen": last.screen, "move": last.mv, "seq": last.seq});
        Some((text, fields))
    }

    /// Samples up to `seq`, within `ms` before it.
    fn before(&self, seq: Option<u64>, ms: f64) -> Vec<&Rec> {
        let end = match seq {
            Some(seq) => self.recs.iter().rev().find(|r| r.seq <= seq),
            None => self.recs.back(),
        };
        let Some(end) = end else { return vec![] };
        let end = *end;
        self.recs
            .iter()
            .filter(|r| r.seq <= end.seq && end.s - r.s <= ms)
            .collect()
    }

    fn at(&self, seq: Option<u64>) -> Option<Rec> {
        match seq {
            Some(seq) => self.recs.iter().rev().find(|r| r.seq <= seq).copied(),
            None => self.recs.back().copied(),
        }
    }

    fn step(&mut self, conn: u64, v: &Value, counters: Counters) -> Vec<Verdict> {
        if wire::kind(v) == "check.record" {
            return self.record(conn, v);
        }
        let step = v["step"].as_u64().unwrap_or(0) as u32;
        let phase = v["phase"].as_str().unwrap_or("done").to_string();
        let seq = v["seq"].as_u64();
        let no_samples = "no samples: the phone sent none (no motion sensor?)";
        let verdict = |pass: bool, why: String, numbers: Value| Verdict {
            step,
            pass,
            recorded: false,
            why,
            numbers,
        };
        let recorded = |why: String, numbers: Value| Verdict {
            step,
            pass: false,
            recorded: true,
            why,
            numbers,
        };
        let out = match (step, phase.as_str()) {
            (1, _) => {
                let n = json!({"attempts": v["attempts"], "first_error": v["first_error"], "handshake_ms": v["handshake_ms"], "paired_over_channel": self.paired_now});
                verdict(
                    self.paired_now,
                    format!(
                        "paired over the channel after {} failed attempt(s); handshake {} ms",
                        v["attempts"], v["handshake_ms"]
                    ),
                    n,
                )
            }
            (2, "start") => {
                self.step2_failed_before =
                    Some((counters.handshake_failed, counters.sent_after_failure));
                return vec![];
            }
            (2, _) => {
                let (failed0, after0) = self.step2_failed_before.unwrap_or_default();
                let failed = counters.handshake_failed - failed0;
                let after = counters.sent_after_failure - after0;
                let strikes = v["strikes"].as_u64().unwrap_or(0);
                let pass = failed >= 3
                    && after == 0
                    && strikes == 3
                    && v["stopped"] == true
                    && !self.paired_now;
                verdict(
                    pass,
                    format!(
                        "{failed} first messages unread and closed with 4001, {after} messages sent after them; the phone counted {strikes} strikes, stopped: {}; then reconnected with hello",
                        v["stopped"]
                    ),
                    json!({"unread_first_messages": failed, "sent_after": after, "phone_strikes": strikes, "phone_stopped": v["stopped"]}),
                )
            }
            (3, _) => {
                let typed = v["typed"].as_u64().unwrap_or(0);
                let matches = v["matches"] == true;
                verdict(
                    typed >= 10 && matches,
                    format!("{typed} characters typed, matching the link's start: {matches}"),
                    json!({"typed": typed, "matches": matches}),
                )
            }
            (4..=8, _) => {
                let window = self.before(seq, 500.0);
                if window.is_empty() {
                    verdict(false, no_samples.into(), json!({}))
                } else {
                    let step_window = self.since_last_mark(seq);
                    let r = rate(&step_window);
                    let tilt = mean(window.iter().map(|r| r.tilt));
                    let roll = mean(window.iter().map(|r| r.roll));
                    let pan = mean(window.iter().map(|r| r.pan));
                    let screen = window.last().map(|r| r.screen).unwrap_or(0);
                    let n = json!({"rate": round2(r), "tilt": round2(tilt), "roll": round2(roll), "pan": round2(pan), "screen": screen});
                    match step {
                        4 => {
                            self.step4_pan = Some(pan);
                            self.step4_screen = Some(screen);
                            verdict(
                                r >= 50.0 && tilt.abs() <= 5.0 && roll.abs() <= 5.0,
                                format!(
                                    "rate {r:.1}/s, tilt {tilt:.1}, roll {roll:.1}, screen {screen}"
                                ),
                                n,
                            )
                        }
                        5 => verdict(
                            roll.abs() <= 5.0,
                            format!(
                                "roll {roll:.1} (±180 would be the wrong landscape sign), screen {screen} (step 4: {})",
                                self.step4_screen
                                    .map(|s| s.to_string())
                                    .unwrap_or("-".into())
                            ),
                            n,
                        ),
                        6 => verdict(
                            (20.0..=40.0).contains(&tilt),
                            format!("tilt {tilt:.1} (+20 to +40 wanted)"),
                            n,
                        ),
                        7 => match self.step4_pan {
                            Some(p0) => {
                                let d = wrap180(pan - p0);
                                verdict(
                                    (75.0..=105.0).contains(&d),
                                    format!("pan {d:.1} from step 4 (+75 to +105 wanted)"),
                                    json!({"pan_from_step_4": round2(d), "rate": round2(r)}),
                                )
                            }
                            None => {
                                verdict(false, "step 4 was not judged on this connection".into(), n)
                            }
                        },
                        _ => verdict(
                            (10.0..=30.0).contains(&roll),
                            format!("roll {roll:.1} (+10 to +30 wanted)"),
                            n,
                        ),
                    }
                }
            }
            (9, phase) => {
                let Some(at) = self.at(seq) else {
                    return vec![verdict(false, no_samples.into(), json!({}))];
                };
                let frame = v["frame"].as_str().unwrap_or("").to_string();
                self.phases.push((phase.to_string(), at, frame));
                if phase != "end" {
                    return vec![];
                }
                // Each frame's window, from 2 s after its start to its end.
                let marks: Vec<(String, Rec, String)> = std::mem::take(&mut self.phases);
                let mut numbers = serde_json::Map::new();
                let mut lines = Vec::new();
                for pair in marks.windows(2) {
                    let (a, b) = (&pair[0].1, &pair[1].1);
                    let frame = pair[0].2.clone();
                    let points: Vec<(f64, f64)> = self
                        .recs
                        .iter()
                        .filter(|r| r.seq >= a.seq && r.seq <= b.seq && r.s - a.s >= 2000.0)
                        .map(|r| (r.s, r.alpha))
                        .collect();
                    if let Some(slope) = slope(&points) {
                        let per_min = slope * 60_000.0;
                        numbers.insert(frame.clone(), json!(round2(per_min)));
                        lines.push(format!("{frame}: {per_min:.2}°/min"));
                    }
                }
                if lines.is_empty() {
                    // Marks are kept per connection: a drop or a trip to
                    // the home screen mid-step leaves no whole frame.
                    return vec![verdict(
                        false,
                        "no frame ran its whole window on one connection: \
                         run step 9 again without leaving the app"
                            .into(),
                        json!({"marks": marks.len()}),
                    )];
                }
                recorded(
                    format!("still drift: {}", lines.join(", ")),
                    Value::Object(numbers),
                )
            }
            (10, phase) => {
                let Some(at) = self.at(seq) else {
                    return vec![verdict(false, no_samples.into(), json!({}))];
                };
                let frame = v["frame"].as_str().unwrap_or("").to_string();
                if phase.starts_with("aim") {
                    self.phases.retain(|p| !p.0.starts_with("aim"));
                    self.phases.push((phase.to_string(), at, frame));
                    return vec![];
                }
                let Some((_, start, frame)) = self
                    .phases
                    .iter()
                    .rev()
                    .find(|p| p.0.starts_with("aim"))
                    .cloned()
                else {
                    return vec![verdict(false, "no aim before the turn".into(), json!({}))];
                };
                let turned = at.pan - start.pan;
                let error = turned - 360.0 * (turned / 360.0).round();
                let minutes = ((at.s - start.s) / 60_000.0).max(1e-6);
                recorded(
                    format!(
                        "{frame}: turned {turned:.1}°, off by {error:.1}° on return, {:.2}°/min of the turn",
                        error.abs() / minutes
                    ),
                    json!({"frame": frame, "turned": round2(turned), "error": round2(error), "minutes": round2(minutes), "per_min": round2(error.abs() / minutes)}),
                )
            }
            (11, _) => {
                let window = self.before(seq, 2000.0);
                let both = window
                    .iter()
                    .filter(|r| (r.mv[0] != 0.0 || r.mv[2] != 0.0) && r.mv[1] != 0.0)
                    .count();
                verdict(
                    both > 0,
                    format!(
                        "{both} samples with both sticks pushed, of {}",
                        window.len()
                    ),
                    json!({"both": both, "of": window.len()}),
                )
            }
            (12, _) => {
                self.conn_at_12 = Some(conn);
                let yes = v["answer"] == "yes";
                verdict(
                    yes,
                    format!("the screen stayed on: {}", if yes { "yes" } else { "no" }),
                    json!({"answer": v["answer"]}),
                )
            }
            (13, _) => {
                let new_conn = self.conn_at_12.is_none_or(|c| conn > c);
                let hello = !self.paired_now;
                let seq0 = self.first_seq;
                let pass = new_conn && hello && seq0.is_none_or(|s| s == 0);
                verdict(
                    pass,
                    format!(
                        "a new handshake: {new_conn}, by hello: {hello}, first sample seq: {}",
                        seq0.map(|s| s.to_string())
                            .unwrap_or("none (no sensor)".into())
                    ),
                    json!({"new_handshake": new_conn, "hello": hello, "first_seq": seq0, "away_ms": v["away_ms"]}),
                )
            }
            _ => verdict(false, format!("unknown step {step} ({phase})"), json!({})),
        };
        vec![out]
    }

    /// Samples since the previous step's mark (for the rate).
    fn since_last_mark(&self, seq: Option<u64>) -> Vec<&Rec> {
        self.before(seq, 3000.0)
    }

    /// Steps 14 and 15, from what the phone saw of today's LocalGPT.
    fn record(&mut self, _conn: u64, v: &Value) -> Vec<Verdict> {
        let mut out = Vec::new();
        let r14 = &v["step14"];
        let r15 = &v["step15"];
        let sent_ok = |r: &Value| r["sent"] == json!(["hello", "ready"]);
        let got_ok = |r: &Value| {
            r["got"].get(0) == Some(&json!("remote.welcome")) && r["snapshot"].is_string()
        };
        let pass14 = r14["pair"]["ok"] == true && sent_ok(r14) && got_ok(r14);
        out.push(Verdict {
            step: 14,
            pass: pass14,
            recorded: false,
            why: format!(
                "pair: {}, sent {}, then {} and a {} snapshot",
                r14["pair"]["ok"],
                r14["sent"],
                r14["got"].get(0).unwrap_or(&json!(null)),
                r14["snapshot"]
            ),
            numbers: scrub(r14.clone()),
        });
        let keychain = v["listener_key"] == "keychain";
        let pass15 = r15["pair"].is_null()
            && r15["key_source"] == "keychain"
            && sent_ok(r15)
            && got_ok(r15)
            && keychain
            && !self.paired_now;
        out.push(Verdict {
            step: 15,
            pass: pass15,
            recorded: false,
            why: format!(
                "LocalGPT by the key read back: {}, then here by hello with the private key read back: {}",
                r15["key_source"] == "keychain" && got_ok(r15),
                keychain && !self.paired_now
            ),
            numbers: scrub(json!({"step15": r15, "listener_key": v["listener_key"]})),
        });
        out
    }
}

fn rate(window: &[&Rec]) -> f64 {
    match (window.first(), window.last()) {
        (Some(a), Some(b)) if window.len() > 1 && b.s > a.s => {
            (window.len() - 1) as f64 * 1000.0 / (b.s - a.s)
        }
        _ => 0.0,
    }
}

/// The least-squares slope of y over x.
fn slope(points: &[(f64, f64)]) -> Option<f64> {
    if points.len() < 2 {
        return None;
    }
    let n = points.len() as f64;
    let mx = points.iter().map(|p| p.0).sum::<f64>() / n;
    let my = points.iter().map(|p| p.1).sum::<f64>() / n;
    let sxx: f64 = points.iter().map(|p| (p.0 - mx).powi(2)).sum();
    if sxx == 0.0 {
        return None;
    }
    Some(points.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum::<f64>() / sxx)
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// This computer's address on the local network: the interface a packet
/// out would leave by (no packet is sent), as LocalGPT's listener finds it.
pub fn lan_ip() -> Option<IpAddr> {
    let socket = std::net::UdpSocket::bind(("0.0.0.0", 0)).ok()?;
    socket.connect(("8.8.8.8", 80)).ok()?;
    Some(socket.local_addr().ok()?.ip())
}

/// The short form of the listener's own key, for the console.
pub fn short(public: &[u8; 32]) -> String {
    short_key(public)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_check_takes_an_ip_or_localhost_at_this_port() {
        assert!(host_ok("192.168.1.5:9890", 9890));
        assert!(host_ok("[fe80::1]:9890", 9890));
        assert!(host_ok("localhost:9890", 9890));
        assert!(!host_ok("evil.example:9890", 9890));
        assert!(!host_ok("192.168.1.5:9880", 9890));
        assert!(!host_ok("192.168.1.5", 9890));
    }

    #[test]
    fn scrub_drops_secret_fields_at_any_depth() {
        let v = scrub(json!({"model": "iPhone", "key": "x", "inner": {"code": "y", "ok": 1}}));
        assert_eq!(v, json!({"model": "iPhone", "inner": {"ok": 1}}));
    }

    #[test]
    fn slope_of_a_line() {
        let pts: Vec<(f64, f64)> = (0..10).map(|i| (i as f64, 2.0 * i as f64 + 1.0)).collect();
        assert!((slope(&pts).unwrap() - 2.0).abs() < 1e-12);
    }
}
