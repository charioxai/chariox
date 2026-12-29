// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 3005: Browser "Save to Vault" must tell the truth when a post-Vault step fails,
//! and a second press must not fail with a duplicate or create a second entry.
use super::*;
use crate::local::KernelBrowserDialogAction;
use crate::test_temp_dir::TestTempDir;

const INVENTED_ORIGIN: &str = "https://accounts.example.test";
const INVENTED_USER: &str = "alex@example.test";
const INVENTED_PASSWORD: &str = "InventedPass!3005-not-real";

/// Scripted browser host for `host.secret` (`peek_password_save` / `discard_password_save`).
/// If `$1/fail-discard` exists, `discard_password_save` fails once (removing the flag file)
/// while leaving the pending save dialog open on the host.
const CONTROLLER: &str = r##"set -eu
while IFS= read -r request; do
 id=${request#*:}; id=${id%%,*}
 case "$request" in
  *'"method":"health"'*) result='{"state":"ready","process_id":'$$',"diagnostic_code":null}' ;;
  *'"method":"host.end_waits"'*) result='{}' ;;
  *'"op":"peek_password_save"'*)
   if [ -f "$1/discarded" ]; then
     result='{"found":false}'
   elif [ -f "$1/peek.json" ]; then
     result=$(cat "$1/peek.json")
   else
     result='{"found":true,"dialog_id":"dlg-3005","target_id":"target-1","origin":"https://accounts.example.test","username":"alex@example.test","password":"InventedPass!3005-not-real","default_prompt":"accounts.example.test (alex@example.test)"}'
   fi ;;
  *'"op":"discard_password_save"'*)
   printf 'x' >> "$1/discard-calls"
   if [ -f "$1/fail-discard" ]; then
     rm -f "$1/fail-discard"
     printf '{"id":%s,"ok":false,"error":{"code":"host_unavailable","message":"browser host lost during discard"}}\n' "$id"
     continue
   fi
   touch "$1/discarded"
   result='{"generation":1,"tabs":[{"tab_id":"host-tab-fixture","document_id":"doc-1","url":"https://accounts.example.test/login","title":"Sign in"}],"dialogs":[]}' ;;
  *'"method":"host.browser"'*)
   result='{"generation":1,"tabs":[{"tab_id":"host-tab-fixture","document_id":"doc-1"}]}' ;;
  *'"method":"shutdown"'*)
   printf '{"id":%s,"ok":true,"result":{"state":"stopped","process_id":null,"diagnostic_code":null}}\n' "$id"
   exit 0 ;;
  *) result='{}' ;;
 esac
 printf '{"id":%s,"ok":true,"result":%s}\n' "$id" "$result"
done
"##;

fn unlocked_vault_config(root: &std::path::Path) -> DaemonConfig {
    std::env::set_var("HOME", root.join("home"));
    std::env::set_var("CHARIOX_HOME", root.join("state"));
    let mut config = DaemonConfig::for_tests();
    let vault = root.join("vault/vault.enc");
    std::fs::create_dir_all(vault.parent().unwrap()).unwrap();
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = vault.display().to_string();
    crate::secret::create_chariox_encrypted_vault_for_test(&vault, "test-passphrase-3005").unwrap();
    crate::secret::unlock_chariox_encrypted_vault(
        &vault,
        "test-passphrase-3005",
        crate::secret::VaultUnlockLease::TtlMinutes(30),
    )
    .unwrap();
    config
}

async fn accept_save_password(router: &CommandRouter) -> Result<Value, DaemonError> {
    accept_save_password_dialog(router, "dlg-3005", None).await
}

async fn accept_save_password_dialog(
    router: &CommandRouter,
    dialog_id: &str,
    prompt_text: Option<&str>,
) -> Result<Value, DaemonError> {
    let command = KernelBrowserCommand::Dialog {
        tab_id: "host-tab-fixture".into(),
        generation: 1,
        document_id: "doc-1".into(),
        dialog_id: dialog_id.into(),
        action: KernelBrowserDialogAction::Accept,
        prompt_text: prompt_text.map(str::to_owned),
    };
    let request = LocalDaemonRequest::KernelBrowser(KernelBrowserRequest { command });
    let response =
        Box::pin(router.dispatch(terminal_command("row-3005-save", &request), request)).await?;
    let LocalDaemonResponse::KernelBrowser { result } = response else {
        panic!("expected KernelBrowser response");
    };
    Ok(result)
}

#[test]
fn browser_password_save_rolls_back_vault_entry_when_observation_protection_fails() {
    let _environment = crate::env_lock::lock();
    run_test(|| {
        Box::pin(async {
            let temp = TestTempDir::new("row-3005-protect-fail");
            let root = temp.path().to_path_buf();
            let config = unlocked_vault_config(&root);
            let scope = crate::runtime::kernel_browser_host::KernelBrowserHost::profile_key(
                crate::session::DEFAULT_LOCAL_USER_ID,
            );
            let app = DaemonApp::bootstrap(config.clone()).unwrap();
            let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
            let script = root.join("controller.sh");
            std::fs::write(&script, CONTROLLER).unwrap();
            router.runtime_state().install_quiet_browser_fixture(
                crate::session::DEFAULT_LOCAL_USER_ID,
                &script,
                &root,
            );

            // Fill observation provenance keys to their 256-entry cap so Vault write succeeds
            // first and the subsequent observation-protection step fails.
            let protection = &router
                .runtime_state()
                .owned
                .kernel_browser_secret_observations;
            for idx in 0..256 {
                protection
                    .register_credential_source(&scope, Some(&format!("pre-{idx}")))
                    .unwrap();
            }

            let err = accept_save_password(&router)
                .await
                .expect_err("protection failure must fail the save request");
            assert!(
                !err.to_string().contains(INVENTED_PASSWORD),
                "error must never echo the password: {err}"
            );

            // Because saving reported failure, nothing may remain in the registry or encrypted Vault.
            let creds = crate::credential::load_user_credentials().unwrap();
            assert!(
                creds.is_empty(),
                "failed save must not leave an entry in credential registry: {creds:?}"
            );
            assert!(
                !root.join("discard-calls").exists(),
                "failed protection must not discard the pending save prompt"
            );

            // Free one observation key slot: pressing Save to Vault again must succeed cleanly once
            // (and must not collide with any orphaned Vault slot from the rolled-back attempt).
            protection.drop_value(&scope, "pre-0", "", false).unwrap();
            let saved = accept_save_password(&router)
                .await
                .expect("retry after protection recovery must succeed");
            let cred_id = saved["saved_to_vault"]["credential_id"]
                .as_str()
                .expect("saved_to_vault.credential_id");
            assert_eq!(saved["saved_to_vault"]["origin"], INVENTED_ORIGIN);

            let creds = crate::credential::load_user_credentials().unwrap();
            assert_eq!(creds.len(), 1);
            assert_eq!(creds[0].id, cred_id);
            let service = crate::secret::RuntimeSecretService::with_vault_config(
                creds,
                &config.user_config.credential_vault,
            )
            .unwrap();
            assert_eq!(
                service
                    .browser_secret_input_for_target_url(cred_id, &format!("{INVENTED_ORIGIN}/app"))
                    .unwrap(),
                INVENTED_PASSWORD
            );
            assert!(root.join("discarded").exists());

            router.runtime_state().shutdown_cleanup().await.unwrap();
        })
    });
}

#[test]
fn browser_password_save_rollback_preserves_shared_value_observation_protection() {
    let _environment = crate::env_lock::lock();
    run_test(|| {
        Box::pin(async {
            let temp = TestTempDir::new("row-3005-shared-value-rollback");
            let root = temp.path().to_path_buf();
            let config = unlocked_vault_config(&root);
            let app = DaemonApp::bootstrap(config.clone()).unwrap();
            let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
            let script = root.join("controller.sh");
            std::fs::write(&script, CONTROLLER).unwrap();
            router.runtime_state().install_quiet_browser_fixture(
                crate::session::DEFAULT_LOCAL_USER_ID,
                &script,
                &root,
            );

            // Seed an existing Vault credential on another site that owns the exact same password
            // bytes and already has active observation protection in this browser scope.
            let existing_id = "existing-shared-site";
            let service = router
                .runtime_state()
                .home_runtime_secret_service()
                .unwrap();
            let registry = crate::credential::CharioxCredentialRegistry::user().unwrap();
            let existing_entry = crate::config::UserCredentialConfig {
                id: existing_id.into(),
                description: Some("other.example.test (alice)".into()),
                source: crate::config::UserCredentialSourceConfig::Vault {
                    key: existing_id.into(),
                },
                allowed_hosts: vec!["https://other.example.test".into()],
                allowed_uses: vec![crate::config::UserCredentialUse::Browser],
                injection: crate::config::UserCredentialInjectionConfig::Browser,
                metadata: None,
            };
            registry.upsert(existing_entry).unwrap();
            service
                .set_vault_secret(existing_id, INVENTED_PASSWORD)
                .unwrap();

            let scope = crate::runtime::kernel_browser_host::KernelBrowserHost::profile_key(
                crate::session::DEFAULT_LOCAL_USER_ID,
            );
            let protection = &router
                .runtime_state()
                .owned
                .kernel_browser_secret_observations;
            protection
                .register_credential_source(&scope, Some(existing_id))
                .unwrap();
            protection.register(&scope, INVENTED_PASSWORD).unwrap();
            // Fill the remaining 255 provenance slots so registering the new save's key fails
            // right after its Vault write.
            for index in 0..255 {
                protection
                    .register_credential_source(&scope, Some(&format!("pre-{index}")))
                    .unwrap();
            }

            let err = accept_save_password(&router)
                .await
                .expect_err("protection key-cap failure must fail the new save");
            assert!(
                !err.to_string().contains(INVENTED_PASSWORD),
                "error must never echo the password: {err}"
            );

            // The failed new entry must be rolled back, while the existing credential AND its
            // observation masking for the shared password bytes must remain intact.
            let creds = crate::credential::load_user_credentials().unwrap();
            assert_eq!(creds.len(), 1);
            assert_eq!(creds[0].id, existing_id);
            assert!(
                protection.uses_vault_key(&scope, existing_id).unwrap(),
                "existing credential provenance must stay registered"
            );
            let masked = protection
                .scrub_text_or_withhold(&scope, &format!("visible {INVENTED_PASSWORD} end"));
            assert!(
                !masked.contains(INVENTED_PASSWORD),
                "shared password bytes must stay masked after another entry's rollback: {masked}"
            );
            assert!(
                protection
                    .controller_values(&scope)
                    .unwrap()
                    .iter()
                    .any(|value| value.as_str() == INVENTED_PASSWORD),
                "controller observation values must retain the shared password"
            );

            router.runtime_state().shutdown_cleanup().await.unwrap();
        })
    });
}

#[test]
fn browser_password_save_rollback_preserves_single_field_protection_with_different_vault_value() {
    let _environment = crate::env_lock::lock();
    run_test(|| {
        Box::pin(async {
            let temp = TestTempDir::new("row-3005-single-field-rollback");
            let root = temp.path().to_path_buf();
            let config = unlocked_vault_config(&root);
            let app = DaemonApp::bootstrap(config.clone()).unwrap();
            let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
            let script = root.join("controller.sh");
            std::fs::write(&script, CONTROLLER).unwrap();
            router.runtime_state().install_quiet_browser_fixture(
                crate::session::DEFAULT_LOCAL_USER_ID,
                &script,
                &root,
            );

            // Seed a Vault entry whose stored whole value is a JSON payload (e.g. a payment card),
            // completely different from INVENTED_PASSWORD, while Browser individually protected a
            // single field + target whose characters match INVENTED_PASSWORD.
            let card_id = "existing-payment-card";
            let service = router
                .runtime_state()
                .home_runtime_secret_service()
                .unwrap();
            let registry = crate::credential::CharioxCredentialRegistry::user().unwrap();
            let card_entry = crate::config::UserCredentialConfig {
                id: card_id.into(),
                description: Some("Payment card".into()),
                source: crate::config::UserCredentialSourceConfig::Vault {
                    key: card_id.into(),
                },
                allowed_hosts: vec!["https://shop.example.test".into()],
                allowed_uses: vec![crate::config::UserCredentialUse::Browser],
                injection: crate::config::UserCredentialInjectionConfig::Browser,
                metadata: None,
            };
            registry.upsert(card_entry).unwrap();
            service
                .set_vault_secret(
                    card_id,
                    &format!(r#"{{"number":"4111-1111","holder":"{INVENTED_PASSWORD}"}}"#),
                )
                .unwrap();

            let scope = crate::runtime::kernel_browser_host::KernelBrowserHost::profile_key(
                crate::session::DEFAULT_LOCAL_USER_ID,
            );
            let protection = &router
                .runtime_state()
                .owned
                .kernel_browser_secret_observations;
            protection
                .register_credential_source(&scope, Some(card_id))
                .unwrap();
            protection
                .register_capture(
                    &scope,
                    "tab-card",
                    "doc-card",
                    "node-card-field",
                    INVENTED_PASSWORD,
                )
                .unwrap();
            // Fill the remaining 255 provenance slots so registering the new password save fails.
            for index in 0..255 {
                protection
                    .register_credential_source(&scope, Some(&format!("pre-{index}")))
                    .unwrap();
            }

            let err = accept_save_password(&router)
                .await
                .expect_err("protection key-cap failure must fail the new save");
            assert!(
                !err.to_string().contains(INVENTED_PASSWORD),
                "error must never echo the password: {err}"
            );

            // The failed new save must be rolled back, while the pre-existing single-field mask
            // AND its target must remain fully protected even though no whole Vault value equals it.
            let creds = crate::credential::load_user_credentials().unwrap();
            assert_eq!(creds.len(), 1);
            assert_eq!(creds[0].id, card_id);
            let masked = protection
                .scrub_text_or_withhold(&scope, &format!("field {INVENTED_PASSWORD} end"));
            assert!(
                !masked.contains(INVENTED_PASSWORD),
                "single-field protection must survive another save's rollback: {masked}"
            );
            assert!(
                protection
                    .controller_values(&scope)
                    .unwrap()
                    .iter()
                    .any(|value| value.as_str() == INVENTED_PASSWORD),
                "controller observation values must retain the single protected field"
            );
            let policy: serde_json::Value =
                serde_json::from_str(&protection.capture_policy(&scope).unwrap()).unwrap();
            assert!(
                policy["targets"].as_array().is_some_and(|targets| targets
                    .iter()
                    .any(|t| t["node_ref"] == "node-card-field")),
                "pre-existing protected target must remain in capture policy: {policy}"
            );

            // Freeing one dummy provenance key and retrying Save to Vault for an already-protected
            // password must store the real password bytes (not a redaction marker) in the Vault.
            protection.drop_value(&scope, "pre-0", "", false).unwrap();
            let saved = accept_save_password(&router)
                .await
                .expect("retry save for already-protected password must succeed");
            let cred_id = saved["saved_to_vault"]["credential_id"]
                .as_str()
                .expect("saved_to_vault.credential_id");
            let creds = crate::credential::load_user_credentials().unwrap();
            assert_eq!(creds.len(), 2);
            let service = crate::secret::RuntimeSecretService::with_vault_config(
                creds,
                &config.user_config.credential_vault,
            )
            .unwrap();
            assert_eq!(
                service
                    .browser_secret_input_for_target_url(cred_id, &format!("{INVENTED_ORIGIN}/ok"))
                    .unwrap(),
                INVENTED_PASSWORD,
                "saving an already-protected password on another site must store real bytes, not a redaction marker"
            );

            router.runtime_state().shutdown_cleanup().await.unwrap();
        })
    });
}

#[test]
fn browser_password_save_reports_saved_when_discard_fails_and_second_press_is_idempotent() {
    let _environment = crate::env_lock::lock();
    run_test(|| {
        Box::pin(async {
            let temp = TestTempDir::new("row-3005-discard-fail");
            let root = temp.path().to_path_buf();
            let config = unlocked_vault_config(&root);
            let app = DaemonApp::bootstrap(config.clone()).unwrap();
            let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
            let script = root.join("controller.sh");
            std::fs::write(&script, CONTROLLER).unwrap();
            std::fs::write(root.join("fail-discard"), b"1").unwrap();
            router.runtime_state().install_quiet_browser_fixture(
                crate::session::DEFAULT_LOCAL_USER_ID,
                &script,
                &root,
            );

            // Press 1: Vault save and observation protection succeed, then discard_password_save fails.
            // The answer must tell the truth: saved is saved.
            let first = accept_save_password(&router).await.expect(
                "once saved and protected in Vault, discard failure must not report failure",
            );
            let cred_id = first["saved_to_vault"]["credential_id"]
                .as_str()
                .expect("saved_to_vault.credential_id")
                .to_owned();
            assert_eq!(first["saved_to_vault"]["origin"], INVENTED_ORIGIN);
            assert_eq!(
                first["saved_to_vault"]["label"],
                format!("accounts.example.test ({INVENTED_USER})")
            );
            assert!(
                !first.to_string().contains(INVENTED_PASSWORD),
                "reply must never echo the password"
            );

            let creds_after_first = crate::credential::load_user_credentials().unwrap();
            assert_eq!(creds_after_first.len(), 1);
            assert_eq!(creds_after_first[0].id, cred_id);
            let scope = crate::runtime::kernel_browser_host::KernelBrowserHost::profile_key(
                crate::session::DEFAULT_LOCAL_USER_ID,
            );
            assert!(
                router
                    .runtime_state()
                    .owned
                    .kernel_browser_secret_observations
                    .uses_vault_key(&scope, &cred_id)
                    .unwrap(),
                "saved password must be protected against observation"
            );

            // Press 2 (same pending dialog still open on host): must succeed idempotently,
            // create no second entry, and close the lingering dialog cleanly.
            let second = accept_save_password(&router)
                .await
                .expect("second press for the same saved dialog must succeed without duplicating");
            assert_eq!(second["saved_to_vault"]["credential_id"], cred_id);
            let creds_after_second = crate::credential::load_user_credentials().unwrap();
            assert_eq!(
                creds_after_second.len(),
                1,
                "second press must not create a second Vault entry"
            );
            assert!(
                root.join("discarded").exists(),
                "second press should discard the lingering prompt on the host"
            );

            let service = crate::secret::RuntimeSecretService::with_vault_config(
                creds_after_second,
                &config.user_config.credential_vault,
            )
            .unwrap();
            assert_eq!(
                service
                    .browser_secret_input_for_target_url(&cred_id, &format!("{INVENTED_ORIGIN}/ok"))
                    .unwrap(),
                INVENTED_PASSWORD
            );

            router.runtime_state().shutdown_cleanup().await.unwrap();
        })
    });
}

#[test]
fn browser_password_save_masks_protected_username_and_falls_back_to_site_alone() {
    let _environment = crate::env_lock::lock();
    run_test(|| {
        Box::pin(async {
            let temp = TestTempDir::new("row-3005-masked-username");
            let root = temp.path().to_path_buf();
            let config = unlocked_vault_config(&root);
            let app = DaemonApp::bootstrap(config.clone()).unwrap();
            let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
            let script = root.join("controller.sh");
            std::fs::write(&script, CONTROLLER).unwrap();

            let protected_user = "VaultProtectedUser!3005-not-real";
            let different_pass = "DifferentPassA!3005-not-real";
            let scope = crate::runtime::kernel_browser_host::KernelBrowserHost::profile_key(
                crate::session::DEFAULT_LOCAL_USER_ID,
            );
            router
                .runtime_state()
                .owned
                .kernel_browser_secret_observations
                .register(&scope, protected_user)
                .unwrap();

            let peek = serde_json::json!({
                "found": true,
                "dialog_id": "dlg-3005-user",
                "target_id": "target-1",
                "origin": INVENTED_ORIGIN,
                "username": protected_user,
                "password": different_pass,
                "default_prompt": format!("accounts.example.test ({protected_user})"),
            });
            std::fs::write(root.join("peek.json"), peek.to_string()).unwrap();

            router.runtime_state().install_quiet_browser_fixture(
                crate::session::DEFAULT_LOCAL_USER_ID,
                &script,
                &root,
            );

            // Simulate the UI echoing back the scrubbed default_prompt ("accounts.example.test ([redacted])").
            let saved = accept_save_password_dialog(
                &router,
                "dlg-3005-user",
                Some("accounts.example.test ([redacted])"),
            )
            .await
            .expect("saving with a protected username must succeed");
            let cred_id = saved["saved_to_vault"]["credential_id"]
                .as_str()
                .expect("saved_to_vault.credential_id");
            let label = saved["saved_to_vault"]["label"]
                .as_str()
                .expect("saved_to_vault.label");

            assert_eq!(
                label, "accounts.example.test",
                "masked username must fall back to the site alone, never to a masked placeholder"
            );
            assert!(!cred_id.contains(protected_user));
            assert!(!saved.to_string().contains(protected_user));
            assert!(!saved.to_string().contains(different_pass));

            let creds = crate::credential::load_user_credentials().unwrap();
            assert_eq!(creds.len(), 1);
            assert_eq!(
                creds[0].description.as_deref(),
                Some("accounts.example.test")
            );
            let service = crate::secret::RuntimeSecretService::with_vault_config(
                creds,
                &config.user_config.credential_vault,
            )
            .unwrap();
            let handles_json = serde_json::to_string(&service.list_handles()).unwrap();
            assert!(
                !handles_json.contains(protected_user) && !handles_json.contains("[redacted]"),
                "credential handle list must not contain protected username or mask: {handles_json}"
            );
            assert_eq!(
                service
                    .browser_secret_input_for_target_url(cred_id, &format!("{INVENTED_ORIGIN}/ok"))
                    .unwrap(),
                different_pass,
                "password bytes must be stored verbatim in Vault"
            );

            router.runtime_state().shutdown_cleanup().await.unwrap();
        })
    });
}

#[test]
fn browser_password_save_masks_protected_suggested_text_and_falls_back_to_site_alone() {
    let _environment = crate::env_lock::lock();
    run_test(|| {
        Box::pin(async {
            let temp = TestTempDir::new("row-3005-masked-suggested");
            let root = temp.path().to_path_buf();
            let config = unlocked_vault_config(&root);
            let app = DaemonApp::bootstrap(config.clone()).unwrap();
            let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
            let script = root.join("controller.sh");
            std::fs::write(&script, CONTROLLER).unwrap();

            let protected_hint = "VaultProtectedHint!3005-not-real";
            let different_pass = "DifferentPassB!3005-not-real";
            let scope = crate::runtime::kernel_browser_host::KernelBrowserHost::profile_key(
                crate::session::DEFAULT_LOCAL_USER_ID,
            );
            router
                .runtime_state()
                .owned
                .kernel_browser_secret_observations
                .register(&scope, protected_hint)
                .unwrap();

            let peek = serde_json::json!({
                "found": true,
                "dialog_id": "dlg-3005-hint",
                "target_id": "target-1",
                "origin": INVENTED_ORIGIN,
                "username": "plain@example.test",
                "password": different_pass,
                "default_prompt": format!("accounts.example.test ({protected_hint})"),
            });
            std::fs::write(root.join("peek.json"), peek.to_string()).unwrap();

            router.runtime_state().install_quiet_browser_fixture(
                crate::session::DEFAULT_LOCAL_USER_ID,
                &script,
                &root,
            );

            let saved = accept_save_password_dialog(&router, "dlg-3005-hint", None)
                .await
                .expect("saving with a protected suggested text must succeed");
            let cred_id = saved["saved_to_vault"]["credential_id"]
                .as_str()
                .expect("saved_to_vault.credential_id");
            let label = saved["saved_to_vault"]["label"]
                .as_str()
                .expect("saved_to_vault.label");

            assert_eq!(
                label, "accounts.example.test",
                "masked suggested text must fall back to the site alone, never to a masked placeholder"
            );
            assert!(!cred_id.contains(protected_hint));
            assert!(!saved.to_string().contains(protected_hint));
            assert!(!saved.to_string().contains(different_pass));

            let creds = crate::credential::load_user_credentials().unwrap();
            assert_eq!(creds.len(), 1);
            let service = crate::secret::RuntimeSecretService::with_vault_config(
                creds,
                &config.user_config.credential_vault,
            )
            .unwrap();
            let handles_json = serde_json::to_string(&service.list_handles()).unwrap();
            assert!(
                !handles_json.contains(protected_hint) && !handles_json.contains("[redacted]"),
                "credential handle list must not contain protected suggested text or mask: {handles_json}"
            );
            assert_eq!(
                service
                    .browser_secret_input_for_target_url(cred_id, &format!("{INVENTED_ORIGIN}/ok"))
                    .unwrap(),
                different_pass
            );

            router.runtime_state().shutdown_cleanup().await.unwrap();
        })
    });
}

#[test]
fn browser_password_save_keeps_two_protected_username_accounts_on_one_site_distinct() {
    let _environment = crate::env_lock::lock();
    run_test(|| {
        Box::pin(async {
            let temp = TestTempDir::new("row-3005-two-protected-accounts");
            let root = temp.path().to_path_buf();
            let config = unlocked_vault_config(&root);
            let app = DaemonApp::bootstrap(config.clone()).unwrap();
            let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
            let script = root.join("controller.sh");
            std::fs::write(&script, CONTROLLER).unwrap();

            let protected_user_1 = "VaultAcctOne!3005-not-real";
            let protected_user_2 = "VaultAcctTwo!3005-not-real";
            let pass_1 = "AcctOnePass!3005-not-real";
            let pass_2 = "AcctTwoPass!3005-not-real";
            let scope = crate::runtime::kernel_browser_host::KernelBrowserHost::profile_key(
                crate::session::DEFAULT_LOCAL_USER_ID,
            );
            let obs = &router
                .runtime_state()
                .owned
                .kernel_browser_secret_observations;
            obs.register(&scope, protected_user_1).unwrap();
            obs.register(&scope, protected_user_2).unwrap();

            router.runtime_state().install_quiet_browser_fixture(
                crate::session::DEFAULT_LOCAL_USER_ID,
                &script,
                &root,
            );

            // Account 1 on https://accounts.example.test
            std::fs::write(
                root.join("peek.json"),
                serde_json::json!({
                    "found": true,
                    "dialog_id": "dlg-3005-acct-1",
                    "target_id": "target-1",
                    "origin": INVENTED_ORIGIN,
                    "username": protected_user_1,
                    "password": pass_1,
                    "default_prompt": format!("accounts.example.test ({protected_user_1})"),
                })
                .to_string(),
            )
            .unwrap();
            let saved_1 = accept_save_password_dialog(&router, "dlg-3005-acct-1", None)
                .await
                .expect("account 1 save must succeed");
            let cred_id_1 = saved_1["saved_to_vault"]["credential_id"]
                .as_str()
                .expect("cred_id_1")
                .to_owned();
            assert_eq!(saved_1["saved_to_vault"]["label"], "accounts.example.test");

            // Account 2 on the SAME site https://accounts.example.test with a second protected username
            let _ = std::fs::remove_file(root.join("discarded"));
            std::fs::write(
                root.join("peek.json"),
                serde_json::json!({
                    "found": true,
                    "dialog_id": "dlg-3005-acct-2",
                    "target_id": "target-1",
                    "origin": INVENTED_ORIGIN,
                    "username": protected_user_2,
                    "password": pass_2,
                    "default_prompt": format!("accounts.example.test ({protected_user_2})"),
                })
                .to_string(),
            )
            .unwrap();
            let saved_2 = accept_save_password_dialog(&router, "dlg-3005-acct-2", None)
                .await
                .expect("account 2 save must succeed");
            let cred_id_2 = saved_2["saved_to_vault"]["credential_id"]
                .as_str()
                .expect("cred_id_2")
                .to_owned();
            assert_eq!(saved_2["saved_to_vault"]["label"], "accounts.example.test");

            assert_ne!(
                cred_id_1, cred_id_2,
                "two protected-username accounts on one site must produce two distinct credential IDs"
            );
            assert!(!cred_id_1.contains(protected_user_1) && !cred_id_1.contains(protected_user_2));
            assert!(!cred_id_2.contains(protected_user_1) && !cred_id_2.contains(protected_user_2));

            let creds = crate::credential::load_user_credentials().unwrap();
            assert_eq!(
                creds.len(),
                2,
                "second protected-username account must not overwrite the first"
            );
            let service = crate::secret::RuntimeSecretService::with_vault_config(
                creds,
                &config.user_config.credential_vault,
            )
            .unwrap();
            let handles_json = serde_json::to_string(&service.list_handles()).unwrap();
            assert!(
                !handles_json.contains(protected_user_1)
                    && !handles_json.contains(protected_user_2)
                    && !handles_json.contains("[redacted]"),
                "credential list must not contain either protected username or mask: {handles_json}"
            );
            assert_eq!(
                service
                    .browser_secret_input_for_target_url(
                        &cred_id_1,
                        &format!("{INVENTED_ORIGIN}/ok")
                    )
                    .unwrap(),
                pass_1
            );
            assert_eq!(
                service
                    .browser_secret_input_for_target_url(
                        &cred_id_2,
                        &format!("{INVENTED_ORIGIN}/ok")
                    )
                    .unwrap(),
                pass_2
            );

            router.runtime_state().shutdown_cleanup().await.unwrap();
        })
    });
}

#[test]
fn browser_password_save_preserves_protocol_keys_and_origin_when_protected_values_match() {
    let _environment = crate::env_lock::lock();
    run_test(|| {
        Box::pin(async {
            let temp = TestTempDir::new("row-3005-preserve-protocol-keys");
            let root = temp.path().to_path_buf();
            let config = unlocked_vault_config(&root);
            let app = DaemonApp::bootstrap(config.clone()).unwrap();
            let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
            let script = root.join("controller.sh");
            std::fs::write(&script, CONTROLLER).unwrap();

            // Register protected values matching the protocol key `found` and a prefix of the
            // trusted binding `origin` (`https://accounts`). Neither may break pending-save
            // detection or corrupt the saved origin binding.
            let scope = crate::runtime::kernel_browser_host::KernelBrowserHost::profile_key(
                crate::session::DEFAULT_LOCAL_USER_ID,
            );
            let obs = &router
                .runtime_state()
                .owned
                .kernel_browser_secret_observations;
            obs.register(&scope, "found").unwrap();
            obs.register(&scope, "https://accounts").unwrap();

            router.runtime_state().install_quiet_browser_fixture(
                crate::session::DEFAULT_LOCAL_USER_ID,
                &script,
                &root,
            );

            let saved = accept_save_password(&router)
                .await
                .expect("protected values matching protocol keys or origin must not break save");
            let cred_id = saved["saved_to_vault"]["credential_id"]
                .as_str()
                .expect("saved_to_vault.credential_id");
            assert_eq!(saved["saved_to_vault"]["origin"], INVENTED_ORIGIN);

            let creds = crate::credential::load_user_credentials().unwrap();
            assert_eq!(creds.len(), 1);
            assert_eq!(creds[0].allowed_hosts, vec![INVENTED_ORIGIN.to_string()]);
            let service = crate::secret::RuntimeSecretService::with_vault_config(
                creds,
                &config.user_config.credential_vault,
            )
            .unwrap();
            assert_eq!(
                service
                    .browser_secret_input_for_target_url(cred_id, &format!("{INVENTED_ORIGIN}/ok"))
                    .unwrap(),
                INVENTED_PASSWORD
            );

            router.runtime_state().shutdown_cleanup().await.unwrap();
        })
    });
}

#[test]
fn browser_password_save_retry_keeps_same_credential_id_if_username_becomes_protected() {
    let _environment = crate::env_lock::lock();
    run_test(|| {
        Box::pin(async {
            let temp = TestTempDir::new("row-3005-stable-id-retry");
            let root = temp.path().to_path_buf();
            let config = unlocked_vault_config(&root);
            let app = DaemonApp::bootstrap(config.clone()).unwrap();
            let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
            let script = root.join("controller.sh");
            std::fs::write(&script, CONTROLLER).unwrap();
            std::fs::write(root.join("fail-discard"), b"1").unwrap();
            router.runtime_state().install_quiet_browser_fixture(
                crate::session::DEFAULT_LOCAL_USER_ID,
                &script,
                &root,
            );

            // Press 1: username is not yet protected; Vault save succeeds, discard fails.
            let first = accept_save_password(&router)
                .await
                .expect("first press must succeed even when discard fails");
            let cred_id_1 = first["saved_to_vault"]["credential_id"]
                .as_str()
                .expect("cred_id_1")
                .to_owned();

            // Before Press 2 on the same dialog, observation protection registers the username.
            let scope = crate::runtime::kernel_browser_host::KernelBrowserHost::profile_key(
                crate::session::DEFAULT_LOCAL_USER_ID,
            );
            router
                .runtime_state()
                .owned
                .kernel_browser_secret_observations
                .register(&scope, INVENTED_USER)
                .unwrap();

            // Press 2: credential ID must stay identical and not create a duplicate Vault entry.
            let second = accept_save_password(&router)
                .await
                .expect("retry after username becomes protected must stay idempotent");
            let cred_id_2 = second["saved_to_vault"]["credential_id"]
                .as_str()
                .expect("cred_id_2");
            assert_eq!(
                cred_id_2, cred_id_1,
                "credential ID must remain stable when username masking changes between retries"
            );
            let creds = crate::credential::load_user_credentials().unwrap();
            assert_eq!(
                creds.len(),
                1,
                "retry on the same dialog must not create a second Vault entry"
            );
            assert!(
                root.join("discarded").exists(),
                "retry must discard the lingering prompt on the host"
            );

            router.runtime_state().shutdown_cleanup().await.unwrap();
        })
    });
}
