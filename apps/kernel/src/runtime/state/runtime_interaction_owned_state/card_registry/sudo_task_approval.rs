//! The registered sudo approval card: what the person grants, stated before the request.
use super::{InteractionRequest, InteractionSurface};
use crate::session::{RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle};

impl InteractionRequest {
    /// `requester`: who asks when it is not the person themself. `durable_work`: the Room carries
    /// the agent's work across waits; without it sudo covers the first turn only
    /// (docs/KERNEL_SUDO.md). Scope and lifetime come first so a short terminal shows them.
    pub(in crate::runtime::state) fn sudo_task_approval(
        id: &str,
        requester: Option<&str>,
        machine: Option<&str>,
        (agent, session, request): (&str, &str, &str),
        durable_work: bool,
        timeout_sec: u64,
    ) -> Self {
        let machine = machine.and_then(super::kernel_access::sanitize_display_label);
        let target_suffix = machine
            .as_deref()
            .map(|name| format!(" on {name}"))
            .unwrap_or_default();
        let actor = {
            let trimmed = agent.trim();
            if trimmed.is_empty() {
                "this agent"
            } else {
                trimmed
            }
        };
        let who = requester
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .or_else(|| {
                let trimmed = agent.trim();
                (!trimmed.is_empty()).then_some(trimmed)
            });
        let title = who.map_or_else(
            || format!("Run one request with sudo{target_suffix}"),
            |name| format!("{name} asks to run one request with sudo{target_suffix}"),
        );
        let lifetime = if durable_work {
            "for this request, until the work ends"
        } else {
            "for this request's first turn only, until that turn ends"
        };
        let target_scope = machine.as_deref().unwrap_or("this machine");
        let machine_line = machine
            .as_deref()
            .map(|name| format!("Machine: {name}\n"))
            .unwrap_or_default();
        let message = format!(
            "Sudo lets {actor} run privileged commands on {target_scope} {lifetime}, the window runs out or you revoke it. You still answer any other approval cards.\n\n{machine_line}Agent: {agent}\nRoom: {session}\nRequest: {request}"
        );
        Self(
            InteractionSurface::named("sudo_task_approval"),
            RuntimeInteraction::for_kernel_operation(
                id,
                id,
                title,
                message,
                vec![
                    RuntimeInteractionChoice::new(
                        "refuse",
                        "Refuse",
                        "refuse",
                        Some(RuntimeInteractionChoiceStyle::Danger),
                    ),
                    RuntimeInteractionChoice::new(
                        "approve",
                        "Approve",
                        "approve",
                        Some(RuntimeInteractionChoiceStyle::Primary),
                    )
                    .requiring_passkey(),
                ],
            )
            .with_timeout_sec(timeout_sec),
        )
    }
}
