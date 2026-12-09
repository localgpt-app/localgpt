//! Mesh files for guests: which files a session may hand out, and the
//! guest's side of fetching them.
//!
//! A placed mesh file is content-addressed: its record's `mesh_asset` has
//! `path` = `<sha256>.glb` and `sha256` = that digest. A guest asks for a
//! file by its digest alone (`fetch_asset`), and the host answers only for
//! a digest the session document names that way, in chunks small enough
//! for a relay frame (`asset_chunk`), or says why not
//! (`asset_unavailable`), or that the ask waits in its queue
//! (`asset_queued`). The guest acknowledges what it holds (`asset_ack`),
//! and the host keeps at most [`ASSET_WINDOW_CHUNKS`] chunks past that on
//! their way; a guest that stops waiting for a file says so
//! (`asset_cancel`). No I/O here: the host reads its files and the
//! guest checks the bytes; this module decides what may be asked for and
//! keeps a guest's fetches in order.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use crate::doc::WorldDoc;
use localgpt_world_types as wt;

/// The largest file a session hands out.
pub const MAX_ASSET_BYTES: u64 = 64 * 1024 * 1024;

/// Bytes of file per `asset_chunk` (before base64): a chunk's frame stays
/// under the relay's 1 MiB.
pub const ASSET_CHUNK_BYTES: usize = 512 * 1024;

/// Fetches a guest keeps outstanding at once; the rest wait their turn.
pub const MAX_OUTSTANDING_FETCHES: usize = 2;

/// Times a guest asks again after a host said it was busy.
pub const FETCH_RETRIES: u32 = 3;

/// Chunks a host sends past the guest's last acknowledgement.
pub const ASSET_WINDOW_CHUNKS: u64 = 4;

/// How long a host waits for a guest to acknowledge a whole chunk more (or
/// the end) of any of its files, once one of them is on its way, before it
/// ends every transfer of that guest as timed out. No speed floor: a slow
/// link is slow but loses no file, as long as it carries a chunk this often.
pub const ASSET_ACK_TIMEOUT: Duration = Duration::from_secs(90);

/// How long a guest waits with no chunk and no `asset_queued` for any of
/// its fetches, once the host has answered one, before it ends them.
/// Longer than [`ASSET_ACK_TIMEOUT`], so the host's clock runs out first;
/// its word can wait behind a frame being written, and on a very slow link
/// the guest ends first and says the file stopped arriving. The outcome is
/// the same.
pub const FETCH_IDLE: Duration = Duration::from_secs(120);

/// The longest a guest waits for an ask the host has not answered at all
/// (no chunk, no `asset_queued`); a host notes a waiting ask every
/// [`ASSET_QUEUED_EVERY`], so only a broken one gets here.
pub const FETCH_UNANSWERED: Duration = Duration::from_secs(600);

/// How often a host says a request still waits (`asset_queued`): in its
/// queue, being read, or with its first chunk not yet sent. Well inside
/// [`FETCH_IDLE`].
pub const ASSET_QUEUED_EVERY: Duration = Duration::from_secs(20);

/// Whether `name` is a digest a guest may ask for: exactly 64 lowercase
/// hex characters, and nothing else (no extension, no folder).
pub fn is_digest(name: &str) -> bool {
    name.len() == 64
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The file name a digest is stored and referenced under.
pub fn asset_file_name(digest: &str) -> String {
    format!("{digest}.glb")
}

/// The digest a record's mesh file is named by: `sha256` well-formed and
/// `path` exactly `<sha256>.glb`. Any other reference is not served.
pub fn served_digest(mesh: &wt::MeshAssetRef) -> Option<&str> {
    let digest = mesh.sha256.as_deref()?;
    (is_digest(digest) && mesh.path == asset_file_name(digest)).then_some(digest)
}

/// Every served digest the document's entities name, each once.
pub fn mesh_file_digests(doc: &WorldDoc) -> Vec<String> {
    let mut seen = HashSet::new();
    doc.entities()
        .filter_map(|e| e.mesh_asset.as_ref().and_then(served_digest))
        .filter(|d| seen.insert(d.to_string()))
        .map(str::to_string)
        .collect()
}

/// Whether the document names `digest` as a served mesh file: the check a
/// host makes before it looks at any file.
pub fn references_mesh_file(doc: &WorldDoc, digest: &str) -> bool {
    is_digest(digest)
        && doc
            .entities()
            .filter_map(|e| e.mesh_asset.as_ref())
            .any(|m| served_digest(m) == Some(digest))
}

/// The served digests a batch of ops names afresh, read against the
/// document `before` it: an entity spawned with a mesh file, or a patch
/// that sets an entity's file to another digest than it had. What a guest
/// may ask for again after a fetch of it failed; a batch that only moves an
/// entity, or recolours its file's nodes, names nothing afresh.
pub fn newly_referenced(before: &WorldDoc, ops: &[wt::EditOp]) -> Vec<String> {
    fn walk(before: &WorldDoc, ops: &[wt::EditOp], out: &mut Vec<String>) {
        for op in ops {
            let mesh = match op {
                wt::EditOp::SpawnEntity { entity } => entity.mesh_asset.as_ref(),
                wt::EditOp::ModifyEntity { id, patch } => {
                    let had = before
                        .get(id.0)
                        .and_then(|e| e.mesh_asset.as_ref())
                        .and_then(served_digest);
                    patch
                        .mesh_asset
                        .as_ref()
                        .and_then(Option::as_ref)
                        .filter(|m| served_digest(m) != had)
                }
                wt::EditOp::Batch { ops } => {
                    walk(before, ops, out);
                    None
                }
                _ => None,
            };
            if let Some(digest) = mesh.and_then(served_digest)
                && !out.iter().any(|d| d == digest)
            {
                out.push(digest.to_string());
            }
        }
    }
    let mut out = Vec::new();
    walk(before, ops, &mut out);
    out
}

/// One file arriving in chunks: in order, and no more than it said.
#[derive(Debug)]
struct Assembly {
    total: u64,
    bytes: Vec<u8>,
}

/// One fetch on its way: its ask's number, what came so far, when it was
/// asked for and whether the host has answered it.
#[derive(Debug)]
struct Fetch {
    req: u32,
    assembly: Option<Assembly>,
    asked: Instant,
    /// A chunk or `asset_queued` came for this ask.
    answered: bool,
}

/// What a chunk did to its file.
#[derive(Debug, PartialEq, Eq)]
pub enum ChunkOutcome {
    /// More to come; `received` bytes so far, to acknowledge.
    Pending { received: u64 },
    /// The whole file, still to be checked against its digest.
    Complete(Vec<u8>),
    /// The file is dropped, with why: the guest tells the host
    /// (`asset_cancel`). A later reference to it may ask again.
    Refused(String),
    /// A chunk for nothing this guest is fetching, or for an earlier ask of
    /// it; ignored.
    Unasked,
}

/// What a guest does after `asset_unavailable`.
#[derive(Debug, PartialEq, Eq)]
pub enum UnavailableOutcome {
    /// Ask again after a short wait ([`FetchQueue::requeue`]).
    RetryLater,
    /// Given up on; a later reference to it may ask again.
    GaveUp,
    /// About nothing this guest is fetching, or an earlier ask; ignored.
    Unasked,
}

/// A guest's fetches: each digest asked for once while it is wanted, at
/// most [`MAX_OUTSTANDING_FETCHES`] on their way, the rest queued. Each ask
/// has its own number (`req`), and an answer to another number is not this
/// ask's. A fetch that fails (refused, given up, answered and then
/// [`FETCH_IDLE`] with no chunk or note for any fetch, or unanswered for
/// [`FETCH_UNANSWERED`]) is forgotten, so a later reference to the digest,
/// and only that, asks again.
#[derive(Debug, Default)]
pub struct FetchQueue {
    seen: HashSet<String>,
    waiting: VecDeque<String>,
    outstanding: HashMap<String, Fetch>,
    busy_retries: HashMap<String, u32>,
    next_req: u32,
    /// The last chunk or `asset_queued` for any fetch on its way: all of a
    /// guest's files come over one connection, so one file's chunks say the
    /// host is still sending, and the other's may wait behind them.
    life: Option<Instant>,
}

impl FetchQueue {
    /// Want the file `digest` names, unless it is wanted, on its way or
    /// held already, or is not a digest.
    pub fn want(&mut self, digest: &str) {
        if is_digest(digest) && self.seen.insert(digest.to_string()) {
            self.waiting.push_back(digest.to_string());
        }
    }

    /// Whether `digest` is wanted, on its way or held.
    pub fn knows(&self, digest: &str) -> bool {
        self.seen.contains(digest)
    }

    /// Mark `digest` as held without fetching (the guest has the file).
    pub fn have(&mut self, digest: &str) {
        self.seen.insert(digest.to_string());
    }

    /// Drop everything about `digest` but a fetch on its way: it failed,
    /// and only a new reference wants it again.
    pub fn forget(&mut self, digest: &str) {
        self.seen.remove(digest);
        self.busy_retries.remove(digest);
        self.waiting.retain(|d| d != digest);
    }

    /// The asks to send now, each a digest and its number: as many queued
    /// digests as fit beside those already on their way.
    pub fn next_requests(&mut self, now: Instant) -> Vec<(String, u32)> {
        let mut out = Vec::new();
        while self.outstanding.len() < MAX_OUTSTANDING_FETCHES {
            let Some(digest) = self.waiting.pop_front() else {
                break;
            };
            self.next_req = self.next_req.wrapping_add(1);
            self.outstanding.insert(
                digest.clone(),
                Fetch {
                    req: self.next_req,
                    assembly: None,
                    asked: now,
                    answered: false,
                },
            );
            out.push((digest, self.next_req));
        }
        out
    }

    /// Fetches on their way.
    pub fn outstanding(&self) -> usize {
        self.outstanding.len()
    }

    /// Whether `digest` is on its way.
    pub fn is_outstanding(&self, digest: &str) -> bool {
        self.outstanding.contains_key(digest)
    }

    /// The fetch of `digest` this answer is for: on its way, under `req`.
    fn asked(&mut self, digest: &str, req: u32) -> Option<&mut Fetch> {
        self.outstanding.get_mut(digest).filter(|f| f.req == req)
    }

    /// Whether an answer about `digest` under `req` is for an ask on its
    /// way: looked at before anything is done with it (a chunk decoded).
    pub fn is_asked(&self, digest: &str, req: u32) -> bool {
        self.outstanding.get(digest).is_some_and(|f| f.req == req)
    }

    /// The host says ask `req` for `digest` still waits for its first
    /// chunk: alive, and so is every other fetch. Whether it was this
    /// guest's.
    pub fn queued(&mut self, digest: &str, req: u32, now: Instant) -> bool {
        match self.asked(digest, req) {
            Some(fetch) => {
                fetch.answered = true;
                self.life = Some(now);
                true
            }
            None => false,
        }
    }

    /// A chunk of `digest`, for ask `req`, arrived.
    pub fn chunk(
        &mut self,
        digest: &str,
        req: u32,
        offset: u64,
        total: u64,
        data: &[u8],
        now: Instant,
    ) -> ChunkOutcome {
        if !self.is_asked(digest, req) {
            return ChunkOutcome::Unasked;
        }
        self.life = Some(now);
        let Some(fetch) = self.asked(digest, req) else {
            return ChunkOutcome::Unasked;
        };
        fetch.answered = true;
        let refuse = |q: &mut Self, why: String| {
            q.outstanding.remove(digest);
            q.forget(digest);
            ChunkOutcome::Refused(why)
        };
        if total > MAX_ASSET_BYTES {
            return refuse(self, format!("{total} bytes is over the limit"));
        }
        let assembly = fetch.assembly.get_or_insert_with(|| Assembly {
            total,
            bytes: Vec::new(),
        });
        if assembly.total != total {
            return refuse(self, "its chunks disagree on its size".into());
        }
        if offset != assembly.bytes.len() as u64 {
            return refuse(self, "a chunk arrived out of order".into());
        }
        if offset + data.len() as u64 > total {
            return refuse(self, "more bytes than it said".into());
        }
        assembly.bytes.extend_from_slice(data);
        let received = assembly.bytes.len() as u64;
        if received == total {
            let done = self.outstanding.remove(digest).and_then(|f| f.assembly);
            return ChunkOutcome::Complete(done.map(|a| a.bytes).unwrap_or_default());
        }
        ChunkOutcome::Pending { received }
    }

    /// The whole file arrived but is not what its digest promises (or could
    /// not be kept), or the guest dropped it: forgotten, as a refused chunk
    /// is.
    pub fn failed(&mut self, digest: &str) {
        self.outstanding.remove(digest);
        self.forget(digest);
    }

    /// The host said ask `req` for `digest` is not coming; `retry` when
    /// only because it was busy. Ignored unless it is this guest's ask on
    /// its way.
    pub fn unavailable(&mut self, digest: &str, req: u32, retry: bool) -> UnavailableOutcome {
        if self.asked(digest, req).is_none() {
            return UnavailableOutcome::Unasked;
        }
        self.outstanding.remove(digest);
        if retry {
            let tries = self.busy_retries.entry(digest.to_string()).or_default();
            if *tries < FETCH_RETRIES {
                *tries += 1;
                return UnavailableOutcome::RetryLater;
            }
        }
        self.forget(digest);
        UnavailableOutcome::GaveUp
    }

    /// Ask for `digest` again, first in line (after a busy answer), if it
    /// is still wanted.
    pub fn requeue(&mut self, digest: &str) {
        if self.seen.contains(digest)
            && !self.outstanding.contains_key(digest)
            && !self.waiting.iter().any(|d| d == digest)
        {
            self.waiting.push_front(digest.to_string());
        }
    }

    /// End the answered fetches when the host has sent no chunk and no
    /// note for any fetch in [`FETCH_IDLE`], and those never answered in
    /// [`FETCH_UNANSWERED`]: they are forgotten, and returned with their
    /// asks' numbers, for the guest to cancel at the host.
    pub fn expire(&mut self, now: Instant) -> Vec<(String, u32)> {
        let idle = self
            .life
            .is_some_and(|life| now.saturating_duration_since(life) >= FETCH_IDLE);
        let ended: Vec<(String, u32)> = self
            .outstanding
            .iter()
            .filter(|(_, f)| {
                if f.answered {
                    idle
                } else {
                    now.saturating_duration_since(f.asked) >= FETCH_UNANSWERED
                }
            })
            .map(|(d, f)| (d.clone(), f.req))
            .collect();
        for (digest, _) in &ended {
            self.failed(digest);
        }
        ended
    }

    /// Drop every fetch, on its way or waiting (the guest is leaving, or
    /// its connection went): the digests that were on their way, with
    /// their asks' numbers, for the guest to cancel while it can.
    pub fn drop_all(&mut self) -> Vec<(String, u32)> {
        let out: Vec<(String, u32)> = self.outstanding.drain().map(|(d, f)| (d, f.req)).collect();
        self.seen.clear();
        self.waiting.clear();
        self.busy_retries.clear();
        self.life = None;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wt::{MeshAssetRef, WorldEntity};

    const D: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const E: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

    fn mesh(path: &str, sha: Option<&str>) -> MeshAssetRef {
        let mut m = MeshAssetRef::new(path);
        m.sha256 = sha.map(str::to_string);
        m
    }

    fn doc_with(meshes: Vec<MeshAssetRef>) -> WorldDoc {
        let entities: Vec<WorldEntity> = meshes
            .into_iter()
            .enumerate()
            .map(|(i, m)| {
                let mut e = WorldEntity::new(i as u64 + 1, format!("thing{i}"));
                e.mesh_asset = Some(m);
                e
            })
            .collect();
        WorldDoc::from_entities("w", &entities, None).unwrap()
    }

    #[test]
    fn only_a_bare_lowercase_digest_is_a_name() {
        assert!(is_digest(D));
        for bad in [
            "",
            "../etc/passwd",
            "/etc/passwd",
            &format!("{D}.glb"),
            &D.to_uppercase(),
            &D[..63],
            &format!("{}/{}", &D[..31], &D[32..]),
            &format!("{}g", &D[..63]),
        ] {
            assert!(!is_digest(bad), "{bad:?}");
        }
    }

    #[test]
    fn a_digest_is_served_only_as_its_own_file_name() {
        let doc = doc_with(vec![
            mesh(&format!("{D}.glb"), Some(D)),
            // An editor controls `path`: a digest beside another path is
            // not a served file.
            mesh("../../secret.glb", Some(E)),
        ]);
        assert!(references_mesh_file(&doc, D));
        assert!(!references_mesh_file(&doc, E));
        assert!(!references_mesh_file(&doc, &format!("{D}.glb")));
        assert_eq!(mesh_file_digests(&doc), vec![D.to_string()]);
        assert_eq!(served_digest(&mesh(&format!("{D}.glb"), None)), None);
        assert_eq!(served_digest(&mesh("rock.glb", Some(D))), None);
    }

    #[test]
    fn a_guest_keeps_two_fetches_out_and_asks_each_digest_once() {
        let now = Instant::now();
        let mut q = FetchQueue::default();
        q.want(D);
        q.want(E);
        q.want(D);
        q.want("not a digest");
        let third = "a".repeat(64);
        q.want(&third);
        assert_eq!(
            q.next_requests(now),
            vec![(D.to_string(), 1), (E.to_string(), 2)]
        );
        assert!(q.next_requests(now).is_empty(), "two are out");
        assert_eq!(
            q.chunk(D, 1, 0, 3, b"abc", now),
            ChunkOutcome::Complete(b"abc".to_vec())
        );
        assert_eq!(q.next_requests(now), vec![(third.clone(), 3)]);
        q.want(D);
        assert!(
            q.next_requests(now).is_empty(),
            "a digest is asked for once"
        );
    }

    #[test]
    fn chunks_assemble_in_order_and_no_further() {
        let now = Instant::now();
        let mut q = FetchQueue::default();
        q.want(D);
        q.next_requests(now);
        assert_eq!(
            q.chunk(D, 1, 0, 5, b"ab", now),
            ChunkOutcome::Pending { received: 2 }
        );
        assert_eq!(
            q.chunk(D, 1, 2, 5, b"cde", now),
            ChunkOutcome::Complete(b"abcde".to_vec())
        );
        assert_eq!(q.chunk(D, 1, 0, 5, b"ab", now), ChunkOutcome::Unasked);

        for (chunks, why) in [
            (vec![(0, 4, &b"ab"[..]), (3, 4, &b"cd"[..])], "out of order"),
            // A chunk that overlaps what came: as out of order as a gap.
            (
                vec![(0, 6, &b"abc"[..]), (1, 6, &b"bcd"[..])],
                "out of order",
            ),
            (vec![(0, 3, &b"abcd"[..])], "more bytes"),
            (vec![(0, 4, &b"ab"[..]), (2, 5, &b"cd"[..])], "disagree"),
            (vec![(0, MAX_ASSET_BYTES + 1, &b"ab"[..])], "over the limit"),
        ] {
            let mut q = FetchQueue::default();
            q.want(D);
            q.next_requests(now);
            let mut last = ChunkOutcome::Unasked;
            for (offset, total, data) in chunks {
                last = q.chunk(D, 1, offset, total, data, now);
            }
            match last {
                ChunkOutcome::Refused(reason) => assert!(reason.contains(why), "{reason}"),
                other => panic!("{why}: {other:?}"),
            }
            assert_eq!(q.outstanding(), 0, "a refused file frees its place");
            assert!(!q.knows(D), "and is forgotten, for a new reference");
            q.want(D);
            assert_eq!(q.next_requests(now), vec![(D.to_string(), 2)]);
        }
    }

    #[test]
    fn busy_is_retried_a_few_times_then_given_up_and_forgotten() {
        let now = Instant::now();
        let mut q = FetchQueue::default();
        q.want(D);
        for i in 0..FETCH_RETRIES {
            assert_eq!(q.next_requests(now), vec![(D.to_string(), i + 1)]);
            assert_eq!(
                q.unavailable(D, i + 1, true),
                UnavailableOutcome::RetryLater
            );
            assert!(q.knows(D), "still wanted while it is retried");
            q.requeue(D);
        }
        let last = FETCH_RETRIES + 1;
        assert_eq!(q.next_requests(now), vec![(D.to_string(), last)]);
        assert_eq!(q.unavailable(D, last, true), UnavailableOutcome::GaveUp);
        assert!(!q.knows(D));
        q.want(E);
        q.next_requests(now);
        assert_eq!(
            q.unavailable(E, last + 1, false),
            UnavailableOutcome::GaveUp
        );
        assert!(!q.knows(E));
    }

    #[test]
    fn an_unavailable_for_nothing_asked_is_ignored() {
        let now = Instant::now();
        let mut q = FetchQueue::default();
        assert_eq!(q.unavailable(D, 1, false), UnavailableOutcome::Unasked);
        q.want(D);
        q.next_requests(now);
        assert_eq!(
            q.chunk(D, 1, 0, 10, b"abc", now),
            ChunkOutcome::Pending { received: 3 }
        );
        // About another digest: the fetch on its way is untouched.
        assert_eq!(q.unavailable(E, 1, false), UnavailableOutcome::Unasked);
        assert_eq!(
            q.chunk(D, 1, 3, 10, b"defghij", now),
            ChunkOutcome::Complete(b"abcdefghij".to_vec())
        );
        // Nor does one arriving after the file came undo it.
        assert_eq!(q.unavailable(D, 1, false), UnavailableOutcome::Unasked);
        assert!(q.knows(D));
    }

    /// An answer to an ask the guest dropped (its `timed out`, its late
    /// chunks) arrives after the guest asked again: not the new ask's.
    #[test]
    fn an_answer_to_an_earlier_ask_never_touches_a_later_one() {
        let now = Instant::now();
        let mut q = FetchQueue::default();
        q.want(D);
        assert_eq!(q.next_requests(now), vec![(D.to_string(), 1)]);
        // The guest stops waiting, and a new reference asks again.
        assert_eq!(q.expire(now + FETCH_UNANSWERED), vec![(D.to_string(), 1)]);
        q.want(D);
        assert_eq!(q.next_requests(now), vec![(D.to_string(), 2)]);
        assert_eq!(q.unavailable(D, 1, false), UnavailableOutcome::Unasked);
        assert_eq!(q.chunk(D, 1, 0, 3, b"old", now), ChunkOutcome::Unasked);
        assert!(!q.queued(D, 1, now));
        assert!(q.is_outstanding(D), "the new ask goes on");
        assert_eq!(
            q.chunk(D, 2, 0, 3, b"new", now),
            ChunkOutcome::Complete(b"new".to_vec())
        );
    }

    #[test]
    fn the_idle_clock_starts_when_the_host_answers() {
        let start = Instant::now();
        let mut q = FetchQueue::default();
        q.want(D);
        q.want(E);
        q.next_requests(start);
        // Nothing from the host yet: only the unanswered limit runs.
        assert!(q.expire(start + FETCH_IDLE * 3).is_empty());
        // Queued notes keep an ask alive past the idle limit, and past
        // the unanswered one: time queued is not counted.
        let mut t = start;
        for _ in 0..40 {
            t += ASSET_QUEUED_EVERY;
            assert!(q.queued(E, 2, t));
            q.queued(D, 1, t);
            assert!(q.expire(t).is_empty());
        }
        assert!(t > start + FETCH_UNANSWERED);
        // A chunk of one file keeps both alive.
        let later = t + FETCH_IDLE / 2;
        q.chunk(D, 1, 0, 10, b"abc", later);
        assert!(q.expire(t + FETCH_IDLE).is_empty());
        let mut ended = q.expire(later + FETCH_IDLE);
        ended.sort();
        assert_eq!(ended, vec![(D.to_string(), 1), (E.to_string(), 2)]);
        assert!(!q.knows(E) && !q.knows(D));
        assert_eq!(q.outstanding(), 0);
    }

    /// Both of a guest's files come over one connection: while one file's
    /// chunks keep coming, the other, which waits behind them, is not given
    /// up, however long it takes and however big the file. An ask never
    /// answered at all still ends at its own limit.
    #[test]
    fn one_files_chunks_keep_the_other_alive_and_there_is_no_limit_in_all() {
        let start = Instant::now();
        let big = MAX_ASSET_BYTES;
        let mut q = FetchQueue::default();
        q.want(D);
        q.want(E);
        q.next_requests(start);
        // E heard once, then nothing more of it: its chunk sits behind D's.
        assert!(q.queued(E, 2, start));
        let mut t = start;
        let mut got = 0u64;
        // D trickles in for three hours, a chunk just inside the idle limit.
        while t < start + Duration::from_secs(3 * 3600) {
            t += FETCH_IDLE - Duration::from_secs(1);
            assert!(q.expire(t).is_empty(), "ended at {:?}", t - start);
            q.chunk(D, 1, got, big, &[0; 16], t);
            got += 16;
        }
        assert!(q.is_outstanding(E) && q.is_outstanding(D));
        let mut ended = q.expire(t + FETCH_IDLE);
        ended.sort();
        assert_eq!(ended, vec![(D.to_string(), 1), (E.to_string(), 2)]);

        // A fetch the host never answered is not kept by another's chunks
        // past its own limit, nor ended by the idle one.
        let third = "a".repeat(64);
        q.want(D);
        q.want(&third);
        let asked = start + Duration::from_secs(20_000);
        assert_eq!(q.next_requests(asked).len(), 2);
        let mut t = asked;
        while t + FETCH_IDLE / 2 < asked + FETCH_UNANSWERED {
            t += FETCH_IDLE / 2;
            // An empty chunk: news of D, no bytes.
            assert_eq!(
                q.chunk(D, 3, 0, big, &[], t),
                ChunkOutcome::Pending { received: 0 }
            );
            assert!(q.expire(t).is_empty());
        }
        assert_eq!(q.expire(asked + FETCH_UNANSWERED), vec![(third.clone(), 4)]);
    }

    #[test]
    fn dropping_everything_names_what_was_on_its_way() {
        let now = Instant::now();
        let mut q = FetchQueue::default();
        for d in [D, E, &"a".repeat(64)] {
            q.want(d);
        }
        q.next_requests(now);
        let mut dropped = q.drop_all();
        dropped.sort();
        assert_eq!(dropped, vec![(D.to_string(), 1), (E.to_string(), 2)]);
        assert_eq!(q.outstanding(), 0);
        assert!(q.next_requests(now).is_empty(), "nothing waits any more");
        assert!(!q.knows(D));
    }

    #[test]
    fn only_a_spawn_or_a_patch_setting_a_file_names_it_afresh() {
        let file = |d: &str| mesh(&format!("{d}.glb"), Some(d));
        let mut spawned = WorldEntity::new(1, "rock");
        spawned.mesh_asset = Some(file(D));
        let set = wt::EntityPatch {
            mesh_asset: Some(Some(file(E))),
            ..Default::default()
        };
        let moved = wt::EntityPatch {
            transform: Some(Default::default()),
            ..Default::default()
        };
        let cleared = wt::EntityPatch {
            mesh_asset: Some(None),
            ..Default::default()
        };
        let ops = vec![
            wt::EditOp::Batch {
                ops: vec![wt::EditOp::SpawnEntity { entity: spawned }],
            },
            wt::EditOp::ModifyEntity {
                id: wt::EntityId(2),
                patch: set,
            },
            wt::EditOp::ModifyEntity {
                id: wt::EntityId(1),
                patch: moved.clone(),
            },
            wt::EditOp::ModifyEntity {
                id: wt::EntityId(1),
                patch: cleared,
            },
        ];
        let empty = doc_with(vec![]);
        assert_eq!(
            newly_referenced(&empty, &ops),
            vec![D.to_string(), E.to_string()]
        );
        assert!(
            newly_referenced(
                &empty,
                &[wt::EditOp::ModifyEntity {
                    id: wt::EntityId(1),
                    patch: moved,
                }]
            )
            .is_empty()
        );

        // A patch that keeps the entity's file and changes only how its
        // nodes look (a recolour) names nothing afresh; another file does.
        let before = doc_with(vec![file(D)]);
        let mut recoloured = file(D);
        recoloured.node_overrides = vec![wt::NodeOverride {
            node: "roof".into(),
            visible: None,
            color: Some([1.0, 0.0, 0.0, 1.0]),
        }];
        let recolour = wt::EditOp::ModifyEntity {
            id: wt::EntityId(1),
            patch: wt::EntityPatch {
                mesh_asset: Some(Some(recoloured)),
                ..Default::default()
            },
        };
        assert!(newly_referenced(&before, &[recolour]).is_empty());
        let swap = wt::EditOp::ModifyEntity {
            id: wt::EntityId(1),
            patch: wt::EntityPatch {
                mesh_asset: Some(Some(file(E))),
                ..Default::default()
            },
        };
        assert_eq!(newly_referenced(&before, &[swap]), vec![E.to_string()]);
    }
}
