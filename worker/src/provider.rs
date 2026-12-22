//! Off-thread owner of the installed dynamic media and file/speech adapters.
use crate::speech::{self, Clip};
use std::{
    ffi::{CString, c_void},
    os::fd::AsRawFd,
    path::Path,
    ptr::{self, NonNull},
    sync::Arc,
};
use zeroize::Zeroizing;

/// The installed header is the sole source of the three descriptor layouts.
#[allow(non_camel_case_types, non_upper_case_globals)]
pub mod ffi {
    include!(concat!(env!("OUT_DIR"), "/abi.rs"));
}

#[derive(Debug, PartialEq)]
pub enum MediaError {
    InvalidRequest,
    Unavailable,
    Io,
    ProcessFailed,
    TimedOut,
    Cancelled,
    InvalidOutput,
    IncompatibleAdapter,
}

use rptadv_media_ipc::MAX_DURATION_SECONDS;
/// Keep the opaque preparation owner alive until the final stream stops.
pub struct Context {
    api: ffi::rptadv_media_descriptor,
    handle: NonNull<c_void>,
    pcm: speech::SpeechCache,
}
// SAFETY: v1 permits concurrent independent opens and exclusive stream transfers.
// The dynamic providers stay loaded for the lifetime of this process.
unsafe impl Send for Context {}
unsafe impl Sync for Context {}

/// Validate the linked library before copying its immutable v1 table.
unsafe fn preparation_api(
    table: *const ffi::rptadv_media_descriptor,
) -> Result<ffi::rptadv_media_descriptor, MediaError> {
    // SAFETY: the getter guarantees the prefix and all bytes advertised by struct_size.
    if table.is_null()
        || unsafe { ptr::addr_of!((*table).struct_size).read_unaligned() }
            < size_of::<ffi::rptadv_media_descriptor>() as u32
        || unsafe { ptr::addr_of!((*table).abi_version).read_unaligned() }
            != ffi::RPTADV_MEDIA_PREPARER_ABI_VERSION
    {
        return Err(MediaError::IncompatibleAdapter);
    }
    // SAFETY: the validated size covers all v1 entries.
    let api = unsafe { table.read_unaligned() };
    if api.capability != *b"rptadv.media\0\0\0\0"
        || api.create.is_none()
        || api.destroy.is_none()
        || api.open_file.is_none()
        || api.open_speech.is_none()
        || api.step_stream.is_none()
        || api.close_stream.is_none()
    {
        return Err(MediaError::IncompatibleAdapter);
    }
    Ok(api)
}

impl Context {
    /// Install a checked speech grant before acknowledging the control peer.
    pub fn bind_speech_cache(
        &self,
        authority: rptadv_media_storage::CacheAuthority,
    ) -> std::io::Result<()> {
        self.pcm.bind(authority)
    }

    pub fn new(ffmpeg: &Path, piper: &Path, timeout_ms: u32) -> Result<Arc<Self>, MediaError> {
        // SAFETY: the dynamically linked getters retain their immutable tables.
        unsafe {
            Self::from_descriptors(
                ffi::rptadv_file_adapter_descriptor(),
                ffi::rptadv_speech_adapter_descriptor(),
                ffmpeg,
                piper,
                timeout_ms,
            )
        }
    }

    /// Compose independent file/speech capabilities without a host reaper.
    /// Executable paths are literal local paths; timeout applies to each child.
    ///
    /// # Safety
    /// Each non-null pointer must provide a readable size/version prefix and truthfully back
    /// its claimed descriptor size. The loader retains both DSOs
    /// until this owner and all preparations stop. No operation belongs on an audio worker.
    unsafe fn from_descriptors(
        file: *const ffi::rptadv_file_descriptor,
        speech: *const ffi::rptadv_speech_descriptor,
        ffmpeg: &Path,
        piper: &Path,
        timeout_ms: u32,
    ) -> Result<Arc<Self>, MediaError> {
        // SAFETY: the linked preparation library remains loaded for this process lifetime.
        let api = unsafe { preparation_api(ffi::rptadv_media_descriptor_v1()) }?;
        let decoder = ffmpeg.as_os_str().as_encoded_bytes();
        let worker = piper.as_os_str().as_encoded_bytes();
        let programs = ffi::rptadv_media_programs {
            struct_size: size_of::<ffi::rptadv_media_programs>() as u32,
            timeout_ms,
            file: decoder.as_ptr(),
            file_len: decoder.len(),
            speech: worker.as_ptr(),
            speech_len: worker.len(),
            reaper_acquire: None,
            reaper_release: None,
        };
        let mut handle = ptr::null_mut();
        // SAFETY: the host retains both adapters. The library validates the tables,
        // copies the program paths and rolls back both contexts on creation failure.
        status(unsafe { api.create.unwrap()(file, speech, &programs, &mut handle) })?;
        Ok(Arc::new(Self {
            api,
            handle: NonNull::new(handle).ok_or(MediaError::IncompatibleAdapter)?,
            pcm: speech::SpeechCache::default(),
        }))
    }
}

struct ProviderStream {
    context: Arc<Context>,
    handle: *mut c_void,
    rate: Option<u32>,
}

// SAFETY: the provider supports transferring an exclusively owned stream between workers.
unsafe impl Send for ProviderStream {}

enum StreamStep {
    Pending,
    Samples(usize),
    Eof,
}

impl ProviderStream {
    fn step(
        &mut self,
        output: &mut [f32],
        cancel: &ffi::rptadv_media_cancellation,
    ) -> Result<StreamStep, MediaError> {
        if output.is_empty() {
            return Err(MediaError::InvalidRequest);
        }
        let mut event = ffi::rptadv_media_step {
            kind: u32::MAX,
            sample_rate_hz: 0,
            samples: 0,
        };
        // SAFETY: a single worker owns the stream; all pointers are valid for this call.
        status(unsafe {
            self.context.api.step_stream.unwrap()(
                self.handle,
                cancel,
                output.as_mut_ptr(),
                output.len(),
                &mut event,
            )
        })?;
        use ffi::{
            rptadv_media_step_kind_RPTADV_MEDIA_STEP_EOF as EOF,
            rptadv_media_step_kind_RPTADV_MEDIA_STEP_FORMAT_READY as FORMAT,
            rptadv_media_step_kind_RPTADV_MEDIA_STEP_PENDING as PENDING,
            rptadv_media_step_kind_RPTADV_MEDIA_STEP_SAMPLES as SAMPLES,
        };
        match (event.kind, event.sample_rate_hz, event.samples) {
            (PENDING, 0, 0) => Ok(StreamStep::Pending),
            (FORMAT, rate @ 8000..=192000, 0) if self.rate.is_none() => {
                self.rate = Some(rate);
                Ok(StreamStep::Pending)
            }
            // The library checks the source clock, normalized samples and end of input.
            // Enforce the caller's bounds before exposing a slice to a prepared result.
            (SAMPLES, 0, n) if self.rate.is_some() && n > 0 && n <= output.len() => {
                Ok(StreamStep::Samples(n))
            }
            (EOF, 0, 0) if self.rate.is_some() => Ok(StreamStep::Eof),
            _ => Err(MediaError::InvalidOutput),
        }
    }

    fn await_format(&mut self, cancel: &ffi::rptadv_media_cancellation) -> Result<(), MediaError> {
        loop {
            self.step(&mut [0.0], cancel)?;
            if self.rate.is_some() {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    fn blocking_read(
        &mut self,
        output: &mut [f32],
        cancel: &ffi::rptadv_media_cancellation,
    ) -> Result<usize, MediaError> {
        loop {
            match self.step(output, cancel)? {
                StreamStep::Samples(n) => return Ok(n),
                StreamStep::Eof => return Ok(0),
                StreamStep::Pending => std::thread::sleep(std::time::Duration::from_millis(1)),
            }
        }
    }
}

impl Drop for ProviderStream {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: one owner retains the context throughout close, including error paths.
            unsafe { self.context.api.close_stream.unwrap()(self.handle) };
        }
    }
}

impl Context {
    fn open_path(
        self: &Arc<Self>,
        path: &Path,
        cancellation: &ffi::rptadv_media_cancellation,
    ) -> Result<ProviderStream, MediaError> {
        let path = path_string(path)?;
        let open = self.api.open_file.unwrap();
        // SAFETY: the context is pinned and strings and cancellation owner are borrowed.
        self.open(|out| unsafe { open(self.handle.as_ptr(), path.as_ptr(), cancellation, out) })
    }

    fn open(
        self: &Arc<Self>,
        open: impl FnOnce(*mut *mut c_void) -> i32,
    ) -> Result<ProviderStream, MediaError> {
        let mut handle = ptr::null_mut();
        let code = open(&mut handle);
        let stream = ProviderStream {
            context: Arc::clone(self),
            handle,
            rate: None,
        };
        status(code)?;
        if handle.is_null() {
            return Err(MediaError::InvalidOutput);
        }
        Ok(stream)
    }
}
impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: exclusive owner drops only after all borrowed preparations return.
        unsafe {
            self.api.destroy.unwrap()(self.handle.as_ptr());
        }
    }
}
fn path_string(path: &Path) -> Result<CString, MediaError> {
    CString::new(path.as_os_str().as_encoded_bytes()).map_err(|_| MediaError::InvalidRequest)
}
fn closure_cancellation<F: Fn() -> bool>(cancelled: &F) -> ffi::rptadv_media_cancellation {
    unsafe extern "C" fn callback<F: Fn() -> bool>(context: *const c_void) -> u32 {
        // SAFETY: this pointer is borrowed for the synchronous provider invocation.
        u32::from(unsafe { (*context.cast::<F>())() })
    }
    ffi::rptadv_media_cancellation {
        context: ptr::from_ref(cancelled).cast(),
        is_cancelled: Some(callback::<F>),
    }
}

fn status(code: i32) -> Result<(), MediaError> {
    Err(match code {
        0 => return Ok(()),
        -1 => MediaError::InvalidRequest,
        -2 => MediaError::Unavailable,
        -3 => MediaError::Io,
        -4 => MediaError::ProcessFailed,
        -5 => MediaError::TimedOut,
        -6 => MediaError::Cancelled,
        -7 => MediaError::InvalidOutput,
        _ => MediaError::IncompatibleAdapter,
    })
}

impl Context {
    fn open_sealed(
        self: &Arc<Self>,
        input: &std::fs::File,
        cancel: &ffi::rptadv_media_cancellation,
    ) -> Result<ProviderStream, MediaError> {
        // Resolve in this process, never in a station or subprocess namespace.
        let path = format!("/proc/self/fd/{}", input.as_raw_fd());
        self.open_path(Path::new(&path), cancel)
    }

    /// The authenticated input has already been sealed and bounded by the station.
    pub fn file(
        self: &Arc<Self>,
        input: std::fs::File,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Clip, MediaError> {
        let cancel = closure_cancellation(cancelled);
        self.open_sealed(&input, &cancel)?.collect(&cancel, false)
    }

    /// Stream a bounded sealed file while keeping its descriptor live through EOF.
    pub fn stream_sealed(
        self: &Arc<Self>,
        input: std::fs::File,
        cancelled: &impl Fn() -> bool,
        format: impl FnOnce(u32) -> Result<(), MediaError>,
        mut samples: impl FnMut(&[f32]) -> Result<(), MediaError>,
    ) -> Result<(), MediaError> {
        let cancel = closure_cancellation(cancelled);
        let rate = std::cell::Cell::new(0);
        let mut length = 0;
        self.open_sealed(&input, &cancel)?.forward(
            &cancel,
            |hz| {
                rate.set(hz);
                format(hz)
            },
            |pcm| {
                length += pcm.len();
                bound(length, rate.get())?;
                samples(pcm)
            },
        )
    }

    /// Deliver original-rate spans from the existing file provider without collecting a clip.
    pub fn stream_ordinary(
        self: &Arc<Self>,
        input: std::fs::File,
        cancelled: &impl Fn() -> bool,
        format: impl FnOnce(u32) -> Result<(), MediaError>,
        samples: impl FnMut(&[f32]) -> Result<(), MediaError>,
    ) -> Result<(), MediaError> {
        let cancel = closure_cancellation(cancelled);
        // SAFETY: the admitted FD and the existing pinned v1 owner live through open.
        let mut stream = self.open(|out| unsafe {
            ffi::rptadv_media_open_readonly_fd_v1(
                self.handle.as_ptr(),
                input.as_raw_fd(),
                &cancel,
                out,
            )
        })?;
        drop(input);
        stream.forward(&cancel, format, samples)
    }

    /// Synthesize one literal. Cacheable fragments always request unity gain.
    fn open_speech_stream(
        self: &Arc<Self>,
        text: &str,
        model: &Path,
        speed_percent: u32,
        level_db: i32,
        cancel: &ffi::rptadv_media_cancellation,
    ) -> Result<ProviderStream, MediaError> {
        let mut literal = Zeroizing::new(Vec::with_capacity(text.len() + 1));
        literal.extend_from_slice(text.as_bytes());
        literal.push(0);
        let text = std::ffi::CStr::from_bytes_with_nul(&literal)
            .map_err(|_| MediaError::InvalidRequest)?;
        let model = path_string(model)?;
        let raw = ffi::rptadv_media_speech_request {
            text: text.as_ptr(),
            model: model.as_ptr(),
            speed_percent,
            level_db,
        };
        // SAFETY: request fields and the borrowed cancellation live through open.
        self.open(|handle| unsafe {
            self.api.open_speech.unwrap()(self.handle.as_ptr(), &raw, cancel, handle)
        })
    }

    /// Trial uploads use the fixed literal and stop on the first actual PCM.
    /// A draft must never touch the configured voice selection or speech cache.
    pub fn probe_staged(
        self: &Arc<Self>,
        model: &Path,
        cancelled: &impl Fn() -> bool,
    ) -> Result<(), MediaError> {
        use std::time::{Duration, Instant};

        if cancelled() {
            return Err(MediaError::Cancelled);
        }
        let open_until = Instant::now() + Duration::from_secs(30);
        let opening = || cancelled() || Instant::now() >= open_until;
        let control = closure_cancellation(&opening);
        let mut stream = self.open_speech_stream("Test.", model, 100, 0, &control)?;
        stream.await_format(&control)?;
        if opening() {
            return Err(MediaError::Cancelled);
        }
        let read_until = Instant::now() + Duration::from_secs(15);
        let reading = || cancelled() || Instant::now() >= read_until;
        let mut samples = Zeroizing::new([0.0; 128]);
        let count = stream.blocking_read(&mut *samples, &closure_cancellation(&reading))?;
        if reading() {
            return Err(MediaError::Cancelled);
        }
        if count == 0 {
            return Err(MediaError::InvalidOutput);
        }
        Ok(())
    }

    /// Stream literal speech from the existing selected provider without collecting a clip.
    pub fn stream_literal(
        self: &Arc<Self>,
        source: &speech::Request,
        model: &Path,
        cancelled: &impl Fn() -> bool,
        format: impl FnOnce(u32) -> Result<(), MediaError>,
        samples: impl FnMut(&[f32]) -> Result<(), MediaError>,
    ) -> Result<(), MediaError> {
        let cancel = closure_cancellation(cancelled);
        let mut stream = self.open_speech_stream(
            &source.text,
            model,
            source.speed_percent,
            source.level_db,
            &cancel,
        )?;
        stream.forward(&cancel, format, samples)
    }

    pub fn render_speech(
        self: &Arc<Self>,
        source: &speech::Request,
        model: &Path,
        now: i64,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Option<Clip>, MediaError> {
        self.pcm.expire(now);
        let speed = source.speed_percent;
        let cancel = closure_cancellation(cancelled);
        if source.literal {
            let stream =
                self.open_speech_stream(&source.text, model, speed, source.level_db, &cancel)?;
            return stream.collect(&cancel, false).map(Some);
        }
        let voice = speech::DiskCache::voice_key(model);
        let gain = 10_f32.powf(source.level_db as f32 / 20.0);
        let mut complete = Zeroizing::new(Vec::new());
        let mut rate = None;
        let mut length = 0;
        for fragment in speech::fragments(&source.text) {
            let validity = fragment.period.map(|period| {
                let base = source.valid_from.unwrap_or(now);
                let from = base - base.rem_euclid(period);
                (from, from + period)
            });
            if cancelled() {
                return Err(MediaError::Cancelled);
            }
            let key = speech::Key::new(voice, speed, &fragment.text, validity);
            let clip = if let Some(clip) = self.pcm.lookup(key, now) {
                clip
            } else {
                let stream = self.open_speech_stream(&fragment.text, model, speed, 0, &cancel)?;
                let clip = stream.collect(&cancel, true)?;
                self.pcm.insert(key, clip.clone());
                clip
            };
            if *rate.get_or_insert(clip.rate) != clip.rate {
                return Err(MediaError::InvalidOutput);
            }
            // Only static configuration prewarming may publish to disk. The
            // foreground and time-based requests can still reuse a stable clip.
            if source.prewarm && source.valid_from.is_none() && !cancelled() {
                self.pcm.persist(key, model, voice, &clip);
            }
            let pause = speech::pause_samples(clip.rate, fragment.pause_ms, speed);
            length += pause + clip.samples.len();
            bound(length, clip.rate)?;
            if !source.prewarm {
                complete.resize(length - clip.samples.len(), 0.0);
                complete.extend(clip.samples.iter().map(|sample| sample * gain));
            }
        }
        let rate = rate.ok_or(MediaError::InvalidRequest)?;
        Ok((!source.prewarm).then(|| Clip {
            rate,
            samples: Arc::new(complete),
        }))
    }
}

fn bound(length: usize, rate: u32) -> Result<(), MediaError> {
    if length > rate as usize * MAX_DURATION_SECONDS {
        Err(MediaError::InvalidOutput)
    } else {
        Ok(())
    }
}

impl ProviderStream {
    fn forward(
        &mut self,
        cancel: &ffi::rptadv_media_cancellation,
        format: impl FnOnce(u32) -> Result<(), MediaError>,
        mut samples: impl FnMut(&[f32]) -> Result<(), MediaError>,
    ) -> Result<(), MediaError> {
        self.await_format(cancel)?;
        format(self.rate.expect("format observed"))?;
        let mut output = Zeroizing::new([0.0; rptadv_media_ipc::PCM_CHUNK]);
        loop {
            let n = self.blocking_read(&mut output[..], cancel)?;
            if n == 0 {
                return Ok(());
            }
            samples(&output[..n])?;
        }
    }

    fn collect(
        mut self,
        cancel: &ffi::rptadv_media_cancellation,
        trim: bool,
    ) -> Result<Clip, MediaError> {
        self.await_format(cancel)?;
        let rate = self.rate.expect("format observed");
        let mut samples = Zeroizing::new(Vec::new());
        let mut chunk = Zeroizing::new([0.0; 2048]);
        loop {
            let n = self.blocking_read(&mut chunk[..], cancel)?;
            if n == 0 {
                break;
            }
            bound(samples.len() + n, rate)?;
            samples.extend_from_slice(&chunk[..n]);
        }
        if trim {
            speech::trim(&mut samples);
        }
        Ok(Clip {
            rate,
            samples: Arc::new(samples),
        })
    }
}

#[cfg(test)]
mod tests;
