//! Incremental source-rate replies on the existing single-job private channel.

use super::{
    Channel, Grant, Identity, Input, MAX_BUDGET_MS, UnixStream, begin, monotonic_ms, require,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{future::Future, io, io::ErrorKind, path::Path, time::Duration};
use tokio::time::timeout;
use zeroize::Zeroizing;

/// One bounded off-thread PCM span; the station's existing ring owns playout.
pub const PCM_CHUNK: usize = 4096;
const PCM: u8 = b'S';
const COMPLETE: u8 = b'E';
const FAILED: u8 = b'X';

fn sample(bytes: &[u8]) -> f32 {
    f32::from_le_bytes(bytes.try_into().expect("four-byte PCM value"))
}

fn valid(sample: f32) -> bool {
    sample.is_finite() && (-1.0..=1.0).contains(&sample)
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum AdmissionStatus {
    Admitted,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct AdmissionFrame {
    grant: Grant,
    status: AdmissionStatus,
}

#[derive(Clone, Copy)]
enum Transfer {
    Bounded(Grant),
    Ordinary,
}

impl Transfer {
    async fn io<T>(self, io: impl Future<Output = io::Result<T>>) -> io::Result<T> {
        match self {
            Self::Bounded(grant) => timeout(grant.remaining()?, io).await?,
            Self::Ordinary => io.await,
        }
    }

    fn check(self) -> io::Result<()> {
        if let Self::Bounded(grant) = self {
            grant.remaining()?;
        }
        Ok(())
    }
}

/// An acknowledged ordinary job retains its channel through Format.
pub struct AdmittedOrdinary<'a> {
    channel: &'a mut Channel,
    grant: Grant,
}

impl<'a> AdmittedOrdinary<'a> {
    pub async fn interrupted(&mut self) {
        self.channel.interrupted().await;
    }

    pub async fn start(self, rate: u32) -> io::Result<PcmWriter<'a>> {
        PcmWriter::start_with(self.channel, self.grant, rate, Transfer::Ordinary).await
    }
}

/// The sole reply writer; nonordinary streams retain the original grant deadline.
pub struct PcmWriter<'a> {
    channel: &'a mut Channel,
    transfer: Transfer,
}

impl<'a> PcmWriter<'a> {
    /// The caller must already hold the permit and the validated ordinary FD.
    pub async fn admit_ordinary(
        channel: &'a mut Channel,
        grant: Grant,
    ) -> io::Result<AdmittedOrdinary<'a>> {
        let frame = AdmissionFrame {
            grant,
            status: AdmissionStatus::Admitted,
        };
        require(grant.streaming())?;
        timeout(
            grant.remaining()?,
            channel.send(&serde_json::to_value(frame)?),
        )
        .await??;
        grant.remaining()?;
        Ok(AdmittedOrdinary { channel, grant })
    }

    pub async fn start(channel: &'a mut Channel, grant: Grant, rate: u32) -> io::Result<Self> {
        Self::start_with(channel, grant, rate, Transfer::Bounded(grant)).await
    }

    async fn start_with(
        channel: &'a mut Channel,
        grant: Grant,
        rate: u32,
        transfer: Transfer,
    ) -> io::Result<Self> {
        require(grant.streaming() && (8_000..=192_000).contains(&rate))?;
        transfer
            .io(channel.send(&json!({"grant": grant, "rate": rate, "stream": 1})))
            .await?;
        Ok(Self { channel, transfer })
    }

    pub async fn write(&mut self, samples: &[f32]) -> io::Result<()> {
        require((1..=PCM_CHUNK).contains(&samples.len()) && samples.iter().copied().all(valid))?;
        let mut frame = Zeroizing::new([0; 1 + PCM_CHUNK * 4]);
        frame[0] = PCM;
        for (bytes, value) in frame[1..].chunks_exact_mut(4).zip(samples) {
            bytes.copy_from_slice(&value.to_le_bytes());
        }
        self.transfer
            .io(self.channel.send_bytes(&frame[..1 + samples.len() * 4]))
            .await
    }

    /// A disconnected or pipelining peer retires this single outstanding stream.
    pub async fn interrupted(&mut self) {
        self.channel.interrupted().await;
    }

    /// Clean EOF is explicit. A decoder failure cannot masquerade as successful EOF.
    pub async fn finish(self, completed: bool) -> io::Result<()> {
        let end = if completed { COMPLETE } else { FAILED };
        self.transfer.io(self.channel.send_bytes(&[end])).await
    }
}

/// Station-side source reader. Dropping it closes the offer and revokes unfinished work.
pub struct PcmReader {
    channel: Option<super::ClientChannel>,
    transfer: Transfer,
    rate: u32,
    retired: bool,
    heard_pcm: bool,
}

impl PcmReader {
    pub(super) async fn from_channel(
        channel: super::ClientChannel,
        grant: Grant,
    ) -> io::Result<Self> {
        Self::read_format(channel, grant, Transfer::Bounded(grant)).await
    }

    async fn read_format(
        mut channel: super::ClientChannel,
        grant: Grant,
        transfer: Transfer,
    ) -> io::Result<Self> {
        let mut format = transfer.io(channel.receive()).await?;
        let rate: u32 = serde_json::from_value(
            format
                .as_object_mut()
                .ok_or(ErrorKind::InvalidData)?
                .remove("rate")
                .ok_or(ErrorKind::InvalidData)?,
        )?;
        require(
            format == json!({"grant": grant, "stream": 1}) && (8_000..=192_000).contains(&rate),
        )?;
        transfer.check()?;
        Ok(Self {
            channel: Some(channel),
            transfer,
            rate,
            retired: false,
            heard_pcm: false,
        })
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Receive one ordered span or successful terminal. Invalid/truncated replies retire the job.
    pub async fn read(&mut self, output: &mut [f32; PCM_CHUNK]) -> io::Result<Option<usize>> {
        require(!self.retired)?;
        self.retired = true; // a partially consumed read is never retryable
        // An invalid, terminal, or abandoned ordinary read closes its channel.
        // Other prepared streams retain their existing lifetime.
        let mut ordinary = if matches!(self.transfer, Transfer::Ordinary) {
            self.channel.take()
        } else {
            None
        };
        let channel = ordinary
            .as_mut()
            .or(self.channel.as_mut())
            .ok_or(ErrorKind::BrokenPipe)?;
        let bytes = self.transfer.io(channel.receive_bytes()).await?;
        self.transfer.check()?;
        match bytes.as_slice() {
            [COMPLETE] if self.heard_pcm || matches!(self.transfer, Transfer::Bounded(_)) => {
                Ok(None)
            }
            [FAILED] => Err(ErrorKind::Other.into()),
            [PCM, body @ ..] => {
                require((4..=PCM_CHUNK * 4).contains(&body.len()) && body.len() % 4 == 0)?;
                require(body.chunks_exact(4).map(sample).all(valid))?;
                for (out, value) in output.iter_mut().zip(body.chunks_exact(4).map(sample)) {
                    *out = value;
                }
                self.retired = false;
                self.heard_pcm = true;
                if ordinary.is_some() {
                    self.channel = ordinary;
                }
                Ok(Some(body.len() / 4))
            }
            _ => Err(ErrorKind::InvalidData.into()),
        }
    }
}

/// Open the incremental path for file/upload or literal speech, not composed speech.
pub async fn prepare_stream(
    path: &Path,
    uid: u32,
    id: Identity,
    input: Input,
    budget: Duration,
) -> io::Result<PcmReader> {
    let millis = u64::try_from(budget.as_millis()).map_err(|_| ErrorKind::InvalidInput)?;
    require((1..=MAX_BUDGET_MS).contains(&millis))?;
    let deadline_ms = monotonic_ms() + millis;
    if matches!(&input, Input::OrdinaryFile(_)) {
        let (channel, grant) = timeout(budget, async {
            let (mut channel, grant, _) = begin(
                UnixStream::connect(path).await?,
                uid,
                id,
                input,
                deadline_ms,
                true,
            )
            .await?;
            let message = timeout(grant.remaining()?, channel.receive_bytes()).await??;
            let AdmissionFrame {
                grant: received,
                status: AdmissionStatus::Admitted,
            } = serde_json::from_slice(&message)?;
            let expected = Grant {
                stream: false,
                ..grant
            };
            require(received == expected)?;
            grant.remaining()?;
            Ok::<_, io::Error>((channel, grant))
        })
        .await??;
        return PcmReader::read_format(channel, grant, Transfer::Ordinary).await;
    }
    timeout(budget, async {
        let (channel, grant, _) = begin(
            UnixStream::connect(path).await?,
            uid,
            id,
            input,
            deadline_ms,
            true,
        )
        .await?;
        PcmReader::from_channel(channel, grant).await
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{admit, reply};
    use rptadv_station_ipc::service_uid;
    use tokio::sync::oneshot;
    use uuid::Uuid;

    fn request() -> Input {
        Input::file(b"approved bytes", true).unwrap()
    }

    #[tokio::test]
    async fn incremental_first_source_rate_chunk_precedes_completion_under_pressure() {
        let uid = service_uid();
        let id = Identity::new();
        let (server, client) = UnixStream::pair().unwrap();
        let (received, release_worker) = oneshot::channel();
        let deadline = monotonic_ms() + 5_000;
        tokio::join!(
            async {
                let mut server = Channel::negotiate(server, uid).await.unwrap();
                let (grant, _) = admit(&mut server, Uuid::new_v4()).await.unwrap();
                let mut output = PcmWriter::start(&mut server, grant, 22_050).await.unwrap();
                output.write(&[0.125, -0.25]).await.unwrap();
                // Remaining PCM cannot exist until the station sees the first frame.
                release_worker.await.unwrap();
                for index in 1..=32 {
                    output
                        .write(&[index as f32 / 64.0; PCM_CHUNK])
                        .await
                        .unwrap();
                }
                output.finish(true).await.unwrap();
            },
            async {
                let (channel, grant, _) = begin(client, uid, id, request(), deadline, true)
                    .await
                    .unwrap();
                let mut audio = PcmReader::from_channel(channel, grant).await.unwrap();
                let mut buffer = [0.0; PCM_CHUNK];
                assert_eq!(audio.rate(), 22_050);
                assert_eq!(audio.read(&mut buffer).await.unwrap(), Some(2));
                assert_eq!(&buffer[..2], &[0.125, -0.25]);
                received.send(()).unwrap();
                for index in 1..=32 {
                    assert_eq!(audio.read(&mut buffer).await.unwrap(), Some(PCM_CHUNK));
                    assert!(buffer.iter().all(|sample| *sample == index as f32 / 64.0));
                }
                assert_eq!(audio.read(&mut buffer).await.unwrap(), None);
                assert!(audio.read(&mut buffer).await.is_err());
            }
        );
    }

    #[tokio::test]
    async fn incremental_rejects_wrong_grant_and_never_treats_failure_as_eof() {
        let uid = service_uid();
        for case in [
            "foreign",
            "terminal_failure",
            "truncated",
            "invalid_span",
            "retired",
        ] {
            let id = Identity::new();
            let (server, client) = UnixStream::pair().unwrap();
            let deadline = monotonic_ms() + 5_000;
            tokio::join!(
                async {
                    let mut server = Channel::negotiate(server, uid).await.unwrap();
                    let (mut grant, _) = admit(&mut server, Uuid::new_v4()).await.unwrap();
                    if case == "foreign" {
                        grant.job = Uuid::new_v4();
                        let _ = PcmWriter::start(&mut server, grant, 8_000).await.unwrap();
                    } else if case == "terminal_failure" {
                        let writer = PcmWriter::start(&mut server, grant, 8_000).await.unwrap();
                        writer.finish(false).await.unwrap();
                    } else {
                        let mut writer = PcmWriter::start(&mut server, grant, 8_000).await.unwrap();
                        if case == "invalid_span" {
                            assert!(writer.write(&[f32::NAN]).await.is_err());
                            server.send_bytes(&[PCM, 0]).await.unwrap();
                        } else if case == "retired" {
                            writer.write(&[0.25]).await.unwrap();
                            // No more output after the owner abandons this streaming grant.
                            assert!(server.receive_bytes().await.is_err());
                        }
                    }
                },
                async {
                    let (channel, grant, _) = begin(client, uid, id, request(), deadline, true)
                        .await
                        .unwrap();
                    let reader = PcmReader::from_channel(channel, grant).await;
                    if case == "foreign" {
                        assert!(reader.is_err());
                    } else {
                        let mut audio = reader.unwrap();
                        let mut buffer = [0.; PCM_CHUNK];
                        if case == "retired" {
                            assert_eq!(audio.read(&mut buffer).await.unwrap(), Some(1));
                            drop(audio);
                        } else {
                            assert!(audio.read(&mut buffer).await.is_err(), "{case}");
                            assert!(audio.read(&mut buffer).await.is_err(), "{case}");
                            assert!(buffer.iter().all(|sample| *sample == 0.));
                        }
                    }
                }
            );
        }
    }

    #[tokio::test]
    async fn incremental_format_requires_an_integer_sample_rate() {
        let uid = service_uid();
        let (server, client) = UnixStream::pair().unwrap();
        let ((), result) = tokio::join!(
            async {
                let mut server = Channel::negotiate(server, uid).await.unwrap();
                let (grant, _) = admit(&mut server, Uuid::new_v4()).await.unwrap();
                server
                    .send(&json!({"grant": grant, "rate": null, "stream": 1}))
                    .await
                    .unwrap();
            },
            async {
                let deadline = monotonic_ms() + 5_000;
                let (channel, grant, _) =
                    begin(client, uid, Identity::new(), request(), deadline, true)
                        .await
                        .unwrap();
                PcmReader::from_channel(channel, grant).await
            }
        );
        assert_eq!(result.err().unwrap().kind(), ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn incremental_keeps_whole_composed_speech_reply() {
        let uid = service_uid();
        let id = Identity::new();
        let (server, client) = UnixStream::pair().unwrap();
        let composed = Input::Speech(crate::Speech {
            text: Zeroizing::new("Station ready".into()),
            speed_percent: 100,
            level_db: 0,
            prewarm: false,
            literal: false,
            valid_from: None,
        });
        let (_, audio) = tokio::join!(
            async {
                let mut server = Channel::negotiate(server, uid).await.unwrap();
                let (grant, _) = admit(&mut server, Uuid::new_v4()).await.unwrap();
                assert!(!grant.streaming());
                let denied = PcmWriter::start(&mut server, grant, 8_000).await;
                assert_eq!(denied.err().unwrap().kind(), ErrorKind::InvalidData);
                let prepared = crate::Audio::prepare(8_000, &[0.25]).unwrap();
                reply(&mut server, grant, "ready", Some(prepared))
                    .await
                    .unwrap();
            },
            crate::run(client, uid, id, composed, Duration::from_secs(5))
        );
        assert_eq!(&audio.unwrap().unwrap().read().unwrap()[..], &[0.25]);
    }
}
