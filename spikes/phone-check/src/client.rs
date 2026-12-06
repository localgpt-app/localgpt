//! The phone's network thread: blocking sockets, like the probe's client.
//!
//! - **The listener**, over the channel at `/channel`: message 1, then
//!   message 2 against the pinned key, then a sealed `hello` (or `pair` with
//!   the link's code), then `ready` and the check's messages. Nothing is
//!   sent after message 1 until message 2 has read: a computer with another
//!   key closes with "handshake failed" (a strike), and three strikes stop
//!   the retries until the person taps Retry.
//! - **Today's LocalGPT** (steps 14 and 15), over its plain `/pair` and
//!   `/remote`, which it has until step 4 of the design lands. The check
//!   records what it saw and sends nothing but `hello` and `ready`.
//!
//! The thread owns the channel's keys (one owner, design 8.4): it reads with
//! a short timeout and writes between reads.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tungstenite::{Message, WebSocket};

use crate::attitude::{self, Screen};
use crate::channel::{CLOSE_HANDSHAKE_FAILED, Initiator, Keypair, Session};
use crate::decompose::Decomposer;
use crate::retry::{Attempt, Next, Retry};
use crate::wire::{self, BATCH, BATCH_MS, Reading, Sample};

const CONNECT: Duration = Duration::from_secs(3);

/// Where to dial for a link's address. In the simulator build only, with
/// `PHONE_CHECK_SIM_LOOPBACK` set (the m0 run sets it), the same port on
/// 127.0.0.1: the Mac's firewall, in stealth mode, accepts the TCP connection
/// to its LAN address and never hands it to an unsigned listener, while
/// loopback is not filtered. The link, its checks and the `Host` header stay
/// the LAN address's. A device build has no such path.
fn dial(addr: SocketAddr) -> SocketAddr {
    #[cfg(target_abi = "sim")]
    if std::env::var_os("PHONE_CHECK_SIM_LOOPBACK").is_some() {
        return SocketAddr::from(([127, 0, 0, 1], addr.port()));
    }
    addr
}
/// The handshake and the first message, as the listener allows (design 8.9).
const HELLO: Duration = Duration::from_secs(10);
/// How long a read waits in the session loop before the thread writes.
const TICK: Duration = Duration::from_millis(15);

type Ws = WebSocket<TcpStream>;

/// Where the listener is, the key it must hold, and who the phone is.
#[derive(Clone)]
pub struct ListenerTarget {
    pub addr: SocketAddr,
    pub pin: [u8; 32],
    pub keys: Keypair,
    /// The link's code while pairing; `None` once paired (then `hello`).
    pub pair_code: Option<String>,
    pub name: String,
}

/// Today's LocalGPT: its address, and a code to pair or a key to say hello.
#[derive(Clone)]
pub struct LocalGptTarget {
    pub addr: SocketAddr,
    pub code: Option<String>,
    pub key: Option<String>,
    pub name: String,
}

pub enum Command {
    Listener(ListenerTarget),
    Disconnect,
    /// After three strikes, the person's Retry.
    Retry,
    /// A message for the listener, sent once connected.
    Send(Value),
    LocalGpt(LocalGptTarget),
}

#[derive(Debug)]
pub enum Event {
    Connecting {
        attempt: u32,
    },
    Strike {
        strikes: u32,
    },
    NoAnswer {
        failures: u32,
        error: String,
        stale: bool,
    },
    /// Three strikes in a row.
    Stopped,
    Welcome {
        device: String,
        handshake_ms: u64,
        /// Attempts before this one connected, and the first one's error.
        attempts: u32,
        first_error: Option<String>,
        paired_now: bool,
    },
    Denied {
        reason: String,
        why: String,
    },
    Lost(String),
    Message(Value),
    LocalGpt(LocalGptReport),
}

/// What the screens read while the thread runs.
#[derive(Clone, Debug, Default)]
pub struct Live {
    /// Readings a second, over the last second of sensor time.
    pub rate: f64,
    pub pan: f64,
    pub tilt: f64,
    pub roll: f64,
    pub screen: u16,
    pub readings: u64,
    pub sent: u64,
    /// The last sample's `seq` on this connection.
    pub last_seq: Option<u64>,
    pub connected: bool,
}

#[derive(Default)]
pub struct Shared {
    /// `[truck, pedestal, dolly]`, each in −1…1.
    pub sticks: [f64; 3],
    pub live: Live,
}

pub type Handle = Arc<Mutex<Shared>>;

/// Starts the thread; readings come from the sensor's handler.
pub fn spawn(shared: Handle, readings: Receiver<Reading>) -> (Sender<Command>, Receiver<Event>) {
    let (cmd_tx, cmds) = channel();
    let (events, event_rx) = channel();
    std::thread::Builder::new()
        .name("phone-check net".into())
        .spawn(move || {
            Net {
                cmds,
                events,
                readings,
                shared,
                maker: Maker::default(),
                outbox: Vec::new(),
                started: Instant::now(),
            }
            .run()
        })
        .expect("a thread");
    (cmd_tx, event_rx)
}

/// Readings into samples: `seq` from 0 on each connection, φ from gravity.
#[derive(Default)]
struct Maker {
    seq: u64,
    screen: Screen,
    decomposer: Decomposer,
    times: VecDeque<f64>,
}

impl Maker {
    fn make(&mut self, r: &Reading, shared: &Handle) -> Sample {
        let r_dev = attitude::device(r.q[0], r.q[1], r.q[2], r.q[3]);
        let o = attitude::split(&r_dev);
        let screen = self.screen.update(r.gravity[0], r.gravity[1]);
        let pose = self.decomposer.push(o, screen as f64);
        // Time that goes back (the synthetic source restarts when the app
        // comes back to the front) starts the window again.
        if self.times.back().is_some_and(|&last| r.t < last) {
            self.times.clear();
        }
        self.times.push_back(r.t);
        while self.times.front().is_some_and(|t| r.t - t > 1.0) {
            self.times.pop_front();
        }
        let mut s = shared.lock().expect("shared");
        // A rate only over a quarter second or more: a burst of readings with
        // one timestamp (a queue drained after the app comes back) once read
        // as hundreds of millions a second.
        let span = r.t - self.times.front().copied().unwrap_or(r.t);
        let mv = s.sticks;
        if span >= 0.25 {
            s.live.rate = (self.times.len() - 1) as f64 / span;
        }
        s.live.pan = pose.pan;
        s.live.tilt = pose.tilt;
        s.live.roll = pose.roll;
        s.live.screen = screen;
        s.live.readings += 1;
        let sample = Sample {
            seq: self.seq,
            s: r.t * 1000.0,
            o,
            abs: false,
            screen,
            mv,
        };
        self.seq += 1;
        sample
    }
}

/// How a session ended.
enum End {
    Lost(String),
    Command(Command),
}

struct Net {
    cmds: Receiver<Command>,
    events: Sender<Event>,
    readings: Receiver<Reading>,
    shared: Handle,
    maker: Maker,
    /// Messages for the listener, waiting for a connection.
    outbox: Vec<Value>,
    started: Instant,
}

impl Net {
    fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    /// Readings while not connected: the live readout only.
    fn idle_readings(&mut self) {
        while let Ok(r) = self.readings.try_recv() {
            self.maker.make(&r, &self.shared);
        }
    }

    fn run(mut self) {
        let mut target: Option<ListenerTarget> = None;
        let mut retry = Retry::default();
        let mut stopped = false;
        let mut next_at = Instant::now();
        let mut attempts = 0u32;
        let mut first_error: Option<String> = None;
        let mut pending: Option<Command> = None;
        loop {
            let cmd = match pending.take() {
                Some(c) => Some(c),
                None => match self.cmds.recv_timeout(TICK) {
                    Ok(c) => Some(c),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                },
            };
            match cmd {
                Some(Command::Listener(t)) => {
                    target = Some(t);
                    retry.reset();
                    stopped = false;
                    attempts = 0;
                    first_error = None;
                    next_at = Instant::now();
                }
                Some(Command::Disconnect) => target = None,
                Some(Command::Retry) => {
                    retry.reset();
                    stopped = false;
                    next_at = Instant::now();
                }
                Some(Command::Send(v)) => self.outbox.push(v),
                Some(Command::LocalGpt(t)) => {
                    target = None;
                    let report = localgpt(&t);
                    self.emit(Event::LocalGpt(report));
                }
                None => {}
            }
            self.idle_readings();
            let Some(t) = target.clone() else { continue };
            if stopped || Instant::now() < next_at {
                continue;
            }
            attempts += 1;
            self.emit(Event::Connecting { attempt: attempts });
            match open_channel(&t) {
                Ok((mut ws, mut session, handshake_ms, verdict)) => match verdict {
                    Verdict::Welcome(device) => {
                        retry.record(Attempt::Connected, self.now_ms());
                        // The code works once; reconnections say hello.
                        if let Some(target) = target.as_mut() {
                            target.pair_code = None;
                        }
                        self.emit(Event::Welcome {
                            device,
                            handshake_ms,
                            attempts: attempts - 1,
                            first_error: first_error.take(),
                            paired_now: t.pair_code.is_some(),
                        });
                        attempts = 0;
                        match self.session(&mut ws, &mut session) {
                            End::Lost(why) => {
                                self.emit(Event::Lost(why));
                                next_at = Instant::now() + Duration::from_millis(500);
                            }
                            End::Command(c) => pending = Some(c),
                        }
                        self.shared.lock().expect("shared").live.connected = false;
                    }
                    Verdict::Denied { reason, why } => {
                        target = None;
                        self.emit(Event::Denied { reason, why });
                    }
                },
                Err((attempt, error)) => {
                    first_error.get_or_insert_with(|| error.clone());
                    let now = self.now_ms();
                    match retry.record(attempt, now) {
                        Next::Stop => {
                            stopped = true;
                            self.emit(Event::Strike {
                                strikes: retry.strikes,
                            });
                            self.emit(Event::Stopped);
                        }
                        Next::Wait(ms) => {
                            if attempt == Attempt::Strike {
                                self.emit(Event::Strike {
                                    strikes: retry.strikes,
                                });
                            } else {
                                self.emit(Event::NoAnswer {
                                    failures: retry.failures,
                                    error,
                                    stale: retry.stale(now),
                                });
                            }
                            next_at = Instant::now() + Duration::from_millis(ms);
                        }
                        Next::Go => {}
                    }
                }
            }
        }
    }

    /// A connected session: samples out in batches, the check's messages
    /// out, the listener's verdicts in, until it drops or a command ends it.
    fn session(&mut self, ws: &mut Ws, session: &mut Session) -> End {
        self.maker.seq = 0;
        {
            let mut s = self.shared.lock().expect("shared");
            s.live.connected = true;
            s.live.last_seq = None;
        }
        if let Err(e) = send_sealed(ws, session, &wire::ready()) {
            return End::Lost(e);
        }
        let _ = ws.get_ref().set_read_timeout(Some(TICK));
        let mut batch: Vec<Sample> = Vec::new();
        let mut batch_since = Instant::now();
        loop {
            match ws.read() {
                Ok(Message::Binary(piece)) => match session.open(&piece) {
                    Ok(Some(bytes)) => match serde_json::from_slice::<Value>(&bytes) {
                        Ok(v) => self.emit(Event::Message(v)),
                        Err(_) => return close(ws, "a message from the computer did not parse"),
                    },
                    Ok(None) => {}
                    Err(e) => return close(ws, &e.to_string()),
                },
                Ok(Message::Text(_)) => return close(ws, "plain text on the channel"),
                Ok(Message::Close(_)) => return End::Lost("closed by the computer".into()),
                Ok(_) => {}
                Err(e) if timed_out(&e) => {}
                Err(e) => return End::Lost(e.to_string()),
            }
            loop {
                match self.cmds.try_recv() {
                    Ok(Command::Send(v)) => self.outbox.push(v),
                    Ok(Command::Retry) => {}
                    Ok(other) => {
                        // What was asked before the command goes first: a
                        // step's mark sent just before a disconnect arrives.
                        if !batch.is_empty() {
                            let _ = self.flush(ws, session, &mut batch);
                        }
                        for v in std::mem::take(&mut self.outbox) {
                            if send_sealed(ws, session, &v).is_err() {
                                break;
                            }
                        }
                        let _ = ws.close(None);
                        let _ = ws.flush();
                        return End::Command(other);
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return close(ws, "the app ended"),
                }
            }
            for v in std::mem::take(&mut self.outbox) {
                if let Err(e) = send_sealed(ws, session, &v) {
                    return End::Lost(e);
                }
            }
            while let Ok(r) = self.readings.try_recv() {
                if batch.is_empty() {
                    batch_since = Instant::now();
                }
                batch.push(self.maker.make(&r, &self.shared));
                if batch.len() == BATCH
                    && let Err(e) = self.flush(ws, session, &mut batch)
                {
                    return End::Lost(e);
                }
            }
            if !batch.is_empty()
                && batch_since.elapsed() >= Duration::from_millis(BATCH_MS)
                && let Err(e) = self.flush(ws, session, &mut batch)
            {
                return End::Lost(e);
            }
        }
    }

    fn flush(
        &self,
        ws: &mut Ws,
        session: &mut Session,
        batch: &mut Vec<Sample>,
    ) -> Result<(), String> {
        send_sealed(ws, session, &wire::samples(batch))?;
        let mut s = self.shared.lock().expect("shared");
        s.live.sent += batch.len() as u64;
        s.live.last_seq = batch.last().map(|b| b.seq);
        batch.clear();
        Ok(())
    }
}

fn close(ws: &mut Ws, why: &str) -> End {
    let _ = ws.close(None);
    let _ = ws.flush();
    End::Lost(why.into())
}

fn timed_out(e: &tungstenite::Error) -> bool {
    matches!(e, tungstenite::Error::Io(io)
        if matches!(io.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut))
}

pub fn send_sealed(ws: &mut Ws, session: &mut Session, v: &Value) -> Result<(), String> {
    let bytes = serde_json::to_vec(v).map_err(|e| e.to_string())?;
    for piece in session.seal(&bytes).map_err(|e| e.to_string())? {
        ws.send(Message::Binary(piece.into()))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Reads one sealed message, or `None` when `deadline` passes.
pub fn read_sealed(
    ws: &mut Ws,
    session: &mut Session,
    deadline: Instant,
) -> Result<Option<Value>, String> {
    loop {
        if Instant::now() >= deadline {
            return Ok(None);
        }
        match ws.read() {
            Ok(Message::Binary(piece)) => {
                if let Some(bytes) = session.open(&piece).map_err(|e| e.to_string())? {
                    return serde_json::from_slice(&bytes)
                        .map(Some)
                        .map_err(|e| e.to_string());
                }
            }
            Ok(Message::Close(_)) => return Err("closed".into()),
            Ok(Message::Text(_)) => return Err("plain text on the channel".into()),
            Ok(_) => {}
            Err(e) if timed_out(&e) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
}

pub enum Verdict {
    Welcome(String),
    Denied { reason: String, why: String },
}

/// One attempt: the socket, the handshake, the first sealed exchange.
/// A failure says whether it was a strike, and why. After message 1 nothing
/// is written until message 2 has read (the listener counts what arrives).
pub fn open_channel(t: &ListenerTarget) -> Result<(Ws, Session, u64, Verdict), (Attempt, String)> {
    let no_answer = |e: String| (Attempt::NoAnswer, e);
    let started = Instant::now();
    let stream =
        TcpStream::connect_timeout(&dial(t.addr), CONNECT).map_err(|e| no_answer(e.to_string()))?;
    let _ = stream.set_nodelay(true);
    // The upgrade gets the whole connect bound: with a short read timeout a
    // reply slower than it ends the handshake as "Interrupted (WouldBlock)",
    // which loopback never shows and the simulator's LAN path did.
    let _ = stream.set_read_timeout(Some(CONNECT));
    let url = format!("ws://{}/channel", t.addr);
    let (mut ws, _) =
        tungstenite::client(url.as_str(), stream).map_err(|e| no_answer(e.to_string()))?;
    let _ = ws
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(200)));
    let (initiator, msg1) =
        Initiator::start(&t.keys, &t.pin).map_err(|e| no_answer(e.to_string()))?;
    ws.send(Message::Binary(msg1.into()))
        .map_err(|e| no_answer(e.to_string()))?;
    let deadline = started + HELLO;
    let msg2 = loop {
        if Instant::now() >= deadline {
            return Err(no_answer("no answer to the handshake".into()));
        }
        match ws.read() {
            Ok(Message::Binary(m)) => break m,
            Ok(Message::Close(Some(frame))) if u16::from(frame.code) == CLOSE_HANDSHAKE_FAILED => {
                return Err((Attempt::Strike, "handshake failed".into()));
            }
            Ok(Message::Close(_)) => return Err(no_answer("closed without an answer".into())),
            Ok(Message::Text(_)) => {
                let _ = ws.close(None);
                return Err(no_answer("plain text on the channel".into()));
            }
            Ok(_) => {}
            Err(e) if timed_out(&e) => {}
            Err(e) => return Err(no_answer(e.to_string())),
        }
    };
    let mut session = match initiator.finish(&msg2) {
        Ok(s) => s,
        Err(_) => {
            let _ = ws.close(None);
            let _ = ws.flush();
            return Err((Attempt::Strike, "the computer's answer did not open".into()));
        }
    };
    let handshake_ms = started.elapsed().as_millis() as u64;
    let first = match &t.pair_code {
        Some(code) => wire::pair(code, &t.name),
        None => wire::hello(),
    };
    send_sealed(&mut ws, &mut session, &first).map_err(no_answer)?;
    let answer = read_sealed(&mut ws, &mut session, deadline)
        .map_err(no_answer)?
        .ok_or_else(|| no_answer("no answer to hello".into()))?;
    let verdict = match wire::kind(&answer) {
        "remote.welcome" => {
            Verdict::Welcome(answer["device"].as_str().unwrap_or_default().to_string())
        }
        "remote.denied" => Verdict::Denied {
            reason: answer["reason"].as_str().unwrap_or_default().to_string(),
            why: answer["why"].as_str().unwrap_or_default().to_string(),
        },
        other => return Err(no_answer(format!("unexpected {other:?}"))),
    };
    Ok((ws, session, handshake_ms, verdict))
}

/// What the check saw of today's LocalGPT: kinds and times only, never a
/// key, a code or a message's body.
#[derive(Clone, Debug, Default)]
pub struct LocalGptReport {
    pub record: Value,
    /// A key minted by pairing, for the Keychain.
    pub new_key: Option<String>,
    pub ok: bool,
}

/// Pairs with (or says hello to) today's LocalGPT, waits for a snapshot,
/// and closes, recording what happened.
pub fn localgpt(t: &LocalGptTarget) -> LocalGptReport {
    let started = Instant::now();
    let ms = || started.elapsed().as_millis() as u64;
    let mut record =
        json!({"pair": null, "key_source": if t.code.is_some() { "pairing" } else { "keychain" }});
    let mut report = LocalGptReport::default();
    let mut attempts = 0;
    let mut first_error: Option<String> = None;
    let key = match (&t.code, &t.key) {
        (Some(code), _) => {
            let body = json!({"code": code, "name": t.name}).to_string();
            let reply = with_retries(&mut attempts, &mut first_error, || {
                post(t.addr, "/pair", &body)
            });
            match reply {
                Ok((status, body)) => {
                    let v: Value = serde_json::from_str(&body).unwrap_or_default();
                    record["pair"] = json!({"status": status, "ms": ms(), "ok": status == 200});
                    if status != 200 {
                        record["pair"]["why"] = v["error"].clone();
                        record["attempts"] = json!(attempts);
                        record["first_error"] = json!(first_error);
                        report.record = record;
                        return report;
                    }
                    let key = v["key"].as_str().unwrap_or_default().to_string();
                    report.new_key = Some(key.clone());
                    key
                }
                Err(e) => {
                    record["pair"] = json!({"ok": false, "error": e});
                    record["attempts"] = json!(attempts);
                    record["first_error"] = json!(first_error);
                    report.record = record;
                    return report;
                }
            }
        }
        (None, Some(key)) => key.clone(),
        (None, None) => {
            record["error"] = json!("no code and no key");
            report.record = record;
            return report;
        }
    };
    let mut sent: Vec<&str> = Vec::new();
    let mut got: Vec<String> = Vec::new();
    let result = (|| -> Result<Option<String>, String> {
        let stream = with_retries(&mut attempts, &mut first_error, || {
            TcpStream::connect_timeout(&dial(t.addr), CONNECT).map_err(|e| e.to_string())
        })?;
        // The whole connect bound for the upgrade, as in `open_channel`.
        let _ = stream.set_read_timeout(Some(CONNECT));
        let url = format!("ws://{}/remote", t.addr);
        let (mut ws, _) = tungstenite::client(url.as_str(), stream).map_err(|e| e.to_string())?;
        let _ = ws
            .get_ref()
            .set_read_timeout(Some(Duration::from_millis(200)));
        ws.send(Message::text(json!({"t": "hello", "key": key}).to_string()))
            .map_err(|e| e.to_string())?;
        sent.push("hello");
        let deadline = Instant::now() + HELLO;
        let mut welcomed = false;
        while Instant::now() < deadline {
            match ws.read() {
                Ok(Message::Text(text)) => {
                    let v: Value = serde_json::from_str(&text).unwrap_or_default();
                    let kind = wire::kind(&v).to_string();
                    if got.len() < 40 {
                        got.push(kind.clone());
                    }
                    match kind.as_str() {
                        "remote.welcome" if !welcomed => {
                            welcomed = true;
                            record["welcome_ms"] = json!(ms());
                            ws.send(Message::text(wire::ready().to_string()))
                                .map_err(|e| e.to_string())?;
                            sent.push("ready");
                        }
                        "remote.denied" => return Err("denied".into()),
                        "scene" | "timeline" if welcomed => {
                            record["snapshot_ms"] = json!(ms());
                            let _ = ws.close(None);
                            let _ = ws.flush();
                            return Ok(Some(kind));
                        }
                        _ => {}
                    }
                }
                Ok(Message::Close(_)) => return Err("closed".into()),
                Ok(_) => {}
                Err(e) if timed_out(&e) => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        let _ = ws.close(None);
        Ok(None)
    })();
    record["sent"] = json!(sent);
    record["got"] = json!(got);
    record["attempts"] = json!(attempts);
    record["first_error"] = json!(first_error);
    match result {
        Ok(snapshot) => {
            report.ok =
                snapshot.is_some() && got.first().map(String::as_str) == Some("remote.welcome");
            record["snapshot"] = json!(snapshot);
        }
        Err(e) => record["error"] = json!(e),
    }
    report.record = record;
    report
}

/// Up to four tries, 1, 2 and 4 s apart: the first connection on a phone
/// may be refused before the local network alert is answered (TN3179).
fn with_retries<T>(
    attempts: &mut u32,
    first_error: &mut Option<String>,
    mut f: impl FnMut() -> Result<T, String>,
) -> Result<T, String> {
    let mut wait = 1000;
    loop {
        *attempts += 1;
        match f() {
            Ok(v) => return Ok(v),
            Err(e) => {
                first_error.get_or_insert_with(|| e.clone());
                if *attempts >= 4 {
                    return Err(e);
                }
                std::thread::sleep(Duration::from_millis(wait));
                wait *= 2;
            }
        }
    }
}

/// One JSON POST over a plain socket, no `Origin` header; the status and
/// the body.
fn post(addr: SocketAddr, path: &str, body: &str) -> Result<(u16, String), String> {
    let mut stream = TcpStream::connect_timeout(&dial(addr), CONNECT).map_err(|e| e.to_string())?;
    let _ = stream.set_read_timeout(Some(HELLO));
    write!(
        stream,
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&raw);
    let (head, rest) = text.split_once("\r\n\r\n").ok_or("no HTTP answer")?;
    let status: u16 = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or("no HTTP status")?;
    let chunked = head.lines().any(|l| {
        l.to_ascii_lowercase().starts_with("transfer-encoding:")
            && l.to_ascii_lowercase().contains("chunked")
    });
    let body = if chunked {
        dechunk(rest)
    } else {
        rest.to_string()
    };
    Ok((status, body))
}

fn dechunk(mut rest: &str) -> String {
    let mut out = String::new();
    while let Some((size, after)) = rest.split_once("\r\n") {
        let Ok(n) = usize::from_str_radix(size.trim(), 16) else {
            break;
        };
        if n == 0 || after.len() < n {
            break;
        }
        out.push_str(&after[..n]);
        rest = after[n..].trim_start_matches("\r\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunked_bodies_come_back_whole() {
        assert_eq!(
            dechunk("5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n"),
            "hello world"
        );
    }

    #[test]
    fn samples_count_from_zero_and_carry_the_sticks() {
        let shared: Handle = Default::default();
        shared.lock().unwrap().sticks = [0.5, 0.0, -1.0];
        let mut m = Maker::default();
        let r = Reading {
            q: [0.0, 0.0, 0.0, 1.0],
            gravity: [-1.0, 0.0, 0.0],
            t: 12.3456,
        };
        let a = m.make(&r, &shared);
        let b = m.make(&Reading { t: 12.3556, ..r }, &shared);
        assert_eq!((a.seq, b.seq), (0, 1));
        assert!((a.s - 12345.6).abs() < 1e-9);
        assert_eq!(a.screen, 90);
        assert_eq!(a.mv, [0.5, 0.0, -1.0]);
        // No rate until a quarter second has passed, then 100 a second.
        assert_eq!(shared.lock().unwrap().live.rate, 0.0);
        for i in 2..=30 {
            m.make(
                &Reading {
                    t: 12.3456 + i as f64 * 0.01,
                    ..r
                },
                &shared,
            );
        }
        assert!((shared.lock().unwrap().live.rate - 100.0).abs() < 1e-6);
        // Time going back starts the window again, with no absurd rate.
        for i in 0..5 {
            m.make(
                &Reading {
                    t: 1.0 + i as f64 * 0.01,
                    ..r
                },
                &shared,
            );
        }
        assert!(shared.lock().unwrap().live.rate < 200.0);
    }
}
