//! Product's native file test ends at the source rate. The controller still
//! verifies its separate conversion through the released ring to 48 kHz.
use super::*;
use std::{ffi::CString, fs, time::Duration};

unsafe extern "C" fn cancelled(context: *const c_void) -> u32 {
    u32::from(!context.is_null())
}

#[test]
fn descriptor_file_decode_uses_host_reaper_and_retains_no_temporary_files() {
    static ACQUIRED: AtomicUsize = AtomicUsize::new(0);
    static RELEASED: AtomicUsize = AtomicUsize::new(0);
    extern "C" fn acquire_reaper() {
        ACQUIRED.fetch_add(1, Ordering::Relaxed);
    }
    extern "C" fn release_reaper() {
        RELEASED.fetch_add(1, Ordering::Relaxed);
    }

    let directory =
        std::env::temp_dir().join(format!("rptadv-native-media-{}", std::process::id()));
    fs::create_dir(&directory).unwrap();
    let path = directory.join("source.wav");
    let mut wave = Vec::from(*b"RIFF\x5e\x11\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x22\x56\0\0\x44\xac\0\0\x02\0\x10\0data\x3a\x11\0\0");
    for _ in 0..2205 {
        wave.extend_from_slice(&1000_i16.to_le_bytes());
    }
    fs::write(&path, wave).unwrap();

    let (file, speech) = providers();
    let mut settings = programs(b"ffmpeg", b"missing-piper", 30_000);
    settings.reaper_acquire = Some(acquire_reaper);
    settings.reaper_release = Some(release_reaper);
    let mut owner = ptr::null_mut();
    let mut stream = ptr::null_mut();
    let text = CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
    let mut token = rptadv_media_cancellation {
        context: ptr::null(),
        is_cancelled: Some(cancelled),
    };
    let api = api();
    // SAFETY: both linked providers, our reaper hooks and all borrowed requests
    // outlive these synchronous operations and the stream is exclusively owned.
    unsafe {
        assert_eq!(
            api.create.unwrap()(&file, &speech, &settings, &mut owner),
            0
        );
        assert_eq!(
            api.open_file.unwrap()(owner, text.as_ptr(), &token, &mut stream),
            0
        );
        let mut audio = Vec::new();
        let mut chunk = [0.0; 512];
        let mut event = rptadv_media_step {
            kind: 0,
            sample_rate_hz: 0,
            samples: 0,
        };
        loop {
            assert_eq!(
                api.step_stream.unwrap()(
                    stream,
                    &token,
                    chunk.as_mut_ptr(),
                    chunk.len(),
                    &mut event
                ),
                0
            );
            match event.kind {
                RPTADV_MEDIA_STEP_PENDING => std::thread::sleep(Duration::from_millis(1)),
                RPTADV_MEDIA_STEP_FORMAT_READY => assert_eq!(event.sample_rate_hz, 22_050),
                RPTADV_MEDIA_STEP_SAMPLES => audio.extend_from_slice(&chunk[..event.samples]),
                RPTADV_MEDIA_STEP_EOF => break,
                _ => unreachable!(),
            }
        }
        api.close_stream.unwrap()(stream);
        assert_eq!(audio.len(), 2205);
        assert!((audio[1102] - 0.030517578).abs() < 0.0001);
        assert_eq!(ACQUIRED.load(Ordering::Relaxed), 1);
        assert_eq!(RELEASED.load(Ordering::Relaxed), 1);
        let request = rptadv_media_speech_request {
            text: c"hello".as_ptr(),
            model: text.as_ptr(),
            speed_percent: 100,
            level_db: 0,
        };
        assert_eq!(
            api.open_speech.unwrap()(owner, &request, &token, &mut stream),
            RPTADV_MEDIA_UNAVAILABLE
        );
        assert!(stream.is_null());
        assert_eq!(ACQUIRED.load(Ordering::Relaxed), 1);
        assert_eq!(RELEASED.load(Ordering::Relaxed), 1);
        token.context = ptr::dangling();
        assert_eq!(
            api.open_file.unwrap()(owner, text.as_ptr(), &token, &mut stream),
            RPTADV_MEDIA_CANCELLED
        );
        assert!(stream.is_null());
        api.destroy.unwrap()(owner);
    }
    fs::remove_file(path).unwrap();
    assert_eq!(fs::read_dir(&directory).unwrap().count(), 0);
    fs::remove_dir(directory).unwrap();
}

#[test]
fn readonly_fd_cancellation_matches_the_installed_file_capability() {
    use std::{io::Seek, os::fd::AsRawFd};

    let mut source = fs::File::open("Cargo.toml").unwrap();
    let fd = source.as_raw_fd();
    let (file, speech) = providers();
    let settings = programs(b"ffmpeg", b"speech", 30_000);
    let mut owner = ptr::null_mut();
    let mut stream = ptr::dangling_mut();
    let token = rptadv_media_cancellation {
        context: ptr::dangling(),
        is_cancelled: Some(cancelled),
    };
    let api = api();
    // SAFETY: this test links the installed providers directly. Inspect the optional
    // export independently for the expected status. Never call the returned address.
    unsafe {
        let name = c"rptadv_file_adapter_open_readonly_fd_v1";
        let expected = if dlsym(ptr::null_mut(), name.as_ptr()).is_null() {
            RPTADV_MEDIA_INCOMPATIBLE_ADAPTER
        } else {
            RPTADV_MEDIA_CANCELLED
        };
        assert_eq!(
            api.create.unwrap()(&file, &speech, &settings, &mut owner),
            RPTADV_MEDIA_OK
        );
        assert_eq!(
            rptadv_media_open_readonly_fd_v1(owner, fd, &token, &mut stream),
            expected
        );
        assert!(stream.is_null());
        api.destroy.unwrap()(owner);
    }
    assert_eq!(source.stream_position().unwrap(), 0);
}
