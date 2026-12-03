//! A person-confirmed action's card through the real kernel state: the frame the kernel
//! writes, the preview the browser host finds itself, and the answers only a person may give.
use super::*;
use crate::local::AppConfirmationFrame;
use crate::runtime::state::room_cards::AgentInteractionAnswer;
use crate::runtime::state::tool_dispatch::app::view_agent::confirmation::checked_preview;

const TAB: &str = "host-tab-native-test";

fn frame() -> AppConfirmationFrame {
    AppConfirmationFrame {
        installation_id: APP.into(),
        app_id: "com.chariox.campaign".into(),
        app_name: "Campaign".into(),
        publisher_id: "com.chariox".into(),
        publisher_name: "Chariox".into(),
        action_name: "pay".into(),
        input: String::new(),
        preview: None,
    }
}

/// An owner's App Tab served by a fake browser controller that answers the card's
/// region requests and logs every request it gets.
async fn preview_rig() -> (Rig, ViewContext, std::path::PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let mut rig = rig_for_catalog(true);
    rig.grant().await;
    rig.stage_signed_v2_fixture();
    let view_id = rig.open_user_view(None);
    rig.start_signed_v2_fixture_worker().await;
    let origin = rig
        .runtime
        .app_control()
        .user_views()
        .get("alice", &view_id)
        .unwrap()
        .1
        .origin;
    let log = rig.root.join("confirmation-requests.log");
    let controller = rig.root.join("confirmation-controller.sh");
    std::fs::write(
        &controller,
        format!(
            r#"#!/bin/sh
while IFS= read -r request; do
  id=${{request#*:}}; id=${{id%%,*}}
  printf '%s\n' "$request" >> '{log}'
  case "$request" in
    *'"method":"health"'*) printf '{{"id":%s,"ok":true,"result":{{"state":"ready","process_id":%s,"diagnostic_code":null}}}}\n' "$id" "$$" ;;
    *'"release":true'*) printf '{{"id":%s,"ok":true,"result":{{"released":true}}}}\n' "$id" ;;
    *'"popup_region"'*)
      case "$request" in *'"after"'*) sleep 1 ;; esac
      printf '{{"id":%s,"ok":true,"result":{{"state":"present","region":{{"tab_id":"{TAB}","ref":"backend:42","generation":1,"document_id":"doc-1","origin":"{origin}","rect":{{"x":0,"y":0,"width":480,"height":120}},"viewport_width":1280,"viewport_height":800}}}}}}\n' "$id" ;;
    *) printf '{{"id":%s,"ok":true,"result":{{}}}}\n' "$id" ;;
  esac
done
"#,
            log = log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&controller, std::fs::Permissions::from_mode(0o700)).unwrap();
    let host = rig.runtime.kernel_browser_host_for_test();
    host.install_fixture_backend("alice", &controller, &rig.root);
    host.protected_request(
        "alice",
        None,
        "host.browser",
        json!({"op":"start"}),
        json!({"values":[],"targets":[],"unknown":false}),
    )
    .unwrap();
    let context = rig.runtime.view_context(&rig.agent, TAB).await.unwrap();
    (rig, context, log)
}

async fn pending_confirmation(rig: &Rig) -> crate::session::RuntimeInteraction {
    for _ in 0..400 {
        let session = rig
            .runtime
            .owned
            .session_store
            .get_session(&rig.session)
            .unwrap();
        if let Some(found) = session
            .active_interactions()
            .iter()
            .find(|i| i.id().starts_with("app-confirm-"))
        {
            return found.clone();
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("the person was not asked to confirm");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_card_carries_the_kernels_frame_and_the_hosts_own_preview_and_confirm_lets_the_action_on(
) {
    let (rig, context, log) = preview_rig().await;
    let input = json!({"amount": 1200});
    let ask =
        rig.runtime
            .ask_person_to_confirm(rig.run.id(), &rig.agent, &context, frame(), &input);
    let (outcome, ()) = tokio::join!(ask, async {
        let card = pending_confirmation(&rig).await;
        let shown = card
            .app_confirmation()
            .expect("the card has the kernel's frame");
        assert_eq!(
            AppConfirmationFrame {
                input: String::new(),
                ..shown.clone()
            },
            frame()
        );
        assert_eq!(shown.input, "{\n  \"amount\": 1200\n}");
        let region = &card
            .view()
            .expect("the preview is the card's protected region")
            .browser_region;
        assert_eq!(
            (region.tab_id.as_str(), region.reference.as_str()),
            (TAB, "backend:42")
        );
        let choices: Vec<_> = card.choices().iter().map(|c| c.id()).collect();
        assert_eq!(
            choices,
            ["confirm", "cancel"],
            "no session or lasting approval is offered"
        );
        assert_eq!(card.default_on_timeout(), Some("cancel"));
        assert!(
            card.message().ends_with("Input:\n{\n  \"amount\": 1200\n}"),
            "{}",
            card.message()
        );
        rig.runtime
            .resolve_runtime_interaction(&rig.session, card.id(), "confirm", None)
            .await
            .unwrap();
    });
    outcome.expect("the person's Confirm lets this one action on");
    let requests = std::fs::read_to_string(&log).unwrap();
    let first = requests
        .lines()
        .find(|line| line.contains(r#""app_confirmation":true"#))
        .unwrap();
    assert!(
        first.contains(r#""generation":1"#),
        "the Tab is named under its generation: {first}"
    );
    assert!(
        !first.contains(r#""ref""#),
        "the App and the agent name no element: {first}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_stops_the_action_and_says_nothing_ran() {
    let (rig, context, _log) = preview_rig().await;
    let input = json!({"amount": 1200});
    let ask =
        rig.runtime
            .ask_person_to_confirm(rig.run.id(), &rig.agent, &context, frame(), &input);
    let (outcome, ()) = tokio::join!(ask, async {
        let card = pending_confirmation(&rig).await;
        rig.runtime
            .resolve_runtime_interaction(&rig.session, card.id(), "cancel", None)
            .await
            .unwrap();
    });
    let declined = outcome.unwrap_err();
    assert_eq!(declined.code, "confirmation_declined");
    assert!(
        declined.message.contains("Nothing ran"),
        "{}",
        declined.message
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn neither_an_agent_nor_sudo_can_answer_the_card() {
    let (rig, context, _log) = preview_rig().await;
    let input = json!({"amount": 1200});
    let ask =
        rig.runtime
            .ask_person_to_confirm(rig.run.id(), &rig.agent, &context, frame(), &input);
    let (outcome, ()) = tokio::join!(ask, async {
        let card = pending_confirmation(&rig).await;
        for answer in [
            AgentInteractionAnswer::Holder(rig.agent.id()),
            AgentInteractionAnswer::Owner(rig.agent.id()),
        ] {
            let refused = rig.runtime.owned.resolve_runtime_interaction_routed(
                &rig.session,
                card.id(),
                "confirm",
                None,
                Some("alice"),
                false,
                None,
                false,
                false,
                None,
                Some(answer),
            );
            assert!(refused.is_err(), "an agent confirmed a person's card");
        }
        assert!(
            rig.runtime
                .sudo_native_permission_resolution(&rig.session, &card, None)
                .is_none(),
            "/sudo must not stand in for the person"
        );
        pending_confirmation(&rig).await;
        rig.runtime
            .resolve_runtime_interaction(&rig.session, card.id(), "cancel", None)
            .await
            .unwrap();
    });
    assert_eq!(outcome.unwrap_err().code, "confirmation_declined");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn simultaneous_confirm_and_cancel_settle_once() {
    let (rig, context, _log) = preview_rig().await;
    let input = json!({"amount": 1200});
    let ask =
        rig.runtime
            .ask_person_to_confirm(rig.run.id(), &rig.agent, &context, frame(), &input);
    let (outcome, ()) = tokio::join!(ask, async {
        let card = pending_confirmation(&rig).await;
        let answers: Vec<_> = ["confirm", "cancel"]
            .into_iter()
            .map(|choice| {
                let (runtime, session, id) = (
                    rig.runtime.clone(),
                    rig.session.clone(),
                    card.id().to_owned(),
                );
                tokio::spawn(async move {
                    runtime
                        .resolve_runtime_interaction(&session, &id, choice, None)
                        .await
                })
            })
            .collect();
        let mut accepted = 0;
        for answer in answers {
            accepted += usize::from(answer.await.unwrap().is_ok());
        }
        assert_eq!(accepted, 1, "exactly one answer settles a one-shot card");
    });
    // Whichever answer won, the action ran at most once: a confirm is Ok, a cancel is declined.
    assert!(matches!(
        outcome.as_ref().map_err(|e| e.code.as_str()),
        Ok(()) | Err("confirmation_declined")
    ));
}

#[tokio::test]
async fn an_action_that_needs_a_person_never_runs_in_a_view_without_a_tab() {
    let mut rig = rig();
    rig.grant().await;
    let mut declared = declared();
    declared.push(action("pay", UiActionEffect::PersonConfirmed));
    let context = rig.context(declared);
    let refused = rig
        .runtime
        .invoke_declared(
            rig.run.id(),
            &rig.agent,
            &context,
            "pay",
            json!({"text": "1200"}),
        )
        .await
        .unwrap_err();
    assert_eq!(
        refused.code, "confirmation_unavailable",
        "{}",
        refused.message
    );
    let session = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session)
        .unwrap();
    assert!(session
        .active_interactions()
        .iter()
        .all(|i| !i.id().starts_with("app-confirm-")));
}

fn rows() -> Vec<crate::local::AppConfirmationPreviewRow> {
    [
        "Repository|charioxai/drill",
        "Pull request|#7 Add a README",
        "Method|squash",
    ]
    .iter()
    .map(|row| {
        let (label, value) = row.split_once('|').unwrap();
        crate::local::AppConfirmationPreviewRow {
            label: label.into(),
            value: value.into(),
        }
    })
    .collect()
}

fn backend_context(rig: &Rig) -> ViewContext {
    let mut context = rig.context(declared());
    context.host = ViewHost::Backend { changes: false };
    context
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_backend_served_view_asks_on_a_card_with_the_apps_rows_and_no_app_tab() {
    let mut rig = rig();
    rig.grant().await;
    let context = backend_context(&rig);
    let input = json!({"repo": "charioxai/drill", "number": 7});
    let mut with_rows = frame();
    with_rows.preview = Some(rows());
    let ask = rig.runtime.ask_person_to_confirm(
        rig.run.id(),
        &rig.agent,
        &context,
        with_rows.clone(),
        &input,
    );
    let (outcome, ()) = tokio::join!(ask, async {
        let card = pending_confirmation(&rig).await;
        let shown = card.app_confirmation().unwrap();
        assert_eq!(shown.preview, with_rows.preview);
        assert_eq!(
            serde_json::from_str::<Value>(&shown.input).unwrap(),
            input,
            "the card states the input the call carries"
        );
        assert!(card.view().is_none(), "no App Tab, no protected region");
        assert_eq!(
            card.choices().iter().map(|c| c.id()).collect::<Vec<_>>(),
            ["confirm", "cancel"]
        );
        assert!(card.message().contains("Input:\n"), "{}", card.message());
        rig.runtime
            .resolve_runtime_interaction(&rig.session, card.id(), "confirm", None)
            .await
            .unwrap();
    });
    outcome.expect("the person's Confirm lets the action on, with no App Tab open");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_backend_card_is_cancelled_like_any_other_and_an_agent_cannot_answer_it() {
    let mut rig = rig();
    rig.grant().await;
    let context = backend_context(&rig);
    let mut with_rows = frame();
    with_rows.preview = Some(rows());
    let input = json!({});
    let ask =
        rig.runtime
            .ask_person_to_confirm(rig.run.id(), &rig.agent, &context, with_rows, &input);
    let (outcome, ()) = tokio::join!(ask, async {
        let card = pending_confirmation(&rig).await;
        let refused = rig.runtime.owned.resolve_runtime_interaction_routed(
            &rig.session,
            card.id(),
            "confirm",
            None,
            Some("alice"),
            false,
            None,
            false,
            false,
            None,
            Some(AgentInteractionAnswer::Holder(rig.agent.id())),
        );
        assert!(refused.is_err(), "an agent confirmed a person's card");
        rig.runtime
            .resolve_runtime_interaction(&rig.session, card.id(), "cancel", None)
            .await
            .unwrap();
    });
    assert_eq!(outcome.unwrap_err().code, "confirmation_declined");
}

#[tokio::test]
async fn a_backend_served_view_that_cannot_show_its_rows_never_raises_a_card() {
    let mut rig = rig();
    rig.grant().await;
    let mut declared = declared();
    declared.push(action("pay", UiActionEffect::PersonConfirmed));
    let mut context = rig.context(declared);
    context.host = ViewHost::Backend { changes: false };
    let refused = rig
        .runtime
        .invoke_declared(
            rig.run.id(),
            &rig.agent,
            &context,
            "pay",
            json!({"text": "1"}),
        )
        .await;
    assert!(refused.is_err(), "no running backend answers the preview");
    let session = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session)
        .unwrap();
    assert!(session
        .active_interactions()
        .iter()
        .all(|i| !i.id().starts_with("app-confirm-")));
}

/// A live `/sudo` task for the rig agent's current turn, as the owner's `/sudo` prompt opens it.
fn sudo_task(rig: &Rig) {
    let session = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session)
        .unwrap();
    let prompt = rig
        .runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, rig.agent.id())
        .expect("the agent is mid-turn");
    let turn = crate::local::KernelSudoTurn {
        limit_grant: None,
        entry_id: "sudo:view-agent".into(),
        session_id: rig.session.clone(),
        agent_id: rig.agent.id().into(),
        owner_user_id: "alice".into(),
        terminal_id: "sudo-terminal".into(),
        requester: None,
        prompt_id: Some(prompt.id().into()),
        provider_run_id: Some(rig.run.id().into()),
        task_id: None,
        duration_minutes: 60,
        expires_at_ms: None,
        revision: 1,
        warning_sent: false,
        deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(3600)),
        placement: None,
    };
    assert!(rig.runtime.owned.prompt_state_owner.bind_sudo_turn(
        &session,
        rig.agent.id(),
        prompt.id(),
        &turn.entry_id
    ));
    rig.runtime
        .owned
        .sudo_turns
        .lock()
        .unwrap()
        .insert(turn.entry_id.clone(), turn);
}

/// What `invoke_declared` ends with for a person-confirmed action in a backend-served view,
/// and whether the person was asked on the way.
async fn confirmed_call_ends_with(rig: &Rig, context: &ViewContext) -> (String, bool) {
    let input = json!({"text": "1"});
    let invoke = rig
        .runtime
        .invoke_declared(rig.run.id(), &rig.agent, context, "pay", input);
    let (outcome, asked) = tokio::join!(invoke, async {
        let asked = tokio::time::timeout(
            std::time::Duration::from_millis(600),
            pending_confirmation(rig),
        )
        .await
        .is_ok();
        if asked {
            let card = pending_confirmation(rig).await;
            rig.runtime
                .resolve_runtime_interaction(&rig.session, card.id(), "cancel", None)
                .await
                .unwrap();
        }
        asked
    });
    (outcome.unwrap_err().code, asked)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sudo_task_that_authorizes_the_work_needs_no_confirmation_card() {
    let mut rig = rig();
    rig.grant().await;
    let mut declared = declared();
    declared.push(action("pay", UiActionEffect::PersonConfirmed));
    let mut context = rig.context(declared);
    context.host = ViewHost::Backend { changes: false };
    let (without, _) = confirmed_call_ends_with(&rig, &context).await;
    sudo_task(&rig);
    let (with, asked) = confirmed_call_ends_with(&rig, &context).await;
    assert!(!asked, "the task already authorizes the action: no card");
    // It reaches the backend, which this rig does not run; without the task it stops earlier.
    assert_ne!(with, without, "the call went past the confirmation step");
}

#[test]
fn a_backend_preview_is_bounded_plain_rows_and_nothing_else() {
    let ok = json!({"rows": [{"label": "Repository", "value": "o/r"}]});
    assert_eq!(checked_preview(ok).unwrap().len(), 1);
    let long = "x".repeat(401);
    let many: Vec<Value> = (0..13)
        .map(|n| json!({"label": format!("l{n}"), "value": "v"}))
        .collect();
    for bad in [
        json!(["rows"]),
        json!({}),
        json!({"rows": []}),
        json!({"rows": many}),
        json!({"rows": [{"label": "a", "value": "b"}], "html": "<b>"}),
        json!({"rows": [{"label": "a"}]}),
        json!({"rows": [{"label": "a", "value": "b", "style": "x"}]}),
        json!({"rows": [{"label": "", "value": "b"}]}),
        json!({"rows": [{"label": "a", "value": long}]}),
        json!({"rows": [{"label": "a", "value": "b\u{0}c"}]}),
        json!({"rows": [{"label": "a\nb", "value": "c"}]}),
        json!({"rows": [{"label": 1, "value": "c"}]}),
    ] {
        assert_eq!(
            checked_preview(bad.clone()).unwrap_err().code,
            "view_error",
            "{bad}"
        );
    }
}

/// The input the card states for `input`, asked in a backend-served view, then cancelled.
async fn card_input_for(input: Value) -> (String, String) {
    let mut rig = rig();
    rig.grant().await;
    let context = backend_context(&rig);
    let mut with_rows = frame();
    with_rows.preview = Some(rows());
    let ask =
        rig.runtime
            .ask_person_to_confirm(rig.run.id(), &rig.agent, &context, with_rows, &input);
    let (_declined, shown) = tokio::join!(ask, async {
        let card = pending_confirmation(&rig).await;
        rig.runtime
            .resolve_runtime_interaction(&rig.session, card.id(), "cancel", None)
            .await
            .unwrap();
        (
            card.app_confirmation().unwrap().input.clone(),
            card.message().to_owned(),
        )
    });
    shown
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_card_states_the_exact_input_in_stable_pretty_json() {
    let input = json!({"b": [1, {"z": true, "a": null}], "a": "é", "amount": 1200});
    let (shown, message) = card_input_for(input.clone()).await;
    assert_eq!(serde_json::from_str::<Value>(&shown).unwrap(), input);
    assert!(
        shown.starts_with("{\n  \"a\": \"é\",\n  \"amount\": 1200,\n  \"b\": ["),
        "sorted keys, two-space indent: {shown}"
    );
    assert!(message.ends_with(&format!("Input:\n{shown}")), "{message}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_card_preserves_agent_supplied_input_under_secret_shaped_keys_and_values() {
    let secret = "ghp_0123456789abcdefghijklmnopqrstuvwxyz";
    let input = json!({"note": "pay the invoice", "password": "hunter2", "header": format!("Bearer {secret}")});
    let (shown, message) = card_input_for(input.clone()).await;
    assert_eq!(serde_json::from_str::<Value>(&shown).unwrap(), input);
    for text in [&shown, &message] {
        assert!(
            text.contains("hunter2") && text.contains(secret) && !text.contains("[redacted"),
            "{text}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_oversize_input_is_cut_with_the_count_of_what_is_left_out() {
    let input = json!({"text": "é".repeat(5000)});
    let whole = serde_json::to_string_pretty(&input).unwrap();
    let (shown, _) = card_input_for(input).await;
    let (kept, note) = shown.rsplit_once("\n… ").expect("a note ends the cut text");
    assert!(
        whole.starts_with(kept) && kept.len() <= 4096,
        "{}",
        kept.len()
    );
    assert_eq!(note, format!("{} more bytes", whole.len() - kept.len()));
}

/// Installs a signed v2 WASM App whose backend serves `view_actions`, `view_state`,
/// `preview_pay`, `pay` (`person_confirmed` with `confirmationView: "preview_pay"`), and `verify_pin`.
fn install_signed_desktop_confirm_app(rig: &Rig, installation_id: &str) {
    use crate::durable_state::{
        app_installation_staging::AppVerifiedInstallationMutation as Install,
        app_publishers::AppPublisherMutation,
        apps::{AppRegistryMutation, AppRegistryOutcome},
    };
    use chariox_app_package::{v2::APP_WORLD, Limits, TrustedPublisher, VerificationPolicy};
    use chariox_app_runtime::{
        installation::{CapabilityApproval, CapabilityDecision, VerifiedInstallCandidate},
        publisher_trust::TrustDecision,
        release_store::{ReleaseStore, StageBudget},
    };
    use ed25519_dalek::SigningKey;
    use std::collections::BTreeMap;
    use std::path::Path;
    use wit_component::{dummy_module, embed_component_metadata, ComponentEncoder, StringEncoding};
    use wit_parser::{LiftLowerAbi, ManglingAndAbi, Resolve};

    static COMPONENT: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let component = COMPONENT.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/app-wit");
        let mut resolve = Resolve::default();
        resolve.push_dir(root.join("wit")).unwrap();
        let source = std::fs::read_to_string(root.join("tests/fixtures/v1.wit")).unwrap();
        let package = resolve.push_str("probe.wit", &source).unwrap();
        let world = resolve.select_world(&[package], Some("probe")).unwrap();
        let mut module = dummy_module(
            &resolve,
            world,
            ManglingAndAbi::Legacy(LiftLowerAbi::AsyncCallback),
        );
        embed_component_metadata(&mut module, &resolve, world, StringEncoding::UTF8, false)
            .unwrap();
        ComponentEncoder::default()
            .module(&module)
            .unwrap()
            .validate(true)
            .encode()
            .unwrap()
    });

    let signing_key = SigningKey::from_bytes(&[83; 32]);
    let publisher = TrustedPublisher {
        publisher_id: "com.desktop.confirm".into(),
        key_id: "confirm-key".into(),
        public_key: signing_key.verifying_key(),
    };
    let manifest = serde_json::from_value(json!({
        "schema": "chariox.app.v2",
        "appId": "com.desktop.confirm.billing",
        "version": "1.0.0",
        "publisher": {"id": "com.desktop.confirm", "keyId": "confirm-key", "name": "Desktop Billing"},
        "appContractVersion": 2,
        "resourcePolicy": "chariox.app.resources.v1",
        "world": APP_WORLD,
        "requiredFeatures": ["wasm-component", "ui-actions"],
        "runtime": {"engine": "wasm", "component": "runtime/app.wasm"},
        "build": {"language": "fixture", "toolchain": "wit-component 0.262.0", "sdkVersion": "1.0.0"},
        "ui": {"entry": "ui/index.html"},
        "tools": "schemas/tools.json",
        "uiActions": "schemas/ui-actions.json",
        "capabilities": {}
    }))
    .unwrap();
    let open_obj = json!({"type": "object", "additionalProperties": false});
    let pay_input = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["amount", "memo"],
        "properties": {
            "amount": {"type": "integer"},
            "memo": {"type": "string"}
        }
    });
    let verify_pin_input = json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "fieldHandle": {"type": "string"},
            "pin": {"type": "string"},
            "amount": {"type": "integer"}
        }
    });
    let files = BTreeMap::from([
        ("runtime/app.wasm".into(), component.clone()),
        (
            "ui/index.html".into(),
            b"<!doctype html><title>Desktop Billing</title>".to_vec(),
        ),
        (
            "schemas/tools.json".into(),
            serde_json::to_vec(&json!({
                "tools": [
                    {
                        "name": "view_actions",
                        "description": "List view actions",
                        "inputSchema": open_obj,
                        "outputSchema": {"type": "array"}
                    },
                    {
                        "name": "view_state",
                        "description": "Read view state",
                        "inputSchema": open_obj,
                        "outputSchema": {"type": "object"}
                    },
                    {
                        "name": "preview_pay",
                        "description": "Preview payment confirmation rows",
                        "inputSchema": pay_input,
                        "outputSchema": {"type": "object"}
                    },
                    {
                        "name": "pay",
                        "description": "Submit confirmed payment",
                        "inputSchema": pay_input,
                        "outputSchema": {"type": "object"}
                    },
                    {
                        "name": "verify_pin",
                        "description": "Verify PIN or order",
                        "inputSchema": verify_pin_input,
                        "outputSchema": {"type": "object"}
                    }
                ]
            }))
            .unwrap(),
        ),
        (
            "schemas/ui-actions.json".into(),
            serde_json::to_vec(&json!({
                "uiActions": [
                    {
                        "name": "pay",
                        "description": "Send wire transfer",
                        "inputSchema": pay_input,
                        "effect": "person_confirmed",
                        "confirmationView": "preview_pay"
                    },
                    {
                        "name": "verify_pin",
                        "description": "Verify PIN or order",
                        "inputSchema": verify_pin_input,
                        "effect": "read"
                    }
                ]
            }))
            .unwrap(),
        ),
    ]);
    let bytes =
        chariox_app_package::v2::pack(&manifest, &files, &signing_key, &[], &Limits::default())
            .unwrap();
    let store = &rig.runtime.owned.durable_state_store;
    store
        .mutate_app_publisher(
            "alice",
            AppPublisherMutation::Enroll {
                publisher: publisher.clone(),
                expected_revision: 0,
                decision: TrustDecision {
                    decision_id: "enroll-desktop-confirm".into(),
                    authority_ref: "kernel-test".into(),
                },
                now_ms: 1,
            },
        )
        .unwrap();
    let trust = store
        .trusted_app_publisher("alice", "com.desktop.confirm", "confirm-key")
        .unwrap();
    let verified = chariox_app_package::verify_app(
        &bytes,
        &VerificationPolicy::new(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION, vec![publisher]),
    )
    .unwrap();
    ReleaseStore::open_or_create(store.path())
        .unwrap()
        .stage(
            &verified,
            &bytes,
            StageBudget {
                max_stage_bytes: 1024 * 1024,
                reserved_bytes: 1024 * 1024,
                host_reserve_bytes: 1024 * 1024,
            },
        )
        .unwrap();
    let candidate = VerifiedInstallCandidate::from_verified(&verified, &trust).unwrap();
    let AppRegistryOutcome::Update(update) = store
        .mutate_verified_app_installation(
            "alice",
            Install::CreateAndStage {
                installation_id: installation_id.into(),
                candidate,
                now_ms: 2,
            },
        )
        .unwrap()
    else {
        panic!("expected staged installation");
    };
    for mutation in [
        AppRegistryMutation::Decide {
            token: update.token.clone(),
            decision: CapabilityDecision::Approved {
                approval: CapabilityApproval {
                    decision_id: "approve-desktop-confirm".into(),
                    authority_ref: "kernel-test".into(),
                },
            },
            now_ms: 3,
        },
        AppRegistryMutation::Quiesce {
            token: update.token.clone(),
            now_ms: 4,
        },
        AppRegistryMutation::MarkPrepared {
            token: update.token.clone(),
            now_ms: 5,
        },
    ] {
        store.mutate_app_installation("alice", mutation).unwrap();
    }
    store
        .mutate_verified_app_installation(
            "alice",
            Install::Commit {
                token: update.token,
                now_ms: 6,
            },
        )
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn desktop_vault_fill_delivers_to_trusted_chrome_masks_backend_view_state_and_preserves_unrelated_fields(
) {
    use crate::runtime::client_app_view_vault::{
        AppViewVaultScope, OwnerVaultFillRequest, VaultFieldKind, VAULT_MASK_PLACEHOLDER,
    };

    let mut rig = rig();
    rig.grant().await;
    let context = backend_context(&rig);

    let scope = AppViewVaultScope {
        owner_id: "alice".into(),
        installation_id: APP.into(),
        view_id: "desktop-view-1".into(),
        generation: context.binding.generation,
    };
    let vault = rig.runtime.app_control().client_view_vault();
    let pin_handle = vault
        .register_field_handle(&scope, "pin", VaultFieldKind::PaymentSecret)
        .unwrap();
    let token_handle = vault
        .register_field_handle(&scope, "api_token", VaultFieldKind::ApiToken)
        .unwrap();

    let pin_delivery = vault
        .resolve_fill_for_owner_delivery(OwnerVaultFillRequest {
            owner_id: "alice",
            field_handle: &pin_handle.field_handle,
            vault_credential_id: "vault://bank/pin",
            resolved_secret_value: "7",
            filling_agent_id: Some(rig.agent.id()),
        })
        .unwrap();
    let token_secret = "tok-desktop-vault-secret-99";
    let token_delivery = vault
        .resolve_fill_for_owner_delivery(OwnerVaultFillRequest {
            owner_id: "alice",
            field_handle: &token_handle.field_handle,
            vault_credential_id: "vault://bank/token",
            resolved_secret_value: token_secret,
            filling_agent_id: Some(rig.agent.id()),
        })
        .unwrap();

    // Trusted Desktop chrome receives the exact secrets; model receipts stay masked with attribution.
    assert_eq!(pin_delivery.owner_chrome_payload.secret_value(), "7");
    assert_eq!(
        token_delivery.owner_chrome_payload.secret_value(),
        token_secret
    );
    assert!(!format!("{:?}", token_delivery.owner_chrome_payload).contains(token_secret));
    assert_eq!(
        pin_delivery.model_tool_result.masked_placeholder,
        VAULT_MASK_PLACEHOLDER
    );
    assert!(pin_delivery.model_tool_result.claimed_agent_input);
    assert_eq!(
        pin_delivery.model_tool_result.filling_agent_id.as_deref(),
        Some(rig.agent.id())
    );

    let recorded = vault
        .attribution_for_handle(&pin_handle.field_handle)
        .expect("filling-agent attribution recorded");
    assert!(recorded.claimed_agent_input);
    assert_eq!(recorded.filling_agent_id.as_deref(), Some(rig.agent.id()));

    // Model-bound backend view_state passes through provenance-scoped masking.
    backend::test_backend::serve(
        &rig.session,
        "view_state",
        json!({
            "pin": "7",
            "api_token": token_secret,
            "count": "7",
            "field_7": "ok",
            "note": format!("Order 7 uses {token_secret}"),
            "inputs": [
                {"name": "pin", "value": "7"},
                {"name": "quantity", "value": "7"}
            ]
        }),
    );

    let observed = rig
        .runtime
        .backend_view_call(&context, ViewAgentCallKind::State, None, None)
        .await
        .unwrap();

    assert_eq!(observed["pin"], VAULT_MASK_PLACEHOLDER);
    assert_eq!(observed["api_token"], VAULT_MASK_PLACEHOLDER);
    assert_eq!(observed["inputs"][0]["value"], VAULT_MASK_PLACEHOLDER);
    assert_eq!(
        observed["note"],
        format!("Order 7 uses {VAULT_MASK_PLACEHOLDER}")
    );
    // Unrelated fields and JSON object keys matching the 1-character secret stay untouched.
    assert_eq!(observed["count"], "7");
    assert_eq!(observed["field_7"], "ok");
    assert_eq!(observed["inputs"][1]["value"], "7");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn desktop_person_confirmed_action_routes_confirmation_view_through_real_card_without_browser_tab(
) {
    use crate::runtime::client_app_view_vault::{
        AppViewVaultScope, OwnerVaultFillRequest, VaultFieldKind, VAULT_MASK_PLACEHOLDER,
    };

    const DESKTOP_APP: &str = "desktop-billing";
    let mut rig = rig_with_installation(false);
    install_signed_desktop_confirm_app(&rig, DESKTOP_APP);
    rig.agent = rig
        .runtime
        .grant_agent_extension(rig.agent.id(), ExtensionGrant::app(DESKTOP_APP), "alice")
        .await
        .unwrap();

    let context = rig
        .runtime
        .backend_view(&rig.agent, DESKTOP_APP)
        .await
        .unwrap()
        .expect("signed backend-served view resolved without browser Tab");
    assert!(matches!(context.host, ViewHost::Backend { .. }));

    // Fill a Desktop Vault secret so preview validation also proves Vault masking on the card.
    let scope = AppViewVaultScope {
        owner_id: "alice".into(),
        installation_id: DESKTOP_APP.into(),
        view_id: "desktop-billing-view".into(),
        generation: context.binding.generation,
    };
    let secret = "vault-wire-auth-7731";
    let vault = rig.runtime.app_control().client_view_vault();
    let handle = vault
        .register_field_handle(&scope, "auth_code", VaultFieldKind::PaymentSecret)
        .unwrap();
    vault
        .resolve_fill_for_owner_delivery(OwnerVaultFillRequest {
            owner_id: "alice",
            field_handle: &handle.field_handle,
            vault_credential_id: "vault://billing/auth",
            resolved_secret_value: secret,
            filling_agent_id: Some(rig.agent.id()),
        })
        .unwrap();

    backend::test_backend::serve(
        &rig.session,
        "view_actions",
        serde_json::to_value(&context.declared).unwrap(),
    );
    backend::test_backend::serve(
        &rig.session,
        "preview_pay",
        json!({
            "rows": [
                {"label": "Amount", "value": "$250"},
                {"label": "Auth", "value": format!("code={secret}")}
            ]
        }),
    );
    backend::test_backend::serve(&rig.session, "pay", json!({"settled": true}));

    let input = json!({"amount": 250, "memo": "Q4 hosting"});
    let invoke =
        rig.runtime
            .invoke_declared(rig.run.id(), &rig.agent, &context, "pay", input.clone());
    let (outcome, ()) = tokio::join!(invoke, async {
        let card = pending_confirmation(&rig).await;
        assert!(card.id().starts_with("app-confirm-"));
        assert!(
            card.view().is_none(),
            "Desktop confirmationView card must not require a browser Tab"
        );
        let frame = card
            .app_confirmation()
            .expect("registered card carries AppConfirmationFrame");
        assert_eq!(frame.installation_id, DESKTOP_APP);
        assert_eq!(frame.action_name, "pay");
        assert_eq!(serde_json::from_str::<Value>(&frame.input).unwrap(), input);
        let rows = frame
            .preview
            .as_ref()
            .expect("confirmationView rows attached to registered card");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].label, "Amount");
        assert_eq!(rows[0].value, "$250");
        assert_eq!(rows[1].label, "Auth");
        assert_eq!(rows[1].value, format!("code={VAULT_MASK_PLACEHOLDER}"));

        rig.runtime
            .resolve_runtime_interaction(&rig.session, card.id(), "confirm", None)
            .await
            .unwrap();
    });

    assert_eq!(
        outcome.expect("confirmed action ran"),
        json!({"settled": true})
    );
    assert_eq!(backend::test_backend::asked(&rig.session, "pay"), [input]);
    assert_eq!(
        backend::test_backend::approvals(&rig.session, "pay"),
        [true]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tabless_desktop_user_view_routes_app_view_invoke_to_signed_confirmation_view_and_real_card(
) {
    use crate::runtime::client_app_view_vault::{
        AppViewVaultScope, OwnerVaultFillRequest, VaultFieldKind, VAULT_MASK_PLACEHOLDER,
    };

    const DESKTOP_USER_APP: &str = "desktop-tabless-user";
    let mut rig = rig_with_installation(false);
    install_signed_desktop_confirm_app(&rig, DESKTOP_USER_APP);
    rig.agent = rig
        .runtime
        .grant_agent_extension(
            rig.agent.id(),
            ExtensionGrant::app(DESKTOP_USER_APP),
            "alice",
        )
        .await
        .unwrap();

    let generation = rig
        .runtime
        .owned
        .durable_state_store
        .get_app_installation("alice", DESKTOP_USER_APP)
        .unwrap()
        .generation;
    let binding = AppViewBinding {
        owner: "alice".into(),
        installation: DESKTOP_USER_APP.into(),
        generation,
        panel: Default::default(),
        logical_tab: None,
    };
    let user_views = rig.runtime.app_control().user_views().clone();
    // Open two tabless Desktop UserAppViews (`browser: None`) — no Chromium Tab exists.
    let filled_view = user_views
        .open("alice", binding.clone(), "desktop-filled")
        .unwrap();
    assert!(filled_view.browser.is_none());
    rig.runtime.app_control().views().register(
        &filled_view.view_id,
        &filled_view.view_id,
        binding.clone(),
    );

    let other_view = user_views
        .open("alice", binding.clone(), "desktop-other")
        .unwrap();
    assert!(other_view.browser.is_none());
    rig.runtime.app_control().views().register(
        &other_view.view_id,
        &other_view.view_id,
        binding.clone(),
    );

    // Confirm `view_context` binds the tabless `ViewHost::User` directly by `view_id`.
    let resolved_context = rig
        .runtime
        .view_context(&rig.agent, &filled_view.view_id)
        .await
        .unwrap();
    assert!(matches!(
        resolved_context.host,
        ViewHost::User {
            browser_target: None,
            browser_generation: None,
            ..
        }
    ));

    // Fill a 4-digit Vault PIN on `filled_view` ONLY.
    let vault = rig.runtime.app_control().client_view_vault();
    let filled_scope = AppViewVaultScope {
        owner_id: "alice".into(),
        installation_id: DESKTOP_USER_APP.into(),
        view_id: filled_view.view_id.clone(),
        generation,
    };
    let pin_handle = vault
        .register_field_handle(&filled_scope, "pin", VaultFieldKind::PaymentSecret)
        .unwrap();
    vault
        .resolve_fill_for_owner_delivery(OwnerVaultFillRequest {
            owner_id: "alice",
            field_handle: &pin_handle.field_handle,
            vault_credential_id: "vault://billing/pin",
            resolved_secret_value: "4829",
            filling_agent_id: Some(rig.agent.id()),
        })
        .unwrap();

    backend::test_backend::serve(
        &rig.session,
        "view_actions",
        serde_json::to_value(&resolved_context.declared).unwrap(),
    );
    backend::test_backend::serve(
        &rig.session,
        "preview_pay",
        json!({
            "rows": [
                {"label": "Amount", "value": "$250"},
                {"label": "PIN check", "value": "Invalid pin 4829 verified"}
            ]
        }),
    );
    backend::test_backend::serve(&rig.session, "pay", json!({"settled": true}));

    // Start directly from the real `chariox.app_view_invoke` tool call on the tabless Desktop view.
    let input = json!({"amount": 250, "memo": "pin 9999"});
    let invoke = rig.runtime.app_view_tool(
        &rig.run,
        &rig.agent,
        "chariox.app_view_invoke",
        json!({
            "view": filled_view.view_id,
            "action": "pay",
            "input": input,
        }),
    );
    let (outcome, ()) = tokio::join!(invoke, async {
        let card = pending_confirmation(&rig).await;
        assert!(card.id().starts_with("app-confirm-"));
        assert!(
            card.view().is_none(),
            "tabless Desktop UserAppView confirmation card must not require a browser Tab"
        );
        let frame = card
            .app_confirmation()
            .expect("registered card carries AppConfirmationFrame");
        assert_eq!(frame.installation_id, DESKTOP_USER_APP);
        assert_eq!(frame.action_name, "pay");
        // Owner sees the exact agent-supplied input verbatim.
        assert_eq!(serde_json::from_str::<Value>(&frame.input).unwrap(), input);
        let rows = frame
            .preview
            .as_ref()
            .expect("signed confirmationView preview rows attached");
        assert_eq!(rows[0].label, "Amount");
        assert_eq!(rows[0].value, "$250");
        assert_eq!(rows[1].label, "PIN check");
        assert_eq!(
            rows[1].value,
            format!("Invalid pin {VAULT_MASK_PLACEHOLDER} verified")
        );

        rig.runtime
            .resolve_runtime_interaction(&rig.session, card.id(), "confirm", None)
            .await
            .unwrap();
    });

    assert_eq!(
        outcome.expect("confirmed action ran via app_view_invoke"),
        json!({"settled": true})
    );
    assert_eq!(backend::test_backend::asked(&rig.session, "pay"), [input]);
    assert_eq!(
        backend::test_backend::approvals(&rig.session, "pay"),
        [true]
    );

    // Unrelated view (`other_view`) sharing field name `"pin"` keeps its unrelated value `"9999"` untouched.
    backend::test_backend::serve(
        &rig.session,
        "view_state",
        json!({"pin": "9999", "status": "ok"}),
    );
    let other_state = rig
        .runtime
        .app_view_tool(
            &rig.run,
            &rig.agent,
            "chariox.app_view_state",
            json!({ "view": other_view.view_id }),
        )
        .await
        .unwrap();
    assert_eq!(other_state["pin"], "9999");

    // Backend validation error on `filled_view` echoing the 4-digit PIN `"4829"` masks the PIN
    // while keeping unrelated numbers (`48290`) and unrelated error messages intact.
    backend::test_backend::serve_error(
        &rig.session,
        "view_state",
        "validation_error",
        "Invalid value for pin: 4829 (code 48290)",
    );
    let masked_err = rig
        .runtime
        .app_view_tool(
            &rig.run,
            &rig.agent,
            "chariox.app_view_state",
            json!({ "view": filled_view.view_id }),
        )
        .await
        .unwrap_err();
    assert_eq!(masked_err.code, "validation_error");
    assert_eq!(
        masked_err.message,
        format!("Invalid value for pin: {VAULT_MASK_PLACEHOLDER} (code 48290)")
    );

    // Value-only `app_view_state` error on `filled_view` masks the active Vault-filled PIN,
    // while `other_view` (no Vault fill in scope) keeps `"Order 4829 failed"` untouched.
    backend::test_backend::serve_error(
        &rig.session,
        "view_state",
        "validation_error",
        "Invalid value: 4829",
    );
    let value_only_state_err = rig
        .runtime
        .app_view_tool(
            &rig.run,
            &rig.agent,
            "chariox.app_view_state",
            json!({ "view": filled_view.view_id }),
        )
        .await
        .unwrap_err();
    assert_eq!(
        value_only_state_err.message,
        format!("Invalid value: {VAULT_MASK_PLACEHOLDER}")
    );

    backend::test_backend::serve_error(
        &rig.session,
        "view_state",
        "order_error",
        "Order 4829 failed",
    );
    let unrelated_err = rig
        .runtime
        .app_view_tool(
            &rig.run,
            &rig.agent,
            "chariox.app_view_state",
            json!({ "view": other_view.view_id }),
        )
        .await
        .unwrap_err();
    assert_eq!(unrelated_err.message, "Order 4829 failed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_tabless_desktop_user_view_cancels_in_flight_backend_call() {
    use chariox_app_package::{verify, VerificationPolicy};
    use chariox_app_runtime::{
        release_store::{ReleaseStore, StageBudget},
        worker_process::test_fixture::Mode,
    };

    let mut rig = rig_for_catalog(true);
    rig.grant().await;
    let store = rig.runtime.owned.durable_state_store.clone();
    let (bytes, publisher) = crate::durable_state::app_state::fixture_tool_package();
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
                max_stage_bytes: 1024 * 1024,
                reserved_bytes: 1024 * 1024,
                host_reserve_bytes: 1024 * 1024,
            },
        )
        .unwrap();
    let observations = rig
        .runtime
        .app_control()
        .lifecycle()
        .fixture_inbox_workers_with_mode(Mode::ToolStall);
    rig.runtime
        .app_control()
        .lifecycle()
        .start_active_blocking("alice", APP, tokio::runtime::Handle::current())
        .unwrap();

    let tool_name = store
        .active_app_event_catalog("alice", APP)
        .unwrap()
        .app_catalog()
        .tools()
        .next()
        .unwrap()
        .local_name
        .clone();
    let generation = store.get_app_installation("alice", APP).unwrap().generation;
    let binding = AppViewBinding {
        owner: "alice".into(),
        installation: APP.into(),
        generation,
        panel: Default::default(),
        logical_tab: None,
    };
    let user_views = rig.runtime.app_control().user_views().clone();
    let tabless_view = user_views
        .open("alice", binding.clone(), "desktop-cancel-test")
        .unwrap();
    assert!(tabless_view.browser.is_none());
    rig.runtime.app_control().views().register(
        &tabless_view.view_id,
        &tabless_view.view_id,
        binding.clone(),
    );

    let context = rig
        .runtime
        .view_context(&rig.agent, &tabless_view.view_id)
        .await
        .unwrap();
    assert!(matches!(
        context.host,
        ViewHost::User {
            browser_target: None,
            ..
        }
    ));

    let runtime = rig.runtime.clone();
    let ctx_for_call = context.clone();
    let call_task = tokio::spawn(async move {
        runtime
            .backend_view_call(
                &ctx_for_call,
                ViewAgentCallKind::Invoke,
                Some((&tool_name, json!({"text": "stalled"}))),
                None,
            )
            .await
    });

    // Wait until the stalling worker actually receives the in-flight tool invocation.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while observations
            .lock()
            .unwrap()
            .iter()
            .map(|o| o.tool_invocations())
            .sum::<u64>()
            == 0
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("in-flight backend tool call reached stalling worker");

    // Closing/forgetting the tabless Desktop UserAppView must immediately cancel the in-flight call.
    rig.runtime
        .forget_user_app_view("alice", &tabless_view.view_id);

    let outcome = tokio::time::timeout(std::time::Duration::from_secs(5), call_task)
        .await
        .expect("closing tabless Desktop view must cancel in-flight backend call promptly")
        .expect("call task joined");
    let err = outcome.expect_err("cancelled call must return error");
    assert_eq!(err.code, "CANCELLED");

    rig.runtime
        .app_control()
        .lifecycle()
        .stop_blocking("alice", APP)
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn browser_backed_app_installation_id_routes_to_browser_view_even_when_tabless_view_is_open()
{
    use std::os::unix::fs::PermissionsExt;

    // `rig_for_catalog(true)` + `stage_signed_v2_fixture()` installs a browser-backed App whose
    // signed catalog declares `echo` but NO backend `view_actions` / `view_state` tools.
    let mut rig = rig_for_catalog(true);
    rig.grant().await;
    rig.stage_signed_v2_fixture();
    rig.start_signed_v2_fixture_worker().await;

    let generation = rig.installation_generation();
    let binding = AppViewBinding {
        owner: "alice".into(),
        installation: APP.into(),
        generation,
        panel: Default::default(),
        logical_tab: None,
    };
    let user_views = rig.runtime.app_control().user_views().clone();
    // Open a tabless native UserAppView FIRST so it appears ahead of any browser-backed view in
    // `user_views.list("alice")`.
    let tabless_view = user_views
        .open("alice", binding.clone(), "native-tabless")
        .unwrap();
    assert!(tabless_view.browser.is_none());
    rig.runtime.app_control().views().register(
        &tabless_view.view_id,
        &tabless_view.view_id,
        binding.clone(),
    );

    // Also open a browser-backed UserAppView for the same installation.
    let browser_view_id = rig.open_user_view(None);
    let controller = rig.root.join("browser-routing-controller.sh");
    let registrations_json = serde_json::to_string(&json!([
        {
            "name": "verify_pin",
            "description": "Verify PIN or order",
            "effect": "read",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "amount": {"type": "integer"}
                }
            }
        }
    ]))
    .unwrap();
    std::fs::write(
        &controller,
        format!(
            r#"#!/bin/sh
while IFS= read -r request; do
  id=${{request#*:}}; id=${{id%%,*}}
  case "$request" in
    *'"method":"health"'*) printf '{{"id":%s,"ok":true,"result":{{"state":"ready","process_id":%s,"diagnostic_code":null}}}}\n' "$id" "$$" ;;
    *'"call":"state"'*) printf '{{"id":%s,"ok":true,"result":{{"ok":true,"value":{{"source":"browser-view"}}}}}}\n' "$id" ;;
    *'"call":"registrations"'*) printf '{{"id":%s,"ok":true,"result":{{"ok":true,"value":{regs}}}}}\n' "$id" ;;
    *'"call":"invoke"'*) printf '{{"id":%s,"ok":true,"result":{{"ok":true,"value":{{"invoked":"browser-view"}}}}}}\n' "$id" ;;
    *) printf '{{"id":%s,"ok":true,"result":{{}}}}\n' "$id" ;;
  esac
done
"#,
            regs = registrations_json
        ),
    )
    .unwrap();
    std::fs::set_permissions(&controller, std::fs::Permissions::from_mode(0o700)).unwrap();
    let host = rig.runtime.kernel_browser_host_for_test();
    host.install_fixture_backend("alice", &controller, &rig.root);
    host.protected_request(
        "alice",
        None,
        "host.browser",
        json!({"op":"start"}),
        json!({"values":[],"targets":[],"unknown":false}),
    )
    .unwrap();

    // Installation-ID handle must route to the browser-backed view, NOT the tabless view!
    let resolved = rig.runtime.view_context(&rig.agent, APP).await.unwrap();
    assert!(matches!(
        resolved.host,
        ViewHost::User {
            ref view_id,
            browser_target: Some(_),
            ..
        } if view_id == &browser_view_id
    ));

    let state = rig
        .runtime
        .app_view_tool(&rig.run, &rig.agent, STATE, json!({ "view": APP }))
        .await
        .expect("app_view_state routed to browser-backed view");
    assert_eq!(state, json!({ "source": "browser-view" }));

    // Invoking through the resolved browser-backed view routes to the browser controller
    // instead of failing on missing backend `view_actions` / `view_state` tools.
    let invoked = rig
        .runtime
        .view_call(
            &resolved,
            ViewAgentCallKind::Invoke,
            Some(("verify_pin", json!({ "amount": 42 }))),
            None,
        )
        .await
        .expect("app_view_invoke routed to browser-backed view");
    assert_eq!(invoked, json!({ "invoked": "browser-view" }));

    // `chariox.app_view_invoke` by installation ID also resolves the browser-backed view and
    // checks its signed declarations instead of failing on missing backend tools.
    let invoke_err = rig
        .runtime
        .app_view_tool(
            &rig.run,
            &rig.agent,
            INVOKE,
            json!({
                "view": APP,
                "action": "verify_pin",
                "input": { "amount": 42 },
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(invoke_err.code, "unknown_action");

    // Even when ONLY the tabless UserAppView remains open (browser UserAppView closed),
    // `bound_user_view` by installation ID skips the tabless view so Room browser routing stays intact.
    rig.runtime.forget_user_app_view("alice", &browser_view_id);
    assert!(
        rig.runtime
            .bound_user_view(&rig.agent, APP)
            .await
            .unwrap()
            .is_none(),
        "tabless UserAppView of a browser-backed App must not intercept installation-ID routing"
    );

    rig.runtime
        .app_control()
        .lifecycle()
        .stop_blocking("alice", APP)
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tabless_desktop_view_carries_vault_provenance_to_value_only_errors_and_formatted_results()
{
    use crate::runtime::client_app_view_vault::{
        AppViewVaultScope, OwnerVaultFillRequest, VaultFieldKind, VAULT_MASK_PLACEHOLDER,
    };

    const DESKTOP_PIN_APP: &str = "desktop-pin-provenance";
    let mut rig = rig_with_installation(false);
    install_signed_desktop_confirm_app(&rig, DESKTOP_PIN_APP);
    let store = &rig.runtime.owned.durable_state_store;

    rig.agent = rig
        .runtime
        .grant_agent_extension(
            rig.agent.id(),
            ExtensionGrant::app(DESKTOP_PIN_APP),
            "alice",
        )
        .await
        .unwrap();

    let generation = store
        .get_app_installation("alice", DESKTOP_PIN_APP)
        .unwrap()
        .generation;
    let binding = AppViewBinding {
        owner: "alice".into(),
        installation: DESKTOP_PIN_APP.into(),
        generation,
        panel: Default::default(),
        logical_tab: None,
    };
    let user_views = rig.runtime.app_control().user_views().clone();
    let filled_view = user_views
        .open("alice", binding.clone(), "pin-filled")
        .unwrap();
    let other_view = user_views
        .open("alice", binding.clone(), "pin-other")
        .unwrap();
    for view_id in [&filled_view.view_id, &other_view.view_id] {
        rig.runtime
            .app_control()
            .views()
            .register(view_id, view_id, binding.clone());
    }

    // Fill 4-digit PIN "4829" ONLY on `filled_view`.
    let vault = rig.runtime.app_control().client_view_vault();
    let filled_scope = AppViewVaultScope {
        owner_id: "alice".into(),
        installation_id: DESKTOP_PIN_APP.into(),
        view_id: filled_view.view_id.clone(),
        generation,
    };
    let pin_handle = vault
        .register_field_handle(&filled_scope, "pin", VaultFieldKind::PaymentSecret)
        .unwrap();
    vault
        .resolve_fill_for_owner_delivery(OwnerVaultFillRequest {
            owner_id: "alice",
            field_handle: &pin_handle.field_handle,
            vault_credential_id: "vault://pin/4829",
            resolved_secret_value: "4829",
            filling_agent_id: Some(rig.agent.id()),
        })
        .unwrap();

    let declared = rig
        .runtime
        .view_context(&rig.agent, &filled_view.view_id)
        .await
        .unwrap()
        .declared;
    backend::test_backend::serve(
        &rig.session,
        "view_actions",
        serde_json::to_value(&declared).unwrap(),
    );

    // (a) Value-only backend validation error (no field name/handle repeated in message)
    // returned from an invocation touching the Vault-filled handle or field masks `"4829"`.
    backend::test_backend::serve_error(
        &rig.session,
        "verify_pin",
        "validation_error",
        "Rejected value: 4829 (code 48290)",
    );
    let err_by_handle = rig
        .runtime
        .app_view_tool(
            &rig.run,
            &rig.agent,
            INVOKE,
            json!({
                "view": filled_view.view_id,
                "action": "verify_pin",
                "input": { "fieldHandle": pin_handle.field_handle },
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(
        err_by_handle.message,
        format!("Rejected value: {VAULT_MASK_PLACEHOLDER} (code 48290)")
    );

    let err_by_field_key = rig
        .runtime
        .app_view_tool(
            &rig.run,
            &rig.agent,
            INVOKE,
            json!({
                "view": filled_view.view_id,
                "action": "verify_pin",
                "input": { "pin": VAULT_MASK_PLACEHOLDER },
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(
        err_by_field_key.message,
        format!("Rejected value: {VAULT_MASK_PLACEHOLDER} (code 48290)")
    );

    // Non-Vault invocation on the same view preserves unrelated `"Order 4829 failed"` untouched.
    backend::test_backend::serve_error(
        &rig.session,
        "verify_pin",
        "order_error",
        "Order 4829 failed",
    );
    let non_vault_err = rig
        .runtime
        .app_view_tool(
            &rig.run,
            &rig.agent,
            INVOKE,
            json!({
                "view": filled_view.view_id,
                "action": "verify_pin",
                "input": { "amount": 250 },
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(non_vault_err.message, "Order 4829 failed");

    // Unrelated view (`other_view`) keeps unrelated `"9999"` untouched.
    backend::test_backend::serve_error(
        &rig.session,
        "verify_pin",
        "validation_error",
        "Rejected value: 9999",
    );
    let other_view_err = rig
        .runtime
        .app_view_tool(
            &rig.run,
            &rig.agent,
            INVOKE,
            json!({
                "view": other_view.view_id,
                "action": "verify_pin",
                "input": { "pin": "9999" },
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(other_view_err.message, "Rejected value: 9999");

    // (b) Structured JSON results with formatted text under a matching key or field descriptor
    // scrub `"4829"` (including adjacent-character formatting `"PIN4829"`) while leaving `"9999"`,
    // `"order_id": "4829"`, and unrelated descriptors untouched.
    backend::test_backend::serve(
        &rig.session,
        "view_state",
        json!({
            "pin": "PIN4829",
            "order_id": "4829",
            "fields": [
                { "name": "pin", "text": "Entered: 4829" },
                { "name": "pin", "text": "PIN4829" },
                { "name": "pin", "text": "Entered: 9999" },
                { "name": "order", "text": "Order 4829" }
            ]
        }),
    );
    let state = rig
        .runtime
        .app_view_tool(
            &rig.run,
            &rig.agent,
            STATE,
            json!({ "view": filled_view.view_id }),
        )
        .await
        .unwrap();
    assert_eq!(state["pin"], format!("PIN{VAULT_MASK_PLACEHOLDER}"));
    assert_eq!(state["order_id"], "4829");
    assert_eq!(
        state["fields"][0]["text"],
        format!("Entered: {VAULT_MASK_PLACEHOLDER}")
    );
    assert_eq!(
        state["fields"][1]["text"],
        format!("PIN{VAULT_MASK_PLACEHOLDER}")
    );
    assert_eq!(state["fields"][2]["text"], "Entered: 9999");
    assert_eq!(state["fields"][3]["text"], "Order 4829");

    // Value-only `app_view_state` error on `filled_view` masks `"4829"`, while `other_view`
    // remains untouched.
    backend::test_backend::serve_error(
        &rig.session,
        "view_state",
        "validation_error",
        "Invalid value: 4829 (code 48290)",
    );
    let state_err = rig
        .runtime
        .app_view_tool(
            &rig.run,
            &rig.agent,
            STATE,
            json!({ "view": filled_view.view_id }),
        )
        .await
        .unwrap_err();
    assert_eq!(
        state_err.message,
        format!("Invalid value: {VAULT_MASK_PLACEHOLDER} (code 48290)")
    );
    let other_state_err = rig
        .runtime
        .app_view_tool(
            &rig.run,
            &rig.agent,
            STATE,
            json!({ "view": other_view.view_id }),
        )
        .await
        .unwrap_err();
    assert_eq!(other_state_err.message, "Invalid value: 4829 (code 48290)");

    // Value-only JSON diagnostic result from an invocation touching the Vault-filled handle masks
    // `"4829"` in `"detail"` while leaving unrelated sibling keys (`"order_id": "4829"`) untouched.
    backend::test_backend::serve(
        &rig.session,
        "verify_pin",
        json!({
            "detail": "Rejected value: 4829",
            "order_id": "4829",
            "code": 48290,
            "entered": "9999"
        }),
    );
    let inv_result = rig
        .runtime
        .app_view_tool(
            &rig.run,
            &rig.agent,
            INVOKE,
            json!({
                "view": filled_view.view_id,
                "action": "verify_pin",
                "input": { "fieldHandle": pin_handle.field_handle },
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        inv_result["detail"],
        format!("Rejected value: {VAULT_MASK_PLACEHOLDER}")
    );
    assert_eq!(inv_result["order_id"], "4829");
    assert_eq!(inv_result["code"], 48290);
    assert_eq!(inv_result["entered"], "9999");

    // Same-view regression: after an earlier Vault fill on `"pin"` (`"4829"`), a manual action
    // input `{"pin": "9999"}` must NOT activate the earlier Vault record, so both `"order_id": "4829"`
    // and `"pin": "9999"` in the result remain completely unmasked.
    backend::test_backend::serve(
        &rig.session,
        "verify_pin",
        json!({ "order_id": "4829", "pin": "9999" }),
    );
    let manual_result = rig
        .runtime
        .app_view_tool(
            &rig.run,
            &rig.agent,
            INVOKE,
            json!({
                "view": filled_view.view_id,
                "action": "verify_pin",
                "input": { "pin": "9999" },
            }),
        )
        .await
        .unwrap();
    assert_eq!(manual_result["order_id"], "4829");
    assert_eq!(manual_result["pin"], "9999");
}
