use super::*;

// Local 923 / relay peer 374: the owner's client unlocks the Vault with no session; local 984 / peer 425 add the duration.
#[test]
fn unlock_credential_vault_912_363_shapes_are_pinned() {
    const { assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 984) };
    const { assert!(crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION >= 425) };
    let request =
        LocalDaemonRequest::UnlockCredentialVault(crate::local::UnlockCredentialVaultRequest {
            passphrase: crate::local::VaultPassphrase::new("typed by the owner"),
            duration: crate::local::VaultUnlockDuration::Minutes { minutes: 30 },
            surface: crate::local::VaultUnlockSurface::VaultWindow,
        });
    assert_eq!(
        serde_json::to_value(&request).unwrap(),
        serde_json::json!({"UnlockCredentialVault": {
            "passphrase": "typed by the owner",
            "duration": {"kind": "minutes", "minutes": 30},
            "surface": "vault_window"
        }})
    );
    assert!(serde_json::from_value::<LocalDaemonRequest>(
        serde_json::json!({"UnlockCredentialVault": {"passphrase": "x", "duration": {"kind": "once"}, "surface": "terminal", "session_id": "s"}})
    )
    .is_err());
    assert!(serde_json::from_value::<LocalDaemonRequest>(
        serde_json::json!({"UnlockCredentialVault": {}})
    )
    .is_err());
    // The owner always picks a duration; a request without one is refused.
    assert!(serde_json::from_value::<LocalDaemonRequest>(
        serde_json::json!({"UnlockCredentialVault": {"passphrase": "x", "surface": "terminal"}})
    )
    .is_err());
    // The owner's client says where it asked from; a request without it is refused.
    assert!(serde_json::from_value::<LocalDaemonRequest>(
        serde_json::json!({"UnlockCredentialVault": {"passphrase": "x", "duration": {"kind": "once"}}})
    )
    .is_err());
    for (duration, wire) in [
        (
            crate::local::VaultUnlockDuration::Once,
            serde_json::json!({"kind": "once"}),
        ),
        (
            crate::local::VaultUnlockDuration::UntilKernelStops,
            serde_json::json!({"kind": "until_kernel_stops"}),
        ),
        (
            crate::local::VaultUnlockDuration::UnlockAtKernelStart,
            serde_json::json!({"kind": "unlock_at_kernel_start"}),
        ),
    ] {
        assert_eq!(serde_json::to_value(duration).unwrap(), wire);
    }
    let status = LocalDaemonResponse::CredentialVaultStatus {
        status: crate::secret::CharioxVaultUnlockStatus {
            awaiting_passphrase: false,
            locked: None,
            path: "/vault.json".into(),
            unlocked: false,
            expires_at_ms: None,
            single_use: false,
            unlock_at_start: false,
        },
        unlock: crate::local::VaultUnlockOptions {
            durations: vec![
                crate::local::VaultUnlockDuration::Once,
                crate::local::VaultUnlockDuration::Minutes { minutes: 60 },
                crate::local::VaultUnlockDuration::UntilKernelStops,
            ],
            default: crate::local::VaultUnlockDuration::Minutes { minutes: 60 },
        },
        copy_unlock_requests: Vec::new(),
    };
    assert_eq!(
        serde_json::to_value(&status).unwrap(),
        serde_json::json!({"CredentialVaultStatus": {
            "status": {"path": "/vault.json", "unlocked": false},
            "unlock": {
                "durations": [{"kind": "once"}, {"kind": "minutes", "minutes": 60}, {"kind": "until_kernel_stops"}],
                "default": {"kind": "minutes", "minutes": 60}
            }
        }})
    );
    let response = LocalDaemonResponse::CredentialVaultUnlocked {
        status: crate::secret::CharioxVaultUnlockStatus {
            awaiting_passphrase: false,
            locked: None,
            path: "/vault.json".into(),
            unlocked: true,
            expires_at_ms: Some(7),
            single_use: false,
            unlock_at_start: false,
        },
        action: "unlocked".into(),
    };
    assert_eq!(
        serde_json::to_value(&response).unwrap(),
        serde_json::json!({"CredentialVaultUnlocked": {
            "status": {"path": "/vault.json", "unlocked": true, "expires_at_ms": 7},
            "action": "unlocked"
        }})
    );
    // Local 1002: a Just this once unlock says so; the next Vault read ends it.
    let single_use = crate::secret::CharioxVaultUnlockStatus {
        awaiting_passphrase: false,
        locked: None,
        path: "/vault.json".into(),
        unlocked: true,
        expires_at_ms: None,
        single_use: true,
        unlock_at_start: false,
    };
    assert_eq!(
        serde_json::to_value(&single_use).unwrap(),
        serde_json::json!({"path": "/vault.json", "unlocked": true, "single_use": true})
    );
    assert_eq!(
        serde_json::from_value::<crate::secret::CharioxVaultUnlockStatus>(
            serde_json::json!({"path": "/vault.json", "unlocked": true, "single_use": true})
        )
        .unwrap(),
        single_use
    );
    // A kernel with no Vault yet says so; the field is absent otherwise.
    let awaiting = crate::secret::CharioxVaultUnlockStatus {
        path: "/vault.json".into(),
        unlocked: false,
        expires_at_ms: None,
        single_use: false,
        awaiting_passphrase: true,
        locked: None,
        unlock_at_start: false,
    };
    assert_eq!(
        serde_json::to_value(&awaiting).unwrap(),
        serde_json::json!({"path": "/vault.json", "unlocked": false, "awaiting_passphrase": true})
    );
    // Local 1039: a Vault this kernel locked says why and since when; absent when it was never unlocked here.
    let locked = crate::secret::CharioxVaultUnlockStatus {
        path: "/vault.json".into(),
        unlocked: false,
        expires_at_ms: None,
        single_use: false,
        awaiting_passphrase: false,
        unlock_at_start: false,
        locked: Some(crate::secret::VaultLockedState {
            cause: crate::secret::VaultLockCause::TtlExpired,
            since_ms: 1_700_000_000_000,
        }),
    };
    let wire = serde_json::json!({
        "path": "/vault.json", "unlocked": false,
        "locked": {"cause": "ttl_expired", "since_ms": 1_700_000_000_000u64}
    });
    assert_eq!(serde_json::to_value(&locked).unwrap(), wire);
    assert_eq!(
        serde_json::from_value::<crate::secret::CharioxVaultUnlockStatus>(wire).unwrap(),
        locked
    );

    // Local 1039 (row 1054): owner-approved unlock-at-kernel-start.
    const { assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1039) };
    let set_unlock_at_start = LocalDaemonRequest::SetCredentialVaultUnlockAtStart(
        crate::local::SetCredentialVaultUnlockAtStartRequest { enabled: true },
    );
    assert_eq!(
        serde_json::to_value(&set_unlock_at_start).unwrap(),
        serde_json::json!({"SetCredentialVaultUnlockAtStart": {"enabled": true}})
    );
    assert!(serde_json::from_value::<LocalDaemonRequest>(
        serde_json::json!({"SetCredentialVaultUnlockAtStart": {"enabled": true, "extra": 1}})
    )
    .is_err());
    let unlock_at_start = crate::secret::CharioxVaultUnlockStatus {
        path: "/vault.json".into(),
        unlocked: true,
        expires_at_ms: None,
        single_use: false,
        awaiting_passphrase: false,
        locked: None,
        unlock_at_start: true,
    };
    let updated = LocalDaemonResponse::CredentialVaultUnlockAtStartUpdated {
        status: unlock_at_start.clone(),
    };
    assert_eq!(
        serde_json::to_value(&updated).unwrap(),
        serde_json::json!({"CredentialVaultUnlockAtStartUpdated": {
            "status": {"path": "/vault.json", "unlocked": true, "unlock_at_start": true}
        }})
    );
    assert_eq!(
        serde_json::from_value::<crate::secret::CharioxVaultUnlockStatus>(
            serde_json::json!({"path": "/vault.json", "unlocked": true, "unlock_at_start": true})
        )
        .unwrap(),
        unlock_at_start
    );

    // Local 1040: cold restart reports `kernel_restarted` with its timestamp.
    let restarted = crate::secret::CharioxVaultUnlockStatus {
        path: "/vault.json".into(),
        unlocked: false,
        expires_at_ms: None,
        single_use: false,
        awaiting_passphrase: false,
        unlock_at_start: false,
        locked: Some(crate::secret::VaultLockedState {
            cause: crate::secret::VaultLockCause::KernelRestarted,
            since_ms: 1_700_000_000_500,
        }),
    };
    let restarted_wire = serde_json::json!({
        "path": "/vault.json", "unlocked": false,
        "locked": {"cause": "kernel_restarted", "since_ms": 1_700_000_000_500u64}
    });
    assert_eq!(serde_json::to_value(&restarted).unwrap(), restarted_wire);
    assert_eq!(
        serde_json::from_value::<crate::secret::CharioxVaultUnlockStatus>(restarted_wire).unwrap(),
        restarted
    );
}
