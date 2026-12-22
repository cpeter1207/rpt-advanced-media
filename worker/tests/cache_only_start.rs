//! A real general media worker must refuse even an exact cache hit. Positive
//! playback with the same absent provider belongs to the checked speech unit.
use nix::unistd::{Uid, User};
use rptadv_media_ipc::{Channel, Identity};
use rptadv_media_storage::{Clip, DiskCache};
use rustix::time::{ClockId, clock_gettime};
use serde_json::json;
use std::{
    env, fs,
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::UnixStream,
    time::{sleep, timeout},
};
use zeroize::Zeroizing;

const FIXTURE_ENV: &str = "RPTADV_TEST_CACHE_ONLY_START";
const TEXT: &str = "Station ready.";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[path = "support/service.rs"]
mod service;
use service::Service;

#[tokio::test]
async fn general_media_refuses_even_a_valid_absent_voice_record() {
    if env::var_os(FIXTURE_ENV).is_none() {
        let root =
            Scratch(env::temp_dir().join(format!("rpt-cache-only-{}", uuid::Uuid::new_v4())));
        fs::DirBuilder::new().mode(0o700).create(&root.0).unwrap();
        // Both the seeder and service see the same deliberately missing runtime
        // at cache-key derivation. No process-wide environment mutation.
        let child = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "general_media_refuses_even_a_valid_absent_voice_record",
                "--nocapture",
            ])
            .env(FIXTURE_ENV, "1")
            .env("RPTADV_SHERPA_WORKER", root.0.join("absent-sherpa"))
            .current_dir(&root.0)
            .status()
            .unwrap();
        assert!(child.success(), "cache-only child fixture failed");
        return;
    }

    let root = env::current_dir().unwrap();
    let model = root.join("absent-voice.onnx");
    assert!(!model.exists());
    assert!(!PathBuf::from(env::var_os("RPTADV_SHERPA_WORKER").unwrap()).exists());
    let state = root.join("state");
    fs::DirBuilder::new().mode(0o700).create(&state).unwrap();
    let disk = DiskCache::new(state.join("speech-cache"));
    // Model and runtime are absent from the beginning; deliberately do not seed
    // under an earlier present-model identity and then delete the model.
    let key = DiskCache::key(DiskCache::voice_key(&model), 100, TEXT);
    let original_pcm = (0..320)
        .map(|i| 0.25 * (i as f32 * std::f32::consts::TAU / 32.0).sin())
        .collect();
    disk.store(
        key,
        &Clip {
            rate: 16_000,
            samples: Arc::new(Zeroizing::new(original_pcm)),
        },
    );
    let expected = disk.get(key).expect("valid bounded RPTOGG02 record");
    let records: Vec<_> = fs::read_dir(state.join("speech-cache"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|suffix| suffix == "opus"))
        .collect();
    assert_eq!(records.len(), 1);
    let record = &records[0];
    let original_record = fs::read(record).unwrap();
    assert!(original_record.starts_with(b"OggS"));

    let uid = Uid::effective();
    let station = User::from_uid(uid)
        .unwrap()
        .expect("fixture account exists");
    let path = root.join("prepare");
    let mut service = Service(
        Command::new(env!("CARGO_BIN_EXE_rpt-advanced-media"))
            .arg(station.name)
            .arg(&path)
            .arg(&model)
            .env("STATE_DIRECTORY", &state)
            .env_remove("NOTIFY_SOCKET")
            .stdin(Stdio::null())
            .spawn()
            .unwrap(),
    );
    timeout(Duration::from_secs(3), async {
        while !path.exists() {
            assert!(
                service.0.try_wait().unwrap().is_none(),
                "media worker exited before authenticated cache-only startup with absent model"
            );
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("cache-only service socket startup");
    // Refuse both the existing record and an uncached phrase. A "busy"
    // terminal or dropped connection must not satisfy this role check.
    for text in [TEXT, "An uncached phrase."] {
        timeout(Duration::from_secs(2), async {
            let stream = UnixStream::connect(&path).await.unwrap();
            let mut channel = Channel::connect(stream, uid.as_raw(), None).await.unwrap();
            let worker = channel.receive().await.unwrap()["worker"].clone();
            let owner = Identity::new();
            let now = clock_gettime(ClockId::Monotonic);
            let deadline = now.tv_sec as u64 * 1000 + now.tv_nsec as u64 / 1_000_000 + 2_000;
            let mut grant = json!({
                "worker": worker,
                "station": owner.station,
                "catalog": owner.catalog,
                "job": uuid::Uuid::new_v4(),
                "deadline_ms": deadline,
            });
            let mut request = grant.clone();
            request["source"] = json!({
                "speech": {
                    "text": text,
                    "speed_percent": 100,
                    "level_db": 0,
                    "prewarm": false,
                    "literal": false,
                    "valid_from": null,
                }
            });
            channel.send(&request).await.unwrap();
            grant["status"] = json!("unavailable");
            assert_eq!(channel.receive().await.unwrap(), grant);
        })
        .await
        .expect("authenticated general-service refusal");
    }
    service.stop_cleanly().await;
    assert!(!model.exists());
    assert_eq!(fs::read(record).unwrap(), original_record);
    let intact = disk.get(key).expect("unchanged valid record");
    assert_eq!(intact.rate, expected.rate);
    assert_eq!(intact.samples.as_slice(), expected.samples.as_slice());
}
