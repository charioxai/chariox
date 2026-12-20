//! Durable auto-revert guard for remote and agent connectivity changes (Wi-Fi off, mobile data
//! off, airplane mode on). A phone kernel can lose every network path the moment a radio turns
//! off; keeping the restore point on disk and arming a local revert timer ensures the machine
//! cannot be stranded unreachable.
use crate::local::{AirplaneCommand, DeviceCommand, MobileCommand, WifiCommand};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::sync::{oneshot, Mutex};

/// Default window for the owner to confirm a remote or agent connectivity cut before the machine
/// restores connectivity automatically.
pub(crate) const DEFAULT_CONNECTIVITY_REVERT_WAIT: Duration = Duration::from_secs(60);
/// Default backoff between retries if NetworkManager or BlueZ is momentarily busy during revert.
pub(crate) const DEFAULT_CONNECTIVITY_REVERT_RETRY: Duration = Duration::from_secs(1);
/// How long an agent's pre-change connectivity approval card stays open before failing closed.
pub(crate) const CONNECTIVITY_AGENT_APPROVAL_TIMEOUT_SECS: u64 = 120;
/// Durable file under `DeviceEnvironment::settings_dir` so a crash during the revert window still
/// restores connectivity on startup.
pub(crate) const CONNECTIVITY_REVERT_FILE: &str = "connectivity-revert.json";
/// Kernel operation prefix for kernel-wide connectivity approval and auto-revert cards.
pub(crate) const CONNECTIVITY_GUARD_OPERATION_PREFIX: &str = "connectivity-guard:";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConnectivityChange {
    WifiOff,
    MobileDataOff,
    AirplaneOn,
}

impl ConnectivityChange {
    /// Returns the connectivity-disabling change requested by `command`, if any.
    pub(crate) fn classify_disable(command: &DeviceCommand) -> Option<Self> {
        match command {
            DeviceCommand::Wifi(WifiCommand::SetEnabled { enabled: false }) => Some(Self::WifiOff),
            DeviceCommand::Mobile(MobileCommand::SetDataEnabled { on: false }) => {
                Some(Self::MobileDataOff)
            }
            DeviceCommand::Airplane(AirplaneCommand::SetEnabled { enabled: true }) => {
                Some(Self::AirplaneOn)
            }
            _ => None,
        }
    }

    /// Returns which pending disable `command` explicitly undoes, if any.
    pub(crate) fn classify_restore(command: &DeviceCommand) -> Option<Self> {
        match command {
            DeviceCommand::Wifi(WifiCommand::SetEnabled { enabled: true }) => Some(Self::WifiOff),
            DeviceCommand::Mobile(MobileCommand::SetDataEnabled { on: true }) => {
                Some(Self::MobileDataOff)
            }
            DeviceCommand::Airplane(AirplaneCommand::SetEnabled { enabled: false }) => {
                Some(Self::AirplaneOn)
            }
            _ => None,
        }
    }

    pub(crate) fn action_copy_key(self) -> &'static str {
        match self {
            Self::WifiOff => "connectivity_action_wifi_off",
            Self::MobileDataOff => "connectivity_action_mobile_off",
            Self::AirplaneOn => "connectivity_action_airplane_on",
        }
    }
}

/// Which connectivity switches must be restored if the change is not confirmed in time.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) struct PendingConnectivityRevert {
    #[serde(default)]
    pub wifi: bool,
    #[serde(default)]
    pub mobile: bool,
    #[serde(default)]
    pub airplane: bool,
    #[serde(default)]
    pub revert_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interaction_id: Option<String>,
}

impl PendingConnectivityRevert {
    pub(crate) fn is_empty(&self) -> bool {
        !self.wifi && !self.mobile && !self.airplane
    }

    pub(crate) fn record(&mut self, change: ConnectivityChange) {
        match change {
            ConnectivityChange::WifiOff => self.wifi = true,
            ConnectivityChange::MobileDataOff => self.mobile = true,
            ConnectivityChange::AirplaneOn => self.airplane = true,
        }
    }

    pub(crate) fn clear(&mut self, change: ConnectivityChange) {
        match change {
            ConnectivityChange::WifiOff => self.wifi = false,
            ConnectivityChange::MobileDataOff => self.mobile = false,
            ConnectivityChange::AirplaneOn => self.airplane = false,
        }
    }

    pub(crate) fn state_copy_key(&self) -> &'static str {
        match (self.wifi, self.mobile, self.airplane) {
            (true, false, false) => "connectivity_state_wifi_off",
            (false, true, false) => "connectivity_state_mobile_off",
            (false, false, true) => "connectivity_state_airplane_on",
            _ => "connectivity_state_multiple",
        }
    }
}

#[derive(Default)]
struct GuardState {
    pending: Option<PendingConnectivityRevert>,
    generation: u64,
    cancel: Option<oneshot::Sender<()>>,
}

/// Coordinates pending connectivity auto-revert generations without holding locks across D-Bus IO.
#[derive(Default)]
pub(crate) struct ConnectivityGuard {
    inner: Mutex<GuardState>,
}

pub(crate) struct CommittedRevert {
    pub generation: u64,
    pub snapshot: PendingConnectivityRevert,
    pub superseded_interaction_id: Option<String>,
    pub cancel_rx: oneshot::Receiver<()>,
}

pub(crate) struct RestoredClear {
    pub remaining: Option<PendingConnectivityRevert>,
    pub dismissed_interaction_id: Option<String>,
    pub changed: bool,
}

impl ConnectivityGuard {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Computes the merged restore point to write to disk before flipping a radio off, without
    /// cancelling an already-running revert timer in case the new radio change fails.
    pub(crate) async fn preview_disable(
        &self,
        change: ConnectivityChange,
        revert_at_ms: u64,
    ) -> (PendingConnectivityRevert, Option<PendingConnectivityRevert>) {
        let state = self.inner.lock().await;
        let previous = state.pending.clone();
        let mut next = previous.clone().unwrap_or_default();
        next.record(change);
        next.revert_at_ms = revert_at_ms;
        (next, previous)
    }

    /// Commits a successful connectivity disable, cancelling any superseded timer generation and
    /// returning the new timer cancellation channel plus any old confirmation card id to dismiss.
    pub(crate) async fn commit_disable(
        &self,
        change: ConnectivityChange,
        revert_at_ms: u64,
        interaction_id: String,
    ) -> CommittedRevert {
        let mut state = self.inner.lock().await;
        if let Some(cancel) = state.cancel.take() {
            let _ = cancel.send(());
        }
        let superseded_interaction_id = state
            .pending
            .as_mut()
            .and_then(|pending| pending.interaction_id.take());
        let mut next = state.pending.clone().unwrap_or_default();
        next.record(change);
        next.revert_at_ms = revert_at_ms;
        next.interaction_id = Some(interaction_id);
        state.generation = state.generation.wrapping_add(1);
        let generation = state.generation;
        let (cancel_tx, cancel_rx) = oneshot::channel();
        state.cancel = Some(cancel_tx);
        state.pending = Some(next.clone());
        CommittedRevert {
            generation,
            snapshot: next,
            superseded_interaction_id,
            cancel_rx,
        }
    }

    /// Confirms the current generation so the connectivity change stays kept.
    pub(crate) async fn confirm_generation(&self, generation: u64) -> bool {
        let mut state = self.inner.lock().await;
        if state.generation != generation {
            return false;
        }
        state.pending = None;
        state.cancel = None;
        true
    }

    /// Claims the pending restore snapshot for `generation` when auto-revert or explicit revert runs.
    pub(crate) async fn take_for_revert(
        &self,
        generation: u64,
    ) -> Option<PendingConnectivityRevert> {
        let mut state = self.inner.lock().await;
        if state.generation != generation {
            return None;
        }
        state.cancel = None;
        state.pending.take()
    }

    /// Clears a radio bit that was explicitly turned back on (or airplane mode turned back off).
    /// When no pending bits remain, cancels the timer and returns the confirmation card id to close.
    pub(crate) async fn clear_restored(&self, restored: ConnectivityChange) -> RestoredClear {
        let mut state = self.inner.lock().await;
        let Some(pending) = state.pending.as_mut() else {
            return RestoredClear {
                remaining: None,
                dismissed_interaction_id: None,
                changed: false,
            };
        };
        let before = pending.clone();
        pending.clear(restored);
        if *pending == before {
            return RestoredClear {
                remaining: Some(before),
                dismissed_interaction_id: None,
                changed: false,
            };
        }
        if pending.is_empty() {
            if let Some(cancel) = state.cancel.take() {
                let _ = cancel.send(());
            }
            state.generation = state.generation.wrapping_add(1);
            let dismissed = state.pending.take().and_then(|entry| entry.interaction_id);
            RestoredClear {
                remaining: None,
                dismissed_interaction_id: dismissed,
                changed: true,
            }
        } else {
            RestoredClear {
                remaining: Some(pending.clone()),
                dismissed_interaction_id: None,
                changed: true,
            }
        }
    }

    #[cfg(test)]
    pub(crate) async fn snapshot(&self) -> Option<PendingConnectivityRevert> {
        self.inner.lock().await.pending.clone()
    }
}
