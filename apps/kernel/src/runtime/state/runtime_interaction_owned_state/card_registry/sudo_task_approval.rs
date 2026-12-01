//! The registered sudo approval card: what the person grants, stated before the request.
use super::{InteractionRequest, InteractionSurface};
use crate::session::{RuntimeInteraction, RuntimeInteractionChoice};

impl InteractionRequest {
    /// `requester`: who asks when it is not the person themself.
    pub(in crate::runtime::state) fn sudo_task_approval(
        id: &str,
        requester: Option<&str>,
        (agent, session, request): (&str, &str, &str),
        timeout_sec: u64,
    ) -> Self {
        let title = requester.map_or_else(
            || "Run one request with sudo".to_owned(),
            |name| format!("{name} wants to run one request with sudo"),
        );
        let message = format!(
            "Agent: {agent}\nSession: {session}\nRequest: {request}\n\nSudo allows critical approvals across this kernel for this request and its continuations after waits, until the work ends, the window expires or the owner revokes it. Unrelated prompts stay outside it."
        );
        Self(
            InteractionSurface::named("sudo_task_approval"),
            RuntimeInteraction::for_kernel_operation(
                id,
                id,
                title,
                message,
                vec![
                    RuntimeInteractionChoice::new("refuse", "Refuse", "refuse", None),
                    RuntimeInteractionChoice::new("approve", "Approve", "approve", None)
                        .requiring_passkey(),
                ],
            )
            .with_timeout_sec(timeout_sec),
        )
    }
}
