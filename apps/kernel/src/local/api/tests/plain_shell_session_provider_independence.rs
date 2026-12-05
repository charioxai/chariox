//! A plain shell session with no agent must not depend on any provider sign-in;
//! when an agent start does need an unauthenticated account, the refusal names
//! the agent (or default that chose the account), the account, and what to do.
use super::*;
use crate::provider::{OpenCodeProviderCatalog, OpenCodeProviderInfo, OpenCodeProviderModel};

fn opencode_go_catalog() -> OpenCodeProviderCatalog {
    OpenCodeProviderCatalog {
        all: vec![OpenCodeProviderInfo {
            id: "opencode-go".to_string(),
            name: "opencode-go".to_string(),
            remote_machine_aliases: Vec::new(),
            models: BTreeMap::from([(
                "kimi".to_string(),
                OpenCodeProviderModel {
                    id: "kimi".to_string(),
                    name: "kimi".to_string(),
                    status: "active".to_string(),
                    aliases: Vec::new(),
                    limit: None,
                    variants: BTreeMap::new(),
                    service_tiers: Vec::new(),
                    default_service_tier: None,
                },
            )]),
        }],
        default: BTreeMap::from([("opencode-go".to_string(), "kimi".to_string())]),
        connected: vec!["opencode-go".to_string()],
    }
}

fn codex_catalog() -> OpenCodeProviderCatalog {
    OpenCodeProviderCatalog {
        all: vec![OpenCodeProviderInfo {
            id: "codex".to_string(),
            name: "codex".to_string(),
            remote_machine_aliases: Vec::new(),
            models: BTreeMap::from([(
                "gpt-6.1-sol".to_string(),
                OpenCodeProviderModel {
                    id: "gpt-6.1-sol".to_string(),
                    name: "gpt-6.1-sol".to_string(),
                    status: "active".to_string(),
                    aliases: Vec::new(),
                    limit: None,
                    variants: BTreeMap::from([("high".to_string(), serde_json::json!({}))]),
                    service_tiers: Vec::new(),
                    default_service_tier: None,
                },
            )]),
        }],
        default: BTreeMap::from([("codex".to_string(), "gpt-6.1-sol".to_string())]),
        connected: vec!["codex".to_string()],
    }
}

fn ensure_unauthenticated_profile(
    harness: &LocalRouterTestHarness,
    provider: &str,
    label: &str,
    set_default: bool,
) -> crate::account_profile::ProviderAccountProfile {
    let LocalDaemonResponse::ProviderAccountProfilesListed { profiles, .. } = harness
        .dispatch(LocalDaemonRequest::ListProviderAccountProfiles(
            crate::local::api::ListProviderAccountProfilesRequest {
                provider: Some(provider.to_string()),
            },
        ))
        .expect("listing provider accounts should succeed")
    else {
        panic!("unexpected local response");
    };
    let profile = match profiles.into_iter().find(|profile| profile.label == label) {
        Some(existing) => existing,
        None => {
            let LocalDaemonResponse::ProviderAccountProfile { profile } = harness
                .dispatch(LocalDaemonRequest::CreateProviderAccountProfile(
                    crate::local::api::CreateProviderAccountProfileRequest {
                        provider: provider.to_string(),
                        label: label.to_string(),
                    },
                ))
                .expect("creating unauthenticated provider account should succeed")
            else {
                panic!("unexpected local response");
            };
            profile
        }
    };
    if set_default {
        harness
            .dispatch(LocalDaemonRequest::SetDefaultProviderAccountProfile(
                crate::local::api::SetDefaultProviderAccountProfileRequest {
                    provider: provider.to_string(),
                    account_profile: profile.profile_id.clone(),
                },
            ))
            .expect("setting default provider account should succeed");
    }
    profile
}

fn seed_catalog(
    harness: &LocalRouterTestHarness,
    provider: &str,
    family: &str,
    profile_id: &str,
    catalog: OpenCodeProviderCatalog,
) {
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    harness.with_app(|app| {
        let request = crate::local::GetProviderCatalogRequest {
            provider: Some(provider.to_string()),
            account_profiles: BTreeMap::from([(family.to_string(), profile_id.to_string())]),
            ..Default::default()
        };
        app.provider_catalog_projection_store().update_scoped(
            &crate::runtime::provider_catalog_control::provider_catalog_cache_key(owner, &request),
            catalog,
        );
    });
}

fn set_config(harness: &LocalRouterTestHarness, path: &str, value: &str) {
    harness
        .dispatch(LocalDaemonRequest::SetUserConfigValue(
            SetUserConfigValueRequest {
                path: path.to_string(),
                value: value.to_string(),
            },
        ))
        .expect("setting user config value should succeed");
}

#[test]
fn plain_shell_session_succeeds_with_unauthenticated_opencode_default() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("plain-shell-unauth-opencode");
    let harness = LocalRouterTestHarness::new();
    let profile = ensure_unauthenticated_profile(&harness, "opencode", "opencode-1", true);
    set_config(&harness, "providers.default", "opencode");
    seed_catalog(
        &harness,
        "opencode",
        "opencode",
        &profile.profile_id,
        opencode_go_catalog(),
    );

    // First with only providers.default = opencode (no configured model).
    harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("plain session creation with default opencode and no model must succeed");

    // Next with providers.model = opencode-go/kimi as well.
    set_config(&harness, "providers.model", "opencode-go/kimi");

    let LocalDaemonResponse::SessionCreated { session, .. } = harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("plain session creation with no agent must not depend on provider sign-in")
    else {
        panic!("unexpected local response");
    };

    let run = |operation| {
        harness.dispatch(LocalDaemonRequest::RunCommand(RunCommandRequest {
            target: CommandTarget::RoomWorkspace {
                session_id: session.id().to_string(),
            },
            acting_agent: None,
            operation,
        }))
    };
    let LocalDaemonResponse::RunCommand {
        result: RunCommandResult::ExecOpened { exec_id },
    } = run(RunCommandOperation::ExecOpen {
        command: vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            "printf shell-ok-613".to_string(),
        ],
        directory: None,
        timeout_ms: Some(5000),
        deadline_unix_ms: None,
        stdin_file: None,
    })
    .expect("shell command open must succeed in plain session")
    else {
        panic!("expected ExecOpened");
    };

    let mut cursor = 0;
    let mut stdout = Vec::new();
    loop {
        let LocalDaemonResponse::RunCommand {
            result: RunCommandResult::ExecOutput { output },
        } = run(RunCommandOperation::ExecRead {
            exec_id: exec_id.clone(),
            after_cursor: cursor,
            wait_ms: 2000,
        })
        .expect("shell command read must succeed")
        else {
            panic!("expected ExecOutput");
        };
        for chunk in output.chunks {
            use base64::Engine as _;
            if chunk.stream == crate::room_exec::ExecStream::Stdout {
                stdout.extend(
                    base64::engine::general_purpose::STANDARD
                        .decode(chunk.data_base64)
                        .unwrap(),
                );
            }
        }
        cursor = output.next_cursor;
        if let Some(outcome) = output.outcome {
            assert_eq!(outcome, crate::room_exec::ExecOutcome::Exited { code: 0 });
            break;
        }
    }
    assert_eq!(String::from_utf8(stdout).unwrap(), "shell-ok-613");
}

#[test]
fn starting_default_agent_on_unauthenticated_account_names_agent_default_and_account() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("default-agent-unauth-refusal");
    let harness = LocalRouterTestHarness::new();
    let profile = ensure_unauthenticated_profile(&harness, "opencode", "opencode-1", true);
    set_config(&harness, "providers.default", "opencode");
    set_config(&harness, "providers.model", "opencode-go/kimi");

    let LocalDaemonResponse::SessionCreated { session, agent, .. } = harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("plain session creation must succeed before an agent is started")
    else {
        panic!("unexpected local response");
    };
    let LocalDaemonResponse::SessionAttached { attachment, .. } = harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().to_string(),
                client_id: "plain-shell-test".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
        .expect("attaching to session should succeed")
    else {
        panic!("unexpected local response");
    };

    let error = harness
        .dispatch(LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            session_id: session.id().to_string(),
            attachment_id: attachment.id().to_string(),
            target_agent_id: Some(agent.id().to_string()),
            prompt: "hello".to_string(),
            attachments: Vec::new(),
        }))
        .expect_err("starting the default agent on an unauthenticated account must be refused");
    assert!(matches!(
        error,
        DaemonError::ProviderProfileRefused {
            reason: crate::error::ProviderProfileRefusal::Unauthenticated,
            ..
        }
    ));
    let mapped = crate::transport::kernel_protocol::map_kernel_error(&error);
    assert_eq!(mapped.code, "provider_profile_unauthenticated");
    let expected_name = agent.alias().unwrap_or_else(|| agent.agent_ref());
    assert!(
        mapped.message.contains(&format!("agent `{expected_name}`")),
        "refusal must name the agent: {}",
        mapped.message
    );
    assert!(
        mapped.message.contains("default opencode account"),
        "refusal must name the default that chose the account: {}",
        mapped.message
    );
    assert!(
        mapped.message.contains("opencode account `opencode-1`"),
        "refusal must name the account: {}",
        mapped.message
    );
    assert!(
        mapped
            .message
            .contains("choose Sign in for this account in Provider Accounts"),
        "refusal must explain what to do: {}",
        mapped.message
    );
    assert!(
        !mapped.message.contains(&profile.profile_id),
        "refusal must not expose internal profile_id: {}",
        mapped.message
    );
}

#[test]
fn spawning_named_agent_on_unauthenticated_account_names_agent_and_account() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("named-agent-unauth-refusal");
    let harness = LocalRouterTestHarness::new();
    let LocalDaemonResponse::SessionCreated { session, .. } = harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("session creation should succeed")
    else {
        panic!("unexpected local response");
    };

    let opencode_profile = ensure_unauthenticated_profile(&harness, "opencode", "opencode-1", true);
    let spawn_error = harness
        .dispatch(LocalDaemonRequest::SpawnAgent(SpawnAgentRequest {
            initial_task: None,
            peer_spawn: None,
            max_context_tokens: None,
            no_subscribe: false,
            account_profile: Some(opencode_profile.profile_id.clone()),
            session_id: session.id().to_string(),
            alias: Some("coder".to_string()),
            provider: Some("opencode".to_string()),
            model: Some("opencode-go/kimi".to_string()),
            effort: None,
            service_tier: None,
            execution_mode: None,
            permission_level: None,
            worktree_id: None,
            kernel_ref: None,
            slice_ref: None,
            worktree_placement: None,
            metaagent: false,
        }))
        .expect_err("spawning an agent on an unauthenticated opencode-go account must be refused");
    assert!(matches!(
        spawn_error,
        DaemonError::ProviderProfileRefused {
            reason: crate::error::ProviderProfileRefusal::Unauthenticated,
            ..
        }
    ));
    let mapped_spawn = crate::transport::kernel_protocol::map_kernel_error(&spawn_error);
    assert_eq!(mapped_spawn.code, "provider_profile_unauthenticated");
    assert!(
        mapped_spawn.message.contains("agent `coder`"),
        "spawn refusal must name the agent: {}",
        mapped_spawn.message
    );
    assert!(
        mapped_spawn
            .message
            .contains("opencode account `opencode-1`"),
        "spawn refusal must name the account: {}",
        mapped_spawn.message
    );
    assert!(
        mapped_spawn
            .message
            .contains("choose Sign in for this account in Provider Accounts"),
        "spawn refusal must say what to do: {}",
        mapped_spawn.message
    );
    assert!(
        !mapped_spawn.message.contains(&opencode_profile.profile_id),
        "spawn refusal must not expose internal profile_id: {}",
        mapped_spawn.message
    );

    // Named agent on an unauthenticated codex account refused when starting a prompt.
    let codex_profile = ensure_unauthenticated_profile(&harness, "codex", "codex-unauth", false);
    harness.with_app(|app| {
        app.provider_account_profile_registry()
            .update_observation(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "codex",
                &codex_profile.profile_id,
                crate::account_profile::ProviderAccountAuthState::NotConfigured,
                None,
                None,
                None,
                None,
            )
            .expect("marking codex profile unauthenticated should succeed");
    });
    seed_catalog(
        &harness,
        "codex",
        "codex",
        &codex_profile.profile_id,
        codex_catalog(),
    );
    let LocalDaemonResponse::AgentSpawned { agent, .. } = harness
        .dispatch(LocalDaemonRequest::SpawnAgent(SpawnAgentRequest {
            initial_task: None,
            peer_spawn: None,
            max_context_tokens: None,
            no_subscribe: false,
            account_profile: Some(codex_profile.profile_id.clone()),
            session_id: session.id().to_string(),
            alias: Some("reviewer".to_string()),
            provider: Some("codex".to_string()),
            model: Some("gpt-6.1-sol".to_string()),
            effort: None,
            service_tier: None,
            execution_mode: None,
            permission_level: None,
            worktree_id: None,
            kernel_ref: None,
            slice_ref: None,
            worktree_placement: None,
            metaagent: false,
        }))
        .expect("spawning codex agent should succeed before prompt admission")
    else {
        panic!("unexpected local response");
    };
    let LocalDaemonResponse::SessionAttached { attachment, .. } = harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().to_string(),
                client_id: "named-agent-test".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
        .expect("attaching to session should succeed")
    else {
        panic!("unexpected local response");
    };
    let prompt_error = harness
        .dispatch(LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            session_id: session.id().to_string(),
            attachment_id: attachment.id().to_string(),
            target_agent_id: Some(agent.id().to_string()),
            prompt: "review this".to_string(),
            attachments: Vec::new(),
        }))
        .expect_err("starting prompt on unauthenticated codex account must be refused");
    let mapped_prompt = crate::transport::kernel_protocol::map_kernel_error(&prompt_error);
    assert_eq!(mapped_prompt.code, "provider_profile_unauthenticated");
    assert!(
        mapped_prompt.message.contains("agent `reviewer`"),
        "prompt refusal must name the agent: {}",
        mapped_prompt.message
    );
    assert!(
        mapped_prompt
            .message
            .contains("codex account `codex-unauth`"),
        "prompt refusal must name the account: {}",
        mapped_prompt.message
    );
    assert!(
        mapped_prompt
            .message
            .contains("choose Sign in for this account in Provider Accounts"),
        "prompt refusal must say what to do: {}",
        mapped_prompt.message
    );
    assert!(
        !mapped_prompt.message.contains(&codex_profile.profile_id),
        "prompt refusal must not expose internal profile_id: {}",
        mapped_prompt.message
    );
}

#[test]
fn default_agent_without_agent_defaults_lazily_resolves_catalog_model_and_effort_on_first_prompt() {
    crate::test_support::isolated_env_test!();
    let _claude_bin = crate::test_support::TestClaudeExecutable::new();
    let worktree = crate::test_support::TestWorktree::new("lazy-default-agent-model");
    let vault_path = worktree.path().join("test-vault.json");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = vault_path.display().to_string();
    let harness = LocalRouterTestHarness::with_config(config.clone());
    let claude_profile = ensure_unauthenticated_profile(&harness, "claude", "claude-auth", true);
    crate::secret::unlock_chariox_encrypted_vault(
        &vault_path,
        "fixture passphrase",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .expect("unlocking test vault should succeed");
    crate::provider::store_provider_account_credential(
        &config,
        crate::session::DEFAULT_LOCAL_USER_ID,
        "claude",
        &claude_profile.profile_id,
        "sk-ant-oat01-TESTONLY-lazy-default-agent-model-aaaaaaaaaaaaaaaaaaaaaaaaaaa",
        false,
    )
    .expect("storing test claude credential should succeed");
    harness.with_app(|app| {
        app.provider_account_profile_registry()
            .update_observation(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                &claude_profile.profile_id,
                crate::account_profile::ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .expect("marking claude profile authenticated should succeed");
    });
    set_config(&harness, "providers.default", "claude");

    let LocalDaemonResponse::SessionCreated { session, agent, .. } = harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("session creation without agent_defaults should succeed")
    else {
        panic!("unexpected local response");
    };
    assert_eq!(agent.provider(), "claude");
    assert_eq!(
        agent.model(),
        None,
        "CreateSession without agent_defaults must stay independent of provider catalogs"
    );
    assert_eq!(agent.effort(), None);

    let LocalDaemonResponse::SessionAttached { attachment, .. } = harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().to_string(),
                client_id: "lazy-model-test".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
        .expect("attaching to session should succeed")
    else {
        panic!("unexpected local response");
    };

    let submit_result = harness.dispatch(LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
        session_id: session.id().to_string(),
        attachment_id: attachment.id().to_string(),
        target_agent_id: Some(agent.id().to_string()),
        prompt: "hello".to_string(),
        attachments: Vec::new(),
    }));
    let launched_provider = match submit_result {
        Ok(LocalDaemonResponse::PromptSubmitted { .. }) => true,
        // Under nested Bubblewrap confinement, child provider spawn is blocked after lazy model
        // resolution and durable persistence have already completed.
        Err(DaemonError::LocalTransport {
            operation: "kernel_state_confinement",
            ..
        }) => false,
        other => panic!("unexpected first prompt result: {other:?}"),
    };

    let LocalDaemonResponse::SessionState { session, .. } = harness
        .dispatch(LocalDaemonRequest::GetSessionState(
            GetSessionStateRequest {
                session_id: session.id().to_string(),
            },
        ))
        .expect("reading session state should succeed")
    else {
        panic!("unexpected local response");
    };
    let updated = session
        .agents()
        .iter()
        .find(|candidate| candidate.id() == agent.id())
        .expect("default agent should remain in session");
    let resolved_model = updated
        .model()
        .expect("first prompt must resolve a concrete catalog model");
    assert_ne!(
        resolved_model, "default",
        "first prompt must never persist literal \"default\" as the agent model"
    );
    let resolved_effort = updated
        .effort()
        .expect("first prompt must resolve a concrete catalog effort");
    assert!(!resolved_effort.trim().is_empty());

    if launched_provider {
        harness.with_app(|app| {
            let run = app
                .providers()
                .get_run_for_agent(session.id(), agent.id())
                .expect("provider run should be active for agent");
            assert_eq!(run.model(), resolved_model);
            assert_eq!(run.variant(), Some(resolved_effort));
        });
    }
    let _ = harness.dispatch(LocalDaemonRequest::EndSession(EndSessionRequest {
        session_id: session.id().to_string(),
    }));
}

#[test]
fn default_opencode_agent_without_configured_model_lazily_resolves_go_default_and_refuses_unauthenticated(
) {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("lazy-opencode-go-refusal");
    let harness = LocalRouterTestHarness::new();
    let profile = ensure_unauthenticated_profile(&harness, "opencode", "opencode-1", true);
    set_config(&harness, "providers.default", "opencode");
    seed_catalog(
        &harness,
        "opencode",
        "opencode",
        &profile.profile_id,
        opencode_go_catalog(),
    );

    let LocalDaemonResponse::SessionCreated { session, agent, .. } = harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("plain session creation with unset providers.model must succeed")
    else {
        panic!("unexpected local response");
    };
    assert_eq!(agent.provider(), "opencode");
    assert_eq!(agent.model(), None);

    let LocalDaemonResponse::SessionAttached { attachment, .. } = harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().to_string(),
                client_id: "lazy-opencode-go-test".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
        .expect("attaching to session should succeed")
    else {
        panic!("unexpected local response");
    };

    let error = harness
        .dispatch(LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            session_id: session.id().to_string(),
            attachment_id: attachment.id().to_string(),
            target_agent_id: Some(agent.id().to_string()),
            prompt: "hello".to_string(),
            attachments: Vec::new(),
        }))
        .expect_err("first prompt must lazily resolve opencode-go default and refuse unauthenticated account");
    assert!(
        matches!(
            error,
            DaemonError::ProviderProfileRefused {
                reason: crate::error::ProviderProfileRefusal::Unauthenticated,
                ..
            }
        ),
        "expected ProviderProfileRefused::Unauthenticated, got: {error:?}"
    );
    let mapped = crate::transport::kernel_protocol::map_kernel_error(&error);
    assert_eq!(mapped.code, "provider_profile_unauthenticated");
    let expected_name = agent.alias().unwrap_or_else(|| agent.agent_ref());
    assert!(
        mapped.message.contains(&format!("agent `{expected_name}`")),
        "refusal must name the agent: {}",
        mapped.message
    );
    assert!(
        mapped.message.contains("default opencode account"),
        "refusal must name the default account selection: {}",
        mapped.message
    );
    assert!(
        mapped.message.contains("opencode account `opencode-1`"),
        "refusal must name the account: {}",
        mapped.message
    );
}

#[test]
fn create_session_with_blank_or_default_agent_selection_placeholders_stays_provider_independent() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("placeholder-agent-defaults");
    let harness = LocalRouterTestHarness::new();
    let profile = ensure_unauthenticated_profile(&harness, "opencode", "opencode-1", true);
    set_config(&harness, "providers.default", "opencode");
    set_config(&harness, "providers.model", "opencode-go/kimi");
    seed_catalog(
        &harness,
        "opencode",
        "opencode",
        &profile.profile_id,
        opencode_go_catalog(),
    );

    let request =
        worktree
            .session_request()
            .with_agent_defaults(crate::session::SessionAgentDefaults {
                provider: "default".to_string(),
                model: Some("default".to_string()),
                effort: Some("  ".to_string()),
                service_tier: Some("default".to_string()),
                account_profile: Some(" default ".to_string()),
                execution_mode: None,
                permission_level: None,
            });

    let LocalDaemonResponse::SessionCreated { agent, .. } = harness
        .dispatch(LocalDaemonRequest::CreateSession(request))
        .expect("blank and \"default\" placeholders must not trigger eager provider catalog or auth checks")
    else {
        panic!("unexpected local response");
    };
    assert_eq!(agent.model(), None);
    assert_eq!(agent.effort(), None);
}

#[test]
fn workflow_invoke_on_default_agent_lazily_resolves_catalog_model_and_effort() {
    crate::test_support::isolated_env_test!();
    let _claude_bin = crate::test_support::TestClaudeExecutable::new();
    let worktree = crate::test_support::TestWorktree::new("workflow-lazy-default-model");
    let vault_path = worktree.path().join("test-vault.json");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = vault_path.display().to_string();
    let harness = LocalRouterTestHarness::with_config(config.clone());
    let claude_profile = ensure_unauthenticated_profile(&harness, "claude", "claude-auth", true);
    crate::secret::unlock_chariox_encrypted_vault(
        &vault_path,
        "fixture passphrase",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .expect("unlocking test vault should succeed");
    crate::provider::store_provider_account_credential(
        &config,
        crate::session::DEFAULT_LOCAL_USER_ID,
        "claude",
        &claude_profile.profile_id,
        "sk-ant-oat01-TESTONLY-workflow-lazy-default-model-aaaaaaaaaaaaaaaaaaaaaaaaaaa",
        false,
    )
    .expect("storing test claude credential should succeed");
    harness.with_app(|app| {
        app.provider_account_profile_registry()
            .update_observation(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                &claude_profile.profile_id,
                crate::account_profile::ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .expect("marking claude profile authenticated should succeed");
    });
    set_config(&harness, "providers.default", "claude");

    let LocalDaemonResponse::SessionCreated { session, agent, .. } = harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("session creation without agent_defaults should succeed")
    else {
        panic!("unexpected local response");
    };
    assert_eq!(agent.model(), None);
    assert_eq!(agent.effort(), None);

    let LocalDaemonResponse::WorkflowCreated { workflow, .. } = harness
        .dispatch(LocalDaemonRequest::CreateWorkflow(CreateWorkflowRequest {
            session_id: session.id().to_string(),
            alias: Some("wf-lazy".to_string()),
        }))
        .expect("creating workflow should succeed")
    else {
        panic!("unexpected local response");
    };
    let LocalDaemonResponse::WorkflowNodeAdded { node, .. } = harness
        .dispatch(LocalDaemonRequest::AddWorkflowNode(
            AddWorkflowNodeRequest {
                session_id: session.id().to_string(),
                workflow_ref: workflow.id().to_string(),
                agent_id: agent.id().to_string(),
                expected_workflow_revision: None,
            },
        ))
        .expect("adding default agent node should succeed")
    else {
        panic!("unexpected local response");
    };
    let LocalDaemonResponse::WorkflowEndpointCreated { endpoint, .. } = harness
        .dispatch(LocalDaemonRequest::CreateWorkflowEndpoint(
            CreateWorkflowEndpointRequest {
                session_id: session.id().to_string(),
                workflow_ref: workflow.id().to_string(),
                entry_node_id: node.id().to_string(),
                alias: Some("entry".to_string()),
                expected_workflow_revision: None,
            },
        ))
        .expect("creating workflow endpoint should succeed")
    else {
        panic!("unexpected local response");
    };

    let invoke_result = harness.dispatch(LocalDaemonRequest::InvokeWorkflowEndpoint(
        InvokeWorkflowEndpointRequest {
            session_id: session.id().to_string(),
            workflow_ref: workflow.id().to_string(),
            endpoint_ref: endpoint.id().to_string(),
            queue_ref: None,
            prompt: Some("run workflow".to_string()),
            publication_invocation: None,
        },
    ));
    let launched = match invoke_result {
        Ok(LocalDaemonResponse::WorkflowRunInvoked { .. })
        | Ok(LocalDaemonResponse::WorkflowPromptEnqueued { .. })
        | Ok(LocalDaemonResponse::WorkflowEntryAccepted { .. }) => true,
        Err(DaemonError::LocalTransport {
            operation: "kernel_state_confinement",
            ..
        }) => false,
        other => panic!("unexpected workflow invoke result: {other:?}"),
    };

    let LocalDaemonResponse::SessionState { session, .. } = harness
        .dispatch(LocalDaemonRequest::GetSessionState(
            GetSessionStateRequest {
                session_id: session.id().to_string(),
            },
        ))
        .expect("reading session state should succeed")
    else {
        panic!("unexpected local response");
    };
    let updated = session
        .agents()
        .iter()
        .find(|candidate| candidate.id() == agent.id())
        .expect("default agent should remain in session");
    let resolved_model = updated
        .model()
        .expect("workflow invoke must resolve a concrete catalog model");
    assert_ne!(
        resolved_model, "default",
        "workflow invoke must never persist literal \"default\" as the agent model"
    );
    let resolved_effort = updated
        .effort()
        .expect("workflow invoke must resolve a concrete catalog effort");
    assert!(!resolved_effort.trim().is_empty());
    if launched {
        harness.with_app(|app| {
            if let Some(run) = app.providers().get_run_for_agent(session.id(), agent.id()) {
                assert_eq!(run.model(), resolved_model);
                assert_eq!(run.variant(), Some(resolved_effort));
            }
        });
    }
    let _ = harness.dispatch(LocalDaemonRequest::EndSession(EndSessionRequest {
        session_id: session.id().to_string(),
    }));
}

#[test]
fn workflow_invoke_on_default_opencode_agent_without_configured_model_lazily_resolves_go_default_and_refuses_unauthenticated(
) {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("workflow-lazy-opencode-go-refusal");
    let harness = LocalRouterTestHarness::new();
    let profile = ensure_unauthenticated_profile(&harness, "opencode", "opencode-1", true);
    set_config(&harness, "providers.default", "opencode");
    seed_catalog(
        &harness,
        "opencode",
        "opencode",
        &profile.profile_id,
        opencode_go_catalog(),
    );

    let LocalDaemonResponse::SessionCreated { session, agent, .. } = harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("plain session creation with unset providers.model must succeed")
    else {
        panic!("unexpected local response");
    };
    assert_eq!(agent.provider(), "opencode");
    assert_eq!(agent.model(), None);

    let LocalDaemonResponse::WorkflowCreated { workflow, .. } = harness
        .dispatch(LocalDaemonRequest::CreateWorkflow(CreateWorkflowRequest {
            session_id: session.id().to_string(),
            alias: Some("wf-go".to_string()),
        }))
        .expect("creating workflow should succeed")
    else {
        panic!("unexpected local response");
    };
    let LocalDaemonResponse::WorkflowNodeAdded { node, .. } = harness
        .dispatch(LocalDaemonRequest::AddWorkflowNode(
            AddWorkflowNodeRequest {
                session_id: session.id().to_string(),
                workflow_ref: workflow.id().to_string(),
                agent_id: agent.id().to_string(),
                expected_workflow_revision: None,
            },
        ))
        .expect("adding default agent node should succeed")
    else {
        panic!("unexpected local response");
    };
    let LocalDaemonResponse::WorkflowEndpointCreated { endpoint, .. } = harness
        .dispatch(LocalDaemonRequest::CreateWorkflowEndpoint(
            CreateWorkflowEndpointRequest {
                session_id: session.id().to_string(),
                workflow_ref: workflow.id().to_string(),
                entry_node_id: node.id().to_string(),
                alias: Some("entry".to_string()),
                expected_workflow_revision: None,
            },
        ))
        .expect("creating workflow endpoint should succeed")
    else {
        panic!("unexpected local response");
    };

    let error = harness
        .dispatch(LocalDaemonRequest::InvokeWorkflowEndpoint(
            InvokeWorkflowEndpointRequest {
                session_id: session.id().to_string(),
                workflow_ref: workflow.id().to_string(),
                endpoint_ref: endpoint.id().to_string(),
                queue_ref: None,
                prompt: Some("run go workflow".to_string()),
                publication_invocation: None,
            },
        ))
        .expect_err("workflow invoke must lazily resolve opencode-go default and refuse unauthenticated account");
    assert!(
        matches!(
            error,
            DaemonError::ProviderProfileRefused {
                reason: crate::error::ProviderProfileRefusal::Unauthenticated,
                ..
            }
        ),
        "expected ProviderProfileRefused::Unauthenticated, got: {error:?}"
    );
    let mapped = crate::transport::kernel_protocol::map_kernel_error(&error);
    assert_eq!(mapped.code, "provider_profile_unauthenticated");
    assert!(mapped.message.contains("opencode account `opencode-1`"));

    // Review P2 Finding 1: ungated refused workflow invoke must preserve the durable run in
    // Waiting state (via workflow_hold_refused_entry) rather than dropping it before admission.
    let LocalDaemonResponse::WorkflowRunsListed { workflow_runs, .. } = harness
        .dispatch(LocalDaemonRequest::ListWorkflowRuns(
            ListWorkflowRunsRequest {
                session_id: session.id().to_string(),
                workflow_ref: Some(workflow.id().to_string()),
                cursor: None,
                limit: None,
            },
        ))
        .expect("listing workflow runs after refused workflow invoke should succeed")
    else {
        panic!("unexpected local response");
    };
    let held_run = workflow_runs
        .iter()
        .find(|run| run.workflow_id() == workflow.id())
        .expect("refused ungated workflow invoke must preserve its durable WorkflowRun");
    let entry_node_run = held_run
        .node_runs()
        .first()
        .expect("held workflow run must contain its entry node run");
    assert_eq!(
        entry_node_run.waiting_reason(),
        Some(crate::session::WorkflowNodeWaitingReason::ProviderProfileUnauthenticated),
        "held entry node must wait for ProviderProfileUnauthenticated"
    );
}

#[test]
fn workflow_invoke_with_deleted_node_agent_preserves_workflow_node_agent_missing() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("workflow-deleted-node-agent");
    let harness = LocalRouterTestHarness::new();
    let LocalDaemonResponse::SessionCreated { session, .. } = harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("session creation should succeed")
    else {
        panic!("unexpected local response");
    };
    let LocalDaemonResponse::AgentSpawned { agent: extra, .. } = harness
        .dispatch(LocalDaemonRequest::SpawnAgent(SpawnAgentRequest {
            initial_task: None,
            peer_spawn: None,
            max_context_tokens: None,
            no_subscribe: false,
            account_profile: None,
            session_id: session.id().to_string(),
            alias: Some("temp-worker".to_string()),
            provider: Some("dev-stub".to_string()),
            model: None,
            effort: None,
            service_tier: None,
            execution_mode: None,
            permission_level: None,
            worktree_id: None,
            kernel_ref: None,
            slice_ref: None,
            worktree_placement: None,
            metaagent: false,
        }))
        .expect("spawning dev-stub agent should succeed")
    else {
        panic!("unexpected local response");
    };
    let LocalDaemonResponse::WorkflowCreated { workflow, .. } = harness
        .dispatch(LocalDaemonRequest::CreateWorkflow(CreateWorkflowRequest {
            session_id: session.id().to_string(),
            alias: Some("wf-missing-agent".to_string()),
        }))
        .expect("creating workflow should succeed")
    else {
        panic!("unexpected local response");
    };
    let LocalDaemonResponse::WorkflowNodeAdded { node, .. } = harness
        .dispatch(LocalDaemonRequest::AddWorkflowNode(
            AddWorkflowNodeRequest {
                session_id: session.id().to_string(),
                workflow_ref: workflow.id().to_string(),
                agent_id: extra.id().to_string(),
                expected_workflow_revision: None,
            },
        ))
        .expect("adding workflow node should succeed")
    else {
        panic!("unexpected local response");
    };
    let LocalDaemonResponse::WorkflowEndpointCreated { endpoint, .. } = harness
        .dispatch(LocalDaemonRequest::CreateWorkflowEndpoint(
            CreateWorkflowEndpointRequest {
                session_id: session.id().to_string(),
                workflow_ref: workflow.id().to_string(),
                entry_node_id: node.id().to_string(),
                alias: Some("entry".to_string()),
                expected_workflow_revision: None,
            },
        ))
        .expect("creating workflow endpoint should succeed")
    else {
        panic!("unexpected local response");
    };
    harness
        .dispatch(LocalDaemonRequest::DestroyAgent(DestroyAgentRequest {
            session_id: session.id().to_string(),
            agent_id: extra.id().to_string(),
        }))
        .expect("destroying workflow node agent should succeed");

    let error = harness
        .dispatch(LocalDaemonRequest::InvokeWorkflowEndpoint(
            InvokeWorkflowEndpointRequest {
                session_id: session.id().to_string(),
                workflow_ref: workflow.id().to_string(),
                endpoint_ref: endpoint.id().to_string(),
                queue_ref: None,
                prompt: Some("invoke with deleted node agent".to_string()),
                publication_invocation: None,
            },
        ))
        .expect_err("invoking workflow with deleted node agent must fail");
    assert!(
        matches!(error, DaemonError::WorkflowNodeAgentMissing { .. }),
        "expected WorkflowNodeAgentMissing (not AgentNotFound), got: {error:?}"
    );
}

#[test]
fn workflow_invoke_healthy_endpoint_ignores_unresolved_unauthenticated_sibling_endpoint() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("workflow-sibling-endpoint");
    let harness = LocalRouterTestHarness::new();
    let profile = ensure_unauthenticated_profile(&harness, "opencode", "opencode-1", true);
    set_config(&harness, "providers.default", "opencode");
    seed_catalog(
        &harness,
        "opencode",
        "opencode",
        &profile.profile_id,
        opencode_go_catalog(),
    );

    let LocalDaemonResponse::SessionCreated {
        session,
        agent: unauth_default,
        ..
    } = harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("plain session creation should succeed")
    else {
        panic!("unexpected local response");
    };
    assert_eq!(unauth_default.model(), None);
    let LocalDaemonResponse::AgentSpawned {
        agent: healthy_agent,
        ..
    } = harness
        .dispatch(LocalDaemonRequest::SpawnAgent(SpawnAgentRequest {
            initial_task: None,
            peer_spawn: None,
            max_context_tokens: None,
            no_subscribe: false,
            account_profile: None,
            session_id: session.id().to_string(),
            alias: Some("healthy-worker".to_string()),
            provider: Some("dev-stub".to_string()),
            model: None,
            effort: None,
            service_tier: None,
            execution_mode: None,
            permission_level: None,
            worktree_id: None,
            kernel_ref: None,
            slice_ref: None,
            worktree_placement: None,
            metaagent: false,
        }))
        .expect("spawning healthy dev-stub agent should succeed")
    else {
        panic!("unexpected local response");
    };

    let LocalDaemonResponse::WorkflowCreated { workflow, .. } = harness
        .dispatch(LocalDaemonRequest::CreateWorkflow(CreateWorkflowRequest {
            session_id: session.id().to_string(),
            alias: Some("wf-two-endpoints".to_string()),
        }))
        .expect("creating workflow should succeed")
    else {
        panic!("unexpected local response");
    };
    let LocalDaemonResponse::WorkflowNodeAdded {
        node: healthy_node, ..
    } = harness
        .dispatch(LocalDaemonRequest::AddWorkflowNode(
            AddWorkflowNodeRequest {
                session_id: session.id().to_string(),
                workflow_ref: workflow.id().to_string(),
                agent_id: healthy_agent.id().to_string(),
                expected_workflow_revision: None,
            },
        ))
        .expect("adding healthy node should succeed")
    else {
        panic!("unexpected local response");
    };
    let LocalDaemonResponse::WorkflowNodeAdded {
        node: unauth_node, ..
    } = harness
        .dispatch(LocalDaemonRequest::AddWorkflowNode(
            AddWorkflowNodeRequest {
                session_id: session.id().to_string(),
                workflow_ref: workflow.id().to_string(),
                agent_id: unauth_default.id().to_string(),
                expected_workflow_revision: None,
            },
        ))
        .expect("adding unauthenticated sibling node should succeed")
    else {
        panic!("unexpected local response");
    };
    let LocalDaemonResponse::WorkflowEndpointCreated {
        endpoint: healthy_endpoint,
        ..
    } = harness
        .dispatch(LocalDaemonRequest::CreateWorkflowEndpoint(
            CreateWorkflowEndpointRequest {
                session_id: session.id().to_string(),
                workflow_ref: workflow.id().to_string(),
                entry_node_id: healthy_node.id().to_string(),
                alias: Some("healthy".to_string()),
                expected_workflow_revision: None,
            },
        ))
        .expect("creating healthy endpoint should succeed")
    else {
        panic!("unexpected local response");
    };
    let _ = harness
        .dispatch(LocalDaemonRequest::CreateWorkflowEndpoint(
            CreateWorkflowEndpointRequest {
                session_id: session.id().to_string(),
                workflow_ref: workflow.id().to_string(),
                entry_node_id: unauth_node.id().to_string(),
                alias: Some("unauth".to_string()),
                expected_workflow_revision: None,
            },
        ))
        .expect("creating sibling endpoint should succeed");

    let invoke_result = harness.dispatch(LocalDaemonRequest::InvokeWorkflowEndpoint(
        InvokeWorkflowEndpointRequest {
            session_id: session.id().to_string(),
            workflow_ref: workflow.id().to_string(),
            endpoint_ref: healthy_endpoint.id().to_string(),
            queue_ref: None,
            prompt: Some("run healthy endpoint".to_string()),
            publication_invocation: None,
        },
    ));
    assert!(
        matches!(
            invoke_result,
            Ok(LocalDaemonResponse::WorkflowRunInvoked { .. })
                | Ok(LocalDaemonResponse::WorkflowPromptEnqueued { .. })
                | Err(DaemonError::LocalTransport {
                    operation: "kernel_state_confinement",
                    ..
                })
        ),
        "invoking healthy endpoint must not be blocked by uninvoked unauthenticated sibling node: {invoke_result:?}"
    );
    let _ = harness.dispatch(LocalDaemonRequest::EndSession(EndSessionRequest {
        session_id: session.id().to_string(),
    }));
}
