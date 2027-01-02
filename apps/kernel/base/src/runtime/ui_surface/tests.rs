// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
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

fn registration(
    subscription: &str,
    name: &str,
    kind: UiSurfaceKind,
    focused_at_ms: u64,
) -> RegisterUiSurfaceRequest {
    RegisterUiSurfaceRequest {
        subscription_request_id: subscription.into(),
        name: name.into(),
        kind,
        registrations: vec![declared("app.open"), declared("room.open")],
        state: json!({"focused_at_ms": focused_at_ms, "windows": []}),
        resume_surface_id: None,
    }
}

fn agent() -> UiActionAgent {
    UiActionAgent {
        id: "agent-1".into(),
        name: "Builder".into(),
        colour: crate::session::EnvironmentActorColor::Violet,
    }
}

/// The person every client of these tests is signed in as.
const PERSON: &str = "alice";

fn ui_client(id: &str) -> UiClient {
    UiClient {
        id: id.into(),
        person: PERSON.into(),
    }
}

/// The surface a call of a turn of `PERSON`'s, prompted from `origin`, goes to.
fn resolve(
    surfaces: &UiSurfaces,
    target: &UiTarget,
    origin: Option<&str>,
) -> Result<String, UiSurfaceError> {
    let origin = origin.map(ui_client);
    surfaces.resolve(
        target,
        &UiAudience {
            origin: origin.as_ref(),
            person: &|person: &str| person == PERSON,
        },
    )
}

/// `chariox.ui_clients` for a turn of `PERSON`'s, prompted from `origin`.
fn clients(surfaces: &UiSurfaces, origin: Option<&str>) -> Value {
    let origin = origin.map(ui_client);
    surfaces.clients(&UiAudience {
        origin: origin.as_ref(),
        person: &|person: &str| person == PERSON,
    })
}

/// A `ui_surface` subscription opened by `owner` with a key of its own.
fn open(surfaces: &UiSurfaces, subscription: &str, owner: &str) -> UiSurfaceStream {
    surfaces
        .open_stream(subscription, &ui_client(owner), &format!("key-{owner}"))
        .unwrap()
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
    let names: BTreeSet<&str> = catalogue()
        .iter()
        .map(|action| action.name.as_str())
        .collect();
    assert_eq!(catalogue().len(), 165);
    assert_eq!(
        names.len(),
        catalogue().len(),
        "every catalogue name is unique"
    );
}

/// Plan C.3: every group the plan names has its actions; each input is a closed Draft 7 object the invoke gate compiles;
/// nothing asks the person (a destructive act runs as the person's own does, with no card); nothing person-only is in it.
#[test]
fn the_shell_catalogue_is_the_full_first_pass_without_person_only_actions() {
    use chariox_app_package::v2::check_input;
    let names: BTreeSet<&str> = catalogue()
        .iter()
        .map(|action| action.name.as_str())
        .collect();
    for name in [
        "window.float",
        "window.float_move",
        "window.float_resize",
        "tab.detach",
        "desk.remove",
        "desk.overview",
        "dock.reorder",
        "panel.group",
        "room.pane_next",
        "room.views_arrange",
        "room.rename",
        "workflow.open",
        "environment.open",
        "settings.open",
        "shortcuts.open",
        "bar.fixed",
        "headers.show",
        // Row 908: Browser chrome is declared UI actions like any App; page content stays with the browser tools.
        "browser.tab_open",
        "browser.tab_show",
        "browser.tab_focus",
        "browser.tab_close",
        "browser.navigate",
        "browser.back",
        "browser.forward",
        "browser.reload",
        "browser.view",
        // Row #456: Cloud sign-in/out, Room deletion, and machine removal are open to agents.
        "account.sign_in",
        "account.cancel_sign_in",
        "account.sign_out",
        "room.delete",
        "room.undo_delete",
        "kernel.remove",
        "kernel.undo_remove",
        "settings.kernel",
        "prompt.hide",
    ] {
        assert!(names.contains(name), "{name} is in the catalogue");
        assert!(
            !is_person_only_ui_action(name),
            "{name} must not be person-only"
        );
    }
    for action in catalogue() {
        if let Err(error) = check_input(action, &json!({})) {
            assert_ne!(
                error.code, "invalid_declaration",
                "{}: {}",
                action.name, error.message
            );
        }
        assert!(
            !is_person_only_ui_action(&action.name),
            "{} stays the person's",
            action.name
        );
        // Not declared for agents: each needs its own decision before it enters the catalogue.
        assert!(
            ![
                "card.",
                "sign_out",
                "interaction.answer",
                "room.extensions",
                "room.invite",
                "room.sudo",
                "room.archive",
                "room.restore",
                "room.agent_delete",
                "agent.undo_delete",
                "agent.setting",
                "agent.usage_limit",
                "room.remote_jobs",
                "skills.review",
                "skills.manage",
                "kernel.copy",
                "kernel.restart",
                "settings.restart_browser",
                "environment.proposal",
                "environment.entry",
                "machine.acquire",
                "machine.action",
                "machine.process",
                "notifications.start_machine",
            ]
            .iter()
            .any(|prefix| action.name.starts_with(prefix)),
            "{} is not open to agents",
            action.name
        );
    }
    assert_eq!(
        names
            .iter()
            .filter(|name| name.starts_with("account."))
            .copied()
            .collect::<Vec<_>>(),
        [
            "account.cancel_sign_in",
            "account.sign_in",
            "account.sign_out"
        ],
        "only Cloud sign-in and sign-out are open"
    );
    let job = catalogue()
        .iter()
        .find(|action| action.name == "room.job")
        .expect("room.job is declared");
    assert!(
        check_input(
            job,
            &json!({"room": "r", "process_id": "p", "action": "run_remotely"})
        )
        .is_err(),
        "a paid machine for a waiting command is the person's click"
    );
    for stays_person_only in [
        "prompt.send",
        "vault.unlock",
        "vault.reveal",
        "payment.approve",
        "machine.acquire",
        "passkey.approve",
    ] {
        assert!(
            is_person_only_ui_action(stays_person_only),
            "{stays_person_only} stays person-only"
        );
    }
    let prompt_hide = declared("prompt.hide");
    assert!(check_input(&prompt_hide, &json!({"hidden": true})).is_ok());
    assert!(check_input(&prompt_hide, &json!({"hidden": false})).is_ok());
    assert!(check_input(&prompt_hide, &json!({})).is_err());
    let room_open = declared("room.open");
    assert!(
        check_input(&room_open, &json!({"room": "Landing", "at_sequence": 4})).is_err(),
        "a line needs the agent and its words"
    );
    check_input(
        &room_open,
        &json!({"room": "Landing", "agent": "Ada", "at_sequence": 4, "text": "deploy"}),
    )
    .unwrap();
}

#[test]
fn an_agent_can_open_an_installed_app_by_name_or_id() {
    let open = declared("app.open_installed");
    assert_eq!(open.input_schema["required"], json!(["app"]));
    assert_eq!(open.input_schema["additionalProperties"], json!(false));
    let properties = open.input_schema["properties"].as_object().unwrap();
    assert_eq!(
        properties.keys().map(String::as_str).collect::<Vec<_>>(),
        ["app", "machine"],
        "an App by name or id, on a machine by name or id"
    );
    // C1 (row 883): `app.open` opens a built-in app or service and any installed App by name or id too.
    let any = declared("app.open");
    chariox_app_package::v2::check_input(&any, &json!({"app": "Camera", "machine": "Studio"}))
        .unwrap();
    for built_in in ["phone", "messages", "contacts", "store"] {
        assert!(
            any.description.contains(built_in),
            "app.open must name built-in surface `{built_in}`: {}",
            any.description
        );
    }
    assert!(
        !open.description.contains("Phone"),
        "app.open_installed description must not list built-in Phone: {}",
        open.description
    );
}

#[test]
fn a_registration_must_match_the_compiled_catalogue() {
    let surfaces = UiSurfaces::default();
    let _stream = open(&surfaces, "sub-1", "client-a");

    let mut undeclared = registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 1);
    let mut invented = declared("app.open");
    invented.name = "vault.unlock".into();
    undeclared.registrations.push(invented);
    let error = surfaces
        .register(&ui_client("client-a"), undeclared)
        .unwrap_err();
    assert_eq!(error.code, "ui_action_mismatch");
    assert!(error.message.contains("vault.unlock"), "{}", error.message);

    let mut differing = registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 1);
    differing.registrations[0].input_schema = json!({"type": "object"});
    let error = surfaces
        .register(&ui_client("client-a"), differing)
        .unwrap_err();
    assert_eq!(error.code, "ui_action_mismatch");
    assert!(
        error.message.contains("input schema") && error.message.contains("app.open"),
        "{}",
        error.message
    );

    let mut twice = registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 1);
    twice.registrations.push(declared("app.open"));
    assert_eq!(
        surfaces
            .register(&ui_client("client-a"), twice)
            .unwrap_err()
            .code,
        "ui_action_mismatch"
    );

    let no_subscription = registration("sub-unknown", "Mac · Chrome", UiSurfaceKind::Desktop, 1);
    assert_eq!(
        surfaces
            .register(&ui_client("client-a"), no_subscription)
            .unwrap_err()
            .code,
        "ui_surface_subscription_required"
    );

    let mut too_large = registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 1);
    too_large.state = json!({"blob": "x".repeat(70 * 1024)});
    assert_eq!(
        surfaces
            .register(&ui_client("client-a"), too_large)
            .unwrap_err()
            .code,
        "ui_state_too_large"
    );

    let surface = surfaces
        .register(
            &ui_client("client-a"),
            registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 1),
        )
        .unwrap();
    assert!(surface.starts_with("uis-"));
    assert_eq!(surfaces.registrations(&surface).unwrap().len(), 2);
}

#[tokio::test]
async fn a_call_reaches_only_the_target_surface_and_returns_its_answer() {
    let surfaces = UiSurfaces::default();
    let mut desk = open(&surfaces, "sub-desk", "client-a");
    let mut other = open(&surfaces, "sub-other", "client-b");
    let target = surfaces
        .register(
            &ui_client("client-a"),
            registration("sub-desk", "Mac · Chrome", UiSurfaceKind::Desktop, 1),
        )
        .unwrap();
    surfaces
        .register(
            &ui_client("client-b"),
            registration("sub-other", "Office", UiSurfaceKind::Desktop, 2),
        )
        .unwrap();

    let call = surfaces.call(
        &target,
        agent(),
        "app.open",
        json!({"app": "vault"}),
        CALL_DEADLINE,
        never(),
    );
    let client = async {
        let (call_id, action) = next_call(&mut desk).await;
        assert_eq!(action, "app.open");
        surfaces
            .answer(
                &ui_client("client-a"),
                answer_ok(&call_id, json!({"opened": "vault"})),
            )
            .unwrap();
        call_id
    };
    let (result, call_id) = tokio::join!(call, client);
    assert_eq!(result.unwrap(), json!({"opened": "vault"}));
    assert!(
        other.events.try_recv().is_err(),
        "the other surface got nothing"
    );
    assert_eq!(
        surfaces
            .answer(&ui_client("client-a"), answer_ok(&call_id, Value::Null))
            .unwrap_err()
            .code,
        "unknown_ui_call",
        "an answered call is not answered twice"
    );

    let refused = surfaces.call(
        &target,
        agent(),
        "room.open",
        json!({"room": "x"}),
        CALL_DEADLINE,
        never(),
    );
    let client = async {
        let (call_id, _) = next_call(&mut desk).await;
        surfaces
            .answer(
                &ui_client("client-a"),
                AnswerUiActionRequest {
                    call_id,
                    ok: false,
                    value: None,
                    code: Some("room_not_found".into()),
                    message: Some("no Room x".into()),
                },
            )
            .unwrap();
    };
    let (result, ()) = tokio::join!(refused, client);
    assert_eq!(result.unwrap_err().code, "room_not_found");
}

#[tokio::test]
async fn a_closed_subscription_ends_its_call_gone_and_it_never_runs_again() {
    let surfaces = UiSurfaces::default();
    let mut stream = open(&surfaces, "sub-1", "client-a");
    let surface = surfaces
        .register(
            &ui_client("client-a"),
            registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 1),
        )
        .unwrap();
    let call = surfaces.call(
        &surface,
        agent(),
        "app.open",
        json!({"app": "files"}),
        CALL_DEADLINE,
        never(),
    );
    let close = async {
        let (call_id, _) = next_call(&mut stream).await;
        drop(stream);
        call_id
    };
    let (result, call_id) = tokio::join!(call, close);
    assert_eq!(result.unwrap_err().code, "UI_CLIENT_GONE");
    assert_eq!(
        surfaces
            .answer(&ui_client("client-a"), answer_ok(&call_id, Value::Null))
            .unwrap_err()
            .code,
        "unknown_ui_call"
    );
    assert_eq!(surfaces.state(&surface).unwrap_err().code, "UI_CLIENT_GONE");
    assert_eq!(
        resolve(&surfaces, &UiTarget::default(), None)
            .unwrap_err()
            .code,
        "UI_CLIENT_NOT_OPEN",
        "a reloaded tab starts with no surface and no pending call"
    );
}

#[tokio::test]
async fn registering_again_mid_call_ends_the_old_call_gone() {
    let surfaces = UiSurfaces::default();
    let mut stream = open(&surfaces, "sub-1", "client-a");
    let surface = surfaces
        .register(
            &ui_client("client-a"),
            registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 1),
        )
        .unwrap();
    let call = surfaces.call(
        &surface,
        agent(),
        "app.open",
        json!({"app": "files"}),
        CALL_DEADLINE,
        never(),
    );
    let reload = async {
        next_call(&mut stream).await;
        surfaces
            .register(
                &ui_client("client-a"),
                registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 2),
            )
            .unwrap()
    };
    let (result, fresh) = tokio::join!(call, reload);
    assert_eq!(result.unwrap_err().code, "UI_CLIENT_GONE");
    assert_ne!(fresh, surface);
    assert!(
        stream.events.try_recv().is_err(),
        "the old call is not pushed again"
    );
}

#[tokio::test]
async fn a_call_past_its_deadline_is_withdrawn_from_the_surface() {
    let surfaces = UiSurfaces::default();
    let mut stream = open(&surfaces, "sub-1", "client-a");
    let surface = surfaces
        .register(
            &ui_client("client-a"),
            registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 1),
        )
        .unwrap();
    let result = surfaces
        .call(
            &surface,
            agent(),
            "app.open",
            json!({"app": "files"}),
            Duration::from_millis(50),
            never(),
        )
        .await;
    assert_eq!(result.unwrap_err().code, "deadline");
    let (call_id, _) = next_call(&mut stream).await;
    match stream.events.try_recv() {
        Ok(KernelEvent::UiActionCancelled {
            call_id: cancelled,
            code,
            ..
        }) => {
            assert_eq!(
                (cancelled.as_str(), code.as_str()),
                (call_id.as_str(), "deadline")
            );
        }
        other => panic!("expected ui_action_cancelled, got {other:?}"),
    }
    assert_eq!(
        surfaces
            .answer(&ui_client("client-a"), answer_ok(&call_id, Value::Null))
            .unwrap_err()
            .code,
        "unknown_ui_call"
    );
}

#[tokio::test]
async fn the_agents_stop_cancels_the_call_and_tells_the_surface() {
    let surfaces = UiSurfaces::default();
    let mut stream = open(&surfaces, "sub-1", "client-a");
    let surface = surfaces
        .register(
            &ui_client("client-a"),
            registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 1),
        )
        .unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let call = surfaces.call(
        &surface,
        agent(),
        "app.open",
        json!({"app": "files"}),
        CALL_DEADLINE,
        async {
            let _ = stopped.await;
        },
    );
    let person = async {
        let (call_id, _) = next_call(&mut stream).await;
        stop.send(()).unwrap();
        call_id
    };
    let (result, call_id) = tokio::join!(call, person);
    assert_eq!(result.unwrap_err().code, "CANCELLED");
    match stream.events.try_recv() {
        Ok(KernelEvent::UiActionCancelled {
            call_id: cancelled,
            code,
            ..
        }) => {
            assert_eq!(
                (cancelled.as_str(), code.as_str()),
                (call_id.as_str(), "CANCELLED")
            );
        }
        other => panic!("expected ui_action_cancelled, got {other:?}"),
    }
    // Nothing blocks the agent's next call.
    let next = surfaces.call(
        &surface,
        agent(),
        "app.open",
        json!({"app": "vault"}),
        CALL_DEADLINE,
        never(),
    );
    let client = async {
        let (call_id, _) = next_call(&mut stream).await;
        surfaces
            .answer(&ui_client("client-a"), answer_ok(&call_id, json!(true)))
            .unwrap();
    };
    let (result, ()) = tokio::join!(next, client);
    assert_eq!(result.unwrap(), json!(true));
}

#[test]
fn the_target_is_the_named_screen_else_the_origin_else_the_only_open_one() {
    let surfaces = UiSurfaces::default();
    let none = UiTarget::default();
    let error = resolve(&surfaces, &none, None).unwrap_err();
    assert_eq!(error.code, "UI_CLIENT_NOT_OPEN");

    let _a1 = open(&surfaces, "a1", "client-a");
    let _a2 = open(&surfaces, "a2", "client-a");
    let _b = open(&surfaces, "b", "client-b");
    let a_old = surfaces
        .register(
            &ui_client("client-a"),
            registration("a1", "Mac · Chrome", UiSurfaceKind::Desktop, 10),
        )
        .unwrap();
    let a_focused = surfaces
        .register(
            &ui_client("client-a"),
            registration("a2", "Mac · Chrome", UiSurfaceKind::Desktop, 20),
        )
        .unwrap();
    assert_eq!(
        resolve(&surfaces, &none, None).unwrap(),
        a_focused,
        "one client: its last focused tab"
    );
    let b = surfaces
        .register(
            &ui_client("client-b"),
            registration("b", "Office desktop", UiSurfaceKind::Desktop, 5),
        )
        .unwrap();

    assert_eq!(
        resolve(&surfaces, &none, Some("client-b")).unwrap(),
        b,
        "the origin client"
    );
    assert_eq!(
        resolve(&surfaces, &none, Some("client-a")).unwrap(),
        a_focused
    );
    surfaces
        .update_state(
            &ui_client("client-a"),
            UpdateUiStateRequest {
                surface_id: a_old.clone(),
                revision: 1,
                state: json!({"focused_at_ms": 30}),
            },
        )
        .unwrap();
    assert_eq!(
        resolve(&surfaces, &none, Some("client-a")).unwrap(),
        a_old,
        "focus moved to the other tab"
    );
    assert_eq!(
        surfaces
            .update_state(
                &ui_client("client-a"),
                UpdateUiStateRequest {
                    surface_id: a_old.clone(),
                    revision: 1,
                    state: json!({"focused_at_ms": 1})
                }
            )
            .unwrap(),
        1,
        "an equal revision is ignored"
    );
    assert_eq!(resolve(&surfaces, &none, Some("client-a")).unwrap(), a_old);

    let ambiguous = resolve(&surfaces, &none, None).unwrap_err();
    assert_eq!(ambiguous.code, "AMBIGUOUS_CLIENT");
    assert!(
        ambiguous.message.contains("Office desktop") && ambiguous.message.contains("Mac · Chrome")
    );

    let desktops: UiTarget = serde_json::from_value(json!({"kind": "desktop"})).unwrap();
    assert_eq!(
        resolve(&surfaces, &desktops, Some("client-a"))
            .unwrap_err()
            .code,
        "AMBIGUOUS_CLIENT"
    );
    let office: UiTarget = serde_json::from_value(json!({"name": "office desktop"})).unwrap();
    assert_eq!(resolve(&surfaces, &office, Some("client-a")).unwrap(), b);

    let phone: UiTarget = serde_json::from_value(json!({"kind": "phone"})).unwrap();
    let not_open = resolve(&surfaces, &phone, Some("client-b")).unwrap_err();
    assert_eq!(not_open.code, "UI_CLIENT_NOT_OPEN");
    assert!(
        not_open.message.contains("phone") && not_open.message.contains("Office desktop"),
        "{}",
        not_open.message
    );
    assert_eq!(
        resolve(&surfaces, &none, Some("client-gone"))
            .unwrap_err()
            .code,
        "UI_CLIENT_NOT_OPEN"
    );

    let clients = clients(&surfaces, Some("client-gone"));
    let rows = clients.as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows
        .iter()
        .any(|row| row["client"] == "client-a" && row["tabs"] == 2 && row["focused"] == true));
    assert!(rows.iter().any(|row| row["client"] == "client-gone"
        && row["live"] == false
        && row["origin"] == true));
}

#[test]
fn a_kind_is_matched_per_tab_like_a_name() {
    let surfaces = UiSurfaces::default();
    let _desk = open(&surfaces, "desk", "client-a");
    let _phone = open(&surfaces, "phone", "client-a");
    let _tablet = open(&surfaces, "tablet", "client-a");
    let desk = surfaces
        .register(
            &ui_client("client-a"),
            registration("desk", "Mac · Chrome", UiSurfaceKind::Desktop, 30),
        )
        .unwrap();
    let phone = surfaces
        .register(
            &ui_client("client-a"),
            registration("phone", "iPhone", UiSurfaceKind::Phone, 20),
        )
        .unwrap();
    let tablet = surfaces
        .register(
            &ui_client("client-a"),
            registration("tablet", "Mac · Chrome", UiSurfaceKind::Tablet, 10),
        )
        .unwrap();
    let target = |value: Value| -> UiTarget { serde_json::from_value(value).unwrap() };

    assert_eq!(
        resolve(&surfaces, &target(json!({"kind": "phone"})), None).unwrap(),
        phone,
        "a phone tab behind the front tab"
    );
    assert_eq!(
        resolve(&surfaces, &target(json!({"kind": "desktop"})), None).unwrap(),
        desk
    );
    assert_eq!(
        resolve(
            &surfaces,
            &target(json!({"name": "Mac · Chrome", "kind": "tablet"})),
            None
        )
        .unwrap(),
        tablet,
        "the tab matching both name and kind, not the front tab of that name"
    );
    assert_eq!(
        resolve(
            &surfaces,
            &target(json!({"name": "iPhone", "kind": "desktop"})),
            None
        )
        .unwrap_err()
        .code,
        "UI_CLIENT_NOT_OPEN",
        "no tab is both"
    );
    assert_eq!(
        resolve(&surfaces, &UiTarget::default(), None).unwrap(),
        desk,
        "unnamed: the front tab"
    );
}

#[test]
fn only_a_persons_connection_gives_a_prompt_an_origin() {
    use crate::local::{KernelConnectionClass, LocalDaemonRequest, SubmitPromptRequest};
    use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
    let surfaces = UiSurfaces::default();
    let note = |source: KernelCommandSource,
                caller: &KernelCaller,
                request: LocalDaemonRequest,
                accepted: &crate::local::LocalDaemonResponse| {
        let command = KernelCommand::from_local_request_with_caller(
            "cmd",
            source,
            caller.clone(),
            None,
            None,
            &request,
        );
        surfaces.note_prompt_origin(&command, &request, accepted);
    };
    let submit = |attachment: &str| {
        LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            session_id: "room".into(),
            attachment_id: attachment.into(),
            target_agent_id: None,
            prompt: "open the Vault".into(),
            attachments: Vec::new(),
        })
    };
    let accepted: crate::local::LocalDaemonResponse = serde_json::from_value(json!({"PromptSubmitted": {"session_id": "room",
        "outcome": {"Started": {"prompt": {"id": "p", "target_agent_id": "a", "status": "Running", "created_at_ms": 0, "updated_at_ms": 0}}}}}))
    .unwrap();
    let person = KernelCaller {
        client_id: Some("relay-client-7".into()),
        user_id: Some(PERSON.into()),
        connection_class: Some(KernelConnectionClass::Terminal),
        ..KernelCaller::default()
    };
    note(
        KernelCommandSource::RelayClient,
        &person,
        submit("att-person"),
        &accepted,
    );
    assert_eq!(
        surfaces.origin_client("att-person"),
        Some(ui_client("relay-client-7"))
    );

    let mut agent = person.clone();
    agent.connection_class = Some(KernelConnectionClass::KernelAgent);
    note(
        KernelCommandSource::RelayClient,
        &agent,
        submit("att-agent"),
        &accepted,
    );
    let mut metaagent = person.clone();
    metaagent.metaagent_id = Some("meta-1".into());
    note(
        KernelCommandSource::RelayClient,
        &metaagent,
        submit("att-meta"),
        &accepted,
    );
    // The person's local TUI or CLI: a Terminal connection, but never one that holds a UI surface.
    note(
        KernelCommandSource::LocalCli,
        &person,
        submit("att-tui"),
        &accepted,
    );
    note(
        KernelCommandSource::LocalIpc,
        &person,
        submit("att-ipc"),
        &accepted,
    );
    let mut kernel_owned = person;
    kernel_owned.connection_class = None;
    note(
        KernelCommandSource::RelayClient,
        &kernel_owned,
        submit("att-kernel"),
        &accepted,
    );
    for attachment in ["att-agent", "att-meta", "att-tui", "att-ipc", "att-kernel"] {
        assert_eq!(surfaces.origin_client(attachment), None, "{attachment}");
    }
}

#[tokio::test]
async fn only_the_owning_client_uses_its_subscription_surface_and_calls() {
    let surfaces = UiSurfaces::default();
    let mut stream = open(&surfaces, "sub-a", "client-a");
    let _foreign_stream = open(&surfaces, "sub-b", "client-b");
    assert_eq!(
        surfaces
            .open_stream("sub-a", &ui_client("client-b"), "key-client-b")
            .err()
            .unwrap()
            .code,
        "ui_surface_not_yours",
        "another subscriber cannot take over the id"
    );
    assert_eq!(
        surfaces
            .register(
                &ui_client("client-b"),
                registration("sub-a", "Stolen", UiSurfaceKind::Desktop, 1)
            )
            .unwrap_err()
            .code,
        "ui_surface_not_yours"
    );
    let surface = surfaces
        .register(
            &ui_client("client-a"),
            registration("sub-a", "Mac · Chrome", UiSurfaceKind::Desktop, 1),
        )
        .unwrap();
    let call = surfaces.call(
        &surface,
        agent(),
        "app.open",
        json!({"app": "files"}),
        CALL_DEADLINE,
        never(),
    );
    let clients = async {
        let (call_id, _) = next_call(&mut stream).await;
        let foreign = [
            surfaces
                .answer(&ui_client("client-b"), answer_ok(&call_id, json!("forged")))
                .unwrap_err(),
            surfaces
                .update_state(
                    &ui_client("client-b"),
                    UpdateUiStateRequest {
                        surface_id: surface.clone(),
                        revision: 9,
                        state: json!({}),
                    },
                )
                .unwrap_err(),
            surfaces
                .unregister(&ui_client("client-b"), &surface)
                .unwrap_err(),
            surfaces
                .register(
                    &ui_client("client-b"),
                    registration("sub-a", "Stolen", UiSurfaceKind::Desktop, 1),
                )
                .unwrap_err(),
        ];
        for refused in foreign {
            assert_eq!(refused.code, "ui_surface_not_yours");
        }
        surfaces
            .answer(&ui_client("client-a"), answer_ok(&call_id, json!("mine")))
            .unwrap();
    };
    let (result, ()) = tokio::join!(call, clients);
    assert_eq!(
        result.unwrap(),
        json!("mine"),
        "the owner's call was untouched by the foreign requests"
    );
    assert_eq!(surfaces.state(&surface).unwrap()["revision"], 0);
    surfaces
        .unregister(&ui_client("client-a"), &surface)
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn an_answer_that_meets_the_deadline_is_reported_as_run() {
    for _ in 0..32 {
        let surfaces = UiSurfaces::default();
        let mut stream = open(&surfaces, "sub-1", "client-a");
        let surface = surfaces
            .register(
                &ui_client("client-a"),
                registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 1),
            )
            .unwrap();
        let call = surfaces.call(
            &surface,
            agent(),
            "app.open",
            json!({"app": "files"}),
            Duration::from_millis(50),
            never(),
        );
        let client = async {
            let (call_id, _) = next_call(&mut stream).await;
            surfaces
                .answer(&ui_client("client-a"), answer_ok(&call_id, json!("ran")))
                .unwrap();
            tokio::time::advance(Duration::from_millis(100)).await;
        };
        let (result, ()) = tokio::join!(call, client);
        assert_eq!(
            result.unwrap(),
            json!("ran"),
            "the client ran it, so the agent must not hear deadline and retry"
        );
    }
}

#[tokio::test]
async fn the_deadline_counts_the_wait_for_the_screens_queue() {
    let surfaces = UiSurfaces::default();
    let mut stream = open(&surfaces, "sub-1", "client-a");
    let surface = surfaces
        .register(
            &ui_client("client-a"),
            registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 1),
        )
        .unwrap();
    let busy = surfaces.call(
        &surface,
        agent(),
        "app.open",
        json!({"app": "files"}),
        CALL_DEADLINE,
        never(),
    );
    let queued = async {
        let (first, _) = next_call(&mut stream).await;
        let waited = surfaces
            .call(
                &surface,
                agent(),
                "app.open",
                json!({"app": "vault"}),
                Duration::from_millis(100),
                never(),
            )
            .await;
        surfaces
            .answer(&ui_client("client-a"), answer_ok(&first, json!(1)))
            .unwrap();
        waited
    };
    let (first, waited) = tokio::join!(busy, queued);
    assert_eq!(first.unwrap(), json!(1));
    let waited = waited.unwrap_err();
    assert_eq!(waited.code, "deadline");
    assert!(waited.message.contains("did not run"), "{}", waited.message);
    assert!(
        stream.events.try_recv().is_err(),
        "the queued call was never pushed"
    );
}

#[tokio::test]
async fn a_call_already_stopped_or_out_of_time_is_never_pushed() {
    // The queue is free at once, so the Stop or the deadline arrives in the same poll as the turn.
    for _ in 0..16 {
        let surfaces = UiSurfaces::default();
        let mut stream = open(&surfaces, "sub-1", "client-a");
        let surface = surfaces
            .register(
                &ui_client("client-a"),
                registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 1),
            )
            .unwrap();
        let stopped = surfaces
            .call(
                &surface,
                agent(),
                "app.open",
                json!({"app": "files"}),
                CALL_DEADLINE,
                std::future::ready(()),
            )
            .await;
        assert_eq!(stopped.unwrap_err().code, "CANCELLED");
        let late = surfaces
            .call(
                &surface,
                agent(),
                "app.open",
                json!({"app": "files"}),
                Duration::ZERO,
                never(),
            )
            .await;
        assert_eq!(late.unwrap_err().code, "deadline");
        assert!(
            stream.events.try_recv().is_err(),
            "nothing was pushed, not even a cancel"
        );
    }
}

#[tokio::test]
async fn row908_browser_chrome_actions_are_declared_registered_and_schema_checked() {
    let expected = [
        "browser.tab_open",
        "browser.tab_show",
        "browser.tab_focus",
        "browser.tab_close",
        "browser.navigate",
        "browser.back",
        "browser.forward",
        "browser.reload",
        "browser.view",
    ];
    for name in expected {
        let action = declared(name);
        assert_eq!(
            action.input_schema["additionalProperties"],
            json!(false),
            "{name} must reject unknown properties"
        );
    }

    // A surface registering all 9 browser chrome actions succeeds and receives validated calls.
    let surfaces = UiSurfaces::default();
    let mut stream = open(&surfaces, "sub-browser", "client-a");
    let mut req = registration("sub-browser", "Desktop · Chrome", UiSurfaceKind::Desktop, 1);
    req.registrations = expected.into_iter().map(declared).collect();
    let surface_id = surfaces.register(&ui_client("client-a"), req).unwrap();

    // Missing required `url` on browser.navigate, invalid `mode` on browser.view, and unknown properties are refused by schema validation.
    let missing_url =
        chariox_app_package::v2::check_input(&declared("browser.navigate"), &json!({}))
            .unwrap_err();
    assert_eq!(missing_url.code, "invalid_input");

    let bad_view = chariox_app_package::v2::check_input(
        &declared("browser.view"),
        &json!({"mode": "invalid"}),
    )
    .unwrap_err();
    assert_eq!(bad_view.code, "invalid_input");

    let unknown_prop = chariox_app_package::v2::check_input(
        &declared("browser.tab_open"),
        &json!({"unknown_key": true}),
    )
    .unwrap_err();
    assert_eq!(unknown_prop.code, "invalid_input");

    chariox_app_package::v2::check_input(
        &declared("browser.tab_open"),
        &json!({"url": "https://example.com"}),
    )
    .unwrap();
    assert!(stream.events.try_recv().is_err());

    // Valid browser.tab_open call reaches the surface and returns its answer.
    let surfaces_bg = surfaces.clone();
    let surface_bg = surface_id.clone();
    let caller = tokio::spawn(async move {
        surfaces_bg
            .call(
                &surface_bg,
                agent(),
                "browser.tab_open",
                json!({"url": "https://example.com"}),
                CALL_DEADLINE,
                never(),
            )
            .await
    });
    let event = stream.events.recv().await.expect("pushed browser.tab_open");
    let call_id = match event {
        KernelEvent::UiActionRequested {
            call_id,
            action,
            input,
            ..
        } => {
            assert_eq!(action, "browser.tab_open");
            assert_eq!(input, json!({"url": "https://example.com"}));
            call_id
        }
        other => panic!("unexpected event: {other:?}"),
    };
    surfaces
        .answer(
            &ui_client("client-a"),
            answer_ok(&call_id, json!({"tab_id": "tab-1"})),
        )
        .unwrap();
    let outcome = caller.await.unwrap().unwrap();
    assert_eq!(outcome, json!({"tab_id": "tab-1"}));
}

#[tokio::test]
async fn switching_links_mid_call_keeps_the_surface_delivers_the_answer_and_runs_the_next_step_once(
) {
    let surfaces = UiSurfaces::with_detach_grace(Duration::from_secs(2));
    let mut old_stream = open(&surfaces, "sub-1", "client-a");
    let surface = surfaces
        .register(
            &ui_client("client-a"),
            registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 1),
        )
        .unwrap();

    // First action starts on sub-1, second waits in the surface's queue (like room.open -> room.star).
    let call_one = tokio::spawn({
        let surfaces = surfaces.clone();
        let surface = surface.clone();
        async move {
            surfaces
                .call(
                    &surface,
                    agent(),
                    "room.open",
                    json!({"room": "alpha"}),
                    CALL_DEADLINE,
                    never(),
                )
                .await
        }
    });
    let (call_one_id, call_one_action) = next_call(&mut old_stream).await;
    assert_eq!(call_one_action, "room.open");

    let call_two = tokio::spawn({
        let surfaces = surfaces.clone();
        let surface = surface.clone();
        async move {
            surfaces
                .call(
                    &surface,
                    agent(),
                    "app.open",
                    json!({"app": "files"}),
                    CALL_DEADLINE,
                    never(),
                )
                .await
        }
    });

    // Old link closes while room.open is running on the page.
    drop(old_stream);

    // Page finishes room.open and answers on the new control link before ui_surface finishes resuming.
    surfaces
        .answer(
            &ui_client("client-a"),
            answer_ok(&call_one_id, json!({"opened": true})),
        )
        .unwrap();
    assert_eq!(
        call_one.await.unwrap().unwrap(),
        json!({"opened": true}),
        "in-flight action gets its real answer instead of UI_CLIENT_GONE"
    );

    // Page opens sub-2 and resumes the same surface.
    let mut new_stream = open(&surfaces, "sub-2", "client-a");
    let mut resume_req = registration("sub-2", "Mac · Chrome", UiSurfaceKind::Desktop, 2);
    resume_req.resume_surface_id = Some(surface.clone());
    let resumed = surfaces
        .register(&ui_client("client-a"), resume_req)
        .unwrap();
    assert_eq!(
        resumed, surface,
        "surface id is preserved across link switch"
    );

    // Second queued action is pushed once on the new link (never re-pushing room.open).
    let (call_two_id, call_two_action) = next_call(&mut new_stream).await;
    assert_eq!(call_two_action, "app.open");
    assert_ne!(call_two_id, call_one_id);
    surfaces
        .answer(
            &ui_client("client-a"),
            answer_ok(&call_two_id, json!({"app": "files"})),
        )
        .unwrap();
    assert_eq!(call_two.await.unwrap().unwrap(), json!({"app": "files"}));
    assert!(new_stream.events.try_recv().is_err());
}

#[tokio::test]
async fn make_before_break_resume_transfers_surface_before_old_stream_drops() {
    let surfaces = UiSurfaces::with_detach_grace(Duration::from_millis(50));
    let mut old_stream = open(&surfaces, "sub-old", "client-a");
    let surface = surfaces
        .register(
            &ui_client("client-a"),
            registration("sub-old", "Mac · Chrome", UiSurfaceKind::Desktop, 1),
        )
        .unwrap();
    let call = tokio::spawn({
        let surfaces = surfaces.clone();
        let surface = surface.clone();
        async move {
            surfaces
                .call(
                    &surface,
                    agent(),
                    "room.open",
                    json!({"room": "beta"}),
                    CALL_DEADLINE,
                    never(),
                )
                .await
        }
    });
    let (call_id, _) = next_call(&mut old_stream).await;

    // New link subscribes and resumes BEFORE old_stream drops.
    let _new_stream = open(&surfaces, "sub-new", "client-a");
    let mut resume_req = registration("sub-new", "Mac · Chrome", UiSurfaceKind::Desktop, 2);
    resume_req.resume_surface_id = Some(surface.clone());
    assert_eq!(
        surfaces
            .register(&ui_client("client-a"), resume_req)
            .unwrap(),
        surface
    );

    // Dropping old_stream now must NOT detach or end the transferred surface.
    drop(old_stream);
    tokio::time::sleep(Duration::from_millis(120)).await;
    surfaces
        .answer(
            &ui_client("client-a"),
            answer_ok(&call_id, json!({"ok": 1})),
        )
        .unwrap();
    assert_eq!(call.await.unwrap().unwrap(), json!({"ok": 1}));
}

#[tokio::test]
async fn detached_surface_expires_when_page_does_not_return_and_foreign_client_cannot_resume_it() {
    let surfaces = UiSurfaces::with_detach_grace(Duration::from_millis(80));
    let mut stream = open(&surfaces, "sub-1", "client-a");
    let _foreign = open(&surfaces, "sub-b", "client-b");
    let surface = surfaces
        .register(
            &ui_client("client-a"),
            registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 1),
        )
        .unwrap();
    let call = tokio::spawn({
        let surfaces = surfaces.clone();
        let surface = surface.clone();
        async move {
            surfaces
                .call(
                    &surface,
                    agent(),
                    "room.open",
                    json!({"room": "gamma"}),
                    CALL_DEADLINE,
                    never(),
                )
                .await
        }
    });
    let _ = next_call(&mut stream).await;
    drop(stream);

    // Another client cannot resume client-a's detached surface.
    let mut stolen = registration("sub-b", "Stolen", UiSurfaceKind::Desktop, 2);
    stolen.resume_surface_id = Some(surface.clone());
    assert_eq!(
        surfaces
            .register(&ui_client("client-b"), stolen)
            .unwrap_err()
            .code,
        "ui_surface_not_yours"
    );

    // After detach grace expires without client-a returning, the call ends UI_CLIENT_GONE.
    let ended = tokio::time::timeout(Duration::from_secs(2), call)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ended.unwrap_err().code, "UI_CLIENT_GONE");
    assert_eq!(clients(&surfaces, None), json!([]));
}

#[tokio::test]
async fn resume_advances_revision_and_delivers_cancellations_from_while_detached() {
    let surfaces = UiSurfaces::with_detach_grace(Duration::from_secs(5));
    let mut old_stream = open(&surfaces, "sub-1", "client-a");
    let surface = surfaces
        .register(
            &ui_client("client-a"),
            registration("sub-1", "Mac · Chrome", UiSurfaceKind::Desktop, 1),
        )
        .unwrap();

    // Advance state to revision 1 before the link drops.
    let rev = surfaces
        .update_state(
            &ui_client("client-a"),
            UpdateUiStateRequest {
                surface_id: surface.clone(),
                revision: 1,
                state: json!({"view": "before"}),
            },
        )
        .unwrap();
    assert_eq!(rev, 1);

    // Start an in-flight call with a cancellable stop signal.
    let (stop_tx, mut stop_rx) = watch::channel(false);
    let call = tokio::spawn({
        let surfaces = surfaces.clone();
        let surface = surface.clone();
        async move {
            surfaces
                .call(
                    &surface,
                    agent(),
                    "room.open",
                    json!({"room": "alpha"}),
                    CALL_DEADLINE,
                    async move {
                        let _ = stop_rx.changed().await;
                    },
                )
                .await
        }
    });
    let (call_id, _) = next_call(&mut old_stream).await;

    // Link drops; while the surface is detached, the agent cancels the call.
    drop(old_stream);
    let _ = stop_tx.send(true);
    let cancelled = tokio::time::timeout(Duration::from_secs(2), call)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cancelled.unwrap_err().code, "CANCELLED");

    // Page reconnects with a changed state snapshot and resumes the same surface.
    let mut new_stream = open(&surfaces, "sub-2", "client-a");
    let mut resume_req = registration("sub-2", "Mac · Chrome", UiSurfaceKind::Desktop, 3);
    resume_req.resume_surface_id = Some(surface.clone());
    resume_req.state = json!({"view": "resumed"});
    let resumed = surfaces
        .register(&ui_client("client-a"), resume_req)
        .unwrap();
    assert_eq!(resumed, surface);

    // The cancellation that happened while detached is delivered immediately on the new stream.
    let cancel_event = tokio::time::timeout(Duration::from_secs(2), new_stream.events.recv())
        .await
        .unwrap()
        .unwrap();
    match cancel_event {
        KernelEvent::UiActionCancelled {
            surface_id,
            call_id: cancelled_id,
            code,
        } => {
            assert_eq!(surface_id, surface);
            assert_eq!(cancelled_id, call_id);
            assert_eq!(code, "CANCELLED");
        }
        other => panic!("expected UiActionCancelled, got {other:?}"),
    }

    // Kernel bumped revision to 2 on resume; the hub's next revision (3) is accepted (not dropped).
    let next_rev = surfaces
        .update_state(
            &ui_client("client-a"),
            UpdateUiStateRequest {
                surface_id: surface.clone(),
                revision: 3,
                state: json!({"view": "after-resume"}),
            },
        )
        .unwrap();
    assert_eq!(next_rev, 3);
    let snap = surfaces.state(&surface).unwrap();
    assert_eq!(snap["revision"], json!(3));
    assert_eq!(snap["state"], json!({"view": "after-resume"}));
}

#[test]
fn row_2572_page_protocol_only_explains_a_refusal() {
    let local = crate::local::LOCAL_DAEMON_PROTOCOL_VERSION;
    for (number, expected) in [
        (Some(json!(local - 1)), "reload the page"),
        (Some(json!(local + 1)), "update this machine"),
        (Some(json!(local)), "different versions"),
        (None, "different versions"),
        (Some(json!("1118")), "different versions"),
        (Some(json!(1118.5)), "different versions"),
        (Some(json!(false)), "different versions"),
        (Some(json!(-1)), "different versions"),
        (Some(json!(0)), "different versions"),
        (Some(json!(u64::MAX)), "different versions"),
    ] {
        let surfaces = UiSurfaces::default();
        let _stream = open(&surfaces, "sub", "client-a");
        let client = ui_client("client-a");
        let mut valid = registration("sub", "Desk", UiSurfaceKind::Desktop, 1);
        if let Some(value) = number {
            valid.state["page_protocol"] = value;
        }
        let mut bad = valid.clone();
        bad.registrations[0].input_schema = json!({"type": "object"});
        let rejected = surfaces.register(&client, bad).unwrap_err();
        assert_eq!(rejected.code, "ui_action_mismatch");
        let failed = resolve(&surfaces, &UiTarget::default(), Some("client-a")).unwrap_err();
        assert_eq!(failed.code, "UI_CLIENT_VERSION_MISMATCH");
        let listed = clients(&surfaces, Some("client-a"));
        for message in [
            rejected.message.as_str(),
            failed.message.as_str(),
            listed[0]["reason"].as_str().unwrap(),
        ] {
            let text = message.to_ascii_lowercase();
            assert!(text.contains(expected), "{text}");
            assert_eq!(text.contains("reload"), expected == "reload the page");
            assert_eq!(
                text.contains("update this machine"),
                expected == "update this machine"
            );
            if expected == "different versions" {
                assert!(!text.contains("older"), "{text}");
            }
        }
        if expected != "reload the page" {
            assert_ne!(listed[0]["action_required"], json!("reload_page"));
        }
        let id = surfaces.register(&client, valid).unwrap();
        assert!(surfaces.state(&id).unwrap()["state"]
            .get("page_protocol")
            .is_none());
        assert_eq!(
            resolve(&surfaces, &UiTarget::default(), Some("client-a")).unwrap(),
            id
        );
    }
}

#[test]
fn row_2572_conflicting_tabs_do_not_pick_a_direction() {
    let surfaces = UiSurfaces::default();
    let _a = open(&surfaces, "sub-a", "client-a");
    let _b = open(&surfaces, "sub-b", "client-a");
    let local = crate::local::LOCAL_DAEMON_PROTOCOL_VERSION;
    for (sub, number) in [("sub-a", local - 1), ("sub-b", local + 1)] {
        let mut bad = registration(sub, "Desk", UiSurfaceKind::Desktop, 1);
        bad.state["page_protocol"] = json!(number);
        bad.registrations[0].input_schema = json!({"type": "object"});
        let error = surfaces.register(&ui_client("client-a"), bad).unwrap_err();
        assert_eq!(error.code, "ui_action_mismatch");
    }
    let failure = resolve(&surfaces, &UiTarget::default(), Some("client-a")).unwrap_err();
    assert!(failure.message.contains("different versions"));
    assert!(clients(&surfaces, Some("client-a"))[0]["action_required"].is_null());
}

#[test]
fn row_2572_ui_action_mismatch_names_reload_and_resolve_reports_version_mismatch_not_none() {
    let surfaces = UiSurfaces::default();
    let stream = open(&surfaces, "sub-stale", "client-a");

    // Stale page sends an outdated schema for app.open on its open ui_surface subscription.
    let mut stale = registration("sub-stale", "Mac · Chrome", UiSurfaceKind::Desktop, 10);
    stale.state["page_protocol"] = json!(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION - 1);
    stale.registrations[0].input_schema = json!({"type": "object"});
    let register_err = surfaces
        .register(&ui_client("client-a"), stale)
        .unwrap_err();
    assert_eq!(register_err.code, "ui_action_mismatch");
    assert!(
        register_err.message.contains("app.open")
            && register_err.message.to_ascii_lowercase().contains("reload"),
        "ui_action_mismatch must explain the mismatch and tell caller to reload: {}",
        register_err.message
    );

    // An agent trying to open an App on the sender's screen must NOT be told "Open screens: none".
    let origin_err = resolve(&surfaces, &UiTarget::default(), Some("client-a")).unwrap_err();
    assert_eq!(origin_err.code, "UI_CLIENT_VERSION_MISMATCH");
    assert!(
        !origin_err.message.contains("Open screens: none")
            && origin_err.message.contains("Mac · Chrome")
            && origin_err.message.to_ascii_lowercase().contains("reload"),
        "origin resolve must report version mismatch and reload next step: {}",
        origin_err.message
    );

    // Without an origin (e.g. CLI/background turn), resolve also reports the open mismatched screen.
    let any_err = resolve(&surfaces, &UiTarget::default(), None).unwrap_err();
    assert_eq!(any_err.code, "UI_CLIENT_VERSION_MISMATCH");
    assert!(
        any_err.message.contains("Mac · Chrome")
            && any_err.message.to_ascii_lowercase().contains("reload"),
        "unnamed resolve must report version mismatch: {}",
        any_err.message
    );

    // Named target matching the mismatched screen reports version mismatch too.
    let named: UiTarget = serde_json::from_value(json!({"name": "Mac · Chrome"})).unwrap();
    let named_err = resolve(&surfaces, &named, None).unwrap_err();
    assert_eq!(named_err.code, "UI_CLIENT_VERSION_MISMATCH");
    assert!(
        named_err.message.to_ascii_lowercase().contains("reload"),
        "{}",
        named_err.message
    );

    // chariox.ui_clients surfaces the mismatched screen and required reload instead of a blank offline row.
    let listed = clients(&surfaces, Some("client-a"));
    let rows = listed.as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["client"], json!("client-a"));
    assert_eq!(rows[0]["name"], json!("Mac · Chrome"));
    assert_eq!(rows[0]["live"], json!(false));
    assert_eq!(rows[0]["origin"], json!(true));
    assert_eq!(rows[0]["action_required"], json!("reload_page"));
    assert!(
        rows[0]["mismatch"]
            .as_str()
            .is_some_and(|s| s.contains("app.open")),
        "clients row should explain the mismatch: {}",
        rows[0]
    );

    // Isolation: another person must not see alice's mismatched screen.
    let bob_err = surfaces
        .resolve(
            &UiTarget::default(),
            &UiAudience {
                origin: None,
                person: &|person: &str| person == "bob",
            },
        )
        .unwrap_err();
    assert_eq!(bob_err.code, "UI_CLIENT_NOT_OPEN");

    // Closing the stale tab clears the mismatch so resolve returns to UI_CLIENT_NOT_OPEN.
    drop(stream);
    let closed_err = resolve(&surfaces, &UiTarget::default(), Some("client-a")).unwrap_err();
    assert_eq!(closed_err.code, "UI_CLIENT_NOT_OPEN");

    // Reopening after reload with matching declarations registers cleanly and clears all mismatch reporting.
    let _fresh_stream = open(&surfaces, "sub-fresh", "client-a");
    let surface_id = surfaces
        .register(
            &ui_client("client-a"),
            registration("sub-fresh", "Mac · Chrome", UiSurfaceKind::Desktop, 20),
        )
        .unwrap();
    assert_eq!(
        resolve(&surfaces, &UiTarget::default(), Some("client-a")).unwrap(),
        surface_id
    );
    let fresh_rows = clients(&surfaces, Some("client-a"));
    assert_eq!(fresh_rows[0]["live"], json!(true));
    assert!(fresh_rows[0].get("mismatch").is_none());
}

#[test]
fn outdated_open_screen_refusal_names_older_web_version_and_clears_after_reload() {
    let surfaces = UiSurfaces::default();
    let _stream = open(&surfaces, "sub-old", "client-a");

    let mut differing = registration("sub-old", "Mac · Chrome", UiSurfaceKind::Desktop, 1);
    differing.state["page_protocol"] = json!(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION - 1);
    differing.registrations[0].input_schema = json!({"type": "object"});
    assert_eq!(
        surfaces
            .register(&ui_client("client-a"), differing)
            .unwrap_err()
            .code,
        "ui_action_mismatch"
    );

    // An agent targeting the open older screen gets an honest UI_CLIENT_VERSION_MISMATCH refusal instead of UI_CLIENT_NOT_OPEN.
    let error = resolve(&surfaces, &UiTarget::default(), Some("client-a")).unwrap_err();
    assert_eq!(
        error.code, "UI_CLIENT_VERSION_MISMATCH",
        "{}",
        error.message
    );
    assert!(
        error.message.contains("older web version") && error.message.contains("reload"),
        "{}",
        error.message
    );

    // Without origin, the person's only open client is still reported as outdated rather than absent.
    let error = resolve(&surfaces, &UiTarget::default(), None).unwrap_err();
    assert_eq!(
        error.code, "UI_CLIENT_VERSION_MISMATCH",
        "{}",
        error.message
    );

    // chariox.ui_clients reports the open screen as outdated with a clear reason.
    let listed = clients(&surfaces, Some("client-a"));
    let rows = listed.as_array().unwrap();
    assert_eq!(rows.len(), 1, "{listed}");
    assert_eq!(rows[0]["client"], json!("client-a"));
    assert_eq!(rows[0]["live"], json!(false));
    assert_eq!(rows[0]["outdated"], json!(true));
    assert!(
        rows[0]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("older web version")),
        "{listed}"
    );

    // Another person's turn never sees alice's outdated screen.
    let other_error = surfaces
        .resolve(
            &UiTarget::default(),
            &UiAudience {
                origin: None,
                person: &|person: &str| person == "bob",
            },
        )
        .unwrap_err();
    assert_eq!(other_error.code, "UI_CLIENT_NOT_OPEN");
    let other_clients = surfaces.clients(&UiAudience {
        origin: None,
        person: &|person: &str| person == "bob",
    });
    assert_eq!(other_clients, json!([]));

    // Once the page reloads and registers with the matching catalogue, the refusal clears.
    let surface_id = surfaces
        .register(
            &ui_client("client-a"),
            registration("sub-old", "Mac · Chrome", UiSurfaceKind::Desktop, 2),
        )
        .unwrap();
    assert_eq!(
        resolve(&surfaces, &UiTarget::default(), Some("client-a")).unwrap(),
        surface_id
    );
    let listed = clients(&surfaces, Some("client-a"));
    assert_eq!(listed.as_array().unwrap()[0]["live"], json!(true));
    assert!(listed.as_array().unwrap()[0].get("outdated").is_none());
}

#[test]
fn row_2572_reopened_stream_preserves_mismatch_with_other_screens_open() {
    let surfaces = UiSurfaces::default();
    let stale_stream = open(&surfaces, "sub-old-1", "client-old");
    let _other_a = open(&surfaces, "sub-other-a", "client-other-a");
    let _other_b = open(&surfaces, "sub-other-b", "client-other-b");
    surfaces
        .register(
            &ui_client("client-other-a"),
            registration("sub-other-a", "Mac · Safari", UiSurfaceKind::Desktop, 10),
        )
        .unwrap();
    surfaces
        .register(
            &ui_client("client-other-b"),
            registration("sub-other-b", "iPhone", UiSurfaceKind::Phone, 20),
        )
        .unwrap();

    let mut stale = registration("sub-old-1", "Linux · Chrome", UiSurfaceKind::Desktop, 1);
    stale.state["page_protocol"] = json!(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION - 1);
    stale.registrations[0].input_schema = json!({"type": "object"});
    assert_eq!(
        surfaces
            .register(&ui_client("client-old"), stale)
            .unwrap_err()
            .code,
        "ui_action_mismatch"
    );

    // Relay reconnect drops the old stream and opens a new ui_surface subscription; an older page
    // remembers the refusal on the same kernel process and does not send RegisterUiSurface again.
    drop(stale_stream);
    let _reopened_stream = open(&surfaces, "sub-old-2", "client-old");

    let err = resolve(&surfaces, &UiTarget::default(), Some("client-old")).unwrap_err();
    assert_eq!(err.code, "UI_CLIENT_VERSION_MISMATCH", "{}", err.message);
    assert!(
        err.message.contains("Linux · Chrome")
            && err.message.contains("older web version")
            && err.message.to_ascii_lowercase().contains("reload")
            && err
                .message
                .contains("Do not open it on another screen unless the person asks."),
        "{}",
        err.message
    );

    let listed = clients(&surfaces, Some("client-old"));
    let old_row = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["client"] == json!("client-old"))
        .expect("origin client listed");
    assert_eq!(old_row["live"], json!(false));
    assert_eq!(old_row["outdated"], json!(true));
    assert_eq!(old_row["action_required"], json!("reload_page"));
}

#[test]
fn row_2572_prompt_from_refused_client_without_stream_reports_version_mismatch() {
    let surfaces = UiSurfaces::default();
    let stale_stream = open(&surfaces, "sub-old-1", "client-old");
    let _other = open(&surfaces, "sub-other", "client-other");
    surfaces
        .register(
            &ui_client("client-other"),
            registration("sub-other", "Mac · Safari", UiSurfaceKind::Desktop, 10),
        )
        .unwrap();

    let mut stale = registration("sub-old-1", "Linux · Chrome", UiSurfaceKind::Desktop, 1);
    stale.state["page_protocol"] = json!(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION - 1);
    stale.registrations[0].input_schema = json!({"type": "object"});
    assert_eq!(
        surfaces
            .register(&ui_client("client-old"), stale)
            .unwrap_err()
            .code,
        "ui_action_mismatch"
    );

    // Explicit unsubscribe (e.g. client release/retain with remembered refusal) ends the stream.
    surfaces.end_subscription("sub-old-1");
    drop(stale_stream);

    // While no new prompt has come from the closed/unsubscribed client, it stays UI_CLIENT_NOT_OPEN.
    let closed_err = resolve(&surfaces, &UiTarget::default(), Some("client-old")).unwrap_err();
    assert_eq!(closed_err.code, "UI_CLIENT_NOT_OPEN");

    // When the person submits a prompt from that still-open older page without reopening ui_surface,
    // the kernel knows the refused page is open and tells the agent the true reload reason.
    surfaces.note_origin("att-old", &ui_client("client-old"));
    let err = resolve(&surfaces, &UiTarget::default(), Some("client-old")).unwrap_err();
    assert_eq!(err.code, "UI_CLIENT_VERSION_MISMATCH", "{}", err.message);
    assert!(
        err.message.contains("Linux · Chrome")
            && err.message.contains("older web version")
            && err.message.to_ascii_lowercase().contains("reload")
            && err
                .message
                .contains("Do not open it on another screen unless the person asks."),
        "{}",
        err.message
    );

    let listed = clients(&surfaces, Some("client-old"));
    let old_row = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["client"] == json!("client-old"))
        .expect("origin client listed");
    assert_eq!(old_row["outdated"], json!(true));
    assert_eq!(old_row["action_required"], json!("reload_page"));

    // After the person reloads the page and registers cleanly, the refusal clears.
    let _fresh = open(&surfaces, "sub-fresh", "client-old");
    let surface_id = surfaces
        .register(
            &ui_client("client-old"),
            registration("sub-fresh", "Linux · Chrome", UiSurfaceKind::Desktop, 20),
        )
        .unwrap();
    assert_eq!(
        resolve(&surfaces, &UiTarget::default(), Some("client-old")).unwrap(),
        surface_id
    );
}

#[test]
fn row_2572_decode_refusal_survives_stream_reopen() {
    let surfaces = UiSurfaces::default();
    let stale_stream = open(&surfaces, "sub-decode-1", "client-old");
    let state = json!({"page_protocol": crate::local::LOCAL_DAEMON_PROTOCOL_VERSION - 1});
    surfaces.note_registration_refusal(
        Some("sub-decode-1"),
        &ui_client("client-old"),
        Some("Linux · Chrome".into()),
        Some(UiSurfaceKind::Desktop),
        "unknown variant".into(),
        Some(&state),
    );
    drop(stale_stream);
    let _reopened = open(&surfaces, "sub-decode-2", "client-old");

    let err = resolve(&surfaces, &UiTarget::default(), Some("client-old")).unwrap_err();
    assert_eq!(err.code, "UI_CLIENT_OUTDATED", "{}", err.message);
    assert!(
        err.message.contains("Linux · Chrome")
            && err.message.contains("older web version")
            && err.message.to_ascii_lowercase().contains("reload"),
        "{}",
        err.message
    );
}
