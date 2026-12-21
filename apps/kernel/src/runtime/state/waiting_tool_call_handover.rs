//! Row 692 (MP-08 / MP-09 / MP-10 / MP-11): hot reload handover for waiting blocking card tool
//! calls (`request_popup`, blocking secret cards, action cards). Keeps the card on screen and the
//! provider's open MCP HTTP/1.1 connection alive across `exec`, so the person's answer reaches the
//! waiting agent instead of returning a bogus `timed_out`.
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::runtime_interaction_owned_state::{
    RESTART_INTERRUPTED_MESSAGE, RESTART_INTERRUPTED_STATUS,
};
use super::*;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum WaitingToolCallKind {
    Popup {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replaced: Option<String>,
    },
    BlockingSecret {
        credential: Box<crate::config::UserCredentialConfig>,
        overwrite: bool,
    },
    ActionCard {
        owner_user_id: String,
        request: Box<crate::local::LocalDaemonRequest>,
    },
}

/// Attached to a blocking card's `PendingInteraction` so a planned hot reload (`SIGUSR2`) can
/// transfer the open MCP HTTP/1.1 connection and waiting card state to the successor kernel.
#[derive(Clone)]
pub(in crate::runtime::state) struct WaitingToolCallRegistration {
    pub(super) kind: WaitingToolCallKind,
    pub(super) card_type: String,
    pub(super) deadline_unix_ms: Option<u64>,
    pub(super) handed_over: Arc<AtomicBool>,
    pub(super) adopted_from_hot_reload: bool,
    #[cfg(unix)]
    pub(super) mcp_call: Option<crate::transport::mcp_server::McpCallContext>,
}

impl std::fmt::Debug for WaitingToolCallRegistration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WaitingToolCallRegistration")
            .field("card_type", &self.card_type)
            .field("deadline_unix_ms", &self.deadline_unix_ms)
            .field("handed_over", &self.handed_over.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

impl WaitingToolCallRegistration {
    pub(in crate::runtime::state) fn capture(
        kind: WaitingToolCallKind,
        card_type: impl Into<String>,
        timeout_sec: Option<u64>,
    ) -> (Self, Arc<AtomicBool>) {
        let handed_over = Arc::new(AtomicBool::new(false));
        let deadline_unix_ms = timeout_sec.map(|seconds| {
            crate::session::unix_epoch_ms().saturating_add(seconds.saturating_mul(1000))
        });
        let registration = Self {
            kind,
            card_type: card_type.into(),
            deadline_unix_ms,
            handed_over: Arc::clone(&handed_over),
            adopted_from_hot_reload: false,
            #[cfg(unix)]
            mcp_call: crate::transport::mcp_server::current_mcp_call(),
        };
        (registration, handed_over)
    }
}

/// Serialized into `hot_reload::Handover` for each waiting blocking card whose open MCP TCP
/// connection is inherited by the successor kernel program.
#[cfg(unix)]
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct WaitingToolCallHandover {
    pub(crate) interaction_id: String,
    pub(crate) session_id: String,
    pub(crate) card_type: String,
    pub(crate) interaction: crate::session::RuntimeInteraction,
    pub(crate) kind: WaitingToolCallKind,
    pub(crate) json_rpc_id: serde_json::Value,
    pub(crate) tool_name: String,
    pub(crate) socket_fd: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) deadline_unix_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) prompt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) native_turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) provider_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) kernel_operation_owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) holder_agent_id: Option<String>,
    #[serde(default)]
    pub(crate) holder_tenure: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) goal_approval: Option<crate::provider::NativeApprovalGoal>,
}

#[cfg(unix)]
impl WaitingToolCallHandover {
    pub(crate) fn socket_fd(&self) -> i32 {
        self.socket_fd
    }
}

pub(crate) type ActionCardRunner = Arc<
    dyn Fn(
            String,
            String,
            crate::local::LocalDaemonRequest,
        ) -> Pin<
            Box<dyn Future<Output = Result<crate::local::LocalDaemonResponse, DaemonError>> + Send>,
        > + Send
        + Sync,
>;

#[cfg(unix)]
impl KernelRuntimeOwnedState {
    fn provider_run_supports_hot_reload_handover(&self, pending: &PendingInteraction) -> bool {
        let Some(lifetime) = pending.agent_lifetime.as_ref() else {
            return false;
        };
        let run = lifetime
            .provider_run_id
            .as_deref()
            .and_then(|run_id| {
                self.provider_store.get_run(run_id).ok().or_else(|| {
                    crate::hot_reload::unclaimed_run_for_agent(
                        &pending.session_id,
                        &lifetime.agent_id,
                    )
                    .filter(|run| run.id() == run_id)
                })
            })
            .or_else(|| {
                self.provider_store
                    .get_tool_run_for_agent(&pending.session_id, &lifetime.agent_id)
            });
        let Some(run) = run else {
            return false;
        };
        crate::provider::provider_descriptor(run.adapter_key()).is_some_and(|descriptor| {
            descriptor
                .capabilities
                .hands_over_waiting_tool_call_on_hot_reload
        }) && run.client_interface().is_chariox()
    }

    /// Caller holds `pending_interactions.mutation`. Hands the waiting blocking card and its open
    /// MCP TCP socket to `hot_reload::PREPARED` without removing the card from the session or
    /// sending any response to the provider. Returns `false` if the wait has no open MCP socket to
    /// hand over or belongs to a provider adapter that cannot hand over (the caller then marks
    /// `question_wait_stopped` and settles it as interrupted by restart, never `timed_out`).
    pub(super) fn hand_over_waiting_tool_call_locked(
        &self,
        id: &str,
        pending: &PendingInteraction,
        registration: &WaitingToolCallRegistration,
    ) -> bool {
        use std::os::fd::AsRawFd as _;

        if !self.provider_run_supports_hot_reload_handover(pending) {
            return false;
        }
        let Some(mcp_call) = registration.mcp_call.as_ref() else {
            return false;
        };
        let Ok(session) = self.session_store.get_session(&pending.session_id) else {
            return false;
        };
        let Some(card) = session
            .active_interactions()
            .iter()
            .find(|card| card.id() == id)
            .cloned()
        else {
            return false;
        };
        let Some(owned_fd) = mcp_call.connection.dup_for_handover() else {
            return false;
        };
        let holder_agent_id = match &pending.holder {
            DecisionHolder::User => None,
            DecisionHolder::Agent(holder) => Some(holder.clone()),
        };
        let handover = WaitingToolCallHandover {
            interaction_id: id.to_owned(),
            session_id: pending.session_id.clone(),
            card_type: registration.card_type.clone(),
            interaction: card,
            kind: registration.kind.clone(),
            json_rpc_id: mcp_call.json_rpc_id.clone(),
            tool_name: mcp_call.tool_name.clone(),
            socket_fd: owned_fd.as_raw_fd(),
            deadline_unix_ms: registration.deadline_unix_ms,
            agent_id: pending
                .agent_lifetime
                .as_ref()
                .map(|lifetime| lifetime.agent_id.clone()),
            prompt_id: pending
                .agent_lifetime
                .as_ref()
                .and_then(|lifetime| lifetime.prompt_id.clone()),
            native_turn_id: pending
                .agent_lifetime
                .as_ref()
                .and_then(|lifetime| lifetime.native_turn_id.clone()),
            provider_run_id: pending
                .agent_lifetime
                .as_ref()
                .and_then(|lifetime| lifetime.provider_run_id.clone()),
            kernel_operation_owner: pending.kernel_operation_owner.clone(),
            holder_agent_id,
            holder_tenure: pending.holder_tenure,
            goal_approval: pending.goal_approval.clone(),
        };
        if !crate::hot_reload::hand_over_waiting_tool_call(handover, owned_fd) {
            return false;
        }
        registration.handed_over.store(true, Ordering::SeqCst);
        // Row 1216: the next kernel binds the adopted card to the agent's work again.
        if let Some(wake) = pending.answer_wake.as_deref() {
            let _ = self.durable_state_store.agent_lifecycle(
                crate::durable_state::agent_lifecycle::Operation::SettleSupersededWake {
                    id: wake.into(),
                },
            );
        }
        self.pending_interactions.write().remove(id);
        // Drop the old responder without sending a resolution; the old HTTP handler sees
        // `handed_over == true`, disarms its drop guard, and stays silent until `mcp_task` stops.
        let _ = pending
            .responder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        true
    }
}

impl KernelRuntimeOwnedState {
    pub(super) fn has_adopted_waiting_tool_call(
        &self,
        session_id: &str,
        interaction_id: &str,
    ) -> bool {
        self.pending_interactions
            .write()
            .get(interaction_id)
            .is_some_and(|pending| {
                pending.session_id == session_id
                    && pending.belongs_to(&self.session_store)
                    && pending
                        .waiting_tool_call
                        .as_ref()
                        .is_some_and(|registration| registration.adopted_from_hot_reload)
            })
    }
}

#[cfg(unix)]
impl KernelRuntimeState {
    /// Adopts waiting blocking card calls handed over across a hot reload (`SIGUSR2`). Must run
    /// before `spawn_durable_restart_recovery` so restart recovery sees each adopted card as live
    /// instead of ending its prompt as unanswerable.
    pub(crate) fn adopt_handed_over_waiting_tool_calls(
        &self,
        action_runner: Option<ActionCardRunner>,
    ) {
        let calls = crate::hot_reload::take_waiting_tool_calls();
        if calls.is_empty() {
            return;
        }
        let mut watch_browser = false;
        for call in calls {
            if self.adopt_one_waiting_tool_call(call, action_runner.clone()) {
                watch_browser = true;
            }
        }
        if watch_browser {
            self.resume_browser_region_cards();
        }
    }

    fn claim_existing_vault_unlock_for_agent(
        &self,
        claim_holder: Option<&str>,
    ) -> Option<super::runtime_vault_unlock_state::VaultUnlockGuard> {
        let vault_config = self
            .owned
            .config_projection
            .snapshot()
            .user_config
            .credential_vault;
        if vault_config.backend != crate::config::CredentialVaultBackend::CharioxEncrypted {
            return None;
        }
        let vault_path = super::runtime_vault_unlock_state::expand_vault_path(&vault_config.path);
        let holder = claim_holder.unwrap_or("adopted-blocking-secret");
        super::runtime_vault_unlock_state::VaultUnlockGuard::for_existing_unlock(vault_path, holder)
            .ok()
            .flatten()
    }

    fn adopt_one_waiting_tool_call(
        &self,
        call: WaitingToolCallHandover,
        action_runner: Option<ActionCardRunner>,
    ) -> bool {
        use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};

        // SAFETY: `hot_reload::receive` transferred exclusive ownership of this inherited fd.
        let owned_fd = unsafe { OwnedFd::from_raw_fd(call.socket_fd) };
        let provider_handed_over = match (call.provider_run_id.as_deref(), call.agent_id.as_deref())
        {
            (Some(run_id), Some(agent_id)) => {
                crate::hot_reload::is_handed_over_run_for_agent(run_id, &call.session_id, agent_id)
            }
            (Some(run_id), None) => crate::hot_reload::is_handed_over_run(run_id),
            (None, Some(agent_id)) => {
                crate::hot_reload::provider_handed_over(&call.session_id, agent_id)
            }
            (None, None) => false,
        };
        if !provider_handed_over {
            crate::logging::warn_with_fields(
                "hot_reload.waiting_card",
                "skipping handed-over waiting card whose provider run did not hand over",
                serde_json::json!({
                    "interaction_id": call.interaction_id,
                    "session_id": call.session_id,
                    "agent_id": call.agent_id,
                    "provider_run_id": call.provider_run_id,
                }),
            );
            // Dropping `owned_fd` closes the inherited socket cleanly without adopting into
            // `pending_interactions`, so `spawn_durable_restart_recovery` settles the turn via
            // `unanswerable_local_prompts`.
            return false;
        }
        let std_stream = std::net::TcpStream::from(owned_fd);
        if let Err(error) = std_stream.set_nonblocking(true) {
            crate::logging::warn_with_fields(
                "hot_reload.waiting_card",
                "could not make handed-over MCP socket non-blocking",
                serde_json::json!({
                    "interaction_id": call.interaction_id,
                    "error": error.to_string(),
                }),
            );
            return false;
        }
        let stream = match tokio::net::TcpStream::from_std(std_stream) {
            Ok(stream) => stream,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "hot_reload.waiting_card",
                    "could not adopt handed-over MCP socket",
                    serde_json::json!({
                        "interaction_id": call.interaction_id,
                        "error": error.to_string(),
                    }),
                );
                return false;
            }
        };

        let raw_fd = stream.as_raw_fd();
        let conn_handover = Arc::new(crate::transport::mcp_server::McpConnectionHandover::new(
            raw_fd,
        ));
        let handed_over = Arc::new(AtomicBool::new(false));
        let registration = WaitingToolCallRegistration {
            kind: call.kind.clone(),
            card_type: call.card_type.clone(),
            deadline_unix_ms: call.deadline_unix_ms,
            handed_over: Arc::clone(&handed_over),
            adopted_from_hot_reload: true,
            mcp_call: Some(crate::transport::mcp_server::McpCallContext {
                connection: Arc::clone(&conn_handover),
                json_rpc_id: call.json_rpc_id.clone(),
                tool_name: call.tool_name.clone(),
            }),
        };

        let has_view = call.interaction.view().is_some();
        let (tx, rx) = tokio::sync::oneshot::channel();

        let Some(pending_lifetime) =
            self.owned
                .adopt_waiting_tool_call_interaction(&call, registration, tx)
        else {
            let mut stream = stream;
            let json_rpc_id = call.json_rpc_id;
            let interaction_id = call.interaction_id;
            let kind = call.kind;
            tokio::spawn(async move {
                let result = Ok(interrupted_tool_result(&kind, &interaction_id));
                let _ = crate::transport::mcp_server::write_adopted_tool_call_response(
                    &mut stream,
                    json_rpc_id,
                    result,
                )
                .await;
            });
            return false;
        };

        let mut vault_unlock = if matches!(call.kind, WaitingToolCallKind::BlockingSecret { .. }) {
            self.claim_existing_vault_unlock_for_agent(call.agent_id.as_deref())
        } else {
            None
        };
        if let Some(guard) = vault_unlock.as_mut() {
            guard.disarm_when(Arc::clone(&handed_over));
        }

        if let Some(deadline_ms) = call.deadline_unix_ms {
            let state = self.clone();
            let timeout_session_id = call.session_id.clone();
            let timeout_interaction_id = call.interaction_id.clone();
            let timeout_handed_over = Arc::clone(&handed_over);
            tokio::spawn(async move {
                let remaining_ms = deadline_ms.saturating_sub(crate::session::unix_epoch_ms());
                if remaining_ms > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(remaining_ms)).await;
                }
                if timeout_handed_over.load(Ordering::SeqCst) {
                    return;
                }
                let _ = state
                    .timeout_runtime_interaction(&timeout_session_id, &timeout_interaction_id)
                    .await;
            });
        }

        let state = self.clone();
        let session_id = call.session_id;
        let interaction_id = call.interaction_id;
        let json_rpc_id = call.json_rpc_id;
        let kind = call.kind;
        let provider_run_id = call.provider_run_id;
        let agent_id = call.agent_id;
        tokio::spawn(async move {
            // Declare `stream` BEFORE `_fd_guard` so `_fd_guard` drops first and marks the socket
            // closed before `stream` drops its OS fd.
            let mut stream = stream;
            let _fd_guard = crate::transport::mcp_server::ConnectionFdGuard::new(conn_handover);
            let vault_unlock = vault_unlock;
            let _claude_wait = provider_run_id
                .as_deref()
                .map(crate::provider::begin_claude_runtime_tool_wait);
            // Row 1216: an adopted question outlives its call as it did before the reload; a
            // secret or action card still closes with its call.
            let (mut card, rx) = if matches!(kind, WaitingToolCallKind::Popup { .. }) {
                let card = state.card_call(
                    &session_id,
                    agent_id.as_deref(),
                    &interaction_id,
                    "Question",
                    rx,
                    Some(Arc::clone(&handed_over)),
                );
                (Some(card), None)
            } else {
                (None, Some(rx))
            };
            let _close =
                card.is_none().then(
                    || super::runtime_vault_unlock_state::CloseInteractionOnDrop {
                        state: state.clone(),
                        session_id: session_id.clone(),
                        interaction_id: interaction_id.clone(),
                        handed_over: Some(Arc::clone(&handed_over)),
                    },
                );
            let answer = async {
                match (card.as_mut(), rx) {
                    (Some(card), _) => card.answer().await,
                    (None, Some(rx)) => rx.await,
                    (None, None) => {
                        unreachable!("an adopted call waits on its card or its receiver")
                    }
                }
            };
            let resolution = tokio::select! {
                res = answer => match res {
                    Ok(resolution) => resolution,
                    Err(_) if handed_over.load(Ordering::SeqCst) => return,
                    Err(_) if state.owned.kernel_stopping.load(Ordering::SeqCst) => {
                        PendingInteractionResolution {
                            status: RESTART_INTERRUPTED_STATUS,
                            choice_id: None,
                            reply: Some(RESTART_INTERRUPTED_MESSAGE.into()),
                            withdrawn: false,
                        }
                    }
                    Err(_) => return,
                },
                () = wait_for_tcp_peer_close(&stream) => {
                    return;
                }
            };
            let result = finish_adopted_waiting_tool_call(
                &state,
                action_runner,
                &kind,
                &interaction_id,
                &pending_lifetime,
                vault_unlock.as_ref(),
                resolution,
            )
            .await;
            // Release any single-use Vault unlock before delivering the MCP response, matching
            // `dispatch_credential_runtime_tool_call` so the Vault is already relocked when the
            // caller receives the result.
            drop(vault_unlock);
            let _ = crate::transport::mcp_server::write_adopted_tool_call_response(
                &mut stream,
                json_rpc_id,
                result,
            )
            .await;
        });

        has_view
    }
}

#[cfg(unix)]
async fn wait_for_tcp_peer_close(stream: &tokio::net::TcpStream) {
    let mut byte = [0u8; 1];
    match stream.peek(&mut byte).await {
        Ok(0) | Err(_) => {}
        Ok(_) => std::future::pending::<()>().await,
    }
}

#[cfg(unix)]
fn interrupted_tool_result(
    kind: &WaitingToolCallKind,
    interaction_id: &str,
) -> crate::transport::runtime_tools::RuntimeToolResult {
    let payload = match kind {
        WaitingToolCallKind::Popup { replaced } => {
            let mut payload = serde_json::json!({
                "interaction_id": interaction_id,
                "status": RESTART_INTERRUPTED_STATUS,
                "choice_id": serde_json::Value::Null,
                "reply": RESTART_INTERRUPTED_MESSAGE,
            });
            if let Some(replaced) = replaced {
                payload["replaced"] = replaced.clone().into();
            }
            payload
        }
        WaitingToolCallKind::BlockingSecret { credential, .. } => serde_json::json!({
            "credential_id": credential.id,
            "status": RESTART_INTERRUPTED_STATUS,
            "message": RESTART_INTERRUPTED_MESSAGE,
        }),
        WaitingToolCallKind::ActionCard { .. } => serde_json::json!({
            "interaction_id": interaction_id,
            "status": RESTART_INTERRUPTED_STATUS,
            "choice_id": serde_json::Value::Null,
            "reply": RESTART_INTERRUPTED_MESSAGE,
            "ran": false,
        }),
    };
    crate::transport::runtime_tools::RuntimeToolResult { ok: true, payload }
}

#[cfg(unix)]
async fn finish_adopted_waiting_tool_call(
    state: &KernelRuntimeState,
    action_runner: Option<ActionCardRunner>,
    kind: &WaitingToolCallKind,
    interaction_id: &str,
    pending_lifetime: &PendingInteraction,
    held_vault_unlock: Option<&super::runtime_vault_unlock_state::VaultUnlockGuard>,
    resolution: PendingInteractionResolution,
) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
    match kind {
        WaitingToolCallKind::Popup { replaced } => {
            let mut payload = serde_json::json!({
                "interaction_id": interaction_id,
                "status": super::tool_dispatch::popup_status(
                    resolution.status,
                    resolution.choice_id.as_deref(),
                ),
                "choice_id": resolution.choice_id,
                "reply": resolution.reply,
            });
            if let Some(replaced) = replaced {
                payload["replaced"] = replaced.clone().into();
            }
            Ok(crate::transport::runtime_tools::RuntimeToolResult { ok: true, payload })
        }
        WaitingToolCallKind::BlockingSecret {
            credential,
            overwrite,
        } => {
            if resolution.status == RESTART_INTERRUPTED_STATUS {
                return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                    ok: true,
                    payload: serde_json::json!({
                        "credential_id": credential.id,
                        "status": RESTART_INTERRUPTED_STATUS,
                        "message": resolution.reply.unwrap_or_else(|| RESTART_INTERRUPTED_MESSAGE.into()),
                    }),
                });
            }
            if resolution.status == "timed_out" {
                return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                    ok: true,
                    payload: serde_json::json!({
                        "credential_id": credential.id,
                        "status": "timed_out",
                    }),
                });
            }
            if resolution.choice_id.as_deref() != Some("secret") {
                return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                    ok: true,
                    payload: serde_json::json!({
                        "credential_id": credential.id,
                        "status": "cancelled",
                    }),
                });
            }
            let secret = zeroize::Zeroizing::new(resolution.reply.ok_or_else(|| {
                DaemonError::LocalTransport {
                    operation: "runtime_tool_request_credential_secret",
                    message: "credential secret interaction resolved without a secret".to_string(),
                }
            })?);
            let _fallback_vault_unlock = if held_vault_unlock
                .is_some_and(super::runtime_vault_unlock_state::VaultUnlockGuard::still_unlocked)
            {
                None
            } else {
                state.claim_existing_vault_unlock_for_agent(
                    pending_lifetime
                        .agent_lifetime
                        .as_ref()
                        .map(|lifetime| lifetime.agent_id.as_str()),
                )
            };
            let service = state.home_runtime_secret_service()?;
            let registry = crate::credential::CharioxCredentialRegistry::user()?;
            let result = state
                .upsert_observed_vault_credential(
                    &service,
                    &registry,
                    (**credential).clone(),
                    secret.as_str(),
                    *overwrite,
                )
                .await?;
            Ok(crate::transport::runtime_tools::RuntimeToolResult {
                ok: true,
                payload: serde_json::json!({
                    "credential_id": result.credential_id,
                    "status": "stored",
                }),
            })
        }
        WaitingToolCallKind::ActionCard {
            owner_user_id,
            request,
        } => {
            if resolution.status != "answered"
                || resolution.choice_id.as_deref() != Some(super::APPROVE_CHOICE_ID)
            {
                let mut payload = serde_json::json!({
                    "interaction_id": interaction_id,
                    "status": if resolution.choice_id.as_deref() == Some("cancel") {
                        "cancelled"
                    } else {
                        resolution.status
                    },
                    "choice_id": resolution.choice_id,
                    "ran": false,
                });
                if resolution.status == RESTART_INTERRUPTED_STATUS {
                    payload["reply"] = resolution
                        .reply
                        .unwrap_or_else(|| RESTART_INTERRUPTED_MESSAGE.into())
                        .into();
                }
                return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                    ok: true,
                    payload,
                });
            }
            if !state.owned.agent_interaction_is_live(pending_lifetime) {
                return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                    ok: true,
                    payload: serde_json::json!({
                        "interaction_id": interaction_id,
                        "status": "withdrawn",
                        "ran": false,
                    }),
                });
            }
            let Some(runner) = action_runner else {
                return Ok(interrupted_tool_result(kind, interaction_id));
            };
            let payload = match runner(
                format!("card-action:{interaction_id}"),
                owner_user_id.clone(),
                (**request).clone(),
            )
            .await
            {
                Ok(response) => serde_json::json!({
                    "interaction_id": interaction_id,
                    "status": "answered",
                    "choice_id": super::APPROVE_CHOICE_ID,
                    "ran": true,
                    "response": response,
                }),
                Err(error) => serde_json::json!({
                    "interaction_id": interaction_id,
                    "status": "answered",
                    "choice_id": super::APPROVE_CHOICE_ID,
                    "ran": false,
                    "error": crate::secret_redaction::redact_secrets(&error.to_string()),
                }),
            };
            Ok(crate::transport::runtime_tools::RuntimeToolResult { ok: true, payload })
        }
    }
}

#[cfg(all(test, unix))]
#[path = "waiting_tool_call_handover_tests.rs"]
mod tests;
