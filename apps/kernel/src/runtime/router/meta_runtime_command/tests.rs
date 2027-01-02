// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::request::{meta_extension_import_request, meta_slice_request};
use super::spawn_args::parse_meta_agent_spawn_args;
use super::*;

fn test_session() -> crate::session::RuntimeSession {
    crate::session::RuntimeSession::new(
        "session-1",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "/repo",
        "machine",
        "daemon",
    )
}

#[test]
fn meta_agent_spawn_parser_supports_new_slice_launch_parameters() {
    let args = vec![
        "builder".to_string(),
        "gpt-5.5".to_string(),
        "--slice".to_string(),
        "new:headed".to_string(),
        "--kernel".to_string(),
        "linux-worker".to_string(),
    ];

    let parsed = parse_meta_agent_spawn_args(&args, &test_session())
        .expect("new slice spawn args should parse");

    assert_eq!(parsed.alias.as_deref(), Some("builder"));
    assert_eq!(parsed.model.as_deref(), Some("gpt-5.5"));
    assert_eq!(parsed.kernel_ref.as_deref(), Some("linux-worker"));
    assert!(parsed.slice_ref.is_none());
    assert_eq!(
        parsed.slice_create.map(|create| create.display_mode),
        Some(crate::slice::SliceDisplayMode::Headed)
    );
}

#[test]
fn meta_agent_spawn_parser_supports_existing_slice_placement() {
    let args = vec![
        "checker".to_string(),
        "--slice".to_string(),
        "linux-dev".to_string(),
    ];

    let parsed = parse_meta_agent_spawn_args(&args, &test_session())
        .expect("existing slice spawn args should parse");

    assert_eq!(parsed.alias.as_deref(), Some("checker"));
    assert_eq!(parsed.slice_ref.as_deref(), Some("linux-dev"));
    assert!(parsed.slice_create.is_none());
}

#[test]
fn meta_agent_spawn_parser_reads_a_max_context_as_people_write_it() {
    let args = |value: &str| {
        vec![
            "lane".to_string(),
            "--max-context".to_string(),
            value.to_string(),
        ]
    };

    let parsed = parse_meta_agent_spawn_args(&args("200k"), &test_session())
        .expect("a token count with a suffix should parse");
    assert_eq!(parsed.max_context_tokens, Some(200_000));
    let without = parse_meta_agent_spawn_args(&["lane".to_string()], &test_session()).unwrap();
    assert_eq!(without.max_context_tokens, None);
    let refused = parse_meta_agent_spawn_args(&args("lots"), &test_session())
        .expect_err("text that is not a count is refused");
    assert!(
        refused.to_string().contains("not a token count"),
        "{refused}"
    );
}

#[test]
fn meta_agent_spawn_parser_refuses_a_max_context_for_a_peer_in_another_room() {
    let args = ["lane", "--max-context", "200k", "--room", "other-room"].map(String::from);

    let refused = parse_meta_agent_spawn_args(&args, &test_session())
        .expect_err("a peer room spawn cannot carry the setting yet");
    assert!(refused.to_string().contains("--max-context"), "{refused}");
}

#[test]
fn meta_slice_parser_routes_save_and_stop_lifecycle_requests() {
    let save = meta_slice_request(&[
        "save-state".to_string(),
        "slice-1".to_string(),
        "--restart-agents".to_string(),
        "--this-slice".to_string(),
    ])
    .expect("slice save-state should parse");
    let LocalDaemonRequest::SaveSliceState(save) = save else {
        panic!("unexpected save request");
    };
    assert_eq!(save.slice_ref, "slice-1");
    assert_eq!(
        save.mode,
        Some(crate::local::SliceStateSaveMode::RestartAgents)
    );
    assert_eq!(
        save.scope,
        Some(crate::local::SliceStateSaveScope::ThisSlice)
    );

    let stop = meta_slice_request(&["stop".to_string(), "slice-1".to_string()])
        .expect("slice stop should parse");
    assert!(matches!(stop, LocalDaemonRequest::StopSlice(_)));

    let restore = meta_slice_request(&[
        "backup".to_string(),
        "restore".to_string(),
        "slice-1".to_string(),
        "baseline".to_string(),
    ])
    .expect("slice backup restore should parse");
    let LocalDaemonRequest::RestoreSliceBackup(restore) = restore else {
        panic!("unexpected restore request");
    };
    assert_eq!(restore.slice_ref, "slice-1");
    assert_eq!(restore.backup_ref, "baseline");
}

#[test]
fn meta_extension_import_parser_supports_provider_sync() {
    let args = vec![
        "import".to_string(),
        "providers".to_string(),
        "--provider".to_string(),
        "codex".to_string(),
        "--provider".to_string(),
        "claude".to_string(),
        "--kind".to_string(),
        "mcp".to_string(),
        "--name".to_string(),
        "docs-helper".to_string(),
        "--dry-run".to_string(),
    ];

    let request = meta_extension_import_request(&test_session(), &args)
        .expect("extension import args should parse");

    let LocalDaemonRequest::ImportProviderCapabilities(request) = request else {
        panic!("unexpected request");
    };
    assert_eq!(request.workspace_id.as_deref(), Some("workspace"));
    assert_eq!(request.providers, vec!["codex", "claude"]);
    assert_eq!(request.kind.as_deref(), Some("mcp"));
    assert_eq!(request.name.as_deref(), Some("docs-helper"));
    assert!(request.dry_run);
}

#[test]
fn meta_agent_spawn_parser_supports_provider_model_and_effort() {
    let args = vec![
        "verifier".to_string(),
        "--provider".to_string(),
        "opencode".to_string(),
        "--model".to_string(),
        "opencode/gpt-5.2".to_string(),
        "--variant".to_string(),
        "high".to_string(),
    ];

    let parsed = parse_meta_agent_spawn_args(&args, &test_session())
        .expect("provider launch profile should parse");

    assert_eq!(parsed.alias.as_deref(), Some("verifier"));
    assert_eq!(parsed.provider.as_deref(), Some("opencode"));
    assert_eq!(parsed.model.as_deref(), Some("opencode/gpt-5.2"));
    assert_eq!(parsed.effort.as_deref(), Some("high"));
}

#[test]
fn meta_agent_spawn_parser_does_not_read_trailing_punctuation_as_the_model() {
    let args = vec![
        "lh1".to_string(),
        "--kernel".to_string(),
        "worker".to_string(),
        ".".to_string(),
    ];

    let error = parse_meta_agent_spawn_args(&args, &test_session())
        .expect_err("a lone period is not a model name");

    assert!(format!("{error}").contains("`.` is not a model name"));
}

#[test]
fn meta_agent_spawn_parser_rejects_positional_and_flag_model() {
    let args = vec![
        "verifier".to_string(),
        "gpt-5.5".to_string(),
        "--model".to_string(),
        "opencode/gpt-5.2".to_string(),
    ];

    let error = parse_meta_agent_spawn_args(&args, &test_session())
        .expect_err("model should be specified once");

    assert!(format!("{error}").contains("either positional [model] or --model"));
}

#[test]
fn metaagent_commands_carry_the_kernel_agent_connection_class() {
    let metaagent = crate::agent::AgentInstance::new(
        "meta-1",
        "meta-1",
        "session-1",
        None,
        "codex",
        None,
        None,
        None,
        crate::agent::GridPosition::new(0, 0, 1, 1),
    );
    let request = LocalDaemonRequest::ListAgents(crate::local::ListAgentsRequest {
        session_id: "session-1".to_string(),
    });

    // Local runs reach the kernel through their runtime MCP bearer; remote
    // ones through the worker forwarding that bearer's calls.
    for command in [
        super::request::meta_kernel_command(None, &metaagent, &request),
        super::request::meta_kernel_command_without_request(&metaagent, &request),
    ] {
        assert_eq!(command.caller.caller_kind, KernelCallerKind::Metaagent);
        assert_eq!(
            command.caller.connection_class,
            Some(crate::local::KernelConnectionClass::KernelAgent)
        );
    }
}

/// What the kernel read for a spawn; the answer states it as it is.
fn spawn_facts(worktree: Option<&str>) -> crate::runtime::state::SpawnedAgentFacts {
    crate::runtime::state::SpawnedAgentFacts {
        worktree: worktree.map(str::to_string),
        branch: None,
        base_ref: None,
        base_commit: None,
        deadline_ms: None,
    }
}

fn spawned_agent() -> crate::agent::AgentInstance {
    crate::agent::AgentInstance::new(
        "agent-1",
        "agent-1",
        "session-1",
        None,
        "codex",
        None,
        None,
        None,
        crate::agent::GridPosition::new(0, 0, 1, 1),
    )
}

#[test]
fn account_copy_wait_is_reported_as_pending_metadata_to_the_agent() {
    let wait = crate::provider_account_copy::ProviderAccountCopyWait {
        operation_id: "copy-operation".into(),
        source_kernel_id: "source".into(),
        target_kernel_id: "target".into(),
        target_label: "Receiving machine".into(),
        expires_at_ms: 600_000,
    };
    let response = LocalDaemonResponse::ProviderAccountCopyWaiting { wait: wait.clone() };
    let result = super::result::meta_command_success_result(
        "provider accounts copy target --provider claude --account-profile work",
        &response,
        &test_session(),
        &spawned_agent(),
        false,
    );
    assert!(result.ok);
    assert_eq!(
        result.payload["response"],
        serde_json::json!({
            "type": "ProviderAccountCopyWaiting", "wait": wait,
        })
    );
    assert!(!result.payload.to_string().contains("CommandAccepted"));
}

#[test]
fn a_spawn_answer_states_the_worktree_the_facts_name_and_none_when_they_name_none() {
    let named =
        super::summary::summarize_spawned_agent(&spawned_agent(), &spawn_facts(Some("/workspace")));
    assert_eq!(named["worktree"], "/workspace");

    let unnamed = super::summary::summarize_spawned_agent(&spawned_agent(), &spawn_facts(None));
    assert_eq!(unnamed["worktree"], serde_json::Value::Null);
    assert_eq!(unnamed["worker_kernel_id"], serde_json::Value::Null);

    let mut remote = spawned_agent();
    remote.set_remote_execution(Some(crate::agent::RemoteAgentBinding {
        worker_kernel_id: "kernel-worker-770".to_string(),
        worker_machine_id: "machine-worker-770".to_string(),
        execution_lease_id: "lease-770".to_string(),
        leased_agent_id: "leased-770".to_string(),
        relay_url: Some("ws://127.0.0.1:4000".to_string()),
        relay_token: None,
        relay_peer_protocol_version: None,
        worker_worktree_id: Some("/worker/dir".to_string()),
        active_worker_provider_run_id: None,
    }));
    let remote_summary =
        super::summary::summarize_spawned_agent(&remote, &spawn_facts(Some("/worker/dir")));
    assert_eq!(remote_summary["worker_kernel_id"], "kernel-worker-770");
}

#[test]
fn account_copy_commands_keep_pinned_identity_and_operation() {
    let parse = |command: &str| {
        super::provider_accounts::account_copy_request(
            &crate::runtime::metaagent_command_registry::tokenize_command(command).unwrap(),
        )
    };
    let request =
        parse("provider accounts copy-from opencode work kernel-source pinned operation --replace")
            .unwrap();
    let LocalDaemonRequest::CopyProviderAccountFromKernel(copy) = request else {
        panic!("copy request")
    };
    assert_eq!(copy.source_kernel_id, "kernel-source");
    assert_eq!(copy.source_key_thumbprint, "pinned");
    assert_eq!(copy.operation_id, "operation");
    assert!(copy.replace);
    assert!(parse(
        "provider accounts copy-from opencode work kernel-source pinned operation --accept"
    )
    .is_err());
    assert!(parse(
        "provider accounts copy-to codex work kernel-target pinned operation --replace --replace"
    )
    .is_err());
    assert!(matches!(
        parse("provider accounts copy-offers").unwrap(),
        LocalDaemonRequest::ListProviderAccountCopyOffers(_)
    ));
    assert!(matches!(
        parse("provider accounts list").unwrap(),
        LocalDaemonRequest::ListProviderAccountProfiles(req) if req.provider.is_none()
    ));
    assert!(matches!(
        parse("provider accounts list antigravity").unwrap(),
        LocalDaemonRequest::ListProviderAccountProfiles(req) if req.provider.as_deref() == Some("antigravity")
    ));
    assert!(matches!(
        parse("provider accounts remove antigravity empty-entry").unwrap(),
        LocalDaemonRequest::RemoveProviderAccountProfile(req)
            if req.provider == "antigravity" && req.account_profile == "empty-entry"
    ));
}

#[test]
fn row3288_agent_account_commands_support_rename_and_set_default() {
    let parse = |command: &str| {
        super::provider_accounts::account_copy_request(
            &crate::runtime::metaagent_command_registry::tokenize_command(command).unwrap(),
        )
    };
    assert!(matches!(
        parse("provider accounts set-default claude claude1").unwrap(),
        LocalDaemonRequest::SetDefaultProviderAccountProfile(req)
            if req.provider == "claude" && req.account_profile == "claude1"
    ));
    assert!(matches!(
        parse("provider accounts rename claude claude1 Work").unwrap(),
        LocalDaemonRequest::RenameProviderAccountProfile(req)
            if req.provider == "claude"
                && req.account_profile == "claude1"
                && req.label == "Work"
                && req.everywhere
    ));
    assert!(matches!(
        parse("provider accounts rename claude claude1 Work --everywhere").unwrap(),
        LocalDaemonRequest::RenameProviderAccountProfile(req)
            if req.provider == "claude"
                && req.account_profile == "claude1"
                && req.label == "Work"
                && req.everywhere
    ));
    assert!(matches!(
        parse("provider accounts rename claude claude1 Work --this-machine").unwrap(),
        LocalDaemonRequest::RenameProviderAccountProfile(req)
            if req.provider == "claude"
                && req.account_profile == "claude1"
                && req.label == "Work"
                && !req.everywhere
    ));
    assert!(matches!(
        parse("provider accounts mode claude1 interactive").unwrap(),
        LocalDaemonRequest::SetProviderAccountClaudeMode(req)
            if req.provider == "claude"
                && req.account_profile == "claude1"
                && req.claude_mode == crate::account_profile::ClaudeAccountMode::Interactive
                && req.everywhere
    ));
    assert!(matches!(
        parse("provider accounts mode claude1 standard --this-machine").unwrap(),
        LocalDaemonRequest::SetProviderAccountClaudeMode(req)
            if req.provider == "claude"
                && req.account_profile == "claude1"
                && req.claude_mode == crate::account_profile::ClaudeAccountMode::Standard
                && !req.everywhere
    ));
    assert!(parse("provider accounts mode claude1 headless").is_err());
    assert!(parse("provider accounts mode claude1 -p").is_err());
}

#[test]
fn account_copy_commands_are_discovered_and_admitted() {
    use crate::runtime::metaagent_command_registry::{
        execution_policy, tokenize_command, MetaCommandExecutionPolicy,
    };
    for command in [
        "provider accounts list",
        "provider accounts list antigravity",
        "provider accounts rename claude claude1 Work",
        "provider accounts rename claude claude1 Work --everywhere",
        "provider accounts rename claude claude1 Work --this-machine",
        "provider accounts mode claude1 interactive",
        "provider accounts mode claude1 standard --this-machine",
        "provider accounts set-default claude claude1",
        "provider accounts use-on claude claude1 worker-2",
        "provider accounts remove antigravity empty-entry",
        "provider accounts copy-offers",
        "provider accounts copy-targets",
        "provider accounts copy-from opencode work source key operation",
        "provider accounts copy-to codex work target key operation --replace",
    ] {
        let tokens = tokenize_command(command).unwrap();
        assert_eq!(
            execution_policy(&tokens),
            MetaCommandExecutionPolicy::Routed
        );
        assert!(crate::runtime::room_tool_admission::command(&tokens).is_ok());
    }
}

#[test]
fn meta_agent_list_keeps_working_or_queued_hidden_children_and_leaves_out_idle_ones() {
    let mut session = test_session();
    let parent = crate::agent::AgentInstance::new(
        "meta-1",
        "meta",
        session.id(),
        Some("orch".into()),
        "codex",
        None,
        None,
        None,
        crate::agent::GridPosition::new(0, 0, 1, 1),
    );
    let make_hidden_child = |id: &str| {
        let mut child = crate::agent::AgentInstance::new(
            id,
            format!("ref-{id}"),
            session.id(),
            Some(id.into()),
            "codex",
            None,
            None,
            None,
            crate::agent::GridPosition::new(0, 0, 1, 1),
        );
        child.set_parent_agent(Some(crate::agent::AgentRef::local(parent.id())));
        child.set_hidden(true);
        child
    };
    let active_child = make_hidden_child("child-active");
    let queued_child = make_hidden_child("child-queued");
    let idle_child = make_hidden_child("child-idle");
    session.mirror_agent_prompt_state(
        active_child.id(),
        Some(crate::session::PromptQueueItem::new(
            "p-active",
            "att-1",
            active_child.id(),
            "working",
            crate::session::PromptStatus::Running,
        )),
        std::collections::VecDeque::new(),
    );
    session.mirror_agent_prompt_state(
        queued_child.id(),
        None,
        std::collections::VecDeque::from([crate::session::PromptQueueItem::new(
            "p-queued",
            "att-1",
            queued_child.id(),
            "queued",
            crate::session::PromptStatus::Queued,
        )]),
    );
    let response = LocalDaemonResponse::AgentsListed {
        agents: vec![
            parent.clone(),
            active_child.clone(),
            queued_child.clone(),
            idle_child.clone(),
        ],
    };

    let default_list = super::result::meta_command_success_result(
        "agent list",
        &response,
        &session,
        &parent,
        false,
    );
    let rows = default_list.payload["response"]["agents"]
        .as_array()
        .unwrap();
    let find_hidden = |id: &str| {
        rows.iter()
            .find(|row| row["id"] == id)
            .map(|row| row["hidden"] == true)
    };
    assert_eq!(find_hidden("child-active"), Some(true));
    assert_eq!(find_hidden("child-queued"), Some(true));
    assert_eq!(find_hidden("child-idle"), None);

    let all_list = super::result::meta_command_success_result(
        "agent list --hidden",
        &response,
        &session,
        &parent,
        false,
    );
    let all_rows = all_list.payload["response"]["agents"].as_array().unwrap();
    assert_eq!(
        all_rows
            .iter()
            .find(|row| row["id"] == "child-idle")
            .map(|row| row["hidden"] == true),
        Some(true)
    );
}

// Row 723 C8: `workflow run get` shows each node run's provider run, as
// GetWorkflowRun returns it.
#[test]
fn workflow_run_get_names_the_provider_run_each_node_ran_on() {
    let ran_on = serde_json::json!({
        "provider_run_id": "provider-run-1",
        "provider": "codex",
        "model": "gpt-6-luna",
        "account_profile": "substitute-profile",
    });
    let node_run: crate::session::WorkflowNodeRun = serde_json::from_value(serde_json::json!({
        "id": "node-run-1",
        "node_id": "node-1",
        "agent_id": "agent-1",
        "status": "Completed",
        "summary": null,
        "created_at_ms": 1,
        "started_at_ms": null,
        "completed_at_ms": null,
        "ran_on": ran_on,
    }))
    .expect("a node run with its provider run should deserialize");
    let workflow_run = crate::session::WorkflowRun::new(
        "run-1",
        "workflow-1",
        "endpoint-1",
        "node-1",
        None,
        None,
        vec![node_run],
        Vec::new(),
    );
    let result = super::result::meta_command_success_result(
        "workflow run get run-1",
        &LocalDaemonResponse::WorkflowRun { workflow_run },
        &test_session(),
        &spawned_agent(),
        false,
    );
    assert!(result.ok);
    assert_eq!(
        result.payload["response"]["workflow_run"]["node_runs"][0]["ran_on"],
        ran_on
    );
}

/// Row 55: `workflow queue list` names each waiting invocation's id, queue and prompt, so an agent can
/// raise one with `workflow queue move`; the move answers with the item in its new queue.
#[test]
fn workflow_queue_list_and_move_show_the_waiting_invocations() {
    let session = test_session();
    let agent = crate::agent::AgentInstance::new(
        "agent-1",
        "agent",
        session.id(),
        Some("driver".into()),
        "codex",
        None,
        None,
        None,
        crate::agent::GridPosition::new(0, 0, 1, 1),
    );
    let queued = |id: &str, queue: &str, prompt: &str| -> crate::session::WorkflowQueuedPrompt {
        serde_json::from_value(serde_json::json!({
            "id": id, "queue_id": queue, "workflow_id": "wf-1", "endpoint_id": "e-1",
            "prompt": prompt, "source": "manual", "status": "queued",
            "created_at_ms": 1, "updated_at_ms": 1,
        }))
        .unwrap()
    };
    let listed = super::result::meta_command_success_result(
        "workflow queue list",
        &LocalDaemonResponse::QueuedWorkflowPromptsListed {
            queued_prompts: vec![
                queued("q-0", "wf-1:default", "head 0"),
                queued("q-5", "wf-1:default", "head 5"),
            ],
        },
        &session,
        &agent,
        true,
    );
    let rows = listed.payload["response"]["queued_prompts"]
        .as_array()
        .unwrap();
    assert_eq!(rows.len(), 2, "{}", listed.payload);
    assert_eq!(rows[1]["queued_prompt_id"], "q-5");
    assert_eq!(rows[1]["prompt"], "head 5");
    assert_eq!(rows[1]["queue_id"], "wf-1:default");
    let moved = super::result::meta_command_success_result(
        "workflow queue move q-5 urgent",
        &LocalDaemonResponse::QueuedWorkflowPromptUpdated {
            queued_prompt: queued("q-5", "wf-1:urgent", "head 5"),
            session: session.clone(),
        },
        &session,
        &agent,
        true,
    );
    assert_eq!(
        moved.payload["response"]["queued_prompt"]["queue_id"],
        "wf-1:urgent"
    );
}
