// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! One bounded controller observation per Room, shared by every client.
use super::KernelRuntimeState;
use crate::session::{EnvironmentComponent, EnvironmentComponentHealthState, EnvironmentLifecycle};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct RoomEnvironmentHealthProbes {
    rooms: Mutex<BTreeMap<String, Arc<tokio::sync::Mutex<Option<Instant>>>>>,
    inflight_starts: Arc<Mutex<BTreeMap<String, usize>>>,
    pub startup_recovery: super::room_browser_start_failure::RoomBrowserStartRecovery,
}

pub struct InflightRoomStartGuard {
    inflight_starts: Arc<Mutex<BTreeMap<String, usize>>>,
    session_id: String,
}

impl Drop for InflightRoomStartGuard {
    fn drop(&mut self) {
        let mut inflight = self
            .inflight_starts
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(count) = inflight.get_mut(&self.session_id) {
            if *count <= 1 {
                inflight.remove(&self.session_id);
            } else {
                *count -= 1;
            }
        }
    }
}

impl RoomEnvironmentHealthProbes {
    pub fn begin_start(&self, session_id: &str) -> InflightRoomStartGuard {
        let inflight_starts = self.inflight_starts.clone();
        *inflight_starts
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .entry(session_id.to_owned())
            .or_insert(0) += 1;
        InflightRoomStartGuard {
            inflight_starts,
            session_id: session_id.to_owned(),
        }
    }

    pub fn is_start_inflight(&self, session_id: &str) -> bool {
        self.inflight_starts
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(session_id)
            .copied()
            .unwrap_or(0)
            > 0
    }
}

impl KernelRuntimeState {
    #[cfg(any(test, feature = "test-support"))]
    pub async fn test_hold_room_environment_health_refresh(
        &self,
        session_id: &str,
    ) -> tokio::sync::OwnedMutexGuard<Option<Instant>> {
        let probe = self
            .owned
            .room_environment_health_probes
            .rooms
            .lock()
            .expect("Room health probe lock poisoned")
            .entry(session_id.into())
            .or_default()
            .clone();
        probe.lock_owned().await
    }

    pub fn schedule_room_environment_health_refresh(&self, session_id: &str) {
        let Ok(environment) = self.room_environment_snapshot(session_id) else {
            return;
        };
        if self
            .owned
            .room_environment_health_probes
            .is_start_inflight(session_id)
        {
            return;
        }
        if !self.browser_controller_enabled_for_room(session_id) {
            if environment.lifecycle == EnvironmentLifecycle::Starting {
                let _ = self.update_room_environment_component_health(
                    session_id,
                    EnvironmentComponent::BrowserController,
                    EnvironmentComponentHealthState::Unavailable,
                    Some("controller_not_configured"),
                );
                let _ = self.update_room_environment_component_health(
                    session_id,
                    EnvironmentComponent::Browser,
                    EnvironmentComponentHealthState::Unavailable,
                    Some("controller_not_configured"),
                );
                let _ = self.transition_room_environment(session_id, EnvironmentLifecycle::Failed);
            }
            return;
        }
        if matches!(
            environment.lifecycle,
            EnvironmentLifecycle::Stopped
                | EnvironmentLifecycle::Stopping
                | EnvironmentLifecycle::Failed
        ) {
            return;
        }
        let probe = self
            .owned
            .room_environment_health_probes
            .rooms
            .lock()
            .expect("Room health probe lock poisoned")
            .entry(session_id.into())
            .or_default()
            .clone();
        let Ok(mut lease) = probe.try_lock_owned() else {
            return;
        };
        if lease.is_some_and(|last| last.elapsed() < Duration::from_secs(1)) {
            return;
        }
        let state = self.clone();
        let room = session_id.to_string();
        tokio::spawn(async move {
            if environment.lifecycle == EnvironmentLifecycle::Ready
                && matches!(
                    state
                        .owned
                        .durable_state_store
                        .browser_import_pending_for_room(&room),
                    Ok(false)
                )
            {
                // A Ready read needs only health, not controller acquisition
                // or exclusive reconciliation. Reuse the periodic observer's
                // shared admission, in-flight ownership and generation fence.
                // Its receipt never projects tabs: a foreground mutation may
                // have committed while this observation crossed the worker route.
                // Busy/timeouts remain inconclusive; positive browser or
                // controller/route loss degrades the Room through the health owner.
                state
                    .refresh_room_browser_health(&room, environment.runtime_generation)
                    .await;
                *lease = Some(Instant::now());
                return;
            }
            let expected_generation = environment.runtime_generation;
            let observed = async {
                state
                    .ensure_browser_controller_process_started(&room)
                    .await?;
                state.reconcile_browser_controller_environment(&room).await
            }
            .await;
            if state
                .owned
                .room_environment_health_probes
                .is_start_inflight(&room)
            {
                *lease = Some(Instant::now());
                return;
            }
            let Ok(current) = state.room_environment_snapshot(&room) else {
                *lease = Some(Instant::now());
                return;
            };
            if current.runtime_generation != expected_generation {
                *lease = Some(Instant::now());
                return;
            }
            if observed.is_ok() {
                // Starting and Degraded include restored Rooms. A fresh controller/worker
                // observation uses the same normal start completion path as initial launch.
                if matches!(
                    current.lifecycle,
                    EnvironmentLifecycle::Starting | EnvironmentLifecycle::Degraded
                ) {
                    let _ = state
                        .finish_room_environment_controller_start(&room, "environment.health")
                        .await;
                }
            } else if matches!(
                current.lifecycle,
                EnvironmentLifecycle::Starting
                    | EnvironmentLifecycle::Ready
                    | EnvironmentLifecycle::Degraded
            ) {
                let _ = state.update_room_environment_component_health(
                    &room,
                    EnvironmentComponent::BrowserController,
                    EnvironmentComponentHealthState::Unavailable,
                    Some("controller_probe_unavailable"),
                );
                if current.lifecycle == EnvironmentLifecycle::Starting {
                    let _ = state.update_room_environment_component_health(
                        &room,
                        EnvironmentComponent::Browser,
                        EnvironmentComponentHealthState::Unavailable,
                        Some("controller_probe_unavailable"),
                    );
                }
                let lifecycle = match (current.lifecycle, observed.as_ref().err()) {
                    (EnvironmentLifecycle::Starting, Some(error)) => state
                        .owned
                        .room_environment_health_probes
                        .startup_recovery
                        .after_start_error(&room, error, Instant::now()),
                    (EnvironmentLifecycle::Starting, None) => EnvironmentLifecycle::Failed,
                    (_, Some(error)) => state
                        .owned
                        .room_environment_health_probes
                        .startup_recovery
                        .viewport_failure(&room, error, Instant::now())
                        .unwrap_or(EnvironmentLifecycle::Degraded),
                    (_, None) => EnvironmentLifecycle::Degraded,
                };
                let _ = state.transition_room_environment(&room, lifecycle);
            }
            *lease = Some(Instant::now());
        });
    }
}

#[cfg(test)]
mod tests {
    use super::RoomEnvironmentHealthProbes;

    #[test]
    fn inflight_start_guard_is_reference_counted_per_room() {
        let probes = RoomEnvironmentHealthProbes::default();
        assert!(!probes.is_start_inflight("room-a"));
        let first = probes.begin_start("room-a");
        let second = probes.begin_start("room-a");
        assert!(probes.is_start_inflight("room-a"));
        drop(first);
        assert!(probes.is_start_inflight("room-a"));
        drop(second);
        assert!(!probes.is_start_inflight("room-a"));
    }
}
