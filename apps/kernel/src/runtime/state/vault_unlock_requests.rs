//! MP-08 / MP-10 / MP-11: a human wait must be visible in the requesting
//! session. Only the short Vault mutation is serialized across sessions.
use super::runtime_vault_unlock_state::CloseInteractionOnDrop;
use super::*;
use crate::local::VaultUnlockSurface;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::{watch, Mutex as AsyncMutex};

struct RoomUnlockSlot {
    end: watch::Receiver<Option<RoomUnlockEnd>>,
    withdraw: watch::Sender<bool>,
    /// Active callers currently waiting on this Room's open unlock card.
    active_waiters: usize,
    /// True once a non-queue caller timed out and intentionally left the card open for the owner.
    left_open_for_retry: bool,
}

struct VaultRequests {
    mutation: Arc<AsyncMutex<()>>,
    /// Each Room's open unlock card, which every Vault use in that Room joins.
    rooms: Mutex<BTreeMap<String, RoomUnlockSlot>>,
    unlocked: watch::Sender<Option<VaultUnlockSurface>>,
}

/// How a Room's unlock card ended, for every use that waited on it.
#[derive(Clone)]
pub(super) enum RoomUnlockEnd {
    /// Unlocked, naming the window when a person unlocked outside the card.
    Unlocked(Option<VaultUnlockSurface>),
    Refused(Arc<DaemonError>),
}

/// A Vault use's place at its Room's unlock card.
pub(super) enum RoomUnlock {
    /// A card is already open in the Room: wait for its end.
    Joined {
        end: watch::Receiver<Option<RoomUnlockEnd>>,
    },
    /// No card is open: this use opens it and reports its end through the sender.
    Opened {
        sender: watch::Sender<Option<RoomUnlockEnd>>,
        end: watch::Receiver<Option<RoomUnlockEnd>>,
        withdraw: watch::Receiver<bool>,
    },
}

/// Tracks one active caller waiting on a Room's unlock card so cancelling the last queued prompt
/// closes its card without closing cards left open by timed-out tool/launch callers or other waiters.
pub(super) struct RoomUnlockWaitGuard {
    requests: Arc<VaultRequests>,
    session: String,
    end: watch::Receiver<Option<RoomUnlockEnd>>,
    leave_open: bool,
    withdraw_on_drop: bool,
}

impl RoomUnlockWaitGuard {
    pub(super) fn enter(
        path: &Path,
        session: &str,
        end: watch::Receiver<Option<RoomUnlockEnd>>,
    ) -> Self {
        let requests = requests(path);
        {
            let mut rooms = requests.rooms.lock().expect("vault room requests poisoned");
            if let Some(slot) = rooms
                .get_mut(session)
                .filter(|slot| slot.end.same_channel(&end))
            {
                slot.active_waiters += 1;
            }
        }
        Self {
            requests,
            session: session.to_owned(),
            end,
            leave_open: false,
            withdraw_on_drop: false,
        }
    }

    /// Marks this card as intentionally left open for the owner after a non-queue wait deadline.
    pub(super) fn leave_open_for_retry(&mut self) {
        self.leave_open = true;
    }

    /// Requests closing the Room's unlock card on drop when no other waiter or retry hold remains.
    pub(super) fn withdraw_if_last(&mut self) {
        self.withdraw_on_drop = true;
    }
}

impl Drop for RoomUnlockWaitGuard {
    fn drop(&mut self) {
        let mut rooms = self
            .requests
            .rooms
            .lock()
            .expect("vault room requests poisoned");
        let should_withdraw = if let Some(slot) = rooms
            .get_mut(&self.session)
            .filter(|slot| slot.end.same_channel(&self.end))
        {
            slot.active_waiters = slot.active_waiters.saturating_sub(1);
            if self.leave_open {
                slot.left_open_for_retry = true;
            }
            self.withdraw_on_drop && slot.active_waiters == 0 && !slot.left_open_for_retry
        } else {
            false
        };
        if should_withdraw {
            if let Some(slot) = rooms.remove(&self.session) {
                slot.withdraw.send_replace(true);
            }
        }
    }
}

/// Closes a Room's open unlock card when a queued prompt was cancelled before its promotion task
/// entered the wait loop (or when no waiter/retry hold remains).
pub(super) fn withdraw_room_unlock_if_unwaited(path: &Path, session: &str) {
    let requests = requests(path);
    let mut rooms = requests.rooms.lock().expect("vault room requests poisoned");
    let should_withdraw = rooms
        .get(session)
        .is_some_and(|slot| slot.active_waiters == 0 && !slot.left_open_for_retry);
    if should_withdraw {
        if let Some(slot) = rooms.remove(session) {
            slot.withdraw.send_replace(true);
        }
    }
}

type QueuedPromptCancellationMap = Mutex<BTreeMap<(String, String), watch::Sender<u64>>>;

fn queued_prompt_cancellations() -> &'static QueuedPromptCancellationMap {
    static CANCELLATIONS: OnceLock<QueuedPromptCancellationMap> = OnceLock::new();
    CANCELLATIONS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

pub(super) fn subscribe_queued_prompt_cancellations(
    session: &str,
    agent: &str,
) -> watch::Receiver<u64> {
    let key = (session.to_owned(), agent.to_owned());
    let mut map = queued_prompt_cancellations()
        .lock()
        .expect("queued prompt cancellation map poisoned");
    map.entry(key)
        .or_insert_with(|| watch::channel(0).0)
        .subscribe()
}

pub(super) fn notify_queued_prompt_cancelled(session: &str, agent: &str) {
    let key = (session.to_owned(), agent.to_owned());
    let mut map = queued_prompt_cancellations()
        .lock()
        .expect("queued prompt cancellation map poisoned");
    let sender = map.entry(key).or_insert_with(|| watch::channel(0).0);
    let next = (*sender.borrow()).wrapping_add(1);
    sender.send_replace(next);
}

fn requests(path: &Path) -> Arc<VaultRequests> {
    static REQUESTS: OnceLock<Mutex<BTreeMap<PathBuf, Arc<VaultRequests>>>> = OnceLock::new();
    let path = super::runtime_vault_unlock_state::expand_vault_path(&path.to_string_lossy());
    REQUESTS
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .expect("vault request map poisoned")
        .entry(path)
        .or_insert_with(|| {
            Arc::new(VaultRequests {
                mutation: Arc::new(AsyncMutex::new(())),
                rooms: Mutex::new(BTreeMap::new()),
                unlocked: watch::channel(None).0,
            })
        })
        .clone()
}

/// The agents (Room, agent) whose Vault use waits on their Room's unlock card now, and how many
/// of their uses wait.
fn waiting_agents() -> &'static Mutex<BTreeMap<(String, String), usize>> {
    static WAITING: OnceLock<Mutex<BTreeMap<(String, String), usize>>> = OnceLock::new();
    WAITING.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// One Vault use of an agent waiting on the unlock card, for as long as it waits.
pub(super) struct AgentVaultWait((String, String));

impl AgentVaultWait {
    pub(super) fn begin(session: &str, agent: &str) -> Self {
        let key = (session.to_owned(), agent.to_owned());
        *waiting_agents()
            .lock()
            .expect("vault waits poisoned")
            .entry(key.clone())
            .or_default() += 1;
        Self(key)
    }
}

impl Drop for AgentVaultWait {
    fn drop(&mut self) {
        let mut waiting = waiting_agents().lock().expect("vault waits poisoned");
        if let Some(count) = waiting.get_mut(&self.0) {
            *count -= 1;
            if *count == 0 {
                waiting.remove(&self.0);
            }
        }
    }
}

/// Whether a Vault use of the agent waits on its Room's unlock card now. A card the person left
/// open after its use stopped waiting holds nothing of the agent's.
pub(super) fn agent_waits_on_vault(session: &str, agent: &str) -> bool {
    waiting_agents()
        .lock()
        .expect("vault waits poisoned")
        .contains_key(&(session.to_owned(), agent.to_owned()))
}

pub(super) fn vault_unlock_request_lock(path: &Path) -> Arc<AsyncMutex<()>> {
    requests(path).mutation.clone()
}

/// Joins the Room's open unlock card, or opens it: one card per Room and Vault at a time.
pub(super) fn room_unlock(path: &Path, session: &str) -> RoomUnlock {
    let requests = requests(path);
    let mut rooms = requests.rooms.lock().expect("vault room requests poisoned");
    rooms.retain(|_, slot| {
        slot.end.borrow().is_none() && slot.end.has_changed().is_ok() && !*slot.withdraw.borrow()
    });
    if let Some(slot) = rooms.get(session) {
        return RoomUnlock::Joined {
            end: slot.end.clone(),
        };
    }
    let (sender, end) = watch::channel(None);
    let (withdraw_tx, withdraw) = watch::channel(false);
    rooms.insert(
        session.to_owned(),
        RoomUnlockSlot {
            end: end.clone(),
            withdraw: withdraw_tx,
            active_waiters: 0,
            left_open_for_retry: false,
        },
    );
    RoomUnlock::Opened {
        sender,
        end,
        withdraw,
    }
}

pub(super) fn vault_unlock_notifications(
    path: &Path,
) -> watch::Receiver<Option<VaultUnlockSurface>> {
    requests(path).unlocked.subscribe()
}

/// How a wait for a Vault unlock ended.
pub(super) enum VaultUnlockWait {
    Answered(PendingInteractionResolution),
    /// A person unlocked the Vault in another window; the card is already withdrawn.
    UnlockedElsewhere(VaultUnlockSurface),
    /// Every queued prompt waiting on this unlock card was cancelled; the card is already closed.
    Withdrawn,
}

pub(super) fn notify_vault_unlocked(path: &Path, surface: VaultUnlockSurface) {
    requests(path).unlocked.send_replace(Some(surface));
}

async fn wait_until_withdrawn(withdraw: &mut watch::Receiver<bool>) {
    let _ = withdraw.wait_for(|withdrawn| *withdrawn).await;
}

pub(super) struct VaultUnlockSignals<'a> {
    pub(super) vault_path: &'a Path,
    pub(super) unlocks: &'a mut watch::Receiver<Option<VaultUnlockSurface>>,
    pub(super) withdraw: &'a mut watch::Receiver<bool>,
}

impl KernelRuntimeState {
    /// A successful unlock in another session resumes this wait through the
    /// same authority path and withdraws only this wait's obsolete prompt.
    pub(super) async fn await_vault_unlock_interaction(
        &self,
        session_id: &str,
        interaction: crate::session::RuntimeInteraction,
        operation: &'static str,
        signals: VaultUnlockSignals<'_>,
        card: &mut Option<CloseInteractionOnDrop>,
    ) -> Result<VaultUnlockWait, DaemonError> {
        let VaultUnlockSignals {
            vault_path,
            unlocks,
            withdraw,
        } = signals;
        let id = interaction.id().to_owned();
        let agent_id = interaction.agent_id().map(str::to_owned);
        let waiting = agent_id
            .as_deref()
            .map(|agent| self.begin_vault_wait(session_id, agent))
            .unwrap_or_default();
        // The first attempt opens the card; a retry puts its refusal into the open one.
        let receiver = match card {
            None => {
                let receiver =
                    self.create_terminal_credential_interaction(session_id, interaction)?;
                *card = Some(CloseInteractionOnDrop {
                    state: self.clone(),
                    session_id: session_id.to_string(),
                    interaction_id: id.clone(),
                    handed_over: None,
                });
                receiver
            }
            Some(_) => self.owned.rearm_vault_card(session_id, interaction)?,
        };
        let wait = self.wait_for_vault_resolution(
            session_id,
            &id,
            receiver,
            operation,
            "vault unlock",
            None,
        );
        tokio::pin!(wait);
        let result = loop {
            tokio::select! {
                biased;
                () = wait_until_withdrawn(withdraw) => {
                    let _ = self.owned.settle_card_unavailable(
                        session_id,
                        &id,
                        "The queued prompt waiting for the Vault was cancelled.".into(),
                    );
                    break Ok(VaultUnlockWait::Withdrawn);
                }
                result = &mut wait => break result.map(VaultUnlockWait::Answered),
                Ok(()) = unlocks.changed() => {
                    let surface = (*unlocks.borrow_and_update()).unwrap_or(VaultUnlockSurface::Card);
                    match super::runtime_vault_unlock_state::vault_open_to_every_use(vault_path) {
                        Ok(true) => {
                            break self
                                .owned
                                .settle_vault_unlocked(session_id, &id, surface)
                                .map(|()| VaultUnlockWait::UnlockedElsewhere(surface));
                        }
                        Ok(false) => {}
                        Err(error) => break Err(error),
                    }
                }
            }
        };
        let refusal = match &result {
            Ok(VaultUnlockWait::Answered(resolution)) if resolution.status != "answered" => {
                Some("The Vault unlock card closed without an answer".to_owned())
            }
            Ok(VaultUnlockWait::Answered(resolution)) if !matches!(resolution.explicit_choice(), Some(choice) if choice != "cancel") => {
                Some("The Vault unlock was declined".to_owned())
            }
            Ok(VaultUnlockWait::Withdrawn) => {
                Some("The queued prompt waiting for the Vault was cancelled.".to_owned())
            }
            Err(error) => Some(format!("The Vault unlock failed: {error}")),
            _ => None,
        };
        // Boxed: callers hold this future across their own awaits and must stay small (MD-4).
        Box::pin(self.end_vault_wait(session_id, waiting, refusal)).await;
        result
    }
}
