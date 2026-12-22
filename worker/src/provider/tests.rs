use super::*;
use ffi::{rptadv_file_adapter_descriptor, rptadv_speech_adapter_descriptor};
use std::{
    ffi::CStr,
    sync::atomic::{AtomicUsize, Ordering},
};

#[test]
fn incompatible_preparation_descriptor_is_rejected_before_create() {
    let prefix = [8_u32, 1];
    let check = |pointer| {
        // SAFETY: each test input backs its advertised readable prefix.
        assert!(matches!(
            unsafe { preparation_api(pointer) },
            Err(MediaError::IncompatibleAdapter)
        ));
    };
    check(ptr::null());
    check(prefix.as_ptr().cast());
    // SAFETY: the dynamically linked library provides its full immutable v1 table.
    let api = unsafe { preparation_api(ffi::rptadv_media_descriptor_v1()) }.unwrap();
    let mut invalid = [api; 8];
    invalid[0].abi_version += 1;
    invalid[1].capability[15] = 1;
    invalid[2].create = None;
    invalid[3].destroy = None;
    invalid[4].open_file = None;
    invalid[5].open_speech = None;
    invalid[6].step_stream = None;
    invalid[7].close_stream = None;
    for table in invalid {
        check(ptr::from_ref(&table));
    }
}

#[test]
fn incompatible_media_tables_are_rejected_before_context_creation() {
    let path = Path::new("unused");
    let file = unsafe { rptadv_file_adapter_descriptor().read() };
    let speech = unsafe { rptadv_speech_adapter_descriptor().read() };
    let open = |file: *const ffi::rptadv_file_descriptor,
                speech: *const ffi::rptadv_speech_descriptor| unsafe {
        Context::from_descriptors(file.cast(), speech.cast(), path, path, 1)
    };
    let prefix = [8_u32, file.abi_version];
    for (f, s) in [
        (ptr::null(), ptr::from_ref(&speech)),
        (ptr::from_ref(&file), ptr::null()),
        (prefix.as_ptr().cast(), ptr::from_ref(&speech)),
        (ptr::from_ref(&file), prefix.as_ptr().cast()),
    ] {
        assert!(matches!(open(f, s), Err(MediaError::IncompatibleAdapter)));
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
        let error = open(ptr::from_ref(&table), ptr::from_ref(&speech))
            .err()
            .unwrap();
        assert_eq!(error, MediaError::IncompatibleAdapter);
        assert_eq!(crate::outcome(Err(error)).0, "unavailable");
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
        assert!(matches!(
            open(ptr::from_ref(&file), ptr::from_ref(&table)),
            Err(MediaError::IncompatibleAdapter)
        ));
    }
    for (ffmpeg, piper, timeout) in [
        (Path::new("bad\0path"), path, 1),
        (path, Path::new("bad\0piper"), 1),
        (path, path, 0),
    ] {
        assert!(matches!(
            Context::new(ffmpeg, piper, timeout),
            Err(MediaError::InvalidRequest)
        ));
    }
    unsafe extern "C" fn empty_file_context(
        _: *const ffi::rptadv_media_config,
        _: *mut *mut c_void,
    ) -> i32 {
        0
    }
    unsafe extern "C" fn empty_speech_context(
        _: *const ffi::rptadv_media_config,
        _: *mut *mut c_void,
    ) -> i32 {
        0
    }
    let mut f = file;
    f.create = Some(empty_file_context);
    assert!(matches!(
        open(ptr::from_ref(&f), ptr::from_ref(&speech)),
        Err(MediaError::IncompatibleAdapter)
    ));
    let mut s = speech;
    s.create = Some(empty_speech_context);
    assert!(matches!(
        open(ptr::from_ref(&file), ptr::from_ref(&s)),
        Err(MediaError::IncompatibleAdapter)
    ));
}

#[test]
fn second_provider_creation_failure_destroys_only_the_first_owned_context() {
    static DESTROYED: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn create(
        config: *const ffi::rptadv_media_config,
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
    unsafe extern "C" fn reject(
        config: *const ffi::rptadv_media_config,
        _: *mut *mut c_void,
    ) -> i32 {
        assert_eq!(
            unsafe { CStr::from_ptr((*config).executable) },
            c"speech-only"
        );
        -3
    }
    let mut file = unsafe { rptadv_file_adapter_descriptor().read() };
    let mut speech = unsafe { rptadv_speech_adapter_descriptor().read() };
    file.create = Some(create);
    file.destroy = Some(destroy);
    speech.create = Some(reject);
    assert!(matches!(
        unsafe {
            Context::from_descriptors(
                ptr::from_ref(&file).cast(),
                ptr::from_ref(&speech).cast(),
                Path::new("file-only"),
                Path::new("speech-only"),
                1,
            )
        },
        Err(MediaError::Io)
    ));
    assert_eq!(DESTROYED.load(Ordering::Relaxed), 1);
}

#[test]
fn stream_preserves_provider_clock_and_rejects_invalid_sample_events() {
    use ffi::{
        rptadv_media_step_kind_RPTADV_MEDIA_STEP_EOF as EOF,
        rptadv_media_step_kind_RPTADV_MEDIA_STEP_FORMAT_READY as FORMAT,
        rptadv_media_step_kind_RPTADV_MEDIA_STEP_PENDING as PENDING,
        rptadv_media_step_kind_RPTADV_MEDIA_STEP_SAMPLES as SAMPLES,
    };
    type Events = std::vec::IntoIter<ffi::rptadv_media_step>;
    unsafe extern "C" fn step(
        stream: *mut c_void,
        _: *const ffi::rptadv_media_cancellation,
        output: *mut f32,
        _: usize,
        event: *mut ffi::rptadv_media_step,
    ) -> i32 {
        // SAFETY: the stream borrows this fixture's live iterator and writable output.
        // v1 retains the terminal event. The file or speech provider itself stops at EOF.
        let next =
            unsafe { (&mut *stream.cast::<Events>()).next() }.unwrap_or(ffi::rptadv_media_step {
                kind: EOF,
                sample_rate_hz: 0,
                samples: 0,
            });
        unsafe {
            if next.kind == SAMPLES && next.samples != 0 {
                *output = 0.5;
            }
            *event = next;
        }
        0
    }
    unsafe extern "C" fn no_op(_: *mut c_void) {}
    // Replace only the consumer-facing stream callbacks to exercise a broken v1 peer.
    let mut context = Context::new(Path::new("unused"), Path::new("unused"), 1).unwrap();
    let api = &mut Arc::get_mut(&mut context).unwrap().api;
    api.step_stream = Some(step);
    api.close_stream = Some(no_op);
    let control = closure_cancellation(&|| false);
    let pending = || ffi::rptadv_media_step {
        kind: PENDING,
        sample_rate_hz: 0,
        samples: 0,
    };
    let mut block = [0.0];
    assert!(matches!(
        context.open(|_| 0),
        Err(MediaError::InvalidOutput)
    ));
    for (kind, samples) in [(SAMPLES, 1), (EOF, 0)] {
        let mut events = vec![
            pending(),
            ffi::rptadv_media_step {
                kind,
                sample_rate_hz: 0,
                samples,
            },
        ]
        .into_iter();
        let mut stream = context
            .open(|out| {
                // SAFETY: the stream uses this live iterator only in this block.
                unsafe { *out = std::ptr::from_mut(&mut events).cast() };
                0
            })
            .unwrap();

        let error = stream.await_format(&control).unwrap_err();
        assert_eq!(error, MediaError::InvalidOutput);
        assert_eq!(crate::outcome(Err(error)).0, "failed");
        assert!(stream.rate.is_none());
    }

    for (kind, sample_rate_hz, samples) in [
        (SAMPLES, 0, 1),
        (SAMPLES, 0, 2),
        (SAMPLES, 24_000, 1),
        (SAMPLES, 0, 0),
        (FORMAT, 48_000, 0),
    ] {
        let mut events = vec![
            pending(),
            ffi::rptadv_media_step {
                kind: FORMAT,
                sample_rate_hz: 48_000,
                samples: 0,
            },
            pending(),
            ffi::rptadv_media_step {
                kind,
                sample_rate_hz,
                samples,
            },
            pending(),
            ffi::rptadv_media_step {
                kind: EOF,
                sample_rate_hz: 0,
                samples: 0,
            },
        ]
        .into_iter();
        let mut stream = context
            .open(|out| {
                // SAFETY: the output slot and event iterator outlive the open call.
                unsafe { *out = std::ptr::from_mut(&mut events).cast() };
                0
            })
            .unwrap();
        assert!(matches!(
            stream.step(&mut [], &control),
            Err(MediaError::InvalidRequest)
        ));
        stream.await_format(&control).unwrap();
        assert_eq!(stream.rate, Some(48_000));
        if (kind, sample_rate_hz, samples) == (SAMPLES, 0, 1) {
            assert_eq!(stream.blocking_read(&mut block, &control), Ok(1));
            assert_eq!(block, [0.5]);
            assert_eq!(stream.blocking_read(&mut block, &control), Ok(0));
            assert_eq!(stream.blocking_read(&mut block, &control), Ok(0));
        } else {
            assert_eq!(
                stream.blocking_read(&mut block, &control),
                Err(MediaError::InvalidOutput)
            );
        }
    }
}

#[test]
fn bounded_output_and_provider_error_meaning() {
    for (code, error) in [
        (-1, MediaError::InvalidRequest),
        (-2, MediaError::Unavailable),
        (-3, MediaError::Io),
        (-4, MediaError::ProcessFailed),
        (-5, MediaError::TimedOut),
        (-6, MediaError::Cancelled),
        (-7, MediaError::InvalidOutput),
        (-8, MediaError::IncompatibleAdapter),
    ] {
        assert_eq!(status(code), Err(error));
    }
    assert_eq!(bound(8_000 * 120, 8_000), Ok(()));
    assert_eq!(
        bound(8_000 * 120 + 1, 8_000),
        Err(MediaError::InvalidOutput)
    );
}

#[test]
fn assembled_speech_reuses_timed_fragments_and_requires_one_clock() {
    let model = Path::new("unused");
    let voice = speech::DiskCache::voice_key(model);
    let context = Context::new(model, model, 100).unwrap();
    let source = speech::Request {
        text: Zeroizing::new("Node \u{2067}one\u{2069}".into()),
        speed_percent: 100,
        level_db: 0,
        prewarm: false,
        literal: false,
        valid_from: Some(120),
    };
    let clip = |rate| Clip {
        rate,
        samples: Arc::new(Zeroizing::new(vec![0.5])),
    };
    let timed = speech::Key::new(voice, 100, "one", Some((120, 180)));
    context
        .pcm
        .insert(speech::Key::new(voice, 100, "Node", None), clip(8000));
    context.pcm.insert(timed, clip(16000));
    assert!(matches!(
        context.render_speech(&source, model, 121, &|| false),
        Err(MediaError::InvalidOutput)
    ));
    context.pcm.insert(timed, clip(8000));
    let prepared = context
        .render_speech(&source, model, 121, &|| false)
        .unwrap()
        .unwrap();
    assert_eq!(prepared.samples.len(), 402);
    assert_eq!(prepared.samples[0], 0.5);
    assert_eq!(prepared.samples[401], 0.5);
    assert!(matches!(
        context.render_speech(&source, model, 121, &|| true),
        Err(MediaError::Cancelled)
    ));
}

#[test]
fn amy_prewarm_retains_unscaled_pcm_and_whole_literals_bypass_the_cache() {
    use rptadv_media_storage::CacheAuthority;

    fn audible(clip: &Clip) {
        assert_eq!(clip.rate, 16_000);
        assert!(clip.samples.iter().all(|x| x.is_finite() && x.abs() <= 1.0));
        assert!(clip.samples.iter().any(|x| x.abs() > 0.001));
    }

    // The normal isolated suite provides the signed model and real adapter.
    assert_ne!(rustix::process::geteuid().as_raw(), 0);
    assert_ne!(rustix::process::getegid().as_raw(), 0);
    assert_eq!(
        std::env::var_os("RPTADV_TEST_OFFLINE_PUBLIC_AMY_ONLY").as_deref(),
        Some(std::ffi::OsStr::new("approved"))
    );
    assert!(std::env::var_os("RPTADV_SHERPA_WORKER").is_none());
    let model = Path::new("/usr/share/rpt-advanced/voices/amy-low/amy-low.sherpa.onnx");
    assert!(model.is_file() && model.with_file_name("tokens.txt").is_file());
    let owner = Context::new(
        Path::new("/usr/bin/ffmpeg"),
        Path::new("/usr/bin/piper"),
        30_000,
    )
    .unwrap();
    owner.bind_speech_cache(CacheAuthority::Memory).unwrap();
    let voice = speech::DiskCache::voice_key(model);
    let mut request = speech::Request {
        text: Zeroizing::new("Station ready.".into()),
        speed_percent: 100,
        level_db: 0,
        prewarm: true,
        literal: false,
        valid_from: None,
    };
    let key = speech::Key::new(voice, 100, &request.text, None);
    let render = |s: &speech::Request| owner.render_speech(s, model, 0, &|| false).unwrap();
    assert!(owner.pcm.lookup(key, 0).is_none());
    assert!(render(&request).is_none());
    let original = owner.pcm.lookup(key, 0).expect("warmed fragment");
    audible(&original);

    request.prewarm = false;
    request.level_db = -6;
    let lower = render(&request).expect("foreground PCM");
    audible(&lower);
    assert_eq!(lower.samples.len(), original.samples.len());
    for (&sample, &scaled) in original.samples.iter().zip(lower.samples.iter()) {
        assert!((scaled - sample * 0.501_187_2).abs() < 1e-5);
    }

    // A different literal must succeed without publishing another fragment.
    request.literal = true;
    request.level_db = 0;
    request.text = Zeroizing::new("Station available.".into());
    let literal = speech::Key::new(voice, 100, &request.text, None);
    assert!(owner.pcm.lookup(literal, 0).is_none());
    audible(&render(&request).expect("whole literal PCM"));
    assert_eq!(
        owner.stream_literal(
            &request,
            model,
            &|| true,
            |_| panic!("cancelled literal published a format"),
            |_| panic!("cancelled literal published samples"),
        ),
        Err(MediaError::Cancelled)
    );
    assert!(owner.pcm.lookup(literal, 0).is_none());
    let retained = owner.pcm.lookup(key, 0).unwrap();
    assert!(Arc::ptr_eq(&original.samples, &retained.samples));
}

mod persistent;

mod incremental_worker;
