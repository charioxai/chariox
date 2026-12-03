use std::collections::BTreeSet;
use std::time::Duration;

use serde_json::{json, Value};

use super::*;
use crate::local::{AnswerUiActionRequest, RegisterUiSurfaceRequest, UpdateUiStateRequest};

fn declared(name: &str) -> UiActionDeclaration {
    catalogue()
        .iter()
        .find(|action| action.name == name)
        .unwrap()
        .clone()
}

fn registration(subscription: &str, name: &str, kind: UiSurfaceKind, focused_at_ms: u64) -> RegisterUiSurfaceRequest {
    RegisterUiSurfaceRequest {
        subscription_request_id: subscription.into(),
        name: name.into(),
        kind,
        registrations: vec![declared("app.open"), declared("room.open")],
        state: json!({"focused_at_ms": focused_at_ms, "windows": []}),
    }
}

fn agent() -> UiActionAgent {
    UiActionAgent {
        id: "agent-1".into(),
        name: "Builder".into(),
        colour: crate::session::EnvironmentActorColor::Violet,
    }
}

fn never() -> std::future::Pending<()> {
    std::future::pending()
}

async fn next_call(stream: &mut UiSurfaceStream) -> (String, String) {
    match tokio::time::timeout(Duration::from_secs(5), stream.events.recv()).await {
        Ok(Some(KernelEvent::UiActionRequested {
            call_id, action, ..
        })) => (call_id, action),
        other => panic!("expected a ui_action_requested, got {other:?}"),
    }
}

fn answer_ok(call_id: &str, value: Value) -> AnswerUiActionRequest {
    AnswerUiActionRequest {
        call_id: call_id.into(),
        ok: true,
        value: Some(value),
        code: None,
        message: None,
    }
}

#[test]
fn the_shell_catalogue_parses_with_unique_names() {
    let names: BTreeSet<&str> = catalogue().iter().map(|action| action.name.as_str()).collect();
    assert_eq!(catalogue().len(), 20);
    assert_eq!(names.len(), catalogue().len(), "every catalogue name is unique");
}

#[test]
fn a_registration_must_match_the_compiled_catalogue() {
    let surfaces = UiSurfaces::default();
    let _stream = surfaces.open_stream("sub-1");

    let mut undeclared = registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 1);
    let mut invented = declared("app.open");
    invented.name = "vault.unlock".into();
    undeclared.registrations.push(invented);
    let error = surfaces.register("client-a", undeclared).unwrap_err();
    assert_eq!(error.code, "ui_action_mismatch");
    assert!(error.message.contains("vault.unlock"), "{}", error.message);

    let mut differing = registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 1);
    differing.registrations[0].input_schema = json!({"type": "object"});
    let error = surfaces.register("client-a", differing).unwrap_err();
    assert_eq!(error.code, "ui_action_mismatch");
    assert!(error.message.contains("input schema") && error.message.contains("app.open"), "{}", error.message);

    let mut twice = registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 1);
    twice.registrations.push(declared("app.open"));
    assert_eq!(surfaces.register("client-a", twice).unwrap_err().code, "ui_action_mismatch");

    let no_subscription = registration("sub-unknown", "Mac · Chrome", UiSurfaceKind::Desktop, 1);
    assert_eq!(
        surfaces.register("client-a", no_subscription).unwrap_err().code,
        "ui_surface_subscription_required"
    );

    let mut too_large = registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 1);
    too_large.state = json!({"blob": "x".repeat(70 * 1024)});
    assert_eq!(surfaces.register("client-a", too_large).unwrap_err().code, "ui_state_too_large");

    let surface = surfaces
        .register("client-a", registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 1))
        .unwrap();
    assert!(surface.starts_with("uis-"));
    assert_eq!(surfaces.registrations(&surface).unwrap().len(), 2);
}

#[tokio::test]
async fn a_call_reaches_only_the_target_surface_and_returns_its_answer() {
    let surfaces = UiSurfaces::default();
    let mut desk = surfaces.open_stream("sub-desk");
    let mut other = surfaces.open_stream("sub-other");
    let target = surfaces
        .register("client-a", registration("sub-desk", "Mac · Chrome", UiSurfaceKind::Desktop, 1))
        .unwrap();
    surfaces
        .register("client-b", registration("sub-other", "Office", UiSurfaceKind::Desktop, 2))
        .unwrap();

    let call = surfaces.call(&target, agent(), "app.open", json!({"app": "vault"}), CALL_DEADLINE, never());
    let client = async {
        let (call_id, action) = next_call(&mut desk).await;
        assert_eq!(action, "app.open");
        surfaces.answer(answer_ok(&call_id, json!({"opened": "vault"}))).unwrap();
        call_id
    };
    let (result, call_id) = tokio::join!(call, client);
    assert_eq!(result.unwrap(), json!({"opened": "vault"}));
    assert!(other.events.try_recv().is_err(), "the other surface got nothing");
    assert_eq!(
        surfaces.answer(answer_ok(&call_id, Value::Null)).unwrap_err().code,
        "unknown_ui_call",
        "an answered call is not answered twice"
    );

    let refused = surfaces.call(&target, agent(), "room.open", json!({"room": "x"}), CALL_DEADLINE, never());
    let client = async {
        let (call_id, _) = next_call(&mut desk).await;
        surfaces
            .answer(AnswerUiActionRequest {
                call_id,
                ok: false,
                value: None,
                code: Some("room_not_found".into()),
                message: Some("no Room x".into()),
            })
            .unwrap();
    };
    let (result, ()) = tokio::join!(refused, client);
    assert_eq!(result.unwrap_err().code, "room_not_found");
}

#[tokio::test]
async fn a_closed_subscription_ends_its_call_gone_and_it_never_runs_again() {
    let surfaces = UiSurfaces::default();
    let mut stream = surfaces.open_stream("sub-1");
    let surface = surfaces
        .register("client-a", registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 1))
        .unwrap();
    let call = surfaces.call(&surface, agent(), "app.open", json!({"app": "files"}), CALL_DEADLINE, never());
    let close = async {
        let (call_id, _) = next_call(&mut stream).await;
        drop(stream);
        call_id
    };
    let (result, call_id) = tokio::join!(call, close);
    assert_eq!(result.unwrap_err().code, "UI_CLIENT_GONE");
    assert_eq!(surfaces.answer(answer_ok(&call_id, Value::Null)).unwrap_err().code, "unknown_ui_call");
    assert_eq!(surfaces.state(&surface).unwrap_err().code, "UI_CLIENT_GONE");
    assert_eq!(
        surfaces.resolve(&UiTarget::default(), None).unwrap_err().code,
        "UI_CLIENT_NOT_OPEN",
        "a reloaded tab starts with no surface and no pending call"
    );
}

#[tokio::test]
async fn registering_again_mid_call_ends_the_old_call_gone() {
    let surfaces = UiSurfaces::default();
    let mut stream = surfaces.open_stream("sub-1");
    let surface = surfaces
        .register("client-a", registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 1))
        .unwrap();
    let call = surfaces.call(&surface, agent(), "app.open", json!({"app": "files"}), CALL_DEADLINE, never());
    let reload = async {
        next_call(&mut stream).await;
        surfaces
            .register("client-a", registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 2))
            .unwrap()
    };
    let (result, fresh) = tokio::join!(call, reload);
    assert_eq!(result.unwrap_err().code, "UI_CLIENT_GONE");
    assert_ne!(fresh, surface);
    assert!(stream.events.try_recv().is_err(), "the old call is not pushed again");
}

#[tokio::test]
async fn a_call_past_its_deadline_is_withdrawn_from_the_surface() {
    let surfaces = UiSurfaces::default();
    let mut stream = surfaces.open_stream("sub-1");
    let surface = surfaces
        .register("client-a", registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 1))
        .unwrap();
    let result = surfaces
        .call(&surface, agent(), "app.open", json!({"app": "files"}), Duration::from_millis(50), never())
        .await;
    assert_eq!(result.unwrap_err().code, "deadline");
    let (call_id, _) = next_call(&mut stream).await;
    match stream.events.try_recv() {
        Ok(KernelEvent::UiActionCancelled { call_id: cancelled, code, .. }) => {
            assert_eq!((cancelled.as_str(), code.as_str()), (call_id.as_str(), "deadline"));
        }
        other => panic!("expected ui_action_cancelled, got {other:?}"),
    }
    assert_eq!(surfaces.answer(answer_ok(&call_id, Value::Null)).unwrap_err().code, "unknown_ui_call");
}

#[tokio::test]
async fn the_agents_stop_cancels_the_call_and_tells_the_surface() {
    let surfaces = UiSurfaces::default();
    let mut stream = surfaces.open_stream("sub-1");
    let surface = surfaces
        .register("client-a", registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 1))
        .unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let call = surfaces.call(&surface, agent(), "app.open", json!({"app": "files"}), CALL_DEADLINE, async {
        let _ = stopped.await;
    });
    let person = async {
        let (call_id, _) = next_call(&mut stream).await;
        stop.send(()).unwrap();
        call_id
    };
    let (result, call_id) = tokio::join!(call, person);
    assert_eq!(result.unwrap_err().code, "CANCELLED");
    match stream.events.try_recv() {
        Ok(KernelEvent::UiActionCancelled { call_id: cancelled, code, .. }) => {
            assert_eq!((cancelled.as_str(), code.as_str()), (call_id.as_str(), "CANCELLED"));
        }
        other => panic!("expected ui_action_cancelled, got {other:?}"),
    }
    // Nothing blocks the agent's next call.
    let next = surfaces.call(&surface, agent(), "app.open", json!({"app": "vault"}), CALL_DEADLINE, never());
    let client = async {
        let (call_id, _) = next_call(&mut stream).await;
        surfaces.answer(answer_ok(&call_id, json!(true))).unwrap();
    };
    let (result, ()) = tokio::join!(next, client);
    assert_eq!(result.unwrap(), json!(true));
}

#[test]
fn the_target_is_the_named_screen_else_the_origin_else_the_only_open_one() {
    let surfaces = UiSurfaces::default();
    let none = UiTarget::default();
    let error = surfaces.resolve(&none, None).unwrap_err();
    assert_eq!(error.code, "UI_CLIENT_NOT_OPEN");

    let _a1 = surfaces.open_stream("a1");
    let _a2 = surfaces.open_stream("a2");
    let _b = surfaces.open_stream("b");
    let a_old = surfaces
        .register("client-a", registration("a1", "Mac · Chrome", UiSurfaceKind::Desktop, 10))
        .unwrap();
    let a_focused = surfaces
        .register("client-a", registration("a2", "Mac · Chrome", UiSurfaceKind::Desktop, 20))
        .unwrap();
    assert_eq!(surfaces.resolve(&none, None).unwrap(), a_focused, "one client: its last focused tab");
    let b = surfaces
        .register("client-b", registration("b", "Office desktop", UiSurfaceKind::Desktop, 5))
        .unwrap();

    assert_eq!(surfaces.resolve(&none, Some("client-b")).unwrap(), b, "the origin client");
    assert_eq!(surfaces.resolve(&none, Some("client-a")).unwrap(), a_focused);
    surfaces
        .update_state(UpdateUiStateRequest { surface_id: a_old.clone(), revision: 1, state: json!({"focused_at_ms": 30}) })
        .unwrap();
    assert_eq!(surfaces.resolve(&none, Some("client-a")).unwrap(), a_old, "focus moved to the other tab");
    assert_eq!(
        surfaces
            .update_state(UpdateUiStateRequest { surface_id: a_old.clone(), revision: 1, state: json!({"focused_at_ms": 1}) })
            .unwrap(),
        1,
        "an equal revision is ignored"
    );
    assert_eq!(surfaces.resolve(&none, Some("client-a")).unwrap(), a_old);

    let ambiguous = surfaces.resolve(&none, None).unwrap_err();
    assert_eq!(ambiguous.code, "AMBIGUOUS_CLIENT");
    assert!(ambiguous.message.contains("Office desktop") && ambiguous.message.contains("Mac · Chrome"));

    let desktops: UiTarget = serde_json::from_value(json!({"kind": "desktop"})).unwrap();
    assert_eq!(surfaces.resolve(&desktops, Some("client-a")).unwrap_err().code, "AMBIGUOUS_CLIENT");
    let office: UiTarget = serde_json::from_value(json!({"name": "office desktop"})).unwrap();
    assert_eq!(surfaces.resolve(&office, Some("client-a")).unwrap(), b);

    let phone: UiTarget = serde_json::from_value(json!({"kind": "phone"})).unwrap();
    let not_open = surfaces.resolve(&phone, Some("client-b")).unwrap_err();
    assert_eq!(not_open.code, "UI_CLIENT_NOT_OPEN");
    assert!(not_open.message.contains("phone") && not_open.message.contains("Office desktop"), "{}", not_open.message);
    assert_eq!(surfaces.resolve(&none, Some("client-gone")).unwrap_err().code, "UI_CLIENT_NOT_OPEN");

    let clients = surfaces.clients(Some("client-gone"));
    let rows = clients.as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().any(|row| row["client"] == "client-a" && row["tabs"] == 2 && row["focused"] == true));
    assert!(rows.iter().any(|row| row["client"] == "client-gone" && row["live"] == false && row["origin"] == true));
}

#[test]
fn only_a_persons_connection_gives_a_prompt_an_origin() {
    use crate::local::{KernelConnectionClass, LocalDaemonRequest, SubmitPromptRequest};
    use crate::runtime::command::KernelCaller;
    let surfaces = UiSurfaces::default();
    let submit = |attachment: &str| {
        LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            session_id: "room".into(),
            attachment_id: attachment.into(),
            target_agent_id: None,
            prompt: "open the Vault".into(),
            attachments: Vec::new(),
        })
    };
    let mut person = KernelCaller::default();
    person.client_id = Some("relay-client-7".into());
    person.connection_class = Some(KernelConnectionClass::Terminal);
    surfaces.note_prompt_origin(&person, &submit("att-person"));
    assert_eq!(surfaces.origin_client("att-person").as_deref(), Some("relay-client-7"));

    let mut agent = person.clone();
    agent.connection_class = Some(KernelConnectionClass::KernelAgent);
    surfaces.note_prompt_origin(&agent, &submit("att-agent"));
    let mut metaagent = person.clone();
    metaagent.metaagent_id = Some("meta-1".into());
    surfaces.note_prompt_origin(&metaagent, &submit("att-meta"));
    let mut kernel_owned = person;
    kernel_owned.connection_class = None;
    surfaces.note_prompt_origin(&kernel_owned, &submit("att-kernel"));
    for attachment in ["att-agent", "att-meta", "att-kernel"] {
        assert_eq!(surfaces.origin_client(attachment), None, "{attachment}");
    }
}
