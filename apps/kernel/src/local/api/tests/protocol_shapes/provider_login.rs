//! MP-08 / MP-09 / MP-10 / MP-11: a rejected code keeps the login alive.
use super::*;
use sha2::{Digest, Sha256};

#[test]
fn provider_login_811_retry_status_contract_roundtrips() {
    let bytes = include_bytes!("provider-login-811.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "65738f5c9ff99e5fa80fc387d236d0316843f5d3f86bb1c86056e352795e42b3"
    );
    let fixture: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    let request: LocalDaemonRequest = serde_json::from_value(fixture["request"].clone()).unwrap();
    let response: LocalDaemonResponse =
        serde_json::from_value(fixture["response"].clone()).unwrap();
    assert_eq!(
        fixture["response"]["ProviderLoginStatus"]["login"]["interaction"]["surface"],
        "card"
    );
    assert_eq!(
        fixture["response"]["ProviderLoginStatus"]["login"]["interaction"]["card_type"],
        "provider_account_login"
    );
    assert_eq!(serde_json::to_value(request).unwrap(), fixture["request"]);
    assert_eq!(serde_json::to_value(response).unwrap(), fixture["response"]);
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 811);
    };
    const {
        assert!(crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION >= 361);
    };
}
