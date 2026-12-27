//! A kernel reuses the provider logins already on the machine, without a client asking.
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::time::Duration;

use crate::account_profile::{ProviderAccountAuthState, ProviderAccountProfile};
use crate::local::test_support::LocalRouterTestHarness;
use crate::local::{LocalDaemonRequest, LocalDaemonResponse};

const OWNER: &str = crate::session::DEFAULT_LOCAL_USER_ID;

/// A Claude CLI that reports who is signed in per configuration directory.
const FAKE_CLAUDE: &str = r#"#!/bin/sh
case "$1" in
  --version) printf 'Claude test version\n' ;;
  auth)
    case "${CLAUDE_CONFIG_DIR:-}" in
      *.claude-work) printf '%s\n' '{"loggedIn":true,"email":"bob@example.com","subscriptionType":"pro"}' ;;
      *.claude-signed-out) printf '%s\n' '{"loggedIn":false}' ;;
      *) printf '%s\n' '{"loggedIn":true,"email":"alice@example.com","subscriptionType":"max"}' ;;
    esac ;;
  *) exit 1 ;;
esac
"#;

/// A machine with one Claude login on it. Codex and OpenCode are not installed.
struct Machine {
    home: PathBuf,
}

impl Machine {
    fn new(label: &str) -> Self {
        let home = std::env::temp_dir().join(format!(
            "chariox-provider-discovery-{label}-{}-{}",
            std::process::id(),
            rand::random::<u32>()
        ));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
        let bin = home.join("fake-bin");
        std::fs::create_dir_all(&bin).unwrap();
        let claude = bin.join("claude");
        std::fs::write(&claude, FAKE_CLAUDE).unwrap();
        std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("HOME", &home);
        std::env::set_var("CHARIOX_CLAUDE_BIN", &claude);
        std::env::set_var("CHARIOX_CODEX_BIN", home.join("not-installed-codex"));
        std::env::set_var("CHARIOX_OPENCODE_BIN", home.join("not-installed-opencode"));
        for name in ["CODEX_HOME", "CLAUDE_CONFIG_DIR", "OPENCODE_CONFIG_DIR"] {
            std::env::remove_var(name);
        }
        Self { home }
    }

    /// Another Claude configuration directory of this user, as `claude` would create it.
    fn claude_config_dir(&self, name: &str, with_login: bool) -> PathBuf {
        let dir = self.home.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        if with_login {
            std::fs::write(dir.join(".credentials.json"), "{}").unwrap();
        }
        dir
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn request(value: serde_json::Value) -> LocalDaemonRequest {
    serde_json::from_value(value).expect("the request has the public shape")
}

fn claude_profiles(harness: &LocalRouterTestHarness) -> Vec<ProviderAccountProfile> {
    harness
        .runtime_state()
        .provider_account_profile_registry()
        .list(OWNER, Some("claude"))
        .unwrap()
}

fn default_claude(harness: &LocalRouterTestHarness) -> ProviderAccountProfile {
    claude_profiles(harness)
        .into_iter()
        .find(|profile| profile.is_default)
        .expect("a fresh kernel registers the machine's default Claude account")
}

#[test]
fn a_first_start_reuses_the_machine_login_and_warms_the_model_catalog() {
    crate::test_support::isolated_env_test!();
    let _machine = Machine::new("first-start");
    let harness = LocalRouterTestHarness::new();
    assert_eq!(
        default_claude(&harness).auth_state,
        ProviderAccountAuthState::Unknown
    );
    assert!(harness.warmed_default_catalog().is_none());

    harness.run_provider_discovery_pass();

    let profile = default_claude(&harness);
    assert_eq!(profile.auth_state, ProviderAccountAuthState::Authenticated);
    assert_eq!(
        profile.identity_summary.as_deref(),
        Some("alice@example.com")
    );
    let catalog = harness
        .warmed_default_catalog()
        .expect("the catalog is ready before any client asks for it");
    assert!(catalog
        .all
        .iter()
        .any(|provider| provider.id.starts_with("claude") && !provider.models.is_empty()));
}

#[test]
fn empty_native_defaults_start_servers_only_when_a_provider_is_requested() {
    crate::test_support::isolated_env_test!();
    let machine = Machine::new("empty-native-defaults");
    let starts = machine.home.join("server-starts");
    for (provider, variable) in [
        ("codex", "CHARIOX_CODEX_BIN"),
        ("opencode", "CHARIOX_OPENCODE_BIN"),
    ] {
        let executable = machine.home.join("fake-bin").join(provider);
        std::fs::write(
            &executable,
            format!(
                "#!/bin/sh\ncase \"$1\" in\n  --version) echo 'test version' ;;\n  auth) exit 0 ;;\n  app-server|serve) echo \"$1\" >> '{}' ; exit 1 ;;\n  *) exit 1 ;;\nesac\n",
                starts.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var(variable, executable);
    }
    let harness = LocalRouterTestHarness::new();

    harness.run_provider_discovery_pass();

    assert!(harness.warmed_default_catalog().is_some());
    assert!(
        !starts.exists(),
        "discovering and warming empty native defaults must not start provider servers"
    );
    for (provider, command) in [("codex", "app-server"), ("opencode", "serve")] {
        let _ = harness.dispatch(request(serde_json::json!({"GetProviderCatalog": {
            "provider": provider,
        }})));
        let launched = std::fs::read_to_string(&starts).unwrap();
        assert!(
            launched.lines().any(|line| line == command),
            "an explicit {provider} catalog request still starts its native server"
        );
    }

    std::fs::remove_file(&starts).unwrap();
    std::fs::write(machine.home.join(".codex/auth.json"), "{}").unwrap();
    harness.run_provider_discovery_pass();
    assert!(
        std::fs::read_to_string(&starts)
            .unwrap()
            .lines()
            .any(|line| line == "app-server"),
        "a native login appearing later is still checked by the official server"
    );
}

/// OpenCode's free models need no account, so an installed signed-out OpenCode is
/// offered in a client's broad catalog read. Offering them takes its server: the
/// kernel's own warm-up must not start it, the first client read does.
#[test]
fn an_installed_signed_out_opencode_starts_its_server_for_the_first_client_read_not_the_warm_up() {
    crate::test_support::isolated_env_test!();
    let machine = Machine::new("account-free-opencode");
    let starts = machine.home.join("server-starts");
    let executable = machine.home.join("fake-bin").join("opencode");
    std::fs::write(
        &executable,
        format!(
            "#!/bin/sh\ncase \"$1\" in\n  --version) echo 'test version' ;;\n  serve) echo serve >> '{}' ; exit 1 ;;\n  *) exit 1 ;;\nesac\n",
            starts.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("CHARIOX_OPENCODE_BIN", &executable);
    let harness = LocalRouterTestHarness::new();

    harness.run_provider_discovery_pass();

    assert!(
        harness.warmed_default_catalog().is_some(),
        "the warm-up still has a copy ready before any client asks"
    );
    assert!(
        !starts.exists(),
        "warming the catalog must not start OpenCode's server"
    );

    // The warmed copy is never fresh, so a client's read revalidates it, and that
    // read (not the warm-up) is what starts the account-free OpenCode server.
    let _ = harness.dispatch(request(serde_json::json!({"GetProviderCatalog": {}})));
    let started = std::time::Instant::now();
    while !starts.exists() && started.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        starts.exists(),
        "a client's broad catalog read starts the installed account-free OpenCode server"
    );
}

#[test]
fn a_second_kernel_on_the_machine_reuses_the_same_login_at_its_first_start() {
    crate::test_support::isolated_env_test!();
    let _machine = Machine::new("second-kernel");
    let first = LocalRouterTestHarness::new();
    first.run_provider_discovery_pass();
    let second = LocalRouterTestHarness::new();
    assert_eq!(
        default_claude(&second).auth_state,
        ProviderAccountAuthState::Unknown
    );

    second.run_provider_discovery_pass();

    let profile = default_claude(&second);
    assert_eq!(profile.auth_state, ProviderAccountAuthState::Authenticated);
    assert_eq!(
        profile.identity_summary.as_deref(),
        Some("alice@example.com")
    );
    assert!(second.warmed_default_catalog().is_some());
}

#[test]
fn a_login_one_kernel_linked_in_a_machine_location_is_found_by_another() {
    crate::test_support::isolated_env_test!();
    let machine = Machine::new("linked-location");
    let work = machine.claude_config_dir(".claude-work", false);
    let first = LocalRouterTestHarness::new();
    first.run_provider_discovery_pass();
    first
        .dispatch(request(serde_json::json!({"LinkProviderAccountProfile": {
            "provider": "claude", "label": "Work", "path": work.display().to_string(),
        }})))
        .unwrap();

    let second = LocalRouterTestHarness::new();
    second.run_provider_discovery_pass();

    let adopted = claude_profiles(&second)
        .into_iter()
        .find(|profile| profile.identity_summary.as_deref() == Some("bob@example.com"))
        .expect("the linked login is registered without any step in the second kernel");
    assert_eq!(adopted.auth_state, ProviderAccountAuthState::Authenticated);

    // Removing it again is the user's decision; the next pass does not undo it.
    second
        .dispatch(request(
            serde_json::json!({"RemoveProviderAccountProfile": {
                "provider": "claude", "account_profile": adopted.profile_id,
            }}),
        ))
        .unwrap();
    second.run_provider_discovery_pass();
    assert!(claude_profiles(&second)
        .iter()
        .all(|profile| profile.identity_summary.as_deref() != Some("bob@example.com")));
}

#[test]
fn other_claude_config_directories_holding_a_login_are_discovered() {
    crate::test_support::isolated_env_test!();
    let machine = Machine::new("claude-scan");
    machine.claude_config_dir(".claude-work", true);
    machine.claude_config_dir(".claude-signed-out", true);
    machine.claude_config_dir(".claude-never-logged-in", false);
    let harness = LocalRouterTestHarness::new();

    harness.run_provider_discovery_pass();

    let identities: Vec<_> = claude_profiles(&harness)
        .into_iter()
        .filter(|profile| profile.auth_state == ProviderAccountAuthState::Authenticated)
        .filter_map(|profile| profile.identity_summary)
        .collect();
    assert!(identities.contains(&"alice@example.com".to_string()));
    assert!(identities.contains(&"bob@example.com".to_string()));
    assert_eq!(
        claude_profiles(&harness).len(),
        2,
        "a signed-out or never-used directory is not registered"
    );
}

#[test]
fn a_profile_becoming_authenticated_changes_what_every_client_is_told() {
    crate::test_support::isolated_env_test!();
    let _machine = Machine::new("revision");
    let harness = LocalRouterTestHarness::new();
    harness.run_provider_discovery_pass();
    let snapshot = |known| match harness
        .dispatch(LocalDaemonRequest::GetClientCatalogSnapshot(
            crate::local::GetClientCatalogSnapshotRequest {
                scope: Default::default(),
                known,
            },
        ))
        .unwrap()
    {
        LocalDaemonResponse::ClientCatalogSnapshot { snapshot } => snapshot,
        other => panic!("unexpected response {other:?}"),
    };
    let before = snapshot(None);
    let (stop, task) = harness.spawn_provider_discovery();
    // Let the task's own first pass settle so only the change below is measured.
    std::thread::sleep(Duration::from_millis(500));
    let sequence = harness.client_catalog_change_sequence();

    // Signed out and back in outside every request handler that invalidates the catalog.
    let registry = harness
        .runtime_state()
        .provider_account_profile_registry()
        .clone();
    let profile = default_claude(&harness);
    registry
        .mark_logged_out(OWNER, "claude", &profile.profile_id)
        .unwrap();
    wait_until(|| harness.client_catalog_change_sequence() != sequence);

    let after = snapshot(Some(before.revisions.clone()));
    assert_ne!(
        after.revisions.provider_accounts,
        before.revisions.provider_accounts
    );
    let accounts = after.provider_accounts.expect("changed accounts are sent");
    assert!(accounts
        .iter()
        .any(|account| account.auth_state == ProviderAccountAuthState::NotConfigured));
    let _ = stop.send(true);
    harness.block_on_test_task(task).unwrap();
}

fn wait_until(mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(
            std::time::Instant::now() < deadline,
            "the kernel did not announce the change within 20 s"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn row1435_failed_and_known_catalog_snapshots_do_not_request_discovery_or_redundant_warmup() {
    crate::test_support::isolated_env_test!();
    let _machine = Machine::new("row1435-catalog-snapshots");
    let harness = LocalRouterTestHarness::new();

    // First discovery pass warms the default catalog cache.
    harness.run_provider_discovery_pass();
    assert!(harness.warmed_default_catalog().is_some());

    // A second discovery pass with no auth revision change or adopted profiles must
    // skip redundant background catalog warm-up.
    let projection = harness.with_app(|app| app.provider_catalog_projection_store());
    let key = crate::runtime::provider_catalog_control::provider_catalog_cache_key(
        OWNER,
        &Default::default(),
    );
    let revision = crate::runtime::provider_catalog_control::provider_catalog_revision(
        harness.runtime_state().provider_account_profile_registry(),
        &Default::default(),
    );
    let first = projection
        .warmed_at(&key, &revision)
        .expect("first warm-up");
    harness.run_provider_discovery_pass();
    assert_eq!(projection.warmed_at(&key, &revision), Some(first));
    assert!(projection.warmed_at(&key, "changed executable").is_none());
    harness.with_app_mut(|app| app.invalidate_provider_catalog_cache());
    assert!(projection.warmed_at(&key, &revision).is_none());
    harness.run_provider_discovery_pass();
    assert!(projection.warmed_at(&key, &revision).unwrap() > first);

    // A failing GetClientCatalogSnapshot (unknown account profile) must not request discovery.
    let registry = harness
        .runtime_state()
        .provider_account_profile_registry()
        .clone();
    let mut scope = crate::local::GetProviderCatalogRequest {
        provider: Some("claude".into()),
        ..Default::default()
    };
    scope
        .account_profiles
        .insert("claude".into(), "copy-nonexistent-profile".into());
    let err = harness.dispatch(LocalDaemonRequest::GetClientCatalogSnapshot(
        crate::local::GetClientCatalogSnapshotRequest { scope, known: None },
    ));
    assert!(err.is_err(), "unknown account profile must fail");
    let failed_triggered = harness.block_on_test_task(async {
        tokio::time::timeout(
            Duration::from_millis(50),
            registry.wait_for_discovery_request(),
        )
        .await
        .is_ok()
    });
    assert!(
        !failed_triggered,
        "failed catalog snapshot must not request provider discovery"
    );

    // Neither a fresh/reloaded snapshot (known: None) nor an incremental snapshot
    // (known: Some) may trigger machine provider discovery on unlock or page load.
    let cold = match harness
        .dispatch(LocalDaemonRequest::GetClientCatalogSnapshot(
            crate::local::GetClientCatalogSnapshotRequest {
                scope: Default::default(),
                known: None,
            },
        ))
        .unwrap()
    {
        LocalDaemonResponse::ClientCatalogSnapshot { snapshot } => snapshot,
        other => panic!("unexpected {other:?}"),
    };
    let cold_triggered = harness.block_on_test_task(async {
        tokio::select! {
            biased;
            () = registry.wait_for_discovery_request() => true,
            () = std::future::ready(()) => false,
        }
    });
    assert!(
        !cold_triggered,
        "catalog snapshot with known: None must not trigger provider discovery"
    );

    let _ = harness
        .dispatch(LocalDaemonRequest::GetClientCatalogSnapshot(
            crate::local::GetClientCatalogSnapshotRequest {
                scope: Default::default(),
                known: Some(cold.revisions),
            },
        ))
        .unwrap();
    let incremental_triggered = harness.block_on_test_task(async {
        tokio::select! {
            biased;
            () = registry.wait_for_discovery_request() => true,
            () = std::future::ready(()) => false,
        }
    });
    assert!(
        !incremental_triggered,
        "incremental catalog snapshot with known revisions must not trigger provider discovery"
    );
}

#[test]
fn row2336_unlock_and_reloaded_page_start_no_provider_binaries() {
    crate::test_support::isolated_env_test!();
    let machine = Machine::new("row2336-unlock-all-providers");
    let starts_log = machine.home.join("provider-starts.log");
    let bin = machine.home.join("fake-bin");

    // Fake `claude` that logs every invocation (`--version`, `auth`, etc.).
    let claude = bin.join("claude");
    std::fs::write(
        &claude,
        format!(
            "#!/bin/sh\nprintf 'claude %s\\n' \"$*\" >> '{}'\ncase \"$1\" in\n  --version) printf 'Claude test version\\n' ;;\n  auth)\n    case \"${{CLAUDE_CONFIG_DIR:-}}\" in\n      *.claude-outside) printf '%s\\n' '{{\"loggedIn\":true,\"email\":\"outside@example.com\",\"subscriptionType\":\"pro\"}}' ;;\n      *.claude-picker) printf '%s\\n' '{{\"loggedIn\":true,\"email\":\"picker@example.com\",\"subscriptionType\":\"pro\"}}' ;;\n      *) printf '%s\\n' '{{\"loggedIn\":true,\"email\":\"alice@example.com\",\"subscriptionType\":\"max\"}}' ;;\n    esac ;;\n  *) exit 1 ;;\nesac\n",
            starts_log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Fake `opencode` that logs every invocation (`--version`, `auth`, `stats`, `serve`, etc.)
    // and answers `serve` with a minimal `/provider` HTTP endpoint while delegating
    // `--version`, `auth`, and `stats` to the OpenCode 2 stand-in.
    let opencode_2 = crate::test_support::opencode_2::write_program(&bin);
    let opencode_serve = bin.join("opencode-serve.py");
    std::fs::write(
        &opencode_serve,
        r#"#!/usr/bin/env python3
import http.server, json, sys
port = int(sys.argv[sys.argv.index("--port") + 1])
body = json.dumps({"all": [{"id": "opencode", "name": "OpenCode", "models": {"big-pickle": {"id": "big-pickle", "name": "Big Pickle"}}}], "default": {}, "connected": ["opencode"]}).encode()
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200); self.send_header("Content-Type", "application/json"); self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body)
    def log_message(self, *args): pass
http.server.HTTPServer(("127.0.0.1", port), H).serve_forever()
"#,
    )
    .unwrap();
    std::fs::set_permissions(&opencode_serve, std::fs::Permissions::from_mode(0o755)).unwrap();
    let opencode = bin.join("opencode");
    std::fs::write(
        &opencode,
        format!(
            "#!/bin/sh\nprintf 'opencode %s\\n' \"$*\" >> '{}'\nif [ \"$1\" = \"serve\" ]; then\n  exec '{}' \"$@\"\nfi\nexec '{}' \"$@\"\n",
            starts_log.display(),
            opencode_serve.display(),
            opencode_2.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&opencode, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("CHARIOX_CLAUDE_BIN", &claude);
    std::env::set_var("CHARIOX_OPENCODE_BIN", &opencode);

    let harness = LocalRouterTestHarness::new();
    let registry = harness
        .runtime_state()
        .provider_account_profile_registry()
        .clone();
    let projection = harness.with_app(|app| app.provider_catalog_projection_store());

    // Seed an OpenCode machine login in the default profile's actual XDG_DATA_HOME
    // (non-Console key so no network probe runs).
    let default_opencode = registry
        .list(OWNER, Some("opencode"))
        .unwrap()
        .into_iter()
        .find(|profile| profile.is_default)
        .expect("default OpenCode profile registered");
    let opencode_env = registry
        .resolve_environment(OWNER, "opencode", &default_opencode.profile_id)
        .unwrap();
    let opencode_data = PathBuf::from(&opencode_env["XDG_DATA_HOME"]).join("opencode");
    std::fs::create_dir_all(&opencode_data).unwrap();
    std::fs::write(
        opencode_data.join("auth.json"),
        r#"{"openai":{"type":"api","key":"sk-test-row2336"}}"#,
    )
    .unwrap();

    // Initial boot discovery + warm-up (runs once when the kernel starts).
    harness.run_provider_discovery_pass();
    harness.block_on_test_task(projection.wait_for_refreshes_to_finish());
    assert_eq!(
        default_claude(&harness).auth_state,
        ProviderAccountAuthState::Authenticated
    );
    let default_opencode = registry
        .get(OWNER, "opencode", &default_opencode.profile_id)
        .unwrap();
    assert_eq!(
        default_opencode.auth_state,
        ProviderAccountAuthState::Authenticated
    );

    // Record a baseline catalog snapshot so the returning page holds known revisions,
    // and seed an OpenCode usage reading so on-demand usage refresh considers it stale.
    let initial = match harness
        .dispatch(LocalDaemonRequest::GetClientCatalogSnapshot(
            crate::local::GetClientCatalogSnapshotRequest {
                scope: Default::default(),
                known: None,
            },
        ))
        .unwrap()
    {
        LocalDaemonResponse::ClientCatalogSnapshot { snapshot } => snapshot,
        other => panic!("unexpected {other:?}"),
    };
    let cache_root = harness
        .block_on_test_task(harness.runtime_state().config_snapshot())
        .private_runtime_state_root();
    let worktree = crate::test_support::TestWorktree::new("row2336-unlock-pane");
    let (session, agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .unwrap()
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        other => panic!("expected session, got {other:?}"),
    };
    let pane_feed_request = || {
        LocalDaemonRequest::GetPaneFeed(crate::local::GetPaneFeedRequest {
            session_id: session.id().to_string(),
            agent_id: agent.id().to_string(),
        })
    };

    let now_ms = crate::session::unix_epoch_ms();
    let usage: crate::account_profile::ProviderAccountUsageSnapshot =
        serde_json::from_value(serde_json::json!({
            "profile_id": default_opencode.profile_id,
            "provider": "opencode",
            "availability": "available",
            "source": "opencode.local_stats",
            "observed_at_ms": now_ms,
            "meters": [{
                "meter_id": "local/tokens",
                "label": "Local tokens",
                "kind": "token_usage",
                "scope": "account",
                "used": 10.0,
                "unit": "tokens",
                "state": "healthy",
                "source": "opencode.local_stats",
                "observed_at_ms": now_ms
            }]
        }))
        .unwrap();
    registry
        .update_usage(OWNER, "opencode", &default_opencode.profile_id, usage)
        .unwrap();

    // Drain any discovery request from the initial cold snapshot above before starting
    // the post-boot loop, then age EVERY limit past its threshold (uptime-safe):
    // - catalog > 5 min (360s)
    // - discovery 5-min recheck cleared
    // - authenticated login 10-min recheck and 5-min usage stale threshold aged 11 min
    let _ = harness.block_on_test_task(async {
        tokio::select! {
            biased;
            () = registry.wait_for_discovery_request() => true,
            () = std::future::ready(()) => false,
        }
    });
    projection.age_all_for_test(Duration::from_secs(360));
    crate::provider::expire_opencode_catalog_cache_for_test(
        &cache_root,
        OWNER,
        &default_opencode.profile_id,
    );
    registry.clear_discovery_recheck_for_test();
    registry.age_profile_observations_for_test(11 * 60 * 1000);
    let _ = std::fs::write(&starts_log, "");

    let (stop_discovery, discovery_task) = harness.spawn_provider_discovery_after_boot_for_test();

    // Unlock A: returning page with known revisions + usage snapshot + Room pane feed.
    let _ = harness
        .dispatch(LocalDaemonRequest::GetClientCatalogSnapshot(
            crate::local::GetClientCatalogSnapshotRequest {
                scope: Default::default(),
                known: Some(initial.revisions),
            },
        ))
        .unwrap();
    let _ = harness
        .dispatch(LocalDaemonRequest::GetProviderUsageSnapshot(
            crate::local::GetProviderUsageSnapshotRequest {},
        ))
        .unwrap();
    let _ = harness.dispatch(pane_feed_request()).unwrap();
    harness.block_on_test_task(async {
        projection.wait_for_refreshes_to_finish().await;
        registry
            .wait_for_requested_discovery_passes_for_test()
            .await;
        projection.wait_for_refreshes_to_finish().await;
    });
    let returning_starts = std::fs::read_to_string(&starts_log).unwrap_or_default();

    // Unlock B: phone page reloaded after lock (known: None) with all limits again due.
    let _ = std::fs::write(&starts_log, "");
    projection.age_all_for_test(Duration::from_secs(360));
    crate::provider::expire_opencode_catalog_cache_for_test(
        &cache_root,
        OWNER,
        &default_opencode.profile_id,
    );
    registry.clear_discovery_recheck_for_test();
    registry.age_profile_observations_for_test(11 * 60 * 1000);
    let _ = harness
        .dispatch(LocalDaemonRequest::GetClientCatalogSnapshot(
            crate::local::GetClientCatalogSnapshotRequest {
                scope: Default::default(),
                known: None,
            },
        ))
        .unwrap();
    let _ = harness
        .dispatch(LocalDaemonRequest::GetProviderUsageSnapshot(
            crate::local::GetProviderUsageSnapshotRequest {},
        ))
        .unwrap();
    let _ = harness.dispatch(pane_feed_request()).unwrap();
    harness.block_on_test_task(async {
        projection.wait_for_refreshes_to_finish().await;
        registry
            .wait_for_requested_discovery_passes_for_test()
            .await;
        projection.wait_for_refreshes_to_finish().await;
    });
    let reloaded_starts = std::fs::read_to_string(&starts_log).unwrap_or_default();

    if !returning_starts.trim().is_empty() || !reloaded_starts.trim().is_empty() {
        let _ = stop_discovery.send(true);
        let _ = harness.block_on_test_task(discovery_task);
        panic!(
            "unlock must start 0 provider binaries (claude or opencode: auth, stats, version, serve).\n\
             returning page (known: Some + usage + pane feed) started:\n{returning_starts}\n\
             reloaded page (known: None + usage + pane feed) started:\n{reloaded_starts}"
        );
    }

    // Panel open (a) + (b): opening Accounts (`ListProviderAccountProfiles`) discovers an
    // outside terminal login AND renews stale usage figures (> 5 min).
    let _outside_dir = machine.claude_config_dir(".claude-outside", true);
    registry.clear_discovery_recheck_for_test();
    let _ = harness
        .dispatch(LocalDaemonRequest::ListProviderAccountProfiles(
            crate::local::ListProviderAccountProfilesRequest { provider: None },
        ))
        .unwrap();
    harness.block_on_test_task(async {
        registry
            .wait_for_requested_discovery_passes_for_test()
            .await;
        projection.wait_for_refreshes_to_finish().await;
    });
    assert!(
        claude_profiles(&harness)
            .iter()
            .any(|p| p.identity_summary.as_deref() == Some("outside@example.com")),
        "opening Accounts must discover an outside terminal login"
    );
    let usage_after_open = match harness
        .dispatch(LocalDaemonRequest::GetProviderUsageSnapshot(
            crate::local::GetProviderUsageSnapshotRequest {},
        ))
        .unwrap()
    {
        LocalDaemonResponse::ProviderUsageSnapshot { accounts } => accounts,
        other => panic!("unexpected {other:?}"),
    };
    let renewed_tokens = usage_after_open
        .iter()
        .find(|acct| acct.provider == "opencode" && acct.profile_id == default_opencode.profile_id)
        .and_then(|acct| {
            acct.usage
                .meters
                .iter()
                .find(|m| m.meter_id == "local/tokens")
        })
        .and_then(|m| m.used);
    assert_eq!(
        renewed_tokens,
        Some(1234.0),
        "opening Accounts/Usage must renew stale OpenCode usage from 10.0 to 1234.0"
    );

    // Panel open (a): opening Model Choice (`GetProviderCatalog`) also discovers an outside login.
    let _picker_dir = machine.claude_config_dir(".claude-picker", true);
    registry.clear_discovery_recheck_for_test();
    let _ = harness
        .dispatch(LocalDaemonRequest::GetProviderCatalog(
            crate::local::GetProviderCatalogRequest::default(),
        ))
        .unwrap();
    harness.block_on_test_task(async {
        registry
            .wait_for_requested_discovery_passes_for_test()
            .await;
        projection.wait_for_refreshes_to_finish().await;
    });
    let _ = stop_discovery.send(true);
    let _ = harness.block_on_test_task(discovery_task);
    assert!(
        claude_profiles(&harness)
            .iter()
            .any(|p| p.identity_summary.as_deref() == Some("picker@example.com")),
        "opening Model Choice must discover an outside terminal login"
    );
}

#[test]
fn row2362_cold_page_start_starts_no_provider_even_on_unseen_scopes_and_invalidation() {
    crate::test_support::isolated_env_test!();
    let machine = Machine::new("row2362-cold-page-start");
    let starts_log = machine.home.join("provider-starts.log");
    let bin = machine.home.join("fake-bin");
    let claude_model_file = machine.home.join("claude-model.txt");
    let opencode_model_file = machine.home.join("opencode-model.txt");
    std::fs::write(&claude_model_file, "claude-sonnet-5-5").unwrap();
    std::fs::write(&opencode_model_file, "model-v1").unwrap();

    let write_claude = |tag: &str| {
        let claude = bin.join("claude");
        std::fs::write(
            &claude,
            format!(
                "#!/bin/sh\n# {tag}\nprintf 'claude %s\\n' \"$*\" >> '{}'\ncase \"$1\" in\n  --version) printf 'Claude test version\\n' ;;\n  auth) printf '%s\\n' '{{\"loggedIn\":true,\"email\":\"alice@example.com\",\"subscriptionType\":\"max\"}}' ;;\n  -p)\n    model=$(cat '{}')\n    target_dir=\"${{CLAUDE_CONFIG_DIR:-$HOME/.claude}}\"\n    mkdir -p \"$target_dir\"\n    printf '{{\"numStartups\":%s,\"tag\":\"{tag}\"}}\\n' \"$$\" > \"$target_dir/.claude.json\"\n    printf '{{\"numStartups\":%s,\"tag\":\"{tag}\"}}\\n' \"$$\" > \"$HOME/.claude.json\"\n    cat >/dev/null\n    printf '{{\"type\":\"control_response\",\"response\":{{\"request_id\":\"chariox-catalog\",\"subtype\":\"success\",\"response\":{{\"models\":[{{\"value\":\"default\",\"resolvedModel\":\"%s\",\"displayName\":\"Default\"}},{{\"value\":\"sonnet\",\"resolvedModel\":\"%s\",\"displayName\":\"Model %s\"}}]}}}}}}\\n' \"$model\" \"$model\" \"$model\"\n    ;;\n  *) exit 1 ;;\nesac\n",
                starts_log.display(),
                claude_model_file.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        claude
    };
    let claude = write_claude("v1");

    let opencode_2 = crate::test_support::opencode_2::write_program(&bin);
    let opencode_serve = bin.join("opencode-serve.py");
    std::fs::write(
        &opencode_serve,
        format!(
            r#"#!/usr/bin/env python3
import http.server, json, os, pathlib, sys
cache_home = pathlib.Path(os.environ.get("XDG_CACHE_HOME", os.path.expanduser("~/.cache"))) / "opencode"
cache_home.mkdir(parents=True, exist_ok=True)
(cache_home / "models.json").write_text(json.dumps({{"pid": os.getpid()}}))
model_file = pathlib.Path({model_file:?})
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        m = model_file.read_text().strip()
        if self.path == "/api/info":
            body = {{"version": "2.6.7", "pid": os.getpid()}}
        elif self.path == "/api/provider":
            body = {{"data": [{{"id": "opencode", "name": "OpenCode"}}]}}
        elif self.path == "/api/model":
            body = {{"data": [{{"id": m, "modelID": m, "providerID": "opencode", "name": m, "status": "active", "enabled": True, "variants": []}}]}}
        elif self.path == "/api/model/default":
            body = {{"data": {{"id": m, "modelID": m, "providerID": "opencode", "name": m, "status": "active", "enabled": True, "variants": []}}}}
        else:
            self.send_response(404); self.end_headers(); return
        raw = json.dumps(body).encode()
        self.send_response(200); self.send_header("Content-Type", "application/json"); self.send_header("Content-Length", str(len(raw))); self.end_headers(); self.wfile.write(raw)
    def log_message(self, *args): pass
srv = http.server.HTTPServer(("127.0.0.1", 0), H)
port = srv.server_address[1]
print(f"server listening on http://127.0.0.1:{{port}}", flush=True)
srv.serve_forever()
"#,
            model_file = opencode_model_file.display().to_string(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&opencode_serve, std::fs::Permissions::from_mode(0o755)).unwrap();
    let write_opencode = |tag: &str| {
        let opencode = bin.join("opencode");
        std::fs::write(
            &opencode,
            format!(
                "#!/bin/sh\n# {tag}\nprintf 'opencode %s\\n' \"$*\" >> '{}'\nif [ \"$1\" = \"serve\" ]; then\n  exec '{}' \"$@\"\nfi\nexec '{}' \"$@\"\n",
                starts_log.display(),
                opencode_serve.display(),
                opencode_2.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&opencode, std::fs::Permissions::from_mode(0o755)).unwrap();
        opencode
    };
    let opencode = write_opencode("v1");
    std::env::set_var("CHARIOX_CLAUDE_BIN", &claude);
    std::env::set_var("CHARIOX_OPENCODE_BIN", &opencode);

    let harness = LocalRouterTestHarness::new();
    let registry = harness
        .runtime_state()
        .provider_account_profile_registry()
        .clone();
    let projection = harness.with_app(|app| app.provider_catalog_projection_store());

    let default_opencode = registry
        .list(OWNER, Some("opencode"))
        .unwrap()
        .into_iter()
        .find(|profile| profile.is_default)
        .expect("default OpenCode profile registered");
    let opencode_env = registry
        .resolve_environment(OWNER, "opencode", &default_opencode.profile_id)
        .unwrap();
    let opencode_data = PathBuf::from(&opencode_env["XDG_DATA_HOME"]).join("opencode");
    std::fs::create_dir_all(&opencode_data).unwrap();
    std::fs::write(
        opencode_data.join("auth.json"),
        r#"{"openai":{"type":"api","key":"sk-test-row2362"}}"#,
    )
    .unwrap();

    // Initial boot discovery + warmup.
    harness.run_provider_discovery_pass();
    harness.block_on_test_task(projection.wait_for_refreshes_to_finish());

    let cache_root = harness
        .block_on_test_task(harness.runtime_state().config_snapshot())
        .private_runtime_state_root();
    let claude_scope = crate::local::GetProviderCatalogRequest {
        provider: Some("claude-p".to_string()),
        account_profiles: std::collections::BTreeMap::from([(
            "claude".to_string(),
            "default".to_string(),
        )]),
        ..Default::default()
    };
    let opencode_scope = crate::local::GetProviderCatalogRequest {
        provider: Some("opencode".to_string()),
        account_profiles: std::collections::BTreeMap::from([(
            "opencode".to_string(),
            default_opencode.profile_id.clone(),
        )]),
        ..Default::default()
    };

    // 1. Cold page start requesting unseen scoped catalogs (what agent-settings /
    //    new-room-prompt-settings send on page mount) must start 0 provider binaries.
    let _ = std::fs::write(&starts_log, "");
    for scope in [
        crate::local::GetProviderCatalogRequest::default(),
        claude_scope.clone(),
        opencode_scope.clone(),
    ] {
        let resp = harness
            .dispatch(LocalDaemonRequest::GetClientCatalogSnapshot(
                crate::local::GetClientCatalogSnapshotRequest { scope, known: None },
            ))
            .unwrap();
        let LocalDaemonResponse::ClientCatalogSnapshot { snapshot } = resp else {
            panic!("expected ClientCatalogSnapshot");
        };
        assert!(snapshot.provider_catalog.is_some());
    }
    harness.block_on_test_task(projection.wait_for_refreshes_to_finish());
    let scoped_starts = std::fs::read_to_string(&starts_log).unwrap_or_default();
    assert!(
        scoped_starts.trim().is_empty(),
        "cold page start on unseen scopes must start 0 provider binaries, got:\n{scoped_starts}"
    );

    // 2. Cold page start after projection invalidation, expired cache, and binary upgrade
    //    must STILL start 0 provider binaries and serve the stored list.
    crate::provider::invalidate_opencode_account_endpoint(OWNER, &default_opencode.profile_id);
    projection.invalidate();
    crate::provider::expire_opencode_catalog_cache_for_test(
        &cache_root,
        OWNER,
        &default_opencode.profile_id,
    );
    std::fs::write(&claude_model_file, "claude-opus-5-6").unwrap();
    std::fs::write(&opencode_model_file, "model-v2").unwrap();
    let _ = write_claude("v2-upgraded-longer");
    let _ = write_opencode("v2-upgraded-longer");
    let _ = std::fs::write(&starts_log, "");

    let cold_after_upgrade = match harness
        .dispatch(LocalDaemonRequest::GetClientCatalogSnapshot(
            crate::local::GetClientCatalogSnapshotRequest {
                scope: Default::default(),
                known: None,
            },
        ))
        .unwrap()
    {
        LocalDaemonResponse::ClientCatalogSnapshot { snapshot } => snapshot,
        other => panic!("unexpected {other:?}"),
    };
    let _ = harness
        .dispatch(LocalDaemonRequest::GetClientCatalogSnapshot(
            crate::local::GetClientCatalogSnapshotRequest {
                scope: claude_scope.clone(),
                known: None,
            },
        ))
        .unwrap();
    let _ = harness
        .dispatch(LocalDaemonRequest::GetClientCatalogSnapshot(
            crate::local::GetClientCatalogSnapshotRequest {
                scope: Default::default(),
                known: Some(cold_after_upgrade.revisions),
            },
        ))
        .unwrap();
    harness.block_on_test_task(projection.wait_for_refreshes_to_finish());
    let after_upgrade_starts = std::fs::read_to_string(&starts_log).unwrap_or_default();
    assert!(
        after_upgrade_starts.trim().is_empty(),
        "cold page start after invalidation/upgrade must start 0 provider binaries, got:\n{after_upgrade_starts}"
    );
    let stored = cold_after_upgrade.provider_catalog.expect("stored catalog");
    assert!(
        stored
            .all
            .iter()
            .any(|p| p.id == "claude-p" && !p.models.is_empty()),
        "cold page start must show stored Claude models"
    );

    // 3. Explicit model picker open (`GetProviderCatalog`) refreshes live with at most
    //    1 probe per provider even across concurrent scopes.
    let _ = std::fs::write(&starts_log, "");
    let seq = projection.change_sequence();
    let _ = harness
        .dispatch(LocalDaemonRequest::GetProviderCatalog(
            crate::local::GetProviderCatalogRequest::default(),
        ))
        .unwrap();
    let _ = harness
        .dispatch(LocalDaemonRequest::GetProviderCatalog(claude_scope))
        .unwrap();
    harness.block_on_test_task(async {
        let _ = tokio::time::timeout(
            Duration::from_secs(15),
            projection.wait_for_change_after(seq),
        )
        .await;
        projection.wait_for_refreshes_to_finish().await;
    });
    let picker_starts = std::fs::read_to_string(&starts_log).unwrap_or_default();
    let claude_probes = picker_starts
        .lines()
        .filter(|line| line.starts_with("claude -p"))
        .count();
    let opencode_serves = picker_starts
        .lines()
        .filter(|line| line.starts_with("opencode serve"))
        .count();
    assert_eq!(
        claude_probes, 1,
        "picker open across default + scoped Claude must run exactly 1 claude -p probe, got:\n{picker_starts}"
    );
    assert_eq!(
        opencode_serves, 1,
        "picker open must run exactly 1 opencode serve, got:\n{picker_starts}"
    );

    let refreshed = match harness
        .dispatch(LocalDaemonRequest::GetProviderCatalog(
            crate::local::GetProviderCatalogRequest::default(),
        ))
        .unwrap()
    {
        LocalDaemonResponse::ProviderCatalog { catalog } => catalog,
        other => panic!("unexpected {other:?}"),
    };
    assert!(
        refreshed
            .all
            .iter()
            .any(|p| p.id == "claude-p" && p.models.contains_key("claude-opus-5-6")),
        "picker refresh must surface updated Claude model claude-opus-5-6"
    );
    assert!(
        refreshed
            .all
            .iter()
            .any(|p| p.id == "opencode" && p.models.contains_key("model-v2")),
        "picker refresh must surface updated OpenCode model model-v2"
    );
}

fn signed_out_opencode(label: &str) -> (Machine, LocalRouterTestHarness, PathBuf) {
    let machine = Machine::new(label);
    std::env::set_var("CHARIOX_CLAUDE_BIN", machine.home.join("absent-claude"));
    let bin = machine.home.join("fake-bin");
    let cli = crate::test_support::opencode_2::write_program(&bin);
    let executable = bin.join("opencode");
    let starts = machine.home.join("starts");
    std::fs::write(&executable, format!(
        "#!/bin/sh\necho \"$1\" >> '{}'\nif [ \"$1\" = serve ]; then exit 1; fi\nexec '{}' \"$@\"\n",
        starts.display(), cli.display()
    )).unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("CHARIOX_OPENCODE_BIN", executable);
    let harness = LocalRouterTestHarness::new();
    harness.run_provider_discovery_pass();
    assert!(harness
        .warmed_default_catalog()
        .unwrap()
        .connected
        .is_empty());
    std::fs::write(&starts, "").unwrap();
    (machine, harness, starts)
}

fn page_models(harness: &LocalRouterTestHarness) -> crate::provider::OpenCodeProviderCatalog {
    let response = harness
        .dispatch(LocalDaemonRequest::GetClientCatalogSnapshot(
            crate::local::GetClientCatalogSnapshotRequest {
                scope: Default::default(),
                known: None,
            },
        ))
        .unwrap();
    let LocalDaemonResponse::ClientCatalogSnapshot { snapshot } = response else {
        panic!("expected client catalog snapshot")
    };
    snapshot.provider_catalog.unwrap()
}

#[test]
fn row2362_signed_out_first_page_discovers_once_even_when_the_server_fails() {
    crate::test_support::isolated_env_test!();
    let (_machine, harness, starts) = signed_out_opencode("first-page");
    let projection = harness.with_app(|app| app.provider_catalog_projection_store());
    for _ in 0..6 {
        let _ = page_models(&harness);
        harness.block_on_test_task(projection.wait_for_refreshes_to_finish());
    }
    let log = std::fs::read_to_string(starts).unwrap();
    assert_eq!(
        log.lines().filter(|line| *line == "serve").count(),
        1,
        "{log}"
    );
}

#[test]
fn row2362_signed_out_empty_warmup_reads_disk_and_keeps_models_on_empty_refresh() {
    crate::test_support::isolated_env_test!();
    let (_machine, harness, starts) = signed_out_opencode("returning-page");
    let registry = harness
        .runtime_state()
        .provider_account_profile_registry()
        .clone();
    let profile = registry
        .list(OWNER, Some("opencode"))
        .unwrap()
        .into_iter()
        .find(|p| p.is_default)
        .unwrap();
    let environment = registry
        .resolve_environment(OWNER, "opencode", &profile.profile_id)
        .unwrap();
    let root = harness
        .block_on_test_task(harness.runtime_state().config_snapshot())
        .private_runtime_state_root();
    crate::provider::load_or_fetch_opencode_catalog_with_max_age(
        &root, OWNER, &profile.profile_id, &environment, None, || Ok(serde_json::from_value(serde_json::json!({
            "all": [{"id":"opencode","name":"OpenCode","models":{"big-pickle":{"id":"big-pickle","name":"Big Pickle"}}}],
            "default":{}, "connected":["opencode"]
        })).unwrap())
    ).unwrap();
    crate::provider::expire_opencode_catalog_cache_for_test(&root, OWNER, &profile.profile_id);
    let first = page_models(&harness);
    assert!(first.connected.iter().any(|id| id == "opencode"));
    assert!(first
        .all
        .iter()
        .any(|p| p.models.contains_key("big-pickle")));
    assert_eq!(std::fs::read_to_string(&starts).unwrap(), "");
    let projection = harness.with_app(|app| app.provider_catalog_projection_store());
    let _ = harness
        .dispatch(request(serde_json::json!({"GetProviderCatalog": {}})))
        .unwrap();
    harness.block_on_test_task(projection.wait_for_refreshes_to_finish());
    assert!(std::fs::read_to_string(starts)
        .unwrap()
        .lines()
        .any(|line| line == "serve"));
    assert_eq!(page_models(&harness), first);
}
