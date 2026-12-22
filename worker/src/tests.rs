use super::*;

#[test]
fn dispatch_scope_allows_unscoped_files_and_only_current_speech() {
    require_dispatch_scope(None).unwrap();
    require_dispatch_scope(Some(true)).unwrap();
    let retired = require_dispatch_scope(Some(false)).unwrap_err();
    assert_eq!(retired.kind(), ErrorKind::Interrupted);
}

#[test]
fn confirmed_voice_requires_same_view_and_preserves_missing_model_identity() {
    let selector = env::temp_dir().join(format!("missing-{}.onnx", Uuid::new_v4()));
    let original = OnAirVoice {
        port: Uuid::from_u128(1),
        model: Uuid::from_u128(2),
        fingerprint: speech::DiskCache::voice_key(&selector),
        selector: selector.clone(),
    };
    let mut changed = original.clone();
    changed.fingerprint[0] ^= 1;
    assert_eq!(voice_selector(&original).unwrap(), selector);
    assert_eq!(voice_selector(&changed), Err(MediaError::Unavailable));
    assert!(!selector.exists());
}

#[test]
fn blocked_provider_requires_worker_replacement() {
    const CHILD: &str = "RPTADV_TEST_STALL";
    if env::var_os(CHILD).is_some() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            retire(tokio::spawn(std::future::pending::<()>())).await;
        });
        panic!("a stuck preparation must not retain a slot");
    }
    let status = std::process::Command::new(env::current_exe().unwrap())
        .env(CHILD, "1")
        .args([
            "--exact",
            "tests::blocked_provider_requires_worker_replacement",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(1));
}

// Dispatch tests start after voice selection. No test lease, alternate
// controller identity or unchecked speech entry exists in the binaries.
pub(super) async fn dispatch_speech(
    worker: Arc<Worker>,
    stream: UnixStream,
    selector: &Path,
) -> io::Result<()> {
    let (mut channel, grant, input) = timeout(EXCHANGE, authorize(stream, worker.uid)).await??;
    let Input::Speech(request) = input else {
        panic!("expected a speech dispatch");
    };
    let voice = OnAirVoice {
        port: grant.station,
        model: Uuid::new_v4(),
        fingerprint: speech::DiskCache::voice_key(selector),
        selector: selector.to_path_buf(),
    };
    let job = Job::Bounded(BoundedSource::Speech(request, voice));
    worker.dispatch(&mut channel, grant, job, None).await
}

#[tokio::test]
async fn general_socket_refuses_speech_before_capacity_or_dispatch() {
    let model = Path::new("unused");
    let uid = rustix::process::geteuid().as_raw();
    for slots in [0, 1] {
        let worker = Arc::new(Worker {
            owner: Context::new(model, model, 100).unwrap(),
            uid,
            jobs: Semaphore::new(slots),
            prewarm: Semaphore::new(slots),
        });
        for (prewarm, literal, stream) in [
            (true, false, false),
            (false, true, true),
            (false, true, false),
            (false, false, false),
        ] {
            let (server, peer) = UnixStream::pair().unwrap();
            let request = async {
                let mut peer = Channel::connect(peer, uid, None).await.unwrap();
                let nonce = peer.receive().await.unwrap()["worker"].take();
                let now = clock_gettime(ClockId::Monotonic);
                let mut grant = json!({
                    "worker": nonce, "station": Uuid::new_v4(),
                    "job": Uuid::new_v4(), "catalog": Uuid::new_v4(),
                    "deadline_ms": now.tv_sec * 1000 + 5000,
                });
                let mut job = grant.clone();
                job["stream"] = json!(stream);
                job["source"] = json!({"speech": {
                    "text": "Station ready.", "level_db": 0, "speed_percent": 100,
                    "prewarm": prewarm, "literal": literal,
                }});
                peer.send(&job).await.unwrap();
                grant["status"] = json!("unavailable");
                assert_eq!(peer.receive().await.unwrap(), grant);
            };
            let service = Arc::clone(&worker).handle_general(server);
            let (result, received) = tokio::join!(service, timeout(EXCHANGE, request));
            received.unwrap();
            result.unwrap();
        }
    }
}

#[tokio::test]
async fn each_limit_rejects_before_dispatch() {
    for (slots, warm) in [(0, 1), (1, 0)] {
        let model = Path::new("unused");
        let worker = Arc::new(Worker {
            owner: Context::new(model, model, 100).unwrap(),
            uid: rustix::process::geteuid().as_raw(),
            jobs: Semaphore::new(slots),
            prewarm: Semaphore::new(warm),
        });
        let (server, peer) = UnixStream::pair().unwrap();
        let uid = worker.uid;
        let service = dispatch_speech(worker, server, model);
        let (result, _) = tokio::join!(service, async {
            let mut peer = Channel::connect(peer, uid, None).await.unwrap();
            let worker = peer.receive().await.unwrap()["worker"].take();
            let job = Uuid::new_v4();
            let clock = clock_gettime(ClockId::Monotonic);
            let deadline = clock.tv_sec * 1000 + 5000;
            peer.send(&json!({"worker":worker,"station":Uuid::new_v4(),"job":job,"catalog":Uuid::new_v4(),"deadline_ms":deadline,"source":{"speech":{"text":"test","speed_percent":100,"level_db":0,"prewarm":true}}})).await.unwrap();
            let response = peer.receive().await.unwrap();
            assert_eq!(response["status"], "busy");
            assert_eq!(response["job"], job.to_string());
        });
        result.unwrap();
    }
}

#[test]
fn foreground_launch_without_a_supervisor_is_valid() {
    if env::var_os("NOTIFY_SOCKET").is_none() {
        ready().unwrap();
    }
}

#[test]
fn upload_status_distinguishes_invalid_audio_from_an_unavailable_provider() {
    use provider::MediaError::*;
    for failure in [InvalidRequest, InvalidOutput, ProcessFailed] {
        let (status, audio) = file_outcome(Err(failure), true);
        assert_eq!(status, "failed");
        assert!(audio.is_none());
    }
    for failure in [Io, Unavailable, IncompatibleAdapter, Cancelled, TimedOut] {
        let (status, audio) = file_outcome(Err(failure), true);
        assert_eq!(status, "unavailable");
        assert!(audio.is_none());
    }
    for failure in [Cancelled, TimedOut] {
        let (status, audio) = file_outcome(Err(failure), false);
        assert_eq!(status, "failed");
        assert!(audio.is_none());
    }
}

#[test]
fn only_valid_pcm_can_retry_after_reference_allocation_failure() {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    const CHILD: &str = "RPTADV_TEST_NO_REFERENCE_FD";
    if env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(env::current_exe().unwrap())
            .env(CHILD, "1")
            .args([
                "--exact",
                "tests::only_valid_pcm_can_retry_after_reference_allocation_failure",
            ])
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let reference = |sample| {
        file_outcome(
            Ok(speech::Clip {
                rate: 8000,
                samples: Arc::new(zeroize::Zeroizing::new(vec![sample])),
            }),
            true,
        )
    };
    let old = getrlimit(Resource::Nofile);
    setrlimit(
        Resource::Nofile,
        Rlimit {
            current: Some(0),
            ..old
        },
    )
    .unwrap();
    let invalid = reference(f32::NAN);
    let retry = reference(0.5);
    setrlimit(Resource::Nofile, old).unwrap();
    assert_eq!(invalid.0, "failed");
    assert!(invalid.1.is_none());
    assert_eq!(retry.0, "unavailable");
    assert!(retry.1.is_none());
    let (status, pcm) = reference(0.5);
    assert_eq!(status, "ready");
    assert_eq!(&pcm.unwrap().read().unwrap()[..], &[0.5]);
}

#[test]
fn stalled_companion_verification_closes_the_socket_before_releasing_setup() {
    use std::io::Read;

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let path = Path::new("unused");
        let worker = Arc::new(Worker {
            owner: Context::new(path, path, 100).unwrap(),
            uid: rustix::process::geteuid().as_raw(),
            jobs: Semaphore::new(1),
            prewarm: Semaphore::new(1),
        });
        let (server, peer) = UnixStream::pair().unwrap();
        let mut peer = peer.into_std().unwrap();
        peer.set_nonblocking(false).unwrap();
        peer.set_read_timeout(Some(EXCHANGE * 2)).unwrap();

        // The only blocking slot cannot run verification until shutdown gives
        // this peer EOF. The socket deadline is a watchdog for a broken path.
        let (started, waiting) = tokio::sync::oneshot::channel();
        let observer = spawn_blocking(move || {
            started.send(()).unwrap();
            peer.read(&mut [0])
        });
        waiting.await.unwrap();
        let scopes = Arc::new(SpeechScopes::default());
        let result = Arc::clone(&worker).handle_companion(server, scopes).await;
        assert_eq!(observer.await.unwrap().unwrap(), 0);
        assert_eq!(result.unwrap_err().kind(), ErrorKind::TimedOut);
        assert_eq!(worker.jobs.available_permits(), 1);
        assert_eq!(worker.prewarm.available_permits(), 1);
    });
}
