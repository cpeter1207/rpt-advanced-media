use super::*;
use std::sync::Arc;
use zeroize::Zeroizing;

#[test]
fn warmed_clock_entry_is_reused_through_validity_then_physically_retired() {
    let cache = SpeechCache::default();
    let model = Path::new("voice.onnx");
    let clip = Clip {
        rate: 16000,
        samples: Arc::new(Zeroizing::new(vec![0.2, 0.3])),
    };
    let voice = DiskCache::voice_key(model);
    let timed = Key::new(voice, 100, "next minute", Some((120, 180)));
    let permanent = Key::new(voice, 100, "one", None);
    cache.insert(timed, clip.clone());
    cache.insert(permanent, clip.clone());
    // Idle warmup can reuse a timed fragment before its presentation window opens.
    assert_eq!(cache.lookup(timed, 119).unwrap().samples, clip.samples);
    assert!(cache.lookup(timed, 120).is_some());
    assert!(cache.lookup(timed, 180).is_none());
    cache.expire(180);
    assert!(
        cache
            .entries
            .lock()
            .unwrap()
            .pcm
            .keys()
            .all(|key| key.1.is_none())
    );
    assert!(cache.lookup(permanent, i64::MAX).is_some());
}

#[test]
fn trimmed_pcm_retains_its_allocation_until_replacement_or_expiration() {
    let cache = SpeechCache::default();
    let key = Key::new([3; 32], 100, "clock", Some((120, 180)));
    let clip = |samples| Clip {
        rate: 16_000,
        samples: Arc::new(Zeroizing::new(samples)),
    };
    let mut trimmed = vec![0.2; 320];
    trimmed.truncate(2);
    let retained = trimmed.capacity();
    cache.insert(key, clip(trimmed));
    assert_eq!(cache.entries.lock().unwrap().samples, retained);
    let mut shorter = vec![0.1; 160];
    shorter.truncate(2);
    let retained = shorter.capacity();
    cache.insert(key, clip(shorter));
    assert_eq!(cache.entries.lock().unwrap().samples, retained);
    cache.expire(180);
    assert_eq!(cache.entries.lock().unwrap().samples, 0);

    let empty = Key::new([3; 32], 100, "unused", None);
    cache.insert(empty, clip(Vec::new()));
    assert!(cache.lookup(empty, 180).is_none());
}

#[test]
fn speech_cache_rejects_unusable_clips_and_keeps_recent_pcm_within_its_budget() {
    let cache = SpeechCache::default();
    let voice = [3; 32];
    let stable = |text| Key::new(voice, 100, text, None);
    let clip = |samples| Clip {
        rate: 16_000,
        samples: Arc::new(Zeroizing::new(vec![0.25; samples])),
    };
    let now = 180;
    cache.expire(now);
    let expired = Key::new(voice, 100, "elapsed clock", Some((120, now)));
    cache.insert(expired, clip(2));
    cache.insert(stable("long announcement"), clip(MAX_SAMPLES + 1));
    assert!(cache.entries.lock().unwrap().pcm.is_empty());

    let first = stable("station name");
    let second = stable("site name");
    let third = stable("announcement");
    let half = clip(MAX_SAMPLES / 2);
    cache.insert(first, half.clone());
    cache.insert(second, half.clone());
    assert!(cache.lookup(first, now).is_some());
    cache.insert(third, half);
    assert!(cache.lookup(second, now).is_none());
    assert!(cache.lookup(first, now).is_some());

    let last = stable("time announcement");
    let short = Clip {
        rate: 16_000,
        samples: Arc::new(Zeroizing::new(vec![-0.25, 0.25])),
    };
    cache.insert(first, short.clone());
    cache.insert(last, clip(MAX_SAMPLES / 2 - short.samples.len()));
    assert_eq!(cache.lookup(first, now).unwrap().samples, short.samples);
    assert!(cache.lookup(third, now).is_some());
    assert!(cache.lookup(last, now).is_some());

    let almost_full = stable("longer recording");
    cache.insert(almost_full, clip(MAX_SAMPLES - 1));
    let entries = cache.entries.lock().unwrap();
    assert_eq!(entries.samples, MAX_SAMPLES - 1);
    assert_eq!(entries.pcm.len(), 1);
    assert!(entries.pcm.contains_key(&almost_full));
}

#[test]
fn local_voice_and_variable_clock_identity_follow_the_current_source() {
    assert_ne!(
        DiskCache::voice_key(Path::new("/")),
        DiskCache::voice_key(Path::new("missing"))
    );
    let cache = SpeechCache::default();
    let stable = Key::new([1; 32], 100, "one", None);
    let clock = Key::new([1; 32], 100, "one", Some((120, 180)));
    cache.insert(
        stable,
        Clip {
            rate: 8_000,
            samples: Arc::new(Zeroizing::new(vec![0.1])),
        },
    );
    assert_eq!(cache.lookup(clock, 121).unwrap().samples[0], 0.1);
    assert!(cache.lookup(clock, 181).is_none());
}

#[test]
fn restart_reuses_configured_pcm_and_leaves_transient_audio_in_memory() {
    let root = std::env::temp_dir().join(format!("rptadv-layered-speech-{}", std::process::id()));
    let cache = SpeechCache::default();
    cache.use_disk(root.clone());
    let model = Path::new("test-configured-model.onnx");
    let voice = DiskCache::voice_key(model);
    let configured = Key::new(voice, 100, "configured station name", None);
    let clock = Key::new(voice, 100, "this minute only", Some((120, 180)));
    let live = Key::new(voice, 100, "transient operator response", None);
    let clip = Clip {
        rate: 16_000,
        samples: Arc::new(Zeroizing::new(vec![0.25, -0.3])),
    };
    for key in [configured, clock, live] {
        cache.insert(key, clip.clone());
    }
    cache.persist(configured, model, voice, &clip);
    cache.persist(clock, model, voice, &clip);
    assert!(cache.lookup(clock, 120).is_some());
    assert!(cache.lookup(live, 120).is_some());

    let reopened = SpeechCache::default();
    reopened.use_disk(root.clone());
    let retained = reopened.lookup(configured, 121).unwrap();
    let record_key = DiskCache::key(voice, 100, "configured station name");
    let encoded = crate::encode_cache(clip.rate, &clip.samples, &record_key).unwrap();
    let expected = crate::decode_cache(&encoded, 960, &record_key).unwrap();
    assert_eq!(retained.rate, expected.rate);
    assert_eq!(retained.samples.as_slice(), expected.samples.as_slice());
    assert!(reopened.lookup(clock, 121).is_none());
    assert!(reopened.lookup(live, 121).is_none());

    // A catalog update can change the wording without changing the voice.
    let revised = Key::new(voice, 100, "revised station name", None);
    assert!(cache.lookup(revised, 121).is_none());
    assert!(reopened.lookup(revised, 121).is_none());

    let model = root.join("configured-voice.onnx");
    std::fs::write(&model, b"first voice").unwrap();
    let original = DiskCache::voice_key(&model);
    let interrupted = Key::new(original, 100, "new station ID", None);
    std::fs::write(&model, b"replacement voice").unwrap();
    let replacement = DiskCache::voice_key(&model);
    assert_ne!(original, replacement);
    cache.persist(interrupted, &model, original, &clip);
    assert!(reopened.lookup(interrupted, 121).is_none());
    let current = Key::new(replacement, 100, "new station ID", None);
    cache.persist(current, &model, replacement, &clip);
    assert_eq!(reopened.lookup(current, 121).unwrap().samples.len(), 2);

    std::fs::remove_dir_all(root).unwrap();
}
