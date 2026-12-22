//! Checked control, on-air playback and administrative upload validation stay distinct.
use crate::{Channel, CheckedSpeechChannel, Grant, OnAirScope, Request, Source, Speech};
use serde::{Deserialize, Serialize};
use std::io::{self, ErrorKind};
use uuid::Uuid;

/// The first frame after the existing checked version exchange. No preview
/// or persistent state descriptor exists on an on-air job stream.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "speech_connection",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum SpeechConnection {
    // A unit variant discards extra map fields. An empty struct enforces
    // the same strict schema as OnAir while keeping the wire form unchanged.
    /// The station explicitly selected memory-only operation.
    Control {},
    /// One already-opened cache directory follows this control frame.
    ControlDisk {
        device: u64,
        inode: u64,
    },
    OnAir {
        scope: OnAirScope,
        model: Uuid,
    },
    /// Only the completed draft and its companion configuration may follow.
    ValidateUpload {
        probe: crate::SpeechProbe,
    },
}

impl SpeechConnection {
    pub async fn send(self, checked: &mut CheckedSpeechChannel) -> io::Result<()> {
        checked.channel()?.send(&self).await?;
        checked.require_live()
    }

    pub async fn receive(checked: &mut CheckedSpeechChannel) -> io::Result<Self> {
        let bytes = checked.scope_frame().await?;
        serde_json::from_slice(&bytes).map_err(|_| ErrorKind::InvalidData.into())
    }
}

/// The caller has already checked selection on this authenticated stream.
/// Parse a Speech request only; do not receive descriptors on this path.
pub async fn admit_on_air_speech(
    channel: &mut Channel,
    worker: Uuid,
    scope: OnAirScope,
) -> io::Result<(Grant, Speech)> {
    channel.send(&serde_json::json!({"worker": worker})).await?;
    let bytes = channel.receive_bytes().await?;
    let request: Request = serde_json::from_slice(&bytes)?;
    let grant = request.grant();
    if grant.worker != worker
        || grant.job.is_nil()
        || scope.port.is_nil()
        || scope.catalog.is_nil()
        || scope.generation == 0
        || grant.station != scope.port
        || grant.catalog != scope.catalog
    {
        return Err(ErrorKind::PermissionDenied.into());
    }
    grant.remaining()?;
    let Source::Speech(speech) = request.source else {
        return Err(ErrorKind::InvalidData.into());
    };
    if grant.streaming() && (!speech.literal || speech.prewarm) {
        return Err(ErrorKind::InvalidData.into());
    }
    speech.validate()?;
    Ok((grant, speech))
}

pub(super) async fn open_checked(
    path: &std::path::Path,
    kind: SpeechConnection,
) -> io::Result<CheckedSpeechChannel> {
    let stream = tokio::net::UnixStream::connect(path).await?;
    let mut checked =
        CheckedSpeechChannel::negotiate(stream, crate::LocalSpeechRole::Controller).await?;
    kind.send(&mut checked).await?;
    Ok(checked)
}

/// Connect one control owner; submit a complete confirmed snapshot using
/// send_on_air_snapshot before any on-air admission.
pub async fn connect_speech_control(
    path: &std::path::Path,
    budget: std::time::Duration,
) -> io::Result<CheckedSpeechChannel> {
    tokio::time::timeout(budget, open_checked(path, SpeechConnection::Control {})).await?
}

async fn begin_on_air(
    path: &std::path::Path,
    scope: OnAirScope,
    model: Uuid,
    speech: Speech,
    budget: std::time::Duration,
    stream: bool,
) -> io::Result<(crate::ClientChannel, Grant, bool)> {
    let ms = u64::try_from(budget.as_millis()).map_err(|_| ErrorKind::InvalidInput)?;
    crate::require((1..=crate::MAX_BUDGET_MS).contains(&ms))?;
    crate::require(
        !model.is_nil() && !scope.port.is_nil() && !scope.catalog.is_nil() && scope.generation != 0,
    )?;
    speech.validate()?;
    // validate() has already excluded literal prewarm.
    crate::require(!stream || speech.literal)?;
    let deadline = crate::monotonic_ms() + ms;
    let channel = open_checked(path, SpeechConnection::OnAir { scope, model }).await?;
    crate::begin_job(
        crate::ClientChannel::Checked(channel),
        crate::Identity {
            station: scope.port,
            catalog: scope.catalog,
        },
        crate::Input::Speech(speech),
        deadline,
        stream,
    )
    .await
}

/// Prepare composed speech as a whole, or confirm prewarm, on one checked
/// connection. The caller still checks its selected scope on completion.
pub async fn prepare_on_air(
    path: &std::path::Path,
    scope: OnAirScope,
    model: Uuid,
    speech: Speech,
    budget: std::time::Duration,
) -> io::Result<Option<crate::Audio>> {
    tokio::time::timeout(budget, async {
        let (channel, grant, prewarm) =
            begin_on_air(path, scope, model, speech, budget, false).await?;
        crate::finish_whole(channel, grant, prewarm).await
    })
    .await?
}

/// Read source-rate literal speech. The returned reader owns the same checked
/// peer and channel; it cannot reconnect using the per-job grant.
pub async fn prepare_on_air_stream(
    path: &std::path::Path,
    scope: OnAirScope,
    model: Uuid,
    speech: Speech,
    budget: std::time::Duration,
) -> io::Result<crate::PcmReader> {
    tokio::time::timeout(budget, async {
        let (channel, grant, _) = begin_on_air(path, scope, model, speech, budget, true).await?;
        crate::PcmReader::from_channel(channel, grant).await
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monotonic_ms;
    use serde_json::json;
    use std::time::Duration;
    use tokio::{net::UnixStream, time::timeout};

    #[test]
    fn voice_upload_probe_requires_a_distinct_pathless_request() {
        let stamp = |inode| {
            json!({
                "device":1, "inode":inode, "bytes":128,
                "modified":[1,0], "changed":[1,0]
            })
        };
        let request = json!({
            "speech_connection":"validate_upload",
            "probe":{
                "job":Uuid::new_v4(), "deadline_ms":monotonic_ms()+5_000,
                "model":stamp(11), "config":stamp(12)
            }
        });
        let typed: SpeechConnection = serde_json::from_value(request.clone())
            .expect("a checked upload probe needs its own verb");
        assert_eq!(serde_json::to_value(typed).unwrap(), request);
        for key in ["path", "text", "selector", "scope", "cache", "prewarm"] {
            let mut extra = request.clone();
            extra["probe"][key] = json!(null);
            assert!(serde_json::from_value::<SpeechConnection>(extra).is_err());
        }
        let mut misplaced = request.clone();
        misplaced["speech_connection"] = json!("on_air");
        assert!(serde_json::from_value::<SpeechConnection>(misplaced).is_err());
        let mut incomplete = request;
        incomplete["probe"]
            .as_object_mut()
            .unwrap()
            .remove("config");
        assert!(serde_json::from_value::<SpeechConnection>(incomplete).is_err());
    }

    #[test]
    fn on_air_job_identifies_a_model_without_a_path() {
        let scope = OnAirScope {
            port: Uuid::from_u128(1),
            catalog: Uuid::from_u128(2),
            generation: 1,
        };
        let model = Uuid::from_u128(3);
        let connection = SpeechConnection::OnAir { scope, model };
        let mut wire = serde_json::to_value(connection).unwrap();
        assert_eq!(
            wire,
            json!({"speech_connection":"on_air","scope":scope,"model":model})
        );
        wire["selector"] = json!("other.onnx");
        assert!(serde_json::from_value::<SpeechConnection>(wire).is_err());
    }

    #[test]
    fn only_typed_control_and_on_air_are_accepted() {
        assert_eq!(
            serde_json::from_value::<SpeechConnection>(json!({"speech_connection":"control"}))
                .unwrap(),
            SpeechConnection::Control {}
        );
        assert_eq!(
            serde_json::to_value(SpeechConnection::Control {}).unwrap(),
            json!({"speech_connection":"control"})
        );
        for bad in [
            json!({"speech_connection":"control","scope":null}),
            json!({"speech_connection":"control","model":Uuid::from_u128(2)}),
            json!({"speech_connection":"preview"}),
            json!({"speech_connection":"on_air"}),
        ] {
            assert!(
                serde_json::from_value::<SpeechConnection>(bad.clone()).is_err(),
                "{bad}"
            );
        }
    }

    fn scope() -> OnAirScope {
        OnAirScope {
            port: Uuid::from_u128(1),
            catalog: Uuid::from_u128(2),
            generation: 8,
        }
    }

    fn incomplete(current: OnAirScope) -> [OnAirScope; 3] {
        [
            OnAirScope {
                port: Uuid::nil(),
                ..current
            },
            OnAirScope {
                catalog: Uuid::nil(),
                ..current
            },
            OnAirScope {
                generation: 0,
                ..current
            },
        ]
    }

    fn cue(literal: bool, prewarm: bool) -> Speech {
        Speech {
            text: zeroize::Zeroizing::new("Fixture cue.".to_owned()),
            speed_percent: 100,
            level_db: 0,
            prewarm,
            literal,
            valid_from: None,
        }
    }

    #[tokio::test]
    async fn invalid_stream_selection_is_rejected_before_connecting() {
        let current = scope();
        let model = Uuid::from_u128(3);
        let start = |selected, model, speech| {
            begin_on_air(
                std::path::Path::new("unused"),
                selected,
                model,
                speech,
                Duration::from_secs(2),
                true,
            )
        };
        for missing in incomplete(current) {
            let error = start(missing, model, cue(true, false)).await.err().unwrap();
            assert_eq!(error.kind(), ErrorKind::InvalidData);
        }
        for (asked, speech) in [
            (Uuid::nil(), cue(true, false)),
            (model, cue(false, false)),
            (model, cue(false, true)),
            (model, cue(true, true)),
        ] {
            let error = start(current, asked, speech).await.err().unwrap();
            assert_eq!(error.kind(), ErrorKind::InvalidData);
        }
    }

    async fn offer(
        current: OnAirScope,
        worker: Uuid,
        request: Request,
    ) -> io::Result<(Grant, Speech)> {
        let (listener, caller) = UnixStream::pair().unwrap();
        let uid = rptadv_station_ipc::service_uid();
        let (actual, ()) = tokio::join!(
            async {
                let mut channel = Channel::negotiate(listener, uid).await.unwrap();
                timeout(
                    Duration::from_secs(2),
                    admit_on_air_speech(&mut channel, worker, current),
                )
                .await
                .expect("speech-only path must not wait for any descriptor")
            },
            async {
                let mut channel = Channel::connect(caller, uid, None).await.unwrap();
                assert_eq!(channel.receive().await.unwrap(), json!({"worker": worker}));
                channel.send(&request).await.unwrap();
                // Keep the stream open until the service decides; send no rights.
                channel.interrupted().await;
            }
        );
        actual
    }

    #[tokio::test]
    async fn speech_ingress_checks_tuple_and_refuses_file_without_waiting_for_a_descriptor() {
        let current = scope();
        let worker = Uuid::from_u128(3);
        let request = |current: OnAirScope| Request {
            worker,
            station: current.port,
            catalog: current.catalog,
            job: Uuid::new_v4(),
            deadline_ms: monotonic_ms() + 5_000,
            stream: false,
            source: Source::Speech(cue(true, false)),
        };
        for stream in [false, true] {
            let sent = Request {
                stream,
                ..request(current)
            };
            let job = sent.job;
            let (grant, speech) = offer(current, worker, sent).await.unwrap();
            assert_eq!(grant.job, job);
            assert_eq!(grant.streaming(), stream);
            assert!(speech.literal);
        }
        for missing in incomplete(current) {
            let rejected = offer(missing, worker, request(missing)).await;
            assert!(matches!(rejected, Err(e) if e.kind() == ErrorKind::PermissionDenied));
        }
        let mut wrong_worker = request(current);
        wrong_worker.worker = Uuid::from_u128(4);
        let mut missing_job = request(current);
        missing_job.job = Uuid::nil();
        let mut wrong_station = request(current);
        wrong_station.station = Uuid::from_u128(5);
        let mut wrong_catalog = request(current);
        wrong_catalog.catalog = Uuid::from_u128(6);
        for stale in [wrong_worker, missing_job, wrong_station, wrong_catalog] {
            let rejected = offer(current, worker, stale).await;
            assert!(matches!(rejected, Err(e) if e.kind() == ErrorKind::PermissionDenied));
        }
        let file = Request {
            source: Source::File {
                bytes: 16,
                uploaded: true,
            },
            ..request(current)
        };
        let rejected = offer(current, worker, file).await;
        assert!(matches!(rejected, Err(e) if e.kind() == ErrorKind::InvalidData));
        for (literal, prewarm) in [(false, false), (false, true), (true, true)] {
            let incompatible = Request {
                stream: true,
                source: Source::Speech(cue(literal, prewarm)),
                ..request(current)
            };
            let rejected = offer(current, worker, incompatible).await;
            assert!(matches!(rejected, Err(e) if e.kind() == ErrorKind::InvalidData));
        }
    }
}
