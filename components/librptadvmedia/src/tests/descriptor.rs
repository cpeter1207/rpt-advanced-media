//! The original Product ownership and incompatible table cases run against the
//! installed adapter DSOs. Test-only link attributes never bind a production DSO.
use super::*;
use std::{
    ffi::CStr,
    sync::atomic::{AtomicUsize, Ordering},
};

#[link(name = "rptadv_file_adapter")]
#[link(name = "rptadv_speech_adapter")]
unsafe extern "C" {}

fn api() -> &'static rptadv_media_descriptor {
    // SAFETY: the descriptor is immutable and lives for the full test binary.
    unsafe { &*rptadv_media_descriptor_v1() }
}

fn providers() -> (rptadv_file_descriptor, rptadv_speech_descriptor) {
    // SAFETY: both linked providers return fixed ABI 3 tables for their DSO lifetime.
    unsafe {
        (
            rptadv_file_adapter_descriptor().read(),
            rptadv_speech_adapter_descriptor().read(),
        )
    }
}

fn programs(file: &[u8], speech: &[u8], timeout_ms: u32) -> rptadv_media_programs {
    rptadv_media_programs {
        struct_size: size_of::<rptadv_media_programs>() as u32,
        timeout_ms,
        file: file.as_ptr(),
        file_len: file.len(),
        speech: speech.as_ptr(),
        speech_len: speech.len(),
        reaper_acquire: None,
        reaper_release: None,
    }
}

fn check_create(
    file: *const rptadv_file_descriptor,
    speech: *const rptadv_speech_descriptor,
    settings: *const rptadv_media_programs,
) -> i32 {
    let mut owner = ptr::dangling_mut();
    let status = unsafe { api().create.unwrap()(file, speech, settings, &mut owner) };
    if status == 0 {
        assert!(!owner.is_null());
        unsafe { api().destroy.unwrap()(owner) };
    } else {
        assert!(owner.is_null());
    }
    status
}

#[test]
fn incompatible_media_tables_are_rejected_before_context_creation() {
    let (file, speech) = providers();
    let settings = programs(b"unused", b"unused", 1);
    let open = |file: *const rptadv_file_descriptor, speech: *const rptadv_speech_descriptor| {
        check_create(file, speech, &settings)
    };
    assert_eq!(open(&file, &speech), 0);
    let prefix = [8_u32, RPTADV_MEDIA_ABI_VERSION];
    for (f, s) in [
        (ptr::null(), ptr::from_ref(&speech)),
        (ptr::from_ref(&file), ptr::null()),
        (prefix.as_ptr().cast(), ptr::from_ref(&speech)),
        (ptr::from_ref(&file), prefix.as_ptr().cast()),
    ] {
        assert_eq!(open(f, s), RPTADV_MEDIA_INCOMPATIBLE_ADAPTER);
    }
    let mut invalid = [file; 8];
    invalid[0].abi_version = 99;
    invalid[1].capability[0] = 0;
    invalid[2].create = None;
    invalid[3].destroy = None;
    invalid[4].open_file = None;
    invalid[5].step_stream = None;
    invalid[6].close_stream = None;
    invalid[7].struct_size = 8;
    for table in invalid {
        assert_eq!(
            open(ptr::from_ref(&table), ptr::from_ref(&speech)),
            RPTADV_MEDIA_INCOMPATIBLE_ADAPTER
        );
    }
    let mut invalid = [speech; 8];
    invalid[0].abi_version = 99;
    invalid[1].capability[0] = 0;
    invalid[2].create = None;
    invalid[3].destroy = None;
    invalid[4].open_speech = None;
    invalid[5].step_stream = None;
    invalid[6].close_stream = None;
    invalid[7].struct_size = 8;
    for table in invalid {
        assert_eq!(
            open(ptr::from_ref(&file), ptr::from_ref(&table)),
            RPTADV_MEDIA_INCOMPATIBLE_ADAPTER
        );
    }

    for input in [
        programs(b"bad\0path", b"unused", 1),
        programs(b"unused", b"bad\0piper", 1),
        programs(b"unused", b"unused", 0),
        programs(b"", b"speech", 1),
        programs(b"file", b"", 1),
    ] {
        assert_eq!(
            check_create(&file, &speech, &input),
            RPTADV_MEDIA_INVALID_REQUEST
        );
    }
    unsafe extern "C" fn empty_file_context(
        _: *const rptadv_media_config,
        _: *mut *mut c_void,
    ) -> i32 {
        0
    }
    unsafe extern "C" fn empty_speech_context(
        _: *const rptadv_media_config,
        _: *mut *mut c_void,
    ) -> i32 {
        0
    }
    unsafe extern "C" fn reject_file(_: *const rptadv_media_config, _: *mut *mut c_void) -> i32 {
        RPTADV_MEDIA_IO
    }
    let mut f = file;
    f.create = Some(reject_file);
    assert_eq!(open(&f, &speech), RPTADV_MEDIA_IO);
    f.create = Some(empty_file_context);
    assert_eq!(
        open(ptr::from_ref(&f), ptr::from_ref(&speech)),
        RPTADV_MEDIA_INCOMPATIBLE_ADAPTER
    );
    let mut s = speech;
    s.create = Some(empty_speech_context);
    assert_eq!(
        open(ptr::from_ref(&file), ptr::from_ref(&s)),
        RPTADV_MEDIA_INCOMPATIBLE_ADAPTER
    );
}

#[test]
fn second_provider_creation_failure_destroys_only_the_first_owned_context() {
    static DESTROYED: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn create(
        config: *const rptadv_media_config,
        output: *mut *mut c_void,
    ) -> i32 {
        assert_eq!(
            unsafe { CStr::from_ptr((*config).executable) },
            c"file-only"
        );
        unsafe {
            *output = std::ptr::dangling_mut::<c_void>();
        }
        0
    }
    unsafe extern "C" fn destroy(context: *mut c_void) {
        assert_eq!(context as usize, 1);
        DESTROYED.fetch_add(1, Ordering::Relaxed);
    }
    unsafe extern "C" fn reject(config: *const rptadv_media_config, _: *mut *mut c_void) -> i32 {
        assert_eq!(
            unsafe { CStr::from_ptr((*config).executable) },
            c"speech-only"
        );
        -3
    }
    let (mut file, mut speech) = providers();
    file.create = Some(create);
    file.destroy = Some(destroy);
    speech.create = Some(reject);
    assert_eq!(
        check_create(&file, &speech, &programs(b"file-only", b"speech-only", 1)),
        RPTADV_MEDIA_IO
    );
    assert_eq!(DESTROYED.load(Ordering::Relaxed), 1);
}

#[path = "native.rs"]
mod native;

#[path = "readonly_fd.rs"]
mod readonly_fd;

#[path = "stream.rs"]
mod stream;

#[test]
fn invalid_configuration_and_empty_outputs_never_create_a_provider() {
    let api = api();
    assert_eq!(
        api.struct_size as usize,
        size_of::<rptadv_media_descriptor>()
    );
    assert_eq!(api.abi_version, 1);
    assert_eq!(api.capability, *b"rptadv.media\0\0\0\0");
    let (file, speech) = providers();
    let settings = programs(b"ffmpeg", b"speech", 1);
    let mut short = settings;
    short.struct_size = 4;
    let mut null = settings;
    null.speech = ptr::null();
    let mut long = settings;
    long.file_len = usize::MAX;
    unsafe extern "C" fn reaper() {}
    let mut partial = settings;
    partial.reaper_acquire = Some(reaper);
    for option in [ptr::null(), &short, &null, &long, &partial] {
        assert_eq!(
            check_create(&file, &speech, option),
            RPTADV_MEDIA_INVALID_REQUEST
        );
    }
    assert_eq!(
        unsafe { api.create.unwrap()(&file, &speech, &settings, ptr::null_mut()) },
        RPTADV_MEDIA_INVALID_REQUEST
    );
    unsafe {
        api.destroy.unwrap()(ptr::null_mut());
        api.close_stream.unwrap()(ptr::null_mut());
    }
}
