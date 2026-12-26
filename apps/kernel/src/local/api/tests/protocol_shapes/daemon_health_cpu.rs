// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::local::LOCAL_DAEMON_PROTOCOL_VERSION;
use crate::runtime::process_health::KernelProcessHealthSnapshot;
use serde_json::Value;
use sha2::{Digest, Sha256};

#[test]
fn daemon_health_cpu_protocol_shape() {
    let bytes = include_bytes!("daemon-health-cpu-1048.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "30b7d86cbd6d0e816704525717cf9ef512d48c4841dc989f287a97c7a426dd5d"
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
