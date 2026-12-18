//! Row 239: the owner's jobs through the real router. `job_run` starts a command on the job
//! driver agents use and answers at once; the job outlives the call, `job_list` lists it and
//! `job_show` reads its end, exit code and saved output. Only the kernel's owner may.

use super::*;
use crate::local::{CommandTarget, JobOutcome, RunCommandOperation as Op, RunCommandResult as Res};

fn run<F: std::future::Future<Output = ()> + 'static>(name: &str, test: fn() -> F) {
    std::thread::Builder::new()
        .name(name.to_string())
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(64 * 1024 * 1024)
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(test());
        })
        .expect("test thread")
        .join()
        .expect("test thread should not panic");
}

async fn kernel_request(
    router: &CommandRouter,
    user_id: &str,
    operation: Op,
) -> Result<Res, DaemonError> {
    let request = LocalDaemonRequest::RunCommand(crate::local::RunCommandRequest {
        target: CommandTarget::Kernel,
        acting_agent: None,
        operation,
    });
    let command = remote_command_for_request(&request, Some(user_id));
    match router.dispatch(command, request).await? {
        LocalDaemonResponse::RunCommand { result } => Ok(result),
        other => panic!("unexpected command response {other:?}"),
    }
}

fn owner_router(owner: &str) -> CommandRouter {
    let mut config = DaemonConfig::for_tests();
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        user_id: owner.into(),
        ..Default::default()
    });
    let app = DaemonApp::bootstrap(config).unwrap();
    CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4)
}

#[test]
fn the_owner_runs_lists_and_shows_a_job_that_outlives_the_call() {
    run("owner-jobs", || async {
        let worktree = crate::test_support::TestWorktree::new("owner_jobs");
        let router = owner_router("jobs-owner");
        let job_run = || Op::JobRun {
            command: vec![
                "/bin/sh".into(),
                "-c".into(),
                "sleep 1; pwd; printf 'owner-job-done\\n'; exit 3".into(),
            ],
            directory: Some(worktree.path().display().to_string()),
            timeout_s: Some(60),
        };

        let denied = kernel_request(&router, "stranger", job_run())
            .await
            .unwrap_err();
        assert!(
            matches!(denied, DaemonError::MachineRequest { ref code, .. } if code == "exec_access_denied"),
            "{denied}"
        );

        let Res::JobStarted { job } = kernel_request(&router, "jobs-owner", job_run())
            .await
            .unwrap()
        else {
            panic!("expected a started job")
        };
        assert!(job.job_id.starts_with("job-"), "{job:?}");
        assert!(job.result.is_none(), "the call answers before the job ends");

        let Res::JobsListed { jobs } = kernel_request(&router, "jobs-owner", Op::JobList)
            .await
            .unwrap()
        else {
            panic!("expected the job list")
        };
        assert_eq!(
            jobs.iter().map(|listed| &listed.job_id).collect::<Vec<_>>(),
            [&job.job_id]
        );
        let denied = kernel_request(&router, "stranger", Op::JobList)
            .await
            .unwrap_err();
        assert!(
            matches!(denied, DaemonError::MachineRequest { ref code, .. } if code == "exec_access_denied"),
            "{denied}"
        );

        let (shown, result) = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let Res::JobShown {
                    job: shown,
                    job_result,
                    ..
                } = kernel_request(
                    &router,
                    "jobs-owner",
                    Op::JobShow {
                        job_id: job.job_id.clone(),
                    },
                )
                .await
                .unwrap()
                else {
                    panic!("expected the job")
                };
                if let Some(result) = job_result {
                    break (shown, result);
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
        .await
        .expect("the job finishes after the call that started it ended");
        assert_eq!(shown.state, "finished");
        assert_eq!(result.outcome, JobOutcome::Completed);
        assert_eq!(result.exit_code, Some(3));
        assert!(
            result.output_tail.contains("owner-job-done"),
            "{}",
            result.output_tail
        );
        assert!(
            result
                .output_tail
                .contains(worktree.path().canonicalize().unwrap().to_str().unwrap()),
            "it ran in the directory it was given: {}",
            result.output_tail
        );
        assert!(
            std::path::Path::new(&result.log).is_file(),
            "the saved output log stays on the kernel"
        );

        let missing = kernel_request(
            &router,
            "jobs-owner",
            Op::JobShow {
                job_id: "job-0".into(),
            },
        )
        .await
        .unwrap_err();
        assert!(
            missing
                .to_string()
                .contains("this kernel has no job job-0 of yours"),
            "{missing}"
        );
    });
}
