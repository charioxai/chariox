use super::*;

fn hide_request(session_id: &str, agent_id: &str, hidden: bool) -> LocalDaemonRequest {
    serde_json::from_value(serde_json::json!({"HideAgent": {
        "session_id": session_id, "agent_id": agent_id, "hidden": hidden
    }}))
    .expect("HideAgent must be part of the shared protocol")
}

fn hidden_in_snapshot(h: &LocalRouterTestHarness, room: &str, agent_id: &str) -> bool {
    let snapshot: LocalDaemonRequest =
        serde_json::from_value(serde_json::json!({"GetSessionState": {"session_id": room}}))
            .unwrap();
    let value = serde_json::to_value(h.dispatch(snapshot).unwrap()).unwrap();
    value["SessionState"]["session"]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["id"] == agent_id)
        .is_some_and(|agent| agent["hidden"] == true)
}

#[test]
fn hide_agent_never_stops_its_run_or_queue_and_comes_back_when_the_work_is_done() {
    let worktree = crate::test_support::TestWorktree::new("agent-hide-work");
    let h = LocalRouterTestHarness::new();
    let LocalDaemonResponse::SessionCreated { session, .. } = h
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .unwrap()
    else {
        panic!("session")
    };
    let agent = h.spawn_workflow_test_agent(session.id(), "hide-me");
    h.launch_workflow_test_provider(session.id(), agent.id());
    let run_id = h.with_app(|app| {
        app.providers()
            .get_run_for_agent(session.id(), agent.id())
            .unwrap()
            .id()
            .to_string()
    });
    let LocalDaemonResponse::SessionAttached { attachment } = h
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().into(),
                client_id: "hide-test".into(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
        .unwrap()
    else {
        panic!("attachment")
    };
    for text in ["first hidden work", "queued hidden work"] {
        h.dispatch(LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            notify: None,
            session_id: session.id().into(),
            attachment_id: attachment.id().into(),
            target_agent_id: Some(agent.id().into()),
            prompt: text.into(),
            attachments: vec![],
        }))
        .unwrap();
    }

    let hidden = serde_json::to_value(
        h.dispatch(hide_request(session.id(), agent.id(), true))
            .expect("a working agent can be hidden"),
    )
    .unwrap();
    assert_eq!(hidden["AgentHidden"]["agent"]["hidden"], true);
    assert_eq!(hidden["AgentHidden"]["agent"]["archived"], false);
    assert_ne!(
        h.with_app(|app| app.providers().get_run(&run_id).unwrap().state()),
        crate::provider::ProviderRunState::Ended,
        "hiding must not end the run"
    );
    assert!(
        h.with_app(|app| {
            let room = app.sessions().get_session(session.id()).unwrap();
            room.active_prompt_for_agent(agent.id()).is_some()
                && room
                    .queued_prompts_for_agent(agent.id())
                    .is_some_and(|queue| queue.len() == 1)
        }),
        "hiding must keep the active and the queued prompt"
    );
    assert!(hidden_in_snapshot(&h, session.id(), agent.id()));

    h.dispatch(LocalDaemonRequest::CompletePrompt(CompletePromptRequest {
        session_id: session.id().into(),
    }))
    .unwrap();
    assert!(
        hidden_in_snapshot(&h, session.id(), agent.id()),
        "the queued prompt is still work, so the agent stays hidden"
    );
    h.dispatch(LocalDaemonRequest::CompletePrompt(CompletePromptRequest {
        session_id: session.id().into(),
    }))
    .unwrap();
    assert!(
        !hidden_in_snapshot(&h, session.id(), agent.id()),
        "the last prompt finished, so the agent is back in every client's Room"
    );
}

#[test]
fn hide_agent_on_an_idle_agent_stays_until_it_is_unhidden_and_checks_ownership() {
    let worktree = crate::test_support::TestWorktree::new("agent-hide-idle");
    let h = LocalRouterTestHarness::new();
    let LocalDaemonResponse::SessionCreated {
        session,
        agent: Some(agent),
        ..
    } = h
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .unwrap()
    else {
        panic!("session")
    };
    assert!(h
        .dispatch(hide_request("wrong-room", agent.id(), true))
        .is_err());
    assert!(h
        .dispatch_as_user("other-user", hide_request(session.id(), agent.id(), true))
        .is_err());
    assert!(!hidden_in_snapshot(&h, session.id(), agent.id()));
    h.dispatch(hide_request(session.id(), agent.id(), true))
        .unwrap();
    assert!(hidden_in_snapshot(&h, session.id(), agent.id()));
    let restored = serde_json::to_value(
        h.dispatch(hide_request(session.id(), agent.id(), false))
            .unwrap(),
    )
    .unwrap();
    assert!(restored["AgentHidden"]["agent"].get("hidden").is_none());
    assert!(!hidden_in_snapshot(&h, session.id(), agent.id()));
}

#[test]
fn hide_agent_protocol_shape_and_hash() {
    let value = serde_json::to_value(hide_request("room", "agent", true)).unwrap();
    assert_eq!(
        value,
        serde_json::json!({"HideAgent": {"session_id":"room", "agent_id":"agent", "hidden":true}})
    );
}

#[test]
fn hidden_agent_is_flagged_in_the_public_snapshot() {
    let worktree = crate::test_support::TestWorktree::new("agent-hide-public");
    let h = LocalRouterTestHarness::new();
    let LocalDaemonResponse::SessionCreated {
        session,
        agent: Some(agent),
        ..
    } = h
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .unwrap()
    else {
        panic!("session")
    };
    let flagged = |h: &LocalRouterTestHarness| {
        let LocalDaemonResponse::RoomListSnapshot { snapshot } = h
            .dispatch(LocalDaemonRequest::GetRoomListSnapshot(
                GetRoomListSnapshotRequest,
            ))
            .unwrap()
        else {
            panic!("expected snapshot")
        };
        serde_json::to_value(snapshot).unwrap()["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|room| room["id"] == session.id())
            .flat_map(|room| room["agents"].as_array().unwrap().clone())
            .find(|each| each["id"] == agent.id())
            .map(|each| each["hidden"] == true)
            .unwrap_or(false)
    };
    assert!(!flagged(&h));
    h.dispatch(hide_request(session.id(), agent.id(), true))
        .unwrap();
    assert!(
        flagged(&h),
        "the Navigator's snapshot names the hidden agent"
    );
}

#[test]
fn row_1256_hide_sub_agents_persists_hidden_in_list_descendants_and_reopens_on_unhide_or_new_spawn()
{
    let worktree = crate::test_support::TestWorktree::new("agent-hide-subagents-r1256");
    let h = LocalRouterTestHarness::new();
    let LocalDaemonResponse::SessionCreated {
        session,
        agent: Some(root),
        ..
    } = h
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .unwrap()
    else {
        panic!("session")
    };
    let spawn_child = |alias: &str, parent_id: &str| {
        let req: crate::local::SpawnAgentRequest = serde_json::from_value(serde_json::json!({
            "session_id": session.id(),
            "alias": alias,
            "provider": "codex",
        }))
        .unwrap();
        let LocalDaemonResponse::AgentSpawned { agent, .. } =
            h.dispatch(LocalDaemonRequest::SpawnAgent(req)).unwrap()
        else {
            panic!("spawn child")
        };
        h.dispatch(LocalDaemonRequest::SetAgentParent(
            crate::local::SetAgentParentRequest {
                session_id: session.id().to_string(),
                agent_id: agent.id().to_string(),
                parent_agent_id: Some(parent_id.to_string()),
            },
        ))
        .unwrap();
        agent
    };
    let c1 = spawn_child("child-1", root.id());
    let c2 = spawn_child("child-2", root.id());
    let gc1 = spawn_child("grandchild-1", c1.id());

    let list_hidden = || -> Vec<(String, bool)> {
        let LocalDaemonResponse::AgentTree { tree } = h
            .dispatch(LocalDaemonRequest::ListDescendants(
                crate::local::ListDescendantsRequest {
                    session_id: session.id().to_string(),
                    agent_id: root.id().to_string(),
                },
            ))
            .unwrap()
        else {
            panic!("tree")
        };
        tree.nodes
            .into_iter()
            .map(|n| (n.agent_id, n.hidden))
            .collect()
    };

    assert_eq!(
        list_hidden(),
        vec![
            (c1.id().to_string(), false),
            (c2.id().to_string(), false),
            (gc1.id().to_string(), false),
        ]
    );

    // Hide all sub-agents in kernel state (never stopped or deleted).
    let LocalDaemonResponse::SubAgentsHidden {
        hidden,
        affected_agent_ids,
        ..
    } = h
        .dispatch(LocalDaemonRequest::HideSubAgents(
            crate::local::HideSubAgentsRequest {
                session_id: session.id().to_string(),
                agent_id: root.id().to_string(),
                hidden: true,
            },
        ))
        .unwrap()
    else {
        panic!("sub-agents hidden")
    };
    assert!(hidden);
    assert_eq!(affected_agent_ids.len(), 3);
    assert!(list_hidden().iter().all(|(_, h)| *h));

    // Reopening one hidden sub-agent from the side panel clears its hidden flag in kernel state.
    h.dispatch(hide_request(session.id(), c2.id(), false))
        .unwrap();
    let after_reopen = list_hidden();
    assert!(after_reopen.iter().any(|(id, h)| id == c2.id() && !*h));
    assert!(after_reopen.iter().any(|(id, h)| id == c1.id() && *h));

    // Hide again, then spawn a new sub-agent: the new sub-agent starts visible (hidden: false).
    h.dispatch(LocalDaemonRequest::HideSubAgents(
        crate::local::HideSubAgentsRequest {
            session_id: session.id().to_string(),
            agent_id: root.id().to_string(),
            hidden: true,
        },
    ))
    .unwrap();
    let c3 = spawn_child("child-3", root.id());
    let after_new = list_hidden();
    assert!(after_new.iter().any(|(id, h)| id == c3.id() && !*h));
}
