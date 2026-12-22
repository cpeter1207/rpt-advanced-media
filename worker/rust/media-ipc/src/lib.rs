//! The station holds a fresh authenticated stream for exactly one job.
//! Close the stream to revoke unfinished work. All operations are off-thread.
use rustix::time::{ClockId, clock_gettime};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    fs::File,
    io::{self, ErrorKind},
    path::Path,
    time::Duration,
};
use tokio::{net::UnixStream, time::timeout};
use uuid::Uuid;
use zeroize::Zeroizing;

mod reference;
#[cfg(all(target_os = "linux", feature = "speech-peer"))]
mod speech_cache;
#[cfg(all(target_os = "linux", feature = "speech-peer"))]
pub use speech_cache::connect_disk_speech_control;
#[cfg(all(target_os = "linux", feature = "speech-peer"))]
mod speech_peer;
#[cfg(all(target_os = "linux", feature = "speech-peer"))]
mod speech_probe;
#[cfg(all(target_os = "linux", feature = "speech-peer"))]
mod speech_route;
#[cfg(all(target_os = "linux", feature = "speech-peer"))]
mod speech_scope;
#[cfg(all(target_os = "linux", feature = "speech-peer"))]
pub use speech_peer::{CheckedSpeechChannel, LocalSpeechRole};
#[cfg(all(target_os = "linux", feature = "speech-peer"))]
pub use speech_probe::{SpeechProbe, SpeechProbeStatus, probe_speech_upload};
#[cfg(all(target_os = "linux", feature = "speech-peer"))]
pub use speech_route::{
    SpeechConnection, admit_on_air_speech, connect_speech_control, prepare_on_air,
    prepare_on_air_stream,
};
#[cfg(all(target_os = "linux", feature = "speech-peer"))]
pub use speech_scope::{
    OnAirScope, OnAirVoice, SelectedVoiceBinding, SpeechScopeLease, SpeechScopes,
    send_on_air_snapshot,
};
mod stream;
pub use reference::{Audio, MAX_DURATION_SECONDS};
use reference::{bounds, receive, receive_one, require_readonly_file, seal, send};
pub use stream::{PCM_CHUNK, PcmReader, PcmWriter, prepare_stream};

/// The IPC crate bounds the entire JSON frame, including escaped speech text.
pub type Channel = rptadv_station_ipc::Channel<65536>;
pub const SOCKET: &str = "/run/rpt-advanced-media/prepare.sock";
const MAX_BUDGET_MS: u64 = 120_000;
const MAX_LOCAL_FILE: u64 = 128 * 1024 * 1024;
const ORDINARY_FILE: u8 = b'L';

fn invalid<T>() -> io::Result<T> {
    Err(ErrorKind::InvalidData.into())
}
fn require(condition: bool) -> io::Result<()> {
    condition.then_some(()).ok_or(ErrorKind::InvalidData.into())
}

fn monotonic_ms() -> u64 {
    let t = clock_gettime(ClockId::Monotonic);
    t.tv_sec as u64 * 1000 + t.tv_nsec as u64 / 1_000_000
}

fn remaining(deadline_ms: u64) -> io::Result<Duration> {
    let ms = deadline_ms.saturating_sub(monotonic_ms());
    require((1..=MAX_BUDGET_MS).contains(&ms))?;
    Ok(Duration::from_millis(ms))
}

fn valid_file(bytes: u64, uploaded: bool) -> io::Result<()> {
    let max = if uploaded { 704 * 1024 } else { MAX_LOCAL_FILE };
    require((1..=max).contains(&bytes))
}

/// Station-rendered speech. Only the service selects the installed local voice.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Speech {
    pub text: Zeroizing<String>,
    pub speed_percent: u32,
    pub level_db: i32,
    pub prewarm: bool,
    /// Literal, untrimmed speech bypasses both the cache and the fragment planner.
    #[serde(default)]
    pub literal: bool,
    pub valid_from: Option<i64>,
}

impl Speech {
    fn validate(&self) -> io::Result<()> {
        require(!(self.literal && self.prewarm))?;
        require((1..=1000).contains(&self.speed_percent))?;
        require((-60..=0).contains(&self.level_db))?;
        require((1..=65536).contains(&self.text.len()))?;
        require(!self.text.as_bytes().contains(&0))?;
        if let Some(from) = self.valid_from {
            let now = clock_gettime(ClockId::Realtime).tv_sec;
            require((now - 60..=now + 60).contains(&from))?;
        }
        Ok(())
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Source {
    File { bytes: u64, uploaded: bool },
    OrdinaryFile {},
    Speech(Speech),
}

/// Original bytes or rendered literal speech, never a peer-supplied filesystem path.
pub enum Input {
    File(File, bool),
    /// An already-authorized ordinary file. Its owned FD shares the opening cursor.
    OrdinaryFile(File),
    Speech(Speech),
}

impl Input {
    /// Snapshot an already-open station file into a sealed, bounded descriptor.
    /// The station keeps path authority. No file-sized heap copy is required.
    /// Read by offset, so another owner cannot change the snapshot by seeking.
    pub fn local_file(source: &File, cancelled: &impl Fn() -> bool) -> io::Result<Self> {
        use std::{io::Write, os::unix::fs::FileExt};

        let metadata = source.metadata()?;
        let bytes = metadata.len();
        if !metadata.is_file() || bytes > MAX_LOCAL_FILE {
            return Err(ErrorKind::InvalidInput.into());
        }
        valid_file(bytes, false)?;
        let file = reference::seal_with(|output| {
            let mut chunk = Zeroizing::new(vec![0; 64 * 1024]);
            let mut offset = 0;
            loop {
                if cancelled() {
                    return Err(ErrorKind::Interrupted.into());
                }
                if offset == bytes {
                    // Reject growth after the opening stat, including an extra byte.
                    return require(source.read_at(&mut chunk[..1], offset)? == 0);
                }
                let count = chunk.len().min((bytes - offset) as usize);
                source.read_exact_at(&mut chunk[..count], offset)?;
                output.write_all(&chunk[..count])?;
                offset += count as u64;
            }
        })?;
        Ok(Self::File(file, false))
    }

    pub fn file(bytes: &[u8], uploaded: bool) -> io::Result<Self> {
        valid_file(bytes.len() as u64, uploaded)?;
        Ok(Self::File(seal(bytes)?, uploaded))
    }
}

/// Scope a client to one station lifetime and one active catalog snapshot.
#[derive(Clone, Copy)]
pub struct Identity {
    pub station: Uuid,
    pub catalog: Uuid,
}

impl Identity {
    pub fn new() -> Self {
        Self {
            station: Uuid::new_v4(),
            catalog: Uuid::new_v4(),
        }
    }
}
impl Default for Identity {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    worker: Uuid,
    station: Uuid,
    catalog: Uuid,
    job: Uuid,
    deadline_ms: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    stream: bool,
    source: Source,
}

/// An authenticated reply must carry the entire original scope.
#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub station: Uuid,
    pub catalog: Uuid,
    worker: Uuid,
    pub job: Uuid,
    deadline_ms: u64,
    #[serde(skip)]
    stream: bool,
}

impl Grant {
    pub fn streaming(&self) -> bool {
        self.stream
    }

    pub fn remaining(&self) -> io::Result<Duration> {
        remaining(self.deadline_ms)
    }
}

impl Request {
    fn grant(&self) -> Grant {
        Grant {
            station: self.station,
            catalog: self.catalog,
            worker: self.worker,
            job: self.job,
            deadline_ms: self.deadline_ms,
            stream: self.stream,
        }
    }
}

/// Receive one request and its optional descriptor before allowing other framing.
pub async fn admit(channel: &mut Channel, worker: Uuid) -> io::Result<(Grant, Input)> {
    channel.send(&json!({"worker":worker})).await?;
    let bytes = channel.receive_bytes().await?;
    let req: Request = serde_json::from_slice(&bytes)?;
    drop(bytes);
    let grant = req.grant();
    require(grant.worker == worker)?;
    require(![grant.job, grant.station, grant.catalog].contains(&Uuid::nil()))?;
    grant.remaining()?;
    if grant.stream
        && let Source::Speech(speech) = &req.source
    {
        require(speech.literal && !speech.prewarm)?;
    }
    let input = match req.source {
        Source::OrdinaryFile {} => {
            require(grant.streaming())?;
            let file = timeout(grant.remaining()?, receive_one(channel, ORDINARY_FILE)).await??;
            require_readonly_file(&file)?;
            grant.remaining()?;
            Input::OrdinaryFile(file)
        }
        Source::Speech(speech) => {
            speech.validate()?;
            Input::Speech(speech)
        }
        Source::File { bytes, uploaded } => {
            valid_file(bytes, uploaded)?;
            Input::File(receive(channel, b'F', bytes).await?, uploaded)
        }
    };
    Ok((grant, input))
}

/// The complete terminal frame and its one ancillary byte have an exclusive writer.
pub async fn reply(
    channel: &mut Channel,
    grant: Grant,
    status: &str,
    audio: Option<Audio>,
) -> io::Result<()> {
    let mut message = serde_json::to_value(grant)?;
    message["status"] = json!(status);
    if let Some(audio) = audio {
        message["samples"] = json!(audio.samples);
        message["rate"] = json!(audio.rate);
        channel.send(&message).await?;
        send(channel, b'P', audio.file).await
    } else {
        channel.send(&message).await
    }
}

/// Dropping the future closes the stream and cancels the request. The caller also
/// checks the active identity before admitting the finished reference to a ring.
pub async fn prepare(
    socket: &Path,
    uid: u32,
    id: Identity,
    input: Input,
    budget: Duration,
) -> io::Result<Option<Audio>> {
    timeout(budget, async {
        run(UnixStream::connect(socket).await?, uid, id, input, budget).await
    })
    .await?
}

/// Prepare one bounded upload for validation or playback at its source rate.
/// Only an authenticated, current `failed` reply means invalid content (`Ok(None)`).
/// Every error is a preparation fault. The caller must still check the active
/// station and catalog before using the complete, validated mono PCM.
pub async fn prepare_upload(
    socket: &Path,
    uid: u32,
    id: Identity,
    bytes: &[u8],
    budget: Duration,
) -> io::Result<Option<(u32, Zeroizing<Vec<f32>>)>> {
    require(![id.station, id.catalog].contains(&Uuid::nil()))?;
    let input = Input::file(bytes, true)?;
    timeout(budget, async {
        let stream = UnixStream::connect(socket).await?;
        let (channel, grant, _) = begin_whole(stream, uid, id, input, budget).await?;
        let Some(audio) = terminal(channel, grant, Expected::Upload).await? else {
            return Ok(None);
        };
        let rate = audio.rate;
        let samples = tokio::task::spawn_blocking(move || audio.read()).await??;
        grant.remaining()?;
        Ok(Some((rate, samples)))
    })
    .await?
}

async fn run(
    stream: UnixStream,
    uid: u32,
    id: Identity,
    input: Input,
    budget: Duration,
) -> io::Result<Option<Audio>> {
    let (channel, grant, prewarm) = begin_whole(stream, uid, id, input, budget).await?;
    finish_whole(channel, grant, prewarm).await
}

async fn begin_whole(
    stream: UnixStream,
    uid: u32,
    id: Identity,
    input: Input,
    budget: Duration,
) -> io::Result<(ClientChannel, Grant, bool)> {
    let ms = u64::try_from(budget.as_millis()).map_err(|_| ErrorKind::InvalidInput)?;
    require((1..=MAX_BUDGET_MS).contains(&ms))?;
    let deadline_ms = monotonic_ms() + ms;
    begin(stream, uid, id, input, deadline_ms, false).await
}

// These are local reply expectations only. The v1 job and grant stay unchanged.
enum Expected {
    Ready,
    Warmed,
    Upload,
}

async fn finish_whole(
    channel: ClientChannel,
    grant: Grant,
    prewarm: bool,
) -> io::Result<Option<Audio>> {
    let expected = if prewarm {
        Expected::Warmed
    } else {
        Expected::Ready
    };
    terminal(channel, grant, expected).await
}

async fn terminal(
    mut channel: ClientChannel,
    grant: Grant,
    expected: Expected,
) -> io::Result<Option<Audio>> {
    let mut message = channel.receive().await?;
    let status = message
        .as_object_mut()
        .ok_or(ErrorKind::InvalidData)?
        .remove("status");
    let result = match (
        status.as_ref().and_then(serde_json::Value::as_str),
        expected,
    ) {
        (Some("busy" | "unavailable"), _) => Err(ErrorKind::WouldBlock.into()),
        (Some("warmed"), Expected::Warmed) | (Some("failed"), Expected::Upload) => Ok(None),
        (Some("ready"), Expected::Ready | Expected::Upload) => {
            let fields = message.as_object_mut().ok_or(ErrorKind::InvalidData)?;
            let rate =
                serde_json::from_value(fields.remove("rate").ok_or(ErrorKind::InvalidData)?)?;
            let samples =
                serde_json::from_value(fields.remove("samples").ok_or(ErrorKind::InvalidData)?)?;
            bounds(rate, samples)?;
            let file = channel
                .receive_reference(b'P', (samples * 4) as u64)
                .await?;
            Ok(Some(Audio {
                rate,
                samples,
                file,
            }))
        }
        _ => invalid(),
    };
    // Even a transient refusal must belong to this exact, still-active job.
    require(message == serde_json::to_value(grant)?)?;
    grant.remaining()?;
    result
}

async fn begin(
    socket: UnixStream,
    uid: u32,
    id: Identity,
    input: Input,
    deadline_ms: u64,
    stream: bool,
) -> io::Result<(ClientChannel, Grant, bool)> {
    let channel = ClientChannel::Native(Channel::connect(socket, uid, None).await?);
    begin_job(channel, id, input, deadline_ms, stream).await
}

async fn begin_job(
    mut channel: ClientChannel,
    id: Identity,
    input: Input,
    deadline_ms: u64,
    stream: bool,
) -> io::Result<(ClientChannel, Grant, bool)> {
    let worker: Uuid = serde_json::from_value(channel.receive().await?["worker"].take())?;
    require(!worker.is_nil())?;
    let (source, file, prewarm) = match input {
        Input::Speech(text) => {
            text.validate()?;
            // validate() already excludes literal prewarm.
            require(!stream || text.literal)?;
            let warm = text.prewarm;
            (Source::Speech(text), None, warm)
        }
        Input::File(file, uploaded) => {
            let bytes = file.metadata()?.len();
            valid_file(bytes, uploaded)?;
            (Source::File { bytes, uploaded }, Some((b'F', file)), false)
        }
        Input::OrdinaryFile(file) => {
            require(stream)?;
            require_readonly_file(&file)?;
            (Source::OrdinaryFile {}, Some((ORDINARY_FILE, file)), false)
        }
    };
    let request = Request {
        worker,
        station: id.station,
        catalog: id.catalog,
        job: Uuid::new_v4(),
        deadline_ms,
        stream,
        source,
    };
    let grant = request.grant();
    let mut bytes = Zeroizing::new(vec![0_u8; 65536]);
    let mut rest = &mut bytes[..];
    serde_json::to_writer(&mut rest, &request)?;
    let used = 65536 - rest.len();
    drop(request);
    bytes.truncate(used);
    channel.send_job(bytes, file).await?;
    Ok((channel, grant, prewarm))
}

/// The shared v1 job continuation owns the checked peer until its last read.
/// The native variant keeps the established File behavior and wire unchanged.
enum ClientChannel {
    Native(Channel),
    #[cfg(all(target_os = "linux", feature = "speech-peer"))]
    Checked(CheckedSpeechChannel),
}

impl ClientChannel {
    async fn receive(&mut self) -> io::Result<serde_json::Value> {
        match self {
            Self::Native(native) => native.receive().await,
            #[cfg(all(target_os = "linux", feature = "speech-peer"))]
            Self::Checked(checked) => Ok(serde_json::from_slice(&checked.scope_frame().await?)?),
        }
    }

    async fn receive_bytes(&mut self) -> io::Result<Zeroizing<Vec<u8>>> {
        match self {
            Self::Native(native) => native.receive_bytes().await,
            #[cfg(all(target_os = "linux", feature = "speech-peer"))]
            Self::Checked(checked) => checked.scope_frame().await,
        }
    }

    async fn send_job(
        &mut self,
        bytes: Zeroizing<Vec<u8>>,
        attachment: Option<(u8, File)>,
    ) -> io::Result<()> {
        match self {
            Self::Native(native) => {
                native.send_bytes(&bytes).await?;
                drop(bytes);
                if let Some((mark, file)) = attachment {
                    send(native, mark, file).await?;
                }
                Ok(())
            }
            #[cfg(all(target_os = "linux", feature = "speech-peer"))]
            Self::Checked(checked) => {
                // A speech job must never promise a file on the wire.
                require(attachment.is_none())?;
                checked.channel()?.send_bytes(&bytes).await?;
                checked.require_live()
            }
        }
    }

    async fn receive_reference(&mut self, mark: u8, bytes: u64) -> io::Result<File> {
        match self {
            Self::Native(native) => receive(native, mark, bytes).await,
            #[cfg(all(target_os = "linux", feature = "speech-peer"))]
            Self::Checked(checked) => checked.receive_reference(mark, bytes).await,
        }
    }
}

#[cfg(test)]
mod tests;
