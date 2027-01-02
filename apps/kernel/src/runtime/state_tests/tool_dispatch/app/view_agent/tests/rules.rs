// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! The person's switches through the real kernel state: one door for every way to an action, an
//! exception only for the agent and the thing the card named, and nothing run while it is off.
use super::*;
use crate::durable_state::app_accounts::{AccountBinding, AccountCommand};
use crate::durable_state::app_agent_rules::AgentRuleCommand;
use crate::local::{
    AppAgentRuleChange, AppRequestErrorCode, AppWorkerRequest, LocalDaemonRequest,
    LocalDaemonResponse, SetAppAgentRuleRequest,
};
use crate::runtime::state::tool_dispatch::app::view_agent::backend::test_backend;
use chariox_app_package::RouteSafety;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) struct Fixture {
    pub(super) rig: Rig,
    pub(super) context: ViewContext,
}

/// An App whose release is really installed, with a backend that answers its functions.
pub(super) async fn fixture() -> Fixture {
    fixture_with(declared()).await
}

async fn fixture_with(declared: Vec<UiActionDeclaration>) -> Fixture {
    fixture_of("com.example.state", declared).await
}

async fn fixture_of(app_id: &str, declared: Vec<UiActionDeclaration>) -> Fixture {
    let mut config = DaemonConfig::for_tests();
    // Alice owns this kernel, so what her other machines forward reaches it.
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        relay_url: "wss://cloud-relay".into(),
        user_id: "alice".into(),
        realm_id: "test".into(),
        ..Default::default()
    });
    let mut rig = rig_from(false, false, config);
    let generation = rig.install_signed_v2_app(app_id, "1.0.0", &declared, false);
    rig.grant().await;
    test_backend::serve(&rig.session, "view_actions", json!(declared));
    for UiActionDeclaration { name, .. } in &declared {
        test_backend::serve(&rig.session, name, json!({"done": name}));
    }
    let context = rig.context_at(generation, declared);
    Fixture { rig, context }
}

/// What a call came to, and whether a card was shown on the way.
pub(super) struct Outcome {
    pub(super) code: Option<String>,
    pub(super) message: String,
    pub(super) asked: bool,
}

impl Fixture {
    fn agent_is_the_assistant(&self, is_it: bool) {
        let mut sessions = self.rig.runtime.owned.session_store.write();
        let mut room = sessions.get_session(&self.rig.session).unwrap();
        room.set_assistant(
            is_it.then(|| crate::session::SessionAssistant::new("Assistant".into())),
        );
        sessions.restore_session(room);
    }

    pub(super) async fn call(&self, name: &str, input: Value, answer: &str) -> Outcome {
        let rig = &self.rig;
        let invoke =
            rig.runtime
                .invoke_declared(rig.run.id(), &rig.agent, &self.context, name, input);
        tokio::pin!(invoke);
        let mut asked = false;
        let result = loop {
            tokio::select! {
                result = &mut invoke => break result,
                () = tokio::time::sleep(std::time::Duration::from_millis(10)) => {
                    if let Some(card) = open_card(rig) {
                        asked = true;
                        rig.runtime
                            .resolve_runtime_interaction(&rig.session, card.id(), answer, None)
                            .await
                            .unwrap();
                    }
                }
            }
        };
        let (code, message) = match result {
            Ok(_) => (None, String::new()),
            Err(error) => (Some(error.code), error.message),
        };
        Outcome {
            code,
            message,
            asked,
        }
    }

    async fn request(
        &self,
        setter: RuleSetter,
        change: Option<AppAgentRuleChange>,
    ) -> Result<LocalDaemonResponse, AppRequestErrorCode> {
        let request = match change {
            None => LocalDaemonRequest::ListAppAgentRules(AppWorkerRequest {
                installation_id: APP.into(),
            }),
            Some(change) => LocalDaemonRequest::SetAppAgentRule(SetAppAgentRuleRequest {
                installation_id: APP.into(),
                change,
            }),
        };
        self.rig
            .runtime
            .app_agent_rule_request("alice".into(), APP.into(), setter, request)
            .await
    }

    /// The answer to a request another machine of the person forwards under `grant`.
    async fn forwarded(&self, grant: &str, request: LocalDaemonRequest) -> Result<Value, String> {
        let command = format!("forwarded-{:016x}", rand::random::<u64>());
        let router = &self.rig.router;
        crate::transport::relay_client::forwarded_answer(router, "alice", grant, &command, request)
            .await
    }

    /// The same, with `person_asked` set by the origin kernel.
    async fn forwarded_asked(
        &self,
        owner: &str,
        grant: &str,
        person_asked: bool,
        request: LocalDaemonRequest,
    ) -> Result<Value, String> {
        let command = format!("forwarded-{:016x}", rand::random::<u64>());
        let router = &self.rig.router;
        crate::transport::relay_client::forwarded_answer_asked(
            router,
            owner,
            grant,
            &command,
            person_asked,
            request,
        )
        .await
    }

    pub(super) async fn set(&self, group: &str, value: AgentSwitch) {
        self.request(RuleSetter::Person, Some(switch(group, value)))
            .await
            .unwrap();
    }

    /// The next look at the person's rules still finds what is stored now; then they turn `group`
    /// off. Ends with the answer.
    fn the_person_turns_it_off_after_the_next_look(&self, group: &str) -> TurnsOff {
        let store = self.rig.runtime.owned.durable_state_store.clone();
        let mut off = Some(AgentRuleCommand::SetSwitch {
            group: group.into(),
            value: AgentSwitch::Off,
        });
        store.after_app_agent_rules_read.set(Some(Box::new({
            let store = store.clone();
            move || {
                if let Some(off) = off.take() {
                    store.app_agent_rule_command("alice", APP, off).unwrap();
                }
            }
        })));
        TurnsOff(store)
    }

    pub(super) fn runs(&self, name: &str) -> usize {
        test_backend::asked(&self.rig.session, name).len()
    }
}

struct TurnsOff(crate::durable_state::DurableKernelStateStore);

impl Drop for TurnsOff {
    fn drop(&mut self) {
        self.0.after_app_agent_rules_read.set(None);
    }
}

fn switch(group: &str, value: AgentSwitch) -> AppAgentRuleChange {
    AppAgentRuleChange::Switch {
        group: group.into(),
        value,
    }
}

fn open_card(rig: &Rig) -> Option<crate::session::RuntimeInteraction> {
    rig.runtime
        .owned
        .session_store
        .get_session(&rig.session)
        .unwrap()
        .active_interactions()
        .iter()
        .find(|i| i.id().starts_with("app-confirm-"))
        .cloned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_switch_decides_what_an_agents_call_does() {
    let app = fixture().await;
    // As the App starts: adding runs, clearing asks.
    let add = app
        .call("add_todo", json!({"text": "milk"}), "cancel")
        .await;
    assert_eq!((add.code.as_deref(), add.asked), (None, false));
    let no = app.call("wipe", json!({"list": "a"}), "cancel").await;
    assert_eq!((no.code.as_deref(), no.asked), (Some("DECLINED"), true));
    assert_eq!(app.runs("wipe"), 0);
    let once = app.call("wipe", json!({"list": "a"}), "confirm").await;
    assert_eq!((once.code.as_deref(), once.asked), (None, true));
    let again = app.call("wipe", json!({"list": "a"}), "confirm").await;
    assert!(again.asked, "Once is for one call");
    assert_eq!(app.runs("wipe"), 2);

    app.set("clear", AgentSwitch::Allow).await;
    let allowed = app.call("wipe", json!({"list": "a"}), "cancel").await;
    assert_eq!((allowed.code.as_deref(), allowed.asked), (None, false));

    app.set("add", AgentSwitch::Ask).await;
    let asks = app
        .call("add_todo", json!({"text": "milk"}), "cancel")
        .await;
    assert_eq!((asks.code.as_deref(), asks.asked), (Some("DECLINED"), true));

    app.set("add", AgentSwitch::Off).await;
    let off = app
        .call("add_todo", json!({"text": "milk"}), "confirm")
        .await;
    assert_eq!(
        (off.code.as_deref(), off.asked),
        (Some("TURNED_OFF"), false)
    );
    assert_eq!(
        off.message,
        "Turned off by the person: Add to lists. Nothing was done. Tell them if it is needed; do not look for another way."
    );
    assert_eq!(
        app.runs("add_todo"),
        1,
        "only the first call reached the App"
    );
    assert!(
        app.rig
            .runtime
            .session_notices_for_test(&app.rig.session)
            .iter()
            .any(|notice| notice.contains("Add to lists is off for agents")),
        "the person sees that something they turned off was tried"
    );
}

/// What the App's function does may depend on whether a person decided the call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_call_the_person_decided_runs_with_their_authority() {
    let app = fixture().await;
    app.call("add_todo", json!({}), "cancel").await;
    app.set("add", AgentSwitch::Allow).await;
    app.call("add_todo", json!({}), "cancel").await;
    assert_eq!(
        test_backend::approvals(&app.rig.session, "add_todo"),
        [false, true],
        "allowed by the App's own start is not the person's word; their switch is"
    );
    app.call("wipe", json!({"list": "a"}), "confirm").await;
    assert_eq!(test_backend::approvals(&app.rig.session, "wipe"), [true]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn always_covers_this_agent_and_this_list_until_the_person_ends_it() {
    let app = fixture().await;
    let first = app.call("wipe", json!({"list": "a"}), "always").await;
    assert_eq!((first.code.as_deref(), first.asked), (None, true));
    assert!(!app.call("wipe", json!({"list": "a"}), "cancel").await.asked);
    assert!(
        app.call("wipe", json!({"list": "b"}), "cancel").await.asked,
        "another list asks"
    );
    assert!(
        app.call("wipe", json!({}), "cancel").await.asked,
        "a call that names no list asks"
    );
    let LocalDaemonResponse::AppAgentRules { exceptions, .. } =
        app.request(RuleSetter::Person, None).await.unwrap()
    else {
        panic!("expected the rules");
    };
    let [exception] = exceptions.try_into().unwrap();
    assert_eq!(exception.uses, 1);
    assert_eq!(exception.agent_id, app.rig.agent.id());
    assert_eq!(exception.scope["list"].as_deref(), Some("a"));

    // Off is stricter than any exception.
    app.set("clear", AgentSwitch::Off).await;
    let off = app.call("wipe", json!({"list": "a"}), "confirm").await;
    assert_eq!(off.code.as_deref(), Some("TURNED_OFF"));
    app.set("clear", AgentSwitch::Ask).await;
    app.request(
        RuleSetter::Person,
        Some(AppAgentRuleChange::EndException {
            exception_id: exception.exception_id,
        }),
    )
    .await
    .unwrap();
    assert!(app.call("wipe", json!({"list": "a"}), "cancel").await.asked);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sudo_covers_what_asks_and_never_what_is_off() {
    let app = fixture().await;
    confirmation::sudo_task(&app.rig);
    let asked = app.call("wipe", json!({"list": "a"}), "cancel").await;
    assert_eq!((asked.code.as_deref(), asked.asked), (None, false));
    app.set("clear", AgentSwitch::Off).await;
    let off = app.call("wipe", json!({"list": "a"}), "confirm").await;
    assert_eq!(off.code.as_deref(), Some("TURNED_OFF"));
    assert_eq!(app.runs("wipe"), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turning_it_off_while_the_card_waits_wins_over_a_yes() {
    let app = fixture().await;
    let rig = &app.rig;
    let input = json!({"list": "a"});
    let invoke = rig
        .runtime
        .invoke_declared(rig.run.id(), &rig.agent, &app.context, "wipe", input);
    let (outcome, ()) = tokio::join!(invoke, async {
        let card = pending_card(rig).await.expect("the person is asked");
        app.set("clear", AgentSwitch::Off).await;
        rig.runtime
            .resolve_runtime_interaction(&rig.session, card.id(), "confirm", None)
            .await
            .unwrap();
    });
    assert_eq!(outcome.unwrap_err().code, "TURNED_OFF");
    assert_eq!(app.runs("wipe"), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_batch_stops_where_the_person_has_to_be_asked_and_at_what_is_off() {
    let app = fixture().await;
    let rig = &app.rig;
    let batch = |steps: Value| {
        rig.runtime.app_view_tool_for_run_id(
            rig.run.id(),
            &rig.agent,
            BATCH,
            json!({"view": APP, "steps": steps}),
        )
    };
    let steps =
        json!([{"action": "add_todo", "input": {}}, {"action": "wipe", "input": {"list": "a"}}]);
    let answer = batch(steps.clone()).await;
    assert_eq!(
        (app.runs("add_todo"), app.runs("wipe")),
        (1, 0),
        "{answer:?}"
    );
    assert!(open_card(rig).is_none(), "a batch raises no card");
    app.set("add", AgentSwitch::Off).await;
    let answer = batch(steps).await;
    assert_eq!(
        (app.runs("add_todo"), app.runs("wipe")),
        (1, 0),
        "{answer:?}"
    );
}

/// The App names the account a call runs as, when the agent left it out: the card and an
/// exception are for that one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_that_leaves_its_account_out_is_asked_about_the_one_it_runs_as() {
    let app = fixture().await;
    test_backend::serve(&app.rig.session, "view_account", json!({"account": "work"}));
    assert!(app.call("wipe", json!({}), "always").await.asked);
    assert_eq!(
        test_backend::asked(&app.rig.session, "wipe"),
        [json!({"list": "work"})],
        "the App runs what the card showed"
    );
    assert!(!app.call("wipe", json!({}), "cancel").await.asked);
    test_backend::serve(&app.rig.session, "view_account", json!({"account": "home"}));
    assert!(
        app.call("wipe", json!({}), "cancel").await.asked,
        "another account asks"
    );
}

/// One function of a group limited per account can lack the field (Mail's unsubscribe names only
/// the message): it runs with its own input, and the exception is still for the account.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_function_that_takes_no_account_runs_with_its_own_input() {
    let leave = UiActionDeclaration {
        input_schema: json!({"type": "object", "additionalProperties": false,
            "properties": {"message": {"type": "string"}}}),
        ..action("leave")
    };
    let app = fixture_with([declared(), vec![leave]].concat()).await;
    let session = &app.rig.session;
    let input = json!({"message": "7"});
    test_backend::serve(session, "view_account", json!({"account": "work"}));
    let first = app.call("leave", input.clone(), "always").await;
    assert!(first.asked && first.code.is_none(), "{}", first.message);
    assert_eq!(
        test_backend::asked(session, "leave"),
        std::slice::from_ref(&input)
    );
    assert!(!app.call("leave", input.clone(), "cancel").await.asked);
    assert!(
        !app.call("wipe", json!({"list": "work"}), "cancel")
            .await
            .asked,
        "the exception is for that account in the whole group"
    );
    test_backend::serve(session, "view_account", json!({"account": "home"}));
    assert!(app.call("leave", input, "cancel").await.asked);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_exception_for_an_account_ends_with_the_accounts_binding() {
    let app = fixture().await;
    let store = &app.rig.runtime.owned.durable_state_store;
    store
        .app_account_command(AccountCommand::Bind {
            owner: "alice".into(),
            installation: APP.into(),
            binding: AccountBinding::http(
                "work".into(),
                "github".into(),
                "entry-work".into(),
                RouteSafety::Destructive,
                1,
            ),
        })
        .unwrap();
    app.call("wipe", json!({"list": "work"}), "always").await;
    app.call("wipe", json!({"list": "home"}), "always").await;
    store
        .app_account_command(AccountCommand::Revoke {
            owner: "alice".into(),
            installation: APP.into(),
            account: "work".into(),
        })
        .unwrap();
    assert!(
        app.call("wipe", json!({"list": "work"}), "cancel")
            .await
            .asked
    );
    assert!(
        !app.call("wipe", json!({"list": "home"}), "cancel")
            .await
            .asked
    );
}

/// Another agent of the same person asks for itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_exception_is_not_another_agents() {
    let app = fixture().await;
    let store = &app.rig.runtime.owned.durable_state_store;
    app.call("wipe", json!({"list": "a"}), "always").await;
    let mut exception = store
        .app_agent_rules("alice", APP, &app.context.facts.groups)
        .unwrap()
        .exceptions
        .remove(0);
    let command = AgentRuleCommand::EndException {
        id: exception.id.clone(),
    };
    store.app_agent_rule_command("alice", APP, command).unwrap();
    exception.agent_id = "another-agent".into();
    let command = AgentRuleCommand::AddException(exception);
    store.app_agent_rule_command("alice", APP, command).unwrap();
    assert!(app.call("wipe", json!({"list": "a"}), "cancel").await.asked);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_that_does_not_act_for_the_owner_only_makes_a_switch_stricter() {
    let app = fixture().await;
    for (group, value, answer) in [
        (
            "clear",
            AgentSwitch::Allow,
            Err(AppRequestErrorCode::PersonOnly),
        ),
        ("add", AgentSwitch::Ask, Ok(())),
        (
            "add",
            AgentSwitch::Allow,
            Err(AppRequestErrorCode::PersonOnly),
        ),
        ("clear", AgentSwitch::Off, Ok(())),
        (
            "clear",
            AgentSwitch::Ask,
            Err(AppRequestErrorCode::PersonOnly),
        ),
        (
            "no-such-group",
            AgentSwitch::Off,
            Err(AppRequestErrorCode::NotFound),
        ),
    ] {
        let said = app
            .request(RuleSetter::AnotherAgent, Some(switch(group, value)))
            .await;
        assert_eq!(said.map(|_| ()), answer, "{group} {value:?}");
    }
    // Saying Allow where it already runs leaves no trace of a person's word.
    app.set("add", AgentSwitch::Allow).await;
    let LocalDaemonResponse::AppAgentRules { groups, .. } =
        app.request(RuleSetter::Person, None).await.unwrap()
    else {
        panic!("expected the rules");
    };
    let switches: Vec<_> = groups
        .iter()
        .map(|group| (group.id.as_str(), group.start, group.value))
        .collect();
    assert_eq!(
        switches,
        [
            ("add", AgentSwitch::Allow, AgentSwitch::Allow),
            ("clear", AgentSwitch::Ask, AgentSwitch::Off)
        ]
    );
}

/// Row 2776: the owner's agent and an outside one they accepted change a switch as the owner does, also
/// from another machine that vouches for them, and so does the Assistant. What costs money goes on
/// asking the person.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_that_acts_for_the_owner_loosens_a_switch_but_never_lets_payments_run() {
    use crate::local::KernelConnectionClass::{ExternalAgent, KernelAgent};
    use crate::runtime::command::{ForwardedAgent, KernelCallerKind, KernelCommand};
    let app = fixture().await;
    let state = &app.rig.runtime;
    let accepted = state.insert_access_grant_for_test(&app.rig.session);
    let ask = |class, id: String, vouched: Option<bool>, group: &str, value| {
        let request = LocalDaemonRequest::SetAppAgentRule(SetAppAgentRuleRequest {
            installation_id: APP.into(),
            change: switch(group, value),
        });
        let mut command = KernelCommand::from_local_request(
            format!("loosen-{:016x}", rand::random::<u64>()),
            None,
            None,
            &request,
        );
        command.caller.connection_class = Some(class);
        command.caller.caller_id = id.clone();
        command.caller.user_id = Some("alice".into());
        if vouched.is_some() {
            command.caller.caller_kind = KernelCallerKind::RemoteClient;
            command.forwarded_for_agent = Some(ForwardedAgent::of(&crate::local::OnBehalfOf {
                origin_kernel: "laptop".into(),
                origin_name: None,
                grant_id: id,
                harness: "claude".into(),
                assistant: false,
                person_asked: false,
                owners_consent: vouched,
                agent_id: None,
            }));
        }
        let router = &app.rig.router;
        async move {
            match router.dispatch(command, request).await.unwrap() {
                LocalDaemonResponse::AppAgentRules { .. } => Ok(()),
                LocalDaemonResponse::AppRequestFailed { code } => Err(code),
                other => panic!("{other:?}"),
            }
        }
    };
    let here = format!("reach:{}", app.rig.run.id());
    for (class, id, vouched) in [
        (KernelAgent, here.clone(), None),
        (ExternalAgent, accepted, None),
        (ExternalAgent, "reach:run-1".into(), Some(true)),
        (ExternalAgent, "outside-grant".into(), Some(true)),
    ] {
        app.set("add", AgentSwitch::Off).await;
        app.set("clear", AgentSwitch::Off).await;
        let set = |group, value| ask(class, id.clone(), vouched, group, value);
        assert_eq!(set("add", AgentSwitch::Allow).await, Ok(()), "{id}");
        assert!(app
            .call("add_todo", json!({}), "cancel")
            .await
            .code
            .is_none());
        assert_eq!(
            set("clear", AgentSwitch::Allow).await,
            Err(AppRequestErrorCode::PersonOnly),
            "{id}"
        );
        assert_eq!(set("clear", AgentSwitch::Ask).await, Ok(()), "{id}");
        assert!(app.call("wipe", json!({"list": "a"}), "cancel").await.asked);
    }

    app.set("add", AgentSwitch::Off).await;
    app.agent_is_the_assistant(true);
    let assistant = |group, value| ask(KernelAgent, here.clone(), None, group, value);
    assert_eq!(assistant("add", AgentSwitch::Allow).await, Ok(()));
    assert_eq!(
        assistant("clear", AgentSwitch::Allow).await,
        Err(AppRequestErrorCode::PersonOnly),
        "the Assistant lets no payment run either"
    );
    app.set("clear", AgentSwitch::Ask).await;
    assert!(
        app.call("wipe", json!({"list": "b"}), "always").await.asked,
        "the person's own hand"
    );
    app.set("clear", AgentSwitch::Off).await;
    assert_eq!(
        assistant("clear", AgentSwitch::Ask).await,
        Err(AppRequestErrorCode::PersonOnly),
        "nor does it wake the Always the person turned off"
    );
    app.agent_is_the_assistant(false);

    app.set("add", AgentSwitch::Off).await;
    let session = state
        .owned
        .session_store
        .get_session(&app.rig.session)
        .unwrap();
    let prompts = &state.owned.prompt_state_owner;
    prompts.complete_active_prompt_only(&session, app.rig.agent.id());
    prompts
        .submit_prompt_of_stopped_start(
            &session,
            crate::session::PromptQueueItem::new(
                "owner-asks",
                "owner-terminal-attachment",
                app.rig.agent.id(),
                "tidy my lists",
                crate::session::PromptStatus::Running,
            ),
        )
        .unwrap();
    state
        .note_someone_writes(
            &app.rig.session,
            app.rig.agent.id(),
            Ok((crate::session::PromptWriter::Guest, None)),
        )
        .expect("the turn runs");
    for (class, id, vouched) in [
        (KernelAgent, here, None),
        (ExternalAgent, "reach:run-1".into(), Some(false)),
        (ExternalAgent, "outside-grant".into(), Some(false)),
    ] {
        assert_eq!(
            ask(class, id.clone(), vouched, "add", AgentSwitch::Allow).await,
            Err(AppRequestErrorCode::PersonOnly),
            "{id} on a guest's words"
        );
    }
}

/// Grants of agents on another machine that does not say whose words they work on: a Room agent's run, one under `/sudo`, an outside agent's.
const FORWARDED_FOR_AGENTS: [&str; 3] = ["reach:run-1", "sudo:window-1", "outside-grant"];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_on_another_machine_cannot_loosen_a_switch() {
    let app = fixture().await;
    let allow = || {
        LocalDaemonRequest::SetAppAgentRule(SetAppAgentRuleRequest {
            installation_id: APP.into(),
            change: switch("clear", AgentSwitch::Allow),
        })
    };
    let refused = Ok(json!({"AppRequestFailed": {"code": "person_only"}}));
    for value in [AgentSwitch::Ask, AgentSwitch::Off] {
        app.set("clear", value).await;
        for grant in FORWARDED_FOR_AGENTS {
            let said = app.forwarded(grant, allow()).await;
            assert_eq!(said, refused, "{grant} {value:?}");
        }
    }
    let theirs = app.forwarded("owner:alice", allow()).await.unwrap();
    assert!(theirs.get("AppAgentRules").is_some(), "{theirs}");
}

fn device(command: Value) -> LocalDaemonRequest {
    LocalDaemonRequest::Device(serde_json::from_value(json!({"command": command})).unwrap())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_cameras_switch_has_only_allow_and_off_and_stored_ask_reads_off() {
    let photo = action("camera_capture_photo");
    let app = fixture_of("com.chariox.camera", vec![photo]).await;
    let take = || device(json!({"op": "camera", "action": "capture_photo"}));
    let cards = || app.rig.runtime.list_owner_interactions("alice");

    // 1. A stored Ask from an earlier version reads as Off, never Allow, and never raises a card.
    app.rig
        .runtime
        .owned
        .durable_state_store
        .app_agent_rule_command(
            "alice",
            APP,
            AgentRuleCommand::SetSwitch {
                group: "add".into(),
                value: AgentSwitch::Ask,
            },
        )
        .unwrap();
    let listed = app.request(RuleSetter::Person, None).await.unwrap();
    let LocalDaemonResponse::AppAgentRules { groups, .. } = listed else {
        panic!("expected AppAgentRules: {listed:?}");
    };
    let add_group = groups.iter().find(|g| g.id == "add").unwrap();
    assert_eq!(
        add_group.value,
        AgentSwitch::Off,
        "stored Ask on Camera must read as Off, never Allow"
    );
    assert_eq!(
        app.request(RuleSetter::Person, Some(switch("add", AgentSwitch::Ask)))
            .await
            .unwrap_err(),
        AppRequestErrorCode::InvalidRequest,
        "setting Ask on Camera must be refused"
    );

    // 2. While Off (or migrated from Ask), capture_photo returns TURNED_OFF with 0 cards; the
    //    person's own request goes straight to the camera.
    for grant in FORWARDED_FOR_AGENTS {
        let said = app.forwarded(grant, take()).await;
        assert_eq!(said.unwrap_err(), "TURNED_OFF", "{grant}");
    }
    assert!(cards().is_empty());
    let theirs = app.forwarded("owner:alice", take()).await;
    assert_ne!(theirs.err().as_deref(), Some("TURNED_OFF"));
    assert!(cards().is_empty());

    // 2b. Check the owner's agent gets the one-sentence + yes guidance when Camera is Off, and an
    //     App broker cannot call set_access on device.camera.
    let mut owner_agent_cmd = crate::runtime::command::KernelCommand::from_local_request(
        "cam-owner-agent",
        None,
        None,
        &take(),
    );
    owner_agent_cmd.caller.connection_class =
        Some(crate::local::KernelConnectionClass::KernelAgent);
    owner_agent_cmd.caller.user_id = Some("alice".into());
    let off_err = app
        .rig
        .router
        .dispatch(owner_agent_cmd, take())
        .await
        .unwrap_err();
    let off_msg = off_err.to_string();
    assert!(
        off_msg.contains("camera is off") && off_msg.contains("camera set_access"),
        "expected one-sentence off guidance for owner's agent: {off_msg}"
    );
    // An App has no SetAppAgentRule or set_access capability; even with deviceCamera enabled it
    // cannot deserialize a set_access command.
    assert!(
        serde_json::from_value::<crate::local::CameraCommand>(json!({
            "action": "set_access",
            "allow": true
        }))
        .is_err(),
        "CameraCommand must not expose set_access to Apps"
    );

    // 3. An agent acting on its own (person_asked=false), an outside agent, and a guest cannot
    //    switch Camera on.
    let enable_camera: LocalDaemonRequest = serde_json::from_value(
        crate::transport::runtime_tools::camera::command_request(&[
            "camera".into(),
            "set_access".into(),
            r#"{"allow":true}"#.into(),
        ])
        .unwrap()
        .unwrap()["request"]
            .clone(),
    )
    .unwrap();
    let refused = Ok(json!({"AppRequestFailed": {"code": "person_only"}}));
    assert_eq!(
        app.forwarded_asked("alice", "reach:run-1", false, enable_camera.clone())
            .await,
        refused,
        "an owner's agent acting on its own must not turn Camera on"
    );
    assert_eq!(
        app.forwarded_asked("alice", "outside-grant", true, enable_camera.clone())
            .await,
        refused,
        "an outside agent must not turn Camera on"
    );
    let guest_res = app
        .rig
        .runtime
        .app_agent_rule_request(
            "guest-user".into(),
            "com.chariox.camera".into(),
            RuleSetter::AnotherAgent,
            enable_camera.clone(),
        )
        .await;
    assert_eq!(
        guest_res.unwrap_err(),
        AppRequestErrorCode::Unauthorized,
        "a guest must not switch Camera on"
    );

    // 4. After the person says yes in the conversation (person_asked=true), the owner's own agent
    //    switches Camera on (no card) and then capture_photo runs at once (no card).
    let enabled = app
        .forwarded_asked("alice", "reach:run-1", true, enable_camera)
        .await
        .unwrap();
    assert!(enabled.get("AppAgentRules").is_some(), "{enabled}");
    let after_enable = app
        .forwarded_asked("alice", "reach:run-1", true, take())
        .await;
    assert_ne!(
        after_enable.err().as_deref(),
        Some("TURNED_OFF"),
        "photo should run at once once Camera is switched to Allow"
    );
    assert!(cards().is_empty(), "no card may open for Camera");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn camera_set_access_forwards_person_asked_across_kernels_and_works_for_local_agent() {
    let app = fixture_of("com.chariox.camera", vec![action("camera_capture_photo")]).await;
    app.set("add", AgentSwitch::Off).await;
    let grant_id = format!("reach:{}", app.rig.run.id());
    let enable_camera: LocalDaemonRequest = serde_json::from_value(
        crate::transport::runtime_tools::camera::command_request(&[
            "camera".into(),
            "set_access".into(),
            r#"{"allow":true}"#.into(),
        ])
        .unwrap()
        .unwrap()["request"]
            .clone(),
    )
    .unwrap();
    let disable_camera: LocalDaemonRequest = serde_json::from_value(
        crate::transport::runtime_tools::camera::command_request(&[
            "camera".into(),
            "set_access".into(),
            r#"{"allow":false}"#.into(),
        ])
        .unwrap()
        .unwrap()["request"]
            .clone(),
    )
    .unwrap();
    let target_presence = chariox_relay::protocol::RelayKernelPresence {
        kernel_id: "kernel-phone".into(),
        machine_id: "machine-phone".into(),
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
    let origin = crate::runtime::kernel_gateway::Origin {
        grant_id: grant_id.clone(),
        harness: "claude".into(),
        background_work: None,
    };
    let own = app.rig.runtime.owned.config_projection.snapshot();

    // 1. Without an active owner prompt in the turn, the origin gateway sets person_asked=false
    //    for SetAppAgentRule. Another machine that says no more than that is refused with
    //    person_only; here the kernel knows that no guest wrote, and the agent acts for the owner.
    let session = app
        .rig
        .runtime
        .owned
        .session_store
        .get_session(&app.rig.session)
        .unwrap();
    app.rig
        .runtime
        .owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, app.rig.agent.id());
    let obo_unasked = crate::runtime::kernel_gateway::on_behalf_of_for_forward(
        &own,
        &origin,
        &enable_camera,
        &target_presence,
        &app.rig.runtime,
    );
    assert!(
        !obo_unasked.person_asked,
        "origin gateway must set person_asked=false when no owner prompt is active"
    );
    assert_eq!(
        app.forwarded_asked(
            "alice",
            &obo_unasked.grant_id,
            obo_unasked.person_asked,
            enable_camera.clone()
        )
        .await,
        Ok(json!({"AppRequestFailed": {"code": "person_only"}})),
    );
    let mut local_unasked = crate::runtime::command::KernelCommand::from_local_request(
        &grant_id,
        None,
        None,
        &enable_camera,
    );
    local_unasked.caller.caller_id = grant_id.clone();
    local_unasked.caller.connection_class = Some(crate::local::KernelConnectionClass::KernelAgent);
    local_unasked.caller.user_id = Some("alice".into());
    assert!(matches!(
        app.rig
            .router
            .dispatch(local_unasked, enable_camera.clone())
            .await
            .unwrap(),
        LocalDaemonResponse::AppAgentRules { .. }
    ));
    app.set("add", AgentSwitch::Off).await;

    // 2. Once the owner writes in the agent's current turn, origin gateway sets person_asked=true
    //    on SetAppAgentRule, and BOTH cross-kernel forwarding and a local KernelAgent caller
    //    switch Camera on without a card.
    let owner_prompt = crate::session::PromptQueueItem::new(
        "owner-yes-prompt",
        "owner-terminal-attachment",
        app.rig.agent.id(),
        "yes, switch the camera on and take a photo",
        crate::session::PromptStatus::Running,
    );
    app.rig
        .runtime
        .owned
        .prompt_state_owner
        .submit_prompt_of_stopped_start(&session, owner_prompt)
        .unwrap();

    let obo_asked = crate::runtime::kernel_gateway::on_behalf_of_for_forward(
        &own,
        &origin,
        &enable_camera,
        &target_presence,
        &app.rig.runtime,
    );
    assert!(
        obo_asked.person_asked,
        "origin gateway must set person_asked=true on SetAppAgentRule when the owner wrote in the turn"
    );
    let cross_enabled = app
        .forwarded_asked(
            "alice",
            &obo_asked.grant_id,
            obo_asked.person_asked,
            enable_camera.clone(),
        )
        .await
        .unwrap();
    assert!(
        cross_enabled.get("AppAgentRules").is_some(),
        "cross-kernel camera set_access allow=true should succeed: {cross_enabled}"
    );

    // Turn back Off, then prove local KernelAgent on the same kernel also succeeds via reach_person_asked.
    let _ = app
        .forwarded_asked("alice", &grant_id, true, disable_camera)
        .await
        .unwrap();
    let mut local_asked = crate::runtime::command::KernelCommand::from_local_request(
        &grant_id,
        None,
        None,
        &enable_camera,
    );
    local_asked.caller.caller_id = grant_id.clone();
    local_asked.caller.connection_class = Some(crate::local::KernelConnectionClass::KernelAgent);
    local_asked.caller.user_id = Some("alice".into());
    assert!(matches!(
        app.rig
            .router
            .dispatch(local_asked, enable_camera.clone())
            .await
            .unwrap(),
        LocalDaemonResponse::AppAgentRules { .. }
    ));

    // 3. If a guest writes into the turn, person_asked drops back to false on the origin gateway,
    //    and the agent no longer switches the camera on here either.
    let _ = app.rig.runtime.note_someone_writes(
        &app.rig.session,
        app.rig.agent.id(),
        Ok((crate::session::PromptWriter::Guest, None)),
    );
    let obo_guest_joined = crate::runtime::kernel_gateway::on_behalf_of_for_forward(
        &own,
        &origin,
        &enable_camera,
        &target_presence,
        &app.rig.runtime,
    );
    assert!(
        !obo_guest_joined.person_asked,
        "origin gateway must set person_asked=false once a guest wrote in the turn"
    );
    app.set("add", AgentSwitch::Off).await;
    let mut for_a_guest = crate::runtime::command::KernelCommand::from_local_request(
        "camera-for-a-guest",
        None,
        None,
        &enable_camera,
    );
    for_a_guest.caller.caller_id = grant_id;
    for_a_guest.caller.connection_class = Some(crate::local::KernelConnectionClass::KernelAgent);
    for_a_guest.caller.user_id = Some("alice".into());
    assert!(matches!(
        app.rig
            .router
            .dispatch(for_a_guest, enable_camera)
            .await
            .unwrap(),
        LocalDaemonResponse::AppRequestFailed {
            code: AppRequestErrorCode::PersonOnly
        }
    ));
}

/// The first machine knows who wrote in the turn, so it tells the second: for a device request and
/// for the answer to a device's own code card.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_passed_on_device_request_says_whether_the_owner_or_a_guest_asked() {
    let app = fixture().await;
    let runtime = &app.rig.runtime;
    let target = chariox_relay::protocol::RelayKernelPresence {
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
    let origin = crate::runtime::kernel_gateway::Origin {
        grant_id: format!("reach:{}", app.rig.run.id()),
        harness: "claude".into(),
        background_work: None,
    };
    let own = runtime.owned.config_projection.snapshot();
    let requests = [
        device(json!({"op": "bluetooth", "action": "pair", "address": "AA:00:00:00:00:03"})),
        LocalDaemonRequest::RespondToInteraction(crate::local::RespondToInteractionRequest {
            session_id: crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE.into(),
            interaction_id: "bluetooth-pair-1".into(),
            choice_id: "pair".into(),
            custom_reply: None,
            username: None,
            passkey: None,
            passkey_remember_minutes: None,
            files: None,
        }),
    ];
    let vouched = || {
        requests
            .iter()
            .map(|request| {
                crate::runtime::kernel_gateway::on_behalf_of_for_forward(
                    &own, &origin, request, &target, runtime,
                )
                .person_asked
            })
            .collect::<Vec<_>>()
    };
    let session = runtime
        .owned
        .session_store
        .get_session(&app.rig.session)
        .unwrap();
    let prompts = &runtime.owned.prompt_state_owner;
    prompts.complete_active_prompt_only(&session, app.rig.agent.id());
    prompts
        .submit_prompt_of_stopped_start(
            &session,
            crate::session::PromptQueueItem::new(
                "owner-pairs",
                "owner-terminal-attachment",
                app.rig.agent.id(),
                "pair my keyboard with the desk computer",
                crate::session::PromptStatus::Running,
            ),
        )
        .unwrap();
    assert_eq!(vouched(), [true, true]);
    let _ = runtime.note_someone_writes(
        &app.rig.session,
        app.rig.agent.id(),
        Ok((crate::session::PromptWriter::Guest, None)),
    );
    assert_eq!(vouched(), [false, false]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_on_another_machine_cannot_start_the_location() {
    let app = fixture().await;
    let start = || device(json!({"op": "location", "action": "start", "interval_s": 60}));
    for grant in FORWARDED_FOR_AGENTS {
        let said = app.forwarded(grant, start()).await;
        assert_eq!(said.unwrap_err(), "location_denied", "{grant}");
    }
    let theirs = app.forwarded("owner:alice", start()).await;
    assert_ne!(theirs.err().as_deref(), Some("location_denied"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_switch_sends_an_agent_on_another_machine_its_new_list() {
    let app = fixture().await;
    let agents = &app.rig.runtime.owned.agent_store;
    let id = app.rig.agent.id();
    agents
        .bind_remote_execution(
            id,
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: "worker".into(),
                worker_machine_id: "worker-machine".into(),
                execution_lease_id: "lease".into(),
                leased_agent_id: "leased-agent".into(),
                active_worker_provider_run_id: None,
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: None,
            },
        )
        .unwrap();
    let sent = || {
        agents
            .get_agent(id)
            .unwrap()
            .remote_extension_manifest_sync()
            .is_some()
    };
    app.request(RuleSetter::Person, None).await.unwrap();
    assert!(!sent(), "reading the switches sends nothing");
    app.set("clear", AgentSwitch::Off).await;
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !sent() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the switch reaches the agent's machine");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_is_off_is_named_once_in_the_agents_tools() {
    let app = fixture().await;
    let described = || {
        app.rig
            .runtime
            .app_view_tool_specs(std::slice::from_ref(&app.rig.run))
            .into_iter()
            .map(|spec| spec.description)
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(!described().contains("Turned off"));
    app.set("clear", AgentSwitch::Off).await;
    let said = described();
    assert_eq!(said.matches("Clear lists").count(), 1, "{said}");
    assert!(said.contains("Turned off by the person: com.example.state: Clear lists."));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn card_276_non_spends_runs_without_card_while_spends_and_stored_rules_hold() {
    let declared = vec![
        action("send_mail"),
        action("erase_mail"),
        action("setup_account"),
        action("buy_stamps"),
    ];
    let mut config = DaemonConfig::for_tests();
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        relay_url: "wss://cloud-relay".into(),
        user_id: "alice".into(),
        realm_id: "test".into(),
        ..Default::default()
    });
    let mut rig = rig_from(false, false, config);
    let custom_groups: Vec<AgentActionGroup> = serde_json::from_value(json!([
        {"id": "send", "name": "Send mail", "does": "change", "labels": ["reaches_people"], "actions": ["send_mail"]},
        {"id": "erase", "name": "Erase mail", "does": "change", "labels": ["permanent"], "actions": ["erase_mail"]},
        {"id": "accounts", "name": "Accounts", "does": "change", "labels": ["security"], "actions": ["setup_account"]},
        {"id": "pay", "name": "Buy stamps", "does": "change", "labels": ["spends"], "actions": ["buy_stamps"]}
    ]))
    .unwrap();
    let generation = rig.install_signed_v2_app_with_groups(
        "com.example.state",
        "1.0.0",
        &declared,
        custom_groups.clone(),
        json!({}),
        false,
    );
    rig.grant().await;
    test_backend::serve(&rig.session, "view_actions", json!(declared));
    for UiActionDeclaration { name, .. } in &declared {
        test_backend::serve(&rig.session, name, json!({"done": name}));
    }
    let mut context = rig.context_at(generation, declared);
    context.facts.groups = custom_groups;
    let app = Fixture { rig, context };

    // reaches_people, permanent, and security all start at Allow (no card).
    for name in ["send_mail", "erase_mail", "setup_account"] {
        let out = app.call(name, json!({}), "cancel").await;
        assert_eq!(
            (out.code.as_deref(), out.asked),
            (None, false),
            "{name} should run without asking by default"
        );
    }
    // spends still asks first.
    let pay = app.call("buy_stamps", json!({}), "cancel").await;
    assert_eq!(
        (pay.code.as_deref(), pay.asked),
        (Some("DECLINED"), true),
        "spends must still ask first"
    );

    // Stored Ask and Off rules are honored, and an agent cannot loosen Off.
    app.set("send", AgentSwitch::Ask).await;
    app.set("erase", AgentSwitch::Off).await;
    let ask_out = app.call("send_mail", json!({}), "cancel").await;
    assert_eq!(
        (ask_out.code.as_deref(), ask_out.asked),
        (Some("DECLINED"), true)
    );
    let off_out = app.call("erase_mail", json!({}), "confirm").await;
    assert_eq!(
        (off_out.code.as_deref(), off_out.asked),
        (Some("TURNED_OFF"), false)
    );
    assert_eq!(
        app.request(
            RuleSetter::AnotherAgent,
            Some(switch("erase", AgentSwitch::Allow))
        )
        .await,
        Err(AppRequestErrorCode::PersonOnly)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn card_276_send_mail_waits_for_unlock_on_locked_phone() {
    let declared = vec![action("send_mail")];
    let mut config = DaemonConfig::for_tests();
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        relay_url: "wss://cloud-relay".into(),
        user_id: "alice".into(),
        realm_id: "test".into(),
        ..Default::default()
    });
    let mut rig = rig_from(false, false, config);
    let custom_groups: Vec<AgentActionGroup> = serde_json::from_value(json!([
        {"id": "send", "name": "Send mail", "does": "change", "labels": ["reaches_people"], "actions": ["send_mail"]}
    ]))
    .unwrap();
    // The App signs its way out, as one that sends mail does.
    let generation = rig.install_signed_v2_app_with_groups(
        "com.example.state",
        "1.0.0",
        &declared,
        custom_groups.clone(),
        json!({"network": [{"origin": "https://mail.example.com", "methods": ["POST"]}]}),
        false,
    );
    rig.grant().await;
    test_backend::serve(&rig.session, "view_actions", json!(declared));
    test_backend::serve(&rig.session, "send_mail", json!({"done": "send_mail"}));
    let mut context = rig.context_at(generation, declared);
    context.facts.groups = custom_groups;
    context.facts.leaves_the_machine = true;

    let prompt_id = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session)
        .unwrap()
        .active_prompt_for_agent(rig.agent.id())
        .unwrap()
        .id()
        .to_owned();
    let device = rig.runtime.device_services();
    device.set_shell_lock_for_test(true);
    device.spoken_turns().add(&prompt_id);

    let invoke =
        rig.runtime
            .invoke_declared(rig.run.id(), &rig.agent, &context, "send_mail", json!({}));
    tokio::pin!(invoke);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(300), &mut invoke)
            .await
            .is_err(),
        "Send mail on a locked phone spoken turn must wait for unlock"
    );
    assert_eq!(test_backend::asked(&rig.session, "send_mail").len(), 0);

    device.set_shell_lock_for_test(false);
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(5), invoke)
        .await
        .expect("Send mail proceeds after unlock without a confirmation card");
    assert!(outcome.is_ok(), "{outcome:?}");
    assert_eq!(test_backend::asked(&rig.session, "send_mail").len(), 1);
    assert!(open_card(&rig).is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_1775_confirmation_previews_leave_agent_mcp_catalog_and_control_requests_honor_off() {
    let mut send = action("mail_send");
    send.confirmation_view = Some("mail_send_preview".into());
    let declared = vec![action("mail_search"), send, action("mail_sign_in")];
    let mut config = DaemonConfig::for_tests();
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        relay_url: "wss://cloud-relay".into(),
        user_id: "alice".into(),
        realm_id: "test".into(),
        ..Default::default()
    });
    let mut rig = rig_from(false, false, config);
    let custom_groups: Vec<AgentActionGroup> = serde_json::from_value(json!([
        {"id": "read", "name": "Read mail", "does": "read", "labels": ["private"], "actions": ["mail_search"]},
        {"id": "send", "name": "Send mail", "does": "change", "labels": ["reaches_people"], "actions": ["mail_send"]},
        {"id": "accounts", "name": "Set up accounts", "does": "change", "labels": ["security"], "actions": ["mail_sign_in"]}
    ]))
    .unwrap();
    let generation = rig.install_signed_v2_app_with_groups(
        "com.chariox.mail",
        "1.0.0",
        &declared,
        custom_groups.clone(),
        json!({}),
        false,
    );
    rig.grant().await;
    let mut context = rig.context_at(generation, declared);
    context.facts.groups = custom_groups;
    let app = Fixture { rig, context };

    // 1. Confirmation-view preview tools are never projected into an agent's MCP tool list.
    let projected = app
        .rig
        .runtime
        .app_control()
        .app_extension_tools_for_agent(&app.rig.agent, &std::collections::BTreeSet::new())
        .unwrap();
    assert!(
        projected
            .iter()
            .any(|tool| tool.tool_name.starts_with("app_mail_send_")),
        "declared action mail_send is projected: {projected:?}"
    );
    assert!(
        !projected
            .iter()
            .any(|tool| tool.tool_name.contains("mail_send_preview")),
        "confirmationView preview must not be projected as an agent MCP tool: {projected:?}"
    );

    // Bind an existing account so we prove agent RevokeAppAccount leaves it intact while the
    // owner's own RevokeAppAccount removes it.
    app.rig
        .runtime
        .owned
        .durable_state_store
        .app_account_command(AccountCommand::Bind {
            owner: "alice".into(),
            installation: APP.into(),
            binding: AccountBinding::http(
                "alice".into(),
                "mail-account".into(),
                "entry-alice".into(),
                RouteSafety::Write,
                1,
            ),
        })
        .unwrap();

    // 2. When Read mail is Off, ListAppAccounts is refused with TURNED_OFF for agents (including
    // forwarded reach, /sudo, and outside grants), while the owner's own request still succeeds.
    app.set("read", AgentSwitch::Off).await;
    let list_accounts = || {
        LocalDaemonRequest::ListAppAccounts(crate::local::AppWorkerRequest {
            installation_id: APP.into(),
        })
    };
    for grant in FORWARDED_FOR_AGENTS {
        let said = app.forwarded(grant, list_accounts()).await;
        assert_eq!(said.unwrap_err(), "TURNED_OFF", "{grant}");
    }
    let owner_list = app.forwarded("owner:alice", list_accounts()).await.unwrap();
    assert!(
        owner_list["AppAccounts"]["accounts"]
            .as_array()
            .is_some_and(|accounts| accounts.iter().any(|a| a["account"] == "alice")),
        "{owner_list}"
    );

    // 3. When Set up accounts (security) is Off, StartAppOAuth, GrantAppAccount, and
    // RevokeAppAccount are refused with TURNED_OFF for agents, while the owner still succeeds.
    app.set("accounts", AgentSwitch::Off).await;
    let start_oauth = || {
        LocalDaemonRequest::StartAppOAuth(crate::local::StartAppOAuthRequest {
            installation_id: APP.into(),
            sign_in: "google".into(),
            account: "carol".into(),
            email: "carol@example.test".into(),
            present_in_session_id: None,
        })
    };
    let grant_account = || {
        LocalDaemonRequest::GrantAppAccount(crate::local::GrantAppAccountRequest {
            installation_id: APP.into(),
            account: "alice".into(),
            credential: "mail-account".into(),
            vault_credential_id: "cred-1".into(),
            allow: chariox_app_package::RouteSafety::Write,
            auth_kind: None,
            tcp_endpoints: vec![],
        })
    };
    let revoke_account = || {
        LocalDaemonRequest::RevokeAppAccount(crate::local::RevokeAppAccountRequest {
            installation_id: APP.into(),
            account: "alice".into(),
        })
    };
    for grant in FORWARDED_FOR_AGENTS {
        assert_eq!(
            app.forwarded(grant, start_oauth()).await.unwrap_err(),
            "TURNED_OFF",
            "StartAppOAuth {grant}"
        );
        assert_eq!(
            app.forwarded(grant, grant_account()).await.unwrap_err(),
            "TURNED_OFF",
            "GrantAppAccount {grant}"
        );
        assert_eq!(
            app.forwarded(grant, revoke_account()).await.unwrap_err(),
            "TURNED_OFF",
            "RevokeAppAccount {grant}"
        );
    }
    let owner_revoke = app
        .forwarded("owner:alice", revoke_account())
        .await
        .unwrap();
    assert_eq!(
        owner_revoke["AppAccounts"]["accounts"],
        json!([]),
        "{owner_revoke}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_mail_waits_for_the_phone_even_on_an_unlocked_computer() {
    let declared = vec![action("send_mail")];
    let mut config = DaemonConfig::for_tests();
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        relay_url: "wss://cloud-relay".into(),
        user_id: "alice".into(),
        realm_id: "test".into(),
        ..Default::default()
    });
    let mut rig = rig_from(false, false, config);
    let custom_groups: Vec<AgentActionGroup> = serde_json::from_value(json!([
        {"id": "send", "name": "Send mail", "does": "change", "labels": ["reaches_people"], "actions": ["send_mail"]}
    ]))
    .unwrap();
    // The App signs its way out, as one that sends mail does.
    let generation = rig.install_signed_v2_app_with_groups(
        "com.example.state",
        "1.0.0",
        &declared,
        custom_groups.clone(),
        json!({"network": [{"origin": "https://mail.example.com", "methods": ["POST"]}]}),
        false,
    );
    rig.grant().await;
    test_backend::serve(&rig.session, "view_actions", json!(declared));
    test_backend::serve(&rig.session, "send_mail", json!({"done": "send_mail"}));
    let mut context = rig.context_at(generation, declared);
    context.facts.groups = custom_groups;
    context.facts.leaves_the_machine = true;

    let prompt_id = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session)
        .unwrap()
        .active_prompt_for_agent(rig.agent.id())
        .unwrap()
        .id()
        .to_owned();
    let device = rig.runtime.device_services();
    assert!(!device.is_locked());
    rig.runtime.remote_turn_for_test(&prompt_id, true);

    let invoke =
        rig.runtime
            .invoke_declared(rig.run.id(), &rig.agent, &context, "send_mail", json!({}));
    tokio::pin!(invoke);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(300), &mut invoke)
            .await
            .is_err(),
        "Send mail on a locked phone spoken turn must wait for unlock"
    );
    assert_eq!(test_backend::asked(&rig.session, "send_mail").len(), 0);

    let question = rig.runtime.phone_question_for_test(&prompt_id).unwrap();
    assert!(rig
        .runtime
        .phone_finish_for_test(&prompt_id, &question, true));
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(5), invoke)
        .await
        .expect("Send mail proceeds after unlock without a confirmation card");
    assert!(outcome.is_ok(), "{outcome:?}");
    assert_eq!(test_backend::asked(&rig.session, "send_mail").len(), 1);
    assert!(open_card(&rig).is_none());
}

/// Row 2776: an agent finds a payment on Allow and sets it to Allow again, and the person changes it between the agent's
/// look and its write. What the person set stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_never_writes_over_the_payment_that_the_person_just_changed() {
    let app = fixture().await;
    let store = &app.rig.runtime.owned.durable_state_store;
    for persons in [AgentSwitch::Off, AgentSwitch::Ask] {
        app.set("clear", AgentSwitch::Allow).await;
        let looks = Arc::new(AtomicUsize::new(0));
        store.after_app_agent_rules_read.set(Some(Box::new({
            let (looks, store) = (Arc::clone(&looks), store.clone());
            move || {
                if looks.fetch_add(1, Ordering::Relaxed) == 0 {
                    let change = AgentRuleCommand::SetSwitch {
                        group: "clear".into(),
                        value: persons,
                    };
                    store.app_agent_rule_command("alice", APP, change).unwrap();
                }
            }
        })));
        let agents = app
            .request(
                RuleSetter::AgentForTheOwner,
                Some(switch("clear", AgentSwitch::Allow)),
            )
            .await;
        store.after_app_agent_rules_read.set(None);
        agents.unwrap();
        assert!(looks.load(Ordering::Relaxed) > 0, "the agent looked");
        assert_eq!(switches(&app).await["clear"], persons);
    }
}

/// Row 2776: "Always for this agent" sleeps while the person has the payment on Off. An agent does not wake it by asking for
/// Ask; the person does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_wakes_no_always_for_a_payment_the_person_turned_off() {
    let app = fixture().await;
    let list = || json!({"list": "a"});
    let agent_asks = || {
        app.request(
            RuleSetter::AgentForTheOwner,
            Some(switch("clear", AgentSwitch::Ask)),
        )
    };
    assert!(app.call("wipe", list(), "always").await.asked);
    app.set("clear", AgentSwitch::Off).await;
    assert_eq!(
        agent_asks().await.err(),
        Some(AppRequestErrorCode::PersonOnly)
    );
    let off = app.call("wipe", list(), "cancel").await;
    assert_eq!(
        (off.code.as_deref(), off.asked),
        (Some("TURNED_OFF"), false)
    );
    assert_eq!(app.runs("wipe"), 1, "only the call the person said yes to");

    // What the next start of the kernel reads.
    let path = app.rig.runtime.owned.durable_state_store.path();
    let stored = crate::durable_state::DurableKernelStateStore::open(path.to_path_buf())
        .unwrap()
        .app_agent_rules("alice", APP, &app.context.facts.groups)
        .unwrap();
    assert_eq!(stored.switches["clear"], AgentSwitch::Off);
    let [always] = stored.exceptions.try_into().unwrap();

    // The person's own Ask wakes it.
    app.set("clear", AgentSwitch::Ask).await;
    let woken = app.call("wipe", list(), "cancel").await;
    assert_eq!((woken.code.as_deref(), woken.asked), (None, false));

    // Without one an agent may set Ask again: every payment asks the person.
    app.set("clear", AgentSwitch::Off).await;
    let end = AppAgentRuleChange::EndException {
        exception_id: always.id,
    };
    app.request(RuleSetter::Person, Some(end)).await.unwrap();
    agent_asks().await.unwrap();
    assert!(app.call("wipe", list(), "cancel").await.asked);
    assert_eq!(app.runs("wipe"), 2);
}

/// Row 2776: the same when the person turns it off between the agent's look and its write.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_wakes_no_always_that_the_person_turns_off_meanwhile() {
    let app = fixture().await;
    assert!(app.call("wipe", json!({"list": "a"}), "always").await.asked);
    app.set("clear", AgentSwitch::Allow).await;
    let agents = {
        let _off = app.the_person_turns_it_off_after_the_next_look("clear");
        app.request(
            RuleSetter::AgentForTheOwner,
            Some(switch("clear", AgentSwitch::Ask)),
        )
        .await
    };
    assert_eq!(agents.err(), Some(AppRequestErrorCode::PersonOnly));
    assert_eq!(switches(&app).await["clear"], AgentSwitch::Off);
    let off = app.call("wipe", json!({"list": "a"}), "cancel").await;
    assert_eq!(off.code.as_deref(), Some("TURNED_OFF"));
    assert_eq!(app.runs("wipe"), 1, "only the call the person said yes to");
}

/// Row 2776: a call that an "Always" covers looked at the person's rules, and they turn the group off before it runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_persons_off_stops_a_call_that_an_always_was_about_to_let_through() {
    let app = fixture().await;
    let list = || json!({"list": "a"});
    assert!(app.call("wipe", list(), "always").await.asked);
    let stopped = {
        let _off = app.the_person_turns_it_off_after_the_next_look("clear");
        app.call("wipe", list(), "cancel").await
    };
    assert_eq!(
        (stopped.code.as_deref(), stopped.asked),
        (Some("TURNED_OFF"), false)
    );
    assert_eq!(app.runs("wipe"), 1, "only the call the person said yes to");

    app.set("clear", AgentSwitch::Ask).await;
    let woken = app.call("wipe", list(), "cancel").await;
    assert_eq!((woken.code.as_deref(), woken.asked), (None, false));
    assert_eq!(app.runs("wipe"), 2, "the person's own Ask wakes it");
}

/// Row 2776: the person answers "Always" and turns the group off before that is kept. Nothing runs, and nothing is left
/// that a later Ask would wake.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_persons_off_leaves_no_always_of_a_card_answered_just_before() {
    let app = fixture().await;
    let rig = &app.rig;
    let list = || json!({"list": "a"});
    let invoke =
        rig.runtime
            .invoke_declared(rig.run.id(), &rig.agent, &app.context, "wipe", list());
    let (outcome, off) = tokio::join!(invoke, async {
        let card = pending_card(rig).await.expect("the person is asked");
        let off = app.the_person_turns_it_off_after_the_next_look("clear");
        rig.runtime
            .resolve_runtime_interaction(&rig.session, card.id(), "always", None)
            .await
            .unwrap();
        off
    });
    assert_eq!(outcome.unwrap_err().code, "TURNED_OFF");
    assert_eq!(app.runs("wipe"), 0);
    drop(off);

    app.set("clear", AgentSwitch::Ask).await;
    let next = app.call("wipe", list(), "always").await;
    assert!(next.asked, "the person is asked again");
    let kept = app.call("wipe", list(), "cancel").await;
    assert_eq!((kept.code.as_deref(), kept.asked), (None, false));
    assert_eq!(app.runs("wipe"), 2);
}

/// Row 2776: all switches at once, a payment among them. The agent is refused, and none has changed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_change_of_all_switches_changes_none() {
    let app = fixture_of(
        "com.chariox.camera",
        vec![action("camera_capture_photo"), action("pay")],
    )
    .await;
    app.set("*", AgentSwitch::Off).await;
    assert_eq!(
        app.request(
            RuleSetter::AgentForTheOwner,
            Some(switch("*", AgentSwitch::Allow))
        )
        .await
        .unwrap_err(),
        AppRequestErrorCode::PersonOnly
    );
    for (group, value) in switches(&app).await {
        assert_eq!(value, AgentSwitch::Off, "{group}");
    }
}

async fn switches(app: &Fixture) -> std::collections::BTreeMap<String, AgentSwitch> {
    let listed = app.request(RuleSetter::Person, None).await.unwrap();
    let LocalDaemonResponse::AppAgentRules { groups, .. } = listed else {
        panic!("expected AppAgentRules: {listed:?}");
    };
    groups
        .into_iter()
        .map(|group| (group.id, group.value))
        .collect()
}
