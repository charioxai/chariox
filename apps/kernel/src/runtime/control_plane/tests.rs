use super::*;
#[tokio::test]
async fn mp08_mp11_self_hosted_discovery_is_empty_and_membership_cannot_spend() {
    let config = DaemonConfig::for_tests();
    let app = crate::test_support::bootstrap_authenticated_app(config.clone()).unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        std::sync::Arc::new(tokio::sync::Mutex::new(app)),
        4,
    );
    let state = router.runtime_state();
    let request =
        crate::local::LocalDaemonRequest::ControlPlane(ControlPlaneRequest::Capabilities {});
    let mut command = KernelCommand::from_local_request("discover", None, None, &request);
    let result = execute(
        &config,
        &state,
        &command,
        router.kernel_gateway(),
        &ControlPlaneRequest::Capabilities {},
    )
    .await
    .unwrap();
    assert!(matches!(
        result,
        LocalDaemonResponse::ControlPlane {
            result: ControlPlaneResponse::Capabilities {
                machine_allocation: None
            }
        }
    ));
    let acquire = ControlPlaneRequest::Acquire {
        capability_revision: "forged".into(),
        request_id: "one".into(),
        class_id: None,
        region: None,
        timeout_s: None,
        logins: Vec::new(),
    };
    let error = execute(&config, &state, &command, router.kernel_gateway(), &acquire)
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("control_plane_unavailable"),
        "the owner reaches the connected-service boundary without a separate agent grant: {error}"
    );
    command.source = crate::runtime::command::KernelCommandSource::RelayClient;
    command.caller.caller_kind = crate::runtime::command::KernelCallerKind::RemoteClient;
    command.caller.user_id = Some("another-user".into());
    let error = execute(&config, &state, &command, router.kernel_gateway(), &acquire)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("control_plane_grant_required"));
}

// Cloud's route test sends this file, so what Cloud accepts is what the kernel builds.
#[test]
fn the_acquire_request_matches_the_shared_contract() {
    let request = ControlPlaneRequest::Acquire {
        capability_revision: "a".repeat(128),
        request_id: "kernel-acquire-1".into(),
        class_id: None,
        region: None,
        timeout_s: Some(300),
        logins: Vec::new(),
    };
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../tests/cloud-contract/agent-acquire-request.json"
    ))
    .unwrap();
    assert_eq!(
        cloud_request_body("account-1", "kcred_synthetic", &request),
        fixture
    );
}

#[test]
fn decodes_cloud_acquire_get_release_and_list_responses_with_request_id() {
    // Shared wire fixture verified against Cloud's real Fastify HTTP `/control-plane` route
    // in `chariox-cloud` (`apps/api/src/managed-environments/control-plane-http.test.ts`).
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/control-plane-agent-machine-responses.json"
    ))
    .expect("parse shared Cloud /control-plane response fixture");

    for (action, expected_state, expected_revision) in [
        ("acquire", "creating", 1u64),
        ("get", "ready", 1u64),
        ("release", "deleted", 2u64),
    ] {
        let decoded = decode_cloud_control_plane_response(fixture[action].clone())
            .unwrap_or_else(|e| panic!("HTTP {action} response must decode: {e}"));
        assert_eq!(
            decoded.machine_request_id.as_deref(),
            Some("req-contract-1"),
            "{action} response preserves agent request_id internally"
        );
        assert!(
            matches!(
                decoded.response,
                ControlPlaneResponse::Machine {
                    ref allocation_ref,
                    ref state,
                    revision,
                    ..
                } if allocation_ref == "env-contract-1"
                    && state == expected_state
                    && revision == expected_revision
            ),
            "unexpected decoded {action} response: {:?}",
            decoded.response
        );
    }

    let decoded_list = decode_cloud_control_plane_response(fixture["list"].clone())
        .expect("HTTP list response carrying per-row request_id must decode");
    assert_eq!(
        decoded_list
            .machine_row_request_ids
            .get("env-contract-1")
            .map(String::as_str),
        Some("req-contract-1")
    );
    assert!(matches!(
        decoded_list.response,
        ControlPlaneResponse::Machines { ref machines, .. }
            if machines.len() == 1 && machines[0].allocation_ref == "env-contract-1"
    ));
}
