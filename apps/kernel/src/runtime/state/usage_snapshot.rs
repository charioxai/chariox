use super::*;
use crate::local::{
    AgentContextUsage, AgentExecutionRoute, AgentUsageSnapshot, GetAgentUsageSnapshotRequest,
};

impl KernelRuntimeState {
    pub(crate) fn agent_usage_snapshot_response(
        &self,
        request: GetAgentUsageSnapshotRequest,
        remote_kernels: &[chariox_relay::protocol::RelayKernelPresence],
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let (session, agent) =
            self.session_agent_snapshot(&request.session_id, &request.agent_id)?;
        if agent.session_id() != session.id() {
            return Err(DaemonError::AgentNotInSession {
                session_id: request.session_id,
                agent_id: request.agent_id,
            });
        }
        // A usage read must not wait for an unrelated provider operation that holds the
        // service mutex; it then answers from the last published run projection.
        let run = self
            .owned
            .provider_store
            .try_get_agent_run_for_projection(session.id(), agent.id())
            .or_else(|| {
                self.owned
                    .provider_run_projection
                    .get_for_agent(session.id(), agent.id())
            });
        let context = run.as_ref().and_then(|run| {
            run.usage()
                .context_tokens
                .map(|used_tokens| AgentContextUsage {
                    used_tokens,
                    limit_tokens: run.usage().context_window.filter(|limit| *limit > 0),
                })
        });
        let config = self.owned.config_projection.snapshot();
        let home_name = config
            .machine_name()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| config.daemon_id.clone());
        let route = match agent.remote_execution() {
            Some(remote) => {
                let slice = self
                    .owned
                    .slice_store
                    .list_by_session(session.id())
                    .into_iter()
                    .find(|slice| slice.agent_ids.iter().any(|id| id == agent.id()))
                    .or_else(|| {
                        self.owned
                            .slice_store
                            .resolve_by_worker_kernel_ref(&remote.worker_kernel_id)
                    })
                    .or_else(|| {
                        self.owned
                            .slice_store
                            .resolve_by_worker_kernel_ref(&remote.worker_machine_id)
                    });
                let target = slice
                    .map(|slice| slice.name)
                    .or_else(|| {
                        remote_kernels
                            .iter()
                            .find(|kernel| {
                                kernel.kernel_id == remote.worker_kernel_id
                                    && kernel.machine_id == remote.worker_machine_id
                            })
                            .and_then(|kernel| {
                                kernel
                                    .relay_alias
                                    .clone()
                                    .or_else(|| kernel.machine_alias.clone())
                            })
                    })
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| remote.worker_kernel_id.clone());
                AgentExecutionRoute {
                    target,
                    target_kernel_id: remote.worker_kernel_id.clone(),
                    via: Some(home_name),
                    via_kernel_id: Some(config.daemon_id.clone()),
                }
            }
            None => AgentExecutionRoute {
                target: home_name,
                target_kernel_id: config.daemon_id.clone(),
                via: None,
                via_kernel_id: None,
            },
        };
        let models = self
            .owned
            .operational_history_store
            .agent_model_usage(session.id(), agent.id())?;
        let now_ms = crate::session::unix_epoch_ms();
        let owner_user_id = self.provider_account_authority_owner_user_id(session.owner_user_id());
        let agent_turns = self
            .owned
            .operational_history_store
            .agent_usage_turn_records(session.id(), agent.id())?;
        let recorded_profile = agent_turns
            .iter()
            .rev()
            .find_map(|turn| turn.account_profile.as_deref());
        let explicit_profile_ref = run
            .as_ref()
            .map(|r| r.account_profile())
            .or_else(|| agent.account_profile())
            .or(recorded_profile);
        let resolved_profile = self
            .owned
            .provider_account_profiles
            .get(
                &owner_user_id,
                agent.provider(),
                explicit_profile_ref.unwrap_or("default"),
            )
            .ok();
        let account_profile_id = resolved_profile
            .as_ref()
            .map(|p| p.profile_id.as_str())
            .or(explicit_profile_ref);
        let account_label = resolved_profile.as_ref().map(|p| p.label.as_str());
        let rolling_meter = resolved_profile.as_ref().and_then(|profile| {
            crate::history::usage_rates::primary_rolling_meter(&profile.usage, now_ms)
        });
        let (account_turns, samples) = match (account_profile_id, rolling_meter) {
            (Some(pid), Some(meter)) => {
                let (window_start_ms, _) =
                    crate::history::usage_rates::current_window_bounds(meter, now_ms);
                (
                    self.owned
                        .operational_history_store
                        .account_usage_turn_records(
                            &owner_user_id,
                            agent.provider(),
                            pid,
                            Some(window_start_ms),
                        )
                        .unwrap_or_default(),
                    self.owned
                        .operational_history_store
                        .account_usage_samples(&owner_user_id, agent.provider(), pid)
                        .unwrap_or_default(),
                )
            }
            _ => (Vec::new(), Vec::new()),
        };
        let consumption = crate::history::usage_rates::compute_agent_consumption(
            session.id(),
            agent.id(),
            Some(agent.created_at_ms()),
            account_profile_id,
            account_label,
            resolved_profile.as_ref().map(|p| &p.usage),
            &agent_turns,
            &account_turns,
            &samples,
            now_ms,
        );
        Ok(LocalDaemonResponse::AgentUsageSnapshot {
            snapshot: AgentUsageSnapshot {
                session_id: request.session_id,
                agent_id: request.agent_id,
                context,
                route,
                models,
                consumption,
            },
        })
    }
}
