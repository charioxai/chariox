// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2502 (#1445): single-place authorization for all slice requests before slice resolution.
use super::*;
use crate::local::api::GetRoomEnvironmentSliceRequest;
use crate::local::{
    BindRoomEnvironmentSliceRequest, CreateSliceBackupRequest, CreateSliceRequest,
    GetSliceDisplayEndpointRequest, GetSliceLogsRequest, ImportSliceProviderAuthRequest,
    KernelConnectionClass, ListSliceAuditRequest, ListSlicesRequest,
    RemoveSliceProviderAuthRequest, RestoreSliceBackupRequest, SliceCreateBase, SliceRefRequest,
    SliceStateResetRequest, SliceStateSaveMode, SliceStateSaveRequest, SliceStateSaveScope,
    SliceStateStatusRequest, StartSliceProviderLoginRequest,
};

fn run_large_stack<F: std::future::Future<Output = ()> + 'static>(f: fn() -> F) {
    crate::test_support::isolated_env_test!();
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
                .enable_all()
                .build()
                .unwrap()
                .block_on(f())
        })
        .unwrap()
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

fn kernel_slice_requests(slice_ref: &str) -> Vec<(&'static str, LocalDaemonRequest)> {
    vec![
        (
            "ListSlices",
            LocalDaemonRequest::ListSlices(ListSlicesRequest),
        ),
        (
            "CreateSlice",
            LocalDaemonRequest::CreateSlice(CreateSliceRequest {
                source_slice_ref: None,
                name: format!("created-{slice_ref}"),
                backend: crate::slice::SliceBackendKind::LocalDocker,
                os: "linux".to_string(),
                display_mode: crate::slice::SliceDisplayMode::Headless,
                display_backend: Default::default(),
                workspace_id: None,
                worktree_id: None,
                workspace_mount: None,
                development: None,
                worker_kernel_ref: None,
                display_url: None,
                provider_auth: Vec::new(),
                from_saved_state: None,
                base: Some(SliceCreateBase::Clean),
            }),
        ),
        (
            "GetSlice",
            LocalDaemonRequest::GetSlice(SliceRefRequest {
                slice_ref: slice_ref.to_string(),
                interactive: false,
            }),
        ),
        (
            "StartSlice",
            LocalDaemonRequest::StartSlice(SliceRefRequest {
                slice_ref: slice_ref.to_string(),
                interactive: false,
            }),
        ),
        (
            "StopSlice",
            LocalDaemonRequest::StopSlice(SliceRefRequest {
                slice_ref: slice_ref.to_string(),
                interactive: false,
            }),
        ),
        (
            "DeleteSlice",
            LocalDaemonRequest::DeleteSlice(SliceRefRequest {
                slice_ref: slice_ref.to_string(),
                interactive: false,
            }),
        ),
        (
            "ImportSliceProviderAuth",
            LocalDaemonRequest::ImportSliceProviderAuth(ImportSliceProviderAuthRequest {
                slice_ref: slice_ref.to_string(),
                provider: "codex".to_string(),
                account_profile: "default".to_string(),
            }),
        ),
        (
            "RemoveSliceProviderAuth",
            LocalDaemonRequest::RemoveSliceProviderAuth(RemoveSliceProviderAuthRequest {
                slice_ref: slice_ref.to_string(),
                provider: "codex".to_string(),
                account_profile: "default".to_string(),
            }),
        ),
        (
            "StartSliceProviderLogin",
            LocalDaemonRequest::StartSliceProviderLogin(StartSliceProviderLoginRequest {
                slice_ref: slice_ref.to_string(),
                provider: "codex".to_string(),
                account_profile: "default".to_string(),
            }),
        ),
        (
            "GetSliceDisplayEndpoint",
            LocalDaemonRequest::GetSliceDisplayEndpoint(GetSliceDisplayEndpointRequest {
                slice_ref: slice_ref.to_string(),
                session_id: None,
                attachment_id: None,
                viewer_public_key: None,
                shared_display: None,
            }),
        ),
        (
            "GetSliceLogs",
            LocalDaemonRequest::GetSliceLogs(GetSliceLogsRequest {
                slice_ref: slice_ref.to_string(),
                tail_lines: Some(10),
            }),
        ),
        (
            "ListSliceAudit",
            LocalDaemonRequest::ListSliceAudit(ListSliceAuditRequest {
                slice_ref: slice_ref.to_string(),
                limit: Some(10),
            }),
        ),
        (
            "SaveSliceState",
            LocalDaemonRequest::SaveSliceState(SliceStateSaveRequest {
                slice_ref: slice_ref.to_string(),
                scope: Some(SliceStateSaveScope::ThisSlice),
                mode: Some(SliceStateSaveMode::RestartAgents),
            }),
        ),
        (
            "GetSliceStateStatus",
            LocalDaemonRequest::GetSliceStateStatus(SliceStateStatusRequest {
                slice_ref: slice_ref.to_string(),
            }),
        ),
        (
            "ResetSliceState",
            LocalDaemonRequest::ResetSliceState(SliceStateResetRequest {
                slice_ref: slice_ref.to_string(),
            }),
        ),
        (
            "CreateSliceBackup",
            LocalDaemonRequest::CreateSliceBackup(CreateSliceBackupRequest {
                slice_ref: slice_ref.to_string(),
                name: Some("backup-1".to_string()),
            }),
        ),
        (
            "RestoreSliceBackup",
            LocalDaemonRequest::RestoreSliceBackup(RestoreSliceBackupRequest {
                slice_ref: slice_ref.to_string(),
                backup_ref: "backup-1".to_string(),
            }),
        ),
    ]
}

fn command_for(
    source: KernelCommandSource,
    caller: KernelCaller,
    request: &LocalDaemonRequest,
) -> KernelCommand {
    KernelCommand::from_local_request_with_caller(
        format!("slice-auth-{}", rand::random::<u64>()),
        source,
        caller,
        None,
        None,
        request,
    )
}

#[test]
fn all_slice_requests_refuse_non_owners_before_slice_resolution_without_existence_oracle() {
    run_large_stack(all_slice_requests_refuse_non_owners_inner);
}

async fn all_slice_requests_refuse_non_owners_inner() {
    let home = crate::test_support::TestWorktree::new("slice-auth-gate");
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = home.path().join("config.toml");
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        user_id: "owner-user".into(),
        realm_id: "owner-realm".into(),
        ..Default::default()
    });
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);

    // Create a real slice and bind it to a Room with an invited guest collaborator.
    let create = LocalDaemonRequest::CreateSlice(CreateSliceRequest {
        source_slice_ref: None,
        name: "secret-slice".to_string(),
        backend: crate::slice::SliceBackendKind::LocalDocker,
        os: "linux".to_string(),
        display_mode: crate::slice::SliceDisplayMode::Headed,
        display_backend: Default::default(),
        workspace_id: None,
        worktree_id: None,
        workspace_mount: None,
        development: None,
        worker_kernel_ref: None,
        display_url: None,
        provider_auth: Vec::new(),
        from_saved_state: None,
        base: Some(SliceCreateBase::Clean),
    });
    let mut owner_cmd = KernelCommand::from_local_request("create-secret", None, None, &create);
    owner_cmd.caller = router
        .local_terminal_caller(KernelCommandSource::LocalIpc, "owner-terminal")
        .await;
    router
        .dispatch(owner_cmd, create)
        .await
        .expect("owner creates secret-slice");

    let (
        room_id,
        guest_owned_id,
        guest_owned_run,
        works_for_guest_id,
        works_for_guest_run,
        guest_turn_id,
        guest_turn_run,
    ) = {
        let mut guard = app.lock().await;
        let (session, owner_agent) = crate::app::KernelSessionService::new(&mut guard)
            .create_session(home.session_request().with_owner_user_id("owner-user"))
            .unwrap();
        let room_id = session.id().to_string();
        let (_, invite) = guard
            .sessions_mut()
            .create_session_invite(
                &room_id,
                "invite-guest".to_string(),
                "owner-user".to_string(),
                None,
                Some(1),
                crate::session::CollaborationLevel::Full,
            )
            .unwrap();
        let (joined_session, _) = guard
            .sessions_mut()
            .join_session_invite(&room_id, invite.invite_id(), "guest-user".to_string(), 1)
            .unwrap();
        guard
            .session_state_projection_store()
            .update(joined_session);

        let mut guest_owned_req =
            crate::agent::CreateAgentRequest::new(room_id.clone(), "dev-stub")
                .with_owner_user_id("guest-user");
        guest_owned_req.works_for_a_guest = true;
        let guest_owned = guard.spawn_agent(guest_owned_req).unwrap();
        let guest_owned_run = launch_test_provider(
            &mut guard,
            &room_id,
            guest_owned.id(),
            "dev-stub",
            "dev-stub",
            "model",
        )
        .id()
        .to_string();

        let mut works_for_guest_req =
            crate::agent::CreateAgentRequest::new(room_id.clone(), "dev-stub")
                .with_owner_user_id("owner-user");
        works_for_guest_req.works_for_a_guest = true;
        let works_for_guest = guard.spawn_agent(works_for_guest_req).unwrap();
        let works_for_guest_run = launch_test_provider(
            &mut guard,
            &room_id,
            works_for_guest.id(),
            "dev-stub",
            "dev-stub",
            "model",
        )
        .id()
        .to_string();

        let guest_turn_run = launch_test_provider(
            &mut guard,
            &room_id,
            owner_agent.id(),
            "dev-stub",
            "dev-stub",
            "model",
        )
        .id()
        .to_string();

        (
            room_id,
            guest_owned.id().to_string(),
            guest_owned_run,
            works_for_guest.id().to_string(),
            works_for_guest_run,
            owner_agent.id().to_string(),
            guest_turn_run,
        )
    };

    // Put the owner's Room agent into an active turn written by the guest.
    let attach_req = attach_request(&room_id, "guest-turn-client");
    let mut attach_cmd =
        KernelCommand::from_local_request("attach-guest-turn", None, None, &attach_req);
    attach_cmd.caller = router
        .local_terminal_caller(KernelCommandSource::LocalIpc, "owner-terminal")
        .await;
    let LocalDaemonResponse::SessionAttached { attachment } = router
        .dispatch(attach_cmd, attach_req)
        .await
        .expect("attach client for guest turn")
    else {
        panic!("expected SessionAttached");
    };
    {
        let mut guard = app.lock().await;
        let prompt = crate::session::PromptQueueItem::new(
            "guest-turn-prompt",
            attachment.id(),
            &guest_turn_id,
            "guest question",
            crate::session::PromptStatus::Queued,
        );
        let outcome = guard
            .prompt_owner_submit_prepared_prompt(&room_id, prompt, false)
            .expect("start active prompt on owner agent");
        assert!(matches!(
            outcome,
            crate::session::PromptSubmissionOutcome::Started { .. }
        ));
    }
    router
        .runtime_state()
        .note_someone_writes(
            &room_id,
            &guest_turn_id,
            Ok((crate::session::PromptWriter::Guest, None)),
        )
        .expect("guest turn starts");
    assert!(
        router
            .runtime_state()
            .agent_sends_for_a_guest(&guest_turn_id),
        "owner agent must be marked as currently answering a guest"
    );

    // Bind the slice to the Room so GetRoomEnvironmentSlice / BindRoomEnvironmentSlice have live state.
    let bind_req = LocalDaemonRequest::BindRoomEnvironmentSlice(BindRoomEnvironmentSliceRequest {
        session_id: room_id.clone(),
        slice_ref: "secret-slice".to_string(),
    });
    let mut bind_cmd = KernelCommand::from_local_request("bind-secret", None, None, &bind_req);
    bind_cmd.caller = router
        .local_terminal_caller(KernelCommandSource::LocalIpc, "owner-terminal")
        .await;
    router
        .dispatch(bind_cmd, bind_req)
        .await
        .expect("owner binds room slice");

    let non_owner_callers: Vec<(&str, KernelCommandSource, KernelCaller)> = vec![
        (
            "guest-remote-client",
            KernelCommandSource::RelayClient,
            KernelCaller {
                caller_id: "relay-guest".into(),
                caller_kind: KernelCallerKind::RemoteClient,
                user_id: Some("guest-user".into()),
                realm_id: Some("owner-realm".into()),
                connection_class: Some(KernelConnectionClass::Terminal),
                ..KernelCaller::for_source(&KernelCommandSource::RelayClient)
            },
        ),
        (
            "owner-wrong-realm-remote-client",
            KernelCommandSource::RelayClient,
            KernelCaller {
                caller_id: "relay-wrong-realm".into(),
                caller_kind: KernelCallerKind::RemoteClient,
                user_id: Some("owner-user".into()),
                realm_id: Some("other-realm".into()),
                connection_class: Some(KernelConnectionClass::Terminal),
                ..KernelCaller::for_source(&KernelCommandSource::RelayClient)
            },
        ),
        (
            "remote-kernel",
            KernelCommandSource::RelayClient,
            KernelCaller {
                caller_id: "peer-kernel".into(),
                caller_kind: KernelCallerKind::RemoteKernel,
                user_id: Some("owner-user".into()),
                realm_id: Some("owner-realm".into()),
                ..KernelCaller::for_source(&KernelCommandSource::RelayClient)
            },
        ),
        (
            "hosted-service",
            KernelCommandSource::RelayClient,
            KernelCaller {
                caller_id: "cloud-service".into(),
                caller_kind: KernelCallerKind::HostedService,
                user_id: Some("owner-user".into()),
                realm_id: Some("owner-realm".into()),
                ..KernelCaller::for_source(&KernelCommandSource::RelayClient)
            },
        ),
        (
            "unauthenticated-local",
            KernelCommandSource::LocalIpc,
            KernelCaller {
                caller_id: "unauth".into(),
                caller_kind: KernelCallerKind::LocalClient,
                user_id: None,
                connection_class: Some(KernelConnectionClass::Unauthenticated),
                ..KernelCaller::for_source(&KernelCommandSource::LocalIpc)
            },
        ),
        (
            "guest-owned-agent-cli",
            KernelCommandSource::LocalCli,
            KernelCaller {
                caller_id: format!("agent-cli:{guest_owned_run}"),
                caller_kind: KernelCallerKind::Metaagent,
                user_id: Some("guest-user".into()),
                metaagent_id: Some(guest_owned_id),
                connection_class: Some(KernelConnectionClass::KernelAgent),
                ..KernelCaller::for_source(&KernelCommandSource::LocalCli)
            },
        ),
        (
            "works-for-guest-reach-agent",
            KernelCommandSource::LocalCli,
            KernelCaller {
                caller_id: format!("reach:{works_for_guest_run}"),
                caller_kind: KernelCallerKind::LocalClient,
                user_id: Some("owner-user".into()),
                metaagent_id: Some(works_for_guest_id),
                connection_class: Some(KernelConnectionClass::KernelAgent),
                ..KernelCaller::for_source(&KernelCommandSource::LocalCli)
            },
        ),
        (
            "guest-turn-reach-agent",
            KernelCommandSource::LocalCli,
            KernelCaller {
                caller_id: format!("reach:{guest_turn_run}"),
                caller_kind: KernelCallerKind::LocalClient,
                user_id: Some("owner-user".into()),
                metaagent_id: Some(guest_turn_id),
                connection_class: Some(KernelConnectionClass::KernelAgent),
                ..KernelCaller::for_source(&KernelCommandSource::LocalCli)
            },
        ),
        (
            "non-owner-job-cli",
            KernelCommandSource::LocalCli,
            KernelCaller {
                caller_id: "job-cli:placed-job-1".into(),
                caller_kind: KernelCallerKind::Metaagent,
                user_id: Some("owner-user".into()),
                metaagent_id: None,
                connection_class: Some(KernelConnectionClass::KernelAgent),
                ..KernelCaller::for_source(&KernelCommandSource::LocalCli)
            },
        ),
        (
            "forged-agent-cli",
            KernelCommandSource::LocalCli,
            KernelCaller {
                caller_id: "agent-cli:unknown-run".into(),
                caller_kind: KernelCallerKind::LocalClient,
                user_id: Some("owner-user".into()),
                metaagent_id: None,
                connection_class: Some(KernelConnectionClass::KernelAgent),
                ..KernelCaller::for_source(&KernelCommandSource::LocalCli)
            },
        ),
    ];

    let existing_requests = kernel_slice_requests("secret-slice");
    let missing_requests = kernel_slice_requests("no-such-slice");
    for (caller_label, source, caller) in &non_owner_callers {
        for ((name, existing_req), (_, missing_req)) in
            existing_requests.iter().zip(missing_requests.iter())
        {
            let err_existing = router
                .dispatch(
                    command_for(source.clone(), caller.clone(), existing_req),
                    existing_req.clone(),
                )
                .await
                .expect_err(&format!(
                    "{caller_label} must be refused on {name} (existing)"
                ))
                .to_string();
            let err_missing = router
                .dispatch(
                    command_for(source.clone(), caller.clone(), missing_req),
                    missing_req.clone(),
                )
                .await
                .expect_err(&format!(
                    "{caller_label} must be refused on {name} (missing)"
                ))
                .to_string();
            assert_eq!(
                err_existing, err_missing,
                "{caller_label} on {name} leaked slice existence: existing={err_existing:?} missing={err_missing:?}"
            );
            assert!(
                !err_existing.contains("secret-slice") && !err_missing.contains("no-such-slice"),
                "{caller_label} on {name} echoed slice name: {err_existing:?}"
            );
        }

        // Guest-serving agents and non-human non-owner callers are also refused on
        // GetRoomEnvironmentSlice and BindRoomEnvironmentSlice without an existence oracle.
        if *caller_label != "guest-remote-client" {
            let get_room_slice =
                LocalDaemonRequest::GetRoomEnvironmentSlice(GetRoomEnvironmentSliceRequest {
                    session_id: room_id.clone(),
                });
            assert!(
                router
                    .dispatch(
                        command_for(source.clone(), caller.clone(), &get_room_slice),
                        get_room_slice,
                    )
                    .await
                    .is_err(),
                "{caller_label} must be refused on GetRoomEnvironmentSlice"
            );
        }
        let bind_existing =
            LocalDaemonRequest::BindRoomEnvironmentSlice(BindRoomEnvironmentSliceRequest {
                session_id: room_id.clone(),
                slice_ref: "secret-slice".to_string(),
            });
        let bind_missing =
            LocalDaemonRequest::BindRoomEnvironmentSlice(BindRoomEnvironmentSliceRequest {
                session_id: room_id.clone(),
                slice_ref: "no-such-slice".to_string(),
            });
        let err_bind_existing = router
            .dispatch(
                command_for(source.clone(), caller.clone(), &bind_existing),
                bind_existing,
            )
            .await
            .expect_err(&format!(
                "{caller_label} must be refused on BindRoomEnvironmentSlice (existing)"
            ))
            .to_string();
        let err_bind_missing = router
            .dispatch(
                command_for(source.clone(), caller.clone(), &bind_missing),
                bind_missing,
            )
            .await
            .expect_err(&format!(
                "{caller_label} must be refused on BindRoomEnvironmentSlice (missing)"
            ))
            .to_string();
        assert_eq!(
            err_bind_existing, err_bind_missing,
            "{caller_label} on BindRoomEnvironmentSlice leaked slice existence"
        );
    }

    // Approved ExternalAgent stays refused on slice provider auth requests BEFORE slice lookup.
    let grant_id = router
        .runtime_state()
        .insert_access_grant_for_test(&room_id);
    let ext_caller = KernelCaller {
        caller_id: grant_id,
        caller_kind: KernelCallerKind::LocalClient,
        user_id: Some("owner-user".into()),
        connection_class: Some(KernelConnectionClass::ExternalAgent),
        ..KernelCaller::for_source(&KernelCommandSource::LocalIpc)
    };
    for (name, existing_req, missing_req) in [
        (
            "StartSliceProviderLogin",
            LocalDaemonRequest::StartSliceProviderLogin(StartSliceProviderLoginRequest {
                slice_ref: "secret-slice".into(),
                provider: "codex".into(),
                account_profile: "default".into(),
            }),
            LocalDaemonRequest::StartSliceProviderLogin(StartSliceProviderLoginRequest {
                slice_ref: "no-such-slice".into(),
                provider: "codex".into(),
                account_profile: "default".into(),
            }),
        ),
        (
            "ImportSliceProviderAuth",
            LocalDaemonRequest::ImportSliceProviderAuth(ImportSliceProviderAuthRequest {
                slice_ref: "secret-slice".into(),
                provider: "codex".into(),
                account_profile: "default".into(),
            }),
            LocalDaemonRequest::ImportSliceProviderAuth(ImportSliceProviderAuthRequest {
                slice_ref: "no-such-slice".into(),
                provider: "codex".into(),
                account_profile: "default".into(),
            }),
        ),
        (
            "RemoveSliceProviderAuth",
            LocalDaemonRequest::RemoveSliceProviderAuth(RemoveSliceProviderAuthRequest {
                slice_ref: "secret-slice".into(),
                provider: "codex".into(),
                account_profile: "default".into(),
            }),
            LocalDaemonRequest::RemoveSliceProviderAuth(RemoveSliceProviderAuthRequest {
                slice_ref: "no-such-slice".into(),
                provider: "codex".into(),
                account_profile: "default".into(),
            }),
        ),
    ] {
        let err_existing = router
            .dispatch(
                command_for(
                    KernelCommandSource::LocalIpc,
                    ext_caller.clone(),
                    &existing_req,
                ),
                existing_req,
            )
            .await
            .expect_err(&format!(
                "ExternalAgent must be refused on {name} (existing)"
            ))
            .to_string();
        let err_missing = router
            .dispatch(
                command_for(
                    KernelCommandSource::LocalIpc,
                    ext_caller.clone(),
                    &missing_req,
                ),
                missing_req,
            )
            .await
            .expect_err(&format!(
                "ExternalAgent must be refused on {name} (missing)"
            ))
            .to_string();
        assert_eq!(
            err_existing, err_missing,
            "ExternalAgent on {name} leaked slice existence: existing={err_existing:?} missing={err_missing:?}"
        );
        assert!(
            err_existing.contains("Only the person"),
            "ExternalAgent on {name} must fail at kernel access gate, got: {err_existing}"
        );
    }

    // Verify no unauthorized caller created any extra slice.
    let list_req = LocalDaemonRequest::ListSlices(ListSlicesRequest);
    let mut list_cmd = KernelCommand::from_local_request("verify-slices", None, None, &list_req);
    list_cmd.caller = router
        .local_terminal_caller(KernelCommandSource::LocalIpc, "owner-terminal")
        .await;
    let LocalDaemonResponse::SlicesListed { slices, .. } =
        router.dispatch(list_cmd, list_req).await.unwrap()
    else {
        panic!("expected SlicesListed");
    };
    assert_eq!(slices.len(), 1, "no non-owner may create a slice");
    assert_eq!(slices[0].name, "secret-slice");
}

#[test]
fn owner_and_owners_own_agents_access_slices_and_start_slice_provider_login_without_question() {
    run_large_stack(owner_and_owners_own_agents_inner);
}

async fn owner_and_owners_own_agents_inner() {
    let home = crate::test_support::TestWorktree::new("slice-auth-owner-agents");
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = home.path().join("config.toml");
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        user_id: "owner-user".into(),
        realm_id: "owner-realm".into(),
        ..Default::default()
    });
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);

    let create = LocalDaemonRequest::CreateSlice(CreateSliceRequest {
        source_slice_ref: None,
        name: "owner-slice".to_string(),
        backend: crate::slice::SliceBackendKind::LocalDocker,
        os: "linux".to_string(),
        display_mode: crate::slice::SliceDisplayMode::Headed,
        display_backend: Default::default(),
        workspace_id: None,
        worktree_id: None,
        workspace_mount: None,
        development: None,
        worker_kernel_ref: None,
        display_url: None,
        provider_auth: Vec::new(),
        from_saved_state: None,
        base: Some(SliceCreateBase::Clean),
    });
    let mut owner_cmd =
        KernelCommand::from_local_request("create-owner-slice", None, None, &create);
    owner_cmd.caller = router
        .local_terminal_caller(KernelCommandSource::LocalIpc, "owner-terminal")
        .await;
    router.dispatch(owner_cmd, create).await.unwrap();

    let (owner_agent_id, owner_run_id) = {
        let mut guard = app.lock().await;
        let (session, agent) = crate::app::KernelSessionService::new(&mut guard)
            .create_session(home.session_request().with_owner_user_id("owner-user"))
            .unwrap();
        let run_id = launch_test_provider(
            &mut guard,
            session.id(),
            agent.id(),
            "dev-stub",
            "dev-stub",
            "model",
        )
        .id()
        .to_string();
        (agent.id().to_string(), run_id)
    };

    let owner_callers = [
        (
            "owner-remote-terminal",
            KernelCommandSource::RelayClient,
            KernelCaller {
                caller_id: "owner-relay".into(),
                caller_kind: KernelCallerKind::RemoteClient,
                user_id: Some("owner-user".into()),
                realm_id: Some("owner-realm".into()),
                connection_class: Some(KernelConnectionClass::Terminal),
                ..KernelCaller::for_source(&KernelCommandSource::RelayClient)
            },
        ),
        (
            "owner-reach-agent",
            KernelCommandSource::LocalCli,
            KernelCaller {
                caller_id: format!("reach:{owner_run_id}"),
                caller_kind: KernelCallerKind::LocalClient,
                user_id: Some("owner-user".into()),
                metaagent_id: Some(owner_agent_id.clone()),
                connection_class: Some(KernelConnectionClass::KernelAgent),
                ..KernelCaller::for_source(&KernelCommandSource::LocalCli)
            },
        ),
        (
            "owner-metaagent",
            KernelCommandSource::LocalCli,
            KernelCaller {
                caller_id: format!("metaagent:{owner_agent_id}"),
                caller_kind: KernelCallerKind::Metaagent,
                user_id: Some("owner-user".into()),
                metaagent_id: Some(owner_agent_id),
                connection_class: Some(KernelConnectionClass::KernelAgent),
                ..KernelCaller::for_source(&KernelCommandSource::LocalCli)
            },
        ),
    ];

    for (label, source, caller) in owner_callers {
        let list_req = LocalDaemonRequest::ListSlices(ListSlicesRequest);
        let LocalDaemonResponse::SlicesListed { slices, .. } = router
            .dispatch(
                command_for(source.clone(), caller.clone(), &list_req),
                list_req,
            )
            .await
            .unwrap_or_else(|e| panic!("{label} must list slices without question: {e}"))
        else {
            panic!("expected SlicesListed");
        };
        assert_eq!(slices.len(), 1);

        let get_req = LocalDaemonRequest::GetSlice(SliceRefRequest {
            slice_ref: "owner-slice".into(),
            interactive: false,
        });
        assert!(
            router
                .dispatch(
                    command_for(source.clone(), caller.clone(), &get_req),
                    get_req,
                )
                .await
                .is_ok(),
            "{label} must inspect owner-slice without question"
        );

        // StartSliceProviderLogin, ImportSliceProviderAuth, and RemoveSliceProviderAuth all pass
        // authorization without any question and reach slice lookup (`unknown slice`), never
        // failing with `Only the person` or `slice.authorize`.
        for (req_name, req) in [
            (
                "StartSliceProviderLogin",
                LocalDaemonRequest::StartSliceProviderLogin(StartSliceProviderLoginRequest {
                    slice_ref: "probe-missing-slice".into(),
                    provider: "codex".into(),
                    account_profile: "default".into(),
                }),
            ),
            (
                "ImportSliceProviderAuth",
                LocalDaemonRequest::ImportSliceProviderAuth(ImportSliceProviderAuthRequest {
                    slice_ref: "probe-missing-slice".into(),
                    provider: "codex".into(),
                    account_profile: "default".into(),
                }),
            ),
            (
                "RemoveSliceProviderAuth",
                LocalDaemonRequest::RemoveSliceProviderAuth(RemoveSliceProviderAuthRequest {
                    slice_ref: "probe-missing-slice".into(),
                    provider: "codex".into(),
                    account_profile: "default".into(),
                }),
            ),
        ] {
            let err = router
                .dispatch(command_for(source.clone(), caller.clone(), &req), req)
                .await
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("probe-missing-slice")
                    && !err.contains("Only the person")
                    && !err.contains("slice.authorize"),
                "{label} must pass authorization on {req_name} without question, got: {err}"
            );
        }
    }

    for (name, req) in kernel_slice_requests("owner-slice") {
        assert_eq!(
            crate::runtime::state::kernel_access::reach::reach_need(&req),
            crate::runtime::state::kernel_access::reach::ReachNeed::Owner,
            "owner reach_need must allow {name} without question"
        );
    }
}
