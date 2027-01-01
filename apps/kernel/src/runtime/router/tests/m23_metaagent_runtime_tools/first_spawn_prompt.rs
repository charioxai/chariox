// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::subtree::{room_command, world};
use super::*;

#[test]
fn cross_room_spawn_admits_one_first_prompt() {
    run_large_stack_async_test("first-spawn-prompt", || async {
        let world = world("first-spawn-prompt").await;
        let task = "create spawntask-marker.txt with text SPAWNTASK then report";
        let command = format!(
            "agent spawn started --provider dev-stub --room {} --task '{task}'",
            world.other_room
        );
        let spawned = room_command(&world, "a", &command).await;
        assert!(spawned.ok, "{spawned:?}");
        let id = spawned.payload["response"]["agent"]["id"].as_str().unwrap();
        let tasks = world
            .router
            .runtime_state
            .durable_state_store()
            .agent_tasks(Some(&world.other_room), Some(id))
            .unwrap();
        assert_eq!(tasks.len(), 1, "spawn must admit the first prompt itself");
        let author = world
            .app
            .lock()
            .await
            .agents()
            .get_agent(&world.ids["a"])
            .unwrap();
        let author_name = author.alias().unwrap_or_else(|| author.agent_ref());
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let outline =
                    crate::runtime::history_requests::execute_session_history_outline_request(
                        world.router.operational_history_store.clone(),
                        crate::local::GetSessionHistoryOutlineRequest {
                            session_id: world.other_room.clone(),
                            agent_ids: Some(vec![id.to_string()]),
                            latest_prompt_count: Some(1),
                            cursor: None,
                            after_sequence: None,
                            include_prefetched_content: false,
                        },
                    )
                    .await
                    .unwrap();
                let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = outline else {
                    panic!("unexpected child history response");
                };
                if let Some(turn) = agents.first().and_then(|agent| agent.turns.first()) {
                    assert_eq!(turn.prompt_id.as_deref(), Some(tasks[0].prompt_id.as_str()));
                    assert_eq!(turn.user_prompt.entry.text.trim_end(), task);
                    assert_eq!(
                        turn.user_prompt.entry.prompt_author.as_deref(),
                        Some(author_name)
                    );
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("first prompt must reach the child transcript");
    });
}

#[test]
fn cross_room_first_spawn_prompt_binds_and_settles_the_delegate() {
    run_large_stack_async_test("first-spawn-delegation", || async {
        use crate::durable_state::agent_lifecycle::ExecutionState;

        let world = world("first-spawn-delegation").await;
        let runtime = &world.router.runtime_state;
        let store = runtime.durable_state_store();
        let parent = &world.ids["peer"];
        let command = format!(
            "agent spawn delegated --provider dev-stub --room {} --task 'review the changes'",
            world.other_room
        );
        let spawned = room_command(&world, "peer", &command).await;
        assert!(spawned.ok, "{spawned:?}");
        let child = spawned.payload["response"]["agent"]["id"].as_str().unwrap();
        let parent_task = store
            .agent_tasks(Some(&world.room), Some(parent))
            .unwrap()
            .remove(0);
        let child_task = store
            .agent_tasks(Some(&world.other_room), Some(child))
            .unwrap()
            .remove(0);
        let obligation = parent_task
            .obligations
            .iter()
            .find(|obligation| obligation.resource_id.as_deref() == Some(child))
            .expect("spawn registers the parent's delegate obligation");
        assert_eq!(
            obligation.completion_task_id.as_deref(),
            Some(child_task.task_id.as_str()),
            "the obligation follows the child's first prompt"
        );

        runtime
            .end_agent_turn_for_tests(&world.other_room, child, false)
            .await
            .unwrap();
        let event = store
            .agent_inbox(&world.room, parent, 0)
            .unwrap()
            .into_iter()
            .find(|event| event.kind == "child_finished")
            .expect("the parent's inbox records the child's result");
        assert_eq!(event.payload["child_task_id"], child_task.task_id);
        if event.state != "handled" {
            let ack = world
                .router
                .dispatch_authenticated_runtime_tool_call(
                    &world.tokens["peer"],
                    "chariox.events.ack",
                    serde_json::json!({
                        "work_id": parent_task.task_id,
                        "origin_prompt_id": parent_task.prompt_id,
                        "sequence": event.sequence,
                        "handled": true,
                    }),
                )
                .await
                .unwrap();
            assert!(ack.ok, "{ack:?}");
        }
        runtime
            .end_agent_turn_for_tests(&world.room, parent, false)
            .await
            .unwrap();
        let settled = store.agent_task(&parent_task.task_id).unwrap().unwrap();
        assert_eq!(settled.state, ExecutionState::Done, "{settled:?}");
        assert!(settled.owner_action.is_none(), "{settled:?}");
        assert_eq!(
            settled
                .obligations
                .iter()
                .find(|entry| entry.id == obligation.id)
                .unwrap()
                .status,
            "satisfied"
        );
    });
}

#[test]
fn spawn_with_exhausted_account_marks_child_in_error_with_usage_limit_outcome_and_reason() {
    run_large_stack_async_test("first-spawn-prompt-exhausted", || async {
        use crate::local::{
            AgentTreeState, AttachToSessionRequest, ListDescendantsRequest, SubmitPromptRequest,
        };
        use crate::provider::TurnOutcomeKind;
        use crate::session::CollaborationLevel;

        let world = world("first-spawn-prompt-exhausted").await;
        let runtime = &world.router.runtime_state;
        let owner = crate::session::DEFAULT_LOCAL_USER_ID;
        let exhausted = {
            let registry = world.app.lock().await.provider_account_profile_registry();
            let account = registry
                .create_managed(owner, "codex", "Exhausted Codex 564")
                .unwrap();
            crate::test_support::exhaust_provider_account(
                &registry,
                owner,
                "codex",
                &account.profile_id,
                crate::session::unix_epoch_ms() + 6 * 24 * 60 * 60 * 1000,
            )
            .unwrap();
            account
        };

        let parent = &world.ids["peer"];
        let quiet_projection = runtime.session_snapshot_projection(&world.room, 0).unwrap();
        let command = format!(
            "agent spawn sub564 --provider codex --account-profile {} --task 'Reply with ok'",
            exhausted.profile_id
        );
        let spawned = room_command(&world, "peer", &command).await;
        assert!(
            !spawned.ok,
            "exhausted account must refuse first prompt: {spawned:?}"
        );
        let err = spawned.payload["error"].as_str().unwrap_or_default();
        assert!(
            err.contains("was created, but its first prompt could not be admitted"),
            "{err}"
        );
        assert!(
            err.contains("usage allowance is exhausted (Weekly, Credits) and resets "),
            "{err}"
        );

        let LocalDaemonResponse::AgentTree { tree } = runtime
            .list_descendants(
                owner,
                ListDescendantsRequest {
                    session_id: world.room.clone(),
                    agent_id: parent.clone(),
                },
            )
            .unwrap()
        else {
            panic!("expected agent tree");
        };
        let sub564 = tree
            .nodes
            .iter()
            .find(|node| node.alias.as_deref() == Some("sub564"))
            .expect("spawned child must remain visible in the agent tree");
        assert_eq!(sub564.state, AgentTreeState::Error, "{sub564:?}");
        assert_eq!(
            sub564.outcome,
            Some(TurnOutcomeKind::UsageLimit),
            "{sub564:?}"
        );
        let reason = sub564
            .reason
            .as_deref()
            .expect("failed spawn child must carry a bounded public reason");
        assert!(reason.contains("usage allowance is exhausted"), "{reason}");
        assert!(
            !reason.contains(&exhausted.profile_id),
            "public reason must not leak internal account profile id: {reason}"
        );
        assert_eq!(tree.totals.running, 0);
        assert_eq!(tree.totals.live, 0);

        // Live clients receive an immediate tree revision bump without waiting for a sweep.
        let after_projection = runtime.session_snapshot_projection(&world.room, 0).unwrap();
        assert_ne!(
            after_projection.agent_tree_revs.get(parent),
            quiet_projection.agent_tree_revs.get(parent),
            "spawn prompt refusal must publish the updated agent tree immediately"
        );

        // Visibility / redaction: Full sees reason; Transparent sees error+outcome without reason; Private sees no node.
        {
            let app = world.app.lock().await;
            for (invite_id, user_id, level) in [
                ("inv-564-full", "user-564-full", CollaborationLevel::Full),
                (
                    "inv-564-transparent",
                    "user-564-transparent",
                    CollaborationLevel::Transparent,
                ),
                (
                    "inv-564-private",
                    "user-564-private",
                    CollaborationLevel::Private,
                ),
            ] {
                let (_, invite) = app
                    .sessions_mut()
                    .create_session_invite(
                        &world.room,
                        invite_id.into(),
                        owner.into(),
                        None,
                        Some(1),
                        level,
                    )
                    .unwrap();
                app.sessions_mut()
                    .join_session_invite(&world.room, invite.invite_id(), user_id.into(), 1)
                    .unwrap();
            }
        }
        let read_for = |user: &str| match runtime
            .list_descendants(
                user,
                ListDescendantsRequest {
                    session_id: world.room.clone(),
                    agent_id: parent.clone(),
                },
            )
            .unwrap()
        {
            LocalDaemonResponse::AgentTree { tree } => tree,
            other => panic!("expected agent tree, got {other:?}"),
        };
        let full_node = read_for("user-564-full")
            .nodes
            .into_iter()
            .find(|n| n.agent_id == sub564.agent_id)
            .expect("full collaborator sees sub564");
        assert_eq!(full_node.state, AgentTreeState::Error);
        assert_eq!(full_node.outcome, Some(TurnOutcomeKind::UsageLimit));
        assert!(full_node.reason.is_some());

        let transparent_node = read_for("user-564-transparent")
            .nodes
            .into_iter()
            .find(|n| n.agent_id == sub564.agent_id)
            .expect("transparent collaborator sees sub564");
        assert_eq!(transparent_node.state, AgentTreeState::Error);
        assert_eq!(transparent_node.outcome, Some(TurnOutcomeKind::UsageLimit));
        assert_eq!(transparent_node.provider, "redacted");
        assert!(
            transparent_node.reason.is_none(),
            "non-parameter viewer must not read owner account/provider details in reason: {:?}",
            transparent_node.reason
        );

        assert!(
            read_for("user-564-private").nodes.is_empty(),
            "private collaborator must see no owner sub-agents"
        );

        // Recovery: switch the sub-agent to a healthy provider and submit a valid prompt.
        let sub_id = sub564.agent_id.clone();
        world
            .app
            .lock()
            .await
            .agents()
            .set_agent_runtime_profile_with_account_profile(
                &sub_id,
                "dev-stub",
                Some("dev-stub-model".to_string()),
                None,
                None,
                crate::provider::ProviderResumeState::default(),
            )
            .unwrap();
        let attach_req = LocalDaemonRequest::AttachToSession(AttachToSessionRequest {
            session_id: world.room.clone(),
            client_id: "recover-564".to_string(),
            capability_level: ClientCapabilityLevel::FullTerminal,
        });
        let attachment_id = match world
            .router
            .dispatch(
                KernelCommand::from_local_request("attach-recover-564", None, None, &attach_req),
                attach_req,
            )
            .await
            .unwrap()
        {
            LocalDaemonResponse::SessionAttached { attachment } => attachment.id().to_string(),
            other => panic!("expected attachment, got {other:?}"),
        };
        let submit_req = LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            notify: None,
            session_id: world.room.clone(),
            attachment_id,
            target_agent_id: Some(sub_id.clone()),
            prompt: "Reply with ok now".to_string(),
            attachments: Vec::new(),
        });
        let recovered_submit = world
            .router
            .dispatch(
                KernelCommand::from_local_request("submit-recover-564", None, None, &submit_req),
                submit_req,
            )
            .await
            .expect("recovery prompt on healthy provider must succeed");
        assert!(matches!(
            recovered_submit,
            LocalDaemonResponse::PromptSubmitted { .. }
        ));

        let running_tree = read_for(owner);
        let recovered_running = running_tree
            .nodes
            .iter()
            .find(|n| n.agent_id == sub_id)
            .unwrap();
        assert!(
            matches!(
                recovered_running.state,
                AgentTreeState::Starting | AgentTreeState::Running
            ),
            "recovery prompt must clear Error state immediately: {recovered_running:?}"
        );
        assert!(
            recovered_running.reason.is_none(),
            "running recovery turn must carry no stale failure reason: {recovered_running:?}"
        );

        runtime
            .end_agent_turn_for_tests(&world.room, &sub_id, false)
            .await
            .unwrap();
        let finished_tree = read_for(owner);
        let recovered_done = finished_tree
            .nodes
            .iter()
            .find(|n| n.agent_id == sub_id)
            .unwrap();
        assert_eq!(
            recovered_done.state,
            AgentTreeState::Idle,
            "{recovered_done:?}"
        );
        assert_eq!(
            recovered_done.outcome,
            Some(TurnOutcomeKind::Completed),
            "{recovered_done:?}"
        );
        assert!(recovered_done.reason.is_none(), "{recovered_done:?}");
    });
}

#[test]
fn sub_agent_direct_prompt_admission_refusal_records_error_state_and_reason() {
    run_large_stack_async_test("sub-agent-direct-prompt-refusal", || async {
        use crate::local::{
            AgentTreeState, AttachToSessionRequest, ListDescendantsRequest, SubmitPromptRequest,
        };
        use crate::provider::TurnOutcomeKind;

        let world = world("sub-agent-direct-prompt-refusal").await;
        let runtime = &world.router.runtime_state;
        let owner = crate::session::DEFAULT_LOCAL_USER_ID;
        let exhausted = {
            let registry = world.app.lock().await.provider_account_profile_registry();
            let account = registry
                .create_managed(owner, "codex", "Exhausted Direct 564")
                .unwrap();
            crate::test_support::exhaust_provider_account(
                &registry,
                owner,
                "codex",
                &account.profile_id,
                crate::session::unix_epoch_ms() + 6 * 24 * 60 * 60 * 1000,
            )
            .unwrap();
            account
        };

        let parent = &world.ids["peer"];
        let command = format!(
            "agent spawn direct564 --provider codex --account-profile {}",
            exhausted.profile_id
        );
        let spawned = room_command(&world, "peer", &command).await;
        assert!(spawned.ok, "{spawned:?}");
        let sub_id = spawned.payload["response"]["agent"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        let attach_req = LocalDaemonRequest::AttachToSession(AttachToSessionRequest {
            session_id: world.room.clone(),
            client_id: "direct-refusal-564".to_string(),
            capability_level: ClientCapabilityLevel::FullTerminal,
        });
        let attachment_id = match world
            .router
            .dispatch(
                KernelCommand::from_local_request(
                    "attach-direct-refusal-564",
                    None,
                    None,
                    &attach_req,
                ),
                attach_req,
            )
            .await
            .unwrap()
        {
            LocalDaemonResponse::SessionAttached { attachment } => attachment.id().to_string(),
            other => panic!("expected attachment, got {other:?}"),
        };

        let submit_req = LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            notify: None,
            session_id: world.room.clone(),
            attachment_id,
            target_agent_id: Some(sub_id.clone()),
            prompt: "Reply with ok".to_string(),
            attachments: Vec::new(),
        });
        let err = world
            .router
            .dispatch(
                KernelCommand::from_local_request(
                    "submit-direct-refusal-564",
                    None,
                    None,
                    &submit_req,
                ),
                submit_req,
            )
            .await
            .expect_err("exhausted account must refuse direct prompt to sub-agent");
        assert!(err.to_string().contains("usage allowance is exhausted"));

        let LocalDaemonResponse::AgentTree { tree } = runtime
            .list_descendants(
                owner,
                ListDescendantsRequest {
                    session_id: world.room.clone(),
                    agent_id: parent.clone(),
                },
            )
            .unwrap()
        else {
            panic!("expected agent tree");
        };
        let node = tree
            .nodes
            .iter()
            .find(|n| n.agent_id == sub_id)
            .expect("sub-agent must be in tree");
        assert_eq!(node.state, AgentTreeState::Error, "{node:?}");
        assert_eq!(node.outcome, Some(TurnOutcomeKind::UsageLimit), "{node:?}");
        assert!(
            node.reason
                .as_deref()
                .is_some_and(|r| r.contains("usage allowance is exhausted")),
            "{node:?}"
        );
        assert_eq!(tree.totals.running, 0);
        assert_eq!(tree.totals.live, 0);
    });
}

#[test]
fn send_agent_message_and_agents_run_account_refusal_marks_sub_agent_in_error() {
    run_large_stack_async_test("send-message-agents-run-refusal", || async {
        use crate::local::{AgentTreeState, ListDescendantsRequest};
        use crate::provider::TurnOutcomeKind;

        let world = world("send-message-agents-run-refusal").await;
        let runtime = &world.router.runtime_state;
        let owner = crate::session::DEFAULT_LOCAL_USER_ID;
        let exhausted = {
            let registry = world.app.lock().await.provider_account_profile_registry();
            let account = registry
                .create_managed(owner, "codex", "Exhausted Msg 564")
                .unwrap();
            crate::test_support::exhaust_provider_account(
                &registry,
                owner,
                "codex",
                &account.profile_id,
                crate::session::unix_epoch_ms() + 6 * 24 * 60 * 60 * 1000,
            )
            .unwrap();
            account
        };

        let parent = world.ids["peer"].clone();
        let origin_prompt_id = world
            .app
            .lock()
            .await
            .sessions()
            .get_session(&world.room)
            .unwrap()
            .active_prompt_for_agent(&parent)
            .expect("peer turn is running")
            .id()
            .to_string();

        // 1. Direct `chariox.send_agent_message` to an idle sub-agent on an exhausted account.
        let spawn_cmd = format!(
            "agent spawn msg564 --provider codex --account-profile {}",
            exhausted.profile_id
        );
        let spawned = room_command(&world, "peer", &spawn_cmd).await;
        assert!(spawned.ok, "{spawned:?}");
        let msg_sub_id = spawned.payload["response"]["agent"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let before_msg_projection = runtime.session_snapshot_projection(&world.room, 0).unwrap();
        let sent_err = world
            .router
            .dispatch_authenticated_runtime_tool_call(
                &world.tokens["peer"],
                "chariox.send_agent_message",
                serde_json::json!({
                    "agent": msg_sub_id,
                    "message": "Reply with ok",
                    "origin_prompt_id": origin_prompt_id,
                    "urgent": true,
                }),
            )
            .await
            .expect_err("exhausted account must refuse send_agent_message");
        assert!(
            sent_err
                .to_string()
                .contains("usage allowance is exhausted"),
            "{sent_err:?}"
        );
        let after_msg_projection = runtime.session_snapshot_projection(&world.room, 0).unwrap();
        assert_ne!(
            after_msg_projection.agent_tree_revs.get(&parent),
            before_msg_projection.agent_tree_revs.get(&parent),
            "send_agent_message account refusal must publish the updated agent tree immediately"
        );
        let LocalDaemonResponse::AgentTree { tree } = runtime
            .list_descendants(
                owner,
                ListDescendantsRequest {
                    session_id: world.room.clone(),
                    agent_id: parent.clone(),
                },
            )
            .unwrap()
        else {
            panic!("expected agent tree");
        };
        let msg_node = tree
            .nodes
            .iter()
            .find(|n| n.agent_id == msg_sub_id)
            .expect("msg564 must appear in tree");
        assert_eq!(msg_node.state, AgentTreeState::Error, "{msg_node:?}");
        assert_eq!(
            msg_node.outcome,
            Some(TurnOutcomeKind::UsageLimit),
            "{msg_node:?}"
        );
        assert!(
            msg_node
                .reason
                .as_deref()
                .is_some_and(|r| r.contains("usage allowance is exhausted")),
            "{msg_node:?}"
        );
        assert_eq!(tree.totals.running, 0);
        assert_eq!(tree.totals.live, 0);

        // 2. `chariox.agents.run` spawns a worker without `--task` and delivers its brief via
        //    `send_agent_message_as_caller`; account refusal must mark that worker in Error too.
        world
            .app
            .lock()
            .await
            .agents()
            .set_agent_runtime_profile_with_account_profile(
                &parent,
                "codex",
                None,
                None,
                Some(exhausted.profile_id.clone()),
                crate::provider::ProviderResumeState::default(),
            )
            .unwrap();
        let run_result = world
            .router
            .dispatch_authenticated_runtime_tool_call(
                &world.tokens["peer"],
                crate::transport::runtime_tools::AGENTS_RUN_TOOL,
                serde_json::json!({
                    "workers": [
                        {"name": "run564", "brief": "Reply with ok"},
                    ],
                    "origin_prompt_id": origin_prompt_id,
                }),
            )
            .await
            .unwrap();
        let worker_item = run_result.payload["workers"]
            .as_array()
            .and_then(|workers| workers.first())
            .expect("agents.run must report worker failure item");
        assert_eq!(worker_item["status"], "failed", "{run_result:?}");
        let run_sub_id = worker_item["agent"]
            .as_str()
            .unwrap_or_else(|| panic!("failed worker item must carry agent: {worker_item}"))
            .to_string();
        let LocalDaemonResponse::AgentTree { tree } = runtime
            .list_descendants(
                owner,
                ListDescendantsRequest {
                    session_id: world.room.clone(),
                    agent_id: parent.clone(),
                },
            )
            .unwrap()
        else {
            panic!("expected agent tree");
        };
        let run_node = tree
            .nodes
            .iter()
            .find(|n| n.agent_id == run_sub_id)
            .expect("run564 must appear in tree");
        assert_eq!(run_node.state, AgentTreeState::Error, "{run_node:?}");
        assert_eq!(
            run_node.outcome,
            Some(TurnOutcomeKind::UsageLimit),
            "{run_node:?}"
        );
        assert!(
            run_node
                .reason
                .as_deref()
                .is_some_and(|r| r.contains("usage allowance is exhausted")),
            "{run_node:?}"
        );
        assert_eq!(tree.totals.running, 0);
        assert_eq!(tree.totals.live, 0);
    });
}

#[test]
fn unauthorized_or_invalid_submit_prompt_leaves_healthy_idle_sub_agent_idle() {
    run_large_stack_async_test("submit-prompt-caller-rejection-keeps-idle", || async {
        use crate::app::KernelPreparedPromptSubmission;
        use crate::local::{
            AgentTreeState, AttachToSessionRequest, ListDescendantsRequest, SubmitPromptRequest,
        };
        use crate::runtime::agent_prompt_service::AgentPromptCommandService;
        use crate::session::{PromptQueueItem, PromptStatus};

        let world = world("submit-prompt-caller-rejection-keeps-idle").await;
        let runtime = &world.router.runtime_state;
        let owner = crate::session::DEFAULT_LOCAL_USER_ID;
        let parent = &world.ids["peer"];

        let spawned =
            room_command(&world, "peer", "agent spawn healthy564 --provider dev-stub").await;
        assert!(spawned.ok, "{spawned:?}");
        let sub_id = spawned.payload["response"]["agent"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        let attach_req = LocalDaemonRequest::AttachToSession(AttachToSessionRequest {
            session_id: world.room.clone(),
            client_id: "caller-reject-564".to_string(),
            capability_level: ClientCapabilityLevel::FullTerminal,
        });
        let attachment_id = match world
            .router
            .dispatch(
                KernelCommand::from_local_request(
                    "attach-caller-reject-564",
                    None,
                    None,
                    &attach_req,
                ),
                attach_req,
            )
            .await
            .unwrap()
        {
            LocalDaemonResponse::SessionAttached { attachment } => attachment.id().to_string(),
            other => panic!("expected attachment, got {other:?}"),
        };

        // 1. Pre-admission request validation error (`operation: "agent.lifecycle"` via invalid `/goal`).
        let invalid_goal_req = LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            notify: None,
            session_id: world.room.clone(),
            attachment_id: attachment_id.clone(),
            target_agent_id: Some(sub_id.clone()),
            prompt: "/goal".to_string(),
            attachments: Vec::new(),
        });
        let mut invalid_goal_cmd =
            KernelCommand::from_local_request("invalid-goal-564", None, None, &invalid_goal_req);
        invalid_goal_cmd.caller.connection_class =
            Some(crate::local::KernelConnectionClass::Terminal);
        let err = world
            .router
            .dispatch(invalid_goal_cmd, invalid_goal_req)
            .await
            .expect_err("invalid /goal must be rejected before admission");
        assert!(
            matches!(
                err,
                DaemonError::LocalTransport {
                    operation: "agent.lifecycle",
                    ..
                }
            ),
            "expected agent.lifecycle validation error, got {err:?}"
        );

        // 2. Caller-authorization error (`operation: "kernel access"` via revoked/unknown grant).
        let unauth_req = LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            notify: None,
            session_id: world.room.clone(),
            attachment_id: attachment_id.clone(),
            target_agent_id: Some(sub_id.clone()),
            prompt: "hello".to_string(),
            attachments: Vec::new(),
        });
        let prepared = KernelPreparedPromptSubmission {
            session_id: world.room.clone(),
            prompt: PromptQueueItem::new(
                "prompt-unauth-564",
                &attachment_id,
                &sub_id,
                "hello",
                PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        };
        let prompt_service = AgentPromptCommandService::new(
            runtime.clone(),
            world.router.provider_runtime_lanes.clone(),
        )
        .with_external_authority("grant-revoked-564".to_string(), unauth_req, None);
        let auth_err = prompt_service
            .submit_prepared_prompt(prepared)
            .await
            .err()
            .expect("revoked external grant must reject SubmitPrompt");
        assert!(
            matches!(
                auth_err,
                DaemonError::LocalTransport {
                    operation: "kernel access",
                    ..
                }
            ),
            "expected kernel access authorization error, got {auth_err:?}"
        );

        let LocalDaemonResponse::AgentTree { tree } = runtime
            .list_descendants(
                owner,
                ListDescendantsRequest {
                    session_id: world.room.clone(),
                    agent_id: parent.clone(),
                },
            )
            .unwrap()
        else {
            panic!("expected agent tree");
        };
        let node = tree
            .nodes
            .iter()
            .find(|n| n.agent_id == sub_id)
            .expect("healthy564 must remain in tree");
        assert_eq!(node.state, AgentTreeState::Idle, "{node:?}");
        assert_eq!(node.outcome, None, "{node:?}");
        assert_eq!(node.reason, None, "{node:?}");
    });
}

#[test]
fn admission_failure_reason_scrubs_room_vault_observations() {
    run_large_stack_async_test("admission-failure-scrubs-vault-observation", || async {
        use crate::local::{AgentTreeState, ListDescendantsRequest};

        let world = world("admission-failure-scrubs-vault-observation").await;
        let runtime = &world.router.runtime_state;
        let owner = crate::session::DEFAULT_LOCAL_USER_ID;
        let parent = &world.ids["peer"];

        let spawned =
            room_command(&world, "peer", "agent spawn vault564 --provider dev-stub").await;
        assert!(spawned.ok, "{spawned:?}");
        let sub_id = spawned.payload["response"]["agent"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        let vault_secret = "vault-obs-sentinel-564-never-leak";
        runtime.register_room_secret_for_tests(&world.room, vault_secret);

        let error = DaemonError::LocalTransport {
            operation: "submit prompt",
            message: format!(
                "provider refused request with secret {vault_secret} at path=/root/.chariox/auth.json"
            ),
        };
        runtime.record_sub_agent_prompt_admission_failure(
            &world.room,
            &sub_id,
            "prompt-vault-564",
            &error,
        );

        let LocalDaemonResponse::AgentTree { tree } = runtime
            .list_descendants(
                owner,
                ListDescendantsRequest {
                    session_id: world.room.clone(),
                    agent_id: parent.clone(),
                },
            )
            .unwrap()
        else {
            panic!("expected agent tree");
        };
        let node = tree
            .nodes
            .iter()
            .find(|n| n.agent_id == sub_id)
            .expect("vault564 must appear in tree");
        assert_eq!(node.state, AgentTreeState::Error, "{node:?}");
        let reason = node
            .reason
            .as_deref()
            .expect("admission failure must carry redacted reason");
        assert!(
            !reason.contains(vault_secret),
            "Room Vault observation must be scrubbed from admission failure reason: {reason}"
        );
        assert!(
            !reason.contains("/root/.chariox"),
            "path after `=` must be redacted from admission failure reason: {reason}"
        );
        assert!(reason.contains("[redacted]"), "{reason}");
    });
}

#[test]
fn row_2399_send_agent_message_refuses_unstarted_agent_with_unknown_model_without_queuing() {
    run_large_stack_async_test("row2399-send-msg-unknown-model", || async {
        use crate::provider::{
            OpenCodeProviderCatalog, OpenCodeProviderInfo, OpenCodeProviderModel,
        };
        use std::collections::BTreeMap;

        let world = world("row2399-send-msg-unknown-model").await;
        let runtime = &world.router.runtime_state;
        let owner = crate::session::DEFAULT_LOCAL_USER_ID;
        let account = world
            .app
            .lock()
            .await
            .provider_account_profile_registry()
            .create_managed(owner, "opencode", "OpenCode 2399")
            .unwrap();

        let make_catalog = |models: &[&str]| OpenCodeProviderCatalog {
            all: vec![OpenCodeProviderInfo {
                id: "opencode".to_string(),
                name: "OpenCode".to_string(),
                remote_machine_aliases: Vec::new(),
                models: models
                    .iter()
                    .map(|id| {
                        (
                            (*id).to_string(),
                            OpenCodeProviderModel {
                                id: (*id).to_string(),
                                name: (*id).to_string(),
                                status: "active".to_string(),
                                aliases: Vec::new(),
                                limit: None,
                                variants: BTreeMap::new(),
                                service_tiers: Vec::new(),
                                default_service_tier: None,
                            },
                        )
                    })
                    .collect(),
            }],
            default: BTreeMap::from([("opencode".to_string(), "big-pickle".to_string())]),
            connected: vec!["opencode".to_string()],
        };
        let catalog_req = crate::local::GetProviderCatalogRequest {
            provider: Some("opencode".to_string()),
            account_profiles: BTreeMap::from([(
                "opencode".to_string(),
                account.profile_id.clone(),
            )]),
            ..Default::default()
        };
        let cache_key = crate::runtime::provider_catalog_control::provider_catalog_cache_key(
            owner,
            &catalog_req,
        );

        // Temporarily list the model so spawn creates the unstarted agent, then remove it from
        // the account's catalog before the first message is sent.
        world
            .app
            .lock()
            .await
            .provider_catalog_projection_store()
            .update_scoped(
                &cache_key,
                make_catalog(&["big-pickle", "not-in-account-free"]),
            );

        let parent = world.ids["peer"].clone();
        let origin_prompt_id = world
            .app
            .lock()
            .await
            .sessions()
            .get_session(&world.room)
            .unwrap()
            .active_prompt_for_agent(&parent)
            .expect("peer turn is running")
            .id()
            .to_string();

        let spawn_cmd = format!(
            "agent spawn bogus2399 --provider opencode --account-profile {} --model opencode/not-in-account-free",
            account.profile_id
        );
        let spawned = room_command(&world, "peer", &spawn_cmd).await;
        assert!(spawned.ok, "{spawned:?}");
        let target_id = spawned.payload["response"]["agent"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        world
            .app
            .lock()
            .await
            .provider_catalog_projection_store()
            .update_scoped(&cache_key, make_catalog(&["big-pickle"]));

        let sent_err = world
            .router
            .dispatch_authenticated_runtime_tool_call(
                &world.tokens["peer"],
                "chariox.send_agent_message",
                serde_json::json!({
                    "agent": target_id,
                    "message": "Reply with ok",
                    "origin_prompt_id": origin_prompt_id,
                    "urgent": false,
                }),
            )
            .await
            .expect_err("send_agent_message to unstarted agent with unknown model must be refused");
        assert!(
            sent_err
                .to_string()
                .contains("unknown model \"opencode/not-in-account-free\""),
            "{sent_err:?}"
        );
        let inbox = runtime
            .durable_state_store()
            .agent_inbox(&world.room, &target_id, 0)
            .unwrap();
        assert!(
            inbox.is_empty(),
            "refused message must never stay queued in target inbox: {inbox:?}"
        );
    });
}
