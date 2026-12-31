use super::*;
use crate::local::{
    StoreAppDetail, StoreAppInstallStatus, StoreAppSummary, StoreInstallProgress, StoreInstallStep,
    StorePublisherSummary, StoreRequest, StoreResponse,
};

#[test]
fn store_request_and_response_shapes_roundtrip_and_reject_uninstall() {
    let list_req = LocalDaemonRequest::Store(StoreRequest::List {
        query: Some("todo".into()),
        category: Some("Productivity".into()),
    });
    let json = serde_json::to_value(&list_req).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "Store": {
                "action": "list",
                "query": "todo",
                "category": "Productivity"
            }
        })
    );
    assert_eq!(
        serde_json::from_value::<LocalDaemonRequest>(json).unwrap(),
        list_req
    );

    let install_req = LocalDaemonRequest::Store(StoreRequest::Install {
        app_id: "com.chariox.todo".into(),
        version: Some("2.0.0".into()),
        request_id: "store-req-1".into(),
        session_id: None,
    });
    let install_json = serde_json::to_value(&install_req).unwrap();
    assert_eq!(
        serde_json::from_value::<LocalDaemonRequest>(install_json).unwrap(),
        install_req
    );

    // Uninstall stays strictly outside Store (uses existing UninstallApp).
    let bad_uninstall = serde_json::json!({
        "Store": {
            "action": "uninstall",
            "installation_id": "app_1"
        }
    });
    assert!(serde_json::from_value::<LocalDaemonRequest>(bad_uninstall).is_err());

    let listed = LocalDaemonResponse::Store {
        result: StoreResponse::Listed {
            store_url: "https://store.chariox.com".into(),
            generated_at_ms: 1_800_000_000_000,
            expires_at_ms: 1_802_592_000_000,
            publisher: StorePublisherSummary {
                id: "com.chariox".into(),
                name: "Chariox".into(),
                key_id: "prod-2026".into(),
                verified: true,
            },
            apps: vec![StoreAppSummary {
                app_id: "com.chariox.todo".into(),
                display_name: "Todo".into(),
                summary: "Tasks and checklists".into(),
                category: "Productivity".into(),
                version: "2.0.0".into(),
                publisher: StorePublisherSummary {
                    id: "com.chariox".into(),
                    name: "Chariox".into(),
                    key_id: "prod-2026".into(),
                    verified: true,
                },
                runtime_engine: "node".into(),
                icon_data_url: None,
                status: StoreAppInstallStatus::NotInstalled,
                installation_id: None,
                installed_version: None,
                generation: None,
            }],
        },
    };
    let listed_json = serde_json::to_value(&listed).unwrap();
    assert_eq!(
        serde_json::from_value::<LocalDaemonResponse>(listed_json).unwrap(),
        listed
    );

    let detail = LocalDaemonResponse::Store {
        result: StoreResponse::App {
            store_url: "https://store.chariox.com".into(),
            app: Box::new(StoreAppDetail {
                app_id: "com.chariox.todo".into(),
                display_name: "Todo".into(),
                summary: "Tasks".into(),
                description: "Tasks and reminders".into(),
                category: "Productivity".into(),
                version: "2.0.0".into(),
                publisher: StorePublisherSummary {
                    id: "com.chariox".into(),
                    name: "Chariox".into(),
                    key_id: "prod-2026".into(),
                    verified: true,
                },
                min_kernel_protocol: 1040,
                required_features: vec!["node-v8".into()],
                runtime_engine: "node".into(),
                package_bytes: 12345,
                icon_data_url: None,
                access_summary: vec!["Isolated App data stored on the chosen machine".into()],
                status: StoreAppInstallStatus::Installed,
                installation_id: Some("app_1".into()),
                installed_version: Some("2.0.0".into()),
                generation: Some("1".into()),
            }),
        },
    };
    let detail_json = serde_json::to_value(&detail).unwrap();
    assert_eq!(
        serde_json::from_value::<LocalDaemonResponse>(detail_json).unwrap(),
        detail
    );

    let not_configured = LocalDaemonResponse::Store {
        result: StoreResponse::NotConfigured {
            message: "No Store is set up on this machine.".into(),
        },
    };
    let not_configured_json = serde_json::to_value(&not_configured).unwrap();
    assert_eq!(
        not_configured_json,
        serde_json::json!({
            "Store": {
                "result": {
                    "kind": "not_configured",
                    "message": "No Store is set up on this machine."
                }
            }
        })
    );
    assert_eq!(
        serde_json::from_value::<LocalDaemonResponse>(not_configured_json).unwrap(),
        not_configured
    );
}

#[test]
fn store_install_progress_leaves_an_unknown_size_out() {
    let request = LocalDaemonRequest::Store(StoreRequest::Progress);
    let json = serde_json::json!({ "Store": { "action": "progress" } });
    assert_eq!(serde_json::to_value(&request).unwrap(), json);
    assert_eq!(
        serde_json::from_value::<LocalDaemonRequest>(json).unwrap(),
        request
    );

    let mut install = StoreInstallProgress {
        app_id: "com.chariox.todo".into(),
        version: "2.0.0".into(),
        request_id: "store-req-1".into(),
        step: StoreInstallStep::Downloading,
        received_bytes: 0,
        total_bytes: None,
        failure: None,
        new_rights: Vec::new(),
    };
    assert_eq!(
        serde_json::to_value(&install).unwrap(),
        serde_json::json!({
            "app_id": "com.chariox.todo", "version": "2.0.0", "request_id": "store-req-1",
            "step": "downloading", "received_bytes": 0
        })
    );
    install.step = StoreInstallStep::AwaitingApproval;
    install.received_bytes = 12_345;
    install.total_bytes = Some(12_345);
    let response = LocalDaemonResponse::Store {
        result: StoreResponse::Progress {
            installs: vec![install],
        },
    };
    let json = serde_json::to_value(&response).unwrap();
    assert_eq!(
        json["Store"]["result"],
        serde_json::json!({ "kind": "progress", "installs": [{
            "app_id": "com.chariox.todo", "version": "2.0.0", "request_id": "store-req-1",
            "step": "awaiting_approval", "received_bytes": 12_345, "total_bytes": 12_345
        }] })
    );
    assert_eq!(
        serde_json::from_value::<LocalDaemonResponse>(json).unwrap(),
        response
    );
}
