//! MP-08 / MP-10 / MP-11: bundled view retains ordinary admission and attach semantics.
use super::*;

fn view_request(session_id: &str, preferred: Option<&str>) -> LocalDaemonRequest {
    LocalDaemonRequest::AttachSessionView(crate::local::AttachSessionViewRequest {
        session_id: session_id.into(),
        client_id: "initial-view-client".into(),
        capability_level: ClientCapabilityLevel::FullTerminal,
        preferred_agent_id: preferred.map(str::to_string),
        latest_prompt_count: None,
    })
}

#[test]
fn mp08_mp10_initial_session_view_reuses_state_history_and_attachment_paths() {
    let harness = LocalRouterTestHarness::new();
    let request = harness.fixture_session_request("initial-session-view");
    let session = match harness
        .dispatch(LocalDaemonRequest::CreateSession(request))
        .unwrap()
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session,
        _ => panic!("expected session"),
    };
    let response = harness.dispatch(view_request(session.id(), None)).unwrap();
    let encoded = serde_json::to_value(&response).unwrap();
    assert_eq!(
        encoded["SessionViewAttached"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        ["attachment", "history", "state"]
    );
    assert!(encoded["SessionViewAttached"]["state"]
        .get("SessionState")
        .is_some());
    assert!(encoded["SessionViewAttached"]["history"]
        .get("SessionHistoryOutline")
        .is_some());
    let LocalDaemonResponse::SessionViewAttached {
        attachment,
        state,
        history,
    } = response
    else {
        panic!("expected initial view");
    };
    assert_eq!(attachment.session_id(), session.id());
    let LocalDaemonResponse::SessionState {
        session: projected, ..
    } = *state
    else {
        panic!("expected ordinary state");
    };
    assert_eq!(projected.id(), session.id());
    let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = *history else {
        panic!("expected ordinary outline");
    };
    assert_eq!(agents.len(), projected.agents().len());
    assert!(agents.iter().all(|agent| agent.prefetched_blobs.is_none()));
    // Same-client reattach still uses the ordinary replacement binding.
    let replacement = harness.dispatch(view_request(session.id(), None)).unwrap();
    let LocalDaemonResponse::SessionViewAttached {
        attachment: replacement,
        ..
    } = replacement
    else {
        panic!("expected replacement view");
    };
    assert_ne!(replacement.id(), attachment.id());
    assert!(harness
        .dispatch(LocalDaemonRequest::DetachFromSession(
            DetachFromSessionRequest {
                attachment_id: replacement.id().into(),
            }
        ))
        .is_ok());
}

#[test]
fn mp08_mp10_mp11_initial_session_view_denies_nonmember_before_attachment() {
    let harness = LocalRouterTestHarness::new();
    let request = harness.fixture_session_request("initial-session-view-admission");
    let session = match harness
        .dispatch(LocalDaemonRequest::CreateSession(request))
        .unwrap()
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session,
        _ => panic!("expected session"),
    };
    assert!(harness
        .dispatch_as_user("foreign-user", view_request(session.id(), None))
        .is_err());
    let before = serde_json::to_value(
        harness
            .dispatch(LocalDaemonRequest::GetSessionState(
                GetSessionStateRequest {
                    session_id: session.id().into(),
                },
            ))
            .unwrap(),
    )
    .unwrap();
    assert!(harness
        .dispatch(view_request("missing-session", None))
        .is_err());
    let after = serde_json::to_value(
        harness
            .dispatch(LocalDaemonRequest::GetSessionState(
                GetSessionStateRequest {
                    session_id: session.id().into(),
                },
            ))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(before, after);
}

#[test]
fn mp08_mp10_initial_session_view_selects_the_preferred_six_agent_group() {
    let harness = LocalRouterTestHarness::new();
    let request = harness.fixture_session_request("initial-session-view-desk");
    let session = match harness
        .dispatch(LocalDaemonRequest::CreateSession(request))
        .unwrap()
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session,
        _ => panic!("expected session"),
    };
    for index in 1..8 {
        harness
            .dispatch(LocalDaemonRequest::SpawnAgent(SpawnAgentRequest {
                instructions: None,
                initial_task: None,
                peer_spawn: None,
                max_context_tokens: None,
                no_subscribe: false,
                session_id: session.id().into(),
                account_profile: None,
                alias: Some(format!("view-agent-{index}")),
                provider: Some("slow-structured".into()),
                model: Some("default".into()),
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
            .unwrap();
    }
    let LocalDaemonResponse::SessionState { session, .. } = harness
        .dispatch(LocalDaemonRequest::GetSessionState(
            GetSessionStateRequest {
                session_id: session.id().into(),
            },
        ))
        .unwrap()
    else {
        panic!("expected state")
    };
    let preferred = session.agents()[7].id();
    let LocalDaemonResponse::SessionViewAttached { history, .. } = harness
        .dispatch(view_request(session.id(), Some(preferred)))
        .unwrap()
    else {
        panic!("expected view");
    };
    let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = *history else {
        panic!("expected outline")
    };
    let mut expected = session.agents()[6..]
        .iter()
        .map(|agent| agent.id().to_string())
        .collect::<Vec<_>>();
    expected.sort();
    assert_eq!(
        agents
            .iter()
            .map(|agent| agent.agent_id.clone())
            .collect::<Vec<_>>(),
        expected
    );
}

#[test]
fn mp08_mp10_mp11_initial_view_is_a_bounded_latest_turn_not_a_blob_download() {
    use crate::history::{HistoryEventTurnContext, SessionHistoryEntry};
    use crate::terminal::TerminalOutputKind;
    let harness = LocalRouterTestHarness::new();
    let request = harness.fixture_session_request("initial-view-medium-history");
    let LocalDaemonResponse::SessionCreated { session, .. } = harness
        .dispatch(LocalDaemonRequest::CreateSession(request))
        .unwrap()
    else {
        panic!("session")
    };
    for index in 1..6 {
        harness
            .dispatch(LocalDaemonRequest::SpawnAgent(SpawnAgentRequest {
                instructions: None,
                initial_task: None,
                peer_spawn: None,
                max_context_tokens: None,
                no_subscribe: false,
                session_id: session.id().into(),
                account_profile: None,
                alias: Some(format!("preview-{index}")),
                provider: Some("slow-structured".into()),
                model: Some("default".into()),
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
            .unwrap();
    }
    let LocalDaemonResponse::SessionState { session, .. } = harness
        .dispatch(LocalDaemonRequest::GetSessionState(
            GetSessionStateRequest {
                session_id: session.id().into(),
            },
        ))
        .unwrap()
    else {
        panic!("state")
    };
    let store = harness.with_app(|app| app.operational_history_store());
    let tool_body = "source line\n".repeat(8_192);
    for agent in session.agents() {
        for turn in 0..5 {
            let context = HistoryEventTurnContext {
                session_id: Some(session.id().into()),
                agent_id: Some(agent.id().into()),
                provider_run_id: Some("preview-run".into()),
                prompt_id: Some(format!("prompt-{}-{turn}", agent.id())),
                turn_id: Some(format!("turn-{}-{turn}", agent.id())),
                ..Default::default()
            };
            store
                .append_transcript(
                    &SessionHistoryEntry::user_prompt(
                        session.id(),
                        "preview-client",
                        agent.id(),
                        format!("Review source part {turn}"),
                    ),
                    context.clone(),
                )
                .unwrap();
            store.append_transcript(&SessionHistoryEntry::provider_output(
                session.id(), "preview-run", Some(agent.id()), TerminalOutputKind::ProviderTool,
                Some(format!("read-{}-{turn}", agent.id())),
                serde_json::json!({"id": format!("read-{}-{turn}", agent.id()), "tool": "read",
                    "status": "completed", "path": "src/lib.rs", "output": tool_body}).to_string()), context.clone()).unwrap();
            store
                .append_transcript(
                    &SessionHistoryEntry::provider_output(
                        session.id(),
                        "preview-run",
                        Some(agent.id()),
                        TerminalOutputKind::ProviderOutput,
                        Some(format!("answer-{}-{turn}", agent.id())),
                        "Source review conclusion.\n".repeat(80),
                    ),
                    context,
                )
                .unwrap();
        }
    }
    let response = harness.dispatch(view_request(session.id(), None)).unwrap();
    let bytes = serde_json::to_vec(&response).unwrap().len();
    eprintln!("MP-08 / MP-10 / MP-11 initial-view six-agent five-turn bytes={bytes}");
    assert!(
        bytes <= 64 * 1024,
        "initial view carries full blob bodies: {bytes} bytes"
    );
    let LocalDaemonResponse::SessionViewAttached { history, .. } = response else {
        panic!("view")
    };
    let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = *history else {
        panic!("outline")
    };
    assert_eq!(agents.len(), 6);
    for agent in agents {
        assert_eq!(agent.turns.len(), 1);
        assert!(agent.prefetched_blobs.is_none());
        assert!(agent.turns[0].user_prompt.entry.text.ends_with("part 4"));
        let tool = agent.turns[0]
            .blobs
            .iter()
            .find(|blob| blob.kind == crate::history::SessionHistoryEntryKind::ProviderTool)
            .unwrap();
        assert!(tool
            .preview
            .as_ref()
            .is_some_and(|preview| preview.contains("src/lib.rs")));
        let LocalDaemonResponse::SessionHistoryBlobContents { blobs } = harness
            .dispatch(LocalDaemonRequest::GetSessionHistoryBlobContents(
                crate::local::GetSessionHistoryBlobContentsRequest {
                    session_id: session.id().into(),
                    agent_id: agent.agent_id.clone(),
                    blob_ids: vec![tool.blob_id.clone()],
                },
            ))
            .unwrap()
        else {
            panic!("details")
        };
        assert!(blobs[0]
            .entries
            .iter()
            .any(
                |entry| serde_json::from_str::<serde_json::Value>(&entry.entry.text)
                    .ok()
                    .and_then(|value| value
                        .get("output")
                        .and_then(|output| output.as_str())
                        .map(str::to_owned))
                    .as_deref()
                    == Some(tool_body.as_str())
            ));
        let LocalDaemonResponse::SessionHistoryOutline { agents: older, .. } = harness
            .dispatch(LocalDaemonRequest::GetSessionHistoryOutline(
                crate::local::GetSessionHistoryOutlineRequest {
                    session_id: session.id().into(),
                    agent_ids: Some(vec![agent.agent_id]),
                    latest_prompt_count: Some(4),
                    cursor: agent.next_cursor,
                    after_sequence: None,
                    include_prefetched_content: false,
                },
            ))
            .unwrap()
        else {
            panic!("older outline")
        };
        assert_eq!(
            older[0].turns.len(),
            4,
            "initial preview preserves ordinary older-history paging"
        );
    }
}

#[test]
fn row325_late_session_view_attach_receives_pre_existing_turnless_notices() {
    use crate::history::{HistoryEventTurnContext, SessionHistoryEntry};
    let harness = LocalRouterTestHarness::new();
    let request = harness.fixture_session_request("row325-late-view");
    let (session, agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(request))
        .unwrap()
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        _ => panic!("expected session"),
    };
    let store = harness.with_app(|app| app.operational_history_store());
    store
        .append_transcript(
            &SessionHistoryEntry::notice(
                session.id(),
                None,
                Some(agent.id()),
                "Chariox trusted /workspace/row325 for Claude Code.",
            ),
            HistoryEventTurnContext {
                session_id: Some(session.id().into()),
                agent_id: Some(agent.id().into()),
                ..Default::default()
            },
        )
        .unwrap();
    store
        .append_transcript(
            &SessionHistoryEntry::notice(
                session.id(),
                None,
                None,
                "Kernel storage has space again. The kernel is saving changes again.",
            ),
            HistoryEventTurnContext {
                session_id: Some(session.id().into()),
                ..Default::default()
            },
        )
        .unwrap();

    let response = harness
        .dispatch(view_request(session.id(), None))
        .expect("late client view attach should succeed");
    let LocalDaemonResponse::SessionViewAttached { history, .. } = response else {
        panic!("expected SessionViewAttached");
    };
    let LocalDaemonResponse::SessionHistoryOutline {
        agents, notices, ..
    } = *history
    else {
        panic!("expected SessionHistoryOutline");
    };
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0].turns.len(), 0);
    assert_eq!(agents[0].notices.len(), 1);
    assert_eq!(
        agents[0].notices[0].entry.text,
        "Chariox trusted /workspace/row325 for Claude Code."
    );
    assert_eq!(notices.len(), 1);
    assert_eq!(
        notices[0].entry.text,
        "Kernel storage has space again. The kernel is saving changes again."
    );
}

#[test]
fn row3127_attach_session_view_with_several_agents_and_long_state_stays_under_relay_ceiling() {
    use crate::history::{HistoryEvent, HistoryEventTurnContext, SessionHistoryEntry};
    use crate::terminal::TerminalOutputKind;

    let harness = LocalRouterTestHarness::new();
    let request = harness.fixture_session_request("row3127-multi-agent-long-state");
    let session = match harness
        .dispatch(LocalDaemonRequest::CreateSession(request))
        .unwrap()
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session,
        _ => panic!("expected session"),
    };
    // Add 20 more agents with maximum-size instructions (8 KiB each) so SessionState
    // itself is large (> 180 KiB) across several agents.
    let long_instructions = "i".repeat(8 * 1024);
    for index in 1..21 {
        harness
            .dispatch(LocalDaemonRequest::SpawnAgent(SpawnAgentRequest {
                instructions: Some(long_instructions.clone()),
                initial_task: None,
                peer_spawn: None,
                max_context_tokens: None,
                no_subscribe: false,
                session_id: session.id().into(),
                account_profile: None,
                alias: Some(format!("long-state-agent-{index}")),
                provider: Some("slow-structured".into()),
                model: Some("default".into()),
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
            .unwrap();
    }
    let LocalDaemonResponse::SessionState { session, .. } = harness
        .dispatch(LocalDaemonRequest::GetSessionState(
            GetSessionStateRequest {
                session_id: session.id().into(),
            },
        ))
        .unwrap()
    else {
        panic!("expected state")
    };
    let agent_ids = session
        .agents()
        .iter()
        .take(6)
        .map(|agent| agent.id().to_string())
        .collect::<Vec<_>>();
    assert_eq!(agent_ids.len(), 6);

    let store = harness.with_app(|app| app.operational_history_store());
    let detail = "p".repeat(420);
    let mut sequence = 10u64;
    for agent_id in &agent_ids {
        for turn_index in 0..4u64 {
            let turn_id = format!("{agent_id}-turn-{turn_index}");
            let context = HistoryEventTurnContext {
                session_id: Some(session.id().to_string()),
                agent_id: Some(agent_id.clone()),
                turn_id: Some(turn_id.clone()),
                prompt_id: Some(turn_id.clone()),
                provider_run_id: Some("run-1".to_string()),
                ..Default::default()
            };
            let mut batch = vec![HistoryEvent::transcript(
                sequence,
                &SessionHistoryEntry::user_prompt(
                    session.id(),
                    "attachment-1",
                    agent_id,
                    format!("prompt {turn_index}"),
                ),
                context.clone(),
            )];
            sequence += 1;
            for step in 0..70u64 {
                batch.push(HistoryEvent::transcript(
                    sequence,
                    &SessionHistoryEntry::provider_output(
                        session.id(),
                        "run-1",
                        Some(agent_id),
                        TerminalOutputKind::ProviderTool,
                        Some(format!("call-{agent_id}-{turn_index}-{step}")),
                        format!(
                            r#"{{"id":"call-{agent_id}-{turn_index}-{step}","tool":"shell","status":"completed","detail":"{detail}"}}"#
                        ),
                    ),
                    context.clone(),
                ));
                sequence += 1;
            }
            batch.push(HistoryEvent::transcript(
                sequence,
                &SessionHistoryEntry::provider_output(
                    session.id(),
                    "run-1",
                    Some(agent_id),
                    TerminalOutputKind::ProviderOutput,
                    Some(format!("ans-{turn_index}")),
                    "done",
                ),
                context,
            ));
            sequence += 1;
            store.append_many(&batch).unwrap();
        }
    }

    let response = harness
        .dispatch(LocalDaemonRequest::AttachSessionView(
            crate::local::AttachSessionViewRequest {
                session_id: session.id().into(),
                client_id: "row3127-client".into(),
                capability_level: ClientCapabilityLevel::FullTerminal,
                preferred_agent_id: Some(agent_ids[0].clone()),
                latest_prompt_count: Some(4),
            },
        ))
        .expect("attach session view must succeed");

    let encoded = serde_json::to_vec(&response).expect("serialize SessionViewAttached");
    assert!(
        encoded.len() <= 1024 * 1024,
        "SessionViewAttached with 6 agents and long state was {} bytes (> 1 MiB)",
        encoded.len()
    );
    let LocalDaemonResponse::SessionViewAttached { history, .. } = response else {
        panic!("expected SessionViewAttached");
    };
    let LocalDaemonResponse::SessionHistoryOutline {
        agents,
        remaining_agent_ids,
        ..
    } = *history
    else {
        panic!("expected SessionHistoryOutline");
    };
    assert!(
        agents
            .iter()
            .any(|agent| agent.agent_id == agent_ids[0] && !agent.turns.is_empty()),
        "preferred agent keeps its newest turn in the bounded attach reply"
    );
    let accounted: std::collections::BTreeSet<&str> = agents
        .iter()
        .map(|agent| agent.agent_id.as_str())
        .chain(remaining_agent_ids.iter().map(String::as_str))
        .collect();
    assert_eq!(
        accounted.len(),
        session.agents().len(),
        "attach history must account for every Room agent via agents + remaining_agent_ids"
    );
}

#[test]
fn row3127_attach_session_view_never_drops_preferred_and_lists_spilled_idle_agent_in_remaining() {
    use crate::history::{HistoryEvent, HistoryEventTurnContext, SessionHistoryEntry};
    use crate::terminal::TerminalOutputKind;

    let harness = LocalRouterTestHarness::new();
    let request = harness.fixture_session_request("row3127-small-room-spilled-idle");
    let session = match harness
        .dispatch(LocalDaemonRequest::CreateSession(request))
        .unwrap()
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session,
        _ => panic!("expected session"),
    };
    // <= 6 agents total (4 agents): preferred agent + 3 others including an idle agent.
    for index in 1..4 {
        harness
            .dispatch(LocalDaemonRequest::SpawnAgent(SpawnAgentRequest {
                instructions: None,
                initial_task: None,
                peer_spawn: None,
                max_context_tokens: None,
                no_subscribe: false,
                session_id: session.id().into(),
                account_profile: None,
                alias: Some(format!("small-room-agent-{index}")),
                provider: Some("slow-structured".into()),
                model: Some("default".into()),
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
            .unwrap();
    }
    let LocalDaemonResponse::SessionState { session, .. } = harness
        .dispatch(LocalDaemonRequest::GetSessionState(
            GetSessionStateRequest {
                session_id: session.id().into(),
            },
        ))
        .unwrap()
    else {
        panic!("expected state")
    };
    let agent_ids: Vec<String> = session
        .agents()
        .iter()
        .map(|agent| agent.id().to_string())
        .collect();
    assert_eq!(agent_ids.len(), 4);

    let store = harness.with_app(|app| app.operational_history_store());
    let detail = "d".repeat(420);
    let mut seq = 10u64;
    // Give each of the 4 agents ~350 KiB of history (1.4 MiB total > 900 KiB attach budget),
    // with the 4th agent idle and preferred = agent_ids[2].
    for agent_id in &agent_ids {
        let turn_id = format!("{agent_id}-turn-0");
        let context = HistoryEventTurnContext {
            session_id: Some(session.id().to_string()),
            agent_id: Some(agent_id.clone()),
            turn_id: Some(turn_id.clone()),
            prompt_id: Some(turn_id.clone()),
            provider_run_id: Some("run-1".to_string()),
            ..Default::default()
        };
        let mut batch = vec![HistoryEvent::transcript(
            seq,
            &SessionHistoryEntry::user_prompt(
                session.id(),
                "attachment-1",
                agent_id,
                format!("prompt for {agent_id}"),
            ),
            context.clone(),
        )];
        seq += 1;
        for step in 0..420u64 {
            batch.push(HistoryEvent::transcript(
                seq,
                &SessionHistoryEntry::provider_output(
                    session.id(),
                    "run-1",
                    Some(agent_id),
                    TerminalOutputKind::ProviderTool,
                    Some(format!("c-{agent_id}-{step}")),
                    format!(
                        r#"{{"id":"c-{agent_id}-{step}","tool":"shell","status":"completed","detail":"{detail}"}}"#
                    ),
                ),
                context.clone(),
            ));
            seq += 1;
        }
        batch.push(HistoryEvent::transcript(
            seq,
            &SessionHistoryEntry::provider_output(
                session.id(),
                "run-1",
                Some(agent_id),
                TerminalOutputKind::ProviderOutput,
                Some("ans-0".to_string()),
                "done",
            ),
            context,
        ));
        seq += 1;
        store.append_many(&batch).unwrap();
    }

    let preferred = agent_ids[2].clone();
    let response = harness
        .dispatch(LocalDaemonRequest::AttachSessionView(
            crate::local::AttachSessionViewRequest {
                session_id: session.id().into(),
                client_id: "row3127-small-client".into(),
                capability_level: ClientCapabilityLevel::FullTerminal,
                preferred_agent_id: Some(preferred.clone()),
                latest_prompt_count: Some(4),
            },
        ))
        .expect("attach succeeds");
    let encoded = serde_json::to_vec(&response).expect("serialize attach");
    assert!(
        encoded.len() <= 1024 * 1024,
        "SessionViewAttached was {} B (> 1 MiB)",
        encoded.len()
    );
    let LocalDaemonResponse::SessionViewAttached { history, .. } = response else {
        panic!("expected SessionViewAttached");
    };
    let LocalDaemonResponse::SessionHistoryOutline {
        agents,
        remaining_agent_ids,
        ..
    } = *history
    else {
        panic!("expected SessionHistoryOutline");
    };
    assert_eq!(
        agents[0].agent_id, preferred,
        "looked-at preferred agent must arrive first and never be dropped"
    );
    assert!(
        !remaining_agent_ids.is_empty(),
        "spilled agents in <= 6-agent Room must be named in remaining_agent_ids"
    );
    let accounted: std::collections::BTreeSet<&str> = agents
        .iter()
        .map(|a| a.agent_id.as_str())
        .chain(remaining_agent_ids.iter().map(String::as_str))
        .collect();
    assert_eq!(
        accounted.len(),
        4,
        "every agent accounted for, none silently empty"
    );

    // Follow-up GetSessionHistoryOutline for remaining_agent_ids recovers all remaining agents.
    let mut next_ids = remaining_agent_ids;
    let mut recovered: std::collections::BTreeSet<String> =
        agents.iter().map(|a| a.agent_id.clone()).collect();
    while !next_ids.is_empty() {
        let follow = harness
            .dispatch(LocalDaemonRequest::GetSessionHistoryOutline(
                crate::local::GetSessionHistoryOutlineRequest {
                    session_id: session.id().into(),
                    agent_ids: Some(next_ids.clone()),
                    latest_prompt_count: Some(2),
                    cursor: None,
                    after_sequence: None,
                    include_prefetched_content: false,
                },
            ))
            .expect("follow-up part succeeds");
        assert!(serde_json::to_vec(&follow).unwrap().len() <= 1024 * 1024);
        let LocalDaemonResponse::SessionHistoryOutline {
            agents: part_agents,
            remaining_agent_ids: part_remaining,
            ..
        } = follow
        else {
            panic!("expected outline");
        };
        assert!(!part_agents.is_empty());
        for agent in part_agents {
            assert!(!agent.turns.is_empty());
            recovered.insert(agent.agent_id);
        }
        next_ids = part_remaining;
    }
    assert_eq!(recovered.len(), 4);
}

#[test]
fn row3127_attach_reconcile_includes_agent_started_between_selected_and_final_state() {
    use crate::history::{HistoryEvent, HistoryEventTurnContext, SessionHistoryEntry};
    use crate::runtime::router::session_view::{
        initial_view_agent_ids, reconcile_attach_history_membership,
    };
    use crate::terminal::TerminalOutputKind;

    let harness = LocalRouterTestHarness::new();
    let request = harness.fixture_session_request("row3127-late-started-agent");
    let LocalDaemonResponse::SessionCreated { session, .. } = harness
        .dispatch(LocalDaemonRequest::CreateSession(request))
        .expect("create session")
    else {
        panic!("expected SessionCreated");
    };
    // Start 7 agents so `outside_group_ids` is non-empty when `selected` is captured.
    for index in 1..7 {
        harness
            .dispatch(LocalDaemonRequest::SpawnAgent(SpawnAgentRequest {
                instructions: None,
                initial_task: None,
                peer_spawn: None,
                max_context_tokens: None,
                no_subscribe: false,
                session_id: session.id().into(),
                account_profile: None,
                alias: Some(format!("initial-{index}")),
                provider: Some("slow-structured".into()),
                model: Some("default".into()),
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
            .expect("spawn initial agent");
    }

    // 1. Capture `selected` and compute `(agent_ids, outside_group_ids)` before the new agent starts.
    let LocalDaemonResponse::SessionState {
        session: selected, ..
    } = harness
        .dispatch(LocalDaemonRequest::GetSessionState(
            GetSessionStateRequest {
                session_id: session.id().into(),
            },
        ))
        .expect("read selected state")
    else {
        panic!("expected SessionState");
    };
    let (agent_ids, outside_group_ids) =
        initial_view_agent_ids(&selected, Some(selected.agents()[0].id()));
    assert_eq!(agent_ids.len(), 6);
    assert_eq!(outside_group_ids.len(), 1);

    // 2. An agent starts between `selected` and the final `GetSessionState`, with its first history.
    let LocalDaemonResponse::AgentSpawned {
        agent: late_agent, ..
    } = harness
        .dispatch(LocalDaemonRequest::SpawnAgent(SpawnAgentRequest {
            instructions: None,
            initial_task: None,
            peer_spawn: None,
            max_context_tokens: None,
            no_subscribe: false,
            session_id: session.id().into(),
            account_profile: None,
            alias: Some("late-started".into()),
            provider: Some("slow-structured".into()),
            model: Some("default".into()),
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
        .expect("spawn late agent")
    else {
        panic!("expected AgentSpawned");
    };
    let late_id = late_agent.id().to_string();
    let store = harness.with_app(|app| app.operational_history_store());
    let turn_id = format!("{late_id}-turn-0");
    let context = HistoryEventTurnContext {
        session_id: Some(session.id().to_string()),
        agent_id: Some(late_id.clone()),
        turn_id: Some(turn_id.clone()),
        prompt_id: Some(turn_id),
        provider_run_id: Some("late-run".to_string()),
        ..Default::default()
    };
    store
        .append_many(&[
            HistoryEvent::transcript(
                10,
                &SessionHistoryEntry::user_prompt(
                    session.id(),
                    "attachment-1",
                    &late_id,
                    "first prompt for late-started agent",
                ),
                context.clone(),
            ),
            HistoryEvent::transcript(
                11,
                &SessionHistoryEntry::provider_output(
                    session.id(),
                    "late-run",
                    Some(&late_id),
                    TerminalOutputKind::ProviderOutput,
                    Some("ans-0".to_string()),
                    "late agent first reply",
                ),
                context,
            ),
        ])
        .expect("append late agent history");

    // 3. Final `GetSessionState` includes the late-started agent.
    let LocalDaemonResponse::SessionState {
        session: final_session,
        ..
    } = harness
        .dispatch(LocalDaemonRequest::GetSessionState(
            GetSessionStateRequest {
                session_id: session.id().into(),
            },
        ))
        .expect("read final state")
    else {
        panic!("expected final SessionState");
    };
    assert_eq!(final_session.agents().len(), 8);

    // 4. `GetSessionHistoryOutline` ran only for `agent_ids` from `selected`.
    let mut history = harness
        .dispatch(LocalDaemonRequest::GetSessionHistoryOutline(
            crate::local::GetSessionHistoryOutlineRequest {
                session_id: session.id().into(),
                agent_ids: Some(agent_ids),
                latest_prompt_count: Some(2),
                cursor: None,
                after_sequence: Some(Default::default()),
                include_prefetched_content: false,
            },
        ))
        .expect("read outline");

    // 5. Reconcile against the final session state.
    reconcile_attach_history_membership(&final_session, outside_group_ids.clone(), &mut history);

    let LocalDaemonResponse::SessionHistoryOutline {
        agents,
        remaining_agent_ids,
        ..
    } = history
    else {
        panic!("expected SessionHistoryOutline");
    };
    assert!(
        !agents.iter().any(|agent| agent.agent_id == late_id),
        "late-started agent was not in brought"
    );
    assert_eq!(
        remaining_agent_ids,
        vec![outside_group_ids[0].clone(), late_id.clone()],
        "every final session member not brought (including late-started agent) must be in remaining_agent_ids"
    );

    // 6. Follow-up outline for `remaining_agent_ids` fetches the late-started agent's first history.
    let LocalDaemonResponse::SessionHistoryOutline {
        agents: fetched, ..
    } = harness
        .dispatch(LocalDaemonRequest::GetSessionHistoryOutline(
            crate::local::GetSessionHistoryOutlineRequest {
                session_id: session.id().into(),
                agent_ids: Some(remaining_agent_ids),
                latest_prompt_count: Some(2),
                cursor: None,
                after_sequence: None,
                include_prefetched_content: false,
            },
        ))
        .expect("fetch remaining")
    else {
        panic!("expected follow-up outline");
    };
    let late_outline = fetched
        .iter()
        .find(|agent| agent.agent_id == late_id)
        .expect("late-started agent fetched");
    assert_eq!(late_outline.turns.len(), 1);
    assert_eq!(
        late_outline.turns[0].user_prompt.entry.text,
        "first prompt for late-started agent"
    );
}
