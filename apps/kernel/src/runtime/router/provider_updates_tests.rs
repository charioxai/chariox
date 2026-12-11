//! The owner lists the provider CLI installs this kernel launches, skips a release, and the
//! owner's subscriptions follow each change of the rows.
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;

use crate::local::test_support::LocalRouterTestHarness;
use crate::local::{
    ComponentId, ComponentUpdateEntry, ComponentUpdateStatus, InstallMethod, LocalDaemonRequest,
    LocalDaemonResponse,
};
use crate::transport::kernel_protocol::KernelEvent;

fn request(value: serde_json::Value) -> LocalDaemonRequest {
    serde_json::from_value(value).expect("the request has the public shape")
}

fn rows(response: LocalDaemonResponse) -> Vec<ComponentUpdateEntry> {
    match response {
        LocalDaemonResponse::ComponentUpdates { entries } => entries,
        other => panic!("expected ComponentUpdates, got {other:?}"),
    }
}

/// Codex installed from npm; the other provider CLIs are not installed.
fn install_codex(home: &std::path::Path) {
    let package = home.join("npm/lib/node_modules/@openai/codex");
    std::fs::create_dir_all(package.join("bin")).unwrap();
    std::fs::write(
        package.join("package.json"),
        r#"{"name":"@openai/codex","version":"0.170.0"}"#,
    )
    .unwrap();
    let launcher = package.join("bin/codex.js");
    std::fs::write(&launcher, "#!/usr/bin/env node\n").unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("CHARIOX_CODEX_BIN", &launcher);
    for (variable, name) in [
        ("CHARIOX_CLAUDE_BIN", "claude"),
        ("CHARIOX_OPENCODE_BIN", "opencode"),
        ("CHARIOX_ANTIGRAVITY_BIN", "agy"),
    ] {
        std::env::set_var(variable, home.join("not-installed").join(name));
    }
}

/// Another kernel of this machine found `latest` for the install, as its check writes it.
fn another_kernel_checked(home: &std::path::Path, install_id: &str, latest: &str) {
    let path = home.join(".config/chariox/provider-updates.json");
    let mut records: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let record = &mut records["installs"][install_id];
    record["latest_version"] = latest.into();
    record["last_checked_at_ms"] = 1_700_000_000_000_u64.into();
    record["revision"] = (record["revision"].as_u64().unwrap() + 1).into();
    std::fs::write(&path, serde_json::to_vec(&records).unwrap()).unwrap();
}

#[test]
fn the_owner_lists_skips_and_follows_provider_update_rows() {
    crate::test_support::isolated_env_test!();
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    install_codex(&home);
    let harness = LocalRouterTestHarness::new();
    let mut owner = harness.component_update_feed(true);
    let mut collaborator = harness.component_update_feed(false);

    let listed = rows(
        harness
            .dispatch(request(
                serde_json::json!({ "ListComponentUpdates": { "check_now": true } }),
            ))
            .unwrap(),
    );
    let [codex] = listed.as_slice() else {
        panic!("one install is launched: {listed:?}");
    };
    assert_eq!(codex.component_id, ComponentId::Codex);
    assert_eq!(codex.install_method, InstallMethod::Npm);
    assert_eq!(codex.installed_version.as_deref(), Some("0.170.0"));
    assert_eq!(codex.status, ComponentUpdateStatus::Current);
    assert_eq!(codex.serving_kernel_ids.len(), 1);
    assert!(
        matches!(owner.next_event(), Some(KernelEvent::ComponentUpdatesChanged { entries }) if entries == listed),
        "recording a new install is a change the owner's feeds carry"
    );

    another_kernel_checked(&home, &codex.install_id, "0.177.1");
    let offered = rows(
        harness
            .dispatch(request(
                serde_json::json!({ "ListComponentUpdates": { "check_now": false } }),
            ))
            .unwrap(),
    );
    assert_eq!(offered[0].status, ComponentUpdateStatus::Available);
    assert_eq!(offered[0].available_version.as_deref(), Some("0.177.1"));
    assert!(
        owner.next_event().is_none(),
        "a list that changes nothing sends nothing"
    );

    let stale = rows(
        harness
            .dispatch(request(serde_json::json!({ "SkipComponentUpdate": {
                "install_id": codex.install_id, "expected_available_version": "0.176.0"
            } })))
            .unwrap(),
    );
    assert_eq!(
        stale, offered,
        "a stale skip answers the current state unchanged"
    );
    assert!(owner.next_event().is_none());

    let skipped = rows(
        harness
            .dispatch(request(serde_json::json!({ "SkipComponentUpdate": {
                "install_id": codex.install_id, "expected_available_version": "0.177.1"
            } })))
            .unwrap(),
    );
    assert_eq!(skipped[0].status, ComponentUpdateStatus::Current);
    assert_eq!(skipped[0].available_version, None);
    assert!(skipped[0].revision > offered[0].revision);
    assert!(
        matches!(owner.next_event(), Some(KernelEvent::ComponentUpdatesChanged { entries }) if entries == skipped)
    );
    assert!(
        collaborator.next_event().is_none(),
        "only the owner's subscriptions carry provider update rows"
    );
}
