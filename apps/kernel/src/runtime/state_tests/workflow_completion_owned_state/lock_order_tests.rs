use super::BEFORE_WORKFLOW_ACTIVITY_PERSISTENCE;
use crate::config::DaemonConfig;
use crate::runtime::router::CommandRouter;
use crate::session::RuntimeSession;
use crate::DaemonApp;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

#[tokio::test]
async fn workflow_completion_drops_session_read_guard_before_activity_persistence() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let runtime = CommandRouter::with_interactive_capacity(app, 1).runtime_state();
    runtime
        .ensure_managed_activity_tracking("kernel-workflow-lock-order")
        .expect("managed activity tracking should activate");
    runtime
        .owned
        .session_store
        .restore_session(RuntimeSession::new(
            "session-1",
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "kernel-workflow-lock-order",
        ));

    let session_store = runtime.owned.session_store.clone();
    BEFORE_WORKFLOW_ACTIVITY_PERSISTENCE.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            let (writer_acquired_tx, writer_acquired_rx) = mpsc::channel();
            std::thread::spawn(move || {
                let _writer = session_store.write();
                let _ = writer_acquired_tx.send(());
            });
            writer_acquired_rx
                .recv_timeout(Duration::from_secs(1))
                .expect("session writer must acquire before activity persistence");
        }));
    });

    runtime
        .owned
        .persist_workflow_runtime_session("session-1", "lock_order_regression")
        .expect("workflow persistence should not retain a session read guard");
}
