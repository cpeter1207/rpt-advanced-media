//! Finite non-native input conversion with the same ring, delay trim and peak
//! policy used by station playback. Input is already validated and bounded by
//! the storage codec (120 seconds at no more than 192 kHz).
use super::Error;
use std::{
    ffi::CStr,
    ptr::{self, NonNull},
};

#[allow(non_camel_case_types, non_upper_case_globals)]
mod ffi {
    include!(concat!(env!("OUT_DIR"), "/ring.rs"));
}
/// One mono stream's gain, with immediate attack and a 100 ms release to unity.
pub(super) struct PeakGuard {
    gain: f32,
    release_step: f32,
}

impl PeakGuard {
    /// Start at unity gain for a stream at a nonzero PCM sample rate.
    pub fn new(rate: u32) -> Self {
        assert!(rate > 0);
        Self {
            gain: 1.0,
            release_step: 10.0 / rate as f32,
        }
    }

    /// Protect a fresh block in place and silence nonfinite samples.
    pub fn apply(&mut self, pcm: &mut [f32]) {
        let mut peak = 0.0_f32;
        for sample in pcm.iter_mut() {
            if sample.is_finite() {
                peak = peak.max(sample.abs());
            } else {
                *sample = 0.0;
            }
        }
        let ceiling = if peak > 1.0 { 0.9 / peak } else { 1.0 };
        self.gain = self.gain.min(ceiling);
        if self.gain < 1.0 {
            for sample in pcm {
                *sample *= self.gain;
                self.gain = (self.gain + self.release_step).min(ceiling);
            }
        }
    }
}

pub(super) fn native(rate: u32, source: &[f32]) -> Result<Vec<f32>, Error> {
    // SAFETY: the linked provider retains its immutable descriptor and callback code.
    unsafe { native_with_descriptor(rate, source, ffi::rpcr3_descriptor()) }
}

// The provider retains the descriptor and callback code throughout this synchronous conversion.
unsafe fn native_with_descriptor(
    rate: u32,
    source: &[f32],
    pointer: *const ffi::rpcr3_descriptor,
) -> Result<Vec<f32>, Error> {
    // Finite media has no clock drift or PLC. Preload the real source, then
    // supply only the zero context required by the provider's intrinsic delay.
    // Trim that prefix and retain exactly ceil(source_frames * 48000 / source_rate).
    let count = source.len() as u64;
    let output_count = (source.len() as u64)
        .checked_mul(48000)
        .ok_or(Error::Invalid)?
        .div_ceil(u64::from(rate));
    // SAFETY: the provider exposes the descriptor prefix and all advertised bytes.
    if pointer.is_null()
        || unsafe { ptr::addr_of!((*pointer).struct_size).read() }
            < size_of::<ffi::rpcr3_descriptor>() as u32
        || unsafe { ptr::addr_of!((*pointer).abi_version).read() } != ffi::RPCR3_ABI_VERSION
    {
        return Err(Error::Unavailable);
    }
    // SAFETY: the size and ABI checks cover all fields used below.
    let api = unsafe { pointer.read() };
    if api.capability_name.is_null()
        || unsafe { CStr::from_ptr(api.capability_name) } != c"rptadv.rate-adjusting-pcm-ring.f32"
        || api.ring_create.is_none()
        || api.ring_destroy.is_none()
        || api.ring_producer_push.is_none()
        || api.ring_consumer_render_sample.is_none()
        || api.ring_output_delay.is_none()
    {
        return Err(Error::Unavailable);
    }
    struct Ring(ffi::rpcr3_descriptor, NonNull<ffi::rpcr3_ring>);
    impl Drop for Ring {
        fn drop(&mut self) {
            // SAFETY: stopped local ring has no other endpoint owner.
            unsafe {
                self.0.ring_destroy.unwrap()(self.1.as_ptr());
            }
        }
    }
    let config = ffi::rpcr3_config {
        struct_size: size_of::<ffi::rpcr3_config>() as u32,
        abi_version: ffi::RPCR3_ABI_VERSION,
        capacity_samples: count.max(512),
        input_rate_hz: rate,
        output_rate_hz: 48000,
        reserve_samples: 0,
        target_samples: 0,
        max_producer_samples: count.max(512),
        max_output_samples: 1,
        plc_mode: 0,
    };
    let mut handle = ptr::null_mut();
    if unsafe { api.ring_create.unwrap()(&config, &mut handle) } != 0 {
        return Err(Error::Unavailable);
    }
    let ring = Ring(api, NonNull::new(handle).ok_or(Error::Unavailable)?);
    let mut delay = 0;
    // SAFETY: this local ring is live and delay is writable count storage.
    if unsafe { api.ring_output_delay.unwrap()(ring.1.as_ptr(), &mut delay) } != 0 {
        return Err(Error::Invalid);
    }
    let mut padding = delay
        .checked_add(1)
        .and_then(|frames| frames.checked_mul(u64::from(rate)))
        .ok_or(Error::Invalid)?
        .div_ceil(48000);
    let render_bound = output_count
        .checked_add(delay)
        .and_then(|frames| frames.checked_add(512))
        .ok_or(Error::Invalid)?;
    // Leave room inside the provider's normalized ring for interpolation peaks.
    // Its startup context is still trimmed in the original sample coordinates.
    const HEADROOM: f32 = 4.0;
    let mut scaled = [0.0; 512];
    for block in source.chunks(scaled.len()) {
        for (output, input) in scaled.iter_mut().zip(block) {
            *output = *input / HEADROOM;
        }
        let count = block.len() as u64;
        let mut accepted = 0;
        // SAFETY: the private ring and the complete encoded prefix are live.
        if unsafe {
            api.ring_producer_push.unwrap()(ring.1.as_ptr(), scaled.as_ptr(), count, &mut accepted)
        } != 0
            || accepted != count
        {
            return Err(Error::Invalid);
        }
    }
    let mut output = Vec::new();
    output
        .try_reserve_exact(output_count as usize)
        .map_err(|_| Error::Unavailable)?;
    // Context is not playable PCM. Refill it as space becomes available so
    // finite conversion needs no second converter or padded source allocation.
    let zeros = [0.0; 512];
    for _ in 0..render_bound {
        if padding != 0 {
            let offered = padding.min(zeros.len() as u64);
            let mut accepted = 0;
            // SAFETY: the fixed zero block and output count remain live for this call.
            if unsafe {
                api.ring_producer_push.unwrap()(
                    ring.1.as_ptr(),
                    zeros.as_ptr(),
                    offered,
                    &mut accepted,
                )
            } != 0
                || accepted > offered
            {
                return Err(Error::Invalid);
            }
            padding -= accepted;
        }
        let mut sample = 0.0;
        let mut real = false;
        if unsafe {
            api.ring_consumer_render_sample.unwrap()(ring.1.as_ptr(), &mut sample, &mut real)
        } != 0
        {
            return Err(Error::Invalid);
        }
        if real {
            if delay != 0 {
                delay -= 1;
            } else {
                output.push(sample);
            }
        }
        if output.len() as u64 == output_count {
            let mut peak = PeakGuard::new(48_000);
            for block in output.chunks_mut(960) {
                for sample in block.iter_mut() {
                    *sample *= HEADROOM;
                }
                peak.apply(block);
            }
            return Ok(output);
        }
    }
    Err(Error::Invalid)
}

#[cfg(test)]
mod tests;
