// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2823: an agent of the owner without a grant for the App uses the person's App views as their
//! Assistant does, here and from another machine of the owner. It never counts as the person: their
//! switches hold for it. On a guest's words it gets none of it.
use super::outside_agent::{call, fixture as with_app, Fixture};
use super::remote_assistant::{in_the_inbox, owner, person_answers};
use super::*;
use crate::local::test_support::{outside_agent_there, owners_agent_there};
use crate::local::{AppAgentRuleChange, LocalDaemonRequest};
use crate::runtime::state::tool_dispatch::app::view_agent::backend::test_backend;
use crate::runtime::user_app_views::CLIENT_LEASE;
use crate::transport::relay_client::forwarded_answer_to;

/// The owner's agent, by where it runs.
#[derive(Clone, Copy, Debug)]
enum On {
    ThisMachine,
    AnotherMachine,
}

/// `Err` too when the kernel answers that the App cannot be used.
async fn ask(f: &Fixture, on: On, guest: bool, request: Value) -> Result<Value, String> {
    match on {
        On::ThisMachine => f
            .rig
            .router
            .dispatch_authenticated_runtime_tool_call(
                f.rig.run.runtime_mcp_auth_token().unwrap(),
                "chariox_kernel_request",
                json!({ "request": request }),
            )
            .await
            .map_err(|error| error.to_string())
            .and_then(|answer| {
                if answer.ok {
                    Ok(answer.payload)
                } else {
                    Err(answer.payload.to_string())
                }
            }),
        On::AnotherMachine => {
            forwarded_answer_to(
                &f.rig.router,
                "alice",
                &owners_agent_there(Some(!guest)),
                &format!("forwarded-{:016x}", rand::random::<u64>()),
                serde_json::from_value(request).unwrap(),
            )
            .await
        }
    }
}

async fn open(f: &Fixture, on: On) -> String {
    let opened = ask(
        f,
        on,
        false,
        json!({"OpenUserAppView": {"installation_id": APP}}),
    )
    .await
    .unwrap_or_else(|error| panic!("{on:?}: {error}"));
    opened["UserAppViewOpened"]["view"]["view_id"]
        .as_str()
        .unwrap_or_else(|| panic!("{on:?}: {opened}"))
        .to_owned()
}

fn answered(answer: &Value) -> Value {
    answer["UserAppViewCallResult"]["result"].clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_of_the_owner_uses_the_persons_app_views_and_never_on_a_guests_words() {
    for on in [On::ThisMachine, On::AnotherMachine] {
        let f = with_app();
        assert!(
            !f.rig
                .agent
                .has_extension_grant(crate::extension::ExtensionKind::App, APP),
            "it has no grant of its own"
        );
        let view = open(&f, on).await;
        test_backend::serve(&view, "calendar_list", json!({"events": []}));
        let requests = [
            json!({"ListUserAppViews": {}}),
            json!({"InspectAppView": {"session_id": "", "target_id": view}}),
            call(&view, "calendar_list"),
        ];
        let mut answers = Vec::new();
        for request in &requests {
            answers.push(ask(&f, on, false, request.clone()).await.unwrap());
        }
        assert!(
            answers[0].to_string().contains(&view),
            "{on:?}: {answers:?}"
        );
        assert_eq!(answers[1]["AppViewInspected"]["installation_id"], APP);
        assert_eq!(
            answered(&answers[2]),
            json!({"events": []}),
            "{on:?}: {answers:?}"
        );
        let lease = answered(
            &ask(&f, on, false, call(&view, "chariox.lease"))
                .await
                .unwrap(),
        );
        assert!(
            lease["lease_ms"].as_u64().unwrap() > CLIENT_LEASE.as_millis() as u64,
            "{on:?}: it has no client that keeps the view: {lease}"
        );

        f.rig
            .runtime
            .note_someone_writes(
                &f.rig.session,
                f.rig.agent.id(),
                Ok((crate::session::PromptWriter::Guest, None)),
            )
            .expect("the agent has a turn to write into");
        for request in requests.into_iter().chain([
            json!({"OpenUserAppView": {"installation_id": APP}}),
            json!({"CloseUserAppView": {"view_id": view}}),
        ]) {
            assert!(
                ask(&f, on, true, request.clone()).await.is_err(),
                "{on:?}, on a guest's words: {request}"
            );
        }
        assert_eq!(test_backend::asked(&view, "calendar_list").len(), 1);
    }
}

/// What an App's window lets it do is still the person's to say.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_persons_switches_hold_for_an_agent_without_a_grant() {
    for on in [On::ThisMachine, On::AnotherMachine] {
        let f = with_app();
        f.rules(Some(AppAgentRuleChange::Switch {
            group: "danger".into(),
            value: AgentSwitch::Off,
        }))
        .await;
        let view = open(&f, on).await;
        test_backend::serve(&view, "calendar_wipe", json!({"wiped": true}));
        let refused = ask(&f, on, false, call(&view, "calendar_wipe"))
            .await
            .unwrap();
        assert_eq!(
            refused["UserAppViewCallResult"]["error"]["code"], "TURNED_OFF",
            "{on:?}: {refused}"
        );
        assert!(test_backend::asked(&view, "calendar_wipe").is_empty());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_on_another_machine_asks_on_a_card_that_names_it() {
    let f = with_app();
    f.ask_before_wiping().await;
    let view = open(&f, On::AnotherMachine).await;
    test_backend::serve(&view, "calendar_wipe", json!({"wiped": true}));
    let (answer, ()) = tokio::join!(
        ask(&f, On::AnotherMachine, false, call(&view, "calendar_wipe")),
        async {
            let owner = owner(&f.rig);
            let card = in_the_inbox(&f.rig, &owner).await;
            assert_eq!(
                card.message().lines().next(),
                Some("Room/agent on laptop asks for this on this machine.")
            );
            person_answers(&f.rig, &owner, card.id(), "always").await;
        }
    );
    assert_eq!(answered(&answer.unwrap()), json!({"wiped": true}));
    let kept = f.rules(None).await;
    assert_eq!(
        kept.iter().map(|kept| &kept.agent_id).collect::<Vec<_>>(),
        ["agent@laptop:reach:run-there"],
        "the person's yes holds for this agent alone"
    );
}

/// What the owner's laptop says about the agent of this rig when it passes a request on.
fn vouched_by_the_laptop(f: &Fixture, request: &LocalDaemonRequest) -> crate::local::OnBehalfOf {
    let runtime = &f.rig.runtime;
    let mut laptop = runtime.owned.config_projection.snapshot();
    laptop.daemon_id = "laptop".into();
    let origin = crate::runtime::kernel_gateway::Origin {
        grant_id: format!("reach:{}", f.rig.run.id()),
        harness: "Room/agent (Chariox agent)".into(),
        background_work: None,
    };
    let this_machine = chariox_relay::protocol::RelayKernelPresence {
        kernel_id: "kernel-desk".into(),
        machine_id: "machine-desk".into(),
        machine_alias: None,
        relay_alias: None,
        kernel_alias: None,
        available_providers: vec![],
        provider_accounts: vec![],
        capabilities: vec![],
        accepting_remote_leases: false,
        leased_agent_count: 0,
        local_session_count: 0,
        public_key: "public-key".into(),
        local_protocol: Some(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION),
        kernel_started_at_ms: None,
    };
    crate::runtime::kernel_gateway::on_behalf_of_for_forward(
        &laptop,
        &origin,
        request,
        &this_machine,
        runtime,
    )
}

/// The same word with `was` replaced by `is` wherever it stands.
fn with(sender: &crate::local::OnBehalfOf, was: &str, is: &str) -> crate::local::OnBehalfOf {
    let said = serde_json::to_string(sender).unwrap().replace(was, is);
    serde_json::from_str(&said).unwrap()
}

/// Row 2853: "Always for this agent" is for the one Assistant, or the one agent, on the owner's
/// other machine: in every later run of it, and for no other one there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn always_is_for_one_agent_on_the_other_machine_and_not_for_the_machine() {
    for assistant in [true, false] {
        let f = with_app();
        if assistant {
            let mut sessions = f.rig.runtime.owned.session_store.write();
            let mut room = sessions.get_session(&f.rig.session).unwrap();
            room.set_assistant(Some(crate::session::SessionAssistant::new(
                "Assistant".into(),
            )));
            sessions.restore_session(room);
        }
        f.ask_before_wiping().await;
        let view = open(&f, On::AnotherMachine).await;
        test_backend::serve(&view, "calendar_wipe", json!({"wiped": true}));
        let wipe: LocalDaemonRequest =
            serde_json::from_value(call(&view, "calendar_wipe")).unwrap();
        let wipes = async |sender: &crate::local::OnBehalfOf| {
            let id = format!("forwarded-{:016x}", rand::random::<u64>());
            let answer = forwarded_answer_to(&f.rig.router, "alice", sender, &id, wipe.clone());
            answer.await.unwrap()
        };
        let owner = owner(&f.rig);
        let answers = async |choice: &str| {
            let card = in_the_inbox(&f.rig, &owner).await;
            person_answers(&f.rig, &owner, card.id(), choice).await;
        };

        let first = vouched_by_the_laptop(&f, &wipe);
        assert_eq!(first.assistant, assistant);
        let (answer, ()) = tokio::join!(wipes(&first), answers("always"));
        assert_eq!(answered(&answer), json!({"wiped": true}), "{assistant}");

        let next_run = with(&first, f.rig.run.id(), "run-later");
        let answer = tokio::time::timeout(std::time::Duration::from_secs(20), wipes(&next_run))
            .await
            .unwrap_or_else(|_| panic!("assistant {assistant}: its next run is asked again"));
        assert_eq!(answered(&answer), json!({"wiped": true}), "{assistant}");

        let another = with(&next_run, f.rig.agent.id(), "agent-another");
        let another = with(&another, "run-later", "run-another");
        // Without a card for it, waiting for one ends the test.
        let (answer, ()) = tokio::join!(wipes(&another), answers("cancel"));
        assert_eq!(
            answer["UserAppViewCallResult"]["error"]["code"], "DECLINED",
            "assistant {assistant}, another one: {answer}"
        );
        assert_eq!(test_backend::asked(&view, "calendar_wipe").len(), 2);
    }
}

/// Row 2853: every remote and outside agent's "Always" exception shows a distinct name in
/// `ListAppAgentRules` (never collapsing into "Removed agent"), while a deleted local agent
/// still leaves `agent_name` empty for the UI's "Removed agent" label.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn always_exceptions_name_each_remote_and_outside_agent_distinctly() {
    let f = with_app();
    f.ask_before_wiping().await;
    let view = open(&f, On::AnotherMachine).await;
    test_backend::serve(&view, "calendar_wipe", json!({"wiped": true}));
    let wipe: LocalDaemonRequest = serde_json::from_value(call(&view, "calendar_wipe")).unwrap();
    let owner = owner(&f.rig);
    let answers_always = async || {
        let card = in_the_inbox(&f.rig, &owner).await;
        person_answers(&f.rig, &owner, card.id(), "always").await;
    };
    let forward = async |sender: &crate::local::OnBehalfOf| {
        let id = format!("forwarded-{:016x}", rand::random::<u64>());
        forwarded_answer_to(&f.rig.router, "alice", sender, &id, wipe.clone())
            .await
            .unwrap()
    };

    // Seed a legacy pre-row-2853 `assistant@laptop` row and a removed local agent row in SQLite.
    let db = rusqlite::Connection::open(f.rig.runtime.owned.durable_state_store.path()).unwrap();
    db.execute(
        "INSERT INTO app_agent_exceptions
           (owner_id, installation_id, exception_id, group_id, agent_id, scope_json, created_at_ms)
         VALUES (?1, ?2, ?3, 'danger', ?4, '{}', 1)",
        rusqlite::params!["alice", APP, "exc-legacy", "assistant@laptop"],
    )
    .unwrap();
    db.execute(
        "INSERT INTO app_agent_exceptions
           (owner_id, installation_id, exception_id, group_id, agent_id, scope_json, created_at_ms)
         VALUES (?1, ?2, ?3, 'danger', ?4, '{}', 2)",
        rusqlite::params!["alice", APP, "exc-local-removed", "agent-removed-local"],
    )
    .unwrap();
    drop(db);

    // Two distinct Assistants on the same machine sharing the same harness name.
    let mut assistant_one = owners_agent_there(Some(true));
    assistant_one.origin_name = Some("Laptop".into());
    assistant_one.assistant = true;
    assistant_one.grant_id = "reach:run-a1".into();
    assistant_one.agent_id = Some("agent-one".into());
    let (answer, ()) = tokio::join!(forward(&assistant_one), answers_always());
    assert_eq!(answered(&answer), json!({"wiped": true}));

    let mut assistant_two = assistant_one.clone();
    assistant_two.grant_id = "reach:run-a2".into();
    assistant_two.agent_id = Some("agent-two".into());
    let (answer, ()) = tokio::join!(forward(&assistant_two), answers_always());
    assert_eq!(answered(&answer), json!({"wiped": true}));

    // A non-Assistant Room agent on the same machine.
    let mut room_agent = owners_agent_there(Some(true));
    room_agent.origin_name = Some("Laptop".into());
    room_agent.harness = "Work/coder (Chariox agent)".into();
    room_agent.grant_id = "reach:run-r3".into();
    room_agent.agent_id = Some("agent-three".into());
    let (answer, ()) = tokio::join!(forward(&room_agent), answers_always());
    assert_eq!(answered(&answer), json!({"wiped": true}));

    // An outside agent accepted on another machine.
    let mut remote_outside = outside_agent_there(Some(true));
    remote_outside.harness = "Claude Code".into();
    let (answer, ()) = tokio::join!(forward(&remote_outside), answers_always());
    assert_eq!(answered(&answer), json!({"wiped": true}));

    // An outside agent accepted on this machine.
    let (answer, ()) = tokio::join!(
        f.under_grant(&f.accepted, "alice", call(&view, "calendar_wipe")),
        answers_always()
    );
    assert_eq!(answered(&answer.unwrap()), json!({"wiped": true}));

    let kept = f.rules(None).await;
    let by_agent: std::collections::BTreeMap<&str, &crate::local::AppAgentException> = kept
        .iter()
        .map(|entry| (entry.agent_id.as_str(), entry))
        .collect();
    let local_outside_key = format!("outside@{}", f.accepted);

    let remote_keys = [
        "assistant@laptop",
        "assistant@laptop:agent-one",
        "assistant@laptop:agent-two",
        "agent@laptop:agent-three",
        "outside@laptop:grant-there",
        local_outside_key.as_str(),
    ];
    let mut shown_names = std::collections::BTreeSet::new();
    for key in remote_keys {
        let name = &by_agent[key].agent_name;
        assert!(
            !name.is_empty(),
            "{key} must have a non-empty display name instead of Removed agent"
        );
        assert!(
            shown_names.insert(name.as_str()),
            "duplicate display name {name:?} for {key}: {kept:#?}"
        );
    }

    assert!(
        by_agent["assistant@laptop:agent-one"]
            .agent_name
            .contains("Laptop")
            && by_agent["assistant@laptop:agent-one"]
                .agent_name
                .contains("agent-one"),
        "{:?}",
        by_agent["assistant@laptop:agent-one"].agent_name
    );
    assert!(
        by_agent["assistant@laptop:agent-two"]
            .agent_name
            .contains("Laptop")
            && by_agent["assistant@laptop:agent-two"]
                .agent_name
                .contains("agent-two"),
        "{:?}",
        by_agent["assistant@laptop:agent-two"].agent_name
    );
    assert!(
        by_agent["assistant@laptop"].agent_name.contains("laptop"),
        "{:?}",
        by_agent["assistant@laptop"].agent_name
    );
    assert_eq!(
        by_agent["agent@laptop:agent-three"].agent_name,
        "Work/coder on Laptop"
    );
    assert_eq!(
        by_agent["outside@laptop:grant-there"].agent_name,
        "Claude Code on laptop"
    );
    assert_eq!(
        by_agent["agent-removed-local"].agent_name, "",
        "a removed local agent keeps empty agent_name so the UI shows Removed agent"
    );

    // Revoking one same-machine Assistant leaves the other intact and drops the disambiguator.
    let one_id = by_agent["assistant@laptop:agent-one"].exception_id.clone();
    let after = f
        .rules(Some(AppAgentRuleChange::EndException {
            exception_id: one_id,
        }))
        .await;
    assert!(!after
        .iter()
        .any(|entry| entry.agent_id == "assistant@laptop:agent-one"));
    let remaining_two = after
        .iter()
        .find(|entry| entry.agent_id == "assistant@laptop:agent-two")
        .expect("the second Assistant's Always stays");
    assert_eq!(remaining_two.agent_name, "Room/agent on Laptop");
}

/// Row 2853 controls:
/// (a) `agent_id: None` (older machine) does not share Always across runs/Assistants;
/// (b) a legacy `assistant@laptop` row matches neither `Some(_)` nor `None` and stays listed;
/// (c) blank/whitespace `agent_id` falls back to `requester()` and never collapses onto one key.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_blank_or_legacy_agent_ids_never_share_an_always_across_agents() {
    let f = with_app();
    f.ask_before_wiping().await;
    let view = open(&f, On::AnotherMachine).await;
    test_backend::serve(&view, "calendar_wipe", json!({"wiped": true}));
    let wipe: LocalDaemonRequest = serde_json::from_value(call(&view, "calendar_wipe")).unwrap();
    let owner = owner(&f.rig);
    let forward = async |sender: &crate::local::OnBehalfOf| {
        let id = format!("forwarded-{:016x}", rand::random::<u64>());
        forwarded_answer_to(&f.rig.router, "alice", sender, &id, wipe.clone())
            .await
            .unwrap()
    };
    let answers = async |choice: &str| {
        let card = in_the_inbox(&f.rig, &owner).await;
        person_answers(&f.rig, &owner, card.id(), choice).await;
    };

    // (b) Legacy machine-wide `assistant@laptop` entry in SQLite matches neither Some nor None.
    let db = rusqlite::Connection::open(f.rig.runtime.owned.durable_state_store.path()).unwrap();
    db.execute(
        "INSERT INTO app_agent_exceptions
           (owner_id, installation_id, exception_id, group_id, agent_id, scope_json, created_at_ms)
         VALUES (?1, ?2, 'exc-legacy', 'danger', 'assistant@laptop', '{}', 1)",
        rusqlite::params!["alice", APP],
    )
    .unwrap();
    drop(db);

    let mut base = owners_agent_there(Some(true));
    base.assistant = true;

    let mut with_id = base.clone();
    with_id.grant_id = "reach:run-named".into();
    with_id.agent_id = Some("agent-named".into());
    let (answer, ()) = tokio::join!(forward(&with_id), answers("cancel"));
    assert_eq!(
        answer["UserAppViewCallResult"]["error"]["code"], "DECLINED",
        "legacy assistant@laptop must not match agent_id: Some(..)"
    );

    let mut without_id = base.clone();
    without_id.grant_id = "reach:run-old-1".into();
    without_id.agent_id = None;
    let (answer, ()) = tokio::join!(forward(&without_id), answers("cancel"));
    assert_eq!(
        answer["UserAppViewCallResult"]["error"]["code"], "DECLINED",
        "legacy assistant@laptop must not match agent_id: None"
    );

    // (a) Older machine (`agent_id: None`) keeps Always for that run only, never across runs.
    let (answer, ()) = tokio::join!(forward(&without_id), answers("always"));
    assert_eq!(answered(&answer), json!({"wiped": true}));
    let same_run = tokio::time::timeout(std::time::Duration::from_secs(20), forward(&without_id))
        .await
        .expect("same run with agent_id: None uses its Always");
    assert_eq!(answered(&same_run), json!({"wiped": true}));

    let mut next_old_run = without_id.clone();
    next_old_run.grant_id = "reach:run-old-2".into();
    let (answer, ()) = tokio::join!(forward(&next_old_run), answers("cancel"));
    assert_eq!(
        answer["UserAppViewCallResult"]["error"]["code"], "DECLINED",
        "agent_id: None must not share Always across runs"
    );

    // (c) Empty / whitespace `agent_id` falls back to `requester()`, never sharing `"assistant@laptop:"`.
    let mut blank_one = base.clone();
    blank_one.grant_id = "reach:run-blank-1".into();
    blank_one.agent_id = Some(String::new());
    let (answer, ()) = tokio::join!(forward(&blank_one), answers("always"));
    assert_eq!(answered(&answer), json!({"wiped": true}));

    let mut blank_two = base.clone();
    blank_two.grant_id = "reach:run-blank-2".into();
    blank_two.agent_id = Some("   ".into());
    let (answer, ()) = tokio::join!(forward(&blank_two), answers("cancel"));
    assert_eq!(
        answer["UserAppViewCallResult"]["error"]["code"], "DECLINED",
        "blank/whitespace agent_id must not share one Always key"
    );

    let kept = f.rules(None).await;
    let ids: Vec<&str> = kept.iter().map(|entry| entry.agent_id.as_str()).collect();
    assert!(
        ids.contains(&"assistant@laptop"),
        "legacy assistant@laptop stays listed until removed: {ids:?}"
    );
    assert!(
        ids.contains(&"assistant@laptop:reach:run-old-1"),
        "agent_id: None kept under requester(): {ids:?}"
    );
    assert!(
        ids.contains(&"assistant@laptop:reach:run-blank-1"),
        "blank agent_id must fall back to requester(): {ids:?}"
    );
    assert!(
        !ids.contains(&"assistant@laptop:"),
        "blank agent_id must never store an empty agent suffix: {ids:?}"
    );
}
