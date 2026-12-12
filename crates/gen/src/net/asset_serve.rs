//! The host's side of a session's mesh files: a guest admitted to the room
//! asks for a file by its digest over the session socket, and the host
//! answers from where its own scene finds hash-named files (the workspace
//! store and every world loaded or saved), in chunks.
//!
//! What may be asked for is decided before any disk access
//! ([`localgpt_world_sync::assets`]): a bare 64-character lowercase hex
//! digest that the session document names as `<digest>.glb`. The file's
//! place is then derived from the digest alone, never from a record's
//! `path` (an editor guest controls that) or anything else a client sent.
//! A file is read only when it is a regular file (checked by name, then on
//! the handle, which was opened without following a link), only up to
//! [`MAX_ASSET_BYTES`], and sent only when its bytes hash to the digest.
//!
//! What the host holds for files is bounded by its own measure, never by
//! what a guest acknowledges ([`FileServer`]): at most [`MAX_READS`] files
//! read at once, and chunks go into the connection's file channel
//! ([`FILE_CHANNEL_FRAMES`]), which a reader waits on when it is full.
//! Acknowledgements only pace an honest guest: a chunk goes while fewer
//! than [`ASSET_WINDOW_CHUNKS`] are past the guest's last `asset_ack`. A
//! read holds its place until the guest has acknowledged the whole file,
//! cancelled it, or left; or until the guest made no progress on any of
//! its files for [`ASSET_ACK_TIMEOUT`] (an acknowledgement of a whole chunk
//! more, or of the end), counted from when a reader first had one of them
//! read and ready to send; or once
//! one transfer has gone on for twice that time for each of its chunks, its
//! window and one more, counted from the same moment and kept when the
//! file is asked again. Then every transfer of that guest is ended, the
//! guest is told each timed out, and the places go to the next requests.
//! No speed floor: a slow link is slow but loses no file, as long as it
//! carries a chunk every 90 s. An admitted guest can hold each of its two
//! readers for at most about `(chunks + 5) × 3` minutes, about 6.6 h for a
//! 64 MiB file. The host can end the session.
//!
//! A reader whose ask was ended while it reads (a cancel) counts against
//! its guest until it has left, so asking over and over never runs more
//! than a guest's own share of readers. The same file asked again takes
//! over the transfer under way: it starts over from its first chunk, with
//! the bytes already read, and keeps the transfer's progress and its clock,
//! so asking again buys no time.

use std::collections::{HashMap, VecDeque};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use base64::Engine as _;
use localgpt_world_sync::assets::{
    ASSET_ACK_TIMEOUT, ASSET_CHUNK_BYTES, ASSET_QUEUED_EVERY, ASSET_WINDOW_CHUNKS, MAX_ASSET_BYTES,
    asset_file_name,
};
use localgpt_world_sync::{PeerId, ServerMsg};
use tokio::sync::mpsc;

use super::web::OutboundFrame;

/// The prefix a page puts before a served file's name. It names no
/// network location, so nothing a page builds from it reaches a server:
/// the bytes come over the session socket and are checked first.
pub const ASSET_BASE: &str = "session-asset:/";

/// Files read and sent at once across every guest: what bounds the memory
/// files take ([`MAX_ASSET_BYTES`] each).
pub const MAX_READS: usize = 4;

/// Fetches one guest may have under way or waiting (a guest keeps two
/// out). Past this a guest is told it is busy.
pub const MAX_READS_PER_PEER: usize = 2;

/// Requests waiting for a read across every guest. With two per guest,
/// this is reached only by many guests at once; past it, busy.
pub const MAX_WAITING: usize = 64;

/// Capacity of a connection's file channel: a window for each of the
/// guest's transfers, so an honest guest is paced by its acknowledgements
/// alone. Past it a reader waits for the connection to take a frame.
pub const FILE_CHANNEL_FRAMES: usize = MAX_READS_PER_PEER * ASSET_WINDOW_CHUNKS as usize;

/// The longest one transfer may take from when it was first owed an
/// acknowledgement, whatever its guest's progress on its other files and
/// however often it was asked again: twice the time-out for each of its
/// chunks, its window and one more. An honest guest whose link carries a
/// chunk within the time-out never reaches it, even with both of its files
/// sharing that link; it ends a guest that keeps one file alive with
/// another.
fn transfer_cap(total: Option<u64>, timeout: Duration) -> Duration {
    let bytes = total.unwrap_or(MAX_ASSET_BYTES);
    let chunks = bytes.div_ceil(ASSET_CHUNK_BYTES as u64).max(1);
    let units = chunks + ASSET_WINDOW_CHUNKS + 1;
    timeout * 2 * u32::try_from(units).unwrap_or(u32::MAX)
}

/// How often a reader waiting on a full file channel looks again.
const SEND_POLL: Duration = Duration::from_millis(5);

/// Why a request was not taken: the reason a guest is told, and whether it
/// should ask again.
#[derive(Debug, PartialEq, Eq)]
pub struct Refusal {
    pub reason: &'static str,
    pub retry: bool,
}

const BUSY: Refusal = Refusal {
    reason: "busy: ask again",
    retry: true,
};

/// Where the answers to a guest's requests go: refusals and queue notes
/// with the room's own frames, chunks on the bounded file channel.
#[derive(Clone)]
pub struct Conn {
    pub control: mpsc::UnboundedSender<OutboundFrame>,
    pub files: mpsc::Sender<OutboundFrame>,
}

impl Conn {
    /// Say `msg` on the control path: small and one per request, so never
    /// held up by the file channel.
    fn say(&self, msg: &ServerMsg) {
        if let Ok(text) = serde_json::to_string(msg) {
            let _ = self.control.send(OutboundFrame { text, close: false });
        }
    }
}

/// A request for one file by one guest.
struct Job {
    peer: PeerId,
    digest: String,
    req: u32,
    dirs: Vec<PathBuf>,
    conn: Conn,
    /// When the guest was last told it waits.
    noted: Instant,
}

/// One file on its way to a guest.
struct Transfer {
    peer: PeerId,
    digest: String,
    /// The guest's number for the ask this transfer answers.
    req: u32,
    /// Bumped by every ask that takes the transfer over, whatever its
    /// number: what a reader compares, under the lock that saw it.
    generation: u64,
    /// Where the ask is told it still waits, until its first chunk goes.
    conn: Conn,
    /// When the guest was last told it waits.
    noted: Instant,
    /// The current ask's first chunk has been handed to the connection.
    handed: bool,
    /// The file's length, once read.
    total: Option<u64>,
    /// Bytes of the current ask handed to the connection.
    sent: u64,
    /// Acknowledged, never past `sent`: a guest cannot ask ahead.
    acked: u64,
    /// The furthest acknowledgement that counted as progress. Kept when
    /// the file is asked again: going over the same bytes is no progress.
    mark: u64,
    /// The last chunk has been handed over.
    all_sent: bool,
    /// Since when the guest owes this transfer an acknowledgement: when its
    /// reader first had the file read and ready to send. Kept when the file
    /// is asked again.
    owed: Option<Instant>,
}

impl Transfer {
    fn done(&self) -> bool {
        self.all_sent && self.total.is_some_and(|total| self.acked >= total)
    }
}

#[derive(Default)]
struct State {
    /// Readers running.
    readers: usize,
    /// Each guest's requests under way or waiting.
    per_peer: HashMap<PeerId, usize>,
    /// Requests waiting for a reader, first come first served. Each guest
    /// has at most [`MAX_READS_PER_PEER`] here or under way, so no guest
    /// can hold the line.
    waiting: VecDeque<Job>,
    /// Files being sent, by transfer.
    sending: HashMap<u64, Transfer>,
    /// Transfers ended (cancelled, asked again, their guest gone) whose
    /// reader has not left yet, with their guest: each counts against it
    /// until then, so a guest asking over and over cannot run more readers
    /// than its share.
    ending: HashMap<u64, PeerId>,
    /// When each guest last acknowledged a whole chunk more (or the end)
    /// of any of its files.
    progress: HashMap<PeerId, Instant>,
    next_transfer: u64,
    /// The room has stopped: every reader leaves.
    stopped: bool,
}

impl State {
    /// When `peer`'s transfers time out: `timeout` after the later of its
    /// last progress and the earliest moment one of its transfers came to
    /// be owed an acknowledgement, or when one of them reaches its cap
    /// ([`transfer_cap`]), whichever comes first. `None` while none is owed.
    fn deadline(&self, peer: PeerId, timeout: Duration) -> Option<Instant> {
        let owed: Vec<(Instant, Instant)> = self
            .sending
            .values()
            .filter(|t| t.peer == peer)
            .filter_map(|t| Some((t.owed?, t.owed? + transfer_cap(t.total, timeout))))
            .collect();
        let first = owed.iter().map(|(o, _)| *o).min()?;
        let cap = owed.iter().map(|(_, c)| *c).min()?;
        let since = self.progress.get(&peer).map_or(first, |p| first.max(*p));
        Some((since + timeout).min(cap))
    }

    /// What `peer` holds: its requests under way or waiting, and readers
    /// still busy with requests of its that were ended.
    fn load(&self, peer: PeerId) -> usize {
        self.per_peer.get(&peer).copied().unwrap_or(0)
            + self.ending.values().filter(|p| **p == peer).count()
    }

    fn release(&mut self, peer: PeerId) {
        if let Some(n) = self.per_peer.get_mut(&peer) {
            *n -= 1;
            if *n == 0 {
                self.per_peer.remove(&peer);
            }
        }
    }

    /// End every request of `peer` that `which` picks (by digest and ask),
    /// waiting or under way, freeing their places at once. A transfer's
    /// reader still counts against the guest until it leaves.
    fn end(&mut self, peer: PeerId, which: impl Fn(&str, u32) -> bool) {
        let before = self.waiting.len();
        self.waiting
            .retain(|j| !(j.peer == peer && which(&j.digest, j.req)));
        let mut ended = before - self.waiting.len();
        let gone: Vec<u64> = self
            .sending
            .iter()
            .filter(|(_, t)| t.peer == peer && which(&t.digest, t.req))
            .map(|(id, _)| *id)
            .collect();
        for id in gone {
            self.sending.remove(&id);
            self.ending.insert(id, peer);
            ended += 1;
        }
        for _ in 0..ended {
            self.release(peer);
        }
    }
}

/// The time limits a [`FileServer`] keeps.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_reads: usize,
    /// A guest owing an acknowledgement that makes no progress on any of
    /// its files for this long has all of them ended.
    pub ack_timeout: Duration,
    /// How often a waiting request is said to wait.
    pub queued_every: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_reads: MAX_READS,
            ack_timeout: ASSET_ACK_TIMEOUT,
            queued_every: ASSET_QUEUED_EVERY,
        }
    }
}

struct Shared {
    state: Mutex<State>,
    /// Woken by every acknowledgement, cancel and guest that leaves.
    changed: Condvar,
    limits: Limits,
}

/// The host's file sending: at most [`MAX_READS`] readers, a bounded queue
/// in front of them, each connection's chunks in a bounded channel, and
/// each transfer paced by its guest's acknowledgements. Cheap to clone.
#[derive(Clone)]
pub struct FileServer {
    shared: Arc<Shared>,
}

impl Default for FileServer {
    fn default() -> Self {
        Self::new(Limits::default())
    }
}

/// A reader's count, given back however the reader ends (a panic too).
struct ReaderSlot<'a> {
    server: &'a FileServer,
    held: bool,
}

impl Drop for ReaderSlot<'_> {
    fn drop(&mut self) {
        #[cfg(test)]
        if std::thread::panicking() {
            READER_FAULTS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        if self.held {
            self.server.lock().readers -= 1;
        }
    }
}

/// A transfer's place, freed however its reader ends, unless an
/// acknowledgement, a cancel or a leaving guest freed it first; and the
/// reader's count against its guest, once it leaves an ended transfer.
struct Place<'a> {
    server: &'a FileServer,
    id: u64,
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        let mut state = self.server.lock();
        if let Some(t) = state.sending.remove(&self.id) {
            state.release(t.peer);
        }
        state.ending.remove(&self.id);
    }
}

enum Waited {
    /// Done, cancelled, or the guest or the room went.
    Gone,
    TimedOut,
}

impl FileServer {
    pub fn new(limits: Limits) -> Self {
        Self {
            shared: Arc::new(Shared {
                state: Mutex::new(State::default()),
                changed: Condvar::new(),
                limits,
            }),
        }
    }

    /// A server with `max_reads` readers that ends a guest's transfers when
    /// it makes no progress for `ack_timeout`.
    #[cfg(test)]
    pub fn with_limits(max_reads: usize, ack_timeout: Duration) -> Self {
        Self::new(Limits {
            max_reads,
            ack_timeout,
            ..Limits::default()
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.shared
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn wait<'a>(&self, state: MutexGuard<'a, State>, for_: Duration) -> MutexGuard<'a, State> {
        self.shared
            .changed
            .wait_timeout(state, for_)
            .map(|(s, _)| s)
            .unwrap_or_else(|poisoned| poisoned.into_inner().0)
    }

    /// Take `peer`'s request `req` for `digest` (already checked as one the
    /// session names), to be read from `dirs` and answered on `conn`:
    /// started at once when a reader is free, else queued behind earlier
    /// ones and the guest told so. An earlier request of this guest for the
    /// same file is ended first: the guest dropped it.
    pub fn request(
        &self,
        peer: PeerId,
        digest: &str,
        req: u32,
        dirs: Vec<PathBuf>,
        conn: Conn,
    ) -> Result<(), Refusal> {
        let start = {
            let mut state = self.lock();
            if state.stopped {
                return Err(BUSY);
            }
            // The same file asked again takes over the earlier ask: it
            // keeps its place, and a read under way starts over under the
            // new number, with the bytes it holds (nothing read again). It
            // keeps the transfer's progress and clock too: asking again
            // buys no time.
            let now = Instant::now();
            if let Some(job) = state
                .waiting
                .iter_mut()
                .find(|j| j.peer == peer && j.digest == digest)
            {
                job.req = req;
                job.noted = now;
                conn.say(&ServerMsg::AssetQueued {
                    sha256: digest.to_string(),
                    req,
                });
                return Ok(());
            }
            if let Some(t) = state
                .sending
                .values_mut()
                .find(|t| t.peer == peer && t.digest == digest)
            {
                t.req = req;
                t.generation += 1;
                t.sent = 0;
                t.acked = 0;
                t.all_sent = false;
                t.handed = false;
                t.noted = now;
                self.shared.changed.notify_all();
                return Ok(());
            }
            if state.load(peer) >= MAX_READS_PER_PEER || state.waiting.len() >= MAX_WAITING {
                self.shared.changed.notify_all();
                return Err(BUSY);
            }
            *state.per_peer.entry(peer).or_default() += 1;
            let start = state.readers < self.shared.limits.max_reads;
            if start {
                state.readers += 1;
            } else {
                conn.say(&ServerMsg::AssetQueued {
                    sha256: digest.to_string(),
                    req,
                });
            }
            state.waiting.push_back(Job {
                peer,
                digest: digest.to_string(),
                req,
                dirs,
                conn,
                noted: Instant::now(),
            });
            self.shared.changed.notify_all();
            start
        };
        if !start {
            return Ok(());
        }
        let server = self.clone();
        let spawned = std::thread::Builder::new()
            .name("gen-session-file".into())
            .spawn(move || server.read_until_idle());
        if let Err(e) = spawned {
            tracing::warn!("session file: no thread to read it ({e})");
            let mut state = self.lock();
            state.readers -= 1;
            // Take this request back if no reader has it yet; one already
            // taken is served by the reader that took it.
            if let Some(i) = state
                .waiting
                .iter()
                .position(|j| j.peer == peer && j.digest == digest)
            {
                state.waiting.remove(i);
                state.release(peer);
                return Err(Refusal {
                    reason: "the host could not start a read: ask again",
                    retry: true,
                });
            }
        }
        Ok(())
    }

    /// `peer` holds `received` bytes of `digest` for its ask `req`. A
    /// transfer it completes frees its place here, before its reader wakes,
    /// so the guest's next request (often in the same breath) finds it
    /// free. An acknowledgement for any other ask changes nothing.
    pub fn ack(&self, peer: PeerId, digest: &str, req: u32, received: u64) {
        let mut state = self.lock();
        let chunk = ASSET_CHUNK_BYTES as u64;
        let (mut finished, mut progress) = (None, false);
        for (id, t) in state.sending.iter_mut() {
            if t.peer != peer || t.digest != digest || t.req != req {
                continue;
            }
            t.acked = t.acked.max(received.min(t.sent));
            // Progress is a whole chunk more, or the end: an acknowledgement
            // of a byte more does not keep a guest's transfers alive.
            if t.acked >= t.mark.saturating_add(chunk)
                || (t.acked > t.mark && t.total == Some(t.acked))
            {
                t.mark = t.acked;
                progress = true;
            }
            if t.done() {
                finished = Some(*id);
            }
        }
        if progress {
            state.progress.insert(peer, Instant::now());
        }
        if let Some(id) = finished {
            state.sending.remove(&id);
            state.release(peer);
        }
        self.shared.changed.notify_all();
    }

    /// `peer` no longer wants its ask `req` for `digest`: dropped from the
    /// queue, or its transfer ended, and its place freed at once. A cancel
    /// of any other ask changes nothing.
    pub fn cancel(&self, peer: PeerId, digest: &str, req: u32) {
        self.lock().end(peer, |d, r| d == digest && r == req);
        self.shared.changed.notify_all();
    }

    /// `peer` has gone: its waiting requests are dropped, its transfers
    /// ended and their places freed.
    pub fn forget(&self, peer: PeerId) {
        let mut state = self.lock();
        state.end(peer, |_, _| true);
        state.progress.remove(&peer);
        drop(state);
        self.shared.changed.notify_all();
    }

    /// The room has stopped: nothing waiting is read, every transfer ends
    /// and every reader leaves at once.
    pub fn shutdown(&self) {
        let mut state = self.lock();
        state.stopped = true;
        state.waiting.clear();
        state.sending.clear();
        state.ending.clear();
        state.per_peer.clear();
        state.progress.clear();
        self.shared.changed.notify_all();
    }

    /// Tell each guest whose request has waited [`Limits::queued_every`]
    /// since it was last told that it still waits: in the queue, being
    /// read, or with its first chunk not yet handed to the connection
    /// (behind another file's window on a slow link). Called every frame.
    pub fn note_queued(&self, now: Instant) {
        let every = self.shared.limits.queued_every;
        let mut state = self.lock();
        let state = &mut *state;
        let due = |noted: &mut Instant| {
            let due = now.saturating_duration_since(*noted) >= every;
            if due {
                *noted = now;
            }
            due
        };
        let say = |conn: &Conn, digest: &str, req: u32| {
            conn.say(&ServerMsg::AssetQueued {
                sha256: digest.to_string(),
                req,
            });
        };
        for job in state.waiting.iter_mut() {
            if due(&mut job.noted) {
                say(&job.conn, &job.digest, job.req);
            }
        }
        for t in state.sending.values_mut() {
            if !t.handed && due(&mut t.noted) {
                say(&t.conn, &t.digest, t.req);
            }
        }
    }

    /// A reader: serve the first waiting request, then the next, until none
    /// is left or the room stops.
    fn read_until_idle(&self) {
        let mut slot = ReaderSlot {
            server: self,
            held: true,
        };
        loop {
            let (id, job) = {
                let mut state = self.lock();
                let next = if state.stopped {
                    None
                } else {
                    state.waiting.pop_front()
                };
                let Some(job) = next else {
                    // Given back under the lock that found nothing, so a
                    // request queued from now on starts a reader.
                    state.readers -= 1;
                    slot.held = false;
                    return;
                };
                // A connection already gone is not read for.
                if job.conn.control.is_closed() || job.conn.files.is_closed() {
                    state.release(job.peer);
                    continue;
                }
                state.next_transfer += 1;
                let id = state.next_transfer;
                state.sending.insert(
                    id,
                    Transfer {
                        peer: job.peer,
                        digest: job.digest.clone(),
                        req: job.req,
                        generation: 0,
                        conn: job.conn.clone(),
                        noted: job.noted,
                        handed: false,
                        total: None,
                        sent: 0,
                        acked: 0,
                        mark: 0,
                        all_sent: false,
                        owed: None,
                    },
                );
                (id, job)
            };
            let _place = Place { server: self, id };
            if let Err(Waited::TimedOut) = self.serve(id, &job) {
                self.time_out(id, job.peer);
            }
        }
    }

    /// `peer` made no progress in time: every transfer of its is ended and
    /// it is told so for each. Transfer `id` is the caller's own, whose
    /// reader leaves now; the others count against the guest until their
    /// readers have left.
    fn time_out(&self, id: u64, peer: PeerId) {
        let mut state = self.lock();
        let ended: Vec<u64> = state
            .sending
            .iter()
            .filter(|(_, t)| t.peer == peer)
            .map(|(id, _)| *id)
            .collect();
        for each in ended {
            let Some(t) = state.sending.remove(&each) else {
                continue;
            };
            if each != id {
                state.ending.insert(each, peer);
            }
            state.release(peer);
            t.conn
                .say(&unavailable(&t.digest, t.req, "timed out", false));
        }
        drop(state);
        self.shared.changed.notify_all();
    }

    /// When `peer`'s transfers time out, and how long to wait at most
    /// before looking again: `Err` once that time has come.
    fn time_left(&self, state: &State, peer: PeerId, now: Instant) -> Result<Duration, Waited> {
        let timeout = self.shared.limits.ack_timeout;
        match state.deadline(peer, timeout) {
            Some(deadline) if now >= deadline => Err(Waited::TimedOut),
            Some(deadline) => Ok(deadline - now),
            // Nothing owed yet: woken when something is.
            None => Ok(timeout),
        }
    }

    /// Wait until the transfer satisfies `until`, and say which ask it then
    /// answers (its generation and number), read under the lock that saw
    /// it. `Gone` when it was completed, cancelled or its guest left;
    /// `TimedOut` when its guest's time has come, looked at on every call.
    fn wait_for(&self, id: u64, until: impl Fn(&Transfer) -> bool) -> Result<(u64, u32), Waited> {
        let mut state = self.lock();
        loop {
            let Some(t) = state.sending.get(&id).filter(|_| !state.stopped) else {
                return Err(Waited::Gone);
            };
            // Looked at before anything else, so a reader that a guest keeps
            // restarting by asking again still meets its time.
            let left = self.time_left(&state, t.peer, Instant::now())?;
            if until(t) {
                return Ok((t.generation, t.req));
            }
            state = self.wait(state, left);
        }
    }

    /// A place in the connection's file channel for the next chunk of the
    /// ask `generation`, held before the chunk is encoded, so an ask against
    /// a full channel costs nothing. Waited for while the channel is full,
    /// never past the guest's time, and never once the transfer has ended
    /// (looked at before every try). `None` when the guest asked again
    /// meanwhile: the transfer starts over under the new ask.
    fn reserve<'a>(
        &self,
        id: u64,
        job: &'a Job,
        generation: u64,
    ) -> Result<Option<mpsc::Permit<'a, OutboundFrame>>, Waited> {
        let mut state = self.lock();
        loop {
            if state.stopped {
                return Err(Waited::Gone);
            }
            let Some(t) = state.sending.get_mut(&id) else {
                return Err(Waited::Gone);
            };
            let now = Instant::now();
            if t.generation != generation {
                return Ok(None);
            }
            let peer = t.peer;
            match job.conn.files.try_reserve() {
                Ok(permit) => return Ok(Some(permit)),
                Err(mpsc::error::TrySendError::Closed(())) => return Err(Waited::Gone),
                Err(mpsc::error::TrySendError::Full(())) => {}
            }
            let left = self.time_left(&state, peer, now)?;
            state = self.wait(state, left.min(SEND_POLL));
        }
    }

    /// The ask transfer `id` now answers: its generation and number.
    fn current(&self, id: u64) -> Result<(u64, u32), Waited> {
        let state = self.lock();
        match state.sending.get(&id).filter(|_| !state.stopped) {
            Some(t) => Ok((t.generation, t.req)),
            None => Err(Waited::Gone),
        }
    }

    /// Read one file and send it, a window at a time. When the guest asks
    /// for it again meanwhile, the transfer starts over from its first
    /// chunk under the new ask, from the bytes already read.
    fn serve(&self, id: u64, job: &Job) -> Result<(), Waited> {
        let bytes = match read_verified(&job.dirs, &job.digest) {
            Ok(bytes) => bytes,
            Err(reason) => {
                let (_, req) = self.current(id)?;
                job.conn.say(&unavailable(&job.digest, req, reason, false));
                return Err(Waited::Gone);
            }
        };
        let total = bytes.len() as u64;
        // Owed from here, once the file is read and ready to send, before
        // anything a guest's asks or a full channel can put off, so nothing
        // it holds may wait for ever.
        match self.lock().sending.get_mut(&id) {
            Some(t) => {
                t.total = Some(total);
                if t.owed.is_none() {
                    t.owed = Some(Instant::now());
                    self.shared.changed.notify_all();
                }
            }
            None => return Err(Waited::Gone),
        }
        let window = ASSET_WINDOW_CHUNKS * ASSET_CHUNK_BYTES as u64;
        let engine = base64::engine::general_purpose::STANDARD;
        // An empty file is one empty chunk, so the guest hears the end.
        let chunks: Vec<&[u8]> = if bytes.is_empty() {
            vec![&bytes[..]]
        } else {
            bytes.chunks(ASSET_CHUNK_BYTES).collect()
        };
        let last = chunks.len() - 1;
        let (mut generation, mut req) = self.current(id)?;
        let mut i = 0;
        let mut offset = 0u64;
        loop {
            // Which ask the transfer answers is read under the lock that saw
            // the wait end, and only its generation, which every ask again
            // bumps, says whether it was taken over.
            let (now_generation, now_req) = if i > last {
                // The read keeps its place until the guest holds the whole
                // file (its last acknowledgement ends the transfer), or
                // asks for it again.
                self.wait_for(id, |t| t.generation != generation)?
            } else {
                self.wait_for(id, |t| {
                    t.generation != generation || offset < t.acked.saturating_add(window)
                })?
            };
            if now_generation != generation {
                (generation, req, i, offset) = (now_generation, now_req, 0, 0);
                continue;
            }
            // Past the last chunk only a takeover ends the wait above.
            let Some(chunk) = chunks.get(i) else {
                #[cfg(test)]
                READER_FAULTS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                return Err(Waited::Gone);
            };
            let Some(permit) = self.reserve(id, job, generation)? else {
                continue;
            };
            let text = match serde_json::to_string(&ServerMsg::AssetChunk {
                sha256: job.digest.clone(),
                req,
                offset,
                total,
                data: engine.encode(chunk),
            }) {
                Ok(text) => text,
                Err(_) => return Err(Waited::Gone),
            };
            let next = offset + chunk.len() as u64;
            // Counted as sent as it goes, under the lock an acknowledgement
            // takes, so one that comes back at once is not cut short.
            let mut state = self.lock();
            if state.stopped {
                return Err(Waited::Gone);
            }
            match state.sending.get_mut(&id) {
                Some(t) if t.generation == generation => {
                    t.sent = next;
                    t.all_sent = i == last;
                    t.handed = true;
                    permit.send(OutboundFrame { text, close: false });
                }
                // Asked again while it was encoded: start over.
                Some(_) => continue,
                None => return Err(Waited::Gone),
            }
            drop(state);
            (i, offset) = (i + 1, next);
        }
    }

    /// Readers running.
    #[cfg(test)]
    pub fn readers(&self) -> usize {
        self.lock().readers
    }

    /// Requests under way or waiting.
    #[cfg(test)]
    pub fn in_use(&self) -> usize {
        self.lock().per_peer.values().sum()
    }

    /// Readers holding a transfer of `peer`'s: its files being sent, and
    /// its ended transfers whose reader has not let go yet. A reader that
    /// has let go is no longer the guest's, though its thread may still
    /// be running.
    #[cfg(test)]
    pub fn holding(&self, peer: PeerId) -> usize {
        let state = self.lock();
        state.sending.values().filter(|t| t.peer == peer).count()
            + state.ending.values().filter(|p| **p == peer).count()
    }
}

/// The file `digest` names, from the first of `dirs` that holds it as a
/// regular file whose bytes are the digest's. `digest` must already be
/// checked as one ([`localgpt_world_sync::assets::is_digest`]).
pub fn read_verified(dirs: &[PathBuf], digest: &str) -> Result<Vec<u8>, String> {
    #[cfg(test)]
    READS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .push(digest.to_string());
    let name = asset_file_name(digest);
    let mut why = "the host does not have it".to_string();
    for dir in dirs {
        match read_one(&dir.join(&name), digest) {
            Ok(Some(bytes)) => return Ok(bytes),
            Ok(None) => {}
            Err(e) => {
                tracing::warn!("session file {digest}: {e}");
                why = e;
            }
        }
    }
    Err(why)
}

/// A regular file of at most [`MAX_ASSET_BYTES`], or why not.
fn check_meta(meta: &std::fs::Metadata) -> Result<(), String> {
    // A link, a folder, a device or a FIFO is not a stored file (and a
    // FIFO or a device reports a length of 0, so the length proves nothing).
    if !meta.file_type().is_file() {
        return Err("not a regular file".into());
    }
    if meta.len() > MAX_ASSET_BYTES {
        return Err(format!("{} bytes is over the limit", meta.len()));
    }
    Ok(())
}

/// `Ok(None)` when nothing is there.
fn read_one(path: &Path, digest: &str) -> Result<Option<Vec<u8>>, String> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(_) => return Ok(None),
    };
    // Checked by name before anything is opened, then again on the handle:
    // what was swapped in between is refused, not read.
    check_meta(&meta)?;
    let file = open_no_follow(path).map_err(|e| format!("unreadable ({e})"))?;
    check_meta(&file.metadata().map_err(|e| format!("unreadable ({e})"))?)?;
    let bytes = read_capped(file, MAX_ASSET_BYTES)?;
    if crate::gen3d::mesh_file::sha256_hex(&bytes) != digest {
        return Err("its bytes are not the digest's".into());
    }
    Ok(Some(bytes))
}

/// Open for reading without following a link at the last component, and
/// without waiting on a FIFO's writer.
fn open_no_follow(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    options.open(path)
}

/// Every digest a reader looked for, on any thread.
#[cfg(test)]
static READS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Readers that ended in a panic, or found themselves past their file's
/// last chunk, on any thread.
#[cfg(test)]
static READER_FAULTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
thread_local! {
    /// Bytes [`read_capped`] pulled on this thread.
    static BYTES_READ: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// At most `cap` bytes of `reader`: one byte past it is pulled to tell a
/// file that grew while read, and never more.
fn read_capped(reader: impl std::io::Read, cap: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    reader
        .take(cap + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("unreadable ({e})"))?;
    #[cfg(test)]
    BYTES_READ.with(|n| n.set(n.get() + bytes.len() as u64));
    if bytes.len() as u64 > cap {
        return Err("grew over the limit while read".into());
    }
    Ok(bytes)
}

/// The refusal a guest is sent for its request `req` for `digest`: the
/// digest it asked for, or `""` for a name that is not one, which is never
/// echoed back.
pub fn unavailable(digest: &str, req: u32, reason: impl Into<String>, retry: bool) -> ServerMsg {
    let sha256 = if localgpt_world_sync::assets::is_digest(digest) {
        digest.to_string()
    } else {
        String::new()
    };
    ServerMsg::AssetUnavailable {
        sha256,
        req,
        reason: reason.into(),
        retry,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::HashSet;

    pub(crate) fn file_in(dir: &Path, len: usize, seed: u8) -> (String, Vec<u8>) {
        let bytes: Vec<u8> = (0..len)
            .map(|i| ((i % 251) as u8).wrapping_add(seed))
            .collect();
        let digest = crate::gen3d::mesh_file::sha256_hex(&bytes);
        std::fs::write(dir.join(asset_file_name(&digest)), &bytes).unwrap();
        (digest, bytes)
    }

    /// A guest's connection as the file server sees it, and the two ends a
    /// writer would read.
    pub(crate) struct Guest {
        pub(crate) conn: Conn,
        pub(crate) control: mpsc::UnboundedReceiver<OutboundFrame>,
        pub(crate) files: mpsc::Receiver<OutboundFrame>,
    }

    pub(crate) fn guest() -> Guest {
        let (control_tx, control) = mpsc::unbounded_channel();
        let (files_tx, files) = mpsc::channel(FILE_CHANNEL_FRAMES);
        Guest {
            conn: Conn {
                control: control_tx,
                files: files_tx,
            },
            control,
            files,
        }
    }

    /// The next frame on `rx` within a few seconds, parsed.
    pub(crate) fn next(rx: &mut mpsc::Receiver<OutboundFrame>) -> ServerMsg {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match rx.try_recv() {
                Ok(f) => return serde_json::from_str(&f.text).unwrap(),
                Err(mpsc::error::TryRecvError::Empty) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(2))
                }
                Err(e) => panic!("no frame in time ({e:?})"),
            }
        }
    }

    /// The next frame on the control path within a few seconds, parsed.
    pub(crate) fn said(rx: &mut mpsc::UnboundedReceiver<OutboundFrame>) -> ServerMsg {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match rx.try_recv() {
                Ok(f) => return serde_json::from_str(&f.text).unwrap(),
                Err(mpsc::error::TryRecvError::Empty) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(2))
                }
                Err(e) => panic!("nothing said in time ({e:?})"),
            }
        }
    }

    /// Nothing more on `rx` for a moment.
    pub(crate) fn quiet(rx: &mut mpsc::Receiver<OutboundFrame>, for_: Duration) -> bool {
        let deadline = Instant::now() + for_;
        while Instant::now() < deadline {
            if rx.try_recv().is_ok() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        true
    }

    pub(crate) fn wait_until(what: &str, f: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !f() {
            assert!(Instant::now() < deadline, "timed out waiting: {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn decoded_len(data: &str) -> u64 {
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .unwrap()
            .len() as u64
    }

    /// Take and acknowledge chunks on `rx` as a guest does, from `from`
    /// bytes in, until the file is whole.
    fn receive_all(
        server: &FileServer,
        peer: PeerId,
        rx: &mut mpsc::Receiver<OutboundFrame>,
        from: u64,
    ) {
        let mut have = from;
        loop {
            match next(rx) {
                ServerMsg::AssetChunk {
                    sha256,
                    req,
                    offset,
                    total,
                    data,
                } => {
                    have = have.max(offset + decoded_len(&data));
                    server.ack(peer, &sha256, req, have);
                    if have == total {
                        return;
                    }
                }
                other => panic!("{other:?}"),
            }
        }
    }

    fn chunk_offset(msg: &ServerMsg) -> u64 {
        match msg {
            ServerMsg::AssetChunk { offset, .. } => *offset,
            other => panic!("{other:?}"),
        }
    }

    fn timed_out(msg: ServerMsg, digest: &str, req: u32) {
        match msg {
            ServerMsg::AssetUnavailable {
                sha256,
                req: r,
                reason,
                ..
            } => {
                assert_eq!((sha256.as_str(), r), (digest, req));
                assert_eq!(reason, "timed out");
            }
            other => panic!("{other:?}"),
        }
    }

    const CHUNK: u64 = ASSET_CHUNK_BYTES as u64;

    /// Whether any reader has looked for `digest`'s file.
    fn was_read(digest: &str) -> bool {
        READS
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .any(|d| d == digest)
    }

    #[test]
    fn a_transfer_waits_for_acks_and_holds_its_read_until_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let chunks = ASSET_WINDOW_CHUNKS as usize + 3;
        let (digest, bytes) = file_in(dir.path(), ASSET_CHUNK_BYTES * chunks - 7, 0);
        let server = FileServer::default();
        let mut g = guest();
        server
            .request(1, &digest, 7, vec![dir.path().into()], g.conn.clone())
            .unwrap();

        // A window, then nothing until the guest acknowledges.
        for i in 0..ASSET_WINDOW_CHUNKS {
            match next(&mut g.files) {
                ServerMsg::AssetChunk { offset, req, .. } => {
                    assert_eq!((offset, req), (i * CHUNK, 7), "the ask's number")
                }
                other => panic!("{other:?}"),
            }
        }
        assert!(
            quiet(&mut g.files, Duration::from_millis(150)),
            "past the window"
        );
        assert_eq!(server.readers(), 1);

        // Each acknowledgement lets one more go.
        server.ack(1, &digest, 7, CHUNK);
        assert_eq!(
            chunk_offset(&next(&mut g.files)),
            ASSET_WINDOW_CHUNKS * CHUNK
        );
        assert!(quiet(&mut g.files, Duration::from_millis(100)));

        // Everything acknowledged but the end: all sent, the read held.
        server.ack(1, &digest, 7, bytes.len() as u64 - 1);
        for _ in ASSET_WINDOW_CHUNKS + 1..chunks as u64 {
            next(&mut g.files);
        }
        assert!(quiet(&mut g.files, Duration::from_millis(100)));
        assert_eq!(server.in_use(), 1, "the read keeps its place");
        // An acknowledgement for another ask of the file changes nothing.
        server.ack(1, &digest, 6, bytes.len() as u64);
        assert_eq!(server.in_use(), 1, "not this ask's");
        // The last acknowledgement frees it there and then.
        server.ack(1, &digest, 7, bytes.len() as u64);
        assert_eq!(server.in_use(), 0);
        wait_until("the reader stops", || server.readers() == 0);
        assert!(g.control.try_recv().is_err(), "nothing else said");
    }

    #[test]
    fn a_guest_cannot_acknowledge_ahead_of_what_was_sent() {
        let dir = tempfile::tempdir().unwrap();
        let (digest, _) = file_in(dir.path(), ASSET_CHUNK_BYTES * 12, 0);
        let server = FileServer::default();
        let mut g = guest();
        server
            .request(1, &digest, 1, vec![dir.path().into()], g.conn.clone())
            .unwrap();
        for _ in 0..ASSET_WINDOW_CHUNKS {
            next(&mut g.files);
        }
        // "I have it all": taken as all that was sent, and a window more.
        server.ack(1, &digest, 1, u64::MAX);
        for _ in 0..ASSET_WINDOW_CHUNKS {
            next(&mut g.files);
        }
        assert!(quiet(&mut g.files, Duration::from_millis(150)));
        server.forget(1);
    }

    #[test]
    fn a_guest_that_stops_acknowledging_times_out_and_frees_its_read() {
        let dir = tempfile::tempdir().unwrap();
        let (digest, _) = file_in(dir.path(), ASSET_CHUNK_BYTES * 6, 0);
        let (other, _) = file_in(dir.path(), 10, 1);
        let server = FileServer::with_limits(1, Duration::from_millis(200));
        let mut g = guest();
        let mut g2 = guest();
        server
            .request(1, &digest, 4, vec![dir.path().into()], g.conn.clone())
            .unwrap();
        // Another guest waits behind the stalled one, and is told so.
        server
            .request(2, &other, 9, vec![dir.path().into()], g2.conn.clone())
            .unwrap();
        assert!(matches!(
            said(&mut g2.control),
            ServerMsg::AssetQueued { sha256, req: 9 } if sha256 == other
        ));
        for _ in 0..ASSET_WINDOW_CHUNKS {
            next(&mut g.files);
        }
        // Said on the control path, which a full file channel cannot hold up.
        timed_out(said(&mut g.control), &digest, 4);
        assert!(matches!(next(&mut g2.files), ServerMsg::AssetChunk { .. }));
        server.ack(2, &other, 9, 10);
        wait_until("both reads end", || server.in_use() == 0);
    }

    /// The deadline moves only with progress: acknowledgements that add
    /// nothing, or a byte at a time, do not keep a stalled transfer alive.
    #[test]
    fn acks_short_of_a_chunk_do_not_keep_a_transfer_alive() {
        let dir = tempfile::tempdir().unwrap();
        let (digest, _) = file_in(dir.path(), ASSET_CHUNK_BYTES * 12, 0);
        let (busy, _) = file_in(dir.path(), ASSET_CHUNK_BYTES * 12, 1);
        let timeout = Duration::from_millis(300);
        let server = FileServer::with_limits(4, timeout);
        let mut g = guest();
        let mut other = guest();
        server
            .request(1, &digest, 1, vec![dir.path().into()], g.conn.clone())
            .unwrap();
        server
            .request(2, &busy, 1, vec![dir.path().into()], other.conn.clone())
            .unwrap();
        for _ in 0..ASSET_WINDOW_CHUNKS {
            next(&mut g.files);
            next(&mut other.files);
        }
        let start = Instant::now();
        let mut n = 0;
        let said = loop {
            if let Ok(f) = g.control.try_recv() {
                break serde_json::from_str::<ServerMsg>(&f.text).unwrap();
            }
            assert!(
                start.elapsed() < timeout * 4,
                "trickled acknowledgements kept the transfer alive"
            );
            // A byte more, the same again, and another guest's progress.
            n += 1;
            server.ack(1, &digest, 1, n);
            server.ack(1, &digest, 1, n);
            server.ack(2, &busy, 1, n);
            std::thread::sleep(Duration::from_millis(20));
        };
        timed_out(said, &digest, 1);
        assert!(start.elapsed() >= timeout - Duration::from_millis(50));
        server.forget(2);
        wait_until("both reads end", || server.in_use() == 0);
    }

    /// A guest's progress on one file keeps its other file alive, though
    /// nothing of that one is acknowledged; once the guest stops, both end.
    #[test]
    fn a_guest_making_progress_on_one_file_keeps_its_other_alive() {
        let dir = tempfile::tempdir().unwrap();
        let (a, _) = file_in(dir.path(), ASSET_CHUNK_BYTES * 60, 31);
        let (b, _) = file_in(dir.path(), ASSET_CHUNK_BYTES * 6, 32);
        let timeout = Duration::from_millis(300);
        let server = FileServer::with_limits(4, timeout);
        let mut g = guest();
        let dirs = || vec![dir.path().to_path_buf()];
        server.request(1, &a, 1, dirs(), g.conn.clone()).unwrap();
        server.request(1, &b, 2, dirs(), g.conn.clone()).unwrap();
        // A chunk of `a` acknowledged every 30 ms, nothing of `b`, for more
        // than three times the limit.
        let start = Instant::now();
        while start.elapsed() < timeout * 3 + Duration::from_millis(100) {
            assert!(g.control.try_recv().is_err(), "ended while making progress");
            if let Ok(f) = g.files.try_recv()
                && let ServerMsg::AssetChunk {
                    sha256,
                    offset,
                    data,
                    total,
                    ..
                } = serde_json::from_str(&f.text).unwrap()
                && sha256 == a
            {
                let have = offset + decoded_len(&data);
                assert!(have < total, "`a` ran out before the test did");
                server.ack(1, &a, 1, have);
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        // It stops: both of its files end, each said.
        let stopped = Instant::now();
        let mut ended = vec![];
        while ended.len() < 2 {
            match said(&mut g.control) {
                ServerMsg::AssetUnavailable {
                    sha256,
                    req,
                    reason,
                    ..
                } => {
                    assert_eq!(reason, "timed out");
                    ended.push((sha256, req));
                }
                other => panic!("{other:?}"),
            }
        }
        assert!(stopped.elapsed() < timeout * 3);
        ended.sort();
        let mut want = vec![(a.clone(), 1), (b.clone(), 2)];
        want.sort();
        assert_eq!(ended, want);
        wait_until("both places free", || server.in_use() == 0);
        wait_until("the readers leave", || server.readers() == 0);
    }

    /// A guest that asks for its file again just before each time-out,
    /// acknowledging nothing, is ended at its first time-out all the same,
    /// and the guest queued behind it is served.
    #[test]
    fn asking_again_buys_no_time() {
        let dir = tempfile::tempdir().unwrap();
        let (a, _) = file_in(dir.path(), ASSET_CHUNK_BYTES * 6 + 11, 211);
        let (b, _) = file_in(dir.path(), 999, 212);
        let timeout = Duration::from_millis(300);
        let server = FileServer::new(Limits {
            max_reads: 1,
            ack_timeout: timeout,
            queued_every: Duration::from_millis(100),
        });
        let mut g = guest();
        let mut g2 = guest();
        let dirs = || vec![dir.path().to_path_buf()];
        server.request(1, &a, 1, dirs(), g.conn.clone()).unwrap();
        assert!(matches!(next(&mut g.files), ServerMsg::AssetChunk { .. }));
        let first = Instant::now();
        server.request(2, &b, 1, dirs(), g2.conn.clone()).unwrap();
        let (mut req, mut asked) = (1u32, Instant::now());
        let ended = loop {
            assert!(
                first.elapsed() < timeout * 2,
                "asking again kept the transfer alive"
            );
            if asked.elapsed() >= timeout * 2 / 3 {
                req += 1;
                server.request(1, &a, req, dirs(), g.conn.clone()).unwrap();
                asked = Instant::now();
            }
            server.note_queued(Instant::now());
            while g.files.try_recv().is_ok() {}
            if let Ok(f) = g.control.try_recv() {
                match serde_json::from_str::<ServerMsg>(&f.text).unwrap() {
                    ServerMsg::AssetQueued { .. } => {}
                    other => break other,
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(req > 1, "asked again before the time-out");
        timed_out(ended, &a, req);
        assert!(matches!(
            next(&mut g2.files),
            ServerMsg::AssetChunk { sha256, .. } if sha256 == b
        ));
        server.forget(1);
        server.forget(2);
        wait_until("the readers leave", || server.readers() == 0);
    }

    /// Asks again under numbers that come back (1, 2, 1, 2, ...) never
    /// make a reader lose track of its ask, read past the last chunk or
    /// panic; the last ask, the same number asked again too, is served whole.
    #[test]
    fn asking_again_under_any_numbers_never_reads_past_the_end() {
        use std::sync::atomic::Ordering;
        let panics = READER_FAULTS.load(Ordering::SeqCst);
        let dir = tempfile::tempdir().unwrap();
        let (d, bytes) = file_in(dir.path(), 1000, 215);
        let server = FileServer::default();
        let mut g = guest();
        let dirs = || vec![dir.path().to_path_buf()];
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(500) {
            for r in [1u32, 2] {
                server.request(1, &d, r, dirs(), g.conn.clone()).unwrap();
            }
            while g.files.try_recv().is_ok() {}
            while g.control.try_recv().is_ok() {}
        }
        assert_eq!(
            READER_FAULTS.load(Ordering::SeqCst),
            panics,
            "a reader lost its ask"
        );
        assert!(server.readers() <= 1);
        // Asked once more, then again under the same number: served from
        // its start each time.
        let engine = base64::engine::general_purpose::STANDARD;
        let whole = |g: &mut Guest| loop {
            match next(&mut g.files) {
                ServerMsg::AssetChunk {
                    req: 7,
                    offset,
                    data,
                    ..
                } => {
                    assert_eq!(offset, 0);
                    break engine.decode(data).unwrap();
                }
                ServerMsg::AssetChunk { .. } => {}
                other => panic!("{other:?}"),
            }
        };
        server.request(1, &d, 7, dirs(), g.conn.clone()).unwrap();
        assert_eq!(whole(&mut g), bytes);
        server.request(1, &d, 7, dirs(), g.conn.clone()).unwrap();
        assert_eq!(whole(&mut g), bytes, "the same number is a restart too");
        server.ack(1, &d, 7, bytes.len() as u64);
        assert_eq!(server.in_use(), 0);
        wait_until("the reader leaves", || server.readers() == 0);
        assert_eq!(
            READER_FAULTS.load(Ordering::SeqCst),
            panics,
            "a reader lost its ask"
        );
    }

    /// Guests sharing one slow uplink, as TCP shares it: each guest's
    /// connection is one queue whose frames cross in order, the link's rate
    /// (bytes of frame a second) is split evenly between the connections
    /// with a frame on it, and a guest acknowledges a chunk when its frame
    /// has wholly crossed. `files[g]` are guest `g`'s files' sizes, asked
    /// for at once, or, with `stagger`, the second once the first's window
    /// waits in the connection. Returns the files that arrived whole, and
    /// those ended.
    fn share_a_link(
        files: &[&[usize]],
        stagger: bool,
        rate: f64,
        timeout: Duration,
    ) -> (usize, usize) {
        struct Link {
            peer: PeerId,
            g: Guest,
            /// The frame crossing now: digest, ask, end, bytes still to go.
            cur: Option<(String, u32, u64, u64, f64)>,
        }
        let dir = tempfile::tempdir().unwrap();
        let server = FileServer::new(Limits {
            max_reads: MAX_READS,
            ack_timeout: timeout,
            queued_every: Duration::from_secs(600),
        });
        let dirs = || vec![dir.path().to_path_buf()];
        let mut links = Vec::new();
        let mut count = 0;
        let mut seed = 60u8;
        for (i, sizes) in files.iter().enumerate() {
            let peer = i as PeerId + 1;
            let g = guest();
            for (j, size) in sizes.iter().enumerate() {
                if stagger && j > 0 {
                    wait_until("the first window waits", || {
                        g.files.len() >= ASSET_WINDOW_CHUNKS as usize
                    });
                }
                seed += 1;
                let (digest, _) = file_in(dir.path(), *size, seed);
                server
                    .request(peer, &digest, j as u32 + 1, dirs(), g.conn.clone())
                    .unwrap();
                count += 1;
            }
            links.push(Link { peer, g, cur: None });
        }
        let (mut arrived, mut ended) = (HashSet::new(), HashSet::new());
        let start = Instant::now();
        let mut last = Instant::now();
        while arrived.len() + ended.len() < count {
            assert!(start.elapsed() < Duration::from_secs(20), "stuck");
            std::thread::sleep(Duration::from_millis(2));
            let dt = last.elapsed().as_secs_f64();
            last = Instant::now();
            for l in links.iter_mut() {
                while let Ok(f) = l.g.control.try_recv() {
                    if let ServerMsg::AssetUnavailable { sha256, .. } =
                        serde_json::from_str(&f.text).unwrap()
                    {
                        ended.insert(sha256);
                    }
                }
                if l.cur.is_none()
                    && let Ok(f) = l.g.files.try_recv()
                    && let ServerMsg::AssetChunk {
                        sha256,
                        req,
                        offset,
                        total,
                        data,
                    } = serde_json::from_str(&f.text).unwrap()
                {
                    let end = offset + decoded_len(&data);
                    l.cur = Some((sha256, req, end, total, f.text.len() as f64));
                }
            }
            let active = links.iter().filter(|l| l.cur.is_some()).count();
            if active == 0 {
                continue;
            }
            let share = rate * dt / active as f64;
            for l in links.iter_mut() {
                let Some((digest, req, end, total, left)) = l.cur.as_mut() else {
                    continue;
                };
                *left -= share;
                if *left > 0.0 {
                    continue;
                }
                if !ended.contains(digest.as_str()) {
                    server.ack(l.peer, digest, *req, *end);
                    if *end == *total {
                        arrived.insert(digest.clone());
                    }
                }
                l.cur = None;
            }
        }
        for l in &links {
            server.forget(l.peer);
        }
        (arrived.len(), ended.len())
    }

    /// 512 kbit/s of uplink (about 61.8 KB/s of payload) against the real
    /// time-out, both scaled by the same factor so the test takes seconds.
    fn slow_link() -> (f64, Duration) {
        let scale = 60;
        (61_800.0 * scale as f64, ASSET_ACK_TIMEOUT / scale)
    }

    /// Four transfers at once on a 512 kbit/s uplink: each frame takes
    /// about 45 s to cross, and every file arrives.
    #[test]
    fn four_transfers_on_a_slow_shared_link_all_arrive() {
        let (rate, timeout) = slow_link();
        let size = ASSET_CHUNK_BYTES * 3;
        let (arrived, ended) =
            share_a_link(&[&[size], &[size], &[size], &[size]], false, rate, timeout);
        assert_eq!((arrived, ended), (4, 0));
    }

    /// A guest's second file, asked for when its first file's window already
    /// waits in the connection, on a slow link (a quarter of 512 kbit/s):
    /// its first chunk reaches the guest long after the time-out, behind
    /// the other file's frames, and the file still arrives.
    #[test]
    fn a_second_file_behind_a_full_window_on_a_slow_link_arrives() {
        let (rate, timeout) = slow_link();
        let (arrived, ended) = share_a_link(
            &[&[ASSET_CHUNK_BYTES * 5, ASSET_CHUNK_BYTES]],
            true,
            rate / 4.0,
            timeout,
        );
        assert_eq!((arrived, ended), (2, 0));
    }

    /// Two files of one guest sharing a link that carries one frame in a
    /// little under the time-out (scaled): the guest's progress comes once
    /// a frame, each file gets a chunk every two frames, and both arrive
    /// inside their caps.
    #[test]
    fn two_files_on_a_link_of_a_frame_per_time_out_both_arrive() {
        let timeout = ASSET_ACK_TIMEOUT / 200;
        let frame = (4 * ASSET_CHUNK_BYTES.div_ceil(3) + 200) as f64;
        let rate = frame / (0.9 * timeout.as_secs_f64());
        let size = ASSET_CHUNK_BYTES * 4;
        let (arrived, ended) = share_a_link(&[&[size, size]], false, rate, timeout);
        assert_eq!((arrived, ended), (2, 0));
    }

    /// A one-chunk file asked behind the guest's other file's full window,
    /// on a link of a frame per 0.9 of the time-out (scaled): it waits about
    /// five frames, inside its cap of twice the time-out for its chunk, its
    /// window and one more, and both arrive.
    #[test]
    fn a_small_file_behind_a_full_window_arrives() {
        let timeout = ASSET_ACK_TIMEOUT / 200;
        let frame = (4 * ASSET_CHUNK_BYTES.div_ceil(3) + 200) as f64;
        let rate = frame / (0.9 * timeout.as_secs_f64());
        let (arrived, ended) = share_a_link(
            &[&[ASSET_CHUNK_BYTES * 4, ASSET_CHUNK_BYTES]],
            true,
            rate,
            timeout,
        );
        assert_eq!((arrived, ended), (2, 0));
    }

    /// A guest that never acknowledges file B but keeps its clock going by
    /// asking for a small file A, finishing it, and asking again: B is
    /// ended at its cap, counted from when it was first owed.
    #[test]
    fn a_file_kept_alive_by_finishing_another_ends_at_its_cap() {
        let dir = tempfile::tempdir().unwrap();
        let (b, _) = file_in(dir.path(), ASSET_CHUNK_BYTES * 6, 101);
        let (a, _) = file_in(dir.path(), 1000, 102);
        let timeout = Duration::from_millis(100);
        // Six chunks, a window of four and one more, twice the time-out each.
        let cap = timeout * 2 * (6 + 5);
        let server = FileServer::with_limits(2, timeout);
        let mut g = guest();
        let dirs = || vec![dir.path().to_path_buf()];
        server.request(1, &b, 1, dirs(), g.conn.clone()).unwrap();
        let mut req = 2u32;
        server.request(1, &a, req, dirs(), g.conn.clone()).unwrap();
        let start = Instant::now();
        let (mut rounds, mut ask_again, mut b_owed) = (0u32, false, None);
        let ended_after = loop {
            assert!(start.elapsed() < cap * 2, "B outlived its cap");
            if ask_again {
                req += 1;
                if server.request(1, &a, req, dirs(), g.conn.clone()).is_ok() {
                    ask_again = false;
                } else {
                    req -= 1;
                }
            }
            while let Ok(f) = g.files.try_recv() {
                if let ServerMsg::AssetChunk {
                    sha256,
                    req: r,
                    total,
                    ..
                } = serde_json::from_str(&f.text).unwrap()
                    && sha256 == a
                    && r == req
                {
                    server.ack(1, &a, req, total);
                    rounds += 1;
                    ask_again = true;
                }
            }
            if b_owed.is_none() {
                b_owed = server
                    .lock()
                    .sending
                    .values()
                    .find(|t| t.digest == b)
                    .and_then(|t| t.owed);
            }
            let mut b_ended = false;
            while let Ok(f) = g.control.try_recv() {
                if let ServerMsg::AssetUnavailable { sha256, reason, .. } =
                    serde_json::from_str(&f.text).unwrap()
                    && sha256 == b
                {
                    assert_eq!(reason, "timed out");
                    b_ended = true;
                }
            }
            if b_ended {
                break b_owed.expect("B was owed").elapsed();
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(
            ended_after + Duration::from_millis(50) >= cap,
            "B ended after {ended_after:?}, before its cap of {cap:?}: the guest's clock was not kept"
        );
        assert!(rounds > 4, "A was finished only {rounds} times");
        server.forget(1);
        wait_until("readers leave", || server.readers() == 0);
    }

    /// A guest that asks for its file again without pause, acknowledging
    /// nothing: the reader restarts each time, and still meets the time.
    #[test]
    fn a_reader_kept_restarting_still_times_out() {
        keep_restarting(true);
    }

    /// The same from the first ask on, so the reader is taken over before
    /// any chunk is handed: the transfer is owed all the same.
    #[test]
    fn a_reader_restarted_before_its_first_chunk_still_times_out() {
        keep_restarting(false);
    }

    /// Ask for a file, wait for its first chunk when `first_chunk`, then ask
    /// again without pause until it is ended, at most ten time-outs.
    fn keep_restarting(first_chunk: bool) {
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let (d, _) = file_in(dir.path(), ASSET_CHUNK_BYTES * 6, 104);
        let timeout = Duration::from_millis(200);
        let server = FileServer::with_limits(4, timeout);
        let mut g = guest();
        let dirs = vec![dir.path().to_path_buf()];
        server
            .request(1, &d, 1, dirs.clone(), g.conn.clone())
            .unwrap();
        if first_chunk {
            next(&mut g.files);
        }
        let stop = Arc::new(AtomicBool::new(false));
        let asker = {
            let (server, conn, d, dirs, stop) = (
                server.clone(),
                g.conn.clone(),
                d.clone(),
                dirs.clone(),
                stop.clone(),
            );
            std::thread::spawn(move || {
                let mut r = 1u32;
                while !stop.load(Ordering::Relaxed) {
                    r = r.wrapping_add(1);
                    let _ = server.request(1, &d, r, dirs.clone(), conn.clone());
                }
            })
        };
        let start = Instant::now();
        let ended = loop {
            if start.elapsed() > timeout * 10 {
                break None;
            }
            while g.files.try_recv().is_ok() {}
            if let Ok(f) = g.control.try_recv()
                && let ServerMsg::AssetUnavailable { reason, .. } =
                    serde_json::from_str(&f.text).unwrap()
            {
                break Some(reason);
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        stop.store(true, Ordering::Relaxed);
        asker.join().unwrap();
        assert_eq!(ended.as_deref(), Some("timed out"));
        server.forget(1);
        wait_until("readers leave", || server.readers() == 0);
    }

    #[test]
    fn a_guest_that_leaves_ends_its_transfers_and_its_queue() {
        let dir = tempfile::tempdir().unwrap();
        let (a, _) = file_in(dir.path(), ASSET_CHUNK_BYTES * 6, 0);
        let (b, _) = file_in(dir.path(), 10, 1);
        let server = FileServer::with_limits(1, Duration::from_secs(30));
        let mut g = guest();
        server
            .request(1, &a, 1, vec![dir.path().into()], g.conn.clone())
            .unwrap();
        server
            .request(1, &b, 2, vec![dir.path().into()], g.conn.clone())
            .unwrap();
        next(&mut g.files);
        assert_eq!(server.in_use(), 2);
        server.forget(1);
        assert_eq!(server.in_use(), 0, "freed at once");
        wait_until("the reader stops", || server.readers() == 0);
    }

    #[test]
    fn a_cancel_frees_a_place_at_once_queued_or_under_way() {
        let dir = tempfile::tempdir().unwrap();
        let (a, _) = file_in(dir.path(), ASSET_CHUNK_BYTES * 6, 0);
        let (b, _) = file_in(dir.path(), 10, 1);
        let (c, _) = file_in(dir.path(), 20, 2);
        let server = FileServer::with_limits(1, Duration::from_secs(30));
        let mut g = guest();
        let dirs = || vec![dir.path().to_path_buf()];
        server.request(1, &a, 1, dirs(), g.conn.clone()).unwrap();
        server.request(1, &b, 2, dirs(), g.conn.clone()).unwrap();
        next(&mut g.files);
        // A cancel of another ask of the file changes nothing.
        server.cancel(1, &b, 9);
        assert_eq!(server.in_use(), 2);
        // Queued: dropped, never read.
        server.cancel(1, &b, 2);
        assert_eq!(server.in_use(), 1);
        // Under way: ended, its place free for the next.
        server.cancel(1, &a, 1);
        assert_eq!(server.in_use(), 0);
        server.request(1, &c, 3, dirs(), g.conn.clone()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match next(&mut g.files) {
                ServerMsg::AssetChunk { sha256, req, .. } if sha256 == c => {
                    assert_eq!(req, 3);
                    break;
                }
                // What the cancelled transfer had already handed over.
                ServerMsg::AssetChunk { sha256, .. } if sha256 == a => {}
                other => panic!("{other:?}"),
            }
            assert!(Instant::now() < deadline);
        }
        server.forget(1);
    }

    /// A guest asks again for a file it stopped waiting for: the earlier
    /// ask is ended, and the new one is served under its own number.
    #[test]
    fn asking_again_for_a_file_replaces_the_earlier_ask() {
        let dir = tempfile::tempdir().unwrap();
        let (a, _) = file_in(dir.path(), ASSET_CHUNK_BYTES * 6, 0);
        let (b, _) = file_in(dir.path(), ASSET_CHUNK_BYTES * 6, 1);
        let (c, _) = file_in(dir.path(), 10, 2);
        let server = FileServer::default();
        let mut g = guest();
        let dirs = || vec![dir.path().to_path_buf()];
        server.request(1, &a, 1, dirs(), g.conn.clone()).unwrap();
        server.request(1, &b, 2, dirs(), g.conn.clone()).unwrap();
        server.request(1, &a, 3, dirs(), g.conn.clone()).unwrap();
        assert_eq!(server.in_use(), 2);
        assert_eq!(server.request(1, &c, 4, dirs(), g.conn.clone()), Err(BUSY));
        // Another guest may ask for the same file.
        let other = guest();
        server
            .request(2, &a, 1, dirs(), other.conn.clone())
            .unwrap();
        let mut reqs_of_a = Vec::new();
        for _ in 0..ASSET_WINDOW_CHUNKS as usize * 3 {
            match next(&mut g.files) {
                ServerMsg::AssetChunk { sha256, req, .. } if sha256 == a => reqs_of_a.push(req),
                ServerMsg::AssetChunk { .. } => {}
                other => panic!("{other:?}"),
            }
            if reqs_of_a.iter().filter(|r| **r == 3).count() == ASSET_WINDOW_CHUNKS as usize {
                break;
            }
        }
        assert!(reqs_of_a.ends_with(&[3, 3, 3, 3]), "{reqs_of_a:?}");
        server.forget(1);
        server.forget(2);
    }

    /// The finished file's place is free when its last acknowledgement is
    /// handled, so the request a guest sends right behind it (a Gen guest
    /// sends both in one frame) is never told busy.
    #[test]
    fn the_request_right_after_a_last_ack_is_not_busy() {
        let dir = tempfile::tempdir().unwrap();
        let server = FileServer::default();
        let mut g = guest();
        let dirs = || vec![dir.path().to_path_buf()];
        let files: Vec<(String, Vec<u8>)> = (0..22)
            .map(|i| file_in(dir.path(), 100 + i, i as u8))
            .collect();
        server
            .request(1, &files[0].0, 0, dirs(), g.conn.clone())
            .unwrap();
        server
            .request(1, &files[1].0, 1, dirs(), g.conn.clone())
            .unwrap();
        for (i, (asked, _)) in files.iter().enumerate().skip(2) {
            // The next chunk to arrive finishes its file.
            let (digest, req, total) = match next(&mut g.files) {
                ServerMsg::AssetChunk {
                    sha256, req, total, ..
                } => (sha256, req, total),
                other => panic!("{other:?}"),
            };
            server.ack(1, &digest, req, total);
            assert_eq!(
                server.request(1, asked, i as u32, dirs(), g.conn.clone()),
                Ok(()),
                "round {i}"
            );
        }
        server.forget(1);
    }

    /// Both of a guest's files go through its one connection: two windows
    /// fit its file channel, and a writer slower than the readers holds
    /// them up without losing either.
    #[test]
    fn two_files_to_one_guest_both_arrive_through_a_slow_writer() {
        let dir = tempfile::tempdir().unwrap();
        let (a, a_bytes) = file_in(dir.path(), ASSET_CHUNK_BYTES * 7 + 3, 0);
        let (b, b_bytes) = file_in(dir.path(), ASSET_CHUNK_BYTES * 6 + 1, 1);
        let server = FileServer::default();
        let mut g = guest();
        let dirs = || vec![dir.path().to_path_buf()];
        server.request(1, &a, 1, dirs(), g.conn.clone()).unwrap();
        server.request(1, &b, 2, dirs(), g.conn.clone()).unwrap();
        // The readers fill both windows before the writer takes anything.
        wait_until("both windows handed over", || {
            g.files.len() == 2 * ASSET_WINDOW_CHUNKS as usize
        });
        let mut have: HashMap<String, Vec<u8>> = HashMap::new();
        let engine = base64::engine::general_purpose::STANDARD;
        while have.get(&a).map(Vec::len) != Some(a_bytes.len())
            || have.get(&b).map(Vec::len) != Some(b_bytes.len())
        {
            std::thread::sleep(Duration::from_millis(10));
            match next(&mut g.files) {
                ServerMsg::AssetChunk {
                    sha256,
                    req,
                    offset,
                    data,
                    ..
                } => {
                    let got = have.entry(sha256.clone()).or_default();
                    assert_eq!(offset, got.len() as u64);
                    got.extend(engine.decode(data).unwrap());
                    server.ack(1, &sha256, req, got.len() as u64);
                }
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(have[&a], a_bytes);
        assert_eq!(have[&b], b_bytes);
        assert!(g.control.try_recv().is_err(), "no refusal");
        wait_until("both places free", || server.in_use() == 0);
    }

    /// A guest that acknowledges everything it was sent and asks again and
    /// again, while nothing takes its frames, holds what fits its channel
    /// and no more: the reader waits there, keeping its place.
    #[test]
    fn a_guest_acking_ahead_cannot_grow_what_waits_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let (digest, _) = file_in(dir.path(), ASSET_CHUNK_BYTES * 16, 0);
        let server = FileServer::with_limits(4, Duration::from_millis(600));
        let mut g = guest();
        let dirs = || vec![dir.path().to_path_buf()];
        let start = Instant::now();
        let mut req = 0;
        while start.elapsed() < Duration::from_millis(400) {
            if server.in_use() == 0 {
                req += 1;
                server
                    .request(1, &digest, req, dirs(), g.conn.clone())
                    .unwrap();
            }
            server.ack(1, &digest, req, u64::MAX);
            assert!(g.files.len() <= FILE_CHANNEL_FRAMES);
            std::thread::sleep(Duration::from_millis(3));
        }
        assert_eq!(g.files.len(), FILE_CHANNEL_FRAMES, "the channel is full");
        assert_eq!(req, 1, "the reader holds its place while it waits");
        assert_eq!(server.readers(), 1);
        // With nothing taken it times out, said on the control path.
        timed_out(said(&mut g.control), &digest, 1);
        server.forget(1);
        wait_until("the reader stops", || server.readers() == 0);
    }

    #[test]
    fn a_full_house_queues_a_third_guest_who_then_gets_its_files() {
        let dir = tempfile::tempdir().unwrap();
        let big: Vec<String> = (0..4)
            .map(|i| file_in(dir.path(), ASSET_CHUNK_BYTES * 6, i).0)
            .collect();
        let (small, small_bytes) = file_in(dir.path(), 100, 9);
        let (small2, _) = file_in(dir.path(), 50, 10);
        let server = FileServer::new(Limits {
            queued_every: Duration::from_millis(100),
            ..Limits::default()
        });
        let dirs = || vec![dir.path().to_path_buf()];
        let mut guests = Vec::new();
        // Guests 1 and 2 take every reader, and stall.
        for (i, d) in big.iter().enumerate() {
            let g = guest();
            server
                .request(1 + (i as u64 / 2), d, 1, dirs(), g.conn.clone())
                .unwrap();
            guests.push(g);
        }
        for g in &mut guests {
            next(&mut g.files);
        }
        assert_eq!(server.readers(), MAX_READS);
        // Guest 3 is not told busy: it waits its turn, and is told so, again
        // every so often while it waits.
        let mut g3 = guest();
        server
            .request(3, &small, 1, dirs(), g3.conn.clone())
            .unwrap();
        server
            .request(3, &small2, 2, dirs(), g3.conn.clone())
            .unwrap();
        for _ in 0..2 {
            assert!(matches!(
                said(&mut g3.control),
                ServerMsg::AssetQueued { .. }
            ));
        }
        server.note_queued(Instant::now());
        assert!(g3.control.try_recv().is_err(), "not yet again");
        server.note_queued(Instant::now() + Duration::from_millis(150));
        for req in [1, 2] {
            assert!(matches!(
                said(&mut g3.control),
                ServerMsg::AssetQueued { req: r, .. } if r == req
            ));
        }
        assert!(
            quiet(&mut g3.files, Duration::from_millis(100)),
            "no reader free"
        );
        // One of guest 1's files finishes; guest 3 is next, not guest 1.
        server.ack(1, &big[0], 1, CHUNK);
        receive_all(&server, 1, &mut guests[0].files, CHUNK);
        let late = guest();
        let late_file = file_in(dir.path(), 20, 11).0;
        server
            .request(1, &late_file, 2, dirs(), late.conn.clone())
            .unwrap();
        match next(&mut g3.files) {
            ServerMsg::AssetChunk {
                sha256,
                total,
                data,
                ..
            } => {
                assert_eq!(sha256, small);
                assert_eq!(total, small_bytes.len() as u64);
                assert_eq!(
                    base64::engine::general_purpose::STANDARD
                        .decode(data)
                        .unwrap(),
                    small_bytes
                );
            }
            other => panic!("{other:?}"),
        }
        server.ack(3, &small, 1, 100);
        assert!(
            matches!(next(&mut g3.files), ServerMsg::AssetChunk { sha256, .. } if sha256 == small2)
        );
        for p in 1..=3 {
            server.forget(p);
        }
        wait_until("all done", || server.readers() == 0);
    }

    /// A room that stops ends every transfer and every waiting reader at
    /// once, and reads nothing more for anyone.
    #[test]
    fn a_stopped_room_ends_its_readers_at_once() {
        let dir = tempfile::tempdir().unwrap();
        // Lengths no other test uses, so what was read is this test's.
        let files: Vec<String> = (0..6)
            .map(|i| file_in(dir.path(), ASSET_CHUNK_BYTES * 6 + 1013 + i, 0).0)
            .collect();
        let server = FileServer::default();
        let dirs = || vec![dir.path().to_path_buf()];
        let mut guests = Vec::new();
        for (i, d) in files.iter().enumerate() {
            let g = guest();
            server
                .request(1 + i as u64 / 2, d, 1, dirs(), g.conn.clone())
                .unwrap();
            guests.push(g);
        }
        for g in guests.iter_mut().take(MAX_READS) {
            next(&mut g.files);
        }
        let stopped = Instant::now();
        server.shutdown();
        wait_until("every reader leaves", || server.readers() == 0);
        assert!(stopped.elapsed() < Duration::from_secs(1));
        assert_eq!(server.in_use(), 0);
        for g in guests.iter_mut().skip(MAX_READS) {
            assert!(quiet(&mut g.files, Duration::from_millis(50)));
        }
        for d in &files[MAX_READS..] {
            assert!(!was_read(d), "a queued request was read");
        }
        assert_eq!(
            server.request(9, &files[0], 1, dirs(), guest().conn),
            Err(BUSY)
        );
    }

    /// A request whose guest's connection has gone is dropped unread.
    #[test]
    fn a_request_for_a_gone_connection_is_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let (a, _) = file_in(dir.path(), ASSET_CHUNK_BYTES * 6, 0);
        let (b, _) = file_in(dir.path(), 10_009, 0);
        let server = FileServer::with_limits(1, Duration::from_secs(30));
        let mut g = guest();
        let gone = guest();
        let dirs = || vec![dir.path().to_path_buf()];
        server.request(1, &a, 1, dirs(), g.conn.clone()).unwrap();
        server.request(2, &b, 1, dirs(), gone.conn.clone()).unwrap();
        next(&mut g.files);
        // Its socket closes; the room has not heard yet.
        drop(gone);
        server.forget(1);
        wait_until("the reader stops", || server.readers() == 0);
        assert_eq!(server.in_use(), 0);
        assert!(!was_read(&b));
    }

    /// Reads made of `digest`'s file so far.
    fn reads_of(digest: &str) -> usize {
        READS
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .filter(|d| *d == digest)
            .count()
    }

    /// One guest asks for the same file over and over, while it is read
    /// and sent, and never acknowledges: each ask takes over the read under
    /// way, so the file is read once and one reader serves it.
    #[test]
    fn asking_again_while_a_file_is_read_takes_over_that_read() {
        let dir = tempfile::tempdir().unwrap();
        let (d, bytes) = file_in(dir.path(), 4 * 1024 * 1024 + 4099, 201);
        let server = FileServer::default();
        let mut g = guest();
        let dirs = || vec![dir.path().to_path_buf()];
        let start = Instant::now();
        let (mut req, mut peak_readers) = (0u32, 0);
        while start.elapsed() < Duration::from_millis(300) {
            req += 1;
            server.request(1, &d, req, dirs(), g.conn.clone()).unwrap();
            peak_readers = peak_readers.max(server.readers());
            assert!(server.in_use() <= 1);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(peak_readers, 1, "one reader for the one file");
        assert_eq!(reads_of(&d), 1, "read once, however often asked");
        // The last ask is served whole, from its first chunk.
        let mut got = Vec::new();
        let engine = base64::engine::general_purpose::STANDARD;
        let deadline = Instant::now() + Duration::from_secs(5);
        while got.len() < bytes.len() {
            assert!(Instant::now() < deadline, "the last ask never arrived");
            match next(&mut g.files) {
                ServerMsg::AssetChunk {
                    req: r,
                    offset,
                    data,
                    ..
                } if r == req => {
                    assert_eq!(offset, got.len() as u64);
                    got.extend(engine.decode(data).unwrap());
                    server.ack(1, &d, req, got.len() as u64);
                }
                ServerMsg::AssetChunk { .. } => {}
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(got, bytes);
        wait_until("the place is free", || server.in_use() == 0);
    }

    /// Ask, cancel, ask, cancel: a reader whose ask was cancelled still
    /// counts against its guest until it lets go of the transfer, so the
    /// guest never has more than its share of readers holding its files,
    /// and the server never more than its readers. What is counted is the
    /// readers holding one of the guest's transfers, not the threads
    /// running: a reader that has let go of a file is briefly still
    /// running before it takes its next request or leaves, and the guest's
    /// next ask may start a reader in that moment.
    #[test]
    fn asking_and_cancelling_over_and_over_runs_no_more_than_a_guests_share() {
        let dir = tempfile::tempdir().unwrap();
        let (d, _) = file_in(dir.path(), 16 * 1024 * 1024 + 4111, 203);
        let server = FileServer::default();
        let g = guest();
        let dirs = || vec![dir.path().to_path_buf()];
        let start = Instant::now();
        let (mut req, mut peak_held, mut peak_readers, mut busy) = (0u32, 0, 0, 0);
        let mut look = || {
            peak_held = peak_held.max(server.holding(1));
            peak_readers = peak_readers.max(server.readers());
        };
        while start.elapsed() < Duration::from_millis(400) {
            req += 1;
            if server.request(1, &d, req, dirs(), g.conn.clone()).is_err() {
                busy += 1;
            }
            look();
            std::thread::sleep(Duration::from_millis(1));
            server.cancel(1, &d, req);
            look();
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            peak_held <= MAX_READS_PER_PEER,
            "{peak_held} readers holding one guest's files"
        );
        assert!(peak_readers <= MAX_READS, "{peak_readers} readers running");
        assert!(busy > 0, "told busy while its readers were still at work");
        server.forget(1);
        wait_until("the readers leave", || server.readers() == 0);
    }

    /// A transfer whose first chunk cannot go yet (the guest's link is
    /// full of another file's window) is still said to wait, so the
    /// guest's idle clock does not run out on it; once its first chunk has
    /// gone, nothing more is said.
    #[test]
    fn an_ask_is_said_to_wait_until_its_first_chunk_goes() {
        let dir = tempfile::tempdir().unwrap();
        let (d, _) = file_in(dir.path(), 300, 205);
        let server = FileServer::new(Limits {
            queued_every: Duration::from_millis(40),
            ..Limits::default()
        });
        let mut g = guest();
        for _ in 0..FILE_CHANNEL_FRAMES {
            g.conn
                .files
                .try_send(OutboundFrame {
                    text: "another file's chunk".into(),
                    close: false,
                })
                .unwrap();
        }
        server
            .request(1, &d, 4, vec![dir.path().into()], g.conn.clone())
            .unwrap();
        wait_until("it is read", || reads_of(&d) == 1);
        let mut notes = 0;
        let until = Instant::now() + Duration::from_millis(300);
        while Instant::now() < until {
            server.note_queued(Instant::now());
            while let Ok(f) = g.control.try_recv() {
                match serde_json::from_str::<ServerMsg>(&f.text).unwrap() {
                    ServerMsg::AssetQueued { req: 4, .. } => notes += 1,
                    other => panic!("{other:?}"),
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(notes >= 3, "{notes} notes while its first chunk waited");
        // The link takes the other file's chunks, and this one's goes.
        for _ in 0..FILE_CHANNEL_FRAMES {
            g.files.try_recv().unwrap();
        }
        assert!(matches!(
            next(&mut g.files),
            ServerMsg::AssetChunk { req: 4, .. }
        ));
        std::thread::sleep(Duration::from_millis(100));
        server.note_queued(Instant::now() + Duration::from_secs(1));
        assert!(g.control.try_recv().is_err(), "nothing more said");
        server.forget(1);
    }

    #[test]
    fn only_a_regular_file_with_the_digests_bytes_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let good = b"glTF good";
        let digest = crate::gen3d::mesh_file::sha256_hex(good);
        let other = tempfile::tempdir().unwrap();

        // Nothing there.
        assert!(read_verified(&[dir.path().into()], &digest).is_err());

        // Wrong bytes under the name: refused, the next folder tried.
        std::fs::write(dir.path().join(asset_file_name(&digest)), b"changed").unwrap();
        std::fs::write(other.path().join(asset_file_name(&digest)), good).unwrap();
        let dirs = [dir.path().to_path_buf(), other.path().to_path_buf()];
        assert_eq!(read_verified(&dirs, &digest).unwrap(), good);
        assert_eq!(
            read_verified(&dirs[..1], &digest).unwrap_err(),
            "its bytes are not the digest's"
        );

        #[cfg(unix)]
        {
            // A link to the right bytes is still not a stored file.
            let linked = tempfile::tempdir().unwrap();
            let link = linked.path().join(asset_file_name(&digest));
            std::os::unix::fs::symlink(other.path().join(asset_file_name(&digest)), &link).unwrap();
            assert_eq!(
                read_verified(&[linked.path().into()], &digest).unwrap_err(),
                "not a regular file"
            );
            // And the handle is opened without following one.
            assert!(open_no_follow(&link).is_err());
        }
        // Nor is a folder.
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join(asset_file_name(&digest))).unwrap();
        assert_eq!(
            read_verified(&[folder.path().into()], &digest).unwrap_err(),
            "not a regular file"
        );
    }

    #[test]
    fn a_file_over_the_limit_is_refused_unread() {
        let dir = tempfile::tempdir().unwrap();
        let digest = "0".repeat(64);
        let f = std::fs::File::create(dir.path().join(asset_file_name(&digest))).unwrap();
        f.set_len(MAX_ASSET_BYTES + 1).unwrap();
        BYTES_READ.with(|n| n.set(0));
        let err = read_verified(&[dir.path().into()], &digest).unwrap_err();
        assert_eq!(
            err,
            format!("{} bytes is over the limit", MAX_ASSET_BYTES + 1)
        );
        assert_eq!(BYTES_READ.with(|n| n.get()), 0, "not a byte was read");
    }

    #[test]
    fn a_read_stops_one_byte_past_its_cap() {
        /// A source that counts what is pulled from it.
        struct Counting<R>(R, std::rc::Rc<std::cell::Cell<u64>>);
        impl<R: std::io::Read> std::io::Read for Counting<R> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = self.0.read(buf)?;
                self.1.set(self.1.get() + n as u64);
                Ok(n)
            }
        }
        let pulled = std::rc::Rc::new(std::cell::Cell::new(0));
        // A file longer than it said when it was looked at.
        let source = Counting(std::io::repeat(7).take(1_000_000), pulled.clone());
        assert_eq!(
            read_capped(source, 1000).unwrap_err(),
            "grew over the limit while read"
        );
        assert_eq!(pulled.get(), 1001, "one byte past the cap, no more");
        assert_eq!(read_capped(&b"abc"[..], 3).unwrap(), b"abc");
    }

    #[test]
    fn a_name_that_is_not_a_digest_is_never_echoed() {
        for name in ["../../etc/passwd", "", &"A".repeat(64)] {
            match unavailable(name, 1, "not a digest", false) {
                ServerMsg::AssetUnavailable { sha256, .. } => assert_eq!(sha256, ""),
                other => panic!("{other:?}"),
            }
        }
        let d = "a".repeat(64);
        assert!(matches!(
            unavailable(&d, 1, "x", false),
            ServerMsg::AssetUnavailable { sha256, .. } if sha256 == d
        ));
    }
}
