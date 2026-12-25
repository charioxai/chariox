// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Machine-local owner UI continuity state (`ReadLocalUiState` / `SaveLocalUiState`) through the
//! router: owner authorization, revision CAS, single-kernel draft scoping, privacy, and re-pair
//! isolation (row 1439).

use std::sync::Arc;

use tokio::sync::Mutex;

use crate::local::{
    LocalDaemonRequest, LocalDaemonResponse, LocalUiDesk, LocalUiPromptAttachment,
    LocalUiPromptDraft, LocalUiStatePayload, ReadLocalUiStateRequest, SaveLocalUiStateRequest,
};
use crate::runtime::command::{KernelCallerKind, KernelCommand, KernelCommandSource};
use crate::runtime::router::local_ui_state::{LOCAL_UI_STATE_CONFLICT, LOCAL_UI_STATE_INVALID};
use crate::runtime::router::person_doc::NOT_OWNER;
use crate::runtime::router::CommandRouter;
use crate::{DaemonApp, DaemonConfig, DaemonError};

fn router(config: DaemonConfig) -> CommandRouter {
    let app = DaemonApp::bootstrap(config).unwrap();
    CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1)
}

fn code(error: &DaemonError) -> String {
    crate::transport::kernel_protocol::map_kernel_error(error).code
}

fn sample_state(daemon_id: &str, text: &str) -> LocalUiStatePayload {
    LocalUiStatePayload {
        desks: vec![
            LocalUiDesk {
                id: "desk-1".into(),
                name: None,
            },
            LocalUiDesk {
                id: "desk-2".into(),
                name: Some("Desk 2".into()),
            },
        ],
        active_desk_id: "desk-2".into(),
        drafts: vec![LocalUiPromptDraft {
            draft_id: serde_json::json!([daemon_id, "room-1", "agent", "assistant-1"]).to_string(),
            text: text.into(),
            attachments: Vec::new(),
        }],
    }
}

async fn read_as(
    router: &CommandRouter,
    user: Option<&str>,
    source: KernelCommandSource,
    caller_kind: KernelCallerKind,
) -> Result<LocalDaemonResponse, DaemonError> {
    let request = LocalDaemonRequest::ReadLocalUiState(ReadLocalUiStateRequest {});
    let mut command =
        KernelCommand::from_local_request("local-ui-state-read", None, None, &request);
    command.source = source;
    command.caller.caller_kind = caller_kind;
    command.caller.user_id = user.map(str::to_owned);
    router.dispatch(command, request).await
}

async fn save_as(
    router: &CommandRouter,
    user: Option<&str>,
    source: KernelCommandSource,
    caller_kind: KernelCallerKind,
    expected_revision: u64,
    state: LocalUiStatePayload,
) -> Result<LocalDaemonResponse, DaemonError> {
    let request = LocalDaemonRequest::SaveLocalUiState(SaveLocalUiStateRequest {
        expected_revision,
        state,
    });
    let mut command =
        KernelCommand::from_local_request("local-ui-state-save", None, None, &request);
    command.source = source;
    command.caller.caller_kind = caller_kind;
    command.caller.user_id = user.map(str::to_owned);
    router.dispatch(command, request).await
}

#[tokio::test]
async fn owner_round_trip_revision_cas_and_clear_semantics() {
    let config = DaemonConfig::for_tests();
    let daemon_id = config.daemon_id.clone();
    let router = router(config);

    // Empty kernel starts at revision 0 with no state.
    let initial = read_as(
        &router,
        None,
        KernelCommandSource::LocalIpc,
        KernelCallerKind::LocalClient,
    )
    .await
    .unwrap();
    assert_eq!(
        initial,
        LocalDaemonResponse::LocalUiStateSnapshot {
            revision: 0,
            state: None,
        }
    );

    // Owner saves Desk 2 and an unsent draft.
    let first = sample_state(&daemon_id, "unfinished synthetic note");
    let saved = save_as(
        &router,
        None,
        KernelCommandSource::LocalIpc,
        KernelCallerKind::LocalClient,
        0,
        first.clone(),
    )
    .await
    .unwrap();
    assert_eq!(
        saved,
        LocalDaemonResponse::LocalUiStateSaved { revision: 1 }
    );

    // Repeatable reads (e.g. Mode A loopback reload) return the exact Desk 2 and draft.
    for _ in 0..2 {
        let snap = read_as(
            &router,
            None,
            KernelCommandSource::LocalIpc,
            KernelCallerKind::LocalClient,
        )
        .await
        .unwrap();
        assert_eq!(
            snap,
            LocalDaemonResponse::LocalUiStateSnapshot {
                revision: 1,
                state: Some(first.clone()),
            }
        );
    }

    // Newer edit clears the draft (revision 1 -> 2).
    let cleared = LocalUiStatePayload {
        desks: first.desks.clone(),
        active_desk_id: "desk-2".into(),
        drafts: Vec::new(),
    };
    let saved2 = save_as(
        &router,
        None,
        KernelCommandSource::LocalIpc,
        KernelCallerKind::LocalClient,
        1,
        cleared.clone(),
    )
    .await
    .unwrap();
    assert_eq!(
        saved2,
        LocalDaemonResponse::LocalUiStateSaved { revision: 2 }
    );

    // Stale writer with expected_revision 1 cannot resurrect the cleared draft.
    let conflict = save_as(
        &router,
        None,
        KernelCommandSource::LocalIpc,
        KernelCallerKind::LocalClient,
        1,
        first,
    )
    .await
    .unwrap_err();
    assert_eq!(code(&conflict), LOCAL_UI_STATE_CONFLICT);

    let after = read_as(
        &router,
        None,
        KernelCommandSource::LocalIpc,
        KernelCallerKind::LocalClient,
    )
    .await
    .unwrap();
    assert_eq!(
        after,
        LocalDaemonResponse::LocalUiStateSnapshot {
            revision: 2,
            state: Some(cleared),
        }
    );
}

#[tokio::test]
async fn non_owner_collaborator_and_agent_callers_are_refused() {
    let config = DaemonConfig::for_tests();
    let daemon_id = config.daemon_id.clone();
    let router = router(config);
    let state = sample_state(&daemon_id, "private owner draft");
    save_as(
        &router,
        None,
        KernelCommandSource::LocalIpc,
        KernelCallerKind::LocalClient,
        0,
        state.clone(),
    )
    .await
    .unwrap();

    // Non-owner user on relay is refused both read and write.
    let err_read = read_as(
        &router,
        Some("someone-else"),
        KernelCommandSource::RelayClient,
        KernelCallerKind::RemoteClient,
    )
    .await
    .unwrap_err();
    assert_eq!(code(&err_read), NOT_OWNER);

    let err_save = save_as(
        &router,
        Some("someone-else"),
        KernelCommandSource::RelayClient,
        KernelCallerKind::RemoteClient,
        1,
        state.clone(),
    )
    .await
    .unwrap_err();
    assert_eq!(code(&err_save), NOT_OWNER);

    // Agent caller is refused even when acting under owner user id.
    let err_agent = read_as(
        &router,
        None,
        KernelCommandSource::DaemonBackground,
        KernelCallerKind::Metaagent,
    )
    .await
    .unwrap_err();
    assert_eq!(code(&err_agent), NOT_OWNER);
}

#[tokio::test]
async fn cross_machine_draft_targets_and_invalid_desks_are_refused() {
    let config = DaemonConfig::for_tests();
    let daemon_id = config.daemon_id.clone();
    let router = router(config);

    // Draft targeting another machine is refused.
    let foreign_draft = LocalUiStatePayload {
        desks: vec![LocalUiDesk {
            id: "desk-1".into(),
            name: None,
        }],
        active_desk_id: "desk-1".into(),
        drafts: vec![LocalUiPromptDraft {
            draft_id: serde_json::json!(["other-kernel", "room-1", "agent", "a1"]).to_string(),
            text: "wrong machine".into(),
            attachments: Vec::new(),
        }],
    };
    let err = save_as(
        &router,
        None,
        KernelCommandSource::LocalIpc,
        KernelCallerKind::LocalClient,
        0,
        foreign_draft,
    )
    .await
    .unwrap_err();
    assert_eq!(code(&err), LOCAL_UI_STATE_INVALID);

    // Active desk missing from desks list is refused.
    let bad_desk = LocalUiStatePayload {
        desks: vec![LocalUiDesk {
            id: "desk-1".into(),
            name: None,
        }],
        active_desk_id: "desk-9".into(),
        drafts: Vec::new(),
    };
    let err = save_as(
        &router,
        None,
        KernelCommandSource::LocalIpc,
        KernelCallerKind::LocalClient,
        0,
        bad_desk,
    )
    .await
    .unwrap_err();
    assert_eq!(code(&err), LOCAL_UI_STATE_INVALID);

    // Assistant drafts (named and initial) scoped to this daemon_id are accepted, and Debug redacts draft text.
    let assistant_draft = SaveLocalUiStateRequest {
        expected_revision: 0,
        state: LocalUiStatePayload {
            desks: vec![LocalUiDesk {
                id: "desk-1".into(),
                name: None,
            }],
            active_desk_id: "desk-1".into(),
            drafts: vec![
                LocalUiPromptDraft {
                    draft_id: serde_json::json!(["assistant", format!("{daemon_id}/asst-1")])
                        .to_string(),
                    text: "SECRET_DRAFT_SHOULD_NOT_APPEAR_IN_DEBUG".into(),
                    attachments: vec![LocalUiPromptAttachment {
                        url: "data:text/plain;base64,SGVsbG8=".into(),
                        mime: "text/plain".into(),
                        filename: Some("note.txt".into()),
                        contents_base64: Some("SGVsbG8=".into()),
                    }],
                },
                LocalUiPromptDraft {
                    draft_id: serde_json::json!(["assistant", "initial"]).to_string(),
                    text: "initial home screen draft".into(),
                    attachments: Vec::new(),
                },
            ],
        },
    };
    let debug = format!("{assistant_draft:?}");
    assert!(
        !debug.contains("SECRET_DRAFT_SHOULD_NOT_APPEAR_IN_DEBUG") && !debug.contains("SGVsbG8="),
        "Debug formatting must never leak draft text or attachment bytes: {debug}"
    );
    let ok = save_as(
        &router,
        None,
        KernelCommandSource::LocalIpc,
        KernelCallerKind::LocalClient,
        0,
        assistant_draft.state,
    )
    .await
    .unwrap();
    assert_eq!(ok, LocalDaemonResponse::LocalUiStateSaved { revision: 1 });
}

fn signed_in(daemon_id: &str, user: &str) -> crate::config::PersistedCloudRelayProfile {
    crate::config::PersistedCloudRelayProfile {
        api_url: "https://cloud.example.test".into(),
        email: format!("{user}@example.test"),
        account_id: format!("acct-{user}"),
        user_id: user.into(),
        account_slug: format!("acct-{user}"),
        realm_id: format!("realm-{user}"),
        relay_url: "wss://relay.example.test".into(),
        issuer_id: "issuer-b".into(),
        client_id: None,
        client_alias: None,
        machine_id: None,
        machine_credential: None,
        kernel_id: Some(daemon_id.to_owned()),
        kernel_credential: None,
        kernel_unlinked: false,
        kernel_removal_pending: false,
        kernel_public_key_thumbprint: None,
        cloud_session_token: None,
        cloud_session_expires_at_ms: None,
        token_expires_at_ms: None,
        direct_lease_public_key: None,
    }
}

/// Row 1902: signing in while the kernel uses its own relay, connecting to the Cloud relay
/// afterwards and signing out are all still the same person, with the same Desks.
#[tokio::test]
async fn desks_stay_through_sign_in_on_an_own_relay_connect_and_sign_out() {
    let mut config = DaemonConfig::for_tests();
    let daemon_id = config.daemon_id.clone();
    let user = "first-owner-user";
    let mut state = sample_state(&daemon_id, "before the sign-in");
    let own_relay = Some("wss://own-relay.example.test".to_owned());
    config.relay_url.clone_from(&own_relay);
    config.relay_token = Some("own-relay-token".into());
    save_as(
        &router(config.clone()),
        None,
        KernelCommandSource::LocalIpc,
        KernelCallerKind::LocalClient,
        0,
        state.clone(),
    )
    .await
    .unwrap();
    let profile = signed_in(&daemon_id, user);
    let steps = [
        ("signed in", Some(profile.clone()), own_relay, None),
        (
            "connected",
            Some(profile.clone()),
            Some(profile.relay_url.clone()),
            None,
        ),
        ("signed out", None, None, Some(user.to_owned())),
        ("signed in again", Some(profile), None, None),
    ];
    for (index, (step, profile, relay_url, signed_out)) in steps.into_iter().enumerate() {
        config.cloud_relay = profile;
        config.relay_token = relay_url.as_ref().map(|_| "relay-token".to_owned());
        config.relay_url = relay_url;
        config.signed_out_owner_user_id = signed_out;
        let router = router(config.clone());
        let revision = index as u64 + 1;
        let found = read_as(
            &router,
            Some(user),
            KernelCommandSource::LocalIpc,
            KernelCallerKind::LocalClient,
        )
        .await
        .unwrap();
        assert_eq!(
            found,
            LocalDaemonResponse::LocalUiStateSnapshot {
                revision,
                state: Some(state),
            },
            "{step}"
        );
        state = sample_state(&daemon_id, step);
        save_as(
            &router,
            Some(user),
            KernelCommandSource::LocalIpc,
            KernelCallerKind::LocalClient,
            revision,
            state.clone(),
        )
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn owner_scope_isolates_state_across_restart_and_owner_change() {
    let mut config = DaemonConfig::for_tests();
    let daemon_id = config.daemon_id.clone();
    let state = sample_state(&daemon_id, "survives kernel restart");
    {
        let router = router(config.clone());
        save_as(
            &router,
            None,
            KernelCommandSource::LocalIpc,
            KernelCallerKind::LocalClient,
            0,
            state.clone(),
        )
        .await
        .unwrap();
    }
    // Reopen same store with same owner -> Desk 2 + draft survive restart.
    {
        let reopened = router(config.clone());
        let snap = read_as(
            &reopened,
            None,
            KernelCommandSource::LocalIpc,
            KernelCallerKind::LocalClient,
        )
        .await
        .unwrap();
        assert_eq!(
            snap,
            LocalDaemonResponse::LocalUiStateSnapshot {
                revision: 1,
                state: Some(state.clone()),
            }
        );
    }
    // Row 1902: the first sign-in is the same person -> their Desk 2 + draft stay theirs.
    config.cloud_relay = Some(signed_in(&daemon_id, "first-owner-user"));
    {
        let first_owner_router = router(config.clone());
        let snap = read_as(
            &first_owner_router,
            Some("first-owner-user"),
            KernelCommandSource::LocalIpc,
            KernelCallerKind::LocalClient,
        )
        .await
        .unwrap();
        assert_eq!(
            snap,
            LocalDaemonResponse::LocalUiStateSnapshot {
                revision: 1,
                state: Some(state.clone()),
            }
        );
    }
    // Re-pair to a different owner -> new owner never sees previous owner's Desk/drafts.
    config.cloud_relay = Some(signed_in(&daemon_id, "new-owner-user"));
    let new_owner_router = router(config.clone());
    let snap = read_as(
        &new_owner_router,
        Some("new-owner-user"),
        KernelCommandSource::LocalIpc,
        KernelCallerKind::LocalClient,
    )
    .await
    .unwrap();
    assert_eq!(
        snap,
        LocalDaemonResponse::LocalUiStateSnapshot {
            revision: 0,
            state: None,
        }
    );
    // Row 1900: what the new owner saves takes nothing from the first one, who still finds it.
    let theirs = sample_state(&daemon_id, "typed by the new owner");
    save_as(
        &new_owner_router,
        Some("new-owner-user"),
        KernelCommandSource::LocalIpc,
        KernelCallerKind::LocalClient,
        0,
        theirs.clone(),
    )
    .await
    .unwrap();
    // One kernel at a time owns the stored state.
    drop(new_owner_router);
    for (user, state) in [("first-owner-user", state), ("new-owner-user", theirs)] {
        config.cloud_relay = Some(signed_in(&daemon_id, user));
        let found = read_as(
            &router(config.clone()),
            Some(user),
            KernelCommandSource::LocalIpc,
            KernelCallerKind::LocalClient,
        )
        .await
        .unwrap();
        assert_eq!(
            found,
            LocalDaemonResponse::LocalUiStateSnapshot {
                revision: 1,
                state: Some(state),
            },
            "{user}"
        );
    }
}
