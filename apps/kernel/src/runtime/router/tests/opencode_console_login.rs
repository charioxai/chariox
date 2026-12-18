//! MP-08 / MP-09 / MP-10 / MP-11: Row 802 — one OpenCode Console sign-in covers
//! both OpenCode Go and paid OpenCode Zen when the account has both, through the
//! official `opencode auth login` CLI without a second user sign-in.
use super::*;
use crate::account_profile::ProviderAccountAuthState;
use crate::local::{
    KernelConnectionClass, LocalDaemonResponse, ProviderLoginProcessState,
    SendProviderLoginInputRequest, SendProviderLoginVaultEntryRequest,
};
use base64::Engine as _;
use std::os::unix::fs::PermissionsExt;

const KEY: &str = "oc-console-dummy-key-802a91c0";
const OPENCODE_SITE: &str = "https://opencode.ai";

/// Mimics `opencode auth login --provider <id> --method "API key"` by merging the
/// requested provider entry into `$XDG_DATA_HOME/opencode/auth.json` without
/// clobbering sibling entries, matching OpenCode 1.19.0's `auth.json` behavior.
const MERGING_OPENCODE: &str = r#"#!/bin/sh
if [ "$1" = --version ]; then echo 1.19.0; exit 0; fi
if [ "$1" = auth ] && [ "$2" = list ]; then exit 0; fi
[ "$1" = auth ] && [ "$2" = login ] || exit 90
provider=""
shift 2
while [ $# -gt 0 ]; do
  case "$1" in
    --provider|-p) provider="$2"; shift 2 ;;
    --method|-m) shift 2 ;;
    *) shift ;;
  esac
done
if [ -z "$provider" ]; then
  provider="${CHARIOX_TEST_TERMINAL_LOGIN_PROVIDER:-openai}"
fi
printf 'Enter your API key\n'
IFS= read -r key
key=$(printf '%s' "$key" | tr -d '\r')
mkdir -p "$XDG_DATA_HOME/opencode"
auth="$XDG_DATA_HOME/opencode/auth.json"
python3 - "$auth" "$provider" "$key" <<'PY'
import json, os, sys
path, prov, key = sys.argv[1:4]
doc = {}
if os.path.exists(path):
    with open(path) as f:
        doc = json.load(f)
doc[prov] = {"type": "api", "key": key}
with open(path, "w") as f:
    json.dump(doc, f)
PY
printf '%s\n' "$provider" >> "$(dirname "$0")/invocations"
printf 'Done\n'
"#;

struct Fixture {
    router: CommandRouter,
    root: std::path::PathBuf,
    profile: String,
    environment: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for (name, value) in &self.environment {
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "chariox-occonsole-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let names = [
            "HOME",
            "CHARIOX_HOME",
            "CHARIOX_LOG_DIR",
            "CHARIOX_OPENCODE_BIN",
            "CHARIOX_TEST_OPENCODE_GO_USAGE_STATUS",
            "CHARIOX_TEST_OPENCODE_ZEN_MODELS_STATUS",
            "CHARIOX_TEST_OPENCODE_KEY_STATUSES",
            "CHARIOX_TEST_TERMINAL_LOGIN_PROVIDER",
            "CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT",
        ];
        let environment = names
            .iter()
            .map(|name| (*name, std::env::var_os(name)))
            .collect();
        std::env::set_var("HOME", root.join("home"));
        std::env::set_var("CHARIOX_HOME", root.join("state"));
        std::env::set_var("CHARIOX_LOG_DIR", root.join("logs"));
        std::env::set_var("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT", "1");
        let binary = root.join("opencode");
        std::fs::write(&binary, MERGING_OPENCODE).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::env::set_var("CHARIOX_OPENCODE_BIN", &binary);
        std::env::set_var("CHARIOX_TEST_OPENCODE_GO_USAGE_STATUS", "200");
        std::env::set_var("CHARIOX_TEST_OPENCODE_ZEN_MODELS_STATUS", "200");
        std::env::remove_var("CHARIOX_TEST_OPENCODE_KEY_STATUSES");
        std::env::remove_var("CHARIOX_TEST_TERMINAL_LOGIN_PROVIDER");

        let mut config = DaemonConfig::for_tests().with_session_history_root(root.join("history"));
        config.user_config.credential_vault.backend =
            crate::config::CredentialVaultBackend::ProcessMemory;
        let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
        let router = CommandRouter::with_interactive_capacity(app, 1);
        let profile = router
            .provider_account_profiles
            .create_managed("local", "opencode", "console-fixture")
            .unwrap()
            .profile_id;
        Self {
            router,
            root,
            profile,
            environment,
        }
    }

    async fn send(&self, request: LocalDaemonRequest) -> Result<LocalDaemonResponse, DaemonError> {
        let mut command = KernelCommand::from_local_request(
            format!("occonsole-{}", rand::random::<u64>()),
            None,
            None,
            &request,
        );
        command.caller.connection_class = Some(KernelConnectionClass::Terminal);
        self.router.dispatch(command, request).await
    }

    async fn owner_entry(&self) -> String {
        self.owner_entry_with_secret(KEY).await
    }

    async fn owner_entry_with_secret(&self, secret: &str) -> String {
        let created = self
            .send(LocalDaemonRequest::OwnerVault(
                crate::local::OwnerVaultRequest::Create {
                    name: "OpenCode Console key".into(),
                    kind: "API key".into(),
                    use_binding: crate::config::VaultUseBinding {
                        target: crate::config::VaultUseTarget::site(OPENCODE_SITE).unwrap(),
                        extra_targets: Vec::new(),
                        value_kind: Default::default(),
                    },
                    value: crate::local::VaultPassphrase::new(secret),
                },
            ))
            .await
            .unwrap();
        match created {
            LocalDaemonResponse::OwnerVault {
                result: crate::local::OwnerVaultResult::Saved { id },
            } => id,
            other => panic!("owner creation failed: {other:?}"),
        }
    }

    async fn start(&self, method: &str) -> String {
        let started = self
            .send(LocalDaemonRequest::StartProviderLogin(
                crate::local::StartProviderLoginRequest {
                    provider: "opencode".into(),
                    account_profile: self.profile.clone(),
                    method: Some(method.into()),
                },
            ))
            .await
            .unwrap();
        match started {
            LocalDaemonResponse::ProviderLoginStarted { login } => login.login_id.unwrap(),
            other => panic!("expected login started: {other:?}"),
        }
    }

    async fn send_input(&self, login_id: &str, text: &str) {
        let encoded = base64::engine::general_purpose::STANDARD.encode(format!("{text}\r"));
        let response = self
            .send(LocalDaemonRequest::SendProviderLoginInput(
                SendProviderLoginInputRequest {
                    login_id: login_id.into(),
                    data_base64: encoded,
                },
            ))
            .await
            .unwrap();
        assert!(matches!(
            response,
            LocalDaemonResponse::ProviderLoginInputSent { .. }
        ));
    }

    async fn send_vault_entry(&self, login_id: &str, credential_id: &str) {
        let response = self
            .send(LocalDaemonRequest::SendProviderLoginVaultEntry(
                SendProviderLoginVaultEntryRequest {
                    login_id: login_id.into(),
                    credential_id: credential_id.into(),
                },
            ))
            .await
            .unwrap();
        assert!(matches!(
            response,
            LocalDaemonResponse::ProviderLoginVaultEntrySent { .. }
        ));
    }

    async fn until_finished(&self, login_id: &str) -> crate::local::ProviderLoginStatus {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let response = crate::runtime::provider_auth_control::execute_get_provider_login_status_request(
                    &self.router.runtime_state,
                    "local",
                    crate::local::GetProviderLoginStatusRequest {
                        login_id: login_id.into(),
                    },
                )
                .await
                .unwrap();
                let LocalDaemonResponse::ProviderLoginStatus { login } = response else {
                    panic!("expected login status: {response:?}");
                };
                if login.state != ProviderLoginProcessState::Running {
                    break login;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("login should finish")
    }

    fn auth_path(&self) -> std::path::PathBuf {
        let env = self
            .router
            .provider_account_profiles
            .resolve_environment("local", "opencode", &self.profile)
            .unwrap();
        std::path::Path::new(&env["XDG_DATA_HOME"]).join("opencode/auth.json")
    }

    fn auth_doc(&self) -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(self.auth_path()).unwrap()).unwrap()
    }

    fn profile(&self) -> crate::account_profile::ProviderAccountProfile {
        self.router
            .provider_account_profiles
            .get("local", "opencode", &self.profile)
            .unwrap()
    }

    fn invocations(&self) -> Vec<String> {
        std::fs::read_to_string(self.root.join("invocations"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }
}

fn screen(status: &crate::local::ProviderLoginStatus) -> String {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&status.terminal_output_base64)
        .unwrap();
    String::from_utf8_lossy(&bytes).into_owned()
}

#[tokio::test]
async fn go_console_login_enrolls_both_go_and_zen_without_a_second_sign_in() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new();
    let entry = fixture.owner_entry().await;
    let login_id = fixture.start("opencode_go_api_key").await;
    fixture.send_vault_entry(&login_id, &entry).await;
    let status = fixture.until_finished(&login_id).await;
    assert_eq!(status.state, ProviderLoginProcessState::Succeeded);
    assert!(!screen(&status).contains(KEY) && !format!("{status:?}").contains(KEY));

    let auth = fixture.auth_doc();
    assert_eq!(auth["opencode-go"]["key"], KEY);
    assert_eq!(auth["opencode"]["key"], KEY);
    assert_eq!(fixture.invocations(), vec!["opencode-go", "opencode"]);

    let profile = fixture.profile();
    assert_eq!(profile.auth_state, ProviderAccountAuthState::Authenticated);
    assert!(profile
        .services
        .iter()
        .any(|s| s.service_id == "opencode-go"
            && s.auth_state == ProviderAccountAuthState::Authenticated));
    assert!(profile
        .services
        .iter()
        .any(|s| s.service_id == "opencode"
            && s.auth_state == ProviderAccountAuthState::Authenticated));
}

#[tokio::test]
async fn zen_console_login_enrolls_go_companion_when_account_has_go_subscription() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new();
    let login_id = fixture.start("opencode_zen_api_key").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    fixture.send_input(&login_id, KEY).await;
    let status = fixture.until_finished(&login_id).await;
    assert_eq!(status.state, ProviderLoginProcessState::Succeeded);

    let auth = fixture.auth_doc();
    assert_eq!(auth["opencode"]["key"], KEY);
    assert_eq!(auth["opencode-go"]["key"], KEY);
    assert_eq!(fixture.invocations(), vec!["opencode", "opencode-go"]);

    let profile = fixture.profile();
    assert_eq!(profile.auth_state, ProviderAccountAuthState::Authenticated);
    assert!(profile
        .services
        .iter()
        .any(|s| s.service_id == "opencode"
            && s.auth_state == ProviderAccountAuthState::Authenticated));
    assert!(profile
        .services
        .iter()
        .any(|s| s.service_id == "opencode-go"
            && s.auth_state == ProviderAccountAuthState::Authenticated));
}

#[tokio::test]
async fn zen_only_console_login_does_not_enroll_go_when_not_entitled() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new();
    std::env::set_var("CHARIOX_TEST_OPENCODE_GO_USAGE_STATUS", "403");
    std::env::set_var("CHARIOX_TEST_OPENCODE_ZEN_MODELS_STATUS", "200");

    let login_id = fixture.start("opencode_zen_api_key").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    fixture.send_input(&login_id, KEY).await;
    let status = fixture.until_finished(&login_id).await;
    assert_eq!(status.state, ProviderLoginProcessState::Succeeded);

    let auth = fixture.auth_doc();
    assert_eq!(auth["opencode"]["key"], KEY);
    assert!(auth.get("opencode-go").is_none());
    assert_eq!(fixture.invocations(), vec!["opencode"]);

    let profile = fixture.profile();
    assert_eq!(profile.auth_state, ProviderAccountAuthState::Authenticated);
    assert_eq!(profile.services.len(), 1);
    assert_eq!(profile.services[0].service_id, "opencode");
}

#[tokio::test]
async fn rejected_go_key_does_not_enroll_zen_companion() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new();
    std::env::set_var("CHARIOX_TEST_OPENCODE_GO_USAGE_STATUS", "401");
    std::env::set_var("CHARIOX_TEST_OPENCODE_ZEN_MODELS_STATUS", "401");

    let entry = fixture.owner_entry().await;
    let login_id = fixture.start("opencode_go_api_key").await;
    fixture.send_vault_entry(&login_id, &entry).await;
    let status = fixture.until_finished(&login_id).await;
    assert_eq!(status.state, ProviderLoginProcessState::Failed);

    let auth = fixture.auth_doc();
    assert!(auth.get("opencode").is_none());
    assert_eq!(fixture.invocations(), vec!["opencode-go"]);
    assert_eq!(
        fixture.profile().auth_state,
        ProviderAccountAuthState::Error
    );
}

#[tokio::test]
async fn terminal_login_for_unrelated_provider_does_not_add_console_companion() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new();
    let auth_path = fixture.auth_path();
    std::fs::create_dir_all(auth_path.parent().unwrap()).unwrap();
    std::fs::write(
        &auth_path,
        format!(r#"{{"opencode":{{"type":"api","key":"{KEY}"}}}}"#),
    )
    .unwrap();
    std::env::set_var("CHARIOX_TEST_TERMINAL_LOGIN_PROVIDER", "openai");

    let login_id = fixture.start("terminal").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    fixture.send_input(&login_id, "sk-openai-dummy").await;
    let status = fixture.until_finished(&login_id).await;
    assert_eq!(status.state, ProviderLoginProcessState::Succeeded);

    let auth = fixture.auth_doc();
    assert!(auth.get("openai").is_some());
    assert!(auth.get("opencode").is_some());
    assert!(auth.get("opencode-go").is_none());
    assert_eq!(fixture.invocations(), vec!["openai"]);
}

#[tokio::test]
async fn revoked_shared_console_key_marks_both_services_error_while_lapsed_go_keeps_zen() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new();
    let entry = fixture.owner_entry().await;
    let login_id = fixture.start("opencode_go_api_key").await;
    fixture.send_vault_entry(&login_id, &entry).await;
    let status = fixture.until_finished(&login_id).await;
    assert_eq!(status.state, ProviderLoginProcessState::Succeeded);

    // Go subscription lapsed (403 NotEntitled): Go is Error, Zen stays Authenticated.
    std::env::set_var("CHARIOX_TEST_OPENCODE_GO_USAGE_STATUS", "403");
    let config = fixture.router.runtime_state.config_snapshot().await;
    let after_lapse =
        crate::local::provider_requests::refresh_provider_account_profile_with_config(
            &fixture.router.provider_account_profiles,
            "local",
            "opencode",
            &fixture.profile,
            &config,
        )
        .unwrap();
    assert_eq!(
        after_lapse.auth_state,
        ProviderAccountAuthState::Authenticated
    );
    assert!(after_lapse
        .services
        .iter()
        .any(|s| s.service_id == "opencode-go" && s.auth_state == ProviderAccountAuthState::Error));
    assert!(after_lapse
        .services
        .iter()
        .any(|s| s.service_id == "opencode"
            && s.auth_state == ProviderAccountAuthState::Authenticated));

    // Shared Console key revoked (401 Rejected): both Go and Zen become Error.
    std::env::set_var("CHARIOX_TEST_OPENCODE_GO_USAGE_STATUS", "401");
    let after_revoke =
        crate::local::provider_requests::refresh_provider_account_profile_with_config(
            &fixture.router.provider_account_profiles,
            "local",
            "opencode",
            &fixture.profile,
            &config,
        )
        .unwrap();
    assert_eq!(after_revoke.auth_state, ProviderAccountAuthState::Error);
    assert!(after_revoke
        .services
        .iter()
        .any(|s| s.service_id == "opencode-go" && s.auth_state == ProviderAccountAuthState::Error));
    assert!(after_revoke
        .services
        .iter()
        .any(|s| s.service_id == "opencode" && s.auth_state == ProviderAccountAuthState::Error));
}

#[tokio::test]
async fn terminal_login_for_console_service_enrolls_companion() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new();
    std::env::set_var("CHARIOX_TEST_TERMINAL_LOGIN_PROVIDER", "opencode-go");

    let login_id = fixture.start("terminal").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    fixture.send_input(&login_id, KEY).await;
    let status = fixture.until_finished(&login_id).await;
    assert_eq!(status.state, ProviderLoginProcessState::Succeeded);

    let auth = fixture.auth_doc();
    assert_eq!(auth["opencode-go"]["key"], KEY);
    assert_eq!(auth["opencode"]["key"], KEY);
    assert_eq!(fixture.invocations(), vec!["opencode-go", "opencode"]);
}

#[tokio::test]
async fn failed_go_resignin_on_dual_profile_fails_and_preserves_revoked_state() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new();

    // 1. Initial dual-enrolled login with KEY (K1) succeeds for both Go and Zen.
    let k1_entry = fixture.owner_entry().await;
    let initial_login = fixture.start("opencode_go_api_key").await;
    fixture.send_vault_entry(&initial_login, &k1_entry).await;
    assert_eq!(
        fixture.until_finished(&initial_login).await.state,
        ProviderLoginProcessState::Succeeded
    );
    assert_eq!(fixture.auth_doc()["opencode-go"]["key"], KEY);
    assert_eq!(fixture.auth_doc()["opencode"]["key"], KEY);

    // 2. K1 is revoked (401): refreshing marks both Go and Zen as Error.
    let bad_401_key = "sk-opencode-revoked-bad-401";
    let bad_403_key = "sk-opencode-unentitled-403";
    std::env::set_var(
        "CHARIOX_TEST_OPENCODE_KEY_STATUSES",
        format!("{KEY}=401,{bad_401_key}=401,{bad_403_key}=403"),
    );
    let config = fixture.router.runtime_state.config_snapshot().await;
    let after_revoke =
        crate::local::provider_requests::refresh_provider_account_profile_with_config(
            &fixture.router.provider_account_profiles,
            "local",
            "opencode",
            &fixture.profile,
            &config,
        )
        .unwrap();
    assert_eq!(after_revoke.auth_state, ProviderAccountAuthState::Error);

    // 3. Re-sign-in with rejected 401 K_bad: must Fail and keep Zen + profile Error.
    let bad_401_entry = fixture.owner_entry_with_secret(bad_401_key).await;
    let retry_401 = fixture.start("opencode_go_api_key").await;
    fixture.send_vault_entry(&retry_401, &bad_401_entry).await;
    let status_401 = fixture.until_finished(&retry_401).await;
    assert_eq!(status_401.state, ProviderLoginProcessState::Failed);
    let profile_401 = fixture.profile();
    assert_eq!(profile_401.auth_state, ProviderAccountAuthState::Error);
    assert!(profile_401
        .services
        .iter()
        .any(|s| s.service_id == "opencode-go" && s.auth_state == ProviderAccountAuthState::Error));
    assert!(profile_401
        .services
        .iter()
        .any(|s| s.service_id == "opencode" && s.auth_state == ProviderAccountAuthState::Error));

    // 4. Re-sign-in with unentitled 403 K_bad while Zen still holds revoked K1:
    //    must Fail and keep Zen + profile Error.
    let bad_403_entry = fixture.owner_entry_with_secret(bad_403_key).await;
    let retry_403 = fixture.start("opencode_go_api_key").await;
    fixture.send_vault_entry(&retry_403, &bad_403_entry).await;
    let status_403 = fixture.until_finished(&retry_403).await;
    assert_eq!(status_403.state, ProviderLoginProcessState::Failed);
    let profile_403 = fixture.profile();
    assert_eq!(profile_403.auth_state, ProviderAccountAuthState::Error);
    assert!(profile_403
        .services
        .iter()
        .any(|s| s.service_id == "opencode-go" && s.auth_state == ProviderAccountAuthState::Error));
    assert!(profile_403
        .services
        .iter()
        .any(|s| s.service_id == "opencode" && s.auth_state == ProviderAccountAuthState::Error));

    // 5. Even when Zen holds a valid K1 (200), a failed Go re-sign-in with K_bad (401)
    //    must mark the Go login Failed (not Succeeded) while leaving valid Zen intact.
    std::env::set_var(
        "CHARIOX_TEST_OPENCODE_KEY_STATUSES",
        format!("{KEY}=200,{bad_401_key}=401"),
    );
    let retry_while_zen_valid = fixture.start("opencode_go_api_key").await;
    fixture
        .send_vault_entry(&retry_while_zen_valid, &bad_401_entry)
        .await;
    let status_zen_valid = fixture.until_finished(&retry_while_zen_valid).await;
    assert_eq!(status_zen_valid.state, ProviderLoginProcessState::Failed);
    let profile_zen_valid = fixture.profile();
    assert!(profile_zen_valid
        .services
        .iter()
        .any(|s| s.service_id == "opencode-go" && s.auth_state == ProviderAccountAuthState::Error));
    assert!(profile_zen_valid
        .services
        .iter()
        .any(|s| s.service_id == "opencode"
            && s.auth_state == ProviderAccountAuthState::Authenticated));
}

#[tokio::test]
async fn refresh_enrolls_go_companion_from_existing_zen_console_login_and_sets_plan() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new();
    let auth_path = fixture.auth_path();
    std::fs::create_dir_all(auth_path.parent().unwrap()).unwrap();
    std::fs::write(
        &auth_path,
        format!(r#"{{"opencode":{{"type":"api","key":"{KEY}"}}}}"#),
    )
    .unwrap();

    let config = fixture.router.runtime_state.config_snapshot().await;
    let refreshed = crate::local::provider_requests::refresh_provider_account_profile_explicitly(
        &fixture.router.provider_account_profiles,
        "local",
        "opencode",
        &fixture.profile,
        &config,
    )
    .unwrap();

    let auth = fixture.auth_doc();
    assert_eq!(auth["opencode"]["key"], KEY);
    assert_eq!(auth["opencode-go"]["key"], KEY);
    assert_eq!(fixture.invocations(), vec!["opencode-go"]);
    assert_eq!(
        refreshed.auth_state,
        ProviderAccountAuthState::Authenticated
    );
    assert_eq!(refreshed.plan.as_deref(), Some("OpenCode Go, OpenCode Zen"));
    assert_eq!(refreshed.identity_summary, None);
    assert_eq!(
        refreshed.usage.management_url.as_deref(),
        Some("https://opencode.ai/console/go")
    );
    assert!(refreshed
        .services
        .iter()
        .any(|s| s.service_id == "opencode-go"
            && s.auth_state == ProviderAccountAuthState::Authenticated));
    assert!(refreshed
        .services
        .iter()
        .any(|s| s.service_id == "opencode"
            && s.auth_state == ProviderAccountAuthState::Authenticated));
}

#[tokio::test]
async fn refresh_enrolls_zen_companion_from_existing_go_console_login_and_sets_plan() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new();
    let auth_path = fixture.auth_path();
    std::fs::create_dir_all(auth_path.parent().unwrap()).unwrap();
    std::fs::write(
        &auth_path,
        format!(r#"{{"opencode-go":{{"type":"api","key":"{KEY}"}}}}"#),
    )
    .unwrap();

    let config = fixture.router.runtime_state.config_snapshot().await;
    let refreshed = crate::local::provider_requests::refresh_provider_account_profile_with_config(
        &fixture.router.provider_account_profiles,
        "local",
        "opencode",
        &fixture.profile,
        &config,
    )
    .unwrap();

    let auth = fixture.auth_doc();
    assert_eq!(auth["opencode-go"]["key"], KEY);
    assert_eq!(auth["opencode"]["key"], KEY);
    assert_eq!(fixture.invocations(), vec!["opencode"]);
    assert_eq!(refreshed.plan.as_deref(), Some("OpenCode Go, OpenCode Zen"));
    assert_eq!(
        refreshed.usage.management_url.as_deref(),
        Some("https://opencode.ai/console/go")
    );
}

#[tokio::test]
async fn zen_only_profile_sets_plan_and_console_management_url_without_go() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new();
    std::env::set_var("CHARIOX_TEST_OPENCODE_GO_USAGE_STATUS", "403");
    std::env::set_var("CHARIOX_TEST_OPENCODE_ZEN_MODELS_STATUS", "200");
    let auth_path = fixture.auth_path();
    std::fs::create_dir_all(auth_path.parent().unwrap()).unwrap();
    std::fs::write(
        &auth_path,
        format!(
            r#"{{"opencode":{{"type":"api","key":"{KEY}","metadata":{{"email":"owner@example.test","orgName":"Acme"}}}}}}"#
        ),
    )
    .unwrap();

    let config = fixture.router.runtime_state.config_snapshot().await;
    let refreshed = crate::local::provider_requests::refresh_provider_account_profile_with_config(
        &fixture.router.provider_account_profiles,
        "local",
        "opencode",
        &fixture.profile,
        &config,
    )
    .unwrap();

    let auth = fixture.auth_doc();
    assert!(auth.get("opencode-go").is_none());
    assert!(fixture.invocations().is_empty());
    assert_eq!(
        refreshed.auth_state,
        ProviderAccountAuthState::Authenticated
    );
    assert_eq!(refreshed.plan.as_deref(), Some("OpenCode Zen"));
    assert_eq!(
        refreshed.identity_summary.as_deref(),
        Some("Acme (owner@example.test)")
    );
    assert_eq!(
        refreshed.usage.management_url.as_deref(),
        Some("https://opencode.ai/console")
    );
}
