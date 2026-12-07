//! A view larger than one relay reply opens cleanly: the reply never carries the
//! view's files, so a client far away on the relay gets its answer however big the view is.
use super::*;
use crate::{local::*, transport::relay_client::MAX_REPLY_BYTES};
use chariox_app_package::{verify, VerificationPolicy};
use chariox_app_runtime::release_store::{ReleaseStore, StageBudget};

const VIEW_BYTES: usize = 3 * 1024 * 1024 / 2;

struct Scratch(std::path::PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn request(router: &CommandRouter, request: LocalDaemonRequest) -> LocalDaemonResponse {
    let mut command = remote_command_for_request(&request, Some("alice"));
    command.caller.connection_class = Some(KernelConnectionClass::Terminal);
    router.dispatch(command, request).await.unwrap()
}

fn open(host: Option<UserAppViewHost>) -> LocalDaemonRequest {
    LocalDaemonRequest::OpenUserAppView(OpenUserAppViewRequest {
        installation_id: "installed".into(),
        host,
    })
}

/// What the relay would carry back for this answer.
fn relayed_bytes(response: &LocalDaemonResponse) -> usize {
    serde_json::to_vec(response).unwrap().len()
}

#[test]
fn a_view_over_one_relay_reply_opens_without_carrying_files_in_the_reply() {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap()
                .block_on(large_view_drill());
        })
        .unwrap()
        .join()
        .unwrap();
}

async fn large_view_drill() {
    let root =
        std::env::temp_dir().join(format!("chariox-large-view-{:016x}", rand::random::<u64>()));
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
    let (bytes, publisher) =
        crate::durable_state::app_state::fixture_large_view_package(VIEW_BYTES);
    crate::durable_state::app_state::fixture_event_catalog_from_package(
        &store,
        (bytes.clone(), publisher.clone()),
    );
    let package = verify(
        &bytes,
        &VerificationPolicy::new(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION, vec![publisher]),
    )
    .unwrap();
    ReleaseStore::open_or_create(store.path())
        .unwrap()
        .stage(
            &package,
            &bytes,
            StageBudget {
                max_stage_bytes: 8 * 1024 * 1024,
                reserved_bytes: 8 * 1024 * 1024,
                host_reserve_bytes: 8 * 1024 * 1024,
            },
        )
        .unwrap();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 2);

    for host in [None, Some(UserAppViewHost::ClientNative)] {
        let opened = request(&router, open(host)).await;
        let size = relayed_bytes(&opened);
        assert!(
            size < MAX_REPLY_BYTES,
            "{host:?}: the open reply is {size} bytes, over one relay reply"
        );
        let LocalDaemonResponse::UserAppViewOpened { view, frontend } = opened.clone() else {
            panic!("{host:?}: open answered {opened:?}");
        };
        assert_eq!(frontend.entry, "index.html");
        assert!(
            frontend.assets.is_empty(),
            "{host:?}: the reply holds no view file"
        );
        let fetched = request(
            &router,
            LocalDaemonRequest::GetUserAppViewFrontend(UserAppViewRequest {
                view_id: view.view_id.clone(),
            }),
        )
        .await;
        let size = relayed_bytes(&fetched);
        assert!(
            size < MAX_REPLY_BYTES,
            "{host:?}: the frontend reply is {size} bytes"
        );
        request(
            &router,
            LocalDaemonRequest::CloseUserAppView(UserAppViewRequest {
                view_id: view.view_id,
            }),
        )
        .await;
    }
}
