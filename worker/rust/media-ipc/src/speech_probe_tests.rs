use super::*;
use serde_json::json;
use std::{
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt, PermissionsExt},
    path::PathBuf,
};
use tokio::net::UnixStream;

struct Draft(PathBuf);

impl Draft {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("voice-probe-{}", Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        for (name, data) in [("voice.part.onnx", b"model"), ("voice.onnx.json", b"notes")] {
            File::options()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(dir.join(name))
                .unwrap()
                .write_all(data)
                .unwrap();
        }
        fs::hard_link(
            dir.join("voice.onnx.json"),
            dir.join("voice.part.onnx.json"),
        )
        .unwrap();
        Self(dir)
    }

    fn files(&self) -> (File, File) {
        (
            File::open(self.0.join("voice.part.onnx")).unwrap(),
            File::open(self.0.join("voice.part.onnx.json")).unwrap(),
        )
    }
}

impl Drop for Draft {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn voice_probe_requires_the_protected_readable_pair_and_one_bounded_deadline() {
    let draft = Draft::new();
    let (model, config) = draft.files();
    let capture = SpeechProbe::capture;
    let stat = model.metadata().unwrap();
    assert_eq!(stat.mode() & 0o7777, 0o600);
    let same_owner = Stamp::for_owner(&stat, stat.uid()).unwrap();
    assert_eq!(same_owner, Stamp::read(&model).unwrap());
    let wrong_owner = Stamp::for_owner(&stat, stat.uid() ^ 1).unwrap_err();
    assert_eq!(wrong_owner.kind(), std::io::ErrorKind::InvalidData);
    let probe = capture(&model, &config, WINDOW).unwrap();
    assert!(probe.remaining().unwrap() <= WINDOW);
    assert_eq!(config.metadata().unwrap().nlink(), 2);
    assert_eq!(probe.lengths(), (5, 5));
    assert!(capture(&model, &config, Duration::ZERO).is_err());
    assert!(capture(&model, &config, WINDOW + Duration::from_millis(1)).is_err());
    assert!(capture(&model, &model, WINDOW).is_err());
    assert!(capture(&File::open(&draft.0).unwrap(), &config, WINDOW).is_err());
    let path = draft.0.join("voice.part.onnx");
    let writable = File::options().read(true).write(true).open(&path).unwrap();
    assert!(capture(&writable, &config, WINDOW).is_err());
    assert!(probe.verify_pair(&config, &model).is_err());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    assert!(capture(&model, &config, WINDOW).is_err());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    writable.set_len(6).unwrap();
    assert!(probe.verify_pair(&model, &config).is_err());

    let mut bounds = probe;
    bounds.model.bytes = 256 * 1024 * 1024;
    bounds.config.bytes = 1024 * 1024;
    assert!(bounds.remaining().is_ok());
    for (model, config) in [(0, 1), (1, 0), (268_435_457, 1), (1, 1_048_577)] {
        bounds.model.bytes = model;
        bounds.config.bytes = config;
        assert!(bounds.remaining().is_err());
    }
    for invalid in [
        SpeechProbe {
            deadline_ms: 0,
            ..probe
        },
        SpeechProbe {
            deadline_ms: monotonic_ms() + 90_000,
            ..probe
        },
        SpeechProbe {
            job: Uuid::nil(),
            ..probe
        },
    ] {
        assert!(invalid.remaining().is_err());
    }
}

#[test]
fn voice_probe_accepts_only_status_for_the_exact_unexpired_request() {
    let draft = Draft::new();
    let (model, config) = draft.files();
    let probe = SpeechProbe::capture(&model, &config, WINDOW).unwrap();
    let mut stale = probe;
    stale.job = Uuid::new_v4();
    for status in [
        SpeechProbeStatus::Valid,
        SpeechProbeStatus::Invalid,
        SpeechProbeStatus::Unavailable,
    ] {
        let reply = serde_json::to_vec(&Receipt { probe, status }).unwrap();
        assert_eq!(probe.accept(&reply).unwrap(), status);
        assert!(stale.accept(&reply).is_err());
    }
    for invalid in [
        json!({"probe":probe, "status":"valid", "audio":{}}),
        json!({"probe":probe, "status":"ready"}),
        json!({"status":"valid"}),
    ] {
        assert!(
            probe
                .accept(&serde_json::to_vec(&invalid).unwrap())
                .is_err()
        );
    }
    let expired = SpeechProbe {
        deadline_ms: 0,
        ..probe
    };
    let receipt = Receipt {
        probe: expired,
        status: SpeechProbeStatus::Valid,
    };
    let reply = serde_json::to_vec(&receipt).unwrap();
    assert!(expired.accept(&reply).is_err());
}

#[tokio::test]
async fn voice_probe_transfers_only_the_original_pair_in_order() {
    // Exercise the private descriptor framing over the real negotiated IPC.
    // No unit fixture can construct a production CheckedSpeechChannel.
    let draft = Draft::new();
    let uid = rptadv_station_ipc::service_uid();
    for swap in [false, true] {
        let (model, config) = draft.files();
        let probe = SpeechProbe::capture(&model, &config, WINDOW).unwrap();
        let (listener, caller) = UnixStream::pair().unwrap();
        let (result, ()) = tokio::join!(
            async {
                let mut channel = Channel::negotiate(listener, uid).await.unwrap();
                probe.receive_pair(&mut channel).await
            },
            async {
                let mut channel = Channel::connect(caller, uid, None).await.unwrap();
                let (first, second) = if swap {
                    (config, model)
                } else {
                    (model, config)
                };
                send(&mut channel, MODEL, first).await.unwrap();
                send(&mut channel, CONFIG, second).await.unwrap();
            }
        );
        if swap {
            assert!(result.is_err());
        } else {
            let (model, config) = result.unwrap();
            for (file, expected) in [(model, b"model"), (config, b"notes")] {
                let mut bytes = [0; 5];
                file.read_exact_at(&mut bytes, 0).unwrap();
                assert_eq!(&bytes, expected);
                assert!(file.write_at(b"X", 0).is_err());
            }
        }
    }
}
