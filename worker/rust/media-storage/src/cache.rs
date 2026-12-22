//! Layered speech fragment cache for non-audio preparation owners.
use crate::{Clip, DiskCache};
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicI64, Ordering},
    },
};

const MAX_SAMPLES: usize = 16 * 1024 * 1024 / size_of::<f32>();

/// The verified control peer chooses the backing store before publishing work.
/// A disk grant transfers the selected directory itself, never its parent.
pub enum CacheAuthority {
    /// Keep fragments in process without probing a filesystem location.
    Memory,
    /// Use an existing private directory for stable fragments.
    Disk {
        /// Borrowing is not allowed. The receiver owns this close-on-exec descriptor.
        directory: std::fs::File,
        /// Expected non-root service user.
        uid: u32,
        /// Expected service group.
        gid: u32,
        /// Device of the station-verified leaf.
        device: u64,
        /// Inode of the station-verified leaf.
        inode: u64,
    },
}

/// Inclusive start and exclusive end, in Unix seconds.
pub type Validity = (i64, i64);

/// Exact content identity with an optional presentation window.
#[derive(Clone, Copy, Hash, PartialEq, Eq)]
pub struct Key([u8; 32], Option<Validity>);

impl Key {
    /// Bind the exact fragment, synthesis speed and voice to its validity window.
    pub fn new(voice: [u8; 32], speed: u32, text: &str, validity: Option<Validity>) -> Self {
        Self(DiskCache::key(voice, speed, text), validity)
    }
}

type Entry = (Clip, u64);

#[derive(Default)]
struct Entries {
    pcm: HashMap<Key, Entry>,
    samples: usize,
    use_order: u64,
}

/// Bounded, gain-neutral fragment PCM and an optional persistent backing store.
#[derive(Default)]
pub struct SpeechCache {
    entries: Mutex<Entries>,
    disk: OnceLock<Option<DiskCache>>,
    now: AtomicI64,
}

impl SpeechCache {
    /// Bind once before acknowledging selection. A fresh checked control
    /// channel may renew the same scope. A scope change needs a fresh owner.
    pub fn bind(&self, authority: CacheAuthority) -> io::Result<()> {
        let selected = match authority {
            CacheAuthority::Memory => None,
            CacheAuthority::Disk {
                directory,
                uid,
                gid,
                device,
                inode,
            } => Some(DiskCache::from_directory(
                directory, uid, gid, device, inode,
            )?),
        };
        if let Err(next) = self.disk.set(selected) {
            let same = match (self.disk.get().unwrap(), next) {
                (None, None) => true,
                (Some(current), Some(next)) => current.same_directory(&next)?,
                _ => false,
            };
            if !same {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
        }
        Ok(())
    }

    /// Set the optional persistent directory once, before dispatching jobs.
    pub fn use_disk(&self, root: PathBuf) {
        let _ = self.disk.set(Some(DiskCache::new(root)));
    }

    /// Look up usable PCM. Timed requests may reuse a stable entry.
    pub fn lookup(&self, key: Key, now: i64) -> Option<Clip> {
        if key
            .1
            .is_some_and(|(from, until)| now >= from && now >= until)
        {
            return None;
        }
        let static_key = Key(key.0, None);
        {
            let mut entries = self.entries.lock().unwrap();
            entries.use_order = entries.use_order.saturating_add(1);
            let order = entries.use_order;
            let selected = if key.1.is_some() && !entries.pcm.contains_key(&key) {
                static_key
            } else {
                key
            };
            if let Some((clip, last_access)) = entries.pcm.get_mut(&selected) {
                *last_access = order;
                return Some(clip.clone());
            }
        }

        // Every persisted entry is stable. A timed lookup can also reuse that PCM.
        let clip = self.disk.get()?.as_ref()?.get(key.0)?;
        self.insert(static_key, clip.clone());
        Some(clip)
    }

    /// Publish stable PCM from an idle prewarm if the voice is still current.
    pub fn persist(&self, key: Key, model: &Path, voice: [u8; 32], clip: &Clip) {
        if key.1.is_none()
            && let Some(Some(disk)) = self.disk.get()
            && DiskCache::voice_key(model) == voice
        {
            disk.store(key.0, clip);
        }
    }

    /// Remember eligible PCM within the 16 MiB least-recently-used budget.
    pub fn insert(&self, key: Key, clip: Clip) {
        // Trimming silence can leave spare capacity behind the shared PCM span.
        let retained = clip.samples.capacity();
        if clip.samples.is_empty()
            || retained > MAX_SAMPLES
            || key.1.is_some_and(|(_, until)| self.now() >= until)
        {
            return;
        }
        let mut entries = self.entries.lock().unwrap();
        if let Some((prior, _)) = entries.pcm.remove(&key) {
            entries.samples -= prior.samples.capacity();
        }
        while entries.samples + retained > MAX_SAMPLES {
            // The new clip fits by itself, so the excess comes from resident clips.
            let oldest = *entries
                .pcm
                .iter()
                .min_by_key(|(_, (_, order))| *order)
                .expect("positive cached samples require a resident clip")
                .0;
            let (previous, _) = entries
                .pcm
                .remove(&oldest)
                .expect("the selected clip stays present under the cache lock");
            entries.samples -= previous.samples.capacity();
        }
        entries.use_order = entries.use_order.saturating_add(1);
        let order = entries.use_order;
        entries.samples += retained;
        entries.pcm.insert(key, (clip, order));
    }

    /// Return the wall clock of the last expiration pass.
    pub fn now(&self) -> i64 {
        self.now.load(Ordering::Acquire)
    }

    /// Retire expired time windows using the owner's wall clock.
    pub fn expire(&self, now: i64) {
        if self.now.swap(now, Ordering::AcqRel) == now {
            return;
        }
        let mut entries = self.entries.lock().unwrap();
        let mut removed = 0;
        entries.pcm.retain(|key, (clip, _)| {
            let valid = key.1.is_none_or(|(_, until)| now < until);
            if !valid {
                removed += clip.samples.capacity();
            }
            valid
        });
        entries.samples -= removed;
    }
}

#[cfg(test)]
mod tests;
