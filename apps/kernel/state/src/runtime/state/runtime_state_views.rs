// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::{BTreeMap, BTreeSet};

use crate::app::ActiveTurnState;

use super::*;

#[derive(serde::Serialize)]
pub struct AgentInspectionFailure {
    #[serde(skip)]
    pub prompt_id: Option<String>,
    outcome: crate::provider::TurnOutcome,
    finished_at_ms: u64,
}

impl AgentInspectionFailure {
    pub fn reason(&self) -> Option<&str> {
        let reason = self.outcome.reason.trim();
        (!reason.is_empty()).then_some(reason)
    }
}

impl KernelRuntimeState {
    pub fn durable_state_store(&self) -> &DurableKernelStateStore {
        &self.owned.durable_state_store
    }

    pub fn store_tool_caller(&self, auth_token: &str) -> Result<(String, String), DaemonError> {
        let (session_id, owner, _) = self.store_tool_caller_agent(auth_token)?;
        Ok((session_id, owner))
    }

    pub fn store_tool_caller_agent(
        &self,
        auth_token: &str,
    ) -> Result<(String, String, Option<String>), DaemonError> {
        let runs = self
            .owned
            .provider_store
            .get_runs_by_runtime_mcp_auth_token(auth_token);
        let [run] = runs.as_slice() else {
            return Err(DaemonError::LocalTransport {
                operation: "not_allowed",
                message: "Store and App tools require one active Room agent".into(),
            });
        };
        let session = self.owned.session_store.get_session(run.session_id())?;
        Ok((
            run.session_id().to_owned(),
            session.owner_user_id().to_owned(),
            run.agent_instance_id().map(str::to_owned),
        ))
    }

    pub fn start_active_turn_with_trace_id(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        provider_run_id: &str,
        trace_id: &str,
    ) {
        self.end_waits_at_turn_start(session_id, agent_id, Some(prompt_id));
        let active_prompt = self
            .owned
            .session_store
            .get_session(session_id)
            .ok()
            .and_then(|session| {
                self.owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, agent_id)
                    .filter(|prompt| prompt_matches_active_turn_id(prompt, prompt_id))
            });
        let mut active_turn = ActiveTurnState::new(
            session_id.to_string(),
            agent_id.to_string(),
            prompt_id.to_string(),
            provider_run_id.to_string(),
        )
        .with_trace_id(trace_id);
        if let Some(prompt) = active_prompt.as_ref() {
            active_turn = active_turn.with_prompt_metadata(prompt);
        }
        let activity_mutation = self.owned.begin_managed_activity_mutation();
        self.owned.active_turns.start(active_turn);
        activity_mutation.record();
        if self
            .owned
            .git_turn_snapshots
            .get(provider_run_id, prompt_id)
            .is_some()
        {
            return;
        }
        let Ok(provider_run) = self.owned.provider_store.get_run(provider_run_id) else {
            return;
        };
        let Ok(session) = self.owned.session_store.get_session(session_id) else {
            return;
        };
        let worktree_path = provider_run
            .working_directory()
            .cloned()
            .unwrap_or_else(|| std::path::PathBuf::from(session.worktree_id()));
        let prompt_summary = active_prompt
            .as_ref()
            .map(|prompt| {
                crate::prompt_transcript::render_prompt_transcript(
                    prompt.prompt(),
                    prompt.attachments(),
                )
            })
            .unwrap_or_default();
        let context = crate::git_observer::GitTurnContext {
            session_id: session_id.to_string(),
            agent_id: agent_id.to_string(),
            provider: provider_run.provider().to_string(),
            model: provider_run.model().to_string(),
            provider_run_id: provider_run_id.to_string(),
            provider_session_id: provider_run.provider_session_id().map(str::to_string),
            prompt_id: prompt_id.to_string(),
            turn_id: prompt_id.to_string(),
            source_attachment_id: active_prompt
                .as_ref()
                .map(|prompt| prompt.source_attachment_id().to_string()),
            prompt_origin: active_prompt.as_ref().map(|prompt| prompt.prompt_origin()),
            external_provider: active_prompt
                .as_ref()
                .and_then(|prompt| prompt.external_provider().map(str::to_string)),
            external_provider_session_id: active_prompt
                .as_ref()
                .and_then(|prompt| prompt.external_provider_session_id().map(str::to_string)),
            external_provider_turn_id: active_prompt
                .as_ref()
                .and_then(|prompt| prompt.external_provider_turn_id().map(str::to_string)),
            started_at_ms: self
                .owned
                .active_turns
                .snapshot()
                .get(provider_run_id)
                .map(|turn| turn.started_at_ms),
            worktree_path,
            workspace_live_sync_tracked: provider_run.tracks_workspace_live_sync(),
            machine_id: None,
            prompt_summary,
        };
        if let Some(snapshot) = crate::git_observer::capture_turn_snapshot(context) {
            self.owned.git_turn_snapshots.insert(snapshot);
        }
    }

    /// Lightweight runtime busyness/status projection without durable wait or
    /// process queries, safe for synchronous pre-lane reads like `ListAgents`.
    pub fn agent_activity_status_for_session(
        &self,
        session: &crate::session::RuntimeSession,
    ) -> BTreeMap<String, crate::runtime::projection::AgentRuntimeActivity> {
        let prompt_activity = self.owned.prompt_activity.read();
        let active_turns = self.owned.active_turns.snapshot();
        let now_ms = crate::session::unix_epoch_ms();
        let mut activity = crate::runtime::projection::agent_activity_for_session_projection(
            session,
            |agent_id| {
                self.owned
                    .provider_store
                    .try_get_agent_run_for_projection(session.id(), agent_id)
                    .or_else(|| {
                        self.owned
                            .provider_run_projection
                            .get_for_agent(session.id(), agent_id)
                    })
            },
            &prompt_activity,
            &active_turns,
            now_ms,
            None,
            |_| None,
        );
        drop(prompt_activity);
        crate::runtime::projection::floor_unattached_provider_waits(
            &mut activity,
            self.owned.agent_wakes.started_at_ms,
            now_ms,
        );
        self.owned
            .session_projection
            .project_external_observed_activity(session.id(), &mut activity);
        self.project_mcp_continuation_activity(session.id(), &mut activity, now_ms);
        activity
    }

    /// Row 2468: keep an agent visibly `Working` while a kernel-owned catalog
    /// continuation reloads its provider between the loader turn and the resumed turn.
    fn project_mcp_continuation_activity(
        &self,
        session_id: &str,
        activity: &mut BTreeMap<String, crate::runtime::projection::AgentRuntimeActivity>,
        now_ms: u64,
    ) {
        let active = self
            .owned
            .pending_mcp_continuations
            .active_for_session(session_id, now_ms);
        for (agent_id, (source_prompt_id, started_at_ms)) in active {
            let Some(entry) = activity.get_mut(&agent_id) else {
                continue;
            };
            if entry.status != crate::runtime::projection::AgentRuntimeStatus::Idle {
                continue;
            }
            entry.status = crate::runtime::projection::AgentRuntimeStatus::Working;
            entry.busy = true;
            entry.active_prompt_count = entry.active_prompt_count.max(1);
            entry.unread_idle_output = false;
            entry.waiting = false;
            entry.prompt_status = crate::runtime::projection::AgentPromptRuntimeStatus::Dispatching;
            entry.active_turn = Some(crate::runtime::projection::AgentActiveTurnProjection {
                prompt_id: source_prompt_id
                    .unwrap_or_else(|| format!("mcp-continuation:{agent_id}")),
                provider_run_id: None,
                source_attachment_id: None,
                prompt_origin: None,
                external_provider: None,
                external_provider_session_id: None,
                external_provider_turn_id: None,
                status: crate::runtime::projection::AgentPromptRuntimeStatus::Dispatching,
                phase: crate::runtime::projection::AgentTurnRuntimePhase::Accepted,
                started_at_ms: Some(started_at_ms),
            });
            entry.liveness.last_activity_at_ms = Some(now_ms.max(started_at_ms));
            entry.liveness.waiting_on = Some(crate::runtime::projection::AgentWaitingOn {
                kind: crate::runtime::projection::AgentWaitKind::Provider,
                detail: "Continuing".to_string(),
                resource: None,
                since_ms: started_at_ms,
                due_at_ms: None,
            });
            entry.liveness.stalled = false;
        }
    }

    pub fn agent_activity_for_session(
        &self,
        session: &crate::session::RuntimeSession,
    ) -> BTreeMap<String, crate::runtime::projection::AgentRuntimeActivity> {
        self.agent_activity_for_session_with_unread(session, None)
    }

    pub fn public_turn_failure(
        &self,
        room: &str,
        event: &crate::history::HistoryEvent,
    ) -> Option<crate::provider::TurnOutcome> {
        if !super::public_history::is_public_history_event(event) {
            return None;
        }
        let value = event
            .metadata
            .get(crate::history::TURN_OUTCOME_METADATA_KEY)?;
        let mut outcome: crate::provider::TurnOutcome =
            serde_json::from_value(value.clone()).ok()?;
        if !outcome.is_error() {
            return None;
        }
        outcome.reason = self
            .owned
            .room_secret_observations
            .scrub_text_or_withhold(room, &outcome.reason);
        Some(outcome)
    }

    pub fn agent_inspection_status(
        &self,
        agent: &crate::agent::AgentInstance,
        activity: Option<&crate::runtime::projection::AgentRuntimeActivity>,
        deadline: Option<&crate::local::AgentDeadline>,
    ) -> Result<(&'static str, Option<AgentInspectionFailure>), DaemonError> {
        if deadline.is_some_and(|deadline| deadline.stopped_at_ms.is_some()) {
            return Ok(("ended (deadline)", None));
        }
        if self.is_leased_agent_unreachable(agent) {
            return Ok(("unreachable", None));
        }

        let state = crate::runtime::projection::agent_state_label(agent, activity);
        if state == "working" || activity.is_some_and(|activity| activity.busy) {
            return Ok((state, None));
        }

        // Read the settlement for both the live and restarted kernel so inspection
        // uses the original timestamp even if a later Git observation was merged in.
        let failure = self
            .owned
            .operational_history_store
            .load_latest_agent_settlement_event(agent.session_id(), agent.id())?
            .and_then(|event| {
                let outcome = self.public_turn_failure(agent.session_id(), &event)?;
                let finished_at_ms = event
                    .metadata
                    .get(crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY)?
                    .as_u64()?;
                Some(AgentInspectionFailure {
                    prompt_id: event.prompt_id,
                    outcome,
                    finished_at_ms,
                })
            })
            .filter(|failure| {
                !(agent.usage_limit_auto_resuming()
                    && failure.outcome.kind == crate::provider::TurnOutcomeKind::UsageLimit)
            });
        Ok((if failure.is_some() { "error" } else { state }, failure))
    }

    pub fn active_turn_snapshot(&self) -> BTreeMap<String, ActiveTurnState> {
        self.owned.active_turns.snapshot()
    }

    pub fn agent_activity_for_session_with_unread(
        &self,
        session: &crate::session::RuntimeSession,
        unread_for_user_id: Option<&str>,
    ) -> BTreeMap<String, crate::runtime::projection::AgentRuntimeActivity> {
        self.agent_activity_for_session_at(
            session,
            unread_for_user_id,
            crate::session::unix_epoch_ms(),
        )
    }

    pub fn agent_activity_for_session_at(
        &self,
        session: &crate::session::RuntimeSession,
        unread_for_user_id: Option<&str>,
        now_ms: u64,
    ) -> BTreeMap<String, crate::runtime::projection::AgentRuntimeActivity> {
        let processes = self.session_processes(session.id());
        self.agent_activity_projected(session, unread_for_user_id, now_ms, &processes, false)
            .expect("blocking projection never fails on process contention")
    }

    /// What the agent tree reads of a Room's agents using an already-read process snapshot.
    /// Returns `None` if `nonblocking_processes` is true and the process registry or observation
    /// lock is contended so wake-scheduler tree publication skips instead of blocking.
    pub fn agent_activity_for_tree_with_processes(
        &self,
        session: &crate::session::RuntimeSession,
        processes: &[crate::runtime::process_resources::SessionProcess],
        nonblocking_processes: bool,
    ) -> Option<BTreeMap<String, crate::runtime::projection::AgentRuntimeActivity>> {
        self.agent_activity_projected(
            session,
            None,
            crate::session::unix_epoch_ms(),
            processes,
            nonblocking_processes,
        )
    }

    /// What the agent tree reads of a Room's agents, including held/paused commands from the
    /// process registry and queued jobs. The wake scheduler passes `nonblocking_processes = true`
    /// so tree publication never waits on the process registry, provider store, or terminal locks;
    /// returns `None` on contention so the caller skips publication.
    pub fn agent_activity_for_tree(
        &self,
        session: &crate::session::RuntimeSession,
        nonblocking_processes: bool,
    ) -> Option<BTreeMap<String, crate::runtime::projection::AgentRuntimeActivity>> {
        let processes = if nonblocking_processes {
            self.session_processes_nonblocking(session.id())?
        } else {
            self.session_processes(session.id())
        };
        self.agent_activity_for_tree_with_processes(session, &processes, nonblocking_processes)
    }

    fn agent_activity_projected(
        &self,
        session: &crate::session::RuntimeSession,
        unread_for_user_id: Option<&str>,
        now_ms: u64,
        processes: &[crate::runtime::process_resources::SessionProcess],
        nonblocking_processes: bool,
    ) -> Option<BTreeMap<String, crate::runtime::projection::AgentRuntimeActivity>> {
        let prompt_activity = self.owned.prompt_activity.read();
        let active_turns = self.owned.active_turns.snapshot();
        let mut activity = crate::runtime::projection::agent_activity_for_session_projection(
            session,
            // The provider store moves a run's output clock; the projection holds a
            // copy as of its last publish, which is read only while a launch holds
            // the store.
            |agent_id| {
                self.owned
                    .provider_store
                    .try_get_agent_run_for_projection(session.id(), agent_id)
                    .or_else(|| {
                        self.owned
                            .provider_run_projection
                            .get_for_agent(session.id(), agent_id)
                    })
            },
            &prompt_activity,
            &active_turns,
            now_ms,
            unread_for_user_id,
            |agent_id| {
                self.owned
                    .completed_git_turn_snapshots
                    .latest_projection_for_agent(session.id(), agent_id)
            },
        );
        // Durable liveness reads must not hold up provider output or settlement.
        drop(prompt_activity);
        // An in-flight Chariox runtime MCP tool call or a live non-harness child command
        // started during this turn is active tool work even if the provider did not emit an
        // open ProviderTool chunk (or a hot reload cleared in-memory tool snapshots).
        for (agent_id, entry) in activity.iter_mut() {
            if entry.status != crate::runtime::projection::AgentRuntimeStatus::Working {
                continue;
            }
            let waits_on_provider = entry.liveness.waiting_on.as_ref().is_none_or(|wait| {
                wait.kind == crate::runtime::projection::AgentWaitKind::Provider
            });
            if !waits_on_provider {
                continue;
            }
            let run_id = entry
                .active_turn
                .as_ref()
                .and_then(|turn| turn.provider_run_id.clone())
                .or_else(|| {
                    self.owned
                        .provider_store
                        .try_get_agent_run_for_projection(session.id(), agent_id)
                        .or_else(|| {
                            self.owned
                                .provider_run_projection
                                .get_for_agent(session.id(), agent_id)
                        })
                        .map(|run| run.id().to_owned())
                });
            let Some(run_id) = run_id else {
                // On a cold restart, durable `Running` prompts are restored without a live
                // provider run (`cleared_active_provider_run: true`), losing the pre-restart
                // in-memory `last_output_at_ms`. Until restart recovery launches a provider run,
                // pre-boot `PromptQueueItem::updated_at_ms` cannot prove provider silence in this
                // kernel life; floor the provider wait clock at kernel boot.
                entry
                    .liveness
                    .floor_provider_wait(self.owned.agent_wakes.started_at_ms, now_ms);
                continue;
            };
            let turn_started_at_ms = entry
                .active_turn
                .as_ref()
                .and_then(|turn| turn.started_at_ms);
            let active_work = match self.owned.runtime_tool_call_activity.running_tool(&run_id) {
                Some(tool) => Some(tool),
                None if nonblocking_processes => {
                    crate::runtime::process_resources::try_running_command_for_key(
                        &run_id,
                        turn_started_at_ms,
                        now_ms,
                    )?
                }
                None => crate::runtime::process_resources::running_command_for_key(
                    &run_id,
                    turn_started_at_ms,
                    now_ms,
                ),
            };
            if let Some((detail, since_ms)) = active_work {
                entry.liveness.waiting_on = Some(crate::runtime::projection::AgentWaitingOn {
                    kind: crate::runtime::projection::AgentWaitKind::Tool,
                    detail,
                    resource: None,
                    since_ms,
                    due_at_ms: None,
                });
                entry.liveness.stalled = false;
            }
        }
        self.owned
            .session_projection
            .project_external_observed_activity(session.id(), &mut activity);
        self.project_mcp_continuation_activity(session.id(), &mut activity, now_ms);
        crate::runtime::projection::annotate_waits(
            &mut activity,
            processes,
            &crate::runtime::projection::YieldedSources::of_room(
                &self.owned.durable_state_store,
                session.id(),
                &self.owned.agent_store.get_session_sub_agents(session.id()),
            ),
            &crate::runtime::projection::SourceLabels::of_session(session)
                .with_agents(&self.owned.agent_store.list_agents())
                .with_kernel_names(
                    self.owned
                        .notification_inventory_projection
                        .kernel_display_names(),
                ),
        );
        // Row 3051: when an idle agent holds an active handed-over provider repeating schedule,
        // project it as Waiting on a Timer so clients show Waiting instead of bare Idle.
        let handed_over_ids = session.handed_over_schedule_trigger_ids();
        if !handed_over_ids.is_empty() {
            for (agent_id, entry) in activity.iter_mut() {
                if entry.status == crate::runtime::projection::AgentRuntimeStatus::Working {
                    continue;
                }
                let next_trigger = session
                    .agent_triggers()
                    .iter()
                    .filter(|trigger| {
                        trigger.agent_id() == agent_id
                            && trigger.enabled()
                            && !trigger.done()
                            && handed_over_ids.contains(trigger.id())
                    })
                    .min_by_key(|trigger| trigger.next_run_at_ms());
                if let Some(trigger) = next_trigger {
                    entry.waiting = true;
                    if entry.liveness.waiting_on.is_none() {
                        let one_line = trigger
                            .prompt()
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" ");
                        let detail = if one_line.is_empty() {
                            "scheduled timer".to_string()
                        } else {
                            one_line.chars().take(160).collect()
                        };
                        entry.liveness.stalled = false;
                        entry.liveness.waiting_on =
                            Some(crate::runtime::projection::AgentWaitingOn {
                                kind: crate::runtime::projection::AgentWaitKind::Timer,
                                detail,
                                resource: None,
                                since_ms: trigger.created_at_ms(),
                                due_at_ms: Some(trigger.next_run_at_ms()),
                            });
                    }
                }
            }
        }
        crate::runtime::projection::annotate_worker_waits(
            &mut activity,
            &self.owned.agent_run_waiters.awaited(),
        );
        crate::runtime::projection::annotate_cards(
            &mut activity,
            session,
            &self.owned.cards_agents_hold([session]),
        );
        if let Err(error) = crate::runtime::projection::annotate_deadline_ends(
            &mut activity,
            &self.owned.durable_state_store,
            session.id(),
        ) {
            tracing::warn!(%error, session_id = session.id(), "could not project stopped agent deadlines");
        }
        Some(activity)
    }

    pub async fn config_snapshot(&self) -> crate::config::DaemonConfig {
        self.owned.config_projection.snapshot()
    }

    pub fn list_agents(&self) -> Vec<crate::agent::AgentInstance> {
        self.owned.agent_store.list_agents()
    }

    pub fn session_agent_snapshot(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<(crate::session::RuntimeSession, crate::agent::AgentInstance), DaemonError> {
        let session = self
            .owned
            .session_snapshot_without_projection_update(session_id)?;
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        Ok((session, agent))
    }

    pub fn session_agents(&self, session_id: &str) -> Vec<crate::agent::AgentInstance> {
        self.owned.agent_store.get_session_agents(session_id)
    }

    pub fn agent_for_parent(&self, id: &str) -> Result<crate::agent::AgentInstance, DaemonError> {
        self.owned.agent_store.get_agent(id)
    }

    pub fn parent_execution_limit(
        &self,
        room: &crate::session::RuntimeSession,
        parent: &crate::agent::AgentInstance,
    ) -> Result<crate::session::EffectiveAgentExecutionConfig, DaemonError> {
        if parent.session_id() == room.id() {
            Ok(self.owned.agent_store.effective_execution_config(
                room,
                parent,
                &self.owned.session_store,
            ))
        } else {
            let parent_room = self.owned.session_store.get_session(parent.session_id())?;
            Ok(self.owned.agent_store.effective_execution_config(
                &parent_room,
                parent,
                &self.owned.session_store,
            ))
        }
    }

    pub fn client_attachment_for_session(
        &self,
        client_id: &str,
        session_id: &str,
    ) -> Option<crate::attachment::RuntimeAttachment> {
        self.owned
            .attachment_store
            .list_client_attachments(client_id)
            .into_iter()
            .find(|attachment| attachment.session_id() == session_id)
    }

    pub fn append_metaagent_command_audit_event(
        &self,
        metaagent_id: &str,
        payload: serde_json::Value,
    ) -> Result<(), DaemonError> {
        self.owned.durable_state_store.append_event(
            "metaagent.command.executed",
            Some(metaagent_id.to_string()),
            payload,
        )?;
        Ok(())
    }

    pub async fn workspace_live_sync_health_snapshot(
        &self,
    ) -> crate::runtime::projection::WorkspaceLiveSyncHealthSnapshot {
        let reservations = self
            .owned
            .workspace_live_sync_coordinator
            .lock()
            .await
            .active_reservation_snapshots();
        let active_reservation_artifacts = reservations
            .iter()
            .map(|reservation| reservation.artifact_id.clone())
            .collect::<BTreeSet<_>>()
            .len();
        crate::runtime::projection::WorkspaceLiveSyncHealthSnapshot {
            active_reservations: reservations.len(),
            active_reservation_artifacts,
            managed_mode:
                crate::runtime::projection::WorkspaceLiveSyncManagedModeHealthSnapshot::current(),
            workspace_identity: self.owned.workspace_identity_monitor.health_snapshot(),
            external_changes: self
                .owned
                .workspace_live_sync_external_changes
                .health_snapshot(),
        }
    }
}

fn prompt_matches_active_turn_id(
    prompt: &crate::session::PromptQueueItem,
    prompt_id: &str,
) -> bool {
    prompt.id() == prompt_id || prompt.pending_prompt_id() == Some(prompt_id)
}
