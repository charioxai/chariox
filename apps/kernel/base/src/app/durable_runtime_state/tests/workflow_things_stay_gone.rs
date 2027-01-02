// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 3326: the whole save stays behind the workflow tables. A restart must not bring back from it
//! what was finished or deleted since, however often the kernel starts.
use super::*;
use crate::session::{
    WorkflowEndpointRuntimeInstance, WorkflowOutputPayload, WorkflowQueuedPromptSource,
    WorkflowRunStatus, WorkflowScheduleOverlapPolicy, WorkflowScheduleTrigger,
};

struct Room {
    config: crate::config::DaemonConfig,
    session_id: String,
    kept: (String, String),
    deleted: String,
    line: String,
    schedule: String,
    questions: Vec<String>,
    removed_question: String,
    _root: crate::test_support::TestWorktree,
}

fn boot(config: &crate::config::DaemonConfig) -> DaemonApp {
    DaemonApp::bootstrap(config.clone()).expect("the kernel starts on its state")
}

fn store(app: &DaemonApp, session_id: &str, reason: &str) {
    let session = app.sessions().get_session(session_id).unwrap();
    assert_eq!(session.host_daemon_id(), app.config().daemon_id);
    app.durable_state_store()
        .persist_workflow_runtime_transition(&session, reason)
        .expect("the change is stored");
}

/// A Room with two workflows, an extra line, a schedule and eleven waiting questions, all in the
/// last whole save.
fn room_in_the_whole_save(label: &str) -> (DaemonApp, Room) {
    let root = crate::test_support::TestWorktree::new(label);
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.path().join("state.db").display().to_string());
    let mut app = boot(&config);
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(root.session_request())
        .expect("session should create");
    let session_id = session.id().to_string();
    let workflow = |alias: &str| {
        let mut sessions = app.sessions_mut();
        let workflow = sessions
            .create_workflow(&session_id, Some(alias.to_string()))
            .unwrap();
        let node = sessions
            .add_workflow_node(&session_id, workflow.id(), agent.id())
            .unwrap();
        sessions
            .set_workflow_node_can_complete_run(&session_id, workflow.id(), node.id(), true)
            .unwrap();
        let endpoint = sessions
            .create_workflow_endpoint(
                &session_id,
                workflow.id(),
                node.id(),
                Some("entry".to_string()),
            )
            .unwrap();
        (workflow.id().to_string(), endpoint.id().to_string())
    };
    let kept = workflow("kept");
    let deleted = workflow("deleted").0;
    let line = app
        .sessions_mut()
        .create_workflow_prompt_queue(&session_id, &kept.0, "extra-line".to_string(), 1)
        .unwrap()
        .id()
        .to_string();
    let schedule = app
        .sessions_mut()
        .create_workflow_schedule(
            &session_id,
            &kept.0,
            &kept.1,
            None,
            WorkflowScheduleTrigger::interval(300),
            "every five minutes".to_string(),
            WorkflowScheduleOverlapPolicy::Queue,
            None,
        )
        .unwrap()
        .id()
        .to_string();
    let current = app
        .sessions()
        .resolve_workflow_ref(&session_id, &kept.0)
        .unwrap();
    app.sessions_mut()
        .register_workflow_runtime_instance(
            &session_id,
            WorkflowEndpointRuntimeInstance::new(
                "instance-1",
                &kept.0,
                &kept.1,
                current.revision(),
                1,
                true,
                current
                    .nodes()
                    .iter()
                    .map(|node| (node.id().to_string(), node.agent_id().to_string()))
                    .collect(),
                root.path().display().to_string(),
            ),
        )
        .unwrap();
    let mut questions = (1..=11)
        .map(|number| {
            app.sessions_mut()
                .enqueue_workflow_prompt(
                    &session_id,
                    &kept.0,
                    &kept.1,
                    Some(format!("question {number}")),
                    None,
                    WorkflowQueuedPromptSource::Manual,
                    None,
                )
                .unwrap()
                .id()
                .to_string()
        })
        .collect::<Vec<_>>();
    let removed_question = questions.pop().unwrap();
    store(&app, &session_id, "workflow_test_arranged");
    app.save_durable_state_snapshot().expect("the whole save");
    let room = Room {
        config,
        session_id,
        kept,
        deleted,
        line,
        schedule,
        questions,
        removed_question,
        _root: root,
    };
    (app, room)
}

/// Runs the next waiting question to its accepted answer. Returns its id.
fn answer_next_question(app: &DaemonApp, session_id: &str) -> String {
    let (question, run, _, _) = app
        .sessions_mut()
        .dequeue_next_workflow_prompt_and_create_run(session_id)
        .unwrap()
        .expect("a question waits");
    store(app, session_id, "workflow_test_started");
    let node_run_id = run.node_runs()[0].id().to_string();
    {
        let mut sessions = app.sessions_mut();
        sessions
            .prepare_workflow_turn(
                session_id,
                run.id(),
                &node_run_id,
                "token".to_string(),
                "do it".to_string(),
                None,
                None,
            )
            .unwrap();
        sessions
            .submit_workflow_run_final_output(
                session_id,
                run.id(),
                &node_run_id,
                WorkflowOutputPayload::new("{}", Vec::new()),
                true,
                None,
            )
            .unwrap();
        let update = sessions
            .complete_workflow_node_run_from_output(session_id, run.id(), &node_run_id, None, None)
            .unwrap();
        assert_eq!(update.workflow_run.status(), WorkflowRunStatus::Completed);
    }
    store(app, session_id, "workflow_prompt_completed");
    app.sessions_mut()
        .archive_terminal_workflow_runs(session_id)
        .unwrap();
    question.id().to_string()
}

fn waiting_questions(app: &DaemonApp, session_id: &str) -> Vec<String> {
    app.sessions()
        .list_queued_workflow_prompts(session_id)
        .unwrap()
        .iter()
        .map(|question| question.id().to_string())
        .collect()
}

fn delete_by_hand(app: &DaemonApp, room: &Room) {
    {
        let mut sessions = app.sessions_mut();
        sessions
            .remove_queued_workflow_prompt(&room.session_id, &room.removed_question)
            .unwrap();
        sessions
            .remove_workflow_schedule(&room.session_id, &room.schedule)
            .unwrap();
        sessions
            .remove_workflow_prompt_queue(&room.session_id, &room.kept.0, &room.line)
            .unwrap();
        let mut session = sessions.get_session(&room.session_id).unwrap();
        session
            .remove_workflow(&room.deleted)
            .expect("the workflow exists");
        sessions.restore_session(session);
    }
    store(app, &room.session_id, "workflow_test_deleted");
}

fn assert_only_the_kept_workflow_is_left(app: &DaemonApp, room: &Room, case: &str) {
    assert_eq!(
        waiting_questions(app, &room.session_id),
        Vec::<String>::new(),
        "{case}: no answered or removed question comes back"
    );
    let session = app.sessions().get_session(&room.session_id).unwrap();
    assert_eq!(
        session
            .workflows()
            .iter()
            .map(|workflow| workflow.id().to_string())
            .collect::<Vec<_>>(),
        vec![room.kept.0.clone()],
        "{case}: the deleted workflow stays deleted"
    );
    assert!(
        session
            .workflow_prompt_queues()
            .iter()
            .all(|queue| queue.id() != room.line),
        "{case}: the deleted line stays deleted"
    );
    assert!(
        session.workflow_schedules().is_empty(),
        "{case}: the deleted schedule stays deleted"
    );
    let due = app
        .sessions_mut()
        .collect_due_workflow_watchdog_invocations(crate::session::unix_epoch_ms() + 3_600_000)
        .unwrap();
    assert!(due.is_empty(), "{case}: a deleted schedule never runs");
}

fn durable_runs(app: &DaemonApp, room: &Room) -> usize {
    app.durable_state_store()
        .list_workflow_runs_page(&app.config().daemon_id, &room.session_id, None, None, 100)
        .unwrap()
        .workflow_runs
        .len()
}

#[test]
fn finished_and_deleted_workflow_things_stay_gone_over_three_restarts() {
    let (app, room) = room_in_the_whole_save("row-3326-stay-gone");
    let answered = room
        .questions
        .iter()
        .map(|_| answer_next_question(&app, &room.session_id))
        .collect::<Vec<_>>();
    assert_eq!(answered, room.questions);
    delete_by_hand(&app, &room);
    assert_only_the_kept_workflow_is_left(&app, &room, "before a restart");
    drop(app);
    for restart in 1..=3 {
        let app = boot(&room.config);
        assert_only_the_kept_workflow_is_left(&app, &room, &format!("restart {restart}"));
        assert_eq!(durable_runs(&app, &room), room.questions.len());
    }
}

// A person comes from a version that already brought things back. What the ended runs prove as
// answered goes. A question nobody can prove stays, and goes for good once deleted by hand.
#[test]
fn only_proven_returned_questions_go_and_the_rest_is_deleted_by_hand_once() {
    let (app, room) = room_in_the_whole_save("row-3326-already-returned");
    let returned = app.sessions().get_session(&room.session_id).unwrap();
    let answered = answer_next_question(&app, &room.session_id);
    // The older version's start wrote the whole save's questions back.
    let current = app.sessions().get_session(&room.session_id).unwrap();
    app.durable_state_store()
        .persist_workflow_runtime_transition(&returned, "workflow_test_returned")
        .unwrap();
    app.sessions_mut().restore_session(current);
    drop(app);

    let app = boot(&room.config);
    let waiting = waiting_questions(&app, &room.session_id);
    assert!(!waiting.contains(&answered), "the answered question goes");
    assert_eq!(
        waiting.len(),
        room.questions.len(),
        "nothing without a proof is deleted: nine unanswered questions and the eleventh"
    );
    let session = app.sessions().get_session(&room.session_id).unwrap();
    assert_eq!(session.workflows().len(), 2);
    assert_eq!(session.workflow_schedules().len(), 1);
    for question in waiting {
        if question != room.removed_question {
            app.sessions_mut()
                .remove_queued_workflow_prompt(&room.session_id, &question)
                .unwrap();
        }
    }
    delete_by_hand(&app, &room);
    drop(app);
    for restart in 1..=3 {
        let app = boot(&room.config);
        assert_only_the_kept_workflow_is_left(&app, &room, &format!("restart {restart}"));
    }
}

// The conversion itself still happens: a Room whose workflow state is only in the whole save moves
// into the tables at its first start.
#[test]
fn a_room_without_workflow_tables_is_converted_once() {
    let (app, room) = room_in_the_whole_save("row-3326-first-conversion");
    let path = app.durable_state_store().path().to_path_buf();
    drop(app);
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute("DELETE FROM durable_workflow_hot_entities", [])
        .unwrap();
    let app = boot(&room.config);
    let session = app.sessions().get_session(&room.session_id).unwrap();
    assert_eq!(session.workflows().len(), 2);
    assert_eq!(session.workflow_schedules().len(), 1);
    assert_eq!(waiting_questions(&app, &room.session_id).len(), 11);
    delete_by_hand(&app, &room);
    drop(app);
    let app = boot(&room.config);
    assert_eq!(
        waiting_questions(&app, &room.session_id),
        room.questions,
        "converted once, the Room's own tables decide"
    );
}
