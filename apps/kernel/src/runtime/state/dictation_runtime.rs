//! Kernel dictation requests; the service owns the model, uploads and transcription.
use super::*;
use crate::local::{DictationCommand, DictationResult};

impl KernelRuntimeState {
    pub(crate) async fn dictation_request(
        &self,
        command_context: &crate::runtime::command::KernelCommand,
        owner: &str,
        command: DictationCommand,
        from_device_screen: bool,
    ) -> Result<DictationResult, DaemonError> {
        let needs_resolution = matches!(
            command,
            DictationCommand::Transcribe { .. } | DictationCommand::TranscribePartial { .. }
        );
        let (provider, auto_selected) = if needs_resolution {
            let initial_vault = self
                .owned
                .config_projection
                .snapshot()
                .user_config
                .credential_vault;
            self.owned
                .dictation
                .resolved_service(owner, Some(&initial_vault))
        } else {
            (self.owned.dictation.selected_service(), false)
        };
        let remote = provider != crate::local::DictationProvider::Local;
        let _vault_unlock = if let DictationCommand::Transcribe { context, .. } = &command {
            if remote && !auto_selected {
                if let Some(context) = context {
                    let session = self.owned.session_store.get_session(&context.session_id)?;
                    if !self.acts_for_room_owner(&session, owner) {
                        return Err(DaemonError::RelayTransport {
                            operation: "dictation",
                            code: "dictation_context_invalid".into(),
                            message: "Dictation can only open a Vault prompt in your own Room."
                                .into(),
                            retryable: false,
                        });
                    }
                }
                Some(
                    self.ensure_vault_unlocked_for_command_context(
                        command_context,
                        context.as_ref().map(|context| context.session_id.as_str()),
                        context.as_ref().map(|context| context.agent_id.as_str()),
                        "dictation",
                    )
                    .await
                    .map_err(|_| DaemonError::RelayTransport {
                        operation: "dictation",
                        code: "dictation_vault_locked".into(),
                        message: "Unlock your kernel's Vault, then try dictation again.".into(),
                        retryable: false,
                    })?,
                )
            } else {
                None
            }
        } else {
            None
        };
        // Unlock can wait for human input; resolve the Vault configuration only after that wait.
        let config = self
            .owned
            .config_projection
            .snapshot()
            .user_config
            .credential_vault;
        self.owned
            .dictation
            .handle_with_resolution(
                owner,
                command,
                Some(config),
                provider,
                auto_selected,
                from_device_screen,
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::{DictationContext, DictationProvider, DictationRequest, LocalDaemonRequest};

    // MP-08 / MP-09 / MP-10 / MP-11: the enrolled owner dictates into its room made before
    // enrollment under `local`; anyone else still cannot open a Vault prompt there.
    #[test]
    fn the_enrolled_owner_dictates_into_a_room_made_before_enrollment() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            user_id: "kernel-owner".into(),
            realm_id: "test-realm".into(),
            ..Default::default()
        });
        let harness = crate::local::test_support::LocalRouterTestHarness::with_config(config);
        let request = harness
            .fixture_session_request("dictation-enrolled-owner")
            .with_owner_user_id(crate::session::DEFAULT_LOCAL_USER_ID);
        let (session, agent) = harness.with_app_mut(|app| {
            crate::app::KernelSessionService::new(app)
                .create_session(request)
                .unwrap()
        });
        let state = harness.runtime_state();
        harness
            .block_on_test_task(state.owned.dictation.handle(
                "kernel-owner",
                DictationCommand::SetService {
                    service: DictationProvider::Openai,
                },
            ))
            .unwrap();
        let command = DictationCommand::Transcribe {
            upload_id: "missing".into(),
            context: Some(DictationContext {
                session_id: session.id().into(),
                agent_id: agent.id().into(),
            }),
        };
        let request = LocalDaemonRequest::Dictation(DictationRequest {
            command: command.clone(),
        });
        let caller = crate::runtime::command::KernelCommand::from_local_request(
            "dictation-enrolled-owner",
            None,
            None,
            &request,
        );
        let refused_context = |user: &str| {
            harness.block_on_test_task(async {
                // Past the Room check the request may wait for the Vault; that wait is admission.
                tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    state.dictation_request(&caller, user, command.clone(), false),
                )
                .await
                .is_ok_and(|reply| {
                    matches!(reply, Err(DaemonError::RelayTransport { code, .. }) if code == "dictation_context_invalid")
                })
            })
        };
        assert!(!refused_context("kernel-owner"));
        assert!(refused_context("guest"));
    }

    #[test]
    fn dictation_service_change_during_vault_unlock_does_not_consume_the_recording() {
        let root = crate::test_support::TestWorktree::new("dictation-unlock-service");
        let path = root.path().join("vault.json");
        crate::secret::create_chariox_encrypted_vault_for_test(&path, "synthetic-passphrase")
            .unwrap();
        let mut config = crate::config::DaemonConfig::for_tests();
        config.user_config.credential_vault.backend =
            crate::config::CredentialVaultBackend::CharioxEncrypted;
        config.user_config.credential_vault.path = path.display().to_string();
        config.user_config.credential_vault.unlock_policy =
            crate::config::CredentialVaultUnlockPolicy::KernelInit;
        let harness = crate::local::test_support::LocalRouterTestHarness::with_config(config);
        let request = harness
            .fixture_session_request("dictation-unlock-service")
            .with_owner_user_id("alice");
        let (session, agent) = harness.with_app_mut(|app| {
            crate::app::KernelSessionService::new(app)
                .create_session(request)
                .unwrap()
        });
        let state = harness.runtime_state();
        harness
            .block_on_test_task(state.owned.dictation.handle(
                "alice",
                DictationCommand::SetService {
                    service: DictationProvider::Openai,
                },
            ))
            .unwrap();
        use base64::Engine as _;
        let chunk = base64::engine::general_purpose::STANDARD.encode(vec![1_u8; 16_000]);
        harness
            .block_on_test_task(state.owned.dictation.handle(
                "alice",
                DictationCommand::AppendAudio {
                    upload_id: "pending".into(),
                    offset: 0,
                    pcm_base64: chunk,
                },
            ))
            .unwrap();
        let command = DictationCommand::Transcribe {
            upload_id: "pending".into(),
            context: Some(DictationContext {
                session_id: session.id().into(),
                agent_id: agent.id().into(),
            }),
        };
        let request = LocalDaemonRequest::Dictation(DictationRequest {
            command: command.clone(),
        });
        let caller = crate::runtime::command::KernelCommand::from_local_request(
            "dictation-wait",
            None,
            None,
            &request,
        );
        let reply = harness.block_on_test_task(async {
            let pending = state.dictation_request(&caller, "alice", command, false);
            tokio::pin!(pending);
            let interaction = tokio::select! {
                result = &mut pending => panic!("must wait for Vault: {result:?}"),
                result = tokio::time::timeout(std::time::Duration::from_secs(2), async {
                    loop {
                        let current = state.owned.session_store.get_session(session.id()).unwrap();
                        if let Some(interaction) = current.active_interaction_for_agent(agent.id()) { break interaction.clone() }
                        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                    }
                }) => result.expect("Vault interaction"),
            };
            state.owned.dictation.handle("alice", DictationCommand::SetService { service: DictationProvider::Local }).await.unwrap();
            state.owned.resolve_runtime_interaction(session.id(), interaction.id(), "unlock_kernel", Some("synthetic-passphrase"), Some("alice"), false).unwrap();
            pending.await
        });
        assert!(
            matches!(reply, Err(DaemonError::RelayTransport { code, .. }) if code == "dictation_service_changed")
        );
        // Appending at the previous offset proves the pending request did not consume the upload.
        harness
            .block_on_test_task(state.owned.dictation.handle(
                "alice",
                DictationCommand::AppendAudio {
                    upload_id: "pending".into(),
                    offset: 16_000,
                    pcm_base64: base64::engine::general_purpose::STANDARD.encode([1_u8; 2]),
                },
            ))
            .unwrap();
    }

    #[test]
    fn row1360_dictation_request_auto_selects_openai_from_shared_voice_vault_key() {
        let root = crate::test_support::TestWorktree::new("dictation-r1360-runtime");
        let path = root.path().join("vault.json");
        crate::secret::create_chariox_encrypted_vault_for_test(&path, "synthetic-passphrase")
            .unwrap();
        crate::secret::unlock_chariox_encrypted_vault(
            &path.display().to_string(),
            "synthetic-passphrase",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        let mut config = crate::config::DaemonConfig::for_tests();
        config.user_config.credential_vault.backend =
            crate::config::CredentialVaultBackend::CharioxEncrypted;
        config.user_config.credential_vault.path = path.display().to_string();
        config.user_config.credential_vault.unlock_policy =
            crate::config::CredentialVaultUnlockPolicy::KernelInit;
        crate::secret::RuntimeSecretService::with_vault_config(
            Vec::new(),
            &config.user_config.credential_vault,
        )
        .unwrap()
        .set_vault_secret(
            &crate::voice::vault_key("alice", crate::voice::VoiceProvider::Openai).unwrap(),
            "synthetic-openai-voice-key",
        )
        .unwrap();
        let harness = crate::local::test_support::LocalRouterTestHarness::with_config(config);
        let state = harness.runtime_state();
        let command = DictationCommand::Status;
        let request = LocalDaemonRequest::Dictation(DictationRequest {
            command: command.clone(),
        });
        let caller = crate::runtime::command::KernelCommand::from_local_request(
            "dictation-r1360-status",
            None,
            None,
            &request,
        );
        let DictationResult::Status { status: alice } = harness
            .block_on_test_task(state.dictation_request(&caller, "alice", command.clone(), false))
            .unwrap()
        else {
            panic!("alice status")
        };
        assert_eq!(alice.service, DictationProvider::Openai);
        assert!(alice.configured);
        assert_eq!(alice.key_state, crate::local::DictationKeyState::Saved);
        let DictationResult::Status { status: bob } = harness
            .block_on_test_task(state.dictation_request(&caller, "bob", command, false))
            .unwrap()
        else {
            panic!("bob status")
        };
        assert_eq!(bob.service, DictationProvider::Local);
        let _ = crate::secret::lock_chariox_encrypted_vault(&path.display().to_string());
    }
}
