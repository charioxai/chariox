use super::*;
use crate::config::{
    CredentialVaultBackend, DaemonConfig, PersistedCloudRelayProfile,
    UserCredentialInjectionConfig, UserCredentialMetadataConfig, UserCredentialUse,
    VaultUseBinding, VaultUseTarget, VaultValueKind,
};
use crate::test_support::TestTempDir;
use chariox_relay::auth::RelaySubjectKind;
use chariox_relay::protocol::RelayCallerIdentity;

struct RestoreHome(Option<std::ffi::OsString>);
impl Drop for RestoreHome {
    fn drop(&mut self) {
        match self.0.take() {
            Some(v) => std::env::set_var("CHARIOX_HOME", v),
            None => std::env::remove_var("CHARIOX_HOME"),
        }
    }
}

fn enrolled_config(home: &std::path::Path, daemon_id: &str, pub_key: &str) -> DaemonConfig {
    let mut config = DaemonConfig::for_tests();
    config.daemon_id = daemon_id.to_string();
    config.host_machine_id = format!("machine-{daemon_id}");
    config.relay_public_key = pub_key.to_string();
    config.user_config.credential_vault.backend = CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = home.join("vault.enc").display().to_string();
    config.cloud_relay = Some(PersistedCloudRelayProfile {
        api_url: "https://cloud.example.test".into(),
        relay_url: "wss://relay.example.test".into(),
        user_id: "user-owner-1".into(),
        realm_id: "realm-1".into(),
        kernel_id: Some(daemon_id.to_string()),
        kernel_credential: Some("kcred-test".into()),
        kernel_public_key_thumbprint: Some(
            crate::runtime::terminal_pairings::public_key_thumbprint(pub_key),
        ),
        machine_id: Some(format!("machine-{daemon_id}")),
        machine_credential: None,
        ..PersistedCloudRelayProfile::default()
    });
    config
}

fn sample_credential(id: &str) -> UserCredentialConfig {
    UserCredentialConfig {
        id: id.to_string(),
        description: Some("Google OAuth client secret".into()),
        source: UserCredentialSourceConfig::Vault {
            key: id.to_string(),
        },
        allowed_hosts: vec!["https://accounts.google.com".into()],
        allowed_uses: vec![UserCredentialUse::Env],
        injection: UserCredentialInjectionConfig::Env,
        metadata: Some(UserCredentialMetadataConfig {
            use_binding: Some(VaultUseBinding {
                extra_targets: Vec::new(),
                value_kind: VaultValueKind::Secret,
                target: VaultUseTarget::CommandEnvironment {
                    origin: "https://accounts.google.com".into(),
                    name: "GOOGLE_CLIENT_SECRET".into(),
                },
            }),
            ..UserCredentialMetadataConfig::default()
        }),
    }
}

#[tokio::test]
async fn install_vault_entry_copy_stores_secret_enforces_owner_and_handles_replace() {
    let _env_lock = crate::env_lock::lock();
    let tmp = TestTempDir::new("vault-entry-copy-test");
    let home = tmp.path().join("target-home");
    std::fs::create_dir_all(&home).unwrap();
    let _restore = RestoreHome(std::env::var_os("CHARIOX_HOME"));
    std::env::set_var("CHARIOX_HOME", &home);

    let source_pub = "source-pubkey-r957";
    let target_pub = "target-pubkey-r957";
    let config = enrolled_config(&home, "kernel-target", target_pub);
    crate::secret::unlock_chariox_encrypted_vault(
        &config.user_config.credential_vault.path,
        "test-passphrase-957",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();

    let app = Arc::new(tokio::sync::Mutex::new(
        crate::app::DaemonApp::bootstrap(config.clone()).unwrap(),
    ));
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(app, 16);
    let state = router.runtime_state().clone();
    let source_thumb = crate::runtime::terminal_pairings::public_key_thumbprint(source_pub);
    let binding = VaultEntryCopyBinding {
        source_kernel_id: "kernel-source".into(),
        source_key_thumbprint: source_thumb.clone(),
        target_kernel_id: "kernel-target".into(),
        target_key_thumbprint: crate::runtime::terminal_pairings::public_key_thumbprint(target_pub),
        source_credential_id: "oauth-client-google".into(),
        target_credential_id: "oauth-client-google".into(),
        replace: false,
    };
    let owner_identity = RelayCallerIdentity {
        user_id: Some("user-owner-1".into()),
        realm_id: "realm-1".into(),
        subject: "kernel-source".into(),
        subject_kind: RelaySubjectKind::Kernel,
        expires_at_ms: u64::MAX,
        token_id: Some("r957-fixture".into()),
        public_key_thumbprint: Some(source_thumb),
    };

    // 1. Wrong owner is refused before writing anything.
    let wrong_owner = RelayCallerIdentity {
        user_id: Some("user-intruder".into()),
        ..owner_identity.clone()
    };
    let err = state
        .install_vault_entry_copy(
            "kernel-source",
            source_pub,
            &wrong_owner,
            binding.clone(),
            sample_credential("oauth-client-google"),
            VaultEntryCopySecret::new("secret-v1-957".into()).unwrap(),
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("not authorized")
            && err.to_string().contains("this machine")
            && !err.to_string().to_ascii_lowercase().contains("kernel"),
        "{err}"
    );

    // 2. Owner transfer installs secret + metadata; response never contains plaintext.
    let resp = state
        .install_vault_entry_copy(
            "kernel-source",
            source_pub,
            &owner_identity,
            binding.clone(),
            sample_credential("oauth-client-google"),
            VaultEntryCopySecret::new("secret-v1-957".into()).unwrap(),
        )
        .await
        .unwrap();
    let serialized = serde_json::to_string(&resp).unwrap();
    assert!(!serialized.contains("secret-v1-957"));
    match resp {
        RelayPeerResponse::VaultEntryCopyInstalled { receipt } => {
            assert_eq!(receipt.target_credential_id, "oauth-client-google");
            assert!(!receipt.replaced);
        }
        other => panic!("unexpected response: {other:?}"),
    }

    let resolver = crate::secret::RuntimeSecretService::with_vault_config(
        Vec::new(),
        &config.user_config.credential_vault,
    )
    .unwrap();
    assert_eq!(
        resolver
            .vault_secret_for_owner_copy("oauth-client-google")
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some("secret-v1-957")
    );

    // 3. Duplicate without replace=true is refused and preserves existing secret.
    let dup_err = state
        .install_vault_entry_copy(
            "kernel-source",
            source_pub,
            &owner_identity,
            binding.clone(),
            sample_credential("oauth-client-google"),
            VaultEntryCopySecret::new("secret-v2-957".into()).unwrap(),
        )
        .await
        .unwrap_err();
    assert!(
        dup_err.to_string().contains("already exists")
            && dup_err.to_string().contains("target machine")
            && !dup_err.to_string().to_ascii_lowercase().contains("kernel"),
        "{dup_err}"
    );
    assert_eq!(
        resolver
            .vault_secret_for_owner_copy("oauth-client-google")
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some("secret-v1-957")
    );

    // 4. Duplicate with replace=true overwrites cleanly.
    let replace_binding = VaultEntryCopyBinding {
        replace: true,
        ..binding.clone()
    };
    let resp2 = state
        .install_vault_entry_copy(
            "kernel-source",
            source_pub,
            &owner_identity,
            replace_binding,
            sample_credential("oauth-client-google"),
            VaultEntryCopySecret::new("secret-v2-957".into()).unwrap(),
        )
        .await
        .unwrap();
    match resp2 {
        RelayPeerResponse::VaultEntryCopyInstalled { receipt } => {
            assert!(receipt.replaced);
        }
        other => panic!("unexpected response: {other:?}"),
    }
    assert_eq!(
        resolver
            .vault_secret_for_owner_copy("oauth-client-google")
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some("secret-v2-957")
    );

    // 5. Locked target Vault is refused cleanly.
    crate::secret::lock_chariox_encrypted_vault(&config.user_config.credential_vault.path).unwrap();
    let locked_err = state
        .install_vault_entry_copy(
            "kernel-source",
            source_pub,
            &owner_identity,
            VaultEntryCopyBinding {
                target_credential_id: "oauth-client-second".into(),
                ..binding
            },
            sample_credential("oauth-client-second"),
            VaultEntryCopySecret::new("secret-v3-957".into()).unwrap(),
        )
        .await
        .unwrap_err();
    assert!(
        locked_err
            .to_string()
            .contains("Unlock the target machine's Vault")
            && !locked_err
                .to_string()
                .to_ascii_lowercase()
                .contains("kernel"),
        "{locked_err}"
    );
}
