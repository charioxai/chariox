// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! File-locked persistence for the shared Cloud HTTP gate so the 60-second
//! request window and any active HTTP 429 pause survive kernel restarts and are
//! shared across sibling kernels of the same owner on this machine.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use fs2::FileExt;
use serde::{Deserialize, Serialize};

#[cfg(not(test))]
use crate::config::default_state_dir;
use crate::config::write_private_file;

const PERSISTED_GATE_VERSION: u32 = 1;
const MAX_CLOCK_FUTURE_SKEW_MS: u64 = 5_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct PersistedInFlightLease {
    pub(super) lease_id: String,
    pub(super) started_at_ms: u64,
    pub(super) expires_at_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct PersistedBucket {
    #[serde(default)]
    pub(super) in_flight: Vec<PersistedInFlightLease>,
    #[serde(default)]
    pub(super) completed_ms: Vec<u64>,
    #[serde(default)]
    pub(super) paused_until_ms: Option<u64>,
}

impl PersistedBucket {
    pub(super) fn prune(&mut self, now_ms: u64, window_ms: u64, max_pause_ms: u64) {
        self.completed_ms.retain(|&ts| {
            ts <= now_ms.saturating_add(MAX_CLOCK_FUTURE_SKEW_MS)
                && now_ms.saturating_sub(ts) < window_ms
        });
        self.in_flight.retain(|lease| {
            lease.started_at_ms <= now_ms.saturating_add(MAX_CLOCK_FUTURE_SKEW_MS)
                && lease.expires_at_ms > now_ms
        });
        if let Some(until) = self.paused_until_ms {
            let clamped = until.min(now_ms.saturating_add(max_pause_ms));
            if now_ms >= clamped {
                self.paused_until_ms = None;
            } else {
                self.paused_until_ms = Some(clamped);
            }
        }
    }

    pub(super) fn used_slots(&self) -> usize {
        self.in_flight.len().saturating_add(self.completed_ms.len())
    }

    pub(super) fn is_empty(&self) -> bool {
        self.in_flight.is_empty() && self.completed_ms.is_empty() && self.paused_until_ms.is_none()
    }

    /// Returns the earliest Unix epoch ms when `used_slots()` will drop below `target_limit`.
    pub(super) fn next_expiry_ms_for_limit(
        &self,
        target_limit: usize,
        window_ms: u64,
    ) -> Option<u64> {
        let used = self.used_slots();
        if used < target_limit || target_limit == 0 {
            return None;
        }
        let mut expiries: Vec<u64> = Vec::with_capacity(used);
        for &ts in &self.completed_ms {
            expiries.push(ts.saturating_add(window_ms));
        }
        for lease in &self.in_flight {
            expiries.push(lease.expires_at_ms);
        }
        expiries.sort_unstable();
        let drop_needed = used - target_limit;
        expiries.get(drop_needed).copied()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct PersistedGateState {
    pub(super) version: u32,
    #[serde(default)]
    pub(super) buckets: BTreeMap<String, PersistedBucket>,
}

impl Default for PersistedGateState {
    fn default() -> Self {
        Self {
            version: PERSISTED_GATE_VERSION,
            buckets: BTreeMap::new(),
        }
    }
}

pub(super) fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

/// Resolves the shared on-disk gate state path for the current kernel home.
///
/// In production binaries, every kernel sharing `CHARIOX_HOME`, `XDG_STATE_HOME`,
/// or `HOME` shares `<state_dir>/cloud-http-gate/state.json`. Under `#[cfg(test)]`,
/// persistence activates only when `CHARIOX_HOME` is explicitly set (or when a
/// test supplies a path via `CloudHttpGate::with_limits_and_state_path`) so
/// unrelated unit tests never leave temp files in ambient home directories.
pub(super) fn default_gate_state_path() -> Option<PathBuf> {
    #[cfg(test)]
    {
        let home = std::env::var_os("CHARIOX_HOME").filter(|v| !v.is_empty())?;
        Some(
            PathBuf::from(home)
                .join("state")
                .join("cloud-http-gate")
                .join("state.json"),
        )
    }
    #[cfg(not(test))]
    {
        Some(
            default_state_dir()
                .join("cloud-http-gate")
                .join("state.json"),
        )
    }
}

struct GateStateLock {
    _file: File,
}

impl GateStateLock {
    fn acquire(state_path: &Path) -> std::io::Result<Self> {
        if let Some(parent) = state_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let lock_path = state_path.with_file_name(format!(
            "{}.lock",
            state_path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("state.json")
        ));
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(lock_path)?;
        file.lock_exclusive()?;
        Ok(Self { _file: file })
    }
}

/// Runs `update` on the file-locked shared gate state at `state_path`, saving
/// atomically when `update` reports a mutation (`dirty == true`).
pub(super) fn with_locked_gate_state<T>(
    state_path: &Path,
    now_ms: u64,
    window_ms: u64,
    max_pause_ms: u64,
    update: impl FnOnce(&mut PersistedGateState) -> (T, bool),
) -> std::io::Result<T> {
    let _lock = GateStateLock::acquire(state_path)?;
    let mut state = match fs::read_to_string(state_path) {
        Ok(raw) => serde_json::from_str::<PersistedGateState>(&raw)
            .ok()
            .filter(|parsed| parsed.version == PERSISTED_GATE_VERSION)
            .unwrap_or_default(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => PersistedGateState::default(),
        Err(error) => return Err(error),
    };
    state.buckets.retain(|_, bucket| {
        bucket.prune(now_ms, window_ms, max_pause_ms);
        !bucket.is_empty()
    });
    let (result, dirty) = update(&mut state);
    if dirty {
        state.buckets.retain(|_, bucket| {
            bucket.prune(now_ms, window_ms, max_pause_ms);
            !bucket.is_empty()
        });
        let encoded = serde_json::to_vec(&state).map_err(std::io::Error::other)?;
        write_private_file(state_path, &encoded)?;
    }
    Ok(result)
}
