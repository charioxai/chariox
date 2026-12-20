use crate::local::{LocalDaemonResponse, LOCAL_DAEMON_PROTOCOL_VERSION};
use serde_json::Value;
use sha2::{Digest, Sha256};

#[test]
fn exec_timeout_phase_protocol_shape() {
    let bytes = include_bytes!("exec-timeout-phase-1041.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "6e9fbb64bce93d6de0089a1dfd5e0a4822382a57d81899a88cf32a5ed65b15eb"
    );
    let fixture: Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(fixture["local"], LOCAL_DAEMON_PROTOCOL_VERSION);
    for response in fixture["responses"].as_array().unwrap() {
        assert_eq!(
            serde_json::to_value(
                serde_json::from_value::<LocalDaemonResponse>(response.clone()).unwrap()
            )
            .unwrap(),
            *response
        );
    }
}
