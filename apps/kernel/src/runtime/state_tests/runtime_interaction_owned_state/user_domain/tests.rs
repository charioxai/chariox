use super::*;
use crate::{
    app::DaemonApp, config::DaemonConfig, runtime::router::CommandRouter,
    session::RuntimeInteractionChoice,
};

fn fixture() -> KernelRuntimeState {
    let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    assert!(app.sessions().list_sessions().is_empty());
    CommandRouter::with_interactive_capacity(std::sync::Arc::new(tokio::sync::Mutex::new(app)), 1)
        .runtime_state()
}
fn interaction(id: &str) -> RuntimeInteraction {
    RuntimeInteraction::for_kernel_operation(
        id,
        format!("fixture:{id}"),
        "Decide",
        "Fixture",
        vec![RuntimeInteractionChoice::new("deny", "Deny", "deny", None)],
    )
}
#[tokio::test]
async fn detached_decisions_share_owner_authority_and_cleanup() {
    let state = fixture();
    let mut receivers = Vec::new();
    for number in 0..8 {
        receivers.push(
            state
                .create_kernel_operation_interaction(
                    crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                    "",
                    "alice",
                    interaction(&format!("detached-{number}")),
                )
                .await
                .unwrap(),
        );
    }
    assert_eq!(state.owned.user_domain_interactions("alice").len(), 8);
    assert!(state.owned.user_domain_interactions("bob").is_empty());
    assert!(state
        .resolve_terminal_runtime_interaction("", "detached-0", "deny", None, Some("bob"))
        .await
        .is_err());
    assert!(state
        .resolve_terminal_runtime_interaction(
            "wrong-session",
            "detached-0",
            "deny",
            None,
            Some("alice")
        )
        .await
        .is_err());
    assert!(state
        .resolve_terminal_runtime_interaction("", "detached-0", "unknown", None, Some("alice"))
        .await
        .is_err());
    state
        .resolve_terminal_runtime_interaction("", "detached-0", "deny", None, Some("alice"))
        .await
        .unwrap();
    let resolved = receivers.remove(0).await.unwrap();
    assert_eq!(resolved.choice_id.as_deref(), Some("deny"));
    assert!(state
        .resolve_terminal_runtime_interaction("", "detached-0", "deny", None, Some("alice"))
        .await
        .is_err());
    // Expiry uses the same shared sweep and consumes no default approval.
    state
        .owned
        .pending_interactions
        .write()
        .get_mut("detached-1")
        .unwrap()
        .kernel_operation_deadline = Some(std::time::Instant::now());
    state.owned.sweep_kernel_operation_interactions(false);
    assert_eq!(receivers.remove(0).await.unwrap().status, "timed_out");
    // Abandoned receivers release slots; shutdown clears the remainder.
    drop(receivers.remove(0));
    state.owned.sweep_kernel_operation_interactions(false);
    assert_eq!(state.owned.user_domain_interactions("alice").len(), 5);
    state.owned.sweep_kernel_operation_interactions(true);
    for receiver in receivers {
        assert_eq!(receiver.await.unwrap().status, "timed_out");
    }
    assert!(state.owned.user_domain_interactions("alice").is_empty());
    assert!(state.owned.session_store.list_sessions().is_empty());
}
/// MP-08 / MP-09 / MP-10 / MP-11: the enrolled owner hosts its App validation in its room made
/// before enrollment (`local`), not in a more recently used room of someone else.
#[test]
fn app_validation_of_the_enrolled_owner_is_hosted_in_its_pre_enrollment_room() {
    let state = fixture();
    let mut config = state.owned.config_projection.snapshot();
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        user_id: "enrolled".into(),
        ..Default::default()
    });
    state.owned.config_projection.update(config);
    let room = |id: &str, owner: &str, prompt_at_ms: u64| {
        let mut room = crate::session::RuntimeSession::new(
            id,
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "kernel",
        );
        room.set_owner_user_id(owner);
        room.add_member(
            "enrolled",
            Some(owner.into()),
            crate::session::CollaborationLevel::Full,
        );
        room.note_prompt_sent_at("agent", prompt_at_ms);
        state.owned.session_store.write().restore_session(room);
    };
    room("own-room", crate::session::DEFAULT_LOCAL_USER_ID, 1);
    room("shared-room", "bob", u64::MAX / 2);
    assert_eq!(
        state.validation_session("enrolled").as_deref(),
        Some("own-room")
    );
    // A user who is not the enrolled owner keeps the most recently used room.
    assert_eq!(
        state.validation_session("bob").as_deref(),
        Some("shared-room")
    );
}
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
#[tokio::test]
async fn native_user_views_route_decisions_outside_an_existing_room() {
    let state = fixture();
    let mut room = crate::session::RuntimeSession::new(
        "unrelated-room",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "worktree",
        "machine",
        "kernel",
    );
    room.set_owner_user_id("alice");
    state.owned.session_store.write().restore_session(room);
    assert_eq!(
        state.validation_session("alice").as_deref(),
        Some("unrelated-room")
    );
    let binding = crate::runtime::app_views::AppViewBinding {
        owner: "alice".into(),
        installation: "todo".into(),
        generation: 1,
        logical_tab: None,
        panel: Default::default(),
    };
    let view = state
        .app_control()
        .user_views()
        .open("alice", binding, "a")
        .unwrap();
    assert_eq!(state.validation_session("alice").as_deref(), Some(""));
    assert_eq!(state.validation_session("bob"), None);
    state
        .app_control()
        .user_views()
        .close("alice", &view.view_id);
    assert_eq!(
        state.validation_session("alice").as_deref(),
        Some("unrelated-room")
    );
}
