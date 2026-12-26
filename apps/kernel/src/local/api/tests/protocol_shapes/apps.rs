use crate::local::*;
use sha2::{Digest, Sha256};

#[test]
fn app_installation_protocol_shapes_are_versioned_and_preserve_generations() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let release = AppReleaseSummary {
        version: "1.0.0".into(),
        publisher_id: "publisher".into(),
        package_digest: format!("sha256:{:064x}", 1),
        schema_version: 1,
        display_name: None,
        icon: None,
        window_mode: None,
        links: vec![],
        has_view: true,
    };
    let requests = vec![
        LocalDaemonRequest::ListAppInstallations(ListAppInstallationsRequest {
            session_id: None,
            after: None,
            limit: Some(50),
        }),
        LocalDaemonRequest::GetAppInstallation(AppInstallationRequest {
            installation_id: "todo".into(),
        }),
        LocalDaemonRequest::GetAppInstallationJournal(AppInstallationRequest {
            installation_id: "todo".into(),
        }),
    ];
    let responses = vec![
        LocalDaemonResponse::AppInstallationsListed {
            installations: vec![],
            next_cursor: None,
            builtin_apps_missing: None,
        },
        LocalDaemonResponse::AppInstallation {
            installation: AppInstallationSummary {
                channel: chariox_app_runtime::installation::channel::InstallationChannel::Release,
                dev_room_id: None,
                installation_id: "todo".into(),
                events: vec![],
                agent_groups: Vec::new(),
                app_id: "com.chariox.todo".into(),
                generation: "9223372036854775807".into(),
                active_release: Some(release.clone()),
                display_name: None,
                icon: None,
                window_mode: None,
                links: vec![],
                has_view: true,
                pending_generation: Some("9223372036854775806".into()),
                admission_paused: false,
                data_kept: true,
                needs_update: false,
            },
        },
        LocalDaemonResponse::AppInstallationJournal {
            installation_id: "todo".into(),
            updates: vec![AppUpdateSummary {
                base_generation: "0".into(),
                generation: "1".into(),
                release,
                phase: AppUpdatePhase::Staged,
                decision: AppCapabilityDecisionStatus::Pending,
                created_at_ms: 1,
                updated_at_ms: 2,
            }],
        },
        LocalDaemonResponse::AppRequestFailed {
            code: AppRequestErrorCode::NotFound,
        },
    ];
    for request in &requests {
        assert_eq!(
            &serde_json::from_slice::<LocalDaemonRequest>(&serde_json::to_vec(request).unwrap())
                .unwrap(),
            request
        );
    }
    for response in &responses {
        assert_eq!(
            &serde_json::from_slice::<LocalDaemonResponse>(&serde_json::to_vec(response).unwrap())
                .unwrap(),
            response
        );
    }
    let snapshot = serde_json::json!({"requests": requests, "responses": responses});
    let encoded = serde_json::to_vec(&snapshot).unwrap();
    assert_eq!(
        format!("{:x}", Sha256::digest(&encoded)),
        "1de1a2038844df42db6b357f2b5d94a0b2a6fc02e581e2ed8191aa4c3de8ae05"
    );
    assert!(serde_json::from_value::<LocalDaemonRequest>(
        serde_json::json!({"ListAppInstallations": {"owner_id": "other"}})
    )
    .is_err());
    assert!(serde_json::from_value::<LocalDaemonRequest>(
        serde_json::json!({"GetAppInstallation": {"installation_id": "todo", "path": "/host"}})
    )
    .is_err());
}

#[test]
fn app_package_upload_protocol_shapes_bind_retry_bytes_and_opaque_handles() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let handle = format!("upload_{}", "a".repeat(64));
    let digest = format!("sha256:{:064x}", 1);
    let requests = vec![
        LocalDaemonRequest::BeginAppPackageUpload(BeginAppPackageUploadRequest {
            request_id: "retry".into(),
            expected_size: 4,
            sha256: digest.clone(),
        }),
        LocalDaemonRequest::PutAppPackageUploadChunk(PutAppPackageUploadChunkRequest {
            handle: handle.clone(),
            offset: 0,
            data_base64: "dGVzdA==".into(),
            chunk_sha256: digest.clone(),
        }),
        LocalDaemonRequest::GetAppPackageUpload(AppPackageUploadRequest {
            handle: handle.clone(),
        }),
        LocalDaemonRequest::AbortAppPackageUpload(AppPackageUploadRequest {
            handle: handle.clone(),
        }),
    ];
    let mut responses = Vec::new();
    for phase in [
        AppPackageUploadPhase::Receiving,
        AppPackageUploadPhase::Finalized,
        AppPackageUploadPhase::Aborted,
    ] {
        responses.push(LocalDaemonResponse::AppPackageUploadStatus {
            upload: AppPackageUploadSummary {
                handle: handle.clone(),
                phase,
                expected_size: 4,
                accepted_bytes: 4,
                sha256: digest.clone(),
                expires_at_ms: 1_800_000,
            },
        });
    }
    for code in [
        AppRequestErrorCode::InvalidRequest,
        AppRequestErrorCode::Unauthorized,
        AppRequestErrorCode::NotFound,
        AppRequestErrorCode::Busy,
        AppRequestErrorCode::LimitExceeded,
        AppRequestErrorCode::Conflict,
        AppRequestErrorCode::DigestMismatch,
        AppRequestErrorCode::StorageUnavailable,
        AppRequestErrorCode::AppUpdateRequired,
    ] {
        responses.push(LocalDaemonResponse::AppRequestFailed { code });
    }
    for request in &requests {
        assert_eq!(
            &serde_json::from_slice::<LocalDaemonRequest>(&serde_json::to_vec(request).unwrap())
                .unwrap(),
            request
        );
    }
    for response in &responses {
        assert_eq!(
            &serde_json::from_slice::<LocalDaemonResponse>(&serde_json::to_vec(response).unwrap())
                .unwrap(),
            response
        );
    }
    let snapshot = serde_json::json!({"requests": requests, "responses": responses});
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
        ),
        "015c3b1b0d138931f7a3b163b710a56188d0831d4cb5b24c1e695dd335091353"
    );
    for field in ["owner_id", "path", "expires_at_ms"] {
        let mut forged = serde_json::to_value(&requests[0]).unwrap();
        forged["BeginAppPackageUpload"][field] = serde_json::json!("caller-supplied");
        assert!(serde_json::from_value::<LocalDaemonRequest>(forged).is_err());
    }
}

#[test]
fn app_worker_control_and_automation_shapes_are_versioned_and_owner_free() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let requests = vec![
        LocalDaemonRequest::GetAppWorker(AppWorkerRequest {
            installation_id: "todo".into(),
        }),
        LocalDaemonRequest::ControlAppWorker(ControlAppWorkerRequest {
            installation_id: "todo".into(),
            action: AppWorkerAction::Restart,
        }),
        LocalDaemonRequest::ListAppAutomations(crate::local::ListAppAutomationsRequest {
            session_id: None,
            installation_id: "todo".into(),
        }),
        LocalDaemonRequest::ConfigureAppAutomation(ConfigureAppAutomationRequest {
            installation_id: "todo".into(),
            automation_id: "reminders".into(),
            expected_revision: 0,
            event_name: "todo_due".into(),
            session_id: "session-1".into(),
            publication_ref: "todo-reminders".into(),
            queue_ref: None,
            scheduled: true,
        }),
        LocalDaemonRequest::DisableAppAutomation(DisableAppAutomationRequest {
            session_id: None,
            installation_id: "todo".into(),
            automation_id: "reminders".into(),
            expected_revision: 1,
        }),
    ];
    let automation = AppAutomationSummary {
        target_kind: WorkflowNotificationTargetKind::WorkflowEndpoint,
        automation_id: "reminders".into(),
        revision: 1,
        event_name: "todo_due".into(),
        event_version: 1,
        session_id: "session-1".into(),
        publication_id: "publication-1".into(),
        endpoint_id: "endpoint-1".into(),
        queue_id: "queue-1".into(),
        scheduled: true,
        status: AppAutomationStatus::Active,
    };
    let responses = vec![
        LocalDaemonResponse::AppWorker {
            worker: AppWorkerSummary {
                installation_id: "todo".into(),
                phase: AppWorkerPhase::Dormant,
                enabled: true,
                failure: None,
                updated_at_ms: Some(1),
            },
        },
        LocalDaemonResponse::AppWorker {
            worker: AppWorkerSummary {
                installation_id: "todo".into(),
                phase: AppWorkerPhase::Quarantined,
                enabled: true,
                failure: Some("app_worker_exited".into()),
                updated_at_ms: Some(1),
            },
        },
        LocalDaemonResponse::AppAutomations {
            installation_id: "todo".into(),
            automations: vec![automation.clone()],
        },
        LocalDaemonResponse::AppAutomation {
            installation_id: "todo".into(),
            automation,
        },
    ];
    for request in &requests {
        let encoded = serde_json::to_vec(request).unwrap();
        assert_eq!(
            &serde_json::from_slice::<LocalDaemonRequest>(&encoded).unwrap(),
            request
        );
    }
    for response in &responses {
        let encoded = serde_json::to_vec(response).unwrap();
        assert_eq!(
            &serde_json::from_slice::<LocalDaemonResponse>(&encoded).unwrap(),
            response
        );
    }
    let snapshot = serde_json::json!({"requests": requests, "responses": responses});
    assert_eq!(
        snapshot["responses"][1]["AppWorker"]["worker"]["phase"],
        "quarantined"
    );
    let digest = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
    );
    assert_eq!(
        digest,
        "9ea2bbcdba53e4c30e31956db712266fda91f2db40b4abd6810cf3fb1b41cb45"
    );
    assert!(serde_json::from_value::<LocalDaemonRequest>(
        serde_json::json!({"ControlAppWorker": {"installation_id": "todo", "action": "start", "owner_id": "other"}})
    )
    .is_err());
}

#[test]
fn app_view_shapes_are_versioned_and_name_no_owner_or_asset() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let request = LocalDaemonRequest::OpenAppView(OpenAppViewRequest {
        session_id: "session-1".into(),
        installation_id: "todo".into(),
    });
    let response = LocalDaemonResponse::AppViewOpened {
        installation_id: "todo".into(),
        target_id: "target-1".into(),
        origin: "https://a0.app.chariox.internal".into(),
        bound_agent_id: Some("agent-1".into()),
    };
    let encoded = serde_json::to_vec(&request).unwrap();
    assert_eq!(
        serde_json::from_slice::<LocalDaemonRequest>(&encoded).unwrap(),
        request
    );
    let snapshot = serde_json::json!({"request": request, "response": response});
    let digest = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
    );
    assert_eq!(
        digest,
        "8b9cf870eb8455654f2fb9c2e9bd719d938f17cd0363108b511d96d973e63d7b"
    );
    assert!(
        serde_json::from_value::<LocalDaemonRequest>(serde_json::json!({
            "OpenAppView": {"session_id": "s", "installation_id": "todo", "owner_id": "other"}
        }))
        .is_err()
    );
    assert!(
        serde_json::from_value::<LocalDaemonRequest>(serde_json::json!({
            "OpenAppView": {"session_id": "s", "installation_id": "todo", "assets": []}
        }))
        .is_err()
    );
}

#[test]
fn app_view_panel_choice_shape_is_versioned() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let request = LocalDaemonRequest::SetAppViewPanel(crate::local::SetAppViewPanelRequest {
        session_id: "session-1".into(),
        installation_id: "todo".into(),
        placement: Some(crate::session::AppPanelPlacement::Bottom),
        minimized: None,
        reset: false,
    });
    assert_eq!(
        serde_json::to_value(&request).unwrap(),
        serde_json::json!({"SetAppViewPanel": {"session_id": "session-1", "installation_id": "todo", "placement": "bottom"}})
    );
    let response = LocalDaemonResponse::AppViewPanelSet {
        installation_id: "todo".into(),
        placement: None,
        minimized: true,
    };
    assert_eq!(
        serde_json::to_value(&response).unwrap(),
        serde_json::json!({"AppViewPanelSet": {"installation_id": "todo", "placement": null, "minimized": true}})
    );
    assert!(
        serde_json::from_value::<LocalDaemonRequest>(serde_json::json!({
            "SetAppViewPanel": {"session_id": "s", "installation_id": "todo", "placement": "left"}
        }))
        .is_err()
    );
}

#[test]
fn app_uninstall_shape_is_versioned_and_names_no_owner() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let request = LocalDaemonRequest::UninstallApp(UninstallAppRequest {
        installation_id: "todo".into(),
        expected_generation: "3".into(),
        delete_data: false,
    });
    let encoded = serde_json::to_vec(&request).unwrap();
    assert_eq!(
        serde_json::from_slice::<LocalDaemonRequest>(&encoded).unwrap(),
        request
    );
    let digest = format!("{:x}", Sha256::digest(&encoded));
    assert_eq!(
        digest,
        "43dd00eda2df4b70378a7fc6056cdf37173361a38225ebbeaa8e826e7272d46e"
    );
    assert!(serde_json::from_value::<LocalDaemonRequest>(serde_json::json!({
        "UninstallApp": {"installation_id": "todo", "expected_generation": "3", "owner_id": "other"}
    }))
    .is_err());
    assert!(matches!(
        serde_json::from_value::<LocalDaemonRequest>(serde_json::json!({
            "SetAppViewPanel": {"session_id": "s", "installation_id": "todo", "reset": true}
        })),
        Ok(LocalDaemonRequest::SetAppViewPanel(
            crate::local::SetAppViewPanelRequest { reset: true, .. }
        ))
    ));
    // Protocol 363: deleting the data is explicit and omitted when not asked.
    let delete = LocalDaemonRequest::UninstallApp(UninstallAppRequest {
        installation_id: "todo".into(),
        expected_generation: "3".into(),
        delete_data: true,
    });
    assert_eq!(
        serde_json::to_value(&delete).unwrap(),
        serde_json::json!({"UninstallApp": {
            "installation_id": "todo", "expected_generation": "3", "delete_data": true
        }})
    );
}

#[test]
fn app_logs_shape_is_versioned_and_names_no_owner() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let request = LocalDaemonRequest::GetAppLogs(GetAppLogsRequest {
        installation_id: "todo".into(),
        after_sequence: Some("7".into()),
        limit: Some(50),
    });
    let response = LocalDaemonResponse::AppLogs {
        installation_id: "todo".into(),
        entries: vec![AppLogEntrySummary {
            sequence: "8".into(),
            at_ms: 1,
            level: "info".into(),
            message: "hello".into(),
            fields: serde_json::json!({"a": 1}),
        }],
    };
    let encoded = serde_json::to_vec(&request).unwrap();
    assert_eq!(
        serde_json::from_slice::<LocalDaemonRequest>(&encoded).unwrap(),
        request
    );
    let snapshot = serde_json::json!({"request": request, "response": response});
    let digest = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
    );
    assert_eq!(
        digest,
        "c8f54294ac11779770905df9b2512f7a0ff3fccf55a28b23ffd672fe4bc19483"
    );
    assert!(
        serde_json::from_value::<LocalDaemonRequest>(serde_json::json!({
            "GetAppLogs": {"installation_id": "todo", "owner_id": "other"}
        }))
        .is_err()
    );
}

#[test]
fn app_update_shape_is_versioned_fenced_and_names_no_owner() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let request = LocalDaemonRequest::BeginAppUpdate(BeginAppUpdateRequest {
        source: Default::default(),
        session_id: "session-1".into(),
        request_id: "update-1".into(),
        installation_id: "todo".into(),
        expected_generation: "3".into(),
        upload_handle: format!("upload_{}", "a".repeat(64)),
        expected_package_digest: format!("sha256:{:064x}", 1),
    });
    let encoded = serde_json::to_vec(&request).unwrap();
    assert_eq!(
        serde_json::from_slice::<LocalDaemonRequest>(&encoded).unwrap(),
        request
    );
    let digest = format!("{:x}", Sha256::digest(&encoded));
    assert_eq!(
        digest,
        "140b5caae4f7356afc0d5aa8333840a4b1e4bcf9080344e80f85f495ea0d9197"
    );
    assert!(
        serde_json::from_value::<LocalDaemonRequest>(serde_json::json!({
            "BeginAppUpdate": {"session_id": "s", "request_id": "r", "installation_id": "todo",
                "expected_generation": "3", "upload_handle": "u", "expected_package_digest": "d",
                "owner_id": "other"}
        }))
        .is_err()
    );
}

#[test]
fn app_inbox_shapes_are_versioned_and_name_no_owner() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let requests = vec![
        LocalDaemonRequest::CreateAppInboxRoute(CreateAppInboxRouteRequest {
            installation_id: "todo".into(),
            route_id: "mail".into(),
            event_name: "todo_requested".into(),
            source_event_type: "dev.chariox.dummy/dummy.test".into(),
            source_event_version: 1,
            connection: None,
        }),
        LocalDaemonRequest::RemoveAppInboxRoute(AppInboxRouteRequest {
            installation_id: "todo".into(),
            route_id: "mail".into(),
        }),
        LocalDaemonRequest::ListAppInboxRoutes(AppWorkerRequest {
            installation_id: "todo".into(),
        }),
        LocalDaemonRequest::TestAppInboxRoute(TestAppInboxRouteRequest {
            installation_id: "todo".into(),
            route_id: "mail".into(),
            occurrence_id: "occ-1".into(),
            payload: serde_json::json!({"title": "x"}),
        }),
    ];
    let responses = vec![
        LocalDaemonResponse::AppInboxRoutes {
            installation_id: "todo".into(),
            routes: vec![AppInboxRouteSummary {
                route_id: "mail".into(),
                event_name: "todo_requested".into(),
                source_event_type: "dev.chariox.dummy/dummy.test".into(),
                source_event_version: 1,
                active: true,
                paused: false,
                connection: None,
                pending: 1,
                delivered: 2,
                failed: 0,
                expired: 0,
                overflow_rejected: 0,
                last_overflow_at_ms: None,
            }],
        },
        LocalDaemonResponse::AppInboxOccurrenceAccepted {
            installation_id: "todo".into(),
            route_id: "mail".into(),
            occurrence_id: "occ-1".into(),
            duplicate: false,
        },
    ];
    for request in &requests {
        let encoded = serde_json::to_vec(request).unwrap();
        assert_eq!(
            &serde_json::from_slice::<LocalDaemonRequest>(&encoded).unwrap(),
            request
        );
    }
    let snapshot = serde_json::json!({"requests": requests, "responses": responses});
    let digest = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
    );
    assert_eq!(
        digest,
        "cd56ed83a37ecd67f925eee6850d7d519ceffb33367bcb8caee68b34ebcd41c1"
    );
    assert!(
        serde_json::from_value::<LocalDaemonRequest>(serde_json::json!({
            "CreateAppInboxRoute": {"installation_id": "todo", "route_id": "r", "event_name": "e",
                "source_event_type": "t", "source_event_version": 1, "owner_id": "other"}
        }))
        .is_err()
    );
}

#[test]
fn app_inbox_routes_from_generator_connections_are_versioned() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let connection = AppInboxConnection {
        generator_id: "dev.chariox.slack".into(),
        connection_id: "connection-1".into(),
        connection_scope: "team:T1".into(),
        filter: serde_json::json!({"channel": "C1"}),
    };
    let request = LocalDaemonRequest::CreateAppInboxRoute(CreateAppInboxRouteRequest {
        installation_id: "slack".into(),
        route_id: "mentions".into(),
        event_name: "mentioned".into(),
        source_event_type: "app.mentioned".into(),
        source_event_version: 1,
        connection: Some(connection.clone()),
    });
    let response = LocalDaemonResponse::AppInboxRoutes {
        installation_id: "slack".into(),
        routes: vec![AppInboxRouteSummary {
            route_id: "mentions".into(),
            event_name: "mentioned".into(),
            source_event_type: "app.mentioned".into(),
            source_event_version: 1,
            active: true,
            paused: false,
            connection: Some(connection),
            pending: 0,
            delivered: 0,
            failed: 0,
            expired: 0,
            overflow_rejected: 2,
            last_overflow_at_ms: Some(1_700_000_000_000),
        }],
    };
    let encoded = serde_json::to_vec(&request).unwrap();
    assert_eq!(
        serde_json::from_slice::<LocalDaemonRequest>(&encoded).unwrap(),
        request
    );
    let snapshot = serde_json::json!({"request": request, "response": response});
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
        ),
        "0cea84fa4b15bec06498db908c9a5c86affdc1d1003fb284660850ddc35c6f87"
    );
    // A connection names no owner.
    assert!(
        serde_json::from_value::<LocalDaemonRequest>(serde_json::json!({
            "CreateAppInboxRoute": {"installation_id": "slack", "route_id": "r", "event_name": "e",
                "source_event_type": "t", "source_event_version": 1,
                "connection": {"generator_id": "g", "connection_id": "c",
                    "connection_scope": "s", "owner_id": "other"}}
        }))
        .is_err()
    );
}

#[test]
fn app_connection_grants_are_versioned_and_name_no_owner() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let requests = vec![
        LocalDaemonRequest::GrantAppConnection(GrantAppConnectionRequest {
            installation_id: "slack".into(),
            generator_id: "dev.chariox.slack".into(),
            connection_id: "connection-1".into(),
        }),
        LocalDaemonRequest::RevokeAppConnection(RevokeAppConnectionRequest {
            installation_id: "slack".into(),
            connection_id: "connection-1".into(),
        }),
        LocalDaemonRequest::ListAppConnections(AppWorkerRequest {
            installation_id: "slack".into(),
        }),
    ];
    let response = LocalDaemonResponse::AppConnections {
        installation_id: "slack".into(),
        connections: vec![AppConnectionSummary {
            generator_id: "dev.chariox.slack".into(),
            connection_id: "connection-1".into(),
            granted_at_ms: 5,
            actions: vec!["notification.reply".into()],
            event_routing: None,
        }],
    };
    for request in &requests {
        let encoded = serde_json::to_vec(request).unwrap();
        assert_eq!(
            &serde_json::from_slice::<LocalDaemonRequest>(&encoded).unwrap(),
            request
        );
    }
    let snapshot = serde_json::json!({"requests": requests, "response": response});
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
        ),
        "472b8bc15a7f4aaca635342bba979a2eeee2d10deea2a701e0508e9ba2ef5f84"
    );
    assert!(
        serde_json::from_value::<LocalDaemonRequest>(serde_json::json!({
            "GrantAppConnection": {"installation_id": "slack", "generator_id": "g",
                "connection_id": "c", "owner_id": "other"}
        }))
        .is_err()
    );
}

#[test]
fn an_app_set_is_versioned_and_carries_no_app_data() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let request = LocalDaemonRequest::GetAppSet(GetAppSetRequest {});
    assert_eq!(
        serde_json::from_slice::<LocalDaemonRequest>(&serde_json::to_vec(&request).unwrap())
            .unwrap(),
        request
    );
    assert!(serde_json::from_value::<LocalDaemonRequest>(
        serde_json::json!({"GetAppSet": {"owner_id": "other"}})
    )
    .is_err());
    let response = LocalDaemonResponse::AppSet {
        schema: APP_SET_SCHEMA.into(),
        installations: vec![AppSetInstallation {
            installation_id: "todo".into(),
            app_id: "com.chariox.todo".into(),
            release: AppReleaseSummary {
                version: "1.2.0".into(),
                publisher_id: "com.chariox".into(),
                package_digest: format!("sha256:{:064x}", 1),
                schema_version: 1,
                display_name: None,
                icon: None,
                window_mode: None,
                links: vec![],
                has_view: true,
            },
            capabilities: serde_json::json!({"network": []}),
            automations: Vec::new(),
            inbox_routes: Vec::new(),
            connections: Vec::new(),
            deployment_id: Some("deployment-1".into()),
        }],
    };
    let snapshot = serde_json::json!({"request": request, "response": response});
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
        ),
        "9d98ad9c929e1aa0c0500e434283ddbfb4bd56771674f0586e57609151376f91"
    );
}

#[test]
fn deployment_app_consent_is_versioned_and_carries_no_approval() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let request = LocalDaemonRequest::PrepareDeploymentApps(PrepareDeploymentAppsRequest {
        session_id: "session-1".into(),
        request_id: "deploy-apps-1".into(),
        publication_ref: "publication-1".into(),
        deployment_id: "deployment-1".into(),
        release_id: "release-1".into(),
        package_digest: format!("sha256:{:064x}", 1),
    });
    assert_eq!(
        serde_json::from_slice::<LocalDaemonRequest>(&serde_json::to_vec(&request).unwrap())
            .unwrap(),
        request
    );
    // A caller cannot supply an approval or an owner.
    for extra in ["approved", "owner_id"] {
        let mut value = serde_json::to_value(&request).unwrap();
        value["PrepareDeploymentApps"][extra] = serde_json::json!(true);
        assert!(serde_json::from_value::<LocalDaemonRequest>(value).is_err());
    }
    let response = LocalDaemonResponse::DeploymentAppsConsent {
        consent: DeploymentAppsConsent {
            request_id: "deploy-apps-1".into(),
            interaction_id: format!("app_deploy_{:032x}", 1),
            deployment_id: "deployment-1".into(),
            release_id: "release-1".into(),
            package_digest: format!("sha256:{:064x}", 1),
            status: DeploymentAppsConsentStatus::AwaitingApproval,
            expires_at_ms: 42,
        },
    };
    // Protocol 377: a release's own plan by package digest.
    let preview = LocalDaemonRequest::PreviewDeploymentApps(PreviewDeploymentAppsRequest {
        session_id: "session-1".into(),
        publication_ref: "publication-1".into(),
        package_digest: Some(format!("sha256:{}", "b".repeat(64))),
    });
    let previewed = LocalDaemonResponse::DeploymentAppsPreview {
        publication_id: "publication-1".into(),
        pinned: true,
        plan: Some(serde_json::json!({
            "schema": "chariox.publication-apps.v1",
            "apps": [{"installation_id": "todo", "capabilities": {"network": []}}],
        })),
        release_plan: Some(serde_json::json!({
            "schema": "chariox.publication-apps.v1",
            "apps": [{"installation_id": "todo", "version": "1.0.0", "capabilities": {"network": []}}],
        })),
    };
    assert_eq!(
        serde_json::from_slice::<LocalDaemonRequest>(&serde_json::to_vec(&preview).unwrap())
            .unwrap(),
        preview
    );
    let snapshot = serde_json::json!({
        "request": request, "response": response, "preview": preview, "previewed": previewed,
    });
    assert_eq!(
        snapshot.pointer("/response/DeploymentAppsConsent/consent/status"),
        Some(&serde_json::json!("awaiting_approval"))
    );
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
        ),
        "7c026d45bbbaf8f42d5057227bd1c1ababfb485afaae376856287e03e01cc283"
    );
}

#[test]
fn app_file_grant_shapes_are_versioned_and_carry_no_host_path() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let request = LocalDaemonRequest::GrantAppFile(GrantAppFileRequest {
        session_id: "s".into(),
        operation_id: "file-pick-1".into(),
        files: vec![AppFileContents {
            name: "notes.md".into(),
            contents_base64: "IyBOb3Rlcw==".into(),
        }],
    });
    let response = LocalDaemonResponse::AppFileGranted {
        operation_id: "file-pick-1".into(),
        files: 1,
    };
    let encoded = serde_json::to_vec(&request).unwrap();
    assert_eq!(
        serde_json::from_slice::<LocalDaemonRequest>(&encoded).unwrap(),
        request
    );
    let snapshot = serde_json::json!({"request": request, "response": response});
    let digest = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
    );
    assert_eq!(
        digest,
        "5979e4d03cd0257191d08dba84097ccdf4cff74c25b6d1ec6a052c42d7a71ea6"
    );
    assert!(
        serde_json::from_value::<LocalDaemonRequest>(serde_json::json!({
            "GrantAppFile": {"session_id": "s", "operation_id": "o",
                "files": [{"name": "a.md", "contents_base64": "", "path": "/etc/passwd"}]}
        }))
        .is_err()
    );
}

#[test]
fn app_file_grant_revoke_shapes_are_versioned_and_name_no_owner() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let all = LocalDaemonRequest::RevokeAppFileGrants(RevokeAppFileGrantsRequest {
        installation_id: "docs".into(),
        operation_id: None,
    });
    let one = LocalDaemonRequest::RevokeAppFileGrants(RevokeAppFileGrantsRequest {
        installation_id: "docs".into(),
        operation_id: Some("file-pick-1".into()),
    });
    let response = LocalDaemonResponse::AppFileGrantsRevoked {
        installation_id: "docs".into(),
        requests: 2,
        files: 1,
    };
    for request in [&all, &one] {
        assert_eq!(
            serde_json::from_slice::<LocalDaemonRequest>(&serde_json::to_vec(request).unwrap())
                .unwrap(),
            *request
        );
    }
    let snapshot = serde_json::json!({"all": all, "one": one, "response": response});
    assert_eq!(
        snapshot,
        serde_json::json!({
            "all": {"RevokeAppFileGrants": {"installation_id": "docs"}},
            "one": {"RevokeAppFileGrants": {"installation_id": "docs", "operation_id": "file-pick-1"}},
            "response": {"AppFileGrantsRevoked": {"installation_id": "docs", "requests": 2, "files": 1}},
        })
    );
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
        ),
        "64170cdc717596d0b5f0d30832fdaf9bfe3ef6c678b9feaddefe90a68598bd40"
    );
    // The owner comes from the caller; a request cannot name one.
    assert!(
        serde_json::from_value::<LocalDaemonRequest>(serde_json::json!({
            "RevokeAppFileGrants": {"installation_id": "docs", "owner_id": "mallory"}
        }))
        .is_err()
    );
}

#[test]
fn app_file_export_shapes_are_versioned_and_name_no_owner() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let request = LocalDaemonRequest::SaveAppFileExport(SaveAppFileExportRequest {
        session_id: "s".into(),
        operation_id: "file-export-1".into(),
    });
    let response = LocalDaemonResponse::AppFileExport {
        operation_id: "file-export-1".into(),
        name: "plan.md".into(),
        contents_base64: "IyBQbGFu".into(),
    };
    let encoded = serde_json::to_vec(&request).unwrap();
    assert_eq!(
        serde_json::from_slice::<LocalDaemonRequest>(&encoded).unwrap(),
        request
    );
    let snapshot = serde_json::json!({"request": request, "response": response});
    let digest = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
    );
    assert_eq!(
        digest,
        "e7b467b9b22ebe9f61a6743fe4665c5157b997f34e849f050c9497f5625cc989"
    );
    assert!(
        serde_json::from_value::<LocalDaemonRequest>(serde_json::json!({
            "SaveAppFileExport": {"session_id": "s", "operation_id": "o", "owner_id": "bob"}
        }))
        .is_err()
    );
}

#[test]
fn app_host_copy_link_shapes_are_versioned_and_acceptance_cannot_supply_an_owner_or_payload() {
    use crate::local::{AcceptAppHostActionRequest, AppHostAction};
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let request = LocalDaemonRequest::AcceptAppHostAction(AcceptAppHostActionRequest {
        session_id: "s".into(),
        operation_id: "o".into(),
    });
    let copy = LocalDaemonResponse::AppHostActionAccepted {
        operation_id: "o".into(),
        action: AppHostAction::ClipboardWrite {
            text: "Hello\nworld".into(),
        },
    };
    let link = LocalDaemonResponse::AppHostActionAccepted {
        operation_id: "o".into(),
        action: AppHostAction::OpenLink {
            url: "https://example.org/a?x=%20".into(),
        },
    };
    let encoded = serde_json::to_vec(&request).unwrap();
    assert_eq!(
        serde_json::from_slice::<LocalDaemonRequest>(&encoded).unwrap(),
        request
    );
    let snapshot = serde_json::json!({"request":request,"copy":copy,"link":link});
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
        ),
        "032c05f915b459a97519a6fc1733f21d563346dad96360d94c3fa9a26b7c3dec"
    );
    for field in ["owner", "action", "url", "text"] {
        let mut request = serde_json::json!({"session_id":"s", "operation_id":"o"});
        request[field] = serde_json::json!("injected");
        assert!(serde_json::from_value::<LocalDaemonRequest>(
            serde_json::json!({"AcceptAppHostAction":request})
        )
        .is_err());
    }
    assert!(
        serde_json::from_value::<AppHostAction>(serde_json::json!({"kind":"clipboard_read"}))
            .is_err()
    );
}

#[test]
fn saved_snapshot_restore_protocol_410_shape_and_hash() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let request = LocalDaemonRequest::RestoreAppDataSnapshot(RestoreAppDataSnapshotRequest {
        installation_id: "todo".into(),
        expected_generation: "3".into(),
        snapshot_id: "snapshot-1".into(),
    });
    let response = LocalDaemonResponse::AppDataSnapshotRestored {
        installation_id: "todo".into(),
        generation: "3".into(),
        snapshot_id: "snapshot-1".into(),
    };
    assert_eq!(
        serde_json::from_value::<LocalDaemonRequest>(serde_json::to_value(&request).unwrap())
            .unwrap(),
        request
    );
    assert_eq!(
        serde_json::from_value::<LocalDaemonResponse>(serde_json::to_value(&response).unwrap())
            .unwrap(),
        response
    );
    let shape = serde_json::json!({"request": request, "response": response});
    assert_eq!(
        format!("{:x}", Sha256::digest(serde_json::to_vec(&shape).unwrap())),
        "c99920b83d0bfc050c3a7696b300460fc65fbe017d1007179e8144cfdf450035"
    );
    for field in ["owner_id", "path", "grant_id", "state"] {
        let mut bad = shape["request"].clone();
        bad["RestoreAppDataSnapshot"][field] = serde_json::json!("foreign");
        assert!(serde_json::from_value::<LocalDaemonRequest>(bad).is_err());
    }
}

#[test]
fn a_reserved_publisher_enrollment_refuses_with_its_own_error_code() {
    let response = LocalDaemonResponse::AppRequestFailed {
        code: AppRequestErrorCode::ReservedPublisher,
    };
    let value = serde_json::to_value(&response).unwrap();
    assert_eq!(
        value,
        serde_json::json!({"AppRequestFailed": {"code": "reserved_publisher"}})
    );
    assert_eq!(
        serde_json::from_value::<LocalDaemonResponse>(value).unwrap(),
        response
    );
}

#[test]
fn receipt_expiry_protocol_416_refuses_with_a_stable_error_shape() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let response = LocalDaemonResponse::AppRequestFailed {
        code: AppRequestErrorCode::ReceiptExpired,
    };
    let value = serde_json::to_value(&response).unwrap();
    assert_eq!(
        value,
        serde_json::json!({"AppRequestFailed": {"code": "receipt_expired"}})
    );
    assert_eq!(
        serde_json::from_value::<LocalDaemonResponse>(value.clone()).unwrap(),
        response
    );
    assert_eq!(
        format!("{:x}", Sha256::digest(serde_json::to_vec(&value).unwrap())),
        "e42f0d699c69420e3ae44790dd188ac2365d21078bc9013ec0049e6c543ae860"
    );
}

/// Pinned at local 1003. Both fields are optional and absent on the wire when an
/// App declares none.
#[test]
fn app_summaries_pin_the_signed_display_name_and_icon_fields() {
    let release = AppReleaseSummary {
        version: "1.0.0".into(),
        publisher_id: "publisher".into(),
        package_digest: format!("sha256:{:064x}", 1),
        schema_version: 1,
        display_name: Some("Todo list".into()),
        icon: Some("data:image/svg+xml;base64,PHN2Zy8+".into()),
        window_mode: None,
        links: vec![],
        has_view: true,
    };
    let installation = AppInstallationSummary {
        channel: chariox_app_runtime::installation::channel::InstallationChannel::Release,
        dev_room_id: None,
        installation_id: "todo".into(),
        events: vec![],
        agent_groups: Vec::new(),
        app_id: "com.chariox.todo".into(),
        generation: "1".into(),
        active_release: Some(release.clone()),
        display_name: release.display_name.clone(),
        icon: release.icon.clone(),
        window_mode: None,
        links: vec![],
        has_view: true,
        pending_generation: None,
        admission_paused: false,
        data_kept: false,
        needs_update: false,
    };
    let json = serde_json::to_value(&installation).unwrap();
    assert_eq!(
        format!("{:x}", Sha256::digest(serde_json::to_vec(&json).unwrap())),
        "03af825fd22365bf8214beb4937258c05d0071179322aa5c6852bd020598f0a7"
    );
    assert_eq!(json["display_name"], "Todo list");
    assert_eq!(json["icon"], "data:image/svg+xml;base64,PHN2Zy8+");
    assert_eq!(json["active_release"]["display_name"], "Todo list");
    assert_eq!(json["active_release"]["icon"], json["icon"]);
    assert_eq!(
        serde_json::from_value::<AppInstallationSummary>(json).unwrap(),
        installation
    );
    let bare = serde_json::json!({
        "version": "1.0.0", "publisher_id": "publisher",
        "package_digest": format!("sha256:{:064x}", 1), "schema_version": 1
    });
    let release: AppReleaseSummary = serde_json::from_value(bare.clone()).unwrap();
    assert!(
        release.display_name.is_none()
            && release.icon.is_none()
            && release.window_mode.is_none()
            && release.links.is_empty()
    );
    assert_eq!(serde_json::to_value(&release).unwrap(), bare);
}

#[test]
fn app_summaries_round_trip_signed_window_mode_and_links() {
    let links = vec![chariox_app_package::UiLinkPattern {
        route: "/issues/:id".into(),
        external: Some("https://github.com/*/*/issues/*".into()),
        title: Some("GitHub Issue".into()),
    }];
    let release = AppReleaseSummary {
        version: "1.0.0".into(),
        publisher_id: "publisher".into(),
        package_digest: format!("sha256:{:064x}", 2),
        schema_version: 1,
        display_name: Some("GitHub".into()),
        icon: None,
        window_mode: Some(chariox_app_package::WindowMode::Multiple),
        links: links.clone(),
        has_view: true,
    };
    let installation = AppInstallationSummary {
        channel: chariox_app_runtime::installation::channel::InstallationChannel::Release,
        dev_room_id: None,
        installation_id: "github".into(),
        events: vec![],
        agent_groups: Vec::new(),
        app_id: "com.chariox.github".into(),
        generation: "1".into(),
        active_release: Some(release.clone()),
        display_name: release.display_name.clone(),
        icon: None,
        window_mode: release.window_mode,
        links,
        has_view: true,
        pending_generation: None,
        admission_paused: false,
        data_kept: false,
        needs_update: false,
    };
    let json = serde_json::to_value(&installation).unwrap();
    assert_eq!(json["window_mode"], "multiple");
    assert_eq!(json["active_release"]["window_mode"], "multiple");
    assert_eq!(json["links"][0]["route"], "/issues/:id");
    assert_eq!(
        json["links"][0]["external"],
        "https://github.com/*/*/issues/*"
    );
    assert_eq!(
        serde_json::from_value::<AppInstallationSummary>(json).unwrap(),
        installation
    );
}

#[test]
fn app_summaries_round_trip_headless_has_view_false() {
    let release = AppReleaseSummary {
        version: "1.0.0".into(),
        publisher_id: "publisher".into(),
        package_digest: format!("sha256:{:064x}", 3),
        schema_version: 1,
        display_name: Some("GitHub Events".into()),
        icon: None,
        window_mode: None,
        links: vec![],
        has_view: false,
    };
    let installation = AppInstallationSummary {
        channel: chariox_app_runtime::installation::channel::InstallationChannel::Release,
        dev_room_id: None,
        installation_id: "github-events".into(),
        events: vec![],
        agent_groups: Vec::new(),
        app_id: "com.chariox.github-events".into(),
        generation: "1".into(),
        active_release: Some(release.clone()),
        display_name: release.display_name.clone(),
        icon: None,
        window_mode: None,
        links: vec![],
        has_view: false,
        pending_generation: None,
        admission_paused: false,
        data_kept: false,
        needs_update: false,
    };
    let json = serde_json::to_value(&installation).unwrap();
    assert_eq!(json["has_view"], false);
    assert_eq!(json["active_release"]["has_view"], false);
    assert_eq!(
        serde_json::from_value::<AppInstallationSummary>(json).unwrap(),
        installation
    );
    let outdated = AppInstallationSummary {
        needs_update: true,
        ..installation
    };
    let outdated_json = serde_json::to_value(&outdated).unwrap();
    assert_eq!(outdated_json["needs_update"], true);
    assert_eq!(
        serde_json::from_value::<AppInstallationSummary>(outdated_json).unwrap(),
        outdated
    );
}

#[test]
fn app_external_files_and_folder_grant_shapes_match_protocol_1025() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );

    let open_req = LocalDaemonRequest::OpenAppExternalFiles(OpenAppExternalFilesRequest {
        installation_id: "docs".into(),
        session_id: Some("room-1".into()),
        gesture: AppFileGestureKind::Drop,
        files: vec![AppExternalFileInput {
            name: "notes.md".into(),
            contents_base64: "IyBOb3Rlcw==".into(),
            mime_type: Some("text/markdown".into()),
        }],
    });
    let open_res = LocalDaemonResponse::AppExternalFilesOpened {
        installation_id: "docs".into(),
        operation_id: "file-open-1".into(),
        grant_ids: vec!["grant-1".into()],
    };
    assert_eq!(
        serde_json::to_value(&open_req).unwrap(),
        serde_json::json!({
            "OpenAppExternalFiles": {
                "installation_id": "docs",
                "session_id": "room-1",
                "gesture": "drop",
                "files": [{
                    "name": "notes.md",
                    "contents_base64": "IyBOb3Rlcw==",
                    "mime_type": "text/markdown"
                }]
            }
        })
    );
    assert_eq!(
        serde_json::from_value::<LocalDaemonRequest>(serde_json::to_value(&open_req).unwrap())
            .unwrap(),
        open_req
    );
    assert_eq!(
        serde_json::to_value(&open_res).unwrap(),
        serde_json::json!({
            "AppExternalFilesOpened": {
                "installation_id": "docs",
                "operation_id": "file-open-1",
                "grant_ids": ["grant-1"]
            }
        })
    );
    // Reject unknown fields (e.g. raw host path or forged owner_id).
    assert!(
        serde_json::from_value::<LocalDaemonRequest>(serde_json::json!({
            "OpenAppExternalFiles": {
                "installation_id": "docs",
                "gesture": "open_with",
                "files": [{"name": "a.md", "contents_base64": "", "path": "/etc/passwd"}]
            }
        }))
        .is_err()
    );

    let list_req = LocalDaemonRequest::ListAppFolderGrants(ListAppFolderGrantsRequest {
        installation_id: "docs".into(),
    });
    let grant_req = LocalDaemonRequest::GrantAppFolder(GrantAppFolderRequest {
        installation_id: "docs".into(),
        operation_id: Some("folder-op-1".into()),
        path: "~/Documents/Notes".into(),
        mode: AppFolderAccessMode::ReadWrite,
    });
    let decline_req = LocalDaemonRequest::DeclineAppFolderRequest(DeclineAppFolderRequest {
        installation_id: "docs".into(),
        operation_id: "folder-op-1".into(),
    });
    let revoke_req = LocalDaemonRequest::RevokeAppFolderGrant(RevokeAppFolderGrantRequest {
        installation_id: "docs".into(),
        grant_id: "fg-1".into(),
    });
    for req in [&list_req, &grant_req, &decline_req, &revoke_req] {
        let wire = serde_json::to_value(req).unwrap();
        assert_eq!(
            serde_json::from_value::<LocalDaemonRequest>(wire).unwrap(),
            *req
        );
    }

    let grant_summary = AppFolderGrantSummary {
        grant_id: "fg-1".into(),
        label: "Notes".into(),
        display_path: "Notes".into(),
        access_mode: AppFolderAccessMode::ReadWrite,
        status: AppFolderGrantStatus::Active,
        granted_at_ms: 1_700_000_000_000,
        pinned_identity_valid: true,
    };
    let pending_req = AppFolderGrantRequestSummary {
        operation_id: "folder-op-1".into(),
        reason: "Index markdown notes".into(),
        requested_mode: AppFolderAccessMode::ReadOnly,
        requested_at_ms: 1_700_000_000_001,
    };
    let listed_res = LocalDaemonResponse::AppFolderGrantsListed {
        installation_id: "docs".into(),
        grants: vec![grant_summary.clone()],
        pending_requests: vec![pending_req],
    };
    let granted_res = LocalDaemonResponse::AppFolderGranted {
        installation_id: "docs".into(),
        operation_id: Some("folder-op-1".into()),
        grant: grant_summary,
    };
    let declined_res = LocalDaemonResponse::AppFolderRequestDeclined {
        installation_id: "docs".into(),
        operation_id: "folder-op-1".into(),
    };
    let revoked_res = LocalDaemonResponse::AppFolderGrantRevoked {
        installation_id: "docs".into(),
        grant_id: "fg-1".into(),
    };
    for res in [&listed_res, &granted_res, &declined_res, &revoked_res] {
        let wire = serde_json::to_value(res).unwrap();
        assert_eq!(
            serde_json::from_value::<LocalDaemonResponse>(wire).unwrap(),
            *res
        );
    }
}
