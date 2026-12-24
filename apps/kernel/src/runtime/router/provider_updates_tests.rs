//! The owner lists the provider CLI installs this kernel launches and this kernel itself, skips
//! or applies a release, and the owner's subscriptions follow each change of the rows.
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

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
    let [chariox, codex] = listed.as_slice() else {
        panic!("this kernel and one provider install: {listed:?}");
    };
    let chariox = serde_json::to_value(chariox).unwrap();
    assert_eq!(chariox["component_id"], "chariox");
    assert_eq!(
        chariox["installed_version"],
        option_env!("CHARIOX_RELEASE_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(chariox["install_method"], "unknown");
    assert_eq!(chariox["status"], "current");
    assert_eq!(chariox["available_version"], serde_json::Value::Null);
    assert_eq!(chariox["serving_kernel_ids"].as_array().unwrap().len(), 1);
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
    assert_eq!(offered[1].status, ComponentUpdateStatus::Available);
    assert_eq!(offered[1].available_version.as_deref(), Some("0.177.1"));
    assert!(
        matches!(owner.next_event(), Some(KernelEvent::ComponentUpdatesChanged { entries }) if entries == offered),
        "a list that observes newer sibling-kernel rows wakes this kernel's subscribers"
    );

    let repeated = rows(
        harness
            .dispatch(request(
                serde_json::json!({ "ListComponentUpdates": { "check_now": false } }),
            ))
            .unwrap(),
    );
    assert_eq!(repeated, offered);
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
    assert_eq!(skipped[1].status, ComponentUpdateStatus::Current);
    assert_eq!(skipped[1].available_version, None);
    assert!(skipped[1].revision > offered[1].revision);
    assert!(
        matches!(owner.next_event(), Some(KernelEvent::ComponentUpdatesChanged { entries }) if entries == skipped)
    );
    assert!(
        collaborator.next_event().is_none(),
        "only the owner's subscriptions carry provider update rows"
    );
}

/// An npm that installs the release it is asked for into the prefix it is given, as the real
/// one does, after recording how it ran. While `npm-hold` exists it waits, like a slow download.
const INSTALLING_NPM: &str = r#"#!/bin/sh
printf '%s\n' "$@" > "$HOME/npm-args"
env > "$HOME/npm-env"
echo run >> "$HOME/npm-runs"
waited=0
while [ -f "$HOME/npm-hold" ] && [ "$waited" -lt 1200 ]; do sleep 0.05; waited=$((waited + 1)); done
[ "$1" = install ] && [ "$2" = --global ] && [ "$3" = --prefix ] || exit 2
version=${5##*@}
printf '{"name":"@openai/codex","version":"%s"}' "$version" > "$4/lib/node_modules/@openai/codex/package.json"
"#;

/// An npm that fails the way a refused install does, leaving the install as it was.
const FAILING_NPM: &str = r#"#!/bin/sh
echo run >> "$HOME/npm-runs"
echo "npm error code EACCES: permission denied, mkdir '$HOME/npm/lib/node_modules/@openai/.codex-x'" >&2
exit 1
"#;

fn script(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn rows_json(response: LocalDaemonResponse) -> Vec<serde_json::Value> {
    rows(response)
        .iter()
        .map(|entry| serde_json::to_value(entry).unwrap())
        .collect()
}

fn component<'a>(rows: &'a [serde_json::Value], id: &str) -> &'a serde_json::Value {
    rows.iter()
        .find(|row| row["component_id"] == id)
        .unwrap_or_else(|| panic!("no {id} row in {rows:?}"))
}

fn list(harness: &LocalRouterTestHarness) -> Vec<serde_json::Value> {
    rows_json(
        harness
            .dispatch(request(
                serde_json::json!({ "ListComponentUpdates": { "check_now": false } }),
            ))
            .unwrap(),
    )
}

fn apply(
    harness: &LocalRouterTestHarness,
    install_id: &serde_json::Value,
    version: &str,
) -> Vec<serde_json::Value> {
    rows_json(
        harness
            .dispatch(request(serde_json::json!({ "ApplyComponentUpdate": {
                "install_id": install_id, "expected_available_version": version
            } })))
            .unwrap(),
    )
}

/// The row of `install_id` the owner's feed carries once its update ended.
fn settled(
    harness: &LocalRouterTestHarness,
    feed: &mut crate::transport::component_update_feed::ComponentUpdateFeed,
    install_id: &serde_json::Value,
) -> serde_json::Value {
    harness.block_on_test_task(async {
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                if let Some(KernelEvent::ComponentUpdatesChanged { entries }) = feed.next_event() {
                    let rows: Vec<serde_json::Value> = entries
                        .iter()
                        .map(|entry| serde_json::to_value(entry).unwrap())
                        .collect();
                    if let Some(row) = rows.iter().find(|row| &row["install_id"] == install_id) {
                        if row["status"] != "applying" {
                            return row.clone();
                        }
                    }
                }
                feed.changed().await;
            }
        })
        .await
        .expect("the update ends and the owner's feed carries its row")
    })
}

fn runs(home: &Path) -> usize {
    std::fs::read_to_string(home.join("npm-runs"))
        .map(|runs| runs.lines().count())
        .unwrap_or(0)
}

#[test]
fn the_owner_updates_an_npm_install_with_npm_into_its_own_prefix() {
    crate::test_support::isolated_env_test!();
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    install_codex(&home);
    script(&home.join("npm/bin/npm"), INSTALLING_NPM);
    std::env::set_var("OPENAI_API_KEY", "sk-provider-updates-test");
    let harness = LocalRouterTestHarness::new();
    let mut owner = harness.component_update_feed(true);
    let codex = component(&list(&harness), "codex").clone();
    another_kernel_checked(&home, codex["install_id"].as_str().unwrap(), "0.177.1");
    let offered = component(&list(&harness), "codex").clone();
    assert_eq!(offered["status"], "available");
    assert_eq!(offered["failure"], serde_json::Value::Null);

    let stale = apply(&harness, &codex["install_id"], "0.176.0");
    assert_eq!(
        component(&stale, "codex"),
        &offered,
        "a release the person did not see is not installed"
    );
    let chariox = component(&stale, "chariox").clone();
    assert_eq!(
        component(&apply(&harness, &chariox["install_id"], "9.9.9"), "chariox"),
        &chariox,
        "this kernel has no update path"
    );
    let unknown = harness
        .dispatch(request(serde_json::json!({ "ApplyComponentUpdate": {
            "install_id": "install-elsewhere", "expected_available_version": "0.177.1"
        } })))
        .unwrap_err();
    assert!(
        matches!(&unknown, crate::error::DaemonError::MachineRequest { code, .. } if code == "component_install_not_served"),
        "{unknown}"
    );
    assert_eq!(runs(&home), 0);

    std::fs::write(home.join("npm-hold"), "").unwrap();
    let applying = apply(&harness, &codex["install_id"], "0.177.1");
    let row = component(&applying, "codex");
    assert_eq!(row["status"], "applying", "the answer comes at once");
    assert_eq!(row["available_version"], "0.177.1");
    assert_eq!(row["installed_version"], "0.170.0");
    assert_eq!(
        component(&apply(&harness, &codex["install_id"], "0.177.1"), "codex")["status"],
        "applying",
        "a second Update while one runs answers the current state"
    );
    std::fs::remove_file(home.join("npm-hold")).unwrap();

    let updated = settled(&harness, &mut owner, &codex["install_id"]);
    assert_eq!(updated["status"], "current");
    assert_eq!(updated["installed_version"], "0.177.1");
    assert_eq!(updated["available_version"], serde_json::Value::Null);
    assert_eq!(updated["failure"], serde_json::Value::Null);
    assert_eq!(runs(&home), 1, "both Updates ran one install");
    let prefix = std::fs::canonicalize(home.join("npm")).unwrap();
    assert_eq!(
        std::fs::read_to_string(home.join("npm-args")).unwrap(),
        format!(
            "install\n--global\n--prefix\n{}\n@openai/codex@0.177.1\n",
            prefix.display()
        )
    );
    let environment = std::fs::read_to_string(home.join("npm-env")).unwrap();
    assert!(environment
        .lines()
        .any(|line| line == format!("HOME={}", home.display())));
    assert!(
        !environment.contains("sk-provider-updates-test"),
        "no credential reaches the installer"
    );
}

#[test]
fn a_failed_update_says_which_version_stays_and_a_retry_can_succeed() {
    crate::test_support::isolated_env_test!();
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    install_codex(&home);
    script(&home.join("npm/bin/npm"), FAILING_NPM);
    let harness = LocalRouterTestHarness::new();
    let mut owner = harness.component_update_feed(true);
    let codex = component(&list(&harness), "codex").clone();
    another_kernel_checked(&home, codex["install_id"].as_str().unwrap(), "0.177.1");

    apply(&harness, &codex["install_id"], "0.177.1");
    let failed = settled(&harness, &mut owner, &codex["install_id"]);
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["installed_version"], "0.170.0");
    assert_eq!(failed["available_version"], "0.177.1");
    assert_eq!(
        failed["failure"],
        "The update to 0.177.1 did not finish: Codex is on 0.170.0."
    );
    assert_eq!(
        component(&list(&harness), "codex"),
        &failed,
        "the failure stays"
    );

    script(&home.join("npm/bin/npm"), INSTALLING_NPM);
    apply(&harness, &codex["install_id"], "0.177.1");
    let retried = settled(&harness, &mut owner, &codex["install_id"]);
    assert_eq!(retried["status"], "current");
    assert_eq!(retried["installed_version"], "0.177.1");
    assert_eq!(retried["failure"], serde_json::Value::Null);
    assert_eq!(runs(&home), 2);
}

#[test]
fn claude_native_installs_the_release_the_person_saw_with_its_own_installer() {
    crate::test_support::isolated_env_test!();
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    install_codex(&home);
    let versions = home.join(".local/share/claude/versions");
    // Claude's installer adds the version beside the others and points the launcher at it.
    script(
        &versions.join("2.1.327"),
        r#"#!/bin/sh
printf '%s\n' "$@" > "$HOME/claude-args"
[ "$1" = install ] || exit 2
versions=$(dirname "$0")
cp "$0" "$versions/$2"
ln -sfn "$versions/$2" "$HOME/.local/bin/claude"
"#,
    );
    std::fs::create_dir_all(home.join(".local/bin")).unwrap();
    std::os::unix::fs::symlink(versions.join("2.1.327"), home.join(".local/bin/claude")).unwrap();
    std::env::set_var("CHARIOX_CLAUDE_BIN", home.join(".local/bin/claude"));
    let harness = LocalRouterTestHarness::new();
    let mut owner = harness.component_update_feed(true);
    let claude = component(&list(&harness), "claude").clone();
    assert_eq!(claude["install_method"], "standalone");
    another_kernel_checked(&home, claude["install_id"].as_str().unwrap(), "2.1.341");
    assert_eq!(component(&list(&harness), "claude")["status"], "available");

    apply(&harness, &claude["install_id"], "2.1.341");
    let updated = settled(&harness, &mut owner, &claude["install_id"]);
    assert_eq!(updated["status"], "current");
    assert_eq!(updated["installed_version"], "2.1.341");
    assert_eq!(
        std::fs::read_to_string(home.join("claude-args")).unwrap(),
        "install\n2.1.341\n"
    );
}

#[test]
fn opencode_homebrew_runs_official_opencode_upgrade_updater() {
    crate::test_support::isolated_env_test!();
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    install_codex(&home);
    let cellar = home.join("homebrew/Cellar/opencode");
    let old_bin = cellar.join("1.19.0/bin/opencode");
    // OpenCode's official updater (`opencode upgrade <version> --method brew`) upgrades the
    // Cellar version and repoints the launcher symlink.
    script(
        &old_bin,
        r#"#!/bin/sh
printf '%s\n' "$@" > "$HOME/opencode-args"
[ "$1" = upgrade ] || exit 2
[ "$3" = --method ] || exit 2
[ "$4" = brew ] || exit 2
next_bin="$HOME/homebrew/Cellar/opencode/$2/bin/opencode"
mkdir -p "$(dirname "$next_bin")"
cp "$0" "$next_bin"
ln -sfn "$next_bin" "$HOME/homebrew/bin/opencode"
"#,
    );
    std::fs::create_dir_all(home.join("homebrew/bin")).unwrap();
    std::os::unix::fs::symlink(&old_bin, home.join("homebrew/bin/opencode")).unwrap();
    std::env::set_var("CHARIOX_OPENCODE_BIN", home.join("homebrew/bin/opencode"));

    let harness = LocalRouterTestHarness::new();
    let mut owner = harness.component_update_feed(true);
    let opencode = component(&list(&harness), "opencode").clone();
    assert_eq!(opencode["install_method"], "homebrew");
    another_kernel_checked(&home, opencode["install_id"].as_str().unwrap(), "1.19.6");
    let available = component(&list(&harness), "opencode").clone();
    assert_eq!(available["status"], "available");
    assert_eq!(available["manual_instruction"], serde_json::Value::Null);

    apply(&harness, &opencode["install_id"], "1.19.6");
    let updated = settled(&harness, &mut owner, &opencode["install_id"]);
    assert_eq!(updated["status"], "current");
    assert_eq!(updated["installed_version"], "1.19.6");
    assert_eq!(
        std::fs::read_to_string(home.join("opencode-args")).unwrap(),
        "upgrade\n1.19.6\n--method\nbrew\n"
    );
}

#[test]
fn sibling_kernel_changes_reach_owner_feed_without_a_new_list() {
    crate::test_support::isolated_env_test!();
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    install_codex(&home);
    let harness = LocalRouterTestHarness::new();
    let mut owner = harness.component_update_feed(true);
    let initial = list(&harness);
    let codex_id = component(&initial, "codex")["install_id"]
        .as_str()
        .unwrap()
        .to_string();
    // Drain the initial registration event from the feed.
    assert!(owner.next_event().is_some());

    let (stop_watcher, watcher_task) = harness.start_provider_update_records_watcher();
    // Give notify watcher a brief moment to attach before the sibling writes.
    std::thread::sleep(Duration::from_millis(50));

    // Sibling kernel discovers a newer Codex release and writes the shared file.
    another_kernel_checked(&home, &codex_id, "0.177.1");
    let pushed = harness.block_on_test_task(async {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(KernelEvent::ComponentUpdatesChanged { entries }) = owner.next_event() {
                    if entries.iter().any(|entry| {
                        entry.install_id == codex_id
                            && entry.status == ComponentUpdateStatus::Available
                    }) {
                        return entries;
                    }
                }
                owner.changed().await;
            }
        })
        .await
        .expect("sibling-kernel update must reach this kernel's feed without another List")
    });
    assert_eq!(
        pushed
            .iter()
            .find(|entry| entry.install_id == codex_id)
            .and_then(|entry| entry.available_version.as_deref()),
        Some("0.177.1")
    );

    // Sibling kernel on the same machine skips the release; this kernel's feed sees Current without List.
    let machine_id = component(&initial, "codex")["machine_id"]
        .as_str()
        .unwrap()
        .to_string();
    let sibling = crate::provider_updates::ServingKernel::new(&home, &machine_id, "kernel-sibling");
    sibling.skip(&codex_id, "0.177.1").unwrap();
    let after_skip = harness.block_on_test_task(async {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(KernelEvent::ComponentUpdatesChanged { entries }) = owner.next_event() {
                    if entries.iter().any(|entry| {
                        entry.install_id == codex_id
                            && entry.status == ComponentUpdateStatus::Current
                    }) {
                        return entries;
                    }
                }
                owner.changed().await;
            }
        })
        .await
        .expect("sibling-kernel skip must reach this kernel's feed without another List")
    });
    assert_eq!(
        after_skip
            .iter()
            .find(|entry| entry.install_id == codex_id)
            .map(|entry| entry.status),
        Some(ComponentUpdateStatus::Current)
    );

    let _ = stop_watcher.send(true);
    let _ = harness.block_on_test_task(watcher_task);
}

/// Saving and backing up a protected slice are refused while its home holds `.config/chariox`
/// (`protected-layout.mjs`), so the kernel inside it must keep nothing there.
fn protected_slice() -> (PathBuf, PathBuf, PathBuf) {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    install_codex(&home);
    let private_root = home.join("slice-private");
    std::fs::create_dir_all(private_root.join("kernel")).unwrap();
    std::env::set_var("CHARIOX_SLICE_PRIVATE_ROOT", &private_root);
    let in_home = home.join(".config/chariox");
    let records = private_root.join("kernel/.config/chariox/provider-updates.json");
    (home, in_home, records)
}

/// Starts the kernel's part that follows the records and waits until `ready`, or five seconds.
fn started_until(harness: &LocalRouterTestHarness, ready: impl Fn() -> bool) {
    let (stop_watcher, watcher_task) = harness.start_provider_update_records_watcher();
    let end = std::time::Instant::now() + Duration::from_secs(5);
    while !ready() && std::time::Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = stop_watcher.send(true);
    let _ = harness.block_on_test_task(watcher_task);
}

#[test]
fn a_kernel_in_a_protected_slice_keeps_its_records_out_of_the_home() {
    crate::test_support::isolated_env_test!();
    let (_, in_home, records) = protected_slice();
    let harness = LocalRouterTestHarness::new();
    started_until(&harness, || records.parent().unwrap().exists());
    assert_eq!(component(&list(&harness), "codex")["status"], "current");
    assert!(!in_home.exists(), "the slice cannot be backed up");
    assert!(records.exists());
}

#[test]
fn records_an_older_kernel_left_in_a_protected_slices_home_move_with_their_skipped_release() {
    crate::test_support::isolated_env_test!();
    let (home, in_home, records) = protected_slice();
    // The kernel before this one kept them in the home.
    std::env::remove_var("CHARIOX_SLICE_PRIVATE_ROOT");
    let older = LocalRouterTestHarness::new();
    let rows = list(&older);
    let codex = component(&rows, "codex");
    let (codex_id, machine_id) = (&codex["install_id"], codex["machine_id"].as_str().unwrap());
    another_kernel_checked(&home, codex_id.as_str().unwrap(), "0.177.1");
    crate::provider_updates::ServingKernel::new(&home, machine_id, "kernel-older")
        .skip(codex_id.as_str().unwrap(), "0.177.1")
        .unwrap();
    drop(older);
    assert!(in_home.join("provider-updates.lock").exists());
    let left: serde_json::Value =
        serde_json::from_slice(&std::fs::read(in_home.join("provider-updates.json")).unwrap())
            .unwrap();

    std::env::set_var("CHARIOX_SLICE_PRIVATE_ROOT", home.join("slice-private"));
    let harness = LocalRouterTestHarness::new();
    started_until(&harness, || !in_home.exists());
    assert!(!in_home.exists(), "the slice cannot be backed up");
    let moved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&records).unwrap()).unwrap();
    let moved = &moved["installs"][codex_id.as_str().unwrap()];
    assert_eq!(moved["skipped_version"], "0.177.1");
    assert_eq!(moved["latest_version"], "0.177.1");
    // Clients keep the row with the higher revision.
    let revision = |records: &serde_json::Value| records["revision"].as_u64().unwrap();
    assert!(revision(moved) > revision(&left["installs"][codex_id.as_str().unwrap()]));
}

#[test]
fn whatever_else_is_in_that_folder_of_a_protected_slices_home_stays() {
    crate::test_support::isolated_env_test!();
    let (_, in_home, records) = protected_slice();
    std::fs::create_dir_all(&in_home).unwrap();
    for file in ["provider-updates.json", "provider-updates.lock", "token"] {
        std::fs::write(in_home.join(file), "{}").unwrap();
    }
    let harness = LocalRouterTestHarness::new();
    started_until(&harness, || !in_home.join("provider-updates.lock").exists());
    let left: Vec<_> = std::fs::read_dir(&in_home)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(left, ["token"]);
    assert!(records.parent().unwrap().exists());
}
