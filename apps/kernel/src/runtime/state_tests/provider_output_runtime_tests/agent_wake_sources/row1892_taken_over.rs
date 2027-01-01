//! Row 1892: a newer wait takes over what an earlier task waited for, and the earlier task ends
//! while its command runs. The parent hears that the command goes on and which task waits for it,
//! and the end of that task tells it that the earlier one is over too.
use super::watch_open::child_fixture;
use super::*;
use crate::durable_state::agent_lifecycle::InboxEvent;

/// A watched command of `task`, which its agent called `label`.
fn start_command(f: &Fixture, task: &AgentTaskExecution, id: &str, label: &str) -> String {
    let mut wake = f.wake(task, id);
    wake.kind = "process".into();
    wake.label = label.into();
    f.store()
        .agent_lifecycle(Operation::ArmWake {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            wake: Box::new(wake.clone()),
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::ProcessStarted {
            id: id.into(),
            pid: 42,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    wake.registration_id
}

/// The turn of `task` ends waiting on `registration`.
fn end_turn_waiting(f: &Fixture, task: &AgentTaskExecution, registration: &str) {
    f.wait_on(task, registration);
    let owned = &f.runtime.owned;
    let session = owned.session_store.get_session(&f.room).unwrap();
    // `begin` records a turn's task only: such a turn has no prompt to complete.
    if owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &f.agent)
        .is_some_and(|prompt| prompt.id() == task.prompt_id)
    {
        owned
            .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
            .unwrap();
    }
}

/// The command ends, and its end is not delivered yet. Without an exit code the kernel lost it, as
/// after a restart.
fn exit_undelivered(f: &Fixture, id: &str, exit_code: Option<i32>) {
    exit_with_output(f, id, exit_code, String::new());
}

fn exit_with_output(f: &Fixture, id: &str, exit_code: Option<i32>, tail: String) {
    f.store()
        .agent_lifecycle(Operation::ProcessExited {
            id: id.into(),
            exit_code,
            tail,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
}

async fn exit_command(f: &Fixture, id: &str) {
    exit_undelivered(f, id, Some(0));
    f.runtime
        .deliver_agent_inbox(&f.room, &f.agent)
        .await
        .unwrap();
}

/// The command ends, and the turn that this starts reads and handles it.
async fn end_command(f: &Fixture, id: &str, waiting: &AgentTaskExecution) -> AgentTaskExecution {
    exit_command(f, id).await;
    let turn = f.next_turn_of(waiting).await;
    f.handle_inbox();
    turn
}

async fn told_about(f: &Fixture, task: &AgentTaskExecution) -> serde_json::Value {
    f.runtime.sweep_agent_lifecycle().await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let told: Vec<_> = f
                .child_finished()
                .into_iter()
                .filter(|event| event.payload["child_task_id"] == task.task_id.as_str())
                .collect();
            assert!(told.len() < 2, "one end for each task: {told:?}");
            if let Some(event) = told.into_iter().next() {
                return event.payload;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the parent hears the task's end")
}

/// The measured case: a command of 40 s in the first task, one of 6 s in the second.
#[tokio::test]
async fn row1892_the_parent_hears_what_goes_on_in_which_task_and_its_real_end() {
    let f = child_fixture("row1892-taken-over").await;
    // The end of a last wait is told by the kernel's publisher, which always runs.
    let publisher = {
        let runtime = f.runtime.clone();
        tokio::spawn(async move { runtime.run_finished_task_publisher().await })
    };
    let first = f.begin(&f.prompt_id);
    let long = start_command(&f, &first, "long", "build of 40 s");
    end_turn_waiting(&f, &first, &long);
    let second = f.begin("turn-second");
    let short = start_command(&f, &second, "short", "check of 6 s");
    end_turn_waiting(&f, &second, &short);
    assert_eq!(f.task(&first.task_id).state, ExecutionState::Done);

    let told = told_about(&f, &first).await;
    assert_eq!(told["success"], true, "{told}");
    assert_eq!(
        told["background_work_still_running"],
        serde_json::json!(["build of 40 s"]),
        "only the command of this task: {told}"
    );
    assert_eq!(told["continues_in_task"], second.task_id.as_str(), "{told}");
    assert!(
        told["note"].as_str().is_some_and(
            |note| note.contains("Replaced by a newer wait") && note.contains("nothing to do")
        ),
        "{told}"
    );
    assert_eq!(told["other_tasks_unfinished"], true, "{told}");
    assert!(told.get("ends_earlier_tasks").is_none(), "{told}");

    // The short command ends; its turn waits on for the long one.
    let next = end_command(&f, "short", &second).await;
    end_turn_waiting(&f, &next, &long);
    f.runtime.sweep_agent_lifecycle().await.unwrap();
    assert_eq!(f.child_finished().len(), 1, "the long command still runs");

    let last = end_command(&f, "long", &next).await;
    f.end_turn(&last.prompt_id).await;
    let told = told_about(&f, &second).await;
    assert_eq!(
        told["ends_earlier_tasks"],
        serde_json::json!([first.task_id]),
        "the real end names the task the parent asked for: {told}"
    );
    assert!(
        told.get("background_work_still_running").is_none(),
        "{told}"
    );
    assert!(told.get("continues_in_task").is_none(), "{told}");
    assert_eq!(told["other_tasks_unfinished"], false, "{told}");
    publisher.abort();
}

/// The newer task handles its own short command and ends without waiting again for the long one it
/// took over. The long one's end starts a turn of its own: that turn's end names the first task.
#[tokio::test]
async fn row1892_the_real_end_is_told_when_the_newer_task_ends_first() {
    let f = child_fixture("row1892-newer-ends-first").await;
    let publisher = {
        let runtime = f.runtime.clone();
        tokio::spawn(async move { runtime.run_finished_task_publisher().await })
    };
    let first = f.begin(&f.prompt_id);
    let long = start_command(&f, &first, "long", "build of 40 s");
    end_turn_waiting(&f, &first, &long);
    let second = f.begin("turn-second");
    let short = start_command(&f, &second, "short", "check of 6 s");
    end_turn_waiting(&f, &second, &short);
    let told = told_about(&f, &first).await;
    assert!(
        told["note"]
            .as_str()
            .is_some_and(|note| note.contains("a later finish notice of this agent")),
        "it promises no particular task: {told}"
    );

    let next = end_command(&f, "short", &second).await;
    f.end_turn(&next.prompt_id).await;
    let told = told_about(&f, &second).await;
    assert_eq!(
        told["background_work_still_running"],
        serde_json::json!(["build of 40 s"]),
        "{told}"
    );
    assert!(told.get("ends_earlier_tasks").is_none(), "{told}");

    exit_command(&f, "long").await;
    let last = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let woken = f
                .store()
                .agent_inbox(&f.room, &f.agent, 0)
                .unwrap()
                .into_iter()
                .find(|event| event.occurrence_id.contains("long"));
            // A wake that quotes the whole end settles it as it is delivered.
            let taken = woken.filter(|event| ["accepted", "handled"].contains(&&*event.state));
            if let Some(turn) = taken.and_then(|event| event.prompt_id) {
                return turn;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        let inbox = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
        panic!("the long command's end starts a turn: {inbox:#?}")
    });
    f.handle_inbox();
    let last = f.end_turn(&last).await;
    assert_ne!(last.task_id, second.task_id);
    let told = told_about(&f, &last).await;
    assert_eq!(
        told["ends_earlier_tasks"],
        serde_json::json!([first.task_id]),
        "{told}"
    );
    publisher.abort();
}

/// The newer task ended first, and the agent already works on a third one when the long command
/// ends. That turn takes the end from the inbox and handles it, so no turn starts for it: the third
/// task's notice names the first one, also when it waits once more before it ends.
#[tokio::test]
async fn row1892_the_real_end_is_told_by_the_turn_that_handles_it() {
    for waits_again in [false, true] {
        let f = child_fixture(&format!("row1892-handled-{waits_again}")).await;
        let publisher = {
            let runtime = f.runtime.clone();
            tokio::spawn(async move { runtime.run_finished_task_publisher().await })
        };
        let first = f.begin(&f.prompt_id);
        let long = start_command(&f, &first, "long", "build of 40 s");
        end_turn_waiting(&f, &first, &long);
        let second = f.begin("turn-second");
        let short = start_command(&f, &second, "short", "check of 6 s");
        end_turn_waiting(&f, &second, &short);
        told_about(&f, &first).await;
        let next = end_command(&f, "short", &second).await;
        f.end_turn(&next.prompt_id).await;
        let told = told_about(&f, &second).await;
        assert!(told.get("ends_earlier_tasks").is_none(), "{told}");

        let third = f.begin("turn-third");
        f.store()
            .agent_lifecycle(Operation::ProcessExited {
                id: "long".into(),
                exit_code: Some(0),
                tail: String::new(),
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
        let end = f
            .store()
            .agent_inbox(&f.room, &f.agent, 0)
            .unwrap()
            .into_iter()
            .find(|event| event.occurrence_id.contains("long"))
            .expect("the long command's end is in the inbox");
        assert_eq!(
            (end.state.as_str(), &end.payload["after_turn"]),
            ("pending", &serde_json::json!(true)),
            "it waits for a turn of its own"
        );
        f.store()
            .agent_lifecycle(Operation::Ack {
                room: f.room.clone(),
                agent: f.agent.clone(),
                sequence: end.sequence,
                handled: true,
                now: crate::session::unix_epoch_ms(),
                reader: Some(InboxReader {
                    task: third.task_id.clone(),
                    prompt: third.prompt_id.clone(),
                }),
            })
            .unwrap();
        let last = if waits_again {
            let more = start_command(&f, &third, "more", "one more check");
            end_turn_waiting(&f, &third, &more);
            end_command(&f, "more", &third).await
        } else {
            third.clone()
        };
        f.end_turn(&last.prompt_id).await;
        let told = told_about(&f, &third).await;
        assert_eq!(
            told["ends_earlier_tasks"],
            serde_json::json!([first.task_id]),
            "waits again: {waits_again}, {told}"
        );
        publisher.abort();
    }
}

/// The first task's long command goes on in a second task, which ends before it: the state in which
/// a turn that gets the long command's end tells the first task's end.
async fn long_command_outlives_both(f: &Fixture) -> AgentTaskExecution {
    let first = f.begin(&f.prompt_id);
    let long = start_command(f, &first, "long", "build of 40 s");
    end_turn_waiting(f, &first, &long);
    let second = f.begin("turn-second");
    let short = start_command(f, &second, "short", "check of 6 s");
    end_turn_waiting(f, &second, &short);
    told_about(f, &first).await;
    let next = end_command(f, "short", &second).await;
    f.end_turn(&next.prompt_id).await;
    let told = told_about(f, &second).await;
    assert!(told.get("ends_earlier_tasks").is_none(), "{told}");
    first
}

fn end_of_long(f: &Fixture) -> InboxEvent {
    f.store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .into_iter()
        .find(|event| event.occurrence_id.contains("long"))
        .expect("the long command's end is in the inbox")
}

/// The turn the long command's end starts has begun.
async fn turn_of_the_end(f: &Fixture) -> String {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let end = end_of_long(f);
            if let ("accepted" | "handled", Some(turn)) = (end.state.as_str(), end.prompt_id) {
                return turn;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the long command's end starts a turn")
}

fn publisher(f: &Fixture) -> tokio::task::JoinHandle<()> {
    let runtime = f.runtime.clone();
    tokio::spawn(async move { runtime.run_finished_task_publisher().await })
}

/// The kernel loses the long command, so its end stays open in the inbox after the turn that got it
/// ended and told of the first task. Later turns that look at it or handle it do not tell it again.
#[tokio::test]
async fn row1892_an_end_left_open_is_told_only_by_the_turn_that_got_it() {
    let f = child_fixture("row1892-left-open").await;
    let publisher = publisher(&f);
    let first = long_command_outlives_both(&f).await;
    exit_undelivered(&f, "long", None);
    f.runtime
        .deliver_agent_inbox(&f.room, &f.agent)
        .await
        .unwrap();
    let turn = turn_of_the_end(&f).await;
    let got_it = f.end_turn(&turn).await;
    let told = told_about(&f, &got_it).await;
    assert_eq!(
        told["ends_earlier_tasks"],
        serde_json::json!([first.task_id]),
        "{told}"
    );

    for (turn, handles) in [("turn-looks", false), ("turn-handles", true)] {
        let end = end_of_long(&f);
        assert_eq!(end.state, "accepted", "a lost command waits to be handled");
        let later = f.begin(turn);
        let reader = Some(InboxReader {
            task: later.task_id.clone(),
            prompt: later.prompt_id.clone(),
        });
        let (room, agent) = (f.room.clone(), f.agent.clone());
        f.store()
            .agent_lifecycle(if handles {
                Operation::Ack {
                    room,
                    agent,
                    sequence: end.sequence,
                    handled: true,
                    now: crate::session::unix_epoch_ms(),
                    reader,
                }
            } else {
                Operation::MarkShown {
                    room,
                    agent,
                    sequences: vec![end.sequence],
                    reader,
                }
            })
            .unwrap();
        f.end_turn(&later.prompt_id).await;
        let told = told_about(&f, &later).await;
        assert!(
            told.get("ends_earlier_tasks").is_none(),
            "{turn} tells the end a second time: {told}"
        );
    }
    publisher.abort();
}

/// The wake with the long command's end goes to a running turn that refuses it. That turn never got
/// the end and does not tell it; the turn that gets it afterwards does.
#[tokio::test]
async fn row1892_a_turn_that_refused_the_wake_does_not_tell_the_end() {
    let f = child_fixture("row1892-refused-wake").await;
    let publisher = publisher(&f);
    let first = long_command_outlives_both(&f).await;
    let busy = f.begin("turn-busy");
    exit_undelivered(&f, "long", Some(0));
    let end = end_of_long(&f);
    let (room, agent) = (f.room.clone(), f.agent.clone());
    for step in [
        Operation::Attempt {
            room: room.clone(),
            agent: agent.clone(),
            sequence: end.sequence,
            prompt: "wake-refused".into(),
            target: Some(busy.prompt_id.clone()),
            run: Some(f.run.clone()),
            now: crate::session::unix_epoch_ms(),
            work: None,
            through: end.sequence,
        },
        Operation::MarkShown {
            room: room.clone(),
            agent: agent.clone(),
            sequences: vec![end.sequence],
            reader: None,
        },
        Operation::Receipt {
            room,
            agent,
            sequence: end.sequence,
            state: "rejected".into(),
            now: crate::session::unix_epoch_ms(),
        },
    ] {
        f.store().agent_lifecycle(step).unwrap();
    }
    assert_eq!(end_of_long(&f).state, "pending");
    f.end_turn(&busy.prompt_id).await;
    let told = told_about(&f, &busy).await;
    assert!(
        told.get("ends_earlier_tasks").is_none(),
        "the refusing turn tells an end it never got: {told}"
    );

    f.runtime
        .deliver_agent_inbox(&f.room, &f.agent)
        .await
        .unwrap();
    let turn = turn_of_the_end(&f).await;
    f.handle_inbox();
    let got_it = f.end_turn(&turn).await;
    let told = told_about(&f, &got_it).await;
    assert_eq!(
        told["ends_earlier_tasks"],
        serde_json::json!([first.task_id]),
        "{told}"
    );
    publisher.abort();
}

/// `woken` is the turn of `third` that got the long command's end without its text. It waits for one
/// more command before it looks at its inbox, and ends in the turn after that: it tells the end.
async fn told_after_one_more_wait(
    f: &Fixture,
    first: &AgentTaskExecution,
    third: &AgentTaskExecution,
    woken: &AgentTaskExecution,
) {
    assert_eq!(woken.task_id, third.task_id);
    let end = end_of_long(f);
    assert_eq!(
        (end.state.as_str(), &end.prompt_id, &end.target_prompt_id),
        ("accepted", &Some(woken.prompt_id.clone()), &None),
        "the turn got the end and has not read it"
    );
    let more = start_command(f, woken, "more", "one more check");
    end_turn_waiting(f, woken, &more);
    let last = end_command(f, "more", woken).await;
    assert_ne!(last.prompt_id, woken.prompt_id);
    f.end_turn(&last.prompt_id).await;
    let told = told_about(f, third).await;
    assert_eq!(
        told["ends_earlier_tasks"],
        serde_json::json!([first.task_id]),
        "{told}"
    );
}

/// Several commands printed more than one wake quotes, the long one last: the turn gets its end
/// without the text, together with the end of its task's own command.
#[tokio::test]
async fn row1892_an_end_too_long_for_its_wake_is_told_after_another_wait() {
    let f = child_fixture("row1892-long-output").await;
    let publisher = publisher(&f);
    let first = long_command_outlives_both(&f).await;
    let printers = ["printer-1", "printer-2", "printer-3"];
    let other = f.begin("turn-other");
    for id in printers {
        start_command(&f, &other, id, "a command that prints much");
    }
    f.end_turn(&other.prompt_id).await;
    let third = f.begin("turn-third");
    let own = start_command(&f, &third, "own", "own check");
    end_turn_waiting(&f, &third, &own);
    exit_undelivered(&f, "own", Some(0));
    for id in printers.into_iter().chain(["long"]) {
        exit_with_output(&f, id, Some(0), "a line of the output\n".repeat(320));
    }
    f.runtime
        .deliver_agent_inbox(&f.room, &f.agent)
        .await
        .unwrap();
    let woken = f.next_turn_of(&third).await;
    told_after_one_more_wait(&f, &first, &third, &woken).await;
    publisher.abort();
}

/// A queued notification takes the waiting ends along when its prompt starts. Such a batch shows
/// the agent no event's text either.
#[tokio::test]
async fn row1892_an_end_in_a_promoted_batch_is_told_after_another_wait() {
    let f = child_fixture("row1892-promoted-batch").await;
    let publisher = publisher(&f);
    let first = long_command_outlives_both(&f).await;
    let third = f.begin("turn-third");
    let own = start_command(&f, &third, "own", "own check");
    end_turn_waiting(&f, &third, &own);
    exit_undelivered(&f, "own", Some(0));
    exit_undelivered(&f, "long", Some(0));
    let ends: Vec<u64> = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .into_iter()
        .filter(|event| event.state == "pending")
        .map(|event| event.sequence)
        .collect();
    assert_eq!(ends.len(), 2);
    let mut session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let notification = crate::session::PromptQueueItem::new(
        "turn-notification",
        "client-watch-open",
        &f.agent,
        "a notification",
        crate::session::PromptStatus::Running,
    )
    .with_agent_trigger("a-watch")
    .with_inbox_wakes(ends.clone());
    session.mirror_agent_prompt_state(&f.agent, Some(notification), Default::default());
    let promoted = crate::durable_prompt_state::DurablePromptStateEventPayload::capture(
        &session,
        &f.agent,
        &crate::runtime::prompt_state::PromptStateOwner::default(),
    );
    f.store()
        .append_event(
            crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND,
            Some(f.room.clone()),
            serde_json::to_value(promoted).unwrap(),
        )
        .unwrap();
    let woken = f.begin("turn-notification");
    let end = end_of_long(&f);
    assert_eq!(
        (end.state.as_str(), end.prompt_id.as_deref()),
        ("submitting", Some("turn-notification")),
        "the batch took the end along"
    );
    f.store()
        .agent_lifecycle(Operation::BindSubmission {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequence: ends[0],
            prompt: woken.prompt_id.clone(),
            target: None,
            run: f.run.clone(),
            submit_epoch: 1,
            now: crate::session::unix_epoch_ms(),
            before_send: true,
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::Receipt {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequence: ends[0],
            state: "accepted".into(),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    told_after_one_more_wait(&f, &first, &third, &woken).await;
    publisher.abort();
}

/// The first task ended by itself with two commands left running, and its parent heard so. A later
/// turn that waits for both is not told as the one that ended it, whichever command it names first.
#[tokio::test]
async fn row1892_a_task_that_ended_with_work_left_running_keeps_its_own_end() {
    let f = child_fixture("row1892-kept-end").await;
    let first = f.begin(&f.prompt_id);
    let left = [("one", "first build"), ("two", "second build")]
        .map(|(id, label)| start_command(&f, &first, id, label));
    f.end_turn(&first.prompt_id).await;
    let second = f.begin("turn-second");
    let now = crate::session::unix_epoch_ms();
    f.store()
        .agent_lifecycle(Operation::Yield {
            task: second.task_id.clone(),
            prompt: second.prompt_id.clone(),
            registrations: left.to_vec(),
            cursor: 0,
            deadline: Some(now + 60_000),
            reason: "Wait for both builds".into(),
            now,
        })
        .unwrap();
    for registration in f.store().agent_registrations(&second.task_id).unwrap() {
        assert!(registration.live && left.contains(&registration.id));
    }
    assert!(
        f.store()
            .agent_wait_takeover(&first.task_id)
            .unwrap()
            .is_none(),
        "neither command is recorded as taken over"
    );
}

/// A task that nothing took over is told as before.
#[tokio::test]
async fn row1892_a_task_that_ended_by_itself_names_no_other_task() {
    let f = child_fixture("row1892-own-end").await;
    let only = f.begin(&f.prompt_id);
    let build = start_command(&f, &only, "own", "own build");
    end_turn_waiting(&f, &only, &build);
    let last = end_command(&f, "own", &only).await;
    f.end_turn(&last.prompt_id).await;
    let told = told_about(&f, &only).await;
    for field in [
        "continues_in_task",
        "note",
        "ends_earlier_tasks",
        "background_work_still_running",
    ] {
        assert!(told.get(field).is_none(), "{field}: {told}");
    }
}

/// The parent's own task gave the child the first task and ended. The sweep reads that delegation
/// while the child is in the turn that took the first task's command over: it must not record the
/// first task's end before the parent is told of it.
#[tokio::test]
async fn row1892_a_sweep_during_the_newer_turn_does_not_swallow_the_first_notice() {
    let f = child_fixture("row1892-sweep-first").await;
    let publisher = {
        let runtime = f.runtime.clone();
        tokio::spawn(async move { runtime.run_finished_task_publisher().await })
    };
    let first = f.begin(&f.prompt_id);
    let parent = f.parent.as_ref().unwrap();
    let now = crate::session::unix_epoch_ms();
    let delegated = "parent-turn";
    for step in [
        Operation::Begin {
            owner: "local".into(),
            room: f.room.clone(),
            agent: parent.clone(),
            prompt: delegated.into(),
            run: None,
            now,
        },
        Operation::RegisterObligation {
            owner: "local".into(),
            room: f.room.clone(),
            agent: parent.clone(),
            prompt: delegated.into(),
            run: None,
            id: "delegate".into(),
            kind: "delegate".into(),
            resource: Some(f.agent.clone()),
            now,
        },
        Operation::DispatchReceipt {
            id: "delegate".into(),
            accepted: true,
            resource: Some(f.agent.clone()),
        },
        Operation::BindDelegate {
            parent_task: delegated.into(),
            child_task: first.task_id.clone(),
        },
        Operation::Settle {
            room: f.room.clone(),
            agent: parent.clone(),
            prompt: delegated.into(),
            run: String::new(),
            has_answer: true,
            cancelled: false,
            now,
        },
    ] {
        f.store().agent_lifecycle(step).unwrap();
    }
    let delegation = || {
        let task = f.store().agent_task(delegated).unwrap().unwrap();
        task.obligations[0].status.clone()
    };
    assert_eq!(delegation(), "open");

    // The child's provider turn stays open: it stands for the newer turn, still running.
    let long = start_command(&f, &first, "long", "build of 40 s");
    f.wait_on(&first, &long);
    let second = f.begin("turn-second");
    f.wait_on(&second, &long);
    assert_eq!(f.task(&first.task_id).state, ExecutionState::Done);
    f.runtime.sweep_agent_lifecycle().await.unwrap();
    assert!(f.child_finished().is_empty(), "the newer turn still runs");
    assert_eq!(delegation(), "open");

    f.runtime
        .owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    let told = told_about(&f, &first).await;
    assert_eq!(told["continues_in_task"], second.task_id.as_str(), "{told}");
    assert_eq!(delegation(), "satisfied");
    publisher.abort();
}

/// A spawned task can finish its turn while a watched process is still running.
/// The turn is visible, but only the final result should start the leader.
#[tokio::test]
async fn spawned_background_work_wakes_the_leader_once_at_settlement() {
    let f = child_fixture("spawned-background-result").await;
    let parent = f.parent.as_deref().unwrap();
    let task = f.begin(&format!("spawn-prompt-{}", f.agent));
    start_command(&f, &task, "build", "check the boxes");
    let ended = f.end_turn(&task.prompt_id).await;
    assert_eq!(ended.state, ExecutionState::Done);
    let inbox = || f.store().agent_inbox(&f.room, parent, 0).unwrap();
    let early = inbox();
    assert_eq!(early.len(), 1);
    assert!(early[0].quiet_notice());
    assert!(f
        .store()
        .agent_delivery_front(&f.room, parent)
        .unwrap()
        .is_none());

    exit_undelivered(&f, "build", Some(0));
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    for _ in 0..2 {
        let task = f.task(&ended.task_id);
        f.runtime
            .publish_finished_task(&task, &session)
            .await
            .unwrap();
    }
    assert!(f.store().agent_task_terminal_recorded(&ended).unwrap());
    // Delivery can finish while the second publication checks for a duplicate.
    // Read the front first so a racing dispatch is visible in the inbox below.
    let front = f.store().agent_delivery_front(&f.room, parent).unwrap();
    let notices = inbox();
    let wakes: Vec<_> = notices.iter().filter(|e| !e.quiet_notice()).collect();
    assert_eq!(
        wakes.len(),
        1,
        "the assigned result was lost or repeated: {notices:?}"
    );
    let result = wakes[0];
    assert_eq!(result.payload["child_task_id"], task.task_id);
    assert!(result
        .payload
        .get("background_work_still_running")
        .is_none());
    if let Some(event) = front {
        assert_eq!(event.sequence, result.sequence);
    } else {
        assert_eq!(result.prompt_id, Some(result.transport_prompt_id(false)));
    }
    assert_eq!(notices.iter().filter(|e| e.quiet_notice()).count(), 1);
}

#[tokio::test]
async fn followed_background_work_wakes_once_at_settlement_across_rooms() {
    let f = child_fixture("followed-background-result").await;
    super::peer_task_follow::follow(&f);
    let task = f.begin(&f.prompt_id);
    start_command(&f, &task, "build", "check the boxes");
    let ended = f.end_turn(&task.prompt_id).await;
    let inbox = || f.store().agent_inbox("coordinator", "watcher", 0).unwrap();
    assert_eq!(inbox().len(), 1);
    assert!(inbox()[0].quiet_notice());

    exit_undelivered(&f, "build", Some(0));
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    for _ in 0..2 {
        let task = f.task(&ended.task_id);
        f.runtime
            .publish_finished_task(&task, &session)
            .await
            .unwrap();
    }
    let events = inbox();
    assert_eq!(
        events.iter().filter(|e| !e.quiet_notice()).count(),
        1,
        "{events:?}"
    );
}
