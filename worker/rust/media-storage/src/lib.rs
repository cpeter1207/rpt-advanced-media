//! Bounded Ogg Opus framing shared by persistent speech and recording owners.
//! All filesystem, allocation and codec work belongs on a non-audio thread.
//! The caller owns mailbox policy, directory permissions and publication.

use std::io::{self, Read};
mod cache;
mod codec;
mod disk;
mod pcm;
pub use cache::{CacheAuthority, Key, SpeechCache, Validity};
pub use codec::{Decoded, MAX_SECONDS, decode_cache, decode_clip, encode_cache, encode_clip};
pub use disk::{Clip, DiskCache, MAX_RECORD_BYTES};

/// Invalid media or an unavailable storage provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Unsupported or malformed recording.
    Invalid,
    /// A provider could not create a storage context.
    Unavailable,
}

/// Check the owner's recording limit and return the duration in whole milliseconds, rounded up.
pub fn duration(rate: u32, samples: &[f32], max_seconds: u32) -> Result<u64, Error> {
    if !(8_000..=192_000).contains(&rate)
        || samples.is_empty()
        || samples.len() as u64 > u64::from(max_seconds) * u64::from(rate)
    {
        return Err(Error::Invalid);
    }
    Ok((samples.len() as u64 * 1000).div_ceil(u64::from(rate)))
}

/// Read the previously checked file length and reject a length change during the read.
pub fn read_at_file_size(source: &mut dyn Read, length: u64) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    source
        .take(length.saturating_add(1))
        .read_to_end(&mut data)?;
    if data.len() as u64 != length {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "incomplete recording file",
        ));
    }
    Ok(data)
}

#[cfg(test)]
mod tests;
