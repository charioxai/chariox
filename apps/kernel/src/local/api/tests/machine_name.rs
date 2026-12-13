use super::*;

fn set_name(harness: &LocalRouterTestHarness, name: Option<&str>) -> serde_json::Value {
    let request: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
        "SetMachineName": { "name": name }
    }))
    .expect("SetMachineName is a public request");
    match harness.dispatch(request).expect("the rename succeeds") {
        LocalDaemonResponse::MachineNameSet { status } => serde_json::to_value(status).unwrap(),
        other => panic!("unexpected response: {other:?}"),
    }
}

/// The computer's one name file, in a folder of its own; the guard removes it.
fn computer_name_file() -> crate::test_temp_dir::TestTempDir {
    let folder = crate::test_temp_dir::TestTempDir::new("machine-name");
    std::env::set_var(
        crate::config::machine_name::TEST_FILE_ENV,
        folder.path().join("machine-name"),
    );
    folder
}

fn status_of(harness: &LocalRouterTestHarness) -> crate::local::RelayStatus {
    match harness
        .dispatch(LocalDaemonRequest::RelayStatus(
            crate::local::RelayStatusRequest,
        ))
        .unwrap()
    {
        LocalDaemonResponse::RelayStatus { status } => status,
        other => panic!("unexpected response: {other:?}"),
    }
}

fn harness_on_a_computer_named(os_name: &str) -> LocalRouterTestHarness {
    let mut config = DaemonConfig::for_tests();
    config.machine_name_for_tests = Some(os_name.to_string());
    LocalRouterTestHarness::with_config(config)
}

#[test]
fn a_chosen_name_is_the_machine_name_and_the_status_keeps_the_os_name_beside_it() {
    crate::test_support::isolated_env_test!();
    let _file = computer_name_file();
    let harness = harness_on_a_computer_named("MacBook-Pro-3");

    let status = set_name(&harness, Some("  Studio Mac  "));

    assert_eq!(status["machine_alias"], "Studio Mac");
    assert_eq!(status["os_machine_name"], "MacBook-Pro-3");
    assert_eq!(status["machine_name_chosen"], true);
    match harness
        .dispatch(LocalDaemonRequest::RelayStatus(
            crate::local::RelayStatusRequest,
        ))
        .unwrap()
    {
        LocalDaemonResponse::RelayStatus { status } => {
            assert_eq!(status.machine_alias.as_deref(), Some("Studio Mac"));
            assert!(status.machine_name_chosen);
        }
        other => panic!("unexpected response: {other:?}"),
    }
}

#[test]
fn another_kernel_of_the_computer_reads_the_chosen_name_without_a_restart() {
    crate::test_support::isolated_env_test!();
    let _file = computer_name_file();
    let harness = harness_on_a_computer_named("MacBook-Pro-3");
    set_name(&harness, Some("Studio Mac"));

    let sibling = harness_on_a_computer_named("MacBook-Pro-3");
    match sibling
        .dispatch(LocalDaemonRequest::RelayStatus(
            crate::local::RelayStatusRequest,
        ))
        .unwrap()
    {
        LocalDaemonResponse::RelayStatus { status } => {
            assert_eq!(status.machine_alias.as_deref(), Some("Studio Mac"));
            assert!(status.machine_name_chosen);
        }
        other => panic!("unexpected response: {other:?}"),
    }
}

#[test]
fn no_name_goes_back_to_the_os_name() {
    crate::test_support::isolated_env_test!();
    let _file = computer_name_file();
    let harness = harness_on_a_computer_named("MacBook-Pro-3");
    set_name(&harness, Some("Studio Mac"));

    let status = set_name(&harness, None);

    assert_eq!(status["machine_alias"], "MacBook-Pro-3");
    assert_eq!(status["os_machine_name"], "MacBook-Pro-3");
    assert_eq!(status["machine_name_chosen"], false);
}

#[test]
fn a_name_that_is_empty_too_long_or_has_control_characters_is_refused_and_changes_nothing() {
    crate::test_support::isolated_env_test!();
    let _file = computer_name_file();
    let harness = harness_on_a_computer_named("MacBook-Pro-3");
    set_name(&harness, Some("Studio Mac"));

    for (bad, hint) in [
        ("   ", "send no name"),
        (&"x".repeat(65), "shorter"),
        ("two\nlines", "one line"),
    ] {
        let request = LocalDaemonRequest::SetMachineName(crate::local::SetMachineNameRequest {
            name: Some(bad.to_string()),
        });
        let error = harness
            .dispatch(request)
            .expect_err("a bad name is refused")
            .to_string();
        assert!(
            error.contains("machine_name") && error.contains(hint),
            "{error}"
        );
    }
    assert_eq!(
        DaemonConfig::for_tests().machine_name().as_deref(),
        Some("Studio Mac")
    );
}

// Two kernels of one computer run in separate homes: the name is the computer's, so a rename
// through one is the other's name at once, and a reset through the other clears it for both.
#[test]
fn kernels_in_separate_homes_share_the_name_and_either_resets_it() {
    crate::test_support::isolated_env_test!();
    let _file = computer_name_file();
    let home_a = crate::test_temp_dir::TestTempDir::new("home-a");
    let home_b = crate::test_temp_dir::TestTempDir::new("home-b");
    let kernel_a = harness_on_a_computer_named("MacBook-Pro-3");
    let kernel_b = harness_on_a_computer_named("MacBook-Pro-3");

    std::env::set_var("CHARIOX_HOME", home_a.path());
    set_name(&kernel_a, Some("Studio Mac"));
    std::env::set_var("CHARIOX_HOME", home_b.path());
    let seen_by_b = status_of(&kernel_b);
    assert_eq!(seen_by_b.machine_alias.as_deref(), Some("Studio Mac"));
    assert!(seen_by_b.machine_name_chosen);

    let reset = set_name(&kernel_b, None);
    assert_eq!(reset["machine_alias"], "MacBook-Pro-3");
    std::env::set_var("CHARIOX_HOME", home_a.path());
    let seen_by_a = status_of(&kernel_a);
    assert_eq!(seen_by_a.machine_alias.as_deref(), Some("MacBook-Pro-3"));
    assert!(!seen_by_a.machine_name_chosen);
}
