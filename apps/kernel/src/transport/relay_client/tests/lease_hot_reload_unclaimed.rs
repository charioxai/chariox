//! Row 832 review: a run a hot reload reserved for a restored lease is the lease's alone, and goes
//! with it: releasing the lease lets go of the run.
use super::lease_hot_reload_pending::{
    leased_agent_on, next_program, stop_for_hot_reload, submit, worker_config,
};
use super::support::*;
use std::time::Instant;

#[test]
fn releasing_an_idle_restored_lease_lets_go_of_its_reserved_run() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("lease-reload-idle-release", || async {
        let _relay_guard = relay_client_test_guard().await;
        let config = worker_config(None);
        let mut app = DaemonApp::bootstrap(config.clone()).expect("worker bootstrap");
        // A provider whose process a hot reload does not hand over: the restored lease reserves
        // its run for the agent's next turn.
        let leased = leased_agent_on(&mut app, "agent-home-1", "dev-stub");
        let run = submit(&mut app, &leased, "a turn\n", "home-prompt-1", None);
        let app = Arc::new(Mutex::new(app));
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let completed = RemoteLeaseRuntime::new(&mut *app.lock().await).complete_leased_prompt(
                &leased.id,
                "home-prompt-1",
                &run,
            );
            if completed.is_ok() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the turn ends before the hot reload: {completed:?}"
            );
            sleep(Duration::from_millis(50)).await;
        }

        // The lease is idle when the worker is replaced; the home then releases it.
        let swap = stop_for_hot_reload(&mut *app.lock().await, &[]);
        drop(app);
        let mut app = next_program(&config, swap);
        let reserved_after_restore = crate::hot_reload::is_handed_over_run(&run);
        RemoteLeaseRuntime::new(&mut app)
            .destroy_execution_lease(&leased.lease_id)
            .expect("the home releases the lease");
        let reserved_after_release = crate::hot_reload::reserved_leased_run_for_agent(
            &leased.backing_session_id,
            &leased.backing_agent_id,
        )
        .is_some()
            || crate::hot_reload::is_handed_over_run(&run);
        crate::hot_reload::end_unclaimed_providers();
        app.teardown_provider_processes(Some("dev-stub"), true)
            .expect("clean the fixture's provider processes");
        assert!(
            reserved_after_restore,
            "the restored lease holds its run for the agent's next turn"
        );
        assert!(
            !reserved_after_release,
            "a released lease holds no run for an agent that no longer exists"
        );
    });
}
