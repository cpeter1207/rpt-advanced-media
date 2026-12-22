//! One ancillary byte at each agreed stream boundary. Do not interleave JSON.
//! rustix owns every received FD, including extra descriptors and error paths.
use super::{Channel, invalid, require};
use rustix::{
    fs::{
        MemfdFlags, OFlags, SealFlags, fcntl_add_seals, fcntl_get_seals, fcntl_getfl, memfd_create,
    },
    net::{
        RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
        SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
    },
};
use std::{
    fs::File,
    io::{self, IoSlice, IoSliceMut, Seek, Write},
    mem::MaybeUninit,
    os::{fd::AsFd, unix::fs::FileExt},
};
use tokio::io::Interest;
use zeroize::Zeroizing;

pub const MAX_DURATION_SECONDS: usize = 120;

fn seals() -> SealFlags {
    SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL
}

pub(super) fn seal(data: &[u8]) -> io::Result<File> {
    seal_with(|file| file.write_all(data))
}

pub(super) fn seal_with(write: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<File> {
    let mut file = File::from(memfd_create(
        c"rptadv-media",
        MemfdFlags::ALLOW_SEALING | MemfdFlags::CLOEXEC,
    )?);
    write(&mut file)?;
    file.rewind()?;
    fcntl_add_seals(&file, seals())?;
    Ok(file)
}

pub(super) async fn receive(channel: &mut Channel, mark: u8, bytes: u64) -> io::Result<File> {
    let file = receive_one(channel, mark).await?;
    // Check seals before size. A peer cannot subsequently shorten a valid source.
    require(fcntl_get_seals(&file)?.contains(seals()))?;
    require(file.metadata()?.len() == bytes)?;
    Ok(file)
}

pub(super) fn require_readonly_file(file: &File) -> io::Result<()> {
    let flags = fcntl_getfl(file)?;
    require(
        flags.intersection(OFlags::ACCMODE | OFlags::PATH) == OFlags::RDONLY
            && file.metadata()?.is_file(),
    )
}

pub(super) async fn receive_one(channel: &mut Channel, mark: u8) -> io::Result<File> {
    let stream = channel.as_ref();
    stream
        .async_io(Interest::READABLE, || {
            let mut marker = [0u8];
            let mut storage = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
            let mut ancillary = RecvAncillaryBuffer::new(&mut storage);
            let packet = recvmsg(
                stream,
                &mut [IoSliceMut::new(&mut marker)],
                &mut ancillary,
                RecvFlags::CMSG_CLOEXEC,
            )?;
            require(!packet.flags.contains(ReturnFlags::CTRUNC))?;
            require(packet.bytes == 1 && marker == [mark])?;
            let mut messages = ancillary.drain();
            let Some(RecvAncillaryMessage::ScmRights(mut rights)) = messages.next() else {
                return invalid();
            };
            require(rights.len() == 1)?;
            let file = File::from(rights.next().unwrap());
            require(messages.next().is_none())?;
            Ok(file)
        })
        .await
}

pub(super) async fn send(channel: &mut Channel, mark: u8, file: File) -> io::Result<()> {
    let stream = channel.as_ref();
    stream
        .async_io(Interest::WRITABLE, || {
            let mut storage = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
            let rights = [file.as_fd()];
            let mut ancillary = SendAncillaryBuffer::new(&mut storage);
            assert!(ancillary.push(SendAncillaryMessage::ScmRights(&rights)));
            let written = sendmsg(
                stream,
                &[IoSlice::new(&[mark])],
                &mut ancillary,
                SendFlags::NOSIGNAL,
            )?;
            require(written == 1)
        })
        .await
}

pub(super) fn bounds(rate: u32, count: usize) -> io::Result<()> {
    require((8_000..=192_000).contains(&rate))?;
    require((1..=rate as usize * MAX_DURATION_SECONDS).contains(&count))
}

fn valid(samples: &[f32]) -> io::Result<()> {
    require(samples.iter().all(|v| v.abs() <= 1.0))
}

/// An immutable, mono, source-rate clip. Reading and validating it is off-thread work.
pub struct Audio {
    pub rate: u32,
    pub(super) samples: usize,
    pub(super) file: File,
}

impl Audio {
    /// Export only fully validated, bounded normalized samples. Both target ABIs are LE.
    pub fn prepare(rate: u32, samples: &[f32]) -> io::Result<Self> {
        const {
            assert!(cfg!(target_endian = "little"));
        }
        bounds(rate, samples.len())?;
        valid(samples)?;
        // SAFETY: f32 has no padding. The slice borrows the same initialized storage.
        let bytes = unsafe {
            std::slice::from_raw_parts(samples.as_ptr().cast::<u8>(), size_of_val(samples))
        };
        Ok(Self {
            rate,
            samples: samples.len(),
            file: seal(bytes)?,
        })
    }

    /// Revalidate at the final consumer, ignoring the sender's shared seek offset.
    pub fn read(self) -> io::Result<Zeroizing<Vec<f32>>> {
        let mut out = Zeroizing::new(vec![0f32; self.samples]);
        // SAFETY: the owned allocation is aligned for f32, all bit patterns are valid,
        // and no other reference is used while the byte slice is alive.
        let bytes = unsafe {
            std::slice::from_raw_parts_mut(out.as_mut_ptr().cast::<u8>(), self.samples * 4)
        };
        self.file.read_exact_at(bytes, 0)?;
        valid(&out)?;
        Ok(out)
    }
}
