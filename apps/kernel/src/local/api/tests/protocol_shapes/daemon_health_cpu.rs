use crate::local::LOCAL_DAEMON_PROTOCOL_VERSION;
use crate::runtime::process_health::KernelProcessHealthSnapshot;
use serde_json::Value;
use sha2::{Digest, Sha256};

#[test]
fn daemon_health_cpu_protocol_shape() {
    let bytes = include_bytes!("daemon-health-cpu-1048.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "c73466b17b9b0218b8a0126bcddd2cda1f9ab4e7090f38148e11dc02425b49b8"
    );
    let fixture: Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(fixture["local"], LOCAL_DAEMON_PROTOCOL_VERSION);
    for health in fixture["process_health"].as_array().unwrap() {
        assert_eq!(
            serde_json::to_value(
                serde_json::from_value::<KernelProcessHealthSnapshot>(health.clone()).unwrap()
            )
            .unwrap(),
            *health
        );
    }
}
