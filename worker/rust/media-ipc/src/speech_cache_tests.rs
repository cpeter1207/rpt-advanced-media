use super::*;
use crate::{Channel, SpeechConnection};
use serde_json::json;
use std::os::unix::fs::{PermissionsExt, symlink};
use tokio::net::UnixStream;
use uuid::Uuid;

use std::path::PathBuf;

struct State(PathBuf);
impl State {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("speech-owner-{}", Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn leaf(&self) -> PathBuf {
        self.0.join("speech-cache")
    }
}

impl Drop for State {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn cache_authority_only_accepts_the_selected_private_sibling() {
    let state = State::new();
    for path in [
        Path::new("speech-cache"),
        Path::new("/speech-cache"),
        &state.0.join("recordings"),
        &state.0.join("..").join("speech-cache"),
    ] {
        assert!(open_leaf(path).is_err());
    }
    let leaf = state.leaf();
    let sibling = State::new();
    symlink(&sibling.0, &leaf).unwrap();
    assert!(open_leaf(&leaf).is_err());
    assert!(open_leaf(&leaf.join("speech-cache")).is_err());
    assert!(!sibling.leaf().exists());
    std::fs::remove_file(&leaf).unwrap();
    std::fs::write(&leaf, b"unrelated").unwrap();
    assert!(open_leaf(&leaf).is_err());
    assert_eq!(std::fs::read(&leaf).unwrap(), b"unrelated");
    std::fs::remove_file(&leaf).unwrap();
    std::fs::create_dir(&leaf).unwrap();
    std::fs::set_permissions(&leaf, std::fs::Permissions::from_mode(0o750)).unwrap();
    assert!(open_leaf(&leaf).is_err());
    assert_eq!(leaf.metadata().unwrap().mode() & 0o7777, 0o750);
}

#[test]
fn group_writable_or_read_only_state_does_not_create_a_cache() {
    let state = State::new();
    let leaf = state.leaf();
    for mode in [0o770, 0o500] {
        std::fs::set_permissions(&state.0, std::fs::Permissions::from_mode(mode)).unwrap();
        let result = open_leaf(&leaf);
        std::fs::set_permissions(&state.0, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(result.err().unwrap().kind(), ErrorKind::PermissionDenied);
        assert!(!leaf.exists());
    }
}

#[test]
fn cache_owner_rejects_root_and_requires_the_exact_leaf_account() {
    for (uid, gid) in [(0, 1), (1, 0)] {
        assert!(matches!(
            CacheOwner::new(uid, gid),
            Err(error) if error.kind() == ErrorKind::PermissionDenied
        ));
    }
    let state = State::new();
    let uid = rustix::process::geteuid().as_raw();
    let gid = rustix::process::getegid().as_raw();
    if uid == 0 || gid == 0 {
        assert!(open_leaf(&state.leaf()).is_err());
        assert!(!state.leaf().exists());
        return;
    }
    let (file, expected) = open_leaf(&state.leaf()).unwrap();
    let parent = state.0.metadata().unwrap();
    let leaf = file.metadata().unwrap();
    let owner = CacheOwner::new(uid, gid).unwrap();
    let other = |id| if id == 1 { 2 } else { 1 };
    let foreign = CacheOwner::new(other(uid), gid).unwrap();
    let group = CacheOwner::new(uid, other(gid)).unwrap();
    assert_eq!(
        expected,
        SpeechConnection::ControlDisk {
            device: leaf.dev(),
            inode: leaf.ino(),
        }
    );
    assert!(foreign.parent(&parent).is_err());
    assert!(foreign.identity(&leaf).is_err());
    // The state parent need not share the service group. The cache itself must.
    group.parent(&parent).unwrap();
    assert!(group.identity(&leaf).is_err());

    let record = state.0.join("record");
    let regular = File::create(record).unwrap().metadata().unwrap();
    assert!(owner.parent(&regular).is_err());
    assert!(owner.identity(&regular).is_err());
    assert_eq!(std::fs::read_dir(state.leaf()).unwrap().count(), 0);
}

#[test]
fn disk_control_accepts_only_identity_and_never_a_path_or_job() {
    let frame = json!({"speech_connection":"control_disk","device":12,"inode":45});
    let selected = serde_json::from_value::<SpeechConnection>(frame.clone()).unwrap();
    assert_eq!(serde_json::to_value(selected).unwrap(), frame);
    for key in ["path", "job", "model", "scope"] {
        let mut bad = frame.clone();
        bad[key] = json!(null);
        assert!(serde_json::from_value::<SpeechConnection>(bad).is_err());
    }
    let mut incomplete = frame;
    incomplete.as_object_mut().unwrap().remove("inode");
    assert!(serde_json::from_value::<SpeechConnection>(incomplete).is_err());
}

#[tokio::test]
async fn cache_control_transfers_only_the_pinned_directory() {
    let state = State::new();
    let leaf = state.leaf();
    let file =
        if rustix::process::geteuid().as_raw() == 0 || rustix::process::getegid().as_raw() == 0 {
            assert!(open_leaf(&leaf).is_err());
            assert!(!leaf.exists());
            std::fs::create_dir(&leaf).unwrap();
            File::open(&leaf).unwrap()
        } else {
            let (file, identity) = open_leaf(&leaf).unwrap();
            assert_eq!(file.metadata().unwrap().mode() & 0o7777, 0o700);
            let (_, existing) = open_leaf(&leaf).unwrap();
            assert_eq!(identity, existing);
            file
        };
    let original = file.metadata().unwrap();
    std::fs::rename(&leaf, state.0.join("saved")).unwrap();
    std::fs::create_dir(&leaf).unwrap();
    let uid = rptadv_station_ipc::service_uid();
    let (listener, caller) = UnixStream::pair().unwrap();
    let (received, ()) = tokio::join!(
        async {
            let mut channel = Channel::negotiate(listener, uid).await.unwrap();
            receive_one(&mut channel, DIRECTORY).await.unwrap()
        },
        async {
            let mut channel = Channel::connect(caller, uid, None).await.unwrap();
            send(&mut channel, DIRECTORY, file).await.unwrap();
        }
    );
    let actual = received.metadata().unwrap();
    assert_eq!(
        (actual.dev(), actual.ino()),
        (original.dev(), original.ino())
    );
    assert_ne!(actual.ino(), leaf.metadata().unwrap().ino());
}
