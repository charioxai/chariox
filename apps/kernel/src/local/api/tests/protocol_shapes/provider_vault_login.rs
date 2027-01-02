// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-09 / MP-10 / MP-11: local 1000 / relay peer 439 carry a Vault provider login to
//! a new managed machine. The wire holds ciphertext and ids; a login that cannot move says so.
use super::*;
use crate::account_profile::{ProviderAccountProfileOrigin, ProviderAccountReplicaMetadata};

#[test]
fn vault_login_1000_shapes_are_pinned() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );

    // A login that can move leaves the field out; one that cannot says `unavailable`.
    let available =
        serde_json::to_value(crate::account_profile::ProviderAccountContextTransfer::Available)
            .unwrap();
    assert_eq!(available, serde_json::json!("available"));
    assert_eq!(
        serde_json::to_value(crate::account_profile::ProviderAccountContextTransfer::Unavailable)
            .unwrap(),
        serde_json::json!("unavailable")
    );
    assert!(
        serde_json::from_value::<crate::account_profile::ProviderAccountContextTransfer>(
            serde_json::json!("vault_credential")
        )
        .is_err()
    );

    let source = crate::config::DaemonConfig::new("source", "source", "owner");
    let target = crate::config::DaemonConfig::new("target", "target", "owner");
    let binding = crate::provider_vault_login::VaultLoginBinding {
        context_id: "context".into(),
        source_kernel_id: "source".into(),
        target_kernel_id: "target".into(),
        provider: "claude".into(),
        profile_id: "work".into(),
    };
    let login = crate::provider_vault_login::seal_with_issued_at(
        &source.relay_private_key,
        &target.relay_public_key,
        &binding,
        ProviderAccountReplicaMetadata {
            provider_account_id: None,
            owner_user_id: "owner".into(),
            provider: "claude".into(),
            profile_id: "work".into(),
            label: "Work".into(),
            origin: ProviderAccountProfileOrigin::CharioxCreated,
            is_default: false,
        },
        "sk-ant-oat01-SHAPE-ONLY",
        None,
    )
    .unwrap();
    let value = serde_json::to_value(&login).unwrap();
    let mut keys: Vec<_> = value.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    assert_eq!(
        keys,
        ["generated_at_ms", "profile", "schema_version", "sealed"]
    );
    let mut sealed: Vec<_> = value["sealed"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    sealed.sort();
    assert_eq!(sealed, ["ciphertext", "nonce", "sender_public_key"]);
    assert!(!value.to_string().contains("SHAPE-ONLY"));
}

// A transfer into a kernel whose Vault is closed is refused with a reason class the UI words
// itself. Both strings are wire values: peers and clients match them exactly.
#[test]
fn the_closed_receiving_vault_reason_classes_are_wire_stable() {
    let refused = crate::transport::relay_peer::RelayPeerResponse::ManagedContextImportFailed {
        code: crate::managed_context::target_vault::TARGET_VAULT_LOCKED.into(),
        retryable: true,
    };
    assert_eq!(
        serde_json::to_value(&refused).unwrap(),
        serde_json::json!({
            "kind": "managed_context_import_failed",
            "code": "target_vault_locked",
            "retryable": true
        })
    );
    assert!(crate::provider_account_copy::is_public_code(
        "provider_account_copy_target_vault_locked"
    ));
    assert!(matches!(
        crate::provider_account_copy::failure("provider_account_copy_target_vault_locked"),
        crate::error::DaemonError::ProviderAccountCopy {
            code: "provider_account_copy_target_vault_locked",
            retryable: true,
            ..
        }
    ));
}

#[test]
fn native_account_identity_peer_shape_is_versioned_and_hashed() {
    let bytes = include_bytes!("provider-account-identity-452.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "55739b1591c1efd6e7e5084d06c042f237382064084a4e624390ece7ea55ee76"
    );
    let fixture: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(
        fixture["peer"],
        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION
    );
    let metadata: ProviderAccountReplicaMetadata =
        serde_json::from_value(fixture["profile"].clone()).unwrap();
    assert!(metadata.provider_account_id.is_some());
    assert_eq!(serde_json::to_value(metadata).unwrap(), fixture["profile"]);
}
