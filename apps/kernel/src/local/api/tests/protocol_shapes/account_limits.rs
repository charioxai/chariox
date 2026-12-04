//! Account machine limits: ControlPlane and MachineAcquisition limit requests, responses,
//! approval shapes and capability counters.
use super::*;
use crate::local::{
    AccountLimitValues, AccountLimitsReading, AccountMachines, AccountSpend, ControlPlaneRequest,
    ControlPlaneResponse, LimitApproval, LimitApprovalKind, LimitScope, MachineAcquisitionRequest,
    MachineAcquisitionResult, MachineLimitsReading, NoAskLimitsReading,
};

#[test]
fn account_limits_1023_snapshot_and_hash() {
    let bytes = include_bytes!("account-limits-1023.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "ef8bf7ff62a8f8f0f401223dacf2ab9e6bbabcdcd48910bf90be16f6a5b50bd6"
    );
    let fixture: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(fixture["local"], LOCAL_DAEMON_PROTOCOL_VERSION);

    let mut requests = Vec::new();
    for wire in fixture["requests"].as_array().unwrap() {
        let parsed: LocalDaemonRequest = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), *wire);
        requests.push(parsed);
    }

    assert_eq!(requests.len(), 8);
    assert!(matches!(
        &requests[0],
        LocalDaemonRequest::ControlPlane(ControlPlaneRequest::Limits {})
    ));
    assert!(matches!(
        &requests[1],
        LocalDaemonRequest::ControlPlane(ControlPlaneRequest::SetLimits {
            expected_version: 1,
            machines_at_once: 2,
            spend_per_day_micros: 5_000_000,
            approval: None,
        })
    ));
    assert_eq!(
        requests[2],
        LocalDaemonRequest::ControlPlane(ControlPlaneRequest::SetLimits {
            expected_version: 1,
            machines_at_once: 4,
            spend_per_day_micros: 15_000_000,
            approval: Some(LimitApproval {
                kind: LimitApprovalKind::Sudo,
                reference: "sudo-1".into(),
                from: AccountLimitValues {
                    machines_at_once: 2,
                    spend_per_day_micros: 5_000_000,
                },
                to: AccountLimitValues {
                    machines_at_once: 4,
                    spend_per_day_micros: 15_000_000,
                },
            }),
        })
    );
    assert_eq!(
        requests[3],
        LocalDaemonRequest::ControlPlane(ControlPlaneRequest::SetLimits {
            expected_version: 2,
            machines_at_once: 6,
            spend_per_day_micros: 25_000_000,
            approval: Some(LimitApproval {
                kind: LimitApprovalKind::Card,
                reference: "card-1".into(),
                from: AccountLimitValues {
                    machines_at_once: 4,
                    spend_per_day_micros: 15_000_000,
                },
                to: AccountLimitValues {
                    machines_at_once: 6,
                    spend_per_day_micros: 25_000_000,
                },
            }),
        })
    );
    assert!(matches!(
        &requests[4],
        LocalDaemonRequest::MachineAcquisition(MachineAcquisitionRequest::Limits {})
    ));
    assert_eq!(
        requests[5],
        LocalDaemonRequest::MachineAcquisition(MachineAcquisitionRequest::SetLimits {
            scope: LimitScope::Account,
            machines_at_once: Some(3),
            spend_per_day_micros: Some(7_500_000),
            classes: None,
        })
    );
    assert_eq!(
        requests[6],
        LocalDaemonRequest::MachineAcquisition(MachineAcquisitionRequest::SetLimits {
            scope: LimitScope::NoAsk,
            machines_at_once: Some(2),
            spend_per_day_micros: Some(5_000_000),
            classes: Some(vec!["small".into(), "medium".into()]),
        })
    );
    assert_eq!(
        requests[7],
        LocalDaemonRequest::MachineAcquisition(MachineAcquisitionRequest::SetLimits {
            scope: LimitScope::NoAsk,
            machines_at_once: None,
            spend_per_day_micros: None,
            classes: Some(Vec::new()),
        })
    );

    let mut responses = Vec::new();
    for wire in fixture["responses"].as_array().unwrap() {
        let parsed: LocalDaemonResponse = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), *wire);
        responses.push(parsed);
    }

    assert_eq!(responses.len(), 7);
    assert!(matches!(
        &responses[0],
        LocalDaemonResponse::ControlPlane {
            result: ControlPlaneResponse::Limits {
                machines_at_once: 4,
                spend_per_day_micros: 15_000_000,
                currency,
                version: 2,
                machines_in_use: Some(1),
                spend_today_micros: Some(2_500_000),
            }
        } if currency == "EUR"
    ));
    assert!(matches!(
        &responses[1],
        LocalDaemonResponse::ControlPlane {
            result: ControlPlaneResponse::Limits {
                machines_at_once: 4,
                spend_per_day_micros: 15_000_000,
                currency,
                version: 2,
                machines_in_use: None,
                spend_today_micros: None,
            }
        } if currency == "EUR"
    ));
    let expected_machines = Some(AccountMachines {
        in_use: 1,
        allowed: 4,
    });
    let expected_spend = Some(AccountSpend {
        used_micros: 2_500_000,
        allowed_micros: 15_000_000,
        currency: "EUR".into(),
    });
    assert!(matches!(
        &responses[2],
        LocalDaemonResponse::ControlPlane {
            result: ControlPlaneResponse::Capabilities {
                machine_allocation: Some(capability),
            }
        } if capability.account_machines == expected_machines
            && capability.account_spend == expected_spend
    ));
    assert!(matches!(
        &responses[3],
        LocalDaemonResponse::MachineAcquisition {
            result: MachineAcquisitionResult::Options {
                account_machines,
                account_spend,
                ..
            }
        } if *account_machines == expected_machines && *account_spend == expected_spend
    ));
    assert!(matches!(
        &responses[4],
        LocalDaemonResponse::MachineAcquisition {
            result: MachineAcquisitionResult::Limits { limits }
        } if *limits == MachineLimitsReading {
            account: Some(AccountLimitsReading {
                machines_at_once: 4,
                machines_in_use: Some(1),
                spend_today_micros: Some(2_500_000),
                spend_per_day_micros: 10_000_000,
                currency: "EUR".into(),
                version: 2,
            }),
            no_ask: NoAskLimitsReading {
                enabled: true,
                machines_at_once: 6,
                spend_per_day_micros: None,
                classes: None,
                effective_machines_at_once: 4,
                effective_spend_per_day_micros: Some(10_000_000),
                clamped: true,
            },
        }
    ));
    assert!(matches!(
        &responses[5],
        LocalDaemonResponse::MachineAcquisition {
            result: MachineAcquisitionResult::Limits { limits }
        } if *limits == MachineLimitsReading {
            account: Some(AccountLimitsReading {
                machines_at_once: 4,
                machines_in_use: None,
                spend_today_micros: None,
                spend_per_day_micros: 10_000_000,
                currency: "EUR".into(),
                version: 1,
            }),
            no_ask: NoAskLimitsReading {
                enabled: true,
                machines_at_once: 2,
                spend_per_day_micros: Some(5_000_000),
                classes: Some(vec!["small".into(), "medium".into()]),
                effective_machines_at_once: 2,
                effective_spend_per_day_micros: Some(5_000_000),
                clamped: false,
            },
        }
    ));
    assert!(matches!(
        &responses[6],
        LocalDaemonResponse::MachineAcquisition {
            result: MachineAcquisitionResult::Limits { limits }
        } if *limits == MachineLimitsReading {
            account: None,
            no_ask: NoAskLimitsReading {
                enabled: false,
                machines_at_once: 4,
                spend_per_day_micros: None,
                classes: Some(Vec::new()),
                effective_machines_at_once: 4,
                effective_spend_per_day_micros: None,
                clamped: false,
            },
        }
    ));
}

#[test]
fn account_limits_defaults_and_strict_wire_rejection() {
    // Omitting `scope` defaults to `account`, and re-serialization writes `scope` explicitly.
    let omitted_scope: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
        "MachineAcquisition": {
            "action": "set_limits",
            "machines_at_once": 2
        }
    }))
    .unwrap();
    assert_eq!(
        omitted_scope,
        LocalDaemonRequest::MachineAcquisition(MachineAcquisitionRequest::SetLimits {
            scope: LimitScope::Account,
            machines_at_once: Some(2),
            spend_per_day_micros: None,
            classes: None,
        })
    );
    assert_eq!(
        serde_json::to_value(&omitted_scope).unwrap(),
        serde_json::json!({
            "MachineAcquisition": {
                "action": "set_limits",
                "scope": "account",
                "machines_at_once": 2
            }
        })
    );

    for invalid_request in [
        // Unknown fields on ControlPlane limits / set_limits and nested approval types.
        serde_json::json!({"ControlPlane": {"action": "limits", "token": "must-not-travel"}}),
        serde_json::json!({"ControlPlane": {"action": "set_limits", "expected_version": 1, "machines_at_once": 2, "spend_per_day_micros": 5_000_000, "extra": true}}),
        // `reference` instead of wire-renamed `ref` must fail.
        serde_json::json!({"ControlPlane": {"action": "set_limits", "expected_version": 1, "machines_at_once": 4, "spend_per_day_micros": 15_000_000, "approval": {"kind": "sudo", "reference": "sudo-1", "from": {"machines_at_once": 2, "spend_per_day_micros": 5_000_000}, "to": {"machines_at_once": 4, "spend_per_day_micros": 15_000_000}}}}),
        // Unknown approval kind.
        serde_json::json!({"ControlPlane": {"action": "set_limits", "expected_version": 1, "machines_at_once": 4, "spend_per_day_micros": 15_000_000, "approval": {"kind": "owner", "ref": "sudo-1", "from": {"machines_at_once": 2, "spend_per_day_micros": 5_000_000}, "to": {"machines_at_once": 4, "spend_per_day_micros": 15_000_000}}}}),
        // Unknown field inside AccountLimitValues.
        serde_json::json!({"ControlPlane": {"action": "set_limits", "expected_version": 1, "machines_at_once": 4, "spend_per_day_micros": 15_000_000, "approval": {"kind": "sudo", "ref": "sudo-1", "from": {"machines_at_once": 2, "spend_per_day_micros": 5_000_000, "currency": "EUR"}, "to": {"machines_at_once": 4, "spend_per_day_micros": 15_000_000}}}}),
        // Missing expected_version on ControlPlane set_limits.
        serde_json::json!({"ControlPlane": {"action": "set_limits", "machines_at_once": 2, "spend_per_day_micros": 5_000_000}}),
        // Unknown fields and invalid scope spellings on MachineAcquisition limits / set_limits.
        serde_json::json!({"MachineAcquisition": {"action": "limits", "scope": "account"}}),
        serde_json::json!({"MachineAcquisition": {"action": "set_limits", "scope": "no-ask", "machines_at_once": 2}}),
        serde_json::json!({"MachineAcquisition": {"action": "set_limits", "scope": "all", "machines_at_once": 2}}),
        serde_json::json!({"MachineAcquisition": {"action": "set_limits", "scope": "account", "approval": {"kind": "sudo"}}}),
    ] {
        assert!(
            serde_json::from_value::<LocalDaemonRequest>(invalid_request.clone()).is_err(),
            "invalid request should be rejected: {invalid_request}"
        );
    }

    for invalid_response in [
        // Unknown field on ControlPlaneResponse::Limits.
        serde_json::json!({"ControlPlane": {"result": {"kind": "limits", "machines_at_once": 4, "spend_per_day_micros": 15_000_000, "currency": "EUR", "version": 2, "extra": 1}}}),
        // Missing required version on ControlPlaneResponse::Limits.
        serde_json::json!({"ControlPlane": {"result": {"kind": "limits", "machines_at_once": 4, "spend_per_day_micros": 15_000_000, "currency": "EUR"}}}),
        // Unknown fields on AccountMachines / AccountSpend inside capabilities.
        serde_json::json!({"ControlPlane": {"result": {"kind": "capabilities", "machine_allocation": {"revision": "r", "actions": ["limits"], "offer": null, "account_machines": {"in_use": 1, "allowed": 4, "extra": 0}}}}}),
        serde_json::json!({"ControlPlane": {"result": {"kind": "capabilities", "machine_allocation": {"revision": "r", "actions": ["limits"], "offer": null, "account_spend": {"used_micros": 1, "allowed_micros": 2, "currency": "EUR", "extra": 0}}}}}),
        // Unknown fields inside MachineLimitsReading / AccountLimitsReading / NoAskLimitsReading.
        serde_json::json!({"MachineAcquisition": {"result": {"limits": {"account": null, "no_ask": {"enabled": false, "machines_at_once": 4, "spend_per_day_micros": null, "classes": null, "effective_machines_at_once": 4, "effective_spend_per_day_micros": null, "clamped": false}, "extra": true}}}}),
        serde_json::json!({"MachineAcquisition": {"result": {"limits": {"account": {"machines_at_once": 4, "spend_per_day_micros": 10_000_000, "currency": "EUR", "version": 1, "extra": true}, "no_ask": {"enabled": false, "machines_at_once": 4, "spend_per_day_micros": null, "classes": null, "effective_machines_at_once": 4, "effective_spend_per_day_micros": null, "clamped": false}}}}}),
        serde_json::json!({"MachineAcquisition": {"result": {"limits": {"account": null, "no_ask": {"enabled": false, "machines_at_once": 4, "spend_per_day_micros": null, "classes": null, "effective_machines_at_once": 4, "effective_spend_per_day_micros": null, "clamped": false, "extra": true}}}}}),
    ] {
        assert!(
            serde_json::from_value::<LocalDaemonResponse>(invalid_response.clone()).is_err(),
            "invalid response should be rejected: {invalid_response}"
        );
    }
}
