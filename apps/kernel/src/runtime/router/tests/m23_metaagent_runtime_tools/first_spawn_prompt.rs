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
                let LocalDaemonResponse::SessionHistoryOutline { agents } = outline else {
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
            err.contains("usage allowance and credits are exhausted"),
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
        assert!(
            reason.contains("usage allowance and credits are exhausted"),
            "{reason}"
        );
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
        assert!(err
            .to_string()
            .contains("usage allowance and credits are exhausted"));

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
                .is_some_and(|r| r.contains("usage allowance and credits are exhausted")),
            "{node:?}"
        );
        assert_eq!(tree.totals.running, 0);
        assert_eq!(tree.totals.live, 0);
    });
}
