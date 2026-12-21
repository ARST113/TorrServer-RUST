//! [`MetaStore`] on redb (DESIGN §11.1): one crash-safe file holding torrent
//! records, their info dictionaries and a few named values.
//!
//! Tables (keys are raw bytes, values are bytes this crate encodes):
//! - `meta`: named values (`schema`, `playback_secret`, ...);
//! - `info`: info hash -> raw bencoded info dictionary;
//! - `torrents`: info hash -> [`TorrentRecord`] in the versioned format below.
//!
//! Durable calls commit with `Durability::Immediate`; `save_record` commits with
//! `Durability::None`, made durable by the next immediate commit or `flush`.

use std::{
    fs::{File, OpenOptions},
    path::{Path, PathBuf},
};

use redb::{
    Database, DatabaseError, Durability, ReadableDatabase, ReadableTable, StorageError,
    TableDefinition, TableError,
};
use seedpipe_engine::{
    Id20, MetaStore, Restored, Resume, StoreError, StoredFile, TorrentCategory, TorrentDetails,
    TorrentRecord, Watched,
};

const META: TableDefinition<&str, &[u8]> = TableDefinition::new("meta");
const INFO: TableDefinition<&[u8], &[u8]> = TableDefinition::new("info");
const TORRENTS: TableDefinition<&[u8], &[u8]> = TableDefinition::new("torrents");

/// Schema of the tables above. A newer file is refused rather than misread.
pub const SCHEMA: u32 = 6;
const SCHEMA_V1: u32 = 1;
/// Encoding version of a record (first byte).
const RECORD_V1: u8 = 1;
const RECORD_V2: u8 = 2;
const RECORD_V3: u8 = 3;
/// Adds player-reported resume times.
const RECORD_V4: u8 = 4;
/// Adds container durations to resume entries (flag bit 2).
const RECORD_V5: u8 = 5;
/// Adds the watched files: a list of (file, Unix seconds) after the times.
const RECORD_V6: u8 = 6;

/// Why the store could not be opened.
#[derive(Debug)]
pub enum OpenError {
    /// Another process (another seedpipe) has the file open.
    InUse(PathBuf),
    /// Written by a newer seedpipe.
    NewerSchema {
        path: PathBuf,
        found: u32,
    },
    /// An incompatible redb file format.
    Format {
        path: PathBuf,
        error: DatabaseError,
    },
    /// Confirmed corruption.
    Corrupt {
        path: PathBuf,
        error: String,
    },
    Io(String),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InUse(p) => write!(f, "another seedpipe is using {}", p.display()),
            Self::NewerSchema { path, found } => write!(
                f,
                "{} was written by a newer seedpipe (schema {found}, this one reads {SCHEMA})",
                path.display()
            ),
            Self::Format { path, error } => write!(f, "{}: {error}", path.display()),
            Self::Corrupt { path, error } => write!(f, "{} is unreadable: {error}", path.display()),
            Self::Io(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for OpenError {}

/// The store. Cheap to share behind an `Arc`.
pub struct RedbStore {
    db: Database,
    #[cfg(target_os = "android")]
    _lock: File,
}

impl RedbStore {
    /// Open or create the store at `path` with a page cache of `cache_bytes`.
    pub fn open(path: &Path, cache_bytes: usize) -> Result<Self, OpenError> {
        let opening = lock_open(path)?;
        Self::open_locked(path, cache_bytes, &opening)
    }

    fn open_locked(path: &Path, cache_bytes: usize, _opening: &File) -> Result<Self, OpenError> {
        private_file(path).map_err(|e| OpenError::Io(format!("{}: {e}", path.display())))?;
        let mut b = redb::Builder::new();
        b.set_cache_size(cache_bytes);
        let repair_path = path.to_owned();
        let reported_repair = std::sync::atomic::AtomicBool::new(false);
        b.set_repair_callback(move |_| {
            if !reported_repair.swap(true, std::sync::atomic::Ordering::Relaxed) {
                tracing::warn!(path = %repair_path.display(), "repairing torrent store");
            }
        });
        let db = b.create(path).map_err(|e| match e {
            DatabaseError::DatabaseAlreadyOpen | DatabaseError::LockProtocolMismatch => {
                OpenError::InUse(path.into())
            }
            DatabaseError::UpgradeRequired(_) => OpenError::Format {
                path: path.into(),
                error: e,
            },
            DatabaseError::Storage(StorageError::Corrupted(_)) => OpenError::Corrupt {
                path: path.into(),
                error: e.to_string(),
            },
            DatabaseError::Storage(StorageError::Io(ref io))
                if io.kind() == std::io::ErrorKind::InvalidData =>
            {
                OpenError::Corrupt {
                    path: path.into(),
                    error: e.to_string(),
                }
            }
            _ => OpenError::Io(format!("{}: {e}", path.display())),
        })?;
        let store = Self {
            db,
            // redb can open on Android without a supported database-file lock.
            // Keep the sidecar flock alive for the full lifetime of this store.
            #[cfg(target_os = "android")]
            _lock: _opening
                .try_clone()
                .map_err(|e| OpenError::Io(format!("{}: {e}", path.display())))?,
        };
        store.check_schema(path)?;
        Ok(store)
    }

    /// Like [`RedbStore::open`], but an unreadable file is moved aside to
    /// `<path>.corrupt-<unix nanoseconds>` and a fresh store is created, so a device
    /// does not fail to start over a bad file. Returns where the old file went.
    pub fn open_or_reset(
        path: &Path,
        cache_bytes: usize,
    ) -> Result<(Self, Option<PathBuf>), OpenError> {
        let opening = lock_open(path)?;
        match Self::open_locked(path, cache_bytes, &opening) {
            Ok(s) => Ok((s, None)),
            Err(OpenError::Corrupt { error, .. }) => {
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos());
                let mut aside = path.as_os_str().to_owned();
                aside.push(format!(".corrupt-{stamp}"));
                let aside = PathBuf::from(aside);
                std::fs::rename(path, &aside).map_err(|e| {
                    OpenError::Io(format!("cannot move {} aside: {e}", path.display()))
                })?;
                tracing::warn!(path = %path.display(), moved_to = %aside.display(), %error, "store unreadable; starting empty");
                Self::open_locked(path, cache_bytes, &opening).map(|s| (s, Some(aside)))
            }
            Err(e) => Err(e),
        }
    }

    fn check_schema(&self, path: &Path) -> Result<(), OpenError> {
        let io = |e: &dyn std::fmt::Display| OpenError::Io(format!("{}: {e}", path.display()));
        let found = {
            let r = self.db.begin_read().map_err(|e| io(&e))?;
            match r.open_table(META) {
                Ok(t) => t
                    .get("schema")
                    .map_err(|e| io(&e))?
                    .and_then(|v| v.value().try_into().ok().map(u32::from_le_bytes)),
                Err(TableError::TableDoesNotExist(_)) => None,
                Err(e) => return Err(io(&e)),
            }
        };
        match found {
            Some(v) if v > SCHEMA => Err(OpenError::NewerSchema {
                path: path.into(),
                found: v,
            }),
            Some(_) => Ok(()),
            None => {
                let w = self.db.begin_write().map_err(|e| io(&e))?;
                {
                    let mut t = w.open_table(META).map_err(|e| io(&e))?;
                    t.insert("schema", SCHEMA_V1.to_le_bytes().as_slice())
                        .map_err(|e| io(&e))?;
                    // Create the other tables so readers never see them missing.
                    w.open_table(INFO).map_err(|e| io(&e))?;
                    w.open_table(TORRENTS).map_err(|e| io(&e))?;
                }
                w.commit().map_err(|e| io(&e))
            }
        }
    }

    fn update_record(&self, rec: &TorrentRecord, durability: Durability) -> Result<(), StoreError> {
        let bytes = encode(rec);
        self.write(durability, |w| {
            let mut t = w.open_table(TORRENTS)?;
            // Only update: a record removed meanwhile stays removed.
            if t.get(rec.info_hash.0.as_slice())?.is_some() {
                promote_schema(w, bytes[0])?;
                t.insert(rec.info_hash.0.as_slice(), bytes.as_slice())?;
            }
            Ok(())
        })
    }

    fn write(
        &self,
        durability: Durability,
        f: impl FnOnce(&redb::WriteTransaction) -> Result<(), redb::Error>,
    ) -> Result<(), StoreError> {
        let mut w = self.db.begin_write().map_err(err)?;
        w.set_durability(durability).map_err(err)?;
        f(&w).map_err(err)?;
        w.commit().map_err(err)
    }
}

fn err(e: impl std::fmt::Display) -> StoreError {
    StoreError(e.to_string())
}

impl MetaStore for RedbStore {
    fn load_all(&self) -> Result<Restored, StoreError> {
        let r = self.db.begin_read().map_err(err)?;
        let t = r.open_table(TORRENTS).map_err(err)?;
        let mut out = Restored::default();
        for item in t.iter().map_err(err)? {
            let (k, v) = item.map_err(err)?;
            match decode(v.value()) {
                Some(rec) if rec.info_hash.0 == k.value() => out.torrents.push(rec),
                _ => out.skipped += 1,
            }
        }
        out.torrents.sort_by_key(|r| r.added_at);
        Ok(out)
    }

    fn load_info(&self, ih: &Id20) -> Result<Option<Vec<u8>>, StoreError> {
        let r = self.db.begin_read().map_err(err)?;
        let t = r.open_table(INFO).map_err(err)?;
        Ok(t.get(ih.0.as_slice())
            .map_err(err)?
            .map(|v| v.value().to_vec()))
    }

    fn save_meta(&self, rec: &TorrentRecord, info: &[u8]) -> Result<(), StoreError> {
        let bytes = encode(rec);
        self.write(Durability::Immediate, |w| {
            promote_schema(w, bytes[0])?;
            w.open_table(INFO)?
                .insert(rec.info_hash.0.as_slice(), info)?;
            w.open_table(TORRENTS)?
                .insert(rec.info_hash.0.as_slice(), bytes.as_slice())?;
            Ok(())
        })
    }

    fn save_record(&self, record: &TorrentRecord) -> Result<(), StoreError> {
        self.update_record(record, Durability::None)
    }

    fn save_record_durable(&self, record: &TorrentRecord) -> Result<(), StoreError> {
        self.update_record(record, Durability::Immediate)
    }

    fn remove(&self, ih: &Id20) -> Result<(), StoreError> {
        self.write(Durability::Immediate, |w| {
            w.open_table(TORRENTS)?.remove(ih.0.as_slice())?;
            w.open_table(INFO)?.remove(ih.0.as_slice())?;
            Ok(())
        })
    }

    fn get_values(&self, keys: &[&str]) -> Result<Vec<Option<Vec<u8>>>, StoreError> {
        let r = self.db.begin_read().map_err(err)?;
        let t = r.open_table(META).map_err(err)?;
        keys.iter()
            .map(|key| Ok(t.get(*key).map_err(err)?.map(|v| v.value().to_vec())))
            .collect()
    }

    fn put_values(&self, values: &[(&str, &[u8])]) -> Result<(), StoreError> {
        self.write(Durability::Immediate, |w| {
            let mut meta = w.open_table(META)?;
            for (key, value) in values {
                meta.insert(*key, *value)?;
            }
            Ok(())
        })
    }

    fn flush(&self) -> Result<(), StoreError> {
        // An empty immediate commit makes earlier `Durability::None` commits durable.
        self.write(Durability::Immediate, |_| Ok(()))
    }
}

/// Keep the minimum reader version monotonic when old records are updated.
fn promote_schema(write: &redb::WriteTransaction, record_version: u8) -> Result<(), redb::Error> {
    let required = u32::from(record_version);
    if required == SCHEMA_V1 {
        return Ok(());
    }
    let mut meta = write.open_table(META)?;
    let version = meta
        .get("schema")?
        .and_then(|value| value.value().try_into().ok().map(u32::from_le_bytes))
        .unwrap_or(SCHEMA_V1);
    if version < required {
        meta.insert("schema", required.to_le_bytes().as_slice())?;
    }
    Ok(())
}

/// Encode a record: version byte, then little-endian fields; strings and lists
/// are u32-length-prefixed.
pub fn encode(r: &TorrentRecord) -> Vec<u8> {
    let mut b = Vec::with_capacity(64 + r.name.len() + r.files.len() * 48);
    let has_details = r.details != TorrentDetails::default();
    let has_times = r
        .resume
        .iter()
        .any(|x| x.position_ms.is_some() || x.duration_ms.is_some());
    let has_container = r.resume.iter().any(|x| x.container_duration_ms.is_some());
    let version = if !r.watched.is_empty() {
        RECORD_V6
    } else if has_container {
        RECORD_V5
    } else if has_times {
        RECORD_V4
    } else if r.details.category != TorrentCategory::None {
        RECORD_V3
    } else if has_details {
        RECORD_V2
    } else {
        RECORD_V1
    };
    b.push(version);
    b.extend_from_slice(&r.info_hash.0);
    b.extend_from_slice(&r.added_at.to_le_bytes());
    b.extend_from_slice(&r.piece_len.to_le_bytes());
    b.extend_from_slice(&r.pieces.to_le_bytes());
    put_str(&mut b, &r.name);
    put_len(&mut b, r.trackers.len());
    for t in &r.trackers {
        put_str(&mut b, t);
    }
    put_len(&mut b, r.files.len());
    for f in &r.files {
        put_len(&mut b, f.path.len());
        for c in &f.path {
            put_str(&mut b, c);
        }
        b.extend_from_slice(&f.len.to_le_bytes());
        b.push(u8::from(f.padding));
    }
    put_len(&mut b, r.resume.len());
    for x in &r.resume {
        b.extend_from_slice(&x.file.to_le_bytes());
        b.extend_from_slice(&x.offset.to_le_bytes());
        b.extend_from_slice(&x.at.to_le_bytes());
    }
    if version >= RECORD_V2 {
        for field in [
            &r.details.title,
            &r.details.original_title,
            &r.details.poster_url,
            &r.details.description_url,
        ] {
            b.push(u8::from(field.is_some()));
            if let Some(value) = field {
                put_str(&mut b, value);
            }
        }
    }
    if version >= RECORD_V3 {
        put_str(&mut b, r.details.category.as_str());
    }
    if version >= RECORD_V4 {
        // One entry per resume entry, in the same order: a flags byte, then the
        // present times (v5: also the container duration, bit 2).
        for x in &r.resume {
            b.push(
                u8::from(x.position_ms.is_some())
                    | u8::from(x.duration_ms.is_some()) << 1
                    | u8::from(x.container_duration_ms.is_some()) << 2,
            );
            for ms in [x.position_ms, x.duration_ms, x.container_duration_ms]
                .into_iter()
                .flatten()
            {
                b.extend_from_slice(&ms.to_le_bytes());
            }
        }
    }
    if version >= RECORD_V6 {
        put_len(&mut b, r.watched.len());
        for w in &r.watched {
            b.extend_from_slice(&w.file.to_le_bytes());
            b.extend_from_slice(&w.at.to_le_bytes());
        }
    }
    b
}

/// Decode a record; `None` for anything malformed or of an unknown version.
pub fn decode(b: &[u8]) -> Option<TorrentRecord> {
    let mut d = Dec(b);
    let version = d.u8()?;
    if !(RECORD_V1..=RECORD_V6).contains(&version) {
        return None;
    }
    let info_hash = Id20::new(d.take(20)?.try_into().ok()?);
    let added_at = d.u64()?;
    let piece_len = d.u32()?;
    let pieces = d.u32()?;
    let name = d.str()?;
    let trackers = (0..d.len()?).map(|_| d.str()).collect::<Option<Vec<_>>>()?;
    let files = (0..d.len()?)
        .map(|_| {
            let path = (0..d.len()?).map(|_| d.str()).collect::<Option<Vec<_>>>()?;
            let len = d.u64()?;
            let padding = d.u8()? != 0;
            Some(StoredFile { path, len, padding })
        })
        .collect::<Option<Vec<_>>>()?;
    let resume = (0..d.len()?)
        .map(|_| {
            Some(Resume {
                file: d.u32()?,
                offset: d.u64()?,
                at: d.u64()?,
                ..Resume::default()
            })
        })
        .collect::<Option<Vec<Resume>>>()?;
    let mut details = if version >= RECORD_V2 {
        let mut optional_string = || match d.u8()? {
            0 => Some(None),
            1 => Some(Some(d.str()?)),
            _ => None,
        };
        TorrentDetails {
            category: TorrentCategory::None,
            title: optional_string()?,
            original_title: optional_string()?,
            poster_url: optional_string()?,
            description_url: optional_string()?,
        }
    } else {
        TorrentDetails::default()
    };
    if version >= RECORD_V3 {
        details.category = d.str()?.parse().ok()?;
    }
    let mut resume = resume;
    if version >= RECORD_V4 {
        for x in &mut resume {
            let flags = d.u8()?;
            let known = if version >= RECORD_V5 { 0b111 } else { 0b11 };
            if flags & !known != 0 {
                return None;
            }
            x.position_ms = if flags & 1 != 0 { Some(d.u64()?) } else { None };
            x.duration_ms = if flags & 2 != 0 { Some(d.u64()?) } else { None };
            x.container_duration_ms = if flags & 4 != 0 { Some(d.u64()?) } else { None };
        }
    }
    // Older records have no watched files: they load as unwatched.
    let watched = if version >= RECORD_V6 {
        (0..d.len()?)
            .map(|_| {
                Some(Watched {
                    file: d.u32()?,
                    at: d.u64()?,
                })
            })
            .collect::<Option<Vec<_>>>()?
    } else {
        Vec::new()
    };
    d.0.is_empty().then_some(TorrentRecord {
        info_hash,
        name,
        details,
        added_at,
        trackers,
        piece_len,
        pieces,
        files,
        resume,
        watched,
    })
}

fn put_len(b: &mut Vec<u8>, n: usize) {
    b.extend_from_slice(&u32::try_from(n).unwrap_or(u32::MAX).to_le_bytes());
}

fn put_str(b: &mut Vec<u8>, s: &str) {
    put_len(b, s.len());
    b.extend_from_slice(s.as_bytes());
}

struct Dec<'a>(&'a [u8]);

impl<'a> Dec<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (a, rest) = self.0.split_at(n);
        self.0 = rest;
        Some(a)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4)?.try_into().ok().map(u32::from_le_bytes)
    }
    fn u64(&mut self) -> Option<u64> {
        self.take(8)?.try_into().ok().map(u64::from_le_bytes)
    }
    /// A list length, bounded by what is left (each element takes at least a byte),
    /// so a corrupt length cannot make the decoder allocate or loop for long.
    fn len(&mut self) -> Option<usize> {
        let n = self.u32()? as usize;
        (n <= self.0.len()).then_some(n)
    }
    fn str(&mut self) -> Option<String> {
        let n = self.u32()? as usize;
        String::from_utf8(self.take(n)?.to_vec()).ok()
    }
}

#[cfg(unix)]
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    if dir.is_dir() {
        return Ok(());
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

// Keep an independent lock while deciding whether to replace the DB. redb's
// lock is released on failed open and protects only the original inode.
fn lock_open(path: &Path) -> Result<File, OpenError> {
    let io = |e| OpenError::Io(format!("{}: {e}", path.display()));
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        create_private_dir(dir).map_err(io)?;
    }
    let mut lock_path = path.as_os_str().to_owned();
    lock_path.push(".lock");
    let file = private_file(Path::new(&lock_path)).map_err(io)?;
    match try_exclusive_lock(&file) {
        Ok(true) => Ok(file),
        Ok(false) => Err(OpenError::InUse(path.into())),
        Err(e) => Err(io(e)),
    }
}

#[cfg(target_os = "android")]
fn try_exclusive_lock(file: &File) -> std::io::Result<bool> {
    use rustix::{
        fs::{FlockOperation, flock},
        io::Errno,
    };
    match flock(file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(true),
        Err(Errno::WOULDBLOCK) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

#[cfg(not(target_os = "android"))]
fn try_exclusive_lock(file: &File) -> std::io::Result<bool> {
    use std::fs::TryLockError;
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

fn private_file(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if file.metadata()?.permissions().mode() & 0o777 != 0o600 {
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(file)
}

#[cfg(test)]
mod tests;
