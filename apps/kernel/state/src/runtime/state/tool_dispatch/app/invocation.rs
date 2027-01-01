// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::runtime::app_call_errors;
use chariox_app_runtime::app_catalog::{Actor, CallerContext};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};
use std::time::Duration;

struct CancelOnDrop(Arc<AtomicBool>);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

impl KernelRuntimeState {
    /// `caller_run_id` is the provider run that made the call: the local run,
    /// or a leased agent's worker run.
    pub async fn invoke_bound_app_tool(
        &self,
        agent: &crate::agent::AgentInstance,
        caller_run_id: &str,
        tool: &RemoteExtensionTool,
        input: serde_json::Value,
        remote: Option<crate::transport::relay_peer::RemoteExtensionInvocationContext>,
    ) -> Result<RuntimeToolResult, DaemonError> {
        if self.owned.agent_store.get_agent(agent.id())?.archived()
            || tool.kind != ExtensionKind::App
        {
            return Err(unavailable());
        }
        // Captured at submission, before any wait for an on-demand start: the binding's revision. A revoke
        // bumps it, and so does binding the same App again, so a retained call never carries over to a new binding.
        let binding_epoch = self.app_binding_epoch(agent.id(), &tool.name);
        let binding_revision = binding_epoch.load(Ordering::Acquire);
        let turn_id = self.app_call_turn_id(agent, caller_run_id, remote.is_some());
        let turn_cancelled = Arc::new(self.app_call_turn_cancellation(agent));
        let observe_turn = turn_cancelled.clone();
        let cancelled = CancelOnDrop(Arc::new(AtomicBool::new(false)));
        let allow_assistant = remote.is_none();
        // MP-08/MP-11: every wait observes the captured binding generation,
        // including startup and reply admission, not just App execution.
        let authority_lost = || async {
            while !turn_cancelled() {
                let Ok(current) = self.owned.agent_store.get_agent(agent.id()) else {
                    break;
                };
                if current.archived() {
                    break;
                }
                let assistant_allowed = allow_assistant
                    && !current.has_extension_grant(ExtensionKind::App, &tool.name)
                    && self.assistant_uses_person_apps(&current);
                if !same_app_binding(
                    &current,
                    agent,
                    &tool.name,
                    &binding_epoch,
                    binding_revision,
                    assistant_allowed,
                ) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        // The person's switches come before the App: nothing starts for a call they refuse.
        let run_id = remote.as_ref().map_or_else(
            || caller_run_id.to_owned(),
            |remote| {
                crate::provider::projected_leased_provider_run_id(
                    &remote.leased_agent_id,
                    &remote.worker_provider_run_id,
                )
            },
        );
        let admitted = tokio::select! {
            biased;
            _ = authority_lost() => return Err(unavailable()),
            admitted = self.admit_direct_call(&run_id, agent, tool, input) => admitted?,
        };
        let input = admitted.input;
        let lease_result = tokio::select! {
            biased;
            _ = authority_lost() => return Err(unavailable()),
            result = self.app_lease_on_demand(agent.owner_user_id(), &tool.name) => result,
        };
        let lease = match lease_result {
            Ok(lease) => lease,
            Err(_) if self.app_updating(agent.owner_user_id(), &tool.name).await => {
                return Err(coded(app_call_errors::updating()));
            }
            Err(DaemonError::RelayTransport { code, .. }) if code == "app_update_required" => {
                return Err(coded(app_call_errors::needs_update()));
            }
            Err(DaemonError::RelayTransport { code, .. })
                if code == crate::runtime::app_on_demand::NEWER_APP_FAILURE =>
            {
                return Err(coded(app_call_errors::needs_newer_chariox()));
            }
            Err(error) => return Err(error),
        };
        // Readiness has its own budget; execution starts its budget afterward.
        let observe = cancelled.0.clone();
        let budget =
            crate::runtime::app_operation_budget::AppOperationBudget::from_supervisor(move || {
                observe.load(Ordering::Acquire) || observe_turn()
            });
        let expected_version = format!(
            "{}:{}",
            lease.catalog().generation(),
            lease.catalog().app_catalog().catalog_digest()
        );
        if tool.version_hash.as_deref() != Some(expected_version.as_str()) {
            return Err(unavailable());
        }
        let slot = lease
            .reserve_call(Duration::from_secs(30))
            .map_err(|error| coded(app_call_errors::busy_error(&error)))?;
        slot.validate_input(&tool.tool_name, &input)
            .map_err(|error| coded(app_call_errors::input_error(&error)))?;
        let permit = self
            .app_control()
            .try_admit()
            .map_err(|_| admission_busy())?;
        let state = self.clone();
        let expected = agent.clone();
        let tool = tool.clone();
        let commit_epoch = binding_epoch.clone();
        let operation_id = format!("app-operation-{:016x}", rand::random::<u64>());
        // Held until the call is answered or dropped: the person's yes is for this call alone.
        let _approval = admitted.by_person.then(|| {
            self.app_control()
                .approved_operations()
                .approve(&operation_id)
        });
        let response = tokio::task::spawn_blocking(move || {
            // The blocking closure retains admission even if the awaiting MCP
            // connection closes. No guard is held while awaiting App execution.
            let _permit = permit;
            // Decide assistant installed-App access BEFORE acquiring `agent_store.read()` so
            // `session_store` is never acquired underneath `agent_store` (lock order is
            // `session_store` -> `agent_store` across the kernel).
            let assistant_allowed =
                remote.is_none() && state.assistant_can_use_installed_app(&expected, &tool.name);
            let agents = state.owned.agent_store.read();
            let current = agents.get_agent(expected.id())?;
            if current.archived() {
                return Err(unavailable());
            }
            require_app_binding(
                &current,
                &expected,
                &tool,
                remote.as_ref(),
                &commit_epoch,
                binding_revision,
                assistant_allowed,
            )?;
            let caller = CallerContext {
                actor: Actor::Agent(current.id().into()),
                room_id: Some(current.session_id().into()),
                operation_id,
                task_id: None,
                turn_id,
            };
            let result = state
                .owned
                .durable_state_store
                .enqueue_app_tool(slot, &tool.tool_name, input, caller, budget)
                .map_err(|error| coded(app_call_errors::enqueue_error(&error)));
            drop(agents);
            result.map(|response| (response, expected, tool, remote))
        })
        .await
        .map_err(|_| unavailable())??;
        let (response, expected, tool, remote) = response;
        // The MCP connection can remain open after its turn is cancelled.
        // Dropping the response future asks the existing worker peer to abort
        // the handler, preserving that peer's cancellation/receipt ownership.
        // MP-08/MP-11: revoking the binding wakes and fails the waiting call too.
        let reply = tokio::select! {
            biased;
            _ = authority_lost() => return Err(unavailable()),
            reply = response.receive() => reply.map_err(worker_call_error)?,
        };
        let permit = tokio::select! {
            biased;
            _ = authority_lost() => return Err(unavailable()),
            permit = self.app_control().admit_reply(reply.remaining(crate::session::unix_epoch_ms())) => {
                permit.map_err(|_| coded(app_call_errors::reply_unrecorded()))?
            }
        };
        let state = self.clone();
        let reply_epoch = binding_epoch.clone();
        let payload = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            if turn_cancelled() {
                return Err(unavailable());
            }
            // Decide assistant installed-App access BEFORE acquiring `agent_store.read()` so
            // `session_store` is never acquired underneath `agent_store`.
            let assistant_allowed =
                remote.is_none() && state.assistant_can_use_installed_app(&expected, &tool.name);
            let agents = state.owned.agent_store.read();
            let current = agents.get_agent(expected.id())?;
            if current.archived() {
                return Err(unavailable());
            }
            require_app_binding(
                &current,
                &expected,
                &tool,
                remote.as_ref(),
                &reply_epoch,
                binding_revision,
                assistant_allowed,
            )?;
            let result = state
                .owned
                .durable_state_store
                .accept_app_tool_reply(reply)
                .map_err(tool_call_error);
            drop(agents);
            result
        })
        .await
        .map_err(|_| unavailable())??;
        Ok(RuntimeToolResult { ok: true, payload })
    }

    /// Whether a call that found no running worker met the App's approved
    /// update in progress, rather than a stopped or failed App.
    pub async fn app_updating(&self, owner: &str, installation: &str) -> bool {
        let store = self.owned.durable_state_store.clone();
        let (owner, installation) = (owner.to_owned(), installation.to_owned());
        tokio::task::spawn_blocking(move || store.app_update_underway(&owner, &installation))
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(false)
    }

    /// What an agent reads when the App's active release and this Chariox do not fit
    /// together: which of the two needs an update before agents can call the App.
    pub async fn app_version_refusal(
        &self,
        owner: &str,
        installation: &str,
    ) -> Option<(String, String)> {
        let store = self.owned.durable_state_store.clone();
        let (owner, installation) = (owner.to_owned(), installation.to_owned());
        tokio::task::spawn_blocking(move || store.active_app_version_refusal(&owner, &installation))
            .await
            .ok()
            .flatten()
            .and_then(app_call_errors::version_refusal)
    }

    fn app_call_turn_cancellation(
        &self,
        agent: &crate::agent::AgentInstance,
    ) -> impl Fn() -> bool + Send + Sync + 'static {
        let prompts = self.owned.prompt_state_owner.clone();
        let agent_id = agent.id().to_owned();
        let session = self
            .owned
            .session_store
            .get_session(agent.session_id())
            .ok();
        let turn_id = session.as_ref().and_then(|session| {
            prompts
                .active_prompt_for_agent_snapshot(session, &agent_id)
                .map(|prompt| prompt.id().to_owned())
        });
        // The durable writer invokes this budget observer while admission may
        // hold an agent read guard. Observe the prompt-owner fence without
        // reacquiring that guard behind a waiting archive writer.
        move || {
            session.as_ref().is_none_or(|session| {
                prompts.agent_is_archived(session, &agent_id)
                    || turn_id.as_ref().is_some_and(|turn_id| {
                        prompts
                            .active_prompt_for_agent_snapshot(session, &agent_id)
                            .is_none_or(|prompt| {
                                prompt.id() != turn_id
                                    || !matches!(
                                        prompt.status(),
                                        crate::session::PromptStatus::Dispatching
                                            | crate::session::PromptStatus::Running
                                    )
                            })
                    })
            })
        }
    }
}

impl KernelRuntimeState {
    pub async fn app_lease_on_demand(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<crate::runtime::app_worker::AppWorkerLease, DaemonError> {
        crate::runtime::app_on_demand::app_lease_on_demand(
            self.app_control(),
            &self.owned.durable_state_store,
            owner,
            installation,
        )
        .await
    }
    pub async fn app_lease_on_demand_for_person(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<crate::runtime::app_worker::AppWorkerLease, DaemonError> {
        crate::runtime::app_on_demand::app_lease_on_demand_for_person(
            self.app_control(),
            &self.owned.durable_state_store,
            owner,
            installation,
        )
        .await
    }
    pub async fn evict_idle_app(&self, owner: &str, installation: &str) {
        crate::runtime::app_on_demand::evict_idle_app(
            self.app_control(),
            &self.owned.durable_state_store,
            owner,
            installation,
        )
        .await;
    }
}

impl KernelRuntimeState {
    /// The agent's turn (its active Chariox prompt) when it makes the call. It
    /// is captured once at submission: a later turn or focus change never
    /// re-attributes an accepted call.
    fn app_call_turn_id(
        &self,
        agent: &crate::agent::AgentInstance,
        caller_run_id: &str,
        relayed: bool,
    ) -> Option<String> {
        let session = self
            .owned
            .session_store
            .get_session(agent.session_id())
            .ok()?;
        call_turn_id(
            self.owned
                .prompt_state_owner
                .active_prompt_for_agent_snapshot(&session, agent.id()),
            caller_run_id,
            relayed,
        )
    }
}

/// Only a turn the calling run has received is the calling turn: no turn beats
/// a wrong one. `relayed` is a leased agent's call from its worker run. An id
/// the App context cannot carry is left out rather than failing the call.
fn call_turn_id(
    active: Option<crate::session::PromptQueueItem>,
    caller_run_id: &str,
    relayed: bool,
) -> Option<String> {
    use crate::session::DurablePromptDeliveryPhase::{Accepted, Delivered, Dispatching};
    active
        .filter(|prompt| match prompt.durable_delivery_phase() {
            // Dispatched by the kernel: once delivered, to the calling run.
            Some(Delivered) => prompt
                .durable_delivery_provider_run_id()
                .is_none_or(|run| run == caller_run_id),
            // Still on its way: the provider is between turns.
            Some(Dispatching) => false,
            // Recorded but never dispatched: a turn the provider started itself
            // (typed in its native TUI, always local) stays here for the whole
            // turn. A local kernel prompt passes through it only until its
            // dispatch starts; a leased agent's home prompt stays here until
            // the worker has it, so a relayed call needs Delivered.
            Some(Accepted) | None => {
                !relayed
                    && prompt.status() == crate::session::PromptStatus::Running
                    && prompt.durable_delivery_provider_run_id().is_none()
            }
        })
        .map(|prompt| prompt.id().to_string())
        .filter(|id| CallerContext::valid_id(id))
}

// MP-08/MP-11/Row 3147: revoke/regrant cannot revive a retained call from the old binding: the
// revision it was submitted under must still be the binding's revision. Remote leased invocations
// (`assistant_allowed == false`) always require an explicit App grant on the home machine.
// Pure comparison under `agent_store.read()`: acquires no locks.
fn require_app_binding(
    current: &crate::agent::AgentInstance,
    expected: &crate::agent::AgentInstance,
    tool: &RemoteExtensionTool,
    remote: Option<&crate::transport::relay_peer::RemoteExtensionInvocationContext>,
    epoch: &AtomicU64,
    revision: u64,
    assistant_allowed: bool,
) -> Result<(), DaemonError> {
    if current.archived()
        || current.owner_user_id() != expected.owner_user_id()
        || current.session_id() != expected.session_id()
        || !same_app_binding(
            current,
            expected,
            &tool.name,
            epoch,
            revision,
            remote.is_none() && assistant_allowed,
        )
    {
        return Err(unavailable());
    }
    if let Some(context) = remote {
        let binding = current.remote_execution().ok_or_else(unavailable)?;
        if current.id() != context.home_agent_id
            || current.session_id() != context.home_session_id
            || binding.leased_agent_id != context.leased_agent_id
            || context.worker_kernel_id.as_deref() != Some(binding.worker_kernel_id.as_str())
            || binding.active_worker_provider_run_id.as_deref()
                != Some(context.worker_provider_run_id.as_str())
        {
            return Err(unavailable());
        }
    }
    Ok(())
}

fn same_app_binding(
    current: &crate::agent::AgentInstance,
    expected: &crate::agent::AgentInstance,
    name: &str,
    epoch: &AtomicU64,
    revision: u64,
    assistant_allowed: bool,
) -> bool {
    let authorized = current.has_extension_grant(ExtensionKind::App, name)
        || (assistant_allowed && !current.answers_visitor());
    epoch.load(Ordering::Acquire) == revision
        && authorized
        && current.remote_execution() == expected.remote_execution()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_names_only_the_turn_its_own_run_is_serving() {
        use crate::session::DurablePromptDeliveryPhase::{Accepted, Delivered, Dispatching};
        let prompt = |id: &str,
                      delivery: Option<(
            crate::session::DurablePromptDeliveryPhase,
            Option<&str>,
        )>| {
            let mut prompt = crate::session::PromptQueueItem::new(
                id,
                "attachment-1",
                "agent-1",
                "use the App",
                crate::session::PromptStatus::Running,
            );
            if let Some((phase, run)) = delivery {
                prompt.set_durable_delivery(phase, run.map(str::to_string), None);
            }
            prompt
        };
        // Delivered to the calling run (a local run, or a leased agent's
        // worker run): that turn.
        assert_eq!(
            call_turn_id(
                Some(prompt("prompt-1", Some((Delivered, Some("run-a"))))),
                "run-a",
                true
            )
            .as_deref(),
            Some("prompt-1")
        );
        // A turn typed in the provider's native TUI is recorded, never
        // dispatched: the prompt owner leaves it Accepted with no run.
        assert_eq!(
            call_turn_id(
                Some(prompt("prompt-1", Some((Accepted, None)))),
                "run-a",
                false
            )
            .as_deref(),
            Some("prompt-1")
        );
        // A leased agent's home prompt is Accepted until the worker has it.
        assert_eq!(
            call_turn_id(
                Some(prompt("prompt-2", Some((Accepted, None)))),
                "run-a",
                true
            ),
            None
        );
        // Still being dispatched (even to the same run), another run's turn,
        // no turn, or an id the context cannot carry: none.
        assert_eq!(
            call_turn_id(
                Some(prompt("prompt-2", Some((Dispatching, Some("run-a"))))),
                "run-a",
                false
            ),
            None
        );
        assert_eq!(
            call_turn_id(
                Some(prompt("prompt-2", Some((Delivered, Some("run-b"))))),
                "run-a",
                false
            ),
            None
        );
        assert_eq!(call_turn_id(None, "run-a", false), None);
        assert_eq!(
            call_turn_id(
                Some(prompt("prompt 3", Some((Accepted, None)))),
                "run-a",
                false
            ),
            None
        );
    }
}
