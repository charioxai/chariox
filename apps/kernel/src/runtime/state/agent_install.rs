//! Row 582: the kernel's durable hold on the install of its owner's logins on a machine it acquired.
use super::*;
use crate::managed_context::outbound_service::ManagedContextTransferTicket;
use crate::runtime::agent_machine_install::{
    AgentInstallBinding, AgentInstallContext, AgentInstallDriver, InstallAttempts, InstallWatchers,
};

const ACQUIRE_ATTEMPT_EVENT_KIND: &str = "compute.agent_acquire_attempt";
const INSTALL_BINDING_EVENT_KIND: &str = "compute.agent_install_binding";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct PriorAgentAcquireAttempt {
    pub(crate) state: String,
    pub(crate) request_id: String,
    pub(crate) session_id: Option<String>,
    pub(crate) launch_id: String,
    pub(crate) class_id: Option<String>,
    pub(crate) region: Option<String>,
    pub(crate) allocation_ref: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct PersistedInstallBinding {
    state: String,
    allocation_ref: String,
    session_id: Option<String>,
    launch_id: Option<String>,
    pending_ticket: Option<ManagedContextTransferTicket>,
}

fn acquire_attempt_subject(request_id: &str) -> String {
    format!("agent-acquire-req:{request_id}")
}

fn install_binding_subject(allocation_ref: &str) -> String {
    format!("agent-install:{allocation_ref}")
}

impl KernelRuntimeState {
    pub(crate) fn agent_install_attempts(&self) -> &InstallAttempts {
        &self.owned.agent_install_attempts
    }

    pub(crate) fn agent_install_watchers(&self) -> &InstallWatchers {
        &self.owned.agent_install_watchers
    }

    #[cfg(test)]
    pub(crate) fn agent_install_contexts(
        &self,
    ) -> &crate::runtime::agent_machine_install::AgentInstallContexts {
        &self.owned.agent_install_contexts
    }

    /// Records durably that `Acquire { request_id }` is about to be posted to Cloud so a lost
    /// response followed by a restart or portability change still replays the accepted request
    /// without re-running new-acquisition portability preflight.
    ///
    /// Atomically preserves the first active (`posting` or `accepted`) dispatch's Room and
    /// `launch_id` so a racing retry from another Room can never overwrite an unresolved
    /// submission. Returns `true` if this call recorded the first posting, or `false` if an
    /// active attempt already existed and was preserved.
    pub(crate) fn record_agent_acquire_posting(
        &self,
        request_id: &str,
        session_id: Option<&str>,
        launch_id: &str,
        class_id: Option<&str>,
        region: Option<&str>,
    ) -> bool {
        self.owned
            .agent_install_contexts
            .with_acquire_attempts_lock(|| {
                if self
                    .prior_agent_acquire_attempt_unlocked(request_id)
                    .is_some()
                {
                    return false;
                }
                let payload = PriorAgentAcquireAttempt {
                    state: "posting".to_string(),
                    request_id: request_id.to_string(),
                    session_id: session_id.map(str::to_string),
                    launch_id: launch_id.to_string(),
                    class_id: class_id.map(str::to_string),
                    region: region.map(str::to_string),
                    allocation_ref: None,
                };
                if let Ok(json) = serde_json::to_value(&payload) {
                    let _ = self.owned.durable_state_store.append_event(
                        ACQUIRE_ATTEMPT_EVENT_KIND,
                        Some(acquire_attempt_subject(request_id)),
                        json,
                    );
                }
                true
            })
    }

    /// Marks a previously posted `Acquire { request_id }` as accepted with its `allocation_ref`.
    pub(crate) fn record_agent_acquire_accepted(&self, request_id: &str, allocation_ref: &str) {
        self.owned
            .agent_install_contexts
            .with_acquire_attempts_lock(|| {
                let existing = self.prior_agent_acquire_attempt_unlocked(request_id);
                if existing.as_ref().is_some_and(|item| {
                    item.state == "accepted"
                        && item.allocation_ref.as_deref() == Some(allocation_ref)
                }) {
                    return;
                }
                let payload = PriorAgentAcquireAttempt {
                    state: "accepted".to_string(),
                    request_id: request_id.to_string(),
                    session_id: existing.as_ref().and_then(|item| item.session_id.clone()),
                    launch_id: existing
                        .as_ref()
                        .map(|item| item.launch_id.clone())
                        .unwrap_or_else(|| format!("agent-acquire:{request_id}")),
                    class_id: existing.as_ref().and_then(|item| item.class_id.clone()),
                    region: existing.as_ref().and_then(|item| item.region.clone()),
                    allocation_ref: Some(allocation_ref.to_string()),
                };
                if let Ok(json) = serde_json::to_value(&payload) {
                    let _ = self.owned.durable_state_store.append_event(
                        ACQUIRE_ATTEMPT_EVENT_KIND,
                        Some(acquire_attempt_subject(request_id)),
                        json,
                    );
                }
            });
    }

    /// Marks an unaccepted `Acquire { request_id }` as refused when Cloud confirms refusal.
    /// Never overwrites an already-accepted acquire attempt.
    pub(crate) fn record_agent_acquire_refused(&self, request_id: &str) {
        self.owned
            .agent_install_contexts
            .with_acquire_attempts_lock(|| {
                let existing = self.prior_agent_acquire_attempt_unlocked(request_id);
                if existing
                    .as_ref()
                    .is_some_and(|item| item.state == "accepted")
                {
                    return;
                }
                let payload = PriorAgentAcquireAttempt {
                    state: "refused".to_string(),
                    request_id: request_id.to_string(),
                    session_id: existing.as_ref().and_then(|item| item.session_id.clone()),
                    launch_id: existing
                        .as_ref()
                        .map(|item| item.launch_id.clone())
                        .unwrap_or_else(|| format!("agent-acquire:{request_id}")),
                    class_id: existing.as_ref().and_then(|item| item.class_id.clone()),
                    region: existing.as_ref().and_then(|item| item.region.clone()),
                    allocation_ref: None,
                };
                if let Ok(json) = serde_json::to_value(&payload) {
                    let _ = self.owned.durable_state_store.append_event(
                        ACQUIRE_ATTEMPT_EVENT_KIND,
                        Some(acquire_attempt_subject(request_id)),
                        json,
                    );
                }
            });
    }

    fn prior_agent_acquire_attempt_unlocked(
        &self,
        request_id: &str,
    ) -> Option<PriorAgentAcquireAttempt> {
        let events = self
            .owned
            .durable_state_store
            .load_subject_events_by_kind(
                &acquire_attempt_subject(request_id),
                ACQUIRE_ATTEMPT_EVENT_KIND,
                16,
            )
            .ok()?;
        let latest = events.last()?;
        let parsed: PriorAgentAcquireAttempt =
            serde_json::from_value(latest.payload.clone()).ok()?;
        if parsed.state == "posting" || parsed.state == "accepted" {
            Some(parsed)
        } else {
            None
        }
    }

    /// Returns the latest active (`posting` or `accepted`) durable acquire record for `request_id`.
    pub(crate) fn prior_agent_acquire_attempt(
        &self,
        request_id: &str,
    ) -> Option<PriorAgentAcquireAttempt> {
        self.owned
            .agent_install_contexts
            .with_acquire_attempts_lock(|| self.prior_agent_acquire_attempt_unlocked(request_id))
    }

    fn load_install_binding_locked(
        &self,
        bindings: &mut std::collections::BTreeMap<String, AgentInstallBinding>,
        allocation_ref: &str,
    ) -> Option<AgentInstallBinding> {
        if let Some(cached) = bindings.get(allocation_ref) {
            return Some(cached.clone());
        }
        let events = self
            .owned
            .durable_state_store
            .load_subject_events_by_kind(
                &install_binding_subject(allocation_ref),
                INSTALL_BINDING_EVENT_KIND,
                16,
            )
            .ok()?;
        let latest = events.last()?;
        let parsed: PersistedInstallBinding =
            serde_json::from_value(latest.payload.clone()).ok()?;
        if parsed.state != "active" {
            return None;
        }
        let binding = AgentInstallBinding {
            context: AgentInstallContext {
                session_id: parsed.session_id,
                launch_id: parsed.launch_id,
            },
            pending_ticket: parsed.pending_ticket,
        };
        bindings.insert(allocation_ref.to_string(), binding.clone());
        Some(binding)
    }

    #[cfg(test)]
    pub(crate) fn record_agent_install_context(
        &self,
        allocation_ref: &str,
        context: AgentInstallContext,
    ) {
        self.owned
            .agent_install_contexts
            .with_bindings_lock(|bindings| {
                let existing = self.load_install_binding_locked(bindings, allocation_ref);
                let existing_ticket = existing.and_then(|binding| binding.pending_ticket);
                let binding = AgentInstallBinding {
                    context: context.clone(),
                    pending_ticket: existing_ticket.clone(),
                };
                bindings.insert(allocation_ref.to_string(), binding);
                self.persist_install_binding(
                    allocation_ref,
                    Some(&context),
                    existing_ticket.as_ref(),
                );
            });
    }

    /// Binds an allocation to its acquiring Room and launch_id while preserving any existing
    /// allocation binding, pending transfer ticket, or original `request_id` posting record so
    /// neither a Get/List discovery after a lost response nor a replay from another Room loses
    /// the original acquiring Room or overwrites the watcher's published ticket.
    pub(crate) fn recover_agent_install_context(
        &self,
        allocation_ref: &str,
        request_id: Option<&str>,
        fallback_session_id: Option<&str>,
    ) {
        let prior_acquire = request_id.and_then(|id| self.prior_agent_acquire_attempt(id));
        if let Some(req_id) = request_id.filter(|_| prior_acquire.is_some()) {
            self.record_agent_acquire_accepted(req_id, allocation_ref);
        }
        self.owned
            .agent_install_contexts
            .with_bindings_lock(|bindings| {
                let existing = self.load_install_binding_locked(bindings, allocation_ref);
                let existing_context = existing.as_ref().map(|binding| &binding.context);
                let session_id = existing_context
                    .and_then(|ctx| ctx.session_id.clone())
                    .or_else(|| {
                        prior_acquire
                            .as_ref()
                            .and_then(|item| item.session_id.clone())
                    })
                    .or_else(|| fallback_session_id.map(str::to_string));
                let launch_id = existing_context
                    .and_then(|ctx| ctx.launch_id.clone())
                    .or_else(|| prior_acquire.as_ref().map(|item| item.launch_id.clone()))
                    .or_else(|| {
                        fallback_session_id
                            .and(request_id)
                            .map(|id| format!("agent-acquire:{id}"))
                    });
                if session_id.is_none() && launch_id.is_none() {
                    return;
                }
                let merged_context = AgentInstallContext {
                    session_id,
                    launch_id,
                };
                if existing_context == Some(&merged_context) {
                    return;
                }
                let pending_ticket = existing.and_then(|binding| binding.pending_ticket);
                bindings.insert(
                    allocation_ref.to_string(),
                    AgentInstallBinding {
                        context: merged_context.clone(),
                        pending_ticket: pending_ticket.clone(),
                    },
                );
                self.persist_install_binding(
                    allocation_ref,
                    Some(&merged_context),
                    pending_ticket.as_ref(),
                );
            });
    }

    pub(crate) fn record_agent_install_ticket(
        &self,
        allocation_ref: &str,
        ticket: ManagedContextTransferTicket,
    ) {
        self.owned
            .agent_install_contexts
            .with_bindings_lock(|bindings| {
                let existing_context = self
                    .load_install_binding_locked(bindings, allocation_ref)
                    .map(|binding| binding.context)
                    .unwrap_or_default();
                let binding = AgentInstallBinding {
                    context: existing_context.clone(),
                    pending_ticket: Some(ticket.clone()),
                };
                bindings.insert(allocation_ref.to_string(), binding);
                self.persist_install_binding(
                    allocation_ref,
                    Some(&existing_context),
                    Some(&ticket),
                );
            });
    }

    pub(crate) fn agent_install_binding(
        &self,
        allocation_ref: &str,
    ) -> Option<AgentInstallBinding> {
        self.owned
            .agent_install_contexts
            .with_bindings_lock(|bindings| {
                self.load_install_binding_locked(bindings, allocation_ref)
            })
    }

    pub(crate) fn pending_agent_install_ticket(
        &self,
        allocation_ref: &str,
    ) -> Option<ManagedContextTransferTicket> {
        self.agent_install_binding(allocation_ref)
            .and_then(|binding| binding.pending_ticket)
    }

    pub(crate) fn forget_agent_install(&self, allocation_ref: &str) {
        self.owned
            .agent_install_contexts
            .with_bindings_lock(|bindings| {
                bindings.remove(allocation_ref);
                let payload = PersistedInstallBinding {
                    state: "cleared".to_string(),
                    allocation_ref: allocation_ref.to_string(),
                    session_id: None,
                    launch_id: None,
                    pending_ticket: None,
                };
                if let Ok(json) = serde_json::to_value(&payload) {
                    let _ = self.owned.durable_state_store.append_event(
                        INSTALL_BINDING_EVENT_KIND,
                        Some(install_binding_subject(allocation_ref)),
                        json,
                    );
                }
            });
    }

    fn persist_install_binding(
        &self,
        allocation_ref: &str,
        context: Option<&AgentInstallContext>,
        pending_ticket: Option<&ManagedContextTransferTicket>,
    ) {
        let payload = PersistedInstallBinding {
            state: "active".to_string(),
            allocation_ref: allocation_ref.to_string(),
            session_id: context.and_then(|ctx| ctx.session_id.clone()),
            launch_id: context.and_then(|ctx| ctx.launch_id.clone()),
            pending_ticket: pending_ticket.cloned(),
        };
        if let Ok(json) = serde_json::to_value(&payload) {
            let _ = self.owned.durable_state_store.append_event(
                INSTALL_BINDING_EVENT_KIND,
                Some(install_binding_subject(allocation_ref)),
                json,
            );
        }
    }

    pub(crate) fn agent_install_driver(&self) -> Option<AgentInstallDriver> {
        self.owned.agent_install_driver.get().cloned()
    }

    /// Set once when the kernel starts serving; a later call changes nothing.
    pub(crate) fn set_agent_install_driver(&self, driver: AgentInstallDriver) {
        let _ = self.owned.agent_install_driver.set(driver);
    }
}
