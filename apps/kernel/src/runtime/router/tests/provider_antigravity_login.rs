//! Antigravity second-account login isolation, code input prompt, and failure reporting.
use super::*;
use base64::Engine as _;
use std::os::unix::fs::PermissionsExt;

fn write_fake_antigravity_binary(
    path: &std::path::Path,
    expected_code_1: &str,
    expected_code_2: &str,
) {
    let script = format!(
        r#"#!/bin/sh
set -eu
if [ "$1" != "acp" ]; then
  echo "unexpected subcommand: $1" >&2
  exit 2
fi
shift
gemini_dir=""
app_data_dir=""
login_mode=0
while [ "$#" -gt 0 ]; do
  case "$1" in
    --gemini-dir)
      shift
      gemini_dir="$1"
      ;;
    --app-data-dir)
      shift
      app_data_dir="$1"
      ;;
    --login)
      login_mode=1
      ;;
  esac
  shift
done
if [ "${{AGY_CLI_FORCE_FILE_TOKEN_STORAGE:-}}" != "1" ]; then
  echo "missing AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1" >&2
  exit 3
fi
if [ -n "${{ANTIGRAVITY_LS_ADDRESS:-}}" ]; then
  echo "leaked inherited ANTIGRAVITY_LS_ADDRESS" >&2
  exit 4
fi
if [ -z "$gemini_dir" ] || [ "$app_data_dir" != "antigravity-acp" ]; then
  echo "missing profile isolation flags" >&2
  exit 5
fi
token_dir="$gemini_dir/$app_data_dir"
token_file="$token_dir/antigravity-oauth-token"
state_file="$token_dir/cache/acp-auth-state.json"
if [ "$login_mode" -eq 1 ]; then
  printf 'Open this link in a browser to log in with Google:\n\n  https://accounts.google.com/o/oauth2/auth?client_id=test&redirect_uri=https%%3A%%2F%%2Fantigravity.google%%2Foauth-callback&state=test-state\n\nThen paste the authorization code, or the full URL of the page you land on, and press Enter:\n'
  IFS= read -r code || exit 1
  code=$(printf '%s' "$code" | tr -d '\r\n')
  if [ "$code" = "{expected_code_1}" ] || [ "$code" = "{expected_code_2}" ]; then
    mkdir -p "$token_dir/cache"
    printf '{{"token":"%s"}}\n' "$code" > "$token_file"
    printf '{{"authMethod":"oauth-personal"}}\n' > "$state_file"
    printf 'Logged in.\n'
    exit 0
  fi
  printf 'couldn'\''t log in: token exchange failed: invalid_grant\n'
  exit 1
fi
IFS= read -r _ || exit 1
printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"agentInfo":{{"version":"1.5.24"}}}}}}'
IFS= read -r req2 || exit 1
case "$req2" in
  *'"method":"logout"'*)
    printf '%s\n' '{{"jsonrpc":"2.0","id":2,"error":{{"code":-32601,"message":"Method not found"}}}}'
    exit 0
    ;;
esac
if [ -s "$token_file" ]; then
  printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"sess-1","models":{{"currentModelId":"gemini-4-neon-high","availableModels":[{{"modelId":"gemini-4-neon-high","name":"Gemini 4 Neon (High)"}}]}},"configOptions":[{{"id":"model","category":"model","type":"select","currentValue":"gemini-4-neon","options":[{{"value":"gemini-4-neon","name":"Gemini 4 Neon"}}]}}]}}}}'
else
  printf '%s\n' '{{"jsonrpc":"2.0","id":2,"error":{{"code":-32000,"message":"Authentication required"}}}}'
fi
"#
    );
    std::fs::write(path, script).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
}

async fn dispatch_local(router: &CommandRouter, value: serde_json::Value) -> LocalDaemonResponse {
    let request: LocalDaemonRequest = serde_json::from_value(value).unwrap();
    let mut command = KernelCommand::from_local_request(
        format!("agy-login-{}", rand::random::<u64>()),
        None,
        None,
        &request,
    );
    command.caller = router
        .local_terminal_caller(
            crate::runtime::command::KernelCommandSource::LocalIpc,
            "agy-login",
        )
        .await;
    router.dispatch(command, request).await.unwrap()
}

/// Starts a terminal Antigravity login through the real `StartProviderLogin`
/// RPC so `provider_login_terminal::launch` and its `ANTIGRAVITY_*` env
/// scrubbing are exercised end-to-end.
async fn start_antigravity_terminal_login(router: &CommandRouter, profile_id: &str) -> String {
    let LocalDaemonResponse::ProviderLoginStarted { login } = dispatch_local(
        router,
        serde_json::json!({
            "StartProviderLogin": {
                "provider": "antigravity",
                "account_profile": profile_id,
            }
        }),
    )
    .await
    else {
        panic!("expected ProviderLoginStarted from StartProviderLogin");
    };
    assert_eq!(login.login_kind, "terminal");
    login
        .login_id
        .expect("terminal StartProviderLogin must return a login_id")
}

#[tokio::test]
async fn second_antigravity_account_login_succeeds_with_isolated_file_storage() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("antigravity-second-login");
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    std::env::set_var("HOME", root.path().join("home"));
    std::env::set_var("ANTIGRAVITY_LS_ADDRESS", "127.0.0.1:9999");
    let previous_isolation = std::env::var_os("CHARIOX_MANAGED_PROVIDER_ISOLATION");
    std::env::remove_var("CHARIOX_MANAGED_PROVIDER_ISOLATION");

    struct Cleanup(Option<std::ffi::OsString>);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            std::env::remove_var("CHARIOX_ANTIGRAVITY_BIN");
            std::env::remove_var("ANTIGRAVITY_LS_ADDRESS");
            match self.0.take() {
                Some(value) => std::env::set_var("CHARIOX_MANAGED_PROVIDER_ISOLATION", value),
                None => std::env::remove_var("CHARIOX_MANAGED_PROVIDER_ISOLATION"),
            }
            crate::provider::shutdown_antigravity_account_catalogs();
        }
    }
    let _cleanup = Cleanup(previous_isolation);

    let executable = root.path().join("agy");
    write_fake_antigravity_binary(&executable, "valid-code-1", "valid-code-2");
    std::env::set_var("CHARIOX_ANTIGRAVITY_BIN", &executable);

    let config = DaemonConfig::for_tests().with_session_history_root(root.path().join("history"));
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router = CommandRouter::with_interactive_capacity(app, 4);

    // 1. Create and sign in the first named Antigravity account.
    let LocalDaemonResponse::ProviderAccountProfile { profile: first } = dispatch_local(
        &router,
        serde_json::json!({
            "CreateProviderAccountProfile": {
                "provider": "antigravity",
                "label": "ag-primary"
            }
        }),
    )
    .await
    else {
        panic!("expected first Antigravity profile");
    };

    // Seed a stale sign-in notice for the first profile so we verify
    // `clear_provider_account_sign_in_notice` removes it on terminal login success.
    router
        .runtime_state
        .notify_provider_account_sign_in(&first)
        .await
        .unwrap();
    assert!(
        !router
            .runtime_state
            .durable_state_store()
            .person_inbox_state("local", crate::session::unix_epoch_ms())
            .unwrap()
            .notices
            .is_empty(),
        "seeded sign-in notice must exist before login"
    );

    let first_login_id = start_antigravity_terminal_login(&router, &first.profile_id).await;

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let LocalDaemonResponse::ProviderLoginStatus { login } = dispatch_local(
            &router,
            serde_json::json!({ "GetProviderLoginStatus": { "login_id": first_login_id } }),
        )
        .await
        else {
            panic!("expected login status");
        };
        assert_eq!(
            login.state,
            crate::local::ProviderLoginProcessState::Running,
            "first login must stay running until code is submitted: {login:?}"
        );
        let choice = login
            .interaction
            .as_ref()
            .and_then(|interaction| interaction.custom_choice())
            .expect("Antigravity login must expose code input");
        assert_eq!(choice.label(), "Sign-in code");
        assert!(
            choice
                .placeholder()
                .is_some_and(|text| text.to_ascii_lowercase().contains("code")),
            "expected code placeholder, got {:?}",
            choice.placeholder()
        );
        let output = String::from_utf8_lossy(
            &base64::engine::general_purpose::STANDARD
                .decode(&login.terminal_output_base64)
                .unwrap(),
        )
        .to_string();
        if output.contains("https://accounts.google.com/o/oauth2/auth") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for Antigravity OAuth URL; output={output:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    dispatch_local(
        &router,
        serde_json::json!({
            "SendProviderLoginInput": {
                "login_id": first_login_id,
                "data_base64": base64::engine::general_purpose::STANDARD.encode("valid-code-1\r")
            }
        }),
    )
    .await;

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let LocalDaemonResponse::ProviderLoginStatus { login } = dispatch_local(
            &router,
            serde_json::json!({ "GetProviderLoginStatus": { "login_id": first_login_id } }),
        )
        .await
        else {
            panic!("expected login status");
        };
        if login.state == crate::local::ProviderLoginProcessState::Succeeded {
            break;
        }
        assert_ne!(
            login.state,
            crate::local::ProviderLoginProcessState::Failed,
            "first Antigravity login should succeed: {login:?}"
        );
        assert!(
            std::time::Instant::now() < deadline,
            "first login timed out"
        );
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }
    assert!(
        router
            .runtime_state
            .durable_state_store()
            .person_inbox_state("local", crate::session::unix_epoch_ms())
            .unwrap()
            .notices
            .is_empty(),
        "stale sign-in notice must be cleared after terminal login succeeds"
    );

    // 2. Create and sign in a SECOND Antigravity account.
    let LocalDaemonResponse::ProviderAccountProfile { profile: second } = dispatch_local(
        &router,
        serde_json::json!({
            "CreateProviderAccountProfile": {
                "provider": "antigravity",
                "label": "kaissandra-agy"
            }
        }),
    )
    .await
    else {
        panic!("expected second Antigravity profile");
    };

    let LocalDaemonResponse::ProviderAuthStatus { status: before } = dispatch_local(
        &router,
        serde_json::json!({
            "GetProviderAuthStatus": {
                "provider": "antigravity",
                "account_profile": second.profile_id
            }
        }),
    )
    .await
    else {
        panic!("expected auth status");
    };
    assert_eq!(before.auth_state, "not_configured");

    let second_login_id = start_antigravity_terminal_login(&router, &second.profile_id).await;

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let LocalDaemonResponse::ProviderLoginStatus { login } = dispatch_local(
            &router,
            serde_json::json!({ "GetProviderLoginStatus": { "login_id": second_login_id } }),
        )
        .await
        else {
            panic!("expected login status");
        };
        let output = String::from_utf8_lossy(
            &base64::engine::general_purpose::STANDARD
                .decode(&login.terminal_output_base64)
                .unwrap(),
        )
        .to_string();
        if output.contains("https://accounts.google.com/o/oauth2/auth") {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "second URL timed out");
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    dispatch_local(
        &router,
        serde_json::json!({
            "SendProviderLoginInput": {
                "login_id": second_login_id,
                "data_base64": base64::engine::general_purpose::STANDARD.encode("valid-code-2\r")
            }
        }),
    )
    .await;

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let LocalDaemonResponse::ProviderLoginStatus { login } = dispatch_local(
            &router,
            serde_json::json!({ "GetProviderLoginStatus": { "login_id": second_login_id } }),
        )
        .await
        else {
            panic!("expected login status");
        };
        if login.state == crate::local::ProviderLoginProcessState::Succeeded {
            break;
        }
        assert_ne!(
            login.state,
            crate::local::ProviderLoginProcessState::Failed,
            "second Antigravity account login must not collide with the first: {login:?}"
        );
        assert!(
            std::time::Instant::now() < deadline,
            "second login timed out"
        );
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }

    // Both accounts must remain authenticated and independently queryable.
    for profile_id in [&first.profile_id, &second.profile_id] {
        let LocalDaemonResponse::ProviderAuthStatus { status } = dispatch_local(
            &router,
            serde_json::json!({
                "GetProviderAuthStatus": {
                    "provider": "antigravity",
                    "account_profile": profile_id
                }
            }),
        )
        .await
        else {
            panic!("expected auth status for {profile_id}");
        };
        assert_eq!(status.auth_state, "authenticated");
        assert_eq!(status.identity_summary, None);
    }

    // Logging out the second profile clears its file-storage token while leaving the first intact.
    dispatch_local(
        &router,
        serde_json::json!({
            "LogoutProvider": {
                "provider": "antigravity",
                "account_profile": second.profile_id
            }
        }),
    )
    .await;

    let LocalDaemonResponse::ProviderAuthStatus {
        status: second_after,
    } = dispatch_local(
        &router,
        serde_json::json!({
            "GetProviderAuthStatus": {
                "provider": "antigravity",
                "account_profile": second.profile_id
            }
        }),
    )
    .await
    else {
        panic!("expected auth status after logout");
    };
    assert_eq!(second_after.auth_state, "not_configured");

    let LocalDaemonResponse::ProviderAuthStatus {
        status: first_after,
    } = dispatch_local(
        &router,
        serde_json::json!({
            "GetProviderAuthStatus": {
                "provider": "antigravity",
                "account_profile": first.profile_id
            }
        }),
    )
    .await
    else {
        panic!("expected first auth status after second logout");
    };
    assert_eq!(first_after.auth_state, "authenticated");
}

#[tokio::test]
async fn failed_antigravity_login_reports_plain_failure_message() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("antigravity-failed-login");
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    std::env::set_var("HOME", root.path().join("home"));
    let previous_isolation = std::env::var_os("CHARIOX_MANAGED_PROVIDER_ISOLATION");
    std::env::remove_var("CHARIOX_MANAGED_PROVIDER_ISOLATION");

    struct Cleanup(Option<std::ffi::OsString>);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            std::env::remove_var("CHARIOX_ANTIGRAVITY_BIN");
            match self.0.take() {
                Some(value) => std::env::set_var("CHARIOX_MANAGED_PROVIDER_ISOLATION", value),
                None => std::env::remove_var("CHARIOX_MANAGED_PROVIDER_ISOLATION"),
            }
            crate::provider::shutdown_antigravity_account_catalogs();
        }
    }
    let _cleanup = Cleanup(previous_isolation);

    let executable = root.path().join("agy");
    write_fake_antigravity_binary(&executable, "valid-code-1", "valid-code-2");
    std::env::set_var("CHARIOX_ANTIGRAVITY_BIN", &executable);

    let config = DaemonConfig::for_tests().with_session_history_root(root.path().join("history"));
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router = CommandRouter::with_interactive_capacity(app, 4);

    let LocalDaemonResponse::ProviderAccountProfile { profile } = dispatch_local(
        &router,
        serde_json::json!({
            "CreateProviderAccountProfile": {
                "provider": "antigravity",
                "label": "bad-code-profile"
            }
        }),
    )
    .await
    else {
        panic!("expected Antigravity profile");
    };

    let login_id = start_antigravity_terminal_login(&router, &profile.profile_id).await;

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let LocalDaemonResponse::ProviderLoginStatus { login } = dispatch_local(
            &router,
            serde_json::json!({ "GetProviderLoginStatus": { "login_id": login_id } }),
        )
        .await
        else {
            panic!("expected login status");
        };
        if login.state == crate::local::ProviderLoginProcessState::Failed {
            // Even if the login failed immediately (e.g. missing AGY_CLI_FORCE_FILE_TOKEN_STORAGE before fix),
            // verify the failure message assertion still triggers RED when message is None.
            assert!(
                login
                    .message
                    .as_deref()
                    .is_some_and(|message| !message.trim().is_empty()),
                "failed terminal login must report a plain failure message: {login:?}"
            );
            return;
        }
        let output = String::from_utf8_lossy(
            &base64::engine::general_purpose::STANDARD
                .decode(&login.terminal_output_base64)
                .unwrap(),
        )
        .to_string();
        if output.contains("https://accounts.google.com/o/oauth2/auth") {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "URL timed out");
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    dispatch_local(
        &router,
        serde_json::json!({
            "SendProviderLoginInput": {
                "login_id": login_id,
                "data_base64": base64::engine::general_purpose::STANDARD.encode("wrong-code\r")
            }
        }),
    )
    .await;

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let LocalDaemonResponse::ProviderLoginStatus { login } = dispatch_local(
            &router,
            serde_json::json!({ "GetProviderLoginStatus": { "login_id": login_id } }),
        )
        .await
        else {
            panic!("expected login status");
        };
        if login.state == crate::local::ProviderLoginProcessState::Failed {
            assert_eq!(
                login.message.as_deref(),
                Some("Sign-in could not finish. Please try again."),
                "failed terminal login without a kernel validation error must report the plain fallback message: {login:?}"
            );
            break;
        }
        assert!(std::time::Instant::now() < deadline, "failure timed out");
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }
}

#[tokio::test]
async fn failed_terminal_login_preserves_kernel_refresh_error_and_timeout_distinguishes_logout() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("antigravity-refresh-error-and-timeout");
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    std::env::set_var("HOME", root.path().join("home"));
    let previous_isolation = std::env::var_os("CHARIOX_MANAGED_PROVIDER_ISOLATION");
    std::env::remove_var("CHARIOX_MANAGED_PROVIDER_ISOLATION");

    struct Cleanup(Option<std::ffi::OsString>);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            std::env::remove_var("CHARIOX_ANTIGRAVITY_BIN");
            match self.0.take() {
                Some(value) => std::env::set_var("CHARIOX_MANAGED_PROVIDER_ISOLATION", value),
                None => std::env::remove_var("CHARIOX_MANAGED_PROVIDER_ISOLATION"),
            }
            crate::provider::shutdown_antigravity_account_catalogs();
        }
    }
    let _cleanup = Cleanup(previous_isolation);

    // Fake CLI exits cleanly on `--login` and then exits immediately without
    // answering ACP `initialize` so post-exit `refresh_result` returns `Err(error)`.
    let executable = root.path().join("agy-refresh-err");
    std::fs::write(
        &executable,
        r#"#!/bin/sh
for arg in "$@"; do
  if [ "$arg" = "--login" ]; then
    exit 0
  fi
done
exit 1
"#,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    std::env::set_var("CHARIOX_ANTIGRAVITY_BIN", &executable);

    let config = DaemonConfig::for_tests().with_session_history_root(root.path().join("history"));
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router = CommandRouter::with_interactive_capacity(app, 4);

    let LocalDaemonResponse::ProviderAccountProfile { profile } = dispatch_local(
        &router,
        serde_json::json!({
            "CreateProviderAccountProfile": {
                "provider": "antigravity",
                "label": "refresh-err-profile"
            }
        }),
    )
    .await
    else {
        panic!("expected Antigravity profile");
    };

    let login_id = start_antigravity_terminal_login(&router, &profile.profile_id).await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let LocalDaemonResponse::ProviderLoginStatus { login } = dispatch_local(
            &router,
            serde_json::json!({ "GetProviderLoginStatus": { "login_id": login_id } }),
        )
        .await
        else {
            panic!("expected login status");
        };
        if login.state == crate::local::ProviderLoginProcessState::Failed {
            let message = login.message.as_deref().unwrap_or_default();
            assert_ne!(
                message, "Sign-in could not finish. Please try again.",
                "kernel refresh error must not be shadowed by generic fallback: {login:?}"
            );
            assert!(
                message.contains("antigravity_acp_") || message.contains("Antigravity"),
                "expected kernel refresh error in status.message, got: {message:?}"
            );
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "refresh error timed out"
        );
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }

    // Verify timeout messages distinguish Login vs Logout.
    let expired_ms = crate::session::unix_epoch_ms().saturating_sub(15 * 60 * 1000);
    for (op, login_id, expected_msg) in [
        (
            crate::runtime::state::ProviderAuthProcessOperation::Login,
            "agy-timeout-login",
            "Sign-in timed out. Please try again.",
        ),
        (
            crate::runtime::state::ProviderAuthProcessOperation::Logout,
            "agy-timeout-logout",
            "Sign-out timed out. Please try again.",
        ),
    ] {
        router
            .runtime_state
            .provider_login_process_store()
            .insert(crate::runtime::state::ProviderLoginProcessRecord {
                owner_user_id: "local".to_string(),
                kernel_id: router.runtime_state.provider_login_kernel_id(),
                provider: "antigravity".to_string(),
                account_profile: profile.profile_id.clone(),
                credential_scope: profile.profile_id.clone(),
                login_id: login_id.to_string(),
                start: crate::provider::ProviderLoginStart {
                    provider: "antigravity".to_string(),
                    account_profile: profile.profile_id.clone(),
                    login_kind: "terminal".to_string(),
                    login_id: Some(login_id.to_string()),
                    auth_url: None,
                    verification_url: None,
                    user_code: None,
                },
                state: crate::local::ProviderLoginProcessState::Running,
                backend: crate::runtime::state::ProviderLoginProcessBackend::Terminal,
                operation: op,
                login_method: None,
                cleanup_profile_on_duplicate: false,
                opencode_console_before: None,
                opencode_services_before: None,
                opencode_companion_synced: false,
                setup_token: None,
                vault_origin: None,
                typed_secret: None,
                codex_device_login: None,
                serial: Arc::new(tokio::sync::Mutex::new(())),
                code_submitted: false,
                message: None,
                output: Vec::new(),
                started_at_ms: expired_ms,
                updated_at_ms: expired_ms,
            })
            .unwrap();
        let LocalDaemonResponse::ProviderLoginStatus { login } = dispatch_local(
            &router,
            serde_json::json!({ "GetProviderLoginStatus": { "login_id": login_id } }),
        )
        .await
        else {
            panic!("expected login status for timeout test");
        };
        assert_eq!(login.state, crate::local::ProviderLoginProcessState::Failed);
        assert_eq!(login.message.as_deref(), Some(expected_msg));
    }
}

fn write_fake_antigravity_binary_with_usage_identity(
    path: &std::path::Path,
    code_alpha: &str,
    code_beta: &str,
) {
    let script = format!(
        r#"#!/bin/sh
set -eu
subcommand="${{1:-}}"
shift || true
if [ "$subcommand" = "usage" ]; then
  token_dir="$HOME/.gemini/antigravity-cli"
  token_file="$token_dir/antigravity-oauth-token"
  if [ ! -s "$token_file" ]; then
    echo "not authenticated" >&2
    exit 1
  fi
  mkdir -p "$token_dir/cache"
  if grep -q '"{code_alpha}"' "$token_file"; then
    printf 'companion-alpha-11111\n' > "$token_dir/cache/default_project_id.txt"
  elif grep -q '"{code_beta}"' "$token_file"; then
    printf 'companion-beta-22222\n' > "$token_dir/cache/default_project_id.txt"
  fi
  printf '%s\n' '{{"planName":"google-one-ai-pro","models":[]}}'
  exit 0
fi
if [ "$subcommand" != "acp" ]; then
  echo "unexpected subcommand: $subcommand" >&2
  exit 2
fi
gemini_dir=""
app_data_dir=""
login_mode=0
while [ "$#" -gt 0 ]; do
  case "$1" in
    --gemini-dir)
      shift
      gemini_dir="$1"
      ;;
    --app-data-dir)
      shift
      app_data_dir="$1"
      ;;
    --login)
      login_mode=1
      ;;
  esac
  shift
done
token_dir="$gemini_dir/$app_data_dir"
token_file="$token_dir/antigravity-oauth-token"
state_file="$token_dir/cache/acp-auth-state.json"
if [ "$login_mode" -eq 1 ]; then
  printf 'Open this link in a browser to log in with Google:\n\n  https://accounts.google.com/o/oauth2/auth?client_id=test&state=row1150\n\nThen paste the authorization code, or the full URL of the page you land on, and press Enter:\n'
  IFS= read -r code || exit 1
  code=$(printf '%s' "$code" | tr -d '\r\n')
  if [ "$code" = "{code_alpha}" ] || [ "$code" = "{code_beta}" ]; then
    mkdir -p "$token_dir/cache"
    printf '{{"token":"%s"}}\n' "$code" > "$token_file"
    printf '{{"authMethod":"oauth-personal"}}\n' > "$state_file"
    printf 'Logged in.\n'
    exit 0
  fi
  exit 1
fi
IFS= read -r _ || exit 1
printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"agentInfo":{{"version":"1.5.24"}}}}}}'
IFS= read -r _ || exit 1
if [ -s "$token_file" ]; then
  printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"sess-1","models":{{"currentModelId":"gemini-4-neon-high","availableModels":[{{"modelId":"gemini-4-neon-high","name":"Gemini 4 Neon (High)"}}]}},"configOptions":[{{"id":"model","category":"model","type":"select","currentValue":"gemini-4-neon","options":[{{"value":"gemini-4-neon","name":"Gemini 4 Neon"}}]}}]}}}}'
else
  printf '%s\n' '{{"jsonrpc":"2.0","id":2,"error":{{"code":-32000,"message":"Authentication required"}}}}'
fi
"#
    );
    std::fs::write(path, script).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
}

#[tokio::test]
async fn row1150_duplicate_antigravity_login_fails_with_product_wording_and_cleans_up_profile() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("chariox-row1150-agy-dup");
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    std::env::set_var("HOME", root.path().join("home"));
    let previous_isolation = std::env::var_os("CHARIOX_MANAGED_PROVIDER_ISOLATION");
    std::env::remove_var("CHARIOX_MANAGED_PROVIDER_ISOLATION");

    struct Cleanup(Option<std::ffi::OsString>);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            std::env::remove_var("CHARIOX_ANTIGRAVITY_BIN");
            match self.0.take() {
                Some(value) => std::env::set_var("CHARIOX_MANAGED_PROVIDER_ISOLATION", value),
                None => std::env::remove_var("CHARIOX_MANAGED_PROVIDER_ISOLATION"),
            }
            crate::provider::shutdown_antigravity_account_catalogs();
        }
    }
    let _cleanup = Cleanup(previous_isolation);

    let fake_bin = root.path().join("fake-agy");
    write_fake_antigravity_binary_with_usage_identity(&fake_bin, "acct-alpha", "acct-beta");
    std::env::set_var("CHARIOX_ANTIGRAVITY_BIN", &fake_bin);

    let config = DaemonConfig::for_tests().with_session_history_root(root.path().join("history"));
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router = CommandRouter::with_interactive_capacity(app, 4);
    async fn run_login(
        router: &CommandRouter,
        profile_id: &str,
        code: &str,
    ) -> crate::local::ProviderLoginStatus {
        let LocalDaemonResponse::ProviderLoginStarted { login } = dispatch_local(
            router,
            serde_json::json!({
                "StartProviderLogin": {
                    "provider": "antigravity",
                    "account_profile": profile_id,
                    "method": "terminal"
                }
            }),
        )
        .await
        else {
            panic!("expected ProviderLoginStarted");
        };
        let login_id = login.login_id.expect("login id");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut sent = false;
        loop {
            let LocalDaemonResponse::ProviderLoginStatus { login } = dispatch_local(
                router,
                serde_json::json!({ "GetProviderLoginStatus": { "login_id": login_id } }),
            )
            .await
            else {
                panic!("expected ProviderLoginStatus");
            };
            if !sent && login.state == crate::local::ProviderLoginProcessState::Running {
                let output = String::from_utf8_lossy(
                    &base64::engine::general_purpose::STANDARD
                        .decode(&login.terminal_output_base64)
                        .unwrap_or_default(),
                )
                .into_owned();
                if output.contains("accounts.google.com") {
                    let encoded = base64::engine::general_purpose::STANDARD
                        .encode(format!("{code}\r").as_bytes());
                    let _ = dispatch_local(
                        router,
                        serde_json::json!({
                            "SendProviderLoginInput": {
                                "login_id": login_id,
                                "data_base64": encoded
                            }
                        }),
                    )
                    .await;
                    sent = true;
                }
            }
            if login.state != crate::local::ProviderLoginProcessState::Running {
                return login;
            }
            assert!(std::time::Instant::now() < deadline, "login timed out");
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
    }

    // 1. Authenticate default with Account Alpha.
    let status_default = run_login(&router, "default", "acct-alpha").await;
    assert_eq!(
        status_default.state,
        crate::local::ProviderLoginProcessState::Succeeded
    );

    // 2. Add antigravity-test1 and authenticate with Account Beta (succeeds).
    let LocalDaemonResponse::ProviderAccountProfile { profile: test1 } = dispatch_local(
        &router,
        serde_json::json!({
            "CreateProviderAccountProfile": {
                "provider": "antigravity",
                "label": "antigravity-test1"
            }
        }),
    )
    .await
    else {
        panic!("expected ProviderAccountProfile for test1");
    };
    let status_test1 = run_login(&router, &test1.profile_id, "acct-beta").await;
    assert_eq!(
        status_test1.state,
        crate::local::ProviderLoginProcessState::Succeeded
    );

    // 3. Add antigravity-test2 and sign in with the SAME Google account as antigravity-test1 (Account Beta).
    let LocalDaemonResponse::ProviderAccountProfile { profile: test2 } = dispatch_local(
        &router,
        serde_json::json!({
            "CreateProviderAccountProfile": {
                "provider": "antigravity",
                "label": "antigravity-test2"
            }
        }),
    )
    .await
    else {
        panic!("expected ProviderAccountProfile for test2");
    };
    let status_test2 = run_login(&router, &test2.profile_id, "acct-beta").await;
    assert_eq!(
        status_test2.state,
        crate::local::ProviderLoginProcessState::Failed,
        "duplicate Antigravity login must fail: {status_test2:?}"
    );
    assert_eq!(
        status_test2.message.as_deref(),
        Some("This Google account is already signed in as antigravity-test1. Use a different Google account.")
    );

    // 4. Verify antigravity-test2 was cleaned up (no broken profile left behind) and antigravity-test1 stays healthy.
    let LocalDaemonResponse::ProviderAccountProfilesListed { profiles, .. } = dispatch_local(
        &router,
        serde_json::json!({
            "ListProviderAccountProfiles": { "provider": "antigravity" }
        }),
    )
    .await
    else {
        panic!("expected ProviderAccountProfilesListed");
    };
    assert!(
        profiles.iter().all(|p| p.profile_id != test2.profile_id),
        "duplicate newly-created profile must not remain in registry: {profiles:?}"
    );
    let kept_test1 = profiles
        .iter()
        .find(|p| p.profile_id == test1.profile_id)
        .expect("antigravity-test1 must remain");
    assert_eq!(
        kept_test1.auth_state,
        crate::account_profile::ProviderAccountAuthState::Authenticated
    );
}

#[tokio::test]
async fn row1150_duplicate_personal_antigravity_login_with_default_cli_project_rejected_via_acp_log_email(
) {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let root = crate::test_support::TestWorktree::new("chariox-row1150-agy-personal-dup");
    std::env::set_var("CHARIOX_HOME", root.path().join("state"));
    std::env::set_var("HOME", root.path().join("home"));
    let previous_isolation = std::env::var_os("CHARIOX_MANAGED_PROVIDER_ISOLATION");
    std::env::remove_var("CHARIOX_MANAGED_PROVIDER_ISOLATION");

    struct Cleanup(Option<std::ffi::OsString>);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            std::env::remove_var("CHARIOX_ANTIGRAVITY_BIN");
            match self.0.take() {
                Some(value) => std::env::set_var("CHARIOX_MANAGED_PROVIDER_ISOLATION", value),
                None => std::env::remove_var("CHARIOX_MANAGED_PROVIDER_ISOLATION"),
            }
            crate::provider::shutdown_antigravity_account_catalogs();
        }
    }
    let _cleanup = Cleanup(previous_isolation);

    let fake_bin = root.path().join("fake-agy-personal");
    let script = r#"#!/bin/sh
set -eu
subcommand="$1"
shift
if [ "$subcommand" = "usage" ]; then
  token_dir="$HOME/.gemini/antigravity-cli"
  token_file="$token_dir/antigravity-oauth-token"
  if [ ! -s "$token_file" ]; then
    exit 1
  fi
  mkdir -p "$token_dir/cache"
  printf 'default-cli-project\n' > "$token_dir/cache/default_project_id.txt"
  printf '%s\n' '{"planName":"google-one-ai-ultra","models":[]}'
  exit 0
fi
if [ "$subcommand" != "acp" ]; then
  echo "unexpected subcommand: $subcommand" >&2
  exit 2
fi
gemini_dir=""
app_data_dir=""
log_file=""
login_mode=0
while [ "$#" -gt 0 ]; do
  case "$1" in
    --gemini-dir)
      shift
      gemini_dir="$1"
      ;;
    --app-data-dir)
      shift
      app_data_dir="$1"
      ;;
    --log-file)
      shift
      log_file="$1"
      ;;
    --login)
      login_mode=1
      ;;
  esac
  shift
done
token_dir="$gemini_dir/$app_data_dir"
token_file="$token_dir/antigravity-oauth-token"
state_file="$token_dir/cache/acp-auth-state.json"
if [ "$login_mode" -eq 1 ]; then
  printf 'Open this link in a browser to log in with Google:\n\n  https://accounts.google.com/o/oauth2/auth?client_id=test&state=row1150-personal\n\nThen paste the authorization code, or the full URL of the page you land on, and press Enter:\n'
  IFS= read -r code || exit 1
  code=$(printf '%s' "$code" | tr -d '\r\n')
  if [ "$code" = "alice-code" ] || [ "$code" = "bob-code" ]; then
    mkdir -p "$token_dir/cache"
    printf '{"token":"%s"}\n' "$code" > "$token_file"
    printf '{"authMethod":"oauth-personal"}\n' > "$state_file"
    printf 'default-cli-project\n' > "$token_dir/cache/default_project_id.txt"
    printf 'Logged in.\n'
    exit 0
  fi
  exit 1
fi
IFS= read -r _ || exit 1
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"agentInfo":{"version":"1.5.24"}}}'
IFS= read -r _ || exit 1
if [ -s "$token_file" ]; then
  if [ -n "$log_file" ]; then
    if grep -q '"alice-code"' "$token_file"; then
      printf 'I1221 07:10:14.887598 1 server_oauth.go:221] applyAuthResult: email=alice@gmail.com, authMethod=consumer, quotaProject=\n' >> "$log_file"
      printf 'I1221 07:10:14.887602 1 server_oauth.go:226] OAuth: authenticated successfully as alice@gmail.com\n' >> "$log_file"
    elif grep -q '"bob-code"' "$token_file"; then
      printf 'I1221 07:10:14.887598 1 server_oauth.go:221] applyAuthResult: email=bob@gmail.com, authMethod=consumer, quotaProject=\n' >> "$log_file"
      printf 'I1221 07:10:14.887602 1 server_oauth.go:226] OAuth: authenticated successfully as bob@gmail.com\n' >> "$log_file"
    fi
  fi
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"sess-1","models":{"currentModelId":"gemini-4-neon-high","availableModels":[{"modelId":"gemini-4-neon-high","name":"Gemini 4 Neon (High)"}]},"configOptions":[{"id":"model","category":"model","type":"select","currentValue":"gemini-4-neon","options":[{"value":"gemini-4-neon","name":"Gemini 4 Neon"}]}],"_meta":{"antigravity":{"tier":{"name":"Google AI Ultra"}}}}}'
else
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"Authentication required"}}'
fi
"#;
    std::fs::write(&fake_bin, script).expect("write fake personal agy");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&fake_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::env::set_var("CHARIOX_ANTIGRAVITY_BIN", &fake_bin);

    let config = DaemonConfig::for_tests().with_session_history_root(root.path().join("history"));
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router = CommandRouter::with_interactive_capacity(app, 4);
    async fn run_login(
        router: &CommandRouter,
        profile_id: &str,
        code: &str,
    ) -> crate::local::ProviderLoginStatus {
        let login_id = start_antigravity_terminal_login(router, profile_id).await;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let LocalDaemonResponse::ProviderLoginStatus { login: current } = dispatch_local(
                router,
                serde_json::json!({ "GetProviderLoginStatus": { "login_id": login_id } }),
            )
            .await
            else {
                panic!("expected ProviderLoginStatus");
            };
            let output = String::from_utf8_lossy(
                &base64::engine::general_purpose::STANDARD
                    .decode(&current.terminal_output_base64)
                    .unwrap(),
            )
            .to_string();
            if output.contains("https://accounts.google.com/o/oauth2/auth") {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "login never asked for code: {current:?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        dispatch_local(
            router,
            serde_json::json!({
                "SendProviderLoginInput": {
                    "login_id": login_id,
                    "data_base64": base64::engine::general_purpose::STANDARD.encode(format!("{code}\r"))
                }
            }),
        )
        .await;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        loop {
            let LocalDaemonResponse::ProviderLoginStatus { login: current } = dispatch_local(
                router,
                serde_json::json!({ "GetProviderLoginStatus": { "login_id": login_id } }),
            )
            .await
            else {
                panic!("expected ProviderLoginStatus");
            };
            if matches!(
                current.state,
                crate::local::ProviderLoginProcessState::Succeeded
                    | crate::local::ProviderLoginProcessState::Failed
            ) {
                return current;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "login timed out: {current:?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }

    // 1. Sign into antigravity-test1 as alice@gmail.com (personal account writing default-cli-project).
    let LocalDaemonResponse::ProviderAccountProfile { profile: test1 } = dispatch_local(
        &router,
        serde_json::json!({
            "CreateProviderAccountProfile": { "provider": "antigravity", "label": "antigravity-test1" }
        }),
    )
    .await
    else {
        panic!("expected ProviderAccountProfile for test1");
    };
    let st1 = run_login(&router, &test1.profile_id, "alice-code").await;
    assert_eq!(
        st1.state,
        crate::local::ProviderLoginProcessState::Succeeded,
        "{st1:?}"
    );

    // 2. Sign into antigravity-other as bob@gmail.com (also writing default-cli-project) -> must succeed & coexist.
    let LocalDaemonResponse::ProviderAccountProfile { profile: other } = dispatch_local(
        &router,
        serde_json::json!({
            "CreateProviderAccountProfile": { "provider": "antigravity", "label": "antigravity-other" }
        }),
    )
    .await
    else {
        panic!("expected ProviderAccountProfile for other");
    };
    let st_other = run_login(&router, &other.profile_id, "bob-code").await;
    assert_eq!(
        st_other.state,
        crate::local::ProviderLoginProcessState::Succeeded,
        "{st_other:?}"
    );

    // 3. Sign into antigravity-test2 with alice@gmail.com again -> must fail naming antigravity-test1 and clean up.
    let LocalDaemonResponse::ProviderAccountProfile { profile: test2 } = dispatch_local(
        &router,
        serde_json::json!({
            "CreateProviderAccountProfile": { "provider": "antigravity", "label": "antigravity-test2" }
        }),
    )
    .await
    else {
        panic!("expected ProviderAccountProfile for test2");
    };
    let st2 = run_login(&router, &test2.profile_id, "alice-code").await;
    assert_eq!(
        st2.state,
        crate::local::ProviderLoginProcessState::Failed,
        "{st2:?}"
    );
    assert_eq!(
        st2.message.as_deref(),
        Some("This Google account is already signed in as antigravity-test1. Use a different Google account.")
    );

    let LocalDaemonResponse::ProviderAccountProfilesListed { profiles, .. } = dispatch_local(
        &router,
        serde_json::json!({ "ListProviderAccountProfiles": { "provider": "antigravity" } }),
    )
    .await
    else {
        panic!("expected ProviderAccountProfilesListed");
    };
    assert!(profiles.iter().all(|p| p.profile_id != test2.profile_id));
    let kept1 = profiles
        .iter()
        .find(|p| p.profile_id == test1.profile_id)
        .unwrap();
    assert_eq!(kept1.identity_summary.as_deref(), Some("alice@gmail.com"));
    let kept_other = profiles
        .iter()
        .find(|p| p.profile_id == other.profile_id)
        .unwrap();
    assert_eq!(
        kept_other.identity_summary.as_deref(),
        Some("bob@gmail.com")
    );
}
