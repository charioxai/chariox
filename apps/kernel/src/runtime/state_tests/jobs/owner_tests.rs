//! Row 239: an owner job a restart left without a supervisor ends as lost; it never stays running.
use super::*;

#[tokio::test]
async fn an_owner_job_left_unfinished_by_a_restart_ends_as_lost() {
    let (state, _run, _task, worktree) = super::tests::fixture().await;
    let driver = state.job_driver().unwrap();
    let job_id = format!("job-{:032x}", rand::random::<u128>());
    let command = vec!["/bin/sleep".to_string(), "600".to_string()];
    let request = RunJobRequest {
        command: crate::local::JobCommand::Argv(command.clone()),
        cwd: None,
        env: vec![],
        needs: Default::default(),
        timeout_s: 3600,
        wait_s: 0,
        outputs: vec![],
        machine: None,
        machine_only: false,
    };
    let handle = super::owner::handle(&job_id, command, crate::session::unix_epoch_ms());
    let directory = worktree.path().to_path_buf();
    let mut record = Record::new(&handle, request, directory.clone(), directory);
    record.state = "running".into();
    driver.save(&record).unwrap();
    assert_eq!(state.owner_jobs()[0].state, "running");

    // As at the next start: the saved job has no supervisor.
    state.recover_owner_jobs(driver);
    let ended = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let (view, _, result) = state.owner_job(&job_id).unwrap();
            if let Some(result) = result {
                break (view, result);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the unfinished owner job gets a result");
    assert_eq!(ended.0.state, "finished");
    assert_eq!(ended.1.outcome, JobOutcome::MachineLost);
    assert_eq!(state.owner_jobs()[0].state, "finished");
}
