//! Disposable fixed-role PID1 fixture client; never installed with Product.
#[path = "assertions.rs"]
mod fixture;

use fixture::{Literal, PairedSpeech};
use rptadv_media_ipc::{
    CheckedSpeechChannel, LocalSpeechRole, OnAirScope, OnAirVoice, PCM_CHUNK, PcmReader, Speech,
    SpeechConnection, connect_disk_speech_control, prepare_on_air, prepare_on_air_stream,
    send_on_air_snapshot,
};
use std::{
    fs,
    io::{self, ErrorKind},
    path::Path,
    time::Duration,
};
use tokio::{
    net::UnixStream,
    time::{sleep, timeout},
};
use uuid::Uuid;
use zeroize::Zeroizing;

const SOCKET: &str = "/run/rpt-advanced-speech/prepare.sock";
const PROBE_DIR: &str = "/run/rpt-speech-matched-client";
const PHASE: &str = "/run/rpt-speech-matched-fixture-phase";
const BUDGET: Duration = Duration::from_secs(6);

impl Literal for PcmReader {
    fn rate(&self) -> u32 {
        PcmReader::rate(self)
    }

    async fn read(&mut self, out: &mut [f32; PCM_CHUNK]) -> io::Result<Option<usize>> {
        PcmReader::read(self, out).await
    }
}

const MAIN: Uuid = Uuid::from_u128(0x721);
const OTHER: Uuid = Uuid::from_u128(0x722);
fn confirmed(scope: OnAirScope, model: Uuid) -> OnAirVoice {
    let selector = Path::new("/usr/share/rpt-advanced/voices/amy-low/amy-low.sherpa.onnx");
    OnAirVoice {
        port: scope.port,
        model,
        selector: selector.to_owned(),
        fingerprint: rptadv_media_storage::DiskCache::voice_key(selector),
    }
}

struct Client {
    control: CheckedSpeechChannel,
}

impl PairedSpeech for Client {
    type Stream = PcmReader;

    async fn replace(&mut self, update: u64, selected: &[OnAirScope]) -> io::Result<()> {
        let voices: Vec<_> = selected
            .iter()
            .map(|&scope| confirmed(scope, MAIN))
            .collect();
        send_on_air_snapshot(&mut self.control, update, selected, &voices).await
    }

    async fn literal(&mut self, scope: OnAirScope, text: Speech) -> io::Result<PcmReader> {
        prepare_on_air_stream(Path::new(SOCKET), scope, MAIN, text, BUDGET).await
    }

    async fn warm(&mut self, scope: OnAirScope, text: Speech) -> io::Result<()> {
        match prepare_on_air(Path::new(SOCKET), scope, MAIN, text, BUDGET).await? {
            None => Ok(()), // finish_whole already verified the positive warmed receipt.
            Some(_) => Err(ErrorKind::InvalidData.into()),
        }
    }

    async fn refused_before_job(&mut self, scope: OnAirScope) -> io::Result<bool> {
        self.refused_model(scope, MAIN).await
    }
}

impl Client {
    async fn refused_model(&mut self, scope: OnAirScope, model: Uuid) -> io::Result<bool> {
        timeout(BUDGET, async {
            let socket = UnixStream::connect(SOCKET).await?;
            let mut checked =
                CheckedSpeechChannel::negotiate(socket, LocalSpeechRole::Controller).await?;
            if checked.invocation() != self.control.invocation() {
                return Err(ErrorKind::InvalidData.into());
            }
            SpeechConnection::OnAir { scope, model }
                .send(&mut checked)
                .await?;
            // EOF after checked+typed OnAir and before any worker greeting.
            // Neither application denial via arbitrary error nor bus/peer/setup failure counts.
            match checked.channel()?.receive().await {
                Err(error) if error.kind() == ErrorKind::UnexpectedEof => {
                    checked.channel()?; // same authenticated companion still alive.
                    Ok(true)
                }
                Ok(_) => Ok(false),
                Err(error) => Err(error),
            }
        })
        .await?
    }
}

fn row(generation: u64) -> OnAirScope {
    OnAirScope {
        port: Uuid::from_u128(0xf0551),
        catalog: Uuid::from_u128(0x10000 + u128::from(generation)),
        generation,
    }
}

fn cache_absent() {
    assert!(!Path::new(PROBE_DIR).join("speech-cache").exists());
    let companion = Path::new(SOCKET).parent().unwrap();
    assert!(!companion.join("speech-cache").exists());
    let entries: Vec<_> = fs::read_dir(companion)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0], "prepare.sock");
}

fn invocation_hex(value: [u8; 16]) -> String {
    value.iter().map(|x| format!("{x:02x}")).collect()
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    if memory::proxy_role() {
        memory::proxy()?;
        return Ok(());
    }
    let phase_line = fs::read_to_string(PHASE)?;
    let fields: Vec<_> = phase_line.split_whitespace().collect();
    assert_eq!(fields.len(), 3);
    let phase: u64 = fields[0].parse()?;
    assert!((1..=4).contains(&phase));
    let current = fields[1];
    let previous = fields[2];
    assert!(current.len() == 32 && current.bytes().all(|c| c.is_ascii_hexdigit()));
    let leaf = Path::new("/var/lib/rpt-speech-proof/speech-cache");
    if phase == 4 {
        assert_eq!(previous, "-");
        memory::interruption(current).await?;
        println!("SPEECH_MEMORY_STATION_DONE");
        return Ok(());
    }
    if phase == 3 {
        assert_eq!(previous, "-");
        positive::absent(leaf, current).await?;
        println!("SPEECH_MATCHED_FIXED_CLIENT_DONE phase=3");
        return Ok(());
    }
    assert_eq!(leaf.exists(), phase == 2);
    let mut client = Client {
        control: connect_disk_speech_control(Path::new(SOCKET), BUDGET, leaf).await?,
    };
    assert_eq!(invocation_hex(client.control.invocation()), current);
    cache_absent();
    if phase == 1 {
        assert_eq!(previous, "-");
    } else {
        assert!(previous.len() == 32 && previous.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(current, previous);
        assert!(
            client.refused_before_job(row(2)).await?,
            "last real previous scope stays retired"
        );
        println!("SPEECH_MATCHED_REAL_COMPANION_INVOCATION_CHANGED");
    }
    let base = (phase - 1) * 2;
    fixture::paired_cycle(&mut client, row(base + 1), row(base + 2), phase == 2).await;
    // A fresh companion must read the same immutable record through the
    // retained directory. Compare the actual decoded samples, not timing.
    let chosen = row(base + 2);
    let phrase = "The weather report is ready";
    let key =
        rptadv_media_storage::DiskCache::key(confirmed(chosen, MAIN).fingerprint, 100, phrase);
    let stored = rptadv_media_storage::DiskCache::new(leaf.to_path_buf());
    let make = |prewarm| Speech {
        text: Zeroizing::new(phrase.to_owned()),
        speed_percent: 100,
        level_db: 0,
        prewarm,
        literal: false,
        valid_from: None,
    };
    if phase == 1 {
        assert!(stored.get(key).is_none());
        client.warm(chosen, make(true)).await?;
        let prior = stored
            .get(key)
            .expect("prewarm published the original-format entry");
        assert!(!prior.samples.is_empty() && prior.samples.iter().any(|s| s.abs() > 0.001));
        println!("SPEECH_MATCHED_DISK_PUBLISHED");
    } else {
        let prior = stored
            .get(key)
            .expect("prewarm survived an invocation change");
        let reply = prepare_on_air(Path::new(SOCKET), chosen, MAIN, make(false), BUDGET)
            .await?
            .expect("reopened a persisted whole clip");
        assert_eq!(reply.rate, prior.rate);
        let actual = reply.read()?;
        assert!(!actual.is_empty() && actual.as_slice() == prior.samples.as_slice());
        println!("SPEECH_MATCHED_DISK_EXACT_DECODED_PCM");
    }
    positive::amy(&mut client, chosen, leaf, phase).await?;
    if phase == 1 {
        positive::cancellation(&mut client, chosen).await?;
    }
    let mut wrong = row(base + 2);
    wrong.catalog = Uuid::from_u128(0x12345);
    assert!(
        client.refused_before_job(wrong).await?,
        "wrong catalog must never reach greeting"
    );
    println!("SPEECH_MATCHED_WRONG_CATALOG_REFUSED_BEFORE_JOB");
    let whole = prepare_on_air(
        Path::new(SOCKET),
        row(base + 2),
        MAIN,
        Speech {
            text: Zeroizing::new("The station is ready. This verifies a whole clip.".to_owned()),
            speed_percent: 100,
            level_db: 0,
            prewarm: false,
            literal: false,
            valid_from: None,
        },
        BUDGET,
    )
    .await?
    .expect("real prepared sealed response");
    assert_eq!(whole.rate, 16_000);
    let samples = whole.read()?;
    assert!(!samples.is_empty() && samples.len() <= 160_000);
    assert!(samples.iter().all(|sample| sample.is_finite()));
    assert!(samples.iter().any(|sample| sample.abs() > 0.001));
    drop(samples);
    let first = row(base + 2);
    let other = OnAirScope {
        port: Uuid::from_u128(0xf0552),
        ..first
    };
    let ports = [first, other];
    let voices = [confirmed(first, MAIN), confirmed(other, OTHER)];
    send_on_air_snapshot(&mut client.control, 3, &ports, &voices).await?;
    assert!(client.refused_model(first, OTHER).await?);
    assert!(client.refused_model(other, MAIN).await?);
    let offer = || Speech {
        text: Zeroizing::new("Ready for another port.".to_owned()),
        speed_percent: 100,
        level_db: 0,
        prewarm: false,
        literal: false,
        valid_from: None,
    };
    let second = prepare_on_air(Path::new(SOCKET), other, OTHER, offer(), BUDGET)
        .await?
        .expect("other port committed its model");
    assert_eq!(second.rate, 16_000);
    let samples = second.read()?;
    assert!(samples.iter().all(|sample| sample.is_finite()));
    assert!(samples.iter().any(|sample| sample.abs() > 0.001));
    drop(samples);
    println!("SPEECH_MATCHED_CROSS_PORT_MODEL_REFUSED_AND_OWN_PCM");
    send_on_air_snapshot(&mut client.control, 4, &ports, &voices[..1]).await?;
    assert!(client.refused_model(other, OTHER).await?);
    let retained = prepare_on_air(Path::new(SOCKET), first, MAIN, offer(), BUDGET)
        .await?
        .expect("unaffected port still produces PCM");
    assert_eq!(retained.rate, 16_000);
    assert!(retained.read()?.iter().any(|sample| sample.abs() > 0.001));
    println!("SPEECH_MATCHED_MODEL_REMOVAL_ISOLATED");
    cache_absent();
    println!("SPEECH_MATCHED_WHOLE_AMY_16000_AND_SCOPED_DISK");
    if phase == 1 {
        // Root fixture supervisor stops only this synthetic companion after this evidence.
        println!("SPEECH_MATCHED_CLIENT_HOLDS_LIVE_OLD_PEER");
        timeout(BUDGET, client.control.interrupted()).await?;
        timeout(BUDGET, async {
            loop {
                match client.control.channel() {
                    Err(refusal) if refusal.kind() == ErrorKind::PermissionDenied => break Ok(()),
                    Err(other) => break Err(other),
                    Ok(_) => sleep(Duration::from_millis(20)).await,
                }
            }
        })
        .await??;
        println!("SPEECH_MATCHED_OLD_PEER_RETIRED");
    }
    println!("SPEECH_MATCHED_FIXED_CLIENT_DONE phase={phase}");
    Ok(())
}

// Additional public-Amy and cache-only checks. Keep the original phase 1/2
// assertions, invocation retirement and cross-port restrictions intact.
mod positive {
    use super::*;
    use rptadv_media_storage::{Clip, DiskCache, MAX_RECORD_BYTES};
    use rustix::time::{ClockId, clock_gettime};
    use serde_json::json;
    use std::{env, os::unix::fs::MetadataExt, sync::Arc};

    const STATION: &str = "Station ready.";
    const CHANGED: &str = "Station available.";
    const MISS: &str = "An uncached phrase.";
    const ABSENT: &str = "/opt/trial/rpt-speech-matched/absent-voice.onnx";
    const HELPER: &str = "/opt/trial/rpt-speech-matched/absent-sherpa";
    const SHORT: Duration = Duration::from_secs(2);

    pub(super) fn request(text: &str, level_db: i32, prewarm: bool, literal: bool) -> Speech {
        Speech {
            text: Zeroizing::new(text.to_owned()),
            speed_percent: 100,
            level_db,
            prewarm,
            literal,
            valid_from: None,
        }
    }

    fn private(metadata: &fs::Metadata, mode: u32) {
        let uid = rustix::process::geteuid().as_raw();
        let gid = rustix::process::getegid().as_raw();
        assert_ne!(uid, 0);
        assert_ne!(gid, 0);
        assert_eq!(
            (metadata.uid(), metadata.gid(), metadata.mode() & 0o7777),
            (uid, gid, mode)
        );
    }

    fn no_entry(path: &Path) {
        assert_eq!(
            fs::symlink_metadata(path).unwrap_err().kind(),
            ErrorKind::NotFound
        );
    }

    fn record(leaf: &Path, key: [u8; 32]) -> io::Result<(u64, u64, Vec<u8>)> {
        let dir = fs::symlink_metadata(leaf)?;
        assert!(dir.is_dir());
        private(&dir, 0o700);
        let name: String = key.iter().map(|b| format!("{b:02x}")).collect();
        let path = leaf.join(format!("{name}.opus"));
        let metadata = fs::symlink_metadata(&path)?;
        assert!(metadata.is_file() && metadata.nlink() == 1);
        private(&metadata, 0o600);
        assert!((1..=MAX_RECORD_BYTES as u64).contains(&metadata.len()));
        let bytes = fs::read(path)?;
        assert_eq!(bytes.len() as u64, metadata.len());
        assert!(bytes.starts_with(b"OggS"));
        assert!(
            !bytes
                .windows(b"Station ready".len())
                .any(|chunk| chunk == b"Station ready")
        );
        Ok((metadata.dev(), metadata.ino(), bytes))
    }

    fn audible(samples: &[f32]) {
        assert!((1..=160_000).contains(&samples.len()));
        assert!(samples.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
        assert!(samples.iter().any(|s| *s > 0.001));
    }

    pub(super) async fn pcm(
        scope: OnAirScope,
        model: Uuid,
        speech: Speech,
        budget: Duration,
    ) -> io::Result<Zeroizing<Vec<f32>>> {
        let reply = prepare_on_air(Path::new(SOCKET), scope, model, speech, budget)
            .await?
            .expect("whole sealed PCM");
        assert_eq!(reply.rate, 16_000);
        let samples = reply.read()?;
        audible(&samples);
        Ok(samples)
    }

    // A whole literal occupies a normal job slot without warming the cache.
    // Both grant-bound cancellations must still succeed after the probe.
    async fn busy_upload(
        client: &mut Client,
        scope: OnAirScope,
        voice: &fs::File,
        sidecar: &fs::File,
    ) -> io::Result<()> {
        use rptadv_media_ipc::{SpeechProbeStatus, probe_speech_upload};

        let deadline = monotonic_ms() + BUDGET.as_millis() as u64;
        let mut jobs = Vec::new();
        for sentence in ["The station is ready. ", "The station is available. "] {
            let literal = request(&sentence.repeat(48), 0, false, true);
            jobs.push(start_job(client, scope, MAIN, literal, deadline).await?);
        }
        assert_ne!(jobs[0].2, jobs[1].2);

        for before in [true, false] {
            let ordinary = request(STATION, 0, false, false);
            let (mut witness, mut expected, _) =
                start_job(client, scope, MAIN, ordinary, deadline).await?;
            expected["status"] = json!("busy");
            assert_eq!(witness.channel()?.receive().await?, expected);
            if before {
                let status = probe_speech_upload(
                    Path::new(SOCKET),
                    voice.try_clone()?,
                    sidecar.try_clone()?,
                    BUDGET,
                )
                .await?;
                assert_eq!(status, SpeechProbeStatus::Unavailable);
            }
        }
        for (checked, _, job) in &mut jobs {
            checked.channel()?.send(&json!({"cancel":job})).await?;
        }
        for (mut checked, mut receipt, _) in jobs {
            receipt["status"] = json!("cancelled");
            assert_eq!(checked.channel()?.receive().await?, receipt);
            let closed = checked.channel()?.receive().await.unwrap_err();
            assert_eq!(closed.kind(), ErrorKind::UnexpectedEof);
            checked.channel()?;
        }
        client.control.channel()?;
        assert!(monotonic_ms() < deadline);
        println!("SPEECH_CHECKED_UPLOAD_BUSY_THEN_CANCELLED");
        Ok(())
    }

    // The same checked station submits one private administrative draft. Keep
    // the current control connection and its prewarmed selection live throughout.
    async fn upload_amy(client: &mut Client, scope: OnAirScope, leaf: &Path) -> io::Result<()> {
        use rptadv_media_ipc::{SpeechProbeStatus, probe_speech_upload};
        use std::os::unix::fs::OpenOptionsExt;

        fn stage(name: &str, target: &Path, size: u64) -> io::Result<fs::File> {
            let source = Path::new("/usr/share/rpt-advanced/voices/amy-low").join(name);
            let meta = fs::symlink_metadata(&source)?;
            assert!(meta.is_file() && meta.uid() == 0 && meta.mode() & 0o022 == 0);
            assert_eq!(meta.len(), size);
            let mut out = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(target)?;
            assert_eq!(io::copy(&mut fs::File::open(source)?, &mut out)?, size);
            drop(out);
            let file = fs::File::open(target)?;
            private(&file.metadata()?, 0o600);
            Ok(file)
        }

        let root = Path::new(PROBE_DIR);
        assert_eq!(
            env::var_os("RUNTIME_DIRECTORY").as_deref(),
            Some(root.as_os_str())
        );
        let dir = fs::symlink_metadata(root)?;
        assert!(dir.is_dir() && fs::read_dir(root)?.next().is_none());
        private(&dir, 0o700);
        let entries = || {
            fs::read_dir(leaf)?
                .map(|f| f.map(|item| item.file_name()))
                .collect::<io::Result<std::collections::BTreeSet<_>>>()
        };
        let before = entries()?;
        let model = root.join("voice.part.onnx");
        let config = root.join("voice.part.onnx.json");
        let final_config = root.join("voice.onnx.json");
        let voice = stage("amy-low.sherpa.onnx", &model, 63_104_657)?;
        let sidecar = stage("amy-low.sherpa.onnx.json", &config, 4_164)?;
        // Like the Product edit guard, finish linking before capturing the stamp.
        fs::hard_link(&config, &final_config)?;
        assert_eq!(sidecar.metadata()?.nlink(), 2);

        client.control.channel()?;
        timeout(BUDGET, busy_upload(client, scope, &voice, &sidecar)).await??;
        assert_eq!(before, entries()?);
        let receipt = probe_speech_upload(Path::new(SOCKET), voice, sidecar, BUDGET).await;
        for path in [model, config, final_config] {
            fs::remove_file(path)?;
        }
        assert_eq!(receipt?, SpeechProbeStatus::Valid);
        client.control.channel()?;
        assert_eq!(before, entries()?);
        assert!(fs::read_dir(root)?.next().is_none());
        println!("SPEECH_POSITIVE_CHECKED_UPLOAD_VALID");
        Ok(())
    }

    pub(super) async fn amy(
        client: &mut Client,
        scope: OnAirScope,
        leaf: &Path,
        phase: u64,
    ) -> io::Result<()> {
        assert!(env::var_os("RPTADV_SHERPA_WORKER").is_none());
        let disk = DiskCache::new(leaf.to_owned());
        let fingerprint = confirmed(scope, MAIN).fingerprint;
        let key = DiskCache::key(fingerprint, 100, STATION);
        let changed = DiskCache::key(fingerprint, 100, CHANGED);
        assert_ne!(key, changed);
        if phase == 1 {
            assert!(disk.get(key).is_none() && disk.get(changed).is_none());
            client.warm(scope, request(STATION, 0, true, false)).await?;
        }
        let original = record(leaf, key)?;
        let decoded = disk
            .get(key)
            .expect("valid persisted Station ready fragment");
        assert_eq!(decoded.rate, 16_000);
        audible(&decoded.samples);
        let samples = pcm(scope, MAIN, request(STATION, 0, false, false), BUDGET).await?;
        if phase == 1 {
            // A fresh prewarm holds the original PCM. The immutable Opus record
            // reconstructs different samples, which phase 2 must match exactly.
            assert!(samples.as_slice() != decoded.samples.as_slice());
            upload_amy(client, scope, leaf).await?;
            let lower = pcm(scope, MAIN, request(STATION, -6, false, false), BUDGET).await?;
            assert_eq!(samples.len(), lower.len());
            let gain = 10.0_f32.powf(-6.0 / 20.0);
            let peak = |s: &[f32]| s.iter().copied().fold(0.0_f32, f32::max);
            assert!((peak(&lower) / peak(&samples) - gain).abs() < 1e-5);
            assert!(
                samples
                    .iter()
                    .zip(lower.iter())
                    .all(|(a, b)| (*a * gain - *b).abs() < 1e-5)
            );
            println!("SPEECH_POSITIVE_AMY_WARM_GAIN");
            let _literal = pcm(scope, MAIN, request(STATION, 0, false, true), BUDGET).await?;
            println!("SPEECH_POSITIVE_LITERAL_WHOLE");
            client.warm(scope, request(CHANGED, 0, true, false)).await?;
        } else {
            assert!(samples.as_slice() == decoded.samples.as_slice());
            println!("SPEECH_POSITIVE_RESTART_EXACT_STATION");
        }
        let changed_record = record(leaf, changed)?;
        let next = disk
            .get(changed)
            .expect("changed wording has a separate record");
        assert_eq!(next.rate, 16_000);
        audible(&next.samples);
        assert!(next.samples.as_slice() != decoded.samples.as_slice());
        if phase == 2 {
            let reopened = pcm(scope, MAIN, request(CHANGED, 0, false, false), BUDGET).await?;
            assert!(reopened.as_slice() == next.samples.as_slice());
            println!("SPEECH_POSITIVE_RESTART_EXACT_CHANGED");
        }
        assert!(record(leaf, key)? == original);
        assert!(record(leaf, changed)? == changed_record);
        client.control.channel()?;
        Ok(())
    }

    pub(super) fn monotonic_ms() -> u64 {
        let now = clock_gettime(ClockId::Monotonic);
        now.tv_sec as u64 * 1_000 + now.tv_nsec as u64 / 1_000_000
    }

    // Inspect exact terminal status on an authenticated job. The higher-level
    // client deliberately maps "busy" and "unavailable" to the same error.
    async fn start_job(
        client: &Client,
        scope: OnAirScope,
        model: Uuid,
        speech: Speech,
        deadline: u64,
    ) -> io::Result<(CheckedSpeechChannel, serde_json::Value, Uuid)> {
        let stream = UnixStream::connect(SOCKET).await?;
        let mut checked =
            CheckedSpeechChannel::negotiate(stream, LocalSpeechRole::Controller).await?;
        assert_eq!(checked.invocation(), client.control.invocation());
        SpeechConnection::OnAir { scope, model }
            .send(&mut checked)
            .await?;
        let greeting = checked.channel()?.receive().await?;
        let worker: Uuid = serde_json::from_value(greeting["worker"].clone())?;
        assert!(!worker.is_nil() && greeting == json!({ "worker": worker }));
        let job = Uuid::new_v4();
        let grant = json!({
            "worker": worker, "station": scope.port, "catalog": scope.catalog,
            "job": job, "deadline_ms": deadline,
        });
        let mut offer = grant.clone();
        offer["source"] = json!({ "speech": speech });
        checked.channel()?.send(&offer).await?;
        Ok((checked, grant, job))
    }

    async fn expect_unavailable(
        client: &mut Client,
        scope: OnAirScope,
        model: Uuid,
    ) -> io::Result<()> {
        timeout(SHORT, async {
            let deadline = monotonic_ms() + 2_000;
            let offer = request(MISS, 0, false, false);
            let (mut checked, mut expected, _) =
                start_job(client, scope, model, offer, deadline).await?;
            expected["status"] = json!("unavailable");
            let receipt = checked.channel()?.receive().await?;
            checked.channel()?;
            client.control.channel()?;
            assert!(monotonic_ms() < deadline && receipt == expected);
            Ok::<(), io::Error>(())
        })
        .await?
    }

    pub(super) async fn cancellation(client: &mut Client, scope: OnAirScope) -> io::Result<()> {
        for (matching, phrase) in [(true, "Ready. "), (false, "Another request. ")] {
            timeout(BUDGET, async {
                let deadline = monotonic_ms() + BUDGET.as_millis() as u64;
                let offer = request(&phrase.repeat(1_000), 0, false, false);
                let (mut checked, mut receipt, job) =
                    start_job(client, scope, MAIN, offer, deadline).await?;
                let cancel = if matching { job } else { Uuid::new_v4() };
                assert_eq!(cancel == job, matching);
                checked.channel()?.send(&json!({"cancel":cancel})).await?;
                if matching {
                    receipt["status"] = json!("cancelled");
                    assert_eq!(checked.channel()?.receive().await?, receipt);
                }
                let closed = checked
                    .channel()?
                    .receive()
                    .await
                    .expect_err("terminal must close the job");
                assert_eq!(closed.kind(), ErrorKind::UnexpectedEof);
                // Neither a crashed companion nor an expired job counts.
                checked.channel()?;
                client.control.channel()?;
                assert!(monotonic_ms() < deadline);
                Ok::<(), io::Error>(())
            })
            .await??;
        }
        println!("SPEECH_MATCHED_CANCEL_AND_WRONG_JOB_CLOSED");
        Ok(())
    }

    // Separate fresh guest only. The fixture seeds one historical record
    // before sending any descriptor. From grant onwards the companion alone
    // owns write access through this test control session.
    pub(super) async fn absent(leaf: &Path, current: &str) -> io::Result<()> {
        assert_eq!(env::var("RPTADV_SHERPA_WORKER").unwrap(), HELPER);
        let parent = leaf.parent().unwrap();
        assert_eq!(
            env::var_os("STATE_DIRECTORY").as_deref(),
            Some(parent.as_os_str())
        );
        let state = fs::symlink_metadata(parent)?;
        assert!(state.is_dir());
        private(&state, 0o700);
        for path in [Path::new(ABSENT), Path::new(HELPER), leaf] {
            no_entry(path);
        }
        let scope = row(5);
        let voice = OnAirVoice {
            port: scope.port,
            model: MAIN,
            selector: Path::new(ABSENT).to_owned(),
            fingerprint: DiskCache::voice_key(Path::new(ABSENT)),
        };
        let key = DiskCache::key(voice.fingerprint, 100, STATION);
        let missing = DiskCache::key(voice.fingerprint, 100, MISS);
        let disk = DiskCache::new(leaf.to_owned());
        let samples: Vec<f32> = (0..320)
            .map(|i| 0.25 * (i as f32 * std::f32::consts::TAU / 32.0).sin())
            .collect();
        disk.store(
            key,
            &Clip {
                rate: 16_000,
                samples: Arc::new(Zeroizing::new(samples)),
            },
        );
        let original = record(leaf, key)?;
        let expected = disk.get(key).expect("valid seeded RPTOGG02 record");
        assert_eq!(expected.rate, 16_000);
        audible(&expected.samples);
        assert!(disk.get(missing).is_none());
        let mut client = Client {
            control: connect_disk_speech_control(Path::new(SOCKET), BUDGET, leaf).await?,
        };
        assert_eq!(invocation_hex(client.control.invocation()), current);
        cache_absent();
        assert!(client.refused_before_job(scope).await?);
        send_on_air_snapshot(&mut client.control, 1, &[scope], &[voice]).await?;
        let hit = pcm(scope, MAIN, request(STATION, 0, false, false), SHORT).await?;
        assert!(hit.as_slice() == expected.samples.as_slice());
        assert!(record(leaf, key)? == original);
        println!("SPEECH_POSITIVE_ABSENT_EXACT_HIT");
        expect_unavailable(&mut client, scope, MAIN).await?;
        println!("SPEECH_POSITIVE_ABSENT_EXACT_UNAVAILABLE");
        let again = pcm(scope, MAIN, request(STATION, 0, false, false), SHORT).await?;
        assert!(again.as_slice() == expected.samples.as_slice());
        client.control.channel()?;
        assert!(record(leaf, key)? == original && disk.get(missing).is_none());
        no_entry(Path::new(ABSENT));
        no_entry(Path::new(HELPER));
        cache_absent();
        println!("SPEECH_POSITIVE_ABSENT_HIT_AFTER_MISS");
        Ok(())
    }
}

// A disposable fixture only. No proxy code or service override ships.
mod memory {
    use super::positive::{monotonic_ms, pcm, request};
    use super::*;
    use rptadv_media_ipc::connect_speech_control;
    use std::{
        env,
        io::{BufRead, Read, Write},
        process::{Command, Stdio},
    };

    const CLIENT: &str = "/opt/trial/rpt-speech-matched/client";
    const SHERPA: &str = "/usr/lib/x86_64-linux-gnu/rpt_advanced/sherpa/sherpa-speech";
    const AMY: &str = "/usr/share/rpt-advanced/voices/amy-low/amy-low.sherpa.onnx";
    const RUNTIME: &str = "/run/rpt-advanced-speech";
    const WARM: &str = "Station ready.";
    const INTERRUPT: &str = "The weather report is ready for the morning broadcast.";
    const WITHDRAW: &str = "The station report is ready for the evening broadcast.";

    pub(super) fn proxy_role() -> bool {
        env::var("RPTADV_SHERPA_WORKER").is_ok_and(|arg| arg == CLIENT)
            && env::var("RUNTIME_DIRECTORY").is_ok_and(|dir| dir == RUNTIME)
    }

    fn memory_role(directory: &str) {
        assert_ne!(rustix::process::geteuid().as_raw(), 0);
        assert_eq!(env::var("RPTADV_SHERPA_WORKER").unwrap(), CLIENT);
        assert_eq!(env::var("RUNTIME_DIRECTORY").unwrap(), directory);
        assert!(env::var_os("STATE_DIRECTORY").is_none());
        assert_eq!(env::current_exe().unwrap(), Path::new(CLIENT));
    }

    fn proof(name: &str, child: u32, count: u32) -> io::Result<()> {
        let invocation = env::var("INVOCATION_ID").unwrap();
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(Path::new(RUNTIME).join(name))?;
        writeln!(file, "{invocation} {} {child} {count}", std::process::id())
    }

    fn word(input: &mut impl Read) -> io::Result<u32> {
        let mut bytes = [0; 4];
        input.read_exact(&mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }

    // This helper forwards the exact signed Sherpa request and response.
    // For one fixed literal per invocation, retain a second audible span and
    // withhold EOF. Successful completion before intervention is impossible.
    pub(super) fn proxy() -> io::Result<()> {
        memory_role(RUNTIME);
        let phase = fs::read_to_string(PHASE)?;
        let mut fields = phase.split_whitespace();
        let number = fields.next().unwrap();
        assert!(matches!(number, "4" | "5"));
        let invocation = env::var("INVOCATION_ID").unwrap();
        assert_eq!(fields.next(), Some(invocation.as_str()));
        let mut engine = Command::new(SHERPA)
            .env_remove("RPTADV_SHERPA_WORKER")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut requests = engine.stdin.take().unwrap();
        let mut responses = engine.stdout.take().unwrap();
        let mut input = io::stdin().lock();
        let mut output = io::stdout().lock();
        loop {
            let mut line = Zeroizing::new(Vec::new());
            let bytes = (&mut input).take(4097).read_until(b'\n', &mut line)?;
            if bytes == 0 {
                break;
            }
            assert!(bytes <= 4096 && line.ends_with(b"\n"));
            let job: serde_json::Value = serde_json::from_slice(&line)?;
            assert_eq!(job["model"], AMY);
            assert_eq!(job["speed"], 100);
            let text = job["text"].as_str().unwrap();
            let withdraw = number == "5" && text == WITHDRAW;
            assert!(matches!(text, WARM | INTERRUPT) || withdraw);
            if text == WARM {
                // A second synthesis attempt on the same invocation fails,
                // including if a different helper process attempts it.
                proof("warm.proof", engine.id(), 0)?;
            }
            let gate = withdraw || (number == "4" && text == INTERRUPT);
            requests.write_all(&line)?;
            requests.flush()?;
            let rate = word(&mut responses)?;
            assert_eq!(rate, 16_000);
            let mut prefix = Zeroizing::new(rate.to_le_bytes().to_vec());
            let mut heard = false;
            let mut total = 0;
            loop {
                let count = word(&mut responses)?;
                if count == 0 {
                    assert!(!gate && heard);
                    output.write_all(&0_u32.to_le_bytes())?;
                    output.flush()?;
                    break;
                }
                assert!(count <= 1024);
                total += count;
                assert!(total <= 160_000);
                let mut block = Zeroizing::new(vec![0u8; count as usize * 4]);
                responses.read_exact(&mut block)?;
                let mut audible = false;
                for sample in block.chunks_exact(4) {
                    let sample = f32::from_le_bytes(sample.try_into().unwrap());
                    assert!(sample.is_finite() && sample.abs() <= 1.0);
                    audible |= sample.abs() > 0.001;
                }
                if gate && heard && audible {
                    if withdraw {
                        // Exact number forwarded before the held span, including silence.
                        proof("lease.proof", engine.id(), total - count)?;
                    } else {
                        proof("held.proof", engine.id(), count)?;
                    }
                    output.write_all(&prefix)?;
                    output.flush()?;
                    // An unattended fixture fails closed. No completion or
                    // extra frame can be emitted while the guest waits.
                    std::thread::sleep(BUDGET);
                    return Err(ErrorKind::TimedOut.into());
                }
                heard |= audible;
                prefix.extend_from_slice(&count.to_le_bytes());
                prefix.extend_from_slice(&block);
                if !gate {
                    output.write_all(&prefix)?;
                    output.flush()?;
                    prefix.clear();
                }
            }
        }
        drop(requests);
        assert!(engine.wait()?.success());
        Ok(())
    }

    fn no_disk(held: Option<&str>) -> io::Result<()> {
        memory_role(PROBE_DIR);
        assert!(fs::read_dir(PROBE_DIR)?.next().is_none());
        let mut names = Vec::new();
        for entry in fs::read_dir(RUNTIME)? {
            names.push(entry?.file_name().into_string().unwrap());
        }
        names.sort();
        if let Some(name) = held {
            assert_eq!(names, [name, "prepare.sock", "warm.proof"]);
        } else {
            assert_eq!(names, ["prepare.sock", "warm.proof"]);
        }
        assert_eq!(
            fs::symlink_metadata("/var/lib/rpt-speech-proof")
                .unwrap_err()
                .kind(),
            ErrorKind::NotFound
        );
        Ok(())
    }

    async fn select(
        current: &str,
        old: OnAirScope,
        row: OnAirScope,
        model: Uuid,
    ) -> io::Result<Client> {
        let mut client = Client {
            control: connect_speech_control(Path::new(SOCKET), BUDGET).await?,
        };
        assert_eq!(invocation_hex(client.control.invocation()), current);
        cache_absent();
        assert!(client.refused_before_job(old).await?);
        if row != old {
            assert!(client.refused_model(row, model).await?);
        }
        send_on_air_snapshot(&mut client.control, 1, &[row], &[confirmed(row, model)]).await?;
        if row != old {
            assert!(client.refused_before_job(old).await?);
            assert!(client.refused_model(row, MAIN).await?);
        }
        let warm = prepare_on_air(
            Path::new(SOCKET),
            row,
            model,
            request(WARM, 0, true, false),
            BUDGET,
        )
        .await?;
        assert!(warm.is_none());
        let _samples = pcm(row, model, request(WARM, 0, false, false), BUDGET).await?;
        client.control.channel()?;
        no_disk(None)?;
        println!("SPEECH_MEMORY_WARM_HIT_NO_DISK");
        Ok(client)
    }

    async fn wait_for_replacement(previous: &str) -> io::Result<String> {
        timeout(BUDGET, async {
            loop {
                let line = fs::read_to_string(PHASE)?;
                let fields: Vec<_> = line.split_whitespace().collect();
                assert_eq!(fields.len(), 3);
                if fields[0] == "5" {
                    assert_eq!(fields[2], previous);
                    assert_ne!(fields[1], previous);
                    return Ok::<String, io::Error>(fields[1].to_owned());
                }
                assert_eq!(fields, ["4", previous, "-"]);
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await?
    }

    // Keep both peers alive. Only the acknowledged replacement can retire the job.
    async fn withdraw(
        client: &mut Client,
        scope: OnAirScope,
        current: &str,
        previous: &str,
    ) -> io::Result<()> {
        let until = monotonic_ms() + BUDGET.as_millis() as u64;
        let mut clip = prepare_on_air_stream(
            Path::new(SOCKET),
            scope,
            OTHER,
            request(WITHDRAW, 0, false, true),
            BUDGET,
        )
        .await?;
        assert_eq!(clip.rate(), 16_000);
        no_disk(Some("lease.proof"))?;
        let proof = fs::read_to_string(Path::new(RUNTIME).join("lease.proof"))?;
        let fields: Vec<_> = proof.split_whitespace().collect();
        assert_eq!(fields.len(), 4);
        assert_eq!(fields[0], current);
        let prefix = fields[3].parse::<usize>().unwrap();
        assert!((1..=160_000).contains(&prefix));
        let mut chunk = [0.; PCM_CHUNK];
        let mut heard = false;
        let mut received = 0;
        while received < prefix {
            let count = clip.read(&mut chunk).await?.expect("prefix truncated");
            heard |= chunk[..count].iter().any(|s| s.abs() > 0.001);
            received += count;
        }
        assert!(heard && received == prefix);
        println!("SPEECH_MEMORY_LIVE_SCOPE_HELD");
        // PID 1's supervisor checks the real helper and both services before ACK.
        let held = format!("5 {current} {previous}\n");
        let verified = format!("6 {current} {previous}\n");
        loop {
            let phase = fs::read_to_string(PHASE)?;
            if phase == verified {
                break;
            }
            assert_eq!(phase, held);
            sleep(Duration::from_millis(20)).await;
        }
        // Require a pending read before replacement. Resume this same read,
        // since dropping a partially consumed frame invalidates the stream.
        let terminal = clip.read(&mut chunk);
        tokio::pin!(terminal);
        tokio::select! {
            biased;
            _ = &mut terminal => panic!("stream ended or advanced before withdrawal"),
            _ = std::future::ready(()) => {}
        }
        let next = row(8);
        send_on_air_snapshot(&mut client.control, 2, &[next], &[confirmed(next, OTHER)]).await?;
        let error = terminal.await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UnexpectedEof);
        assert!(monotonic_ms() < until);
        assert!(client.refused_model(scope, OTHER).await?);
        let _samples = pcm(next, OTHER, request(WARM, 0, false, false), BUDGET).await?;
        client.control.channel()?;
        no_disk(Some("lease.proof"))?;
        println!("SPEECH_MEMORY_LIVE_SCOPE_RETIRED");
        Ok(())
    }

    pub(super) async fn interruption(current: &str) -> io::Result<()> {
        memory_role(PROBE_DIR);
        let old = row(6);
        let mut original = select(current, old, old, MAIN).await?;
        let mut chunk = [0.; PCM_CHUNK];
        let until = monotonic_ms() + BUDGET.as_millis() as u64;
        let mut clip = original
            .literal(old, request(INTERRUPT, 0, false, true))
            .await?;
        assert_eq!(clip.rate(), 16_000);
        let mut received = 0;
        loop {
            let count = clip
                .read(&mut chunk)
                .await?
                .expect("live audible prefix before kill");
            received += count;
            assert!(received <= 160_000);
            if chunk[..count].iter().any(|sample| sample.abs() > 0.001) {
                break;
            }
        }
        no_disk(Some("held.proof"))?;
        original.control.channel()?;
        assert!(monotonic_ms() < until);
        println!("SPEECH_MEMORY_CHECKED_AUDIBLE_PREFIX_HELD");
        timeout(BUDGET, original.control.interrupted()).await?;
        timeout(BUDGET, async {
            loop {
                match original.control.channel() {
                    Err(error) if error.kind() == ErrorKind::PermissionDenied => break Ok(()),
                    Err(error) => break Err(error),
                    Ok(_) => sleep(Duration::from_millis(10)).await,
                }
            }
        })
        .await??;
        // Read after the verified pidfd retirement. Neither a deadline,
        // ordinary EOF, a provider failure nor buffered PCM is a pass.
        let failure = clip.read(&mut chunk).await.unwrap_err();
        assert_eq!(failure.kind(), ErrorKind::PermissionDenied);
        assert!(monotonic_ms() < until);
        println!("SPEECH_MEMORY_LIVE_JOB_PEER_LOST");
        let next = wait_for_replacement(current).await?;
        let fresh = row(7);
        let mut client = select(&next, old, fresh, OTHER).await?;
        assert!(
            matches!(original.control.channel(), Err(e) if e.kind() == ErrorKind::PermissionDenied)
        );
        assert!(clip.read(&mut chunk).await.is_err());
        println!("SPEECH_MEMORY_PRIOR_GRANT_RETIRED");
        let mut recovery = prepare_on_air_stream(
            Path::new(SOCKET),
            fresh,
            OTHER,
            request(INTERRUPT, 0, false, true),
            BUDGET,
        )
        .await?;
        assert_eq!(recovery.rate(), 16_000);
        let mut completed = 0;
        let mut audible_tail = false;
        while let Some(count) = recovery.read(&mut chunk).await? {
            for &sample in &chunk[..count] {
                audible_tail |= completed >= received && sample.abs() > 0.001;
                completed += 1;
            }
            assert!(completed <= 160_000);
        }
        assert!(completed > received && audible_tail);
        assert!(recovery.read(&mut chunk).await.is_err());
        client.control.channel()?;
        no_disk(None)?;
        println!("SPEECH_MEMORY_FRESH_GRANT_FULL_LITERAL");
        timeout(BUDGET, withdraw(&mut client, fresh, &next, current)).await??;
        Ok(())
    }
}
