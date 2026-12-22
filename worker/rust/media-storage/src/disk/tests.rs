use super::*;
use std::fs;
use std::{
    cell::Cell,
    sync::atomic::{AtomicU64, Ordering},
};

thread_local! {
    static AFTER_RECORD_SIZE_CHECKED: Cell<Option<Box<dyn FnOnce()>>> =
        const { Cell::new(None) };
}

pub(super) fn after_record_size_checked() {
    if let Some(change) = AFTER_RECORD_SIZE_CHECKED.take() {
        change();
    }
}

struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "rpt-speech-disk-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if self.0.is_dir() {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }
}

fn key(model: &std::path::Path, speed: u32, text: &str) -> [u8; 32] {
    DiskCache::key(DiskCache::voice_key(model), speed, text)
}

fn clip(samples: &[f32]) -> Clip {
    Clip {
        rate: 16_000,
        samples: Arc::new(Zeroizing::new(samples.to_vec())),
    }
}

#[test]
fn reopens_opus_and_preserves_the_first_valid_write() {
    let dir = Scratch::new();
    let root = dir.0.join("cache");
    let voice = dir.0.join("voice.sherpa.onnx");
    fs::write(&voice, b"model").unwrap();
    let cache = DiskCache::new(root.clone());
    cache.store(
        key(&voice, 100, "My private station identifier"),
        &clip(&[0.2, -0.5]),
    );
    drop(cache);

    let cache = DiskCache::new(root.clone());
    let saved = cache
        .get(key(&voice, 100, "My private station identifier"))
        .unwrap();
    assert_eq!(saved.rate, 16_000);
    assert_eq!(saved.samples.len(), 2);
    let record = cache.path(&key(&voice, 100, "My private station identifier"));
    let original = fs::read(&record).unwrap();
    assert!(original.starts_with(b"OggS"));
    cache.store(
        key(&voice, 100, "My private station identifier"),
        &clip(&[0.7]),
    );
    assert_eq!(fs::read(&record).unwrap(), original);
    let other = cache.path(&key(&voice, 100, "another entry"));
    fs::copy(&record, other).unwrap();
    assert!(cache.get(key(&voice, 100, "another entry")).is_none());
    let name = record.file_stem().unwrap().to_str().unwrap();
    assert_eq!(name.len(), 64);
    assert!(name.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert!(
        !fs::read(record)
            .unwrap()
            .windows(b"My private station identifier".len())
            .any(|part| part == b"My private station identifier")
    );
}

#[test]
fn a_cache_record_that_changes_size_during_read_is_rebuilt_on_the_next_store() {
    let dir = Scratch::new();
    let cache = DiskCache::new(dir.0.join("cache"));
    let voice = dir.0.join("voice.sherpa.onnx");
    let other = key(&voice, 100, "Station identifier");
    cache.store(other, &clip(&[0.3; 64]));
    let sibling = fs::read(cache.path(&other)).unwrap();

    for (text, grew) in [("Station status", false), ("Station time", true)] {
        let entry = key(&voice, 100, text);
        cache.store(entry, &clip(&[0.25; 160]));
        assert_eq!(cache.get(entry).unwrap().samples.len(), 160);
        let target = cache.path(&entry);
        let writer = OpenOptions::new().write(true).open(&target).unwrap();
        let size = writer.metadata().unwrap().len();
        let changed = if grew { size + 1 } else { size - 1 };
        AFTER_RECORD_SIZE_CHECKED.set(Some(Box::new(move || {
            writer.set_len(changed).unwrap();
        })));
        assert!(cache.get(entry).is_none());
        assert_eq!(fs::metadata(&target).unwrap().len(), changed);
        assert_eq!(fs::read(cache.path(&other)).unwrap(), sibling);

        let repaired = clip(&[-0.3; 96]);
        cache.store(entry, &repaired);
        let decoded = cache.get(entry).unwrap();
        assert_eq!((decoded.rate, decoded.samples.len()), (16_000, 96));
        assert!(!cache.root.join(".pending").exists());
    }
}

#[test]
fn a_cache_read_preserves_the_open_file_when_the_path_is_replaced() {
    let dir = Scratch::new();
    let cache = DiskCache::new(dir.0.join("cache"));
    let replacement = DiskCache::new(dir.0.join("replacement"));
    let entry = key(&dir.0.join("voice.sherpa.onnx"), 100, "Ready");
    cache.store(entry, &clip(&[0.25; 160]));
    replacement.store(entry, &clip(&[-0.3; 96]));

    let old = cache.path(&entry);
    let new = replacement.path(&entry);
    AFTER_RECORD_SIZE_CHECKED.set(Some(Box::new(move || fs::rename(new, old).unwrap())));
    let in_use = cache.get(entry).unwrap();
    assert_eq!((in_use.rate, in_use.samples.len()), (16_000, 160));
    let next = cache.get(entry).unwrap();
    assert_eq!((next.rate, next.samples.len()), (16_000, 96));
}

#[test]
fn a_cache_fill_between_lookup_and_writer_lock_is_preserved() {
    let dir = Scratch::new();
    let root = dir.0.join("cache");
    let winner = DiskCache::new(root.clone());
    let waiting = DiskCache::new(root);
    let entry = key(&dir.0.join("voice.sherpa.onnx"), 100, "ready");

    // The pending writer has missed the entry but has not acquired its lock.
    assert!(waiting.get(entry).is_none());
    winner.publish(entry, &clip(&[0.2, -0.3])).unwrap();
    let record = winner.path(&entry);
    let first = fs::read(&record).unwrap();

    waiting.publish_after_miss(entry, &clip(&[0.5])).unwrap();
    assert_eq!(fs::read(record).unwrap(), first);
    assert_eq!(waiting.get(entry).unwrap().samples.len(), 2);
}

#[test]
fn repairing_a_changed_speech_record_preserves_the_completed_replacement() {
    let dir = Scratch::new();
    let cache = DiskCache::new(dir.0.join("cache"));
    let publisher = DiskCache::new(dir.0.join("publisher"));
    let model = dir.0.join("voice.sherpa.onnx");

    for (text, grows) in [("Station ready", false), ("Station time", true)] {
        let entry = key(&model, 100, text);
        cache.store(entry, &clip(&[0.125; 64]));
        publisher.store(entry, &clip(&[0.25; 96]));
        let target = cache.path(&entry);
        let published = publisher.path(&entry);
        let expected = fs::read(&published).unwrap();
        let former = OpenOptions::new().write(true).open(&target).unwrap();
        let size = former.metadata().unwrap().len();
        let replacement = target.clone();

        AFTER_RECORD_SIZE_CHECKED.set(Some(Box::new(move || {
            // The reader has the old file open. Publish the complete clip
            // while the retained file no longer matches the inspected size.
            former
                .set_len(if grows { size + 1 } else { size - 1 })
                .unwrap();
            fs::rename(published, replacement).unwrap();
        })));
        cache.store(entry, &clip(&[-0.25; 128]));

        assert_eq!(fs::read(&target).unwrap(), expected);
        let pcm = cache.get(entry).unwrap();
        assert_eq!((pcm.rate, pcm.samples.len()), (16_000, 96));
        assert!(!cache.root.join(".pending").exists());
    }
}

#[test]
fn speech_cache_reopens_when_model_and_worker_paths_are_empty() {
    const CHILD: &str = "RPTADV_TEST_SPEECH_CACHE_EMPTY_PATHS";
    const CASE: &str = "disk::tests::speech_cache_reopens_when_model_and_worker_paths_are_empty";
    let dir = Scratch::new();
    if env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(env::current_exe().unwrap())
            .args(["--exact", CASE, "--test-threads=1"])
            .env(CHILD, "1")
            .env("RPTADV_SHERPA_WORKER", "")
            .current_dir(&dir.0)
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    assert!(env::var_os("RPTADV_SHERPA_WORKER").unwrap().is_empty());
    let model = Path::new("");
    let cache = DiskCache::new(dir.0.join("cache"));
    let entry = key(model, 100, "Station ready.");
    cache.publish(entry, &clip(&[0.2, -0.3])).unwrap();

    let reopened = DiskCache::new(cache.root.clone());
    let saved = reopened.get(key(model, 100, "Station ready.")).unwrap();
    assert_eq!(saved.rate, 16_000);
    assert_eq!(saved.samples.len(), 2);
    assert!(
        reopened
            .get(key(Path::new("voice.onnx"), 100, "Station ready."))
            .is_none()
    );
}

#[test]
fn separates_model_speed_text_and_voice_artifact_changes() {
    let dir = Scratch::new();
    let cache = DiskCache::new(dir.0.join("cache"));
    let voice = dir.0.join("voice.sherpa.onnx");
    let other = dir.0.join("other.sherpa.onnx");
    fs::write(&voice, b"first model").unwrap();
    fs::write(&other, b"first model").unwrap();
    cache.store(key(&voice, 100, "hello"), &clip(&[0.3]));
    let packaged_voice = PathBuf::from(DEFAULT_SPEECH_VOICE);
    for (model, speed, text) in [
        (&packaged_voice, 100, "hello"),
        (&other, 100, "hello"),
        (&voice, 85, "hello"),
        (&voice, 100, "goodbye"),
    ] {
        assert!(cache.get(key(model, speed, text)).is_none());
    }

    let tokens = dir.0.join("tokens.txt");
    fs::create_dir(&tokens).unwrap();
    assert!(cache.get(key(&voice, 100, "hello")).is_some());
    fs::remove_dir(&tokens).unwrap();
    fs::write(&tokens, b"new tokens").unwrap();
    assert!(cache.get(key(&voice, 100, "hello")).is_none());
    cache.store(key(&voice, 100, "hello"), &clip(&[0.4]));
    fs::write(&voice, b"replacement model with a different length").unwrap();
    assert!(cache.get(key(&voice, 100, "hello")).is_none());

    let missing = dir.0.join("fallback.onnx");
    cache.store(key(&missing, 100, "hello"), &clip(&[0.5]));
    assert!(cache.get(key(&missing, 100, "hello")).is_some());
    fs::write(&missing, b"newly installed legacy voice").unwrap();
    assert!(cache.get(key(&missing, 100, "hello")).is_none());
}

#[test]
fn treats_bad_records_as_misses_and_repairs_them_when_idle() {
    let dir = Scratch::new();
    let cache = DiskCache::new(dir.0.join("cache"));
    let voice = dir.0.join("voice.sherpa.onnx");
    cache.store(key(&voice, 100, "valid"), &clip(&[0.1, 0.6]));
    cache.store(key(&voice, 100, "nan"), &clip(&[f32::NAN]));
    cache.store(key(&voice, 100, "too loud"), &clip(&[1.1]));
    cache.store(key(&voice, 100, "empty"), &clip(&[]));
    cache.store(
        key(&voice, 100, "bad rate"),
        &Clip {
            rate: 0,
            ..clip(&[0.1])
        },
    );
    for text in ["nan", "too loud", "empty", "bad rate"] {
        assert!(cache.get(key(&voice, 100, text)).is_none());
    }

    let record = cache.path(&key(&voice, 100, "valid"));
    let mut bytes = fs::read(&record).unwrap();
    bytes.pop();
    fs::write(&record, &bytes).unwrap();
    assert!(cache.get(key(&voice, 100, "valid")).is_none());
    cache.store(key(&voice, 100, "valid"), &clip(&[0.8]));
    assert_eq!(
        cache.get(key(&voice, 100, "valid")).unwrap().samples.len(),
        1
    );

    let mut bytes = fs::read(&record).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&record, bytes).unwrap();
    assert!(cache.get(key(&voice, 100, "valid")).is_none());
}

#[test]
fn cache_ignores_empty_and_oversized_records_and_only_replaces_them_with_bounded_pcm() {
    let dir = Scratch::new();
    let cache = DiskCache::new(dir.0.join("cache"));
    let voice = dir.0.join("voice.sherpa.onnx");
    let entry = key(&voice, 100, "station announcement");
    let long = Clip {
        rate: 16_000,
        samples: Arc::new(Zeroizing::new(vec![0.2; MAX_SOURCE_SAMPLES + 1])),
    };
    cache.store(entry, &long);
    assert!(!cache.root.exists());

    fs::create_dir(&cache.root).unwrap();
    let target = cache.path(&entry);
    let file = File::create(&target).unwrap();
    assert!(cache.get(entry).is_none());
    file.set_len((MAX_RECORD_BYTES + 1) as u64).unwrap();
    drop(file);
    assert!(cache.get(entry).is_none());

    cache.store(entry, &clip(&[0.15, f32::NAN]));
    assert_eq!(
        fs::metadata(&target).unwrap().len(),
        (MAX_RECORD_BYTES + 1) as u64
    );
    assert!(cache.get(entry).is_none());
    assert!(!cache.root.join(".pending").exists());

    cache.store(entry, &clip(&[0.15, -0.1, 0.25]));
    assert_eq!(cache.get(entry).unwrap().samples.len(), 3);
    assert!(!cache.root.join(".pending").exists());
}

#[test]
fn skips_a_busy_cache_writer_and_publishes_on_the_next_idle_pass() {
    let dir = Scratch::new();
    let root = dir.0.join("cache");
    fs::create_dir(&root).unwrap();
    let cache = DiskCache::new(root.clone());
    let voice = dir.0.join("voice.sherpa.onnx");
    let cache_key = key(&voice, 100, "Ready");
    let held = File::create(root.join(".write-lock")).unwrap();
    // SAFETY: the test holds this local descriptor through the attempted write.
    assert_eq!(
        unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    cache.store(cache_key, &clip(&[0.2, 0.3]));
    assert!(!root.join(".pending").exists());
    assert!(cache.get(cache_key).is_none());
    drop(held);

    let pending = root.join(".pending");
    fs::create_dir(&pending).unwrap();
    let note = pending.join("note");
    fs::write(&note, b"keep").unwrap();
    cache.store(cache_key, &clip(&[0.2, 0.3]));
    assert!(cache.get(cache_key).is_none());
    assert_eq!(fs::read(&note).unwrap(), b"keep");
    fs::remove_file(note).unwrap();
    fs::remove_dir(pending).unwrap();

    cache.store(cache_key, &clip(&[0.2, 0.3]));
    assert_eq!(cache.get(cache_key).unwrap().samples.len(), 2);
    assert!(!root.join(".pending").exists());
}

#[test]
fn unusable_cache_location_leaves_speech_available_for_a_later_store() {
    let dir = Scratch::new();
    let root = dir.0.join("cache");
    let alias = dir.0.join("alias");
    let entry = key(&dir.0.join("voice.sherpa.onnx"), 100, "Station status");
    let speech = clip(&[0.1, -0.2, 0.15]);

    fs::create_dir(&root).unwrap();
    std::os::unix::fs::symlink(&root, &alias).unwrap();
    DiskCache::new(alias).store(entry, &speech);
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);

    let cache = DiskCache::new(root.clone());
    let lock = root.join(".write-lock");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&lock)
            .status()
            .unwrap()
            .success()
    );
    cache.store(entry, &speech);
    assert!(!cache.path(&entry).exists());
    assert!(!root.join(".pending").exists());
    fs::remove_file(lock).unwrap();

    cache.store(entry, &speech);
    assert_eq!(
        cache.get(entry).unwrap().samples.len(),
        speech.samples.len()
    );
}

#[test]
fn ignores_non_record_files_and_evicts_until_the_cache_fits() {
    let dir = Scratch::new();
    let root = dir.0.join("cache");
    fs::create_dir(&root).unwrap();
    let cache = DiskCache::new(root.clone());
    let voice = dir.0.join("voice.sherpa.onnx");
    let records = [
        cache
            .path(&key(&voice, 100, "oldest"))
            .with_extension("pcm"),
        cache.path(&key(&voice, 100, "older")),
        cache.path(&key(&voice, 100, "newest")),
    ];
    for (offset, record) in records.iter().enumerate() {
        let file = File::create(record).unwrap();
        file.set_len((MAX_BYTES / 2 + 1) as u64).unwrap();
        let time = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(offset as u64 + 1);
        file.set_times(fs::FileTimes::new().set_modified(time))
            .unwrap();
    }
    let stray = root.join("operator-note.opus");
    fs::write(&stray, b"preserve").unwrap();
    let non_record = cache.path(&key(&voice, 100, "directory"));
    fs::create_dir(&non_record).unwrap();
    assert!(cache.get(key(&voice, 100, "directory")).is_none());
    assert!(cache.get(key(&voice, 100, "newest")).is_none());

    let published = key(&voice, 100, "new recording");
    cache.store(published, &clip(&[0.3]));
    assert!(!records[0].exists());
    assert!(!records[1].exists());
    assert!(records[2].is_file());
    assert_eq!(fs::read(&stray).unwrap(), b"preserve");
    assert!(non_record.is_dir());
    assert!(cache.get(published).is_some());
}

#[test]
fn evicts_old_records_to_keep_the_entry_budget() {
    let dir = Scratch::new();
    let cache = DiskCache::new(dir.0.join("cache"));
    fs::create_dir(&cache.root).unwrap();
    let entry_path = |index| cache.root.join(format!("{index:064x}.opus"));
    for index in 0..=MAX_ENTRIES {
        let entry = File::create(entry_path(index)).unwrap();
        entry.set_len(1).unwrap();
        if index < 2 {
            let modified = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(index as u64);
            entry
                .set_times(fs::FileTimes::new().set_modified(modified))
                .unwrap();
        }
    }

    let incoming = key(&dir.0.join("voice.sherpa.onnx"), 100, "new recording");
    cache.store(incoming, &clip(&[0.3]));
    assert!(!entry_path(0).exists());
    assert!(!entry_path(1).exists());
    assert!(entry_path(2).is_file());
    assert!(cache.get(incoming).is_some());
    assert_eq!(
        fs::read_dir(&cache.root)
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "opus"))
            .count(),
        MAX_ENTRIES
    );
}

#[test]
fn evicts_old_records_to_keep_the_total_file_budget() {
    let dir = Scratch::new();
    let root = dir.0.join("cache");
    let cache = DiskCache::new(root.clone());
    let voice = dir.0.join("voice.sherpa.onnx");
    fs::create_dir(&root).unwrap();
    let older = cache.path(&key(&voice, 100, "full"));
    fs::File::create(&older)
        .unwrap()
        .set_len(MAX_BYTES as u64)
        .unwrap();
    cache.store(key(&voice, 100, "new"), &clip(&[0.3]));
    assert!(!older.exists());
    assert!(cache.get(key(&voice, 100, "new")).is_some());
}

#[test]
fn legacy_absent_model_fingerprint_can_reopen_its_record_without_model_bytes() {
    use crate::{Key, SpeechCache};
    let owned = Scratch::new();
    let legacy = DiskCache::new(owned.0.join("cache"));
    let original = owned.0.join("synthetic-original.sherpa.onnx");
    let other = owned.0.join("synthetic-other.sherpa.onnx");
    assert!(!original.exists() && !other.exists());
    let phrase = "Synthetic prewarmed station cue";
    let voice = DiskCache::voice_key(&original); // same exact absent-file stamp
    let other_voice = DiskCache::voice_key(&other);
    assert_ne!(voice, other_voice);
    let expected = clip(&[0.23; 160]);
    legacy.store(DiskCache::key(voice, 100, phrase), &expected);
    let reopened = SpeechCache::default();
    reopened.use_disk(owned.0.join("cache"));
    let actual = reopened
        .lookup(Key::new(voice, 100, phrase, None), 0)
        .unwrap();
    assert_eq!(actual.rate, 16_000);
    assert_eq!(actual.samples.len(), expected.samples.len());
    assert!(
        reopened
            .lookup(Key::new(other_voice, 100, phrase, None), 0)
            .is_none()
    );
    assert!(
        reopened
            .lookup(Key::new(voice, 101, phrase, None), 0)
            .is_none()
    );
    assert!(!original.exists() && !other.exists());
}

include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/support/cache_user.rs"
));

fn authority(leaf: &Path) -> crate::CacheAuthority {
    let directory = File::open(leaf).unwrap();
    let meta = directory.metadata().unwrap();
    crate::CacheAuthority::Disk {
        directory,
        uid: meta.uid(),
        gid: meta.gid(),
        device: meta.dev(),
        inode: meta.ino(),
    }
}

#[test]
fn explicit_memory_never_adopts_a_disk() {
    use crate::{CacheAuthority, Key, SpeechCache};

    if run_cache_unprivileged("disk::tests::explicit_memory_never_adopts_a_disk") {
        return;
    }
    let dir = Scratch::new();
    let cache = SpeechCache::default();
    let model = dir.0.join("absent-model.sherpa.onnx");
    let voice = DiskCache::voice_key(&model);
    let entry = Key::new(voice, 100, "memory", None);
    cache.bind(CacheAuthority::Memory).unwrap();
    cache.bind(CacheAuthority::Memory).unwrap();
    let leaf = dir.0.join("speech-cache");
    DirBuilder::new().mode(0o700).create(&leaf).unwrap();
    assert_eq!(
        cache.bind(authority(&leaf)).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    cache.persist(entry, &model, voice, &clip(&[0.25, -0.25]));
    assert!(cache.lookup(entry, 0).is_none());
    assert_eq!(fs::read_dir(&leaf).unwrap().count(), 0);
}

#[test]
fn speech_cache_rejects_unverified_directory_handles_without_repair() {
    use crate::{CacheAuthority, SpeechCache};
    use std::os::fd::FromRawFd;

    if run_cache_unprivileged(
        "disk::tests::speech_cache_rejects_unverified_directory_handles_without_repair",
    ) {
        return;
    }
    let dir = Scratch::new();
    let cache = SpeechCache::default();
    let leaf = dir.0.join("speech-cache");
    DirBuilder::new().mode(0o700).create(&leaf).unwrap();
    let meta = leaf.metadata().unwrap();
    let (uid, gid) = (meta.uid(), meta.gid());
    let (dev, ino) = (meta.dev(), meta.ino());
    let open = || File::open(&leaf).unwrap();
    let file = dir.0.join("record");
    fs::write(&file, b"fixture").unwrap();
    let path_only = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH)
        .open(&leaf)
        .unwrap();
    // A receiver that omitted MSG_CMSG_CLOEXEC must not get a disk grant.
    // SAFETY: duplicate a live test-only handle to the empty fixture directory.
    let raw = unsafe { libc::dup(open().as_raw_fd()) };
    assert!(raw >= 0);
    // SAFETY: the successful duplicate is owned only by this File.
    let inheritable = unsafe { File::from_raw_fd(raw) };
    let foreign = File::open("/").unwrap();
    let root = foreign.metadata().unwrap();
    assert_ne!((root.uid(), root.gid()), (uid, gid));
    for (directory, uid, gid, device, inode) in [
        (foreign, uid, gid, root.dev(), root.ino()),
        (open(), 0, gid, dev, ino),
        (open(), uid, 0, dev, ino),
        (open(), uid ^ 1, gid, dev, ino),
        (open(), uid, gid ^ 1, dev, ino),
        (open(), uid, gid, dev ^ 1, ino),
        (open(), uid, gid, dev, ino ^ 1),
        (path_only, uid, gid, dev, ino),
        (inheritable, uid, gid, dev, ino),
    ] {
        let invalid = CacheAuthority::Disk {
            directory,
            uid,
            gid,
            device,
            inode,
        };
        assert!(cache.bind(invalid).is_err());
    }
    let wrong_mode = dir.0.join("read-only");
    DirBuilder::new().mode(0o500).create(&wrong_mode).unwrap();
    assert!(cache.bind(authority(&file)).is_err());
    assert!(cache.bind(authority(&wrong_mode)).is_err());
    let read_only = File::open(&wrong_mode).unwrap();
    let meta = read_only.metadata().unwrap();
    let denied = DiskCache::checked_root(&read_only, meta.dev(), meta.ino()).unwrap_err();
    assert_eq!(denied.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(wrong_mode.metadata().unwrap().mode() & 0o7777, 0o500);
    let removed = dir.0.join("retired");
    DirBuilder::new().mode(0o700).create(&removed).unwrap();
    let stale = authority(&removed);
    fs::remove_dir(&removed).unwrap();
    assert!(cache.bind(stale).is_err());
    assert!(!removed.exists());
    let legacy = SpeechCache::default();
    legacy.use_disk(leaf.clone());
    assert!(legacy.bind(authority(&leaf)).is_err());
    cache.bind(authority(&leaf)).unwrap();
    assert_eq!(fs::read_dir(&leaf).unwrap().count(), 0);
}

#[test]
fn bound_speech_cache_preserves_the_selected_directory_and_codec_across_reconnect() {
    use crate::{CacheAuthority, Key, SpeechCache};

    if run_cache_unprivileged(
        "disk::tests::bound_speech_cache_preserves_the_selected_directory_and_codec_across_reconnect",
    ) {
        return;
    }
    let dir = Scratch::new();
    let leaf = dir.0.join("speech-cache");
    let retained = dir.0.join("retained");
    let model = dir.0.join("absent-model.sherpa.onnx");
    let voice = DiskCache::voice_key(&model);
    DirBuilder::new().mode(0o700).create(&leaf).unwrap();
    let old = DiskCache::new(leaf.clone());
    let seed = DiskCache::key(voice, 100, "old");
    let input = clip(&[0.25; 1_600]);
    old.store(seed, &input);
    let original = fs::read(old.path(&seed)).unwrap();
    let before = old.path(&seed).metadata().unwrap();
    let cache = SpeechCache::default();
    cache.bind(authority(&leaf)).unwrap();
    let selected = leaf.metadata().unwrap();
    fs::rename(&leaf, &retained).unwrap();
    DirBuilder::new().mode(0o700).create(&leaf).unwrap();
    let replacement = File::open(&leaf).unwrap();
    let denied = DiskCache::checked_root(&replacement, selected.dev(), selected.ino()).unwrap_err();
    assert_eq!(denied.kind(), io::ErrorKind::PermissionDenied);
    cache.bind(authority(&retained)).unwrap();
    assert!(cache.bind(authority(&leaf)).is_err());
    assert!(cache.bind(CacheAuthority::Memory).is_err());

    let rollback = DiskCache::new(retained.clone());
    let hit = cache.lookup(Key::new(voice, 100, "old", None), 0).unwrap();
    let previous = rollback.get(seed).unwrap();
    assert_eq!(hit.rate, 16_000);
    assert_eq!(hit.samples.len(), 1_600);
    assert_eq!(hit.samples.as_slice(), previous.samples.as_slice());
    let after = rollback.path(&seed).metadata().unwrap();
    assert_eq!((before.dev(), before.ino()), (after.dev(), after.ino()));
    assert_eq!(fs::read(rollback.path(&seed)).unwrap(), original);

    // The historical pair fixture uses a native 22,050 Hz source and
    // 100 ms at the fixed 48 kHz Ogg granule clock on rollback.
    let source = Clip {
        rate: 22_050,
        samples: Arc::new(Zeroizing::new(vec![0.25; 2_205])),
    };
    cache.persist(Key::new(voice, 100, "new", None), &model, voice, &source);
    drop(cache);
    assert_eq!(fs::read_dir(&leaf).unwrap().count(), 0);
    let key = DiskCache::key(voice, 100, "new");
    let saved = rollback.get(key).unwrap();
    assert_eq!((saved.rate, saved.samples.len()), (48_000, 4_800));
    let bytes = fs::read(rollback.path(&key)).unwrap();
    assert!(decode_cache(&bytes, 4_799, &key).is_err());
    let decoded = decode_cache(&bytes, 4_800, &key).unwrap();
    assert_eq!(decoded.samples.as_slice(), saved.samples.as_slice());
}
