//! The session package on disk: `world.ron` (base), `ops.jsonl` (the one
//! log), `session.json` (metadata), `snapshots/rev-<N>.ron` (keyframes).
//!
//! One artifact holds a world, how it was built (edits and tool calls) and
//! what happened in it (inputs, state, clocks); state at any revision is a
//! fold of the log over the base. Reads are tolerant — a torn last line is
//! dropped, unreadable lines skipped and counted — and integrity is
//! checkable through the SHA-256s in `session.json`.
//! See `docs/rfcs/multiplayer/session-package-format.md`.
//!
//! This module owns the package's files; the shapes are world-sync's
//! (`OpLogEntry`, `SessionOp`, `SessionMeta`) and the fold is
//! [`fold_log`]. It lives in world-agent because Gen, Document and Verse all
//! depend on this crate.

use std::fmt;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use localgpt_world_sync as sync;
use localgpt_world_types as wt;
use sync::{OpLogEntry, SessionMeta, WorldDoc, fold_log};

/// The base world, at `base_revision`.
pub const BASE_FILE: &str = "world.ron";
/// The one log, one JSON entry per line.
pub const LOG_FILE: &str = "ops.jsonl";
/// Package metadata and integrity hashes.
pub const META_FILE: &str = "session.json";
/// Derived keyframes, `rev-<N>.ron`.
pub const SNAPSHOTS_DIR: &str = "snapshots";

/// Why a package couldn't be read.
#[derive(Debug)]
pub enum PackageError {
    /// The filesystem said no.
    Io(std::io::Error),
    /// A file isn't the format it should be.
    Parse { file: &'static str, detail: String },
    /// No `session.json` — a legacy session directory, not a package.
    MissingMeta,
}

impl fmt::Display for PackageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Parse { file, detail } => write!(f, "{file} doesn't parse: {detail}"),
            Self::MissingMeta => write!(f, "no {META_FILE} — not a session package"),
        }
    }
}

impl std::error::Error for PackageError {}

impl From<std::io::Error> for PackageError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// A package read from disk: the base it folded from, the entries after
/// it, and the document at the requested revision.
#[derive(Debug)]
pub struct SessionPackage {
    /// The metadata as written.
    pub meta: SessionMeta,
    /// The base the fold started from — `world.ron`, or a newer snapshot
    /// when reading at a revision.
    pub base: wt::WorldManifest,
    /// The base's revision.
    pub base_revision: u64,
    /// The log entries after the base, in order (all kinds, not just edits).
    pub entries: Vec<OpLogEntry>,
    /// Log lines that couldn't be read (skipped, not fatal).
    pub skipped_lines: usize,
    /// The document at the requested revision.
    pub doc: WorldDoc,
}

/// SHA-256 as lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Where a snapshot for `revision` lives.
pub fn snapshot_path(dir: &Path, revision: u64) -> PathBuf {
    dir.join(SNAPSHOTS_DIR).join(format!("rev-{revision}.ron"))
}

/// Write a fresh package: the base world at revision 0 plus its metadata.
///
/// Only for a session directory with no log yet — a base written over an
/// existing log would fold its history twice. Returns the metadata written.
pub fn write_base(
    dir: &Path,
    manifest: &wt::WorldManifest,
    app: &str,
    seed: Option<u64>,
    base_revision: u64,
) -> std::io::Result<SessionMeta> {
    std::fs::create_dir_all(dir)?;
    let ron = ron::ser::to_string_pretty(manifest, ron::ser::PrettyConfig::default())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    std::fs::write(dir.join(BASE_FILE), &ron)?;
    let mut meta = SessionMeta::new(manifest.meta.name.clone());
    meta.app = Some(app.to_string());
    meta.base_revision = base_revision;
    meta.head_revision = base_revision;
    meta.seed = seed;
    meta.world_sha256 = Some(sha256_hex(ron.as_bytes()));
    meta.updated_ms = now_ms();
    write_meta(dir, &meta)?;
    Ok(meta)
}

/// Rewrite `session.json`.
pub fn write_meta(dir: &Path, meta: &SessionMeta) -> std::io::Result<()> {
    let json = serde_json::to_string_pretty(meta)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    std::fs::write(dir.join(META_FILE), json)
}

/// Read `session.json`, if the directory is a package.
pub fn read_meta(dir: &Path) -> Result<SessionMeta, PackageError> {
    let bytes = std::fs::read(dir.join(META_FILE)).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => PackageError::MissingMeta,
        _ => PackageError::Io(e),
    })?;
    serde_json::from_slice(&bytes)
        .map_err(|e| PackageError::Parse {
            file: META_FILE,
            detail: e.to_string(),
        })
        .map(|mut m: SessionMeta| {
            // Never trust a stale head over the log we're about to read.
            m.head_revision = m.head_revision.max(m.base_revision);
            m
        })
}

/// Update the metadata's head and log hash from the log on disk.
///
/// Returns the metadata as written, or `None` when the directory has no
/// `session.json` (a legacy session directory — leave it as it is).
pub fn refresh_meta(dir: &Path, head_revision: u64) -> std::io::Result<Option<SessionMeta>> {
    let Ok(mut meta) = read_meta(dir) else {
        return Ok(None);
    };
    meta.head_revision = head_revision;
    if let Ok(bytes) = std::fs::read(dir.join(LOG_FILE)) {
        meta.log_sha256 = Some(sha256_hex(&bytes));
    }
    meta.updated_ms = now_ms();
    write_meta(dir, &meta)?;
    Ok(Some(meta))
}

/// Append one entry to the log, one JSON line.
pub fn append_entry(dir: &Path, entry: &OpLogEntry) -> std::io::Result<()> {
    let mut line = sync::encode_line(entry)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    line.push('\n');
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(LOG_FILE))?;
    file.write_all(line.as_bytes())
}

/// Write a snapshot: the document at `revision`, a derived keyframe.
pub fn write_snapshot(
    dir: &Path,
    revision: u64,
    manifest: &wt::WorldManifest,
) -> std::io::Result<()> {
    let path = snapshot_path(dir, revision);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let ron = ron::ser::to_string_pretty(manifest, ron::ser::PrettyConfig::default())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    std::fs::write(path, ron)
}

/// The newest snapshot at or below `revision`, as (revision, manifest).
fn newest_snapshot_at_or_below(
    dir: &Path,
    revision: u64,
) -> Result<Option<(u64, wt::WorldManifest)>, PackageError> {
    let entries = match std::fs::read_dir(dir.join(SNAPSHOTS_DIR)) {
        Ok(entries) => entries,
        Err(_) => return Ok(None),
    };
    let mut best: Option<(u64, PathBuf)> = None;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(rest) = name.strip_prefix("rev-") else {
            continue;
        };
        let Some(num) = rest.strip_suffix(".ron") else {
            continue;
        };
        let Ok(rev) = num.parse::<u64>() else {
            continue;
        };
        if rev <= revision && best.as_ref().is_none_or(|(b, _)| rev > *b) {
            best = Some((rev, entry.path()));
        }
    }
    match best {
        None => Ok(None),
        Some((rev, path)) => {
            let text = std::fs::read_to_string(path)?;
            let manifest = ron::from_str(&text).map_err(|e| PackageError::Parse {
                file: "a snapshot",
                detail: e.to_string(),
            })?;
            Ok(Some((rev, manifest)))
        }
    }
}

/// Read a package: the base (or the nearest snapshot at or below `at`,
/// when given), the log entries after it, and the document folded to the
/// requested revision.
///
/// Unreadable log lines are skipped and counted — a torn last line, the
/// crash case, loses at most itself. The fold stops at the first entry
/// that no longer applies, which surfaces as an error.
pub fn read_package(dir: &Path, at: Option<u64>) -> Result<SessionPackage, PackageError> {
    let meta = read_meta(dir)?;
    let ceiling = at.unwrap_or(u64::MAX);

    let (base_revision, base) = match newest_snapshot_at_or_below(dir, ceiling)? {
        Some(snapshot @ (rev, _)) if rev > meta.base_revision => snapshot,
        _ => {
            let text = std::fs::read_to_string(dir.join(BASE_FILE)).map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    PackageError::Parse {
                        file: BASE_FILE,
                        detail: "missing".into(),
                    }
                } else {
                    PackageError::Io(e)
                }
            })?;
            let manifest = ron::from_str(&text).map_err(|e| PackageError::Parse {
                file: BASE_FILE,
                detail: e.to_string(),
            })?;
            (meta.base_revision, manifest)
        }
    };

    let mut entries = Vec::new();
    let mut skipped = 0usize;
    if let Ok(log) = std::fs::read_to_string(dir.join(LOG_FILE)) {
        for line in log.lines() {
            if line.trim().is_empty() {
                continue;
            }
            match sync::decode_line(line) {
                Ok(entry) => {
                    if entry.revision > base_revision && entry.revision <= ceiling {
                        entries.push(entry);
                    }
                }
                Err(_) => skipped += 1,
            }
        }
    }

    let mut doc = WorldDoc::from_manifest(&base).map_err(|e| PackageError::Parse {
        file: BASE_FILE,
        detail: format!("base doesn't load: {e}"),
    })?;
    let applied = entries.len();
    doc = fold_log(&doc, &entries).map_err(|e| PackageError::Parse {
        file: LOG_FILE,
        detail: format!("entry {applied} no longer applies: {e}"),
    })?;

    Ok(SessionPackage {
        meta,
        base,
        base_revision,
        entries,
        skipped_lines: skipped,
        doc,
    })
}

// ---------------------------------------------------------------------------
// The transport form
// ---------------------------------------------------------------------------

/// Zip a session directory into the transport form: one `.world` file.
/// The package's `.live/`, and any `.git` or `.DS_Store`, stay behind
/// (see `collect_files`).
///
/// Entries are stored (uncompressed): the assets are already compressed
/// media (GLB, PNG, MP3), and the log stays readable inside the archive.
/// Walk order is sorted, so the same package zips to the same archive.
pub fn export_zip(dir: &Path, dest: &Path) -> Result<(), PackageError> {
    use std::fs::File;
    use std::io::copy;
    use zip::CompressionMethod;
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    let mut files: Vec<PathBuf> = Vec::new();
    collect_files(dir, &mut files)?;
    files.sort();

    let file = File::create(dest)?;
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for path in &files {
        let name = path
            .strip_prefix(dir)
            .map_err(|e| PackageError::Parse {
                file: "the package",
                detail: e.to_string(),
            })?
            .to_string_lossy()
            .replace('\\', "/");
        zip.start_file(name.clone(), options)
            .map_err(|e| PackageError::Parse {
                file: "the package",
                detail: format!("can't start {name}: {e}"),
            })?;
        let mut source = File::open(path)?;
        copy(&mut source, &mut zip)?;
    }
    zip.finish().map_err(|e| PackageError::Parse {
        file: "the package",
        detail: e.to_string(),
    })?;
    Ok(())
}

/// A temporary directory removed when dropped — what a `.world` archive
/// extracts into for reading.
pub struct TempSessionDir(PathBuf);

impl TempSessionDir {
    /// Where the archive extracted.
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempSessionDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Fork a package: a new package whose base is the source folded to
/// `at` (a revision; `None` is head), with the source recorded as
/// provenance and an empty log of its own.
///
/// The copy form of a fork (spec/rfcs/branching-histories.md): the new
/// package folds independently and shares nothing but its history's
/// meaning.
pub fn fork_package(
    from: &Path,
    to: &Path,
    at: Option<u64>,
    app: &str,
) -> Result<SessionMeta, PackageError> {
    let source = read_package(from, at)?;
    let revision = at.unwrap_or_else(|| {
        source.entries.last().map_or(source.base_revision, |e| {
            e.revision.max(source.base_revision)
        })
    });
    let mut meta = write_base(to, &source.doc.to_manifest(), app, None, revision)?;
    meta.forked_from = Some(format!("{}@{}", source.meta.name, revision));
    write_meta(to, &meta)?;
    Ok(meta)
}

/// Extract a `.world` archive (the transport form) into a fresh temporary
/// directory. The package reads from there; the directory goes away when
/// the guard does.
pub fn extract_zip(zip_path: &Path) -> Result<TempSessionDir, PackageError> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "localgpt-world-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir)?;
    let file = std::fs::File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| PackageError::Parse {
        file: "the package archive",
        detail: e.to_string(),
    })?;
    archive.extract(&dir).map_err(|e| PackageError::Parse {
        file: "the package archive",
        detail: e.to_string(),
    })?;
    Ok(TempSessionDir(dir))
}

/// Every file under `dir`, recursively, except what is never transported:
/// the package's own `.live/` (an open app's API token, screenshots,
/// refused batches), at the top; and at any depth a `.git` folder or file
/// (a checkout's config can name a remote with a credential in it) and a
/// Finder's `.DS_Store`. Every other file travels, a hidden one included.
fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    collect_under(dir, dir, out)
}

fn collect_under(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let live = dir == root && name == crate::live::LIVE;
        if live || name == ".git" || name == ".DS_Store" {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            collect_under(root, &path, out)?;
        } else {
            out.push(path);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Where sessions live
// ---------------------------------------------------------------------------

/// The folder of a workspace that holds its sessions, a package each.
pub const SESSIONS_DIR: &str = "sessions";

/// A session's folder name: its name in lowercase letters and digits, dashes
/// between the runs, at most 48 characters; `session` when nothing is left.
pub fn slug(name: &str) -> String {
    let slug = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let slug: String = slug.chars().take(48).collect();
    if slug.is_empty() {
        "session".to_string()
    } else {
        slug
    }
}

/// Where the session called `name` keeps its package in `workspace`.
pub fn session_dir(workspace: &Path, name: &str) -> PathBuf {
    workspace.join(SESSIONS_DIR).join(slug(name))
}

/// A folder for a new session called `name` in `workspace`: its own
/// ([`session_dir`]) when nothing is there yet, else the first free one of
/// `<slug>-2`, `<slug>-3`, … — a session started under a name already used
/// must not write into the earlier one's history.
pub fn new_session_dir(workspace: &Path, name: &str) -> PathBuf {
    let own = session_dir(workspace, name);
    if !own.exists() {
        return own;
    }
    let base = slug(name);
    (2u64..)
        .map(|n| workspace.join(SESSIONS_DIR).join(format!("{base}-{n}")))
        .find(|dir| !dir.exists())
        .unwrap_or(own)
}

/// What a person names a session by (`--resume`, `--replay`,
/// `--export-session`): a path when it looks like one — a separator in it,
/// an `ops.jsonl`, a `.world` — with a leading `~` for the home folder;
/// else a session's name, whose package is in `workspace`.
pub fn resolve(workspace: &Path, spec: &str) -> PathBuf {
    let path_like = spec.contains('/')
        || spec.contains(std::path::MAIN_SEPARATOR)
        || spec.ends_with(".jsonl")
        || spec.ends_with(".world");
    if !path_like {
        return session_dir(workspace, spec);
    }
    let home = |rest: &str| etcetera::home_dir().ok().map(|home| home.join(rest));
    let expanded = match spec.strip_prefix('~') {
        Some("") => home(""),
        Some(rest) if rest.starts_with('/') || rest.starts_with(std::path::MAIN_SEPARATOR) => {
            home(&rest[1..])
        }
        _ => None,
    };
    expanded.unwrap_or_else(|| PathBuf::from(spec))
}

/// Where `export` writes a session's transport form when no destination is
/// given: `<package folder's name>.world`, in the current directory.
pub fn export_name(dir: &Path) -> PathBuf {
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "session".into());
    PathBuf::from(format!("{name}.world"))
}

/// Zip the session `spec` names (see [`resolve`]) into its transport form at
/// `dest` (default [`export_name`]): what `--export-session` does, in Gen
/// and in `localgpt gen`. Returns the package folder and the file written.
pub fn export(
    workspace: &Path,
    spec: &str,
    dest: Option<&Path>,
) -> Result<(PathBuf, PathBuf), PackageError> {
    let dir = resolve(workspace, spec);
    if !dir.is_dir() {
        return Err(PackageError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!(
                "no session package at {} — pass a session name or a package directory",
                dir.display()
            ),
        )));
    }
    let dest = dest.map_or_else(|| export_name(&dir), Path::to_path_buf);
    export_zip(&dir, &dest)?;
    Ok((dir, dest))
}

/// A saved session, as a list of them shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    /// The package's folder.
    pub dir: PathBuf,
    /// Its name, as `session.json` has it.
    pub name: String,
    /// The newest revision its log reaches.
    pub head_revision: u64,
    /// When it was last written, milliseconds since the epoch.
    pub updated_ms: u64,
}

/// The sessions saved in `workspace`, the most recently written first. A
/// folder without a readable `session.json` is not one, and is left out.
pub fn list(workspace: &Path) -> Vec<SessionSummary> {
    let Ok(entries) = std::fs::read_dir(workspace.join(SESSIONS_DIR)) else {
        return Vec::new();
    };
    let mut sessions: Vec<SessionSummary> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|dir| dir.is_dir())
        .filter_map(|dir| {
            let meta = read_meta(&dir).ok()?;
            Some(SessionSummary {
                name: meta.name,
                head_revision: meta.head_revision,
                updated_ms: meta.updated_ms,
                dir,
            })
        })
        .collect();
    sessions.sort_by(|a, b| {
        b.updated_ms
            .cmp(&a.updated_ms)
            .then_with(|| a.name.cmp(&b.name))
    });
    sessions
}

#[cfg(test)]
mod tests {
    use super::*;
    use localgpt_world_sync::{Author, SessionOp};
    use std::sync::atomic::{AtomicU64, Ordering};

    static DIR_SEQ: AtomicU64 = AtomicU64::new(0);

    /// A unique temp dir, removed on drop.
    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "localgpt-session-test-{}-{}",
                std::process::id(),
                DIR_SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn manifest_with(entity_count: u64) -> wt::WorldManifest {
        let mut manifest = wt::WorldManifest::new("test-world");
        for i in 1..=entity_count {
            manifest
                .entities
                .push(wt::WorldEntity::new(i, format!("e{i}")));
        }
        manifest
    }

    fn entry(revision: u64, name: &str) -> OpLogEntry {
        OpLogEntry {
            revision,
            author: Author {
                peer: None,
                name: "maya".into(),
                source: None,
            },
            ops: vec![SessionOp::Edit(Box::new(wt::EditOp::spawn(
                wt::WorldEntity::new(100 + revision, name),
            )))],
            timestamp_ms: revision,
            id: None,
            parent: None,
            message: None,
        }
    }

    #[test]
    fn write_read_roundtrip_and_fold() {
        let dir = TempDir::new();
        let meta = write_base(&dir.0, &manifest_with(2), "gen", Some(7), 0).unwrap();
        assert_eq!(meta.format_version, sync::SESSION_FORMAT_VERSION);
        assert_eq!(meta.world_sha256.as_deref().map(len64), Some(64));

        append_entry(&dir.0, &entry(1, "added")).unwrap();
        refresh_meta(&dir.0, 1).unwrap();

        let pkg = read_package(&dir.0, None).unwrap();
        assert_eq!(pkg.base_revision, 0);
        assert_eq!(pkg.doc.len(), 3); // 2 base + 1 spawned
        assert!(pkg.doc.contains(101));
        assert_eq!(pkg.skipped_lines, 0);
        assert!(pkg.meta.log_sha256.is_some());
    }

    fn len64(s: &str) -> usize {
        s.len()
    }

    #[test]
    fn read_at_revision_uses_snapshots() {
        let dir = TempDir::new();
        write_base(&dir.0, &manifest_with(1), "gen", None, 0).unwrap();
        for rev in 1..=6 {
            append_entry(&dir.0, &entry(rev, &format!("n{rev}"))).unwrap();
        }
        // A snapshot at revision 4: 1 base + 4 spawned.
        let doc = read_package(&dir.0, Some(4)).unwrap().doc;
        write_snapshot(&dir.0, 4, &doc.to_manifest()).unwrap();

        let pkg = read_package(&dir.0, Some(4)).unwrap();
        assert_eq!(pkg.base_revision, 4);
        assert_eq!(pkg.doc.len(), 5);
        assert!(pkg.entries.is_empty()); // nothing after the snapshot

        let head = read_package(&dir.0, None).unwrap();
        assert_eq!(head.doc.len(), 7); // 1 base + 6 spawned
        assert_eq!(head.base_revision, 4);
        assert_eq!(head.entries.len(), 2); // revisions 5 and 6

        let mid = read_package(&dir.0, Some(5)).unwrap();
        assert_eq!(mid.doc.len(), 6);
    }

    #[test]
    fn torn_last_line_is_skipped() {
        let dir = TempDir::new();
        write_base(&dir.0, &manifest_with(0), "gen", None, 0).unwrap();
        append_entry(&dir.0, &entry(1, "one")).unwrap();
        // A crash mid-write: half a line.
        use std::io::Write as _;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(dir.0.join(LOG_FILE))
            .unwrap();
        file.write_all(b"{\"revision\":2,\"auth").unwrap();

        let pkg = read_package(&dir.0, None).unwrap();
        assert_eq!(pkg.skipped_lines, 1);
        assert_eq!(pkg.doc.len(), 1);
    }

    /// The names in an exported archive, sorted.
    fn exported(dir: &Path) -> Vec<String> {
        let out = TempDir::new();
        let zip_path = out.0.join("test.world");
        export_zip(dir, &zip_path).unwrap();
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&zip_path).unwrap()).unwrap();
        let mut names: Vec<String> = (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().unwrap().to_string())
            .collect();
        names.sort();
        names
    }

    fn write(dir: &Path, rel: &str) {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    }

    #[test]
    fn export_zip_leaves_an_open_apps_files_behind() {
        let dir = TempDir::new();
        write_base(&dir.0, &manifest_with(2), "gen", None, 0).unwrap();
        append_entry(&dir.0, &entry(1, "added")).unwrap();
        for rel in [
            ".live/endpoint.json",
            ".live/rejected.jsonl",
            ".live/shot-1.png",
            ".live/replay/0.png",
        ] {
            write(&dir.0, rel);
        }
        let names = exported(&dir.0);
        assert!(names.contains(&"ops.jsonl".to_string()), "{names:?}");
        assert!(
            !names.iter().any(|name| name.starts_with(".live")),
            "the export carries .live/: {names:?}"
        );
    }

    #[test]
    fn export_zip_leaves_git_behind() {
        let dir = TempDir::new();
        write_base(&dir.0, &manifest_with(2), "gen", None, 0).unwrap();
        write(&dir.0, ".git/HEAD");
        write(&dir.0, ".git/objects/ab/cdef");
        let names = exported(&dir.0);
        assert!(
            !names.iter().any(|name| name.starts_with(".git/")),
            "the export carries .git/: {names:?}"
        );
    }

    #[test]
    fn export_zip_leaves_a_nested_checkouts_git_behind() {
        // An asset pack cloned into the package: its files travel, its git
        // config (which can hold a remote with a credential) does not.
        let dir = TempDir::new();
        write_base(&dir.0, &manifest_with(2), "gen", None, 0).unwrap();
        write(&dir.0, "assets/sub/.git/config");
        write(&dir.0, "assets/sub/a.png");
        let names = exported(&dir.0);
        assert!(names.contains(&"assets/sub/a.png".to_string()), "{names:?}");
        assert!(
            !names.iter().any(|name| name.contains(".git")),
            "the export carries a nested .git: {names:?}"
        );
    }

    #[test]
    fn export_zip_leaves_ds_store_behind_at_any_depth() {
        let dir = TempDir::new();
        write_base(&dir.0, &manifest_with(2), "gen", None, 0).unwrap();
        write(&dir.0, ".DS_Store");
        write(&dir.0, "assets/.DS_Store");
        write(&dir.0, "assets/meshes/.DS_Store");
        let names = exported(&dir.0);
        assert!(
            !names.iter().any(|name| name.ends_with(".DS_Store")),
            "the export carries a .DS_Store: {names:?}"
        );
    }

    #[test]
    fn export_zip_keeps_every_other_hidden_file() {
        let dir = TempDir::new();
        write_base(&dir.0, &manifest_with(2), "gen", None, 0).unwrap();
        let kept = [
            ".gitignore",
            ".gitattributes",
            "assets/.take.wav",
            "assets/.live/note.txt",
        ];
        for rel in kept {
            write(&dir.0, rel);
        }
        let names = exported(&dir.0);
        for rel in kept {
            assert!(
                names.contains(&rel.to_string()),
                "{rel} was left out: {names:?}"
            );
        }
    }

    #[test]
    fn exporting_a_live_package_leaves_its_endpoint_behind() {
        // What `--export-session <folder>` does with a package an app holds.
        let dir = TempDir::new();
        crate::headless::run(&dir.0, crate::headless::Command::Init { git: false }).unwrap();
        let live = dir.0.join(crate::live::LIVE);
        std::fs::create_dir_all(&live).unwrap();
        std::fs::write(live.join("endpoint.json"), br#"{"token":"secret"}"#).unwrap();

        let out = TempDir::new();
        let dest = out.0.join("held.world");
        let (_, written) = export(&out.0, &dir.0.to_string_lossy(), Some(&dest)).unwrap();
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&written).unwrap()).unwrap();
        let names: Vec<String> = (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().unwrap().to_string())
            .collect();
        assert!(names.contains(&"manifest.json".to_string()), "{names:?}");
        assert!(
            !names.iter().any(|name| name.starts_with(".live")),
            "the export carries .live/: {names:?}"
        );
    }

    #[test]
    fn export_zip_round_trips_the_transport_form() {
        let dir = TempDir::new();
        write_base(&dir.0, &manifest_with(2), "gen", None, 0).unwrap();
        append_entry(&dir.0, &entry(1, "added")).unwrap();
        let folded = read_package(&dir.0, None).unwrap();

        let zip_path = dir.0.join("test.world");
        export_zip(&dir.0, &zip_path).unwrap();

        // The archive holds the package's files, stored, under relative names.
        let file = std::fs::File::open(&zip_path).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let mut names: Vec<String> = (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().unwrap().to_string())
            .collect();
        names.sort();
        assert!(names.contains(&"world.ron".to_string()));
        assert!(names.contains(&"ops.jsonl".to_string()));
        assert!(names.contains(&"session.json".to_string()));

        // Unzip to a fresh directory; the package folds to the same state.
        let out = TempDir::new();
        archive
            .extract(&out.0)
            .expect("extract is available with default features");
        let unzipped = read_package(&out.0, None).unwrap();
        assert_eq!(unzipped.doc.len(), folded.doc.len());
        assert!(unzipped.doc.contains(101));

        // And through extract_zip, the way --resume castle.world reads one.
        let temp = extract_zip(&zip_path).unwrap();
        let via_temp = read_package(temp.path(), None).unwrap();
        assert_eq!(via_temp.doc.len(), folded.doc.len());
        assert!(via_temp.doc.contains(101));
    }

    #[test]
    fn fork_package_folds_independently_with_provenance() {
        let src = TempDir::new();
        write_base(&src.0, &manifest_with(2), "gen", None, 0).unwrap();
        append_entry(&src.0, &entry(1, "added")).unwrap();
        append_entry(&src.0, &entry(2, "also")).unwrap();

        let dst = TempDir::new();
        let meta = fork_package(&src.0, &dst.0, Some(1), "gen").unwrap();
        assert_eq!(meta.base_revision, 1);
        assert_eq!(meta.forked_from.as_deref(), Some("test-world@1"));

        // The fork holds the base plus revision 1's spawn — not revision
        // 2's — and an empty log of its own.
        let forked = read_package(&dst.0, None).unwrap();
        assert_eq!(forked.doc.len(), 3); // 2 base + 1 spawned
        assert!(forked.doc.contains(101));
        assert!(!forked.doc.contains(102));
        assert!(forked.entries.is_empty());

        // The source is unchanged: still 2 base + 2 spawned.
        assert_eq!(read_package(&src.0, None).unwrap().doc.len(), 4);
    }

    #[test]
    fn missing_meta_is_not_a_package() {
        let dir = TempDir::new();
        assert!(matches!(
            read_package(&dir.0, None),
            Err(PackageError::MissingMeta)
        ));
    }
    #[test]
    fn a_session_is_named_by_its_slug_or_by_a_path() {
        assert_eq!(slug("Maya's World!"), "maya-s-world");
        assert_eq!(slug("   "), "session");
        assert_eq!(slug(&"x".repeat(60)).len(), 48);

        let workspace = Path::new("/ws");
        assert_eq!(
            resolve(workspace, "Castle Build"),
            Path::new("/ws/sessions/castle-build")
        );
        // A path stays one: a separator, a log, an archive.
        assert_eq!(resolve(workspace, "./a/b"), Path::new("./a/b"));
        assert_eq!(resolve(workspace, "ops.jsonl"), Path::new("ops.jsonl"));
        assert_eq!(resolve(workspace, "x.world"), Path::new("x.world"));
        // And `~/` is the home folder.
        let home = etcetera::home_dir().unwrap();
        assert_eq!(resolve(workspace, "~/s/x.world"), home.join("s/x.world"));
    }

    #[test]
    fn saved_sessions_are_listed_newest_first_and_exported_by_name() {
        let workspace = TempDir::new();
        let older = session_dir(&workspace.0, "Older");
        let newer = session_dir(&workspace.0, "Newer");
        let mut meta = write_base(&older, &manifest_with(1), "gen", None, 0).unwrap();
        meta.name = "Older".into();
        meta.updated_ms = 1;
        write_meta(&older, &meta).unwrap();
        let mut meta = write_base(&newer, &manifest_with(2), "gen", None, 0).unwrap();
        meta.name = "Newer".into();
        meta.head_revision = 3;
        meta.updated_ms = 2;
        write_meta(&newer, &meta).unwrap();
        // A folder that is not a package is not a session.
        std::fs::create_dir_all(workspace.0.join(SESSIONS_DIR).join("stray")).unwrap();

        let listed = list(&workspace.0);
        let names: Vec<(&str, u64)> = listed
            .iter()
            .map(|s| (s.name.as_str(), s.head_revision))
            .collect();
        assert_eq!(names, [("Newer", 3), ("Older", 0)]);
        assert_eq!(listed[0].dir, newer);

        let dest = workspace.0.join("out.world");
        let (dir, written) = export(&workspace.0, "Newer", Some(&dest)).unwrap();
        assert_eq!((dir, written.clone()), (newer, dest));
        let back = extract_zip(&written).unwrap();
        assert_eq!(read_package(back.path(), None).unwrap().doc.len(), 2);

        let missing = export(&workspace.0, "nobody", None).unwrap_err();
        assert!(
            missing.to_string().contains("no session package at"),
            "{missing}"
        );
        assert_eq!(
            export_name(Path::new("/ws/sessions/castle")),
            Path::new("castle.world")
        );
    }
}
