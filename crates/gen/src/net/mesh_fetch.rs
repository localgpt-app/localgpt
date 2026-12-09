//! A Gen guest's side of a session's mesh files.
//!
//! When the host's welcome carries an `asset_base`, the guest asks for each
//! mesh file the document names that its own store lacks, two at a time
//! ([`localgpt_world_sync::assets::FetchQueue`]), and acknowledges each
//! chunk so the host sends the next. A whole file is checked off the main
//! thread, on Bevy's async pool: hashed once, and used only when its bytes
//! hash to the digest its record names. It is then written into the
//! guest's own store under that name (atomically, so a file there is
//! always a checked one, and a later session or a save finds it), and the
//! entities waiting for it are filled. A file whose bytes are wrong is
//! refused, logged, said on the panel and not written; what the guest
//! draws stays as it is.
//!
//! A file in the store counts by its name and is not hashed again. A fetch
//! that fails (refused, given up after a busy host, answered and then no
//! chunk or note for any fetch in
//! [`localgpt_world_sync::assets::FETCH_IDLE`], or never answered) is
//! forgotten, and one the guest drops is cancelled at the host: a later
//! reference to the digest, an entity spawned with it or a patch setting it to another
//! file, asks again; the rest of what the room sends does not. Once the
//! connection is gone, nothing more is asked or said.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use base64::Engine as _;
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, TaskPool, futures::check_ready};
use bevy::world_serialization::WorldAsset;
use localgpt_world_sync::WorldDoc;
use localgpt_world_sync::assets::{
    ChunkOutcome, FetchQueue, UnavailableOutcome, asset_file_name, mesh_file_digests,
    newly_referenced, served_digest,
};
use localgpt_world_types as wt;

use crate::gen3d::mesh_file;
use crate::gen3d::plugin::PendingGltfLoads;
use crate::gen3d::registry::GltfSource;

/// How long a guest waits before asking again after a busy host.
pub const RETRY_AFTER: Duration = Duration::from_secs(1);

/// What a chunk asks of the guest.
#[derive(Debug, PartialEq, Eq)]
pub enum Received {
    /// Nothing: a chunk for no fetch on its way.
    Ignored,
    /// Acknowledge `received` bytes to the host.
    Ack(u64),
}

/// The guest's fetches, and the files that arrived for the scene to draw.
#[derive(Resource, Default)]
pub struct GuestFiles {
    /// The host serves files (its welcome had an `asset_base`).
    enabled: bool,
    queue: FetchQueue,
    retries: Vec<(String, Instant)>,
    /// Whole files being checked and stored, off the main thread.
    checking: Vec<(String, Task<Result<PathBuf, String>>)>,
    /// Digests stored since the scene last looked, with where.
    arrived: Vec<(String, PathBuf)>,
    /// Why each file refused by its check was, since the panel last looked.
    refused: Vec<String>,
}

impl GuestFiles {
    /// The host serves its files: fetch what the document names.
    pub fn enable(&mut self) {
        self.enabled = true;
    }

    /// The connection is gone: nothing more is asked for, nothing on its
    /// way is waited for, and nothing more is said (a check that finishes
    /// later stores a good file, but a refusal goes unsaid).
    pub fn close(&mut self) {
        self.enabled = false;
        self.queue.drop_all();
        self.retries.clear();
        self.refused.clear();
    }

    /// A whole world arrived (a welcome or a snapshot), and every entity in
    /// it is spawned afresh: want each file it names that `store` lacks.
    pub fn note_world(&mut self, doc: &WorldDoc, store: Option<&Path>) {
        for digest in mesh_file_digests(doc) {
            self.note_reference(&digest, store);
        }
    }

    /// A batch of ops arrived, to be applied to `before`: want the files it
    /// names afresh (a spawn, or a patch setting an entity's file to
    /// another), and nothing else it touches.
    pub fn note_ops(&mut self, before: &WorldDoc, ops: &[wt::EditOp], store: Option<&Path>) {
        for digest in newly_referenced(before, ops) {
            self.note_reference(&digest, store);
        }
    }

    fn note_reference(&mut self, digest: &str, store: Option<&Path>) {
        if !self.enabled || self.queue.knows(digest) {
            return;
        }
        if store.is_some_and(|s| s.join(asset_file_name(digest)).is_file()) {
            self.queue.have(digest);
        } else {
            self.queue.want(digest);
        }
    }

    /// A chunk of ask `req` arrived. `Ok` with what to acknowledge; `Err`
    /// with why when the file is refused (nothing written), which the
    /// guest cancels at the host. A whole file goes to be checked and
    /// stored ([`Self::poll_checks`]).
    #[allow(clippy::too_many_arguments)]
    pub fn chunk(
        &mut self,
        store: Option<&Path>,
        digest: &str,
        req: u32,
        offset: u64,
        total: u64,
        data: &str,
        now: Instant,
    ) -> Result<Received, String> {
        // Another ask's chunk is dropped before it is decoded: a mangled
        // stale one never ends the ask on its way.
        if !self.queue.is_asked(digest, req) {
            return Ok(Received::Ignored);
        }
        let bytes = match base64::engine::general_purpose::STANDARD.decode(data) {
            Ok(bytes) => bytes,
            Err(e) => {
                self.queue.failed(digest);
                return Err(format!("a chunk is not base64 ({e})"));
            }
        };
        match self.queue.chunk(digest, req, offset, total, &bytes, now) {
            ChunkOutcome::Unasked => Ok(Received::Ignored),
            ChunkOutcome::Pending { received } => Ok(Received::Ack(received)),
            ChunkOutcome::Refused(why) => Err(why),
            ChunkOutcome::Complete(bytes) => {
                let Some(store) = store.map(Path::to_path_buf) else {
                    self.queue.failed(digest);
                    return Err("this Gen has no store for mesh files".into());
                };
                let d = digest.to_string();
                let task = AsyncComputeTaskPool::get_or_init(TaskPool::default)
                    .spawn(async move { mesh_file::store_if_digest(&bytes, &store, &d) });
                self.checking.push((digest.to_string(), task));
                Ok(Received::Ack(total))
            }
        }
    }

    /// The host says ask `req` for `digest` waits in its queue: alive.
    pub fn queued(&mut self, digest: &str, req: u32, now: Instant) {
        self.queue.queued(digest, req, now);
    }

    /// The files whose check finished since the last call: each stored
    /// (and waiting to be drawn, [`Self::take_arrived`]) or refused with
    /// why ([`Self::take_refused`]), and then forgotten.
    pub fn poll_checks(&mut self) -> Vec<(String, Result<PathBuf, String>)> {
        let mut done = Vec::new();
        self.checking
            .retain_mut(|(digest, task)| match check_ready(task) {
                Some(result) => {
                    done.push((digest.clone(), result));
                    false
                }
                None => true,
            });
        for (digest, result) in &done {
            match result {
                Ok(path) => self.arrived.push((digest.clone(), path.clone())),
                Err(why) => {
                    self.queue.forget(digest);
                    if self.enabled {
                        self.refused.push(why.clone());
                    }
                }
            }
        }
        done
    }

    /// Why each file refused by its check was, since the last call.
    pub fn take_refused(&mut self) -> Vec<String> {
        std::mem::take(&mut self.refused)
    }

    /// Whole files still being checked.
    #[cfg(test)]
    pub fn checking(&self) -> usize {
        self.checking.len()
    }

    /// The host will not send `digest` for ask `req`; `retry` when only
    /// because it was busy. `None` when that is not an ask on its way
    /// (ignored); else whether the guest has given up on it.
    pub fn unavailable(
        &mut self,
        digest: &str,
        req: u32,
        retry: bool,
        now: Instant,
    ) -> Option<bool> {
        match self.queue.unavailable(digest, req, retry) {
            UnavailableOutcome::Unasked => None,
            UnavailableOutcome::RetryLater => {
                self.retries.push((digest.to_string(), now + RETRY_AFTER));
                Some(false)
            }
            UnavailableOutcome::GaveUp => Some(true),
        }
    }

    /// The fetches ended because the host went quiet on all of them for
    /// [`localgpt_world_sync::assets::FETCH_IDLE`], or never answered one:
    /// ended and forgotten, each with its ask's number,
    /// for the guest to cancel at the host.
    pub fn expire(&mut self, now: Instant) -> Vec<(String, u32)> {
        self.queue.expire(now)
    }

    /// What to ask the host for now, each digest with the ask's number.
    pub fn requests(&mut self, now: Instant) -> Vec<(String, u32)> {
        if !self.enabled {
            return Vec::new();
        }
        let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.retries)
            .into_iter()
            .partition(|(_, at)| *at <= now);
        self.retries = later;
        for (digest, _) in due {
            self.queue.requeue(&digest);
        }
        self.queue.next_requests(now)
    }

    /// The digests stored since the last call, with where.
    pub fn take_arrived(&mut self) -> Vec<(String, PathBuf)> {
        std::mem::take(&mut self.arrived)
    }

    /// A check that finished between two looks: the file lands as if its
    /// task had just been polled.
    #[cfg(test)]
    pub(crate) fn land(&mut self, digest: &str, path: PathBuf) {
        self.arrived.push((digest.to_string(), path));
    }
}

/// Fill the entities that were waiting for a file that just arrived: each
/// with a record naming it and nothing loaded or queued to load, as a
/// world load fills its placeholders, with the record's per-node recolours
/// and visibility. Runs before this frame's ops spawn anything, so an
/// entity spawned from now on finds the file itself; one that found it
/// already (the file was stored after this ran last frame) is not filled
/// again.
pub fn fill_arrived(
    mut commands: Commands,
    mut files: ResMut<GuestFiles>,
    mut pending: ResMut<PendingGltfLoads>,
    asset_server: Res<AssetServer>,
    sources: Query<(
        Entity,
        &GltfSource,
        Option<&Name>,
        Has<bevy::world_serialization::WorldAssetRoot>,
    )>,
) {
    for (digest, result) in files.poll_checks() {
        match result {
            Ok(path) => tracing::info!("session file {digest} stored at {}", path.display()),
            Err(why) => tracing::warn!("session file {digest} refused: {why}"),
        }
    }
    let arrived = files.take_arrived();
    if arrived.is_empty() {
        return;
    }
    // Hashed on the pool already: its first spawn need not hash it again.
    for (digest, path) in &arrived {
        pending.proved(path, digest);
    }
    let Some(store) = pending.store().map(Path::to_path_buf) else {
        return;
    };
    for (entity, source, name, loaded) in &sources {
        let mut mesh = wt::MeshAssetRef::new(source.path.clone());
        mesh.sha256 = source.sha256.clone();
        let Some(digest) = served_digest(&mesh) else {
            continue;
        };
        if !arrived.iter().any(|(d, _)| d == digest)
            || loaded
            || pending.fills(entity, &asset_server)
        {
            continue;
        }
        let path = store.join(asset_file_name(digest));
        pending.used(&path);
        let asset_path = path.to_string_lossy().trim_start_matches('/').to_string();
        let handle = asset_server.load::<WorldAsset>(format!("{asset_path}#Scene0"));
        let name = name.map(|n| n.as_str().to_string()).unwrap_or_default();
        pending.fill(handle, &name, &source.path, entity);
        // A swap to a file that was missing left its overrides out.
        if !source.node_overrides.is_empty() {
            commands
                .entity(entity)
                .insert(localgpt_world_bevy::nodes::NodeOverrides(
                    source.node_overrides.clone(),
                ));
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use localgpt_world_sync::assets::FETCH_IDLE;

    pub(crate) fn doc_naming(bytes: &[u8]) -> (WorldDoc, String) {
        let digest = mesh_file::sha256_hex(bytes);
        let mut e = wt::WorldEntity::new(1, "terrain");
        let mut mesh = wt::MeshAssetRef::new(asset_file_name(&digest));
        mesh.sha256 = Some(digest.clone());
        e.mesh_asset = Some(mesh);
        (WorldDoc::from_entities("w", &[e], None).unwrap(), digest)
    }

    fn b64(bytes: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    /// The digests asked for, without their numbers.
    fn asked(files: &mut GuestFiles, now: Instant) -> Vec<String> {
        files.requests(now).into_iter().map(|(d, _)| d).collect()
    }

    /// Wait (a few seconds at most) for the checks under way to finish.
    pub(crate) fn finish_checks(files: &mut GuestFiles) -> Vec<(String, Result<PathBuf, String>)> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut done = Vec::new();
        while files.checking() > 0 {
            assert!(Instant::now() < deadline, "a check did not finish");
            done.extend(files.poll_checks());
            std::thread::sleep(Duration::from_millis(2));
        }
        done
    }

    #[test]
    fn nothing_is_fetched_from_a_host_that_serves_no_files() {
        let store = tempfile::tempdir().unwrap();
        let (doc, _) = doc_naming(b"glTF");
        let mut files = GuestFiles::default();
        files.note_world(&doc, Some(store.path()));
        assert!(files.requests(Instant::now()).is_empty());
    }

    #[test]
    fn a_file_in_the_store_is_used_by_its_name_and_not_asked_for() {
        let store = tempfile::tempdir().unwrap();
        let (doc, digest) = doc_naming(b"glTF");
        // Wrong bytes under the right name: the store is trusted by name,
        // as the guest's own scene trusts it; nothing is fetched.
        std::fs::write(store.path().join(asset_file_name(&digest)), b"not it").unwrap();
        let mut files = GuestFiles::default();
        files.enable();
        files.note_world(&doc, Some(store.path()));
        assert!(files.requests(Instant::now()).is_empty());
        assert!(files.queue.knows(&digest));
    }

    #[test]
    fn a_checked_file_is_stored_under_its_digest_off_the_main_thread() {
        let store = tempfile::tempdir().unwrap();
        let bytes = b"glTF the host's terrain";
        let (doc, digest) = doc_naming(bytes);
        let mut files = GuestFiles::default();
        files.enable();
        files.note_world(&doc, Some(store.path()));
        let now = Instant::now();
        assert_eq!(files.requests(now), vec![(digest.clone(), 1)]);
        // Asked once while it is on its way.
        files.note_world(&doc, Some(store.path()));
        assert!(files.requests(now).is_empty());

        let (a, b) = bytes.split_at(5);
        let total = bytes.len() as u64;
        let s = Some(store.path());
        assert_eq!(
            files.chunk(s, &digest, 1, 0, total, &b64(a), now),
            Ok(Received::Ack(5))
        );
        assert_eq!(
            files.chunk(s, &digest, 1, 5, total, &b64(b), now),
            Ok(Received::Ack(total))
        );
        let done = finish_checks(&mut files);
        let path = store.path().join(asset_file_name(&digest));
        assert_eq!(done, vec![(digest.clone(), Ok(path.clone()))]);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(files.take_arrived(), vec![(digest, path)]);
    }

    #[test]
    fn a_corrupted_file_is_refused_not_written_and_asked_again_only_on_a_new_reference() {
        let store = tempfile::tempdir().unwrap();
        let (doc, digest) = doc_naming(b"glTF the host's terrain");
        let mut files = GuestFiles::default();
        files.enable();
        files.note_world(&doc, Some(store.path()));
        let now = Instant::now();
        files.requests(now);
        let bad = b"glTF the hosX's terrain";
        files
            .chunk(
                Some(store.path()),
                &digest,
                1,
                0,
                bad.len() as u64,
                &b64(bad),
                now,
            )
            .unwrap();
        let done = finish_checks(&mut files);
        assert!(matches!(&done[..], [(_, Err(why))] if why.contains("not its digest")));
        assert_eq!(std::fs::read_dir(store.path()).unwrap().count(), 0);
        assert!(files.take_arrived().is_empty());
        assert_eq!(files.take_refused().len(), 1);

        // Ops that touch the entity but name nothing afresh ask for nothing:
        // a move, and a patch keeping its file with a node recoloured.
        let moved = wt::EditOp::ModifyEntity {
            id: wt::EntityId(1),
            patch: wt::EntityPatch {
                transform: Some(Default::default()),
                ..Default::default()
            },
        };
        let mut mesh = wt::MeshAssetRef::new(asset_file_name(&digest));
        mesh.sha256 = Some(digest.clone());
        let mut recoloured = mesh.clone();
        recoloured.node_overrides = vec![wt::NodeOverride {
            node: "roof".into(),
            visible: None,
            color: Some([0.0, 1.0, 0.0, 1.0]),
        }];
        let set = |mesh: &wt::MeshAssetRef| wt::EditOp::ModifyEntity {
            id: wt::EntityId(1),
            patch: wt::EntityPatch {
                mesh_asset: Some(Some(mesh.clone())),
                ..Default::default()
            },
        };
        files.note_ops(&doc, &[moved, set(&recoloured)], Some(store.path()));
        assert!(files.requests(now).is_empty());

        // A patch giving an entity the file it did not have is a new
        // reference.
        let bare =
            WorldDoc::from_entities("w", &[wt::WorldEntity::new(1, "terrain")], None).unwrap();
        files.note_ops(&bare, &[set(&mesh)], Some(store.path()));
        assert_eq!(asked(&mut files, now), vec![digest.clone()]);

        // Refused again; then a spawn naming it is a new reference too.
        files
            .chunk(Some(store.path()), &digest, 2, 0, 3, &b64(b"bad"), now)
            .unwrap();
        finish_checks(&mut files);
        let mut e = wt::WorldEntity::new(9, "copy");
        e.mesh_asset = Some(mesh);
        files.note_ops(&doc, &[wt::EditOp::spawn(e)], Some(store.path()));
        assert_eq!(asked(&mut files, now), vec![digest]);
    }

    #[test]
    fn a_chunk_that_is_not_base64_ends_the_fetch() {
        let store = tempfile::tempdir().unwrap();
        let (doc, digest) = doc_naming(b"glTF");
        let mut files = GuestFiles::default();
        files.enable();
        files.note_world(&doc, Some(store.path()));
        let now = Instant::now();
        files.requests(now);
        let err = files
            .chunk(Some(store.path()), &digest, 1, 0, 4, "not base64!", now)
            .unwrap_err();
        assert!(err.contains("not base64"), "{err}");
        assert_eq!(files.queue.outstanding(), 0);
        assert!(!files.queue.knows(&digest));
        // Garbage for a fetch not on its way is ignored, not an error.
        assert_eq!(
            files.chunk(Some(store.path()), &digest, 1, 0, 4, "not base64!", now),
            Ok(Received::Ignored)
        );
    }

    #[test]
    fn an_unsolicited_unavailable_is_ignored() {
        let store = tempfile::tempdir().unwrap();
        let (doc, digest) = doc_naming(b"glTF the terrain");
        let other = mesh_file::sha256_hex(b"something else");
        let mut files = GuestFiles::default();
        files.enable();
        files.note_world(&doc, Some(store.path()));
        let now = Instant::now();
        files.requests(now);
        assert_eq!(files.unavailable(&other, 1, false, now), None);
        assert_eq!(files.unavailable("", 1, false, now), None);
        // An answer to another ask of this very file is not this one's.
        assert_eq!(files.unavailable(&digest, 7, false, now), None);
        assert!(files.queue.is_outstanding(&digest), "the fetch goes on");
    }

    #[test]
    fn a_busy_host_is_asked_again_after_a_wait_then_given_up() {
        let store = tempfile::tempdir().unwrap();
        let (doc, digest) = doc_naming(b"glTF");
        let mut files = GuestFiles::default();
        files.enable();
        files.note_world(&doc, Some(store.path()));
        let mut now = Instant::now();
        let mut req = 1;
        assert_eq!(files.requests(now), vec![(digest.clone(), req)]);
        for _ in 0..localgpt_world_sync::assets::FETCH_RETRIES {
            assert_eq!(files.unavailable(&digest, req, true, now), Some(false));
            assert!(files.requests(now).is_empty(), "not at once");
            now += RETRY_AFTER;
            req += 1;
            assert_eq!(files.requests(now), vec![(digest.clone(), req)]);
        }
        assert_eq!(files.unavailable(&digest, req, true, now), Some(true));
        assert!(!files.queue.knows(&digest), "given up, and forgotten");
        // Only a new reference asks again; the next scan of a world does.
        assert!(files.requests(now + RETRY_AFTER).is_empty());
        files.note_world(&doc, Some(store.path()));
        assert_eq!(asked(&mut files, now), vec![digest]);
    }

    #[test]
    fn a_fetch_that_goes_quiet_ends() {
        let store = tempfile::tempdir().unwrap();
        let (doc, digest) = doc_naming(b"glTF");
        let mut files = GuestFiles::default();
        files.enable();
        files.note_world(&doc, Some(store.path()));
        let now = Instant::now();
        files.requests(now);
        files
            .chunk(Some(store.path()), &digest, 1, 0, 4, &b64(b"gl"), now)
            .unwrap();
        assert!(files.expire(now + FETCH_IDLE / 2).is_empty());
        assert_eq!(files.expire(now + FETCH_IDLE), vec![(digest.clone(), 1)]);
        assert!(!files.queue.knows(&digest));
    }

    /// A chunk of an earlier ask is dropped before it is decoded, so even
    /// a mangled one never ends the ask on its way.
    #[test]
    fn a_mangled_chunk_of_an_earlier_ask_leaves_the_current_one_alone() {
        let store = tempfile::tempdir().unwrap();
        let (doc, digest) = doc_naming(b"glTF");
        let mut files = GuestFiles::default();
        files.enable();
        files.note_world(&doc, Some(store.path()));
        let now = Instant::now();
        assert_eq!(files.requests(now), vec![(digest.clone(), 1)]);
        assert_eq!(
            files.chunk(Some(store.path()), &digest, 7, 0, 4, "*not base64*", now),
            Ok(Received::Ignored)
        );
        assert!(files.queue.is_asked(&digest, 1), "the ask goes on");
        assert!(
            files
                .chunk(Some(store.path()), &digest, 1, 0, 4, "*not base64*", now)
                .is_err()
        );
    }

    /// A check that ends after the connection went says nothing.
    #[test]
    fn a_refusal_after_the_close_goes_unsaid() {
        let store = tempfile::tempdir().unwrap();
        let (doc, digest) = doc_naming(b"glTF a whole file");
        let mut files = GuestFiles::default();
        files.enable();
        files.note_world(&doc, Some(store.path()));
        let now = Instant::now();
        files.requests(now);
        files
            .chunk(Some(store.path()), &digest, 1, 0, 4, &b64(b"bad!"), now)
            .unwrap();
        files.close();
        let deadline = Instant::now() + Duration::from_secs(5);
        while files.checking() > 0 {
            assert!(Instant::now() < deadline, "the check never ended");
            files.poll_checks();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(files.take_refused().is_empty());
    }

    #[test]
    fn a_closed_guest_asks_for_nothing_more() {
        let store = tempfile::tempdir().unwrap();
        let (doc, _) = doc_naming(b"glTF");
        let mut files = GuestFiles::default();
        files.enable();
        files.note_world(&doc, Some(store.path()));
        files.close();
        let now = Instant::now();
        assert!(files.requests(now).is_empty());
        files.note_world(&doc, Some(store.path()));
        assert!(files.requests(now).is_empty());
        assert!(
            files
                .expire(now + localgpt_world_sync::assets::FETCH_UNANSWERED)
                .is_empty()
        );
    }
}
