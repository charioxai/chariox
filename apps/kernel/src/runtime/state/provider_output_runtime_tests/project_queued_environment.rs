//! MP-08/MP-10/MP-11: queued ordinary turns use fresh Project inputs on the native thread.
use super::*;
use crate::project_environment::*;

#[derive(Clone, Copy)]
enum Case {
    Refresh,
    SynchronousCompletion,
    ReplacementFailure,
    VaultCancellation,
    PromotionRetry,
}

#[tokio::test]
async fn run_case_cases() {
    {
        eprintln!("case: mp08_mp10_mp11_queued_project_refresh_preserves_native_conversation");
        run_case(Case::Refresh).await;
    }
    {
        eprintln!("case: mp08_mp10_mp11_queued_project_replacement_failure_preserves_queue");
        run_case(Case::ReplacementFailure).await;
    }
    {
        eprintln!("case: mp08_mp10_mp11_queued_project_vault_cancellation_ends_the_queued_prompt");
        run_case(Case::VaultCancellation).await;
    }
    {
        eprintln!("case: mp08_mp10_mp11_queued_project_synchronous_completion_defers_activation");
        run_case(Case::SynchronousCompletion).await;
    }
    {
        eprintln!("case: ordinary_submission_retries_failed_project_promotion_in_fifo_order");
        run_case(Case::PromotionRetry).await;
    }
}

async fn run_case(case: Case) {
    crate::test_support::isolated_env_test!();
    use std::os::unix::fs::PermissionsExt;
    #[cfg(test)]
    let _env = crate::env_lock::lock();
    let workspace = crate::test_support::TestWorktree::new("queued-project-native-refresh");
    let fixture_dir = crate::test_temp_dir::TestTempDir::new("queued-project-codex-fixture");
    let mut config = crate::config::DaemonConfig::for_tests();
    let fixture = fixture_dir.path().join("codex-fixture.py");
    std::fs::write(
        &fixture,
        include_str!("project_queued_environment_fixture.py"),
    )
    .unwrap();
    std::fs::set_permissions(&fixture, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("CHARIOX_CODEX_BIN", &fixture);
    std::env::set_var("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT", "1");
    let vault_path = config
        .private_runtime_state_root()
        .join("vault")
        .join("project-vault.json");
    if matches!(case, Case::VaultCancellation | Case::PromotionRetry) {
        config.user_config.credential_vault.path = vault_path.to_string_lossy().into_owned();
        crate::secret::unlock_chariox_encrypted_vault(
            &vault_path,
            "synthetic-fixture-passphrase",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
    } else {
        config.user_config.credential_vault.backend =
            crate::config::CredentialVaultBackend::ProcessMemory;
    }
    let mut app = crate::test_support::bootstrap_authenticated_app(config).unwrap();
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(workspace.session_request())
        .unwrap();
    let agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "codex")
                .with_model("fixture-model"),
        )
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "project-queue-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let state_root = app.config().private_runtime_state_root();
    save_record(&state_root, &session, 0, "APP_LABEL=before");
    app.launch_provider(
        crate::provider::LaunchProviderRequest::new(
            session.id(),
            "codex",
            "codex",
            "default",
            "fixture-model",
        )
        .with_agent_id(agent.id()),
    )
    .unwrap();
    let first = app
        .submit_prompt(
            session.id(),
            attachment.id(),
            Some(agent.id()),
            "remember first native turn",
            Vec::new(),
        )
        .unwrap();
    let crate::session::PromptSubmissionOutcome::Started { prompt: first } = first else {
        panic!("first ordinary turn must start");
    };
    let second = app
        .submit_prompt(
            session.id(),
            attachment.id(),
            Some(agent.id()),
            "continue that native conversation",
            Vec::new(),
        )
        .unwrap();
    let crate::session::PromptSubmissionOutcome::Queued { prompt: queued } = second else {
        panic!("second ordinary turn must queue during the first");
    };
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    wait_for_prompt_delivery(&runtime, session.id(), agent.id(), first.id()).await;
    let first_run = runtime
        .owned
        .provider_store
        .get_run_for_agent(session.id(), agent.id())
        .unwrap();
    if !matches!(case, Case::PromotionRetry) {
        save_record(&state_root, &session, 1, "APP_LABEL=after");
    }
    if matches!(case, Case::ReplacementFailure) {
        std::fs::remove_file(&fixture).unwrap();
    }
    if matches!(case, Case::VaultCancellation) {
        crate::secret::lock_chariox_encrypted_vault(&vault_path).unwrap();
    }
    // A record the kernel cannot read fails the promotion without ending the prompt.
    let unreadable_record = matches!(case, Case::PromotionRetry).then(|| {
        let record = std::fs::read_dir(state_root.join("project-environment"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "json")
            })
            .expect("the Project's saved Environment");
        let saved = std::fs::read(&record).unwrap();
        std::fs::write(&record, b"not json").unwrap();
        (record, saved)
    });
    if matches!(case, Case::SynchronousCompletion) {
        let completion = runtime
            .owned
            .complete_local_prompt_with_queued_advance(
                session.id(),
                agent.id(),
                Some(first_run.id()),
                &queued,
            )
            .unwrap()
            .unwrap();
        assert!(completion.completion.started_next.is_none());
        let state = runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap();
        assert!(state.active_prompt_for_agent(agent.id()).is_none());
        assert_eq!(
            state.queued_prompts_for_agent(agent.id()).unwrap()[0].id(),
            queued.id()
        );
        let mut dispatches = WorkflowPromptDispatches::default();
        dispatches
            .project_queue_promotions
            .push((session.id().to_string(), agent.id().to_string()));
        runtime.spawn_workflow_prompt_dispatches(dispatches);
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let sequence = runtime
                    .owned
                    .session_projection
                    .session_change_sequence(session.id());
                if runtime
                    .owned
                    .session_store
                    .get_session(session.id())
                    .unwrap()
                    .active_prompt_for_agent(agent.id())
                    .is_some()
                {
                    break;
                }
                runtime
                    .owned
                    .session_projection
                    .wait_for_session_change_after(session.id(), sequence)
                    .await;
            }
        })
        .await
        .unwrap();
    }
    let settle =
        runtime.settle_owned_provider_prompt(session.id(), first_run.id(), true, false, true);
    let settlement = if matches!(case, Case::SynchronousCompletion) {
        crate::app::ProviderRunExitSessionSummary {
            had_active_prompt: false,
            cancelled_prompt: false,
            started_next_prompt: true,
        }
    } else if matches!(case, Case::VaultCancellation) {
        let cancel = async {
            loop {
                let sequence = runtime
                    .owned
                    .session_projection
                    .session_change_sequence(session.id());
                let state = runtime
                    .owned
                    .session_store
                    .get_session(session.id())
                    .unwrap();
                if let Some(interaction) = state
                    .active_interactions()
                    .iter()
                    .find(|i| i.id().starts_with("vault-unlock-"))
                {
                    assert!(
                        state.active_prompt_for_agent(agent.id()).is_none(),
                        "the first turn settles before Vault unlock"
                    );
                    assert_eq!(
                        state.queued_prompts_for_agent(agent.id()).unwrap()[0].id(),
                        queued.id()
                    );
                    runtime
                        .answer_terminal_runtime_interaction(
                            session.id(),
                            interaction.id(),
                            "cancel",
                            None,
                            Some(session.owner_user_id()),
                            None,
                            None,
                            Some(crate::local::KernelConnectionClass::Terminal),
                        )
                        .await
                        .unwrap();
                    break;
                }
                runtime
                    .owned
                    .session_projection
                    .wait_for_session_change_after(session.id(), sequence)
                    .await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(settle, cancel).0
        })
        .await
        .unwrap()
        .unwrap()
    } else {
        settle.await.unwrap()
    };
    if matches!(case, Case::PromotionRetry) {
        assert!(!settlement.started_next_prompt);
        let retained = runtime
            .owned
            .provider_store
            .get_run_for_agent(session.id(), agent.id())
            .unwrap();
        assert_eq!(retained.id(), first_run.id());
        assert_eq!(retained.state(), crate::provider::ProviderRunState::Running);
        assert!(runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap()
            .active_prompt_for_agent(agent.id())
            .is_none());
        // Resolve the temporary preparation failure without replacing the run or
        // changing its Project revision. Only an ordinary submission retries it.
        let (record, saved) = unreadable_record.expect("set for this case");
        std::fs::write(record, saved).unwrap();
        let submitted = runtime
            .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
                session_id: session.id().into(),
                prompt: crate::session::PromptQueueItem::new(
                    "normal-retry",
                    attachment.id(),
                    agent.id(),
                    "newer ordinary request",
                    crate::session::PromptStatus::Queued,
                ),
                force_queue: false,
                refresh_projection: true,
            })
            .await
            .unwrap();
        assert!(matches!(
            submitted.outcome,
            crate::session::PromptSubmissionOutcome::Queued { .. }
        ));
        assert!(submitted.dispatch.is_none());
        let promoted = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let sequence = runtime
                    .owned
                    .session_projection
                    .session_change_sequence(session.id());
                let state = runtime
                    .owned
                    .session_store
                    .get_session(session.id())
                    .unwrap();
                if let Some(active) = state.active_prompt_for_agent(agent.id()) {
                    break active.clone();
                }
                runtime
                    .owned
                    .session_projection
                    .wait_for_session_change_after(session.id(), sequence)
                    .await;
            }
        })
        .await;
        // Stop the isolated fixture even on the fail-first timeout.
        if promoted.is_err() {
            app.lock()
                .await
                .end_agent_provider_run(session.id(), agent.id())
                .unwrap();
        }
        let older =
            promoted.expect("normal submission must restart the failed idle backlog promotion");
        assert_eq!(older.prompt(), queued.prompt());
        wait_for_prompt_delivery(&runtime, session.id(), agent.id(), older.id()).await;
        let next = runtime
            .settle_owned_provider_prompt(session.id(), first_run.id(), true, false, true)
            .await
            .unwrap();
        assert!(next.started_next_prompt);
        let state = runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap();
        let newer = state.active_prompt_for_agent(agent.id()).unwrap();
        assert_eq!(newer.prompt(), "newer ordinary request");
        wait_for_prompt_delivery(&runtime, session.id(), agent.id(), newer.id()).await;
        assert_eq!(
            runtime
                .owned
                .provider_store
                .get_run_for_agent(session.id(), agent.id())
                .unwrap()
                .id(),
            first_run.id()
        );
        app.lock()
            .await
            .end_agent_provider_run(session.id(), agent.id())
            .unwrap();
        let native: serde_json::Value =
            serde_json::from_slice(&std::fs::read(fixture.with_extension("json")).unwrap())
                .unwrap();
        let turns = native["threads"]["native-thread-1"].as_array().unwrap();
        assert_eq!(
            turns.len(),
            3,
            "older then newer are delivered exactly once"
        );
        assert!(turns[1]["input"].to_string().contains(queued.prompt()));
        assert!(turns[2]["input"]
            .to_string()
            .contains("newer ordinary request"));
        assert_eq!(turns[1]["project_label"], "before");
        assert!(native["resumes"].as_array().unwrap().is_empty());
        return;
    }
    if matches!(case, Case::ReplacementFailure | Case::VaultCancellation) {
        app.lock()
            .await
            .end_agent_provider_run(session.id(), agent.id())
            .unwrap();
        let state = runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap();
        assert!(!settlement.started_next_prompt);
        assert!(state.active_prompt_for_agent(agent.id()).is_none());
        if matches!(case, Case::VaultCancellation) {
            // The owner declined the Vault unlock the queued prompt needed: that prompt ends.
            let (_, queued_now) = runtime
                .owned
                .prompt_state_owner
                .state_parts(&state, agent.id());
            assert!(
                queued_now.is_empty(),
                "a cancelled Vault unlock left {} prompts queued behind an idle agent",
                queued_now.len()
            );
        } else {
            let backlog = state.queued_prompts_for_agent(agent.id()).unwrap();
            assert_eq!(backlog.len(), 1);
            assert_eq!(backlog[0].id(), queued.id());
            assert_eq!(backlog[0].prompt(), queued.prompt());
        }
        let native: serde_json::Value =
            serde_json::from_slice(&std::fs::read(fixture.with_extension("json")).unwrap())
                .unwrap();
        assert_eq!(
            native["threads"]["native-thread-1"]
                .as_array()
                .unwrap()
                .len(),
            1,
            "no stale queued turn may reach the provider"
        );
        assert!(runtime
            .owned
            .operational_history_store
            .load_prompt_settlement_event(session.id(), agent.id(), first.id())
            .unwrap()
            .is_some());
        return;
    }
    assert!(settlement.started_next_prompt);
    let refreshed = runtime
        .owned
        .provider_store
        .get_run_for_agent(session.id(), agent.id())
        .unwrap();
    if refreshed.id() == first_run.id() {
        app.lock()
            .await
            .end_agent_provider_run(session.id(), agent.id())
            .unwrap();
    }
    assert_ne!(
        refreshed.id(),
        first_run.id(),
        "changed Project values must replace the idle process before queued dispatch"
    );
    assert_ne!(
        refreshed.project_environment_revision(),
        first_run.project_environment_revision()
    );
    // The fixture writes its state before acknowledging turn/start. Waiting for
    // durable delivery avoids reading its JSON while write_text truncates it.
    // Queue activation assigns a new mirror id; acknowledge that active item.
    let state = runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap();
    let active = state.active_prompt_for_agent(agent.id()).unwrap();
    assert_eq!(active.created_at_ms(), queued.created_at_ms());
    assert_eq!(active.source_attachment_id(), queued.source_attachment_id());
    assert_eq!(active.prompt(), queued.prompt());
    wait_for_prompt_delivery(&runtime, session.id(), agent.id(), active.id()).await;
    app.lock()
        .await
        .end_agent_provider_run(session.id(), agent.id())
        .unwrap();
    let native: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fixture.with_extension("json")).unwrap()).unwrap();
    assert_eq!(
        native["threads"].as_object().unwrap().len(),
        1,
        "no blank conversation may be created"
    );
    let turns = native["threads"]["native-thread-1"].as_array().unwrap();
    assert_eq!(
        turns.len(),
        2,
        "both native turns must be delivered exactly once"
    );
    assert_eq!(turns[0]["project_label"], "before");
    assert_eq!(turns[1]["project_label"], "after");
    assert_eq!(
        turns[1]["previous"][0], turns[0],
        "the second turn must retain the first native turn"
    );
    assert_eq!(native["resumes"], serde_json::json!(["native-thread-1"]));
}

async fn wait_for_prompt_delivery(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    prompt_id: &str,
) {
    let completions = runtime.owned.provider_store.run_actor_completion_signal();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            // Capture before draining/checking so an early completion cannot be lost.
            let sequence = completions.sequence();
            runtime.owned.reap_structured_prompt_jobs();
            if runtime
                .owned
                .session_store
                .get_session(session_id)
                .unwrap()
                .active_prompt_for_agent(agent_id)
                .is_some_and(|prompt| {
                    prompt.id() == prompt_id
                        && prompt.durable_delivery_phase()
                            == Some(crate::session::DurablePromptDeliveryPhase::Delivered)
                })
            {
                break;
            }
            completions.wait_for_change_after(sequence).await;
        }
    })
    .await
    .expect("provider must acknowledge delivery of the matching native turn");
}

/// The Secret keeps the Vault in play for the launch, so the queued turn waits for it like a real one.
fn save_record(
    state_root: &std::path::Path,
    session: &crate::session::RuntimeSession,
    revision: u64,
    variables: &str,
) {
    ProjectEnvironmentStore::new(state_root)
        .save(
            session.project_id(),
            revision,
            ProjectEnvironmentRecord {
                schema: PROJECT_ENVIRONMENT_SCHEMA,
                variables: variables.into(),
                secrets: vec!["SYNTHETIC_TOKEN".into()],
                ..Default::default()
            },
        )
        .unwrap();
}
