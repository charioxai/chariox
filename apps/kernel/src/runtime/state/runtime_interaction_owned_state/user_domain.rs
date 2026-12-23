//! Unattached kernel decisions in the same PendingInteraction authority and
//! resolution lock as Room decisions. Empty routing scope is not a Session.
use super::*;
use crate::session::{RuntimeInteraction, RuntimeInteractionKind};

impl KernelRuntimeOwnedState {
    /// Called under the shared interaction mutation/admission guards.
    pub(super) fn register_user_domain_interaction(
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

    pub(in crate::runtime::state) fn user_domain_interactions(
        &self,
        owner: &str,
    ) -> Vec<RuntimeInteraction> {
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
    pub(super) fn resolve_user_domain_interaction_locked(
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
            },
        );
        Ok(())
    }

    pub(super) fn finish_user_domain_interaction(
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::DaemonApp, config::DaemonConfig, runtime::router::CommandRouter,
        session::RuntimeInteractionChoice,
    };

    fn fixture() -> KernelRuntimeState {
        let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
        assert!(app.sessions().list_sessions().is_empty());
        CommandRouter::with_interactive_capacity(
            std::sync::Arc::new(tokio::sync::Mutex::new(app)),
            1,
        )
        .runtime_state()
    }
    fn interaction(id: &str) -> RuntimeInteraction {
        RuntimeInteraction::for_kernel_operation(
            id,
            format!("fixture:{id}"),
            "Decide",
            "Fixture",
            vec![RuntimeInteractionChoice::new("deny", "Deny", "deny", None)],
        )
    }
    #[tokio::test]
    async fn detached_decisions_share_owner_authority_and_cleanup() {
        let state = fixture();
        let mut receivers = Vec::new();
        for number in 0..8 {
            receivers.push(
                state
                    .create_kernel_operation_interaction(
                        crate::runtime::state::InteractionSurface::named(
                            "provider_native_permission",
                        ),
                        "",
                        "alice",
                        interaction(&format!("detached-{number}")),
                    )
                    .await
                    .unwrap(),
            );
        }
        assert_eq!(state.owned.user_domain_interactions("alice").len(), 8);
        assert!(state.owned.user_domain_interactions("bob").is_empty());
        assert!(state
            .resolve_terminal_runtime_interaction("", "detached-0", "deny", None, Some("bob"))
            .await
            .is_err());
        assert!(state
            .resolve_terminal_runtime_interaction(
                "wrong-session",
                "detached-0",
                "deny",
                None,
                Some("alice")
            )
            .await
            .is_err());
        assert!(state
            .resolve_terminal_runtime_interaction("", "detached-0", "unknown", None, Some("alice"))
            .await
            .is_err());
        state
            .resolve_terminal_runtime_interaction("", "detached-0", "deny", None, Some("alice"))
            .await
            .unwrap();
        let resolved = receivers.remove(0).await.unwrap();
        assert_eq!(resolved.choice_id.as_deref(), Some("deny"));
        assert!(state
            .resolve_terminal_runtime_interaction("", "detached-0", "deny", None, Some("alice"))
            .await
            .is_err());
        // Expiry uses the same shared sweep and consumes no default approval.
        state
            .owned
            .pending_interactions
            .write()
            .get_mut("detached-1")
            .unwrap()
            .kernel_operation_deadline = Some(std::time::Instant::now());
        state.owned.sweep_kernel_operation_interactions(false);
        assert_eq!(receivers.remove(0).await.unwrap().status, "timed_out");
        // Abandoned receivers release slots; shutdown clears the remainder.
        drop(receivers.remove(0));
        state.owned.sweep_kernel_operation_interactions(false);
        assert_eq!(state.owned.user_domain_interactions("alice").len(), 5);
        state.owned.sweep_kernel_operation_interactions(true);
        for receiver in receivers {
            assert_eq!(receiver.await.unwrap().status, "timed_out");
        }
        assert!(state.owned.user_domain_interactions("alice").is_empty());
        assert!(state.owned.session_store.list_sessions().is_empty());
    }
    /// MP-08 / MP-09 / MP-10 / MP-11: the enrolled owner hosts its App validation in its room made
    /// before enrollment (`local`), not in a more recently used room of someone else.
    #[test]
    fn app_validation_of_the_enrolled_owner_is_hosted_in_its_pre_enrollment_room() {
        let state = fixture();
        let mut config = state.owned.config_projection.snapshot();
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            user_id: "enrolled".into(),
            ..Default::default()
        });
        state.owned.config_projection.update(config);
        let room = |id: &str, owner: &str, prompt_at_ms: u64| {
            let mut room = crate::session::RuntimeSession::new(
                id,
                crate::session::ProjectId::test(),
                None,
                "workspace",
                "worktree",
                "machine",
                "kernel",
            );
            room.set_owner_user_id(owner);
            room.add_member(
                "enrolled",
                Some(owner.into()),
                crate::session::CollaborationLevel::Full,
            );
            room.note_prompt_sent_at("agent", prompt_at_ms);
            state.owned.session_store.write().restore_session(room);
        };
        room("own-room", crate::session::DEFAULT_LOCAL_USER_ID, 1);
        room("shared-room", "bob", u64::MAX / 2);
        assert_eq!(
            state.validation_session("enrolled").as_deref(),
            Some("own-room")
        );
        // A user who is not the enrolled owner keeps the most recently used room.
        assert_eq!(
            state.validation_session("bob").as_deref(),
            Some("shared-room")
        );
    }
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    #[tokio::test]
    async fn native_user_views_route_decisions_outside_an_existing_room() {
        let state = fixture();
        let mut room = crate::session::RuntimeSession::new(
            "unrelated-room",
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "kernel",
        );
        room.set_owner_user_id("alice");
        state.owned.session_store.write().restore_session(room);
        assert_eq!(
            state.validation_session("alice").as_deref(),
            Some("unrelated-room")
        );
        let binding = crate::runtime::app_views::AppViewBinding {
            owner: "alice".into(),
            installation: "todo".into(),
            generation: 1,
            logical_tab: None,
            panel: Default::default(),
        };
        let view = state
            .app_control()
            .user_views()
            .open("alice", binding, "a")
            .unwrap();
        assert_eq!(state.validation_session("alice").as_deref(), Some(""));
        assert_eq!(state.validation_session("bob"), None);
        state
            .app_control()
            .user_views()
            .close("alice", &view.view_id);
        assert_eq!(
            state.validation_session("alice").as_deref(),
            Some("unrelated-room")
        );
    }
}
