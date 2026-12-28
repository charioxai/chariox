// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! An idle agent whose start failed gets its next wake or message once the cause is gone.
use super::agent_reply_tests::Fixture;
use crate::durable_state::agent_lifecycle::{
    AgentWake, DelegateGoneReason, InboxEvent, Operation, Outcome, DELIVERY_TIMEOUT_MS,
};

impl Fixture {
    pub(super) fn child_inbox(&self) -> Vec<InboxEvent> {
        self.runtime
            .owned
            .durable_state_store
            .agent_inbox(&self.room, &self.child, 0)
            .unwrap()
    }

    pub(super) fn state_of(&self, sequence: u64) -> String {
        self.child_inbox()
            .into_iter()
            .find(|e| e.sequence == sequence)
            .unwrap()
            .state
    }

    fn child_is_running(&self) -> bool {
        let session = self
            .runtime
            .owned
            .session_store
            .get_session(&self.room)
            .unwrap();
        self.runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &self.child)
            .is_some()
    }

    /// The supervision sweep as it runs once the delivery window has passed.
    fn sweep_after_delivery_window(&self) {
        let now = crate::session::unix_epoch_ms() + DELIVERY_TIMEOUT_MS + 1_000;
        self.runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Sweep {
                now,
                busy_recipients: vec![],
                vault_wait_recipients: vec![],
                held_work: vec![],
            })
            .unwrap();
    }

    pub(super) fn blocked_delivery_tasks(&self) -> usize {
        self.runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(&self.room), Some(&self.child))
            .unwrap()
            .into_iter()
            .filter(|t| t.task_id.starts_with("delivery-"))
            .count()
    }

    /// Takes the room's directory away, as a deleted worktree does.
    pub(super) fn remove_workspace(&self) -> std::path::PathBuf {
        let dir = self._worktree.path().to_path_buf();
        let moved = dir.with_extension("moved");
        std::fs::rename(&dir, &moved).unwrap();
        moved
    }
}

#[tokio::test]
async fn card_rules_refused_start_settles_without_an_owner_decision() {
    let f = Fixture::with_child_provider("dev-stub");
    let moved = f.remove_workspace();
    let first = f.message("while-the-directory-is-gone", true, false);
    let error = f
        .runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("does not exist"), "{error}");
    assert_eq!(f.state_of(first.sequence), "pending");

    // The start is retried with growing pauses, not given up on after the delivery window.
    f.sweep_after_delivery_window();
    assert_eq!(f.state_of(first.sequence), "pending");
    assert_eq!(
        f.blocked_delivery_tasks(),
        0,
        "no card while retries remain"
    );

    // Once the attempts are spent no provider I/O ever happened, so the message is definitively
    // undelivered: it ends as failed and tells its sender, instead of fencing the recipient.
    f.spend_start_attempts(first.sequence).await;
    f.sweep_after_delivery_window();
    assert_eq!(f.state_of(first.sequence), "failed");
    f.runtime.sweep_agent_lifecycle().await.unwrap();
    let room = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    assert!(
        room.active_interactions()
            .iter()
            .all(|card| !card.id().starts_with("work-blocked-delivery-")),
        "the failed receipt already settled the delivery"
    );
    assert_eq!(f.blocked_delivery_tasks(), 0);
    let told = f
        .runtime
        .owned
        .durable_state_store
        .agent_inbox(&f.room, &f.parent, 0)
        .unwrap();
    assert!(
        told.iter().any(|e| e.kind == "source_lost"
            && e.payload["public_answer"] == DelegateGoneReason::FailedStart.answer(&f.child)),
        "the sender is told the delivery failed: {told:?}"
    );

    // The cause is gone: the next urgent message starts a turn at once.
    std::fs::rename(&moved, f._worktree.path()).unwrap();
    let next = f.message("after-the-directory-is-back", true, false);
    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap();
    assert_eq!(f.state_of(next.sequence), "acknowledged");
    assert!(f.child_is_running());
}

impl Fixture {
    /// A delivery attempt whose provider receipt never came, as a restart leaves it.
    fn lost_receipt(&self, label: &str, prompt: &str) -> InboxEvent {
        let lost = self.message(label, true, false);
        let store = &self.runtime.owned.durable_state_store;
        let now = crate::session::unix_epoch_ms();
        store
            .agent_lifecycle(Operation::Attempt {
                room: self.room.clone(),
                agent: self.child.clone(),
                sequence: lost.sequence,
                prompt: prompt.into(),
                target: None,
                run: None,
                now,
                work: None,
                through: lost.sequence,
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::Receipt {
                room: self.room.clone(),
                agent: self.child.clone(),
                sequence: lost.sequence,
                state: "uncertain".into(),
                now,
            })
            .unwrap();
        lost
    }

    async fn sweep_settling_after_delivery_window(&self) {
        let now = crate::session::unix_epoch_ms() + DELIVERY_TIMEOUT_MS + 1_000;
        self.runtime.settle_interrupted_deliveries(now).unwrap();
        self.sweep_after_delivery_window();
    }
}

/// The turn never started: the kernel sends the same event again, with no card for a person.
#[tokio::test]
async fn an_interrupted_delivery_before_its_turn_started_is_sent_again_without_a_card() {
    let f = Fixture::with_child_provider("dev-stub");
    let lost = f.lost_receipt("receipt-never-came", "lost-prompt");

    f.sweep_settling_after_delivery_window().await;

    assert_eq!(f.state_of(lost.sequence), "pending");
    assert_eq!(
        f.blocked_delivery_tasks(),
        0,
        "no card asks the owner about the delivery"
    );
    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap();
    assert_eq!(f.state_of(lost.sequence), "acknowledged");
    assert!(f.child_is_running());
    assert_eq!(
        f.child_inbox()
            .iter()
            .filter(|e| e.sequence == lost.sequence)
            .count(),
        1,
        "the same event, not a copy"
    );
}

/// Row 746: an unlock card the person left open for an earlier Vault use holds no delivery. A
/// lost delivery of the idle agent ages out of its window and is sent again.
#[tokio::test]
async fn a_vault_card_nobody_waits_on_does_not_hold_a_lost_delivery() {
    let f = Fixture::with_child_provider("dev-stub");
    let lost = f.message("lost-while-a-card-is-open", true, false);
    let store = &f.runtime.owned.durable_state_store;
    let attempted = crate::session::unix_epoch_ms();
    store
        .agent_lifecycle(Operation::Attempt {
            room: f.room.clone(),
            agent: f.child.clone(),
            sequence: lost.sequence,
            prompt: "lost-prompt".into(),
            target: None,
            run: None,
            now: attempted,
            work: None,
            through: lost.sequence,
        })
        .unwrap();
    let card = crate::session::RuntimeInteraction::new(
        "vault-unlock-left-open",
        &f.child,
        crate::session::RuntimeInteractionKind::Choice,
        crate::session::RuntimeInteractionLevel::Critical,
        Some("Unlock Chariox Vault".to_string()),
        "The child needs the Vault.",
        vec![
            crate::session::RuntimeInteractionChoice::new("unlock-once", "Once", "once", None)
                .unlocking_vault(crate::local::VaultUnlockDuration::Once),
        ],
        None,
        None,
        None,
    );
    let _card = f
        .runtime
        .create_terminal_credential_interaction(&f.room, card)
        .unwrap();
    // The sweep holds the deliveries of an agent it finds waiting for the Vault.
    assert!(
        !f.runtime.agent_inbox_waits_for_vault(&f.room, &f.child),
        "no Vault use of the child waits on the card"
    );
    store
        .agent_lifecycle(Operation::Sweep {
            now: attempted + 10,
            busy_recipients: vec![],
            vault_wait_recipients: f
                .runtime
                .agent_inbox_waits_for_vault(&f.room, &f.child)
                .then(|| (f.room.clone(), f.child.clone()))
                .into_iter()
                .collect(),
            held_work: vec![],
        })
        .unwrap();
    let after_window = attempted + DELIVERY_TIMEOUT_MS + 1;
    f.runtime
        .settle_interrupted_deliveries(after_window)
        .unwrap();
    store
        .agent_lifecycle(Operation::Sweep {
            now: after_window,
            busy_recipients: vec![],
            vault_wait_recipients: vec![],
            held_work: vec![],
        })
        .unwrap();

    assert_eq!(
        f.state_of(lost.sequence),
        "pending",
        "the lost delivery is sent again, not held for a card nobody waits on"
    );
}

/// One damaged row must not stop the lifecycle pass for the rest.
#[tokio::test]
async fn a_damaged_interrupted_delivery_row_does_not_stop_the_lifecycle_pass() {
    let f = Fixture::with_child_provider("dev-stub");
    let good = f.lost_receipt("receipt-never-came", "lost-prompt");
    f.runtime.owned.durable_state_store.agent_ledger_sql_for_test(&format!(
        "INSERT INTO agent_inbox(room_id,agent_id,source_id,occurrence_id,payload) VALUES('{}','{}','x','damaged','{{\"state\":\"submitting\",\"prompt_id\":\"p\",\"attempted_at_ms\":1}}')",
        f.room, f.child
    ));

    // Both attempts began long ago, as after a restart; the pass runs at the real time.
    f.runtime
        .owned
        .durable_state_store
        .agent_ledger_sql_for_test(&format!(
        "UPDATE agent_inbox SET payload=json_set(payload,'$.attempted_at_ms',1) WHERE sequence={}",
        good.sequence
    ));
    f.runtime
        .sweep_agent_lifecycle_at_for_test(crate::session::unix_epoch_ms())
        .await
        .unwrap();

    assert_eq!(
        f.state_of(good.sequence),
        "pending",
        "the other delivery is settled"
    );
}

/// The earlier busy refusal used up the budget before the restart: the recovered delivery gets
/// its retry first, with the refusal budget measured from its recovery.
#[tokio::test]
async fn a_recovered_delivery_is_retried_before_an_old_refusal_budget_fails_it() {
    let f = Fixture::with_child_provider("dev-stub");
    let lost = f.lost_receipt("receipt-never-came", "lost-prompt");
    f.runtime
        .owned
        .durable_state_store
        .agent_ledger_sql_for_test(&format!(
            "INSERT INTO agent_inbox_refusals VALUES({}, 1)",
            lost.sequence
        ));

    f.sweep_settling_after_delivery_window().await;

    assert_eq!(f.state_of(lost.sequence), "pending");
    assert_eq!(f.blocked_delivery_tasks(), 0);
}

/// A batch settles through its lead's receipt: the companions are found settled, not settled twice.
#[tokio::test]
async fn batch_companions_of_an_interrupted_delivery_settle_once() {
    let f = Fixture::with_child_provider("dev-stub");
    let lead = f.message("batch-lead", true, false);
    let companion = f.message("batch-companion", true, false);
    let store = &f.runtime.owned.durable_state_store;
    store
        .agent_lifecycle(Operation::Attempt {
            room: f.room.clone(),
            agent: f.child.clone(),
            sequence: lead.sequence,
            prompt: "batch-prompt".into(),
            target: None,
            run: None,
            now: crate::session::unix_epoch_ms(),
            work: None,
            through: companion.sequence,
        })
        .unwrap();

    let now = crate::session::unix_epoch_ms() + DELIVERY_TIMEOUT_MS + 1_000;
    f.runtime.settle_interrupted_deliveries(now).unwrap();
    f.runtime.settle_interrupted_deliveries(now).unwrap();

    assert_eq!(f.state_of(lead.sequence), "pending");
    assert_eq!(f.state_of(companion.sequence), "pending");
}

/// The turn already took the event: it is delivered, and nothing sends it a second time.
#[tokio::test]
async fn an_interrupted_delivery_its_turn_took_is_delivered_without_a_card() {
    let f = Fixture::with_child_provider("dev-stub");
    let lost = f.lost_receipt("receipt-lost-after-turn", "took-prompt");
    f.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: f
                .runtime
                .owned
                .session_store
                .get_session(&f.room)
                .unwrap()
                .owner_user_id()
                .into(),
            room: f.room.clone(),
            agent: f.child.clone(),
            prompt: "took-prompt".into(),
            run: Some("run-1".into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();

    f.sweep_settling_after_delivery_window().await;

    assert_eq!(f.state_of(lost.sequence), "accepted");
    assert_eq!(
        f.blocked_delivery_tasks(),
        0,
        "no card asks the owner about the delivery"
    );
}

impl Fixture {
    /// Hands `prompt` to the idle child the way its start does before the account check: the task
    /// has the prompt, no provider run exists. That was longer ago than the delivery window,
    /// because the sweep judges tasks by the real clock.
    fn admit_child_prompt(&self, prompt: &str) {
        let store = &self.runtime.owned.durable_state_store;
        let owner = self
            .runtime
            .owned
            .session_store
            .get_session(&self.room)
            .unwrap()
            .owner_user_id()
            .to_string();
        store
            .agent_lifecycle(Operation::Begin {
                owner,
                room: self.room.clone(),
                agent: self.child.clone(),
                prompt: prompt.into(),
                run: None,
                now: crate::session::unix_epoch_ms() - DELIVERY_TIMEOUT_MS - 1_000,
            })
            .unwrap();
    }

    fn child_task_state(
        &self,
        prompt: &str,
    ) -> crate::durable_state::agent_lifecycle::ExecutionState {
        self.runtime
            .owned
            .durable_state_store
            .agent_task(prompt)
            .unwrap()
            .expect("the turn has a task")
            .state
    }

    async fn whole_sweep_after_delivery_window(&self) {
        let now = crate::session::unix_epoch_ms() + DELIVERY_TIMEOUT_MS + 1_000;
        self.runtime
            .sweep_agent_lifecycle_at_for_test(now)
            .await
            .unwrap();
    }
}

/// Row 2058 gives the turn its task before the account check. A check that outlasts the delivery
/// window, also because the machine slept meanwhile, is work in progress: the event is not called
/// delivered and the turn is not ended as interrupted.
#[tokio::test]
async fn a_start_still_being_prepared_after_the_delivery_window_keeps_its_event_and_its_turn() {
    use crate::durable_state::agent_lifecycle::ExecutionState;
    let f = Fixture::with_child_provider("dev-stub");
    let waiting = f.lost_receipt("start-is-prepared", "slow-prompt");
    let preparing = f
        .runtime
        .owned
        .provider_store
        .begin_preparing_prompt_start(&f.room, &f.child);
    f.admit_child_prompt("slow-prompt");

    f.whole_sweep_after_delivery_window().await;

    assert_eq!(
        (
            f.state_of(waiting.sequence).as_str(),
            f.child_task_state("slow-prompt")
        ),
        ("uncertain", ExecutionState::Working)
    );
    drop(preparing);
}

/// The same for a prompt no inbox event carries, such as the person's first message to an agent.
/// Without a preparation the turn has no executor and is still ended.
#[tokio::test]
async fn a_prompt_still_being_prepared_after_the_delivery_window_is_not_interrupted() {
    use crate::durable_state::agent_lifecycle::ExecutionState;
    let f = Fixture::with_child_provider("dev-stub");
    let preparing = f
        .runtime
        .owned
        .provider_store
        .begin_preparing_prompt_start(&f.room, &f.child);
    f.admit_child_prompt("first-message");

    f.whole_sweep_after_delivery_window().await;
    assert_eq!(f.child_task_state("first-message"), ExecutionState::Working);

    drop(preparing);
    f.whole_sweep_after_delivery_window().await;
    assert_eq!(
        f.child_task_state("first-message"),
        ExecutionState::Cancelled
    );
}

#[tokio::test]
async fn a_due_wake_starts_a_turn_after_an_earlier_start_failed() {
    let f = Fixture::with_child_provider("dev-stub");
    let moved = f.remove_workspace();
    let first = f.message("while-the-directory-is-gone", true, false);
    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap_err();
    f.spend_start_attempts(first.sequence).await;
    f.sweep_after_delivery_window();
    assert_eq!(f.state_of(first.sequence), "failed");
    std::fs::rename(&moved, f._worktree.path()).unwrap();

    let Outcome::Event(wake) = f
        .runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Occur(
            crate::durable_state::agent_lifecycle::occurrence(
                &f.room,
                &f.child,
                "watched-process",
                "watched-process-exit",
                "source_completed",
                serde_json::json!({"success": true}),
            ),
        ))
        .unwrap()
    else {
        panic!("event")
    };
    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap();
    assert_eq!(f.state_of(wake.sequence), "handled");
    assert!(f.child_is_running());
}

#[tokio::test]
async fn a_due_timer_starts_a_turn_after_an_earlier_start_failed() {
    let f = Fixture::with_child_provider("dev-stub");
    let moved = f.remove_workspace();
    let first = f.message("while-the-directory-is-gone", true, false);
    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap_err();
    f.spend_start_attempts(first.sequence).await;
    f.sweep_after_delivery_window();
    assert_eq!(f.state_of(first.sequence), "failed");
    std::fs::rename(&moved, f._worktree.path()).unwrap();

    let store = &f.runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    f.create_one_shot_timer("timer-after-failed-start", now);

    // The timer firing is the only trigger: no lifecycle sweep runs.
    f.runtime.sweep_agent_wakes(now + 70_000).await.unwrap();
    let fired = store
        .agent_wake("timer-after-failed-start")
        .unwrap()
        .unwrap();
    let sequence = fired.last_sequence.expect("the timer fired into the inbox");
    for _ in 0..50 {
        if f.state_of(sequence) == "handled" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(f.state_of(sequence), "handled");
    assert!(f.child_is_running());
}

impl Fixture {
    fn create_one_shot_timer(
        &self,
        id: &str,
        now: u64,
    ) -> crate::durable_state::agent_lifecycle::AgentTaskExecution {
        let store = &self.runtime.owned.durable_state_store;
        let Outcome::Task(task) = store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: self.room.clone(),
                agent: self.child.clone(),
                prompt: format!("{id}-turn"),
                run: None,
                now,
            })
            .unwrap()
        else {
            panic!("task")
        };
        let timer: AgentWake = serde_json::from_value(serde_json::json!({
        "id": id, "task_id": task.task_id, "room_id": self.room,
        "agent_id": self.child, "registration_id": format!("completion-{id}"),
        "kind": "timer", "label": "backup check", "state": "scheduled", "created_at_ms": now,
        "verified_at_ms": null, "next_due_ms": now + 1_000, "interval_ms": null,
        "command": [], "match_text": null, "matched_at_ms": null, "pid": null, "exit_code": null,
        "fire_count": 0, "missed_fires": 0, "last_fired_at_ms": null,
        "last_sequence": null, "last_delivery": null, "last_delivered_at_ms": null,
        "last_acknowledged_at_ms": null, "alerted_sequence": null
    }))
    .unwrap();
        store
            .agent_lifecycle(Operation::CreateWake {
                task: task.task_id.clone(),
                prompt: task.prompt_id.clone(),
                wake: timer,
            })
            .unwrap();

        task
    }
}

#[tokio::test]
async fn refused_one_shot_wake_settles_its_waiting_task_at_exhaustion() {
    use crate::durable_state::agent_lifecycle::ExecutionState;
    let f = Fixture::with_child_provider("dev-stub");
    let store = &f.runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    let task = f.create_one_shot_timer("exhausted-timer", now);
    store
        .agent_lifecycle(Operation::Yield {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            registrations: vec!["completion-exhausted-timer".into()],
            cursor: 0,
            deadline: Some(now + 600_000),
            reason: "wait for the one-shot timer".into(),
            now,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.child.clone(),
            prompt: task.prompt_id.clone(),
            run: "timer-setup-run".into(),
            has_answer: false,
            cancelled: false,
            now,
        })
        .unwrap();
    assert_eq!(
        store.agent_task(&task.task_id).unwrap().unwrap().state,
        ExecutionState::Waiting
    );
    store
        .agent_lifecycle(Operation::FireWakes { now: now + 1_000 })
        .unwrap();
    let wake = store.agent_wake("exhausted-timer").unwrap().unwrap();
    let sequence = wake.last_sequence.expect("the one-shot timer fired");

    let moved = f.remove_workspace();
    let error = f
        .runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("does not exist"), "{error}");
    // The start is retried with growing pauses; the wake ends only when the attempts are spent.
    assert_eq!(f.state_of(sequence), "pending");
    f.sweep_after_delivery_window();
    assert_eq!(f.state_of(sequence), "pending", "attempts remain");
    f.spend_start_attempts(sequence).await;
    std::fs::rename(&moved, f._worktree.path()).unwrap();
    assert_eq!(f.state_of(sequence), "pending");
    assert_eq!(
        store.agent_task(&task.task_id).unwrap().unwrap().state,
        ExecutionState::Waiting
    );

    f.sweep_after_delivery_window();

    assert_eq!(f.state_of(sequence), "failed");
    let settled = store.agent_task(&task.task_id).unwrap().unwrap();
    assert!(
        matches!(
            settled.state,
            ExecutionState::Done | ExecutionState::Cancelled
        ),
        "an exhausted wake stranded the task in {:?}",
        settled.state
    );
    assert!(
        settled.reason.contains("could not start"),
        "{}",
        settled.reason
    );
    assert!(settled.wait.is_none());
}

#[tokio::test]
async fn refused_wait_deadline_delivers_after_the_workspace_returns() {
    use crate::durable_state::agent_lifecycle::ExecutionState;

    let f = Fixture::with_child_provider("dev-stub");
    let store = &f.runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    let task = f.create_one_shot_timer("deadline-recovery", now);
    store
        .agent_lifecycle(Operation::Yield {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            registrations: vec!["completion-deadline-recovery".into()],
            cursor: 0,
            deadline: Some(now + 100),
            reason: "wait for the timer or its deadline".into(),
            now,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.child.clone(),
            prompt: task.prompt_id.clone(),
            run: "deadline-setup-run".into(),
            has_answer: false,
            cancelled: false,
            now,
        })
        .unwrap();

    let moved = f.remove_workspace();
    store
        .agent_lifecycle(Operation::Sweep {
            now: now + 100,
            busy_recipients: vec![],
            vault_wait_recipients: vec![],
            held_work: vec![],
        })
        .unwrap();
    let deadline = f
        .child_inbox()
        .into_iter()
        .find(|e| e.kind == "deadline_reached")
        .expect("the live wait reached its deadline");
    let error = f
        .runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("does not exist"), "{error}");
    f.spend_start_attempts(deadline.sequence).await;
    std::fs::rename(moved, f._worktree.path()).unwrap();

    f.sweep_after_delivery_window();
    assert_eq!(
        store.agent_task(&task.task_id).unwrap().unwrap().state,
        ExecutionState::Waiting
    );
    f.sweep_after_delivery_window();
    store.agent_ledger_sql_for_test(&format!(
        "UPDATE agent_inbox_start_failures SET retry_at_ms=1 WHERE sequence={}",
        deadline.sequence
    ));
    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap();
    assert_eq!(f.state_of(deadline.sequence), "acknowledged");
    assert!(f.child_is_running());
}

impl Fixture {
    /// The child's waiting task whose wake was refused before it started (a declined Vault
    /// unlock) and that was blocked for its owner: the wake stays pending, held for Resume.
    fn blocked_task_with_held_wake(&self) -> (String, u64) {
        let store = &self.runtime.owned.durable_state_store;
        let now = crate::session::unix_epoch_ms();
        let Outcome::Task(task) = store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: self.room.clone(),
                agent: self.child.clone(),
                prompt: "blocked-turn".into(),
                run: None,
                now,
            })
            .unwrap()
        else {
            panic!("task")
        };
        let timer: AgentWake = serde_json::from_value(serde_json::json!({
            "id": "held-timer", "task_id": task.task_id, "room_id": self.room,
            "agent_id": self.child, "registration_id": "completion-held-timer",
            "kind": "timer", "label": "check later", "state": "scheduled", "created_at_ms": now,
            "verified_at_ms": null, "next_due_ms": now + 3_600_000, "interval_ms": null,
            "command": [], "match_text": null, "matched_at_ms": null, "pid": null,
            "exit_code": null, "fire_count": 0, "missed_fires": 0, "last_fired_at_ms": null,
            "last_sequence": null, "last_delivery": null, "last_delivered_at_ms": null,
            "last_acknowledged_at_ms": null, "alerted_sequence": null
        }))
        .unwrap();
        store
            .agent_lifecycle(Operation::CreateWake {
                task: task.task_id.clone(),
                prompt: task.prompt_id.clone(),
                wake: timer,
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::Yield {
                task: task.task_id.clone(),
                prompt: task.prompt_id.clone(),
                registrations: vec!["completion-held-timer".into()],
                cursor: 0,
                deadline: Some(now + 7_200_000),
                reason: "check later".into(),
                now,
            })
            .unwrap();
        let Outcome::Event(wake) = store
            .agent_lifecycle(Operation::Occur(
                crate::durable_state::agent_lifecycle::occurrence(
                    &self.room,
                    &self.child,
                    "held-source",
                    "held-source-done",
                    "source_completed",
                    serde_json::json!({"task_id": task.task_id, "success": true}),
                ),
            ))
            .unwrap()
        else {
            panic!("event")
        };
        store
            .agent_lifecycle(Operation::Attempt {
                room: self.room.clone(),
                agent: self.child.clone(),
                sequence: wake.sequence,
                prompt: "refused-wake".into(),
                target: None,
                run: None,
                now,
                work: None,
                through: wake.sequence,
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::Receipt {
                room: self.room.clone(),
                agent: self.child.clone(),
                sequence: wake.sequence,
                state: "rejected".into(),
                now,
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::Block {
                task: task.task_id.clone(),
                prompt: task.prompt_id.clone(),
                reason: "The Vault unlock was declined; unlock the Vault and Resume, or Cancel"
                    .into(),
            })
            .unwrap();
        (task.task_id, wake.sequence)
    }
}

/// An urgent message to an idle agent whose blocked task holds a refused wake for its owner's
/// Resume starts a turn of its own; the held wake keeps waiting for the Resume.
#[tokio::test]
async fn an_urgent_message_passes_a_wake_held_for_a_blocked_tasks_resume() {
    let f = Fixture::with_child_provider("dev-stub");
    let (task, held) = f.blocked_task_with_held_wake();
    let message = f.message("urgent-to-blocked", true, false);

    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap();

    assert_eq!(f.state_of(message.sequence), "acknowledged");
    assert!(f.child_is_running(), "the urgent message starts a turn");
    assert_eq!(
        f.state_of(held),
        "pending",
        "the held wake waits for Resume"
    );
    let blocked = f
        .runtime
        .owned
        .durable_state_store
        .agent_task(&task)
        .unwrap()
        .unwrap();
    assert_eq!(
        blocked.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Blocked
    );
}

/// A message that is not urgent waits for the next turn, as it does for any agent: the held
/// wake does not start one for it either.
#[tokio::test]
async fn a_queued_message_behind_a_held_wake_starts_nothing() {
    let f = Fixture::with_child_provider("dev-stub");
    let (_, held) = f.blocked_task_with_held_wake();
    let message = f.message("queued-to-blocked", false, false);

    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap();

    assert_eq!(f.state_of(message.sequence), "pending");
    assert_eq!(f.state_of(held), "pending");
    assert!(!f.child_is_running());
}

/// An urgent message that was already attempted once (e.g. deferred or transiently rejected)
/// still passes a blocked task's held wake once the agent is idle, instead of getting stranded
/// behind `attempted_at_ms IS NULL`.
#[tokio::test]
async fn a_deferred_urgent_message_still_passes_a_held_wake_for_an_idle_agent() {
    let f = Fixture::with_child_provider("dev-stub");
    let (task, held) = f.blocked_task_with_held_wake();
    let message = f.message("urgent-deferred-to-blocked", true, false);
    f.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Defer {
            room: f.room.clone(),
            agent: f.child.clone(),
            sequence: message.sequence,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();

    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap();

    assert_eq!(
        f.state_of(message.sequence),
        "acknowledged",
        "a deferred urgent message must still wake an idle agent past a blocked task's held wake"
    );
    assert!(f.child_is_running());
    assert_eq!(f.state_of(held), "pending");
    let blocked = f
        .runtime
        .owned
        .durable_state_store
        .agent_task(&task)
        .unwrap()
        .unwrap();
    assert_eq!(
        blocked.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Blocked
    );
}

/// An urgent message steers the child's running turn, and that turn ends while the steer waits
/// for its provider lane: the steer is skipped at the native write. The message goes back to
/// pending and is delivered again at once, as a turn of its own, instead of waiting unseen.
#[tokio::test]
async fn a_steer_skipped_at_the_native_write_is_delivered_again() {
    let f = Fixture::with_child_provider("dev-stub");
    let first = f.message("starts-the-turn", true, false);
    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap();
    assert_eq!(f.state_of(first.sequence), "acknowledged");
    assert!(f.child_is_running());
    let run = f
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&f.room, &f.child)
        .unwrap();
    let steer = f.message("steers-the-turn", true, false);
    let lane = f.runtime.provider_runtime_lanes.acquire(run.id()).await;
    let delivery = tokio::spawn({
        let runtime = f.runtime.clone();
        let (room, child) = (f.room.clone(), f.child.clone());
        async move { runtime.deliver_agent_inbox(&room, &child).await }
    });
    // #1634 records a delivery as submitting only once it holds the lane, so a steer that waits for the lane
    // stays pending; give the delivery task time to reach the wait either way.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        matches!(
            f.state_of(steer.sequence).as_str(),
            "pending" | "submitting"
        ),
        "the steer waits for the lane without being lost: {}",
        f.state_of(steer.sequence)
    );
    // The running turn ends while the steer waits for the lane.
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    f.runtime
        .owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, &f.child)
        .expect("the child's turn was running");
    drop(lane);
    delivery.await.unwrap().unwrap();

    for _ in 0..50 {
        if f.state_of(steer.sequence) == "acknowledged" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(f.state_of(steer.sequence), "acknowledged");
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let active = f
        .runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &f.child)
        .expect("the message starts the child's next turn");
    assert_eq!(active.id(), steer.transport_prompt_id(false));
    assert_eq!(
        f.child_inbox()
            .iter()
            .filter(|event| event.occurrence_id == steer.occurrence_id)
            .count(),
        1,
        "redelivery keeps the original inbox occurrence"
    );
}

impl Fixture {
    /// The person's open cards: a time limit is the parent agent's setting, so none of them may
    /// be a deadline card (row 754).
    fn owner_cards(&self) -> Vec<String> {
        self.runtime
            .list_owner_interactions(&self.owner)
            .into_iter()
            .map(|card| card.interaction_id)
            .collect()
    }

    async fn expire_the_limit(&self) -> u64 {
        let now = crate::session::unix_epoch_ms();
        self.runtime
            .set_agent_deadline(
                "local",
                crate::local::SetAgentDeadlineRequest {
                    session_id: self.room.clone(),
                    agent_id: self.child.clone(),
                    deadline_ms: Some(now - 1),
                },
            )
            .await
            .unwrap();
        now
    }
}

/// Row 754 (D189): a message retired by the deadline sweep raises no card for the person. This
/// fixture's agent has no parent, so the Room's stop notice — which names the extend command — is
/// the whole story; an agent with a parent is covered by the parent-notice tests.
#[tokio::test]
async fn a_message_retired_by_the_deadline_sweep_raises_no_person_card() {
    let f = Fixture::with_child_provider("dev-stub");
    let message = f.message("queued-before-expiry", false, false);
    let now = f.expire_the_limit().await;
    assert!(f.owner_cards().is_empty());
    f.runtime.tick_agent_deadlines(now).await.unwrap();
    assert_eq!(f.state_of(message.sequence), "failed");
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    assert_eq!(
        session.active_interactions().len(),
        1,
        "one recovery status"
    );
    assert!(
        session
            .active_interactions()
            .iter()
            .all(|item| item.is_pane_status()),
        "the recovery is only pane status"
    );
    let status_id = session.active_interactions()[0].id().to_owned();
    assert_eq!(
        f.owner_cards(),
        vec![status_id],
        "Row 2410: ListOwnerInteractions surfaces the open expired deadline pane status shown in GetSessionState"
    );
    f.runtime.tick_agent_deadlines(now + 1).await.unwrap();
    assert_eq!(
        f.runtime
            .owned
            .session_store
            .get_session(&f.room)
            .unwrap()
            .active_interactions()
            .len(),
        1,
        "one status per ended limit"
    );
    let notices = f.runtime.agent_notices_for_test(&f.room, &f.child);
    assert!(
        notices
            .iter()
            .any(|notice| notice.contains("time limit ended at")
                && notice.contains("`agent deadline")),
        "the Room notice names the next step: {notices:?}"
    );
}

/// Row 754 (D189): a delivery the ended limit refuses raises no card for the person; the
/// refusal itself already says the limit ended.
#[tokio::test]
async fn a_delivery_attempt_refused_by_the_ended_limit_raises_no_person_card() {
    let f = Fixture::with_child_provider("dev-stub");
    f.message("delivered-after-expiry", true, false);
    f.expire_the_limit().await;
    assert!(f.owner_cards().is_empty());
    let error = f
        .runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap_err();
    assert!(crate::error::is_agent_deadline_refusal(&error), "{error}");
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    assert_eq!(
        session.active_interactions().len(),
        1,
        "one recovery status"
    );
    assert!(
        session
            .active_interactions()
            .iter()
            .all(|item| item.is_pane_status()),
        "the recovery is only pane status"
    );
    let status_id = session.active_interactions()[0].id().to_owned();
    assert_eq!(
        f.owner_cards(),
        vec![status_id],
        "Row 2410: ListOwnerInteractions surfaces the open expired deadline pane status shown in GetSessionState"
    );
}

#[tokio::test]
async fn urgent_message_behind_open_sibling_window_does_not_clear_window() {
    use crate::durable_state::agent_lifecycle::occurrence;
    let f = Fixture::with_child_provider("dev-stub");
    // Spawn a sub-agent under `f.child` (which starts idle with no active prompt), then mark
    // `f.child` as owner-stopped so an urgent message behind the open sibling window is held
    // without erasing the window.
    let grandchild = {
        let mut sessions = f.runtime.owned.session_store.write();
        f.runtime
            .owned
            .agent_store
            .create_agent(
                crate::agent::CreateAgentRequest::new(&f.room, "dev-stub")
                    .with_parent_agent_id(&f.child),
                &mut sessions,
            )
            .unwrap()
    };
    let store = &f.runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    let Outcome::Task(child_task) = store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: f.room.clone(),
            agent: f.child.clone(),
            prompt: "owner-stopped-child-turn".into(),
            run: Some("child-run".into()),
            now,
        })
        .unwrap()
    else {
        panic!("task")
    };
    store
        .agent_lifecycle(Operation::NoteTurnCancel {
            task: child_task.task_id,
            initiator: crate::durable_state::agent_lifecycle::CancelInitiator::Owner,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.child.clone(),
            prompt: child_task.prompt_id,
            run: "child-run".into(),
            has_answer: false,
            cancelled: true,
            now,
        })
        .unwrap();
    // Keep `grandchild` in `Working` state so `f.child` has a working sibling.
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: f.room.clone(),
            agent: grandchild.id().into(),
            prompt: "working-sibling-turn".into(),
            run: None,
            now,
        })
        .unwrap();
    // Front row: `child_finished` event for `f.child` opens the sibling window.
    let Outcome::Event(front) = store
        .agent_lifecycle(Operation::Occur(occurrence(
            &f.room,
            &f.child,
            "done-sibling",
            "child-finished-front",
            "child_finished",
            serde_json::json!({}),
        )))
        .unwrap()
    else {
        panic!("event")
    };
    // Second row: urgent `message` behind the `child_finished` front.
    let mut urgent = occurrence(
        &f.room,
        &f.child,
        "peer",
        "urgent-behind-sibling-window",
        "message",
        serde_json::json!({"message": "urgent while sibling works"}),
    );
    urgent.urgent = true;
    store.agent_lifecycle(Operation::Occur(urgent)).unwrap();

    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap();

    // Evaluating the urgent `message` candidate inside `urgent_past_held_front` must NOT
    // have cleared the open sibling window: checking `front` again must report `first == false`.
    let window = f.runtime.sibling_window(&f.room, &f.child, &front);
    assert!(
        matches!(
            window,
            super::child_finish_window::Window::Open { first: false, .. }
        ),
        "sibling window must stay open (first == false) instead of being erased and restarted"
    );
}

#[tokio::test]
async fn skipped_steer_retries_inline_when_target_turn_ends_before_write() {
    let f = Fixture::with_child_provider("dev-stub");
    // Launch a live run and active prompt on `f.child`.
    let first = f.message("initial-turn", true, false);
    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap();
    assert!(
        matches!(
            f.state_of(first.sequence).as_str(),
            "accepted" | "acknowledged" | "handled"
        ),
        "unexpected initial message state: {}",
        f.state_of(first.sequence)
    );
    assert!(f.child_is_running());

    let run = f
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&f.room, &f.child)
        .expect("child has a running provider run");
    // Hold the provider lane so `deliver_agent_inbox` sees `active.is_some()` and waits on the lane.
    let lane = f.runtime.provider_runtime_lanes.acquire(run.id()).await;

    let urgent = f.message("urgent-steer-during-turn-end", true, false);
    let runtime = f.runtime.clone();
    let room = f.room.clone();
    let child = f.child.clone();
    let deliver = tokio::spawn(async move { runtime.deliver_agent_inbox(&room, &child).await });

    // Let `deliver_agent_inbox` snapshot `active` and wait on `provider_runtime_lanes.acquire`.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    // End the active turn while `deliver_agent_inbox` is waiting on the lane, then release the lane.
    f.runtime
        .end_agent_turn_for_tests(&f.room, &f.child, false)
        .await
        .expect("active turn settles");
    drop(lane);

    deliver
        .await
        .expect("delivery task should not panic")
        .expect("inline retry after turn-end race should succeed");
    let (delivery, prompt_id) = f
        .runtime
        .urgent_agent_message_delivery(
            &urgent,
            &super::agent_queued_messages::UrgentDeliveryAttempt::Finished,
        )
        .unwrap();
    assert_eq!(
        delivery,
        crate::transport::relay_peer_agents::AgentMessageDelivery::Started,
        "skipped steer whose turn ended must retry inline and report Started, not Undelivered"
    );
    assert!(prompt_id.is_some(), "started delivery must carry prompt_id");
    assert!(f.child_is_running());
}

#[tokio::test]
async fn exhausted_inline_steer_retries_report_in_flight_not_undelivered() {
    let f = Fixture::with_child_provider("dev-stub");
    let first = f.message("initial-turn-for-handoff", true, false);
    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap();
    assert!(
        matches!(
            f.state_of(first.sequence).as_str(),
            "accepted" | "acknowledged" | "handled"
        ),
        "unexpected initial message state: {}",
        f.state_of(first.sequence)
    );
    assert!(f.child_is_running());

    let run = f
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&f.room, &f.child)
        .expect("child has a running provider run");
    let lane = f.runtime.provider_runtime_lanes.acquire(run.id()).await;

    let urgent = f.message("urgent-steer-exhausts-inline-retries", true, false);
    let runtime = f.runtime.clone();
    let room = f.room.clone();
    let child = f.child.clone();
    let deliver = tokio::spawn(async move {
        runtime
            .deliver_agent_inbox_with_retry_limit(&room, &child, 0)
            .await
    });

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    f.runtime
        .end_agent_turn_for_tests(&f.room, &f.child, false)
        .await
        .expect("active turn settles");
    drop(lane);

    let outcome = deliver
        .await
        .expect("delivery task should not panic")
        .expect("exhausted inline retries hand off cleanly");
    assert_eq!(
        outcome,
        super::agent_inbox_delivery::InboxDeliveryOutcome::HandedOff,
        "exhausting inline steer retries must report HandedOff instead of Settled"
    );
    let attempt = super::agent_queued_messages::UrgentDeliveryAttempt::from_inbox_outcome(outcome);
    assert_eq!(
        attempt,
        super::agent_queued_messages::UrgentDeliveryAttempt::InFlight,
        "HandedOff must map to UrgentDeliveryAttempt::InFlight"
    );

    // Verify both the pending-row unconfirmed receipt contract (race-free on an untouched pending
    // row) and the live post-handoff state.
    let pending_fixture = Fixture::with_child_provider("dev-stub");
    let pending_check = pending_fixture.message("pending-row-during-handoff", true, false);
    let pending_receipt = pending_fixture
        .runtime
        .urgent_agent_message_receipt(&pending_check, &attempt)
        .unwrap();
    assert_eq!(
        pending_receipt["status"], "queued",
        "in-flight handoff on a still-pending urgent row must return queued (unconfirmed), not undelivered: {pending_receipt}"
    );
    let (delivery, _) = f
        .runtime
        .urgent_agent_message_delivery(&urgent, &attempt)
        .unwrap();
    assert!(
        matches!(
            delivery,
            crate::transport::relay_peer_agents::AgentMessageDelivery::Queued
                | crate::transport::relay_peer_agents::AgentMessageDelivery::Started
        ),
        "handed-off urgent delivery must report Queued or Started, never Undelivered: {delivery:?}"
    );

    for _ in 0..50 {
        if matches!(
            f.state_of(urgent.sequence).as_str(),
            "accepted" | "acknowledged" | "handled"
        ) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(
        matches!(
            f.state_of(urgent.sequence).as_str(),
            "accepted" | "acknowledged" | "handled"
        ),
        "detached retry after exhausted inline retries must deliver the message: {}",
        f.state_of(urgent.sequence)
    );
    assert!(f.child_is_running());
}

/// Row 1454: when an urgent steer arrives while the agent's earlier turn-start message is still
/// `submitting` (e.g. Antigravity starting its ACP turn), delivery must hand off (`HandedOff`)
/// and report `queued` (unconfirmed) rather than falsely reporting `undelivered` while the steer
/// is about to be delivered into the same turn.
#[tokio::test]
async fn row_1454_urgent_steer_behind_submitting_start_reports_queued_not_undelivered() {
    let f = Fixture::with_child_provider("dev-stub");
    let start = f.message("START-antigravity", true, true);
    let prompt_id = start.transport_prompt_id(false);

    // Simulate an active turn whose start event is still in `submitting` (structured provider
    // startup in flight, before its acceptance receipt settles).
    f.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Attempt {
            room: f.room.clone(),
            agent: f.child.clone(),
            sequence: start.sequence,
            prompt: prompt_id.clone(),
            target: None,
            run: Some("run-antigravity-r1454".into()),
            now: crate::session::unix_epoch_ms(),
            work: None,
            through: start.sequence,
        })
        .expect("start event enters submitting");
    assert_eq!(f.state_of(start.sequence), "submitting");
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    f.runtime
        .owned
        .prompt_state_owner
        .activate_prompt(
            &session,
            crate::session::PromptQueueItem::new(
                &prompt_id,
                "att-r1454",
                &f.child,
                "START-antigravity",
                crate::session::PromptStatus::Running,
            ),
        )
        .expect("activate submitting prompt");

    let steer = f.message("LILAC-antigravity-41", true, false);
    assert_eq!(f.state_of(steer.sequence), "pending");

    let outcome = f
        .runtime
        .deliver_agent_inbox_with_outcome(&f.room, &f.child)
        .await
        .expect("deliver_agent_inbox_with_outcome succeeds");
    assert_eq!(
        outcome,
        super::agent_inbox_delivery::InboxDeliveryOutcome::HandedOff,
        "urgent steer behind a submitting start must report HandedOff, not Settled"
    );
    let attempt = super::agent_queued_messages::UrgentDeliveryAttempt::from_inbox_outcome(outcome);
    let receipt = f
        .runtime
        .urgent_agent_message_receipt(&steer, &attempt)
        .expect("receipt builds");
    assert_eq!(
        receipt["status"], "queued",
        "urgent steer behind a submitting start must report queued (unconfirmed), never undelivered: {receipt}"
    );
}
