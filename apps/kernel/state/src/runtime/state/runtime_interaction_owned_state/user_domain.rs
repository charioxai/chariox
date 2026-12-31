// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Unattached kernel decisions in the same PendingInteraction authority and
//! resolution lock as Room decisions. Empty routing scope is not a Session.
use super::*;
use crate::session::{RuntimeInteraction, RuntimeInteractionKind};

impl KernelRuntimeOwnedState {
    /// Called under the shared interaction mutation/admission guards.
    pub fn register_user_domain_interaction(
        &self,
        kind: super::InteractionSurface,
        interaction: RuntimeInteraction,
        responder: tokio::sync::oneshot::Sender<super::super::PendingInteractionResolution>,
        owner: Option<&str>,
    ) -> Result<(), DaemonError> {
        let owner =
            owner.ok_or_else(|| interaction_error("Unattached decisions require an owner"))?;
        let is_app_install = interaction.app_install().is_some();
        let valid_timeout = if is_app_install {
            interaction
                .timeout_sec()
                .is_none_or(|seconds| (1..=3600).contains(&seconds))
        } else {
            interaction
                .timeout_sec()
                .is_some_and(|seconds| (1..=3600).contains(&seconds))
        };
        // The one question with a typed answer: the folder an App asks for. Its path is taken by
        // `GrantAppFolder`, so a reply here still names one of the card's own choices.
        let is_folder_request = interaction.folder_request().is_some();
        if interaction.agent_id().is_some()
            || interaction.kernel_operation_id().is_none()
            || (interaction.kind() != RuntimeInteractionKind::Permission && !is_folder_request)
            || interaction.default_on_timeout().is_some()
            || (interaction.custom_choice().is_some() && !is_folder_request)
            || !valid_timeout
        {
            return Err(interaction_error("Invalid unattached kernel decision"));
        }
        super::card_registry::admit_scoped_card(kind, &interaction, &responder)?;
        let mut pending = self.pending_interactions.write();
        if pending.contains_key(interaction.id())
            || pending.values().any(|p| {
                p.belongs_to(&self.session_store)
                    && p.user_domain_interaction
                        .as_ref()
                        .is_some_and(|existing| existing.subject() == interaction.subject())
            })
        {
            return Err(interaction_error(INTERACTION_ALREADY_PENDING));
        }
        let popup = super::super::passkey_prompts::passkey_prompt_for_scope(
            "",
            None,
            &interaction,
            crate::session::unix_epoch_ms(),
        )?;
        let id = interaction.id().to_owned();
        let deadline = interaction
            .timeout_sec()
            .map(|timeout| std::time::Instant::now() + std::time::Duration::from_secs(timeout));
        pending.insert(
            id.clone(),
            super::super::PendingInteraction {
                codex_approval_transfer: None,
                checking_answer: Default::default(),
                waiting_tool_call: None,
                goal_approval: None,
                async_task_id: None,
                answer_wake: None,
                session_id: String::new(),
                session_store_identity: self.session_store.weak_identity(),
                agent_lifetime: None,
                kernel_operation_owner: Some(owner.into()),
                terminal_credential_owner: None,
                kernel_operation_deadline: deadline,
                passkey_prompt: popup.clone(),
                holder: super::super::DecisionHolder::User,
                holder_tenure: 0,
                kernel_wide_interaction: None,
                user_domain_interaction: Some(interaction),
                responder: std::sync::Arc::new(std::sync::Mutex::new(Some(responder))),
            },
        );
        drop(pending);
        if popup.is_some() {
            self.passkey_prompts.forget_answered("", &id);
            self.passkey_prompts.record_change();
        }
        self.app_control.user_views().record_change(owner);
        self.person_inbox_changes.record_change();
        Ok(())
    }

    pub fn user_domain_interactions(&self, owner: &str) -> Vec<RuntimeInteraction> {
        self.pending_interactions
            .write()
            .values()
            .filter(|p| {
                p.belongs_to(&self.session_store)
                    && p.kernel_operation_owner.as_deref() == Some(owner)
            })
            .filter(|p| {
                let open = match p.kernel_operation_deadline {
                    Some(d) => std::time::Instant::now() < d,
                    None => p
                        .user_domain_interaction
                        .as_ref()
                        .is_some_and(|i| i.app_install().is_some()),
                };
                open && !p.nobody_waits()
            })
            .filter_map(|p| p.user_domain_interaction.clone())
            .collect()
    }

    /// The caller already holds the shared mutation lock and has checked
    /// owner, deadline, kernel identity and the passkey verifier.
    pub fn resolve_user_domain_interaction_locked(
        &self,
        id: &str,
        interaction: &RuntimeInteraction,
        choice: &str,
        passkey_verified: bool,
        take_host: bool,
    ) -> Result<(), DaemonError> {
        if take_host
            && !interaction.kernel_operation_id().is_some_and(|subject| {
                subject
                    .strip_prefix("host_action:")
                    .is_some_and(|op| id == format!("app_host_{op}"))
            })
        {
            return Err(interaction_error("Not an owner-bound App host offer"));
        }
        if choice == "accept_host_action" && !take_host {
            return Err(interaction_error(
                "App host actions use the dedicated terminal acceptance path",
            ));
        }
        if matches!(choice, "choose_files" | "save_file") {
            return Err(interaction_error(
                "Choosing a file is done in the client's file chooser, not by a reply",
            ));
        }
        // Host offers advertise Accept for clients to send the dedicated request, and Decline. The owner-bound
        // dedicated take path is their sole acceptance authority, as in Rooms.
        let (choice_id, reply) = if take_host {
            (
                "accept_host_action".to_owned(),
                "accept_host_action".to_owned(),
            )
        } else {
            let choice = interaction
                .choice(choice)
                .ok_or_else(|| interaction_error("Unknown decision choice"))?;
            if choice.requires_passkey() && !passkey_verified {
                return Err(super::super::critical_approval_passkey::passkey_error(
                    super::super::critical_approval_passkey::PASSKEY_REQUIRED,
                    "approving this critical action needs your Chariox passkey",
                ));
            }
            (choice.id().to_owned(), choice.reply().to_owned())
        };
        let pending = self
            .pending_interactions
            .write()
            .remove(id)
            .ok_or_else(|| interaction_error("interaction is no longer pending"))?;
        self.finish_user_domain_interaction(
            &pending,
            id,
            super::super::PendingInteractionResolution {
                status: "answered",
                choice_id: Some(choice_id),
                reply: Some(reply),
                withdrawn: false,
                files: Vec::new(),
                site_login: false,
            },
        );
        Ok(())
    }

    pub fn finish_user_domain_interaction(
        &self,
        pending: &super::super::PendingInteraction,
        id: &str,
        resolution: super::super::PendingInteractionResolution,
    ) {
        if pending.passkey_prompt.is_some() {
            if resolution.status == "answered" {
                self.passkey_prompts.record_answered("", id);
            } else {
                self.passkey_prompts.record_change();
            }
        }
        if let Some(owner) = &pending.kernel_operation_owner {
            self.app_control.user_views().record_change(owner);
        }
        self.person_inbox_changes.record_change();
        if let Some(sender) = pending
            .responder
            .lock()
            .expect("interaction responder")
            .take()
        {
            let _ = sender.send(resolution);
        }
    }
}
