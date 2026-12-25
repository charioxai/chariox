use super::*;
#[test]
fn mp11_room_display_viewer_open_never_drives_the_shared_browser() {
    let viewport = crate::session::CanonicalViewport::new(1280, 720, 1, 1280, 720).unwrap();
    assert_eq!(
        room_display_prelude(RoomDisplayAudience::Owner, &viewport, false).len(),
        2
    );
    assert!(
        room_display_prelude(RoomDisplayAudience::Viewer, &viewport, false).is_empty(),
        "MP-11 a read-only viewer must not acquire or resize the owner's browser"
    );
}
#[tokio::test]
async fn mp11_room_display_home_distinguishes_room_owner_from_invited_human() {
    let root = crate::test_support::TestWorktree::new("room-display-audiences");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.path().join("state.db").display().to_string());
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::ProcessMemory;
    let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(root.session_request().with_owner_user_id("owner"))
        .unwrap();
    let session = session.id().to_string();
    let state = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        4,
    )
    .runtime_state();
    state
        .create_session_invite(
            &session,
            "invite".into(),
            "owner".into(),
            None,
            None,
            crate::session::CollaborationLevel::Full,
        )
        .unwrap();
    state
        .join_session_invite(&session, "invite", "invited".into(), 1)
        .unwrap();
    for (user, expected) in [
        ("owner", RoomDisplayAudience::Owner),
        ("invited", RoomDisplayAudience::Viewer),
    ] {
        let caller = KernelCaller {
            caller_kind: crate::runtime::command::KernelCallerKind::RemoteClient,
            user_id: Some(user.into()),
            client_id: Some(format!("{user}-client")),
            ..KernelCaller::default()
        };
        assert_eq!(
            state.room_display_audience(&caller, &session).unwrap(),
            expected,
            "MP-11 attachment ownership must not imply Room ownership"
        );
    }
    state.shutdown_cleanup().await.unwrap();
}
#[tokio::test]
async fn mp11_room_display_worker_rejects_each_foreign_binding_before_controller_start() {
    let root = crate::test_support::TestWorktree::new("room-shared-display-admission");
    let home = crate::config::DaemonConfig::for_tests();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config_path = root.path().join("config.toml");
    config.user_config.state.path = Some(root.path().join("state.db").display().to_string());
    config.host_machine_id = "slice:slice-1".into();
    config.room_environment_worker_binding = Some(crate::config::RoomEnvironmentWorkerBinding {
        home_kernel_id: "home-kernel".into(),
        home_public_key: home.relay_public_key.clone(),
        session_id: "room-1".into(),
        slice_id: "slice-1".into(),
        provisioned_slice_id: None,
    });
    let app = crate::app::DaemonApp::bootstrap(config.clone()).unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        4,
    );
    let state = router.runtime_state();
    for (kernel, key, room, slice) in [
        (
            "foreign",
            home.relay_public_key.as_str(),
            "room-1",
            "slice-1",
        ),
        (
            "home-kernel",
            config.relay_public_key.as_str(),
            "room-1",
            "slice-1",
        ),
        (
            "home-kernel",
            home.relay_public_key.as_str(),
            "foreign",
            "slice-1",
        ),
        (
            "home-kernel",
            home.relay_public_key.as_str(),
            "room-1",
            "foreign",
        ),
    ] {
        let result = state
            .execute_bound_room_shared_display_open(
                kernel,
                key,
                room,
                slice,
                "room-display-00000000000000000000000000000001",
                home.relay_public_key.clone(),
                RoomDisplayAudience::Viewer,
                RoomDisplayOffer {
                    codecs: vec!["avc1.420033".into()],
                    bitrate: 8000000,
                    device_scale_factor: 2,
                    resume_hint: None,
                },
                crate::session::CanonicalViewport::new(1280, 800, 1, 1280, 800).unwrap(),
                RoomDisplayTarget::Desktop {
                    surface_id: "slice:slice-1".into(),
                    generation: "native-one".into(),
                },
            )
            .await;
        assert!(
            result.is_err(),
            "MP-11: foreign peer/binding must not reach a desktop producer"
        );
    }
    assert!(state
        .owned
        .room_display_leases
        .worker
        .lock()
        .unwrap()
        .is_empty());
    assert!(state
        .execute_bound_room_shared_display(
            "home-kernel",
            &home.relay_public_key,
            "room-1",
            "slice-1",
            "absent",
            RoomDisplayCommand::Attach {}
        )
        .await
        .is_err());
    state.shutdown_cleanup().await.unwrap();
}
#[test]
fn mp11_room_display_peer_has_no_input_or_client_selected_observer_seam() {
    for value in [
        serde_json::json!({"op":"input","x":1,"y":2}),
        serde_json::json!({"op":"attach","observed_by":"forged"}),
        serde_json::json!({"op":"resume","viewer_public_key":"forged"}),
        serde_json::json!({"op":"resume_attach","observed_by":"forged"}),
    ] {
        assert!(serde_json::from_value::<RoomDisplayCommand>(value).is_err());
    }
}
