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

fn harness_on_a_computer_named(os_name: &str) -> LocalRouterTestHarness {
    let mut config = DaemonConfig::for_tests();
    config.machine_name_for_tests = Some(os_name.to_string());
    LocalRouterTestHarness::with_config(config)
}

#[test]
fn a_chosen_name_is_the_machine_name_and_the_status_keeps_the_os_name_beside_it() {
    crate::test_support::isolated_env_test!();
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
