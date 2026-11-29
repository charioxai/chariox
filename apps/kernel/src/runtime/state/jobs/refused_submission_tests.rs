//! Row 234: a refused job submission is settled, never left Starting.
use super::*;

fn saved_job_states(state: &KernelRuntimeState) -> Vec<String> {
    let dir = state
        .owned
        .config_projection
        .snapshot()
        .private_runtime_state_root()
        .join("jobs");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .map(|entry| {
            let record: serde_json::Value =
                serde_json::from_slice(&std::fs::read(entry.path()).unwrap()).unwrap();
            record["state"].as_str().unwrap_or_default().to_owned()
        })
        .collect()
}

// The submitting turn ends (for example while its owner approves the command):
// its job wake can no longer be armed, so the submission is refused, and the
// record it saved must not stay Starting in jobs.list for ever.
#[tokio::test]
async fn a_submission_refused_as_its_turn_ends_leaves_no_starting_job() {
    let (state, run, task, _worktree) = super::tests::fixture().await;
    state
        .owned
        .durable_state_store
        .agent_lifecycle(ledger::Operation::Settle {
            room: task.room_id.clone(),
            agent: task.agent_id.clone(),
            prompt: task.prompt_id.clone(),
            run: run.id().into(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let refused = state
        .dispatch_job_tool(
            Some(&run),
            "chariox.jobs.run",
            &serde_json::json!({"command":["/bin/true"], "wait_s":0}),
            &task,
        )
        .await
        .expect_err("an ended turn cannot start a job");
    assert!(
        refused.to_string().contains("turn"),
        "the refusal names the ended turn: {refused}"
    );
    assert_eq!(saved_job_states(&state), Vec::<String>::new());
}

// A placed job's worker refused the start and the asking turn ended meanwhile:
// the tool's refusal reaches no one, so the wake ends with it and tells the
// agent once, and the job's record does not stay Starting.
#[tokio::test]
async fn a_placed_job_refused_after_its_turn_ended_tells_the_agent_once() {
    let (state, run, task, _worktree) = super::tests::fixture().await;
    let request =
        super::requests::parse_request(&serde_json::json!({"command":["/bin/true"]})).unwrap();
    let wake = super::requests::new_job_wake(&task, &request).unwrap();
    let mut record = Record::new(&wake, request, PathBuf::new(), PathBuf::new());
    record.placement = JobPlacement::Remote;
    let driver = state.job_driver().unwrap();
    driver.save(&record).unwrap();
    let store = &state.owned.durable_state_store;
    store
        .agent_lifecycle(ledger::Operation::ArmWake {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            wake: Box::new(wake.clone()),
        })
        .unwrap();
    store
        .agent_lifecycle(ledger::Operation::Settle {
            room: task.room_id.clone(),
            agent: task.agent_id.clone(),
            prompt: task.prompt_id.clone(),
            run: run.id().into(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();

    state
        .refuse_placed_job(
            &wake,
            &task.task_id,
            &task.prompt_id,
            "worker refused the start",
        )
        .unwrap();

    assert_eq!(saved_job_states(&state), Vec::<String>::new());
    assert!(store.agent_wake(&wake.id).unwrap().unwrap().is_terminal());
    let told = store
        .agent_inbox_occurrence(
            &task.room_id,
            &task.agent_id,
            &format!("{}-refused", wake.id),
        )
        .unwrap();
    assert_eq!(told.len(), 1, "the agent is told exactly once");
}
