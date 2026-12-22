use super::*;
use nix::libc;
use rptadv_media_storage::{CacheAuthority, DiskCache, Key};
use std::os::unix::fs::MetadataExt;

include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/support/cache_user.rs"
));

fn key(model: &Path, speed: u32, text: &str) -> [u8; 32] {
    DiskCache::key(DiskCache::voice_key(model), speed, text)
}
fn clip(samples: &[f32]) -> Clip {
    Clip {
        rate: 16_000,
        samples: Arc::new(Zeroizing::new(samples.to_vec())),
    }
}

#[test]
fn cached_announcement_spells_the_callsign_and_keeps_the_grouped_number_in_prose() {
    if run_cache_unprivileged(
        "provider::tests::persistent::cached_announcement_spells_the_callsign_and_keeps_the_grouped_number_in_prose",
    ) {
        return;
    }
    let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let model = root.join("voice.onnx");
    let cache = DiskCache::new(root.clone());
    let source = speech::Request {
        literal: false,
        valid_from: None,
        prewarm: false,
        text: Zeroizing::new("Contact K1A at 1,250 metres.".into()),
        speed_percent: 100,
        level_db: 0,
    };
    let mut expected = Vec::new();
    for (index, (text, pause_samples)) in [
        ("Contact", 0),
        ("K", 800),
        ("1", 1_600),
        ("A", 1_600),
        ("at 1,250 metres.", 800),
    ]
    .into_iter()
    .enumerate()
    {
        let key = key(&model, 100, text);
        let pcm: Vec<_> = (0..320 * (index + 1))
            .map(|i| 0.25 * (i as f32 * std::f32::consts::TAU / 32.0).sin())
            .collect();
        cache.store(key, &clip(&pcm));
        let decoded = cache.get(key).unwrap();
        expected.resize(expected.len() + pause_samples, 0.0);
        expected.extend_from_slice(&decoded.samples);
    }
    let preparer = Context::new(Path::new("unused"), Path::new("unused"), 30_000).unwrap();
    let directory = std::fs::File::open(&root).unwrap();
    let meta = directory.metadata().unwrap();
    preparer
        .bind_speech_cache(CacheAuthority::Disk {
            directory,
            uid: meta.uid(),
            gid: meta.gid(),
            device: meta.dev(),
            inode: meta.ino(),
        })
        .unwrap();
    let rendered = preparer
        .render_speech(&source, &model, 0, &|| false)
        .unwrap()
        .unwrap();
    assert_eq!(rendered.rate, 16_000);
    assert_eq!(rendered.samples.as_slice().len(), expected.len());
    assert!(
        rendered.samples.as_slice() == expected.as_slice(),
        "expected the cached phrase and callsign clips with the configured pauses"
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn cancelled_warm_keeps_pcm_in_memory_until_a_later_opus_publication() {
    use std::cell::Cell;

    let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let model = root.join("voice.onnx");
    let reader = DiskCache::new(root.clone());
    let preparer = Context::new(Path::new("unused"), Path::new("unused"), 30_000).unwrap();
    preparer.pcm.use_disk(root.clone());
    let mut source = speech::Request {
        literal: false,
        valid_from: None,
        prewarm: true,
        text: Zeroizing::new("Station ready.".into()),
        speed_percent: 100,
        level_db: 0,
    };
    let voice = DiskCache::voice_key(&model);
    let entry = Key::new(voice, 100, &source.text, None);
    let source_pcm: [f32; 320] =
        std::array::from_fn(|i| 0.25 * (i as f32 * std::f32::consts::TAU / 32.0).sin());
    preparer.pcm.insert(entry, clip(&source_pcm));

    assert!(matches!(
        preparer.render_speech(&source, &model, 0, &|| true),
        Err(MediaError::Cancelled)
    ));
    let already_selected = Cell::new(false);
    // Let the idle owner select the cached PCM, then retire its disk write.
    assert!(matches!(
        preparer.render_speech(&source, &model, 0, &|| already_selected.replace(true)),
        Ok(None)
    ));
    assert!(!root.exists());
    let retained = preparer.pcm.lookup(entry, 0).unwrap();
    assert_eq!(retained.samples.as_slice(), &source_pcm);

    // A scheduled request can also contain stable words. Its prewarm is transient.
    source.valid_from = Some(120);
    assert!(matches!(
        preparer.render_speech(&source, &model, 121, &|| false),
        Ok(None)
    ));
    assert!(!root.exists());
    source.valid_from = None;
    preparer
        .render_speech(&source, &model, 121, &|| false)
        .unwrap();
    let reopened = reader.get(key(&model, 100, &source.text)).unwrap();
    assert_eq!(reopened.rate, 16_000);
    assert_eq!(reopened.samples.len(), source_pcm.len());
    assert!(reopened.samples.iter().any(|sample| sample.abs() > 0.05));
    std::fs::remove_dir_all(root).unwrap();
}
