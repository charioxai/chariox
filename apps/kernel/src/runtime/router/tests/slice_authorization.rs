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

    // An outside agent of a guest stays refused on slice provider auth requests BEFORE slice lookup;
    // one the owner accepted acts for the owner (row 2776).
    let guests_home = crate::test_support::TestWorktree::new("slice-auth-guests-room");
    let guests_room = crate::app::KernelSessionService::new(&mut *app.lock().await)
        .create_session(
            guests_home
                .session_request()
                .with_owner_user_id("guest-user"),
        )
        .unwrap()
        .0;
    let outside_agent_of = |user: &str, room: &str| KernelCaller {
        caller_id: router.runtime_state().insert_access_grant_for_test(room),
        caller_kind: KernelCallerKind::LocalClient,
        user_id: Some(user.into()),
        connection_class: Some(KernelConnectionClass::ExternalAgent),
        ..KernelCaller::for_source(&KernelCommandSource::LocalIpc)
    };
    let guests_agent = outside_agent_of("guest-user", guests_room.id());
    let accepted_agent = outside_agent_of("owner-user", &room_id);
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
                    guests_agent.clone(),
                    &existing_req,
                ),
                existing_req,
            )
            .await
            .expect_err(&format!(
                "a guest's outside agent must be refused on {name} (existing)"
            ))
            .to_string();
        let err_missing = router
            .dispatch(
                command_for(
                    KernelCommandSource::LocalIpc,
                    guests_agent.clone(),
                    &missing_req,
                ),
                missing_req.clone(),
            )
            .await
            .expect_err(&format!(
                "a guest's outside agent must be refused on {name} (missing)"
            ))
            .to_string();
        assert_eq!(
            err_existing, err_missing,
            "a guest's outside agent on {name} leaked slice existence: existing={err_existing:?} missing={err_missing:?}"
        );
        let answer = router
            .dispatch(
                command_for(
                    KernelCommandSource::LocalIpc,
                    accepted_agent.clone(),
                    &missing_req,
                ),
                missing_req,
            )
            .await
            .expect_err("no such slice")
            .to_string();
        assert!(
            answer != err_missing && !answer.contains("Only the person"),
            "an accepted outside agent must be told about the slice on {name}, got: {answer}"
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

#[test]
fn row_2502_sudo_caller_and_target_gateway_on_behalf_of_rules() {
    run_large_stack(row_2502_sudo_caller_and_target_gateway_on_behalf_of_rules_inner);
}

async fn row_2502_sudo_caller_and_target_gateway_on_behalf_of_rules_inner() {
    let home = crate::test_support::TestWorktree::new("slice-auth-sudo-gateway");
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
        name: "sudo-slice".to_string(),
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
    let mut owner_cmd = KernelCommand::from_local_request("create-sudo-slice", None, None, &create);
    owner_cmd.caller = router
        .local_terminal_caller(KernelCommandSource::LocalIpc, "owner-terminal")
        .await;
    router.dispatch(owner_cmd, create).await.unwrap();

    // 1. Live /sudo turn for owner agent is admitted on allowed slice requests even with
    // `metaagent_id: None` (matching `dispatch_sudo_request` and `unix_access::admit_frame`).
    let (session_id, owner_agent_id, owner_run_id, guest_agent_id, guest_run_id) = {
        let mut guard = app.lock().await;
        let (session, owner_agent) = crate::app::KernelSessionService::new(&mut guard)
            .create_session(home.session_request().with_owner_user_id("owner-user"))
            .unwrap();
        let owner_run = launch_test_provider(
            &mut guard,
            session.id(),
            owner_agent.id(),
            "dev-stub",
            "dev-stub",
            "model",
        );
        let mut guest_req = crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
            .with_owner_user_id("owner-user");
        guest_req.works_for_a_guest = true;
        let guest_agent = guard.spawn_agent(guest_req).unwrap();
        let guest_run = launch_test_provider(
            &mut guard,
            session.id(),
            guest_agent.id(),
            "dev-stub",
            "dev-stub",
            "model",
        );
        (
            session.id().to_string(),
            owner_agent.id().to_string(),
            owner_run.id().to_string(),
            guest_agent.id().to_string(),
            guest_run.id().to_string(),
        )
    };
    let attach_req = LocalDaemonRequest::AttachToSession(crate::local::AttachToSessionRequest {
        session_id: session_id.clone(),
        client_id: "owner-sudo-cli".into(),
        capability_level: crate::attachment::ClientCapabilityLevel::FullTerminal,
    });
    let mut attach_cmd =
        KernelCommand::from_local_request("attach-sudo-cli", None, None, &attach_req);
    attach_cmd.caller = router
        .local_terminal_caller(KernelCommandSource::LocalIpc, "owner-terminal")
        .await;
    let LocalDaemonResponse::SessionAttached { attachment } = router
        .dispatch(attach_cmd, attach_req)
        .await
        .expect("attach client for sudo turn")
    else {
        panic!("expected SessionAttached");
    };

    let owner_sudo_id = "sudo:owner-live".to_string();
    let guest_sudo_id = "sudo:guest-live".to_string();
    {
        let mut guard = app.lock().await;
        for (agent_id, run_id, prompt_id, entry_id) in [
            (
                &owner_agent_id,
                &owner_run_id,
                "owner-sudo-prompt",
                &owner_sudo_id,
            ),
            (
                &guest_agent_id,
                &guest_run_id,
                "guest-sudo-prompt",
                &guest_sudo_id,
            ),
        ] {
            let prompt = crate::session::PromptQueueItem::new(
                prompt_id,
                attachment.id(),
                agent_id,
                "sudo turn",
                crate::session::PromptStatus::Queued,
            );
            let crate::session::PromptSubmissionOutcome::Started { prompt: started } = guard
                .prompt_owner_submit_prepared_prompt(&session_id, prompt, false)
                .expect("start active prompt")
            else {
                panic!("expected Started");
            };
            let actual_prompt_id = started.id().to_string();
            let session = guard.sessions().get_session(&session_id).unwrap();
            assert!(router
                .runtime_state()
                .owned
                .prompt_state_owner
                .bind_sudo_turn(&session, agent_id, &actual_prompt_id, entry_id));
            router
                .runtime_state()
                .owned
                .sudo_turns
                .lock()
                .unwrap()
                .insert(
                    entry_id.clone(),
                    crate::local::KernelSudoTurn {
                        limit_grant: None,
                        entry_id: entry_id.clone(),
                        session_id: session_id.clone(),
                        agent_id: agent_id.clone(),
                        owner_user_id: "owner-user".into(),
                        terminal_id: attachment.id().into(),
                        requester: None,
                        prompt_id: Some(actual_prompt_id),
                        provider_run_id: Some(run_id.clone()),
                        task_id: None,
                        duration_minutes: 60,
                        expires_at_ms: Some(crate::session::unix_epoch_ms() + 3_600_000),
                        revision: 1,
                        warning_sent: false,
                        deadline: Some(
                            std::time::Instant::now() + std::time::Duration::from_secs(3600),
                        ),
                        placement: None,
                    },
                );
        }
    }

    let owner_sudo_caller = KernelCaller {
        caller_id: owner_sudo_id,
        caller_kind: KernelCallerKind::LocalClient,
        user_id: None,
        metaagent_id: None,
        connection_class: Some(KernelConnectionClass::KernelAgent),
        ..KernelCaller::for_source(&KernelCommandSource::LocalCli)
    };
    let list_req = LocalDaemonRequest::ListSlices(ListSlicesRequest);
    let LocalDaemonResponse::SlicesListed { slices, .. } = router
        .dispatch(
            command_for(
                KernelCommandSource::LocalCli,
                owner_sudo_caller.clone(),
                &list_req,
            ),
            list_req,
        )
        .await
        .expect("live owner /sudo caller must be admitted on ListSlices")
    else {
        panic!("expected SlicesListed");
    };
    assert_eq!(slices.len(), 1);

    let get_existing = LocalDaemonRequest::GetSlice(SliceRefRequest {
        slice_ref: "sudo-slice".into(),
        interactive: false,
    });
    assert!(
        router
            .dispatch(
                command_for(
                    KernelCommandSource::LocalCli,
                    owner_sudo_caller,
                    &get_existing,
                ),
                get_existing.clone(),
            )
            .await
            .is_ok(),
        "live owner /sudo caller must inspect sudo-slice"
    );

    // Guest-scoped or unknown /sudo callers are uniformly refused with no existence oracle.
    let get_missing = LocalDaemonRequest::GetSlice(SliceRefRequest {
        slice_ref: "no-such-slice".into(),
        interactive: false,
    });
    for (label, id) in [
        ("guest-sudo", guest_sudo_id),
        ("unknown-sudo", "sudo:unknown".to_string()),
    ] {
        let caller = KernelCaller {
            caller_id: id,
            caller_kind: KernelCallerKind::LocalClient,
            user_id: None,
            metaagent_id: None,
            connection_class: Some(KernelConnectionClass::KernelAgent),
            ..KernelCaller::for_source(&KernelCommandSource::LocalCli)
        };
        let err_existing = router
            .dispatch(
                command_for(KernelCommandSource::LocalCli, caller.clone(), &get_existing),
                get_existing.clone(),
            )
            .await
            .expect_err(&format!("{label} must be refused on existing slice"))
            .to_string();
        let err_missing = router
            .dispatch(
                command_for(KernelCommandSource::LocalCli, caller, &get_missing),
                get_missing.clone(),
            )
            .await
            .expect_err(&format!("{label} must be refused on missing slice"))
            .to_string();
        assert_eq!(err_existing, err_missing, "{label} leaked slice existence");
        assert!(
            !err_existing.contains("sudo-slice") && !err_missing.contains("no-such-slice"),
            "{label} echoed slice name: {err_existing}"
        );
        if label == "guest-sudo" {
            assert!(
                err_existing.contains("slice.authorize"),
                "guest-sudo should be refused by slice.authorize, got: {err_existing}"
            );
        }
    }

    // 2. `is_live_owner_agent_for_slices` fails closed on `works_for_a_guest`.
    assert!(!router
        .runtime_state()
        .is_live_owner_agent_for_slices(&guest_agent_id));

    // 3. Target-side `authorize_on_behalf_of_request` refuses external grants on all three slice
    // provider auth requests while their kernel does not say that the owner accepted them, and
    // admits `owner:`, `reach:`, and `sudo:` forwards.
    let slice_auth_requests = [
        LocalDaemonRequest::StartSliceProviderLogin(StartSliceProviderLoginRequest {
            slice_ref: "sudo-slice".into(),
            provider: "codex".into(),
            account_profile: "default".into(),
        }),
        LocalDaemonRequest::ImportSliceProviderAuth(ImportSliceProviderAuthRequest {
            slice_ref: "sudo-slice".into(),
            provider: "codex".into(),
            account_profile: "default".into(),
        }),
        LocalDaemonRequest::RemoveSliceProviderAuth(RemoveSliceProviderAuthRequest {
            slice_ref: "sudo-slice".into(),
            provider: "codex".into(),
            account_profile: "default".into(),
        }),
    ];
    let make_obo = |grant_id: &str| crate::local::OnBehalfOf {
        origin_kernel: "origin-kernel".into(),
        origin_name: None,
        grant_id: grant_id.into(),
        harness: "TestHarness".into(),
        assistant: false,
        person_asked: false,
        owners_consent: None,
        agent_id: None,
    };
    for req in &slice_auth_requests {
        let err = router
            .runtime_state()
            .authorize_on_behalf_of_request(&make_obo("grant-external-1"), req)
            .expect_err("target gateway must refuse external slice auth request");
        assert_eq!(
            crate::runtime::kernel_access::Refusal::of(&err),
            crate::runtime::kernel_access::Refusal::HumanOnly
        );
        for allowed_grant in ["owner:owner-user", "reach:run-1", "sudo:owner-live"] {
            assert!(
                router
                    .runtime_state()
                    .authorize_on_behalf_of_request(&make_obo(allowed_grant), req)
                    .is_ok(),
                "target gateway must admit {allowed_grant} on {req:?}"
            );
        }
    }
}
