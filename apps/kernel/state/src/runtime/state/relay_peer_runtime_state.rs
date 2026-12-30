use crate::app::RemoteLeaseRuntime;
use crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptPhase;
use crate::execution_lease::{ExecutionLease, LeasedAgent, RemoteWorkflowTurnContext};
use crate::provider::{AgentExecutionMode, AgentPermissionLevel};
use crate::skill::CharioxSkillPackage;
use crate::transport::relay_peer::{
    LeasedPromptRejection, RelayPeerEvent, RelayPromptAttachment, RemoteGitObservation,
    RemoteGitTurnContext, RemoteMcpAvailability, RemoteMcpCheckContext, RemoteSkillMaterialization,
    RemoteSkillSyncContext, RequiredRemoteMcp,
};

use super::*;

#[cfg(test)]
#[path = "relay_peer_runtime_state/provider_account_tests.rs"]
pub mod remote_provider_account_tests;

/// Lets a test replace the worker's program inside the admission of a leased prompt. The cut
/// admission fails without another durable write, as in a process that is gone.
#[cfg(any(test, feature = "test-support"))]
pub mod admission_cut {
    use crate::error::DaemonError;
    use tokio::sync::oneshot;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Point {
        /// The receipt names the provider run; the worker has no prompt of its own yet.
        RunBound,
        /// The turn is started; the home has no answer yet.
        TurnStarted,
    }

    type Cut = (Point, oneshot::Sender<()>, oneshot::Receiver<()>);
    static NEXT: std::sync::Mutex<Option<Cut>> = std::sync::Mutex::new(None);

    /// Cuts the next admission at `point`: the receiver tells when it is there, the sender ends
    /// it.
    pub fn next_admission(point: Point) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (reached, is_reached) = oneshot::channel();
        let (program_gone, is_gone) = oneshot::channel();
        *NEXT.lock().unwrap() = Some((point, reached, is_gone));
        (is_reached, program_gone)
    }

    pub async fn at(point: Point) -> Result<(), DaemonError> {
        let cut = NEXT.lock().unwrap().take_if(|(next, ..)| *next == point);
        let Some((_, reached, is_gone)) = cut else {
            return Ok(());
        };
        let _ = reached.send(());
        let _ = is_gone.await;
        Err(DaemonError::LocalTransport {
            operation: "submit remote leased prompt",
            message: "the worker's program was replaced".to_string(),
        })
    }
}

/// Why an admission failed once it had a provider run. A stopping kernel starts no provider: the
/// prompt never reached one, and the provider's setup is not the reason.
pub fn failed_admission(error: &DaemonError) -> LeasedPromptRejection {
    if crate::process_spawn::closed() {
        LeasedPromptRejection::NotReceived
    } else {
        LeasedPromptRejection::from_error(error)
    }
}

/// The last turn is still finishing: the home sends the same prompt again, which a
/// rejection receipt would fence.
pub fn leased_turn_still_running(error: &DaemonError) -> bool {
    matches!(
        error,
        DaemonError::LocalTransport { operation, .. }
            if *operation == crate::transport::relay_peer::LEASED_TURN_STILL_RUNNING_OPERATION
    )
}

pub struct DrainedProjectionAcknowledgement {
    pub binding: crate::agent::RemoteAgentBinding,
    pub sequence: Option<u64>,
    pub note_stopped_completions: bool,
}

struct PostAckRemoteProjection {
    session_id: String,
    agent_id: String,
    worker_provider_run_id: String,
    worked: bool,
    background_notifications: Vec<(String, Vec<crate::provider::ProviderBackgroundNotification>)>,
    provider_auth_observation: Option<(
        String,
        String,
        crate::slice_provider_auth::SliceProviderAuthState,
    )>,
    outcome: crate::app::RemoteRuntimeProjectionOutcome,
    deferred_workflow_dispatches: Vec<crate::app::KernelRemotePromptDispatch>,
}

type DispatchDedupKey = (String, String, String);

fn dispatch_dedup_key(dispatch: &crate::app::KernelRemotePromptDispatch) -> DispatchDedupKey {
    (
        dispatch.session_id.clone(),
        dispatch.agent_id.clone(),
        dispatch.prompt_id.clone(),
    )
}

fn deduplicate_post_ack_dispatches(
    post_ack: &mut PostAckRemoteProjection,
    already_spawned: &std::collections::BTreeSet<DispatchDedupKey>,
) {
    let mut seen_workflow = already_spawned.clone();
    post_ack
        .deferred_workflow_dispatches
        .retain(|dispatch| seen_workflow.insert(dispatch_dedup_key(dispatch)));
    let mut seen_remote = already_spawned.clone();
    post_ack
        .outcome
        .remote_dispatches
        .retain(|intent| seen_remote.insert(dispatch_dedup_key(&intent.dispatch)));
}

fn merge_post_ack_dispatches(
    target: &mut PostAckRemoteProjection,
    incoming_workflow: Vec<crate::app::KernelRemotePromptDispatch>,
    incoming_remote: Vec<crate::app::KernelRemotePromptDispatchIntent>,
    already_spawned: &std::collections::BTreeSet<DispatchDedupKey>,
) {
    let mut seen_workflow: std::collections::BTreeSet<DispatchDedupKey> = target
        .deferred_workflow_dispatches
        .iter()
        .map(dispatch_dedup_key)
        .chain(already_spawned.iter().cloned())
        .collect();
    for dispatch in incoming_workflow {
        if seen_workflow.insert(dispatch_dedup_key(&dispatch)) {
            target.deferred_workflow_dispatches.push(dispatch);
        }
    }
    let mut seen_remote: std::collections::BTreeSet<DispatchDedupKey> = target
        .outcome
        .remote_dispatches
        .iter()
        .map(|intent| dispatch_dedup_key(&intent.dispatch))
        .chain(already_spawned.iter().cloned())
        .collect();
    for intent in incoming_remote {
        if seen_remote.insert(dispatch_dedup_key(&intent.dispatch)) {
            target.outcome.remote_dispatches.push(intent);
        }
    }
}

fn merge_post_ack_projection(
    slot: &mut Option<PostAckRemoteProjection>,
    mut incoming: PostAckRemoteProjection,
    already_spawned: &std::collections::BTreeSet<DispatchDedupKey>,
) {
    deduplicate_post_ack_dispatches(&mut incoming, already_spawned);
    match slot {
        None => {
            *slot = Some(incoming);
        }
        Some(existing) => {
            // Never overwrite an earlier accepted post_ack with a later unaccepted or empty one;
            // only upgrade unaccepted -> accepted while keeping all unique dispatches.
            if !existing.outcome.accepted && incoming.outcome.accepted {
                let existing_workflow = std::mem::take(&mut existing.deferred_workflow_dispatches);
                let existing_remote = std::mem::take(&mut existing.outcome.remote_dispatches);
                *existing = incoming;
                merge_post_ack_dispatches(
                    existing,
                    existing_workflow,
                    existing_remote,
                    already_spawned,
                );
            } else {
                merge_post_ack_dispatches(
                    existing,
                    incoming.deferred_workflow_dispatches,
                    incoming.outcome.remote_dispatches,
                    already_spawned,
                );
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum RemoteProjectionRetryKey {
    Sequenced { agent_id: String, sequence: u64 },
    Unsequenced { agent_id: String, nonce: u64 },
}

#[derive(Clone)]
struct PendingStopCompletionCheck {
    execution_lease_id: String,
    worker_provider_run_id: String,
    completions: Vec<crate::transport::relay_peer::RelayProjectedCompletion>,
}

struct PendingRemoteProjectionRetry {
    session_id: String,
    agent_id: String,
    already_noted_stopped: bool,
    stop_checks: Vec<PendingStopCompletionCheck>,
    ack_target: Option<(crate::agent::RemoteAgentBinding, u64)>,
    post_ack: Option<PostAckRemoteProjection>,
    spawned_dispatches: std::collections::BTreeSet<DispatchDedupKey>,
}

#[derive(Default)]
pub struct RemoteProjectionAckRetryStore {
    entries: std::sync::Mutex<
        std::collections::BTreeMap<RemoteProjectionRetryKey, PendingRemoteProjectionRetry>,
    >,
    next_unsequenced_nonce: std::sync::atomic::AtomicU64,
}

impl RemoteProjectionAckRetryStore {
    pub fn len(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn contains_sequenced(&self, agent_id: &str, sequence: u64) -> bool {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(&RemoteProjectionRetryKey::Sequenced {
                agent_id: agent_id.to_string(),
                sequence,
            })
    }

    fn enqueue_or_merge(
        &self,
        mut incoming: PendingRemoteProjectionRetry,
    ) -> Option<RemoteProjectionRetryKey> {
        let key = match incoming.ack_target.as_ref() {
            Some((_, sequence)) => RemoteProjectionRetryKey::Sequenced {
                agent_id: incoming.agent_id.clone(),
                sequence: *sequence,
            },
            None => RemoteProjectionRetryKey::Unsequenced {
                agent_id: incoming.agent_id.clone(),
                nonce: self
                    .next_unsequenced_nonce
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            },
        };
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = entries.get_mut(&key) {
            existing.already_noted_stopped |= incoming.already_noted_stopped;
            if !existing.already_noted_stopped {
                existing.stop_checks.extend(incoming.stop_checks);
            } else {
                existing.stop_checks.clear();
            }
            if existing.ack_target.is_none() {
                existing.ack_target = incoming.ack_target;
            }
            if let Some(post_ack) = incoming.post_ack {
                merge_post_ack_projection(
                    &mut existing.post_ack,
                    post_ack,
                    &existing.spawned_dispatches,
                );
            }
            return None;
        }
        if let Some(post_ack) = incoming.post_ack.as_mut() {
            deduplicate_post_ack_dispatches(post_ack, &incoming.spawned_dispatches);
        }
        entries.insert(key.clone(), incoming);
        Some(key)
    }

    fn remove(&self, key: &RemoteProjectionRetryKey) {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(key);
    }

    /// Atomically checks under the single map lock whether any newly merged work arrived while
    /// post-ack ran; removes the entry only when empty so no redelivery can slip in between.
    fn finish_or_keep_for_merged_work(&self, key: &RemoteProjectionRetryKey) -> bool {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let has_more = entries
            .get(key)
            .is_some_and(|entry| entry.post_ack.is_some() || !entry.stop_checks.is_empty());
        if has_more {
            return false;
        }
        entries.remove(key);
        true
    }
}

impl KernelRuntimeState {
    pub async fn update_relay_leased_prompt_admission_receipt(
        &self,
        leased_agent_id: &str,
        home_prompt_id: &str,
        phase: WorkerPromptReceiptPhase,
        worker_provider_run_id: Option<String>,
    ) -> Result<(), DaemonError> {
        let leased_agent_id = leased_agent_id.to_string();
        let home_prompt_id = home_prompt_id.to_string();
        self.with_app_side_effect(move |app| {
            let mut runtime = RemoteLeaseRuntime::new(app);
            runtime.begin_leased_prompt_receipt(&leased_agent_id, &home_prompt_id)?;
            runtime.update_leased_prompt_receipt(
                &leased_agent_id,
                &home_prompt_id,
                phase,
                worker_provider_run_id.as_deref(),
            )
        })
        .await
    }

    /// Ends an admission that failed before it had a provider run, and returns what the home is
    /// told. A stopping kernel only makes the prompt wait: nothing of it ran, and the home sends
    /// it again to the next program, in its place before the messages behind it.
    pub async fn refuse_leased_prompt_before_its_run(
        &self,
        leased_agent_id: &str,
        home_prompt_id: Option<&str>,
        error: DaemonError,
    ) -> Result<DaemonError, DaemonError> {
        let Some(home_prompt_id) = home_prompt_id else {
            return Ok(error);
        };
        let (phase, answer) = if crate::process_spawn::closed() {
            let machine = self.machine_name();
            (
                WorkerPromptReceiptPhase::WaitingForMemory,
                super::provider_turn_admission::provider_memory_wait_error(format!(
                    "Waiting for {}",
                    machine.as_deref().unwrap_or("the other machine")
                )),
            )
        } else {
            (
                WorkerPromptReceiptPhase::Rejected(LeasedPromptRejection::from_error(&error)),
                error,
            )
        };
        self.update_relay_leased_prompt_admission_receipt(
            leased_agent_id,
            home_prompt_id,
            phase,
            None,
        )
        .await?;
        Ok(answer)
    }

    /// The computer's name now, read without the app lock: a heartbeat must not wait behind work that holds it.
    pub fn machine_name(&self) -> Option<String> {
        self.owned.config_projection.snapshot().machine_name()
    }

    /// Read from the stores themselves, never under the app lock: the relay connector asks at
    /// connect and at every refresh, and must neither wait for app work nor make it wait.
    pub fn relay_registration(&self) -> chariox_relay::protocol::DaemonRegistration {
        self.owned.relay_registration.registration()
    }

    pub async fn remote_native_interaction_context(
        &self,
        session_id: &str,
        agent_id: &str,
        origin: &crate::session::NativeInteractionOrigin,
    ) -> Result<
        Option<(
            crate::config::DaemonConfig,
            String,
            crate::transport::relay_peer::RemoteNativeInteractionContext,
        )>,
        DaemonError,
    > {
        let session_id = session_id.to_string();
        let agent_id = agent_id.to_string();
        let origin = origin.clone();
        self.with_app_side_effect(move |app| {
            // Freeze the home identity only while the backing prompt still matches
            // the producer's identity. Never map a delayed request onto a new turn.
            if let crate::session::NativeInteractionOrigin::Prompt { prompt_id, .. } = &origin {
                if app
                    .prompt_owner_active_prompt_for_agent(&session_id, &agent_id)?
                    .is_none_or(|prompt| prompt.id() != prompt_id)
                {
                    return Ok(None);
                }
            }
            if let crate::session::NativeInteractionOrigin::NativeTurn { native_turn_id, .. } =
                &origin
            {
                if app
                    .active_turns
                    .get(origin.provider_run_id())
                    .is_none_or(|turn| {
                        turn.prompt_id != *native_turn_id
                            && turn
                                .external_observed_id
                                .as_ref()
                                .is_none_or(|id| id.provider_turn_id != *native_turn_id)
                    })
                {
                    return Ok(None);
                }
            }
            if let crate::session::NativeInteractionOrigin::NativeTurn { .. } = &origin {
                if let Some(turn) = app.active_turns.get(origin.provider_run_id()) {
                    if app
                        .prompt_owner_active_prompt_for_agent(&session_id, &agent_id)?
                        .is_some_and(|prompt| prompt.id() != turn.prompt_id)
                    {
                        return Ok(None);
                    }
                }
            }
            let target = RemoteLeaseRuntime::new(app).native_interaction_context_for_backing_agent(
                &session_id,
                &agent_id,
                origin.provider_run_id(),
            );
            Ok::<_, DaemonError>(
                target.map(|(daemon_id, context)| (app.config().clone(), daemon_id, context)),
            )
        })
        .await
    }

    pub async fn create_relay_execution_lease(
        &self,
        home_kernel_id: &str,
        home_session_id: &str,
        home_agent_id: &str,
        home_agent_metaagent: bool,
        owner_user_id: &str,
    ) -> Result<ExecutionLease, DaemonError> {
        let home_kernel_id = home_kernel_id.to_string();
        let home_session_id = home_session_id.to_string();
        let home_agent_id = home_agent_id.to_string();
        let owner_user_id = owner_user_id.to_string();
        self.with_app_side_effect(move |app| {
            RemoteLeaseRuntime::new(app).create_execution_lease(
                &home_kernel_id,
                &home_session_id,
                &home_agent_id,
                home_agent_metaagent,
                &owner_user_id,
            )
        })
        .await
    }

    pub async fn create_bound_relay_execution_lease(
        &self,
        home_kernel_id: &str,
        home_session_id: &str,
        home_agent_id: &str,
        home_agent_metaagent: bool,
        owner_user_id: &str,
        caller: crate::app::LeaseCallerBinding,
    ) -> Result<ExecutionLease, DaemonError> {
        let home_kernel_id = home_kernel_id.to_string();
        let home_session_id = home_session_id.to_string();
        let home_agent_id = home_agent_id.to_string();
        let owner_user_id = owner_user_id.to_string();
        self.with_app_side_effect(move |app| {
            RemoteLeaseRuntime::new(app).create_bound_execution_lease(
                &home_kernel_id,
                &home_session_id,
                &home_agent_id,
                home_agent_metaagent,
                &owner_user_id,
                caller,
            )
        })
        .await
    }

    pub async fn authorize_relay_execution_lease_caller(
        &self,
        lease_id: &str,
        caller: crate::app::LeaseCallerBinding,
    ) -> Result<(), DaemonError> {
        let lease_id = lease_id.to_string();
        self.with_app_side_effect(move |app| {
            RemoteLeaseRuntime::new(app).stage_execution_lease_caller(&lease_id, caller)
        })
        .await
    }

    pub async fn authorize_relay_leased_agent_caller(
        &self,
        leased_agent_id: &str,
        caller: crate::app::LeaseCallerBinding,
    ) -> Result<(), DaemonError> {
        let leased_agent_id = leased_agent_id.to_string();
        self.with_app_side_effect(move |app| {
            RemoteLeaseRuntime::new(app).stage_leased_agent_caller(&leased_agent_id, caller)
        })
        .await
    }

    pub async fn destroy_relay_execution_lease(&self, lease_id: &str) -> Result<(), DaemonError> {
        let lease_id = lease_id.to_string();
        let consumed = lease_id.clone();
        let result = self
            .with_app_side_effect(move |app| {
                let mut runtime = RemoteLeaseRuntime::new(app);
                runtime.consume_execution_lease_authorization(&consumed)?;
                runtime.destroy_execution_lease(&consumed)
            })
            .await;
        match result {
            // The phased cleanup resumes where it stopped; only the reap was pending.
            Err(error) if crate::pty::cleanup_retained_for_retry(&error) => {
                self.retry_process_retirement(move |app| {
                    RemoteLeaseRuntime::new(app).destroy_execution_lease(&lease_id)
                })
                .await
            }
            result => result,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_relay_leased_agent(
        &self,
        lease_id: &str,
        provider: &str,
        account_profile: &str,
        model: Option<String>,
        effort: Option<String>,
        service_tier: Option<String>,
        service_tier_inherited: Option<bool>,
        execution_mode: Option<AgentExecutionMode>,
        permission_level: Option<AgentPermissionLevel>,
        workspace_live_sync_mode: Option<crate::config::WorkspaceLiveSyncMode>,
        worktree_id: Option<String>,
        worktree_placement: Option<crate::agent::GitWorktreePlacement>,
    ) -> Result<LeasedAgent, DaemonError> {
        let lease_id = lease_id.to_string();
        let provider = provider.to_string();
        let account_profile = account_profile.to_string();
        // The worker runs the agent, so the model is chosen from the worker's own catalog: home's
        // catalog can lack the provider or list other models.
        let lease_owner = self
            .with_app_side_effect({
                let lease_id = lease_id.clone();
                move |app| RemoteLeaseRuntime::new(app).execution_lease_owner(&lease_id)
            })
            .await?;
        let service_tier_source =
            if service_tier.is_some() && !service_tier_inherited.unwrap_or(false) {
                super::ModelSource::Named
            } else {
                super::ModelSource::Inherited
            };
        let (model, effort, service_tier) = self
            .resolve_new_agent_selection(
                &lease_owner,
                &provider,
                Some(&account_profile),
                model,
                super::ModelSource::Named,
                effort,
                service_tier,
                service_tier_source,
            )
            .await
            .map_err(|error| {
                error.for_provider_profile_requester(
                    crate::error::provider_profile_refusal::spawn_requester(
                        None,
                        &provider,
                        Some(&account_profile),
                    ),
                )
            })?;
        self.with_app_side_effect(move |app| {
            let mut runtime = RemoteLeaseRuntime::new(app);
            // Resolve the folder first: a worker with nowhere to put it refuses before the
            // lease's one authorization is used.
            let fresh_folder = match (&worktree_id, &worktree_placement) {
                (None, None) => Some(runtime.resolve_fresh_leased_agent_folder(&lease_id)?),
                _ => None,
            };
            runtime.consume_execution_lease_authorization(&lease_id)?;
            if let Some(folder) = &fresh_folder {
                runtime.create_fresh_leased_agent_folder(folder)?;
            }
            let created = runtime.create_leased_agent_with_service_tier(
                &lease_id,
                &provider,
                &account_profile,
                model,
                effort,
                service_tier,
                execution_mode,
                permission_level,
                workspace_live_sync_mode,
                fresh_folder
                    .as_ref()
                    .map(|folder| folder.display().to_string())
                    .or(worktree_id),
                worktree_placement,
            );
            match fresh_folder {
                Some(folder) => created
                    .map(|agent| runtime.record_created_folder(agent, &folder))
                    .map_err(|error| runtime.remove_unused_fresh_folder(&folder, error)),
                None => created,
            }
        })
        .await
    }

    pub async fn destroy_relay_leased_agent(
        &self,
        leased_agent_id: &str,
    ) -> Result<(), DaemonError> {
        let leased_agent_id = leased_agent_id.to_string();
        let consumed = leased_agent_id.clone();
        let result = self
            .with_app_side_effect(move |app| {
                let mut runtime = RemoteLeaseRuntime::new(app);
                runtime.consume_leased_agent_authorization(&consumed)?;
                runtime.destroy_leased_agent(&consumed)
            })
            .await;
        match result {
            // The phased cleanup resumes where it stopped; only the reap was pending.
            Err(error) if crate::pty::cleanup_retained_for_retry(&error) => {
                self.retry_process_retirement(move |app| {
                    RemoteLeaseRuntime::new(app).destroy_leased_agent(&leased_agent_id)
                })
                .await
            }
            result => result,
        }
    }

    /// The backing agent's settings before a change that arrives while its turn runs: the worker
    /// settles that change like a local one, so the process is marked for the step-boundary swap.
    pub async fn settings_before_leased_turn_change(
        &self,
        leased_agent_id: &str,
    ) -> Result<Option<agent_settings_change::AgentSettingsView>, DaemonError> {
        let id = leased_agent_id.to_string();
        let running = self
            .with_app_side_effect(move |app| {
                RemoteLeaseRuntime::new(app).backing_agent_running_turn(&id)
            })
            .await?;
        running
            .map(|agent_id| {
                let agent = self.owned.agent_store.get_agent(&agent_id)?;
                self.owned.agent_settings_view(&agent)
            })
            .transpose()
    }

    pub fn settle_leased_turn_settings(
        &self,
        before: Option<agent_settings_change::AgentSettingsView>,
        leased_agent: &LeasedAgent,
    ) -> Result<(), DaemonError> {
        let Some(before) = before else {
            return Ok(());
        };
        let agent = self
            .owned
            .agent_store
            .get_agent(&leased_agent.backing_agent_id)?;
        self.settle_settings_change(
            &before,
            &agent,
            &agent_settings_change::SettingsContext::person(),
            true,
        )?;
        Ok(())
    }

    pub async fn update_relay_leased_agent_config(
        &self,
        leased_agent_id: &str,
        execution_mode: AgentExecutionMode,
        permission_level: AgentPermissionLevel,
    ) -> Result<LeasedAgent, DaemonError> {
        let before = self
            .settings_before_leased_turn_change(leased_agent_id)
            .await?;
        let leased_agent_id = leased_agent_id.to_string();
        let leased_agent = self
            .with_app_side_effect(move |app| {
                let mut runtime = RemoteLeaseRuntime::new(app);
                runtime.consume_leased_agent_authorization(&leased_agent_id)?;
                runtime.update_leased_agent_config(
                    &leased_agent_id,
                    execution_mode,
                    permission_level,
                )
            })
            .await?;
        self.claude_session_grants
            .forget(&leased_agent.backing_agent_id);
        self.forget_agent_grants(&leased_agent.backing_agent_id);
        self.settle_leased_turn_settings(before, &leased_agent)?;
        Ok(leased_agent)
    }

    pub async fn update_relay_leased_agent_profile(
        &self,
        leased_agent_id: &str,
        provider: String,
        account_profile: String,
        model: Option<String>,
        effort: Option<String>,
        service_tier: Option<String>,
    ) -> Result<LeasedAgent, DaemonError> {
        let _operation = self.leased_agent_operations.lock(leased_agent_id).await;
        let id = leased_agent_id.to_string();
        self.with_app_side_effect(move |app| {
            RemoteLeaseRuntime::new(app).consume_leased_agent_authorization(&id)
        })
        .await?;
        let before = self
            .settings_before_leased_turn_change(leased_agent_id)
            .await?;
        let leased_agent = self
            .apply_leased_profile_transition(
                leased_agent_id,
                crate::transport::relay_peer::RelayAgentExecutionProfile {
                    provider,
                    account_profile,
                    model,
                    effort,
                    service_tier,
                },
                before.is_some(),
                None,
            )
            .await?;
        self.settle_leased_turn_settings(before, &leased_agent)?;
        Ok(leased_agent)
    }

    pub async fn update_relay_leased_agent_meta_mode(
        &self,
        leased_agent_id: &str,
        active: bool,
    ) -> Result<LeasedAgent, DaemonError> {
        let leased_agent_id = leased_agent_id.to_string();
        self.with_app_side_effect(move |app| {
            let mut runtime = RemoteLeaseRuntime::new(app);
            runtime.consume_leased_agent_authorization(&leased_agent_id)?;
            runtime.update_leased_agent_meta_mode(&leased_agent_id, active)
        })
        .await
    }

    /// The worker owns the deadline of the agent it runs: its own tick stops the run even when
    /// the home that asked for it is offline.
    pub async fn set_relay_leased_agent_deadline(
        &self,
        leased_agent_id: &str,
        deadline_ms: Option<u64>,
    ) -> Result<(), DaemonError> {
        let _deadline_edit = self.owned.agent_deadline_edit.lock().await;
        let leased_agent_id = leased_agent_id.to_string();
        let backing = self
            .with_app_side_effect(move |app| {
                let mut runtime = RemoteLeaseRuntime::new(app);
                runtime.consume_leased_agent_authorization(&leased_agent_id)?;
                runtime.leased_agent_backing(&leased_agent_id).ok_or(
                    DaemonError::LeasedAgentNotFound {
                        leased_agent_id: leased_agent_id.clone(),
                    },
                )
            })
            .await?;
        // The worker's stop is final: neither a home's edit nor the shift of a restart revives
        // an agent that already ended here.
        if self
            .owned
            .durable_state_store
            .agent_deadline(&backing.0, &backing.1)?
            .is_some_and(|ended| ended.state == crate::local::AgentDeadlineState::Reached)
        {
            return Err(DaemonError::MachineRequest {
                code: crate::error::AGENT_DEADLINE_REACHED.into(),
                message: "the worker already ended this leased agent at its time limit; a leased agent cannot be extended after that, start a new agent".into(),
            });
        }
        self.owned.durable_state_store.agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::SetDeadline {
                room: backing.0,
                agent: backing.1,
                deadline: deadline_ms,
            },
        )?;
        Ok(())
    }

    pub async fn update_relay_leased_agent_remote_extension_manifest(
        &self,
        leased_agent_id: &str,
        remote_extension_manifest: crate::extension::RemoteExtensionManifest,
    ) -> Result<(), DaemonError> {
        let leased_agent_id = leased_agent_id.to_string();
        let operation = move |app: &mut DaemonApp| {
            let mut runtime = RemoteLeaseRuntime::new(app);
            runtime.consume_leased_agent_authorization(&leased_agent_id)?;
            runtime.update_leased_agent_remote_extension_manifest(
                &leased_agent_id,
                remote_extension_manifest,
            )?;
            let run_id = runtime.leased_agent_provider_run_id(&leased_agent_id)?;
            Ok::<_, DaemonError>(
                run_id
                    .and_then(|id| app.providers().get_run(&id).ok())
                    .filter(|run| {
                        !run.client_interface().is_chariox()
                            && !run.remote_extension_catalog_matches_launch(
                                run.remote_extension_manifest(),
                            )
                    }),
            )
        };
        let observer: Option<tokio::sync::oneshot::Sender<bool>> = None;
        #[cfg(any(test, feature = "test-support"))]
        let observer = observer.or_else(|| self.take_capability_push_lock_observer_for_test());
        let native = if let Some(observer) = observer {
            use std::future::Future;
            let mut observer = Some(observer);
            let mut lock = Box::pin(self.app.lock());
            let mut app = std::future::poll_fn(|cx| {
                let result = lock.as_mut().poll(cx);
                if let Some(observer) = observer.take() {
                    let _ = observer.send(result.is_ready());
                }
                result
            })
            .await;
            operation(&mut app)?
        } else {
            self.with_app_side_effect(operation).await?
        };
        if let Some(run) = native {
            if let Some(agent_id) = run.agent_instance_id() {
                // A manifest may be granted during its own active turn. Reuse
                // the idle queue so the metadata ACK cannot deadlock that turn.
                self.remember_pending_provider_reload(
                    run.session_id(),
                    agent_id,
                    ProviderReloadReason::RuntimeToolCatalog,
                );
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn launch_relay_leased_native_provider_run(
        &self,
        leased_agent_id: &str,
        adapter_key: &str,
        provider: &str,
        account_profile: &str,
        model: &str,
        variant: Option<String>,
        structured_endpoint: Option<String>,
        provider_session_id: Option<String>,
        required_mcps: Vec<RequiredRemoteMcp>,
        remote_extension_manifest: crate::extension::RemoteExtensionManifest,
    ) -> Result<crate::provider::RuntimeProviderRun, DaemonError> {
        let _operation = self.leased_agent_operations.lock(leased_agent_id).await;
        let leased_agent_id = leased_agent_id.to_string();
        let adapter_key = adapter_key.to_string();
        let provider = provider.to_string();
        let account_profile = account_profile.to_string();
        let model = model.to_string();
        let launch_request = self
            .with_app_side_effect(move |app| {
                let mut runtime = RemoteLeaseRuntime::new(app);
                runtime.consume_leased_agent_authorization(&leased_agent_id)?;
                runtime.prepare_leased_native_provider_launch(
                    &leased_agent_id,
                    &adapter_key,
                    &provider,
                    &account_profile,
                    &model,
                    variant,
                    structured_endpoint,
                    provider_session_id,
                    required_mcps,
                    remote_extension_manifest,
                )
            })
            .await?;
        self.launch_provider_for_remote_lease_detached(launch_request)
            .await
    }

    pub async fn send_relay_leased_native_provider_input(
        &self,
        leased_agent_id: &str,
        provider_run_id: &str,
        attachment_id: &str,
        data_base64: &str,
    ) -> Result<usize, DaemonError> {
        let leased_agent_id = leased_agent_id.to_string();
        let provider_run_id = provider_run_id.to_string();
        let attachment_id = attachment_id.to_string();
        let data_base64 = data_base64.to_string();
        self.with_app_side_effect(move |app| {
            let mut runtime = RemoteLeaseRuntime::new(app);
            runtime.consume_leased_agent_authorization(&leased_agent_id)?;
            runtime.send_leased_native_provider_input(
                &leased_agent_id,
                &provider_run_id,
                &attachment_id,
                &data_base64,
            )
        })
        .await
    }

    pub async fn resize_relay_leased_provider_terminal(
        &self,
        leased_agent_id: &str,
        provider_run_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<(), DaemonError> {
        let leased_agent_id = leased_agent_id.to_string();
        let provider_run_id = provider_run_id.to_string();
        self.with_app_side_effect(move |app| {
            let mut runtime = RemoteLeaseRuntime::new(app);
            runtime.consume_leased_agent_authorization(&leased_agent_id)?;
            runtime.resize_leased_provider_terminal(&leased_agent_id, &provider_run_id, cols, rows)
        })
        .await
    }

    pub async fn query_relay_leased_prompt_receipt(
        &self,
        leased_agent_id: &str,
        home_prompt_id: &str,
    ) -> Result<Option<crate::transport::relay_peer::LeasedPromptReceipt>, DaemonError> {
        let _operation = self.leased_agent_operations.lock(leased_agent_id).await;
        let leased_agent_id = leased_agent_id.to_string();
        let home_prompt_id = home_prompt_id.to_string();
        let provider_run_id = self
            .with_app_side_effect(|app| {
                RemoteLeaseRuntime::new(app)
                    .leased_prompt_receipt_provider_run_id(&leased_agent_id, &home_prompt_id)
            })
            .await?;
        let _provider_lane = match provider_run_id.as_deref() {
            Some(provider_run_id) => {
                Some(self.provider_runtime_lanes.acquire(provider_run_id).await)
            }
            None => None,
        };
        self.with_app_side_effect(move |app| {
            let mut runtime = RemoteLeaseRuntime::new(app);
            runtime.consume_leased_agent_authorization(&leased_agent_id)?;
            runtime.leased_prompt_receipt(&leased_agent_id, &home_prompt_id)
        })
        .await
    }

    /// The query of `query_relay_leased_prompt_receipt`, made final: a prompt the worker never
    /// received is recorded as not received, under the lock its admission takes.
    pub async fn reconcile_relay_leased_prompt_receipt(
        &self,
        leased_agent_id: &str,
        home_prompt_id: &str,
        execution_lease_id: &str,
    ) -> Result<crate::transport::relay_peer::LeasedPromptReceipt, DaemonError> {
        let _operation = self.leased_agent_operations.lock(leased_agent_id).await;
        let leased_agent_id = leased_agent_id.to_string();
        let home_prompt_id = home_prompt_id.to_string();
        let execution_lease_id = execution_lease_id.to_string();
        // A leased agent this worker no longer holds runs nothing; its answer needs no provider lane.
        let provider_run_id = match self
            .with_app_side_effect(|app| {
                RemoteLeaseRuntime::new(app)
                    .leased_prompt_receipt_provider_run_id(&leased_agent_id, &home_prompt_id)
            })
            .await
        {
            Err(DaemonError::LeasedAgentNotFound { .. }) => None,
            provider_run_id => provider_run_id?,
        };
        let _provider_lane = match provider_run_id.as_deref() {
            Some(provider_run_id) => {
                Some(self.provider_runtime_lanes.acquire(provider_run_id).await)
            }
            None => None,
        };
        self.with_app_side_effect(move |app| {
            let mut runtime = RemoteLeaseRuntime::new(app);
            runtime.consume_leased_agent_authorization(&leased_agent_id)?;
            runtime.reconcile_leased_prompt_receipt(
                &leased_agent_id,
                &home_prompt_id,
                &execution_lease_id,
            )
        })
        .await
    }

    pub async fn reconcile_relay_leased_prompt_steer_receipt(
        &self,
        leased_agent_id: &str,
        steer_id: &str,
        target_home_prompt_id: &str,
        worker_provider_run_id: &str,
        execution_lease_id: &str,
    ) -> Result<crate::transport::relay_peer::LeasedPromptReceipt, DaemonError> {
        let _operation = self.leased_agent_operations.lock(leased_agent_id).await;
        let _provider_lane = self
            .provider_runtime_lanes
            .acquire(worker_provider_run_id)
            .await;
        let leased_agent_id = leased_agent_id.to_string();
        let steer_id = steer_id.to_string();
        let target_home_prompt_id = target_home_prompt_id.to_string();
        let worker_provider_run_id = worker_provider_run_id.to_string();
        let execution_lease_id = execution_lease_id.to_string();
        self.with_app_side_effect(move |app| {
            let mut runtime = RemoteLeaseRuntime::new(app);
            runtime.consume_leased_agent_authorization(&leased_agent_id)?;
            runtime.reconcile_leased_prompt_steer_receipt(
                &leased_agent_id,
                &steer_id,
                &target_home_prompt_id,
                &worker_provider_run_id,
                &execution_lease_id,
            )
        })
        .await
    }

    /// Refuses a leased prompt past the deadline of the agent that would run it. The refusal is
    /// definite, so a prompt with a new receipt settles it as rejected.
    pub async fn ensure_leased_prompt_before_deadline(
        &self,
        leased_agent_id: &str,
        leased: &LeasedAgent,
        new_receipt_prompt: Option<&str>,
    ) -> Result<(), DaemonError> {
        let Err(error) = self
            .owned
            .ensure_agent_before_deadline(&leased.backing_session_id, &leased.backing_agent_id)
        else {
            return Ok(());
        };
        if let Some(home_prompt_id) = new_receipt_prompt {
            self.update_relay_leased_prompt_admission_receipt(
                leased_agent_id,
                home_prompt_id,
                WorkerPromptReceiptPhase::Rejected(LeasedPromptRejection::from_error(&error)),
                None,
            )
            .await?;
        }
        Err(error)
    }

    // Keep the relay request fields explicit, like the adjacent lease adapters.
    #[allow(clippy::too_many_arguments)]
    pub async fn submit_relay_leased_prompt(
        &self,
        leased_agent_id: &str,
        expected_profile: crate::transport::relay_peer::RelayAgentExecutionProfile,
        provider_resume_state: Option<crate::provider::ProviderResumeState>,
        prompt: &str,
        hidden_system_context: &str,
        attachments: Vec<RelayPromptAttachment>,
        workflow_context: Option<RemoteWorkflowTurnContext>,
        git_context: Option<RemoteGitTurnContext>,
        required_mcps: Vec<RequiredRemoteMcp>,
        remote_extension_manifest: crate::extension::RemoteExtensionManifest,
        native_skill_selections: crate::transport::relay_peer::LeasedNativeSkills,
    ) -> Result<(String, crate::session::PromptSubmissionOutcome), DaemonError> {
        let _operation = self.leased_agent_operations.lock(leased_agent_id).await;
        let leased_agent_id = leased_agent_id.to_string();
        let prompt = prompt.to_string();
        let hidden_system_context = hidden_system_context.to_string();
        let home_prompt_id = git_context
            .as_ref()
            .map(|context| context.home_prompt_id.clone())
            .filter(|prompt_id| !prompt_id.trim().is_empty());
        let begin_leased_agent_id = leased_agent_id.clone();
        let begin_home_prompt_id = home_prompt_id.clone();
        let begin_manifest = remote_extension_manifest.clone();
        let existing_receipt = self
            .with_app_side_effect(move |app| {
                let mut runtime = RemoteLeaseRuntime::new(app);
                runtime.consume_leased_agent_authorization(&begin_leased_agent_id)?;
                let Some(home_prompt_id) = begin_home_prompt_id.as_deref() else {
                    return Ok(None);
                };
                // A native provider that has not loaded the current runtime tool
                // catalog rejects before admission. Check it before a receipt
                // exists, so the home's bounded retry can resubmit this same
                // prompt after the refresh instead of meeting a rejection fence.
                if runtime.leased_prompt_receipt_recorded(&begin_leased_agent_id, home_prompt_id) {
                    return runtime
                        .begin_leased_prompt_receipt(&begin_leased_agent_id, home_prompt_id);
                }
                runtime.ensure_leased_native_runtime_catalog_loaded(
                    &begin_leased_agent_id,
                    &begin_manifest,
                )?;
                // MP-08 / MP-10 / MP-11: no prompt was admitted yet. A cold
                // credential preflight must leave this exact home id retryable.
                Ok(None)
            })
            .await;
        let existing_receipt = match existing_receipt {
            Err(
                error @ DaemonError::LocalTransport {
                    operation: "remote runtime tool catalog reload",
                    ..
                },
            ) if super::remote_prompt_worker_submission_runtime::remote_prompt_error_should_retry_transport(&error) => {
                // Prompt admission also repairs a missed manifest-sync message;
                // this only queues the same idle refresh, never the prompt.
                self.update_relay_leased_agent_remote_extension_manifest(
                    &leased_agent_id,
                    remote_extension_manifest.clone(),
                )
                .await?;
                return Err(error);
            }
            result => result?,
        };
        let replaying_receipt = existing_receipt
            .as_ref()
            .is_some_and(|receipt| receipt.receipt.phase == WorkerPromptReceiptPhase::Accepted);
        let new_receipt = home_prompt_id.is_some() && !replaying_receipt;
        if let Some(receipt) = existing_receipt.as_ref() {
            match receipt.receipt.phase {
                WorkerPromptReceiptPhase::Accepted | WorkerPromptReceiptPhase::WaitingForMemory => {
                }
                WorkerPromptReceiptPhase::Dispatching => {
                    return Err(DaemonError::LocalTransport {
                        operation: "submit remote leased prompt",
                        message: "earlier worker submission is unresolved; query its receipt before retrying"
                            .to_string(),
                    });
                }
                WorkerPromptReceiptPhase::Rejected(_) => {
                    return Err(DaemonError::LocalTransport {
                        operation: "submit remote leased prompt",
                        message: "worker rejection receipt fences this home prompt from retry"
                            .to_string(),
                    });
                }
            }
        }

        if !replaying_receipt {
            if let Some(reason) = self.owned.prompt_state_owner.provider_launch_wait() {
                if let Some(home_prompt_id) = home_prompt_id.clone() {
                    let leased_agent_id = leased_agent_id.clone();
                    self.with_app_side_effect(move |app| {
                        RemoteLeaseRuntime::new(app)
                            .wait_for_leased_prompt_memory(&leased_agent_id, &home_prompt_id)
                    })
                    .await?;
                }
                return Err(super::provider_turn_admission::provider_memory_wait_error(
                    reason,
                ));
            }
        }

        let profile_update = self
            .apply_leased_profile_transition(
                &leased_agent_id,
                expected_profile.clone(),
                false,
                provider_resume_state,
            )
            .await;
        let replay_leased_agent_id = leased_agent_id.clone();
        let replay_git_context = git_context.clone();
        let profile_home_prompt_id = home_prompt_id.clone();
        let profile_receipt_is_new = new_receipt;
        let profile_replay = self
            .with_app_side_effect(move |app| {
                let mut runtime = RemoteLeaseRuntime::new(app);
                // A prior profile acknowledgement may have been lost. Home remains
                // authoritative, including when this is a retry of an active prompt.
                if let Err(error) = profile_update {
                    // A worker that lost the account leaves the prompt open: the home
                    // hands the account over again and submits the same prompt, which
                    // a rejection receipt would fence.
                    let account_missing = matches!(
                        &error,
                        DaemonError::LocalTransport { operation, .. }
                            if *operation
                                == crate::transport::relay_peer::REMOTE_PROVIDER_ACCOUNT_MISSING_OPERATION
                    );
                    if let Some(home_prompt_id) = profile_home_prompt_id
                        .as_deref()
                        .filter(|_| {
                            profile_receipt_is_new
                                && !account_missing
                                && !leased_turn_still_running(&error)
                        })
                    {
                        // A permanent profile refusal needs a durable receipt.
                        runtime
                            .begin_leased_prompt_receipt(&replay_leased_agent_id, home_prompt_id)?;
                        runtime.update_leased_prompt_receipt(
                            &replay_leased_agent_id,
                            home_prompt_id,
                            WorkerPromptReceiptPhase::Rejected(LeasedPromptRejection::from_error(&error)),
                            None,
                        )?;
                    }
                    return Err(error);
                }
                runtime.replay_and_accept_leased_prompt(
                    &replay_leased_agent_id,
                    replay_git_context.as_ref(),
                    profile_receipt_is_new,
                )
            })
            .await?;
        if let Some(replayed) = profile_replay {
            return Ok(replayed);
        }
        if replaying_receipt {
            return Err(DaemonError::LocalTransport {
                operation: "submit remote leased prompt",
                message: "accepted worker receipt cannot replay from current live state"
                    .to_string(),
            });
        }

        let refresh_lease = leased_agent_id.clone();
        let refresh_manifest = remote_extension_manifest.clone();
        let leased_agent_for_prepare = leased_agent_id.clone();
        let prompt_for_prepare = prompt.clone();
        let context_for_prepare = home_prompt_id.clone();
        let prepared = match self
            .with_app_side_effect(move |app| {
                RemoteLeaseRuntime::new(app).prepare_leased_prompt_submission(
                    &leased_agent_for_prepare,
                    &prompt_for_prepare,
                    &hidden_system_context,
                    attachments,
                    workflow_context,
                    git_context,
                    required_mcps,
                    remote_extension_manifest,
                    native_skill_selections,
                )
            })
            .await
        {
            Ok(prepared) => prepared,
            Err(error) => {
                let error = self
                    .refuse_leased_prompt_before_its_run(
                        &leased_agent_id,
                        context_for_prepare
                            .as_deref()
                            .filter(|_| new_receipt && !leased_turn_still_running(&error)),
                        error,
                    )
                    .await?;
                if matches!(
                    &error,
                    DaemonError::LocalTransport {
                        operation: "remote runtime tool catalog reload",
                        ..
                    }
                ) && super::remote_prompt_worker_submission_runtime::remote_prompt_error_should_retry_transport(&error)
                {
                    // Prompt admission also repairs a missed manifest-sync message.
                    // The preceding preparation validated the lease and collisions;
                    // this only queues the same idle refresh, never the prompt.
                    self.update_relay_leased_agent_remote_extension_manifest(
                        &refresh_lease,
                        refresh_manifest,
                    )
                    .await?;
                }
                return Err(error);
            }
        };
        let account_lease = leased_agent_id.clone();
        if let Err(error) = self
            .with_app_side_effect(move |app| {
                RemoteLeaseRuntime::new(app).require_leased_prompt_account(&account_lease)
            })
            .await
        {
            return Err(self
                .refuse_leased_prompt_before_its_run(
                    &leased_agent_id,
                    home_prompt_id.as_deref().filter(|_| new_receipt),
                    error,
                )
                .await?);
        }
        // The worker owns the deadline: a request the home sent before it can arrive after it.
        self.ensure_leased_prompt_before_deadline(
            &leased_agent_id,
            &prepared.leased_agent,
            home_prompt_id.as_deref().filter(|_| new_receipt),
        )
        .await?;
        // Fence replay durably before any launch or prompt side effect. Permanent
        // preparation failures above also create their definitive rejection.
        if let Some(home_prompt_id) = home_prompt_id.as_deref().filter(|_| new_receipt) {
            self.update_relay_leased_prompt_admission_receipt(
                &leased_agent_id,
                home_prompt_id,
                WorkerPromptReceiptPhase::Dispatching,
                None,
            )
            .await?;
        }
        let provider_run_id = match &prepared.provider_run {
            crate::app::PreparedLeasedProviderRun::Ready(provider_run_id) => {
                provider_run_id.clone()
            }
            crate::app::PreparedLeasedProviderRun::LaunchRequired(request) => {
                match self
                    .launch_provider_for_remote_lease_detached(request.clone())
                    .await
                {
                    Ok(run) => run.id().to_string(),
                    Err(error) => {
                        return Err(self
                            .refuse_leased_prompt_before_its_run(
                                &leased_agent_id,
                                home_prompt_id.as_deref().filter(|_| new_receipt),
                                error,
                            )
                            .await?);
                    }
                }
            }
        };
        // The launch took time: the deadline may have passed since the check above.
        self.ensure_leased_prompt_before_deadline(
            &leased_agent_id,
            &prepared.leased_agent,
            home_prompt_id.as_deref().filter(|_| new_receipt),
        )
        .await?;
        if let Some(home_prompt_id) = home_prompt_id.as_deref().filter(|_| new_receipt) {
            self.update_relay_leased_prompt_admission_receipt(
                &leased_agent_id,
                home_prompt_id,
                WorkerPromptReceiptPhase::Dispatching,
                Some(provider_run_id.clone()),
            )
            .await?;
        }
        #[cfg(any(test, feature = "test-support"))]
        admission_cut::at(admission_cut::Point::RunBound).await?;
        let finish_leased_agent_id = leased_agent_id.clone();
        let finish_home_prompt_id = home_prompt_id.clone();
        let outcome = self
            .with_app_side_effect(move |app| {
                let backing_session_id = prepared.leased_agent.backing_session_id.clone();
                let backing_agent_id = prepared.leased_agent.backing_agent_id.clone();
                let finished = RemoteLeaseRuntime::new(app)
                    .finish_prepared_leased_prompt_submission_holding_dispatch(
                        prepared,
                        provider_run_id,
                    );
                // A failed admission that left no backing prompt cannot run.
                // Only that exact outcome may settle the receipt as rejected.
                let left_no_prompt = finished.is_err()
                    && app
                        .prompt_owner_active_prompt_for_agent(
                            &backing_session_id,
                            &backing_agent_id,
                        )
                        .is_ok_and(|active| active.is_none())
                    && app
                        .prompt_owner_peek_next_queued_prompt(
                            &backing_session_id,
                            &backing_agent_id,
                        )
                        .is_ok_and(|queued| queued.is_none());
                Ok((finished, left_no_prompt))
            })
            .await?;
        let (run, outcome, dispatch) = match outcome {
            (Ok(outcome), _) => outcome,
            (Err(error), left_no_prompt) => {
                if let Some(home_prompt_id) = finish_home_prompt_id
                    .as_deref()
                    .filter(|_| new_receipt && left_no_prompt)
                {
                    self.update_relay_leased_prompt_admission_receipt(
                        &finish_leased_agent_id,
                        home_prompt_id,
                        WorkerPromptReceiptPhase::Rejected(failed_admission(&error)),
                        None,
                    )
                    .await?;
                }
                return Err(error);
            }
        };
        if let Some(dispatch) = dispatch {
            if let Err(error) = self.enqueue_prompt_dispatch(&dispatch).await {
                return self
                    .fail_prompt_dispatch(dispatch, error)
                    .await
                    .map(|_| (run, outcome));
            }
        }
        #[cfg(any(test, feature = "test-support"))]
        admission_cut::at(admission_cut::Point::TurnStarted).await?;
        if let crate::session::PromptSubmissionOutcome::Queued { prompt } = &outcome {
            self.settle_leased_queue_of_started_run(&run, prompt).await;
        }
        Ok((run, outcome))
    }

    /// The admission queues a prompt for a run it saw starting. A run that became ready or failed
    /// before the prompt was in the queue has looked there already and does not look again.
    pub async fn settle_leased_queue_of_started_run(
        &self,
        provider_run_id: &str,
        prompt: &crate::session::PromptQueueItem,
    ) {
        let settled = match self.owned.provider_store.get_run(provider_run_id) {
            Ok(run) => match run.state() {
                crate::provider::ProviderRunState::Running => {
                    crate::logging::info_with_fields(
                        "daemon.provider",
                        "leased prompt was queued for a run that is ready already",
                        serde_json::json!({
                            "session_id": run.session_id(),
                            "agent_id": prompt.target_agent_id(),
                            "provider_run_id": provider_run_id,
                            "prompt_id": prompt.id(),
                        }),
                    );
                    self.spawn_idle_local_prompt_queue_promotion(
                        run.session_id(),
                        prompt.target_agent_id(),
                    )
                }
                crate::provider::ProviderRunState::Ended if run.terminal_diagnostic().is_some() => {
                    self.drop_leased_prompt_of_failed_start(&run, None).await;
                    Ok(())
                }
                // A starting run looks into the queue once it is ready.
                _ => Ok(()),
            },
            Err(error) => Err(error),
        };
        // The prompt is accepted: this cannot turn it into a refused one.
        if let Err(error) = settled {
            tracing::warn!(%error, provider_run_id, "could not look into a leased agent's queue again");
        }
    }

    pub async fn drop_leased_prompt_of_failed_start(
        &self,
        run: &crate::provider::RuntimeProviderRun,
        relaunch_error: Option<&DaemonError>,
    ) {
        // A stopping worker fails every start; its next program still has the prompt.
        if crate::process_spawn::closed() {
            return;
        }
        let dropped = self
            .with_app_side_effect(|app| {
                RemoteLeaseRuntime::new(app)
                    .drop_prompt_queued_for_failed_start(run, relaunch_error)
            })
            .await;
        if let Err(error) = dropped {
            tracing::warn!(%error, provider_run_id = run.id(), "could not drop the queued prompt of a failed start");
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn steer_relay_leased_prompt(
        &self,
        leased_agent_id: &str,
        steer_id: &str,
        target_home_prompt_id: &str,
        prompt: &str,
        hidden_system_context: &str,
        attachments: Vec<RelayPromptAttachment>,
    ) -> Result<(String, bool), DaemonError> {
        let leased_agent_id = leased_agent_id.to_string();
        let steer_id = steer_id.to_string();
        let target_home_prompt_id = target_home_prompt_id.to_string();
        let prompt = prompt.to_string();
        let hidden_system_context = hidden_system_context.to_string();
        loop {
            let provider_run_id = self
                .with_app_side_effect(|app| {
                    RemoteLeaseRuntime::new(app).leased_agent_provider_run_id(&leased_agent_id)
                })
                .await?
                .ok_or_else(|| DaemonError::NoActiveProviderRun {
                    session_id: format!("leased-agent:{leased_agent_id}"),
                })?;
            let _permit = self.provider_runtime_lanes.acquire(&provider_run_id).await;
            self.with_app_side_effect(|app| {
                RemoteLeaseRuntime::new(app).consume_leased_agent_authorization(&leased_agent_id)
            })
            .await?;
            let prepared_result = self
                .with_app_side_effect(|app| {
                    RemoteLeaseRuntime::new(app).prepare_leased_prompt_steer(
                        &leased_agent_id,
                        &steer_id,
                        &target_home_prompt_id,
                        &prompt,
                        &hidden_system_context,
                        attachments.clone(),
                    )
                })
                .await;
            let (prepared_provider_run_id, dispatch) = match prepared_result {
                Ok(prepared) => prepared,
                Err(error) => {
                    let _ = self
                        .with_app_side_effect(|app| {
                            RemoteLeaseRuntime::new(app).mark_leased_prompt_steer_rejected(
                                &leased_agent_id,
                                &steer_id,
                                &target_home_prompt_id,
                                &provider_run_id,
                            )
                        })
                        .await;
                    return Err(error);
                }
            };
            if prepared_provider_run_id != provider_run_id {
                continue;
            }
            let Some(dispatch) = dispatch else {
                return Ok((provider_run_id, true));
            };
            let reserve_result = self
                .with_app_side_effect(|app| {
                    RemoteLeaseRuntime::new(app).reserve_leased_prompt_steer(
                        &leased_agent_id,
                        &steer_id,
                        &target_home_prompt_id,
                        &prepared_provider_run_id,
                    )
                })
                .await;
            let reserved = match reserve_result {
                Ok(reserved) => reserved,
                Err(error) => {
                    let _ = self
                        .with_app_side_effect(|app| {
                            RemoteLeaseRuntime::new(app)
                                .mark_leased_prompt_steer_definitely_not_accepted(
                                    &leased_agent_id,
                                    &steer_id,
                                    &target_home_prompt_id,
                                    &prepared_provider_run_id,
                                )
                        })
                        .await;
                    return Err(error);
                }
            };
            if !reserved {
                return Ok((provider_run_id, true));
            }
            match self
                .enqueue_prompt_dispatch_with_acceptance(&dispatch)
                .await
            {
                Ok(true) => {
                    self.with_app_side_effect(|app| {
                        RemoteLeaseRuntime::new(app).mark_leased_prompt_steer_accepted(
                            &leased_agent_id,
                            &steer_id,
                            &target_home_prompt_id,
                            &prepared_provider_run_id,
                        )
                    })
                    .await?;
                }
                Ok(false) => {
                    let rejected = self
                        .with_app_side_effect(|app| {
                            RemoteLeaseRuntime::new(app)
                                .mark_leased_prompt_steer_definitely_not_accepted(
                                    &leased_agent_id,
                                    &steer_id,
                                    &target_home_prompt_id,
                                    &prepared_provider_run_id,
                                )
                        })
                        .await?;
                    if !rejected {
                        return Err(DaemonError::LocalTransport {
                            operation: "steer leased prompt",
                            message: "worker did not enqueue the steer and could not persist an exact rejection receipt"
                                .to_string(),
                        });
                    }
                    return Err(DaemonError::NoActivePrompt {
                        session_id: format!("leased-agent:{leased_agent_id}"),
                    });
                }
                Err(error @ DaemonError::ProviderPromptSteerRejected { .. }) => {
                    // The provider refused after mailbox admission: say so in the
                    // durable receipt so the home queue entry can be replayed.
                    let _ = self
                        .with_app_side_effect(|app| {
                            RemoteLeaseRuntime::new(app)
                                .mark_leased_prompt_steer_definitely_not_accepted(
                                    &leased_agent_id,
                                    &steer_id,
                                    &target_home_prompt_id,
                                    &prepared_provider_run_id,
                                )
                        })
                        .await;
                    return Err(error);
                }
                Err(error) => return Err(error),
            }
            return Ok((provider_run_id, false));
        }
    }

    pub async fn ensure_relay_remote_skill_packages(
        &self,
        context: RemoteSkillSyncContext,
        execution_lease_id: String,
        manifest: crate::skill::v2::SkillTransferManifest,
        packages: Vec<CharioxSkillPackage>,
        skill_names: Option<crate::skill::leased_names::LeasedSkillNames>,
    ) -> Result<Vec<RemoteSkillMaterialization>, DaemonError> {
        let leased_agent_id = context.leased_agent_id.clone();
        self.with_app_side_effect(move |app| {
            let mut runtime = RemoteLeaseRuntime::new(app);
            runtime.consume_leased_agent_authorization(&leased_agent_id)?;
            runtime.ensure_remote_skill_packages(
                context,
                execution_lease_id,
                manifest,
                packages,
                skill_names,
            )
        })
        .await
    }

    pub async fn ensure_relay_remote_provider_account(
        &self,
        context: crate::transport::relay_peer::RemoteProviderAccountSyncContext,
        materialization: crate::account_profile::ProviderAccountMaterialization,
    ) -> Result<crate::account_profile::ProviderAccountProfile, DaemonError> {
        // Native probes may take a full network deadline. Serialize this
        // owner's account family without holding the shared kernel app lock.
        let owner = &materialization.profile.owner_user_id;
        let provider =
            crate::provider::canonical_provider_family(&materialization.profile.provider)
                .unwrap_or(&materialization.profile.provider);
        let operation_key = format!("provider-account:{}:{owner}:{provider}", owner.len());
        let permit = self.leased_agent_operations.lock(&operation_key).await;
        let task_context = context.clone();
        let task = self
            .with_app_side_effect(|app| {
                let mut runtime = RemoteLeaseRuntime::new(app);
                runtime.consume_execution_lease_authorization(&context.execution_lease_id)?;
                runtime.prepare_remote_provider_account(task_context, owner)
            })
            .await?;
        let profile = tokio::task::spawn_blocking(move || {
            // Keep the family lane until native cleanup ends even if the
            // requesting peer disconnects and drops its awaiting future.
            let _permit = permit;
            task.run(materialization)
        })
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: crate::transport::relay_peer::ENSURE_REMOTE_PROVIDER_ACCOUNT_OPERATION,
            message: format!("provider-account provisioning task failed: {error}"),
        })??;
        // A lease may have been removed while its native utility was running.
        // The account is worker-owned; never acknowledge it for a stale lease.
        self.with_app_side_effect(|app| {
            RemoteLeaseRuntime::new(app)
                .validate_remote_provider_account_result(&context, &profile.owner_user_id)
        })
        .await?;
        Ok(profile)
    }

    pub async fn check_relay_remote_mcp_availability(
        &self,
        context: RemoteMcpCheckContext,
        required_mcps: Vec<RequiredRemoteMcp>,
    ) -> Result<Vec<RemoteMcpAvailability>, DaemonError> {
        let leased_agent_id = context.leased_agent_id.clone();
        self.with_app_side_effect(move |app| {
            let mut runtime = RemoteLeaseRuntime::new(app);
            runtime.consume_leased_agent_authorization(&leased_agent_id)?;
            runtime.check_remote_mcp_availability(context, required_mcps)
        })
        .await
    }

    pub async fn complete_relay_leased_prompt(
        &self,
        leased_agent_id: &str,
        home_prompt_id: &str,
        worker_provider_run_id: &str,
    ) -> Result<crate::session::PromptCompletion, DaemonError> {
        let leased_agent_id = leased_agent_id.to_string();
        let home_prompt_id = home_prompt_id.to_string();
        let worker_provider_run_id = worker_provider_run_id.to_string();
        self.with_app_side_effect(move |app| {
            let mut runtime = RemoteLeaseRuntime::new(app);
            runtime.consume_leased_agent_authorization(&leased_agent_id)?;
            runtime.complete_leased_prompt(
                &leased_agent_id,
                &home_prompt_id,
                &worker_provider_run_id,
            )
        })
        .await
    }

    pub async fn observe_relay_leased_git_after(
        &self,
        leased_agent_id: &str,
        provider_run_id: &str,
        require_authorization: bool,
    ) -> Result<
        (
            Vec<RemoteGitObservation>,
            Option<crate::git_observer::WorkspaceLiveSyncChange>,
        ),
        DaemonError,
    > {
        let leased_agent_id = leased_agent_id.to_string();
        let provider_run_id = provider_run_id.to_string();
        let turn = self
            .with_app_side_effect(move |app| {
                let mut runtime = RemoteLeaseRuntime::new(app);
                if require_authorization {
                    runtime.consume_leased_agent_authorization(&leased_agent_id)?;
                }
                runtime.begin_leased_git_after(&leased_agent_id, &provider_run_id)
            })
            .await?;
        let Some(turn) = turn else {
            return Ok(Default::default());
        };
        tokio::task::spawn_blocking(move || turn.observe())
            .await
            .map_err(|error| DaemonError::LocalTransport {
                operation: "observe leased git after a turn",
                message: error.to_string(),
            })
    }

    pub async fn cancel_relay_leased_prompt(
        &self,
        leased_agent_id: &str,
        home_prompt_id: &str,
        worker_provider_run_id: &str,
    ) -> Result<crate::session::PromptCancellation, DaemonError> {
        let leased_agent_id = leased_agent_id.to_string();
        let app_leased_agent_id = leased_agent_id.clone();
        let home_prompt_id = home_prompt_id.to_string();
        let worker_provider_run_id = worker_provider_run_id.to_string();
        let (cancellation, interrupted) = self
            .with_app_side_effect(move |app| {
                let mut runtime = RemoteLeaseRuntime::new(app);
                runtime.consume_leased_agent_authorization(&app_leased_agent_id)?;
                let already_stopping = runtime.leased_turn_being_stopped(&app_leased_agent_id)?;
                let cancellation = runtime.cancel_leased_prompt(
                    &app_leased_agent_id,
                    &home_prompt_id,
                    &worker_provider_run_id,
                )?;
                // The home repeats a stop until the turn is over: the first one starts the
                // supervisor.
                let interrupted = runtime
                    .leased_turn_being_stopped(&app_leased_agent_id)?
                    .filter(|_| already_stopping.is_none());
                Ok::<_, DaemonError>((cancellation, interrupted))
            })
            .await?;
        // As a local stop: a provider that ignores its interrupt, or never got it, does not hold
        // the turn.
        if let Some(interrupted) = interrupted {
            self.spawn_prompt_abort(interrupted, self.provider_runtime_lanes.clone());
        }
        self.cancel_remote_home_extension_invocations_for_leased_agent(&leased_agent_id)
            .await;
        Ok(cancellation)
    }

    pub async fn relay_leased_agent_provider_run_id(
        &self,
        leased_agent_id: &str,
    ) -> Result<Option<String>, DaemonError> {
        let leased_agent_id = leased_agent_id.to_string();
        self.with_app_side_effect(move |app| {
            RemoteLeaseRuntime::new(app).leased_agent_provider_run_id(&leased_agent_id)
        })
        .await
    }

    pub async fn relay_leased_agent_provider_termination(
        &self,
        leased_agent_id: &str,
        provider_run_id: &str,
    ) -> Result<Option<crate::provider::ProviderRunTermination>, DaemonError> {
        let leased_agent_id = leased_agent_id.to_string();
        let provider_run_id = provider_run_id.to_string();
        self.with_app_side_effect(move |app| {
            RemoteLeaseRuntime::new(app)
                .leased_agent_provider_termination(&leased_agent_id, &provider_run_id)
        })
        .await
    }

    pub async fn try_pump_relay_leased_runtime_projections(
        &self,
    ) -> Result<Option<Vec<(String, RelayPeerEvent)>>, DaemonError> {
        match self.try_with_app_side_effect(|app| {
            RemoteLeaseRuntime::new(app).pump_leased_runtime_projections()
        }) {
            Some(result) => result.map(Some),
            None => Ok(None),
        }
    }

    pub async fn drain_relay_leased_runtime_projection(
        &self,
        leased_agent_id: &str,
        provider_run_id: &str,
        pump_output: bool,
        replay_settled_completion: bool,
        require_authorization: bool,
        acknowledged_projection_sequence: u64,
    ) -> Result<Option<crate::app::DrainedLeasedProjection>, DaemonError> {
        let leased_agent_id = leased_agent_id.to_string();
        let provider_run_id = provider_run_id.to_string();
        let target_leased_id = leased_agent_id.clone();
        let target_run_id = provider_run_id.clone();
        let native_target = self
            .with_app_side_effect(move |app| {
                let mut runtime = RemoteLeaseRuntime::new(app);
                if require_authorization {
                    runtime.consume_leased_agent_authorization(&target_leased_id)?;
                }
                if pump_output {
                    runtime.leased_native_output_pump_target(&target_leased_id, &target_run_id)
                } else {
                    Ok(None)
                }
            })
            .await?;
        if let Some((session_id, recipients)) = native_target {
            if let Some(_permit) = self.provider_runtime_lanes.try_acquire(&provider_run_id) {
                if let Err(error) = Box::pin(self.pump_owned_provider_output(
                    &session_id,
                    &provider_run_id,
                    recipients,
                    false,
                ))
                .await
                {
                    crate::logging::warn_with_fields(
                        "daemon.provider_output",
                        "leased native output pump failed",
                        serde_json::json!({
                            "session_id": session_id,
                            "provider_run_id": provider_run_id,
                            "error": error.to_string(),
                        }),
                    );
                }
            }
        }
        let drained = self
            .with_app_side_effect(|app| {
                let mut runtime = RemoteLeaseRuntime::new(app);
                runtime.drain_acknowledged_leased_runtime_projection(
                    &leased_agent_id,
                    &provider_run_id,
                    pump_output,
                    replay_settled_completion,
                    acknowledged_projection_sequence,
                )
            })
            .await;
        self.owned.skill_receipts.settled(&leased_agent_id).await;
        drained
    }

    pub async fn project_relay_remote_runtime_projection(
        &self,
        authority: crate::runtime::relay_peer_authority::RemoteProjectionAuthority,
        event: crate::transport::relay_peer::RelayPeerEvent,
    ) -> Result<(), DaemonError> {
        self.apply_remote_runtime_projection(authority, event, None, None)
            .await
            .map(drop)
    }

    /// The worker keeps a drained projection until the home acknowledges it. A kernel that has
    /// begun to stop has interrupted its turns and would refuse the projection, so it leaves it
    /// with the worker for its next program instead: false when it did, and nothing is to be
    /// acknowledged.
    pub async fn project_drained_remote_runtime_projection(
        &self,
        authority: crate::runtime::relay_peer_authority::RemoteProjectionAuthority,
        event: crate::transport::relay_peer::RelayPeerEvent,
        acknowledgement: DrainedProjectionAcknowledgement,
    ) -> Result<bool, DaemonError> {
        let stopping = std::sync::Arc::clone(&self.owned.kernel_stopping);
        self.apply_remote_runtime_projection(
            authority,
            event,
            Some(stopping),
            Some(acknowledgement),
        )
        .await
    }

    pub async fn apply_remote_runtime_projection(
        &self,
        authority: crate::runtime::relay_peer_authority::RemoteProjectionAuthority,
        event: crate::transport::relay_peer::RelayPeerEvent,
        kernel_stopping: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
        acknowledgement: Option<DrainedProjectionAcknowledgement>,
    ) -> Result<bool, DaemonError> {
        let crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
            home_session_id,
            home_agent_id,
            provider_run_id: worker_provider_run_id,
            provider_run,
            output_chunks,
            completions,
            ..
        } = &event;
        let worker_provider_run_id = worker_provider_run_id.clone();
        let background_notifications = completions
            .iter()
            .filter(|completion| !completion.is_notification_end())
            .filter_map(|completion| {
                completion
                    .home_prompt_id
                    .as_ref()
                    .map(|prompt| (prompt.clone(), completion.background_notifications.clone()))
            })
            .collect::<Vec<_>>();

        let provider_auth_observation = provider_run.as_ref().and_then(|run| {
            remote_provider_auth_observation(
                run,
                output_chunks.iter().any(|chunk| {
                    chunk.kind != crate::terminal::TerminalOutputKind::ProviderTerminal
                }) || !completions.is_empty(),
            )
        });
        let session_id = home_session_id.clone();
        let agent_id = home_agent_id.clone();
        let completions_for_stopped_runs = completions.clone();
        let worked = output_chunks
            .iter()
            .any(|chunk| crate::app::is_work_of_a_turn(&chunk.kind, &chunk.bytes));
        let projection_sequence = acknowledgement.as_ref().and_then(|ack| ack.sequence);
        let outcome = self
            .with_app_side_effect_blocking(move |app| {
                // Read under the app lock the stop's cleanup takes, so the turns are still there.
                if kernel_stopping
                    .is_some_and(|stopping| stopping.load(std::sync::atomic::Ordering::SeqCst))
                {
                    return Ok(None);
                }
                let outcome = RemoteLeaseRuntime::new(app)
                    .project_remote_runtime_projection_with_sequence(
                        authority,
                        event,
                        projection_sequence,
                    )?;
                // Hold any workflow remote dispatches promoted by this projection until the
                // projection acknowledgement is persisted.
                let deferred_workflow_dispatches =
                    app.take_deferred_workflow_remote_prompt_dispatches();
                Ok(Some((outcome, deferred_workflow_dispatches)))
            })
            .await?;
        let Some((outcome, deferred_workflow_dispatches)) = outcome else {
            return Ok(false);
        };
        if let Some(ack) = acknowledgement {
            let mut noted_stopped = false;
            let ack_result: Result<(), DaemonError> = (|| {
                // Stop ended this turn at home while the answer was on its way: discharge the stop
                // obligation before acknowledging the projection sequence.
                if ack.note_stopped_completions {
                    noted_stopped = self.note_completions_of_stopped_runs(
                        &session_id,
                        &agent_id,
                        &ack.binding.execution_lease_id,
                        &worker_provider_run_id,
                        &completions_for_stopped_runs,
                        ack.sequence,
                    )?;
                }
                // Persist the projection acknowledgement only AFTER the projection's words and turn
                // ending (or a stopped-run note) were durably stored, and BEFORE harvesting,
                // dispatching any queued successor, or finishing post-commit settlement work.
                if outcome.accepted || noted_stopped {
                    if let Some(sequence) = ack.sequence {
                        self.acknowledge_remote_projection(&ack.binding, sequence)?;
                    }
                }
                Ok(())
            })();
            if let Err(error) = ack_result {
                let needs_stop_retry = noted_stopped
                    || (ack.note_stopped_completions && !completions_for_stopped_runs.is_empty());
                if outcome.accepted || needs_stop_retry {
                    let stop_checks = if ack.note_stopped_completions
                        && !noted_stopped
                        && !completions_for_stopped_runs.is_empty()
                    {
                        vec![PendingStopCompletionCheck {
                            execution_lease_id: ack.binding.execution_lease_id.clone(),
                            worker_provider_run_id: worker_provider_run_id.clone(),
                            completions: completions_for_stopped_runs,
                        }]
                    } else {
                        Vec::new()
                    };
                    let ack_target = ack.sequence.map(|sequence| (ack.binding, sequence));
                    let post_ack = PostAckRemoteProjection {
                        session_id,
                        agent_id,
                        worker_provider_run_id,
                        worked,
                        background_notifications,
                        provider_auth_observation,
                        outcome,
                        deferred_workflow_dispatches,
                    };
                    self.retry_applied_remote_runtime_projection_after_ack_failure(
                        stop_checks,
                        noted_stopped,
                        ack_target,
                        post_ack,
                    );
                }
                return Err(error);
            }
        }
        if !outcome.accepted {
            self.spawn_deferred_workflow_remote_prompt_dispatches(deferred_workflow_dispatches);
            return Ok(true);
        }
        self.finish_applied_remote_runtime_projection(PostAckRemoteProjection {
            session_id,
            agent_id,
            worker_provider_run_id,
            worked,
            background_notifications,
            provider_auth_observation,
            outcome,
            deferred_workflow_dispatches,
        })
        .await?;
        Ok(true)
    }

    async fn finish_applied_remote_runtime_projection(
        &self,
        post_ack: PostAckRemoteProjection,
    ) -> Result<(), DaemonError> {
        let PostAckRemoteProjection {
            session_id,
            agent_id,
            worker_provider_run_id,
            worked,
            background_notifications,
            provider_auth_observation,
            outcome,
            deferred_workflow_dispatches,
        } = post_ack;
        let mut first_error: Option<DaemonError> = None;
        let mut note_error = |label: &str, error: DaemonError| {
            crate::logging::warn_with_fields(
                "daemon.remote_prompt_dispatch",
                label,
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": agent_id,
                    "error": error.to_string(),
                }),
            );
            if first_error.is_none() {
                first_error = Some(error);
            }
        };
        if let Some(leased_agent_id) = self
            .owned
            .agent_store
            .get_agent(&agent_id)
            .ok()
            .and_then(|agent| agent.remote_execution().map(|r| r.leased_agent_id.clone()))
        {
            let projected_run = crate::provider::projected_leased_provider_run_id(
                &leased_agent_id,
                &worker_provider_run_id,
            );
            // Only a completion accepted for this home prompt can carry its native consumption.
            for completion in &outcome.completions {
                let notifications = background_notifications
                    .iter()
                    .filter(|(prompt, _)| prompt == completion.completed.id())
                    .flat_map(|(_, notifications)| notifications.iter().cloned())
                    .collect::<Vec<_>>();
                if let Err(error) = self.owned.record_background_answer_turn(
                    &session_id,
                    &agent_id,
                    &projected_run,
                    &completion.completed,
                    &notifications,
                ) {
                    note_error(
                        "failed to record background answer turn after projection ack",
                        error,
                    );
                }
            }
            if let Err(error) = self
                .settle_held_tasks_after_projection(
                    &session_id,
                    &agent_id,
                    &crate::provider::projected_leased_provider_run_id(
                        &leased_agent_id,
                        &worker_provider_run_id,
                    ),
                    super::leased_background_hold::HeldProjection {
                        worked,
                        notification_ended: outcome.notification_ended,
                        notification_failed: outcome.notification_failed.clone(),
                        run_ended: outcome.held_run_ended,
                    },
                )
                .await
            {
                note_error("failed to settle held tasks after projection ack", error);
            }
        }
        if let Some(harvest) = outcome.completion_harvest {
            self.harvest_remote_completion_observations(harvest).await;
        }
        // Always spawn promoted successor dispatches once the projection acknowledgement succeeded,
        // even if secondary post-ack bookkeeping encountered a transient storage error.
        self.spawn_deferred_workflow_remote_prompt_dispatches(deferred_workflow_dispatches);
        for intent in outcome.remote_dispatches {
            self.spawn_remote_prompt_dispatch(intent.dispatch);
        }
        if outcome.failure.is_some() {
            if let Err(error) =
                self.finish_remote_provider_failure(&session_id, &outcome.completions)
            {
                note_error(
                    "failed to finish remote provider failure after projection ack",
                    error,
                );
            }
        }
        let leased_agent_id = self
            .owned
            .agent_store
            .get_agent(&agent_id)
            .ok()
            .and_then(|agent| agent.remote_execution().map(|r| r.leased_agent_id.clone()));
        for completion in outcome.completions {
            if let Err(error) =
                self.inject_metaagent_turn_completion_event(&session_id, &agent_id, &completion)
            {
                note_error(
                    "failed to inject turn completion event after projection ack",
                    error,
                );
            }
            if let Some(leased_agent_id) = leased_agent_id.as_deref() {
                if let Err(error) = self
                    .settle_leased_agent_task(
                        &session_id,
                        &agent_id,
                        &completion.completed,
                        leased_agent_id,
                        &worker_provider_run_id,
                        outcome.failure.as_ref(),
                    )
                    .await
                {
                    crate::logging::warn_with_fields(
                        "daemon.agent_lifecycle",
                        "MP-08/MP-09/MP-10/MP-11 A10: leased task settlement retained for sweep",
                        serde_json::json!({"error": crate::secret_redaction::redact_secrets(&error.to_string())}),
                    );
                }
            }
        }
        if let Some((provider, account_profile, state)) = provider_auth_observation {
            if let Err(error) = self.apply_remote_slice_provider_auth_observation(
                &agent_id,
                &provider,
                &account_profile,
                state,
            ) {
                note_error(
                    "failed to apply remote provider auth observation after projection ack",
                    error,
                );
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    pub(crate) fn retry_discharged_stop_projection_ack(
        &self,
        session_id: &str,
        agent_id: &str,
        binding: crate::agent::RemoteAgentBinding,
        sequence: u64,
    ) {
        let pending = PendingRemoteProjectionRetry {
            session_id: session_id.to_string(),
            agent_id: agent_id.to_string(),
            already_noted_stopped: true,
            stop_checks: Vec::new(),
            ack_target: Some((binding, sequence)),
            post_ack: None,
            spawned_dispatches: std::collections::BTreeSet::new(),
        };
        self.enqueue_remote_projection_ack_retry(pending);
    }

    fn retry_applied_remote_runtime_projection_after_ack_failure(
        &self,
        stop_checks: Vec<PendingStopCompletionCheck>,
        already_noted_stopped: bool,
        ack_target: Option<(crate::agent::RemoteAgentBinding, u64)>,
        post_ack: PostAckRemoteProjection,
    ) {
        let pending = PendingRemoteProjectionRetry {
            session_id: post_ack.session_id.clone(),
            agent_id: post_ack.agent_id.clone(),
            already_noted_stopped,
            stop_checks,
            ack_target,
            post_ack: Some(post_ack),
            spawned_dispatches: std::collections::BTreeSet::new(),
        };
        self.enqueue_remote_projection_ack_retry(pending);
    }

    fn enqueue_remote_projection_ack_retry(&self, pending: PendingRemoteProjectionRetry) {
        let Some(key) = self
            .owned
            .remote_projection_ack_retries
            .enqueue_or_merge(pending)
        else {
            return;
        };
        struct RetryGuard {
            store: std::sync::Arc<RemoteProjectionAckRetryStore>,
            key: RemoteProjectionRetryKey,
            armed: bool,
        }
        impl RetryGuard {
            fn disarm(&mut self) {
                self.armed = false;
            }
        }
        impl Drop for RetryGuard {
            fn drop(&mut self) {
                if self.armed {
                    self.store.remove(&self.key);
                }
            }
        }
        let mut guard = RetryGuard {
            store: self.owned.remote_projection_ack_retries.clone(),
            key: key.clone(),
            armed: true,
        };
        let state = self.clone();
        tokio::spawn(async move {
            let mut attempt = 0_u32;
            loop {
                if state
                    .owned
                    .kernel_stopping
                    .load(std::sync::atomic::Ordering::SeqCst)
                {
                    return;
                }
                attempt = attempt.saturating_add(1);
                tokio::time::sleep(
                    super::remote_prompt_claim_runtime::remote_prompt_recovery_delay(attempt),
                )
                .await;
                if state
                    .owned
                    .kernel_stopping
                    .load(std::sync::atomic::Ordering::SeqCst)
                {
                    return;
                }
                let snapshot = {
                    let entries = state
                        .owned
                        .remote_projection_ack_retries
                        .entries
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let Some(entry) = entries.get(&key) else {
                        guard.disarm();
                        return;
                    };
                    (
                        entry.session_id.clone(),
                        entry.agent_id.clone(),
                        entry.already_noted_stopped,
                        entry.stop_checks.clone(),
                        entry.ack_target.clone(),
                        entry
                            .post_ack
                            .as_ref()
                            .is_some_and(|post_ack| post_ack.outcome.accepted),
                    )
                };
                let (
                    session_id,
                    agent_id,
                    mut already_noted_stopped,
                    stop_checks,
                    ack_target,
                    has_accepted_post_ack,
                ) = snapshot;
                let step = (|| -> Result<(), DaemonError> {
                    if !already_noted_stopped {
                        for check in &stop_checks {
                            let noted = state.note_completions_of_stopped_runs(
                                &session_id,
                                &agent_id,
                                &check.execution_lease_id,
                                &check.worker_provider_run_id,
                                &check.completions,
                                ack_target.as_ref().map(|(_, sequence)| *sequence),
                            )?;
                            if noted {
                                already_noted_stopped = true;
                                let mut entries = state
                                    .owned
                                    .remote_projection_ack_retries
                                    .entries
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                                if let Some(entry) = entries.get_mut(&key) {
                                    entry.already_noted_stopped = true;
                                    entry.stop_checks.clear();
                                }
                                break;
                            }
                        }
                    }
                    if has_accepted_post_ack || already_noted_stopped {
                        if let Some((binding, sequence)) = &ack_target {
                            state.acknowledge_remote_projection(binding, *sequence)?;
                        }
                    }
                    Ok(())
                })();
                match step {
                    Ok(()) => {
                        let taken = {
                            let mut entries = state
                                .owned
                                .remote_projection_ack_retries
                                .entries
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            let Some(entry) = entries.get_mut(&key) else {
                                guard.disarm();
                                return;
                            };
                            entry.stop_checks.clear();
                            let post_ack = entry.post_ack.take();
                            if let Some(post_ack) = post_ack.as_ref() {
                                for dispatch in &post_ack.deferred_workflow_dispatches {
                                    entry
                                        .spawned_dispatches
                                        .insert(dispatch_dedup_key(dispatch));
                                }
                                for intent in &post_ack.outcome.remote_dispatches {
                                    entry
                                        .spawned_dispatches
                                        .insert(dispatch_dedup_key(&intent.dispatch));
                                }
                            }
                            post_ack
                        };
                        if let Some(post_ack) = taken {
                            let session_id = post_ack.session_id.clone();
                            let agent_id = post_ack.agent_id.clone();
                            let had_dispatches = !post_ack.outcome.remote_dispatches.is_empty()
                                || !post_ack.deferred_workflow_dispatches.is_empty();
                            if post_ack.outcome.accepted {
                                if let Err(error) = state
                                    .finish_applied_remote_runtime_projection(post_ack)
                                    .await
                                {
                                    crate::logging::warn_with_fields(
                                        "daemon.remote_prompt_dispatch",
                                        "retried projection post-ack completion failed",
                                        serde_json::json!({
                                            "session_id": session_id,
                                            "agent_id": agent_id,
                                            "error": error.to_string(),
                                        }),
                                    );
                                }
                                if !had_dispatches {
                                    let _ = state
                                        .resume_idle_agent_trigger_queue(&session_id, &agent_id);
                                }
                            } else {
                                state.spawn_deferred_workflow_remote_prompt_dispatches(
                                    post_ack.deferred_workflow_dispatches,
                                );
                            }
                        }
                        if state
                            .owned
                            .remote_projection_ack_retries
                            .finish_or_keep_for_merged_work(&key)
                        {
                            guard.disarm();
                            return;
                        }
                        attempt = 0;
                    }
                    Err(error) if attempt == 1 || attempt.is_multiple_of(12) => {
                        crate::logging::warn_with_fields(
                            "daemon.remote_prompt_dispatch",
                            "a leased turn's committed ending could not acknowledge yet; retrying",
                            serde_json::json!({
                                "session_id": session_id,
                                "agent_id": agent_id,
                                "attempt": attempt,
                                "error": error.to_string(),
                            }),
                        );
                    }
                    Err(_) => {}
                }
            }
        });
    }

    pub fn apply_remote_slice_provider_auth_observation(
        &self,
        agent_id: &str,
        provider: &str,
        account_profile: &str,
        state: crate::slice_provider_auth::SliceProviderAuthState,
    ) -> Result<(), DaemonError> {
        let source = if state == crate::slice_provider_auth::SliceProviderAuthState::Authenticated {
            "provider_runtime_authenticated"
        } else {
            "provider_auth_failure"
        };
        for slice in self
            .list_slices()
            .into_iter()
            .filter(|slice| slice.agent_ids.iter().any(|id| id == agent_id))
        {
            let mut provider_auth = slice.provider_auth.clone();
            let mut matched = false;
            for summary in &mut provider_auth {
                if crate::provider::canonical_provider_family(&summary.provider) == Some(provider)
                    && summary.account_profile == account_profile
                {
                    summary.state = state.clone();
                    summary.source = source.to_string();
                    matched = true;
                }
            }
            if !matched {
                provider_auth.push(crate::slice_provider_auth::SliceProviderAuthSummary {
                    provider: provider.to_string(),
                    account_profile: account_profile.to_string(),
                    state: state.clone(),
                    auth_type: None,
                    account_id: None,
                    email: None,
                    organization_id: None,
                    organization_name: None,
                    subscription_type: None,
                    source: source.to_string(),
                });
            }
            self.set_slice_provider_auth(&slice.id, provider_auth)?;
        }
        Ok(())
    }
}

pub fn remote_provider_auth_observation(
    run: &crate::provider::RuntimeProviderRun,
    saw_provider_activity: bool,
) -> Option<(
    String,
    String,
    crate::slice_provider_auth::SliceProviderAuthState,
)> {
    let provider = crate::provider::canonical_provider_family(run.provider())?.to_string();
    let account_profile = run.account_profile().to_string();
    if run
        .terminal_diagnostic()
        .is_some_and(provider_diagnostic_is_auth_failure)
    {
        return Some((
            provider,
            account_profile,
            crate::slice_provider_auth::SliceProviderAuthState::NotConfigured,
        ));
    }
    saw_provider_activity.then_some((
        provider,
        account_profile,
        crate::slice_provider_auth::SliceProviderAuthState::Authenticated,
    ))
}

pub fn provider_diagnostic_is_auth_failure(diagnostic: &str) -> bool {
    let normalized = diagnostic.to_ascii_lowercase();
    [
        "401 unauthorized",
        "access token could not be refreshed",
        "authentication token has been invalidated",
        "refresh token was revoked",
        "please log out and sign in again",
        "please try signing in again",
    ]
    .iter()
    .any(|needle| normalized.contains(needle))
}

impl KernelRuntimeState {
    /// A forwarded interaction is accepted only from the worker the agent is leased to.
    pub fn authorize_forwarded_interaction(
        &self,
        worker_id: &str,
        context: &crate::transport::relay_peer::RemoteNativeInteractionContext,
    ) -> Result<(), DaemonError> {
        let agent = self.owned.agent_store.get_agent(&context.home_agent_id)?;
        let remote = agent
            .remote_execution()
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "forwarded interaction",
                message: "interaction has no selected worker".into(),
            })?;
        if agent.session_id() != context.home_session_id
            || remote.worker_kernel_id != worker_id
            || remote.leased_agent_id != context.leased_agent_id
        {
            return Err(DaemonError::LocalTransport {
                operation: "forwarded interaction",
                message: "interaction does not match the selected worker lease".into(),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
pub mod provider_auth_observation_tests {
    use super::provider_diagnostic_is_auth_failure;

    #[test]
    fn classifies_revoked_provider_credentials_without_matching_unrelated_failures() {
        assert!(provider_diagnostic_is_auth_failure(
            "Provider prompt dispatch failed: Your access token could not be refreshed because your refresh token was revoked. Please log out and sign in again."
        ));
        assert!(!provider_diagnostic_is_auth_failure(
            "Provider prompt dispatch failed: Unsupported parameter reasoning.summary"
        ));
    }

    #[test]
    fn row3096_retry_store_merges_state_dedups_dispatches_and_removes_atomically() {
        use super::{
            PendingRemoteProjectionRetry, PostAckRemoteProjection, RemoteProjectionAckRetryStore,
            RemoteProjectionRetryKey,
        };

        let store = RemoteProjectionAckRetryStore::default();
        let binding = crate::agent::RemoteAgentBinding {
            worker_kernel_id: "worker".into(),
            worker_machine_id: "machine".into(),
            execution_lease_id: "lease-1".into(),
            leased_agent_id: "leased-1".into(),
            active_worker_provider_run_id: Some("run-1".into()),
            relay_url: None,
            relay_token: None,
            relay_peer_protocol_version: None,
            worker_worktree_id: None,
        };
        let make_dispatch = |prompt_id: &str| crate::app::KernelRemotePromptDispatch {
            session_id: "room-1".into(),
            agent_id: "agent-1".into(),
            prompt_id: prompt_id.into(),
            worker_kernel_id: "worker".into(),
            leased_agent_id: "leased-1".into(),
            relay_url: None,
            relay_token: None,
            source_attachment_id: "att-1".into(),
            prompt: "hi".into(),
            hidden_system_context: String::new(),
            attachments: Vec::new(),
            workspace_live_sync_mode: None,
            prompt_origin: crate::session::PromptOrigin::Chariox,
            external_provider: None,
            external_provider_session_id: None,
            external_provider_turn_id: None,
            workflow_context: None,
        };
        let make_post_ack = |accepted: bool, prompt_ids: &[&str]| PostAckRemoteProjection {
            session_id: "room-1".into(),
            agent_id: "agent-1".into(),
            worker_provider_run_id: "run-1".into(),
            worked: false,
            background_notifications: Vec::new(),
            provider_auth_observation: None,
            outcome: crate::app::RemoteRuntimeProjectionOutcome {
                accepted,
                remote_dispatches: prompt_ids
                    .iter()
                    .map(|prompt_id| crate::app::KernelRemotePromptDispatchIntent {
                        dispatch: make_dispatch(prompt_id),
                    })
                    .collect(),
                ..Default::default()
            },
            deferred_workflow_dispatches: prompt_ids
                .iter()
                .map(|prompt_id| make_dispatch(prompt_id))
                .collect(),
        };

        // 1. Sequenced merge upgrades unaccepted -> accepted, preserves already_noted_stopped,
        //    never overwrites accepted with an empty/unaccepted redelivery, and deduplicates dispatches.
        let key = store
            .enqueue_or_merge(PendingRemoteProjectionRetry {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
                already_noted_stopped: false,
                stop_checks: Vec::new(),
                ack_target: Some((binding.clone(), 11)),
                post_ack: Some(make_post_ack(false, &["p-2"])),
                spawned_dispatches: Default::default(),
            })
            .expect("first sequenced enqueue creates key");
        assert_eq!(
            key,
            RemoteProjectionRetryKey::Sequenced {
                agent_id: "agent-1".into(),
                sequence: 11,
            }
        );
        assert!(store
            .enqueue_or_merge(PendingRemoteProjectionRetry {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
                already_noted_stopped: true,
                stop_checks: Vec::new(),
                ack_target: Some((binding.clone(), 11)),
                post_ack: Some(make_post_ack(true, &["p-2", "p-3"])),
                spawned_dispatches: Default::default(),
            })
            .is_none());
        // Later empty accepted or unaccepted redelivery must not wipe out p-2/p-3 or duplicate them.
        assert!(store
            .enqueue_or_merge(PendingRemoteProjectionRetry {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
                already_noted_stopped: false,
                stop_checks: Vec::new(),
                ack_target: Some((binding.clone(), 11)),
                post_ack: Some(make_post_ack(true, &["p-2"])),
                spawned_dispatches: Default::default(),
            })
            .is_none());
        {
            let entries = store.entries.lock().unwrap();
            let entry = entries.get(&key).unwrap();
            assert!(entry.already_noted_stopped);
            let post_ack = entry.post_ack.as_ref().unwrap();
            assert!(post_ack.outcome.accepted);
            let remote_ids: Vec<&str> = post_ack
                .outcome
                .remote_dispatches
                .iter()
                .map(|i| i.dispatch.prompt_id.as_str())
                .collect();
            let workflow_ids: Vec<&str> = post_ack
                .deferred_workflow_dispatches
                .iter()
                .map(|d| d.prompt_id.as_str())
                .collect();
            assert_eq!(remote_ids, ["p-2", "p-3"]);
            assert_eq!(workflow_ids, ["p-2", "p-3"]);
        }

        // 2. Atomic check-and-remove keeps entry if new work merged while finishing, and filters
        //    already-spawned dispatches; removes only when empty.
        {
            let mut entries = store.entries.lock().unwrap();
            let entry = entries.get_mut(&key).unwrap();
            let taken = entry.post_ack.take().unwrap();
            for intent in &taken.outcome.remote_dispatches {
                entry
                    .spawned_dispatches
                    .insert(super::dispatch_dedup_key(&intent.dispatch));
            }
        }
        // Merge duplicate p-2 and new p-4 while worker is finishing:
        assert!(store
            .enqueue_or_merge(PendingRemoteProjectionRetry {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
                already_noted_stopped: false,
                stop_checks: Vec::new(),
                ack_target: Some((binding.clone(), 11)),
                post_ack: Some(make_post_ack(true, &["p-2", "p-4"])),
                spawned_dispatches: Default::default(),
            })
            .is_none());
        assert!(
            !store.finish_or_keep_for_merged_work(&key),
            "must keep entry when new work merged before atomic check-and-remove"
        );
        {
            let mut entries = store.entries.lock().unwrap();
            let entry = entries.get_mut(&key).unwrap();
            let post_ack = entry.post_ack.take().unwrap();
            let remote_ids: Vec<&str> = post_ack
                .outcome
                .remote_dispatches
                .iter()
                .map(|i| i.dispatch.prompt_id.as_str())
                .collect();
            assert_eq!(
                remote_ids,
                ["p-4"],
                "already-spawned p-2 must never run a second time"
            );
        }
        assert!(
            store.finish_or_keep_for_merged_work(&key),
            "entry removes atomically once drained"
        );
        assert!(store.is_empty());

        // 3. Distinct unsequenced (sequence: None) projections get distinct keys and never collide.
        let u1 = store
            .enqueue_or_merge(PendingRemoteProjectionRetry {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
                already_noted_stopped: false,
                stop_checks: Vec::new(),
                ack_target: None,
                post_ack: Some(make_post_ack(true, &["u-1"])),
                spawned_dispatches: Default::default(),
            })
            .expect("first unsequenced key");
        let u2 = store
            .enqueue_or_merge(PendingRemoteProjectionRetry {
                session_id: "room-1".into(),
                agent_id: "agent-1".into(),
                already_noted_stopped: false,
                stop_checks: Vec::new(),
                ack_target: None,
                post_ack: Some(make_post_ack(true, &["u-2"])),
                spawned_dispatches: Default::default(),
            })
            .expect("second unsequenced key must not collide with first");
        assert_ne!(u1, u2);
        assert_eq!(store.len(), 2);
    }
}

#[cfg(test)]
#[path = "relay_peer_runtime_state/native_provider_launch_tests.rs"]
pub mod relay_native_provider_launch_tests;
