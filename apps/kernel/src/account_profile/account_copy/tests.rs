use super::*;
use crate::account_profile::{ProviderAccountProfileRegistry, StoredProviderAccountProfile};
use crate::error::DaemonError;
use crate::provider_account_copy::AccountCopyInstall;
use crate::provider_account_copy::{ProviderAccountCopyBinding, MAX_COPY_CREDENTIAL_BYTES};
use base64::Engine as _;
use chariox_kernel_base::account_profile::new_public_profile;
use chariox_kernel_base::account_profile::ProviderAccountAuthState;
use chariox_kernel_base::account_profile::ProviderAccountLabelSource;
use chariox_kernel_base::account_profile::ProviderAccountLocator;
use chariox_kernel_base::account_profile::ProviderAccountProfileOrigin;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn binding(operation: &str) -> ProviderAccountCopyBinding {
    ProviderAccountCopyBinding {
        operation_id: operation.into(),
        provider: "opencode".into(),
        source_profile_id: "profile-1".into(),
        source_kernel_id: "source".into(),
        source_key_thumbprint: "a".repeat(64),
        target_kernel_id: "target".into(),
        target_key_thumbprint: "b".repeat(64),
        replace: false,
    }
}

fn code_of(error: DaemonError) -> &'static str {
    match error {
        DaemonError::ProviderAccountCopy { code, .. } => code,
        other => panic!("expected an account copy refusal, got {other}"),
    }
}

#[test]
fn retrying_an_operation_with_only_replace_changed_names_that_difference() {
    let recorded = binding("copy-replace");
    let mut retry = recorded.clone();
    retry.replace = true;
    assert_eq!(
        code_of(recorded_operation_conflict(&recorded, &retry)),
        "provider_account_copy_replace_differs"
    );
    // Any other difference stays the generic conflict, replace changed or not.
    retry.source_profile_id = "profile-2".into();
    assert_eq!(
        code_of(recorded_operation_conflict(&recorded, &retry)),
        "provider_account_copy_conflict"
    );
}

#[test]
fn a_receiver_without_the_provider_cli_says_so() {
    for adapter in ["claude", "codex", "opencode"] {
        let missing = DaemonError::ProviderExecutableNotFound {
            adapter_key: adapter.into(),
            executable: adapter.into(),
        };
        assert_eq!(
            code_of(native::cli_missing_or_failed(missing)),
            "provider_account_copy_cli_missing"
        );
    }
    let other = DaemonError::LocalTransport {
        operation: "resolve provider",
        message: "unreadable".into(),
    };
    assert_eq!(
        code_of(native::cli_missing_or_failed(other)),
        "provider_account_copy_verification_failed"
    );
}

#[test]
fn only_a_locked_vault_is_reported_as_locked() {
    let locked = DaemonError::LocalTransport {
        operation: "credential_vault_locked",
        message: "locked".into(),
    };
    assert_eq!(
        code_of(crate::provider_account_copy::credential_read_failure(
            &locked
        )),
        "provider_account_copy_vault_locked"
    );
    let other = DaemonError::LocalTransport {
        operation: "read credential",
        message: "record missing".into(),
    };
    assert_eq!(
        code_of(crate::provider_account_copy::credential_read_failure(
            &other
        )),
        "provider_account_copy_credential_unreadable"
    );
}

fn opencode_profile(
    root: &crate::test_support::TestWorktree,
    login: &[u8],
) -> (ProviderAccountProfileRegistry, String) {
    let registry = ProviderAccountProfileRegistry::open(root.path().join("registry.json")).unwrap();
    let profile = registry
        .create_managed("owner", "opencode", "Source")
        .unwrap();
    let environment = registry
        .resolve_environment("owner", "opencode", &profile.profile_id)
        .unwrap();
    let auth = Path::new(&environment["XDG_DATA_HOME"]).join("opencode/credentials.json");
    fs::create_dir_all(auth.parent().unwrap()).unwrap();
    fs::write(auth, login).unwrap();
    (registry, profile.profile_id)
}

#[test]
fn an_opencode_login_exports_as_the_one_credential_string() {
    let root = crate::test_support::TestWorktree::new("opencode-copy-export");
    let login = br#"[{"id":"cred_openai","integrationID":"openai","value":{"type":"key","key":"fixture-export-login"}}]"#;
    let (registry, id) = opencode_profile(&root, login);
    let config = crate::config::DaemonConfig::for_tests();
    let credential = registry
        .export_account_copy_credential(&config, "owner", "opencode", &id)
        .unwrap();
    assert_eq!(credential.value().as_bytes(), login);
}

#[test]
fn an_opencode_login_over_the_copy_limit_is_refused_by_name() {
    let root = crate::test_support::TestWorktree::new("opencode-copy-too-large");
    let mut login =
        br#"[{"id":"cred_openai","integrationID":"openai","value":{"type":"key","key":""#.to_vec();
    login.extend(std::iter::repeat_n(b'k', MAX_COPY_CREDENTIAL_BYTES));
    login.extend_from_slice(br#""}}]"#);
    let (registry, id) = opencode_profile(&root, &login);
    let config = crate::config::DaemonConfig::for_tests();
    let error = registry
        .export_account_copy_credential(&config, "owner", "opencode", &id)
        .unwrap_err();
    assert_eq!(code_of(error), "provider_account_copy_credential_too_large");
}

#[test]
fn a_vault_that_will_not_take_the_login_is_locked_only_when_it_is() {
    let locked = DaemonError::LocalTransport {
        operation: "credential_vault_locked",
        message: "locked".into(),
    };
    assert_eq!(
        code_of(vault_store_failure(&locked)),
        "provider_account_copy_vault_locked"
    );
    let damaged = DaemonError::LocalTransport {
        operation: "write credential",
        message: "vault file is damaged".into(),
    };
    assert_eq!(
        code_of(vault_store_failure(&damaged)),
        "provider_account_copy_vault_unreadable"
    );
}

fn antigravity_profile(
    root: &crate::test_support::TestWorktree,
    label: &str,
    oauth_creds: Option<&[u8]>,
    user_settings: Option<&[u8]>,
) -> (ProviderAccountProfileRegistry, String, PathBuf) {
    let registry = ProviderAccountProfileRegistry::open(root.path().join("registry.json")).unwrap();
    let profile = registry
        .create_managed("owner", "antigravity", label)
        .unwrap();
    let environment = registry
        .resolve_environment("owner", "antigravity", &profile.profile_id)
        .unwrap();
    let gemini_dir = PathBuf::from(&environment[crate::provider::ANTIGRAVITY_GEMINI_DIR_ENV]);
    let auth_dir = gemini_dir.join("antigravity-acp");
    fs::create_dir_all(&auth_dir).unwrap();
    if let Some(oauth_creds) = oauth_creds {
        fs::write(auth_dir.join("antigravity-oauth-token"), oauth_creds).unwrap();
    }
    if let Some(user_settings) = user_settings {
        fs::write(auth_dir.join("jetski_state.pbtxt"), user_settings).unwrap();
    }
    (registry, profile.profile_id, gemini_dir)
}

fn write_fake_antigravity_cli(path: &Path) {
    let script = r#"#!/bin/sh
IFS= read -r _ || exit 1
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"agentInfo":{"version":"1.5.24"}}}'
IFS= read -r req || exit 1
case "$req" in
  *'"method":"logout"'*)
    if [ "$AGY_CLI_FORCE_FILE_TOKEN_STORAGE" = "1" ]; then
      printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{}}'
    else
      printf '%s\n' '{"jsonrpc":"2.0","id":2,"error":{"code":-32001,"message":"keyring logout not allowed for isolated profile"}}'
    fi
    ;;
  *)
    if [ "$AGY_CLI_FORCE_FILE_TOKEN_STORAGE" = "1" ] && [ -s "$GEMINI_HOME/antigravity-acp/antigravity-oauth-token" ] && [ -s "$GEMINI_HOME/antigravity-acp/jetski_state.pbtxt" ] && grep -q "refresh_token" "$GEMINI_HOME/antigravity-acp/antigravity-oauth-token"; then
      printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","models":{"currentModelId":"gemini-4-flash","availableModels":[{"modelId":"gemini-4-flash","name":"Gemini 4 Flash"}]}}}'
    else
      printf '%s\n' '{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"Authentication required"}}'
    fi
    ;;
esac
"#;
    fs::write(path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
}

#[test]
fn agy_copy_export_picks_up_both_login_files() {
    let root = crate::test_support::TestWorktree::new("agy-copy-export");
    let oauth = br#"{"refresh_token":"fixture-agy-refresh","access_token":"fixture-agy-access"}"#;
    let settings = &[
        0x0a, 0x07, b'f', b'i', b'x', b't', b'u', b'r', b'e', 0xff, 0x01,
    ];
    let (registry, id, gemini_dir) =
        antigravity_profile(&root, "Source", Some(oauth), Some(settings));
    fs::write(
        gemini_dir.join("antigravity-acp/conversation_summaries.db"),
        b"non-portable-session-history",
    )
    .unwrap();

    let config = crate::config::DaemonConfig::for_tests();
    let credential = registry
        .export_account_copy_credential(&config, "owner", "antigravity", &id)
        .expect("Antigravity account copy export must carry both login files");

    let parsed: serde_json::Value =
        serde_json::from_str(credential.value()).expect("Antigravity copy bundle must be JSON");
    assert_eq!(parsed["version"], 1);
    let files = parsed["files"].as_object().expect("bundle files map");
    assert_eq!(
        files.len(),
        2,
        "only the two Antigravity login files travel"
    );
    let decoded_oauth = base64::engine::general_purpose::STANDARD
        .decode(
            files["antigravity-acp/antigravity-oauth-token"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
    let decoded_settings = base64::engine::general_purpose::STANDARD
        .decode(
            files["antigravity-acp/jetski_state.pbtxt"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
    assert_eq!(decoded_oauth, oauth);
    assert_eq!(decoded_settings, settings);
    assert!(
        registry
            .credential_is_shared("owner", "antigravity", &id)
            .unwrap(),
        "exporting a renewable Antigravity OAuth login records issued provenance"
    );

    let mut oversized = oauth.to_vec();
    oversized.extend(std::iter::repeat_n(b'x', MAX_COPY_CREDENTIAL_BYTES));
    fs::write(
        gemini_dir.join("antigravity-acp/jetski_state.pbtxt"),
        oversized,
    )
    .unwrap();
    let too_large = registry
        .export_account_copy_credential(&config, "owner", "antigravity", &id)
        .unwrap_err();
    assert_eq!(
        code_of(too_large),
        "provider_account_copy_credential_too_large"
    );
}

#[cfg(unix)]
#[test]
fn agy_copy_install_writes_both_files_mode_600_and_authenticates() {
    crate::test_support::isolated_env_test!();
    use std::os::unix::fs::PermissionsExt as _;

    let root = crate::test_support::TestWorktree::new("agy-copy-install");
    std::env::set_var("CHARIOX_HOME", root.path().join("chariox-home"));
    std::env::set_var("HOME", root.path().join("native-home"));
    let fake_cli = root.path().join("fake-agy");
    write_fake_antigravity_cli(&fake_cli);
    std::env::set_var("CHARIOX_ANTIGRAVITY_BIN", &fake_cli);

    let oauth = br#"{"refresh_token":"fixture-agy-refresh","access_token":"fixture-agy-access"}"#;
    let settings = &[0x0a, 0x05, b'p', b'r', b'o', b't', b'o', 0x80, 0xfe];
    let (source_registry, source_id, _) =
        antigravity_profile(&root, "Source", Some(oauth), Some(settings));
    let source_config = crate::config::DaemonConfig::for_tests();
    let credential = source_registry
        .export_account_copy_credential(&source_config, "owner", "antigravity", &source_id)
        .expect("export Antigravity bundle");

    let target_registry =
        ProviderAccountProfileRegistry::open(root.path().join("target/registry.json")).unwrap();
    let target_config = crate::config::DaemonConfig::for_tests();
    let copy_binding = ProviderAccountCopyBinding {
        operation_id: "agy-install-1".into(),
        provider: "antigravity".into(),
        source_profile_id: source_id.clone(),
        source_kernel_id: "source-kernel".into(),
        source_key_thumbprint: "a".repeat(64),
        target_kernel_id: "target-kernel".into(),
        target_key_thumbprint: "b".repeat(64),
        replace: false,
    };
    let installed = target_registry
        .install_account_copy(&target_config, "local", &copy_binding, &credential)
        .expect("install Antigravity copy");
    let AccountCopyInstall::Fresh(receipt) = installed else {
        panic!("expected fresh install");
    };

    let target_env = target_registry
        .resolve_environment("local", "antigravity", &receipt.account_profile)
        .unwrap();
    let target_gemini = PathBuf::from(&target_env[crate::provider::ANTIGRAVITY_GEMINI_DIR_ENV]);
    let oauth_path = target_gemini.join("antigravity-acp/antigravity-oauth-token");
    let settings_path = target_gemini.join("antigravity-acp/jetski_state.pbtxt");
    assert_eq!(fs::read(&oauth_path).unwrap(), oauth);
    assert_eq!(fs::read(&settings_path).unwrap(), settings);
    assert_eq!(
        fs::symlink_metadata(&oauth_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(
        fs::symlink_metadata(&settings_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert!(
        !crate::provider::provider_account_credential_uses_vault(
            "local",
            "antigravity",
            &receipt.account_profile,
        )
        .unwrap(),
        "Antigravity copy lives in its native files and never creates a Vault launch record"
    );

    let status = crate::local::provider_requests::observe_provider_auth_status(
        &target_registry,
        "local",
        "antigravity",
        &receipt.account_profile,
        &target_config,
    )
    .expect("GetProviderAuthStatus backing probe must succeed on copied profile");
    assert_eq!(status.auth_state, "authenticated");
    assert_eq!(
        target_registry
            .get("local", "antigravity", &receipt.account_profile)
            .unwrap()
            .auth_state,
        ProviderAccountAuthState::Authenticated
    );

    crate::provider::invalidate_antigravity_account_catalog("local", &receipt.account_profile);
    let catalog = crate::provider::antigravity_provider_catalog(
        "local",
        &receipt.account_profile,
        &target_env,
    );
    assert_eq!(catalog.connected, vec!["antigravity"]);

    let launch_request = crate::provider::LaunchProviderRequest::new(
        "session-copy",
        "antigravity",
        "antigravity",
        &receipt.account_profile,
        "gemini-4-flash",
    )
    .with_provider_account_env(target_env.clone());
    let launch = crate::provider::plan_antigravity_launch(Some(&launch_request))
        .expect("copied Antigravity profile launch must plan");
    assert_eq!(
        launch
            .pty_env
            .get("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")
            .map(String::as_str),
        Some("1")
    );

    crate::provider::logout_antigravity("local", &receipt.account_profile, &target_env)
        .expect("logout on copied Antigravity profile must force file token storage");

    // Replica refresh reads the same single per-provider file set cleanly.
    let first_export = source_registry
        .export_materialization("owner", "antigravity", &source_id)
        .unwrap();
    let replica_registry =
        ProviderAccountProfileRegistry::open(root.path().join("replica/registry.json")).unwrap();
    let replica = replica_registry
        .materialize_replica("owner", &first_export)
        .unwrap();
    let rotated_settings = &[0x0a, 0x07, b'r', b'o', b't', b'a', b't', b'e', b'd', 0xff];
    fs::write(
        PathBuf::from(
            &source_registry
                .resolve_environment("owner", "antigravity", &source_id)
                .unwrap()[crate::provider::ANTIGRAVITY_GEMINI_DIR_ENV],
        )
        .join("antigravity-acp/jetski_state.pbtxt"),
        rotated_settings,
    )
    .unwrap();
    let second_export = source_registry
        .export_materialization("owner", "antigravity", &source_id)
        .unwrap();
    replica_registry
        .materialize_replica("owner", &second_export)
        .expect("Antigravity replica refresh must update portable login files");
    let replica_gemini = PathBuf::from(
        &replica_registry
            .resolve_environment("owner", "antigravity", &replica.profile_id)
            .unwrap()[crate::provider::ANTIGRAVITY_GEMINI_DIR_ENV],
    );
    assert_eq!(
        fs::read(replica_gemini.join("antigravity-acp/jetski_state.pbtxt")).unwrap(),
        rotated_settings
    );
}

#[cfg(unix)]
#[test]
fn agy_copy_digest_and_conflict_check_cover_the_bundle() {
    crate::test_support::isolated_env_test!();

    let root = crate::test_support::TestWorktree::new("agy-copy-digest");
    std::env::set_var("CHARIOX_HOME", root.path().join("chariox-home"));
    std::env::set_var("HOME", root.path().join("native-home"));
    std::env::set_var("CHARIOX_ANTIGRAVITY_BIN", root.path().join("missing-agy"));

    let oauth_v1 = br#"{"refresh_token":"agy-refresh-v1","access_token":"agy-access-v1"}"#;
    let settings_v1 = &[0x0a, 0x02, b'v', b'1', 0xff];
    let (source_registry, source_id, source_gemini) =
        antigravity_profile(&root, "Source", Some(oauth_v1), Some(settings_v1));
    let config = crate::config::DaemonConfig::for_tests();
    let bundle_v1 = source_registry
        .export_account_copy_credential(&config, "owner", "antigravity", &source_id)
        .expect("export initial bundle");

    let target_registry =
        ProviderAccountProfileRegistry::open(root.path().join("target/registry.json")).unwrap();
    let copy_binding = ProviderAccountCopyBinding {
        operation_id: "agy-digest-op".into(),
        provider: "antigravity".into(),
        source_profile_id: source_id.clone(),
        source_kernel_id: "source".into(),
        source_key_thumbprint: "a".repeat(64),
        target_kernel_id: "target".into(),
        target_key_thumbprint: "b".repeat(64),
        replace: false,
    };

    // Reserve the operation in Prepared phase before CLI check fails.
    let missing_cli = target_registry
        .install_account_copy(&config, "local", &copy_binding, &bundle_v1)
        .err()
        .expect("missing CLI must refuse before publication");
    assert_eq!(code_of(missing_cli), "provider_account_copy_cli_missing");

    // Mutate ONLY user_settings.pb: the bundle digest must catch the change.
    let settings_v2 = &[0x0a, 0x02, b'v', b'2', 0xfe];
    fs::write(
        source_gemini.join("antigravity-acp/jetski_state.pbtxt"),
        settings_v2,
    )
    .unwrap();
    let bundle_settings_changed = source_registry
        .export_account_copy_credential(&config, "owner", "antigravity", &source_id)
        .unwrap();
    let settings_conflict = target_registry
        .install_account_copy(&config, "local", &copy_binding, &bundle_settings_changed)
        .err()
        .expect("changing user_settings.pb on a prepared operation must conflict");
    assert_eq!(code_of(settings_conflict), "provider_account_copy_conflict");

    // Restore user_settings.pb, mutate ONLY oauth_creds.json: digest catches that too.
    fs::write(
        source_gemini.join("antigravity-acp/jetski_state.pbtxt"),
        settings_v1,
    )
    .unwrap();
    fs::write(
        source_gemini.join("antigravity-acp/antigravity-oauth-token"),
        br#"{"refresh_token":"agy-refresh-v2","access_token":"agy-access-v2"}"#,
    )
    .unwrap();
    let bundle_oauth_changed = source_registry
        .export_account_copy_credential(&config, "owner", "antigravity", &source_id)
        .unwrap();
    let oauth_conflict = target_registry
        .install_account_copy(&config, "local", &copy_binding, &bundle_oauth_changed)
        .err()
        .expect("changing oauth_creds.json on a prepared operation must conflict");
    assert_eq!(code_of(oauth_conflict), "provider_account_copy_conflict");

    // Retrying with the exact original bundle recovers once the CLI is installed.
    let fake_cli = root.path().join("fake-agy");
    write_fake_antigravity_cli(&fake_cli);
    std::env::set_var("CHARIOX_ANTIGRAVITY_BIN", &fake_cli);
    let recovered = target_registry
        .install_account_copy(&config, "local", &copy_binding, &bundle_v1)
        .expect("same operation and bundle must recover");
    let AccountCopyInstall::Fresh(receipt) = recovered else {
        panic!("expected fresh install after recovery");
    };

    // Once installed, a retry preserves any target-side refresh and returns Replay.
    let target_gemini = PathBuf::from(
        &target_registry
            .resolve_environment("local", "antigravity", &receipt.account_profile)
            .unwrap()[crate::provider::ANTIGRAVITY_GEMINI_DIR_ENV],
    );
    fs::write(
        target_gemini.join("antigravity-acp/jetski_state.pbtxt"),
        b"target-refreshed-settings",
    )
    .unwrap();
    let replay = target_registry
        .install_account_copy(&config, "local", &copy_binding, &bundle_v1)
        .unwrap();
    assert!(matches!(replay, AccountCopyInstall::Replay(ref r) if r == &receipt));
    assert_eq!(
        fs::read(target_gemini.join("antigravity-acp/jetski_state.pbtxt")).unwrap(),
        b"target-refreshed-settings"
    );

    // Another operation without explicit replacement conflicts; with replace=true it updates.
    let mut next_binding = copy_binding.clone();
    next_binding.operation_id = "agy-digest-op-2".into();
    let conflict = target_registry
        .install_account_copy(&config, "local", &next_binding, &bundle_oauth_changed)
        .err()
        .expect("second operation without replace=true must conflict");
    assert_eq!(code_of(conflict), "provider_account_copy_conflict");

    next_binding.replace = true;
    assert!(matches!(
        target_registry
            .install_account_copy(&config, "local", &next_binding, &bundle_oauth_changed)
            .unwrap(),
        AccountCopyInstall::Fresh(_)
    ));
}

#[test]
fn agy_copy_replace_removes_stale_optional_user_settings() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let previous_bin = std::env::var_os("CHARIOX_ANTIGRAVITY_BIN");

    let root = crate::test_support::TestWorktree::new("agy-copy-replace-drop-optional");
    let fake_cli = root.path().join("fake-agy-oauth-only");
    let script = r#"#!/bin/sh
IFS= read -r _ || exit 1
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"agentInfo":{"version":"1.5.24"}}}'
IFS= read -r _ || exit 1
if [ "$AGY_CLI_FORCE_FILE_TOKEN_STORAGE" = "1" ] && [ -s "$GEMINI_HOME/antigravity-acp/antigravity-oauth-token" ] && grep -q "refresh_token" "$GEMINI_HOME/antigravity-acp/antigravity-oauth-token"; then
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","models":{"currentModelId":"gemini-4-flash","availableModels":[{"modelId":"gemini-4-flash","name":"Gemini 4 Flash"}]}}}'
else
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"Authentication required"}}'
fi
"#;
    fs::write(&fake_cli, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&fake_cli, fs::Permissions::from_mode(0o700)).unwrap();
    }
    std::env::set_var("CHARIOX_ANTIGRAVITY_BIN", &fake_cli);

    let oauth_v1 = br#"{"refresh_token":"agy-replace-v1","access_token":"a1"}"#;
    let oauth_v2 = br#"{"refresh_token":"agy-replace-v2","access_token":"a2"}"#;
    let settings_v1 = b"\x0a\x05old-s";

    let (source_registry, source_id, source_gemini) =
        antigravity_profile(&root, "source", Some(oauth_v1), Some(settings_v1));
    let target_registry =
        ProviderAccountProfileRegistry::open(root.path().join("target/accounts.json")).unwrap();
    let config = crate::config::DaemonConfig::for_tests();

    let bundle_with_settings = source_registry
        .export_account_copy_credential(&config, "owner", "antigravity", &source_id)
        .unwrap();
    let mut copy_binding = binding("agy-replace-op-1");
    copy_binding.provider = "antigravity".into();
    copy_binding.source_profile_id = source_id.clone();

    let installed = target_registry
        .install_account_copy(&config, "owner", &copy_binding, &bundle_with_settings)
        .unwrap();
    let AccountCopyInstall::Fresh(receipt) = installed else {
        panic!("expected fresh install");
    };
    let target_env = target_registry
        .resolve_environment("owner", "antigravity", &receipt.account_profile)
        .unwrap();
    let target_gemini = PathBuf::from(&target_env[crate::provider::ANTIGRAVITY_GEMINI_DIR_ENV]);
    assert_eq!(
        fs::read(target_gemini.join("antigravity-acp/jetski_state.pbtxt")).unwrap(),
        settings_v1
    );

    // Replace with a new login that has no user_settings.pb; stale settings must disappear.
    fs::write(
        source_gemini.join("antigravity-acp/antigravity-oauth-token"),
        oauth_v2,
    )
    .unwrap();
    fs::remove_file(source_gemini.join("antigravity-acp/jetski_state.pbtxt")).unwrap();
    let bundle_without_settings = source_registry
        .export_account_copy_credential(&config, "owner", "antigravity", &source_id)
        .unwrap();
    let mut replace_binding = copy_binding.clone();
    replace_binding.operation_id = "agy-replace-op-2".into();
    replace_binding.replace = true;
    assert!(matches!(
        target_registry
            .install_account_copy(&config, "owner", &replace_binding, &bundle_without_settings)
            .unwrap(),
        AccountCopyInstall::Fresh(_)
    ));
    assert_eq!(
        fs::read(target_gemini.join("antigravity-acp/antigravity-oauth-token")).unwrap(),
        oauth_v2
    );
    assert!(
        !target_gemini
            .join("antigravity-acp/jetski_state.pbtxt")
            .exists(),
        "stale jetski_state.pbtxt from the replaced Antigravity copy must be removed"
    );

    match previous_bin {
        Some(value) => std::env::set_var("CHARIOX_ANTIGRAVITY_BIN", value),
        None => std::env::remove_var("CHARIOX_ANTIGRAVITY_BIN"),
    }
}

#[test]
fn agy_copy_unsupported_provider_gives_honest_error_while_signed_out_keeps_sign_in_message() {
    crate::test_support::isolated_env_test!();

    let root = crate::test_support::TestWorktree::new("agy-copy-unsupported-provider");
    let state_root = root.path().join("state");
    fs::create_dir_all(&state_root).unwrap();
    std::env::set_var("CHARIOX_HOME", &state_root);
    std::env::set_var("HOME", root.path().join("native-home"));

    let mut config = crate::config::DaemonConfig::for_tests();
    config.daemon_id = "source-kernel".into();
    config.host_machine_id = "source-machine".into();
    config.user_config_path = state_root.join("config.toml");
    config.user_config.state.path = Some(state_root.join("state.db").display().to_string());
    config.user_config.history.operational.path =
        Some(state_root.join("history.db").display().to_string());
    config.user_config.credential_vault.path = state_root.join("vault.enc").display().to_string();
    let config = config.with_session_history_root(state_root.join("sessions"));

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let app = Arc::new(tokio::sync::Mutex::new(
            crate::app::DaemonApp::bootstrap(config.clone()).unwrap(),
        ));
        let registry = app.lock().await.provider_account_profile_registry().clone();
        {
            let mut document = registry.write_document().unwrap();
            for (profile_id, label, auth_state) in [
                (
                    "gemini-signed-out",
                    "Signed out",
                    ProviderAccountAuthState::NotConfigured,
                ),
                (
                    "gemini-signed-in",
                    "Signed in",
                    ProviderAccountAuthState::Authenticated,
                ),
            ] {
                let mut public = new_public_profile(
                    "local",
                    "gemini",
                    profile_id,
                    label,
                    ProviderAccountProfileOrigin::CharioxCreated,
                    false,
                );
                public.auth_state = auth_state;
                document.profiles.push(StoredProviderAccountProfile {
                    public,
                    locator: ProviderAccountLocator::Antigravity {
                        gemini_dir: root.path().join(profile_id),
                    },
                    provider_account_id: None,
                    antigravity_account_id: None,
                    label_source: Some(ProviderAccountLabelSource::Explicit),
                    materialized_replica: false,
                    pending_native_validation: false,
                    legacy_unpinned_replica: false,
                    replica_previous_default_profile_id: None,
                    replica_root_identity: None,
                    managed_context_replica: None,
                    transferred_from: None,
                    local_credential_source: None,
                    signed_in_once: None,
                    lineage_id: None,
                    label_stamp: None,
                    claude_mode_stamp: None,
                });
            }
            registry.persist_locked(&document).unwrap();
        }

        // Direct export entry point: signed-out keeps sign-in message; authenticated says unsupported.
        let signed_out_export = registry
            .export_account_copy_credential(&config, "local", "gemini", "gemini-signed-out")
            .unwrap_err();
        let signed_out_text = signed_out_export.to_string();
        assert_eq!(code_of(signed_out_export), "provider_account_copy_profile");
        assert!(signed_out_text.contains("sign in"));

        let signed_in_export = registry
            .export_account_copy_credential(&config, "local", "gemini", "gemini-signed-in")
            .unwrap_err();
        let export_text = signed_in_export.to_string();
        assert!(
            export_text.contains("copying Gemini accounts is not supported yet"),
            "expected honest unsupported-provider message, got: {export_text}"
        );
        assert!(
            !export_text.to_ascii_lowercase().contains("sign in"),
            "must never ask an authenticated account to sign in: {export_text}"
        );

        // Public CopyProviderAccountToKernel router entry point: same contract.
        let router =
            crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(app, 16);
        let dispatch = |account_profile: &str, op: &str| {
            let router = &router;
            let req_json = serde_json::json!({"CopyProviderAccountToKernel": {
                "provider": "gemini",
                "account_profile": account_profile,
                "operation_id": op,
                "target_kernel_id": "target-kernel",
                "target_key_thumbprint": "b".repeat(64),
                "replace": false,
            }});
            let req: crate::local::LocalDaemonRequest = serde_json::from_value(req_json).unwrap();
            let mut cmd = crate::runtime::command::KernelCommand::from_local_request(
                format!("cmd-{op}"),
                None,
                None,
                &req,
            );
            async move {
                cmd.caller = router
                    .local_terminal_caller(
                        crate::runtime::command::KernelCommandSource::LocalIpc,
                        "agy-copy-test",
                    )
                    .await;
                router.dispatch(cmd, req).await.unwrap_err()
            }
        };

        let router_signed_out = dispatch("gemini-signed-out", "op-out").await;
        let public_out = crate::transport::kernel_protocol::map_kernel_error(&router_signed_out);
        assert_eq!(public_out.code, "provider_account_copy_profile");
        assert!(public_out.message.contains("sign in"));

        let router_signed_in = dispatch("gemini-signed-in", "op-in").await;
        let public_in = crate::transport::kernel_protocol::map_kernel_error(&router_signed_in);
        assert!(
            public_in
                .message
                .contains("copying Gemini accounts is not supported yet"),
            "expected honest unsupported-provider message from router, got: {}",
            public_in.message
        );
        assert!(
            !public_in.message.to_ascii_lowercase().contains("sign in"),
            "must never ask an authenticated account to sign in: {}",
            public_in.message
        );
    });
}

#[cfg(unix)]
#[test]
fn codex_copy_install_does_not_require_or_write_target_vault() {
    crate::test_support::isolated_env_test!();
    use std::os::unix::fs::PermissionsExt as _;

    let root = crate::test_support::TestWorktree::new("codex-copy-locked-vault");
    std::env::set_var("CHARIOX_HOME", root.path().join("home"));
    std::env::set_var("HOME", root.path().join("native-home"));
    let fake_cli = root.path().join("fake-codex");
    fs::write(
        &fake_cli,
        "#!/bin/sh\n[ \"$1 $2\" = 'login status' ] || exit 2\n[ -s \"$CODEX_HOME/auth.json\" ] || exit 1\n",
    )
    .unwrap();
    fs::set_permissions(&fake_cli, fs::Permissions::from_mode(0o700)).unwrap();
    std::env::set_var("CHARIOX_CODEX_BIN", &fake_cli);

    let source_registry =
        ProviderAccountProfileRegistry::open(root.path().join("source/registry.json")).unwrap();
    let source = source_registry
        .create_managed("local", "codex", "Source Codex")
        .unwrap();
    let source_env = source_registry
        .resolve_environment("local", "codex", &source.profile_id)
        .unwrap();
    let auth = r#"{"tokens":{"access_token":"synthetic-codex-locked-vault"}}"#;
    fs::write(Path::new(&source_env["CODEX_HOME"]).join("auth.json"), auth).unwrap();
    source_registry
        .update_observation(
            "local",
            "codex",
            &source.profile_id,
            ProviderAccountAuthState::Authenticated,
            None,
            None,
            None,
            None,
        )
        .unwrap();

    let source_config = crate::config::DaemonConfig::for_tests();
    let credential = source_registry
        .export_account_copy_credential(&source_config, "local", "codex", &source.profile_id)
        .expect("export Codex native auth");

    let target_vault = root.path().join("target-vault/vault.json");
    fs::create_dir_all(target_vault.parent().unwrap()).unwrap();
    crate::secret::create_chariox_encrypted_vault_for_test(&target_vault, "fixture-pass").unwrap();
    let vault_before = fs::read(&target_vault).unwrap();
    let mut target_config = crate::config::DaemonConfig::for_tests();
    target_config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    target_config.user_config.credential_vault.path = target_vault.to_string_lossy().into_owned();
    assert!(
        !crate::secret::chariox_encrypted_vault_status(&target_vault)
            .unwrap()
            .unlocked,
        "fixture: target Vault must start locked"
    );

    let target_registry =
        ProviderAccountProfileRegistry::open(root.path().join("target/registry.json")).unwrap();
    let copy_binding = ProviderAccountCopyBinding {
        operation_id: "codex-locked-vault-install".into(),
        provider: "codex".into(),
        source_profile_id: source.profile_id,
        source_kernel_id: "source-kernel".into(),
        source_key_thumbprint: "a".repeat(64),
        target_kernel_id: "target-kernel".into(),
        target_key_thumbprint: "b".repeat(64),
        replace: false,
    };
    let installed = target_registry
        .install_account_copy(&target_config, "local", &copy_binding, &credential)
        .expect("Codex copy must install even when the receiving Vault is locked");
    let AccountCopyInstall::Fresh(receipt) = installed else {
        panic!("expected fresh install");
    };
    let target_env = target_registry
        .resolve_environment("local", "codex", &receipt.account_profile)
        .unwrap();
    assert_eq!(
        fs::read_to_string(Path::new(&target_env["CODEX_HOME"]).join("auth.json")).unwrap(),
        auth
    );
    assert!(
        !crate::provider::provider_account_credential_uses_vault(
            "local",
            "codex",
            &receipt.account_profile,
        )
        .unwrap(),
        "Codex copy must never create a Vault launch record"
    );
    assert!(
        !crate::provider::provider_account_credential_registered(
            "local",
            "codex",
            &receipt.account_profile,
        )
        .unwrap(),
        "Codex copy must never register a Vault credential entry"
    );
    assert_eq!(
        fs::read(&target_vault).unwrap(),
        vault_before,
        "locked target Vault file must remain byte-identical"
    );
    assert!(
        !crate::secret::chariox_encrypted_vault_status(&target_vault)
            .unwrap()
            .unlocked
    );
}
