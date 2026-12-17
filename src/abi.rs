//! Versioned in-process adapter. A plan holds routes, not input state.

use super::Crosspoint;
use std::slice::{from_raw_parts, from_raw_parts_mut};

#[repr(C)]
struct Source {
    samples: *const f32,
    frames: usize,
    signals: u8,
}

#[repr(C)]
pub(crate) struct Api {
    size: usize,
    prepare:
        unsafe extern "C" fn(usize, *const usize, usize, *const usize, usize) -> *mut Crosspoint,
    render: unsafe extern "C" fn(
        *const Crosspoint,
        usize,
        *const Source,
        usize,
        *mut f32,
        usize,
        *mut u8,
        *mut u8,
    ) -> i32,
    drop_plan: unsafe extern "C" fn(*mut Crosspoint),
    mix_minus: unsafe extern "C" fn(*const f32, *const f32, *mut f32, usize) -> i32,
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn rptadv_audio_crosspoint_v1() -> *const Api {
    static API: Api = Api {
        size: size_of::<Api>(),
        prepare,
        render,
        drop_plan,
        mix_minus,
    };
    &API
}

unsafe extern "C" fn prepare(
    source_count: usize,
    offsets: *const usize,
    offset_count: usize,
    routes: *const usize,
    route_count: usize,
) -> *mut Crosspoint {
    let invalid = std::ptr::null_mut();
    if offset_count == 0 || offsets.is_null() || (routes.is_null() && route_count != 0) {
        return invalid;
    }
    // Caller lends valid, aligned slices according to the public header.
    let offsets = unsafe { from_raw_parts(offsets, offset_count) };
    let routes = if route_count == 0 {
        &[]
    } else {
        unsafe { from_raw_parts(routes, route_count) }
    };
    if offsets[0] != 0
        || offsets[offset_count - 1] != route_count
        || offsets.windows(2).any(|pair| pair[0] > pair[1])
    {
        return invalid;
    }
    let sinks: Vec<_> = offsets
        .windows(2)
        .map(|pair| &routes[pair[0]..pair[1]])
        .collect();
    Crosspoint::prepare(source_count, &sinks).map_or(invalid, |p| Box::into_raw(Box::new(p)))
}

unsafe extern "C" fn render(
    plan: *const Crosspoint,
    sink: usize,
    sources: *const Source,
    source_count: usize,
    output: *mut f32,
    output_frames: usize,
    source_signals: *mut u8,
    ptt: *mut u8,
) -> i32 {
    // Caller owns all writable outputs, which are disjoint from borrowed input.
    let mut ptt = unsafe { ptt.as_mut() };
    if let Some(ptt) = ptt.as_deref_mut() {
        *ptt = 0;
    }
    let levels = if source_signals.is_null() {
        &mut [][..]
    } else {
        unsafe { from_raw_parts_mut(source_signals, source_count) }
    };
    levels.fill(0);
    let output = if output_frames == 0 {
        &mut [][..]
    } else if output.is_null() {
        return -1;
    } else {
        unsafe { from_raw_parts_mut(output, output_frames) }
    };
    output.fill(0.0);
    let Some(plan) = (unsafe { plan.as_ref() }) else {
        return -1;
    };
    let Ok(selected) = plan.selected(sink, source_count) else {
        return -1;
    };
    let sources = if source_count == 0 {
        &[]
    } else if sources.is_null() {
        return -1;
    } else {
        unsafe { from_raw_parts(sources, source_count) }
    };
    if selected.iter().any(|&idx| {
        let input = &sources[idx];
        input.signals & !15 != 0 || (!input.samples.is_null() && input.frames != output_frames)
    }) {
        return -1;
    }
    for &idx in selected {
        let input = &sources[idx];
        if !input.samples.is_null() && output_frames != 0 {
            let samples = unsafe { from_raw_parts(input.samples, output_frames) };
            super::add_samples(output, samples);
        }
        if let Some(level) = levels.get_mut(idx) {
            *level = input.signals;
        }
        if let Some(ptt) = ptt.as_deref_mut() {
            *ptt |= (input.signals >> 3) & 1;
        }
    }
    0
}

unsafe extern "C" fn drop_plan(plan: *mut Crosspoint) {
    if !plan.is_null() {
        // Ownership was originally returned by prepare.
        drop(unsafe { Box::from_raw(plan) });
    }
}

unsafe extern "C" fn mix_minus(
    program: *const f32,
    exclusion: *const f32,
    output: *mut f32,
    frames: usize,
) -> i32 {
    if frames == 0 {
        return 0;
    }
    if output.is_null() {
        return -1;
    }
    // As in render, the host lends valid, disjoint input and output storage.
    let output = unsafe { from_raw_parts_mut(output, frames) };
    if program.is_null() || exclusion.is_null() {
        output.fill(0.0);
        return -1;
    }
    let program = unsafe { from_raw_parts(program, frames) };
    let exclusion = unsafe { from_raw_parts(exclusion, frames) };
    for ((out, program), exclusion) in output.iter_mut().zip(program).zip(exclusion) {
        *out = program - exclusion;
    }
    0
}
