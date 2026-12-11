//! Row 773: an agent that asks its owner a question keeps steering, collecting and starting
//! other work. `chariox.events.blocked` beside running work, or followed by other work in the
//! same turn, leaves the task working and the question open as a non-blocking card.
use super::*;

async fn block(f: &Fixture, task: &AgentTaskExecution, reason: &str) -> serde_json::Value {
    let token = runtime_token(f).await;
    call(
        f,
        &token,
        "chariox.events.blocked",
        task,
        serde_json::json!({"reason": reason, "reply_label": "Your answer"}),
    )
    .await
    .unwrap()
    .payload
}

fn running_delegate(f: &Fixture, task: &AgentTaskExecution) {
    f.store()
        .agent_lifecycle(Operation::RegisterObligation {
            owner: "local".into(),
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: task.prompt_id.clone(),
            run: Some(f.run.clone()),
            id: "obligation-helper".into(),
            kind: "delegate".into(),
            resource: Some("helper".into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
}

fn cards(f: &Fixture) -> Vec<crate::session::RuntimeInteraction> {
    f.runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_interactions()
        .to_vec()
}

#[tokio::test]
async fn a_question_beside_a_running_delegate_stays_open_while_the_task_works() {
    let f = fixture("working-question-beside-delegate", true).await;
    let task = f.begin(&f.prompt_id);
    running_delegate(&f, &task);

    let asked = block(&f, &task, "Approve the deploy to production?").await;
    assert_eq!(asked["blocked"], false, "{asked}");
    let id = asked["owner_question"]["interaction_id"]
        .as_str()
        .unwrap_or_else(|| panic!("the agent is told its open question: {asked}"));
    assert_eq!(f.task(&task.task_id).state, ExecutionState::Working);

    let cards = cards(&f);
    let [card] = cards.as_slice() else {
        panic!("one card is open: {cards:?}")
    };
    assert_eq!(card.id(), id);
    assert!(card
        .message()
        .ends_with("Approve the deploy to production?"));
    assert_eq!(
        card.custom_choice().map(|reply| reply.label()),
        Some("Your answer")
    );
    let wake = f.store().agent_wake(id).unwrap().expect("a wake source");
    assert_eq!(wake.kind, "interaction");
    assert_eq!(wake.task_id, task.task_id);
    assert_eq!(
        asked["owner_question"]["registration_id"],
        wake.registration_id
    );

    // The turn goes on: it starts other work and hears the owner's answer in its inbox.
    let token = runtime_token(&f).await;
    call(
        &f,
        &token,
        "chariox.events.timer",
        &task,
        serde_json::json!({"label":"check the helper","delay_ms":3_600_000}),
    )
    .await
    .expect("the asking turn keeps starting work");
    answer_reply_through_router(
        &f,
        id,
        "reply",
        Some("Yes, deploy"),
        "local",
        "owner-client",
    )
    .await
    .unwrap();
    assert_eq!(answers(&f, id)[0]["reply"], "Yes, deploy");
    assert_eq!(f.task(&task.task_id).state, ExecutionState::Working);
}

#[tokio::test]
async fn a_turn_that_starts_work_after_asking_keeps_its_question_open() {
    let f = fixture("working-question-after-asking", true).await;
    let task = f.begin(&f.prompt_id);

    let asked = block(&f, &task, "Which branch should I release?").await;
    assert_eq!(asked["blocked"], true, "nothing else runs: {asked}");
    assert_eq!(f.task(&task.task_id).state, ExecutionState::Blocked);
    assert!(cards(&f)
        .iter()
        .any(|card| card.id().starts_with("work-blocked-")));

    let token = runtime_token(&f).await;
    let timer = call(
        &f,
        &token,
        "chariox.events.timer",
        &task,
        serde_json::json!({"label":"unrelated work","delay_ms":3_600_000}),
    )
    .await
    .expect("a turn that asked can still start unrelated work")
    .payload;
    let id = timer["owner_question"]["interaction_id"]
        .as_str()
        .unwrap_or_else(|| panic!("the call names the question it kept open: {timer}"));
    assert_eq!(f.task(&task.task_id).state, ExecutionState::Working);
    let cards = cards(&f);
    let [card] = cards.as_slice() else {
        panic!("the blocked card gives way to the open question: {cards:?}")
    };
    assert_eq!(card.id(), id);
    assert!(card.message().ends_with("Which branch should I release?"));
}

#[tokio::test]
async fn a_person_holding_the_browser_still_blocks_the_whole_task() {
    let f = fixture("working-question-human-control", true).await;
    let task = f.begin(&f.prompt_id);
    running_delegate(&f, &task);
    let asked = block(
        &f,
        &task,
        "human_takeover: waiting for the person to return control",
    )
    .await;
    assert_eq!(asked["blocked"], true, "{asked}");
    assert_eq!(f.task(&task.task_id).state, ExecutionState::Blocked);
}

#[tokio::test]
async fn an_open_question_and_the_running_work_both_survive_a_kernel_restart() {
    let f = fixture("working-question-restart", true).await;
    let task = f.begin(&f.prompt_id);
    running_delegate(&f, &task);
    let asked = block(&f, &task, "Approve the deploy to production?").await;
    let id = asked["owner_question"]["interaction_id"]
        .as_str()
        .unwrap_or_else(|| panic!("the agent is told its open question: {asked}"));
    let wake = f.store().agent_wake(id).unwrap().unwrap();

    f.runtime.shutdown_cleanup().await.unwrap();
    // Discard the process-local responder, as a restart does, then recover the source.
    f.runtime.owned.pending_interactions.write().remove(id);
    let driver = f
        .runtime
        .owned
        .agent_wakes
        .drivers
        .get("interaction")
        .unwrap();
    assert_eq!(driver.recover(&wake), Recovery::Reattached);

    assert!(cards(&f).iter().any(|card| card.id() == id));
    assert!(
        f.task(&task.task_id)
            .obligations
            .iter()
            .any(|work| work.kind == "delegate" && work.status == "open"),
        "the helper still reports to this task"
    );
    answer_reply_through_router(
        &f,
        id,
        "reply",
        Some("Yes, deploy"),
        "local",
        "owner-client",
    )
    .await
    .unwrap();
    assert_eq!(answers(&f, id).len(), 1, "the answer is delivered once");
}
