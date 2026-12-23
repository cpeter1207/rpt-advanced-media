//! One supervised media process. Only a real provider startup and bound listener signal ready.
mod provider;
mod speech;
mod streamed;
mod voice_probe;

use nix::{
    sys::signal::{SaFlags, SigAction, SigHandler, SigSet, Signal, sigaction},
    unistd::User,
};
use provider::{Context, MediaError};
use rptadv_media_ipc::{
    Audio, Channel, CheckedSpeechChannel, Grant, Input, LocalSpeechRole, OnAirVoice, PcmWriter,
    SpeechConnection, SpeechScopeLease, SpeechScopes, admit, admit_on_air_speech, reply,
};
use rustix::time::{ClockId, clock_gettime};
use serde_json::json;
use std::{
    env, fs,
    io::{self, ErrorKind},
    os::{
        fd::AsFd,
        linux::net::SocketAddrExt,
        unix::{
            fs::PermissionsExt,
            net::{SocketAddr, UnixDatagram},
        },
    },
    path::Path,
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    net::{UnixListener, UnixStream},
    sync::Semaphore,
    task::{JoinSet, spawn_blocking},
    time::{sleep, timeout},
};
use uuid::Uuid;

#[derive(Clone, Copy)]
enum EntryRole {
    General,
    Speech,
}

const EXCHANGE: Duration = Duration::from_secs(2);

static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn stop(_: i32) {
    STOP.store(true, Ordering::Release);
}

async fn stopping() {
    while !STOP.load(Ordering::Acquire) {
        sleep(Duration::from_millis(100)).await;
    }
}

async fn retire<T>(task: tokio::task::JoinHandle<T>) {
    if timeout(EXCHANGE, task).await.is_err() {
        std::process::exit(1);
    }
}

/// The speech adapter derives its idle flag from the thread opening the stream.
/// Join inside the admitted blocking job so cancellation and retirement still
/// cover the entire preparation and no pooled thread inherits idle priority.
fn idle_prewarm<T: Send + 'static>(prepare: impl FnOnce() -> T + Send + 'static) -> io::Result<T> {
    use nix::libc::{SCHED_IDLE, sched_param, sched_setscheduler};

    let task = std::thread::Builder::new().spawn(move || {
        let params = sched_param { sched_priority: 0 };
        // SAFETY: PID zero selects this disposable thread. SCHED_IDLE requires priority zero.
        let result = unsafe { sched_setscheduler(0, SCHED_IDLE, &params) };
        nix::errno::Errno::result(result)?;
        Ok(prepare())
    })?;
    task.join().unwrap_or(Err(ErrorKind::Other.into()))
}

/// Keep authored paths out of job input. The companion uses only the
/// selector committed under the live Product scope. Check the local view
/// on a blocking thread, before any cache lookup or provider selection.
fn voice_selector(voice: &OnAirVoice) -> Result<&Path, MediaError> {
    if speech::DiskCache::voice_key(&voice.selector) != voice.fingerprint {
        return Err(MediaError::Unavailable);
    }
    Ok(&voice.selector)
}

/// The ordinary descriptor stream has a separate admission and lifetime.
enum Job {
    Ordinary(fs::File),
    Bounded(BoundedSource),
}

enum BoundedSource {
    Sealed(fs::File, bool),
    Speech(speech::Request, OnAirVoice),
}

struct Worker {
    owner: Arc<Context>,
    uid: u32,
    jobs: Semaphore,
    prewarm: Semaphore,
}

/// A stopped or timed-out decoder cannot decide whether an upload is valid.
/// Keep the existing rejection for FFmpeg decode failures (ProcessFailed).
fn file_outcome(
    clip: Result<speech::Clip, MediaError>,
    uploaded: bool,
) -> (&'static str, Option<Audio>) {
    match clip {
        Err(MediaError::Cancelled | MediaError::TimedOut) if uploaded => ("unavailable", None),
        result => outcome(result.map(Some)),
    }
}

/// Preserve the station's upload admission rules. An unavailable provider
/// cannot prove that an upload's content is invalid.
fn outcome(clip: Result<Option<speech::Clip>, MediaError>) -> (&'static str, Option<Audio>) {
    match clip {
        Ok(Some(clip)) => match Audio::prepare(clip.rate, &clip.samples) {
            Ok(audio) => ("ready", Some(audio)),
            Err(error) if error.kind() == ErrorKind::InvalidData => ("failed", None),
            Err(_) => ("unavailable", None),
        },
        Ok(None) => ("warmed", None),
        Err(MediaError::Unavailable | MediaError::Io | MediaError::IncompatibleAdapter) => {
            ("unavailable", None)
        }
        Err(_) => ("failed", None),
    }
}

// General file jobs have no speech scope. Only a retired lease prevents dispatch.
fn require_dispatch_scope(current: Option<bool>) -> io::Result<()> {
    if current == Some(false) {
        return Err(ErrorKind::Interrupted.into());
    }
    Ok(())
}

async fn scope_retired(scope: &mut Option<SpeechScopeLease>) {
    match scope {
        Some(scope) => scope.retired().await,
        None => std::future::pending().await,
    }
}

impl Worker {
    /// CPU and child-process work runs only on a bounded blocking executor.
    fn prepare(
        &self,
        input: BoundedSource,
        cancelled: &AtomicBool,
    ) -> (&'static str, Option<Audio>) {
        let cancel = || cancelled.load(Ordering::Acquire) || STOP.load(Ordering::Acquire);
        let clip = match input {
            BoundedSource::Sealed(file, uploaded) => {
                return file_outcome(self.owner.file(file, &cancel), uploaded);
            }
            BoundedSource::Speech(request, voice) => voice_selector(&voice).and_then(|model| {
                self.owner.render_speech(
                    &request,
                    model,
                    clock_gettime(ClockId::Realtime).tv_sec,
                    &cancel,
                )
            }),
        };
        outcome(clip)
    }

    async fn stream_bounded(
        &self,
        channel: &mut Channel,
        grant: Grant,
        source: BoundedSource,
        scope: &mut Option<SpeechScopeLease>,
    ) -> io::Result<()> {
        let budget = grant.remaining()?;
        let owner = Arc::clone(&self.owner);
        let mut producer =
            streamed::LivePcm::spawn(move |cancelled, format, samples| match source {
                BoundedSource::Sealed(file, _) => {
                    owner.stream_sealed(file, &|| cancelled(), format, samples)
                }
                BoundedSource::Speech(request, voice) => owner.stream_literal(
                    &request,
                    voice_selector(&voice)?,
                    &|| cancelled(),
                    format,
                    samples,
                ),
            });
        let result = timeout(budget, async {
            let rate = tokio::select! {
                biased;
                _ = scope_retired(scope) => return Err(ErrorKind::Interrupted.into()),
                _ = channel.interrupted() => return Err(ErrorKind::Interrupted.into()),
                rate = producer.rate() => rate?,
            };
            tokio::select! {
                biased;
                _ = scope_retired(scope) => Err(ErrorKind::Interrupted.into()),
                result = async {
                    let output = PcmWriter::start(channel, grant, rate).await?;
                    producer.write(output).await
                } => result,
            }
        })
        .await;
        producer.retire().await;
        result?
    }

    /// The general peer can submit files only. Refuse speech before acquiring a slot.
    async fn handle_general(self: Arc<Self>, stream: UnixStream) -> io::Result<()> {
        let (mut channel, grant, input) = timeout(EXCHANGE, authorize(stream, self.uid)).await??;
        let job = match input {
            Input::OrdinaryFile(file) => Job::Ordinary(file),
            Input::File(file, uploaded) => Job::Bounded(BoundedSource::Sealed(file, uploaded)),
            Input::Speech(_) => {
                let budget = grant.remaining()?.min(EXCHANGE);
                return timeout(budget, reply(&mut channel, grant, "unavailable", None)).await?;
            }
        };
        self.dispatch(&mut channel, grant, job, None).await
    }

    async fn handle_companion(
        self: Arc<Self>,
        stream: UnixStream,
        scopes: Arc<SpeechScopes>,
    ) -> io::Result<()> {
        // The existing bounded incoming task owns this setup slot until the real
        // peer check returns; do not detach a timed-out blocking manager query.
        let shutdown = std::os::unix::net::UnixStream::from(stream.as_fd().try_clone_to_owned()?);
        let verification = CheckedSpeechChannel::negotiate(stream, LocalSpeechRole::Companion);
        tokio::pin!(verification);
        let mut checked = match timeout(EXCHANGE, &mut verification).await {
            Ok(result) => result?,
            Err(_) => {
                shutdown.shutdown(std::net::Shutdown::Both)?;
                let _ = verification.await;
                return Err(ErrorKind::TimedOut.into());
            }
        };
        drop(shutdown);
        match timeout(EXCHANGE, SpeechConnection::receive(&mut checked)).await?? {
            SpeechConnection::ValidateUpload { probe } => self.probe_upload(checked, probe).await,
            SpeechConnection::Control {} => {
                self.owner
                    .bind_speech_cache(rptadv_media_storage::CacheAuthority::Memory)?;
                scopes.serve(checked).await
            }
            SpeechConnection::ControlDisk { device, inode } => {
                let directory = timeout(EXCHANGE, checked.receive_cache_directory()).await??;
                let scope = rptadv_media_storage::CacheAuthority::Disk {
                    directory,
                    uid: self.uid,
                    gid: rustix::process::getegid().as_raw(),
                    device,
                    inode,
                };
                let owner = Arc::clone(&self.owner);
                spawn_blocking(move || owner.bind_speech_cache(scope)).await??;
                scopes.serve(checked).await
            }
            SpeechConnection::OnAir { scope, model } => {
                let (mut lease, chosen) = scopes.admit(&checked, scope, model).await?;
                let (grant, input) = tokio::select! {
                    biased;
                    _ = lease.retired() => return Err(ErrorKind::Interrupted.into()),
                    received = timeout(EXCHANGE, admit_on_air_speech(checked.channel()?, Uuid::new_v4(), scope)) => received??,
                };
                let voice = lease.authorize_selected_voice(model, &chosen)?.clone();
                let job = Job::Bounded(BoundedSource::Speech(input, voice));
                self.dispatch(checked.channel()?, grant, job, Some(lease))
                    .await
            }
        }
    }

    /// A disconnect cancels work. A blocked native provider that ignores
    /// cancellation forces replacement to release the occupied slot.
    async fn dispatch(
        self: Arc<Self>,
        channel: &mut Channel,
        grant: Grant,
        job: Job,
        mut scope: Option<SpeechScopeLease>,
    ) -> io::Result<()> {
        require_dispatch_scope(scope.as_ref().map(SpeechScopeLease::is_current))?;
        let work = self.jobs.try_acquire();
        let prewarm = matches!(&job, Job::Bounded(BoundedSource::Speech(text, _)) if text.prewarm);
        let warm = prewarm.then(|| self.prewarm.try_acquire()).transpose();
        if work.is_err() || warm.is_err() {
            return timeout(EXCHANGE, reply(channel, grant, "busy", None)).await?;
        }
        let input = match job {
            Job::Ordinary(file) => return self.stream_ordinary(channel, grant, file).await,
            Job::Bounded(input) => input,
        };
        // admit_on_air_speech accepts streaming only for non-prewarm literals.
        if grant.streaming() {
            return self.stream_bounded(channel, grant, input, &mut scope).await;
        }
        let budget = grant.remaining()?;
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker = Arc::clone(&self);
        let signal = Arc::clone(&cancelled);
        let mut task = spawn_blocking(move || {
            let prepare = move || worker.prepare(input, &signal);
            if prewarm {
                idle_prewarm(prepare).unwrap_or(("unavailable", None))
            } else {
                prepare()
            }
        });
        let state = tokio::select! {
            biased;
            _=scope_retired(&mut scope)=>Err(ErrorKind::Interrupted.into()),
            command=channel.receive()=>command.map(|value|value==json!({"cancel":grant.job})),
            _=sleep(budget)=>Err(ErrorKind::TimedOut.into()),
            result=&mut task=>{
                let (status, reference) = result?;
                return tokio::select! {
                    biased;
                    _=scope_retired(&mut scope)=>Err(ErrorKind::Interrupted.into()),
                    sent=timeout(grant.remaining()?.min(EXCHANGE),reply(channel,grant,status,reference))=>sent?,
                };
            }
        };
        cancelled.store(true, Ordering::Release);
        retire(task).await;
        if state? {
            timeout(EXCHANGE, reply(channel, grant, "cancelled", None)).await??;
        }
        Ok(())
    }
    async fn stream_ordinary(
        &self,
        channel: &mut Channel,
        grant: Grant,
        file: fs::File,
    ) -> io::Result<()> {
        let mut admitted = PcmWriter::admit_ordinary(channel, grant).await?;
        let owner = Arc::clone(&self.owner);
        let mut producer = streamed::LivePcm::spawn(move |cancelled, format, samples| {
            owner.stream_ordinary(file, &|| cancelled(), format, samples)
        });
        let result = async {
            let rate = tokio::select! {
                biased;
                _ = admitted.interrupted() => return Err(ErrorKind::Interrupted.into()),
                rate = producer.rate() => rate?,
            };
            let output = admitted.start(rate).await?;
            producer.write(output).await
        }
        .await;
        producer.retire().await;
        result
    }
}

async fn authorize(stream: UnixStream, uid: u32) -> io::Result<(Channel, Grant, Input)> {
    let mut channel = Channel::negotiate(stream, uid).await?;
    let (grant, input) = admit(&mut channel, Uuid::new_v4()).await?;
    Ok((channel, grant, input))
}

fn ready() -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    if let Some(address) = env::var_os("NOTIFY_SOCKET") {
        let address = match address.as_bytes().strip_prefix(b"@") {
            Some(abstract_name) => SocketAddr::from_abstract_name(abstract_name)?,
            None => SocketAddr::from_pathname(address)?,
        };
        UnixDatagram::unbound()?.send_to_addr(b"READY=1", &address)?;
    }
    Ok(())
}

async fn run(role: EntryRole) -> io::Result<()> {
    let mut args = env::args().skip(1);
    let user = args.next().ok_or(ErrorKind::InvalidInput)?;
    let uid = User::from_name(&user)?
        .ok_or(ErrorKind::NotFound)?
        .uid
        .as_raw();
    let socket = args.next().ok_or(ErrorKind::InvalidInput)?;
    // Keep the legacy third launch argument. It grants no speech authority.
    args.next().ok_or(ErrorKind::InvalidInput)?;
    let owner = Context::new(
        Path::new("/usr/bin/ffmpeg"),
        Path::new("/usr/bin/piper"),
        30_000,
    )
    .map_err(|_| ErrorKind::Unsupported)?;
    let worker = Arc::new(Worker {
        owner,
        uid,
        jobs: Semaphore::new(2),
        prewarm: Semaphore::new(1),
    });
    // systemd owns the private RuntimeDirectory and removes it after service exit.
    let listener = UnixListener::bind(&socket)?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o660))?;
    let action = SigAction::new(
        SigHandler::Handler(stop),
        SaFlags::SA_RESTART,
        SigSet::empty(),
    );
    // SAFETY: the signal handler only sets a lock-free flag. No pointer escapes.
    unsafe { sigaction(Signal::SIGTERM, &action)? };
    ready()?;
    let shutdown = stopping();
    tokio::pin!(shutdown);
    let mut active = JoinSet::new();
    let scopes = Arc::new(SpeechScopes::default());
    loop {
        tokio::select! {
            biased;
            _=&mut shutdown=>return Ok(()),
            finished=active.join_next(),if !active.is_empty()=>{
                // Localized request failures close only the affected private channel.
                let _=finished.unwrap()?;
            }
            incoming=listener.accept(),if active.len()<8=>{
                let stream = incoming?.0;
                match role {
                    EntryRole::General => active.spawn(Arc::clone(&worker).handle_general(stream)),
                    EntryRole::Speech => active.spawn(Arc::clone(&worker).handle_companion(stream, Arc::clone(&scopes))),
                };
            }
        }
    }
}

/// Start the general file endpoint with the existing command line and framing.
pub fn media_main() -> ExitCode {
    enter(EntryRole::General)
}

/// Start the paired speech endpoint. Only an authenticated control peer
/// can supply persistent storage before its first selection is accepted.
pub fn speech_main() -> ExitCode {
    enter(EntryRole::Speech)
}

#[tokio::main(flavor = "current_thread")]
async fn enter(role: EntryRole) -> ExitCode {
    match run(role).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

#[cfg(test)]
mod tests;
