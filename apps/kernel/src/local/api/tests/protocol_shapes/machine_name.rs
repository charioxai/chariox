// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Local 1040 (docs/PROTOCOL.md, "Machine name and requests to several kernels"): `SetMachineName`
//! with the status that answers it (`os_machine_name`, `machine_name_chosen`), and the gateway
//! frame's `kernel` as one name, a list or `"all"`, answered by one `GatewayFanOut` entry per kernel.
use crate::local::*;
use crate::transport::kernel_protocol::KernelIncomingFrame;
use sha2::{Digest, Sha256};

#[test]
fn machine_name_and_fan_out_snapshot_and_hash() {
    let bytes = include_bytes!("machine-name-fan-out.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "8520de4560890b601a281adba8f3536f963a9964173a0b7bdafa62540fbf8fb9"
    );
    let fixture: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(fixture["local"], LOCAL_DAEMON_PROTOCOL_VERSION);
    for wire in fixture["requests"].as_array().unwrap() {
        let parsed: LocalDaemonRequest = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), *wire);
    }
    for wire in fixture["responses"].as_array().unwrap() {
        let mut wire = wire.clone();
        // The status answers with the protocol of the kernel that built it.
        if let Some(status) = wire.pointer_mut("/MachineNameSet/status") {
            status["local_daemon_protocol_version"] = LOCAL_DAEMON_PROTOCOL_VERSION.into();
        }
        let parsed: LocalDaemonResponse = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), wire);
    }
    for wire in fixture["frames"].as_array().unwrap() {
        let parsed: KernelIncomingFrame = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(
            serde_json::to_value(parsed).unwrap()["kernel"],
            wire["kernel"]
        );
    }
    for refused in fixture["refused_kernel_targets"].as_array().unwrap() {
        assert!(serde_json::from_value::<KernelTarget>(refused.clone()).is_err());
    }
    assert_eq!(fixture["not_applicable_code"], NOT_APPLICABLE_CODE);
}
