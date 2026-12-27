use super::*;
use crate::local::{
    IssueCloudRelayClientTokenRequest, JoinTerminalPairingLinkRequest, PairingInviteIntent,
    PairingJoinRecord, TerminalRecord, TerminalType,
};

#[test]
fn relay_status_control_capabilities_are_versioned_and_hashed() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let snapshot = serde_json::json!({
        "local_daemon_protocol_version": 950,
        "configured": false, "connected": false, "relay_url": null,
        "relay_token_configured": false, "daemon_id": "kernel-1",
        "daemon_alias": null, "machine_id": "machine-1", "machine_alias": null
    });
    let mut status: crate::local::RelayStatus = serde_json::from_value(snapshot).unwrap();
    assert!(
        status.capabilities.is_empty(),
        "an absent capability advertisement must not imply support"
    );
    status.capabilities = crate::local::RUNTIME_CONTROL_CAPABILITIES
        .iter()
        .map(|value| (*value).to_string())
        .collect();
    let response = serde_json::to_value(LocalDaemonResponse::RelayStatus { status }).unwrap();
    assert_eq!(
        response["RelayStatus"]["status"]["local_daemon_protocol_version"],
        950
    );
    assert_eq!(
        response["RelayStatus"]["status"]["capabilities"],
        serde_json::json!([
            "terminal_relay_authorization_renewal_v1",
            "exact_prompt_cancellation_v499",
            "owner_managed_context_transfer_v1",
            "kernel_gateway_v1",
            "room_terminal_v1",
            "kernel_terminal_v1",
            "run_command_v1",
            "agent_deadline_v1",
            "outside_steer_events_v1",
            "framed_plaintext_v1",
            "person_asked_v1",
            "provider_account_copy_v1",
            "provider_account_copy_pull_v1",
            "provider_account_copy_opencode_v1",
            "provider_account_copy_antigravity_v1",
            "vault_entry_copy_v1",
            "viewer_density_stills_v1",
            "display_resize_rebind_v1",
            "display_film_v1",
            "agent_machine_install_v1"
        ])
    );
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_string(&response).unwrap().as_bytes())
        ),
        "b2e508a7d6486b430d57b0ba365909a24aeff632bc77ecd2ebe142d8263c7ee0"
    );
}

#[test]
fn relay_registration_refusal_is_versioned_and_hashed() {
    let expected = serde_json::json!({
        "RelayStatus": {
            "status": {
                "local_daemon_protocol_version": 1013,
                "configured": true, "connected": false, "capabilities": [],
                "relay_url": "ws://127.0.0.1:43210", "relay_token_configured": true,
                "daemon_id": "kernel-1", "machine_id": "machine-1", "machine_alias": null,
                "machine_name_chosen": false, "os_machine_name": null, "store_setting": null,
                "registration_refused": {
                    "reason": "upgrade required: protocol 1011 < minimum 1012",
                    "next_step": "update this kernel",
                    "since_ms": 1000,
                    "next_retry_at_ms": 61000
                }
            }
        }
    });
    let allocation = expected["RelayStatus"]["status"]["local_daemon_protocol_version"]
        .as_u64()
        .unwrap();
    assert!(u64::from(LOCAL_DAEMON_PROTOCOL_VERSION) >= allocation);
    let response: LocalDaemonResponse = serde_json::from_value(expected.clone()).unwrap();
    let encoded = serde_json::to_value(response).unwrap();
    assert_eq!(encoded, expected);
    assert_eq!(
        format!("{:x}", Sha256::digest(encoded.to_string().as_bytes())),
        "764d02bf4a960df305e9ccaedeab8dfb0de3b03a5053ca5de42af09ef4b1a624"
    );
}

#[test]
fn key_bound_cli_relay_requests_and_join_response_have_exact_protocol_shapes() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );

    let token_request =
        LocalDaemonRequest::IssueCloudRelayClientToken(IssueCloudRelayClientTokenRequest {
            target_daemon_alias: "home-kernel".to_string(),
            client_id: "terminal-1".to_string(),
            session_id: Some("session-1".to_string()),
            public_key_thumbprint: Some("cli-thumbprint".to_string()),
        });
    assert_eq!(
        serde_json::to_value(token_request).expect("client token request shape"),
        serde_json::json!({
            "IssueCloudRelayClientToken": {
                "target_daemon_alias": "home-kernel",
                "client_id": "terminal-1",
                "session_id": "session-1",
                "public_key_thumbprint": "cli-thumbprint"
            }
        })
    );

    let join_request =
        LocalDaemonRequest::JoinTerminalPairingLink(JoinTerminalPairingLinkRequest {
            pairing_link: "chariox-terminal-pair-v1.fixture".to_string(),
            terminal_id: Some("terminal-1".to_string()),
            terminal_type: Some(TerminalType::Cli),
            alias: None,
            public_key_thumbprint: Some("cli-thumbprint".to_string()),
        });
    assert_eq!(
        serde_json::to_value(join_request).expect("terminal join request shape"),
        serde_json::json!({
            "JoinTerminalPairingLink": {
                "pairing_link": "chariox-terminal-pair-v1.fixture",
                "terminal_id": "terminal-1",
                "terminal_type": "cli",
                "alias": null,
                "public_key_thumbprint": "cli-thumbprint"
            }
        })
    );

    let joined = LocalDaemonResponse::TerminalPairingLinkJoined {
        terminal: TerminalRecord {
            terminal_id: "terminal-1".to_string(),
            terminal_type: TerminalType::Cli,
            alias: None,
            paired_at_ms: 42,
            revoked: false,
            approved_by: None,
        },
        pairing: PairingJoinRecord {
            intent: PairingInviteIntent::Client,
            subject_id: "terminal-1".to_string(),
            relay_url: "wss://relay.example".to_string(),
            target_daemon_id: "home-kernel".to_string(),
            alias: None,
            public_key_thumbprint: "cli-thumbprint".to_string(),
            paired_at_ms: 42,
        },
        kernel_pairing: false,
        relay_token: Some("fresh-bound-token".to_string()),
    };
    assert_eq!(
        serde_json::to_value(joined).expect("bound join response shape"),
        serde_json::json!({
            "TerminalPairingLinkJoined": {
                "terminal": {
                    "terminal_id": "terminal-1",
                    "terminal_type": "cli",
                    "alias": null,
                    "paired_at_ms": 42,
                    "revoked": false
                },
                "pairing": {
                    "intent": "client",
                    "subject_id": "terminal-1",
                    "relay_url": "wss://relay.example",
                    "target_daemon_id": "home-kernel",
                    "alias": null,
                    "public_key_thumbprint": "cli-thumbprint",
                    "paired_at_ms": 42
                },
                "relay_token": "fresh-bound-token"
            }
        })
    );
}

#[test]
fn legacy_terminal_join_requests_and_responses_remain_unbound() {
    let request: JoinTerminalPairingLinkRequest = serde_json::from_value(serde_json::json!({
        "pairing_link": "chariox-terminal-pair-v1.fixture"
    }))
    .expect("legacy join request should deserialize");
    assert_eq!(request.public_key_thumbprint, None);

    let response = LocalDaemonResponse::TerminalPairingLinkJoined {
        terminal: TerminalRecord {
            terminal_id: "terminal-1".to_string(),
            terminal_type: TerminalType::Cli,
            alias: None,
            paired_at_ms: 42,
            revoked: false,
            approved_by: None,
        },
        pairing: PairingJoinRecord {
            intent: PairingInviteIntent::Client,
            subject_id: "terminal-1".to_string(),
            relay_url: "ws://relay.example".to_string(),
            target_daemon_id: "home-kernel".to_string(),
            alias: None,
            public_key_thumbprint: "legacy-kernel-thumbprint".to_string(),
            paired_at_ms: 42,
        },
        relay_token: None,
        kernel_pairing: false,
    };
    let serialized = serde_json::to_value(response).expect("legacy response shape");
    assert!(serialized
        .pointer("/TerminalPairingLinkJoined/relay_token")
        .is_none());
}

#[test]
fn relay_status_native_process_identity_is_versioned_and_hashed() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let snapshot = serde_json::json!({
        "local_daemon_protocol_version": 950,
        "configured": false, "connected": false, "relay_url": null,
        "relay_token_configured": false, "daemon_id": "kernel-1",
        "daemon_alias": null, "machine_id": "machine-1", "machine_alias": null
    });
    let mut status: crate::local::RelayStatus = serde_json::from_value(snapshot).unwrap();
    assert!(status.runtime_process_identity.is_none());
    status.runtime_process_identity = Some(crate::local::KernelRuntimeProcessIdentity {
        pid: 4321,
        linux_boot_id: "b4a8b0e7-0f5b-4fd8-bcd9-ccc1e8b3c5ac".to_string(),
        start_time_ticks: "7712345".to_string(),
    });
    let response = serde_json::to_value(LocalDaemonResponse::RelayStatus { status }).unwrap();
    assert_eq!(
        response["RelayStatus"]["status"]["local_daemon_protocol_version"],
        950
    );
    assert_eq!(
        response["RelayStatus"]["status"]["runtime_process_identity"]["pid"],
        4321
    );
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_string(&response).unwrap().as_bytes())
        ),
        "c421d075945dc191697ff8e1ce16e36b6abc84dfb8fe8be0d85aa34256802012"
    );
}

#[test]
fn kernel_cloud_ownership_status_and_connect_never_serialize_credentials() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let private = crate::config::PersistedCloudRelayProfile {
        kernel_id: Some("kernel-a".into()),
        kernel_credential: Some("synthetic-kernel-secret".into()),
        machine_credential: Some("synthetic-machine-secret".into()),
        cloud_session_token: Some("synthetic-human-secret".into()),
        ..Default::default()
    };
    let profile = crate::runtime::cloud_api_client::cloud_profile_from_persisted(&private);
    let value = serde_json::to_value(LocalDaemonResponse::CloudRelayStatus {
        profile: Some(profile),
    })
    .unwrap();
    let fields = value["CloudRelayStatus"]["profile"].as_object().unwrap();
    assert!(fields["kernel_enrolled"].as_bool().unwrap());
    for key in [
        "machine_credential",
        "cloud_session_token",
        "kernel_credential",
        "cloud_session_expires_at_ms",
    ] {
        assert!(!fields.contains_key(key));
    }
    let connected = serde_json::to_value(LocalDaemonResponse::CloudRelayConnected {
        status: serde_json::from_value(serde_json::json!({
            "local_daemon_protocol_version": 950,
            "configured": true, "connected": true, "relay_url": "wss://relay.example",
            "relay_token_configured": true, "daemon_id": "kernel-a",
            "daemon_alias": null, "machine_id": "machine-a", "machine_alias": null
        }))
        .unwrap(),
        profile: crate::runtime::cloud_api_client::cloud_profile_from_persisted(&private),
    })
    .unwrap();
    assert_eq!(
        connected["CloudRelayConnected"].as_object().unwrap().len(),
        2
    );
    assert_eq!(
        connected["CloudRelayConnected"]["profile"],
        value["CloudRelayStatus"]["profile"]
    );
    assert!(connected["CloudRelayConnected"].get("token").is_none());
    let encoded = serde_json::to_string(&value).unwrap();
    assert!(!encoded.contains("secret"));
    assert_eq!(
        format!("{:x}", Sha256::digest(encoded.as_bytes())),
        "d576e4b22ec7d0700135f82ee0d7eba18a7fd4e0d455fbb498b52d005a0ddd8c"
    );
}

#[test]
fn self_host_terminal_admission_response_is_versioned_and_hashed() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let response = LocalDaemonResponse::TerminalPairingLinkJoined {
        terminal: TerminalRecord {
            terminal_id: "terminal".into(),
            terminal_type: TerminalType::Cli,
            alias: None,
            paired_at_ms: 42,
            revoked: false,
            approved_by: None,
        },
        pairing: PairingJoinRecord {
            intent: PairingInviteIntent::Client,
            subject_id: "terminal".into(),
            relay_url: "ws://relay".into(),
            target_daemon_id: "kernel".into(),
            alias: None,
            public_key_thumbprint: "key-pin".into(),
            paired_at_ms: 42,
        },
        relay_token: None,
        kernel_pairing: true,
    };
    let snapshot = serde_json::to_value(response).unwrap();
    assert_eq!(
        snapshot["TerminalPairingLinkJoined"]["kernel_pairing"],
        true
    );
    assert!(snapshot["TerminalPairingLinkJoined"]
        .get("relay_token")
        .is_none());
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
        ),
        "b47bb884a797a0940decd25f3eb83de04b5633d56671b34ea2867d62cbd314da"
    );
}

// MP-08 / MP-10 / MP-11: the receiver public key travels through the numbered pivot.
#[test]
fn ownership_pivot_receiver_key_has_exact_protocol_491_shape() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let expected = serde_json::json!({"ResolveKernelClientConnection": {
        "kernel_ref": "home", "machine_ref": null, "client_id": "receiver",
        "session_id": null, "public_key_thumbprint": "public-key-pin"
    }});
    let decoded: LocalDaemonRequest = serde_json::from_value(expected.clone()).unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap(), expected);
    let legacy: crate::local::ResolveKernelClientConnectionRequest =
        serde_json::from_value(serde_json::json!({"kernel_ref": "home"})).unwrap();
    assert_eq!(legacy.public_key_thumbprint, None);
}

#[test]
fn cloud_device_denial_poll_is_versioned_and_hashed() {
    let expected = serde_json::json!({
        "CloudRelayLoginPolled": { "result": {
            "status": "access_denied", "interval_seconds": null,
            "expires_at": null, "profile": null
        }}
    });
    let response: LocalDaemonResponse = serde_json::from_value(expected.clone())
        .expect("denial must deserialize as a terminal poll outcome");
    let actual = serde_json::to_value(response).unwrap();
    assert_eq!(actual, expected);
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_string(&actual).unwrap().as_bytes())
        ),
        "8524242d50a6a2307b56ec31b01b47d9ed25debc8d15b9b2f4fa48e3a389169d"
    );
}

#[test]
fn cloud_device_denial_capability_preserves_legacy_requests_and_is_hashed() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let legacy = serde_json::json!({"PollCloudRelayLogin": {
        "api_url": "https://cloud.example.test", "device_code": "synthetic-device-code"
    }});
    for support in [None, Some(false), Some(true)] {
        let mut expected = legacy.clone();
        if let Some(support) = support {
            expected["PollCloudRelayLogin"]["supports_access_denied"] = serde_json::json!(support);
        }
        let request: LocalDaemonRequest = serde_json::from_value(expected.clone()).unwrap();
        let wire = serde_json::to_value(request).unwrap();
        assert_eq!(wire, expected);
        if support == Some(true) {
            assert_eq!(
                format!("{:x}", Sha256::digest(serde_json::to_vec(&wire).unwrap())),
                "ecb2c3ec5f5860cb712393613a0c0b73fbbc4b5bb42eef051fc040de75859953"
            );
        }
    }
}

#[test]
fn assistant_cloud_login_approval_and_pairing_origin_shapes_round_trip() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let approve_req: LocalDaemonRequest = serde_json::from_value(
        serde_json::json!({ "ApproveCloudRelayLogin": { "user_code": "ABCD-EFGH" } }),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(&approve_req).unwrap(),
        serde_json::json!({ "ApproveCloudRelayLogin": { "user_code": "ABCD-EFGH" } })
    );
    let list_req: LocalDaemonRequest =
        serde_json::from_value(serde_json::json!({ "ListCloudRelayLoginApprovals": {} })).unwrap();
    assert_eq!(
        serde_json::to_value(&list_req).unwrap(),
        serde_json::json!({ "ListCloudRelayLoginApprovals": {} })
    );
    let approved_resp = LocalDaemonResponse::CloudRelayLoginApproved {
        user_code: "ABCD-EFGH".into(),
        machine_name: Some("Drill box".into()),
        approved_by: Some("Assistant Assistant (assistant-1)".into()),
    };
    assert_eq!(
        serde_json::to_value(&approved_resp).unwrap(),
        serde_json::json!({
            "CloudRelayLoginApproved": {
                "user_code": "ABCD-EFGH",
                "machine_name": "Drill box",
                "approved_by": "Assistant Assistant (assistant-1)"
            }
        })
    );
    let listed_resp = LocalDaemonResponse::CloudRelayLoginApprovalsListed {
        approvals: vec![crate::local::CloudRelayLoginApproval {
            user_code: "ABCD-EFGH".into(),
            machine_name: Some("Drill box".into()),
            approved_by: Some("Assistant Assistant (assistant-1)".into()),
            approved_at_ms: 1_000,
        }],
    };
    assert_eq!(
        serde_json::to_value(&listed_resp).unwrap(),
        serde_json::json!({
            "CloudRelayLoginApprovalsListed": {
                "approvals": [{
                    "user_code": "ABCD-EFGH",
                    "machine_name": "Drill box",
                    "approved_by": "Assistant Assistant (assistant-1)",
                    "approved_at_ms": 1_000
                }]
            }
        })
    );
    let paired = crate::local::PairedClientRecord {
        client_id: "cli-1".into(),
        alias: Some("Phone".into()),
        terminal_type: Some(TerminalType::Cli),
        public_key_thumbprint: "thumb".into(),
        paired_at_ms: 100,
        revoked: false,
        approved_by: Some("Assistant Assistant (assistant-1)".into()),
    };
    assert_eq!(
        serde_json::to_value(&paired).unwrap()["approved_by"],
        "Assistant Assistant (assistant-1)"
    );
}
