//! Causal worker-dispatch regression using the signed owner and a gated stream callback.
use super::*;
use crate::Worker;
use rptadv_media_ipc::{Identity, Input, PCM_CHUNK, Speech, prepare_stream};
use std::{
    ffi::c_char,
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering},
    time::Duration,
};
use tokio::{net::UnixListener, sync::Semaphore, time::timeout};

const AMY: &str = "/usr/share/rpt-advanced/voices/amy-low/amy-low.sherpa.onnx";
const WAV: &[u8] = b"RIFF\x28\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x01\x00\x01\x00\x22\x56\x00\x00\x44\xac\x00\x00\x02\x00\x10\x00data\x04\x00\x00\x00\x00\x10\x00\x20";
static SPEECH_POLICY: AtomicI32 = AtomicI32::new(-1);
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static RELEASE: AtomicBool = AtomicBool::new(false);
static HELD: AtomicBool = AtomicBool::new(false);
static LAST_EVENT: AtomicU32 = AtomicU32::new(u32::MAX);

unsafe extern "C" fn open_file(
    _: *const c_void,
    path: *const c_char,
    _: *const ffi::rptadv_media_cancellation,
    output: *mut *mut c_void,
) -> i32 {
    // SAFETY: the live owner supplies a NUL path and writable out pointer for the call.
    let path = unsafe { std::ffi::CStr::from_ptr(path) };
    if !path.to_bytes().starts_with(b"/proc/self/fd/") {
        return -1;
    }
    unsafe { *output = Box::into_raw(Box::new(0_u32)).cast() };
    0
}

unsafe extern "C" fn open_speech(
    _: *const c_void,
    speech: *const ffi::rptadv_media_speech_request,
    _: *const ffi::rptadv_media_cancellation,
    output: *mut *mut c_void,
) -> i32 {
    // SAFETY: a zero PID reads only this provider callback's scheduling policy.
    let policy = unsafe { nix::libc::sched_getscheduler(0) };
    SPEECH_POLICY.store(policy, Ordering::Release);
    // SAFETY: the worker borrows both the literal and provisioned model until return.
    let request = unsafe { &*speech };
    let model = unsafe { std::ffi::CStr::from_ptr(request.model) };
    let text = unsafe { std::ffi::CStr::from_ptr(request.text) };
    let trial = model.to_bytes() == b"/private/voice.part.onnx"
        && text.to_bytes() == b"Test."
        && request.speed_percent == 100
        && request.level_db == 0;
    if !trial && (model.to_bytes() != AMY.as_bytes() || text.to_bytes() != b"Station ready.") {
        return -1;
    }
    unsafe { *output = Box::into_raw(Box::new(0_u32)).cast() };
    0
}

unsafe extern "C" fn step<const EMPTY: bool>(
    owner: *mut c_void,
    cancel: *const ffi::rptadv_media_cancellation,
    samples: *mut f32,
    capacity: usize,
    output: *mut ffi::rptadv_media_step,
) -> i32 {
    use ffi::{
        rptadv_media_step_kind_RPTADV_MEDIA_STEP_EOF as EOF,
        rptadv_media_step_kind_RPTADV_MEDIA_STEP_FORMAT_READY as FORMAT,
        rptadv_media_step_kind_RPTADV_MEDIA_STEP_PENDING as PENDING,
        rptadv_media_step_kind_RPTADV_MEDIA_STEP_SAMPLES as SAMPLES,
    };
    // SAFETY: fixture owns this state exclusively; callback and buffers are borrowed for one turn.
    let (cursor, cancellation) = unsafe { (&mut *owner.cast::<u32>(), &*cancel) };
    if cancellation
        .is_cancelled
        .is_some_and(|check| unsafe { check(cancellation.context) != 0 })
    {
        return -6;
    }
    if capacity == 0 {
        return -1;
    }
    let (kind, rate, count) = match *cursor {
        0 => {
            *cursor += 1;
            (FORMAT, 22_050, 0)
        }
        1 if EMPTY => (EOF, 0, 0),
        1 => {
            *cursor += 1;
            unsafe { *samples = 0.125 };
            (SAMPLES, 0, 1)
        }
        2 if RELEASE.load(Ordering::Acquire) => {
            *cursor += 1;
            unsafe { *samples = -0.25 };
            (SAMPLES, 0, 1)
        }
        2 => {
            HELD.store(true, Ordering::Release);
            (PENDING, 0, 0)
        }
        _ => (EOF, 0, 0),
    };
    LAST_EVENT.store(kind, Ordering::Release);
    unsafe {
        *output = ffi::rptadv_media_step {
            kind,
            sample_rate_hz: rate,
            samples: count,
        };
    }
    0
}

unsafe extern "C" fn close(owner: *mut c_void) {
    // SAFETY: the fixture's only stream owner consumes its Box exactly once.
    drop(unsafe { Box::from_raw(owner.cast::<u32>()) });
}

struct Socket(PathBuf);

impl Drop for Socket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.0.join("prepare"));
        let _ = std::fs::remove_dir(&self.0);
    }
}

fn scripted_worker() -> (Arc<Worker>, Socket, UnixListener) {
    assert!(
        Path::new(AMY).is_file(),
        "signed test model must be installed"
    );
    let mut owner = Context::new(
        Path::new("/usr/bin/ffmpeg"),
        Path::new("/usr/bin/piper"),
        2_000,
    )
    .expect("signed media and adapter owner must open");
    let api = &mut Arc::get_mut(&mut owner).unwrap().api;
    api.open_file = Some(open_file);
    api.open_speech = Some(open_speech);
    api.step_stream = Some(step::<false>);
    api.close_stream = Some(close);
    let uid = rustix::process::geteuid().as_raw();
    let worker = Arc::new(Worker {
        owner,
        uid,
        jobs: Semaphore::new(1),
        prewarm: Semaphore::new(1),
    });
    let directory =
        Socket(std::env::temp_dir().join(format!("rpt-media-{}", uuid::Uuid::new_v4())));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&directory.0)
        .unwrap();
    let path = directory.0.join("prepare");
    let listener = UnixListener::bind(&path).unwrap();
    (worker, directory, listener)
}

#[test]
fn only_prewarm_opens_speech_at_idle_priority() {
    use nix::libc::{SCHED_IDLE, SCHED_OTHER};

    // The next uncached foreground open must still run normally on a one-slot pool.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let _serial = SERIAL.lock().await;
        RELEASE.store(true, Ordering::Release);
        let (worker, directory, listener) = scripted_worker();
        worker
            .owner
            .bind_speech_cache(rptadv_media_storage::CacheAuthority::Memory)
            .unwrap();
        let path = directory.0.join("prepare");
        let budget = Duration::from_secs(5);
        for (prewarm, policy) in [(true, SCHED_IDLE), (false, SCHED_OTHER)] {
            SPEECH_POLICY.store(-1, Ordering::Release);
            let source = Input::Speech(Speech {
                text: Zeroizing::new("Station ready.".into()),
                speed_percent: 100,
                level_db: 0,
                prewarm,
                literal: !prewarm,
                valid_from: None,
            });
            let service = async {
                let (stream, _) = timeout(budget, listener.accept()).await.unwrap().unwrap();
                crate::tests::dispatch_speech(Arc::clone(&worker), stream, Path::new(AMY)).await
            };
            let request =
                rptadv_media_ipc::prepare(&path, worker.uid, Identity::new(), source, budget);
            let (sent, received) = tokio::join!(service, request);
            sent.unwrap();
            assert_eq!(received.unwrap().is_none(), prewarm);
            assert_eq!(SPEECH_POLICY.load(Ordering::Acquire), policy);
        }
    });
}

async fn first_before_complete(source: Input) {
    let _serial = SERIAL.lock().await;
    RELEASE.store(false, Ordering::Release);
    HELD.store(false, Ordering::Release);
    let (worker, directory, listener) = scripted_worker();
    let uid = worker.uid;
    let path = directory.0.join("prepare");
    let speech = matches!(&source, Input::Speech(_));
    let worker = tokio::spawn(async move {
        let (stream, _) = listener.accept().await?;
        if speech {
            crate::tests::dispatch_speech(worker, stream, Path::new(AMY)).await
        } else {
            worker.handle_general(stream).await
        }
    });

    let budget = Duration::from_secs(5);
    let result = timeout(Duration::from_secs(1), async {
        let mut stream = prepare_stream(&path, uid, Identity::new(), source, budget).await?;
        let mut pcm = [0.; PCM_CHUNK];
        let first = stream.read(&mut pcm).await?;
        Ok::<_, std::io::Error>((stream, first, pcm[0]))
    })
    .await;
    // The timer is a watchdog, not an audio latency threshold: final PCM is mathematically
    // impossible until this gate opens. Release it even after a missing early reply.
    let fixture_held = HELD.load(Ordering::Acquire);
    RELEASE.store(true, Ordering::Release);
    if result.is_err() {
        let _ = timeout(budget, worker).await;
        assert!(fixture_held, "fixture did not reach the held provider step");
        panic!("worker withheld the first PCM until provider completion");
    }
    let (mut stream, first, sample) = result.unwrap().expect("valid incremental format/frame");
    assert_eq!(stream.rate(), 22_050);
    assert_eq!((first, sample), (Some(1), 0.125));
    let mut remaining = [0.; PCM_CHUNK];
    assert_eq!(stream.read(&mut remaining).await.unwrap(), Some(1));
    assert_eq!(remaining[0], -0.25);
    assert!(stream.read(&mut remaining).await.unwrap().is_none());
    timeout(budget, worker).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn worker_stream_red_file_before_provider_completion() {
    first_before_complete(Input::file(WAV, false).unwrap()).await;
}

#[tokio::test]
async fn worker_stream_red_literal_before_provider_completion() {
    first_before_complete(Input::Speech(Speech {
        text: Zeroizing::new("Station ready.".into()),
        speed_percent: 100,
        level_db: 0,
        prewarm: false,
        literal: true,
        valid_from: None,
    }))
    .await;
}

/// Test-only subprocess sent through the real adapter's existing decoder command.
/// The second sample and terminal cannot exist until the station sees first PCM.
const GATED_DECODER: &str = r#"#!/usr/bin/python3
import os
import stat
import struct
import sys
import time

directory = os.path.dirname(sys.argv[0])
assert "-nostdin" in sys.argv
source = os.fstat(0)
assert stat.S_ISREG(source.st_mode) and source.st_size == 129 * 1024 * 1024
assert os.read(0, 4) == b"RIFF"
with open(os.path.join(directory, "held"), "x") as marker:
    marker.write(str(os.getpid()))
header = struct.pack("<4sI4s4sIHHIIHH4sI",
    b"RIFF", 44, b"WAVE", b"fmt ", 16, 3, 1, 22050, 88200, 4, 32, b"data", 8)
os.write(1, header + struct.pack("<f", 0.125))
release = os.path.join(directory, "release")
until = time.monotonic() + 5.0
while not os.path.exists(release):
    assert time.monotonic() < until
    time.sleep(0.005)
os.write(1, struct.pack("<f", -0.25))
"#;

async fn ordinary_worker_round_trip(cancel_after_first: bool) {
    use std::{fs, io::Write, os::unix::fs::PermissionsExt};

    let directory =
        Socket(std::env::temp_dir().join(format!("rpt-media-ordinary-{}", uuid::Uuid::new_v4())));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&directory.0)
        .unwrap();
    let decoder = directory.0.join("decoder");
    fs::write(&decoder, GATED_DECODER).unwrap();
    fs::set_permissions(&decoder, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        Path::new("/usr/bin/python3").is_file(),
        "decoder fixture interpreter"
    );
    let source = directory.0.join("source");
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&source)
        .unwrap();
    file.write_all(WAV).unwrap();
    file.set_len(129 * 1024 * 1024).unwrap();
    drop(file);
    let file = fs::File::open(&source).unwrap();
    fs::remove_file(&source).unwrap();
    let owner = Context::new(&decoder, Path::new("/usr/bin/piper"), 30_000)
        .expect("signed baseline media facade must construct its original owner");
    let uid = rustix::process::geteuid().as_raw();
    let worker = Arc::new(Worker {
        owner,
        uid,
        jobs: Semaphore::new(1),
        prewarm: Semaphore::new(1),
    });
    let path = directory.0.join("prepare");
    let listener = UnixListener::bind(&path).unwrap();
    let worker = tokio::spawn(async move {
        let (stream, _) = listener.accept().await?;
        worker.handle_general(stream).await
    });
    let budget = Duration::from_secs(5);
    let result = timeout(Duration::from_secs(2), async {
        let mut stream = prepare_stream(
            &path,
            uid,
            Identity::new(),
            Input::OrdinaryFile(file),
            budget,
        )
        .await?;
        let mut buffer = [0.; PCM_CHUNK];
        let first = stream.read(&mut buffer).await?;
        Ok::<_, std::io::Error>((stream, first, buffer[0]))
    })
    .await;
    let held = directory.0.join("held").is_file();
    if !cancel_after_first || !matches!(&result, Ok(Ok(_))) {
        fs::write(directory.0.join("release"), []).unwrap();
    }
    let (mut stream, first, sample) = match result {
        Ok(Ok(result)) => result,
        other => {
            let worker_result = timeout(budget, worker).await;
            for name in ["decoder", "held", "release"] {
                let _ = fs::remove_file(directory.0.join(name));
            }
            assert!(worker_result.is_ok(), "ordinary worker did not retire");
            let reason = match other {
                Ok(Err(error)) => format!("{error:?}"),
                Err(error) => format!("{error:?}"),
                Ok(Ok(_)) => unreachable!(),
            };
            panic!(
                "ordinary Worker.handle withheld first source-rate PCM; decoder held={held}; {reason}"
            );
        }
    };
    assert!(
        held,
        "new FD adapter must run the actual configured decoder subprocess"
    );
    assert_eq!(stream.rate(), 22_050);
    assert_eq!((first, sample), (Some(1), 0.125));
    if cancel_after_first {
        let marker = directory.0.join("held");
        let pid: u32 = fs::read_to_string(&marker).unwrap().parse().unwrap();
        drop(stream);
        let stopped = timeout(budget, worker).await.unwrap().unwrap();
        assert_eq!(stopped.unwrap_err().kind(), std::io::ErrorKind::Interrupted);
        assert!(
            !Path::new(&format!("/proc/{pid}")).exists(),
            "decoder must be reaped"
        );
        assert!(!directory.0.join("release").exists());
        fs::remove_file(decoder).unwrap();
        fs::remove_file(marker).unwrap();
        return;
    }
    let mut buffer = [0.; PCM_CHUNK];
    assert_eq!(stream.read(&mut buffer).await.unwrap(), Some(1));
    assert_eq!(buffer[0], -0.25);
    assert!(stream.read(&mut buffer).await.unwrap().is_none());
    assert!(stream.read(&mut buffer).await.is_err(), "only one terminal");
    timeout(budget, worker).await.unwrap().unwrap().unwrap();
    for name in ["decoder", "held", "release"] {
        fs::remove_file(directory.0.join(name)).unwrap();
    }
}

#[tokio::test]
async fn ordinary_worker_publishes_source_rate_pcm_before_decoder_completion() {
    ordinary_worker_round_trip(false).await;
}

#[tokio::test]
async fn ordinary_worker_reaps_gated_decoder_when_station_disconnects() {
    ordinary_worker_round_trip(true).await;
}

#[tokio::test]
async fn ordinary_worker_acknowledges_before_decoder_format() {
    use rptadv_media_ipc::Channel;
    use rustix::{
        net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg},
        time::{ClockId, clock_gettime},
    };
    use serde_json::json;
    use std::{fs, io::IoSlice, mem::MaybeUninit, os::fd::AsFd, os::unix::fs::PermissionsExt};
    use tokio::{io::Interest, net::UnixStream};

    let _serial = SERIAL.lock().await;
    let directory =
        Socket(std::env::temp_dir().join(format!("rpt-media-admitted-{}", uuid::Uuid::new_v4())));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&directory.0)
        .unwrap();
    let decoder = directory.0.join("decoder");
    let script = GATED_DECODER.replacen(
        "header = struct.pack",
        concat!(
            "format_gate = os.path.join(directory, 'format')\n",
            "until_format = time.monotonic() + 5.0\n",
            "while not os.path.exists(format_gate):\n",
            "    assert time.monotonic() < until_format\n",
            "    time.sleep(0.005)\n",
            "header = struct.pack",
        ),
        1,
    );
    fs::write(&decoder, script).unwrap();
    fs::set_permissions(&decoder, fs::Permissions::from_mode(0o700)).unwrap();
    let source = directory.0.join("source");
    fs::write(&source, WAV).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&source)
        .unwrap()
        .set_len(129 * 1024 * 1024)
        .unwrap();
    let file = fs::File::open(&source).unwrap();
    fs::remove_file(&source).unwrap();

    let uid = rustix::process::geteuid().as_raw();
    let worker = Arc::new(Worker {
        owner: Context::new(&decoder, Path::new("/usr/bin/piper"), 30_000).unwrap(),
        uid,
        jobs: Semaphore::new(1),
        prewarm: Semaphore::new(1),
    });
    let (server, peer) = UnixStream::pair().unwrap();
    let task = tokio::spawn(worker.handle_general(server));
    let observed = timeout(Duration::from_secs(2), async {
        let mut channel = Channel::connect(peer, uid, None).await?;
        let worker = channel.receive().await?["worker"].clone();
        let identity = Identity::new();
        let now = clock_gettime(ClockId::Monotonic);
        let deadline = (now.tv_sec * 1000 + now.tv_nsec / 1_000_000) as u64 + 5_000;
        let grant = json!({
            "worker": worker, "station": identity.station, "catalog": identity.catalog,
            "job": uuid::Uuid::new_v4(), "deadline_ms": deadline,
        });
        let mut offer = grant.clone();
        offer["stream"] = json!(true);
        offer["source"] = json!({"ordinary_file": {}});
        channel.send(&offer).await?;

        let socket: &UnixStream = channel.as_ref();
        socket
            .async_io(Interest::WRITABLE, || {
                let mut ancillary = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
                let mut control = SendAncillaryBuffer::new(&mut ancillary);
                let rights = [file.as_fd()];
                assert!(control.push(SendAncillaryMessage::ScmRights(&rights)));
                let sent = sendmsg(
                    socket,
                    &[IoSlice::new(b"L")],
                    &mut control,
                    SendFlags::NOSIGNAL,
                )?;
                assert_eq!(sent, 1);
                Ok(())
            })
            .await?;

        let admitted = channel.receive().await?;
        if admitted != json!({"grant": grant, "status": "admitted"}) {
            return Err(std::io::Error::other(format!(
                "unexpected first frame: {admitted}"
            )));
        }
        fs::write(directory.0.join("format"), [])?;
        let format = channel.receive().await?;
        if format != json!({"grant": grant, "rate": 22_050, "stream": 1}) {
            return Err(std::io::Error::other(format!(
                "unexpected format frame: {format}"
            )));
        }
        let first = channel.receive_bytes().await?;
        if first.as_slice() != [b'S', 0, 0, 0, 62] {
            return Err(std::io::Error::other("expected first 0.125 PCM sample"));
        }
        fs::write(directory.0.join("release"), [])?;
        let second = channel.receive_bytes().await?;
        let terminal = channel.receive_bytes().await?;
        Ok::<_, std::io::Error>((second, terminal))
    })
    .await;
    let reached_format_gate = directory.0.join("held").is_file();
    let worker_result = timeout(Duration::from_secs(5), task).await;
    for name in ["decoder", "held", "format", "release"] {
        let _ = fs::remove_file(directory.0.join(name));
    }
    if observed.is_err() {
        assert!(
            reached_format_gate,
            "decoder fixture did not reach the format gate"
        );
    }
    let (second, terminal) = observed
        .expect("worker withheld admitted status before the decoder format gate")
        .expect("strict frame order and original grant");
    assert_eq!(second.as_slice(), [b'S', 0, 0, 128, 190]);
    assert_eq!(terminal.as_slice(), b"E");
    worker_result.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn staged_model_trial_uses_the_first_real_sample_without_cache_or_voice_fallback() {
    let _serial = SERIAL.lock().await;
    RELEASE.store(false, Ordering::Release);
    HELD.store(false, Ordering::Release);
    let mut owner = Context::new(
        Path::new("/usr/bin/ffmpeg"),
        Path::new("/usr/bin/piper"),
        2_000,
    )
    .unwrap();
    let api = &mut Arc::get_mut(&mut owner).unwrap().api;
    api.open_speech = Some(open_speech);
    api.step_stream = Some(step::<false>);
    api.close_stream = Some(close);
    let staged = Path::new("/private/voice.part.onnx");
    assert_eq!(owner.probe_staged(staged, &|| false), Ok(()));
    assert!(!HELD.load(Ordering::Acquire), "probe consumed the tail");
    assert_eq!(
        owner.probe_staged(Path::new(AMY), &|| false),
        Err(MediaError::InvalidRequest)
    );
    assert_eq!(
        owner.probe_staged(staged, &|| true),
        Err(MediaError::Cancelled)
    );

    // Withdraw at a real provider boundary, independent of polling frequency.
    for event in [
        ffi::rptadv_media_step_kind_RPTADV_MEDIA_STEP_FORMAT_READY,
        ffi::rptadv_media_step_kind_RPTADV_MEDIA_STEP_SAMPLES,
    ] {
        LAST_EVENT.store(u32::MAX, Ordering::Release);
        let withdrawn = || LAST_EVENT.load(Ordering::Acquire) == event;
        assert_eq!(
            owner.probe_staged(staged, &withdrawn),
            Err(MediaError::Cancelled)
        );
        assert!(withdrawn());
    }

    // A format followed by EOF is not proof that the model can speak.
    Arc::get_mut(&mut owner).unwrap().api.step_stream = Some(step::<true>);
    assert_eq!(
        owner.probe_staged(staged, &|| false),
        Err(MediaError::InvalidOutput)
    );
    assert_eq!(
        LAST_EVENT.load(Ordering::Acquire),
        ffi::rptadv_media_step_kind_RPTADV_MEDIA_STEP_EOF
    );
    assert!(!HELD.load(Ordering::Acquire));
}
