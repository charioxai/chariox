//! A decision a parent holds reaches it in its wake prompt with what it needs to answer, and
//! stays open until it is answered: the wake settles nothing for it.
use super::*;

#[tokio::test]
async fn a_held_decision_is_quoted_in_the_parents_wake_and_stays_open() {
    let t = tree(
        "decision-wake-text",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    t.raise(permission("perm-wake", &t.c)).await;
    let event = t.decision_events(&t.p).remove(0);
    let prompt_id = event
        .prompt_id
        .clone()
        .expect("steered into the parent's turn");
    let entries = t
        .runtime
        .owned
        .operational_history_store
        .load_session_history_entries(&t.room, Some(&t.p))
        .unwrap();
    let wake = entries
        .iter()
        .find(|entry| {
            entry.merge_key.as_deref()
                == Some(crate::history::steering_prompt_merge_key(&prompt_id).as_str())
        })
        .unwrap_or_else(|| panic!("no steered wake row: {entries:?}"));
    for expected in [
        "perm-wake",
        "Allow command?",
        "Allow",
        "stays open until you answer",
        "chariox.room.run_command",
        "agent answer perm-wake <choice>",
        "agent pass perm-wake",
    ] {
        assert!(
            wake.text.contains(expected),
            "missing {expected}: {}",
            wake.text
        );
    }
    assert!(
        !wake.text.contains("--room"),
        "same-room decision must not add --room: {}",
        wake.text
    );
    assert!(!wake.text.contains("chariox.events.inbox"), "{}", wake.text);
    assert!(
        !matches!(event.state.as_str(), "acknowledged" | "handled"),
        "an unanswered decision stays open: {event:?}"
    );
    let now = t.decision_events(&t.p).remove(0);
    assert!(
        !matches!(now.state.as_str(), "acknowledged" | "handled"),
        "an unanswered decision stays open: {now:?}"
    );
}

fn wake_text_for(t: &Tree, agent: &str, event: &InboxEvent) -> String {
    let prompt_id = event
        .prompt_id
        .clone()
        .expect("steered into the parent's turn");
    t.runtime
        .owned
        .operational_history_store
        .load_session_history_entries(&t.room, Some(agent))
        .unwrap()
        .into_iter()
        .find(|entry| {
            entry.merge_key.as_deref()
                == Some(crate::history::steering_prompt_merge_key(&prompt_id).as_str())
        })
        .expect("steered wake row")
        .text
}

fn read_child_decision_row(t: &Tree, holder: &str, interaction_id: &str) -> serde_json::Value {
    let read = t
        .runtime
        .read_agent_inbox(&t.room, holder, None, &serde_json::json!({}))
        .unwrap();
    read["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| {
            event["kind"] == "child_decision"
                && event["payload"]["interaction_id"] == interaction_id
        })
        .cloned()
        .unwrap_or_else(|| panic!("missing child_decision {interaction_id}: {read}"))
}

async fn call_events_blocked(t: &Tree, room: &str, agent: &str, reason: &str) -> String {
    let session = t.runtime.owned.session_store.get_session(room).unwrap();
    let prompt = session.active_prompt_for_agent(agent).unwrap().clone();
    let run = t
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(room, agent)
        .unwrap();
    t.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: room.into(),
            agent: agent.into(),
            prompt: prompt.id().into(),
            run: Some(run.id().into()),
            now: 1,
        })
        .unwrap();
    let task = t
        .runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(room), Some(agent))
        .unwrap()
        .pop()
        .unwrap();
    let token = run.runtime_mcp_auth_token().unwrap().to_owned();
    let result = t
        .runtime
        .dispatch_authenticated_runtime_tool_call(
            &token,
            "chariox.events.blocked",
            serde_json::json!({
                "work_id": task.task_id,
                "origin_prompt_id": prompt.id(),
                "reason": reason,
            }),
        )
        .await
        .unwrap();
    assert_eq!(result.payload["blocked"], true);
    let updated = t
        .runtime
        .owned
        .durable_state_store
        .agent_task(&task.task_id)
        .unwrap()
        .unwrap();
    format!(
        "work-blocked-{}-{}",
        updated.task_id, updated.blocked_revision
    )
}

pub(super) async fn spawn_cross_room_child(
    t: &Tree,
    alias: &str,
    parent_id: &str,
) -> (String, String) {
    let destination = {
        let mut app = t.app.lock().await;
        crate::app::KernelSessionService::new(&mut app)
            .create_session(t._worktree.session_request().with_alias("destination"))
            .unwrap()
            .0
            .id()
            .to_owned()
    };
    let parent = t.runtime.owned.agent_store.get_agent(parent_id).unwrap();
    let child = t
        .runtime
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(&destination, "dev-stub")
                .with_alias(alias)
                .with_parent(&parent),
        )
        .await
        .unwrap()
        .id()
        .to_owned();
    {
        let mut app = t.app.lock().await;
        crate::test_support::admit_room_test_turn(&mut app, &destination, &child);
    }
    (destination, child)
}

#[tokio::test]
async fn same_room_events_blocked_names_agent_answer_and_real_question() {
    let t = tree(
        "decision-wake-blocked-same",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let id = call_events_blocked(&t, &t.room, &t.c, "Test decision: pick red or blue").await;
    let event = t.decision_events(&t.p).remove(0);
    let wake = wake_text_for(&t, &t.p, &event);
    let answer_cmd = format!("agent answer {id} <choice|text>");
    let pass_cmd = format!("agent pass {id}");
    for expected in [
        "chariox.room.run_command",
        answer_cmd.as_str(),
        pass_cmd.as_str(),
        "c: Test decision: pick red or blue",
    ] {
        assert!(wake.contains(expected), "missing {expected}: {wake}");
    }
    assert!(
        !wake.contains("--room"),
        "same-room wake must not include --room: {wake}"
    );
    let row = read_child_decision_row(&t, &t.p, &id);
    assert_eq!(
        row["payload"]["question"],
        "c: Test decision: pick red or blue"
    );
    assert!(row["payload"].get("detail").is_none(), "{row}");
    assert!(row["payload"].get("room_id").is_none(), "{row}");
    let guidance = row["guidance"].as_str().unwrap();
    assert!(guidance.contains(&answer_cmd), "{guidance}");
    assert!(guidance.contains(&pass_cmd), "{guidance}");
    assert!(!guidance.contains("--room"), "{guidance}");
    assert_eq!(
        t.runtime
            .answer_child_decision(&t.room, &t.p, &id, "blue")
            .await
            .unwrap(),
        ChildDecisionStatus::Answered
    );
    assert!(t.all_closed(&t.p));
}

#[tokio::test]
async fn cross_room_events_blocked_names_agent_answer_with_room_and_real_question() {
    let t = tree(
        "decision-wake-blocked-cross",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    let (destination, child) = spawn_cross_room_child(&t, "sd-d", &t.p).await;
    let id = call_events_blocked(&t, &destination, &child, "Test decision: pick red or blue").await;
    let event = t.decision_events(&t.p).remove(0);
    let wake = wake_text_for(&t, &t.p, &event);
    let answer_cmd = format!("agent answer {id} <choice|text> --room {destination}");
    let pass_cmd = format!("agent pass {id}");
    for expected in [
        "chariox.room.run_command",
        answer_cmd.as_str(),
        pass_cmd.as_str(),
        "sd-d: Test decision: pick red or blue",
    ] {
        assert!(wake.contains(expected), "missing {expected}: {wake}");
    }
    let row = read_child_decision_row(&t, &t.p, &id);
    assert_eq!(
        row["payload"]["question"],
        "sd-d: Test decision: pick red or blue"
    );
    assert_eq!(row["payload"]["room_id"], destination);
    let guidance = row["guidance"].as_str().unwrap();
    assert!(guidance.contains(&answer_cmd), "{guidance}");
    assert!(guidance.contains(&pass_cmd), "{guidance}");
    assert_eq!(
        t.runtime
            .answer_owner_room_card(&t.p, &destination, &id, "blue")
            .unwrap(),
        ChildDecisionStatus::Answered
    );
    assert!(t.all_closed(&t.p));
}

#[tokio::test]
async fn request_popup_same_room_and_cross_room_name_agent_answer_and_preserve_choices() {
    let t = tree(
        "decision-wake-popup",
        AgentPermissionLevel::Yolo,
        AgentPermissionLevel::Yolo,
    )
    .await;
    // Same-room request_popup with generic "Question" title and choices.
    t.begin_task(&t.c);
    let same_token = t
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&t.room, &t.c)
        .unwrap()
        .runtime_mcp_auth_token()
        .unwrap()
        .to_owned();
    let same_res = t
        .runtime
        .dispatch_authenticated_runtime_tool_call(
            &same_token,
            crate::transport::runtime_tools::REQUEST_POPUP_TOOL,
            serde_json::json!({
                "wait": false,
                "title": "Question",
                "message": "Pick red or blue",
                "choices": [
                    {"id": "red", "label": "Red", "reply": "Red"},
                    {"id": "blue", "label": "Blue", "reply": "Blue"}
                ]
            }),
        )
        .await
        .unwrap();
    let same_id = same_res.payload["interaction_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let same_event = t
        .decision_events(&t.p)
        .into_iter()
        .find(|e| e.payload["interaction_id"] == same_id)
        .unwrap();
    let same_wake = wake_text_for(&t, &t.p, &same_event);
    let same_cmd = format!("agent answer {same_id} <choice|text>");
    assert!(same_wake.contains(&same_cmd), "{same_wake}");
    assert!(!same_wake.contains("--room"), "{same_wake}");
    let same_row = read_child_decision_row(&t, &t.p, &same_id);
    assert_eq!(same_row["payload"]["question"], "Pick red or blue");
    assert!(same_row["payload"]["choices"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["id"] == "red"));
    assert!(same_row["payload"]["choices"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["id"] == "blue"));
    assert!(
        same_row["guidance"].as_str().unwrap().contains(&same_cmd),
        "{same_row}"
    );
    assert_eq!(
        t.runtime
            .answer_child_decision(&t.room, &t.p, &same_id, "blue")
            .await
            .unwrap(),
        ChildDecisionStatus::Answered
    );

    // Cross-room request_popup with choices.
    let (destination, child) = spawn_cross_room_child(&t, "sd-popup", &t.p).await;
    let session = t
        .runtime
        .owned
        .session_store
        .get_session(&destination)
        .unwrap();
    let prompt = session.active_prompt_for_agent(&child).unwrap().clone();
    let run = t
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&destination, &child)
        .unwrap();
    t.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: destination.clone(),
            agent: child.clone(),
            prompt: prompt.id().into(),
            run: Some(run.id().into()),
            now: 1,
        })
        .unwrap();
    let cross_token = run.runtime_mcp_auth_token().unwrap().to_owned();
    let cross_res = t
        .runtime
        .dispatch_authenticated_runtime_tool_call(
            &cross_token,
            crate::transport::runtime_tools::REQUEST_POPUP_TOOL,
            serde_json::json!({
                "wait": false,
                "message": "Pick red or blue",
                "choices": [
                    {"id": "red", "label": "Red", "reply": "Red"},
                    {"id": "blue", "label": "Blue", "reply": "Blue"}
                ]
            }),
        )
        .await
        .unwrap();
    let cross_id = cross_res.payload["interaction_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let cross_event = t
        .decision_events(&t.p)
        .into_iter()
        .find(|e| e.payload["interaction_id"] == cross_id)
        .unwrap();
    let cross_wake = wake_text_for(&t, &t.p, &cross_event);
    let cross_cmd = format!("agent answer {cross_id} <choice|text> --room {destination}");
    assert!(cross_wake.contains(&cross_cmd), "{cross_wake}");
    let cross_row = read_child_decision_row(&t, &t.p, &cross_id);
    assert_eq!(cross_row["payload"]["question"], "Pick red or blue");
    assert_eq!(cross_row["payload"]["room_id"], destination);
    assert!(
        cross_row["guidance"].as_str().unwrap().contains(&cross_cmd),
        "{cross_row}"
    );
    assert_eq!(
        t.runtime
            .answer_owner_room_card(&t.p, &destination, &cross_id, "red")
            .unwrap(),
        ChildDecisionStatus::Answered
    );
    assert!(t.all_closed(&t.p));
}
