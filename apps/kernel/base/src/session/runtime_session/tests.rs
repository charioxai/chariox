use super::*;

#[test]
fn terminal_metaagent_task_restart_clears_stale_plan() {
    let mut session = RuntimeSession::new(
        "session-1",
        crate::session::ProjectId::test(),
        None,
        "workspace-1",
        "worktree-1",
        "machine-1",
        "daemon-1",
    );

    let first = session.start_or_update_metaagent_task("agent-1", "Fix todo test");
    let first_task_id = first.task_id().to_string();
    session.update_metaagent_plan_markdown("agent-1", "- Delegate todo fix");
    session.complete_metaagent_task("agent-1", Some("done".to_string()));

    let second = session.start_or_update_metaagent_task("agent-1", "Fix stats test");

    assert_ne!(second.task_id(), first_task_id);
    assert_eq!(second.task_markdown(), "Fix stats test");
    assert_eq!(second.plan_markdown(), "");
    assert_eq!(second.status(), MetaagentTaskStatus::Active);
    assert_eq!(second.completion_summary(), None);
}

// MP-08/MP-09/MP-10/MP-11: lifecycle details share the Room's trace visibility boundary.
#[test]
fn lifecycle_projection_obeys_private_and_transparent_collaboration() {
    use crate::agent::GridPosition;
    use serde_json::json;
    let mut session = RuntimeSession::new(
        "room",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "tree",
        "machine",
        "kernel",
    );
    for (id, owner) in [("own", "member"), ("peer", "other")] {
        let mut agent = AgentInstance::new(
            id,
            id,
            "room",
            None,
            "codex",
            None,
            None,
            None,
            GridPosition::new(0, 0, 1, 1),
        );
        agent.set_owner_user_id(owner);
        Arc::make_mut(&mut session.agents).push(agent);
    }
    for agent in ["own", "peer", "deleted-peer"] {
        Arc::make_mut(&mut session.agent_work).push(
            serde_json::from_value(json!({
                "task_id": agent, "room_id": "room", "agent_id": agent, "prompt_id": agent,
                "revision": 1, "state": "waiting", "reason": "private source review",
                "obligations": [], "last_progress_at_ms": 0, "correction_used": false
            }))
            .unwrap(),
        );
        Arc::make_mut(&mut session.agent_wakes).push(
            serde_json::from_value(json!({
                "id": agent, "task_id": agent, "room_id": "room", "agent_id": agent,
                "registration_id": agent, "kind": "process", "label": "private source",
                "state": "running", "created_at_ms": 0, "command": ["private-path"],
                "fire_count": 0, "missed_fires": 0
            }))
            .unwrap(),
        );
    }
    for (level, expected) in [
        (CollaborationLevel::Private, vec!["own"]),
        (CollaborationLevel::Transparent, vec!["own", "peer"]),
        (CollaborationLevel::Full, vec!["own", "peer"]),
    ] {
        let mut current = session.clone();
        current.add_member("member", None, level);
        let projected = current.redacted_for_user("member");
        assert_eq!(
            projected
                .agent_work
                .iter()
                .map(|t| t.agent_id.as_str())
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(
            projected
                .agent_wakes
                .iter()
                .map(|w| w.agent_id.as_str())
                .collect::<Vec<_>>(),
            expected
        );
    }
}

// MP-08/MP-10: a goal completion check stays stoppable by id and status in a
// user projection, but its instruction is never part of it; a queued one is
// omitted entirely.
#[test]
fn user_projection_hides_goal_completion_check_instruction() {
    use crate::agent::{AgentInstance, GridPosition};
    let mut session = RuntimeSession::new(
        "room",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "worktree",
        "machine",
        "daemon",
    );
    session.set_agents(vec![AgentInstance::new(
        "agent",
        "agent",
        "room",
        None,
        "codex",
        None,
        None,
        None,
        GridPosition::new(0, 0, 1, 1),
    )]);
    session.activate_prompt(super::PromptQueueItem::new(
        "goal-check-task-1-1-1",
        "attachment",
        "agent",
        "This turn has origin completion_check.",
        crate::session::PromptStatus::Queued,
    ));
    session.submit_prompt(super::PromptQueueItem::new(
        "goal-check-task-1-1-2",
        "attachment",
        "agent",
        "This turn has origin completion_check.",
        crate::session::PromptStatus::Queued,
    ));

    let owner = session.redacted_for_user(crate::session::DEFAULT_LOCAL_USER_ID);
    let active = owner
        .active_prompt_for_agent("agent")
        .expect("a running check stays stoppable by its prompt id");
    assert_eq!(active.id(), "goal-check-task-1-1-1");
    assert_eq!(active.status(), crate::session::PromptStatus::Running);
    assert_eq!(active.prompt(), "");
    assert!(owner
        .queued_prompts_for_agent("agent")
        .is_none_or(|q| q.is_empty()));
}

#[test]
fn agent_tasks_and_wakes_follow_agent_trace_visibility() {
    use crate::agent::{AgentInstance, GridPosition};
    let task = |agent: &str| -> crate::durable_state::agent_lifecycle::AgentTaskExecution {
        serde_json::from_value(serde_json::json!({
            "task_id": "task", "room_id": "room", "agent_id": agent, "prompt_id": "task",
            "provider_run_id": null, "revision": 1, "state": "blocked", "reason": "private",
            "obligations": [], "wait": null, "last_progress_at_ms": 1, "correction_used": false, "pending_prompt_id": null,
        }))
        .unwrap()
    };
    let wake = |agent: &str| -> crate::durable_state::agent_lifecycle::AgentWake {
        serde_json::from_value(serde_json::json!({
            "id": "wake", "task_id": "task", "room_id": "room", "agent_id": agent,
            "registration_id": "reg", "kind": "timer", "label": "tick", "state": "scheduled",
            "created_at_ms": 1, "verified_at_ms": 1, "next_due_ms": 9, "interval_ms": null,
            "command": [], "match_text": null, "matched_at_ms": null, "pid": null, "exit_code": null,
            "fire_count": 0, "missed_fires": 0, "last_fired_at_ms": null, "last_sequence": null,
            "last_delivery": null, "last_delivered_at_ms": null, "last_acknowledged_at_ms": null,
            "alerted_sequence": null,
        }))
        .unwrap()
    };
    let mut session = RuntimeSession::new(
        "room",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "worktree",
        "machine",
        "daemon",
    );
    session.set_agents(vec![AgentInstance::new(
        "agent",
        "agent",
        "room",
        None,
        "codex",
        None,
        None,
        None,
        GridPosition::new(0, 0, 1, 1),
    )]);
    session.set_agent_tasks(vec![task("agent")]);
    session.set_agent_wakes(vec![wake("agent")]);

    let owner = session
        .clone()
        .redacted_for_user(crate::session::DEFAULT_LOCAL_USER_ID);
    assert_eq!(
        (owner.agent_tasks().len(), owner.agent_wakes().len()),
        (1, 1)
    );
    let stranger = session.redacted_for_user("stranger");
    assert!(stranger.agent_tasks().is_empty() && stranger.agent_wakes().is_empty());
}

// Queued agent messages carry the prompt text another agent sent: they follow agent trace visibility.
#[test]
fn cutover_checkpoint_excludes_live_queued_message_projection() {
    let mut session = RuntimeSession::new(
        "room",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "worktree",
        "machine",
        "daemon",
    );
    session.set_queued_agent_messages(vec![crate::session::QueuedAgentMessage {
        id: "agent-message-1".into(),
        agent_id: "agent".into(),
        sender: "peer".into(),
        preview: "fixture projection".into(),
        truncated: false,
    }]);

    let checkpoint = serde_json::to_value(session.durable_runtime_snapshot()).unwrap();
    assert!(checkpoint.get("queued_agent_messages").is_none());
    assert_eq!(session.queued_agent_messages().len(), 1);
}

#[test]
fn queued_agent_messages_follow_agent_trace_visibility() {
    use crate::agent::{AgentInstance, GridPosition};
    let mut session = RuntimeSession::new(
        "room",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "worktree",
        "machine",
        "daemon",
    );
    session.set_agents(vec![AgentInstance::new(
        "agent",
        "agent",
        "room",
        None,
        "codex",
        None,
        None,
        None,
        GridPosition::new(0, 0, 1, 1),
    )]);
    session.set_queued_agent_messages(vec![crate::session::QueuedAgentMessage {
        id: "queued-agent-message-1".into(),
        agent_id: "agent".into(),
        sender: "peer".into(),
        preview: "private instruction".into(),
        truncated: false,
    }]);

    let owner = session
        .clone()
        .redacted_for_user(crate::session::DEFAULT_LOCAL_USER_ID);
    assert_eq!(owner.queued_agent_messages().len(), 1);
    let stranger = session.redacted_for_user("stranger");
    assert!(stranger.queued_agent_messages().is_empty());
}

#[test]
fn user_projection_keeps_internal_active_prompt_identity_without_instruction_text() {
    for prompt_id in ["agent-event-agent-3", "goal-check-task-1-1-1"] {
        assert_internal_active_prompt_is_stoppable_without_text(prompt_id);
    }
}

fn assert_internal_active_prompt_is_stoppable_without_text(prompt_id: &str) {
    use crate::agent::{AgentInstance, GridPosition};
    let mut session = RuntimeSession::new(
        "room",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "worktree",
        "machine",
        "daemon",
    );
    session.set_agents(vec![AgentInstance::new(
        "agent",
        "agent",
        "room",
        None,
        "codex",
        None,
        None,
        None,
        GridPosition::new(0, 0, 1, 1),
    )]);
    session.activate_prompt(super::PromptQueueItem::new(
        prompt_id,
        "attachment",
        "agent",
        "Kernel event inbox, untrusted data",
        crate::session::PromptStatus::Queued,
    ));

    let owner = session.redacted_for_user(crate::session::DEFAULT_LOCAL_USER_ID);
    let active = owner
        .active_prompt_for_agent("agent")
        .expect("a running wake turn stays stoppable by its prompt id");
    assert_eq!(active.id(), prompt_id);
    assert_eq!(active.status(), crate::session::PromptStatus::Running);
    assert_eq!(active.prompt(), "");
}

// MP-08/MP-09/MP-10/MP-11 A4: a sub-agent is a descendant of its parent, never a member of the
// room: no client-facing projection lists it or counts it.
#[test]
fn user_projection_hides_sub_agents_from_the_list_and_the_counts() {
    use crate::agent::{AgentInstance, AgentRef, GridPosition};
    let agent = |id: &str, parent: Option<&str>, archived: bool| {
        let mut agent = AgentInstance::new(
            id,
            id,
            "room",
            None,
            "codex",
            None,
            None,
            None,
            GridPosition::new(0, 0, 1, 1),
        );
        agent.set_parent_agent(parent.map(AgentRef::local));
        if archived {
            agent.set_archived(true);
        }
        agent
    };
    let mut session = RuntimeSession::new(
        "room",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "worktree",
        "machine",
        "daemon",
    );
    session.set_agents(vec![
        agent("root", None, false),
        agent("worker-1", Some("root"), false),
        agent("worker-2", Some("root"), true),
        agent("grandchild", Some("worker-1"), false),
    ]);
    let owner = session
        .clone()
        .redacted_for_user(crate::session::DEFAULT_LOCAL_USER_ID);
    let ids = owner
        .agents()
        .iter()
        .map(|agent| agent.id())
        .collect::<Vec<_>>();
    assert_eq!(
        ids,
        vec!["root"],
        "list and archived list keep the room agent only"
    );
    let counts = owner.collaboration_agent_counts().unwrap();
    assert_eq!(counts.total_agent_count, 1);
    assert_eq!(counts.owned_agent_count, 1);
    // The kernel's own state still holds them: they stay addressable by id.
    assert_eq!(session.agents().len(), 4);
}

/// A Room with many agents is copied on every read of it (each provider output pass,
/// each sweep): the copy shares what it does not change, and a change to either side
/// stays on that side.
#[test]
fn copying_a_room_shares_its_agents_and_tasks_until_one_side_changes() {
    use crate::agent::GridPosition;
    let mut room = RuntimeSession::new(
        "room",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "tree",
        "machine",
        "kernel",
    );
    let agents = (0..3)
        .map(|index| {
            let id = format!("agent-{index}");
            AgentInstance::new(
                &id,
                &id,
                "room",
                None,
                "codex",
                None,
                None,
                None,
                GridPosition::new(0, 0, 1, 1),
            )
        })
        .collect();
    room.set_agents(agents);
    let copy = room.clone();
    assert!(Arc::ptr_eq(&room.agents, &copy.agents));
    assert!(Arc::ptr_eq(&room.agent_work, &copy.agent_work));
    assert!(Arc::ptr_eq(&room.agent_wakes, &copy.agent_wakes));
    assert!(Arc::ptr_eq(
        &room.queued_agent_messages,
        &copy.queued_agent_messages
    ));
    let mut changed = copy.clone();
    changed.set_agents(Vec::new());
    assert_eq!(room.agents().len(), 3);
    assert_eq!(copy.agents().len(), 3);
    assert!(changed.agents().is_empty());
}

#[test]
fn row2448_second_look_failed_and_usage_limited_agents_with_queued_prompts_are_not_working() {
    use crate::agent::{
        AgentInstance, AgentState, GridPosition, UsageLimitStop, UsageLimitStopState,
    };
    use crate::session::{AgentLiveStatus, PromptQueueItem, PromptStatus};

    // 1. Failed agent (`AgentState::Error`) holding a queued follow-up prompt (`active_prompt == None`).
    let mut failed_room = RuntimeSession::new(
        "room-failed",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "worktree",
        "machine",
        "daemon",
    );
    let mut failed_agent = AgentInstance::new(
        "agent-failed",
        "agent-failed",
        "room-failed",
        None,
        "codex",
        None,
        None,
        None,
        GridPosition::new(0, 0, 1, 1),
    );
    failed_agent.set_state(AgentState::Error);
    failed_room.set_agents(vec![failed_agent]);
    failed_room.mirror_agent_prompt_state(
        "agent-failed",
        None,
        std::collections::VecDeque::from([PromptQueueItem::new(
            "queued-after-error",
            "att-1",
            "agent-failed",
            "follow-up",
            PromptStatus::Queued,
        )]),
    );
    assert_eq!(
        failed_room.agent_live_status("agent-failed"),
        AgentLiveStatus::Inactive,
        "failed agent with held queued prompt must not be reported as Working"
    );

    // 2. Usage-limit-stopped agent holding a queued follow-up prompt and a pending wake.
    let mut limited_room = RuntimeSession::new(
        "room-limited",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "worktree",
        "machine",
        "daemon",
    );
    let mut limited_agent = AgentInstance::new(
        "agent-limited",
        "agent-limited",
        "room-limited",
        None,
        "codex",
        None,
        None,
        None,
        GridPosition::new(0, 0, 1, 1),
    );
    limited_agent.set_usage_limit_stop(Some(UsageLimitStop {
        prompt_id: "stopped-turn".into(),
        provider: "codex".into(),
        account_profile: "default".into(),
        account_label: "Default".into(),
        stopped_at_ms: 100,
        resumes_at_ms: Some(9_999),
        refused: 0,
        state: UsageLimitStopState::Asking,
    }));
    limited_room.set_agents(vec![limited_agent]);
    limited_room.mirror_agent_prompt_state(
        "agent-limited",
        None,
        std::collections::VecDeque::from([PromptQueueItem::new(
            "queued-after-limit",
            "att-2",
            "agent-limited",
            "follow-up",
            PromptStatus::Queued,
        )]),
    );
    limited_room.set_inbox_delivery_agents(
        std::collections::BTreeSet::from(["agent-limited".to_string()]),
        std::collections::BTreeSet::new(),
    );
    assert_eq!(
        limited_room.agent_live_status("agent-limited"),
        AgentLiveStatus::Inactive,
        "usage-limit-stopped agent with queued prompt or held wake must not be Working or Waiting"
    );

    // 3. Healthy idle agent holding a queued follow-up prompt during the handoff between
    // prompt N finishing and queued prompt N+1 activating stays Working.
    let mut healthy_room = RuntimeSession::new(
        "room-healthy-queued",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "worktree",
        "machine",
        "daemon",
    );
    healthy_room.set_agents(vec![AgentInstance::new(
        "agent-healthy",
        "agent-healthy",
        "room-healthy-queued",
        None,
        "codex",
        None,
        None,
        None,
        GridPosition::new(0, 0, 1, 1),
    )]);
    healthy_room.mirror_agent_prompt_state(
        "agent-healthy",
        None,
        std::collections::VecDeque::from([PromptQueueItem::new(
            "queued-next-turn",
            "att-3",
            "agent-healthy",
            "next queued prompt",
            PromptStatus::Queued,
        )]),
    );
    assert_eq!(
        healthy_room.agent_live_status("agent-healthy"),
        AgentLiveStatus::Working,
        "healthy agent with a queued follow-up prompt must stay Working across prompt handoff"
    );
}

#[test]
fn row2448_second_look_held_pending_wakes_do_not_mark_blocked_paused_or_stopped_agents_waiting() {
    use crate::agent::{AgentInstance, GridPosition};
    use crate::durable_state::agent_lifecycle::AgentTaskExecution;
    use crate::session::AgentLiveStatus;

    let make_room = |task_json: serde_json::Value| {
        let mut room = RuntimeSession::new(
            "room",
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "daemon",
        );
        room.set_agents(vec![AgentInstance::new(
            "worker-alpha",
            "worker-alpha",
            "room",
            None,
            "codex",
            None,
            None,
            None,
            GridPosition::new(0, 0, 1, 1),
        )]);
        let task: AgentTaskExecution = serde_json::from_value(task_json).unwrap();
        room.set_agent_tasks(vec![task]);
        room.set_inbox_delivery_agents(
            std::collections::BTreeSet::from(["worker-alpha".to_string()]),
            std::collections::BTreeSet::new(),
        );
        room
    };

    // 1. Blocked task holding a pending wake.
    let blocked = make_room(serde_json::json!({
        "task_id": "task-blocked", "room_id": "room", "agent_id": "worker-alpha", "prompt_id": "p1",
        "provider_run_id": null, "revision": 1, "state": "blocked", "reason": "vault declined",
        "obligations": [], "wait": null, "last_progress_at_ms": 1, "correction_used": false, "pending_prompt_id": null,
    }));
    assert_eq!(
        blocked.agent_live_status("worker-alpha"),
        AgentLiveStatus::Inactive,
        "blocked task with held pending wake must not show Waiting"
    );

    // 2. Paused goal holding a pending wake.
    let paused = make_room(serde_json::json!({
        "task_id": "task-paused", "room_id": "room", "agent_id": "worker-alpha", "prompt_id": "p2",
        "provider_run_id": null, "revision": 1, "state": "blocked", "reason": "paused",
        "goal": crate::durable_state::agent_lifecycle::goals::AgentGoal {
            schema_version: 1,
            id: "goal-1".into(),
            owner_user_id: "local".into(),
            room_id: "room".into(),
            agent_id: "worker-alpha".into(),
            objective: "finish work".into(),
            original_prompt_id: "p2".into(),
            legacy_run_id: None,
            objective_revision: 1,
            created_at_ms: 1,
            active_elapsed_ms: 0,
            waiting_elapsed_ms: 0,
            state_since_ms: 1,
            check_in_minutes: 30,
            next_check_in_ms: None,
            paused: true,
            continuation_sequence: 0,
            check_count: 0,
            evaluation: None,
            final_answer: None,
            evidence: Vec::new(),
        },
        "obligations": [], "wait": null, "last_progress_at_ms": 1, "correction_used": false, "pending_prompt_id": null,
    }));
    assert_eq!(
        paused.agent_live_status("worker-alpha"),
        AgentLiveStatus::Inactive,
        "paused goal with held pending wake must not show Waiting"
    );

    // 3. Owner-stopped agent holding an urgent message.
    let stopped = make_room(serde_json::json!({
        "task_id": "task-stopped", "room_id": "room", "agent_id": "worker-alpha", "prompt_id": "p3",
        "provider_run_id": null, "revision": 1, "state": "cancelled", "reason": "Stopped by you",
        "obligations": [], "wait": null, "last_progress_at_ms": 1, "correction_used": false, "pending_prompt_id": null,
    }));
    assert_eq!(
        stopped.agent_live_status("worker-alpha"),
        AgentLiveStatus::Inactive,
        "owner-stopped agent with held urgent message must not show Waiting"
    );

    // 4. A cancelled paused goal left in visible_agent_tasks must NOT suppress future pending wakes.
    let cancelled_paused = make_room(serde_json::json!({
        "task_id": "task-cancelled-paused", "room_id": "room", "agent_id": "worker-alpha", "prompt_id": "p4",
        "provider_run_id": null, "revision": 2, "state": "cancelled", "reason": "Goal cancelled",
        "goal": crate::durable_state::agent_lifecycle::goals::AgentGoal {
            schema_version: 1,
            id: "goal-2".into(),
            owner_user_id: "local".into(),
            room_id: "room".into(),
            agent_id: "worker-alpha".into(),
            objective: "finish work".into(),
            original_prompt_id: "p4".into(),
            legacy_run_id: None,
            objective_revision: 1,
            created_at_ms: 1,
            active_elapsed_ms: 0,
            waiting_elapsed_ms: 0,
            state_since_ms: 1,
            check_in_minutes: 30,
            next_check_in_ms: None,
            paused: true,
            continuation_sequence: 0,
            check_count: 0,
            evaluation: None,
            final_answer: None,
            evidence: Vec::new(),
        },
        "obligations": [], "wait": null, "last_progress_at_ms": 1, "correction_used": false, "pending_prompt_id": null,
    }));
    assert_eq!(
        cancelled_paused.agent_live_status("worker-alpha"),
        AgentLiveStatus::Waiting,
        "cancelled paused goal in history must not hide future pending wakes"
    );
}

#[test]
fn row2448_second_look_keep_newer_state_preserves_workers_and_inbox_delivery_order() {
    use crate::session::AgentLiveStatus;

    let mut published = RuntimeSession::new(
        "room",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "worktree",
        "machine",
        "daemon",
    );
    published.set_agents_waiting_on_workers(std::collections::BTreeSet::from([
        "agent-worker-caller".to_string(),
    ]));
    published.set_inbox_delivery_agents(
        std::collections::BTreeSet::from(["agent-wake".to_string()]),
        std::collections::BTreeSet::from(["agent-submitting".to_string()]),
    );

    // A partial snapshot (e.g. from stored Room) that did NOT read workers or inbox delivery
    // must inherit both from `published` instead of dropping them.
    let mut partial = RuntimeSession::new(
        "room",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "worktree",
        "machine",
        "daemon",
    );
    partial.keep_newer_state_of(&published);
    assert_eq!(
        partial.agent_live_status("agent-worker-caller"),
        AgentLiveStatus::Waiting,
        "keep_newer_state_of must preserve agents_waiting_on_workers"
    );
    assert_eq!(
        partial.agent_live_status("agent-wake"),
        AgentLiveStatus::Waiting,
        "keep_newer_state_of must preserve agents_with_pending_wakes"
    );
    assert_eq!(
        partial.agent_live_status("agent-submitting"),
        AgentLiveStatus::Working,
        "keep_newer_state_of must preserve agents_with_submitting_inbox"
    );

    // An older inbox read must NOT overwrite a newer `set_inbox_delivery_agents` call.
    let mut older_inbox = RuntimeSession::new(
        "room",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "worktree",
        "machine",
        "daemon",
    );
    older_inbox.set_queued_agent_messages(Vec::new());
    let mut newer_inbox = RuntimeSession::new(
        "room",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "worktree",
        "machine",
        "daemon",
    );
    newer_inbox.set_inbox_delivery_agents(
        std::collections::BTreeSet::from(["agent-wake".to_string()]),
        std::collections::BTreeSet::new(),
    );
    older_inbox.keep_newer_state_of(&newer_inbox);
    assert_eq!(
        older_inbox.agent_live_status("agent-wake"),
        AgentLiveStatus::Waiting,
        "older messages read must not clobber newer set_inbox_delivery_agents"
    );
}

#[test]
fn historical_blocked_task_does_not_suppress_submitting_or_newer_wakes() {
    let make_agent = |id: &str| {
        crate::agent::AgentInstance::new(
            id,
            "ref",
            "room",
            Some("alias".to_string()),
            "codex",
            None,
            None,
            None,
            crate::agent::GridPosition::new(0, 0, 1, 1),
        )
    };
    let task_from =
        |v: serde_json::Value| -> crate::durable_state::agent_lifecycle::AgentTaskExecution {
            serde_json::from_value(v).unwrap()
        };

    // 1. An older Blocked task in `agent_work` followed by a newer Working task whose
    //    inbox wake is `submitting` (exact detached-process handoff) must stay Working.
    let mut room = RuntimeSession::new(
        "room",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "worktree",
        "machine",
        "daemon",
    );
    room.set_agents(vec![make_agent("worker-detached")]);
    room.set_agent_tasks(vec![
        task_from(serde_json::json!({
            "task_id": "agent-event-60", "room_id": "room", "agent_id": "worker-detached",
            "prompt_id": "task-correction-agent-event-60", "provider_run_id": "run-1",
            "revision": 3, "state": "blocked", "reason": "Turn ended without completing",
            "obligations": [], "wait": null, "last_progress_at_ms": 1,
            "correction_used": true, "pending_prompt_id": null,
        })),
        task_from(serde_json::json!({
            "task_id": "agent-event-92", "room_id": "room", "agent_id": "worker-detached",
            "prompt_id": "agent-event-92", "provider_run_id": null,
            "revision": 1, "state": "working", "reason": "",
            "obligations": [], "wait": null, "last_progress_at_ms": 2,
            "correction_used": false, "pending_prompt_id": null,
        })),
    ]);
    room.set_inbox_delivery_agents(
        std::collections::BTreeSet::new(),
        std::collections::BTreeSet::from(["worker-detached".to_string()]),
    );
    assert_eq!(
        room.agent_live_status("worker-detached"),
        AgentLiveStatus::Working,
        "older Blocked task must not suppress a submitting inbox turn"
    );

    // 2. Even when the Blocked task is still the latest row, an already-submitting inbox turn
    //    (e.g. an after_turn wake that bypasses Blocked) is actively starting -> Working.
    room.set_agent_tasks(vec![task_from(serde_json::json!({
        "task_id": "agent-event-60", "room_id": "room", "agent_id": "worker-detached",
        "prompt_id": "task-correction-agent-event-60", "provider_run_id": "run-1",
        "revision": 3, "state": "blocked", "reason": "Turn ended without completing",
        "obligations": [], "wait": null, "last_progress_at_ms": 1,
        "correction_used": true, "pending_prompt_id": null,
    }))]);
    assert_eq!(
        room.agent_live_status("worker-detached"),
        AgentLiveStatus::Working,
        "admitted submitting inbox delivery must show Working even if an earlier task is Blocked"
    );

    // 3. Once a newer task finishes Done after an older Blocked task, future pending wakes
    //    must show Waiting (not stay permanently suppressed by the historical Blocked row).
    room.set_agent_tasks(vec![
        task_from(serde_json::json!({
            "task_id": "agent-event-60", "room_id": "room", "agent_id": "worker-detached",
            "prompt_id": "task-correction-agent-event-60", "provider_run_id": "run-1",
            "revision": 3, "state": "blocked", "reason": "Turn ended without completing",
            "obligations": [], "wait": null, "last_progress_at_ms": 1,
            "correction_used": true, "pending_prompt_id": null,
        })),
        task_from(serde_json::json!({
            "task_id": "agent-event-92", "room_id": "room", "agent_id": "worker-detached",
            "prompt_id": "agent-event-92", "provider_run_id": "run-1",
            "revision": 2, "state": "done", "reason": "",
            "obligations": [], "wait": null, "last_progress_at_ms": 3,
            "correction_used": false, "pending_prompt_id": null,
        })),
    ]);
    room.set_inbox_delivery_agents(
        std::collections::BTreeSet::from(["worker-detached".to_string()]),
        std::collections::BTreeSet::new(),
    );
    assert_eq!(
        room.agent_live_status("worker-detached"),
        AgentLiveStatus::Waiting,
        "historical Blocked task behind a newer Done task must not suppress future pending wakes"
    );
}
