//! Administrative model verification on one checked controller/companion connection.
//! The probe cannot grant playback, choose a voice, or modify the active snapshot.
use crate::{
    Channel, CheckedSpeechChannel, SpeechConnection, monotonic_ms,
    reference::{receive_one, require_readonly_file, send},
    require,
    speech_route::open_checked,
};
use serde::{Deserialize, Serialize};
use std::{fs::File, io, os::unix::fs::MetadataExt, path::Path, time::Duration};
use tokio::time::timeout;
use uuid::Uuid;

const MODEL: u8 = b'M';
const CONFIG: u8 = b'C';
// Existing provider open (30s) and first read (15s). Neither stage may borrow
// time from the other. Setup and transfer add no grace to this outer ceiling.
const WINDOW: Duration = Duration::from_secs(45);

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Stamp {
    device: u64,
    inode: u64,
    bytes: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl Stamp {
    fn read(file: &File) -> io::Result<Self> {
        require_readonly_file(file)?;
        Self::for_owner(&file.metadata()?, rustix::process::geteuid().as_raw())
    }

    fn for_owner(stat: &std::fs::Metadata, uid: u32) -> io::Result<Self> {
        // Product's two sidecar names are hard links to one protected inode.
        require(stat.uid() == uid && stat.mode() & 0o7777 == 0o600)?;
        Ok(Self {
            device: stat.dev(),
            inode: stat.ino(),
            bytes: stat.len(),
            modified: (stat.mtime(), stat.mtime_nsec()),
            changed: (stat.ctime(), stat.ctime_nsec()),
        })
    }
}

/// One fresh, bounded check of exactly the staged model and its JSON sidecar.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SpeechProbe {
    job: Uuid,
    deadline_ms: u64,
    model: Stamp,
    config: Stamp,
}

/// Administrative result only. No audio, arbitrary text or cache references.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeechProbeStatus {
    /// The exact trial voice produced a nonempty sample.
    Valid,
    /// The provider rejected the trial.
    Invalid,
    /// Resource or provider availability prevented a trial.
    Unavailable,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    probe: SpeechProbe,
    status: SpeechProbeStatus,
}

impl SpeechProbe {
    fn capture(model: &File, config: &File, budget: Duration) -> io::Result<Self> {
        require((Duration::from_millis(1)..=WINDOW).contains(&budget))?;
        let probe = Self {
            job: Uuid::new_v4(),
            deadline_ms: monotonic_ms() + budget.as_millis() as u64,
            model: Stamp::read(model)?,
            config: Stamp::read(config)?,
        };
        probe.remaining()?;
        Ok(probe)
    }

    /// Return the remaining part of the original 45-second maximum envelope.
    /// Apply the existing 30-second open and 15-second first-read limits as well.
    pub fn remaining(self) -> io::Result<Duration> {
        let left = crate::remaining(self.deadline_ms)?;
        require(!self.job.is_nil() && left <= WINDOW)?;
        require((1..=256 * 1024 * 1024).contains(&self.model.bytes))?;
        require((1..=1024 * 1024).contains(&self.config.bytes))?;
        require((self.model.device, self.model.inode) != (self.config.device, self.config.inode))?;
        Ok(left)
    }

    /// Exact (model, sidecar) bounds for offset reads after successful receive.
    pub fn lengths(self) -> (u64, u64) {
        (self.model.bytes, self.config.bytes)
    }

    /// Recheck after copying the bounded pair with offset reads. Read-only access
    /// pins identity but does not prevent a writer changing an underlying file.
    pub fn verify_pair(self, model: &File, config: &File) -> io::Result<()> {
        require(Stamp::read(model)? == self.model)?;
        require(Stamp::read(config)? == self.config)?;
        self.remaining()?;
        Ok(())
    }

    async fn receive_pair(self, channel: &mut Channel) -> io::Result<(File, File)> {
        let model = receive_one(channel, MODEL).await?;
        let config = receive_one(channel, CONFIG).await?;
        self.verify_pair(&model, &config)?;
        Ok((model, config))
    }

    /// Receive the original readable descriptors only after paired service proof.
    /// The caller also applies the companion's normal setup exchange limit.
    pub async fn receive(self, checked: &mut CheckedSpeechChannel) -> io::Result<(File, File)> {
        let pair = timeout(self.remaining()?, self.receive_pair(checked.channel()?)).await??;
        checked.require_live()?;
        Ok(pair)
    }

    /// Return a status on this same live connection after the fixed sample check.
    pub async fn reply(
        self,
        checked: &mut CheckedSpeechChannel,
        status: SpeechProbeStatus,
    ) -> io::Result<()> {
        let result = Receipt {
            probe: self,
            status,
        };
        timeout(self.remaining()?, checked.channel()?.send(&result)).await??;
        checked.require_live()
    }

    fn accept(self, frame: &[u8]) -> io::Result<SpeechProbeStatus> {
        let receipt: Receipt = serde_json::from_slice(frame)?;
        require(receipt.probe == self)?;
        self.remaining()?;
        Ok(receipt.status)
    }
}

/// Ask the paired companion to validate a managed draft independently of any
/// active station. Dropping the future closes its channel. The store owner
/// must revalidate the original draft under its edit guard before committing.
pub async fn probe_speech_upload(
    socket: &Path,
    model: File,
    config: File,
    budget: Duration,
) -> io::Result<SpeechProbeStatus> {
    let probe = SpeechProbe::capture(&model, &config, budget)?;
    timeout(probe.remaining()?, async {
        let mut checked = open_checked(socket, SpeechConnection::ValidateUpload { probe }).await?;
        probe.verify_pair(&model, &config)?;
        send(checked.channel()?, MODEL, model).await?;
        send(checked.channel()?, CONFIG, config).await?;
        probe.accept(&checked.scope_frame().await?)
    })
    .await?
}

#[cfg(test)]
#[path = "speech_probe_tests.rs"]
mod tests;
