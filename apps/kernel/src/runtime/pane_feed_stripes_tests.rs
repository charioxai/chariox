use super::*;

#[test]
fn delivery_bookkeeping_is_no_blocked_stripe() {
    assert!(is_delivery_bookkeeping("Unconfirmed delivery 3"));
    assert!(is_delivery_bookkeeping("Delivery 2 refusal clock runs"));
    assert!(!is_delivery_bookkeeping("Waiting for the review"));
}

fn waiting(reason: WaitReason, position: u32) -> Waiting {
    Waiting {
        reason,
        position,
        need_bytes: 3 << 30,
        free_bytes: 1 << 30,
        command_line: "cargo build".into(),
        cwd: None,
        since_ms: 0,
    }
}

#[test]
fn a_held_command_says_what_it_waits_for_and_its_place_in_line() {
    assert_eq!(
        command_wait(&waiting(WaitReason::Memory, 1), true),
        "waiting for memory, needs 3 GB"
    );
    assert_eq!(
        command_wait(&waiting(WaitReason::Disk, 2), true),
        "waiting for disk space, 2nd in line"
    );
    assert_eq!(
        command_wait(&waiting(WaitReason::Memory, 12), true),
        "waiting for memory, 12th in line"
    );
    assert_eq!(
        command_wait(&waiting(WaitReason::Memory, 1), false),
        "paused at the memory limit"
    );
}

fn room_with_a_waiting_task(wake: Option<serde_json::Value>) -> (RuntimeSession, AgentInstance) {
    room_with_a_task("waiting", "wait for the timer", wake)
}

fn room_with_a_task(
    state: &str,
    reason: &str,
    wake: Option<serde_json::Value>,
) -> (RuntimeSession, AgentInstance) {
    let agent = AgentInstance::new(
        "agent",
        "agent",
        "room",
        None,
        "codex",
        None,
        None,
        None,
        crate::agent::GridPosition::new(0, 0, 1, 1),
    );
    let mut session = RuntimeSession::new(
        "room",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "worktree",
        "machine",
        "daemon",
    );
    session.set_agents(vec![agent.clone()]);
    session.set_agent_tasks(vec![serde_json::from_value(serde_json::json!({
        "task_id": "task", "room_id": "room", "agent_id": "agent", "prompt_id": "task",
        "provider_run_id": null, "revision": 1, "state": state, "reason": reason,
        "obligations": [],
        "wait": {"registration_ids": ["reg"], "inbox_cursor": 0, "deadline_ms": 5_000, "started_at_ms": 1},
        "last_progress_at_ms": 1, "correction_used": false, "pending_prompt_id": null,
    }))
    .unwrap()]);
    if let Some(wake) = wake {
        session.set_agent_wakes(vec![serde_json::from_value(wake).unwrap()]);
    }
    (session, agent)
}

fn timer(state: &str) -> serde_json::Value {
    serde_json::json!({
        "id": "wake", "task_id": "task", "room_id": "room", "agent_id": "agent",
        "registration_id": "reg", "kind": "timer", "label": "check the build", "state": state,
        "created_at_ms": 1, "verified_at_ms": 1, "next_due_ms": 3_000, "interval_ms": null,
        "command": [], "match_text": null, "matched_at_ms": null, "pid": null, "exit_code": null,
        "fire_count": 0, "missed_fires": 0, "last_fired_at_ms": null, "last_sequence": null,
        "last_delivery": null, "last_delivered_at_ms": null, "last_acknowledged_at_ms": null,
        "alerted_sequence": null,
    })
}

/// A task that arms a timer and yields to it is Waiting while the timer stays scheduled: the pane
/// keeps the armed wait's reason and countdown for the whole wait, from the wake.
#[test]
fn a_waiting_task_keeps_its_armed_timer_on_the_pane() {
    let (session, agent) = room_with_a_waiting_task(Some(timer("scheduled")));
    let shown = stripes(&session, &agent, &[]);
    let waits = shown
        .iter()
        .filter(|stripe| stripe.id.starts_with("wake:") || stripe.id.starts_with("wait:"))
        .collect::<Vec<_>>();
    assert_eq!(waits.len(), 1, "{shown:?}");
    assert_eq!(
        (
            waits[0].kind.as_str(),
            waits[0].text.as_str(),
            waits[0].at_ms
        ),
        ("/wait-in", "check the build", Some(3_000))
    );
}

/// A task waiting on a source that has no wake of its own (a child, a job) shows what it waits for.
#[test]
fn a_waiting_task_with_no_armed_wake_shows_its_reason_and_deadline() {
    let (session, agent) = room_with_a_waiting_task(None);
    let shown = stripes(&session, &agent, &[]);
    let waits = shown
        .iter()
        .filter(|stripe| stripe.id.starts_with("wait:"))
        .collect::<Vec<_>>();
    assert_eq!(waits.len(), 1, "{shown:?}");
    assert_eq!(
        (
            waits[0].kind.as_str(),
            waits[0].text.as_str(),
            waits[0].at_ms
        ),
        ("Waiting", "wait for the timer", Some(5_000))
    );
    // A fired wake is no longer armed, so the task's own row stands in.
    let (session, agent) = room_with_a_waiting_task(Some(timer("fired")));
    let shown = stripes(&session, &agent, &[]);
    assert!(
        shown.iter().all(|stripe| !stripe.id.starts_with("wake:")),
        "{shown:?}"
    );
    assert_eq!(
        shown
            .iter()
            .filter(|stripe| stripe.id.starts_with("wait:"))
            .count(),
        1
    );
}

/// Row 816: the pane names the agent's state and what it waits for, never the kernel's ledger.
#[test]
fn the_pane_shows_the_agent_state_never_a_task() {
    for (state, reason, kind, text) in [
        ("waiting", "", "Waiting", "Waiting for the next event"),
        ("blocked", "", "Blocked", "Waiting for the next event"),
        (
            "cancelled",
            "Stopped by an agent",
            "Agent",
            "Stopped by an agent",
        ),
    ] {
        let (session, agent) = room_with_a_task(state, reason, None);
        let shown = stripes(&session, &agent, &[]);
        assert_eq!(shown.len(), 1, "{state}: {shown:?}");
        assert_eq!(
            (shown[0].kind.as_str(), shown[0].text.as_str()),
            (kind, text),
            "{state}"
        );
        let visible = format!("{} {} {:?}", shown[0].kind, shown[0].text, shown[0].detail);
        assert!(!visible.to_lowercase().contains("task"), "{visible}");
    }
}

/// Row 816: a goal shows its real state; cancelled reads cancelled, never done.
#[test]
fn a_goal_shows_its_real_state_and_cancelled_reads_cancelled() {
    let goal = |id: &str, state: &str| {
        serde_json::json!({
            "task_id": id, "room_id": "room", "agent_id": "agent", "prompt_id": id,
            "provider_run_id": null, "revision": 1, "state": state, "reason": "",
            "obligations": [], "wait": null, "last_progress_at_ms": 1, "correction_used": false,
            "pending_prompt_id": null,
            "goal": {
                "schema_version": 1, "id": format!("goal:{id}"), "owner_user_id": "owner",
                "room_id": "room", "agent_id": "agent", "objective": "Ship it",
                "original_prompt_id": id, "objective_revision": 1, "created_at_ms": 1,
                "active_elapsed_ms": 0, "waiting_elapsed_ms": 0, "state_since_ms": 1,
                "check_in_minutes": 5, "next_check_in_ms": null, "paused": false,
                "continuation_sequence": 0, "check_count": 0, "evaluation": null,
                "final_answer": null, "evidence": [],
            },
        })
    };
    let (mut session, agent) = room_with_a_task("done", "", None);
    for (state, word) in [
        ("working", "/goal · WORKING"),
        ("waiting", "/goal · WAITING"),
        ("blocked", "/goal · BLOCKED"),
        ("done", "/goal · DONE"),
        ("cancelled", "/goal · CANCELLED"),
    ] {
        // A later finished turn keeps the goal off the "Stopped" row the latest cancelled work gets.
        let later = serde_json::json!({
            "task_id": "later", "room_id": "room", "agent_id": "agent", "prompt_id": "later",
            "provider_run_id": null, "revision": 1, "state": "done", "reason": "",
            "obligations": [], "wait": null, "last_progress_at_ms": 1, "correction_used": false,
            "pending_prompt_id": null,
        });
        session.set_agent_tasks(vec![
            serde_json::from_value(goal("goal", state)).unwrap(),
            serde_json::from_value(later).unwrap(),
        ]);
        let kinds = stripes(&session, &agent, &[])
            .into_iter()
            .map(|stripe| stripe.kind)
            .filter(|kind| kind.starts_with("/goal"))
            .collect::<Vec<_>>();
        assert_eq!(kinds, [word], "{state}");
    }
}

/// Row 1382: an `owner_wait` wake whose confirmation card is already active in the Room must not
/// add a duplicate `"Waiting ..."` stripe underneath the card, while ordinary wakes (timers) still
/// appear as usual.
#[test]
fn an_owner_wait_wake_for_an_active_card_adds_no_duplicate_waiting_stripe() {
    use crate::session::{
        RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionKind,
        RuntimeInteractionLevel,
    };

    let owner_wait = serde_json::json!({
        "id": "wake-card-1", "task_id": "task", "room_id": "room", "agent_id": "agent",
        "registration_id": "completion-wake-card-1", "kind": "owner_wait",
        "label": "Send email to alice@example.com?: waiting for the person", "state": "starting",
        "created_at_ms": 1, "verified_at_ms": 1, "next_due_ms": null, "interval_ms": null,
        "command": [], "match_text": null, "matched_at_ms": null, "pid": null, "exit_code": null,
        "fire_count": 0, "missed_fires": 0, "last_fired_at_ms": null, "last_sequence": null,
        "last_delivery": null, "last_delivered_at_ms": null, "last_acknowledged_at_ms": null,
        "alerted_sequence": null,
        "detail": { "interaction_id": "app-confirm-mail-1" },
    });
    let (mut session, agent) = room_with_a_task("working", "", Some(owner_wait));
    session.add_interaction_fixture(RuntimeInteraction::new(
        "app-confirm-mail-1",
        "agent",
        RuntimeInteractionKind::Choice,
        RuntimeInteractionLevel::Warning,
        Some("Send email to alice@example.com?".into()),
        "To: alice@example.com",
        vec![RuntimeInteractionChoice::new(
            "confirm", "Send", "confirm", None,
        )],
        None,
        Some(300),
        Some("cancel".into()),
    ));

    let shown = stripes(&session, &agent, &[]);
    assert!(
        shown.iter().all(|stripe| !stripe.id.starts_with("wake:")),
        "active card must suppress duplicate owner_wait Waiting stripe: {shown:?}"
    );

    // An ordinary timer wake alongside the card still renders its stripe.
    session.set_agent_wakes(vec![
        session.agent_wakes()[0].clone(),
        serde_json::from_value(timer("scheduled")).unwrap(),
    ]);
    let with_timer = stripes(&session, &agent, &[]);
    let wake_stripes: Vec<_> = with_timer
        .iter()
        .filter(|stripe| stripe.id.starts_with("wake:"))
        .collect();
    assert_eq!(wake_stripes.len(), 1, "{with_timer:?}");
    assert_eq!(wake_stripes[0].kind, "/wait-in");
    assert_eq!(wake_stripes[0].text, "check the build");
}
