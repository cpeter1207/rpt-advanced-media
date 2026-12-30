//! Ownership and event checks moved from Product's native media preparer.
use super::ffi::*;
use std::{
    ffi::{CString, c_char, c_void},
    ptr::{self, NonNull},
    slice,
    sync::Arc,
};

#[cfg(test)]
#[path = "tests/provider.rs"]
mod tests;

/// Each program has a separate provider context. Streams retain just their own.
pub(super) struct NativeMediaPreparer {
    file_api: FileDescriptor,
    speech_api: SpeechDescriptor,
    file: Arc<Context>,
    speech: Arc<Context>,
}

type FileDescriptor = rptadv_file_descriptor;
type SpeechDescriptor = rptadv_speech_descriptor;

struct Context {
    handle: NonNull<c_void>,
    destroy: unsafe extern "C" fn(*mut c_void),
    step_stream: unsafe extern "C" fn(
        *mut c_void,
        *const rptadv_media_cancellation,
        *mut f32,
        usize,
        *mut rptadv_media_step,
    ) -> i32,
    close_stream: unsafe extern "C" fn(*mut c_void),
}
// SAFETY: descriptor validation guarantees independent streams are concurrency-safe; the
// context handle is immutable and is destroyed only after all session Arcs are released.
unsafe impl Send for Context {}
unsafe impl Sync for Context {}
impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: exclusive owner drops only after all borrowed preparations return.
        unsafe {
            (self.destroy)(self.handle.as_ptr());
        }
    }
}

/// Forward only the ABI 3 status set. Unknown failures mean an incompatible provider.
fn status(code: i32) -> Result<(), i32> {
    match code {
        RPTADV_MEDIA_OK => Ok(()),
        RPTADV_MEDIA_INVALID_OUTPUT..=RPTADV_MEDIA_INVALID_REQUEST => Err(code),
        _ => Err(RPTADV_MEDIA_INCOMPATIBLE_ADAPTER),
    }
}

/// The caller lends readable native path bytes up to the claimed length.
unsafe fn path_string(path: *const u8, len: usize) -> Result<CString, i32> {
    if path.is_null() || len == 0 || len > isize::MAX as usize {
        return Err(RPTADV_MEDIA_INVALID_REQUEST);
    }
    // SAFETY: the ABI grants this complete span until creation returns.
    CString::new(unsafe { slice::from_raw_parts(path, len) })
        .map_err(|_| RPTADV_MEDIA_INVALID_REQUEST)
}

impl NativeMediaPreparer {
    /// Both descriptors must back their advertised sizes and outlive all streams.
    pub(super) unsafe fn from_descriptors(
        file: *const FileDescriptor,
        speech: *const SpeechDescriptor,
        programs: *const rptadv_media_programs,
    ) -> Result<Self, i32> {
        if file.is_null() || speech.is_null() {
            return Err(RPTADV_MEDIA_INCOMPATIBLE_ADAPTER);
        }
        // SAFETY: readable prefixes are inspected before either complete table.
        if unsafe { ptr::addr_of!((*file).struct_size).read_unaligned() }
            < size_of::<FileDescriptor>() as u32
            || unsafe { ptr::addr_of!((*file).abi_version).read_unaligned() }
                != RPTADV_MEDIA_ABI_VERSION
            || unsafe { ptr::addr_of!((*speech).struct_size).read_unaligned() }
                < size_of::<SpeechDescriptor>() as u32
            || unsafe { ptr::addr_of!((*speech).abi_version).read_unaligned() }
                != RPTADV_MEDIA_ABI_VERSION
        {
            return Err(RPTADV_MEDIA_INCOMPATIBLE_ADAPTER);
        }
        // SAFETY: validated sizes back the complete tables.
        let file_api = unsafe { file.read_unaligned() };
        let speech_api = unsafe { speech.read_unaligned() };
        // C char is signed on x86 and unsigned on ARM; compare its byte representation.
        if file_api.capability.map(|v| v.to_ne_bytes()[0]) != *b"rptadv.file\0\0\0\0\0"
            || file_api.create.is_none()
            || file_api.destroy.is_none()
            || file_api.open_file.is_none()
            || file_api.step_stream.is_none()
            || file_api.close_stream.is_none()
            || speech_api.capability.map(|v| v.to_ne_bytes()[0]) != *b"rptadv.speech\0\0\0"
            || speech_api.create.is_none()
            || speech_api.destroy.is_none()
            || speech_api.open_speech.is_none()
            || speech_api.step_stream.is_none()
            || speech_api.close_stream.is_none()
        {
            return Err(RPTADV_MEDIA_INCOMPATIBLE_ADAPTER);
        }

        if programs.is_null()
            || unsafe { ptr::addr_of!((*programs).struct_size).read() }
                < size_of::<rptadv_media_programs>() as u32
        {
            return Err(RPTADV_MEDIA_INVALID_REQUEST);
        }
        // SAFETY: the settings prefix guarantees a full borrowed record.
        let programs = unsafe { &*programs };
        if programs.timeout_ms == 0
            || programs.reaper_acquire.is_some() != programs.reaper_release.is_some()
        {
            return Err(RPTADV_MEDIA_INVALID_REQUEST);
        }
        // SAFETY: both path spans remain borrowed through synchronous creation.
        let ffmpeg = unsafe { path_string(programs.file, programs.file_len)? };
        let piper = unsafe { path_string(programs.speech, programs.speech_len)? };
        let mut config = rptadv_media_config {
            struct_size: size_of::<rptadv_media_config>() as u32,
            abi_version: RPTADV_MEDIA_ABI_VERSION,
            executable: ffmpeg.as_ptr(),
            timeout_ms: programs.timeout_ms,
            reaper_acquire: programs.reaper_acquire,
            reaper_release: programs.reaper_release,
        };
        let mut handle = ptr::null_mut();
        // SAFETY: strings/config remain borrowed through synchronous creation.
        status(unsafe { file_api.create.unwrap()(&config, &mut handle) })?;
        let file = Context {
            handle: NonNull::new(handle).ok_or(RPTADV_MEDIA_INCOMPATIBLE_ADAPTER)?,
            destroy: file_api.destroy.unwrap(),
            step_stream: file_api.step_stream.unwrap(),
            close_stream: file_api.close_stream.unwrap(),
        };
        config.executable = piper.as_ptr();
        handle = ptr::null_mut();
        // SAFETY: as above. The first owner rolls back if the second provider rejects creation.
        status(unsafe { speech_api.create.unwrap()(&config, &mut handle) })?;
        let speech = Context {
            handle: NonNull::new(handle).ok_or(RPTADV_MEDIA_INCOMPATIBLE_ADAPTER)?,
            destroy: speech_api.destroy.unwrap(),
            step_stream: speech_api.step_stream.unwrap(),
            close_stream: speech_api.close_stream.unwrap(),
        };
        Ok(Self {
            file_api,
            speech_api,
            file: Arc::new(file),
            speech: Arc::new(speech),
        })
    }

    /// Borrow the provider-specific request and the cancellation token for one open.
    pub(super) unsafe fn open(
        &self,
        request: Request,
        cancel: *const rptadv_media_cancellation,
    ) -> Result<ProviderStream, i32> {
        let mut handle = ptr::null_mut();
        // SAFETY: the selected operation, request and pinned context always match.
        let (context, code) = match request {
            Request::File(path) if !path.is_null() => (&self.file, unsafe {
                self.file_api.open_file.unwrap()(
                    self.file.handle.as_ptr(),
                    path,
                    cancel,
                    &mut handle,
                )
            }),
            Request::ReadonlyFd(fd) => {
                (&self.file, self.open_readonly_fd(fd, cancel, &mut handle)?)
            }
            Request::Speech(text) if !text.is_null() => (&self.speech, unsafe {
                self.speech_api.open_speech.unwrap()(
                    self.speech.handle.as_ptr(),
                    text,
                    cancel,
                    &mut handle,
                )
            }),
            _ => return Err(RPTADV_MEDIA_INVALID_REQUEST),
        };
        // A misbehaving provider may still return a handle on error. Adopt it
        // first so Drop closes it while its provider context is still alive.
        let stream = ProviderStream {
            context: Arc::clone(context),
            handle,
            rate: None,
            has_pcm: false,
            eof: false,
        };
        status(code)?;
        if handle.is_null() {
            return Err(RPTADV_MEDIA_INVALID_OUTPUT);
        }
        Ok(stream)
    }
    fn open_readonly_fd(
        &self,
        fd: std::ffi::c_int,
        cancel: *const rptadv_media_cancellation,
        out: *mut *mut c_void,
    ) -> Result<i32, i32> {
        let api = self.file_api;
        let module = Module::loaded(api.open_file.unwrap() as *const () as *const c_void)?;
        for callback in [
            api.create.unwrap() as *const (),
            api.destroy.unwrap() as *const (),
            api.step_stream.unwrap() as *const (),
            api.close_stream.unwrap() as *const (),
        ] {
            module.require_same_image(callback.cast())?;
        }

        // SAFETY: this handle comes from the selected existing image; no fallback
        // to global lookup. A dependency's matching name is not a valid capability.
        let symbol = unsafe {
            dlsym(
                module.handle.as_ptr(),
                c"rptadv_file_adapter_open_readonly_fd_v1".as_ptr(),
            )
        };
        module.require_same_image(symbol.cast_const())?;
        type Open = unsafe extern "C" fn(
            *const c_void,
            std::ffi::c_int,
            *const rptadv_media_cancellation,
            *mut *mut c_void,
        ) -> i32;
        // SAFETY: this provider owns the context and publishes the named v1 ABI.
        let open = unsafe { std::mem::transmute::<*mut c_void, Open>(symbol) };
        Ok(unsafe { open(self.file.handle.as_ptr(), fd, cancel, out) })
    }
}

/// Temporary reference to the file provider already pinned by the facade caller.
struct Module {
    handle: NonNull<c_void>,
    base: *mut c_void,
}

fn image(symbol: *const c_void) -> Result<Dl_info, i32> {
    let mut info = std::mem::MaybeUninit::uninit();
    // SAFETY: dladdr only queries this address and writes one Dl_info on success.
    if symbol.is_null() || unsafe { dladdr(symbol, info.as_mut_ptr()) } == 0 {
        return Err(RPTADV_MEDIA_INCOMPATIBLE_ADAPTER);
    }
    Ok(unsafe { info.assume_init() })
}

/// A null name would select the process instead of the owner of the File callback.
fn require_image_name(name: *const c_char) -> Result<(), i32> {
    if name.is_null() {
        return Err(RPTADV_MEDIA_INCOMPATIBLE_ADAPTER);
    }
    Ok(())
}

impl Module {
    fn loaded(callback: *const c_void) -> Result<Self, i32> {
        let owner = image(callback)?;
        require_image_name(owner.dli_fname)?;
        // SAFETY: the name was supplied by the loader. NOLOAD cannot introduce a DSO.
        let handle = unsafe {
            dlopen(
                owner.dli_fname,
                (RTLD_NOLOAD | RTLD_NOW | RTLD_LOCAL) as i32,
            )
        };
        Ok(Self {
            handle: NonNull::new(handle).ok_or(RPTADV_MEDIA_INCOMPATIBLE_ADAPTER)?,
            base: owner.dli_fbase,
        })
    }

    fn require_same_image(&self, symbol: *const c_void) -> Result<(), i32> {
        (image(symbol)?.dli_fbase == self.base)
            .then_some(())
            .ok_or(RPTADV_MEDIA_INCOMPATIBLE_ADAPTER)
    }
}

impl Drop for Module {
    fn drop(&mut self) {
        // SAFETY: each successful NOLOAD acquires one temporary loader reference.
        unsafe { dlclose(self.handle.as_ptr()) };
    }
}

pub(super) enum Request {
    File(*const c_char),
    ReadonlyFd(std::ffi::c_int),
    Speech(*const rptadv_media_speech_request),
}

pub(super) struct ProviderStream {
    context: Arc<Context>,
    handle: *mut c_void,
    rate: Option<u32>,
    has_pcm: bool,
    eof: bool,
}

// SAFETY: the provider supports transferring an exclusively owned stream between workers.
unsafe impl Send for ProviderStream {}

impl Drop for ProviderStream {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: one owner retains the context throughout close, including error paths.
            unsafe { (self.context.close_stream)(self.handle) };
        }
    }
}

impl ProviderStream {
    /// Step once without blocking. Successful samples borrow a caller-owned buffer.
    pub(super) unsafe fn step(
        &mut self,
        cancel: *const rptadv_media_cancellation,
        output: *mut f32,
        capacity: usize,
    ) -> Result<rptadv_media_step, i32> {
        if self.eof {
            return Ok(rptadv_media_step {
                kind: RPTADV_MEDIA_STEP_EOF,
                sample_rate_hz: 0,
                samples: 0,
            });
        }
        let mut event = rptadv_media_step {
            kind: u32::MAX,
            sample_rate_hz: 0,
            samples: 0,
        };
        // SAFETY: one worker owns the stream. All pointers remain live during the call.
        status(unsafe {
            (self.context.step_stream)(self.handle, cancel, output, capacity, &mut event)
        })?;
        match (event.kind, event.sample_rate_hz, event.samples) {
            (RPTADV_MEDIA_STEP_PENDING, 0, 0) => {}
            (RPTADV_MEDIA_STEP_FORMAT_READY, rate @ 8000..=192000, 0) if self.rate.is_none() => {
                self.rate = Some(rate)
            }
            (RPTADV_MEDIA_STEP_SAMPLES, 0, n) if self.rate.is_some() && n > 0 && n <= capacity => {
                // SAFETY: the provider initialized its returned prefix, bounded by capacity.
                let samples = unsafe { slice::from_raw_parts(output, n) };
                if !samples
                    .iter()
                    .all(|sample| sample.is_finite() && sample.abs() <= 1.0)
                {
                    return Err(RPTADV_MEDIA_INVALID_OUTPUT);
                }
                self.has_pcm = true;
            }
            (RPTADV_MEDIA_STEP_EOF, 0, 0) if self.has_pcm => self.eof = true,
            _ => return Err(RPTADV_MEDIA_INVALID_OUTPUT),
        }
        Ok(event)
    }
}
