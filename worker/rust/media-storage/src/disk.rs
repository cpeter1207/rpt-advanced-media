//! Bounded, disposable mono Opus recordings shared across media service restarts.

use crate::{decode_cache, encode_cache, read_at_file_size};
use ring::digest::{SHA256, digest};
use std::sync::Arc;
use std::{
    env, fs,
    fs::{DirBuilder, File, OpenOptions},
    io::{self, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    time::SystemTime,
};
use zeroize::Zeroizing;

/// A source-rate, gain-neutral speech fragment. Wipe PCM on the final release.
#[derive(Clone)]
pub struct Clip {
    pub rate: u32,
    pub samples: Arc<Zeroizing<Vec<f32>>>,
}

const DEFAULT_SPEECH_VOICE: &str = "/usr/share/rpt-advanced/voices/amy-low/amy-low.sherpa.onnx";
const MAGIC: &[u8; 8] = b"RPTOGG02";
/// Upper bound for reading one persisted speech fragment.
pub const MAX_RECORD_BYTES: usize = 1024 * 1024;
// Bound decoded memory even when a forged cache file contains very small packets.
const MAX_SOURCE_SAMPLES: usize = 256 * 1024;
const MAX_DECODED_SAMPLES: usize = MAX_SOURCE_SAMPLES * 6;
const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_ENTRIES: usize = 2048;
const WORKER: &str = match option_env!("RPTADV_SHERPA_WORKER_PATH") {
    Some(path) => path,
    None if cfg!(target_arch = "aarch64") => {
        "/usr/lib/aarch64-linux-gnu/rpt_advanced/sherpa/sherpa-speech"
    }
    None if cfg!(target_arch = "x86_64") => {
        "/usr/lib/x86_64-linux-gnu/rpt_advanced/sherpa/sherpa-speech"
    }
    None => "/usr/libexec/rpt-advanced/sherpa-speech",
};

/// Best-effort storage in a directory reserved for regenerable speech audio.
pub struct DiskCache {
    directory: Option<File>,
    root: PathBuf,
}

impl DiskCache {
    /// Pin the supplied leaf. No pathname from a request enters this API.
    pub(crate) fn from_directory(
        directory: File,
        uid: u32,
        gid: u32,
        device: u64,
        inode: u64,
    ) -> io::Result<Self> {
        let metadata = directory.metadata()?;
        let fd = directory.as_raw_fd();
        // SAFETY: these queries only inspect credentials and the live handle.
        let (owner, descriptor, flags) = unsafe {
            (
                (libc::geteuid(), libc::getegid()),
                libc::fcntl(fd, libc::F_GETFD),
                libc::fcntl(fd, libc::F_GETFL),
            )
        };
        if uid == 0
            || gid == 0
            || owner != (uid, gid)
            || (metadata.uid(), metadata.gid()) != owner
            || (metadata.dev(), metadata.ino()) != (device, inode)
            || !metadata.is_dir()
            || metadata.nlink() == 0
            || metadata.mode() & 0o7777 != 0o700
            || descriptor != libc::FD_CLOEXEC
            || flags & (libc::O_ACCMODE | libc::O_PATH) != libc::O_RDONLY
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let root = Self::checked_root(&directory, device, inode)?;
        Ok(Self {
            root,
            directory: Some(directory),
        })
    }

    // Check effective access on the held mount and match the kernel path to
    // the grant before publishing any record through that path.
    fn checked_root(directory: &File, device: u64, inode: u64) -> io::Result<PathBuf> {
        let fd = directory.as_raw_fd();
        // SAFETY: "." refers only to the held directory, including its mount.
        let access = libc::R_OK | libc::W_OK | libc::X_OK;
        if unsafe { libc::faccessat(fd, c".".as_ptr(), access, libc::AT_EACCESS) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // The kernel's process-local descriptor link stays pinned while the
        // File is alive, even if the original name is replaced. Keep all
        // existing record validation, publication and eviction in one place.
        let root = PathBuf::from(format!("/proc/self/fd/{fd}"));
        let bound = root.metadata()?;
        if (bound.dev(), bound.ino()) != (device, inode) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(root)
    }

    /// Compare only pinned handles. A lazy path is never a checked grant.
    pub(crate) fn same_directory(&self, next: &Self) -> io::Result<bool> {
        let (Some(current), Some(next)) = (&self.directory, &next.directory) else {
            return Ok(false);
        };
        let current = current.metadata()?;
        let next = next.metadata()?;
        Ok((current.dev(), current.ino()) == (next.dev(), next.ino()))
    }

    /// Select the directory without touching the filesystem.
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            directory: None,
        }
    }

    /// Capture the local model and inputs which can change its generated PCM.
    pub fn voice_key(model: &Path) -> [u8; 32] {
        // Match the Sherpa provider's search rules for configured bare model names.
        let installed = (model.components().count() == 1 && !model.is_file())
            .then(|| {
                [
                    "/opt/rpt-advanced-tts/voices",
                    "/usr/lib/piper-tts/voices",
                    "/usr/share/piper-voices",
                ]
                .into_iter()
                .map(|root| Path::new(root).join(model))
                .find(|candidate| candidate.is_file())
            })
            .flatten();
        let model = installed.as_deref().unwrap_or(model);
        let mut identity = Vec::from(MAGIC.as_slice());
        stamp_model(&mut identity, model);
        // An incompatible or missing legacy model can return packaged Amy Low.
        // Include its identity even when the configured file exists.
        let fallback = Path::new(DEFAULT_SPEECH_VOICE);
        if model != fallback {
            stamp_model(&mut identity, fallback);
        }
        let worker = env::var_os("RPTADV_SHERPA_WORKER")
            .map_or_else(|| PathBuf::from(WORKER), PathBuf::from);
        stamp_file(&mut identity, &worker);
        if let Some(parent) = worker.parent() {
            for name in [
                "libsherpa-onnx-c-api.so",
                "libonnxruntime.so",
                "libpiper_phonemize_core.so",
            ] {
                stamp_file(&mut identity, &parent.join("sherpa-runtime").join(name));
            }
        }
        digest(&SHA256, &identity).as_ref().try_into().unwrap()
    }

    /// Derive an opaque name from identity, synthesis speed and exact fragment text.
    pub fn key(voice: [u8; 32], speed: u32, text: &str) -> [u8; 32] {
        let mut identity = Zeroizing::new(Vec::with_capacity(
            MAGIC.len() + voice.len() + 4 + text.len(),
        ));
        identity.extend_from_slice(MAGIC);
        identity.extend_from_slice(&voice);
        identity.extend_from_slice(&speed.to_le_bytes());
        identity.extend_from_slice(text.as_bytes());
        digest(&SHA256, &identity).as_ref().try_into().unwrap()
    }

    /// Read a complete validated record. Missing, replaced or corrupt data is a cache miss.
    pub fn get(&self, key: [u8; 32]) -> Option<Clip> {
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.path(&key))
            .ok()?;
        let meta = file.metadata().ok()?;
        let length = usize::try_from(meta.len()).ok()?;
        if !meta.is_file() || length == 0 || length > MAX_RECORD_BYTES {
            return None;
        }
        #[cfg(test)]
        tests::after_record_size_checked();
        let record = read_at_file_size(&mut file, meta.len()).ok()?;
        let decoded = decode_cache(&record, MAX_DECODED_SAMPLES, &key).ok()?;
        Some(Clip {
            rate: decoded.rate,
            samples: Arc::new(Zeroizing::new(decoded.samples)),
        })
    }

    /// Publish newly synthesized static audio only from the idle cache owner.
    pub fn store(&self, key: [u8; 32], clip: &Clip) {
        if clip.samples.len() <= MAX_SOURCE_SAMPLES {
            let _ = self.publish(key, clip);
        }
    }

    fn path(&self, key: &[u8; 32]) -> PathBuf {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut name = String::with_capacity(69);
        for &byte in key {
            name.push(char::from(HEX[usize::from(byte >> 4)]));
            name.push(char::from(HEX[usize::from(byte & 15)]));
        }
        name.push_str(".opus");
        self.root.join(name)
    }

    fn publish(&self, key: [u8; 32], clip: &Clip) -> io::Result<()> {
        if self.get(key).is_some() {
            return Ok(());
        }
        self.publish_after_miss(key, clip)
    }

    fn publish_after_miss(&self, key: [u8; 32], clip: &Clip) -> io::Result<()> {
        if self.directory.is_none() {
            DirBuilder::new()
                .mode(0o700)
                .recursive(true)
                .create(&self.root)?;
            if !fs::symlink_metadata(&self.root)?.is_dir() {
                return Ok(());
            }
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.root.join(".write-lock"))?;
        // SAFETY: the live descriptor owns the advisory lock until it closes.
        if !lock.metadata()?.is_file()
            || unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0
            || self.get(key).is_some()
        {
            return Ok(());
        }
        let Ok(record) = encode_cache(clip.rate, &clip.samples, &key) else {
            return Ok(());
        };
        // The capped encoder bounds new records. Reads still enforce the independent disk limit.
        let target = self.path(&key);
        let pending = self.root.join(".pending");
        remove_if_present(&pending)?;
        // Valid records are immutable. Only the idle writer replaces rejected records.
        remove_if_present(&target)?;
        self.reserve(record.len())?;

        let result = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&pending)?;
            file.write_all(&record)?;
            file.sync_all()?;
            // Link publishes a complete record without overwriting a competing destination.
            fs::hard_link(&pending, &target)
        })();
        let removed = remove_if_present(&pending);
        result.and(removed)?;
        File::open(&self.root)?.sync_all()
    }

    fn reserve(&self, incoming: usize) -> io::Result<()> {
        let mut entries = Vec::new();
        let mut total = incoming as u64;
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let name = entry.file_name();
            let encoded = name.as_encoded_bytes();
            let stem = encoded
                .strip_suffix(b".opus")
                .or_else(|| encoded.strip_suffix(b".pcm"));
            if !stem.is_some_and(|stem| stem.len() == 64 && stem.iter().all(u8::is_ascii_hexdigit))
                || !entry.file_type()?.is_file()
            {
                continue;
            }
            let metadata = entry.metadata()?;
            total = total.saturating_add(metadata.len());
            entries.push((
                metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                entry.path(),
                metadata.len(),
            ));
        }
        if total <= MAX_BYTES as u64 && entries.len() < MAX_ENTRIES {
            return Ok(());
        }
        // Avoid touching file timestamps on every playback. Evict oldest publications.
        entries.sort_unstable();
        let mut remaining = entries.len();
        for (_, path, bytes) in entries {
            remove_if_present(&path)?;
            total = total.saturating_sub(bytes);
            remaining -= 1;
            if total <= MAX_BYTES as u64 && remaining < MAX_ENTRIES {
                break;
            }
        }
        Ok(())
    }
}

fn stamp_model(identity: &mut Vec<u8>, model: &Path) {
    stamp_file(identity, model);
    let mut json = model.as_os_str().to_os_string();
    json.push(".json");
    stamp_file(identity, Path::new(&json));
    if let Some(parent) = model.parent() {
        for sidecar in ["tokens.txt", "lexicon.txt", "voices.bin"] {
            stamp_file(identity, &parent.join(sidecar));
        }
    }
}

fn stamp_file(identity: &mut Vec<u8>, path: &Path) {
    let name = path.as_os_str().as_encoded_bytes();
    identity.extend_from_slice(&(name.len() as u64).to_le_bytes());
    identity.extend_from_slice(name);
    if let Ok(metadata) = fs::metadata(path)
        && metadata.is_file()
    {
        identity.push(1);
        for stamp in [metadata.dev(), metadata.ino(), metadata.len()] {
            identity.extend_from_slice(&stamp.to_le_bytes());
        }
        for stamp in [
            metadata.mtime(),
            metadata.mtime_nsec(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        ] {
            identity.extend_from_slice(&stamp.to_le_bytes());
        }
    } else {
        identity.push(0);
    }
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[cfg(test)]
mod tests;
