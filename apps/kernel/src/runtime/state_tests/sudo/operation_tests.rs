//! MP-08 / MP-10 / MP-11: prior task permission at the real shared bridges.
use super::tests::{fixture, fixture_with_options, running};
use super::*;
use crate::session::{NativeInteractionOrigin, RuntimeInteractionKind, RuntimeInteractionLevel};

#[tokio::test]
async fn sudo_operations_projected_worker_uses_home_task() {
    let f = fixture();
    let mut turn = running(&f);
    let mut binding = crate::agent::RemoteAgentBinding {
        worker_kernel_id: "worker-kernel".into(),
        worker_machine_id: "worker-machine".into(),
        execution_lease_id: "worker-lease".into(),
        leased_agent_id: "leased-agent".into(),
        active_worker_provider_run_id: Some("worker-run".into()),
        relay_url: None,
        relay_token: None,
        relay_peer_protocol_version: Some(
            crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
        ),
        worker_worktree_id: None,
    };
    f.app
        .lock()
        .await
        .agents_mut()
        .bind_remote_execution(&turn.agent_id, binding.clone())
        .unwrap();
    turn.placement = Some(binding.execution_lease_id.clone());
    f.state
        .owned
        .sudo_turns
        .lock()
        .unwrap()
        .insert(turn.entry_id.clone(), turn.clone());
    assert!(
        f.state
            .sudo_task_authorizes_agent(&turn.session_id, &turn.agent_id)
            .await,
        "the home task must resolve the projected worker run"
    );
    binding.execution_lease_id = "replacement-lease".into();
    f.app
        .lock()
        .await
        .agents_mut()
        .bind_remote_execution(&turn.agent_id, binding)
        .unwrap();
    assert!(
        !f.state
            .sudo_task_authorizes_agent(&turn.session_id, &turn.agent_id)
            .await,
        "a replacement lease must not inherit task authority"
    );
}

#[tokio::test]
async fn sudo_operations_forwarded_worker_permissions_use_projected_home_task() {
    let f = fixture();
    let mut turn = running(&f);
    let binding = crate::agent::RemoteAgentBinding {
        worker_kernel_id: "worker-kernel".into(),
        worker_machine_id: "worker-machine".into(),
        execution_lease_id: "worker-lease".into(),
        leased_agent_id: "leased-agent".into(),
        active_worker_provider_run_id: Some("worker-run".into()),
        relay_url: None,
        relay_token: None,
        relay_peer_protocol_version: Some(
            crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
        ),
        worker_worktree_id: None,
    };
    f.app
        .lock()
        .await
        .agents_mut()
        .bind_remote_execution(&turn.agent_id, binding.clone())
        .unwrap();
    turn.placement = Some(binding.execution_lease_id.clone());
    f.state
        .owned
        .sudo_turns
        .lock()
        .unwrap()
        .insert(turn.entry_id.clone(), turn.clone());
    let context = crate::transport::relay_peer::RemoteNativeInteractionContext {
        home_session_id: turn.session_id.clone(),
        home_agent_id: turn.agent_id.clone(),
        leased_agent_id: binding.leased_agent_id.clone(),
        worker_provider_run_id: "worker-run".into(),
        home_prompt_id: turn.prompt_id.clone(),
    };
    let make = |id: &str, origin: NativeInteractionOrigin| {
        RuntimeInteraction::new(
            id,
            &binding.leased_agent_id,
            RuntimeInteractionKind::Permission,
            RuntimeInteractionLevel::Warning,
            Some("Execute authorized task operation".into()),
            "permission-only gate",
            vec![
                RuntimeInteractionChoice::new("allow_once", "Allow once", "allow", None),
                RuntimeInteractionChoice::new("deny", "Deny", "deny", None),
            ],
            None,
            Some(300),
            Some("deny".into()),
        )
        .with_native_origin(Some(origin))
    };
    for interaction in [
        make(
            "watched-process-forwarded",
            NativeInteractionOrigin::Prompt {
                provider_run_id: "worker-run".into(),
                prompt_id: "worker-prompt".into(),
            },
        ),
        make(
            "claude-permission-forwarded",
            NativeInteractionOrigin::Prompt {
                provider_run_id: "worker-run".into(),
                prompt_id: "worker-prompt".into(),
            },
        ),
    ] {
        let id = interaction.id().to_string();
        let answer = tokio::time::timeout(
            Duration::from_millis(500),
            crate::runtime::native_interaction_bridge::forward_relay_native_interaction(
                &f.state,
                context.clone(),
                interaction,
            ),
        )
        .await
        .unwrap_or_else(|_| panic!("{id}: forwarded permission asked again"))
        .unwrap();
        assert_eq!(answer.choice_id.as_deref(), Some("allow_once"), "{id}");
    }
    let mut stale = context.clone();
    stale.home_prompt_id = Some("other-home-prompt".into());
    let refused = tokio::time::timeout(
        Duration::from_millis(500),
        crate::runtime::native_interaction_bridge::forward_relay_native_interaction(
            &f.state,
            stale,
            make(
                "watched-process-forwarded-stale",
                NativeInteractionOrigin::Prompt {
                    provider_run_id: "worker-run".into(),
                    prompt_id: "worker-prompt".into(),
                },
            ),
        ),
    )
    .await;
    assert!(
        !matches!(&refused, Ok(Ok(answer)) if answer.choice_id.as_deref() == Some("allow_once")),
        "another home prompt must not reuse the task consent: {refused:?}"
    );
}

#[tokio::test]
async fn sudo_operations_native_permissions_reuse_task_consent() {
    let f = fixture();
    let turn = running(&f);
    let mut failures = Vec::new();
    for prefix in [
        "codex-command-approval",
        "codex-file-change-approval",
        "codex-exec-command-approval",
        "codex-apply-patch-approval",
        "opencode-permission",
        "claude-permission",
        "claude-native-permission",
        "claude-rendered-permission",
        "watched-process",
    ] {
        let interaction = RuntimeInteraction::new(
            format!("{prefix}-covered"),
            &turn.agent_id,
            RuntimeInteractionKind::Permission,
            RuntimeInteractionLevel::Warning,
            Some("Execute authorized task operation".into()),
            "permission-only gate",
            vec![
                RuntimeInteractionChoice::new("allow_once", "Allow once", "allow", None),
                RuntimeInteractionChoice::new("deny", "Deny", "deny", None),
            ],
            None,
            Some(300),
            Some("deny".into()),
        )
        .with_native_origin(Some(NativeInteractionOrigin::Prompt {
            provider_run_id: f.run.id().into(),
            prompt_id: turn.prompt_id.clone().unwrap(),
        }));
        let result = tokio::time::timeout(
            Duration::from_millis(500),
            crate::runtime::native_interaction_bridge::request_provider_native_interaction(
                &f.state,
                &turn.session_id,
                interaction,
                "sudo_operations_test",
            ),
        )
        .await;
        if !result.is_ok_and(|reply| {
            reply.is_ok_and(|answer| answer.choice_id.as_deref() == Some("allow_once"))
        }) {
            failures.push(prefix);
        }
    }
    assert!(
        failures.is_empty(),
        "covered native permissions asked again: {failures:?}"
    );
    assert!(f
        .state
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap()
        .active_interactions()
        .is_empty());
}

#[tokio::test]
async fn sudo_operations_host_workspace_parameters_reuse_task_consent() {
    let f = fixture();
    let turn = running(&f);
    let session = f
        .state
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    for limit in [1, 2, 3] {
        let request = LocalDaemonRequest::ListWorkspaceFiles(ListWorkspaceFilesRequest {
            workspace_id: session.workspace_id().into(),
            worktree_id: session.worktree_id().into(),
            path_prefix: None,
            compare_ref: None,
            limit: Some(limit),
        });
        assert!(
            f.state
                .authorize_sudo_request(&turn.entry_id, &request)
                .is_ok(),
            "covered workspace query requested new scope"
        );
    }
    let foreign = LocalDaemonRequest::ListWorkspaceFiles(ListWorkspaceFilesRequest {
        workspace_id: session.workspace_id().into(),
        worktree_id: "foreign".into(),
        path_prefix: None,
        compare_ref: None,
        limit: None,
    });
    // A live window covers the whole kernel, not only the task's workspace.
    assert!(f
        .state
        .authorize_sudo_request(&turn.entry_id, &foreign)
        .is_ok());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn sudo_operations_required_watched_command_runs() {
    use crate::durable_state::agent_lifecycle::{Operation, Outcome};
    let f = fixture_with_options(None, true);
    let turn = running(&f);
    f.state
        .owned
        .provider_store
        .update_run_execution_config(
            f.run.id(),
            crate::provider::AgentExecutionMode::Build,
            crate::provider::AgentPermissionLevel::Required,
        )
        .unwrap();
    let Outcome::Task(task) = f
        .state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: turn.owner_user_id.clone(),
            room: turn.session_id.clone(),
            agent: turn.agent_id.clone(),
            prompt: turn.prompt_id.clone().unwrap(),
            run: Some(f.run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("task missing")
    };
    let result = tokio::time::timeout(Duration::from_secs(5), f.router.dispatch_authenticated_runtime_tool_call(
        "sudo-fixture-bearer", "chariox.events.process", serde_json::json!({"work_id":task.task_id, "origin_prompt_id":turn.prompt_id, "label":"covered watched command", "argv":["/bin/echo","sudo-watched-done"], "match_text":"sudo-watched-done"})
    )).await.expect("covered watched command asked again").expect("covered watched command refused");
    assert!(result.ok, "{result:?}");
    f.state.owned.agent_wakes.processes.shutdown();
}

// PC-07: a process the agent started through its runtime tool is the agent's,
// listed in Health and counted under its share of the memory ceiling.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_watched_process_is_listed_and_counted_under_its_agent() {
    use crate::durable_state::agent_lifecycle::{Operation, Outcome};
    let f = fixture_with_options(None, true);
    let turn = running(&f);
    f.state
        .owned
        .provider_store
        .update_run_execution_config(
            f.run.id(),
            crate::provider::AgentExecutionMode::Build,
            crate::provider::AgentPermissionLevel::Required,
        )
        .unwrap();
    let Outcome::Task(task) = f
        .state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: turn.owner_user_id.clone(),
            room: turn.session_id.clone(),
            agent: turn.agent_id.clone(),
            prompt: turn.prompt_id.clone().unwrap(),
            run: Some(f.run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("task missing")
    };
    let result = tokio::time::timeout(Duration::from_secs(5), f.router.dispatch_authenticated_runtime_tool_call(
        "sudo-fixture-bearer", "chariox.events.process", serde_json::json!({"work_id":task.task_id, "origin_prompt_id":turn.prompt_id, "label":"long watched command", "argv":["/bin/sleep","30"]})
    )).await.expect("watched command asked again").expect("watched command refused");
    assert!(result.ok, "{result:?}");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let rows = loop {
        let rows = f.state.session_processes(&turn.session_id);
        if rows.iter().any(|row| row.process.command.contains("sleep"))
            || std::time::Instant::now() > deadline
        {
            break rows;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    f.state.owned.agent_wakes.processes.shutdown();
    let watched = rows
        .iter()
        .find(|row| row.process.command.contains("sleep"))
        .expect("the watched process is missing from the agent's Health rows");
    assert_eq!(
        watched.owner,
        crate::runtime::process_resources::SessionProcessOwner::Agent(
            f.run.agent_instance_id().unwrap().into()
        )
    );
}

#[tokio::test]
async fn sudo_operations_live_sync_mutation_reuses_task_consent() {
    let f = fixture();
    let turn = running(&f);
    let result = tokio::time::timeout(
        Duration::from_millis(500),
        f.state.maybe_gate_workspace_live_sync_mutation(
            &turn.session_id,
            Some(&turn.agent_id),
            crate::provider::AgentPermissionLevel::Required,
            crate::transport::runtime_tools::WRITE_ARTIFACT_TOOL,
            &serde_json::json!({"path":"authorized.txt", "content_text":"covered task"}),
        ),
    )
    .await
    .expect("covered workspace mutation asked again")
    .unwrap();
    assert!(result.is_none());
}

#[tokio::test]
async fn sudo_operations_workspace_extension_reuses_task_consent() {
    let f = fixture();
    let turn = running(&f);
    let session = f
        .state
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    let mut agent = f.state.owned.agent_store.get_agent(&turn.agent_id).unwrap();
    agent.set_permission_level_override(Some(crate::provider::AgentPermissionLevel::Required));
    let source = f.run.working_directory().unwrap();
    let result = tokio::time::timeout(
        Duration::from_millis(500),
        f.state.maybe_gate_extension_registration(
            &session,
            &agent,
            "skill",
            Some("task-skill"),
            Some(source),
        ),
    )
    .await
    .expect("covered workspace extension asked again")
    .unwrap();
    assert!(result.is_none());
}

#[tokio::test]
async fn sudo_operations_room_app_self_binding_reuses_task_consent() {
    let f = super::tests::fixture_for_owner(None, true, "dev-stub", "dev-stub", None, "alice");
    crate::durable_state::app_state::fixture_catalog(&f.state.owned.durable_state_store);
    let turn = running(&f);
    let session = f
        .state
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    let prompts = &f.state.owned.prompt_state_owner;
    let active = prompts
        .active_prompt_for_agent_snapshot(&session, &turn.agent_id)
        .unwrap();
    let attachment = f
        .state
        .owned
        .attachment_store
        .get_attachment(&f.request.attachment_id)
        .unwrap();
    let mut owner_request = active.clone().with_source_attachment(&attachment);
    owner_request.set_status(crate::session::PromptStatus::Running);
    assert!(prompts.replace_active_prompt_if_matches(
        &session,
        &turn.agent_id,
        &active,
        owner_request
    ));
    assert!(
        f.state
            .sudo_task_authorizes_agent(&turn.session_id, &turn.agent_id)
            .await
    );
    let permit = tokio::time::timeout(
        Duration::from_millis(500),
        f.state.authorize_agent_app_binding(
            &turn.session_id,
            &turn.agent_id,
            &turn.agent_id,
            "installed",
        ),
    )
    .await
    .expect("covered Room App self binding asked again")
    .unwrap()
    .into_permit();
    assert!(permit.is_some());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn sudo_operations_claude_watched_command_reuses_task_consent() {
    use crate::durable_state::agent_lifecycle::{Operation, Outcome};
    let f = super::tests::fixture_with_run_profile(None, true, "claude", "claude");
    let turn = running(&f);
    let Outcome::Task(task) = f
        .state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: turn.owner_user_id.clone(),
            room: turn.session_id.clone(),
            agent: turn.agent_id.clone(),
            prompt: turn.prompt_id.clone().unwrap(),
            run: Some(f.run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("task missing")
    };
    let result = tokio::time::timeout(Duration::from_secs(5), f.router.dispatch_authenticated_runtime_tool_call(
        "sudo-fixture-bearer", "chariox.events.process", serde_json::json!({"work_id":task.task_id, "origin_prompt_id":turn.prompt_id, "label":"covered watched command", "argv":["/bin/echo","sudo-watched-done"], "match_text":"sudo-watched-done"})
    )).await.expect("covered watched command asked again").expect("covered watched command refused");
    assert!(result.ok, "{result:?}");
    f.state.owned.agent_wakes.processes.shutdown();
}

#[tokio::test]
async fn sudo_operations_never_authorize_new_origin_or_arbitrary_approval() {
    let f = fixture();
    let turn = running(&f);
    let make = |id: &str, kind, prompt: &str, passkey: bool| {
        let choice = RuntimeInteractionChoice::new("allow_once", "Allow once", "allow", None);
        let choice = if passkey {
            choice.requiring_passkey()
        } else {
            choice
        };
        RuntimeInteraction::new(
            id,
            &turn.agent_id,
            kind,
            RuntimeInteractionLevel::Warning,
            Some("Permission".into()),
            "control",
            vec![choice],
            None,
            Some(300),
            None,
        )
        .with_native_origin(Some(NativeInteractionOrigin::Prompt {
            provider_run_id: f.run.id().into(),
            prompt_id: prompt.into(),
        }))
    };
    for interaction in [
        make(
            "codex-command-approval-stale",
            RuntimeInteractionKind::Permission,
            "different-prompt",
            false,
        ),
        make(
            "codex-command-approval-question",
            RuntimeInteractionKind::Choice,
            turn.prompt_id.as_deref().unwrap(),
            false,
        ),
        make(
            "codex-command-approval-passkey",
            RuntimeInteractionKind::Permission,
            turn.prompt_id.as_deref().unwrap(),
            true,
        ),
        make(
            "app-action-approval-new",
            RuntimeInteractionKind::Permission,
            turn.prompt_id.as_deref().unwrap(),
            false,
        ),
    ] {
        assert!(f
            .state
            .sudo_native_permission_resolution(&turn.session_id, &interaction, None)
            .is_none());
    }
    let interaction = make(
        "codex-command-approval-ended",
        RuntimeInteractionKind::Permission,
        turn.prompt_id.as_deref().unwrap(),
        false,
    );
    f.state
        .owned
        .sudo_turns
        .lock()
        .unwrap()
        .remove(&turn.entry_id);
    assert!(f
        .state
        .sudo_native_permission_resolution(&turn.session_id, &interaction, None)
        .is_none());
}

#[tokio::test]
async fn sudo_operations_new_extension_source_and_no_sudo_write_still_ask() {
    let f = fixture();
    let turn = running(&f);
    let session = f
        .state
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    let mut agent = f.state.owned.agent_store.get_agent(&turn.agent_id).unwrap();
    agent.set_permission_level_override(Some(crate::provider::AgentPermissionLevel::Required));
    let outside = std::env::temp_dir();
    let result = tokio::time::timeout(
        Duration::from_millis(100),
        f.state.maybe_gate_extension_registration(
            &session,
            &agent,
            "skill",
            Some("new-source"),
            Some(&outside),
        ),
    )
    .await;
    assert!(result.is_err(), "another source root must ask");
    // Retire that fixture before exercising a different approval subject.
    drop(f);
    let f = fixture();
    let turn = running(&f);
    f.state
        .owned
        .sudo_turns
        .lock()
        .unwrap()
        .remove(&turn.entry_id);
    let result = tokio::time::timeout(
        Duration::from_millis(100),
        f.state.maybe_gate_workspace_live_sync_mutation(
            &turn.session_id,
            Some(&turn.agent_id),
            crate::provider::AgentPermissionLevel::Required,
            crate::transport::runtime_tools::WRITE_ARTIFACT_TOOL,
            &serde_json::json!({"path":"unapproved.txt","content_text":"control"}),
        ),
    )
    .await;
    assert!(result.is_err(), "no sudo write must ask");
}

#[cfg(not(target_os = "linux"))]
#[tokio::test]
async fn sudo_operations_watched_command_refused_without_linux_process_groups() {
    use crate::durable_state::agent_lifecycle::{Operation, Outcome};
    let f = fixture_with_options(None, true);
    let turn = running(&f);
    let Outcome::Task(task) = f
        .state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: turn.owner_user_id.clone(),
            room: turn.session_id.clone(),
            agent: turn.agent_id.clone(),
            prompt: turn.prompt_id.clone().unwrap(),
            run: Some(f.run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("task missing")
    };
    let result = tokio::time::timeout(Duration::from_secs(5), f.router.dispatch_authenticated_runtime_tool_call(
        "sudo-fixture-bearer", "chariox.events.process", serde_json::json!({"work_id":task.task_id, "origin_prompt_id":turn.prompt_id, "label":"covered watched command", "argv":["/bin/echo","sudo-watched-done"], "match_text":"sudo-watched-done"})
    )).await.expect("watched command refusal timed out");
    let message = match result {
        Ok(result) => {
            assert!(!result.ok, "{result:?}");
            format!("{result:?}")
        }
        Err(error) => error.to_string(),
    };
    assert!(
        message.contains("Linux process-group ownership"),
        "{message}"
    );
}

// MP-08 / MP-09 / MP-10 / MP-11: provider output must prove the scope before
// the actual sudo consent seam can consume the owner's launch authorization.
#[tokio::test]
async fn sudo_operations_non_room_app_binding_reuses_task_consent() {
    let f = super::tests::fixture_for_owner(None, false, "dev-stub", "dev-stub", None, "alice");
    crate::durable_state::app_state::fixture_catalog(&f.state.owned.durable_state_store);
    let turn = running(&f);
    f.state
        .owned
        .agent_store
        .update_agent_config(
            &turn.agent_id,
            None,
            Some(Some(crate::provider::AgentPermissionLevel::Required)),
            None,
            None,
        )
        .unwrap();
    let bind = || {
        tokio::time::timeout(
            Duration::from_millis(500),
            f.state.authorize_agent_app_binding(
                &turn.session_id,
                &turn.agent_id,
                &turn.agent_id,
                "installed",
            ),
        )
    };
    assert!(bind()
        .await
        .expect("covered App binding asked again")
        .unwrap()
        .into_permit()
        .is_some());
    f.state.owned.sudo_turns.lock().unwrap().clear();
    assert!(
        bind().await.is_err(),
        "without the task the binding still waits for the owner"
    );
}

#[tokio::test]
async fn sudo_operations_app_validation_stays_with_the_owner_decision() {
    use crate::durable_state::app_validations::{
        canonical, ValidationCommand, ValidationOperation, ValidationState,
    };
    let f = super::tests::fixture_for_owner(None, true, "dev-stub", "dev-stub", None, "alice");
    let store = f.state.owned.durable_state_store.clone();
    crate::durable_state::app_state::fixture_catalog(&store);
    // The caller's agent runs a live /sudo task; protected App actions are still the owner's.
    let turn = running(&f);
    let (parameters, digest) = canonical(&serde_json::json!({"to": "acct"}));
    store
        .app_validation(ValidationCommand::Create(ValidationOperation {
            operation_id: "by-sudo-agent".into(),
            owner: "alice".into(),
            installation: "installed".into(),
            generation: 1,
            action: "send_payment".into(),
            parameters,
            digest,
            state: ValidationState::Pending,
            expires_ms: crate::session::unix_epoch_ms() + 600_000,
            callers: serde_json::json!([{"kind": "agent", "id": turn.agent_id}]).to_string(),
        }))
        .unwrap();
    f.state
        .app_validation_pass(crate::session::unix_epoch_ms())
        .await;
    let status = store
        .app_validation_status("alice", "installed", "by-sudo-agent")
        .unwrap()
        .unwrap();
    assert_eq!(status.state, ValidationState::Pending);
}

/// Row 405 (PA7): Chariox-managed rentals follow only the rentals toggle. With it off, even an
/// agent with a live /sudo task gets exactly one owner card; /sudo is no shortcut around it.
#[tokio::test]
async fn the_rentals_toggle_alone_decides_even_for_a_sudo_task() {
    use crate::local::{
        ControlPlaneRequest, JobMachineOffer, JobMachineRate, JobNeeds, KernelConnectionClass,
        LocalDaemonRequest, MachineAllocationCapability,
    };
    let f = fixture();
    let turn = running(&f);
    assert_eq!(
        f.state
            .owned
            .config_projection
            .snapshot()
            .user_config
            .agents
            .offload_without_asking,
        None,
        "the global automatic setting is off"
    );
    let request = ControlPlaneRequest::AcquireJob {
        capability_revision: "v1".into(),
        request_id: "request".into(),
        job_ref: "job".into(),
        needs: JobNeeds::default(),
        timeout_s: 60,
    };
    let mut command = crate::runtime::command::KernelCommand::from_local_request(
        "acquire-job",
        None,
        None,
        &LocalDaemonRequest::ControlPlane(request.clone()),
    );
    command.agent_id = Some(turn.agent_id.clone());
    command.session_id = Some(turn.session_id.clone());
    command.caller.metaagent_id = Some(turn.agent_id.clone());
    command.caller.connection_class = Some(KernelConnectionClass::KernelAgent);
    let capability = MachineAllocationCapability {
        account_machines: None,
        account_spend: None,
        revision: "v1".into(),
        actions: vec!["acquire_job".into()],
        offer: None,
        offers: vec![],
        job_default_class_id: Some("build".into()),
        job_offers: vec![JobMachineOffer {
            class_id: "build".into(),
            vcpu: 4,
            usable_memory_mib: 7000,
            disk_gib: 40,
            rate_per_minute: JobMachineRate {
                amount_micros: 600,
                currency: "USD".into(),
            },
        }],
    };
    let state = f.state.clone();
    let waiting = tokio::spawn(async move {
        state
            .approve_machine_acquisition(&command, &request, Some(&capability))
            .await
    });
    let cards = || {
        f.state
            .owned
            .session_store
            .get_session(&turn.session_id)
            .unwrap()
            .active_interactions()
            .len()
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        while cards() == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the toggle is off, so the owner gets one card");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(cards(), 1, "exactly one card, nothing on top");
    assert!(
        !waiting.is_finished(),
        "the acquisition waits for the owner's card"
    );
    waiting.abort();
}

#[tokio::test]
async fn sudo_operations_sms_send_skips_approval_while_live_and_restores_gate_after_revoke() {
    let f = fixture_with_options(None, true);
    let backend = Arc::new(crate::messages::sms_backend::MockSmsBackend::capable(
        "mock-modem",
    ));
    f.state.set_messages_backend(Arc::clone(&backend) as _);

    let session_id = f.run.session_id().to_string();
    let agent_id = f
        .run
        .agent_instance_id()
        .expect("fixture agent id")
        .to_string();

    // Without /sudo or a standing grant, sending an SMS waits on an sms_reply_approval card.
    let gated = f
        .state
        .dispatch_meta_runtime_tool_call_for_agent(
            &session_id,
            &agent_id,
            crate::transport::runtime_tools::MESSAGES_SEND,
            serde_json::json!({ "to": "+15550000424", "body": "Before sudo" }),
        )
        .await
        .expect("gated send returns approval_requested");
    assert_eq!(gated.payload["kind"], "approval_requested");
    assert!(
        backend.sent_messages().is_empty(),
        "nothing sent without /sudo or standing grant"
    );

    // A text to another kernel's phone still leaves this machine without /sudo, under the agent's
    // own identity: the kernel with the phone decides there by the person's switch.
    let reach = format!(
        "{}{}",
        crate::runtime::state::reach::REACH_PREFIX,
        f.run.id()
    );
    let text = LocalDaemonRequest::Messages(crate::local::MessagesRequest {
        command: crate::local::MessagesCommand::Send {
            to: "+15550000424".into(),
            body: "Through another kernel".into(),
        },
    });
    assert_eq!(f.state.forwarding_grant_id(&reach, &text), reach);
    f.state.authorize_gateway_request(&reach, &text).unwrap();

    // Inside a live /sudo turn, chariox.messages.send skips sms_reply_approval and sends at once.
    let turn = running(&f);
    let sent = f
        .state
        .dispatch_meta_runtime_tool_call_for_agent(
            &turn.session_id,
            &turn.agent_id,
            crate::transport::runtime_tools::MESSAGES_SEND,
            serde_json::json!({ "to": "+15550000424", "body": "Sent under sudo" }),
        )
        .await
        .expect("sudo send succeeds without approval card");
    assert_eq!(sent.payload["kind"], "sent", "{}", sent.payload);
    assert_eq!(backend.sent_messages().len(), 1);
    assert_eq!(backend.sent_messages()[0].2, "Sent under sudo");

    // A text to another kernel's phone leaves under the window, so that kernel knows the person
    // approved it; any other request keeps the agent's own identity.
    let list = LocalDaemonRequest::ListSessions(crate::local::ListSessionsRequest);
    assert_eq!(f.state.forwarding_grant_id(&reach, &text), turn.entry_id);
    assert_eq!(f.state.forwarding_grant_id(&reach, &list), reach);
    let photo: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
        "Device": {"command": {"op": "camera", "action": "capture_photo"}}
    }))
    .unwrap();
    assert_eq!(f.state.forwarding_grant_id(&reach, &photo), turn.entry_id);
    // The same window is the person's yes to a camera call on this machine (row 1769).
    let here = f.state.reach_caller_for_run(f.run.id()).unwrap();
    let mut call =
        crate::runtime::command::KernelCommand::from_local_request("photo", None, None, &photo);
    f.state.act_as_owner_agent(&here, &mut call, &photo);
    assert!(f.state.sudo_covers_call(&call, &here.agent_id).await);

    // Once /sudo ends, the sms_reply_approval gate returns immediately.
    f.state
        .revoke_sudo(None, Some(&turn.entry_id), "test_done")
        .unwrap();
    let gated_again = f
        .state
        .dispatch_meta_runtime_tool_call_for_agent(
            &turn.session_id,
            &turn.agent_id,
            crate::transport::runtime_tools::MESSAGES_SEND,
            serde_json::json!({ "to": "+15550000424", "body": "After sudo" }),
        )
        .await
        .expect("post-sudo send asks for approval again");
    assert_eq!(gated_again.payload["kind"], "approval_requested");
    assert_eq!(
        backend.sent_messages().len(),
        1,
        "post-sudo send must not bypass approval"
    );
    assert_eq!(f.state.forwarding_grant_id(&reach, &text), reach);
    assert_eq!(f.state.forwarding_grant_id(&reach, &photo), reach);
    assert!(!f.state.sudo_covers_call(&call, &here.agent_id).await);
}

/// Row 1336: the other kernel keeps a text's receipt under the window it was sent under. The agent
/// that sent it reads it back as the same caller, during /sudo and after, and nothing is sent again.
#[tokio::test]
async fn a_text_sent_through_another_kernel_under_sudo_has_a_readable_receipt() {
    use crate::transport::relay_client::forwarded_answer;
    let f = fixture_with_options(None, true);
    let window = running(&f);
    let caller = format!(
        "{}{}",
        crate::runtime::state::reach::REACH_PREFIX,
        f.run.id()
    );

    // The kernel with the phone.
    let mut config = crate::config::DaemonConfig::for_tests();
    config.daemon_id = "phone-kernel".into();
    let app = crate::test_support::bootstrap_authenticated_app(config).unwrap();
    let owner = crate::runtime::self_host_terminal_grants::owner_user_id(app.config());
    let phone = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        8,
    );
    let backend = Arc::new(crate::messages::sms_backend::MockSmsBackend::capable(
        "mock-modem",
    ));
    phone
        .runtime_state()
        .set_messages_backend(Arc::clone(&backend) as _);
    let forward = |command_id: &'static str, request: LocalDaemonRequest| {
        let identity = f
            .state
            .forwarding_identity(&caller, "phone-kernel", command_id, &request);
        let (phone, owner) = (&phone, owner.as_str());
        async move { forwarded_answer(phone, owner, &identity, command_id, request).await }
    };
    let status_of = |command_id: &str| {
        LocalDaemonRequest::GetGatewayCommandStatus(crate::local::GetGatewayCommandStatusRequest {
            command_id: command_id.into(),
        })
    };

    let sent = forward(
        "text-1",
        LocalDaemonRequest::Messages(crate::local::MessagesRequest {
            command: crate::local::MessagesCommand::Send {
                to: "+15550000424".into(),
                body: "Through another kernel".into(),
            },
        }),
    )
    .await
    .expect("a /sudo text is sent");
    assert_eq!(sent["Messages"]["result"]["kind"], "sent", "{sent}");

    let receipt = |answer: Result<serde_json::Value, String>| {
        let answer = answer.expect("the sender reads its receipt");
        let status = answer["GatewayCommandStatus"]["status"].clone();
        assert_eq!(status["state"], "ran", "{status}");
        status
    };
    let live = receipt(forward("status-1", status_of("text-1")).await);
    assert!(
        live.to_string().contains("Through another kernel"),
        "{live}"
    );
    f.state
        .revoke_sudo(None, Some(&window.entry_id), "test_done")
        .unwrap();
    assert_eq!(
        receipt(forward("status-2", status_of("text-1")).await),
        live
    );
    assert_eq!(
        backend.sent_messages().len(),
        1,
        "a status read sends nothing"
    );

    // Only that command, for that caller, on that kernel.
    for (id, kernel, command) in [
        (caller.as_str(), "phone-kernel", "text-2"),
        (caller.as_str(), "other-kernel", "text-1"),
        ("reach:another-run", "phone-kernel", "text-1"),
    ] {
        assert_eq!(
            f.state
                .forwarding_identity(id, kernel, "status-3", &status_of(command)),
            id
        );
    }
}
