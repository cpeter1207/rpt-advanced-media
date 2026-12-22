//! Fixed-name, uncached trial of a staged voice in the speech unit's private tmp.
use super::{CheckedSpeechChannel, EXCHANGE, MediaError, STOP, Worker, retire};
use rptadv_media_ipc::{SpeechProbe, SpeechProbeStatus};
use std::{
    fs::{self, File},
    io::{self, ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::{
    task::spawn_blocking,
    time::{sleep, timeout},
};
use uuid::Uuid;
use zeroize::Zeroizing;

const MODEL: &str = "voice.part.onnx";
const CONFIG: &str = "voice.part.onnx.json";

// The provider opens both adjacent files in its own child. The staged basename
// disables the installed-voice fallback. Neither name is supplied by the peer.
struct Draft(PathBuf);

impl Draft {
    fn new() -> io::Result<Self> {
        let path = std::env::temp_dir().join(format!("rpt-voice-{}", Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }

    fn copy(
        &self,
        leaf: &str,
        source: &File,
        size: u64,
        cancelled: &impl Fn() -> bool,
    ) -> io::Result<()> {
        let mut out = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(self.0.join(leaf))?;
        let mut buf = Zeroizing::new(vec![0; 64 * 1024]);
        let mut offset = 0;
        while offset < size {
            if cancelled() {
                return Err(ErrorKind::Interrupted.into());
            }
            let n = (size - offset).min(buf.len() as u64) as usize;
            source.read_exact_at(&mut buf[..n], offset)?;
            out.write_all(&buf[..n])?;
            offset += n as u64;
        }
        Ok(())
    }
}

impl Drop for Draft {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0.join(MODEL));
        let _ = fs::remove_file(self.0.join(CONFIG));
        let _ = fs::remove_dir(&self.0);
    }
}

fn status(result: Result<(), MediaError>) -> SpeechProbeStatus {
    match result {
        Ok(()) => SpeechProbeStatus::Valid,
        // The adapter reports unsupported trial models as Unavailable.
        Err(MediaError::InvalidRequest | MediaError::InvalidOutput | MediaError::Unavailable) => {
            SpeechProbeStatus::Invalid
        }
        Err(_) => SpeechProbeStatus::Unavailable,
    }
}

// The trial owns its draft until retirement. Keep the slot occupied while
// waiting for cleanup, even when the peer has already gone away.
#[derive(Default)]
struct TrialCancellation(AtomicBool);

impl TrialCancellation {
    fn check(&self) -> io::Result<()> {
        if self.0.load(Ordering::Acquire) || STOP.load(Ordering::Acquire) {
            Err(ErrorKind::Interrupted.into())
        } else {
            Ok(())
        }
    }

    async fn finish(
        &self,
        task: tokio::task::JoinHandle<io::Result<SpeechProbeStatus>>,
        outcome: Result<SpeechProbeStatus, ErrorKind>,
    ) -> io::Result<SpeechProbeStatus> {
        match outcome {
            Ok(status) => Ok(status),
            Err(error) => {
                self.0.store(true, Ordering::Release);
                retire(task).await;
                Err(error.into())
            }
        }
    }
}

impl Worker {
    pub(super) async fn probe_upload(
        &self,
        mut checked: CheckedSpeechChannel,
        probe: SpeechProbe,
    ) -> io::Result<()> {
        let (model, config) = timeout(EXCHANGE, probe.receive(&mut checked)).await??;
        let Ok(_permit) = self.jobs.try_acquire() else {
            return timeout(
                EXCHANGE,
                probe.reply(&mut checked, SpeechProbeStatus::Unavailable),
            )
            .await?;
        };
        let budget = probe.remaining()?;
        let cancelled = Arc::new(TrialCancellation::default());
        let signal = Arc::clone(&cancelled);
        let owner = Arc::clone(&self.owner);
        let mut task = spawn_blocking(move || -> io::Result<SpeechProbeStatus> {
            let stopped = || signal.check().and_then(|()| probe.remaining()).is_err();
            let draft = Draft::new()?;
            let (model_len, config_len) = probe.lengths();
            draft.copy(MODEL, &model, model_len, &stopped)?;
            draft.copy(CONFIG, &config, config_len, &stopped)?;
            probe.verify_pair(&model, &config)?;
            let result = owner.probe_staged(&draft.0.join(MODEL), &stopped);
            probe.verify_pair(&model, &config)?;
            Ok(status(result))
        });
        let outcome = tokio::select! {
            biased;
            _ = checked.interrupted() => Err(ErrorKind::Interrupted),
            _ = sleep(budget) => Err(ErrorKind::TimedOut),
            result = &mut task => Ok(result??),
        };
        let status = cancelled.finish(task, outcome).await?;
        timeout(EXCHANGE, probe.reply(&mut checked, status)).await?
    }
}

#[cfg(test)]
#[path = "voice_probe_tests.rs"]
mod tests;

#[cfg(test)]
mod cancellation_tests {
    use super::*;

    #[tokio::test]
    async fn retired_trial_removes_its_draft_before_returning_the_original_error() {
        for reason in [ErrorKind::Interrupted, ErrorKind::TimedOut] {
            let draft = Draft::new().unwrap();
            let directory = draft.0.clone();
            let cancel = Arc::new(TrialCancellation::default());
            let signal = Arc::clone(&cancel);
            signal.check().unwrap();
            let (observed, mut receipt) = tokio::sync::oneshot::channel();
            // On this current-thread runtime the queued task cannot start
            // until cancellation yields to wait for its retirement.
            let task = tokio::spawn(async move {
                observed.send(signal.check().unwrap_err().kind()).unwrap();
                drop(draft);
                Err(ErrorKind::Interrupted.into())
            });
            let error = cancel.finish(task, Err(reason)).await.unwrap_err();
            assert_eq!(error.kind(), reason);
            assert_eq!(receipt.try_recv().unwrap(), ErrorKind::Interrupted);
            assert!(!directory.try_exists().unwrap());
        }
    }

    #[test]
    fn service_shutdown_stops_trial() {
        // The process-wide stop flag must never be reset in a running worker.
        const CHILD: &str = "RPTADV_TEST_UPLOAD_SHUTDOWN";
        if std::env::var_os(CHILD).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .env(CHILD, "1")
                .args([
                    "--exact",
                    "voice_probe::cancellation_tests::service_shutdown_stops_trial",
                ])
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let cancel = TrialCancellation::default();
        cancel.check().unwrap();
        crate::stop(nix::libc::SIGTERM);
        assert_eq!(cancel.check().unwrap_err().kind(), ErrorKind::Interrupted);
    }
}
