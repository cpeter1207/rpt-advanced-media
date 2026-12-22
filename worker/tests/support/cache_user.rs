// Only included by the two cache test modules. Re-exec just this libtest
// case with credentials dropped before the binary or any fixture starts.
fn run_cache_unprivileged(case: &str) -> bool {
    use std::{
        env, fs,
        os::unix::{fs::MetadataExt, process::CommandExt},
        path::PathBuf,
        process::Command,
    };

    const CHILD: &str = "RPTADV_TEST_CACHE_CHILD";
    // SAFETY: these calls only inspect the test process's credentials.
    let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
    if uid != 0 {
        assert_ne!(gid, 0, "the cache fixture requires a non-root group");
        if env::var_os(CHILD).is_some() {
            // SAFETY: a zero-sized query only counts the supplementary groups.
            assert_eq!(unsafe { libc::getgroups(0, std::ptr::null_mut()) }, 0);
        }
        return false;
    }
    assert!(env::var_os(CHILD).is_none(), "failed to drop test UID");
    let passwd = fs::read_to_string("/etc/passwd").unwrap();
    let mut nobody = passwd
        .lines()
        .find(|line| line.starts_with("nobody:"))
        .expect("local nobody account")
        .split(':')
        .skip(2);
    let uid: u32 = nobody.next().unwrap().parse().unwrap();
    let gid: u32 = nobody.next().unwrap().parse().unwrap();
    assert_ne!(uid, 0);
    assert_ne!(gid, 0);
    let mut child = Command::new(env::current_exe().unwrap());
    child
        .args(["--exact", case, "--test-threads=1"])
        .env(CHILD, "1")
        .env("TMPDIR", "/tmp")
        .current_dir("/tmp")
        .gid(gid)
        .uid(uid);

    // The normal coverage directory can be private to the build user.
    let profile = env::var_os("LLVM_PROFILE_FILE").map(|template| {
        let serial = uuid::Uuid::new_v4();
        let raw = PathBuf::from(format!("/tmp/rpt-cache-{serial}.profraw"));
        child.env("LLVM_PROFILE_FILE", &raw);
        let template = PathBuf::from(template);
        let stem = template.file_stem().unwrap().to_str().unwrap();
        let prefix = stem.split('%').next().unwrap();
        let name = format!("{prefix}cache-{serial}.profraw");
        (raw, template.with_file_name(name))
    });
    let output = child.output().unwrap();
    if !output.status.success() {
        if let Some((raw, _)) = &profile {
            let _ = fs::remove_file(raw);
        }
        panic!("{output:?}");
    }
    if let Some((raw, destination)) = profile {
        use std::os::unix::fs::OpenOptionsExt;

        let mut input = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&raw)
            .unwrap();
        let meta = input.metadata().unwrap();
        assert!(meta.is_file() && meta.uid() == uid && meta.len() > 0);
        fs::remove_file(raw).unwrap();
        std::io::copy(&mut input, &mut fs::File::create_new(destination).unwrap()).unwrap();
    }
    let summary = String::from_utf8(output.stdout).unwrap();
    assert!(summary.contains("test result: ok. 1 passed;"), "{summary}");
    true
}
