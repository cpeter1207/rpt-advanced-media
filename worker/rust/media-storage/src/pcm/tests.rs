use super::*;

thread_local! {
    static RING_FAILURE: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
    static PUSH_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
unsafe extern "C" fn ring_create(_: *const ffi::rpcr3_config, _: *mut *mut ffi::rpcr3_ring) -> i32 {
    if RING_FAILURE.get() == 0 { -1 } else { 0 }
}
unsafe extern "C" fn ring_push(_: *mut ffi::rpcr3_ring, _: *const f32, _: u64, _: *mut u64) -> i32 {
    if RING_FAILURE.get() == 0 { -1 } else { 0 }
}
unsafe extern "C" fn ring_render(_: *mut ffi::rpcr3_ring, _: *mut f32, _: *mut bool) -> i32 {
    if RING_FAILURE.get() == 0 { -1 } else { 0 }
}
unsafe extern "C" fn failed_output_delay(_: *const ffi::rpcr3_ring, _: *mut u64) -> i32 {
    -1
}
unsafe extern "C" fn fail_padding_push(
    _: *mut ffi::rpcr3_ring,
    _: *const f32,
    frames: u64,
    accepted: *mut u64,
) -> i32 {
    let call = PUSH_CALLS.get();
    PUSH_CALLS.set(call + 1);
    unsafe { *accepted = frames };
    if call == 0 { 0 } else { -1 }
}
unsafe extern "C" fn overaccept_padding_push(
    _: *mut ffi::rpcr3_ring,
    _: *const f32,
    frames: u64,
    accepted: *mut u64,
) -> i32 {
    let call = PUSH_CALLS.get();
    PUSH_CALLS.set(call + 1);
    unsafe { *accepted = if call == 0 { frames } else { frames + 1 } };
    0
}

#[test]
fn finite_conversion_rejects_broken_ring_contracts() {
    let convert = |pointer| {
        // SAFETY: every non-null table below is retained for process lifetime.
        unsafe { native_with_descriptor(48000, &[0.5], pointer) }
    };
    assert_eq!(convert(ptr::null()), Err(Error::Unavailable));
    // SAFETY: installed immutable descriptor has its complete current ABI layout.
    let original = unsafe { *ffi::rpcr3_descriptor() };
    for case in 0..11 {
        let mut api = original;
        match case {
            0 => api.struct_size = 8,
            1 => api.abi_version = 2,
            2 => api.capability_name = ptr::null(),
            3 => api.capability_name = c"other".as_ptr(),
            4 => api.ring_create = None,
            5 => api.ring_destroy = None,
            6 => api.ring_producer_push = None,
            7 => api.ring_consumer_render_sample = None,
            10 => api.ring_output_delay = None,
            _ => {
                RING_FAILURE.set(case - 8);
                api.ring_create = Some(ring_create);
            }
        }
        assert_eq!(convert(&api), Err(Error::Unavailable));
    }
    for failure in 0..2 {
        RING_FAILURE.set(failure);
        for push in [false, true] {
            let mut api = original;
            if push {
                api.ring_producer_push = Some(ring_push);
            } else {
                api.ring_consumer_render_sample = Some(ring_render);
            }
            assert_eq!(convert(&api), Err(Error::Invalid));
        }
    }
}

#[test]
fn finite_conversion_rejects_delay_and_context_refill_failures() {
    let convert = |api| unsafe { native_with_descriptor(48000, &[0.5], api) };
    let original = unsafe { *ffi::rpcr3_descriptor() };

    let mut api = original;
    api.ring_output_delay = Some(failed_output_delay);
    assert_eq!(convert(&api), Err(Error::Invalid));

    for callback in [fail_padding_push as _, overaccept_padding_push as _] {
        PUSH_CALLS.set(0);
        let mut api = original;
        api.ring_producer_push = Some(callback);
        assert_eq!(convert(&api), Err(Error::Invalid));
        assert!(PUSH_CALLS.get() >= 2);
    }
}

#[test]
fn storage_peak_guard_bounds_overshoot_and_recovers_on_the_next_block() {
    let mut peak = PeakGuard::new(8_000);
    let mut audio = [2.0, -1.0, f32::NAN];
    peak.apply(&mut audio);
    assert_eq!(audio, [0.9, -0.45, 0.0]);
    let mut quiet = [0.25; 800];
    peak.apply(&mut quiet);
    assert!(quiet[0] < 0.25);
    assert_eq!(quiet[799], 0.25);
}
