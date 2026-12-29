// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::BTreeMap;

use super::*;
use crate::config::PersistedCloudRelayProfile;
use crate::local::{
    GetPromptSettingRequest, ListPromptSettingsRequest, PromptSettingVersion,
    ResetAllPromptSettingsRequest, ResetPromptSettingRequest, UpdatePromptSettingRequest,
};
use crate::runtime::command::{KernelCaller, KernelCallerKind, KernelCommand, KernelCommandSource};
use crate::test_support::TestTempDir;

async fn dispatch_relay(
    router: &CommandRouter,
    user_id: Option<&str>,
    realm_id: Option<&str>,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let mut caller = KernelCaller::for_source(&KernelCommandSource::RelayClient);
    caller.caller_kind = KernelCallerKind::RemoteClient;
    caller.user_id = user_id.map(str::to_owned);
    caller.realm_id = realm_id.map(str::to_owned);
    let command = KernelCommand::from_local_request_with_caller(
        "prompt-settings-owner-test",
        KernelCommandSource::RelayClient,
        caller,
        None,
        None,
        &request,
    );
    router.dispatch(command, request).await
}

#[tokio::test]
async fn row_2421_relay_owner_can_update_reset_and_reset_all_prompt_settings_while_collaborator_is_refused(
) {
    let _env_guard = crate::env_lock::lock();
    let temp = TestTempDir::new("row-2421-prompt-settings-owner");
    std::env::set_var("CHARIOX_HOME", temp.path());
    std::env::remove_var("CHARIOX_PROMPT_SETTINGS_ADMIN_USER_IDS");

    // 1. Self-host / paired gateway kernel: owner ("local") succeeds, collaborator is refused.
    let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let router = CommandRouter::with_interactive_capacity_from_app(Arc::new(Mutex::new(app)), 4);

    let LocalDaemonResponse::PromptSettingsListed { settings } = dispatch_relay(
        &router,
        Some("local"),
        None,
        LocalDaemonRequest::ListPromptSettings(ListPromptSettingsRequest),
    )
    .await
    .unwrap() else {
        panic!("expected PromptSettingsListed");
    };
    let editable = settings.iter().find(|s| s.editable).unwrap().clone();

    let LocalDaemonResponse::PromptSetting { setting: current } = dispatch_relay(
        &router,
        Some("local"),
        None,
        LocalDaemonRequest::GetPromptSetting(GetPromptSettingRequest {
            id: editable.id.clone(),
        }),
    )
    .await
    .unwrap() else {
        panic!("expected PromptSetting");
    };

    let marker = "<!-- row-2421-router-test -->";
    let updated_markdown = format!("{}\n\n{marker}\n", current.current.trim_end());
    let LocalDaemonResponse::PromptSetting { setting: updated } = dispatch_relay(
        &router,
        Some("local"),
        None,
        LocalDaemonRequest::UpdatePromptSetting(UpdatePromptSettingRequest {
            id: editable.id.clone(),
            markdown: updated_markdown.clone(),
            expected_revision: current.revision,
            expected_sha256: current.current_sha256.clone(),
        }),
    )
    .await
    .unwrap() else {
        panic!("expected PromptSetting after update");
    };
    assert!(updated.current.contains(marker));
    assert!(updated.revision > current.revision);

    let collaborator_request =
        LocalDaemonRequest::UpdatePromptSetting(UpdatePromptSettingRequest {
            id: editable.id.clone(),
            markdown: updated_markdown,
            expected_revision: updated.revision,
            expected_sha256: updated.current_sha256.clone(),
        });
    let mut collaborator_caller = KernelCaller::for_source(&KernelCommandSource::RelayClient);
    collaborator_caller.caller_kind = KernelCallerKind::RemoteClient;
    collaborator_caller.user_id = Some("collaborator".into());
    let collaborator_command = KernelCommand::from_local_request_with_caller(
        "prompt-settings-collaborator-gate",
        KernelCommandSource::RelayClient,
        collaborator_caller,
        None,
        None,
        &collaborator_request,
    );
    let gate_err = router
        .authorize_relay_collaborator_request(&collaborator_command, &collaborator_request)
        .unwrap_err();
    assert!(
        matches!(gate_err, DaemonError::OwnershipAccessDenied { .. }),
        "expected OwnershipAccessDenied at collaborator gate, got {gate_err:?}"
    );
    let collaborator_err = router
        .dispatch(collaborator_command, collaborator_request)
        .await
        .unwrap_err();
    assert!(
        matches!(
            collaborator_err,
            DaemonError::LocalTransport {
                operation: "prompt settings authorization",
                ..
            }
        ),
        "expected prompt settings authorization refusal for collaborator, got {collaborator_err:?}"
    );

    let LocalDaemonResponse::PromptSetting { setting: reset_one } = dispatch_relay(
        &router,
        Some("local"),
        None,
        LocalDaemonRequest::ResetPromptSetting(ResetPromptSettingRequest {
            id: editable.id.clone(),
            expected_revision: updated.revision,
            expected_sha256: updated.current_sha256.clone(),
        }),
    )
    .await
    .unwrap() else {
        panic!("expected PromptSetting after reset");
    };
    assert!(!reset_one.current.contains(marker));

    let LocalDaemonResponse::PromptSettingsListed {
        settings: current_all,
    } = dispatch_relay(
        &router,
        Some("local"),
        None,
        LocalDaemonRequest::ListPromptSettings(ListPromptSettingsRequest),
    )
    .await
    .unwrap()
    else {
        panic!("expected PromptSettingsListed");
    };
    let expected: BTreeMap<String, PromptSettingVersion> = current_all
        .into_iter()
        .map(|s| {
            (
                s.id,
                PromptSettingVersion {
                    revision: s.revision,
                    sha256: s.current_sha256,
                },
            )
        })
        .collect();
    let LocalDaemonResponse::PromptSettingsReset {
        settings: reset_all,
    } = dispatch_relay(
        &router,
        Some("local"),
        None,
        LocalDaemonRequest::ResetAllPromptSettings(ResetAllPromptSettingsRequest { expected }),
    )
    .await
    .unwrap()
    else {
        panic!("expected PromptSettingsReset");
    };
    assert!(!reset_all.is_empty());

    // 2. Cloud-connected kernel: matching Cloud owner+realm succeeds; wrong realm & collaborator refused.
    let mut cloud_config = DaemonConfig::for_tests();
    cloud_config.relay_url = Some("wss://cloud-relay.example".into());
    cloud_config.relay_token = Some("test-cloud-relay-token".into());
    cloud_config.cloud_relay = Some(PersistedCloudRelayProfile {
        relay_url: "wss://cloud-relay.example".into(),
        user_id: "cloud-owner".into(),
        realm_id: "cloud-realm".into(),
        ..Default::default()
    });
    let cloud_app = DaemonApp::bootstrap(cloud_config).unwrap();
    let cloud_router =
        CommandRouter::with_interactive_capacity_from_app(Arc::new(Mutex::new(cloud_app)), 4);

    let LocalDaemonResponse::PromptSetting { setting: cloud_cur } = dispatch_relay(
        &cloud_router,
        Some("cloud-owner"),
        Some("cloud-realm"),
        LocalDaemonRequest::GetPromptSetting(GetPromptSettingRequest {
            id: editable.id.clone(),
        }),
    )
    .await
    .unwrap() else {
        panic!("expected PromptSetting on Cloud router");
    };

    let wrong_realm_request = LocalDaemonRequest::UpdatePromptSetting(UpdatePromptSettingRequest {
        id: editable.id.clone(),
        markdown: format!("{}\n\n{marker}\n", cloud_cur.current.trim_end()),
        expected_revision: cloud_cur.revision,
        expected_sha256: cloud_cur.current_sha256.clone(),
    });
    let mut wrong_realm_caller = KernelCaller::for_source(&KernelCommandSource::RelayClient);
    wrong_realm_caller.caller_kind = KernelCallerKind::RemoteClient;
    wrong_realm_caller.user_id = Some("cloud-owner".into());
    wrong_realm_caller.realm_id = Some("other-realm".into());
    let wrong_realm_command = KernelCommand::from_local_request_with_caller(
        "prompt-settings-wrong-realm-gate",
        KernelCommandSource::RelayClient,
        wrong_realm_caller,
        None,
        None,
        &wrong_realm_request,
    );
    let cloud_gate_err = cloud_router
        .authorize_relay_collaborator_request(&wrong_realm_command, &wrong_realm_request)
        .unwrap_err();
    assert!(
        matches!(cloud_gate_err, DaemonError::OwnershipAccessDenied { .. }),
        "expected OwnershipAccessDenied at collaborator gate for wrong realm, got {cloud_gate_err:?}"
    );
    let wrong_realm_err = cloud_router
        .dispatch(wrong_realm_command, wrong_realm_request)
        .await
        .unwrap_err();
    assert!(
        matches!(
            wrong_realm_err,
            DaemonError::LocalTransport {
                operation: "prompt settings authorization",
                ..
            }
        ),
        "expected prompt settings authorization refusal for wrong realm, got {wrong_realm_err:?}"
    );

    let LocalDaemonResponse::PromptSetting {
        setting: cloud_updated,
    } = dispatch_relay(
        &cloud_router,
        Some("cloud-owner"),
        Some("cloud-realm"),
        LocalDaemonRequest::UpdatePromptSetting(UpdatePromptSettingRequest {
            id: editable.id.clone(),
            markdown: format!("{}\n\n{marker}\n", cloud_cur.current.trim_end()),
            expected_revision: cloud_cur.revision,
            expected_sha256: cloud_cur.current_sha256.clone(),
        }),
    )
    .await
    .unwrap()
    else {
        panic!("expected PromptSetting after Cloud owner update");
    };
    assert!(cloud_updated.current.contains(marker));
}
