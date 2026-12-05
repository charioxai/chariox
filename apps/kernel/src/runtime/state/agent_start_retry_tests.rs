//! A wake whose delivery cannot start its agent is retried with backoff, says so, and only
//! after the retry budget names the start error instead of a generic "did not start".
use super::agent_reply_tests::Fixture;
use crate::durable_state::agent_lifecycle::start_failures::START_ATTEMPTS;
use crate::durable_state::agent_lifecycle::{InboxEvent, Operation, Outcome, DELIVERY_TIMEOUT_MS};

impl Fixture {
    /// A due wake for the child, as a finished watched process makes one.
    fn due_wake(&self) -> InboxEvent {
        let Outcome::Event(wake) = self
            .runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Occur(
                crate::durable_state::agent_lifecycle::occurrence(
                    &self.room,
                    &self.child,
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
        wake
    }

    fn sweep_at(&self, now: u64) {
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

    /// The start keeps failing at every retry time until the attempts are spent.
    pub(super) async fn spend_start_attempts(&self, sequence: u64) {
        let store = &self.runtime.owned.durable_state_store;
        while store
            .agent_start_failure(sequence)
            .unwrap()
            .is_some_and(|f| f.attempts < START_ATTEMPTS)
        {
            store.agent_ledger_sql_for_test(&format!(
                "UPDATE agent_inbox_start_failures SET retry_at_ms=1 WHERE sequence={sequence}"
            ));
            self.runtime
                .deliver_agent_inbox(&self.room, &self.child)
                .await
                .unwrap_err();
        }
    }

    fn notices(&self) -> Vec<String> {
        self.runtime
            .owned
            .operational_history_store
            .load_session_history_entries(&self.room, Some(&self.child))
            .unwrap()
            .into_iter()
            .map(|entry| entry.text)
            .collect()
    }
}

/// WS1: the start fails once; the 120 s refusal budget must not give up on it, and the agent's
/// pane says it is retrying, with the attempt, the reason and the next time.
#[tokio::test]
async fn a_wake_whose_start_failed_is_retried_not_failed_after_the_old_window() {
    let f = Fixture::with_child_provider("dev-stub");
    let _moved = f.remove_workspace();
    let wake = f.due_wake();
    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap_err();
    let started = crate::session::unix_epoch_ms();

    f.sweep_at(started + DELIVERY_TIMEOUT_MS + 1_000);

    assert_eq!(
        f.state_of(wake.sequence),
        "pending",
        "the wake keeps retrying"
    );
    assert_eq!(
        f.blocked_delivery_tasks(),
        0,
        "no card while retries remain"
    );
    let said = f.notices().join("\n").to_lowercase();
    assert!(
        said.contains("attempt 1")
            && said.contains("does not exist")
            && said.contains("next retry"),
        "the pane shows the retry with attempt, reason and next time: {said}"
    );
}

/// WS2: the start never succeeds; once the retry budget is spent the delivery ends with the start
/// error named, not the generic "did not start".
#[tokio::test]
async fn a_wake_that_never_starts_ends_naming_the_start_error() {
    let f = Fixture::with_child_provider("dev-stub");
    let _moved = f.remove_workspace();
    let wake = f.due_wake();
    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap_err();
    let started = crate::session::unix_epoch_ms();

    f.spend_start_attempts(wake.sequence).await;
    f.sweep_at(started + 60 * 60_000);

    assert_eq!(f.state_of(wake.sequence), "failed");
    // One closing notice names the error and says there are no more retries.
    let closing = f
        .notices()
        .into_iter()
        .filter(|notice| notice.contains("No more retries"))
        .collect::<Vec<_>>();
    assert_eq!(closing.len(), 1, "one outcome: {closing:?}");
    assert!(
        closing[0].contains("does not exist"),
        "the outcome names the start error: {}",
        closing[0]
    );
}

/// WS1, end to end: the start fails, is not tried again before its time, then succeeds once the
/// cause is gone: the wake is delivered exactly once and no card ever asked the owner.
#[tokio::test]
async fn a_wake_whose_start_failed_is_delivered_once_when_the_cause_is_gone() {
    let f = Fixture::with_child_provider("dev-stub");
    let moved = f.remove_workspace();
    let wake = f.due_wake();
    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap_err();
    std::fs::rename(&moved, f._worktree.path()).unwrap();
    let said_once = f.notices().len();

    // Not before the time the pane named.
    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap();
    assert_eq!(f.state_of(wake.sequence), "pending");
    assert_eq!(
        f.notices().len(),
        said_once,
        "no attempt, so nothing new to say"
    );

    f.runtime
        .owned
        .durable_state_store
        .agent_ledger_sql_for_test(&format!(
            "UPDATE agent_inbox_start_failures SET retry_at_ms=1 WHERE sequence={}",
            wake.sequence
        ));
    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap();

    assert_eq!(f.state_of(wake.sequence), "handled");
    assert_eq!(f.blocked_delivery_tasks(), 0);
    assert!(f
        .runtime
        .owned
        .durable_state_store
        .agent_start_failure(wake.sequence)
        .unwrap()
        .is_none());
    assert_eq!(
        f.child_inbox()
            .iter()
            .filter(|e| e.sequence == wake.sequence)
            .count(),
        1,
        "delivered once"
    );
}

/// Review P1: a reply request whose start fails once is not failed at the first refusal. It is
/// delivered once the cause is gone, and nobody was told it failed.
#[tokio::test]
async fn a_reply_request_survives_a_start_that_fails_once_and_recovers() {
    let f = Fixture::with_child_provider("dev-stub");
    let moved = f.remove_workspace();
    let request = f.request("reply-after-retry");
    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap_err();
    assert_eq!(f.state_of(request.sequence), "pending");
    f.runtime.sweep_agent_lifecycle().await.unwrap();
    assert!(
        f.replies().is_empty(),
        "no failure outcome while attempts remain: {:?}",
        f.replies()
    );
    assert_eq!(f.state_of(request.sequence), "pending");

    std::fs::rename(&moved, f._worktree.path()).unwrap();
    f.runtime
        .owned
        .durable_state_store
        .agent_ledger_sql_for_test(&format!(
            "UPDATE agent_inbox_start_failures SET retry_at_ms=1 WHERE sequence={}",
            request.sequence
        ));
    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap();
    f.runtime.sweep_agent_lifecycle().await.unwrap();

    assert_ne!(f.state_of(request.sequence), "failed");
    assert!(
        f.replies().is_empty(),
        "the request was delivered, so no early failure outcome exists: {:?}",
        f.replies()
    );
    assert_eq!(
        f.child_inbox()
            .iter()
            .filter(|event| event.sequence == request.sequence)
            .count(),
        1,
        "delivered once"
    );
}

/// The other end: when the attempts are spent the request ends once, as failed, and its sender is
/// told once.
#[tokio::test]
async fn a_reply_request_ends_once_when_the_start_attempts_are_spent() {
    let f = Fixture::with_child_provider("dev-stub");
    let _moved = f.remove_workspace();
    let request = f.request("reply-never-starts");
    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap_err();
    assert!(f.replies().is_empty(), "attempts remain");

    f.spend_start_attempts(request.sequence).await;
    f.runtime.sweep_agent_lifecycle().await.unwrap();
    f.sweep_at(crate::session::unix_epoch_ms() + 60 * 60_000);
    f.runtime.sweep_agent_lifecycle().await.unwrap();

    assert_eq!(f.state_of(request.sequence), "expired");
    f.assert_gone(1);
}

/// Review P2: a start that waits on the Vault owner spends no attempt and says nothing more per
/// retry: the open unlock card was announced when it opened.
#[tokio::test]
async fn a_start_waiting_on_the_vault_owner_adds_no_retry_notice() {
    let f = Fixture::with_child_provider("dev-stub");
    let wake = f.due_wake();
    let waiting = crate::error::DaemonError::VaultUnlock {
        code: "vault_locked",
        message: "Vault locked: unlock to start (account work).".into(),
        retryable: true,
    };
    let said = f.notices().len();
    for round in 0..3 {
        f.runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Attempt {
                room: f.room.clone(),
                agent: f.child.clone(),
                sequence: wake.sequence,
                prompt: format!("attempt-{round}"),
                target: None,
                run: None,
                now: crate::session::unix_epoch_ms(),
                work: None,
                through: wake.sequence,
            })
            .unwrap();
        let retried = f
            .runtime
            .record_agent_start_failure(&f.room, &f.child, wake.sequence, &waiting)
            .unwrap();
        assert!(retried, "a start that waits on the owner is tried again");
    }
    assert_eq!(f.notices().len(), said, "no notice per retry");
    let failure = f
        .runtime
        .owned
        .durable_state_store
        .agent_start_failure(wake.sequence)
        .unwrap()
        .expect("the wait is recorded");
    assert_eq!(failure.attempts, 0, "no attempt was spent");
}

impl Fixture {
    /// Row 867: the child starts a watched process in a turn that then ends; the process emits a
    /// `process_output_matched` event. When `admit` is true, the match is admitted (`submitting`)
    /// before the owner cancels the watched process (entering `cancelling`).
    fn cancelled_process_match(&self, admit: bool) -> InboxEvent {
        let store = &self.runtime.owned.durable_state_store;
        let now = crate::session::unix_epoch_ms();
        let Outcome::Task(task) = store
            .agent_lifecycle(Operation::Begin {
                owner: self.owner.clone(),
                room: self.room.clone(),
                agent: self.child.clone(),
                prompt: "watch-turn".into(),
                run: Some("watch-run".into()),
                now,
            })
            .unwrap()
        else {
            panic!("task")
        };
        let watch: crate::durable_state::agent_lifecycle::AgentWake =
            serde_json::from_value(serde_json::json!({
                "id": "watch-proc", "task_id": task.task_id, "room_id": self.room,
                "agent_id": self.child, "registration_id": "completion-watch-proc",
                "kind": "process", "label": "watch-proc", "state": "starting", "created_at_ms": now,
                "verified_at_ms": null, "next_due_ms": null, "interval_ms": null,
                "command": ["sh", "-c", "echo ready; sleep 60"], "match_text": "ready",
                "matched_at_ms": null, "pid": null, "exit_code": null, "fire_count": 0,
                "missed_fires": 0, "last_fired_at_ms": null, "last_sequence": null,
                "last_delivery": null, "last_delivered_at_ms": null,
                "last_acknowledged_at_ms": null, "alerted_sequence": null
            }))
            .unwrap();
        store
            .agent_lifecycle(Operation::CreateWake {
                task: task.task_id.clone(),
                prompt: task.prompt_id.clone(),
                wake: watch,
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::ProcessStarted {
                id: "watch-proc".into(),
                pid: 4242,
                now: now + 1,
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::Settle {
                room: self.room.clone(),
                agent: self.child.clone(),
                prompt: "watch-turn".into(),
                run: "watch-run".into(),
                has_answer: true,
                cancelled: false,
                now: now + 2,
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::ProcessMatched {
                id: "watch-proc".into(),
                line: "ready".into(),
                now: now + 3,
            })
            .unwrap();
        let matched = self
            .child_inbox()
            .into_iter()
            .find(|e| e.kind == "process_output_matched")
            .expect("process matched");
        if admit {
            store
                .agent_lifecycle(Operation::Attempt {
                    room: self.room.clone(),
                    agent: self.child.clone(),
                    sequence: matched.sequence,
                    prompt: format!("agent-event-{}-{}", self.child, matched.sequence),
                    target: None,
                    run: None,
                    now: now + 4,
                    work: None,
                    through: matched.sequence,
                })
                .unwrap();
        }
        store
            .agent_lifecycle(Operation::CancelOwnerWake {
                id: "watch-proc".into(),
                room: self.room.clone(),
                owner: self.owner.clone(),
            })
            .unwrap();
        matched
    }
}

/// Row 867: cancelling a watched process retires its queued `process_output_matched` immediately
/// so inbox delivery starts no turn while the process is still exiting.
#[tokio::test]
async fn cancelling_a_watched_process_retires_its_pending_match_so_delivery_starts_no_turn() {
    let f = Fixture::with_child_provider("dev-stub");
    let matched = f.cancelled_process_match(false);
    let tasks_before = f
        .runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&f.room), Some(&f.child))
        .unwrap()
        .len();
    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap();
    assert_eq!(f.state_of(matched.sequence), "expired");
    let tasks_after = f
        .runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&f.room), Some(&f.child))
        .unwrap()
        .len();
    assert_eq!(
        tasks_after, tasks_before,
        "retired process_output_matched must not start a turn"
    );
}

/// Row 867: an admitted `process_output_matched` whose watch was cancelled expires on start
/// failure without failing a waiting parent or posting a retry notice.
#[tokio::test]
async fn a_refused_start_of_a_retired_process_match_fails_no_one_waiting_on_the_agent() {
    let f = Fixture::with_child_provider("dev-stub");
    let matched = f.cancelled_process_match(true);
    let request = f.request("awaiting-the-child");
    let refused = crate::error::DaemonError::LocalTransport {
        operation: "start_agent",
        message: "the room directory does not exist".into(),
    };
    let retried = f
        .runtime
        .record_agent_start_failure(&f.room, &f.child, matched.sequence, &refused)
        .unwrap();
    assert!(
        retried,
        "a retired process match must not report a terminal start failure for waiting callers"
    );
    assert_eq!(f.state_of(matched.sequence), "expired");
    assert_eq!(f.state_of(request.sequence), "pending");
    assert!(
        f.notices().iter().all(|n| !n.contains("could not start")),
        "a retired process match has no retry to announce: {:?}",
        f.notices()
    );
}

/// Row 867: a busy refusal or restart recovery that retires a cancelled watch's match posts no
/// receipt notice into the pane.
#[tokio::test]
async fn a_busy_refusal_of_a_retired_process_match_says_nothing_in_the_pane() {
    let f = Fixture::with_child_provider("dev-stub");
    let matched = f.cancelled_process_match(true);
    let said = f.notices();
    f.runtime
        .record_agent_delivery_receipt(&f.room, &f.child, matched.sequence, "rejected")
        .unwrap();
    assert_eq!(f.state_of(matched.sequence), "expired");
    assert_eq!(f.notices(), said, "no notice for a retired process match");
}

impl Fixture {
    /// Reads non-tool history entries (notices) for the child.
    fn pane_notices(&self) -> Vec<String> {
        self.runtime
            .owned
            .operational_history_store
            .load_session_history_entries(&self.room, Some(&self.child))
            .unwrap()
            .into_iter()
            .filter(|entry| entry.kind != crate::history::SessionHistoryEntryKind::ProviderTool)
            .map(|entry| entry.text)
            .collect()
    }

    /// Reads the `chariox.wait` transcript rows for the child.
    fn wait_rows(&self) -> Vec<serde_json::Value> {
        self.runtime
            .owned
            .operational_history_store
            .load_session_events(&self.room, Some(&self.child))
            .unwrap()
            .into_iter()
            .filter_map(|event| {
                let entry = event.to_session_history_entry()?;
                (entry.kind == crate::history::SessionHistoryEntryKind::ProviderTool
                    && entry.merge_key.as_deref()?.starts_with("wait:"))
                .then(|| serde_json::from_str(&entry.text).unwrap())
            })
            .collect()
    }

    /// Row 867 P2-1: the child yields a wait on `watch-proc` (writing a `running` wait row),
    /// `watch-proc` matches and wakes the task (closing the wait row as `completed` with
    /// `woken_by: process_output_matched`), and the owner cancels `watch-proc` while the delivery
    /// attempt is still in flight (`submitting`).
    fn waiting_task_with_cancelled_admitted_match(&self) -> (String, InboxEvent) {
        let store = &self.runtime.owned.durable_state_store;
        let now = crate::session::unix_epoch_ms();
        let Outcome::Task(task) = store
            .agent_lifecycle(Operation::Begin {
                owner: self.owner.clone(),
                room: self.room.clone(),
                agent: self.child.clone(),
                prompt: "watch-turn".into(),
                run: Some("watch-run".into()),
                now,
            })
            .unwrap()
        else {
            panic!("task")
        };
        let watch: crate::durable_state::agent_lifecycle::AgentWake =
            serde_json::from_value(serde_json::json!({
                "id": "watch-proc", "task_id": task.task_id, "room_id": self.room,
                "agent_id": self.child, "registration_id": "completion-watch-proc",
                "kind": "process", "label": "watch-proc", "state": "starting", "created_at_ms": now,
                "verified_at_ms": null, "next_due_ms": null, "interval_ms": null,
                "command": ["sh", "-c", "echo ready; sleep 60"], "match_text": "ready",
                "matched_at_ms": null, "pid": null, "exit_code": null, "fire_count": 0,
                "missed_fires": 0, "last_fired_at_ms": null, "last_sequence": null,
                "last_delivery": null, "last_delivered_at_ms": null,
                "last_acknowledged_at_ms": null, "alerted_sequence": null
            }))
            .unwrap();
        store
            .agent_lifecycle(Operation::CreateWake {
                task: task.task_id.clone(),
                prompt: task.prompt_id.clone(),
                wake: watch,
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::ProcessStarted {
                id: "watch-proc".into(),
                pid: 4242,
                now: now + 1,
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::Yield {
                task: task.task_id.clone(),
                prompt: task.prompt_id.clone(),
                registrations: vec!["completion-watch-proc".into()],
                cursor: 0,
                deadline: Some(now + 60_000),
                reason: "waiting for server ready".into(),
                now: now + 2,
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::Settle {
                room: self.room.clone(),
                agent: self.child.clone(),
                prompt: "watch-turn".into(),
                run: "watch-run".into(),
                has_answer: false,
                cancelled: false,
                now: now + 3,
            })
            .unwrap();
        let waiting_task = store.agent_task(&task.task_id).unwrap().unwrap();
        assert_eq!(
            waiting_task.state,
            crate::durable_state::agent_lifecycle::ExecutionState::Waiting
        );
        self.runtime.owned.record_wait_started(&waiting_task);
        let rows = self.wait_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["status"], "running");

        store
            .agent_lifecycle(Operation::ProcessMatched {
                id: "watch-proc".into(),
                line: "ready".into(),
                now: now + 4,
            })
            .unwrap();
        let matched = self
            .child_inbox()
            .into_iter()
            .find(|e| e.kind == "process_output_matched")
            .expect("process matched");
        let waiting_before = self.runtime.owned.waiting_tasks(&self.room, &self.child);
        let Outcome::Event(attempt) = store
            .agent_lifecycle(Operation::Attempt {
                room: self.room.clone(),
                agent: self.child.clone(),
                sequence: matched.sequence,
                prompt: format!("agent-event-{}-{}", self.child, matched.sequence),
                target: None,
                run: None,
                now: now + 5,
                work: None,
                through: matched.sequence,
            })
            .unwrap()
        else {
            panic!("event")
        };
        self.runtime
            .owned
            .record_woken_waits(&waiting_before, &attempt);
        let woken_rows = self.wait_rows();
        assert_eq!(woken_rows.len(), 1);
        assert_eq!(woken_rows[0]["status"], "completed");
        assert_eq!(woken_rows[0]["woken_by"]["kind"], "process_output_matched");

        store
            .agent_lifecycle(Operation::CancelOwnerWake {
                id: "watch-proc".into(),
                room: self.room.clone(),
                owner: self.owner.clone(),
            })
            .unwrap();
        (task.task_id, matched)
    }

    /// Starts a running `watch-proc` left behind by a completed turn and emits one pending
    /// `process_output_matched` event without cancelling yet.
    fn pending_process_match(&self) -> InboxEvent {
        let store = &self.runtime.owned.durable_state_store;
        let now = crate::session::unix_epoch_ms();
        let Outcome::Task(task) = store
            .agent_lifecycle(Operation::Begin {
                owner: self.owner.clone(),
                room: self.room.clone(),
                agent: self.child.clone(),
                prompt: "watch-turn".into(),
                run: Some("watch-run".into()),
                now,
            })
            .unwrap()
        else {
            panic!("task")
        };
        let watch: crate::durable_state::agent_lifecycle::AgentWake =
            serde_json::from_value(serde_json::json!({
                "id": "watch-proc", "task_id": task.task_id, "room_id": self.room,
                "agent_id": self.child, "registration_id": "completion-watch-proc",
                "kind": "process", "label": "watch-proc", "state": "starting", "created_at_ms": now,
                "verified_at_ms": null, "next_due_ms": null, "interval_ms": null,
                "command": ["sh", "-c", "echo ready; sleep 60"], "match_text": "ready",
                "matched_at_ms": null, "pid": null, "exit_code": null, "fire_count": 0,
                "missed_fires": 0, "last_fired_at_ms": null, "last_sequence": null,
                "last_delivery": null, "last_delivered_at_ms": null,
                "last_acknowledged_at_ms": null, "alerted_sequence": null
            }))
            .unwrap();
        store
            .agent_lifecycle(Operation::CreateWake {
                task: task.task_id.clone(),
                prompt: task.prompt_id.clone(),
                wake: watch,
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::ProcessStarted {
                id: "watch-proc".into(),
                pid: 4242,
                now: now + 1,
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::Settle {
                room: self.room.clone(),
                agent: self.child.clone(),
                prompt: "watch-turn".into(),
                run: "watch-run".into(),
                has_answer: true,
                cancelled: false,
                now: now + 2,
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::ProcessMatched {
                id: "watch-proc".into(),
                line: "ready".into(),
                now: now + 3,
            })
            .unwrap();
        self.child_inbox()
            .into_iter()
            .find(|e| e.kind == "process_output_matched")
            .expect("process matched")
    }
}

/// Row 867 review P2-1: refusing (`rejected` / `recovered`) an admitted retired
/// `process_output_matched` reverts the waiting task and must reopen its `chariox.wait` row so
/// it does not stay stuck as `completed`.
#[tokio::test]
async fn a_refused_retired_process_match_reopens_the_reverted_wait_row() {
    for receipt in ["rejected", "recovered"] {
        let f = Fixture::with_child_provider("dev-stub");
        let (task_id, matched) = f.waiting_task_with_cancelled_admitted_match();
        let said = f.pane_notices();

        f.runtime
            .record_agent_delivery_receipt(&f.room, &f.child, matched.sequence, receipt)
            .unwrap();

        assert_eq!(f.state_of(matched.sequence), "expired");
        assert_eq!(
            f.pane_notices(),
            said,
            "no notice for a retired process match"
        );
        let reverted = f
            .runtime
            .owned
            .durable_state_store
            .agent_task(&task_id)
            .unwrap()
            .unwrap();
        assert_eq!(
            reverted.state,
            crate::durable_state::agent_lifecycle::ExecutionState::Waiting
        );
        let rows = f.wait_rows();
        assert_eq!(rows.len(), 1, "{receipt}: {rows:?}");
        assert_eq!(
            rows[0]["status"], "running",
            "{receipt}: reverted wait row must reopen to running: {}",
            rows[0]
        );
        assert!(
            rows[0]["finished_at_ms"].is_null(),
            "{receipt}: {}",
            rows[0]
        );
        assert!(rows[0].get("woken_by").is_none(), "{receipt}: {}", rows[0]);

        // Reopened row accepts a later close (e.g. subsequent wake or wait cancellation).
        f.runtime.owned.record_wait_cancelled(&reverted);
        let closed = f.wait_rows();
        assert_eq!(closed[0]["status"], "completed", "{receipt}: {}", closed[0]);
        assert_eq!(
            closed[0]["woken_by"]["kind"], "cancelled",
            "{receipt}: {}",
            closed[0]
        );
    }
}

/// Row 867 review P2-1: a start failure of an admitted retired `process_output_matched` reverts
/// the waiting task and must reopen its `chariox.wait` row without posting a retry notice.
#[tokio::test]
async fn a_start_failure_of_a_retired_process_match_reopens_the_reverted_wait_row() {
    let f = Fixture::with_child_provider("dev-stub");
    let (task_id, matched) = f.waiting_task_with_cancelled_admitted_match();
    let refused = crate::error::DaemonError::LocalTransport {
        operation: "start_agent",
        message: "the room directory does not exist".into(),
    };

    let retried = f
        .runtime
        .record_agent_start_failure(&f.room, &f.child, matched.sequence, &refused)
        .unwrap();

    assert!(retried, "retired process match fails no one");
    assert_eq!(f.state_of(matched.sequence), "expired");
    assert!(
        f.notices().iter().all(|n| !n.contains("could not start")),
        "no retry notice for a retired process match: {:?}",
        f.notices()
    );
    let reverted = f
        .runtime
        .owned
        .durable_state_store
        .agent_task(&task_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        reverted.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Waiting
    );
    let rows = f.wait_rows();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        rows[0]["status"], "running",
        "reverted wait row must reopen to running: {}",
        rows[0]
    );
    assert!(rows[0]["finished_at_ms"].is_null(), "{}", rows[0]);
    assert!(rows[0].get("woken_by").is_none(), "{}", rows[0]);

    f.runtime.owned.record_wait_cancelled(&reverted);
    let closed = f.wait_rows();
    assert_eq!(closed[0]["status"], "completed", "{}", closed[0]);
    assert_eq!(closed[0]["woken_by"]["kind"], "cancelled", "{}", closed[0]);
}

/// Row 867 review P2-2: when a mixed batch led by a retired `process_output_matched` fails to
/// start, the non-retired sibling still returns to `pending` and its retry notice must not be
/// suppressed.
#[tokio::test]
async fn a_mixed_batch_led_by_a_retired_process_match_keeps_sibling_retry_notice() {
    let f = Fixture::with_child_provider("dev-stub");
    let store = &f.runtime.owned.durable_state_store;
    let matched = f.pending_process_match();
    let sibling = f.message("batched-note", false, false);
    let now = crate::session::unix_epoch_ms();
    store
        .agent_lifecycle(Operation::Attempt {
            room: f.room.clone(),
            agent: f.child.clone(),
            sequence: matched.sequence,
            prompt: format!("agent-event-{}-{}", f.child, matched.sequence),
            target: None,
            run: None,
            now: now + 4,
            work: None,
            through: sibling.sequence,
        })
        .unwrap();
    assert_eq!(f.state_of(matched.sequence), "submitting");
    assert_eq!(f.state_of(sibling.sequence), "submitting");

    // Cancel the watched process while the mixed batch is in flight.
    store
        .agent_lifecycle(Operation::CancelOwnerWake {
            id: "watch-proc".into(),
            room: f.room.clone(),
            owner: f.owner.clone(),
        })
        .unwrap();

    let refused = crate::error::DaemonError::LocalTransport {
        operation: "start_agent",
        message: "the room directory does not exist".into(),
    };
    let retried = f
        .runtime
        .record_agent_start_failure(&f.room, &f.child, matched.sequence, &refused)
        .unwrap();

    assert!(retried, "sibling still has start attempts remaining");
    assert_eq!(f.state_of(matched.sequence), "expired");
    assert_eq!(f.state_of(sibling.sequence), "pending");
    assert!(store
        .agent_start_failure(matched.sequence)
        .unwrap()
        .is_none());
    assert_eq!(
        store
            .agent_start_failure(sibling.sequence)
            .unwrap()
            .expect("sibling start failure recorded")
            .attempts,
        1
    );
    let said = f.notices().join("\n").to_lowercase();
    assert!(
        said.contains("attempt 1")
            && said.contains("does not exist")
            && said.contains("next retry"),
        "pending sibling must keep its pane retry notice: {said}"
    );
}

/// Row 867 review P2-2: when a mixed batch led by a retired `process_output_matched` fails to
/// start and a non-retired sibling exhausts `START_ATTEMPTS`, `record_agent_start_failure` must
/// return `false` (allowing `settle_failed_delegate_start`) and announce "No more retries."
#[tokio::test]
async fn a_mixed_batch_led_by_a_retired_process_match_reports_sibling_budget_exhaustion() {
    let f = Fixture::with_child_provider("dev-stub");
    let store = &f.runtime.owned.durable_state_store;
    let matched = f.pending_process_match();
    let sibling = f.message("exhausted-sibling", false, false);
    let refused = crate::error::DaemonError::LocalTransport {
        operation: "start_agent",
        message: "the room directory does not exist".into(),
    };
    let mut now = crate::session::unix_epoch_ms();
    // Spend START_ATTEMPTS - 1 attempts on the mixed batch while the watched process is still live.
    for round in 1..START_ATTEMPTS {
        now += 1_000;
        store
            .agent_lifecycle(Operation::Attempt {
                room: f.room.clone(),
                agent: f.child.clone(),
                sequence: matched.sequence,
                prompt: format!("agent-event-{}-{}-{round}", f.child, matched.sequence),
                target: None,
                run: None,
                now,
                work: None,
                through: sibling.sequence,
            })
            .unwrap();
        let retried = f
            .runtime
            .record_agent_start_failure(&f.room, &f.child, matched.sequence, &refused)
            .unwrap();
        assert!(retried, "attempt {round} still retries");
    }

    // Admit the final (START_ATTEMPTS-th) mixed batch, then cancel the watched process in flight.
    now += 1_000;
    store
        .agent_lifecycle(Operation::Attempt {
            room: f.room.clone(),
            agent: f.child.clone(),
            sequence: matched.sequence,
            prompt: format!("agent-event-{}-{}-final", f.child, matched.sequence),
            target: None,
            run: None,
            now,
            work: None,
            through: sibling.sequence,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::CancelOwnerWake {
            id: "watch-proc".into(),
            room: f.room.clone(),
            owner: f.owner.clone(),
        })
        .unwrap();

    let retried = f
        .runtime
        .record_agent_start_failure(&f.room, &f.child, matched.sequence, &refused)
        .unwrap();

    assert!(
        !retried,
        "exhausted pending sibling must report retried=false so delegate failure settles"
    );
    assert_eq!(f.state_of(matched.sequence), "expired");
    assert_eq!(f.state_of(sibling.sequence), "pending");
    assert_eq!(
        store
            .agent_start_failure(sibling.sequence)
            .unwrap()
            .expect("sibling failure")
            .attempts,
        START_ATTEMPTS
    );
    assert!(
        f.notices().iter().any(|n| n.contains("No more retries.")),
        "exhausted sibling must post closing notice: {:?}",
        f.notices()
    );
}


impl Fixture {
    /// Row 619: the child armed a check-in every minute in a turn that then ended. The fire is
    /// admitted to a turn, and the person cancels the schedule before that turn starts. Returns
    /// the admitted fire.
    fn admitted_fire_of_a_cancelled_schedule(&self) -> InboxEvent {
        let store = &self.runtime.owned.durable_state_store;
        let now = crate::session::unix_epoch_ms();
        let Outcome::Task(task) = store
            .agent_lifecycle(Operation::Begin {
                owner: self.owner.clone(),
                room: self.room.clone(),
                agent: self.child.clone(),
                prompt: "heartbeat-turn".into(),
                run: Some("heartbeat-run".into()),
                now,
            })
            .unwrap()
        else {
            panic!("task")
        };
        let timer: crate::durable_state::agent_lifecycle::AgentWake =
            serde_json::from_value(serde_json::json!({
                "id": "heartbeat", "task_id": task.task_id, "room_id": self.room,
                "agent_id": self.child, "registration_id": "completion-heartbeat",
                "kind": "timer", "label": "heartbeat", "state": "scheduled", "created_at_ms": now,
                "verified_at_ms": null, "next_due_ms": now + 60_000, "interval_ms": 60_000,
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
            .agent_lifecycle(Operation::Settle {
                room: self.room.clone(),
                agent: self.child.clone(),
                prompt: "heartbeat-turn".into(),
                run: "heartbeat-run".into(),
                has_answer: true,
                cancelled: false,
                now: now + 1,
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::FireWakes { now: now + 60_000 })
            .unwrap();
        let fire = self
            .child_inbox()
            .into_iter()
            .find(|e| e.kind == "timer_fired")
            .expect("the schedule fired");
        store
            .agent_lifecycle(Operation::Attempt {
                room: self.room.clone(),
                agent: self.child.clone(),
                sequence: fire.sequence,
                prompt: format!("agent-event-{}-{}", self.child, fire.sequence),
                target: None,
                run: None,
                now: now + 60_001,
                work: None,
                through: fire.sequence,
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::CancelOwnerWake {
                id: "heartbeat".into(),
                room: self.room.clone(),
                owner: self.owner.clone(),
            })
            .unwrap();
        fire
    }
}

/// Review P1 of #1889 (round 4): the person cancelled the child's schedule while its fire was
/// admitted, and the child's start then failed. The fire is retired, and nothing failed for the
/// parent waiting on the child: the child is still there for the parent's request.
#[tokio::test]
async fn a_refused_start_of_a_retired_fire_fails_no_one_waiting_on_the_agent() {
    let f = Fixture::with_child_provider("dev-stub");
    let fire = f.admitted_fire_of_a_cancelled_schedule();
    let request = f.message("awaiting-the-child", false, true);
    let refused = crate::error::DaemonError::LocalTransport {
        operation: "start_agent",
        message: "the room directory does not exist".into(),
    };
    f.runtime
        .record_refused_inbox_start(&f.room, &f.child, fire.sequence, &refused)
        .unwrap();
    assert_eq!(f.state_of(fire.sequence), "expired");
    assert!(
        f.replies().is_empty(),
        "the parent is not told the child is gone: {:?}",
        f.replies()
    );
    assert_eq!(f.state_of(request.sequence), "pending");
    let parent = f
        .runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&f.room), Some(&f.parent))
        .unwrap();
    assert!(
        parent[0].obligations.iter().all(|o| o.status != "failed"),
        "the parent's request stays open: {:?}",
        parent[0].obligations
    );
    assert!(
        f.notices().iter().all(|n| !n.contains("could not start")),
        "a retired fire has no retry to announce: {:?}",
        f.notices()
    );
}

/// A busy refusal that retires a cancelled schedule's fire is the end of that fire, not a
/// delivery the person has to reconcile: the pane gets no receipt notice for it.
#[tokio::test]
async fn a_busy_refusal_of_a_retired_fire_says_nothing_in_the_pane() {
    let f = Fixture::with_child_provider("dev-stub");
    let fire = f.admitted_fire_of_a_cancelled_schedule();
    let said = f.notices();
    f.runtime
        .record_agent_delivery_receipt(&f.room, &f.child, fire.sequence, "rejected")
        .unwrap();
    assert_eq!(f.state_of(fire.sequence), "expired");
    assert_eq!(f.notices(), said, "no notice for a retired fire");
}
