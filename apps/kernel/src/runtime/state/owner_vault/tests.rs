//! MP-08 / MP-09 / MP-10 / MP-11: canonical entry, immutable binding and atomic rollback.
use super::*;
use crate::credential::CharioxCredentialRegistry;
use crate::secret::{CredentialVaultStore, RuntimeSecretService, VAULT_ACTIVITY_KEY};
use std::collections::BTreeMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

#[derive(Default)]
struct Store {
    values: Mutex<BTreeMap<String, String>>,
    fail_activity: AtomicBool,
}
impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Store([REDACTED])")
    }
}
impl CredentialVaultStore for Store {
    fn get_secret(&self, service: &str, key: &str) -> Result<String, DaemonError> {
        self.find_secret(service, key)?
            .ok_or_else(|| failure("Missing value"))
    }
    fn find_secret(&self, _: &str, key: &str) -> Result<Option<String>, DaemonError> {
        Ok(self.values.lock().unwrap().get(key).cloned())
    }
    fn set_secret(&self, _: &str, key: &str, value: &str) -> Result<(), DaemonError> {
        if key == VAULT_ACTIVITY_KEY && self.fail_activity.swap(false, Ordering::SeqCst) {
            return Err(failure("Injected Activity write failure"));
        }
        self.values.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }
    fn delete_secret(&self, _: &str, key: &str) -> Result<(), DaemonError> {
        self.values.lock().unwrap().remove(key);
        Ok(())
    }
}
fn entry() -> UserCredentialConfig {
    owner_credential(
        "owner".into(),
        "Name".into(),
        "Password",
        VaultUseBinding {
            target: VaultUseTarget::site("https://example.org").unwrap(),
            extra_targets: Vec::new(),
            value_kind: Default::default(),
        },
    )
    .unwrap()
}

#[test]
fn owner_vault_entries_use_the_agent_resolver_and_preserve_their_binding() {
    let root = std::env::temp_dir().join(format!("owner-bound-{:032x}", rand::random::<u128>()));
    let registry = CharioxCredentialRegistry::new(root.clone());
    let store = Arc::new(Store::default());
    let entry = entry();
    let id = entry.id.clone();
    let service =
        RuntimeSecretService::with_vault_store(vec![], format!("test-{id}"), store.clone());
    commit_entry(
        &service,
        &registry,
        None,
        entry.clone(),
        Some("old-value"),
        "Created by owner",
        BindingChange::Keep,
    )
    .unwrap();
    assert_eq!(registry.list().unwrap().len(), 1);
    let mut changed = entry.clone();
    changed
        .metadata
        .as_mut()
        .unwrap()
        .use_binding
        .as_mut()
        .unwrap()
        .target = VaultUseTarget::site("https://other.org").unwrap();
    assert!(registry.upsert(changed).is_err());
    commit_entry(
        &service,
        &registry,
        Some(entry.clone()),
        entry.clone(),
        Some("new-value"),
        "Replaced by owner",
        BindingChange::Keep,
    )
    .unwrap();
    let resolver = RuntimeSecretService::with_vault_store(
        registry.list().unwrap(),
        format!("test-{id}"),
        store,
    );
    assert!(
        resolver
            .browser_secret_input_for_target_url(&id, "https://example.org/login")
            .unwrap()
            == "new-value"
    );
    assert!(resolver
        .browser_secret_input_for_target_url(&id, "https://other.org")
        .is_err());
    assert!(resolver
        .browser_secret_input_for_target_url(&id, "https://sub.example.org")
        .is_err());
    assert_eq!(
        registry
            .get(&id)
            .unwrap()
            .unwrap()
            .metadata
            .unwrap()
            .use_binding,
        entry.metadata.unwrap().use_binding
    );
    assert_eq!(service.vault_activity(&id).unwrap().len(), 2);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn owner_vault_changes_roll_back_if_activity_cannot_be_committed() {
    for operation in ["create", "replace", "delete"] {
        let root =
            std::env::temp_dir().join(format!("owner-rollback-{:032x}", rand::random::<u128>()));
        let registry = CharioxCredentialRegistry::new(root.clone());
        let store = Arc::new(Store::default());
        let entry = entry();
        let service = RuntimeSecretService::with_vault_store(
            vec![],
            format!("test-{}", entry.id),
            store.clone(),
        );
        let previous = if operation == "create" {
            None
        } else {
            commit_entry(
                &service,
                &registry,
                None,
                entry.clone(),
                Some("old-value"),
                "Created by owner",
                BindingChange::Keep,
            )
            .unwrap();
            Some(entry.clone())
        };
        store.fail_activity.store(true, Ordering::SeqCst);
        assert!(commit_entry(
            &service,
            &registry,
            previous.clone(),
            entry.clone(),
            if operation == "delete" {
                None
            } else {
                Some("new-value")
            },
            "Changed by owner",
            BindingChange::Keep,
        )
        .is_err());
        assert_eq!(
            registry.get(&entry.id).unwrap().is_some(),
            previous.is_some()
        );
        let value = service.vault_secret_for_dictation(&entry.id).unwrap();
        assert!(match value {
            Some(value) => previous.is_some() && value.as_str() == "old-value",
            None => previous.is_none(),
        });
        assert_eq!(
            service.vault_activity(&entry.id).unwrap().len(),
            usize::from(previous.is_some())
        );
        if root.exists() {
            std::fs::remove_dir_all(root).unwrap();
        }
    }
}

#[test]
fn vault_activity_cannot_be_resolved_or_changed_as_a_credential() {
    let store = Arc::new(Store::default());
    let mut entry = entry();
    entry.source = UserCredentialSourceConfig::Vault {
        key: VAULT_ACTIVITY_KEY.into(),
    };
    let service =
        RuntimeSecretService::with_vault_store(vec![entry], "activity-reserved-test", store);
    service
        .record_vault_activity("entry", "Viewed by owner")
        .unwrap();
    assert!(service
        .vault_secret_for_dictation(VAULT_ACTIVITY_KEY)
        .is_err());
    assert!(service
        .set_vault_secret(VAULT_ACTIVITY_KEY, "replacement")
        .is_err());
    assert!(service.delete_vault_secret(VAULT_ACTIVITY_KEY).is_err());
    assert_eq!(service.vault_activity("entry").unwrap().len(), 1);
}

#[test]
fn a_use_left_unfinished_by_a_stopped_kernel_reads_as_failed_closed() {
    let store = Arc::new(Store::default());
    let service =
        RuntimeSecretService::with_vault_store(vec![], "activity-restart-test", store.clone());
    let attempted = "Use attempted in browser by owner";
    // An earlier kernel process wrote the attempt and stopped before its result row.
    store
        .set_secret(
            "activity-restart-test",
            VAULT_ACTIVITY_KEY,
            &format!(r#"{{"entry":[{{"at_ms":10,"event":"{attempted}"}}]}}"#),
        )
        .unwrap();
    let events = |service: &RuntimeSecretService| -> Vec<String> {
        service
            .vault_activity("entry")
            .unwrap()
            .into_iter()
            .map(|row| row.event)
            .collect()
    };
    assert_eq!(
        events(&service),
        [
            attempted,
            "Use failed: the kernel stopped before it finished"
        ]
    );
    // This process's own attempt is still in flight: it stays open until its result.
    service.record_vault_activity("entry", attempted).unwrap();
    assert_eq!(events(&service).len(), 3);
    service
        .record_vault_activity("entry", "Used in browser by owner")
        .unwrap();
    assert_eq!(
        events(&service),
        [
            attempted,
            "Use failed: the kernel stopped before it finished",
            attempted,
            "Used in browser by owner"
        ]
    );
}

#[test]
fn vault_activity_rolls_back_a_write_that_failed_after_rename() {
    let root = std::env::temp_dir().join(format!(
        "activity-post-rename-{:032x}",
        rand::random::<u128>()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("vault.json");
    crate::secret::create_chariox_encrypted_vault_for_test(&path, "owner-passkey").unwrap();
    crate::secret::unlock_existing_chariox_encrypted_vault(
        &path,
        "owner-passkey",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    let config = crate::config::UserCredentialVaultConfig {
        path: path.display().to_string(),
        ..Default::default()
    };
    let service = RuntimeSecretService::with_vault_config(vec![], &config).unwrap();
    service
        .record_vault_activity("entry", "Created by owner")
        .unwrap();
    crate::secret::fail_next_vault_dir_sync_for_test();
    assert!(service
        .record_vault_activity("entry", "Viewed by owner")
        .is_err());
    assert_eq!(service.vault_activity("entry").unwrap().len(), 1);
    crate::secret::lock_chariox_encrypted_vault(&path).unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn owner_factor_command_and_file_entries_use_the_real_injection_channels() {
    let root = std::env::temp_dir().join(format!("owner-channels-{:032x}", rand::random::<u128>()));
    let registry = CharioxCredentialRegistry::new(root.clone());
    let store = Arc::new(Store::default());
    let service = RuntimeSecretService::with_vault_store(vec![], "owner-channels", store.clone());
    let cases = [
        (
            "2FA code",
            VaultUseTarget::Totp {
                origin: "https://example.org".into(),
            },
            "otpauth://totp/Example?secret=JBSWY3DPEHPK3PXP&issuer=Example",
        ),
        (
            "Command secret",
            VaultUseTarget::CommandEnvironment {
                name: "API_KEY".into(),
                origin: "https://example.org".into(),
            },
            "command-value",
        ),
        (
            "File secret",
            VaultUseTarget::File {
                path: "/work/config.env".into(),
            },
            "file-value",
        ),
    ];
    let mut ids = Vec::new();
    for (kind, target, value) in cases {
        let entry = owner_credential(
            "local".into(),
            kind.into(),
            kind,
            VaultUseBinding {
                target: target.clone(),
                extra_targets: Vec::new(),
                value_kind: Default::default(),
            },
        )
        .unwrap();
        ids.push((entry.id.clone(), target));
        commit_entry(
            &service,
            &registry,
            None,
            entry,
            Some(value),
            "Created by owner",
            BindingChange::Keep,
        )
        .unwrap();
    }
    let resolver =
        RuntimeSecretService::with_vault_store(registry.list().unwrap(), "owner-channels", store);
    let code = resolver
        .browser_secret_input_for_target_url(&ids[0].0, "https://example.org/login")
        .unwrap();
    assert!(code.len() == 6 && code.bytes().all(|c| c.is_ascii_digit()));
    assert!(resolver
        .browser_secret_input_for_target_url(&ids[0].0, "https://other.org")
        .is_err());
    assert_eq!(
        resolver
            .workspace_secret_input_for_target(&ids[1].0, &ids[1].1)
            .unwrap(),
        "command-value"
    );
    assert_eq!(
        resolver
            .workspace_secret_input_for_target(&ids[2].0, &ids[2].1)
            .unwrap(),
        "file-value"
    );
    for target in [
        VaultUseTarget::CommandEnvironment {
            name: "OTHER_KEY".into(),
            origin: "https://example.org".into(),
        },
        VaultUseTarget::CommandEnvironment {
            name: "API_KEY".into(),
            origin: "https://other.org".into(),
        },
        VaultUseTarget::CommandStdin {
            origin: "https://example.org".into(),
        },
        ids[2].1.clone(),
    ] {
        assert!(resolver
            .workspace_secret_input_for_target(&ids[1].0, &target)
            .is_err());
    }
    assert!(resolver
        .workspace_secret_input_for_target(
            &ids[2].0,
            &VaultUseTarget::File {
                path: "/work/other.env".into()
            }
        )
        .is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn row_1064_one_secret_several_uses_enforces_channels_and_rotates_in_one_place() {
    let root = std::env::temp_dir().join(format!(
        "chariox-owner-vault-multi-use-{:016x}",
        rand::random::<u64>()
    ));
    let registry = CharioxCredentialRegistry::new(root.join("credentials"));
    let store = Arc::new(Store::default());
    let service = RuntimeSecretService::with_vault_store(Vec::new(), "owner-multi", store.clone());

    let console_site = VaultUseTarget::Site {
        origin: "https://console.twilio.test".into(),
    };
    let env_target = VaultUseTarget::CommandEnvironment {
        name: "TWILIO_AUTH_TOKEN".into(),
        origin: "https://api.twilio.test".into(),
    };
    let http_target = VaultUseTarget::HttpHeader {
        origin: "https://api.twilio.test".into(),
        name: "Authorization".into(),
        value: "Bearer ${secret}".into(),
    };

    // Create one entry with a browser site primary use, then add env + HTTP header uses in place.
    let initial = owner_credential(
        "local".into(),
        "twilio-test".into(),
        "Password",
        VaultUseBinding::single(console_site.clone()),
    )
    .unwrap();
    let id = initial.id.clone();
    commit_entry(
        &service,
        &registry,
        None,
        initial.clone(),
        Some("sk-v1-original"),
        "Created by owner",
        BindingChange::Keep,
    )
    .unwrap();

    let (with_env, added) = entry_with_added_use(&initial, env_target.clone()).unwrap();
    assert!(added);
    let (with_all, added) = entry_with_added_use(&with_env, http_target.clone()).unwrap();
    assert!(added);
    // Idempotent when adding the same target twice.
    let (_, added_again) = entry_with_added_use(&with_all, env_target.clone()).unwrap();
    assert!(!added_again);
    commit_entry(
        &service,
        &registry,
        Some(initial),
        with_all.clone(),
        Some("sk-v1-original"),
        "Use added by owner",
        BindingChange::Rebind,
    )
    .unwrap();

    let resolver = RuntimeSecretService::with_vault_store(
        registry.list().unwrap(),
        "owner-multi",
        store.clone(),
    );
    // Browser fill works on console origin and is refused on API-only origin.
    assert_eq!(
        resolver
            .browser_secret_input_for_target_url(&id, "https://console.twilio.test/login")
            .unwrap(),
        "sk-v1-original"
    );
    assert!(resolver
        .browser_secret_input_for_target_url(&id, "https://api.twilio.test/2010")
        .is_err());
    // Command env works for TWILIO_AUTH_TOKEN @ api.twilio.test and refuses wrong name or console origin.
    assert_eq!(
        resolver
            .workspace_secret_input_for_target(&id, &env_target)
            .unwrap(),
        "sk-v1-original"
    );
    assert!(resolver
        .workspace_secret_input_for_target(
            &id,
            &VaultUseTarget::CommandEnvironment {
                name: "TWILIO_AUTH_TOKEN".into(),
                origin: "https://console.twilio.test".into(),
            }
        )
        .is_err());
    // HTTP header works on api.twilio.test (and App account auth) and refuses browser-only console origin.
    assert!(resolver
        .validate_http_request_target(&id, "https://api.twilio.test/v1/calls")
        .is_ok());
    assert_eq!(
        resolver
            .app_account_authorization(&id, "https://api.twilio.test")
            .unwrap()
            .as_str(),
        "Bearer sk-v1-original"
    );
    assert!(resolver
        .validate_http_request_target(&id, "https://console.twilio.test/login")
        .is_err());

    // Rotate the value ONCE in place -> every use immediately observes the rotated value.
    commit_entry(
        &service,
        &registry,
        Some(with_all.clone()),
        with_all.clone(),
        Some("sk-v2-rotated"),
        "Replaced by owner",
        BindingChange::Keep,
    )
    .unwrap();
    let rotated = RuntimeSecretService::with_vault_store(
        registry.list().unwrap(),
        "owner-multi",
        store.clone(),
    );
    assert_eq!(
        rotated
            .browser_secret_input_for_target_url(&id, "https://console.twilio.test/login")
            .unwrap(),
        "sk-v2-rotated"
    );
    assert_eq!(
        rotated
            .workspace_secret_input_for_target(&id, &env_target)
            .unwrap(),
        "sk-v2-rotated"
    );
    assert_eq!(
        rotated
            .app_account_authorization(&id, "https://api.twilio.test")
            .unwrap()
            .as_str(),
        "Bearer sk-v2-rotated"
    );

    // Removing primary promotes the next target and revokes browser fill immediately.
    let without_console = entry_with_removed_use(&with_all, &console_site).unwrap();
    commit_entry(
        &service,
        &registry,
        Some(with_all),
        without_console.clone(),
        Some("sk-v2-rotated"),
        "Use removed by owner",
        BindingChange::Rebind,
    )
    .unwrap();
    let narrowed =
        RuntimeSecretService::with_vault_store(registry.list().unwrap(), "owner-multi", store);
    assert!(narrowed
        .browser_secret_input_for_target_url(&id, "https://console.twilio.test/login")
        .is_err());
    assert_eq!(
        narrowed
            .workspace_secret_input_for_target(&id, &env_target)
            .unwrap(),
        "sk-v2-rotated"
    );
    assert_eq!(
        narrowed
            .app_account_authorization(&id, "https://api.twilio.test")
            .unwrap()
            .as_str(),
        "Bearer sk-v2-rotated"
    );
    // Removing down to 1 use succeeds; removing the last remaining use is refused.
    let one_left = entry_with_removed_use(&without_console, &http_target).unwrap();
    assert!(entry_with_removed_use(&one_left, &env_target).is_err());

    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn machine_login_entries_bind_to_one_kernel_retarget_in_place_and_refuse_kind_changes() {
    let entry = owner_credential(
        "owner".into(),
        "sudo of kernel-a".into(),
        "Machine login",
        VaultUseBinding {
            target: VaultUseTarget::MachineLogin {
                kernel_id: "kernel-a".into(),
            },
            value_kind: VaultValueKind::Secret,
            extra_targets: Vec::new(),
        },
    )
    .unwrap();
    assert!(entry.allowed_hosts.is_empty());
    assert_eq!(entry.allowed_uses, vec![UserCredentialUse::Env]);
    assert_eq!(entry.injection, UserCredentialInjectionConfig::Env);
    assert_eq!(
        entry.metadata.as_ref().unwrap().created_by_kind.as_deref(),
        Some("owner_machine_login")
    );
    assert_eq!(VaultKind::of(&entry), Some(VaultKind::MachineLogin));

    // Owner Update can retarget a Machine login entry to another kernel_id in place.
    let updated = rekinded_credential(
        &entry,
        "Machine login",
        VaultUseBinding {
            target: VaultUseTarget::MachineLogin {
                kernel_id: "kernel-b".into(),
            },
            value_kind: VaultValueKind::Secret,
            extra_targets: Vec::new(),
        },
    )
    .unwrap();
    assert_eq!(updated.id, entry.id);
    assert!(updated.allowed_hosts.is_empty());
    assert_eq!(
        updated.metadata.as_ref().unwrap().use_binding,
        Some(VaultUseBinding {
            target: VaultUseTarget::MachineLogin {
                kernel_id: "kernel-b".into(),
            },
            value_kind: VaultValueKind::Secret,
            extra_targets: Vec::new(),
        })
    );
    assert_eq!(
        updated
            .metadata
            .as_ref()
            .unwrap()
            .created_by_kind
            .as_deref(),
        Some("owner_machine_login")
    );

    // Converting Machine login -> another Kind is refused.
    for (other_kind, target) in [
        (
            "Password",
            VaultUseTarget::site("https://example.org").unwrap(),
        ),
        (
            "API key",
            VaultUseTarget::site("https://example.org").unwrap(),
        ),
        (
            "Command secret",
            VaultUseTarget::CommandStdin {
                origin: "https://example.org".into(),
            },
        ),
        (
            "File secret",
            VaultUseTarget::File {
                path: "/work/secret".into(),
            },
        ),
    ] {
        let err = rekinded_credential(
            &entry,
            other_kind,
            VaultUseBinding {
                target: target.clone(),
                value_kind: VaultValueKind::Secret,
                extra_targets: Vec::new(),
            },
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("A Machine login password is only for sudo on its machine"),
            "{other_kind}: {err}"
        );

        // Converting another Kind -> Machine login is also refused.
        let other = owner_credential(
            "owner".into(),
            "other".into(),
            other_kind,
            VaultUseBinding {
                target,
                value_kind: VaultValueKind::Secret,
                extra_targets: Vec::new(),
            },
        )
        .unwrap();
        let err = rekinded_credential(
            &other,
            "Machine login",
            VaultUseBinding {
                target: VaultUseTarget::MachineLogin {
                    kernel_id: "kernel-a".into(),
                },
                value_kind: VaultValueKind::Secret,
                extra_targets: Vec::new(),
            },
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("A Machine login password is only for sudo on its machine"),
            "{other_kind} -> Machine login: {err}"
        );
    }

    // Mismatched kind/target combinations are refused.
    assert!(owner_credential(
        "owner".into(),
        "mismatch".into(),
        "Machine login",
        VaultUseBinding {
            target: VaultUseTarget::CommandStdin {
                origin: "https://example.org".into(),
            },
            value_kind: VaultValueKind::Secret,
            extra_targets: Vec::new(),
        },
    )
    .is_err());
    assert!(owner_credential(
        "owner".into(),
        "mismatch".into(),
        "Command secret",
        VaultUseBinding {
            target: VaultUseTarget::MachineLogin {
                kernel_id: "kernel-a".into(),
            },
            value_kind: VaultValueKind::Secret,
            extra_targets: Vec::new(),
        },
    )
    .is_err());
}
