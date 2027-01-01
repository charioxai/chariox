// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2852: a guest's words never cost the owner money and never use an "Always" the owner gave
//! an agent for their own, and they put no card in front of the owner. The agent says in one
//! sentence that the owner has to ask. What runs for everybody runs for a guest too.
use super::remote_assistant::{in_the_inbox, owner, person_answers};
use super::rules::{fixture, Fixture};
use super::*;
use crate::durable_state::app_agent_rules::{AgentException, AgentRuleCommand};
use crate::runtime::state::tool_dispatch::app::view_agent::backend::test_backend;
use crate::transport::relay_client::forwarded_answer_to;

const THE_OWNER_HAS_TO_ASK: &str =
    "A guest asked for this. It is done as soon as the owner asks for it.";
/// How the Assistant on the owner's laptop is called in the owner's exceptions.
const ASSISTANT_THERE: &str = "assistant@laptop:reach:run-there";

#[derive(Clone, Copy, Debug)]
enum Agent {
    TheyWroteTo,
    /// One that the agent they wrote to started for the work.
    ItStarted,
}

fn a_guest_writes(app: &Fixture) {
    app.rig
        .runtime
        .note_someone_writes(
            &app.rig.session,
            app.rig.agent.id(),
            Ok((crate::session::PromptWriter::Guest, None)),
        )
        .expect("the agent has a turn to write into");
}

/// `agent` works on the owner's words, or on a guest's.
async fn at_work(agent: Agent, for_a_guest: bool) -> Fixture {
    let mut app = fixture().await;
    if for_a_guest {
        a_guest_writes(&app);
    }
    if let Agent::ItStarted = agent {
        let start = CreateAgentRequest::new(&app.rig.session, "dev-stub")
            .with_owner_user_id("alice")
            .with_parent_agent_id(app.rig.agent.id());
        app.rig.agent = app.rig.runtime.spawn_agent(start).await.unwrap();
        app.rig.grant().await;
        let generation = app.context.binding.generation;
        app.context = app.rig.context_at(generation, declared());
    }
    app
}

/// The owner said "Always for this agent" some time ago.
fn always(app: &Fixture, agent_id: &str, group: &str, scope: Value) {
    let exception = AgentException {
        id: format!("exception-{group}-{agent_id}"),
        group: group.into(),
        agent_id: agent_id.into(),
        agent_label: None,
        scope: serde_json::from_value(scope).unwrap(),
        created_at_ms: 1,
        uses: 0,
        last_used_ms: None,
    };
    app.rig
        .runtime
        .owned
        .durable_state_store
        .app_agent_rule_command("alice", APP, AgentRuleCommand::AddException(exception))
        .unwrap();
}

async fn refused(app: &Fixture, name: &str, input: Value, case: &str) {
    let said = app.call(name, input, "confirm").await;
    assert_eq!(
        (said.code.as_deref(), said.asked, said.message.as_str()),
        (Some("OWNER_HAS_TO_ASK"), false, THE_OWNER_HAS_TO_ASK),
        "{case}"
    );
}

async fn runs_unasked(app: &Fixture, name: &str, input: Value, case: &str) {
    let said = app.call(name, input, "cancel").await;
    assert_eq!((said.code.as_deref(), said.asked), (None, false), "{case}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guests_words_pay_for_nothing() {
    for agent in [Agent::TheyWroteTo, Agent::ItStarted] {
        let app = at_work(agent, true).await;
        let wipe = || json!({"list": "a"});
        let case = |rule: &str| format!("{agent:?}, {rule}");
        app.set("clear", AgentSwitch::Allow).await;
        refused(&app, "wipe", wipe(), &case("Allow")).await;
        app.set("clear", AgentSwitch::Ask).await;
        refused(&app, "wipe", wipe(), &case("Ask")).await;
        always(&app, app.rig.agent.id(), "clear", json!({"list": "a"}));
        refused(&app, "wipe", wipe(), &case("Always")).await;
        app.set("clear", AgentSwitch::Off).await;
        let off = app.call("wipe", wipe(), "confirm").await;
        assert_eq!(off.code.as_deref(), Some("TURNED_OFF"), "{agent:?}");
        assert_eq!(app.runs("wipe"), 0, "{agent:?}");
    }
}

/// The same calls on the owner's words.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_owners_words_pay_where_the_owner_allowed_it() {
    for agent in [Agent::TheyWroteTo, Agent::ItStarted] {
        let app = at_work(agent, false).await;
        let wipe = || json!({"list": "a"});
        app.set("clear", AgentSwitch::Allow).await;
        runs_unasked(&app, "wipe", wipe(), &format!("{agent:?}, Allow")).await;
        app.set("clear", AgentSwitch::Ask).await;
        always(&app, app.rig.agent.id(), "clear", json!({"list": "a"}));
        runs_unasked(&app, "wipe", wipe(), &format!("{agent:?}, Always")).await;
        assert_eq!(app.runs("wipe"), 2, "{agent:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guests_words_use_no_always_and_everything_that_runs_unasked() {
    for agent in [Agent::TheyWroteTo, Agent::ItStarted] {
        for for_a_guest in [true, false] {
            let app = at_work(agent, for_a_guest).await;
            let case = |rule: &str| format!("{agent:?}, for a guest: {for_a_guest}, {rule}");
            runs_unasked(&app, "add_todo", json!({}), &case("as it starts")).await;
            app.set("add", AgentSwitch::Allow).await;
            runs_unasked(&app, "add_todo", json!({}), &case("Allow")).await;
            app.set("add", AgentSwitch::Ask).await;
            always(&app, app.rig.agent.id(), "add", json!({}));
            if for_a_guest {
                refused(&app, "add_todo", json!({}), &case("Always")).await;
                assert_eq!(app.runs("add_todo"), 2, "{agent:?}");
            } else {
                runs_unasked(&app, "add_todo", json!({}), &case("Always")).await;
                assert_eq!(app.runs("add_todo"), 3, "{agent:?}");
            }
        }
    }
}

/// Where the owner wants to be asked, only their own words ask them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guests_words_put_no_card_in_front_of_the_owner() {
    for agent in [Agent::TheyWroteTo, Agent::ItStarted] {
        let app = at_work(agent, true).await;
        app.set("add", AgentSwitch::Ask).await;
        refused(&app, "add_todo", json!({}), &format!("{agent:?}")).await;
        assert_eq!(app.runs("add_todo"), 0, "{agent:?}");
    }
    let app = at_work(Agent::TheyWroteTo, false).await;
    app.set("add", AgentSwitch::Ask).await;
    let said = app.call("add_todo", json!({}), "confirm").await;
    assert_eq!((said.code.as_deref(), said.asked), (None, true));
    assert_eq!(app.runs("add_todo"), 1, "the owner said yes");
}

/// The owner's `/sudo` is their yes to the work they gave the agent, not to a guest's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guest_does_not_pay_under_the_owners_sudo() {
    let app = fixture().await;
    confirmation::sudo_task(&app.rig);
    runs_unasked(&app, "wipe", json!({"list": "a"}), "the owner").await;
    a_guest_writes(&app);
    refused(&app, "wipe", json!({"list": "a"}), "a guest").await;
    assert_eq!(app.runs("wipe"), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_batch_for_a_guest_stops_before_it_pays() {
    let app = at_work(Agent::TheyWroteTo, true).await;
    app.set("clear", AgentSwitch::Allow).await;
    let rig = &app.rig;
    let steps =
        json!([{"action": "add_todo", "input": {}}, {"action": "wipe", "input": {"list": "a"}}]);
    let answer = rig
        .runtime
        .app_view_tool_for_run_id(
            rig.run.id(),
            &rig.agent,
            BATCH,
            json!({"view": APP, "steps": steps}),
        )
        .await
        .unwrap();
    assert_eq!((app.runs("add_todo"), app.runs("wipe")), (1, 0));
    assert_eq!(
        answer["stopped"]["error"]["message"], THE_OWNER_HAS_TO_ASK,
        "{answer}"
    );
    assert!(nobody_asked(rig).await);
}

/// The Assistant on the owner's laptop asks this machine; `on_the_owners_words`: what the laptop
/// says about the turn it works in.
async fn asks_from_the_laptop(app: &Fixture, on_the_owners_words: bool, request: Value) -> Value {
    let sender = crate::local::OnBehalfOf {
        origin_kernel: "laptop".into(),
        origin_name: None,
        grant_id: "reach:run-there".into(),
        harness: "Room/agent (Chariox agent)".into(),
        assistant: true,
        person_asked: false,
        owners_consent: Some(on_the_owners_words),
        agent_id: None,
    };
    let id = format!("forwarded-{:016x}", rand::random::<u64>());
    let request = serde_json::from_value(request).unwrap();
    let answer = forwarded_answer_to(&app.rig.router, "alice", &sender, &id, request);
    // A card would wait for the owner far longer.
    tokio::time::timeout(std::time::Duration::from_secs(20), answer)
        .await
        .expect("nobody is asked")
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guest_at_another_machine_pays_for_nothing_here() {
    let app = fixture().await;
    let opened = asks_from_the_laptop(
        &app,
        true,
        json!({"OpenUserAppView": {"installation_id": APP}}),
    )
    .await;
    let view = opened["UserAppViewOpened"]["view"]["view_id"]
        .as_str()
        .unwrap_or_else(|| panic!("{opened}"));
    for name in ["wipe", "add_todo"] {
        test_backend::serve(view, name, json!({"done": name}));
    }
    let call = |name: &'static str, input: Value| json!({"CallUserAppView": {"view_id": view, "method": name, "input": input}});
    let ran = |name: &str| test_backend::asked(view, name).len();
    let wipe = || call("wipe", json!({"list": "a"}));
    let add = || call("add_todo", json!({}));
    let is_refused = |answer: Value, case: &str| {
        assert_eq!(
            answer["UserAppViewCallResult"]["error"],
            json!({"code": "OWNER_HAS_TO_ASK", "message": THE_OWNER_HAS_TO_ASK}),
            "{case}: {answer}"
        );
    };

    app.set("clear", AgentSwitch::Allow).await;
    is_refused(asks_from_the_laptop(&app, false, wipe()).await, "Allow");
    asks_from_the_laptop(&app, true, wipe()).await;
    assert_eq!(ran("wipe"), 1, "the owner allowed it");
    app.set("clear", AgentSwitch::Ask).await;
    is_refused(asks_from_the_laptop(&app, false, wipe()).await, "Ask");
    always(&app, ASSISTANT_THERE, "clear", json!({"list": "a"}));
    is_refused(asks_from_the_laptop(&app, false, wipe()).await, "Always");
    asks_from_the_laptop(&app, true, wipe()).await;
    assert_eq!(ran("wipe"), 2, "the owner said Always");

    asks_from_the_laptop(&app, false, add()).await;
    assert_eq!(ran("add_todo"), 1, "it runs for everybody");
    app.set("add", AgentSwitch::Ask).await;
    is_refused(asks_from_the_laptop(&app, false, add()).await, "add, Ask");
    let person = owner(&app.rig);
    let (_, ()) = tokio::join!(asks_from_the_laptop(&app, true, add()), async {
        let card = in_the_inbox(&app.rig, &person).await;
        person_answers(&app.rig, &person, card.id(), "cancel").await;
    });
    assert_eq!(ran("add_todo"), 1, "the owner was asked and said no");
    always(&app, ASSISTANT_THERE, "add", json!({}));
    is_refused(
        asks_from_the_laptop(&app, false, add()).await,
        "add, Always",
    );
    asks_from_the_laptop(&app, true, add()).await;
    assert_eq!(ran("add_todo"), 2, "the owner said Always");
}

async fn asks_from_there(
    app: &Fixture,
    sender: &crate::local::OnBehalfOf,
    request: Value,
) -> Result<Value, String> {
    let id = format!("forwarded-{:016x}", rand::random::<u64>());
    let request = serde_json::from_value(request).unwrap();
    let answer = forwarded_answer_to(&app.rig.router, "alice", sender, &id, request);
    tokio::time::timeout(std::time::Duration::from_secs(20), answer)
        .await
        .expect("nobody is asked")
}

/// Rows 2852 + 2853 join controls:
/// (a) forwarded guest turns with `agent_id: Some(..)` for both `assistant@laptop:<agent>` and
///     `agent@laptop:<agent>` never use a stored Always (and `person_asked: true` never overrides
///     `owners_consent: Some(false)`);
/// (b) forwarded guest-started jobs (`reach:job:<exec>`, `owners_consent: Some(false)`) never use
///     a stored Always either.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forwarded_guest_turns_with_agent_id_and_guest_jobs_never_use_stored_always() {
    let app = fixture().await;
    let opened = asks_from_the_laptop(
        &app,
        true,
        json!({"OpenUserAppView": {"installation_id": APP}}),
    )
    .await;
    let view = opened["UserAppViewOpened"]["view"]["view_id"]
        .as_str()
        .unwrap_or_else(|| panic!("{opened}"));
    for name in ["wipe", "add_todo"] {
        test_backend::serve(view, name, json!({"done": name}));
    }
    let call = |name: &'static str, input: Value| json!({"CallUserAppView": {"view_id": view, "method": name, "input": input}});
    let ran = |name: &str| test_backend::asked(view, name).len();
    let wipe = || call("wipe", json!({"list": "a"}));
    let add = || call("add_todo", json!({}));
    let is_refused = |answer: Value, case: &str| {
        assert_eq!(
            answer["UserAppViewCallResult"]["error"],
            json!({"code": "OWNER_HAS_TO_ASK", "message": THE_OWNER_HAS_TO_ASK}),
            "{case}: {answer}"
        );
    };

    app.set("clear", AgentSwitch::Ask).await;
    app.set("add", AgentSwitch::Ask).await;
    always(
        &app,
        "assistant@laptop:agent-assist",
        "clear",
        json!({"list": "a"}),
    );
    always(&app, "assistant@laptop:agent-assist", "add", json!({}));
    always(&app, "agent@laptop:agent-room", "add", json!({}));

    // (a1) Forwarded Assistant with `agent_id: Some("agent-assist")`.
    let assistant_sender = |owners_consent: bool, person_asked: bool| crate::local::OnBehalfOf {
        origin_kernel: "laptop".into(),
        origin_name: None,
        grant_id: "reach:run-assist".into(),
        harness: "Room/agent (Chariox agent)".into(),
        assistant: true,
        person_asked,
        owners_consent: Some(owners_consent),
        agent_id: Some("agent-assist".into()),
    };
    let ok_wipe = asks_from_there(&app, &assistant_sender(true, false), wipe())
        .await
        .unwrap();
    assert_eq!(
        ok_wipe["UserAppViewCallResult"]["result"],
        json!({"done": "wipe"})
    );
    let ok_add = asks_from_there(&app, &assistant_sender(true, false), add())
        .await
        .unwrap();
    assert_eq!(
        ok_add["UserAppViewCallResult"]["result"],
        json!({"done": "add_todo"})
    );
    assert_eq!((ran("wipe"), ran("add_todo")), (1, 1));

    for person_asked in [false, true] {
        let guest_assistant = assistant_sender(false, person_asked);
        is_refused(
            asks_from_there(&app, &guest_assistant, wipe())
                .await
                .unwrap(),
            &format!("assistant guest wipe person_asked={person_asked}"),
        );
        is_refused(
            asks_from_there(&app, &guest_assistant, add())
                .await
                .unwrap(),
            &format!("assistant guest add Always person_asked={person_asked}"),
        );
    }
    assert_eq!((ran("wipe"), ran("add_todo")), (1, 1));

    // Non-money Allow still runs for the Assistant on a guest's words.
    app.set("add", AgentSwitch::Allow).await;
    let allowed = asks_from_there(&app, &assistant_sender(false, false), add())
        .await
        .unwrap();
    assert_eq!(
        allowed["UserAppViewCallResult"]["result"],
        json!({"done": "add_todo"})
    );
    assert_eq!(ran("add_todo"), 2);

    // (a2) Forwarded non-Assistant Room agent with `agent_id: Some("agent-room")`.
    app.set("add", AgentSwitch::Ask).await;
    let room_sender = |owners_consent: bool| crate::local::OnBehalfOf {
        origin_kernel: "laptop".into(),
        origin_name: None,
        grant_id: "reach:run-room".into(),
        harness: "Room/agent (Chariox agent)".into(),
        assistant: false,
        person_asked: false,
        owners_consent: Some(owners_consent),
        agent_id: Some("agent-room".into()),
    };
    let ok_room = asks_from_there(&app, &room_sender(true), add())
        .await
        .unwrap();
    assert_eq!(
        ok_room["UserAppViewCallResult"]["result"],
        json!({"done": "add_todo"})
    );
    assert_eq!(ran("add_todo"), 3);
    assert!(
        asks_from_there(&app, &room_sender(false), add())
            .await
            .is_err(),
        "non-Assistant Room agent on a guest turn is refused and never uses stored Always"
    );
    app.set("add", AgentSwitch::Allow).await;
    assert!(
        asks_from_there(&app, &room_sender(false), add())
            .await
            .is_err(),
        "non-Assistant Room agent on a guest turn does not borrow the person's App views"
    );
    assert_eq!(ran("add_todo"), 3);

    // (b) Forwarded guest-started job (`reach:job:<exec>`, `owners_consent: Some(false)`).
    app.set("add", AgentSwitch::Ask).await;
    let mut gateway_guest_job = room_sender(false);
    gateway_guest_job.grant_id = "reach:job:exec-guest".into();
    assert!(
        asks_from_there(&app, &gateway_guest_job, add())
            .await
            .is_err(),
        "forwarded guest job (assistant=false) never uses stored Always"
    );
    let mut peer_assistant_guest_job = assistant_sender(false, false);
    peer_assistant_guest_job.grant_id = "reach:job:exec-guest".into();
    is_refused(
        asks_from_there(&app, &peer_assistant_guest_job, add())
            .await
            .unwrap(),
        "forwarded guest job with assistant=true still hits OWNER_HAS_TO_ASK on Always",
    );
    is_refused(
        asks_from_there(&app, &peer_assistant_guest_job, wipe())
            .await
            .unwrap(),
        "forwarded guest job with assistant=true still hits OWNER_HAS_TO_ASK on spends",
    );
    assert_eq!((ran("wipe"), ran("add_todo")), (1, 3));
}

/// Row 2852: an older machine that does not send `owners_consent` (`None`) and is not listed as
/// checking for guests cannot spend or use Always, and receives the update advice without a card.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forwarded_assistant_from_older_machine_without_owners_consent_cannot_spend_or_use_always()
{
    let app = fixture().await;
    let sender = crate::local::OnBehalfOf {
        origin_kernel: "older-laptop".into(),
        origin_name: Some("Older Laptop".into()),
        grant_id: "reach:run-old".into(),
        harness: "Room/agent (Chariox agent)".into(),
        assistant: true,
        person_asked: false,
        owners_consent: None,
        agent_id: None,
    };
    let opened = asks_from_there(
        &app,
        &sender,
        json!({"OpenUserAppView": {"installation_id": APP}}),
    )
    .await
    .unwrap();
    let view = opened["UserAppViewOpened"]["view"]["view_id"]
        .as_str()
        .unwrap_or_else(|| panic!("{opened}"));
    for name in ["wipe", "add_todo"] {
        test_backend::serve(view, name, json!({"done": name}));
    }
    let call = |name: &'static str, input: Value| json!({"CallUserAppView": {"view_id": view, "method": name, "input": input}});
    let ran = |name: &str| test_backend::asked(view, name).len();
    let assert_update_needed = |answer: Value, case: &str| {
        let error = &answer["UserAppViewCallResult"]["error"];
        assert_eq!(error["code"], "OWNER_HAS_TO_ASK", "{case}: {answer}");
        let message = error["message"].as_str().unwrap_or_default();
        assert!(
            message.contains("update") && message.contains("Older Laptop"),
            "{case}: {message}"
        );
    };

    // Non-money Allow runs unasked even from an older machine.
    let ok = asks_from_there(&app, &sender, call("add_todo", json!({})))
        .await
        .unwrap();
    assert_eq!(
        ok["UserAppViewCallResult"]["result"],
        json!({"done": "add_todo"})
    );
    assert_eq!(ran("add_todo"), 1);

    // Spends on Allow, Ask, and Always are refused with update advice and no card.
    app.set("clear", AgentSwitch::Allow).await;
    assert_update_needed(
        asks_from_there(&app, &sender, call("wipe", json!({"list": "a"})))
            .await
            .unwrap(),
        "older Allow spends",
    );
    app.set("clear", AgentSwitch::Ask).await;
    always(
        &app,
        "assistant@older-laptop:reach:run-old",
        "clear",
        json!({"list": "a"}),
    );
    assert_update_needed(
        asks_from_there(&app, &sender, call("wipe", json!({"list": "a"})))
            .await
            .unwrap(),
        "older Always spends",
    );

    // Non-money Ask and Always are refused with update advice and no card.
    app.set("add", AgentSwitch::Ask).await;
    always(
        &app,
        "assistant@older-laptop:reach:run-old",
        "add",
        json!({}),
    );
    assert_update_needed(
        asks_from_there(&app, &sender, call("add_todo", json!({})))
            .await
            .unwrap(),
        "older Always non-money",
    );
    assert_eq!((ran("wipe"), ran("add_todo")), (0, 1));
}

/// Row 2852: a local guest-started background job is refused and never falls through to the
/// person's own ungated `CallUserAppView` path, while a live local Assistant on a guest turn goes
/// through `door()` (`OWNER_HAS_TO_ASK` on spends/Ask/Always, Allow on non-money).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_guest_background_job_cannot_call_the_persons_app_view() {
    let app = fixture().await;
    {
        let mut sessions = app.rig.runtime.owned.session_store.write();
        let mut room = sessions.get_session(&app.rig.session).unwrap();
        room.set_assistant(Some(crate::session::SessionAssistant::new(
            "Assistant".into(),
        )));
        sessions.restore_session(room);
    }
    let opened = asks_from_the_laptop(
        &app,
        true,
        json!({"OpenUserAppView": {"installation_id": APP}}),
    )
    .await;
    let view = opened["UserAppViewOpened"]["view"]["view_id"]
        .as_str()
        .unwrap_or_else(|| panic!("{opened}"));
    for name in ["wipe", "add_todo"] {
        test_backend::serve(view, name, json!({"done": name}));
    }
    app.set("clear", AgentSwitch::Allow).await;
    let wipe_req: crate::local::LocalDaemonRequest = serde_json::from_value(
        json!({"CallUserAppView": {"view_id": view, "method": "wipe", "input": {"list": "a"}}}),
    )
    .unwrap();
    let add_req: crate::local::LocalDaemonRequest = serde_json::from_value(
        json!({"CallUserAppView": {"view_id": view, "method": "add_todo", "input": {}}}),
    )
    .unwrap();

    // Guest-started background job: rejected both at `execute_user_app_view_request` and if
    // `user_app_view_request` is invoked directly, never reaching the person's ungated path.
    let guest_job_caller = crate::runtime::command::KernelCaller {
        caller_id: format!("reach:{}", app.rig.run.id()),
        user_id: Some("alice".into()),
        connection_class: Some(crate::local::KernelConnectionClass::KernelAgent),
        background_work: Some("job-guest".into()),
        ..Default::default()
    };
    let guest_job_cmd = crate::runtime::command::KernelCommand::from_local_request_with_caller(
        "guest-job-call",
        crate::runtime::command::KernelCommandSource::LocalIpc,
        guest_job_caller,
        None,
        None,
        &wipe_req,
    );
    assert!(matches!(
        app.rig
            .runtime
            .execute_user_app_view_request(&guest_job_cmd, &wipe_req)
            .await,
        Some(Err(crate::DaemonError::UserDomainRefused {
            reason: crate::error::UserDomainRefusalReason::NotGranted,
        }))
    ));
    assert!(matches!(
        app.rig
            .runtime
            .user_app_view_request("alice", &guest_job_cmd, &wipe_req)
            .await,
        Err(crate::DaemonError::UserDomainRefused {
            reason: crate::error::UserDomainRefusalReason::NotGranted,
        })
    ));
    assert_eq!(app.runs("wipe"), 0);
    assert_eq!(test_backend::asked(view, "wipe").len(), 0);

    // Live local Assistant on a guest turn goes through `door()`: spends -> OWNER_HAS_TO_ASK,
    // non-money Allow -> runs.
    a_guest_writes(&app);
    let assistant_caller = crate::runtime::command::KernelCaller {
        caller_id: format!("reach:{}", app.rig.run.id()),
        user_id: Some("alice".into()),
        connection_class: Some(crate::local::KernelConnectionClass::KernelAgent),
        ..Default::default()
    };
    let wipe_cmd = crate::runtime::command::KernelCommand::from_local_request_with_caller(
        "assistant-guest-wipe",
        crate::runtime::command::KernelCommandSource::LocalIpc,
        assistant_caller.clone(),
        None,
        None,
        &wipe_req,
    );
    let wipe_answer = app
        .rig
        .runtime
        .execute_user_app_view_request(&wipe_cmd, &wipe_req)
        .await
        .unwrap()
        .unwrap();
    let wipe_json = serde_json::to_value(wipe_answer).unwrap();
    assert_eq!(
        wipe_json["UserAppViewCallResult"]["error"],
        json!({"code": "OWNER_HAS_TO_ASK", "message": THE_OWNER_HAS_TO_ASK})
    );
    assert_eq!(app.runs("wipe"), 0);

    let add_cmd = crate::runtime::command::KernelCommand::from_local_request_with_caller(
        "assistant-guest-add",
        crate::runtime::command::KernelCommandSource::LocalIpc,
        assistant_caller,
        None,
        None,
        &add_req,
    );
    let add_answer = app
        .rig
        .runtime
        .execute_user_app_view_request(&add_cmd, &add_req)
        .await
        .unwrap()
        .unwrap();
    let add_json = serde_json::to_value(add_answer).unwrap();
    assert_eq!(
        add_json["UserAppViewCallResult"]["result"],
        json!({"done": "add_todo"})
    );
    assert_eq!(app.runs("add_todo"), 1);
}
