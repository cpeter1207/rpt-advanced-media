//! The direct child is deliberately outside the expected PID1 unit. Positive
//! speech/Memory requirements belong to the fixed-unit paired fixture.
use nix::unistd::{Uid, User};
use rptadv_media_ipc::Channel;
use std::{
    env, fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use tokio::{
    net::UnixStream,
    time::{sleep, timeout},
};

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[path = "support/service.rs"]
mod service;
use service::Service;

#[tokio::test]
async fn same_account_direct_child_is_not_a_paired_speech_service() {
    assert_eq!(
        env::var_os("RPTADV_TEST_OFFLINE_PUBLIC_AMY_ONLY").as_deref(),
        Some(std::ffi::OsStr::new("approved")),
        "guarded offline fixture with public Amy inputs only",
    );
    let amy = Path::new("/usr/share/rpt-advanced/voices/amy-low/amy-low.sherpa.onnx");
    assert!(amy.is_file() && amy.with_file_name("tokens.txt").is_file());
    let root =
        Scratch(env::temp_dir().join(format!("rpt-speech-unpaired-{}", uuid::Uuid::new_v4())));
    fs::DirBuilder::new().mode(0o700).create(&root.0).unwrap();
    let socket = root.0.join("speech-probe.sock");
    let uid = Uid::effective();
    assert!(!uid.is_root(), "station fixture must not run as root");
    let user = User::from_uid(uid)
        .unwrap()
        .expect("synthetic station user")
        .name;
    let mut service = Service(
        Command::new(env!("CARGO_BIN_EXE_rpt-advanced-speech"))
            .arg(user)
            .arg(&socket)
            .arg(amy)
            .current_dir(&root.0)
            .env("STATE_DIRECTORY", &root.0)
            .env_remove("NOTIFY_SOCKET")
            .env_remove("RPTADV_SHERPA_WORKER")
            .stdin(Stdio::null())
            .spawn()
            .expect("real unpaired speech companion"),
    );
    timeout(Duration::from_secs(3), async {
        while !socket.exists() {
            assert!(service.0.try_wait().unwrap().is_none());
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("companion did not bind");
    let opened = UnixStream::connect(&socket)
        .await
        .expect("connect same-account child");
    let error = timeout(
        Duration::from_secs(4),
        Channel::connect(opened, uid.as_raw(), Some(service.0.id() as i32)),
    )
    .await
    .expect("explicit protocol refusal, not client timeout")
    .err()
    .expect("unpaired peer must not reach version negotiation");
    assert!(
        matches!(
            error.kind(),
            std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset
        ),
        "{error:?}"
    );
    service.stop_cleanly().await;
    assert!(!root.0.join("speech-cache").exists());
}
