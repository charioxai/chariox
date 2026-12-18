//! Admission for owner-facing interactions. RuntimeInteraction is also wire
//! data, so possessing a presentation does not authorize publishing it.
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use crate::session::{
    bounded_display_text, unix_epoch_ms, NativeInteractionOrigin, RuntimeInteraction,
    RuntimeInteractionChoice, RuntimeInteractionCustomChoice, RuntimeInteractionKind,
    RuntimeInteractionLevel, RuntimeSession,
};

pub(crate) mod kernel_access;
mod live_room_interaction;
mod machine_acquisition;
mod question;
mod sudo_task_approval;
pub(in crate::runtime::state) use kernel_access::KernelAccessAgentOrigin;
pub(crate) use live_room_interaction::LiveRoomInteraction;

const ANTIGRAVITY_PERMISSION_ARGS_MAX_CHARS: usize = 600;
const ANTIGRAVITY_QUESTION_CUSTOM_CHOICE_ID: &str = "other";
const ANTIGRAVITY_QUESTION_CUSTOM_ANSWER_MAX_CHARS: usize = 4000;
static ANTIGRAVITY_QUESTION_SEQ: AtomicU64 = AtomicU64::new(1);

/// Registered native permission card definition for Antigravity ACP requests.
pub(crate) fn antigravity_native_permission_card(
    agent_id: &str,
    provider_title: Option<&str>,
    tool_name: &str,
    args_summary: &str,
    choices: Vec<RuntimeInteractionChoice>,
    origin: Option<NativeInteractionOrigin>,
) -> RuntimeInteraction {
    let title = provider_title
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| "Antigravity permission required".to_string());
    let message = if args_summary.trim().is_empty() {
        format!("Antigravity wants to run `{tool_name}`.")
    } else {
        let truncated =
            bounded_display_text(args_summary, ANTIGRAVITY_PERMISSION_ARGS_MAX_CHARS, true);
        format!("Antigravity wants to run `{tool_name}`:\n{truncated}")
    };
    RuntimeInteraction::new(
        format!("antigravity-permission-{}", unix_epoch_ms()),
        agent_id,
        RuntimeInteractionKind::Permission,
        RuntimeInteractionLevel::Warning,
        Some(title),
        message,
        choices,
        None,
        None,
        None,
    )
    .with_native_origin(origin)
}

/// Registered native input/question card definition for Antigravity ACP user questions.
/// Kept outside the sudo permission prefix and `Permission` kind so questions are never
/// auto-resolved as command permissions.
pub(crate) fn antigravity_native_question_card(
    agent_id: &str,
    provider_title: Option<&str>,
    choices: Vec<RuntimeInteractionChoice>,
    origin: Option<NativeInteractionOrigin>,
) -> RuntimeInteraction {
    let title = provider_title
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| "Antigravity question".to_string());
    let message = provider_title
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| "Choose an option to continue.".to_string());
    let seq = ANTIGRAVITY_QUESTION_SEQ.fetch_add(1, Ordering::Relaxed);
    RuntimeInteraction::new(
        format!("antigravity-question-{}-{seq}", unix_epoch_ms()),
        agent_id,
        RuntimeInteractionKind::Choice,
        RuntimeInteractionLevel::Info,
        Some(title),
        message,
        choices,
        Some(RuntimeInteractionCustomChoice::new(
            ANTIGRAVITY_QUESTION_CUSTOM_CHOICE_ID,
            "Other",
            None,
            Some(1),
            Some(ANTIGRAVITY_QUESTION_CUSTOM_ANSWER_MAX_CHARS),
        )),
        None,
        None,
    )
    .with_card_type("Question")
    .with_native_origin(origin)
}

/// Registered kernel-owned App folder-request card definition (`card_action`).
/// Carries canonical title, Decline + Approve folder path choices, `installation_id`,
/// and structured `folder_request` metadata (`operation_id`, `installation_id`, `path`, `mode`).
pub(crate) fn app_folder_request_card(
    operation_id: &str,
    installation_id: &str,
    app_name: &str,
    reason: &str,
    path: Option<String>,
    mode: crate::local::AppFolderAccessMode,
) -> RuntimeInteraction {
    let mode_label = match mode {
        crate::local::AppFolderAccessMode::ReadOnly => "read-only",
        crate::local::AppFolderAccessMode::ReadWrite => "read-write",
    };
    let display_name = {
        let trimmed = app_name.trim();
        if trimmed.is_empty() {
            installation_id
        } else {
            trimmed
        }
    };
    let trimmed_reason = reason.trim();
    let message = if trimmed_reason.is_empty() {
        format!("{display_name} asks for {mode_label} access to a folder on this machine.")
    } else {
        format!("{display_name} asks for {mode_label} access to a folder on this machine.\n\n{trimmed_reason}")
    };
    RuntimeInteraction::for_kernel_operation(
        format!("app_folder_request_{operation_id}"),
        format!("folder_grant:{operation_id}"),
        "Folder access request",
        message,
        vec![RuntimeInteractionChoice::new(
            "decline",
            "Decline",
            "deny",
            Some(crate::session::RuntimeInteractionChoiceStyle::Secondary),
        )],
    )
    .with_question_reply(
        crate::session::RuntimeInteractionCustomChoice::new(
            "approve_folder",
            "Approve",
            Some("~/Documents/Notes".to_string()),
            Some(1),
            Some(4096),
        )
        .with_description("Kernel folder path on this machine"),
    )
    .with_card_type("card_action")
    .with_installation_id(installation_id)
    .with_folder_request(crate::local::AppFolderRequestPresentation {
        operation_id: operation_id.to_string(),
        installation_id: installation_id.to_string(),
        path,
        mode,
    })
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum InteractionSurface {
    Card(&'static str),
    PaneStatus,
    Hidden,
}

impl InteractionSurface {
    pub(crate) const fn named(name: &'static str) -> Self {
        Self::Card(name)
    }
    pub(crate) fn native(interaction: &RuntimeInteraction) -> Result<Self, DaemonError> {
        if interaction.is_pane_status() {
            return Ok(Self::PaneStatus);
        }
        if interaction.is_hidden() {
            return Ok(Self::Hidden);
        }
        if !interaction.card_type().is_empty() {
            require_registered_type(interaction)?;
            return Ok(Self::Card(
                crate::session::runtime_card_type(interaction.card_type())
                    .expect("registered type"),
            ));
        }
        // A choice must carry its producer's individual type across the peer wire.
        // Guessing Question from an ID would mask a missing or lost registration.
        if interaction.kind() == crate::session::RuntimeInteractionKind::Choice {
            require_registered_type(interaction)?;
        }
        Ok(Self::named(crate::session::native_permission_card_type(
            interaction.id(),
        )))
    }

    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Card(name) => name,
            Self::PaneStatus => "pane status",
            Self::Hidden => "hidden operation",
        }
    }
    pub(super) const fn is_card(self) -> bool {
        matches!(self, Self::Card(_))
    }
    pub(super) const fn is_visible(self) -> bool {
        !matches!(self, Self::Hidden)
    }
    pub(in crate::runtime::state) fn present(
        self,
        interaction: RuntimeInteraction,
    ) -> RuntimeInteraction {
        match self {
            Self::Card(name) => interaction.with_card_type(name),
            Self::PaneStatus => interaction.with_pane_status(),
            Self::Hidden => interaction.hidden(),
        }
    }
}

/// A producer names its individual type. The presentation remains
/// untrusted until the normal registration path has validated its authority.
pub(in crate::runtime::state) struct InteractionRequest(
    pub InteractionSurface,
    pub RuntimeInteraction,
);

pub(super) fn require_registered_type(interaction: &RuntimeInteraction) -> Result<(), DaemonError> {
    if crate::session::runtime_card_class(interaction.card_type()).is_none() {
        tracing::error!(
            card_type = interaction.card_type(),
            interaction_id = interaction.id(),
            "card refused: unregistered type"
        );
        return Err(interaction_error("This card type is not registered. Keep the operation in its existing pane until its individual type is approved."));
    }
    if interaction.card_type() == "Question"
        && (interaction.kind() != crate::session::RuntimeInteractionKind::Choice
            || interaction.custom_choice().is_none())
    {
        return Err(interaction_error(
            "A Question has a free-text answer, with optional choices.",
        ));
    }
    Ok(())
}

impl InteractionRequest {
    pub(in crate::runtime::state) fn account_copy_unlock(id: &str, timeout_sec: u64) -> Self {
        Self(
            InteractionSurface::named("vault_unlock"),
            RuntimeInteraction::for_kernel_operation(
                id,
                id,
                "Vault unlock requested",
                "Unlock this kernel’s Vault to receive the copied login.",
                vec![crate::session::RuntimeInteractionChoice::new(
                    "cancel", "Cancel", "cancel", None,
                )],
            )
            .with_timeout_sec(timeout_sec),
        )
    }
}

fn stale(kind: InteractionSurface, id: &str) -> DaemonError {
    tracing::error!(presentation_type = kind.name(), interaction_id = %id, "card refused: no live requester");
    interaction_error("The requesting operation ended before its card could open")
}

pub(super) fn interaction_presentation(card: &LiveRoomInteraction) -> &RuntimeInteraction {
    card.presentation()
}

#[cfg(unix)]
pub(super) fn admit_restored_card(
    interaction: RuntimeInteraction,
) -> Result<LiveRoomInteraction, DaemonError> {
    require_registered_type(&interaction)?;
    Ok(LiveRoomInteraction::admitted(interaction))
}

pub(super) fn admit_scoped_card(
    kind: InteractionSurface,
    interaction: &RuntimeInteraction,
    responder: &tokio::sync::oneshot::Sender<super::super::PendingInteractionResolution>,
) -> Result<(), DaemonError> {
    if kind.is_card() {
        require_registered_type(interaction)?;
    }
    if responder.is_closed() {
        return Err(stale(kind, interaction.id()));
    }
    Ok(())
}

impl KernelRuntimeOwnedState {
    /// Called after the domain has admitted the request and while registration
    /// owns the session mutation. A renderable card cannot leave this boundary
    /// unless the requester is still live.
    pub(super) fn admit_room_interaction(
        &self,
        kind: InteractionSurface,
        interaction: RuntimeInteraction,
        pending: &super::super::PendingInteraction,
        session: &RuntimeSession,
        worker_live: bool,
    ) -> Result<LiveRoomInteraction, DaemonError> {
        if kind.is_card() {
            require_registered_type(&interaction)?;
        }
        if session.status() == crate::session::SessionStatus::Ended
            || pending.nobody_waits()
            || !worker_live
            || !self.agent_interaction_turn_is_live(pending, session)
        {
            return Err(stale(kind, interaction.id()));
        }
        Ok(LiveRoomInteraction::admitted(interaction))
    }
}

#[cfg(test)]
#[test]
fn documented_types_match_the_authoritative_list() {
    let entries: Vec<serde_json::Value> = serde_json::from_str(include_str!(
        "../../../../../../docs/runtime-card-types.json"
    ))
    .unwrap();
    let documentation = include_str!("../../../../../../docs/RUNTIME_CARD_RULES.md");
    for entry in entries {
        assert!(documentation.contains(entry["type"].as_str().unwrap()));
    }
}

#[cfg(test)]
#[test]
fn antigravity_native_question_card_passes_card_registry_admission() {
    let card = antigravity_native_question_card(
        "agent-1",
        Some("Which branch?"),
        vec![RuntimeInteractionChoice::new("main", "main", "main", None)],
        None,
    );
    assert_eq!(card.card_type(), "Question");
    assert_eq!(card.kind(), RuntimeInteractionKind::Choice);
    let custom = card
        .custom_choice()
        .expect("Question cards must provide a free-text custom choice");
    assert_eq!(custom.id(), "other");
    let surface = InteractionSurface::native(&card)
        .expect("antigravity_native_question_card must be admitted by card_registry");
    assert_eq!(surface.name(), "Question");
}
