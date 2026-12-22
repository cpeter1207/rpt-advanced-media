//! One bounded off-thread native PCM producer and its authenticated stream writer.
use crate::{STOP, provider::MediaError, retire};
use rptadv_media_ipc::PcmWriter;
use std::{
    io::{self, ErrorKind},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::{
    sync::{mpsc, oneshot},
    task::{JoinHandle, spawn_blocking},
};
use zeroize::Zeroizing;

type Packet = Result<Option<Zeroizing<Vec<f32>>>, MediaError>;

pub(super) struct LivePcm {
    rate: oneshot::Receiver<u32>,
    input: mpsc::Receiver<Packet>,
    cancelled: Arc<AtomicBool>,
    task: JoinHandle<()>,
}

impl LivePcm {
    pub(super) fn spawn(
        produce: impl FnOnce(
            &dyn Fn() -> bool,
            &mut dyn FnMut(u32) -> Result<(), MediaError>,
            &mut dyn FnMut(&[f32]) -> Result<(), MediaError>,
        ) -> Result<(), MediaError>
        + Send
        + 'static,
    ) -> Self {
        let (format, rate) = oneshot::channel();
        let (chunks, input) = mpsc::channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let signal = Arc::clone(&cancelled);
        let task = spawn_blocking(move || {
            let mut format = Some(format);
            let result = produce(
                &|| signal.load(Ordering::Acquire) || STOP.load(Ordering::Acquire),
                &mut |rate| {
                    format
                        .take()
                        .ok_or(MediaError::InvalidOutput)?
                        .send(rate)
                        .map_err(|_| MediaError::Cancelled)
                },
                &mut |pcm| {
                    chunks
                        .blocking_send(Ok(Some(Zeroizing::new(pcm.to_vec()))))
                        .map_err(|_| MediaError::Cancelled)
                },
            );
            // Close the native stream first. If it never reached format, unblock
            // the format waiter before posting the decoder's terminal result.
            drop(format);
            let _ = chunks.blocking_send(result.map(|()| None));
        });
        Self {
            rate,
            input,
            cancelled,
            task,
        }
    }

    pub(super) async fn rate(&mut self) -> io::Result<u32> {
        (&mut self.rate)
            .await
            .map_err(|_| ErrorKind::InvalidData.into())
    }

    pub(super) async fn write(&mut self, mut output: PcmWriter<'_>) -> io::Result<()> {
        loop {
            let packet = tokio::select! {
                biased;
                _ = output.interrupted() => return Err(ErrorKind::Interrupted.into()),
                packet = self.input.recv() => packet.ok_or(ErrorKind::UnexpectedEof)?,
            };
            match packet {
                Ok(Some(pcm)) => output.write(&pcm).await?,
                terminal => return output.finish(terminal.is_ok()).await,
            }
        }
    }

    pub(super) async fn retire(self) {
        self.cancelled.store(true, Ordering::Release);
        drop(self.input);
        retire(self.task).await;
    }
}
