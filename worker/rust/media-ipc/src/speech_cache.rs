//! Optional cache authority on the checked control connection only.
//! A station supplies an already opened directory, never a path from a job.
use crate::{
    CheckedSpeechChannel, SpeechConnection,
    reference::{receive_one, send},
    speech_route::open_checked,
};
use rustix::fs::{Mode, OFlags, mkdirat, open, openat};
use std::{
    fs::{File, Metadata},
    io::{self, ErrorKind},
    os::unix::fs::MetadataExt,
    path::{Component, Path},
    time::Duration,
};

const DIRECTORY: u8 = b'D';
const LEAF: &str = "speech-cache";

fn denied() -> io::Error {
    ErrorKind::PermissionDenied.into()
}

struct CacheOwner {
    uid: u32,
    gid: u32,
}

impl CacheOwner {
    fn new(uid: u32, gid: u32) -> io::Result<Self> {
        if uid == 0 || gid == 0 {
            return Err(denied());
        }
        Ok(Self { uid, gid })
    }

    fn parent(&self, metadata: &Metadata) -> io::Result<()> {
        if !metadata.is_dir() || metadata.uid() != self.uid || metadata.mode() & 0o022 != 0 {
            return Err(denied());
        }
        Ok(())
    }

    fn identity(&self, metadata: &Metadata) -> io::Result<SpeechConnection> {
        if !metadata.is_dir()
            || metadata.uid() != self.uid
            || metadata.gid() != self.gid
            || metadata.mode() & 0o7777 != 0o700
        {
            return Err(denied());
        }
        Ok(SpeechConnection::ControlDisk {
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }
}

/// Caller has matched the configuration store parent to STATE_DIRECTORY.
/// Anchor every path component, including the parent used for mkdirat.
fn open_leaf(leaf: &Path) -> io::Result<(File, SpeechConnection)> {
    let parent = leaf
        .parent()
        .filter(|path| path.is_absolute() && path.parent().is_some());
    let parent = parent.ok_or_else(denied)?;
    if leaf.file_name() != Some(std::ffi::OsStr::new(LEAF)) {
        return Err(denied());
    }
    let uid = rustix::process::geteuid().as_raw();
    let gid = rustix::process::getegid().as_raw();
    let owner = CacheOwner::new(uid, gid)?;
    let directory = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut root = open("/", directory | OFlags::PATH, Mode::empty())?;
    for component in parent.components().skip(1) {
        let Component::Normal(name) = component else {
            return Err(denied());
        };
        root = openat(&root, name, directory | OFlags::PATH, Mode::empty())?;
    }
    let root = File::from(root);
    owner.parent(&root.metadata()?)?;
    match mkdirat(&root, LEAF, Mode::from_bits_truncate(0o700)) {
        Ok(()) | Err(rustix::io::Errno::EXIST) => {}
        Err(error) => return Err(error.into()),
    }
    let file = File::from(openat(
        &root,
        LEAF,
        directory | OFlags::RDONLY,
        Mode::empty(),
    )?);
    let identity = owner.identity(&file.metadata()?)?;
    Ok((file, identity))
}

/// Called only on the station's dedicated speech control thread after its
/// trusted state selection. A rejected disk selection never becomes Memory.
pub async fn connect_disk_speech_control(
    path: &Path,
    budget: Duration,
    leaf: &Path,
) -> io::Result<CheckedSpeechChannel> {
    let (file, identity) = open_leaf(leaf)?;
    tokio::time::timeout(budget, async {
        let mut checked = open_checked(path, identity).await?;
        send(checked.channel()?, DIRECTORY, file).await?;
        checked.require_live()?;
        Ok(checked)
    })
    .await?
}

impl CheckedSpeechChannel {
    /// Only the disk-control handshake accepts this ancillary byte. The
    /// storage owner must check the claimed identity before granting access.
    pub async fn receive_cache_directory(&mut self) -> io::Result<File> {
        let file = receive_one(self.channel()?, DIRECTORY).await?;
        self.require_live()?;
        Ok(file)
    }
}

#[cfg(test)]
#[path = "speech_cache_tests.rs"]
mod tests;
