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

struct Fixture {
    rig: Rig,
    context: ViewContext,
}

/// An App whose release is really installed, with a backend that answers its functions.
async fn fixture() -> Fixture {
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
struct Outcome {
    code: Option<String>,
    message: String,
    asked: bool,
}

impl Fixture {
    async fn call(&self, name: &str, input: Value, answer: &str) -> Outcome {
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
        by_agent: bool,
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
            .app_agent_rule_request("alice".into(), APP.into(), by_agent, request)
            .await
    }

    /// The answer to a request another machine of the person forwards under `grant`.
    async fn forwarded(&self, grant: &str, request: LocalDaemonRequest) -> Result<Value, String> {
        let command = format!("forwarded-{:016x}", rand::random::<u64>());
        let router = &self.rig.router;
        crate::transport::relay_client::forwarded_answer(router, "alice", grant, &command, request)
            .await
    }

    async fn set(&self, group: &str, value: AgentSwitch) {
        self.request(false, Some(switch(group, value)))
            .await
            .unwrap();
    }

    fn runs(&self, name: &str) -> usize {
        test_backend::asked(&self.rig.session, name).len()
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
        app.request(false, None).await.unwrap()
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
        false,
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
async fn an_agent_may_only_make_a_switch_stricter() {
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
        let said = app.request(true, Some(switch(group, value))).await;
        assert_eq!(said.map(|_| ()), answer, "{group} {value:?}");
    }
    // Saying Allow where it already runs leaves no trace of a person's word.
    app.set("add", AgentSwitch::Allow).await;
    let LocalDaemonResponse::AppAgentRules { groups, .. } = app.request(false, None).await.unwrap()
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

/// Grants of agents on another machine: a Room agent's run, one under `/sudo`, an outside agent's.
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
async fn the_cameras_switch_holds_for_an_agent_on_another_machine() {
    let photo = action("camera_capture_photo");
    let app = fixture_of("com.chariox.camera", vec![photo]).await;
    let take = || device(json!({"op": "camera", "action": "capture_photo"}));
    let cards = || app.rig.runtime.list_owner_interactions("alice");

    app.set("add", AgentSwitch::Off).await;
    for grant in FORWARDED_FOR_AGENTS {
        let said = app.forwarded(grant, take()).await;
        assert_eq!(said.unwrap_err(), "TURNED_OFF", "{grant}");
    }
    // The switch is about agents; the person's own request goes on to the camera.
    let theirs = app.forwarded("owner:alice", take()).await;
    assert_ne!(theirs.err().as_deref(), Some("TURNED_OFF"));
    assert!(cards().is_empty());

    app.set("add", AgentSwitch::Ask).await;
    for grant in ["reach:run-1", "outside-grant"] {
        let call = app.forwarded(grant, take());
        tokio::pin!(call);
        let card = loop {
            tokio::select! {
                said = &mut call => panic!("{grant} was not asked about: {said:?}"),
                () = tokio::time::sleep(std::time::Duration::from_millis(10)) => {
                    if let Some(card) = cards().pop() { break card; }
                }
            }
        };
        app.rig
            .runtime
            .resolve_terminal_runtime_interaction(
                crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE,
                &card.interaction_id,
                "deny",
                None,
                Some("alice"),
            )
            .await
            .unwrap();
        assert_eq!(call.await.unwrap_err(), "camera_agent_denied", "{grant}");
    }
    // `/sudo` is the person's yes to what asks, and their own request asks nobody: both go on to
    // the camera, which this machine may not have.
    for grant in ["sudo:window-1", "owner:alice"] {
        let call = app.forwarded(grant, take());
        let said = tokio::time::timeout(std::time::Duration::from_secs(60), call).await;
        let said = said.unwrap_or_else(|_| panic!("{grant} waits for a card: {:?}", cards()));
        assert_ne!(
            said.err().as_deref(),
            Some("camera_agent_denied"),
            "{grant}"
        );
    }
    assert!(cards().is_empty());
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
    app.request(false, None).await.unwrap();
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
        app.request(true, Some(switch("erase", AgentSwitch::Allow)))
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
