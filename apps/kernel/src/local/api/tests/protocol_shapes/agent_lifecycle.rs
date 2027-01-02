// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MP-08/MP-09/MP-10/MP-11 A02/A03: protocol 561 agent task and wake projection snapshot and hash.
use super::*;
use crate::durable_state::agent_lifecycle::{
    AgentObligation, AgentTaskExecution, AgentWait, AgentWork, ExecutionState,
};
use sha2::{Digest, Sha256};

fn room_session() -> crate::session::RuntimeSession {
    crate::session::RuntimeSession::new(
        "room",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "worktree",
        "machine",
        "daemon",
    )
}

#[test]
fn agent_task_projection_shape_is_bound_to_protocol452() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let task = AgentTaskExecution {
        goal: None,
        task_id: "task".into(),
        room_id: "room".into(),
        owner_user_id: "owner".into(),
        agent_id: "agent".into(),
        prompt_id: "turn".into(),
        provider_run_id: Some("run".into()),
        revision: 2,
        blocked_revision: 0,
        state: ExecutionState::Waiting,
        reason: "delegate result".into(),
        owner_action: None,
        question_reply: None,
        unblock: None,
        obligations: vec![AgentObligation {
            id: "obligation".into(),
            kind: "delegate".into(),
            resource_id: Some("child".into()),
            completion_task_id: Some("child-task".into()),
            status: "open".into(),
            dispatch_state: "accepted".into(),
        }],
        wait: Some(AgentWait {
            registration_ids: vec!["reg".into()],
            deadline_ms: Some(60_000),
            started_at_ms: 1,
            inbox_cursor: 3,
            last_checked_at_ms: 1,
        }),
        last_progress_at_ms: 1,
        correction_used: false,
        pending_prompt_id: None,
        for_a_guest: false,
    };
    let mut session = room_session();
    session.set_agent_tasks(vec![task.clone()]);
    let value = serde_json::to_value(task).unwrap();
    // A client reads the Room's work and each obligation's work with work keys; the stored row keeps `task_id`
    // (row 816).
    let mut wire = value.clone();
    wire["work_id"] = wire.as_object_mut().unwrap().remove("task_id").unwrap();
    let obligation = wire["obligations"][0].as_object_mut().unwrap();
    let completion = obligation.remove("completion_task_id").unwrap();
    obligation.insert("completion_work_id".into(), completion);
    assert_eq!(
        serde_json::to_value(&session).unwrap()["agent_work"],
        serde_json::json!([wire])
    );
    let expected = serde_json::json!({
        "task_id": "task", "room_id": "room", "owner_user_id": "owner", "agent_id": "agent",
        "prompt_id": "turn", "provider_run_id": "run", "revision": 2, "blocked_revision": 0,
        "state": "waiting", "reason": "delegate result",
        "obligations": [{"id": "obligation", "kind": "delegate", "resource_id": "child",
            "completion_task_id": "child-task", "status": "open", "dispatch_state": "accepted"}],
        "wait": {"registration_ids": ["reg"], "deadline_ms": 60000, "started_at_ms": 1,
            "inbox_cursor": 3, "last_checked_at_ms": 1},
        "last_progress_at_ms": 1, "correction_used": false, "pending_prompt_id": null,
    });
    assert_eq!(value, expected);
    assert_eq!(
        format!("{:x}", Sha256::digest(value.to_string().as_bytes())),
        "e6f8d1eccae4c46390a0c86ef2272494f68d10f2016b458fb3e19916211a8ac6"
    );
}

/// Row 816: `session work` names each finished piece of work `work_id`; the stored row keeps `task_id`, so
/// the work a running kernel stored still loads after a hot reload.
#[test]
fn finished_room_work_names_each_entry_work_id_and_the_store_keeps_task_id() {
    let stored = serde_json::json!({"task_id":"done-1","room_id":"room","owner_user_id":"owner","agent_id":"agent","prompt_id":"done-1","provider_run_id":null,"revision":3,"blocked_revision":0,"state":"cancelled","reason":"stopped","obligations":[],"wait":null,"last_progress_at_ms":1,"correction_used":false,"pending_prompt_id":null});
    let task: AgentTaskExecution = serde_json::from_value(stored.clone()).unwrap();
    assert_eq!(serde_json::to_value(&task).unwrap(), stored);
    let response = LocalDaemonResponse::FinishedRoomWork {
        work: vec![AgentWork(task)],
        next_before: Some(7),
    };
    let wire = serde_json::to_value(&response).unwrap();
    assert_eq!(
        wire,
        serde_json::json!({"FinishedRoomWork": {"work": [{"work_id":"done-1","room_id":"room","owner_user_id":"owner","agent_id":"agent","prompt_id":"done-1","provider_run_id":null,"revision":3,"blocked_revision":0,"state":"cancelled","reason":"stopped","obligations":[],"wait":null,"last_progress_at_ms":1,"correction_used":false,"pending_prompt_id":null}], "next_before": 7}})
    );
    assert_eq!(
        serde_json::from_value::<LocalDaemonResponse>(wire).unwrap(),
        response
    );
}

/// A yield without a deadline waits for its registrations only: `deadline_ms` is `null`, not absent.
#[test]
fn agent_wait_without_a_deadline_reports_a_null_deadline() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let wait = AgentWait {
        registration_ids: vec!["reg".into()],
        deadline_ms: None,
        started_at_ms: 1,
        inbox_cursor: 3,
        last_checked_at_ms: 1,
    };
    let value = serde_json::to_value(wait).unwrap();
    assert_eq!(
        value,
        serde_json::json!({"registration_ids": ["reg"], "deadline_ms": null, "started_at_ms": 1,
            "inbox_cursor": 3, "last_checked_at_ms": 1})
    );
    assert_eq!(
        format!("{:x}", Sha256::digest(value.to_string().as_bytes())),
        "f8abdcd92861f4306d96055bcc034470df1d10ecc1969ff7f3cb00b085227077"
    );
}

#[test]
fn agent_wake_projection_shape_is_bound_to_protocol459() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let wake = crate::durable_state::agent_lifecycle::AgentWake {
        id: "wake".into(),
        task_id: "task".into(),
        room_id: "room".into(),
        agent_id: "agent".into(),
        registration_id: "reg".into(),
        kind: "timer".into(),
        label: "check-in".into(),
        state: "scheduled".into(),
        created_at_ms: 1,
        verified_at_ms: Some(2),
        next_due_ms: Some(60_001),
        interval_ms: Some(60_000),
        command: vec![],
        match_text: None,
        matched_at_ms: None,
        pid: None,
        exit_code: None,
        summary: "every 60s".into(),
        detail: serde_json::json!({"interval_ms": 60000}),
        fire_count: 1,
        missed_fires: 0,
        last_fired_at_ms: Some(3),
        last_sequence: Some(4),
        last_delivery: Some("accepted".into()),
        last_delivered_at_ms: Some(5),
        last_acknowledged_at_ms: None,
        alerted_sequence: None,
        for_a_guest: false,
    };
    let mut session = room_session();
    session.set_agent_wakes(vec![wake.clone()]);
    let value = serde_json::to_value(wake).unwrap();
    // A client reads the Room's wakes with `work_id`; the stored row keeps `task_id` (row 816).
    let mut wire = value.clone();
    wire["work_id"] = wire.as_object_mut().unwrap().remove("task_id").unwrap();
    assert_eq!(
        serde_json::to_value(&session).unwrap()["agent_wakes"],
        serde_json::json!([wire])
    );
    let expected = serde_json::json!({
        "id": "wake", "task_id": "task", "room_id": "room", "agent_id": "agent",
        "registration_id": "reg", "kind": "timer", "label": "check-in", "state": "scheduled",
        "created_at_ms": 1, "verified_at_ms": 2, "next_due_ms": 60001, "interval_ms": 60000,
        "command": [], "match_text": null, "matched_at_ms": null, "pid": null, "exit_code": null,
        "summary": "every 60s", "detail": {"interval_ms": 60000},
        "fire_count": 1, "missed_fires": 0, "last_fired_at_ms": 3, "last_sequence": 4,
        "last_delivery": "accepted", "last_delivered_at_ms": 5, "last_acknowledged_at_ms": null,
        "alerted_sequence": null,
    });
    assert_eq!(value, expected);
    assert_eq!(
        format!("{:x}", Sha256::digest(value.to_string().as_bytes())),
        "70b6f79b62077c01451c2c12808fef81d8239f20f72bf749d84b068cf018518c"
    );
}

// MP-08 / MP-09 / MP-10 / MP-11 A12: coordinator-assigned union 493.
#[test]
fn goal_projection_shape_is_bound_to_assigned_protocol493() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version(),
        "amint must fold the goal projection into the assigned union"
    );
    let expected = serde_json::json!({"schema_version":1,"id":"goal:p","owner_user_id":"owner","room_id":"room","agent_id":"agent","objective":"Verify artifacts","original_prompt_id":"p","objective_revision":1,"created_at_ms":1,"active_elapsed_ms":2,"waiting_elapsed_ms":3,"state_since_ms":4,"check_in_minutes":10,"next_check_in_ms":null,"paused":false,"continuation_sequence":1,"check_count":1,"evaluation":{"origin":"completion_check","prompt_id":"check","work_prompt_id":"p","work_provider_run_id":"run","objective_revision":1,"ledger_revision":3,"started_at_ms":4,"deadline_ms":60004,"result":{"status":"continue","reason":"independent work"}},"final_answer":null,"evidence":[]});
    let goal: crate::durable_state::agent_lifecycle::goals::AgentGoal =
        serde_json::from_value(expected.clone()).unwrap();
    let value = serde_json::to_value(goal).unwrap();
    assert_eq!(value, expected);
    use sha2::{Digest, Sha256};
    assert_eq!(
        format!("{:x}", Sha256::digest(value.to_string().as_bytes())),
        "d6e7a96c9b733533436b6434d32bb3036bc90cfef876c0f413b2cc8affb6a78b"
    );
    assert_eq!(
        serde_json::to_value(crate::session::PromptOrigin::CompletionCheck).unwrap(),
        serde_json::json!("completion_check")
    );
}

// MP-08 / MP-09 / MP-10 / MP-11 A12: precise additions for coordinator union493/102.
#[test]
fn compact_task_wire_shapes_are_bound_to_assigned_protocol493() {
    let raw = serde_json::json!({"task_id":"task","room_id":"room","owner_user_id":"owner","agent_id":"agent","prompt_id":"prompt","provider_run_id":null,"revision":2,"blocked_revision":0,"state":"working","reason":"work","obligations":[],"wait":null,"last_progress_at_ms":1,"correction_used":false,"pending_prompt_id":null});
    let task = serde_json::from_value(raw.clone()).unwrap();
    let response = serde_json::to_value(LocalDaemonResponse::AgentTaskUpdated {
        session_id: "room".into(),
        task: Box::new(task),
    })
    .unwrap();
    let task = serde_json::from_value(raw.clone()).unwrap();
    let event = serde_json::to_value(
        crate::transport::kernel_protocol::KernelEvent::AgentTaskUpdated {
            session_id: "room".into(),
            task: Box::new(task),
        },
    )
    .unwrap();
    // Local 1023 (row 816): the reply and the event are named for work, and the row names its work `work_id`.
    let mut work = raw.clone();
    work["work_id"] = work.as_object_mut().unwrap().remove("task_id").unwrap();
    assert_eq!(
        response,
        serde_json::json!({"AgentWorkUpdated":{"session_id":"room","work":work}})
    );
    assert_eq!(
        event,
        serde_json::json!({"event":"agent_work_updated","session_id":"room","work":work})
    );
    use sha2::{Digest, Sha256};
    assert_eq!(
        format!("{:x}", Sha256::digest(response.to_string().as_bytes())),
        "5a9fb250853e922df57848c8733f8c1cbfbb6ff32f4087f18f00ae8af464319a"
    );
    assert_eq!(
        format!("{:x}", Sha256::digest(event.to_string().as_bytes())),
        "7eea514215ad2f7c7a8555a7f9b89e6b2e051bcbb682bfdce732e7e6ee468933"
    );
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version(),
        "amint must fold compact task frames into the assigned union"
    );
}

// MP-08 / MP-10 / MP-11: protocol643 Stop may cancel a task after its prompt ended.
#[test]
fn parked_stop_response_semantics_are_versioned() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    assert!(crate::test_support::expected_local_protocol_version() >= 643);
    let request = LocalDaemonRequest::CancelActivePrompt(crate::local::CancelActivePromptRequest {
        session_id: "room".into(),
        attachment_id: "terminal".into(),
        target_agent_id: Some("agent".into()),
        expected_prompt_id: None,
        expected_stop_ends: None,
    });
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("parked-stop-643.json")).unwrap();
    let response: LocalDaemonResponse =
        serde_json::from_value(expected["response"].clone()).unwrap();
    let value = serde_json::json!({"request":request, "response":response});
    assert_eq!(value, expected);
    assert_eq!(
        format!("{:x}", Sha256::digest(value.to_string().as_bytes())),
        "d5bf29e4ed35f955a0f33c185b1b71c7f1527bc70b0d2e79f6ec61e67bf0cf4a"
    );
}

#[test]
fn owner_agent_cancellation_987_snapshot_and_hash() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 987);
    }
    let bytes = include_bytes!("owner-agent-cancellation-987.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "9bb0cfcd99e0def6dfabc05d3bc40b57ecb4d96ffd33c69ba7dd080f68fdd322"
    );
    let fixture: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(fixture["local_protocol"], LOCAL_DAEMON_PROTOCOL_VERSION);
    for key in ["task", "timer"] {
        let request: LocalDaemonRequest = serde_json::from_value(fixture[key].clone()).unwrap();
        assert_eq!(serde_json::to_value(request).unwrap(), fixture[key]);
    }
}

// Row 868: a Stop carries the list the person approved; a changed scope is refused with the list.
#[test]
fn stop_scope_1024_snapshot_and_hash() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1024);
    }
    let bytes = include_bytes!("stop-scope-1024.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "7f446561209a312235b3db2c76194f23bad02a8f4e82c21687d420e67b1f692b"
    );
    let fixture: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(fixture["local_protocol"], LOCAL_DAEMON_PROTOCOL_VERSION);
    let request: LocalDaemonRequest = serde_json::from_value(fixture["request"].clone()).unwrap();
    assert_eq!(serde_json::to_value(request).unwrap(), fixture["request"]);
    let response: LocalDaemonResponse =
        serde_json::from_value(fixture["response"].clone()).unwrap();
    assert_eq!(serde_json::to_value(response).unwrap(), fixture["response"]);
}

// MP-08 / MP-09 / MP-10 / MP-11: idle Stop has an explicit successful wire result.
#[test]
fn nothing_to_stop_response_snapshot_and_hash() {
    let response = LocalDaemonResponse::NothingToStop {
        session_id: "room".into(),
        agent_id: "agent".into(),
    };
    let wire = serde_json::to_value(response).unwrap();
    assert_eq!(
        wire,
        serde_json::json!({"NothingToStop": {
            "session_id": "room", "agent_id": "agent",
        }})
    );
    let decoded: LocalDaemonResponse = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap(), wire);
    assert_eq!(
        format!("{:x}", Sha256::digest(serde_json::to_vec(&wire).unwrap())),
        "8511d69685d01591f2a683023242cf342f23537afe6108c43149fb9cdf8b4892"
    );
}

/// Row 816: a client reads a Room's wakes with `work_id`, and an agent reads its inbox events with work
/// keys (`work_id`, `child_work_id`, an answer's and an outcome's `work_id`); stored rows and events keep
/// `task_id`, so they load after a hot reload. Data a source sent below the kernel's keys stays as it came.
#[test]
fn wakes_and_inbox_events_name_their_work_work_id() {
    let stored = serde_json::json!({
        "id": "wake", "task_id": "work-1", "room_id": "room", "agent_id": "agent",
        "registration_id": "reg", "kind": "process", "label": "build", "state": "running",
        "created_at_ms": 1, "verified_at_ms": null, "next_due_ms": null, "interval_ms": null,
        "command": ["make"], "match_text": null, "matched_at_ms": null, "pid": null,
        "exit_code": null, "summary": "", "detail": null, "fire_count": 0, "missed_fires": 0,
        "last_fired_at_ms": null, "last_sequence": null, "last_delivery": null,
        "last_delivered_at_ms": null, "last_acknowledged_at_ms": null, "alerted_sequence": null,
    });
    let wake: crate::durable_state::agent_lifecycle::AgentWake =
        serde_json::from_value(stored.clone()).unwrap();
    assert_eq!(serde_json::to_value(&wake).unwrap(), stored);
    let mut session = room_session();
    session.set_agent_wakes(vec![wake]);
    let wire = serde_json::to_value(&session).unwrap();
    assert_eq!(wire["agent_wakes"][0]["work_id"], "work-1");
    assert!(wire["agent_wakes"][0].get("task_id").is_none());

    let payload = crate::durable_state::agent_lifecycle::work_payload(serde_json::json!({
        "child_agent_id": "child", "child_task_id": "work-2", "task_id": "work-1",
        "answer": {"task_id": "work-2", "excerpt": "ok"},
        "outcome": {"kind": "answered_in_turn", "answered_in_turn": {"task_id": "work-3"}},
        "public_answer": {"task_id": "work-1", "end": "succeeded"},
        "detail": {"task_id": "from-the-source"},
    }));
    assert_eq!(
        payload,
        serde_json::json!({
            "child_agent_id": "child", "child_work_id": "work-2", "work_id": "work-1",
            "answer": {"work_id": "work-2", "excerpt": "ok"},
            "outcome": {"kind": "answered_in_turn", "answered_in_turn": {"work_id": "work-3"}},
            "public_answer": {"work_id": "work-1", "end": "succeeded"},
            "detail": {"task_id": "from-the-source"},
        })
    );
}

/// Row 816: nothing an agent or a client reads says "done": finished work reads `completed` in the Room's work,
/// in `session work`, in a work reply, in an inbox event and in an outside event; the store keeps `done`.
#[test]
fn finished_work_reads_completed_and_the_store_keeps_done() {
    let stored = serde_json::json!({"task_id":"w","room_id":"room","owner_user_id":"owner","agent_id":"agent","prompt_id":"w","provider_run_id":null,"revision":3,"blocked_revision":0,"state":"done","reason":"","obligations":[],"wait":null,"last_progress_at_ms":1,"correction_used":false,"pending_prompt_id":null});
    let task: AgentTaskExecution = serde_json::from_value(stored.clone()).unwrap();
    assert_eq!(task.state, ExecutionState::Done);
    assert_eq!(serde_json::to_value(&task).unwrap(), stored);
    let mut session = room_session();
    session.set_agent_tasks(vec![task.clone()]);
    assert_eq!(
        serde_json::to_value(&session).unwrap()["agent_work"][0]["state"],
        "completed"
    );
    let finished = serde_json::to_value(LocalDaemonResponse::FinishedRoomWork {
        work: vec![AgentWork(task.clone())],
        next_before: None,
    })
    .unwrap();
    assert_eq!(
        finished["FinishedRoomWork"]["work"][0]["state"],
        "completed"
    );
    let read: LocalDaemonResponse = serde_json::from_value(finished).unwrap();
    let LocalDaemonResponse::FinishedRoomWork { work, .. } = read else {
        panic!()
    };
    assert_eq!(work[0].0.state, ExecutionState::Done);
    let updated = serde_json::to_value(LocalDaemonResponse::AgentTaskUpdated {
        session_id: "room".into(),
        task: Box::new(task),
    })
    .unwrap();
    assert_eq!(updated["AgentWorkUpdated"]["work"]["state"], "completed");
    let payload = crate::durable_state::agent_lifecycle::work_payload(serde_json::json!({
        "task_state": "done", "value": {"task_state": "done"}, "refs": {"task_id": "w"},
    }));
    assert_eq!(
        payload,
        serde_json::json!({"work_state": "completed", "value": {"work_state": "completed"}, "refs": {"work_id": "w"}})
    );
    let outside = crate::local::OutsideEventValue::Agent {
        run_state: None,
        task_state: Some(ExecutionState::Done),
        reason: None,
        prompt_id: None,
        turn_id: None,
        outcome: None,
    };
    let wire = serde_json::to_value(&outside).unwrap();
    assert_eq!(wire["value"]["work_state"], "completed");
    assert!(!wire.to_string().contains("done"));
}
