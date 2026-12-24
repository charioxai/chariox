// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-10 / MP-11 G03 / A10-S04: execution-kernel connectivity for
//! active home tasks, including yielded turns with no projection pump. A lost
//! connection is a notice; a worker the relay reports offline past the grace
//! period ends its turn as failed.
use super::*;
use crate::durable_state::agent_lifecycle::{AgentTaskExecution, ExecutionState};

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const PROBE: &str = "leased-task-connectivity";
/// A worker the relay reports offline for this long is lost: the sweep ends its
/// turns as failed instead of leaving the helper and whoever waits on it dormant.
const WORKER_LOSS_GRACE_MS: u64 = 20_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Probe {
    Connected,
    /// The relay itself says the worker's kernel is not connected.
    WorkerOffline,
    /// No answer, and no proof that the worker is the one that is gone.
    Unreachable,
}

impl KernelRuntimeState {
    pub(super) async fn check_leased_task_connections(
        &self,
        tasks: &[AgentTaskExecution],
        now: u64,
    ) -> Result<(), DaemonError> {
        let workers: BTreeMap<_, _> = tasks
            .iter()
            .filter_map(|task| {
                active_binding(self, task).map(|binding| {
                    (
                        (binding.worker_kernel_id.clone(), binding.relay_url.clone()),
                        binding,
                    )
                })
            })
            .collect();
        let results =
            futures_util::future::join_all(workers.into_iter().map(|(key, binding)| async move {
                let reply = self
                    .peer_request_to_worker(
                        binding,
                        RelayPeerRequest::Ping {
                            value: PROBE.into(),
                        },
                    )
                    .await;
                let slice_hosted = self
                    .owned
                    .slice_store
                    .resolve_by_worker_kernel_ref(&key.0)
                    .is_some();
                let probe = classify_probe(&reply, slice_hosted);
                (key, probe)
            }))
            .await
            .into_iter()
            .collect::<BTreeMap<_, _>>();

        // Re-read after relay I/O: a task may finish or move while a probe is in flight.
        let current = self.owned.durable_state_store.agent_tasks_to_sweep()?;
        let active: Vec<_> = current
            .iter()
            .filter_map(|task| active_binding(self, task).map(|binding| (task, binding)))
            .collect();
        let keys: BTreeSet<_> = active
            .iter()
            .map(|(task, binding)| {
                (
                    task.task_id.clone(),
                    binding.worker_kernel_id.clone(),
                    binding.execution_lease_id.clone(),
                )
            })
            .collect();
        let mut lost = Vec::new();
        let mut connectivity_changed = false;
        let notices = {
            let mut uncertain = self
                .owned
                .uncertain_leased_tasks
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            // An agent can have several open tasks on one worker (a running turn and a waiting
            // message); the person hears of its connection once.
            let were_uncertain: BTreeSet<_> = uncertain
                .values()
                .map(|entry| entry.agent.clone())
                .collect();
            let mut reached = BTreeSet::new();
            let before_len = uncertain.len();
            uncertain.retain(|key, _| keys.contains(key));
            if uncertain.len() != before_len {
                connectivity_changed = true;
            }
            for (task, binding) in active {
                let Some(probe) =
                    results.get(&(binding.worker_kernel_id.clone(), binding.relay_url.clone()))
                else {
                    continue;
                };
                let key = (
                    task.task_id.clone(),
                    binding.worker_kernel_id.clone(),
                    binding.execution_lease_id.clone(),
                );
                let agent = (task.room_id.clone(), task.agent_id.clone());
                match observe(&mut uncertain, &key, &agent, *probe, now) {
                    Verdict::Restored | Verdict::BecameUncertain => connectivity_changed = true,
                    Verdict::Lost { offline_ms } => lost.push((task.clone(), binding, offline_ms)),
                    Verdict::Unchanged => {}
                }
                if *probe == Probe::Connected {
                    reached.insert(agent);
                }
            }
            changed_agents(&were_uncertain, &uncertain, &reached)
        };
        for ((room_id, agent_id), message) in notices {
            let provider_run_id = current
                .iter()
                .filter(|task| task.room_id == room_id && task.agent_id == agent_id)
                .find_map(|task| task.provider_run_id.as_deref());
            self.owned.record_notice_for_agent(
                &room_id,
                provider_run_id,
                Some(&agent_id),
                self.owned
                    .attachment_store
                    .list_session_attachment_ids(&room_id),
                format!("{}: {message}", self.agent_notice_name(&agent_id)),
            );
        }
        if connectivity_changed {
            self.publish_changed_agent_trees();
        }
        for (task, binding, offline_ms) in lost {
            Box::pin(self.end_turn_on_lost_worker(&task, &binding, offline_ms)).await?;
        }
        Ok(())
    }

    pub(crate) fn is_leased_task_unreachable(
        &self,
        task_id: &str,
        binding: &crate::agent::RemoteAgentBinding,
    ) -> bool {
        self.owned
            .uncertain_leased_tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&(
                task_id.to_owned(),
                binding.worker_kernel_id.clone(),
                binding.execution_lease_id.clone(),
            ))
    }

    pub(crate) fn is_leased_agent_unreachable(&self, agent: &crate::agent::AgentInstance) -> bool {
        let Some(binding) = agent.remote_execution() else {
            return false;
        };
        let Ok(tasks) = self
            .owned
            .durable_state_store
            .agent_tasks(Some(agent.session_id()), Some(agent.id()))
        else {
            return false;
        };
        tasks.iter().rev().any(|task| {
            matches!(
                task.state,
                ExecutionState::Working | ExecutionState::Waiting | ExecutionState::Blocked
            ) && self.is_leased_task_unreachable(&task.task_id, binding)
        })
    }

    /// One request to the worker over its relay, answered or not within `PROBE_TIMEOUT`.
    pub(super) async fn peer_request_to_worker(
        &self,
        binding: crate::agent::RemoteAgentBinding,
        request: RelayPeerRequest,
    ) -> Result<Result<RelayPeerResponse, DaemonError>, tokio::time::error::Elapsed> {
        tokio::time::timeout(PROBE_TIMEOUT, async {
            let target = ClientTarget {
                daemon_id: Some(binding.worker_kernel_id.clone()),
                daemon_alias: None,
            };
            let config = self
                .with_app_side_effect(move |app| app.relay_config_for_remote_execution(&binding))
                .await;
            match self.transport_for_peer(&config, &target).await {
                Some(state) => crate::transport::relay_client::send_peer_request_via_connected_relay_with_timeout(
                    &config, &state, target, request, PROBE_TIMEOUT,
                ).await,
                None => crate::transport::relay_client::send_peer_request_via_temporary_connection_with_timeout(
                    &config, target, request, PROBE_TIMEOUT,
                ).await,
            }
        })
        .await
    }

    /// The worker is gone and with it the provider run it hosted. The turn ends
    /// failed, never replayed, so the helper's task is resolved and its waiters wake.
    pub(super) async fn end_turn_on_lost_worker(
        &self,
        task: &AgentTaskExecution,
        binding: &crate::agent::RemoteAgentBinding,
        offline_ms: u64,
    ) -> Result<(), DaemonError> {
        if self.owned.is_held_for_background_calls(&task.task_id) {
            let host = self.owned.leased_host_name(binding);
            self.owe_held_run_a_stop(task)?;
            return self
                .end_held_leased_tasks(
                    &task.room_id,
                    &task.agent_id,
                    &format!(
                        "The {host} hosting this agent's background command has been offline for {} s",
                        offline_ms / 1000
                    ),
                )
                .await;
        }
        let Some(run) = binding.active_worker_provider_run_id.as_deref() else {
            return Ok(());
        };
        let session = self.owned.session_store.get_session(&task.room_id)?;
        if self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &task.agent_id)
            .is_none_or(|prompt| prompt.id() != task.prompt_id)
        {
            return Ok(());
        }
        let host = self.owned.leased_host_name(binding);
        let lost = format!(
            "The {host} hosting this turn has been offline for {} s and its run is not confirmed stopped; \
             Chariox cancels it when the worker is reachable again",
            offline_ms / 1000
        );
        self.open_worker_stop_obligation(
            &task.room_id,
            &task.agent_id,
            binding,
            &task.prompt_id,
            run,
        )?;
        self.settle_lost_remote_prompt_run(
            &task.room_id,
            &task.agent_id,
            binding,
            run,
            &lost,
            "the relay reports the worker kernel is not connected",
        )
        .await
    }
}

/// How a task's worker connection stands while it is not answering.
pub(super) struct Uncertainty {
    agent: AgentKey,
    /// The relay reported the worker offline in every probe since this time.
    offline_since_ms: Option<u64>,
}

type TaskKey = (String, String, String);
/// Room and agent.
type AgentKey = (String, String);

const UNCERTAIN: &str = "Worker connection uncertain. Chariox is checking for reconnection.";
const RESTORED: &str = "Worker connection restored.";

/// The agents whose connection a sweep found changed, each with the one line that says so.
fn changed_agents(
    were_uncertain: &BTreeSet<AgentKey>,
    uncertain: &BTreeMap<TaskKey, Uncertainty>,
    reached: &BTreeSet<AgentKey>,
) -> Vec<(AgentKey, &'static str)> {
    let are_uncertain: BTreeSet<_> = uncertain.values().map(|entry| &entry.agent).collect();
    let lost = are_uncertain
        .iter()
        .filter(|agent| !were_uncertain.contains(**agent))
        .map(|agent| ((*agent).clone(), UNCERTAIN));
    let restored = were_uncertain
        .iter()
        .filter(|agent| !are_uncertain.contains(agent) && reached.contains(*agent))
        .map(|agent| (agent.clone(), RESTORED));
    lost.chain(restored).collect()
}

#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Unchanged,
    BecameUncertain,
    Restored,
    /// The relay has reported the worker offline for the whole grace period.
    Lost {
        offline_ms: u64,
    },
}

/// Folds one probe into the task's connection state. A probe alone never
/// settles a task; only the relay's own report that the worker is gone, held
/// for the grace period, does.
fn observe(
    uncertain: &mut BTreeMap<TaskKey, Uncertainty>,
    key: &TaskKey,
    agent: &AgentKey,
    probe: Probe,
    now: u64,
) -> Verdict {
    if probe == Probe::Connected {
        return if uncertain.remove(key).is_some() {
            Verdict::Restored
        } else {
            Verdict::Unchanged
        };
    }
    let newly_uncertain = !uncertain.contains_key(key);
    let entry = uncertain.entry(key.clone()).or_insert_with(|| Uncertainty {
        agent: agent.clone(),
        offline_since_ms: None,
    });
    // Only the relay's own offline reports count towards the grace period: an
    // earlier stretch of unanswered probes says nothing about the worker.
    entry.offline_since_ms = match probe {
        Probe::WorkerOffline => Some(entry.offline_since_ms.unwrap_or(now)),
        _ => None,
    };
    match entry
        .offline_since_ms
        .map(|since| now.saturating_sub(since))
    {
        Some(offline_ms) if offline_ms >= WORKER_LOSS_GRACE_MS => Verdict::Lost { offline_ms },
        _ if newly_uncertain => Verdict::BecameUncertain,
        _ => Verdict::Unchanged,
    }
}

/// What a ping tells about the worker. A home-managed slice carries its own
/// relay, so there a connection that relay refuses is the slice that is gone; on
/// a shared relay only the relay's own report that the worker is not connected counts.
fn classify_probe(
    reply: &Result<Result<RelayPeerResponse, DaemonError>, tokio::time::error::Elapsed>,
    slice_hosted: bool,
) -> Probe {
    match reply {
        Ok(Ok(RelayPeerResponse::Pong { value, .. })) if value == PROBE => Probe::Connected,
        Ok(Err(DaemonError::RelayTransport { code, .. }))
            if matches!(
                code.as_str(),
                "target_not_connected" | "target_disconnected"
            ) =>
        {
            Probe::WorkerOffline
        }
        // A refusal comes from the slice's own host: nothing listens there any more.
        // DNS, TLS and malformed metadata failures say nothing about the slice.
        Ok(Err(DaemonError::LocalTransport { operation, message }))
            if slice_hosted
                && matches!(
                    *operation,
                    "connect relay metadata socket" | "connect temporary relay peer socket"
                )
                && message.contains("Connection refused") =>
        {
            Probe::WorkerOffline
        }
        _ => Probe::Unreachable,
    }
}

fn active_binding(
    state: &KernelRuntimeState,
    task: &AgentTaskExecution,
) -> Option<crate::agent::RemoteAgentBinding> {
    if !matches!(
        task.state,
        ExecutionState::Working | ExecutionState::Waiting
    ) {
        return None;
    }
    state
        .owned
        .agent_store
        .get_agent(&task.agent_id)
        .ok()?
        .remote_execution()
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused_at(
        operation: &'static str,
    ) -> Result<Result<RelayPeerResponse, DaemonError>, tokio::time::error::Elapsed> {
        Ok(Err(DaemonError::LocalTransport {
            operation,
            message: "IO error: Connection refused (os error 111)".into(),
        }))
    }

    fn refused() -> Result<Result<RelayPeerResponse, DaemonError>, tokio::time::error::Elapsed> {
        refused_at("connect temporary relay peer socket")
    }

    #[test]
    fn a_slice_whose_own_relay_refuses_the_connection_is_offline() {
        assert!(classify_probe(&refused(), true) == Probe::WorkerOffline);
        // The first thing a ping to a stopped slice does is the relay metadata
        // discovery, which is where a stopped container is refused.
        assert!(
            classify_probe(&refused_at("connect relay metadata socket"), true)
                == Probe::WorkerOffline
        );
    }

    fn failed_with(
        operation: &'static str,
        message: &str,
    ) -> Result<Result<RelayPeerResponse, DaemonError>, tokio::time::error::Elapsed> {
        Ok(Err(DaemonError::LocalTransport {
            operation,
            message: message.into(),
        }))
    }

    #[test]
    fn only_a_refused_connection_to_the_slices_own_relay_is_evidence_it_is_gone() {
        for (operation, message) in [
            (
                "connect relay metadata socket",
                "failed to lookup address information: Name or service not known",
            ),
            (
                "connect temporary relay peer socket",
                "invalid peer certificate: UnknownIssuer",
            ),
            (
                "connect relay metadata socket",
                "metadata response was not JSON",
            ),
            ("send relay peer request", "relay is not connected"),
        ] {
            assert!(
                classify_probe(&failed_with(operation, message), true) == Probe::Unreachable,
                "{operation}: {message} says nothing about the slice"
            );
        }
    }

    #[test]
    fn offline_is_counted_from_the_first_offline_report_not_from_earlier_uncertainty() {
        let key = (
            "task".to_string(),
            "worker".to_string(),
            "lease".to_string(),
        );
        let agent = ("room".to_string(), "agent".to_string());
        let mut uncertain = BTreeMap::new();
        let at = |seconds: u64| seconds * 1_000;
        assert_eq!(
            observe(&mut uncertain, &key, &agent, Probe::Unreachable, at(0)),
            Verdict::BecameUncertain
        );
        assert_eq!(
            observe(&mut uncertain, &key, &agent, Probe::Unreachable, at(25)),
            Verdict::Unchanged
        );
        assert_eq!(
            observe(&mut uncertain, &key, &agent, Probe::WorkerOffline, at(30)),
            Verdict::Unchanged,
            "the first offline report after a long uncertainty starts the grace period"
        );
        assert_eq!(
            observe(&mut uncertain, &key, &agent, Probe::WorkerOffline, at(49)),
            Verdict::Unchanged
        );
        assert_eq!(
            observe(&mut uncertain, &key, &agent, Probe::WorkerOffline, at(50)),
            Verdict::Lost { offline_ms: 20_000 }
        );
    }

    /// One sweep over an agent's open tasks, and the lines the person gets.
    fn sweep(
        uncertain: &mut BTreeMap<TaskKey, Uncertainty>,
        tasks: &[&str],
        probe: Probe,
    ) -> Vec<&'static str> {
        let agent = ("room".to_string(), "agent".to_string());
        let key = |task: &str| (task.to_string(), "worker".to_string(), "lease".to_string());
        let were_uncertain = uncertain
            .values()
            .map(|entry| entry.agent.clone())
            .collect();
        uncertain.retain(|(task, _, _), _| tasks.contains(&task.as_str()));
        let mut reached = BTreeSet::new();
        for task in tasks {
            observe(uncertain, &key(task), &agent, probe, 0);
            if probe == Probe::Connected {
                reached.insert(agent.clone());
            }
        }
        changed_agents(&were_uncertain, uncertain, &reached)
            .into_iter()
            .map(|(_, line)| line)
            .collect()
    }

    #[test]
    fn an_agent_with_several_open_tasks_reports_its_connection_once() {
        let mut uncertain = BTreeMap::new();
        let turn_and_message = ["turn", "message"];
        assert!(sweep(&mut uncertain, &turn_and_message, Probe::Connected).is_empty());
        assert_eq!(
            sweep(&mut uncertain, &turn_and_message, Probe::Unreachable),
            [UNCERTAIN]
        );
        assert!(sweep(&mut uncertain, &turn_and_message, Probe::WorkerOffline).is_empty());
        // The turn ends and a new message is sent while the worker is still away.
        assert!(sweep(&mut uncertain, &["message", "next"], Probe::Unreachable).is_empty());
        assert!(sweep(&mut uncertain, &["later"], Probe::Unreachable).is_empty());
        assert_eq!(
            sweep(&mut uncertain, &["later", "last"], Probe::Connected),
            [RESTORED]
        );
        assert!(sweep(&mut uncertain, &["later", "last"], Probe::Connected).is_empty());
    }

    #[test]
    fn a_shared_relay_that_refuses_the_connection_says_nothing_about_the_worker() {
        assert!(classify_probe(&refused(), false) == Probe::Unreachable);
    }

    #[test]
    fn the_relay_reporting_the_worker_not_connected_is_offline_on_any_relay() {
        let reply = || {
            Ok(Err(DaemonError::RelayTransport {
                operation: "peer request",
                code: "target_not_connected".into(),
                message: "target daemon is not connected to relay".into(),
                retryable: true,
            }))
        };
        assert!(classify_probe(&reply(), false) == Probe::WorkerOffline);
        assert!(classify_probe(&reply(), true) == Probe::WorkerOffline);
    }
}
