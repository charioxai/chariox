// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MP-08/MP-10/MP-11: A4's coordinator allocation, strict read-only shape.
use crate::local::*;
use chariox_app_runtime::view_catalog::{ViewCatalog, ViewWarning};
use serde_json::json;
use sha2::{Digest, Sha256};

#[test]
fn app_view_inspection_snapshot() {
    let request = LocalDaemonRequest::InspectAppView(InspectAppViewRequest {
        session_id: "room".into(),
        target_id: None,
    });
    let explicit = LocalDaemonRequest::InspectAppView(InspectAppViewRequest {
        session_id: "room".into(),
        target_id: Some("tab-2".into()),
    });
    for request in [&request, &explicit] {
        assert_eq!(
            *request,
            serde_json::from_value::<LocalDaemonRequest>(serde_json::to_value(request).unwrap())
                .unwrap()
        );
    }
    for extra in [
        "owner_id",
        "installation_id",
        "generation",
        "actions",
        "source",
    ] {
        let mut value = serde_json::to_value(&request).unwrap();
        value["InspectAppView"][extra] = json!("untrusted");
        assert!(serde_json::from_value::<LocalDaemonRequest>(value).is_err());
    }
    let response = LocalDaemonResponse::AppViewInspected {
        installation_id: "dev".into(),
        target_id: "tab-2".into(),
        generation: "9007199254740993".into(),
        development: true,
        catalog_json: serde_json::to_string(&ViewCatalog {
            actions: vec![],
            groups: vec![],
            registrations: vec![],
            state: json!({"ok":true,"value":{"count":1}}),
            warnings: vec![ViewWarning {
                code: "undeclared_control".into(),
                message: "Visible control 'button#missing' has no matching declared action".into(),
            }],
        })
        .unwrap(),
    };
    let snapshot = json!({"local_protocol":LOCAL_DAEMON_PROTOCOL_VERSION,"peer_protocol":crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,"requests":[request,explicit],"response":response});
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("app-view-inspection-933.json")).unwrap();
    assert_eq!(snapshot, expected);
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
        ),
        "830adeaf199f0ab31c41b89d4e37819e356fd46a9fded5ca6f337996b35e9396"
    );
}
