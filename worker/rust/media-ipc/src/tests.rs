use super::*;
use rptadv_station_ipc::service_uid;

#[tokio::test]
async fn negotiate_generation_and_send_a_sealed_reference() {
    let (server, client) = UnixStream::pair().unwrap();
    let uid = service_uid();
    let fresh = Identity::new();
    let source = Input::file(b"sound", true).unwrap();
    let (sent, result) = tokio::join!(
        async {
            let mut server = Channel::negotiate(server, uid).await.unwrap();
            let scope = Uuid::new_v4();
            let (job, source) = admit(&mut server, scope).await.unwrap();
            assert_eq!(job.station, fresh.station);
            assert_eq!(job.catalog, fresh.catalog);
            let Input::File(file, ..) = source else {
                panic!("not an upload")
            };
            assert_eq!(file.metadata().unwrap().len(), 5);
            let audio = Audio::prepare(8_000, &[0.0, 0.5, -0.5]).unwrap();
            reply(&mut server, job, "ready", Some(audio)).await
        },
        run(client, uid, fresh, source, Duration::from_secs(3))
    );
    sent.unwrap();
    let audio = result.unwrap().unwrap();
    assert_eq!(audio.rate, 8000);
    assert_eq!(&audio.read().unwrap()[..], &[0.0, 0.5, -0.5]);
}

#[tokio::test]
async fn an_upload_can_retry_only_after_an_authenticated_transient_refusal() {
    let uid = service_uid();
    let scope = Identity::new();
    for (status, stale, error) in [
        ("busy", true, Some(ErrorKind::InvalidData)),
        ("failed", false, Some(ErrorKind::InvalidData)),
        ("busy", false, Some(ErrorKind::WouldBlock)),
        ("unavailable", false, Some(ErrorKind::WouldBlock)),
        ("ready", false, None),
    ] {
        let (server, client) = UnixStream::pair().unwrap();
        let source = Input::file(b"sound", true).unwrap();
        let (_, result) = tokio::join!(
            async {
                let mut server = Channel::negotiate(server, uid).await.unwrap();
                let (mut grant, _) = admit(&mut server, Uuid::new_v4()).await.unwrap();
                if stale {
                    grant.station = Uuid::new_v4();
                }
                let audio = error
                    .is_none()
                    .then(|| Audio::prepare(8000, &[0.25]).unwrap());
                reply(&mut server, grant, status, audio).await.unwrap();
            },
            run(client, uid, scope, source, Duration::from_secs(3))
        );
        match error {
            Some(expected) => assert_eq!(result.err().unwrap().kind(), expected, "{status}"),
            None => assert_eq!(&result.unwrap().unwrap().read().unwrap()[..], &[0.25]),
        }
    }
}

#[test]
fn bounded_clock_and_samples() {
    for (rate, count) in [(0, 1), (192_001, 1), (8_000, 960_001), (8_000, 0)] {
        assert!(bounds(rate, count).is_err());
    }
    assert!(bounds(8_000, 960_000).is_ok());
    assert!(Audio::prepare(8_000, &[f32::NAN]).is_err());
    assert!(Audio::prepare(8_000, &[1.01]).is_err());
    assert!(Input::file(b"", false).is_err());
    assert!(Input::file(&vec![0; 704 * 1024 + 1], true).is_err());
}

#[test]
fn local_file_streams_exact_sealed_blocks_and_cancels_before_admission() {
    use rustix::fs::{MemfdFlags, memfd_create};
    use std::{
        cell::Cell,
        io::{Read, Write},
    };
    let mut file = File::from(memfd_create(c"test-source", MemfdFlags::CLOEXEC).unwrap());
    let bytes = (0..150_000).map(|n| n as u8).collect::<Vec<_>>();
    file.write_all(&bytes).unwrap();
    let checks = Cell::new(0);
    let Input::File(mut copy, false) = Input::local_file(&file, &|| {
        checks.set(checks.get() + 1);
        false
    })
    .unwrap() else {
        panic!("expected a local file")
    };
    assert!(checks.get() >= 3);
    assert!(copy.write_all(&[0]).is_err());
    let mut actual = Vec::new();
    copy.read_to_end(&mut actual).unwrap();
    assert_eq!(actual, bytes);
    checks.set(0);
    let result = Input::local_file(&file, &|| {
        checks.set(checks.get() + 1);
        checks.get() == 2
    });
    assert_eq!(result.err().unwrap().kind(), ErrorKind::Interrupted);
    assert_eq!(checks.get(), 2);
    assert!(Input::local_file(&file, &|| false).is_ok());

    // Any size change while copying must fail closed, even below the cap.
    let result = Input::local_file(&file, &|| {
        file.set_len(bytes.len() as u64 + 1).unwrap();
        false
    });
    assert_eq!(result.err().unwrap().kind(), ErrorKind::InvalidData);
    let result = Input::local_file(&file, &|| {
        file.set_len(1).unwrap();
        false
    });
    assert_eq!(result.err().unwrap().kind(), ErrorKind::UnexpectedEof);
}

#[test]
fn local_file_enforces_existing_size_and_type_limits_before_copy() {
    use rustix::fs::{MemfdFlags, memfd_create};
    let source = File::from(memfd_create(c"test-source", MemfdFlags::CLOEXEC).unwrap());
    let refusal = |file: &File| Input::local_file(file, &|| true).err().unwrap().kind();
    assert_eq!(refusal(&File::open(".").unwrap()), ErrorKind::InvalidInput);
    assert_eq!(refusal(&source), ErrorKind::InvalidData);
    source.set_len(128 * 1024 * 1024 + 1).unwrap();
    assert_eq!(refusal(&source), ErrorKind::InvalidInput);
    source.set_len(128 * 1024 * 1024).unwrap();
    assert_eq!(refusal(&source), ErrorKind::Interrupted);
}

#[test]
fn uploaded_sound_can_retry_after_process_descriptor_exhaustion() {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

    const CHILD: &str = "RPTADV_TEST_UPLOAD_FD_LIMIT";
    const CASE: &str = "tests::uploaded_sound_can_retry_after_process_descriptor_exhaustion";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", CASE, "--test-threads=1"])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let original = getrlimit(Resource::Nofile);
    setrlimit(
        Resource::Nofile,
        Rlimit {
            current: Some(0),
            ..original
        },
    )
    .unwrap();
    let result = Input::file(b"wave", true);
    setrlimit(Resource::Nofile, original).unwrap();
    assert!(result.is_err());
    assert!(Input::file(b"wave", true).is_ok());
}

fn speech() -> Input {
    Input::Speech(Speech {
        text: Zeroizing::new("Station".into()),
        speed_percent: 100,
        level_db: -3,
        prewarm: true,
        literal: false,
        valid_from: Some(clock_gettime(ClockId::Realtime).tv_sec),
    })
}

#[tokio::test]
async fn composed_speech_never_starts_an_incremental_exchange() {
    let uid = service_uid();
    let (server, client) = UnixStream::pair().unwrap();
    let ((), result) = tokio::join!(
        async {
            let mut server = Channel::negotiate(server, uid).await.unwrap();
            server
                .send(&json!({"worker": Uuid::new_v4()}))
                .await
                .unwrap();
            assert!(server.receive_bytes().await.is_err());
        },
        begin(
            client,
            uid,
            Identity::new(),
            speech(),
            monotonic_ms() + 2_000,
            true,
        )
    );
    assert_eq!(result.err().unwrap().kind(), ErrorKind::InvalidData);
}

#[tokio::test]
async fn authenticated_prewarm_discards_a_stale_reply() {
    let uid = service_uid();
    // Keep the Unix path short regardless of the source build directory.
    let path = std::env::temp_dir().join(format!("worker-{}.sock", Uuid::new_v4()));
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    for stale in [true, false] {
        let (_, result) = tokio::join!(
            async {
                let (stream, _) = listener.accept().await.unwrap();
                let mut server = Channel::negotiate(stream, uid).await.unwrap();
                let (mut grant, request) = admit(&mut server, Uuid::new_v4()).await.unwrap();
                assert!(matches!(request, Input::Speech(_)));
                if stale {
                    grant.catalog = Uuid::new_v4();
                }
                reply(&mut server, grant, "warmed", None).await.unwrap();
            },
            prepare(
                &path,
                uid,
                Identity::default(),
                speech(),
                Duration::from_secs(2)
            )
        );
        assert_eq!(result.is_err(), stale);
        if !stale {
            assert!(result.unwrap().is_none());
        }
    }
    std::fs::remove_file(path).unwrap();
}

#[tokio::test]
async fn missing_descriptor_and_aborted_send_both_fail_closed() {
    let (server, client) = UnixStream::pair().unwrap();
    let uid = service_uid();
    let (server, client) = tokio::join!(
        Channel::negotiate(server, uid),
        Channel::connect(client, uid, None)
    );
    let mut server = server.unwrap();
    let client = client.unwrap();
    let stream: &UnixStream = client.as_ref();
    stream.writable().await.unwrap();
    // Consume a stray byte after the readiness edge. A subsequent recvmsg
    // must clear the stale readiness and wait, not fabricate an EOF or FD.
    assert_eq!(stream.try_write(b"x").unwrap(), 1);
    let borrowed: &UnixStream = server.as_ref();
    borrowed.readable().await.unwrap();
    assert_eq!(rustix::io::read(borrowed, &mut [0_u8; 1]).unwrap(), 1);
    assert!(
        timeout(Duration::from_millis(20), receive(&mut server, b'F', 1))
            .await
            .is_err()
    );
    assert_eq!(stream.try_write(b"F").unwrap(), 1);
    assert!(receive(&mut server, b'F', 1).await.is_err());
    drop(client);
    // EOF before a descriptor is different from receiving a marker without one.
    let closed = receive_one(&mut server, b'F').await.unwrap_err();
    assert_eq!(closed.kind(), ErrorKind::InvalidData);
    assert!(
        send(&mut server, b'P', seal(b"sample").unwrap())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn wrong_uid_and_partial_negotiation_do_not_lease_the_consumer() {
    let (peer, client) = UnixStream::pair().unwrap();
    assert!(
        run(
            client,
            service_uid() ^ 1,
            Identity::new(),
            speech(),
            Duration::from_secs(1)
        )
        .await
        .is_err()
    );
    drop(peer);
    let path = std::env::temp_dir().join(format!("blocked-{}.sock", Uuid::new_v4()));
    let _listener = tokio::net::UnixListener::bind(&path).unwrap();
    assert_eq!(
        prepare(
            &path,
            service_uid(),
            Identity::new(),
            speech(),
            Duration::from_millis(20)
        )
        .await
        .err()
        .unwrap()
        .kind(),
        ErrorKind::TimedOut
    );
    std::fs::remove_file(path).unwrap();
}

#[test]
fn warm_speech_cannot_be_a_literal_playback_request() {
    let Input::Speech(mut request) = speech() else {
        unreachable!()
    };
    request.literal = true;
    assert!(request.validate().is_err());
    request.prewarm = false;
    assert!(request.validate().is_ok());
}

#[tokio::test]
async fn admit_incremental_literal_with_current_authenticated_grant() {
    for literal in [true, false] {
        check_incremental_grant(literal).await;
    }
}

async fn check_incremental_grant(literal: bool) {
    let (server, client) = UnixStream::pair().unwrap();
    let uid = service_uid();
    let identity = Identity::new();
    let job = Uuid::new_v4();
    let (admitted, written) = tokio::join!(
        async {
            let mut server = Channel::negotiate(server, uid).await.unwrap();
            admit(&mut server, Uuid::new_v4()).await
        },
        async {
            let mut client = Channel::connect(client, uid, None).await.unwrap();
            let hello = client.receive().await.unwrap();
            client
                .send(&json!({
                    "worker": hello["worker"],
                    "job": job,
                    "station": identity.station,
                    "catalog": identity.catalog,
                    "deadline_ms": monotonic_ms() + 5_000,
                    "stream": true,
                    "source": {"speech": {
                       "text": "Known fixture",
                       "speed_percent": 100,
                       "level_db": 0,
                       "prewarm": false,
                       "literal": literal,
                       "valid_from": null
                    }}
                }))
                .await
        }
    );
    written.unwrap();
    if !literal {
        assert_eq!(admitted.err().unwrap().kind(), ErrorKind::InvalidData);
        return;
    }
    let (grant, input) = admitted.expect("live authenticated literal job must admit streaming");
    assert_eq!(grant.job, job);
    assert!(grant.streaming());
    assert_eq!(grant.station, identity.station);
    assert_eq!(grant.catalog, identity.catalog);
    assert!(matches!(input, Input::Speech(speech) if speech.literal));
}

#[cfg(target_os = "linux")]
mod ordinary_file_admission {
    use super::*;
    use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
    use std::{
        fs::{self, OpenOptions},
        io::{IoSlice, Seek, SeekFrom, Write},
        mem::MaybeUninit,
        os::{
            fd::{AsFd, BorrowedFd},
            unix::fs::{MetadataExt, OpenOptionsExt},
        },
    };
    use tokio::io::Interest;

    const ORDINARY: u8 = b'L';
    const SIZE: u64 = 129 * 1024 * 1024;

    async fn push(channel: &Channel, mark: u8, rights: &[BorrowedFd<'_>]) -> io::Result<()> {
        let socket: &UnixStream = channel.as_ref();
        socket
            .async_io(Interest::WRITABLE, || {
                let mut bytes = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(4))];
                let mut control = SendAncillaryBuffer::new(&mut bytes);
                if !rights.is_empty() {
                    assert!(control.push(SendAncillaryMessage::ScmRights(rights)));
                }
                assert_eq!(
                    sendmsg(
                        socket,
                        &[IoSlice::new(&[mark])],
                        &mut control,
                        SendFlags::NOSIGNAL,
                    )?,
                    1
                );
                Ok(())
            })
            .await
    }

    #[derive(Clone, Copy)]
    enum Scope {
        Current,
        WrongWorker,
        NoStream,
        Expired,
        PathProvided,
    }

    async fn receive_offer(
        id: Identity,
        job: Uuid,
        scope: Scope,
        marker: u8,
        rights: &[BorrowedFd<'_>],
    ) -> io::Result<(Grant, Input)> {
        let (server, client) = UnixStream::pair().unwrap();
        let uid = service_uid();
        let deadline = monotonic_ms()
            + if matches!(scope, Scope::Expired) {
                0
            } else {
                2_000
            };
        let (received, sent) = timeout(Duration::from_secs(3), async {
            tokio::join!(
                async {
                    let mut server = Channel::negotiate(server, uid).await.unwrap();
                    admit(&mut server, Uuid::new_v4()).await
                },
                async {
                    let mut client = Channel::connect(client, uid, None).await.unwrap();
                    let worker = client.receive().await.unwrap()["worker"].clone();
                    let source = if matches!(scope, Scope::PathProvided) {
                        json!({"ordinary_file": {"path": "/not-an-authorized-input"}})
                    } else {
                        json!({"ordinary_file": {}})
                    };
                    client
                        .send(&json!({
                            "worker": if matches!(scope, Scope::WrongWorker) {
                                json!(Uuid::new_v4())
                            } else {
                                worker
                            },
                            "job": job,
                            "station": id.station,
                            "catalog": id.catalog,
                            "deadline_ms": deadline,
                            "stream": !matches!(scope, Scope::NoStream),
                            "source": source,
                        }))
                        .await?;
                    push(&client, marker, rights).await
                }
            )
        })
        .await
        .expect("ordinary capability negotiation must finish within the test watchdog");
        if received.is_ok() {
            sent.expect("successful admission required a sent FD");
        }
        received
    }

    fn fd_copies(file: &File) -> usize {
        let wanted = file.metadata().unwrap();
        // Test-only inode observation, never a reopen or a production path lookup.
        fs::read_dir("/proc/self/fd")
            .unwrap()
            .filter_map(|entry| fs::metadata(entry.ok()?.path()).ok())
            .filter(|metadata| metadata.dev() == wanted.dev() && metadata.ino() == wanted.ino())
            .count()
    }

    fn fixture() -> (std::path::PathBuf, File) {
        let path = std::env::temp_dir().join(format!("ordinary-{}.wav", Uuid::new_v4()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        file.write_all(b"test").unwrap();
        file.set_len(SIZE).unwrap();
        (path, file)
    }

    #[tokio::test]
    async fn authenticated_ordinary_stream_admits_original_opened_readonly_fd_without_copy() {
        let (path, writable) = fixture();
        drop(writable);
        let mut opened = File::open(&path).unwrap();
        fs::remove_file(path).unwrap();
        opened.seek(SeekFrom::Start(2)).unwrap();
        let id = Identity::new();
        let job = Uuid::new_v4();
        assert_eq!(fd_copies(&opened), 1);
        let (grant, input) = receive_offer(id, job, Scope::Current, ORDINARY, &[opened.as_fd()])
            .await
            .expect("ordinary stream must admit one authenticated original read-only descriptor");
        assert!(grant.streaming());
        assert_eq!(grant.station, id.station);
        assert_eq!(grant.catalog, id.catalog);
        assert_eq!(grant.job, job);
        assert_eq!(
            fd_copies(&opened),
            2,
            "input owns the original inode, not a sealed copy"
        );
        assert_eq!(
            opened.stream_position().unwrap(),
            2,
            "admission must not read or seek"
        );
        drop(input);
        assert_eq!(fd_copies(&opened), 1, "input retirement closes its FD");
    }

    #[tokio::test]
    async fn ordinary_empty_completion_is_terminal_and_early_close_interrupts_format() {
        let uid = service_uid();
        for close_at_admission in [false, true] {
            let (path, writable) = fixture();
            drop(writable);
            let file = File::open(&path).unwrap();
            fs::remove_file(&path).unwrap();
            let listener = tokio::net::UnixListener::bind(&path).unwrap();
            let budget = Duration::from_secs(3);
            let (closed, observed) = tokio::sync::oneshot::channel();
            timeout(budget, async {
                tokio::join!(
                    async {
                        let (stream, _) = listener.accept().await.unwrap();
                        let mut server = Channel::negotiate(stream, uid).await.unwrap();
                        let (grant, input) = admit(&mut server, Uuid::new_v4()).await.unwrap();
                        assert!(matches!(input, Input::OrdinaryFile(_)));
                        let mut admitted =
                            PcmWriter::admit_ordinary(&mut server, grant).await.unwrap();
                        if close_at_admission {
                            admitted.interrupted().await;
                        } else {
                            let mut writer = admitted.start(8_000).await.unwrap();
                            assert_eq!(
                                writer.write(&[]).await.unwrap_err().kind(),
                                ErrorKind::InvalidData
                            );
                            writer.finish(true).await.unwrap();
                            server.interrupted().await;
                            closed.send(()).unwrap();
                        }
                    },
                    async {
                        let input = Input::OrdinaryFile(file);
                        if close_at_admission {
                            let stream = UnixStream::connect(&path).await.unwrap();
                            let deadline = monotonic_ms() + 2_000;
                            let (mut channel, _, _) =
                                begin(stream, uid, Identity::new(), input, deadline, true)
                                    .await
                                    .unwrap();
                            assert_eq!(channel.receive().await.unwrap()["status"], "admitted");
                            drop(channel);
                        } else {
                            let mut reader =
                                prepare_stream(&path, uid, Identity::new(), input, budget)
                                    .await
                                    .unwrap();
                            let mut block = [0.5; PCM_CHUNK];
                            let error = reader.read(&mut block).await.unwrap_err();
                            assert_eq!(error.kind(), ErrorKind::InvalidData);
                            assert!(block.iter().all(|sample| *sample == 0.5));
                            observed.await.unwrap();
                            assert!(reader.read(&mut block).await.is_err());
                        }
                    }
                );
            })
            .await
            .expect("ordinary admission and closure");
            fs::remove_file(path).unwrap();
        }
    }

    #[tokio::test]
    async fn ordinary_station_sender_uses_streaming_input_without_consuming_file() {
        let (path, writable) = fixture();
        drop(writable);
        let opened = File::open(&path).unwrap();
        let original = opened.metadata().unwrap();
        fs::remove_file(path).unwrap();
        let (server, client) = UnixStream::pair().unwrap();
        let uid = service_uid();
        let identity = Identity::new();
        let (accepted, started) = timeout(Duration::from_secs(3), async {
            tokio::join!(
                async {
                    let mut server = Channel::negotiate(server, uid).await.unwrap();
                    admit(&mut server, Uuid::new_v4()).await
                },
                begin(
                    client,
                    uid,
                    identity,
                    Input::OrdinaryFile(opened),
                    monotonic_ms() + 2_000,
                    true,
                ),
            )
        })
        .await
        .expect("ordinary station exchange");
        let (_, sent, prewarm) = started.unwrap();
        let (admitted, Input::OrdinaryFile(mut file)) = accepted.unwrap() else {
            panic!("ordinary input must not enter the legacy file branch")
        };
        assert_eq!(admitted.job, sent.job);
        assert_eq!(file.metadata().unwrap().ino(), original.ino());
        assert_eq!(file.stream_position().unwrap(), 0);
        assert!(!prewarm);
    }

    #[tokio::test]
    async fn ordinary_input_denies_wrong_scope_unsafe_fd_or_extra_rights() {
        let (path, writable) = fixture();
        let read_only = File::open(&path).unwrap();
        let path_only = OpenOptions::new()
            .read(true)
            .custom_flags(rustix::fs::OFlags::PATH.bits() as i32)
            .open(&path)
            .unwrap();
        fs::remove_file(path).unwrap();
        let (socket, _) = UnixStream::pair().unwrap();
        let one = [read_only.as_fd()];
        let two = [read_only.as_fd(), read_only.as_fd()];
        let four = [
            read_only.as_fd(),
            read_only.as_fd(),
            read_only.as_fd(),
            read_only.as_fd(),
        ];
        let cases = [
            (
                "worker generation",
                Scope::WrongWorker,
                ORDINARY,
                one.as_slice(),
            ),
            ("not incremental", Scope::NoStream, ORDINARY, one.as_slice()),
            ("expired", Scope::Expired, ORDINARY, one.as_slice()),
            (
                "arbitrary path",
                Scope::PathProvided,
                ORDINARY,
                one.as_slice(),
            ),
            ("upload marker", Scope::Current, b'F', one.as_slice()),
            ("missing descriptor", Scope::Current, ORDINARY, &[]),
            ("duplicate descriptor", Scope::Current, ORDINARY, &two),
            ("truncated rights", Scope::Current, ORDINARY, &four),
            (
                "write capable",
                Scope::Current,
                ORDINARY,
                &[writable.as_fd()],
            ),
            ("path only", Scope::Current, ORDINARY, &[path_only.as_fd()]),
            ("non-regular", Scope::Current, ORDINARY, &[socket.as_fd()]),
        ];
        let baseline = fd_copies(&read_only);
        for (name, scope, mark, rights) in cases {
            assert!(
                receive_offer(Identity::new(), Uuid::new_v4(), scope, mark, rights)
                    .await
                    .is_err(),
                "{name} must not obtain a grant"
            );
            assert_eq!(fd_copies(&read_only), baseline, "{name} leaked an FD");
        }
    }
}

// A whole-upload session always sends one sealed file and uses the active scope.
async fn upload_reply(
    respond: impl AsyncFnOnce(&mut Channel, Grant),
) -> io::Result<Option<(u32, Zeroizing<Vec<f32>>)>> {
    let uid = service_uid();
    let id = Identity::new();
    let path = std::env::temp_dir().join(format!("upload-{}.sock", Uuid::new_v4()));
    let listener = tokio::net::UnixListener::bind(&path)?;
    let (_, result) = tokio::join!(
        async {
            use std::os::unix::fs::FileExt;
            let (stream, _) = timeout(Duration::from_secs(3), listener.accept())
                .await
                .unwrap()
                .unwrap();
            let mut server = Channel::negotiate(stream, uid).await.unwrap();
            let (grant, input) = admit(&mut server, Uuid::new_v4()).await.unwrap();
            assert_eq!((grant.station, grant.catalog), (id.station, id.catalog));
            assert!(!grant.streaming());
            let Input::File(file, true) = input else {
                panic!("expected an upload");
            };
            let mut bytes = [0; 5];
            file.read_exact_at(&mut bytes, 0).unwrap();
            assert_eq!(&bytes, b"sound");
            respond(&mut server, grant).await;
        },
        prepare_upload(&path, uid, id, b"sound", Duration::from_secs(3))
    );
    std::fs::remove_file(path).unwrap();
    result
}

#[tokio::test]
async fn upload_only_a_current_exact_failure_rejects_the_content() {
    let result = upload_reply(async |server, grant| {
        reply(server, grant, "failed", None).await.unwrap();
    })
    .await;
    assert!(result.unwrap().is_none());
    for field in ["worker", "station", "catalog", "job", "deadline_ms", "x"] {
        let result = upload_reply(async |server, grant| {
            let mut frame = serde_json::to_value(grant).unwrap();
            frame["status"] = json!("failed");
            frame[field] = if field == "deadline_ms" {
                json!(grant.deadline_ms - 1)
            } else {
                json!(Uuid::new_v4())
            };
            server.send(&frame).await.unwrap();
        })
        .await;
        assert_eq!(
            result.unwrap_err().kind(),
            ErrorKind::InvalidData,
            "{field}"
        );
    }
    for status in ["busy", "unavailable", "cancelled", "warmed", "unknown"] {
        let result = upload_reply(async |server, grant| {
            reply(server, grant, status, None).await.unwrap();
        })
        .await;
        assert!(result.is_err(), "{status}");
    }
    assert!(upload_reply(async |_, _| {}).await.is_err());
}

#[tokio::test]
async fn upload_preserves_native_rate_and_validates_the_last_sample() {
    let result = upload_reply(async |server, grant| {
        let audio = Audio::prepare(22_050, &[-1.0, 0.0, 0.25, 1.0]).unwrap();
        reply(server, grant, "ready", Some(audio)).await.unwrap();
    })
    .await;
    let (rate, samples) = result.unwrap().unwrap();
    assert_eq!(rate, 22_050);
    assert_eq!(&samples[..], &[-1.0, 0.0, 0.25, 1.0]);

    for last in [f32::NAN, f32::INFINITY, -1.01] {
        let result = upload_reply(async |server, grant| {
            let bytes = [0.25_f32.to_le_bytes(), last.to_le_bytes()].concat();
            let audio = Audio {
                rate: 22_050,
                samples: 2,
                file: seal(&bytes).unwrap(),
            };
            reply(server, grant, "ready", Some(audio)).await.unwrap();
        })
        .await;
        assert_eq!(result.unwrap_err().kind(), ErrorKind::InvalidData);
    }
}

#[tokio::test]
async fn upload_expired_grant_cannot_reject_content_even_with_an_exact_reply() {
    let uid = service_uid();
    let (server, client) = UnixStream::pair().unwrap();
    let (server, client) = tokio::join!(
        Channel::negotiate(server, uid),
        Channel::connect(client, uid, None)
    );
    let mut server = server.unwrap();
    let client = ClientChannel::Native(client.unwrap());
    let grant = Grant {
        station: Uuid::new_v4(),
        catalog: Uuid::new_v4(),
        worker: Uuid::new_v4(),
        job: Uuid::new_v4(),
        deadline_ms: monotonic_ms(),
        stream: false,
    };
    reply(&mut server, grant, "failed", None).await.unwrap();
    assert!(terminal(client, grant, Expected::Upload).await.is_err());
}
