use crate::shutdown::deadline_exit_test;

/// The child runs on its own once spawned, while its resource and output setup
/// can stall before the run is registered; the deadline exit must still end it.
#[test]
fn the_deadline_exit_ends_a_claude_child_whose_setup_has_not_finished() {
    const NAME: &str = "provider::claude_runtime::tests::deadline_exit::the_deadline_exit_ends_a_claude_child_whose_setup_has_not_finished";
    if let Some(pid_file) = deadline_exit_test::pid_file() {
        let (spawned, _release) =
            crate::provider::claude_runtime::process::pause_next_spawn_after_start_for_test();
        let request = crate::provider::LaunchProviderRequest::new(
            "s", "claude", "claude", "default", "sonnet",
        );
        let run = crate::provider::RuntimeProviderRun::new(
            "setup-unfinished",
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: "setup-unfinished".into(),
                pty_target: None,
                pty_program: Some("/bin/sh".into()),
                pty_args: vec![
                    "-c".into(),
                    deadline_exit_test::LEADER.into(),
                    pid_file.to_string_lossy().into_owned(),
                ],
                pty_env: Default::default(),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: None,
            },
        );
        let store = crate::provider::ProviderProcessServiceStore::new(
            crate::provider::ProviderProcessService::new(),
        );
        store.write().insert_run_for_test(run.clone());
        std::thread::spawn(move || {
            let _ = store.initialize_runtime(&run);
        });
        spawned.recv().unwrap();
        deadline_exit_test::exit_at_the_deadline(&pid_file, 1);
    }
    let (survivors, diagnostic) = deadline_exit_test::run(NAME, 1);
    assert!(
        survivors.is_empty(),
        "{survivors:?} outlived the deadline exit: {diagnostic}"
    );
    assert!(
        diagnostic.contains("ended 1 provider sessions"),
        "{diagnostic}"
    );
}
