// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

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

fn harness_on_a_computer_named(daemon_id: &str, os_name: &str) -> LocalRouterTestHarness {
    let mut config = DaemonConfig::for_tests();
    config.daemon_id = daemon_id.to_string();
    config.machine_name_for_tests = Some(os_name.to_string());
    LocalRouterTestHarness::with_config(config)
}

#[test]
fn a_chosen_name_is_the_machine_name_and_the_status_keeps_the_os_name_beside_it() {
    crate::test_support::isolated_env_test!();
    let home = crate::test_temp_dir::TestTempDir::new("machine-name");
    std::env::set_var("CHARIOX_HOME", home.path());
    let harness = harness_on_a_computer_named("kernel-a", "MacBook-Pro-3");

    let status = set_name(&harness, Some("  Studio Mac  "));

    assert_eq!(status["machine_alias"], "Studio Mac");
    assert_eq!(status["os_machine_name"], "MacBook-Pro-3");
    assert_eq!(status["machine_name_chosen"], true);
    let current = status_of(&harness);
    assert_eq!(current.machine_alias.as_deref(), Some("Studio Mac"));
    assert!(current.machine_name_chosen);
}

#[test]
fn row2436_another_kernel_on_the_same_computer_keeps_its_own_name() {
    crate::test_support::isolated_env_test!();
    let home = crate::test_temp_dir::TestTempDir::new("machine-name-shared-home");
    std::env::set_var("CHARIOX_HOME", home.path());
    let kernel_a = harness_on_a_computer_named("kernel-a", "MacBook-Pro-3");
    let kernel_b = harness_on_a_computer_named("kernel-b", "MacBook-Pro-3");

    set_name(&kernel_a, Some("asst-test-r2-kernel"));

    let status_a = status_of(&kernel_a);
    assert_eq!(
        status_a.machine_alias.as_deref(),
        Some("asst-test-r2-kernel")
    );
    assert!(status_a.machine_name_chosen);

    let status_b = status_of(&kernel_b);
    assert_eq!(status_b.machine_alias.as_deref(), Some("MacBook-Pro-3"));
    assert!(!status_b.machine_name_chosen);
    assert_eq!(
        crate::config::machine_name::load("kernel-a").as_deref(),
        Some("asst-test-r2-kernel")
    );
    assert_eq!(crate::config::machine_name::load("kernel-b"), None);
}

#[test]
fn no_name_goes_back_to_the_os_name() {
    crate::test_support::isolated_env_test!();
    let home = crate::test_temp_dir::TestTempDir::new("machine-name-reset");
    std::env::set_var("CHARIOX_HOME", home.path());
    let harness = harness_on_a_computer_named("kernel-a", "MacBook-Pro-3");
    set_name(&harness, Some("Studio Mac"));

    let status = set_name(&harness, None);

    assert_eq!(status["machine_alias"], "MacBook-Pro-3");
    assert_eq!(status["os_machine_name"], "MacBook-Pro-3");
    assert_eq!(status["machine_name_chosen"], false);
}

#[test]
fn a_name_that_is_empty_too_long_or_has_control_characters_is_refused_and_changes_nothing() {
    crate::test_support::isolated_env_test!();
    let home = crate::test_temp_dir::TestTempDir::new("machine-name-invalid");
    std::env::set_var("CHARIOX_HOME", home.path());
    let harness = harness_on_a_computer_named("kernel-a", "MacBook-Pro-3");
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
    let current = status_of(&harness);
    assert_eq!(current.machine_alias.as_deref(), Some("Studio Mac"));
    assert!(current.machine_name_chosen);
}

#[test]
fn row2436_kernels_in_separate_homes_keep_independent_names_across_rename_and_reset() {
    crate::test_support::isolated_env_test!();
    let home_a = crate::test_temp_dir::TestTempDir::new("home-a");
    let home_b = crate::test_temp_dir::TestTempDir::new("home-b");
    let kernel_a = harness_on_a_computer_named("kernel-a", "MacBook-Pro-3");
    let kernel_b = harness_on_a_computer_named("kernel-b", "MacBook-Pro-3");

    std::env::set_var("CHARIOX_HOME", home_a.path());
    set_name(&kernel_a, Some("Studio Mac"));
    assert_eq!(
        crate::config::machine_name::load("kernel-a").as_deref(),
        Some("Studio Mac")
    );

    std::env::set_var("CHARIOX_HOME", home_b.path());
    let seen_by_b = status_of(&kernel_b);
    assert_eq!(seen_by_b.machine_alias.as_deref(), Some("MacBook-Pro-3"));
    assert!(!seen_by_b.machine_name_chosen);
    set_name(&kernel_b, Some("Reviewer Mac"));
    assert_eq!(
        crate::config::machine_name::load("kernel-b").as_deref(),
        Some("Reviewer Mac")
    );

    // Resetting kernel A clears only kernel A; kernel B keeps its own name.
    std::env::set_var("CHARIOX_HOME", home_a.path());
    let reset_a = set_name(&kernel_a, None);
    assert_eq!(reset_a["machine_alias"], "MacBook-Pro-3");
    assert_eq!(reset_a["machine_name_chosen"], false);
    assert_eq!(crate::config::machine_name::load("kernel-a"), None);

    std::env::set_var("CHARIOX_HOME", home_b.path());
    let seen_by_b_after_a_reset = status_of(&kernel_b);
    assert_eq!(
        seen_by_b_after_a_reset.machine_alias.as_deref(),
        Some("Reviewer Mac")
    );
    assert!(seen_by_b_after_a_reset.machine_name_chosen);
    assert_eq!(
        crate::config::machine_name::load("kernel-b").as_deref(),
        Some("Reviewer Mac")
    );
}
