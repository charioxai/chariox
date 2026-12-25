//! Browser health belongs to the kernel, including Rooms with no attached UI.
use super::{
    browser_controller_runtime_state::ControllerGenerationObservation, KernelRuntimeState,
};
use crate::session::{EnvironmentComponent, EnvironmentComponentHealthState, EnvironmentLifecycle};
use crate::transport::room_browser_controller::RoomBrowserControllerResult as Response;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{atomic::Ordering, Arc, Mutex},
    time::Duration,
};

// Internal admission only; this does not add a serialized protocol contract.
#[derive(Clone, Copy)]
pub struct RoomBrowserHealthAdmission {
    pub room_generation: u64,
    pub controller_observation: Option<ControllerGenerationObservation>,
}

pub struct InflightProbe {
    pub rooms: Arc<Mutex<BTreeSet<String>>>,
    pub session_id: String,
}

impl Drop for InflightProbe {
    fn drop(&mut self) {
        self.rooms
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&self.session_id);
    }
}

impl KernelRuntimeState {
    pub fn schedule_room_browser_health(&self) {
        let now = crate::session::unix_epoch_ms();
        let next = self
            .owned
            .next_room_browser_health_at_ms
            .load(Ordering::Relaxed);
        if now < next
            || self
                .owned
                .next_room_browser_health_at_ms
                .compare_exchange(next, now + 5_000, Ordering::Relaxed, Ordering::Relaxed)
                .is_err()
        {
            return;
        }
        let rooms: Vec<_> = self
            .owned
            .session_store
            .list_sessions()
            .into_iter()
            .filter_map(|session| {
                let snapshot = self.room_environment_snapshot(session.id()).ok()?;
                (matches!(
                    snapshot.lifecycle,
                    EnvironmentLifecycle::Ready | EnvironmentLifecycle::Degraded
                ) && self.browser_controller_enabled_for_room(session.id()))
                .then_some((session.id().to_owned(), snapshot.runtime_generation))
            })
            .collect();
        let runtime = self.clone();
        tokio::spawn(async move {
            let mut checks = tokio::task::JoinSet::new();
            for (session_id, generation) in rooms {
                let runtime = runtime.clone();
                checks.spawn(async move {
                    runtime
                        .refresh_room_browser_health(&session_id, generation)
                        .await;
                });
            }
            while checks.join_next().await.is_some() {}
        });
    }

    pub async fn refresh_room_browser_health(&self, session_id: &str, generation: u64) {
        let rooms = self.owned.room_browser_health_inflight.clone();
        if !rooms
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(session_id.to_owned())
        {
            return;
        }
        let guard = InflightProbe {
            rooms,
            session_id: session_id.to_owned(),
        };
        let Ok(snapshot) = self.room_environment_snapshot(session_id) else {
            return;
        };
        if snapshot.runtime_generation != generation
            || !matches!(
                snapshot.lifecycle,
                EnvironmentLifecycle::Ready | EnvironmentLifecycle::Degraded
            )
        {
            return;
        }
        let Some(admission) = self.admit_room_browser_health_probe(session_id, generation) else {
            return;
        };
        // Reconcile proves debugger and page availability, but a health probe
        // does not project tab identities or change the viewport owner.
        // A timed-out caller cannot cancel a sent relay request or spawn_blocking
        // work. Keep ownership in that task until the underlying request ends;
        // later passes skip this Room while other Rooms still get their probes.
        let runtime = self.clone();
        let room = session_id.to_owned();
        let query = tokio::spawn(async move {
            let result = runtime
                .room_browser_controller_health_probe(
                    &room,
                    snapshot.viewport,
                    snapshot.browser_bar_visible,
                )
                .await;
            (guard, result)
        });
        let Ok(Ok((_guard, result))) = tokio::time::timeout(Duration::from_secs(4), query).await
        else {
            return;
        };
        self.observe_room_browser_health_receipt(session_id, admission, result);
    }

    pub fn admit_room_browser_health_probe(
        &self,
        session_id: &str,
        room_generation: u64,
    ) -> Option<RoomBrowserHealthAdmission> {
        let generations = self.owned.browser_controller_generations.lock().ok()?;
        let snapshot = self.room_environment_snapshot(session_id).ok()?;
        (snapshot.runtime_generation == room_generation
            && matches!(
                snapshot.lifecycle,
                EnvironmentLifecycle::Ready | EnvironmentLifecycle::Degraded
            ))
        .then(|| RoomBrowserHealthAdmission {
            room_generation,
            controller_observation: generations.get(session_id).copied(),
        })
    }

    pub fn observe_room_browser_health_receipt(
        &self,
        session_id: &str,
        admission: RoomBrowserHealthAdmission,
        result: Result<Response, crate::error::DaemonError>,
    ) {
        // MP-08 / MP-10: Comparison and health mutation share the foreground
        // observer's lock. This fences success and loss receipts alike.
        let Ok(mut generations) = self.owned.browser_controller_generations.lock() else {
            return;
        };
        if generations.get(session_id).copied() != admission.controller_observation {
            return;
        }
        let diagnostic = match result {
            Ok(Response::Reconciled {
                reconciliation: Some(reconciliation),
            }) => {
                if self.observe_room_controller_health_generation(
                    session_id,
                    admission.room_generation,
                    reconciliation.process.runtime_generation,
                    &mut generations,
                ) {
                    return;
                }
                // The kernel's codec probe may answer after the Room is Ready: project what this controller says.
                self.observe_room_controller_display_diagnostic(
                    session_id,
                    admission.room_generation,
                    reconciliation.process.diagnostic_code.as_deref().filter(|code| {
                        crate::runtime::browser_controller_process::is_native_display_diagnostic(
                            code,
                        )
                    }),
                );
                None
            }
            Err(error) if error.to_string().contains("browser_debugger_unavailable") => {
                Some("browser_debugger_unavailable")
            }
            Err(error) if error.to_string().contains("browser_cdp_disconnected") => {
                Some("browser_cdp_disconnected")
            }
            Err(error)
                if error
                    .to_string()
                    .contains("browser controller is not leased by Room ") =>
            {
                Some("browser_controller_lease_lost")
            }
            Err(error)
                if super::room_browser_controller::is_room_slice_unreachable(&error)
                    || matches!(&error, crate::error::DaemonError::RelayTransport { code, .. }
                        if matches!(code.as_str(), "target_not_connected" | "target_disconnected" | "target_not_allowed"))
                    || error
                        .to_string()
                        .contains("browser_controller_scope_denied") =>
            {
                Some("browser_controller_unreachable")
            }
            // Reconcile shares a serial controller queue with foreground
            // commands and can wait on page dialogs. Busy, timeout and other
            // route errors are inconclusive; only positive browser/controller
            // loss changes health.
            Ok(_) | Err(_) => return,
        };
        self.observe_room_browser_health(session_id, admission.room_generation, diagnostic);
    }

    /// Attribute a restarted controller through the normal recovery fence. A
    /// background receipt may cross a foreground mutation, so it cannot project
    /// its tabs or complete recovery. The next normal reconcile owns that work.
    pub fn observe_room_controller_health_generation(
        &self,
        session_id: &str,
        room_generation: u64,
        controller_generation: u64,
        generations: &mut BTreeMap<String, ControllerGenerationObservation>,
    ) -> bool {
        // The caller holds the foreground observation lock. Fence the Room and
        // update the generation under the same session-owner write lease.
        let mut sessions = self.owned.session_store.write();
        let Ok(snapshot) = sessions.room_environment_snapshot(session_id) else {
            return true;
        };
        if snapshot.runtime_generation != room_generation
            || !matches!(
                snapshot.lifecycle,
                EnvironmentLifecycle::Ready | EnvironmentLifecycle::Degraded
            )
        {
            return true;
        }
        match generations.get(session_id) {
            Some(observation) if observation.generation == controller_generation => {
                return observation.recovery_pending
            }
            None => {
                generations.insert(
                    session_id.to_owned(),
                    ControllerGenerationObservation {
                        generation: controller_generation,
                        recovery_pending: false,
                        revision: 1,
                    },
                );
                return false;
            }
            Some(_) => {}
        }
        if sessions
            .begin_room_environment_browser_controller_recovery(session_id)
            .is_err()
        {
            return true;
        }
        let revision = generations
            .get(session_id)
            .map_or(1, |observation| observation.revision + 1);
        generations.insert(
            session_id.to_owned(),
            ControllerGenerationObservation {
                generation: controller_generation,
                recovery_pending: true,
                revision,
            },
        );
        let _ = sessions.update_room_environment_component_health(
            session_id,
            EnvironmentComponent::BrowserController,
            EnvironmentComponentHealthState::Starting,
            Some("controller_restarted"),
        );
        let _ = sessions.update_room_environment_component_health(
            session_id,
            EnvironmentComponent::Browser,
            EnvironmentComponentHealthState::Starting,
            None,
        );
        let _ = sessions.transition_room_environment(session_id, EnvironmentLifecycle::Degraded);
        true
    }

    /// The same generation fence as the receipt's other projections, under the session owner.
    pub fn observe_room_controller_display_diagnostic(
        &self,
        session_id: &str,
        room_generation: u64,
        channel: Option<&str>,
    ) {
        let mut sessions = self.owned.session_store.write();
        let Ok(snapshot) = sessions.room_environment_snapshot(session_id) else {
            return;
        };
        if snapshot.runtime_generation != room_generation
            || !matches!(
                snapshot.lifecycle,
                EnvironmentLifecycle::Ready | EnvironmentLifecycle::Degraded
            )
        {
            return;
        }
        let current = snapshot
            .health
            .iter()
            .find(|health| health.component == EnvironmentComponent::BrowserController)
            .and_then(|health| health.diagnostic_code.as_deref());
        if let Some(diagnostic) =
            super::browser_controller_runtime_state::controller_display_diagnostic(current, channel)
        {
            let _ = sessions.update_room_environment_component_health(
                session_id,
                EnvironmentComponent::BrowserController,
                EnvironmentComponentHealthState::Ready,
                diagnostic,
            );
        }
    }

    pub fn observe_room_browser_health(
        &self,
        session_id: &str,
        generation: u64,
        diagnostic: Option<&str>,
    ) {
        // Commit under the session owner: late probes must not resurrect a
        // stopped Room or overwrite a new Start/Retry generation.
        let mut sessions = self.owned.session_store.write();
        let Ok(snapshot) = sessions.room_environment_snapshot(session_id) else {
            return;
        };
        if snapshot.runtime_generation != generation
            || !matches!(
                snapshot.lifecycle,
                EnvironmentLifecycle::Ready | EnvironmentLifecycle::Degraded
            )
        {
            return;
        }
        // A verified periodic receipt also completes capture recovery, even
        // when component health was already Ready. Ignore stale generations
        // above before clearing the current runtime's recovery window.
        if diagnostic.is_none() {
            self.owned
                .room_environment_health_probes
                .startup_recovery
                .reset(session_id);
        }
        let state = if diagnostic.is_some() {
            EnvironmentComponentHealthState::Unavailable
        } else {
            EnvironmentComponentHealthState::Ready
        };
        let component = if diagnostic == Some("browser_controller_unreachable") {
            EnvironmentComponent::BrowserController
        } else {
            EnvironmentComponent::Browser
        };
        if diagnostic.is_some_and(super::app_view_runtime::browser_recovery_downtime) {
            self.app_control()
                .views()
                .suspend_for_cold_start(session_id);
        }
        let _ = sessions
            .update_room_environment_component_health(session_id, component, state, diagnostic);
    }
}
