//! Stop an owned test child normally so its exit handlers can flush coverage.
use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
use std::{process::Child, time::Duration};
use tokio::time::{sleep, timeout};

pub(super) struct Service(pub(super) Child);

impl Service {
    pub(super) async fn stop_cleanly(mut self) {
        // We are the only waiter. An unreaped child retains its PID even if
        // it exits between this check and opening the process descriptor.
        assert!(self.0.try_wait().unwrap().is_none());
        let child = pidfd_open(Pid::from_child(&self.0), PidfdFlags::empty()).unwrap();
        pidfd_send_signal(child, Signal::TERM).expect("signal the owned service");
        let status = timeout(Duration::from_secs(5), async {
            loop {
                if let Some(status) = self.0.try_wait().unwrap() {
                    return status;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("service failed to stop after SIGTERM");
        assert!(status.success(), "service did not exit cleanly: {status}");
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        // Forced cleanup is only for an aborted fixture, never a passing exit.
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}
