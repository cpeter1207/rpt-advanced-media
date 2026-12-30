//! Control-plane media preparation and Fluent catalog rendering.
use std::{
    ffi::{c_char, c_void},
    ptr,
};

/// Bindings come directly from this library and the installed adapter headers.
#[allow(non_camel_case_types)]
pub mod ffi {
    include!(concat!(env!("OUT_DIR"), "/abi.rs"));
}

use ffi::*;
mod catalog;
pub mod messages;
mod provider;
use provider::{NativeMediaPreparer, ProviderStream, Request};

#[cfg(test)]
#[path = "tests/descriptor.rs"]
mod tests;

/// Transfer an owner only on successful provider admission.
unsafe extern "C" fn create(
    file: *const rptadv_file_descriptor,
    speech: *const rptadv_speech_descriptor,
    programs: *const rptadv_media_programs,
    out: *mut *mut c_void,
) -> i32 {
    if out.is_null() {
        return RPTADV_MEDIA_INVALID_REQUEST;
    }
    // SAFETY: the caller provides a writable output slot disjoint from all inputs.
    unsafe { out.write(ptr::null_mut()) };
    // SAFETY: all non-null inputs back their declared sizes through this call.
    match unsafe { NativeMediaPreparer::from_descriptors(file, speech, programs) } {
        Ok(owner) => {
            // SAFETY: the caller receives exactly one matching destroy obligation.
            unsafe { out.write(Box::into_raw(Box::new(owner)).cast()) };
            RPTADV_MEDIA_OK
        }
        Err(code) => code,
    }
}

/// The caller must quiesce new opens and return the unique live handle once.
unsafe extern "C" fn destroy(owner: *mut c_void) {
    if !owner.is_null() {
        // SAFETY: the v1 caller gives back one owner allocated by create.
        drop(unsafe { Box::from_raw(owner.cast::<NativeMediaPreparer>()) });
    }
}

/// Transfer a new stream after checking its inputs and provider result.
unsafe fn open(
    owner: *const c_void,
    request: Request,
    cancel: *const rptadv_media_cancellation,
    out: *mut *mut c_void,
) -> i32 {
    if out.is_null() {
        return RPTADV_MEDIA_INVALID_REQUEST;
    }
    // SAFETY: the caller supplies an exclusive slot for this open.
    unsafe { out.write(ptr::null_mut()) };
    if owner.is_null() || cancel.is_null() || unsafe { (*cancel).is_cancelled.is_none() } {
        return RPTADV_MEDIA_INVALID_REQUEST;
    }
    // SAFETY: the owner, request and callback stay live until this call returns.
    match unsafe { (&*owner.cast::<NativeMediaPreparer>()).open(request, cancel) } {
        Ok(stream) => {
            // SAFETY: the caller gets exclusive ownership of this stream.
            unsafe { out.write(Box::into_raw(Box::new(stream)).cast()) };
            RPTADV_MEDIA_OK
        }
        Err(code) => code,
    }
}

/// Open a literal native path through the caller-selected file provider.
unsafe extern "C" fn open_file(
    owner: *const c_void,
    path: *const c_char,
    cancel: *const rptadv_media_cancellation,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: the ABI lends the terminated path for one open.
    unsafe { open(owner, Request::File(path), cancel, out) }
}

/// Open an already-authorized read-only regular descriptor on the existing file context.
///
/// # Safety
/// The v1 owner and cancellation are live, the handle output is exclusive and
/// writable, and the caller keeps the borrowed descriptor open for this call.
/// Leave the shared file offset to the provider until the stream closes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rptadv_media_open_readonly_fd_v1(
    owner: *const c_void,
    fd: std::ffi::c_int,
    cancel: *const rptadv_media_cancellation,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: standard v1 borrowed arguments, with no filesystem path.
    unsafe { open(owner, Request::ReadonlyFd(fd), cancel, out) }
}

/// Open a borrowed ABI 3 speech request without changing its wording.
unsafe extern "C" fn open_speech(
    owner: *const c_void,
    request: *const rptadv_media_speech_request,
    cancel: *const rptadv_media_cancellation,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: the complete request and its strings remain borrowed for one open.
    unsafe { open(owner, Request::Speech(request), cancel, out) }
}

/// Publish only complete validated events from the exclusively owned stream.
unsafe extern "C" fn step_stream(
    stream: *mut c_void,
    cancel: *const rptadv_media_cancellation,
    output: *mut f32,
    capacity: usize,
    result: *mut rptadv_media_step,
) -> i32 {
    if result.is_null() {
        return RPTADV_MEDIA_INVALID_REQUEST;
    }
    // SAFETY: the caller lends separate output and event storage.
    unsafe {
        result.write(rptadv_media_step {
            kind: RPTADV_MEDIA_STEP_PENDING,
            sample_rate_hz: 0,
            samples: 0,
        })
    };
    if stream.is_null()
        || cancel.is_null()
        || unsafe { (*cancel).is_cancelled.is_none() }
        || output.is_null()
        || capacity == 0
        || capacity > isize::MAX as usize / size_of::<f32>()
    {
        return RPTADV_MEDIA_INVALID_REQUEST;
    }
    // SAFETY: only this caller owns the stream and the writable PCM span.
    match unsafe { (&mut *stream.cast::<ProviderStream>()).step(cancel, output, capacity) } {
        Ok(event) => {
            // SAFETY: the same exclusive slot stays writable until return.
            unsafe { result.write(event) };
            RPTADV_MEDIA_OK
        }
        Err(code) => code,
    }
}

/// Retire a single stream and release its provider context after close.
unsafe extern "C" fn close_stream(stream: *mut c_void) {
    if !stream.is_null() {
        // SAFETY: exactly one caller owns the handle returned by open.
        drop(unsafe { Box::from_raw(stream.cast::<ProviderStream>()) });
    }
}

static API: rptadv_media_descriptor = rptadv_media_descriptor {
    struct_size: size_of::<rptadv_media_descriptor>() as u32,
    abi_version: RPTADV_MEDIA_PREPARER_ABI_VERSION,
    capability: *b"rptadv.media\0\0\0\0",
    create: Some(create),
    destroy: Some(destroy),
    open_file: Some(open_file),
    open_speech: Some(open_speech),
    step_stream: Some(step_stream),
    close_stream: Some(close_stream),
};

/// Borrow the immutable preparation interface for the loaded DSO's lifetime.
#[unsafe(no_mangle)]
pub extern "C" fn rptadv_media_descriptor_v1() -> *const rptadv_media_descriptor {
    ptr::addr_of!(API)
}

#[cfg(test)]
#[path = "tests/messages.rs"]
mod messages_tests;
