//! Exercise the optional descriptor operation without requiring it from the installed File DSO.
use super::*;
use std::{
    ffi::CString,
    fs,
    io::Seek,
    os::{fd::AsRawFd, unix::fs::DirBuilderExt},
    path::PathBuf,
    process::Command,
};

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

unsafe extern "C" fn cancelled(context: *const c_void) -> u32 {
    u32::from(!context.is_null())
}

#[test]
fn readonly_fd_uses_the_selected_dso_until_stream_close() {
    // Use the test target's executable filesystem, including on noexec /tmp hosts.
    let name = format!("rptadv-fd-provider-{}", std::process::id());
    let root = std::env::current_exe().unwrap().with_file_name(name);
    fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
    let fixture = Fixture(root);
    let library = fixture.0.join("provider.so");
    let status = Command::new("cc")
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror"])
        .args(["-shared", "-fPIC", "-Iinclude", "-I"])
        .arg(option_env!("RPTADV_INCLUDE_DIR").unwrap_or("/usr/include"))
        .args(["tests/readonly_fd_provider.c", "-o"])
        .arg(&library)
        .status()
        .unwrap();
    assert!(status.success());
    let path = CString::new(library.as_os_str().as_encoded_bytes()).unwrap();
    let input = fixture.0.join("sample");
    fs::write(&input, 0.5_f32.to_ne_bytes()).unwrap();
    let mut source = fs::File::open(&input).unwrap();
    fs::remove_file(input).unwrap();
    let fd = source.as_raw_fd();
    let (_, speech) = providers();
    let settings = programs(b"unused", b"speech", 30_000);
    let mut token = rptadv_media_cancellation {
        context: ptr::dangling(),
        is_cancelled: Some(cancelled),
    };
    let mut owner = ptr::null_mut();
    let mut stream = ptr::dangling_mut();
    let api = api();
    // SAFETY: local lookup uses data exports of the exact types declared by the fixture.
    // Both provider images stay pinned until the stream and its retained context retire.
    unsafe {
        let handle = dlopen(path.as_ptr(), (RTLD_NOW | RTLD_LOCAL) as i32);
        assert!(!handle.is_null());
        let table = dlsym(handle, c"rptadv_test_file".as_ptr()).cast::<rptadv_file_descriptor>();
        let retired = dlsym(handle, c"rptadv_test_retired".as_ptr()).cast::<u32>();
        assert!(!table.is_null() && !retired.is_null());
        assert_eq!(
            api.create.unwrap()(table, &speech, &settings, &mut owner),
            RPTADV_MEDIA_OK
        );
        assert_eq!(
            rptadv_media_open_readonly_fd_v1(owner, fd, &token, &mut stream),
            RPTADV_MEDIA_CANCELLED
        );
        assert!(stream.is_null());
        assert_eq!(source.stream_position().unwrap(), 0);
        token.context = ptr::null();
        assert_eq!(
            rptadv_media_open_readonly_fd_v1(owner, fd, &token, &mut stream),
            RPTADV_MEDIA_OK
        );
        assert!(!stream.is_null());
        assert_eq!(source.stream_position().unwrap(), 4);
        drop(source);
        api.destroy.unwrap()(owner);

        let mut sample = 0.0;
        let mut event = rptadv_media_step {
            kind: 0,
            sample_rate_hz: 0,
            samples: 0,
        };
        let step = api.step_stream.unwrap();
        for expected in [
            (RPTADV_MEDIA_STEP_FORMAT_READY, 22_050, 0),
            (RPTADV_MEDIA_STEP_SAMPLES, 0, 1),
            (RPTADV_MEDIA_STEP_EOF, 0, 0),
        ] {
            let status = step(stream, &token, &mut sample, 1, &mut event);
            assert_eq!(status, RPTADV_MEDIA_OK);
            assert_eq!((event.kind, event.sample_rate_hz, event.samples), expected);
            if event.kind == RPTADV_MEDIA_STEP_SAMPLES {
                assert_eq!(sample, 0.5);
            }
        }
        api.close_stream.unwrap()(stream);
        assert_eq!(*retired, 1);
        assert_eq!(dlclose(handle), 0);
    }
}
