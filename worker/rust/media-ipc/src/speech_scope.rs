//! One managed, confirmed on-air snapshot per checked Product connection.
//! This protocol is private to Speech. It is not a job grant or preview realm.
use crate::CheckedSpeechChannel;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::{self, ErrorKind},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{Mutex, watch},
    time::timeout,
};
use uuid::Uuid;

// Managed manifest max_paths=32768 with at least one site slot, a mandatory
// slot for every configured port, and an exclusive upper limit on bindings.
const MAX_MANAGED_PORTS: u32 = 32_766;
const FRAME_LIMIT: usize = 65_536; // existing station Channel<65536>
const SEND_ROWS: usize = 256; // batching only, not a new operator limit
const EXCHANGE: Duration = Duration::from_secs(2);

/// The selected ResourceId on the wire, its immutable catalog correlation,
/// and its own media generation (not the adapter or job sequence).
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OnAirScope {
    pub port: Uuid,
    pub catalog: Uuid,
    pub generation: u64,
}

/// One original selector confirmed by Product for this exact port. Only the
/// control connection carries selectors. On-air jobs carry the opaque ID.
#[derive(Clone, Debug, Eq)]
pub struct OnAirVoice {
    pub port: Uuid,
    pub model: Uuid,
    pub selector: std::path::PathBuf,
    pub fingerprint: [u8; 32],
}

// Path equality normalizes separators. Authored spellings are part of the
// selection even when they currently resolve to the same file.
impl PartialEq for OnAirVoice {
    fn eq(&self, other: &Self) -> bool {
        self.port == other.port
            && self.model == other.model
            && self.selector.as_os_str() == other.selector.as_os_str()
            && self.fingerprint == other.fingerprint
    }
}

type Voices = BTreeMap<Uuid, OnAirVoice>;

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "scope", rename_all = "snake_case", deny_unknown_fields)]
enum ScopeFrame {
    Begin {
        update: u64,
        count: u32,
        voice_count: u32,
    },
    Chunk {
        update: u64,
        offset: u32,
        rows: Vec<OnAirScope>,
    },
    Voice {
        update: u64,
        port: Uuid,
        model: Uuid,
        selector: std::path::PathBuf,
        fingerprint: [u8; 32],
    },
    Commit {
        update: u64,
    },
}

impl ScopeFrame {
    fn begin(update: u64, ports: usize, voices: usize) -> io::Result<Self> {
        let count = u32::try_from(ports).map_err(|_| invalid())?;
        require(update > 0 && count <= MAX_MANAGED_PORTS)?;
        Ok(Self::Begin {
            update,
            count,
            voice_count: u32::try_from(voices).map_err(|_| invalid())?,
        })
    }
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "scope", rename_all = "snake_case", deny_unknown_fields)]
enum ScopeAck {
    Committed { update: u64 },
}

impl ScopeAck {
    async fn send(self, peer: &mut CheckedSpeechChannel) -> io::Result<()> {
        timeout(EXCHANGE, peer.channel()?.send(&self)).await??;
        peer.require_live()
    }
}

fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}

fn denied() -> io::Error {
    ErrorKind::PermissionDenied.into()
}

fn require(ok: bool) -> io::Result<()> {
    ok.then_some(()).ok_or_else(invalid)
}

#[derive(Default)]
struct Transaction {
    previous: u64,
    pending: Option<Pending>,
}

struct Pending {
    update: u64,
    count: u32,
    rows: BTreeMap<Uuid, OnAirScope>,
    remaining_voices: u32,
    voices: BTreeMap<Uuid, Voices>,
}

impl Transaction {
    fn apply(&mut self, frame: ScopeFrame) -> io::Result<Option<Pending>> {
        match frame {
            ScopeFrame::Begin {
                update,
                count,
                voice_count,
            } => {
                require(
                    self.pending.is_none() && update > self.previous && count <= MAX_MANAGED_PORTS,
                )?;
                self.pending = Some(Pending {
                    update,
                    count,
                    rows: BTreeMap::new(),
                    remaining_voices: voice_count,
                    voices: BTreeMap::new(),
                });
            }
            ScopeFrame::Chunk {
                update,
                offset,
                rows,
            } => {
                let pending = self.pending.as_mut().ok_or_else(invalid)?;
                require(
                    pending.update == update
                        && offset as usize == pending.rows.len()
                        && !rows.is_empty()
                        && rows.len() <= (pending.count - offset) as usize,
                )?;
                for row in rows {
                    require(!row.port.is_nil() && !row.catalog.is_nil() && row.generation != 0)?;
                    require(!pending.rows.contains_key(&row.port))?;
                    pending.rows.insert(row.port, row);
                }
            }
            ScopeFrame::Voice {
                update,
                port,
                model,
                selector,
                fingerprint,
            } => {
                let pending = self.pending.as_mut().ok_or_else(invalid)?;
                require(
                    pending.update == update
                        && pending.remaining_voices > 0
                        && pending.rows.len() == pending.count as usize
                        && pending.rows.contains_key(&port)
                        && !model.is_nil()
                        && !selector.as_os_str().is_empty()
                        && !selector.as_os_str().as_encoded_bytes().contains(&0),
                )?;
                let bindings = pending.voices.entry(port).or_default();
                require(!bindings.contains_key(&model))?;
                bindings.insert(
                    model,
                    OnAirVoice {
                        port,
                        model,
                        selector,
                        fingerprint,
                    },
                );
                pending.remaining_voices -= 1;
            }
            ScopeFrame::Commit { update } => {
                let pending = self.pending.take().ok_or_else(invalid)?;
                require(
                    pending.update == update
                        && pending.rows.len() == pending.count as usize
                        && pending.remaining_voices == 0,
                )?;
                self.previous = update;
                return Ok(Some(pending));
            }
        }
        Ok(None)
    }
}

struct Life {
    invocation: [u8; 16],
    live: watch::Sender<bool>,
}

struct Retire(Arc<Life>);
impl Drop for Retire {
    fn drop(&mut self) {
        self.0.live.send_replace(false);
    }
}

struct AckFence<'a> {
    owner: &'a Life,
    state: &'a mut Confirmed,
    armed: bool,
}

impl AckFence<'_> {
    fn finish(mut self, receipt: io::Result<()>) -> io::Result<()> {
        if receipt.is_err() {
            self.owner.live.send_replace(false);
            self.state.replace(BTreeMap::new(), BTreeMap::new());
            return Err(denied());
        }
        self.armed = false;
        Ok(())
    }
}

impl Drop for AckFence<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.owner.live.send_replace(false);
        }
    }
}

struct Selected {
    scope: OnAirScope,
    voices: Voices,
    live: watch::Sender<bool>,
}

#[derive(Default)]
struct Confirmed {
    owner: Option<Arc<Life>>,
    rows: BTreeMap<Uuid, Selected>,
}

impl Confirmed {
    fn claim(&mut self, life: &Arc<Life>) -> io::Result<()> {
        if self
            .owner
            .as_ref()
            .is_some_and(|owner| *owner.live.borrow())
        {
            return Err(denied());
        }
        self.replace(BTreeMap::new(), BTreeMap::new());
        self.owner = Some(Arc::clone(life));
        Ok(())
    }

    // Hold the admission lock through the checked ACK. On cancellation the
    // armed fence retires this owner before the lock can be released.
    fn begin_commit<'a>(
        &'a mut self,
        life: &'a Arc<Life>,
        next: Pending,
    ) -> io::Result<AckFence<'a>> {
        if !self
            .owner
            .as_ref()
            .is_some_and(|owner| Arc::ptr_eq(owner, life))
            || !*life.live.borrow()
        {
            return Err(denied());
        }
        let fence = AckFence {
            owner: life,
            state: self,
            armed: true,
        };
        fence.state.replace(next.rows, next.voices);
        Ok(fence)
    }

    fn admit(
        &self,
        invocation: [u8; 16],
        asked: OnAirScope,
        model: Uuid,
    ) -> io::Result<(SpeechScopeLease, SelectedVoiceBinding)> {
        let owner = self
            .owner
            .as_ref()
            .filter(|owner| owner.invocation == invocation && *owner.live.borrow())
            .ok_or_else(denied)?;
        let selected = self
            .rows
            .get(&asked.port)
            .filter(|row| row.scope == asked)
            .ok_or_else(denied)?;
        let voice = selected.voices.get(&model).ok_or_else(denied)?;
        let lease = SpeechScopeLease {
            connection: owner.live.subscribe(),
            scope: selected.live.subscribe(),
        };
        let binding = lease.bind_selected_voice(voice)?;
        Ok((lease, binding))
    }

    fn replace(&mut self, next: BTreeMap<Uuid, OnAirScope>, mut models: BTreeMap<Uuid, Voices>) {
        let mut old = std::mem::take(&mut self.rows);
        self.rows = next
            .into_iter()
            .map(|(port, scope)| {
                let voices = models.remove(&port).unwrap_or_default();
                let selected = match old.remove(&port) {
                    Some(existing) if existing.scope == scope && existing.voices == voices => {
                        existing
                    }
                    Some(retired) => {
                        retired.live.send_replace(false);
                        Selected {
                            scope,
                            voices,
                            live: watch::channel(true).0,
                        }
                    }
                    None => Selected {
                        scope,
                        voices,
                        live: watch::channel(true).0,
                    },
                };
                (port, selected)
            })
            .collect();
        for selected in old.into_values() {
            selected.live.send_replace(false);
        }
    }
}

/// Used by off-thread jobs only; never becomes a playback-tail mute.
pub struct SpeechScopeLease {
    connection: watch::Receiver<bool>,
    scope: watch::Receiver<bool>,
}

/// A binding to the live connection and selection. Only the checked control
/// snapshot can supply this selector. A job cannot mint or serialize a binding.
pub struct SelectedVoiceBinding {
    voice: OnAirVoice,
    connection: watch::Receiver<bool>,
    scope: watch::Receiver<bool>,
}

impl SpeechScopeLease {
    /// Bind metadata derived from one exact confirmed authored voice. This is
    /// not a resolver; callers may not supply data from an untrusted job.
    fn bind_selected_voice(&self, voice: &OnAirVoice) -> io::Result<SelectedVoiceBinding> {
        if voice.model.is_nil() || !self.is_current() {
            return Err(denied());
        }
        Ok(SelectedVoiceBinding {
            voice: voice.clone(),
            connection: self.connection.clone(),
            scope: self.scope.clone(),
        })
    }

    /// Return the exact legacy identity only for a matching live opaque model.
    /// Even a reused numeric tuple cannot borrow another selection's lease.
    pub fn authorize_selected_voice<'a>(
        &self,
        asked: Uuid,
        chosen: &'a SelectedVoiceBinding,
    ) -> io::Result<&'a OnAirVoice> {
        if asked == chosen.voice.model
            && self.connection.same_channel(&chosen.connection)
            && self.scope.same_channel(&chosen.scope)
            && self.is_current()
        {
            Ok(&chosen.voice)
        } else {
            Err(denied())
        }
    }

    /// Check immediately before preparing or admitting output on this channel.
    pub fn is_current(&self) -> bool {
        *self.connection.borrow() && *self.scope.borrow()
    }

    /// Resolves when this scope retires or the verified owner connection dies.
    pub async fn retired(&mut self) {
        loop {
            if !self.is_current() {
                return;
            }
            let alive = tokio::select! {
                result = self.connection.changed() => result.is_ok(),
                result = self.scope.changed() => result.is_ok(),
            };
            if !alive {
                return;
            }
        }
    }
}

/// The companion owns one instance for its Speech-only admission path.
#[derive(Default)]
pub struct SpeechScopes {
    inner: Mutex<Confirmed>,
}

impl SpeechScopes {
    /// Serve a whole control connection. Invalid updates terminate the
    /// connection; its lease expires without affecting another incarnation.
    pub async fn serve(&self, mut peer: CheckedSpeechChannel) -> io::Result<()> {
        peer.require_live()?;
        let life = Arc::new(Life {
            invocation: peer.invocation(),
            live: watch::channel(true).0,
        });
        {
            let mut state = self.inner.lock().await;
            peer.require_live()?;
            state.claim(&life)?;
        }
        let _retire = Retire(Arc::clone(&life));
        let mut incoming = Transaction::default();
        loop {
            let frame = if incoming.pending.is_some() {
                timeout(EXCHANGE, peer.scope_frame()).await??
            } else {
                peer.scope_frame().await?
            };
            let decoded = serde_json::from_slice(&frame).map_err(io::Error::other)?;
            if let Some(next) = incoming.apply(decoded)? {
                let mut state = self.inner.lock().await;
                peer.require_live()?;
                let ack = ScopeAck::Committed {
                    update: next.update,
                };
                let fence = state.begin_commit(&life, next)?;
                let receipt = ack.send(&mut peer).await;
                fence.finish(receipt)?;
            }
        }
    }

    /// Check the exact tuple and same Product incarnation before job intake.
    pub async fn admit(
        &self,
        peer: &CheckedSpeechChannel,
        asked: OnAirScope,
        model: Uuid,
    ) -> io::Result<(SpeechScopeLease, SelectedVoiceBinding)> {
        let state = self.inner.lock().await;
        peer.require_live()?;
        state.admit(peer.invocation(), asked, model)
    }
}

async fn send_frame(peer: &mut CheckedSpeechChannel, frame: ScopeFrame) -> io::Result<()> {
    let bytes = serde_json::to_vec(&frame).map_err(io::Error::other)?;
    require(bytes.len() <= FRAME_LIMIT)?;
    timeout(EXCHANGE, peer.channel()?.send_bytes(&bytes)).await??;
    peer.require_live()
}

/// Send the already-confirmed Product origin set once. The owner must retire
/// this connection on an error and never publish pending work without ACK.
pub async fn send_on_air_snapshot(
    peer: &mut CheckedSpeechChannel,
    update: u64,
    rows: &[OnAirScope],
    voices: &[OnAirVoice],
) -> io::Result<()> {
    let begin = ScopeFrame::begin(update, rows.len(), voices.len())?;
    send_frame(peer, begin).await?;
    for (index, rows) in rows.chunks(SEND_ROWS).enumerate() {
        send_frame(
            peer,
            ScopeFrame::Chunk {
                update,
                offset: (index * SEND_ROWS) as u32,
                rows: rows.to_vec(),
            },
        )
        .await?;
    }
    for binding in voices {
        send_frame(
            peer,
            ScopeFrame::Voice {
                update,
                port: binding.port,
                model: binding.model,
                selector: binding.selector.clone(),
                fingerprint: binding.fingerprint,
            },
        )
        .await?;
    }
    send_frame(peer, ScopeFrame::Commit { update }).await?;
    let received = timeout(EXCHANGE, peer.scope_frame()).await??;
    let ack: ScopeAck = serde_json::from_slice(&received).map_err(io::Error::other)?;
    require(ack == ScopeAck::Committed { update })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(id: u128, generation: u64) -> OnAirScope {
        OnAirScope {
            port: Uuid::from_u128(id),
            catalog: Uuid::from_u128(id + 10),
            generation,
        }
    }

    fn ready_snapshot(update: u64, row: OnAirScope, model: Uuid) -> Pending {
        let mut tx = Transaction::default();
        tx.apply(ScopeFrame::begin(update, 1, 1).unwrap()).unwrap();
        tx.apply(ScopeFrame::Chunk {
            update,
            offset: 0,
            rows: vec![row],
        })
        .unwrap();
        tx.apply(ScopeFrame::Voice {
            update,
            port: row.port,
            model,
            selector: "site.onnx".into(),
            fingerprint: [7; 32],
        })
        .unwrap();
        tx.apply(ScopeFrame::Commit { update }).unwrap().unwrap()
    }

    fn owner() -> Arc<Life> {
        Arc::new(Life {
            invocation: [7; 16],
            live: watch::channel(true).0,
        })
    }

    fn refused<T>(result: io::Result<T>) {
        assert!(matches!(result, Err(error) if error.kind() == ErrorKind::PermissionDenied));
    }

    #[test]
    fn outbound_snapshot_requires_a_positive_update_and_bounded_port_count() {
        assert!(ScopeFrame::begin(0, 0, 0).is_err());
        assert!(ScopeFrame::begin(1, MAX_MANAGED_PORTS as usize + 1, 0).is_err());
        assert!(ScopeFrame::begin(1, 0, 0).is_ok());
    }

    #[test]
    fn control_reconnect_cannot_inherit_an_unretired_owner_or_its_selection() {
        let mut state = Confirmed::default();
        let row = site(1, 7);
        let model = Uuid::from_u128(3);
        let first = owner();
        let next = owner();
        let snapshot = || ready_snapshot(1, row, model);
        state.claim(&first).unwrap();
        let ack = state.begin_commit(&first, snapshot()).unwrap();
        ack.finish(Ok(())).unwrap();
        let (lease, binding) = state.admit(first.invocation, row, model).unwrap();
        refused(state.claim(&next));
        refused(state.begin_commit(&next, ready_snapshot(2, row, model)));
        refused(state.admit([8; 16], row, model));
        assert!(lease.authorize_selected_voice(model, &binding).is_ok());

        drop(Retire(Arc::clone(&first)));
        assert!(!lease.is_current());
        refused(state.begin_commit(&first, ready_snapshot(2, row, model)));
        refused(state.admit(first.invocation, row, model));
        state.claim(&next).unwrap();
        refused(state.admit(next.invocation, row, model));
        let ack = state.begin_commit(&next, snapshot()).unwrap();
        ack.finish(Ok(())).unwrap();
        let (fresh, selected) = state.admit(next.invocation, row, model).unwrap();
        refused(fresh.authorize_selected_voice(model, &binding));
        assert!(fresh.authorize_selected_voice(model, &selected).is_ok());
    }

    #[test]
    fn failed_commit_receipt_retires_even_an_unchanged_voice_before_unlock() {
        for reason in [
            ErrorKind::PermissionDenied,
            ErrorKind::BrokenPipe,
            ErrorKind::TimedOut,
        ] {
            let mut state = Confirmed::default();
            let row = site(1, 7);
            let model = Uuid::from_u128(3);
            let life = owner();
            state.claim(&life).unwrap();
            let first = ready_snapshot(1, row, model);
            let ack = state.begin_commit(&life, first).unwrap();
            ack.finish(Ok(())).unwrap();
            let (lease, _) = state.admit(life.invocation, row, model).unwrap();
            let next = ready_snapshot(2, row, model);
            let ack = state.begin_commit(&life, next).unwrap();
            assert!(lease.is_current());
            refused(ack.finish(Err(reason.into())));
            assert!(!lease.is_current());
            assert!(!*life.live.borrow());
            assert!(state.rows.is_empty());
            refused(state.admit(life.invocation, row, model));
        }
    }

    #[test]
    fn rejected_snapshot_steps_never_advance_the_committed_update() {
        let row = site(1, 7);
        let begin = || ScopeFrame::Begin {
            update: 2,
            count: 1,
            voice_count: 1,
        };
        let chunk = |rows| ScopeFrame::Chunk {
            update: 2,
            offset: 0,
            rows,
        };
        let voice = |update, selector: &str| ScopeFrame::Voice {
            update,
            port: row.port,
            model: Uuid::from_u128(4),
            selector: selector.into(),
            fingerprint: [7; 32],
        };
        let missing_catalog = OnAirScope {
            catalog: Uuid::nil(),
            ..row
        };
        for (with_row, step) in [
            (false, begin()),
            (false, chunk(Vec::new())),
            (false, chunk(vec![site(0, 7)])),
            (false, chunk(vec![missing_catalog])),
            (false, voice(2, "site.onnx")),
            (true, voice(1, "site.onnx")),
            (true, voice(2, "")),
        ] {
            let mut tx = Transaction {
                previous: 1,
                pending: None,
            };
            tx.apply(begin()).unwrap();
            if with_row {
                tx.apply(chunk(vec![row])).unwrap();
            }
            assert!(matches!(tx.apply(step), Err(e) if e.kind() == ErrorKind::InvalidData));
            assert_eq!(tx.previous, 1);
        }
        for extra in [voice(2, "site.onnx"), ScopeFrame::Commit { update: 1 }] {
            let mut tx = Transaction::default();
            tx.apply(begin()).unwrap();
            tx.apply(chunk(vec![row])).unwrap();
            tx.apply(voice(2, "site.onnx")).unwrap();
            assert!(matches!(tx.apply(extra), Err(e) if e.kind() == ErrorKind::InvalidData));
            assert_eq!(tx.previous, 0);
        }
    }

    #[test]
    fn port_withdrawal_then_interrupted_ack_wake_only_retired_jobs() {
        let one = site(1, 7);
        let two = site(2, 9);
        let owner = owner();
        let model = Uuid::from_u128(3);
        let mut state = Confirmed::default();
        state.claim(&owner).unwrap();
        let initial = ready_snapshot(1, two, model);
        state.replace([(one.port, one), (two.port, two)].into(), initial.voices);
        let lease = |port| SpeechScopeLease {
            connection: owner.live.subscribe(),
            scope: state.rows[&port].live.subscribe(),
        };
        let mut removed = lease(one.port);
        let mut kept = lease(two.port);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        {
            let mut first = std::pin::pin!(removed.retired());
            let mut second = std::pin::pin!(kept.retired());
            assert!(first.as_mut().poll(&mut cx).is_pending());
            assert!(second.as_mut().poll(&mut cx).is_pending());

            let update = ready_snapshot(2, two, model);
            let ack = state.begin_commit(&owner, update).unwrap();
            assert!(first.as_mut().poll(&mut cx).is_ready());
            assert!(second.as_mut().poll(&mut cx).is_pending());
            drop(ack);
            assert!(*state.rows[&two.port].live.borrow());
            assert!(second.as_mut().poll(&mut cx).is_ready());
        }
        assert!(!removed.is_current());
        assert!(!kept.is_current());
        assert!(!*owner.live.borrow());
    }

    #[test]
    fn disposal_of_the_selection_table_ends_a_pending_wait() {
        let row = site(1, 7);
        let mut state = Confirmed::default();
        state.replace([(row.port, row)].into(), BTreeMap::new());
        let (_owner, connection) = watch::channel(true);
        let mut lease = SpeechScopeLease {
            connection,
            scope: state.rows[&row.port].live.subscribe(),
        };
        let mut wait = std::pin::pin!(lease.retired());
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(wait.as_mut().poll(&mut cx).is_pending());
        drop(state);
        assert!(wait.as_mut().poll(&mut cx).is_ready());
    }

    #[test]
    fn only_complete_ordered_transactions_commit() {
        let mut t = Transaction::default();
        let mut idle = Transaction::default();
        idle.apply(ScopeFrame::Begin {
            update: 1,
            count: 1,
            voice_count: 0,
        })
        .unwrap();
        assert!(
            idle.apply(ScopeFrame::Chunk {
                update: 1,
                offset: 0,
                rows: vec![site(1, 0)],
            })
            .is_err()
        );
        assert!(
            t.apply(ScopeFrame::Begin {
                update: 1,
                count: 2,
                voice_count: 0,
            })
            .unwrap()
            .is_none()
        );
        assert!(
            t.apply(ScopeFrame::Chunk {
                update: 1,
                offset: 0,
                rows: vec![site(1, 1)]
            })
            .unwrap()
            .is_none()
        );
        assert!(
            t.apply(ScopeFrame::Chunk {
                update: 2,
                offset: 1,
                rows: vec![site(2, 1)]
            })
            .is_err()
        );
        assert!(
            t.apply(ScopeFrame::Chunk {
                update: 1,
                offset: 0,
                rows: vec![site(2, 1)]
            })
            .is_err()
        );
        assert!(
            t.apply(ScopeFrame::Chunk {
                update: 1,
                offset: 1,
                rows: vec![site(1, 1)]
            })
            .is_err()
        );
        assert!(
            t.apply(ScopeFrame::Chunk {
                update: 1,
                offset: 1,
                rows: vec![site(2, 1)]
            })
            .unwrap()
            .is_none()
        );
        assert_eq!(
            t.apply(ScopeFrame::Commit { update: 1 })
                .unwrap()
                .unwrap()
                .rows
                .len(),
            2
        );
        assert!(
            t.apply(ScopeFrame::Begin {
                update: 1,
                count: 0,
                voice_count: 0,
            })
            .is_err()
        );
        assert!(
            t.apply(ScopeFrame::Begin {
                update: 2,
                count: MAX_MANAGED_PORTS + 1,
                voice_count: 0,
            })
            .is_err()
        );
        t.apply(ScopeFrame::Begin {
            update: 2,
            count: 1,
            voice_count: 0,
        })
        .unwrap();
        assert!(t.apply(ScopeFrame::Commit { update: 2 }).is_err());
    }

    #[test]
    fn replacement_and_connection_eof_retire_only_the_intended_permits() {
        let mut state = Confirmed::default();
        state.replace(
            [(site(1, 1).port, site(1, 1)), (site(2, 1).port, site(2, 1))].into(),
            BTreeMap::new(),
        );
        let owner = Arc::new(Life {
            invocation: [3; 16],
            live: watch::channel(true).0,
        });
        let end = Retire(Arc::clone(&owner));
        let leave = SpeechScopeLease {
            connection: owner.live.subscribe(),
            scope: state.rows[&site(1, 1).port].live.subscribe(),
        };
        let keep = SpeechScopeLease {
            connection: owner.live.subscribe(),
            scope: state.rows[&site(2, 1).port].live.subscribe(),
        };
        state.replace(
            [(site(1, 2).port, site(1, 2)), (site(2, 1).port, site(2, 1))].into(),
            BTreeMap::new(),
        );
        assert!(!leave.is_current());
        assert!(keep.is_current());
        drop(end);
        assert!(!keep.is_current());
    }

    #[test]
    fn model_snapshot_requires_each_confirmed_binding_before_commit() {
        let scope = site(1, 7);
        let begin = serde_json::json!({
            "scope": "begin", "count": 1, "update": 1, "voice_count": 2
        });
        let voice = |id: u128, port: Uuid| {
            serde_json::from_value(serde_json::json!({
                "scope": "voice", "update": 1, "port": port,
                "model": Uuid::from_u128(id), "selector": format!("voice-{id}.onnx"),
                "fingerprint": vec![id as u8; 32]
            }))
            .expect("typed voice binding on the control channel")
        };
        let partial = || {
            let mut txn = Transaction::default();
            txn.apply(serde_json::from_value(begin.clone()).expect("snapshot declares its voices"))
                .unwrap();
            txn.apply(ScopeFrame::Chunk {
                update: 1,
                offset: 0,
                rows: vec![scope],
            })
            .unwrap();
            assert!(txn.apply(voice(11, scope.port)).unwrap().is_none());
            txn
        };
        let commit = || ScopeFrame::Commit { update: 1 };
        assert!(partial().apply(commit()).is_err());
        assert!(partial().apply(voice(11, scope.port)).is_err());
        assert!(partial().apply(voice(12, site(2, 7).port)).is_err());
        assert!(partial().apply(voice(0, scope.port)).is_err());
        let mut all = partial();
        assert!(all.apply(voice(12, scope.port)).unwrap().is_none());
        assert!(all.apply(commit()).unwrap().is_some());
    }

    #[test]
    fn changing_only_an_authored_selector_retires_only_that_port() {
        let first = site(1, 7);
        let second = site(2, 8);
        let ports = || [(first.port, first), (second.port, second)].into();
        let model = Uuid::from_u128(3);
        let bindings = |path: &str| {
            let original = OnAirVoice {
                port: first.port,
                model,
                selector: path.into(),
                fingerprint: [9; 32],
            };
            [(first.port, [(model, original)].into())].into()
        };
        let mut state = Confirmed::default();
        state.replace(ports(), bindings("dir/voice.onnx"));
        let changed = state.rows[&first.port].live.subscribe();
        let held = state.rows[&second.port].live.subscribe();
        state.replace(ports(), bindings("dir/voice.onnx"));
        assert!(*changed.borrow() && *held.borrow());
        state.replace(ports(), bindings("dir/./voice.onnx"));
        assert!(!*changed.borrow() && *held.borrow());
        let current = &state.rows[&first.port];
        assert_eq!(
            current.voices[&model].selector.as_os_str(),
            "dir/./voice.onnx"
        );
        let removal = current.live.subscribe();
        state.replace(ports(), BTreeMap::new());
        assert!(!*removal.borrow() && *held.borrow());
        assert!(state.rows[&first.port].voices.is_empty());
    }

    #[test]
    fn worst_fixed_chunk_fits_existing_frame() {
        let row = OnAirScope {
            port: Uuid::from_u128(u128::MAX),
            catalog: Uuid::from_u128(u128::MAX),
            generation: u64::MAX,
        };
        assert!(
            serde_json::to_vec(&ScopeFrame::Chunk {
                update: u64::MAX,
                offset: MAX_MANAGED_PORTS - 1,
                rows: vec![row; SEND_ROWS]
            })
            .unwrap()
            .len()
                <= FRAME_LIMIT
        );
        assert!(
            serde_json::from_str::<ScopeFrame>(
                r#"{"scope":"begin","update":1,"count":0,"undocumented":1}"#
            )
            .is_err()
        );
    }
}

#[cfg(test)]
mod selected_voice_tests {
    use super::*;

    #[test]
    fn two_authored_models_remain_distinct_and_cannot_cross_retired_scope() {
        let (owner, connection) = watch::channel(true);
        let (selected, scope) = watch::channel(true);
        let lease = SpeechScopeLease { connection, scope };
        let first = Uuid::from_u128(1);
        let second = Uuid::from_u128(2);
        let authored = |model, stamp| OnAirVoice {
            port: Uuid::from_u128(3),
            model,
            selector: format!("original-{stamp}.onnx").into(),
            fingerprint: [stamp; 32],
        };
        let other_port = OnAirVoice {
            port: Uuid::from_u128(9),
            ..authored(first, 3)
        };
        assert_ne!(authored(first, 3), other_port);
        assert_ne!(authored(first, 3), authored(second, 3));
        let first_choice = lease.bind_selected_voice(&authored(first, 3)).unwrap();
        let second_choice = lease.bind_selected_voice(&authored(second, 4)).unwrap();
        assert_eq!(
            lease
                .authorize_selected_voice(first, &first_choice)
                .unwrap(),
            &authored(first, 3)
        );
        assert_eq!(
            lease
                .authorize_selected_voice(second, &second_choice)
                .unwrap(),
            &authored(second, 4)
        );
        assert!(
            lease
                .authorize_selected_voice(first, &second_choice)
                .is_err()
        );
        assert!(
            lease
                .authorize_selected_voice(Uuid::from_u128(5), &first_choice)
                .is_err()
        );
        assert!(
            lease
                .bind_selected_voice(&authored(Uuid::nil(), 6))
                .is_err()
        );

        // A real changed selection is a different watch, even if scoped IDs
        // could be repeated; matching model ID alone does not authorize it.
        let (_replacement, scope) = watch::channel(true);
        let replacement = SpeechScopeLease {
            connection: owner.subscribe(),
            scope,
        };
        assert!(
            replacement
                .authorize_selected_voice(first, &first_choice)
                .is_err()
        );
        selected.send_replace(false);
        assert!(
            lease
                .authorize_selected_voice(first, &first_choice)
                .is_err()
        );
        let fresh_choice = replacement
            .bind_selected_voice(&authored(first, 7))
            .unwrap();
        assert_eq!(
            replacement
                .authorize_selected_voice(first, &fresh_choice)
                .unwrap(),
            &authored(first, 7)
        );
        let (_other_owner, connection) = watch::channel(true);
        let (_next, scope) = watch::channel(true);
        let next_owner = SpeechScopeLease { connection, scope };
        assert!(next_owner.is_current());
        assert!(
            next_owner
                .authorize_selected_voice(first, &fresh_choice)
                .is_err()
        );
        owner.send_replace(false);
        assert!(
            replacement
                .bind_selected_voice(&authored(first, 7))
                .is_err()
        );
        assert!(
            replacement
                .authorize_selected_voice(first, &fresh_choice)
                .is_err()
        );
    }
}
