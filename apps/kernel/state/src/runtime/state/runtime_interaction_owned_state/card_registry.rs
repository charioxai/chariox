// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Admission for owner-facing interactions. RuntimeInteraction is also wire
//! data, so possessing a presentation does not authorize publishing it.

use super::*;
#[cfg(test)]
use crate::session::RuntimeInteractionKind;
use crate::session::{RuntimeInteraction, RuntimeInteractionChoice, RuntimeSession};

pub mod kernel_access;
pub mod live_room_interaction;
pub mod machine_acquisition;
pub mod question;
pub mod sudo_task_approval;
pub use kernel_access::KernelAccessAgentOrigin;
pub use live_room_interaction::LiveRoomInteraction;

pub use chariox_kernel_base::boundary_helpers::{
    antigravity_native_permission_card, antigravity_native_question_card,
};

/// Example folder path shown in the empty folder-request input field.
pub fn app_folder_path_example(app_id: Option<&str>) -> &'static str {
    if app_id == Some("com.chariox.music") {
        "~/Music"
    } else {
        "~/Documents/Notes"
    }
}

/// Registered kernel-owned App folder-request card definition (`card_action`).
/// Carries canonical title, Decline + Approve folder path choices, `installation_id`,
/// and structured `folder_request` metadata (`operation_id`, `installation_id`, `path`, `mode`).
pub fn app_folder_request_card(
    operation_id: &str,
    installation_id: &str,
    app_id: Option<&str>,
    names: &crate::runtime::state::app_request_card::AppRequestNames,
    reason: &str,
    path: Option<String>,
    mode: crate::local::AppFolderAccessMode,
) -> RuntimeInteraction {
    let copy = |key: &str, values: &[(&str, &str)]| names.copy("card_action", key, values);
    let mut message = copy(
        match mode {
            crate::local::AppFolderAccessMode::ReadOnly => "app_folder_message_read",
            crate::local::AppFolderAccessMode::ReadWrite => "app_folder_message_write",
        },
        &[],
    );
    // The App's own words, said as such.
    if !reason.trim().is_empty() {
        message.push_str("\n\n");
        message.push_str(&copy("app_folder_reason", &[("reason", reason.trim())]));
    }
    RuntimeInteraction::for_kernel_operation(
        format!("app_folder_request_{operation_id}"),
        format!("folder_grant:{operation_id}"),
        copy("app_folder_title", &[]),
        message,
        vec![RuntimeInteractionChoice::new(
            "decline",
            copy("app_folder_decline", &[]),
            "deny",
            Some(crate::session::RuntimeInteractionChoiceStyle::Secondary),
        )],
    )
    .with_question_reply(
        crate::session::RuntimeInteractionCustomChoice::new(
            "approve_folder",
            copy("app_folder_approve", &[]),
            Some(app_folder_path_example(app_id).to_string()),
            Some(1),
            Some(4096),
        )
        .with_description(copy("app_folder_path", &[])),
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
pub enum InteractionSurface {
    Card(&'static str),
    PaneStatus,
    Hidden,
}

impl InteractionSurface {
    pub const fn named(name: &'static str) -> Self {
        Self::Card(name)
    }
    pub fn native(interaction: &RuntimeInteraction) -> Result<Self, DaemonError> {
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

    pub const fn name(self) -> &'static str {
        match self {
            Self::Card(name) => name,
            Self::PaneStatus => "pane status",
            Self::Hidden => "hidden operation",
        }
    }
    pub const fn is_card(self) -> bool {
        matches!(self, Self::Card(_))
    }
    pub const fn is_visible(self) -> bool {
        !matches!(self, Self::Hidden)
    }
    pub fn present(self, interaction: RuntimeInteraction) -> RuntimeInteraction {
        match self {
            Self::Card(name) => interaction.with_card_type(name),
            Self::PaneStatus => interaction.with_pane_status(),
            Self::Hidden => interaction.hidden(),
        }
    }
}

/// A producer names its individual type. The presentation remains
/// untrusted until the normal registration path has validated its authority.
pub struct InteractionRequest(pub InteractionSurface, pub RuntimeInteraction);

pub fn require_registered_type(interaction: &RuntimeInteraction) -> Result<(), DaemonError> {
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
    pub fn account_copy_unlock(id: &str, timeout_sec: u64) -> Self {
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

pub fn interaction_presentation(card: &LiveRoomInteraction) -> &RuntimeInteraction {
    card.presentation()
}

#[cfg(unix)]
pub fn admit_restored_card(
    interaction: RuntimeInteraction,
) -> Result<LiveRoomInteraction, DaemonError> {
    require_registered_type(&interaction)?;
    Ok(LiveRoomInteraction::admitted(interaction))
}

pub fn admit_scoped_card(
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
    pub fn admit_room_interaction(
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

#[cfg(any(test, feature = "test-support"))]
#[test]
fn documented_types_match_the_authoritative_list() {
    let entries: Vec<serde_json::Value> = serde_json::from_str(include_str!(
        "../../../../../../../docs/runtime-card-types.json"
    ))
    .unwrap();
    let documentation = include_str!("../../../../../../../docs/RUNTIME_CARD_RULES.md");
    for entry in entries {
        assert!(documentation.contains(entry["type"].as_str().unwrap()));
    }
}

#[cfg(any(test, feature = "test-support"))]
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

#[cfg(any(test, feature = "test-support"))]
#[test]
fn opencode_closed_choice_form_card_passes_card_registry_admission() {
    let question = crate::provider::OpenCodeQuestionInfo {
        key: "allow".into(),
        question: "Allow OpenCode to search the web?".into(),
        header: Some("Web search".into()),
        options: vec![
            crate::provider::OpenCodeQuestionOption {
                value: "true".into(),
                label: "Yes".into(),
                description: None,
            },
            crate::provider::OpenCodeQuestionOption {
                value: "false".into(),
                label: "No".into(),
                description: None,
            },
        ],
        field_type: crate::provider::OpenCodeQuestionFieldType::Boolean,
        multiple: false,
        custom: false,
    };
    let card = crate::provider::build_opencode_question_interaction(
        "opencode-question-frm_websearch-0-0".into(),
        "agent-1",
        &question,
        0,
        1,
        &[],
    );
    assert_eq!(card.card_type(), "card_action");
    assert_eq!(card.kind(), RuntimeInteractionKind::Choice);
    assert!(card.custom_choice().is_none());
    let surface = InteractionSurface::native(&card)
        .expect("closed OpenCode form card must be admitted by card_registry");
    assert_eq!(surface.name(), "card_action");
}

#[cfg(any(test, feature = "test-support"))]
#[test]
fn row_2154_music_folder_request_card_uses_music_placeholder_and_other_apps_keep_notes() {
    let music_names = crate::runtime::state::app_request_card::AppRequestNames {
        app: "Music".to_string(),
        machine: "Desk".to_string(),
    };
    let music_card = app_folder_request_card(
        "op-music",
        "inst-music",
        Some("com.chariox.music"),
        &music_names,
        "Play songs from a folder",
        None,
        crate::local::AppFolderAccessMode::ReadOnly,
    );
    assert_eq!(
        music_card.custom_choice().and_then(|c| c.placeholder()),
        Some("~/Music")
    );

    let notes_names = crate::runtime::state::app_request_card::AppRequestNames {
        app: "Notes".to_string(),
        machine: "Desk".to_string(),
    };
    let notes_card = app_folder_request_card(
        "op-notes",
        "inst-notes",
        Some("com.chariox.notes"),
        &notes_names,
        "Save notes in a folder",
        None,
        crate::local::AppFolderAccessMode::ReadWrite,
    );
    assert_eq!(
        notes_card.custom_choice().and_then(|c| c.placeholder()),
        Some("~/Documents/Notes")
    );
}
