// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::{
    local::{AcceptAppHostActionRequest, AppRequestErrorCode},
    runtime::command::{KernelCallerKind, KernelCommandSource},
    session::RuntimeSession,
};

fn setup() -> (CommandRouter, String) {
    let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let mut session = RuntimeSession::new(
        format!("host-offer-{:016x}", rand::random::<u64>()),
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "worktree",
        "machine",
        "kernel",
    );
    session.set_owner_user_id("alice");
    let id = session.id().to_owned();
    app.sessions_mut().restore_session(session);
    (
        CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1),
        id,
    )
}

async fn accept(
    router: &CommandRouter,
    session: &str,
    id: &str,
    user: &str,
    source: KernelCommandSource,
    kind: KernelCallerKind,
) -> LocalDaemonResponse {
    let request = LocalDaemonRequest::AcceptAppHostAction(AcceptAppHostActionRequest {
        session_id: session.into(),
        operation_id: id.into(),
    });
    let mut command = KernelCommand::from_local_request("take-host-offer", None, None, &request);
    command.source = source;
    command.caller.caller_kind = kind;
    command.caller.user_id = Some(user.into());
    router.dispatch(command, request).await.unwrap()
}

#[tokio::test]
async fn app_host_accept_rejects_non_client_callers_and_returns_not_found_without_cards() {
    let (router, session) = setup();
    for (source, kind) in [
        (
            KernelCommandSource::RelayPeer,
            KernelCallerKind::RemoteKernel,
        ),
        (
            KernelCommandSource::DaemonBackground,
            KernelCallerKind::Metaagent,
        ),
    ] {
        assert!(matches!(
            accept(&router, &session, "copy", "alice", source, kind).await,
            LocalDaemonResponse::AppRequestFailed {
                code: AppRequestErrorCode::Unauthorized
            }
        ));
    }
    assert!(matches!(
        accept(
            &router,
            &session,
            "copy",
            "alice",
            KernelCommandSource::LocalIpc,
            KernelCallerKind::LocalClient
        )
        .await,
        LocalDaemonResponse::AppRequestFailed {
            code: AppRequestErrorCode::NotFound
        }
    ));
    assert!(router
        .runtime_state
        .session_snapshot(&session)
        .await
        .unwrap()
        .active_interactions()
        .is_empty());
}
