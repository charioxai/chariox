//! Person cards: the router carries out the action of a card the person approved.
use super::CommandRouter;
use crate::error::DaemonError;
use crate::runtime::state::APPROVE_CHOICE_ID;
use crate::transport::runtime_tools::{RequestPopupArgs, RuntimeToolResult};

impl CommandRouter {
    /// A `request_popup` call that carries an `action`. The agent waits for the person's
    /// decision; on approval the kernel runs exactly the request the card described and
    /// returns its result. The person's passkey is the authority, not the agent's session. A
    /// request that only reads the asking agent's own Room (see `room_read`) runs at once and
    /// raises no card.
    pub(super) async fn dispatch_action_card(
        &self,
        run: crate::provider::RuntimeProviderRun,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let args: RequestPopupArgs =
            serde_json::from_value(arguments).map_err(|error| DaemonError::LocalTransport {
                operation: "runtime_tool_request_popup",
                message: format!("invalid tool arguments: {error}"),
            })?;
        if args.view.is_some() {
            return Err(DaemonError::LocalTransport {
                operation: "runtime_tool_request_popup",
                message: "an action card cannot also carry a browser view".into(),
            });
        }
        let action = args.action.ok_or_else(|| DaemonError::LocalTransport {
            operation: "runtime_tool_request_popup",
            message: "no action on this card".into(),
        })?;
        let request = crate::runtime::card_action::parse_card_action(action.request)?;
        if crate::runtime::card_action::room_read(&request) == Some(run.session_id()) {
            let agent = self.runtime_state.card_action_agent(&run)?;
            let payload = match self
                .run_card_action(
                    format!("read-only-action:{}", agent.id()),
                    &self.runtime_state.acting_user_of(&agent),
                    request,
                )
                .await
            {
                Ok(response) => {
                    serde_json::json!({"status": "answered", "ran": true, "response": response})
                }
                Err(error) => serde_json::json!({
                    "status": "answered",
                    "ran": false,
                    "error": crate::secret_redaction::redact_secrets(&error.to_string()),
                }),
            };
            return Ok(RuntimeToolResult { ok: true, payload });
        }
        // Row 405 leaves this card alone: the agent itself asked the person, so the person decides
        // (an owner's agent that wants no card calls chariox_kernel_request).
        let mut card = self
            .runtime_state
            .raise_action_card(&run, &request, args.timeout_sec)
            .await?;
        let interaction_id = card.interaction_id.clone();
        let resolution = card.decision().await?;
        if resolution.status != "answered"
            || resolution.choice_id.as_deref() != Some(APPROVE_CHOICE_ID)
        {
            let mut payload = serde_json::json!({
                "interaction_id": interaction_id,
                "status": if resolution.choice_id.as_deref() == Some("cancel") { "cancelled" } else { resolution.status },
                "choice_id": resolution.choice_id,
                "ran": false,
            });
            if let Some(reply) = resolution.reply {
                payload["reply"] = reply.into();
            }
            return Ok(RuntimeToolResult { ok: true, payload });
        }
        // Approval may race prompt cancellation after the pending card resolved.
        if !card.is_live() {
            return Ok(RuntimeToolResult {
                ok: true,
                payload: serde_json::json!({
                    "interaction_id": interaction_id, "status": "withdrawn", "ran": false,
                }),
            });
        }
        let payload = match self
            .run_card_action(
                format!("card-action:{interaction_id}"),
                &card.owner_user_id,
                request,
            )
            .await
        {
            Ok(response) => serde_json::json!({
                "interaction_id": interaction_id,
                "status": "answered",
                "choice_id": APPROVE_CHOICE_ID,
                "ran": true,
                "response": response,
            }),
            Err(error) => serde_json::json!({
                "interaction_id": interaction_id,
                "status": "answered",
                "choice_id": APPROVE_CHOICE_ID,
                "ran": false,
                "error": crate::secret_redaction::redact_secrets(&error.to_string()),
            }),
        };
        Ok(RuntimeToolResult { ok: true, payload })
    }

    /// Runs one request as the owner's terminal: the card's approval, or the read of the agent's own Room that needs none.
    async fn run_card_action(
        &self,
        caller_id: String,
        owner_user_id: &str,
        request: crate::local::LocalDaemonRequest,
    ) -> Result<crate::local::LocalDaemonResponse, DaemonError> {
        let mut caller = crate::runtime::command::KernelCaller::for_source(
            &crate::runtime::command::KernelCommandSource::LocalIpc,
        )
        .with_connection_class(crate::local::KernelConnectionClass::Terminal);
        caller.caller_id = caller_id.clone();
        caller.user_id = Some(owner_user_id.to_owned());
        let command = crate::runtime::command::KernelCommand::from_local_request_with_caller(
            caller_id,
            crate::runtime::command::KernelCommandSource::LocalIpc,
            caller,
            None,
            None,
            &request,
        );
        Box::pin(self.dispatch(command, request)).await
    }

    #[cfg(unix)]
    pub(crate) fn adopt_handed_over_waiting_tool_calls(self: &std::sync::Arc<Self>) {
        let weak = std::sync::Arc::downgrade(self);
        let runner: crate::runtime::state::ActionCardRunner =
            std::sync::Arc::new(move |caller_id, owner_user_id, request| {
                let weak = weak.clone();
                Box::pin(async move {
                    let router = weak.upgrade().ok_or_else(|| DaemonError::LocalTransport {
                        operation: "runtime_tool_request_popup",
                        message: "The card was interrupted by a restart: raise it again.".into(),
                    })?;
                    router
                        .run_card_action(caller_id, &owner_user_id, request)
                        .await
                })
            });
        self.runtime_state
            .adopt_handed_over_waiting_tool_calls(Some(runner));
    }
}
