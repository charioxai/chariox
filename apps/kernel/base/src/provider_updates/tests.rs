// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! The kernels of one machine share each install's release check and skip, and the person is
//! offered a newer release only where the install method allows it.
use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::{newer, Registries, ServingKernel};
use crate::local::{ComponentId, ComponentUpdateEntry, ComponentUpdateStatus, InstallMethod};

const MACHINE: &str = "machine-test";

/// An npm registry and Homebrew API on loopback, answering the paths they publish.
#[derive(Clone)]
struct Registry {
    base: String,
    documents: Arc<Mutex<BTreeMap<String, String>>>,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Registry {
    fn start() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let registry = Self {
            base: format!("http://{}", listener.local_addr().unwrap()),
            documents: Arc::default(),
            requests: Arc::default(),
        };
        let serving = registry.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request_line = String::new();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                reader.read_line(&mut request_line).unwrap();
                let mut header = String::new();
                while reader.read_line(&mut header).unwrap() > 2 {
                    header.clear();
                }
                let path = request_line
                    .split(' ')
                    .nth(1)
                    .unwrap_or_default()
                    .to_string();
                serving.requests.lock().unwrap().push(path.clone());
                let answer = match serving.documents.lock().unwrap().get(&path) {
                    Some(body) => format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    ),
                    None => "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                        .to_string(),
                };
                stream.write_all(answer.as_bytes()).unwrap();
            }
        });
        registry
    }

    fn publish(&self, path: &str, body: &str) {
        self.documents
            .lock()
            .unwrap()
            .insert(path.into(), body.into());
    }

    fn withdraw(&self, path: &str) {
        self.documents.lock().unwrap().remove(path);
    }

    fn request_count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    fn registries(&self) -> Registries {
        Registries::at(&self.base)
    }
}

const CODEX_TAGS: &str = "/-/package/@openai/codex/dist-tags";
const CLAUDE_TAGS: &str = "/-/package/@anthropic-ai/claude-code/dist-tags";
const OPENCODE_FORMULA: &str = "/api/formula/opencode.json";

fn executable(path: &Path) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.to_path_buf()
}

/// Codex from npm, OpenCode from a Homebrew formula, Claude's native installer and an
/// Antigravity binary nothing proves the installer of, each launched by its override.
fn install_providers(home: &Path) {
    let codex = home.join("npm/lib/node_modules/@openai/codex");
    std::fs::create_dir_all(&codex).unwrap();
    std::fs::write(
        codex.join("package.json"),
        r#"{"name":"@openai/codex","version":"0.170.0"}"#,
    )
    .unwrap();
    for (variable, path) in [
        ("CHARIOX_CODEX_BIN", codex.join("bin/codex.js")),
        (
            "CHARIOX_OPENCODE_BIN",
            home.join("homebrew/Cellar/opencode/1.19.0/bin/opencode"),
        ),
        (
            "CHARIOX_CLAUDE_BIN",
            home.join(".local/share/claude/versions/2.1.327"),
        ),
        ("CHARIOX_ANTIGRAVITY_BIN", home.join(".local/bin/agy")),
    ] {
        std::env::set_var(variable, executable(&path));
    }
}

fn publish_releases(registry: &Registry) {
    registry.publish(
        CODEX_TAGS,
        r#"{"latest":"0.177.1","beta":"0.178.0-alpha.1"}"#,
    );
    registry.publish(CLAUDE_TAGS, r#"{"stable":"2.1.332","latest":"2.1.341"}"#);
    registry.publish(
        OPENCODE_FORMULA,
        r#"{"name":"opencode","versions":{"stable":"1.19.6"}}"#,
    );
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").expect("the isolated test has a HOME"))
}

fn row(entries: &[ComponentUpdateEntry], component: ComponentId) -> &ComponentUpdateEntry {
    entries
        .iter()
        .find(|entry| entry.component_id == component)
        .unwrap_or_else(|| panic!("no {component:?} row in {entries:?}"))
}

#[test]
fn a_check_offers_each_newer_release_the_way_its_install_method_allows() {
    crate::test_support::isolated_env_test!();
    let home = home();
    install_providers(&home);
    let registry = Registry::start();
    publish_releases(&registry);
    let first = ServingKernel::new(&home, MACHINE, "kernel-a");

    let listed = first.list().unwrap();
    assert!(listed.changed, "the first list records the installs");
    assert_eq!(
        listed.entries.len(),
        5,
        "four provider installs and this kernel"
    );
    assert!(listed.entries.iter().all(|entry| {
        entry.status == ComponentUpdateStatus::Current
            && entry.available_version.is_none()
            && entry.last_checked_at_ms.is_none()
            && entry.machine_id == MACHINE
            && entry.install_id.starts_with("install-")
            && !entry.install_id.contains('/')
    }));

    let checked = first.check(&registry.registries(), 60_000).unwrap();
    assert!(checked.changed);
    let codex = row(&checked.entries, ComponentId::Codex);
    assert_eq!(codex.install_method, InstallMethod::Npm);
    assert_eq!(codex.installed_version.as_deref(), Some("0.170.0"));
    assert_eq!(codex.available_version.as_deref(), Some("0.177.1"));
    assert_eq!(codex.status, ComponentUpdateStatus::Available);
    assert_eq!(codex.manual_instruction, None);
    assert!(codex.last_checked_at_ms.is_some());
    assert_eq!(
        codex.revision,
        row(&listed.entries, ComponentId::Codex).revision + 1
    );
    let claude = row(&checked.entries, ComponentId::Claude);
    assert_eq!(claude.install_method, InstallMethod::Standalone);
    assert_eq!(claude.available_version.as_deref(), Some("2.1.341"));
    assert_eq!(claude.status, ComponentUpdateStatus::Available);
    let opencode = row(&checked.entries, ComponentId::Opencode);
    assert_eq!(opencode.install_method, InstallMethod::Homebrew);
    assert_eq!(opencode.available_version.as_deref(), Some("1.19.6"));
    assert_eq!(opencode.status, ComponentUpdateStatus::Available);
    assert_eq!(opencode.manual_instruction, None);
    let antigravity = row(&checked.entries, ComponentId::Antigravity);
    assert_eq!(antigravity.install_method, InstallMethod::Unknown);
    assert_eq!(antigravity.installed_version, None);
    assert_eq!(antigravity.status, ComponentUpdateStatus::Current);
    assert_eq!(antigravity.last_checked_at_ms, None);
    assert_eq!(
        registry.request_count(),
        3,
        "an unknown install is never checked"
    );

    // A second kernel launching from the same installs shares their rows and their check.
    let second = ServingKernel::new(&home, MACHINE, "kernel-b");
    let shared = second.check(&registry.registries(), 60_000).unwrap();
    assert_eq!(registry.request_count(), 3, "a fresh check is not repeated");
    let codex = row(&shared.entries, ComponentId::Codex);
    assert_eq!(
        codex.install_id,
        row(&checked.entries, ComponentId::Codex).install_id
    );
    assert_eq!(codex.available_version.as_deref(), Some("0.177.1"));
    assert_eq!(codex.serving_kernel_ids, ["kernel-a", "kernel-b"]);
}

#[test]
fn a_skipped_release_stays_hidden_until_a_newer_one_and_a_failed_check_keeps_the_last() {
    crate::test_support::isolated_env_test!();
    let home = home();
    install_providers(&home);
    let registry = Registry::start();
    publish_releases(&registry);
    let first = ServingKernel::new(&home, MACHINE, "kernel-a");
    let second = ServingKernel::new(&home, MACHINE, "kernel-b");
    second.list().unwrap();
    let checked = first.check(&registry.registries(), 60_000).unwrap();
    let codex = row(&checked.entries, ComponentId::Codex).clone();

    let stale = first.skip(&codex.install_id, "0.177.0").unwrap();
    assert!(
        !stale.changed,
        "a release the person did not see is not skipped"
    );
    assert_eq!(row(&stale.entries, ComponentId::Codex), &codex);

    let skipped = first.skip(&codex.install_id, "0.177.1").unwrap();
    assert!(skipped.changed);
    let row_after_skip = row(&skipped.entries, ComponentId::Codex);
    assert_eq!(row_after_skip.status, ComponentUpdateStatus::Current);
    assert_eq!(row_after_skip.available_version, None);
    assert_eq!(row_after_skip.revision, codex.revision + 1);
    assert_eq!(
        row(&second.list().unwrap().entries, ComponentId::Codex).status,
        ComponentUpdateStatus::Current,
        "every kernel serving the install hides the skipped release"
    );

    registry.publish(CODEX_TAGS, r#"{"latest":"0.178.0"}"#);
    let newer_release = second.check(&registry.registries(), 0).unwrap();
    let codex_row = row(&newer_release.entries, ComponentId::Codex);
    assert_eq!(codex_row.status, ComponentUpdateStatus::Available);
    assert_eq!(codex_row.available_version.as_deref(), Some("0.178.0"));

    registry.withdraw(CODEX_TAGS);
    let failed = second.check(&registry.registries(), 0).unwrap();
    assert_eq!(
        row(&failed.entries, ComponentId::Codex),
        codex_row,
        "a failed read keeps the last answer and its time"
    );

    let unknown = first.skip("install-elsewhere", "1.0.0").unwrap_err();
    assert!(
        matches!(&unknown, crate::error::DaemonError::MachineRequest { code, .. } if code == "component_install_not_served"),
        "{unknown}"
    );
}

#[test]
fn only_a_higher_dotted_release_is_newer() {
    assert!(newer("0.177.1", "0.170.0"));
    assert!(newer("1.10.0", "1.9.9"));
    assert!(!newer("2.1.327", "2.1.327"));
    assert!(!newer("2.1.300", "2.1.327"));
    assert!(!newer("0.178.0-alpha.1", "0.170.0"));
    assert!(!newer("1.0.0", "unknown"));
}

#[test]
fn row_2317_versions_with_an_ending_are_ranked_among_themselves() {
    let ascending = [
        "0.1.0-staging.9",
        "0.1.0-staging.16",
        "0.1.0",
        "0.1.1-staging.1",
        "0.1.1-staging.1.1",
        "0.1.1",
    ];
    for (index, lower) in ascending.iter().enumerate() {
        assert!(!newer(lower, lower), "{lower}");
        for higher in &ascending[index + 1..] {
            assert!(!newer(lower, higher), "{lower} over {higher}");
            // Who runs a plain release is never offered a pre-release.
            let offered = !higher.contains('-') || lower.contains('-');
            assert_eq!(newer(higher, lower), offered, "{higher} over {lower}");
        }
    }
    for unreadable in [
        "0.1.1-",
        "0.1.1-staging..1",
        "0.1.1-a/b",
        "-staging.1",
        "0.1.x",
    ] {
        assert!(!newer(unreadable, "0.1.0-staging.1"), "{unreadable}");
        assert!(!newer("9.0.0", unreadable), "{unreadable}");
    }
}

#[test]
fn row_1519_provider_stays_applying_in_updates_list_while_npm_swaps_install_folder() {
    crate::test_support::isolated_env_test!();
    let home = home();
    install_providers(&home);
    let registry = Registry::start();
    publish_releases(&registry);
    let first = ServingKernel::new(&home, MACHINE, "kernel-a");
    let second = ServingKernel::new(&home, MACHINE, "kernel-b");

    let checked = first.check(&registry.registries(), 60_000).unwrap();
    second.list().unwrap();
    let codex = row(&checked.entries, ComponentId::Codex).clone();
    assert_eq!(codex.install_method, InstallMethod::Npm);
    assert_eq!(codex.status, ComponentUpdateStatus::Available);

    let (applied, update) = first.apply(&codex.install_id, "0.177.1").unwrap();
    assert!(update.is_some(), "first apply starts the update");
    assert_eq!(
        row(&applied.entries, ComponentId::Codex).status,
        ComponentUpdateStatus::Applying
    );

    // Simulate npm moving the provider package folder aside while installing the new version.
    let codex_dir = home.join("npm/lib/node_modules/@openai/codex");
    let staging_dir = home.join("npm/lib/node_modules/@openai/.codex-swapping");
    std::fs::rename(&codex_dir, &staging_dir).unwrap();

    for (label, outcome) in [
        ("first.list", first.list().unwrap()),
        ("second.list", second.list().unwrap()),
        (
            "first.check",
            first.check(&registry.registries(), 0).unwrap(),
        ),
    ] {
        let entry = row(&outcome.entries, ComponentId::Codex);
        assert_eq!(
            entry.install_id, codex.install_id,
            "{label}: install_id must stay stable during npm swap"
        );
        assert_eq!(
            entry.status,
            ComponentUpdateStatus::Applying,
            "{label}: provider must stay in updates list as Applying during npm swap"
        );
        assert_eq!(entry.available_version.as_deref(), Some("0.177.1"));
        assert_eq!(entry.installed_version.as_deref(), Some("0.170.0"));
        assert_eq!(entry.install_method, InstallMethod::Npm);
        assert_eq!(entry.serving_kernel_ids, ["kernel-a", "kernel-b"]);
    }

    // Re-applying while npm is mid-swap must be a no-op returning the Applying entry, not not-served.
    let (again, second_update) = first.apply(&codex.install_id, "0.177.1").unwrap();
    assert!(second_update.is_none());
    assert_eq!(
        row(&again.entries, ComponentId::Codex).status,
        ComponentUpdateStatus::Applying
    );

    // Restore the folder with the updated release version and verify it settles to Current.
    std::fs::rename(&staging_dir, &codex_dir).unwrap();
    std::fs::write(
        codex_dir.join("package.json"),
        r#"{"name":"@openai/codex","version":"0.177.1"}"#,
    )
    .unwrap();
    let settled = first.list().unwrap();
    let final_entry = row(&settled.entries, ComponentId::Codex);
    assert_eq!(final_entry.install_id, codex.install_id);
    assert_eq!(final_entry.status, ComponentUpdateStatus::Current);
    assert_eq!(final_entry.installed_version.as_deref(), Some("0.177.1"));
    assert_eq!(final_entry.available_version, None);
}
