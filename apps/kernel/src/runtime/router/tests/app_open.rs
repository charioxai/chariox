//! Throwaway kernel drill through public requests verifying removed Room App Tab
//! requests fail closed while installation listing remains intact.
use super::*;

struct Scratch(std::path::PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn request(
    router: &CommandRouter,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    router
        .dispatch(remote_command_for_request(&request, Some("alice")), request)
        .await
}

fn open(session_id: &str) -> LocalDaemonRequest {
    LocalDaemonRequest::OpenAppView(crate::local::OpenAppViewRequest {
        session_id: session_id.into(),
        installation_id: "installed".into(),
    })
}

#[test]
fn removed_room_app_tab_requests_fail_closed_while_installations_list() {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(app_open_drill());
        })
        .unwrap()
        .join()
        .unwrap();
}

async fn app_open_drill() {
    let root =
        std::env::temp_dir().join(format!("chariox-app-open-{:016x}", rand::random::<u64>()));
    std::fs::create_dir(&root).unwrap();
    let scratch = Scratch(std::fs::canonicalize(root).unwrap());
    let mut config = DaemonConfig::for_tests().with_session_history_root(scratch.0.join("history"));
    let socket = crate::test_support::TestSocketDirectory::new();
    config.local_socket_path = socket.path().join("kernel.sock");
    config.user_config_path = scratch.0.join("config.toml");
    config.user_config.state.path = Some(scratch.0.join("state.db").display().to_string());
    config.user_config.history.operational.path =
        Some(scratch.0.join("history.db").display().to_string());
    config.user_config.artifacts.operational.root =
        Some(scratch.0.join("artifacts").display().to_string());
    config.user_config.artifacts.operational.index_path =
        Some(scratch.0.join("artifacts.db").display().to_string());
    let app = DaemonApp::bootstrap(config).unwrap();
    let store = app.durable_state_store();
    crate::durable_state::app_state::fixture_event_catalog(&store);
    let room = app
        .sessions_mut()
        .create_session(
            CreateSessionRequest::new(scratch.0.to_string_lossy(), scratch.0.to_string_lossy())
                .with_owner_user_id("alice"),
        )
        .unwrap()
        .id()
        .to_owned();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 2);
    let listed = request(
        &router,
        LocalDaemonRequest::ListAppInstallations(crate::local::ListAppInstallationsRequest {
            session_id: None,
            after: None,
            limit: None,
        }),
    )
    .await
    .unwrap();
    let LocalDaemonResponse::AppInstallationsListed { installations, .. } = listed else {
        panic!("list");
    };
    assert_eq!(installations[0].installation_id, "installed");
    assert!(installations[0].active_release.is_some());

    let err = request(&router, open(&room)).await.unwrap_err();
    assert!(
        matches!(err, DaemonError::AppViewUnavailable { .. }),
        "{err:?}"
    );

    let inspect = LocalDaemonRequest::InspectAppView(crate::local::InspectAppViewRequest {
        session_id: room.clone(),
        target_id: None,
    });
    let err = request(&router, inspect.clone()).await.unwrap_err();
    assert!(
        matches!(err, DaemonError::AppViewUnavailable { .. }),
        "{err:?}"
    );

    let foreign = router
        .dispatch(remote_command_for_request(&inspect, Some("bob")), inspect)
        .await
        .unwrap_err();
    assert!(
        matches!(
            foreign,
            DaemonError::SessionAccessDenied {
                ref session_id,
                ref user_id,
            } if session_id == &room && user_id == "bob"
        ),
        "Room membership must deny non-member before AppViewUnavailable: {foreign:?}"
    );
    assert!(
        !matches!(foreign, DaemonError::AppViewUnavailable { .. }),
        "non-member must fail on Room membership, not AppViewUnavailable"
    );

    let panel = request(
        &router,
        LocalDaemonRequest::SetAppViewPanel(crate::local::SetAppViewPanelRequest {
            session_id: room,
            installation_id: "installed".into(),
            placement: None,
            minimized: None,
            reset: false,
        }),
    )
    .await
    .unwrap();
    assert!(matches!(
        panel,
        LocalDaemonResponse::AppRequestFailed {
            code: crate::local::AppRequestErrorCode::NotFound
        }
    ));
}
