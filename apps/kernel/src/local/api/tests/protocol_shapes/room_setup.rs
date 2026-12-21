//! The wire shapes of Room setup and the Room name suggestion (local 1005).
use super::*;
use crate::session::{
    RoomSetupRequest, RoomSetupState, RoomSetupStep, RoomSetupStepId, RoomSetupStepState,
};

fn json(value: impl serde::Serialize) -> serde_json::Value {
    serde_json::to_value(value).unwrap()
}

#[test]
fn create_session_setup_wire_shape() {
    let request = crate::session::CreateSessionRequest::new("/work/app", "/work/app").with_setup(
        RoomSetupRequest {
            git_init: true,
            new_worktree: true,
            publish: true,
        },
    );
    assert_eq!(
        json(&request)["setup"],
        serde_json::json!({
            "git_init": true,
            "new_worktree": true,
            "publish": true
        })
    );
    let plain = crate::session::CreateSessionRequest::new("/work/app", "/work/app");
    assert!(json(&plain).get("setup").is_none());

    // Absent flags are off.
    let parsed: RoomSetupRequest =
        serde_json::from_value(serde_json::json!({"publish": true})).unwrap();
    assert!(!parsed.git_init && !parsed.new_worktree && parsed.publish);
    let none: RoomSetupRequest = serde_json::from_value(serde_json::json!({})).unwrap();
    assert!(!none.publish);
}

#[test]
fn room_setup_projection_wire_shape() {
    let state = RoomSetupState {
        steps: vec![
            RoomSetupStep {
                id: RoomSetupStepId::GitInit,
                state: RoomSetupStepState::Done,
                message: None,
            },
            RoomSetupStep {
                id: RoomSetupStepId::Worktree,
                state: RoomSetupStepState::Running,
                message: None,
            },
            RoomSetupStep {
                id: RoomSetupStepId::Publish,
                state: RoomSetupStepState::Failed,
                message: Some("not logged in; run `gh auth login`".into()),
            },
        ],
    };
    assert_eq!(
        json(&state),
        serde_json::json!({"steps": [
            {"id": "git_init", "state": "done"},
            {"id": "worktree", "state": "running"},
            {"id": "publish", "state": "failed", "message": "not logged in; run `gh auth login`"}
        ]})
    );
    let mut session = crate::session::RuntimeSession::new(
        "room",
        crate::session::ProjectId::test(),
        None,
        "/w",
        "/w",
        "m",
        "k",
    );
    assert!(json(&session).get("room_setup").is_none());
    session.set_room_setup(Some(state.clone()));
    assert_eq!(json(&session)["room_setup"], json(&state));
}

#[test]
fn room_setup_requests_and_responses_wire_shape() {
    assert_eq!(
        json(LocalDaemonRequest::SuggestSessionAlias(
            crate::local::SuggestSessionAliasRequest {
                workspace_id: "/work/app".into()
            }
        )),
        serde_json::json!({"SuggestSessionAlias": {"workspace_id": "/work/app"}})
    );
    assert_eq!(
        json(LocalDaemonRequest::RetryRoomSetup(
            crate::local::RetryRoomSetupRequest {
                session_id: "s-1".into()
            }
        )),
        serde_json::json!({"RetryRoomSetup": {"session_id": "s-1"}})
    );
    assert_eq!(
        json(LocalDaemonRequest::DismissRoomSetup(
            crate::local::DismissRoomSetupRequest {
                session_id: "s-1".into()
            }
        )),
        serde_json::json!({"DismissRoomSetup": {"session_id": "s-1"}})
    );
    assert_eq!(
        json(LocalDaemonResponse::SessionAliasSuggested {
            workspace_id: "/work/app".into(),
            alias: "app-2".into()
        }),
        serde_json::json!({"SessionAliasSuggested": {"workspace_id": "/work/app", "alias": "app-2"}})
    );
    let session = crate::session::RuntimeSession::new(
        "s-1",
        crate::session::ProjectId::test(),
        None,
        "/w",
        "/w",
        "m",
        "k",
    );
    let updated = json(LocalDaemonResponse::RoomSetupUpdated {
        session: session.clone(),
    });
    assert_eq!(updated["RoomSetupUpdated"]["session"], json(&session));
}

#[test]
fn create_session_no_default_agent_wire_shape() {
    let plain = crate::session::CreateSessionRequest::new("/work/app", "/work/app");
    assert!(json(&plain).get("no_default_agent").is_none());
    let plain_decoded: crate::session::CreateSessionRequest =
        serde_json::from_value(json(&plain)).unwrap();
    assert!(!plain_decoded.no_default_agent);

    let request = LocalDaemonRequest::CreateSession(
        crate::session::CreateSessionRequest::new("/work/app", "/work/app")
            .with_no_default_agent(true),
    );
    let encoded = json(&request);
    assert_eq!(
        encoded.pointer("/CreateSession/no_default_agent"),
        Some(&serde_json::json!(true))
    );
    let decoded: LocalDaemonRequest = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, request);

    let session = crate::session::RuntimeSession::new(
        "s-no-default",
        crate::session::ProjectId::test(),
        None,
        "/w",
        "/w",
        "m",
        "k",
    );
    let without_agent = LocalDaemonResponse::SessionCreated {
        session: session.clone(),
        agent: None,
        event_subscription_error: None,
    };
    let without_agent_json = json(&without_agent);
    assert!(without_agent_json["SessionCreated"].get("agent").is_none());
    let decoded_without: LocalDaemonResponse = serde_json::from_value(without_agent_json).unwrap();
    assert_eq!(decoded_without, without_agent);

    let agent = crate::agent::AgentInstance::new(
        "agent-1",
        "agent-ref-1",
        "s-no-default",
        Some("agent-1".into()),
        "dev-stub",
        None,
        None,
        None,
        crate::agent::GridPosition::new(0, 0, 1, 1),
    );
    let with_agent = LocalDaemonResponse::SessionCreated {
        session,
        agent: Some(agent.clone()),
        event_subscription_error: None,
    };
    let with_agent_json = json(&with_agent);
    assert_eq!(with_agent_json["SessionCreated"]["agent"], json(&agent));
    let decoded_with: LocalDaemonResponse = serde_json::from_value(with_agent_json).unwrap();
    assert_eq!(decoded_with, with_agent);
}
