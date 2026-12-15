//! Row 773: a question to the owner stops its task only while nothing else of it runs. Beside a
//! running process, job or delegate the task keeps working and the question stays open; a turn
//! that goes on with other work after asking works again; a turn may end on such a question.
use super::*;

fn ask(f: &Fixture) -> AgentTaskExecution {
    let Outcome::Task(task) = f.apply(Operation::AskOwner {
        task: "p".into(),
        prompt: "p".into(),
        reason: "Approve the deploy?".into(),
        reply: None,
    }) else {
        panic!("the question returns its task")
    };
    task
}

fn kept(f: &Fixture) -> Option<(String, WorkingQuestion)> {
    f.store.agent_working_question("room", "agent").unwrap()
}

fn arm(f: &Fixture, template: &AgentWake, kind: &str) -> Result<Outcome, DaemonError> {
    let mut wake = template.clone();
    wake.id = format!("later-{kind}");
    wake.registration_id = format!("completion-{}", wake.id);
    wake.kind = kind.into();
    wake.state = "starting".into();
    f.store.agent_lifecycle(Operation::ArmWake {
        task: "p".into(),
        prompt: "p".into(),
        wake: Box::new(wake),
    })
}

#[test]
fn a_question_beside_running_work_keeps_the_task_working() {
    let f = Fixture::new();
    f.create("build", "process", None, None);
    let task = ask(&f);
    assert_eq!(
        task.state,
        ExecutionState::Working,
        "the running build still reports to this task"
    );
    assert_eq!(task.owner_action, None);
    assert_eq!(
        kept(&f),
        Some((
            "p".into(),
            WorkingQuestion {
                task_id: "p".into(),
                reason: "Approve the deploy?".into(),
                reply: None,
            }
        ))
    );
    f.apply(Operation::WorkingQuestionSettled { task: "p".into() });
    assert_eq!(kept(&f), None, "an opened question is asked once");
}

#[test]
fn a_question_with_nothing_else_running_blocks_the_task() {
    let f = Fixture::new();
    // A timer is no work: nothing would be lost while the task is blocked.
    f.create("reminder", "timer", Some(1_000_000), None);
    let task = ask(&f);
    assert_eq!(task.state, ExecutionState::Blocked);
    assert_eq!(task.owner_action, Some(TaskOwnerAction::Question));
    assert_eq!(kept(&f), None);
}

#[test]
fn a_turn_that_goes_on_with_other_work_after_asking_works_again() {
    let f = Fixture::new();
    let template = f.create("template", "process", None, None);
    f.apply(Operation::ProcessExited {
        id: "template".into(),
        exit_code: Some(0),
        tail: String::new(),
        now: 20,
    });
    let blocked = ask(&f);
    assert_eq!(blocked.state, ExecutionState::Blocked);

    arm(&f, &template, "process").expect("the asking turn starts other work");
    let task = f.task();
    assert_eq!(task.state, ExecutionState::Working);
    assert_eq!(task.owner_action, None);
    assert_eq!(
        kept(&f).map(|(prompt, question)| (prompt, question.reason)),
        Some(("p".into(), "Approve the deploy?".into())),
        "the question stays open for the owner"
    );
}

#[test]
fn a_block_that_is_no_question_still_stops_other_work() {
    let f = Fixture::new();
    let template = f.create("template", "process", None, None);
    f.apply(Operation::Block {
        task: "p".into(),
        prompt: "p".into(),
        reason: "Owner decision required".into(),
    });
    assert!(arm(&f, &template, "process").is_err());
    assert_eq!(f.task().state, ExecutionState::Blocked);
    assert_eq!(kept(&f), None);
}

#[test]
fn a_person_holding_the_browser_keeps_the_task_blocked_when_its_turn_goes_on() {
    let f = Fixture::new();
    let template = f.create("template", "process", None, None);
    f.apply(Operation::ProcessExited {
        id: "template".into(),
        exit_code: Some(0),
        tail: String::new(),
        now: 20,
    });
    let reason = "human_takeover: waiting for the person to return control";
    f.apply(Operation::BlockForQuestion {
        task: "p".into(),
        prompt: "p".into(),
        reason: reason.into(),
        reply: None,
    });
    for kind in ["timer", "process"] {
        assert!(
            arm(&f, &template, kind).is_err(),
            "a {kind} must not end the takeover wait"
        );
        let task = f.task();
        assert_eq!(task.state, ExecutionState::Blocked);
        assert_eq!(task.owner_action, Some(TaskOwnerAction::Question));
        assert_eq!(task.reason, reason);
    }
    assert_eq!(kept(&f), None);

    // A question the turn asked before the person took over gives way to nothing either.
    let g = Fixture::new();
    let template = g.create("template", "process", None, None);
    g.apply(Operation::ProcessExited {
        id: "template".into(),
        exit_code: Some(0),
        tail: String::new(),
        now: 20,
    });
    assert_eq!(ask(&g).state, ExecutionState::Blocked);
    g.apply(Operation::BlockForQuestion {
        task: "p".into(),
        prompt: "p".into(),
        reason: reason.into(),
        reply: None,
    });
    assert!(arm(&g, &template, "timer").is_err());
    assert_eq!(g.task().state, ExecutionState::Blocked);
    assert_eq!(g.task().reason, reason);
}

#[test]
fn a_turn_may_end_on_a_question_beside_running_work() {
    let f = Fixture::new();
    let build = f.create("build", "process", None, None);
    f.apply(Operation::ProcessStarted {
        id: "build".into(),
        pid: 42,
        now: 20,
    });
    arm(&f, &build, "interaction").unwrap();
    let Outcome::Settled { task, correction } = f.apply(Operation::Settle {
        room: "room".into(),
        agent: "agent".into(),
        prompt: "p".into(),
        run: "run".into(),
        has_answer: true,
        cancelled: false,
        now: 30,
    }) else {
        panic!("the turn did not settle")
    };
    assert!(
        !correction,
        "the build outlives its turn and the question waits for its answer"
    );
    assert_eq!(task.state, ExecutionState::Waiting);
    assert_eq!(
        task.wait.map(|wait| wait.registration_ids),
        Some(vec!["completion-later-interaction".to_owned()])
    );

    // The build's end still reaches the agent while the question is open.
    f.apply(Operation::ProcessExited {
        id: "build".into(),
        exit_code: Some(0),
        tail: "built".into(),
        now: 50,
    });
    let told = f
        .store
        .agent_work_delivery_front("room", "agent", None)
        .unwrap()
        .expect("the build's end is delivered");
    assert_eq!(told.source_id, "build");
    assert_eq!(told.state, "pending");
}
