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

/// Whether the backend tool `tool` is an action whose approval or confirmation card only the
/// view path (`chariox.app_view_invoke`) raises.
fn needs_view_path(actions: &[chariox_app_package::v2::UiActionDeclaration], tool: &str) -> bool {
    use chariox_app_package::v2::UiActionEffect::{Approval, PersonConfirmed};
    actions
        .iter()
        .any(|action| action.name == tool && matches!(action.effect, Approval | PersonConfirmed))
}

/// Returns the local declared action name when the catalog's tool `called` (the
/// installation-namespaced name the agent calls) is the backend tool of an action whose approval
/// or confirmation card only `chariox.app_view_invoke` raises.
fn gated_backend_action<'a>(
    catalog: &'a chariox_app_runtime::app_catalog::AppCatalog,
    called: &str,
) -> Option<&'a str> {
    gated_local_action(
        catalog.ui_actions(),
        catalog
            .tools()
            .map(|tool| (tool.name.as_str(), tool.local_name.as_str())),
        called,
    )
}

fn gated_local_action<'a>(
    actions: &[chariox_app_package::v2::UiActionDeclaration],
    tools: impl IntoIterator<Item = (&'a str, &'a str)>,
    called: &str,
) -> Option<&'a str> {
    tools
        .into_iter()
        .find(|(namespaced, _)| *namespaced == called)
        .and_then(|(_, local)| needs_view_path(actions, local).then_some(local))
}

#[cfg(test)]
mod needs_view_path_tests {
    use super::*;
    use chariox_app_package::v2::{UiActionDeclaration, UiActionEffect};

    fn action(name: &str, effect: UiActionEffect) -> UiActionDeclaration {
        serde_json::from_value(serde_json::json!({
            "name": name, "description": "d", "inputSchema": {"type": "object"},
            "effect": match effect {
                UiActionEffect::Read => "read",
                UiActionEffect::Write => "write",
                UiActionEffect::Approval => "approval",
                UiActionEffect::PersonConfirmed => "person_confirmed",
            },
            "approvalReason": (effect == UiActionEffect::Approval).then_some("why"),
            "confirmationView": (effect == UiActionEffect::PersonConfirmed).then_some("preview"),
        }))
        .unwrap()
    }

    #[test]
    fn only_an_action_that_asks_the_person_must_go_through_the_view() {
        let actions = vec![
            action("get_pull_request", UiActionEffect::Read),
            action("comment", UiActionEffect::Write),
            action("approve", UiActionEffect::Approval),
            action("merge_pull_request", UiActionEffect::PersonConfirmed),
        ];
        for tool in ["approve", "merge_pull_request"] {
            assert!(needs_view_path(&actions, tool), "{tool}");
        }
        for tool in ["get_pull_request", "comment", "undeclared"] {
            assert!(!needs_view_path(&actions, tool), "{tool}");
        }
        // An agent names the namespaced tool; the declarations and app_view_invoke name the local one.
        let tools = [
            ("app_merge_82bd", "merge_pull_request"),
            ("app_get_82bd", "get_pull_request"),
        ];
        let local_action = gated_local_action(&actions, tools, "app_merge_82bd");
        assert_eq!(local_action, Some("merge_pull_request"));
        assert_eq!(gated_local_action(&actions, tools, "app_get_82bd"), None);
        assert_eq!(
            gated_local_action(&actions, tools, "merge_pull_request"),
            None,
            "the local name is not a callable tool"
        );
        assert_eq!(gated_local_action(&actions, tools, "app_unknown"), None);
        let refused = app_call_errors::needs_approval_path(local_action.unwrap(), "github");
        assert_eq!(refused.0, "USE_APP_VIEW_INVOKE");
        assert!(
            refused.1.contains(
                "call chariox.app_view_invoke with view \"github\" and action \"merge_pull_request\""
            ),
            "{}",
            refused.1
        );
        assert!(
            !refused.1.contains("app_merge_82bd"),
            "refusal must not tell the agent to pass the namespaced tool name: {}",
            refused.1
        );
    }
}

impl KernelRuntimeState {
    /// `caller_run_id` is the provider run that made the call: the local run,
    /// or a leased agent's worker run.
    pub(super) async fn invoke_bound_app_tool(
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
        // MP-08/MP-11: every wait observes the captured binding generation,
        // including startup and reply admission, not just App execution.
        let authority_lost = || async {
            while !turn_cancelled()
                && self
                    .owned
                    .agent_store
                    .get_agent(agent.id())
                    .is_ok_and(|current| {
                        !current.archived()
                            && same_binding(
                                &current,
                                agent,
                                &tool.name,
                                &binding_epoch,
                                binding_revision,
                            )
                    })
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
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
        // An action the person must approve is asked for only on the view path: a tool call
        // would run it without the card, whatever the App's own code checks.
        if let Some(action) = gated_backend_action(lease.catalog().app_catalog(), &tool.tool_name) {
            return Err(coded(app_call_errors::needs_approval_path(
                action, &tool.name,
            )));
        }
        let catalog = lease.catalog().app_catalog();
        let facts = catalog.tool(&tool.tool_name).map(|spec| {
            crate::runtime::action_facts::app_action_facts(
                catalog.ui_actions(),
                catalog.leaves_the_machine(),
                &spec.local_name,
            )
        });
        if self.device_services().is_locked()
            && (facts.is_none_or(|facts| crate::runtime::action_facts::waits_while_locked(&facts))
                || self.input_names_an_agent(&input))
        {
            tokio::select! {
                biased;
                _ = authority_lost() => return Err(unavailable()),
                held = self.hold_until_unlocked(agent.session_id(), agent.id()) => held?,
            }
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
        let owned = self.owned.clone();
        let expected = agent.clone();
        let tool = tool.clone();
        let commit_epoch = binding_epoch.clone();
        let response = tokio::task::spawn_blocking(move || {
            // The blocking closure retains admission even if the awaiting MCP
            // connection closes. No guard is held while awaiting App execution.
            let _permit = permit;
            let agents = owned.agent_store.read();
            let current = agents.get_agent(expected.id())?;
            if current.archived() {
                return Err(unavailable());
            }
            require_binding(
                &current,
                &expected,
                &tool,
                remote.as_ref(),
                &commit_epoch,
                binding_revision,
            )?;
            let caller = CallerContext {
                actor: Actor::Agent(current.id().into()),
                room_id: Some(current.session_id().into()),
                operation_id: format!("app-operation-{:016x}", rand::random::<u64>()),
                task_id: None,
                turn_id,
            };
            let result = owned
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
        let owned = self.owned.clone();
        let reply_epoch = binding_epoch.clone();
        let payload = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            if turn_cancelled() {
                return Err(unavailable());
            }
            let agents = owned.agent_store.read();
            let current = agents.get_agent(expected.id())?;
            if current.archived() {
                return Err(unavailable());
            }
            require_binding(
                &current,
                &expected,
                &tool,
                remote.as_ref(),
                &reply_epoch,
                binding_revision,
            )?;
            let result = owned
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
    pub(crate) async fn app_updating(&self, owner: &str, installation: &str) -> bool {
        let store = self.owned.durable_state_store.clone();
        let (owner, installation) = (owner.to_owned(), installation.to_owned());
        tokio::task::spawn_blocking(move || store.app_update_underway(&owner, &installation))
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(false)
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
    pub(crate) async fn app_lease_on_demand(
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
    pub(crate) async fn evict_idle_app(&self, owner: &str, installation: &str) {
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

fn require_binding(
    current: &crate::agent::AgentInstance,
    expected: &crate::agent::AgentInstance,
    tool: &RemoteExtensionTool,
    remote: Option<&crate::transport::relay_peer::RemoteExtensionInvocationContext>,
    epoch: &AtomicU64,
    revision: u64,
) -> Result<(), DaemonError> {
    if current.archived()
        || current.owner_user_id() != expected.owner_user_id()
        || current.session_id() != expected.session_id()
        || !same_binding(current, expected, &tool.name, epoch, revision)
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

// MP-11: revoke/regrant cannot revive a retained call from the old binding: the revision it was submitted
// under must still be the binding's revision.
fn same_binding(
    current: &crate::agent::AgentInstance,
    expected: &crate::agent::AgentInstance,
    name: &str,
    epoch: &AtomicU64,
    revision: u64,
) -> bool {
    epoch.load(Ordering::Acquire) == revision
        && current.has_extension_grant(ExtensionKind::App, name)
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
