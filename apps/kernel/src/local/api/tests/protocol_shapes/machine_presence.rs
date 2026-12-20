//! Local 1012: a listed machine is online or reconnecting; machines gone longer are offline in their own list, Remove forgets one, and a listed machine names its kernels with their protocols.
use super::*;
use crate::local::{
    ForgetRemoteMachineRequest, OfflineMachineRecord, RemoteMachineKernel, RemoteMachinePresence,
    RemoteMachineRecord, RemoteMachineTrustStatus,
};

#[test]
fn local_daemon_protocol_machine_presence_shape_is_versioned() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );

    let forget = serde_json::json!({ "ForgetRemoteMachine": { "machine_ref": "machine-2" } });
    let parsed: LocalDaemonRequest = serde_json::from_value(forget.clone()).unwrap();
    assert!(matches!(
        &parsed,
        LocalDaemonRequest::ForgetRemoteMachine(ForgetRemoteMachineRequest { machine_ref })
            if machine_ref == "machine-2"
    ));
    assert_eq!(serde_json::to_value(parsed).unwrap(), forget);

    let listed = LocalDaemonResponse::RemoteMachinesListed {
        renewing: false,
        directory: None,
        machines: vec![RemoteMachineRecord {
            directory: None,
            machine_id: "machine-1".into(),
            machine_alias: None,
            os_machine_name: None,
            machine_name_chosen: false,
            display_name: "builder".into(),
            trust_status: RemoteMachineTrustStatus::Approved,
            presence: RemoteMachinePresence::Reconnecting,
            pending: false,
            kernel_count: 1,
            available_providers: Vec::new(),
            provider_accounts: Vec::new(),
            kernels: vec![RemoteMachineKernel {
                kernel_id: "kernel-1".to_string(),
                local_protocol: Some(1012),
            }],
        }],
        offline_machines: vec![OfflineMachineRecord {
            directory: None,
            machine_id: "machine-2".into(),
            display_name: "laptop".into(),
            last_seen_ms: 42,
        }],
    };
    assert_eq!(
        serde_json::to_value(listed).unwrap(),
        serde_json::json!({
            "RemoteMachinesListed": {
                "machines": [{
                    "machine_id": "machine-1",
                    "machine_alias": null,
                    "os_machine_name": null,
                    "machine_name_chosen": false,
                    "display_name": "builder",
                    "trust_status": "approved",
                    "presence": "reconnecting",
                    "pending": false,
                    "kernel_count": 1,
                    "available_providers": [],
                    "provider_accounts": [],
                    "kernels": [{"kernel_id": "kernel-1", "local_protocol": 1012}]
                }],
                "offline_machines": [
                    { "machine_id": "machine-2", "display_name": "laptop", "last_seen_ms": 42 }
                ]
            }
        })
    );

    let forgotten = LocalDaemonResponse::RemoteMachineForgotten {
        machine_id: "machine-2".into(),
        display_name: "laptop".into(),
    };
    assert_eq!(
        serde_json::to_value(forgotten).unwrap(),
        serde_json::json!({
            "RemoteMachineForgotten": { "machine_id": "machine-2", "display_name": "laptop" }
        })
    );
}

// Local 1012: the list names the Cloud directory the answering kernel reads, and each machine the
// directory that recorded it, so a client applies its account's membership only to its own
// directory's machines; a list the kernel is still renewing says so.
#[test]
fn local_daemon_protocol_machine_directory_shape_is_versioned() {
    let directory = "https://cloud.test/account-1/realm-1";
    let listed = LocalDaemonResponse::RemoteMachinesListed {
        renewing: true,
        directory: Some(directory.into()),
        machines: Vec::new(),
        offline_machines: vec![OfflineMachineRecord {
            directory: Some(directory.into()),
            machine_id: "machine-2".into(),
            display_name: "laptop".into(),
            last_seen_ms: 42,
        }],
    };
    assert_eq!(
        serde_json::to_value(listed).unwrap(),
        serde_json::json!({
            "RemoteMachinesListed": {
                "machines": [],
                "offline_machines": [{
                    "machine_id": "machine-2",
                    "display_name": "laptop",
                    "last_seen_ms": 42,
                    "directory": directory
                }],
                "directory": directory,
                "renewing": true
            }
        })
    );
    let changed = crate::transport::kernel_protocol::KernelEvent::RemoteMachinesChanged {
        machines: Vec::new(),
        offline_machines: Vec::new(),
        directory: Some(directory.into()),
    };
    assert_eq!(
        serde_json::to_value(changed).unwrap()["directory"],
        serde_json::json!(directory)
    );
}

#[test]
fn local_daemon_protocol_approve_remote_machine_forgotten_only_shape_is_versioned() {
    let person_approve =
        LocalDaemonRequest::ApproveRemoteMachine(crate::local::ApproveRemoteMachineRequest {
            machine_ref: "machine-1".into(),
            forgotten_only: false,
        });
    assert_eq!(
        serde_json::to_value(&person_approve).unwrap(),
        serde_json::json!({
            "ApproveRemoteMachine": {
                "machine_ref": "machine-1"
            }
        })
    );
    let parsed_legacy: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
        "ApproveRemoteMachine": {
            "machine_ref": "machine-1"
        }
    }))
    .unwrap();
    assert_eq!(parsed_legacy, person_approve);

    let undo_forget =
        LocalDaemonRequest::ApproveRemoteMachine(crate::local::ApproveRemoteMachineRequest {
            machine_ref: "offline-laptop-1".into(),
            forgotten_only: true,
        });
    assert_eq!(
        serde_json::to_value(&undo_forget).unwrap(),
        serde_json::json!({
            "ApproveRemoteMachine": {
                "machine_ref": "offline-laptop-1",
                "forgotten_only": true
            }
        })
    );
}
