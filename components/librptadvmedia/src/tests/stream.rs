//! Exercise the Product stream event and ownership cases via the published ABI.
use super::*;
use std::{cell::RefCell, collections::VecDeque};

const PENDING: u32 = RPTADV_MEDIA_STEP_PENDING;
const FORMAT: u32 = RPTADV_MEDIA_STEP_FORMAT_READY;
const SAMPLES: u32 = RPTADV_MEDIA_STEP_SAMPLES;
const EOF: u32 = RPTADV_MEDIA_STEP_EOF;

#[derive(Default)]
struct Fixture {
    status: i32,
    empty: bool,
    events: VecDeque<(rptadv_media_step, f32)>,
    closes: usize,
    destroys: usize,
}

thread_local! {
    static STATE:RefCell<Fixture> = RefCell::new(Fixture::default());
}

fn event(kind: u32, sample_rate_hz: u32, samples: usize) -> rptadv_media_step {
    rptadv_media_step {
        kind,
        sample_rate_hz,
        samples,
    }
}

fn queue(values: &[(u32, u32, usize)]) {
    STATE.with_borrow_mut(|state| {
        state.events = values
            .iter()
            .map(|&(kind, rate, n)| (event(kind, rate, n), 0.5))
            .collect();
    });
}

unsafe extern "C" fn create(_: *const rptadv_media_config, out: *mut *mut c_void) -> i32 {
    unsafe { out.write(ptr::dangling_mut()) };
    0
}

unsafe extern "C" fn destroy(_: *mut c_void) {
    STATE.with_borrow_mut(|state| state.destroys += 1);
}

unsafe extern "C" fn close(_: *mut c_void) {
    STATE.with_borrow_mut(|state| state.closes += 1);
}

unsafe extern "C" fn open_file(
    _: *const c_void,
    _: *const c_char,
    _: *const rptadv_media_cancellation,
    out: *mut *mut c_void,
) -> i32 {
    STATE.with_borrow(|state| {
        if !state.empty {
            unsafe { out.write(ptr::dangling_mut()) };
        }
        state.status
    })
}

unsafe extern "C" fn open_speech(
    _: *const c_void,
    request: *const rptadv_media_speech_request,
    _: *const rptadv_media_cancellation,
    out: *mut *mut c_void,
) -> i32 {
    let request = unsafe { &*request };
    if request.speed_percent != 100
        || request.level_db != 0
        || unsafe { CStr::from_ptr(request.text) } != c"literal ${time}; $(not a command)"
    {
        return RPTADV_MEDIA_INVALID_REQUEST;
    }
    unsafe { out.write(ptr::dangling_mut()) };
    0
}

unsafe extern "C" fn step(
    _: *mut c_void,
    _: *const rptadv_media_cancellation,
    output: *mut f32,
    capacity: usize,
    result: *mut rptadv_media_step,
) -> i32 {
    STATE.with_borrow_mut(|state| {
        let Some((next, value)) = state.events.pop_front() else {
            return RPTADV_MEDIA_PROCESS_FAILED;
        };
        if next.kind == SAMPLES && next.samples == 1 && capacity != 0 {
            unsafe { output.write(value) };
        }
        unsafe { result.write(next) };
        0
    })
}

unsafe extern "C" fn never_cancelled(_: *const c_void) -> u32 {
    0
}

fn token() -> rptadv_media_cancellation {
    rptadv_media_cancellation {
        context: ptr::null(),
        is_cancelled: Some(never_cancelled),
    }
}

fn owner() -> *mut c_void {
    STATE.with_borrow_mut(|state| *state = Fixture::default());
    let (mut file, mut speech) = providers();
    file.create = Some(create);
    file.destroy = Some(destroy);
    file.step_stream = Some(step);
    file.close_stream = Some(close);
    file.open_file = Some(open_file);
    speech.create = Some(create);
    speech.destroy = Some(destroy);
    speech.step_stream = Some(step);
    speech.close_stream = Some(close);
    speech.open_speech = Some(open_speech);
    let mut owner = ptr::null_mut();
    assert_eq!(
        unsafe {
            api().create.unwrap()(&file, &speech, &programs(b"file", b"speech", 1), &mut owner)
        },
        0
    );
    assert!(!owner.is_null());
    owner
}

fn file(owner: *mut c_void) -> *mut c_void {
    let mut stream = ptr::null_mut();
    assert_eq!(
        unsafe { api().open_file.unwrap()(owner, c"file".as_ptr(), &token(), &mut stream) },
        0
    );
    assert!(!stream.is_null());
    stream
}

fn read(stream: *mut c_void) -> Result<(u32, u32, usize), i32> {
    let mut output = 0.0;
    let mut result = event(99, 1, 1);
    let code = unsafe { api().step_stream.unwrap()(stream, &token(), &mut output, 1, &mut result) };
    let values = (result.kind, result.sample_rate_hz, result.samples);
    if code != 0 {
        assert_eq!(values, (PENDING, 0, 0));
        return Err(code);
    }
    if result.kind == SAMPLES {
        assert_eq!(output, 0.5);
    }
    Ok(values)
}

#[test]
fn stream_preserves_provider_clock_and_rejects_invalid_sample_events() {
    let owner = owner();
    for invalid in [
        (SAMPLES, 0, 1),
        (EOF, 0, 0),
        (FORMAT, 7999, 0),
        (FORMAT, 192001, 0),
        (PENDING, 1, 0),
        (99, 0, 0),
    ] {
        let stream = file(owner);
        queue(&[(PENDING, 0, 0), invalid]);
        assert_eq!(read(stream), Ok((PENDING, 0, 0)));
        assert_eq!(read(stream), Err(RPTADV_MEDIA_INVALID_OUTPUT));
        unsafe { api().close_stream.unwrap()(stream) };
    }
    for next in [
        (SAMPLES, 0, 1),
        (SAMPLES, 24000, 1),
        (SAMPLES, 0, 0),
        (FORMAT, 48000, 0),
        (SAMPLES, 0, 2),
    ] {
        let stream = file(owner);
        queue(&[
            (PENDING, 0, 0),
            (FORMAT, 48000, 0),
            (PENDING, 0, 0),
            next,
            (PENDING, 0, 0),
            (EOF, 0, 0),
        ]);
        assert_eq!(read(stream), Ok((PENDING, 0, 0)));
        assert_eq!(read(stream), Ok((FORMAT, 48000, 0)));
        assert_eq!(read(stream), Ok((PENDING, 0, 0)));
        if next == (SAMPLES, 0, 1) {
            assert_eq!(read(stream), Ok(next));
            assert_eq!(read(stream), Ok((PENDING, 0, 0)));
            assert_eq!(read(stream), Ok((EOF, 0, 0)));
            assert_eq!(read(stream), Ok((EOF, 0, 0)));
        } else {
            assert_eq!(read(stream), Err(RPTADV_MEDIA_INVALID_OUTPUT));
        }
        unsafe { api().close_stream.unwrap()(stream) };
    }
    for sample in [f32::NAN, 1.1, -1.1] {
        let stream = file(owner);
        queue(&[(FORMAT, 8000, 0)]);
        STATE.with_borrow_mut(|state| state.events.push_back((event(SAMPLES, 0, 1), sample)));
        assert_eq!(read(stream), Ok((FORMAT, 8000, 0)));
        assert_eq!(read(stream), Err(RPTADV_MEDIA_INVALID_OUTPUT));
        unsafe { api().close_stream.unwrap()(stream) };
    }
    unsafe { api().destroy.unwrap()(owner) };
}

#[test]
fn malformed_and_failed_outputs_release_handles_once_and_keep_error_meaning() {
    let owner = owner();
    for code in [-1, -2, -3, -4, -5, -6, -7, -99] {
        STATE.with_borrow_mut(|state| state.status = code);
        let mut handle = ptr::dangling_mut();
        assert_eq!(
            unsafe { api().open_file.unwrap()(owner, c"file".as_ptr(), &token(), &mut handle) },
            if code == -99 {
                RPTADV_MEDIA_INCOMPATIBLE_ADAPTER
            } else {
                code
            }
        );
        assert!(handle.is_null());
    }
    STATE.with_borrow_mut(|state| state.status = 0);
    let first = file(owner);
    queue(&[(EOF, 0, 0)]);
    assert_eq!(read(first), Err(RPTADV_MEDIA_INVALID_OUTPUT));
    unsafe { api().close_stream.unwrap()(first) };
    STATE.with_borrow_mut(|state| {
        assert_eq!(state.closes, 9);
        state.empty = true;
        state.status = 0;
    });
    let mut stream = ptr::dangling_mut();
    assert_eq!(
        unsafe { api().open_file.unwrap()(owner, c"file".as_ptr(), &token(), &mut stream) },
        RPTADV_MEDIA_INVALID_OUTPUT
    );
    assert!(stream.is_null());
    STATE.with_borrow_mut(|state| {
        assert_eq!(state.closes, 9);
        state.empty = false;
    });
    for (closes, events) in [
        (10, vec![(EOF, 0, 0)]),
        (11, vec![(PENDING, 0, 0), (EOF, 0, 0)]),
        (12, vec![(SAMPLES, 0, 2)]),
        (13, vec![]),
    ] {
        let stream = file(owner);
        queue(&events);
        if closes == 11 {
            assert_eq!(read(stream), Ok((PENDING, 0, 0)));
        }
        assert_eq!(
            read(stream),
            Err(if events.is_empty() {
                RPTADV_MEDIA_PROCESS_FAILED
            } else {
                RPTADV_MEDIA_INVALID_OUTPUT
            })
        );
        unsafe { api().close_stream.unwrap()(stream) };
        STATE.with_borrow(|state| assert_eq!(state.closes, closes));
    }
    unsafe { api().destroy.unwrap()(owner) };
}

#[test]
fn finite_speech_stream_retains_context_and_returns_source_pcm_incrementally() {
    let owner = owner();
    let request = rptadv_media_speech_request {
        text: c"literal ${time}; $(not a command)".as_ptr(),
        model: c"voice".as_ptr(),
        speed_percent: 100,
        level_db: 0,
    };
    let mut stream = ptr::null_mut();
    assert_eq!(
        unsafe { api().open_speech.unwrap()(owner, &request, &token(), &mut stream) },
        0
    );
    unsafe { api().destroy.unwrap()(owner) };
    STATE.with_borrow(|state| assert_eq!(state.destroys, 1));
    queue(&[(FORMAT, 22050, 0), (SAMPLES, 0, 1), (EOF, 0, 0)]);
    assert_eq!(read(stream), Ok((FORMAT, 22050, 0)));
    assert_eq!(read(stream), Ok((SAMPLES, 0, 1)));
    assert_eq!(read(stream), Ok((EOF, 0, 0)));
    unsafe { api().close_stream.unwrap()(stream) };
    STATE.with_borrow(|state| assert_eq!((state.destroys, state.closes), (2, 1)));
}

#[test]
fn reject_invalid_stream_arguments_and_clear_the_event_before_use() {
    let api = api();
    let owner = owner();
    let stream = file(owner);
    let cancel = token();
    let broken = rptadv_media_cancellation {
        context: ptr::null(),
        is_cancelled: None,
    };
    let path = c"file".as_ptr();
    let mut failed = ptr::dangling_mut();
    let mut result = event(99, 1, 1);
    let mut pcm = 0.0;
    let buf = ptr::from_mut(&mut pcm);
    unsafe {
        assert_eq!(
            api.open_file.unwrap()(owner, path, &cancel, ptr::null_mut()),
            RPTADV_MEDIA_INVALID_REQUEST
        );
        assert_eq!(
            api.open_file.unwrap()(ptr::null(), path, &cancel, &mut failed),
            RPTADV_MEDIA_INVALID_REQUEST
        );
        assert_eq!(
            api.open_file.unwrap()(owner, ptr::null(), &cancel, &mut failed),
            RPTADV_MEDIA_INVALID_REQUEST
        );
        assert_eq!(
            api.open_speech.unwrap()(owner, ptr::null(), &cancel, &mut failed),
            RPTADV_MEDIA_INVALID_REQUEST
        );
        for token in [ptr::null(), &broken] {
            assert_eq!(
                api.open_file.unwrap()(owner, path, token, &mut failed),
                RPTADV_MEDIA_INVALID_REQUEST
            );
        }
        assert!(failed.is_null());
        assert_eq!(
            api.step_stream.unwrap()(stream, &cancel, buf, 1, ptr::null_mut()),
            RPTADV_MEDIA_INVALID_REQUEST
        );
        for (handle, control, output, len) in [
            (ptr::null_mut(), ptr::from_ref(&cancel), buf, 1),
            (stream, ptr::null(), buf, 1),
            (stream, &broken, buf, 1),
            (stream, &cancel, ptr::null_mut(), 1),
            (stream, &cancel, buf, 0),
            (stream, &cancel, buf, usize::MAX),
        ] {
            assert_eq!(
                api.step_stream.unwrap()(handle, control, output, len, &mut result),
                RPTADV_MEDIA_INVALID_REQUEST
            );
            assert_eq!(
                (result.kind, result.sample_rate_hz, result.samples),
                (PENDING, 0, 0)
            );
        }
        api.close_stream.unwrap()(stream);
        api.destroy.unwrap()(owner);
    }
}

#[test]
fn readonly_fd_rejects_unbacked_and_mixed_provider_tables() {
    use std::{fs::File, io::Seek, os::fd::AsRawFd};

    let mut source = File::open("Cargo.toml").unwrap();
    let fd = source.as_raw_fd();
    let (mut file, speech) = providers();
    // The signature is correct, but this callback belongs to the test executable.
    file.step_stream = Some(step);
    let settings = programs(b"ffmpeg", b"speech", 30_000);
    let mut mixed = ptr::null_mut();
    let api = api();
    // SAFETY: both tables and the borrowed file stay live through each open.
    unsafe {
        assert_eq!(
            api.create.unwrap()(&file, &speech, &settings, &mut mixed),
            RPTADV_MEDIA_OK
        );
        // The existing in-process provider has no FD entry point of its own.
        for context in [owner(), mixed] {
            let mut stream = ptr::dangling_mut();
            assert_eq!(
                rptadv_media_open_readonly_fd_v1(context, fd, &token(), &mut stream),
                RPTADV_MEDIA_INCOMPATIBLE_ADAPTER
            );
            assert!(stream.is_null());
            api.destroy.unwrap()(context);
            assert_eq!(source.stream_position().unwrap(), 0);
        }
    }
}
