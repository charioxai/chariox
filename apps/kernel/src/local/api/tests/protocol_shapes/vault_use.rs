//! MP-08 / MP-09 / MP-10 / MP-11: persisted Vault use bindings, 958/407.
use super::*;
use sha2::{Digest, Sha256};

#[test]
fn vault_use_956_405_snapshot_and_hash() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 958);
        assert!(crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION >= 407);
    }
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("vault-use-956.json")).unwrap();
    let bindings: Vec<crate::config::VaultUseBinding> =
        serde_json::from_value(expected.clone()).unwrap();
    assert_eq!(serde_json::to_value(&bindings).unwrap(), expected);
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_string(&expected).unwrap().as_bytes())
        ),
        "703bae087865bd3554ddb36d4717ed0d4cdb0b2f9fae1ebcf39590badf5c3701"
    );
    for binding in bindings {
        binding.target.validate().unwrap();
        let request: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
            "UpsertCredential":{"credential":{"id":"bound-entry","source":{"type":"vault","key":"bound-entry"},
            "injection":{"kind":"browser"},"metadata":{"use_binding":binding}}}
        })).unwrap();
        let value = serde_json::to_value(request).unwrap();
        assert_eq!(
            value["UpsertCredential"]["credential"]["metadata"]["use_binding"],
            serde_json::to_value(binding).unwrap()
        );
    }
}

#[test]
fn vault_multi_use_1040_463_round_trip() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1040);
        assert!(crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION >= 463);
    }
    let multi = serde_json::json!({
        "target": {"kind": "site", "origin": "https://console.twilio.com"},
        "extra_targets": [
            {"kind": "command_environment", "name": "TWILIO_AUTH_TOKEN", "origin": "https://api.twilio.com"},
            {"kind": "http_header", "origin": "https://api.twilio.com", "name": "Authorization", "value": "Bearer ${secret}"}
        ],
        "value_kind": "secret"
    });
    let binding: crate::config::VaultUseBinding = serde_json::from_value(multi.clone()).unwrap();
    binding.validate().unwrap();
    assert_eq!(serde_json::to_value(&binding).unwrap(), multi);
    // Default header name/value apply when omitted on http_header targets.
    let short_header: crate::config::VaultUseTarget = serde_json::from_value(serde_json::json!({
        "kind": "http_header",
        "origin": "https://api.twilio.com"
    }))
    .unwrap();
    assert_eq!(
        short_header,
        crate::config::VaultUseTarget::HttpHeader {
            origin: "https://api.twilio.com".into(),
            name: "Authorization".into(),
            value: "Bearer ${secret}".into(),
        }
    );
}
