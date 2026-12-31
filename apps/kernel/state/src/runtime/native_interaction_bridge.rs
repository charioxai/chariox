// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tokio::runtime::Handle;

use crate::error::DaemonError;
use crate::local::{
    LocalDaemonResponse, NativeProviderInteractionResolution,
    RequestNativeProviderTurnInteractionRequest,
};
use crate::provider::{
    CodexApprovalHandover, CodexApprovalOutcome, ProviderNativeInteractionBridge,
    ProviderNativeInteractionResolution, ProviderProcessServiceStore,
};
use crate::runtime::state::KernelRuntimeState;
use crate::session::{RuntimeInteraction, RuntimeInteractionKind};
use crate::transport::relay_peer::RemoteNativeInteractionContext;

pub const REMOTE_NATIVE_INTERACTION_RESPONSE_BUFFER: Duration = Duration::from_secs(15);
/// Backoff ceiling between forwards of one worker interaction while its home
/// is unreachable.
pub const REMOTE_NATIVE_INTERACTION_RETRY_MAX: Duration = Duration::from_secs(15);
/// How long a home keeps a forwarded decision's answer for a worker whose
/// reply was lost and that forwards the same interaction again.
pub const FORWARDED_DECISION_RETENTION: Duration = Duration::from_secs(600);
/// How often a card held open for a provider terminal checks the terminal is still there; the
/// card's own timeout applies once it is gone.
pub const PROVIDER_TERMINAL_RECHECK: Duration = Duration::from_secs(5);
/// How long past its own deadline a card waits for the person at a provider terminal. The
/// kernel then settles it, so the provider's handler, which outwaits this, always gets an answer.
pub use chariox_kernel_base::boundary_constants::PROVIDER_TERMINAL_HOLD_LIMIT_SECS;
pub const PROVIDER_TERMINAL_HOLD_LIMIT: Duration =
    Duration::from_secs(PROVIDER_TERMINAL_HOLD_LIMIT_SECS);
// A Claude permission hook outwaits a held card and a forwarded interaction's timeout and
// relay buffer, with room for event pickup and the relay connection, so the answer or deny the
// kernel settles it with always reaches Claude.
const _: () = assert!(
    crate::provider::CLAUDE_NATIVE_PERMISSION_HOOK_WAIT_SECS
        >= PROVIDER_TERMINAL_HOLD_LIMIT_SECS
            + crate::provider::CLAUDE_NATIVE_PERMISSION_TIMEOUT_SECS
            + REMOTE_NATIVE_INTERACTION_RESPONSE_BUFFER.as_secs()
            + 15
);

pub struct RuntimeStateNativeInteractionBridge {
    pub handle: Handle,
    pub state: KernelRuntimeState,
}

pub type CodexApprovalTransfer = Arc<Mutex<Option<CodexApprovalHandover>>>;

pub struct CodexApprovalRequest {
    pub adopted: Option<CodexApprovalHandover>,
    pub transfer: CodexApprovalTransfer,
}

impl ProviderNativeInteractionBridge for RuntimeStateNativeInteractionBridge {
    fn capture_turn_origin(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: &str,
    ) -> Option<crate::session::NativeInteractionOrigin> {
        self.state
            .capture_native_interaction_origin(session_id, agent_id, provider_run_id)
    }

    fn request_blocking(
        &self,
        session_id: &str,
        interaction: RuntimeInteraction,
    ) -> Result<ProviderNativeInteractionResolution, DaemonError> {
        self.request(session_id, interaction, None, None)
    }

    fn request_blocking_while(
        &self,
        session_id: &str,
        interaction: RuntimeInteraction,
        still_pending: Box<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<ProviderNativeInteractionResolution, DaemonError> {
        self.request(
            session_id,
            interaction,
            None,
            Some(Arc::from(still_pending)),
        )
    }

    fn request_codex_workspace_approval_blocking(
        &self,
        session_id: &str,
        interaction: RuntimeInteraction,
        adopted: Option<CodexApprovalHandover>,
    ) -> Result<CodexApprovalOutcome, DaemonError> {
        let request = CodexApprovalRequest {
            adopted,
            transfer: Default::default(),
        };
        let resolution = self.request(session_id, interaction, Some(&request), None)?;
        let handed_over = request
            .transfer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        Ok(match handed_over {
            Some(handover) => CodexApprovalOutcome::HandingOver(handover),
            None => CodexApprovalOutcome::Resolved(resolution),
        })
    }
}

impl RuntimeStateNativeInteractionBridge {
    pub fn request(
        &self,
        session_id: &str,
        interaction: RuntimeInteraction,
        codex_approval: Option<&CodexApprovalRequest>,
        still_pending: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<ProviderNativeInteractionResolution, DaemonError> {
        let Some(origin) = interaction.native_origin().cloned() else {
            return Ok(ProviderNativeInteractionResolution {
                status: "timed_out".into(),
                choice_id: None,
                reply: None,
                withdrawn: false,
                files: Vec::new(),
                site_login: false,
            });
        };
        let session_id = session_id.to_string();
        let interaction_agent_id = interaction
            .agent_id()
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "provider_native_interaction_bridge",
                message: "Provider interactions require an agent subject".into(),
            })?
            .to_string();
        let state = self.state.clone();
        // Shutdown withdraws every pending decision: a provider thread blocked here is released
        // with a timed-out answer instead of holding the drain.
        self.handle.block_on(async {
            let wait_settled = async {
                let Some(check) = still_pending else {
                    std::future::pending::<()>().await;
                    return;
                };
                loop {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    let check_clone = Arc::clone(&check);
                    let alive = tokio::task::spawn_blocking(move || check_clone())
                        .await
                        .unwrap_or(true);
                    if !alive {
                        return;
                    }
                }
            };
            tokio::select! {
                biased;
                () = state.wait_for_provider_decisions_closed() => Ok(shutdown_resolution()),
                () = wait_settled => Ok(shutdown_resolution()),
                resolution = async {
                    if let Some(target) = state
                        .remote_native_interaction_context(&session_id, &interaction_agent_id, &origin)
                        .await?
                    {
                        return forward_native_interaction_to_home(
                            &state,
                            &session_id,
                            &origin,
                            target,
                            interaction,
                        )
                        .await;
                    }
                    wait_for_runtime_interaction(
                        &state,
                        &session_id,
                        interaction,
                        "provider_native_interaction_bridge",
                        None,
                        codex_approval,
                    )
                    .await
                } => resolution,
            }
        })
    }
}

pub fn shutdown_resolution() -> ProviderNativeInteractionResolution {
    ProviderNativeInteractionResolution {
        status: "timed_out".into(),
        choice_id: None,
        reply: None,
        withdrawn: true,
        files: Vec::new(),
        site_login: false,
    }
}

pub type RemoteNativeInteractionTarget = (
    crate::config::DaemonConfig,
    String,
    RemoteNativeInteractionContext,
);

/// Forwards a worker interaction to its home until the home answers. A lost
/// request or reply (relay hiccup, timeout) forwards the same interaction
/// again, which joins the home's pending decision, while the lease still
/// serves the run that asked.
pub async fn forward_native_interaction_to_home(
    state: &KernelRuntimeState,
    session_id: &str,
    origin: &crate::session::NativeInteractionOrigin,
    mut target: RemoteNativeInteractionTarget,
    interaction: RuntimeInteraction,
) -> Result<ProviderNativeInteractionResolution, DaemonError> {
    // The home's card expires at `expires_at`, and the home may hold it past that for the person at a
    // provider terminal: the worker outwaits the card by that hold and the buffer, so an answer at
    // any time the home still holds the card reaches the provider operation.
    let expires_at = interaction
        .timeout_sec()
        .map(|seconds| tokio::time::Instant::now() + Duration::from_secs(seconds));
    let deadline = expires_at.map(forwarding_deadline);
    let mut backoff = Duration::from_secs(1);
    let mut attempt = 1_u32;
    loop {
        if deadline.is_some_and(|deadline| deadline <= tokio::time::Instant::now()) {
            return Ok(timed_out_resolution());
        }
        let forwarded = match expires_at {
            Some(at) => interaction.clone().with_decision_expiry(at),
            None => interaction.clone(),
        };
        let (config, target_daemon_id, context) = &target;
        let forward = forward_native_interaction_once(
            state,
            config,
            target_daemon_id,
            context.clone(),
            forwarded,
        );
        // Connection setup and writes count against the same decision budget.
        let outcome = match deadline {
            Some(deadline) => match tokio::time::timeout_at(deadline, forward).await {
                Ok(outcome) => outcome,
                Err(_) => return Ok(timed_out_resolution()),
            },
            None => forward.await,
        };
        let error = match outcome {
            Ok(resolution) => return Ok(resolution),
            Err(error) if !remote_native_interaction_forward_is_retryable(&error) => {
                return Err(error)
            }
            Err(error) => error,
        };
        crate::logging::warn_with_fields(
            "daemon.native_interaction",
            "forwarding a native interaction to the home failed; retrying",
            serde_json::json!({
                "interaction_id": interaction.id(),
                "attempt": attempt,
                "error": error.to_string(),
            }),
        );
        let next = tokio::time::Instant::now() + backoff;
        if deadline.is_some_and(|deadline| next >= deadline) {
            return Ok(timed_out_resolution());
        }
        tokio::time::sleep_until(next).await;
        backoff = (backoff * 2).min(REMOTE_NATIVE_INTERACTION_RETRY_MAX);
        attempt = attempt.saturating_add(1);
        let Some(agent_id) = interaction.agent_id() else {
            return Ok(timed_out_resolution());
        };
        match state
            .remote_native_interaction_context(session_id, agent_id, origin)
            .await?
        {
            Some(current) => target = current,
            None => return Ok(timed_out_resolution()),
        }
    }
}

/// Only transport failures repeat a forward; a home refusal is final.
pub fn remote_native_interaction_forward_is_retryable(error: &DaemonError) -> bool {
    match error {
        DaemonError::RelayTransport { retryable, .. } => *retryable,
        DaemonError::LocalTransport { operation, .. } => {
            *operation != "provider_native_interaction_bridge"
        }
        _ => false,
    }
}

pub fn timed_out_resolution() -> ProviderNativeInteractionResolution {
    ProviderNativeInteractionResolution {
        status: "timed_out".into(),
        choice_id: None,
        reply: None,
        withdrawn: false,
        files: Vec::new(),
        site_login: false,
    }
}

pub async fn forward_native_interaction_once(
    state: &KernelRuntimeState,
    config: &crate::config::DaemonConfig,
    target_daemon_id: &str,
    context: RemoteNativeInteractionContext,
    interaction: RuntimeInteraction,
) -> Result<ProviderNativeInteractionResolution, DaemonError> {
    let response_timeout =
        remote_native_interaction_response_timeout(&interaction, config.relay_request_timeout_ms);
    let response = state
        .send_worker_home_runtime_request(
            config,
            target_daemon_id,
            crate::transport::relay_peer::RelayPeerRequest::ForwardNativeTurnInteraction {
                context,
                interaction,
            },
            response_timeout,
        )
        .await?;
    match response {
        crate::transport::relay_peer::RelayPeerResponse::NativeInteractionResolved {
            resolution,
        } => Ok(resolution),
        other => Err(DaemonError::LocalTransport {
            operation: "provider_native_interaction_bridge",
            message: format!("unexpected relay response for remote native interaction: {other:?}"),
        }),
    }
}

/// Async counterpart of the provider bridge for runtime MCP tools: forwards a
/// leased worker agent's interaction to its home kernel, otherwise creates it
/// here. Dropping the future (the provider abandoned the call) closes a local
/// interaction through its timeout path.
pub async fn request_provider_native_interaction(
    state: &KernelRuntimeState,
    session_id: &str,
    interaction: RuntimeInteraction,
    operation: &'static str,
) -> Result<ProviderNativeInteractionResolution, DaemonError> {
    let agent_id = interaction
        .agent_id()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation,
            message: "Provider interactions require an agent subject".into(),
        })?
        .to_string();
    let Some(origin) = interaction.native_origin().cloned() else {
        return Ok(ProviderNativeInteractionResolution {
            status: "timed_out".into(),
            choice_id: None,
            reply: None,
            withdrawn: false,
            files: Vec::new(),
            site_login: false,
        });
    };
    tokio::select! {
        biased;
        () = state.wait_for_provider_decisions_closed() => Ok(shutdown_resolution()),
        resolution = async {
            if let Some(target) = state
                .remote_native_interaction_context(session_id, &agent_id, &origin)
                .await?
            {
                return forward_native_interaction_to_home(
                    state, session_id, &origin, target, interaction,
                )
                .await;
            }
            request_runtime_interaction_with_timeout(state, session_id, interaction, operation, None)
                .await
        } => resolution,
    }
}

pub struct AbandonedInteractionGuard(pub Option<(KernelRuntimeState, String, String)>);

impl Drop for AbandonedInteractionGuard {
    fn drop(&mut self) {
        let Some((state, session_id, interaction_id)) = self.0.take() else {
            return;
        };
        if let Ok(handle) = Handle::try_current() {
            handle.spawn(async move {
                let _ = state
                    .timeout_runtime_interaction(&session_id, &interaction_id)
                    .await;
            });
        }
    }
}

/// One forward outlives the user's decision deadline by a buffer, but a retry
/// never waits past the deadline the first forward started.
pub fn remote_native_interaction_response_timeout(
    interaction: &RuntimeInteraction,
    relay_request_timeout_ms: u64,
) -> Duration {
    interaction
        .timeout_sec()
        .map(Duration::from_secs)
        .map(|timeout| {
            timeout
                .saturating_add(PROVIDER_TERMINAL_HOLD_LIMIT)
                .saturating_add(REMOTE_NATIVE_INTERACTION_RESPONSE_BUFFER)
        })
        .unwrap_or_else(|| Duration::from_millis(relay_request_timeout_ms))
}

/// When the worker gives up waiting for the home: the card's own deadline, the longest the home
/// holds it past that, and the buffer for the home's answer to come back.
pub fn forwarding_deadline(expires_at: tokio::time::Instant) -> tokio::time::Instant {
    expires_at + PROVIDER_TERMINAL_HOLD_LIMIT + REMOTE_NATIVE_INTERACTION_RESPONSE_BUFFER
}

pub fn install_provider_native_interaction_bridge(
    state: KernelRuntimeState,
    provider_store: &ProviderProcessServiceStore,
) -> Option<Arc<dyn ProviderNativeInteractionBridge>> {
    let handle = Handle::try_current().ok()?;
    let bridge: Arc<dyn ProviderNativeInteractionBridge> =
        Arc::new(RuntimeStateNativeInteractionBridge { handle, state });
    // The router owns this bridge. A strong reference in the provider store
    // would retain the runtime, which itself owns that same provider store.
    provider_store.set_native_interaction_bridge(bridge.clone());
    Some(bridge)
}

pub async fn execute_native_provider_interaction_request(
    state: &KernelRuntimeState,
    caller_user_id: &str,
    request: RequestNativeProviderTurnInteractionRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    // The approval asks the room in the agent's name, so only who acts for its owner raises it.
    state
        .ensure_agent_owner(
            &request.agent_id,
            caller_user_id,
            "request native interaction",
        )
        .await?;
    let session_id = request.session_id.clone();
    let interaction = RuntimeInteraction::new(
        request.interaction_id,
        request.agent_id,
        RuntimeInteractionKind::Permission,
        request.level,
        request.title,
        request.message,
        request.choices,
        request.custom_choice,
        request.timeout_sec,
        request.default_on_timeout,
    )
    .with_native_origin(Some(request.origin));
    let resolution = request_runtime_interaction_with_timeout(
        state,
        &session_id,
        interaction,
        "native_provider_interaction_request",
        None,
    )
    .await?;
    Ok(LocalDaemonResponse::NativeProviderInteractionResolved {
        resolution: NativeProviderInteractionResolution {
            status: resolution.status,
            choice_id: resolution.choice_id,
            reply: resolution.reply,
        },
    })
}

pub async fn forward_relay_native_interaction(
    state: &KernelRuntimeState,
    context: RemoteNativeInteractionContext,
    interaction: RuntimeInteraction,
) -> Result<ProviderNativeInteractionResolution, DaemonError> {
    use crate::session::NativeInteractionOrigin;
    if interaction
        .native_origin()
        .is_none_or(|origin| origin.provider_run_id() != context.worker_provider_run_id)
    {
        return Ok(ProviderNativeInteractionResolution {
            status: "timed_out".into(),
            choice_id: None,
            reply: None,
            withdrawn: false,
            files: Vec::new(),
            site_login: false,
        });
    }
    // Refuse an invalid wire type before creating even a forwarded-decision receipt.
    crate::runtime::state::InteractionSurface::native(&interaction)?;
    // Authority belongs to the browser view, never to a peer-controlled presentation label.
    if interaction
        .view()
        .is_some_and(|view| view.room_browser.is_none())
    {
        return Err(DaemonError::UserDomainRefused {
            reason: crate::error::UserDomainRefusalReason::NotGranted,
        });
    }
    let origin = match interaction.native_origin() {
        Some(NativeInteractionOrigin::ProviderStartup { .. }) => {
            NativeInteractionOrigin::ProviderStartup {
                provider_run_id: context.worker_provider_run_id.clone(),
            }
        }
        Some(_) => NativeInteractionOrigin::Prompt {
            provider_run_id: context.worker_provider_run_id.clone(),
            prompt_id: context.home_prompt_id.clone().unwrap_or_default(),
        },
        None => {
            return Ok(ProviderNativeInteractionResolution {
                status: "timed_out".into(),
                choice_id: None,
                reply: None,
                withdrawn: false,
                files: Vec::new(),
                site_login: false,
            })
        }
    };
    let interaction = interaction
        .with_agent_id(context.home_agent_id.clone())
        .with_native_origin(Some(origin));
    join_forwarded_decision(state, context, interaction).await
}

pub type ForwardedDecisionKey = (String, String, String, String, String);
pub type ForwardedDecisionAnswer = Option<Result<ProviderNativeInteractionResolution, String>>;

pub struct ForwardedDecision {
    /// A retry must be the same admitted payload, not merely reuse its interaction ID.
    pub interaction: RuntimeInteraction,
    pub answer: tokio::sync::watch::Receiver<ForwardedDecisionAnswer>,
    /// When the answer was recorded: a held card can wait for hours, so its answer is kept for the
    /// retry window from here, not from `opened_at`.
    pub settled_at: Option<Instant>,
}

/// Keeps a decision while it is pending, and its answer for the retry window.
pub fn prune_forwarded_decisions(decisions: &mut HashMap<ForwardedDecisionKey, ForwardedDecision>) {
    decisions.retain(|_, decision| {
        if decision.answer.borrow().is_some() {
            decision
                .settled_at
                .is_none_or(|settled| settled.elapsed() < FORWARDED_DECISION_RETENTION)
        } else {
            decision.answer.has_changed().is_ok()
        }
    });
}

pub fn forwarded_decisions() -> &'static Mutex<HashMap<ForwardedDecisionKey, ForwardedDecision>> {
    static DECISIONS: OnceLock<Mutex<HashMap<ForwardedDecisionKey, ForwardedDecision>>> =
        OnceLock::new();
    DECISIONS.get_or_init(Default::default)
}

pub fn forwarded_decision_key(
    context: &RemoteNativeInteractionContext,
    interaction_id: &str,
) -> ForwardedDecisionKey {
    (
        context.home_session_id.clone(),
        context.home_agent_id.clone(),
        context.leased_agent_id.clone(),
        context.worker_provider_run_id.clone(),
        interaction_id.to_string(),
    )
}

// Read-only wire observation for the real A/B test; never creates, admits or changes a decision.
#[cfg(any(test, feature = "test-support"))]
pub fn admitted_forwarded_interaction_for_test(
    context: &RemoteNativeInteractionContext,
    interaction_id: &str,
) -> Option<RuntimeInteraction> {
    forwarded_decisions()
        .lock()
        .expect("forwarded decisions mutex poisoned")
        .get(&forwarded_decision_key(context, interaction_id))
        .map(|decision| decision.interaction.clone())
}

/// One home decision per forwarded worker interaction: a worker that lost its
/// request or reply and forwards the same interaction again joins the pending
/// decision, or gets its answer, instead of asking the human twice.
pub async fn join_forwarded_decision(
    state: &KernelRuntimeState,
    context: RemoteNativeInteractionContext,
    interaction: RuntimeInteraction,
) -> Result<ProviderNativeInteractionResolution, DaemonError> {
    let key = forwarded_decision_key(&context, interaction.id());
    // The relay caller has already revalidated the current worker/run/lease. Retained exact
    // decisions survive loss of their page; a new decision still needs fresh live-view admission.
    let retained = {
        let mut decisions = forwarded_decisions()
            .lock()
            .expect("forwarded decisions mutex poisoned");
        prune_forwarded_decisions(&mut decisions);
        decisions
            .get(&key)
            .map(|decision| replayed_decision(decision, &interaction))
            .transpose()?
    };
    if let Some(answer) = retained {
        return await_forwarded_decision(answer).await;
    }
    if let Some(view) = interaction.view() {
        state
            .validate_room_popup_view(&context.home_session_id, view)
            .await?;
    }
    let opened = {
        let mut decisions = forwarded_decisions()
            .lock()
            .expect("forwarded decisions mutex poisoned");
        prune_forwarded_decisions(&mut decisions);
        match decisions.get(&key) {
            Some(decision) => Err(replayed_decision(decision, &interaction)?),
            None => {
                let (sender, answer) = tokio::sync::watch::channel(None);
                decisions.insert(
                    key.clone(),
                    ForwardedDecision {
                        interaction: interaction.clone(),
                        answer,
                        settled_at: None,
                    },
                );
                Ok(sender)
            }
        }
    };
    let answer = match opened {
        Ok(sender) => {
            let result = request_runtime_interaction_with_timeout(
                state,
                &context.home_session_id,
                interaction,
                "relay_forward_native_interaction",
                Some(&context),
            )
            .await;
            if result.is_err() {
                // A refused decision is not remembered: a later forward
                // revalidates it from scratch.
                forwarded_decisions()
                    .lock()
                    .expect("forwarded decisions mutex poisoned")
                    .remove(&key);
            }
            let _ = sender.send(Some(
                result
                    .as_ref()
                    .map(Clone::clone)
                    .map_err(ToString::to_string),
            ));
            if let Some(decision) = forwarded_decisions()
                .lock()
                .expect("forwarded decisions mutex poisoned")
                .get_mut(&key)
            {
                decision.settled_at = Some(Instant::now());
            }
            return result;
        }
        Err(answer) => answer,
    };
    await_forwarded_decision(answer).await
}

pub fn replayed_decision(
    decision: &ForwardedDecision,
    interaction: &RuntimeInteraction,
) -> Result<tokio::sync::watch::Receiver<ForwardedDecisionAnswer>, DaemonError> {
    if decision.interaction != *interaction {
        return Err(DaemonError::LocalTransport {
            operation: "relay_forward_native_interaction",
            message: "forwarded decision retry changed its admitted interaction".into(),
        });
    }
    Ok(decision.answer.clone())
}

pub async fn await_forwarded_decision(
    mut answer: tokio::sync::watch::Receiver<ForwardedDecisionAnswer>,
) -> Result<ProviderNativeInteractionResolution, DaemonError> {
    let answered = answer
        .wait_for(Option::is_some)
        .await
        .map_err(|_| DaemonError::LocalTransport {
            operation: "relay_forward_native_interaction",
            message: "forwarded decision dropped before resolution".into(),
        })?
        .clone();
    answered
        .expect("waited for an answer")
        .map_err(|message| DaemonError::LocalTransport {
            operation: "relay_forward_native_interaction",
            message,
        })
}

pub async fn request_runtime_interaction_with_timeout(
    state: &KernelRuntimeState,
    session_id: &str,
    interaction: RuntimeInteraction,
    operation: &'static str,
    forwarding: Option<&RemoteNativeInteractionContext>,
) -> Result<ProviderNativeInteractionResolution, DaemonError> {
    wait_for_runtime_interaction(state, session_id, interaction, operation, forwarding, None).await
}

pub async fn wait_for_runtime_interaction(
    state: &KernelRuntimeState,
    session_id: &str,
    interaction: RuntimeInteraction,
    operation: &'static str,
    forwarding: Option<&RemoteNativeInteractionContext>,
    codex_approval: Option<&CodexApprovalRequest>,
) -> Result<ProviderNativeInteractionResolution, DaemonError> {
    request_runtime_interaction_holding(
        state,
        session_id,
        interaction,
        operation,
        forwarding,
        codex_approval,
        PROVIDER_TERMINAL_HOLD_LIMIT,
    )
    .await
}

/// `hold_limit` bounds how long a card waits past its own deadline for the person at a
/// provider terminal; tests pass a short one.
pub async fn request_runtime_interaction_holding(
    state: &KernelRuntimeState,
    session_id: &str,
    interaction: RuntimeInteraction,
    operation: &'static str,
    forwarding: Option<&RemoteNativeInteractionContext>,
    codex_approval: Option<&CodexApprovalRequest>,
    hold_limit: Duration,
) -> Result<ProviderNativeInteractionResolution, DaemonError> {
    if let Some(resolution) =
        state.sudo_native_permission_resolution(session_id, &interaction, forwarding)
    {
        return Ok(resolution);
    }
    // MP-08 / MP-10 / MP-11: parallel provider tools retain the one-decision
    // subject gate. Wait only for its temporary refusal; every attempt keeps
    // the original identity/origin and revalidates current runtime authority.
    let deadline = interaction
        .timeout_sec()
        .map(|seconds| tokio::time::Instant::now() + Duration::from_secs(seconds));
    let timeout_session_id = session_id.to_string();
    let timeout_interaction_id = interaction.id().to_string();
    let mut receiver = loop {
        if deadline.is_some_and(|deadline| tokio::time::Instant::now() >= deadline) {
            return Ok(ProviderNativeInteractionResolution {
                status: "timed_out".into(),
                choice_id: None,
                reply: None,
                withdrawn: false,
                files: Vec::new(),
                site_login: false,
            });
        }
        let receiver = if let Some(request) = codex_approval {
            state
                .create_codex_workspace_approval(
                    crate::runtime::state::InteractionSurface::native(&interaction)?,
                    session_id,
                    interaction.clone(),
                    request,
                )
                .await
        } else {
            state
                .create_runtime_interaction_with_forwarding(
                    crate::runtime::state::InteractionSurface::native(&interaction)?,
                    session_id,
                    interaction.clone(),
                    forwarding,
                )
                .await
        };
        match receiver {
            Ok(receiver) => break receiver,
            Err(error) if crate::runtime::state::interaction_waits(&error) => {
                let next = tokio::time::Instant::now() + Duration::from_millis(50);
                tokio::time::sleep_until(deadline.map_or(next, |deadline| deadline.min(next)))
                    .await;
            }
            Err(error) => return Err(error),
        }
    };
    // Cancellation can retire only an interaction this invocation admitted,
    // never the card whose subject/identity caused its admission to wait.
    let mut abandoned = AbandonedInteractionGuard(Some((
        state.clone(),
        timeout_session_id.clone(),
        timeout_interaction_id.clone(),
    )));
    // Waiting for another tool consumes this decision's original budget. While a provider's
    // own terminal runs the pane the registered card shows in, the person sits there: the card
    // waits for them, up to the hold limit, and the kernel then settles it like any timeout.
    let resolution = if let Some(mut deadline) = deadline {
        let hold_ends = deadline + hold_limit;
        loop {
            tokio::select! {
                biased;
                resolution = &mut receiver => break resolution,
                _ = tokio::time::sleep_until(deadline) => {
                    if tokio::time::Instant::now() < hold_ends
                        && state.provider_terminal_holds_card(&timeout_session_id, &timeout_interaction_id)
                    {
                        deadline = (tokio::time::Instant::now() + PROVIDER_TERMINAL_RECHECK).min(hold_ends);
                        continue;
                    }
                    state.timeout_runtime_interaction(&timeout_session_id, &timeout_interaction_id).await?;
                    break receiver.await;
                }
            }
        }
    } else {
        receiver.await
    }.map_err(|error| DaemonError::LocalTransport {
        operation,
        message: format!("interaction dropped before resolution: {error}"),
    })?;
    abandoned.0 = None;
    let files = if forwarding.is_some() && !resolution.files.is_empty() {
        use base64::Engine as _;
        let mut encoded = Vec::with_capacity(resolution.files.len());
        for delivered in &resolution.files {
            let raw =
                std::fs::read(&delivered.path).map_err(|error| DaemonError::LocalTransport {
                    operation,
                    message: format!(
                        "could not read home copy of delivered file {}: {error}",
                        delivered.name
                    ),
                })?;
            encoded.push(crate::local::InteractionFileReply {
                name: delivered.name.clone(),
                contents_base64: base64::engine::general_purpose::STANDARD.encode(raw),
                mime_type: delivered.mime_type.clone(),
            });
        }
        // The worker kernel writes its own private copies from the peer payload, so remove the
        // temporary home-kernel copies once encoded for transit.
        for delivered in &resolution.files {
            let _ = std::fs::remove_file(&delivered.path);
            if let Some(dir) = std::path::Path::new(&delivered.path).parent() {
                let _ = std::fs::remove_dir(dir);
            }
        }
        encoded
    } else {
        Vec::new()
    };
    Ok(ProviderNativeInteractionResolution {
        status: resolution.status.to_string(),
        choice_id: resolution.choice_id,
        reply: resolution.reply,
        withdrawn: resolution.withdrawn,
        files,
        site_login: resolution.site_login,
    })
}
