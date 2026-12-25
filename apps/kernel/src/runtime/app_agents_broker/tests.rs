use super::super::app_event_routing_broker::RoutingHost;
use super::*;
use crate::local::{LocalDaemonResponse, PersonInboxCardBody, PersonInboxNoticeOrigin};
use crate::runtime::command::{KernelCaller, KernelCommandSource};
use crate::runtime::event_catalog_control::AegsManagementHttpClient;
use crate::session::{PromptOrigin, PromptQueueItem};
use chariox_app_runtime::worker_peer::BrokerCancellation;
use std::sync::Arc;
use std::time::Duration;

fn broker_for(
    state: &crate::runtime::state::KernelRuntimeState,
    owner: &str,
    declared: Vec<AssetAccess>,
) -> (AppAgentsBroker, Arc<RoutingHost>) {
    let host = Arc::new(RoutingHost {
        state: state.clone(),
        management: AegsManagementHttpClient::default(),
    });
    let slot = RoutingHostSlot::default();
    slot.attach(&host);
    let broker = AppAgentsBroker::new(
        owner.to_owned(),
        "inst-todo-1".into(),
        "com.chariox.todo".into(),
        "ToDo".into(),
        declared,
        slot,
    );
    (broker, host)
}

fn request(method: &str, params: Value) -> (impl Drop, BrokerRequest) {
    let (signal, cancellation) = BrokerCancellation::fixture();
    (
        signal,
        BrokerRequest {
            id: "req-1".into(),
            method: method.into(),
            params,
            deadline: tokio::time::Instant::now() + Duration::from_secs(5),
            cancellation,
            callers: vec![],
            open_calls: vec![],
        },
    )
}

async fn runtime_with_agent() -> (
    crate::test_support::TestTempDir,
    crate::runtime::state::KernelRuntimeState,
    crate::session::RuntimeSession,
    crate::agent::AgentInstance,
) {
    let (dir, _config, state, room, agent) = restartable_runtime_with_agent().await;
    (dir, state, room, agent)
}

async fn restartable_runtime_with_agent() -> (
    crate::test_support::TestTempDir,
    crate::DaemonConfig,
    crate::runtime::state::KernelRuntimeState,
    crate::session::RuntimeSession,
    crate::agent::AgentInstance,
) {
    let dir = crate::test_support::TestTempDir::new("app-agents-broker");
    let worktree = dir.path().to_string_lossy().into_owned();
    let mut config = crate::DaemonConfig::for_tests();
    config.machine_name_for_tests = Some("mobian".into());
    let mut app = crate::DaemonApp::bootstrap(config.clone()).expect("the kernel should boot");
    let mut sessions = crate::app::KernelSessionService::new(&mut app);
    sessions
        .create_session(crate::session::CreateSessionRequest::new(
            worktree.clone(),
            worktree,
        ))
        .expect("the Room should be created");
    let state = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    )
    .runtime_state();
    let room = state.list_session_health_snapshots().pop().unwrap();
    let agent = state
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(room.id(), "dev-stub")
                .with_alias("todo-assistant"),
        )
        .await
        .unwrap();
    (dir, config, state, room, agent)
}

#[tokio::test]
async fn manifest_without_agents_capability_is_refused_for_list_and_prompt() {
    let (_dir, state, room, agent) = runtime_with_agent().await;
    let owner = room.owner_user_id().to_owned();

    // Empty capabilities.agents refuses both list and prompt.
    let (no_cap, _host1) = broker_for(&state, &owner, Vec::new());
    let (_s1, req1) = request("agents.list", json!({}));
    let list_err = no_cap.dispatch(req1).await.unwrap_err();
    assert_eq!(list_err.code, "CAPABILITY_DENIED");

    let (_s2, req2) = request(
        "agents.prompt",
        json!({
            "targetId": agent.id(),
            "kind": "assistant",
            "roomId": room.id(),
            "text": "Remind me to buy milk",
        }),
    );
    let prompt_err = no_cap.dispatch(req2).await.unwrap_err();
    assert_eq!(prompt_err.code, "CAPABILITY_DENIED");

    // Read-only capabilities.agents allows list, still refuses prompt.
    let (read_only, _host2) = broker_for(&state, &owner, vec![AssetAccess::Read]);
    let (_s3, req3) = request("agents.list", json!({}));
    let listed = read_only.dispatch(req3).await.unwrap();
    assert!(listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["id"] == agent.id()));
    let (_s4, req4) = request(
        "agents.prompt",
        json!({
            "targetId": agent.id(),
            "text": "Should fail without activate",
        }),
    );
    let prompt_err_read_only = read_only.dispatch(req4).await.unwrap_err();
    assert_eq!(prompt_err_read_only.code, "CAPABILITY_DENIED");
}

#[tokio::test]
async fn manifest_with_agents_capability_lists_and_prompts_with_verified_app_origin() {
    let (_dir, state, room, agent) = runtime_with_agent().await;
    let owner = room.owner_user_id().to_owned();

    let (broker, _host) = broker_for(
        &state,
        &owner,
        vec![AssetAccess::Read, AssetAccess::Activate],
    );

    let (_s1, req1) = request("agents.list", json!({}));
    let listed = broker.dispatch(req1).await.unwrap();
    let items = listed["items"].as_array().unwrap();
    let target_entry = items
        .iter()
        .find(|item| item["id"] == agent.id())
        .expect("spawned dev-stub agent must appear in agents.list");
    assert_eq!(target_entry["roomId"], room.id());
    assert_eq!(target_entry["kind"], "agent");
    assert_eq!(target_entry["name"], "todo-assistant");

    let (_s2, req2) = request(
        "agents.prompt",
        json!({
            "targetId": agent.id(),
            "kind": "agent",
            "roomId": room.id(),
            "text": "Task due: Prepare investor demo slides",
        }),
    );
    // Without picking the agent first, the App's request is refused with no card raised.
    let unpermitted = broker.dispatch(req2).await.unwrap_err();
    assert_eq!(unpermitted.code, "PERMISSION_REQUIRED");
    assert!(open_cards(&state, room.id()).await.is_empty());

    // Picking the agent stores permission directly; prompting now delivers immediately.
    allow_agent(
        &state,
        &owner,
        agent.id(),
        crate::local::AppAgentPromptDecision::Always,
    )
    .await;
    let (_s2b, req2b) = request(
        "agents.prompt",
        json!({
            "targetId": agent.id(),
            "kind": "agent",
            "roomId": room.id(),
            "text": "Task due: Prepare investor demo slides",
        }),
    );
    let prompted = broker.dispatch(req2b).await.unwrap();
    assert_eq!(prompted["ok"], true);
    assert!(prompted["promptId"]
        .as_str()
        .is_some_and(|id| !id.is_empty()));
    assert!(open_cards(&state, room.id()).await.is_empty());

    // Verify the submitted prompt carries the kernel-stamped App origin label and Notification origin.
    let item = sent_prompts(&state, room.id(), agent.id(), 1)
        .await
        .remove(0);
    assert_eq!(item.prompt_origin(), PromptOrigin::Notification);
    assert!(
        item.prompt()
            .starts_with("[App: ToDo (com.chariox.todo)]\n"),
        "prompt must carry verified App origin label: {:?}",
        item.prompt()
    );
    assert!(item.prompt().contains("Prepare investor demo slides"));

    // Foreign owner cannot prompt this owner's agent.
    let (other_owner_broker, _host_other) = broker_for(
        &state,
        "other-user",
        vec![AssetAccess::Read, AssetAccess::Activate],
    );
    let (_s3, req3) = request(
        "agents.prompt",
        json!({
            "targetId": agent.id(),
            "text": "Unauthorized prompt",
        }),
    );
    let err = other_owner_broker.dispatch(req3).await.unwrap_err();
    assert_eq!(err.code, "AGENT_NOT_FOUND");
}

#[tokio::test]
async fn host_notify_person_posts_fyi_notice_visible_in_person_inbox_and_supports_tag_dedupe() {
    let state = crate::test_support::allocation::runtime_with_rooms(1);
    let room = state.list_session_health_snapshots().pop().unwrap();
    let owner = room.owner_user_id().to_owned();

    // Notice works even without capabilities.agents.
    let (broker, _host) = broker_for(&state, &owner, Vec::new());

    // Multiline title is rejected.
    let (_s1, req1) = request("host.notify_person", json!({ "title": "Line 1\nLine 2" }));
    let bad = broker.dispatch(req1).await.unwrap_err();
    assert_eq!(bad.code, "INVALID_ARGUMENT");

    // Post tagged notice, then update with same tag (must deduplicate to 1 noticeId).
    let (_s2, req2) = request(
        "host.notify_person",
        json!({
            "title": "Buy coffee beans",
            "body": "Due at 10:00",
            "tag": "task-42",
        }),
    );
    let first = broker.dispatch(req2).await.unwrap();
    assert_eq!(first["ok"], true);
    let notice_id = first["noticeId"].as_str().unwrap().to_owned();

    let (_s3, req3) = request(
        "host.notify_person",
        json!({
            "title": "Buy coffee beans (updated)",
            "body": "Due at 10:15",
            "tag": "task-42",
        }),
    );
    let second = broker.dispatch(req3).await.unwrap();
    assert_eq!(second["noticeId"], notice_id);

    // Verify notice projects into PersonInbox (Notification Center) stamped with App display name.
    let caller = KernelCaller {
        user_id: Some(owner),
        ..KernelCaller::for_source(&KernelCommandSource::DaemonBackground)
    };
    let LocalDaemonResponse::PersonInbox { cards, .. } =
        crate::runtime::person_inbox::execute_person_inbox_request(&state, &caller).unwrap()
    else {
        panic!("expected PersonInbox response");
    };
    let matching: Vec<_> = cards
        .iter()
        .filter(|card| card.card_id == notice_id)
        .collect();
    assert_eq!(
        matching.len(),
        1,
        "tagged notice should appear once: {cards:?}"
    );
    let PersonInboxCardBody::Notice(notice) = &matching[0].body else {
        panic!("expected Notice card body");
    };
    assert_eq!(notice.origin, PersonInboxNoticeOrigin::Kernel);
    assert_eq!(notice.title, "ToDo: Buy coffee beans (updated)");
    assert_eq!(notice.body.as_deref(), Some("Due at 10:15"));
}

#[tokio::test]
async fn agents_list_and_prompt_expose_real_assistants_by_name_and_exclude_non_assistant_hidden_rooms(
) {
    let dir = crate::test_support::TestTempDir::new("app-agents-real-assistants");
    let worktree = dir.path().to_string_lossy().into_owned();
    let mut config = crate::DaemonConfig::for_tests();
    config.machine_name_for_tests = Some("mobian".into());
    let mut app = crate::DaemonApp::bootstrap(config).expect("the kernel should boot");

    let dev_stub_defaults = crate::session::SessionAgentDefaults {
        provider: "dev-stub".into(),
        ..crate::session::SessionAgentDefaults::default()
    };

    // 1. Regular visible Room in the default project: must be listed as kind="agent", NOT "assistant".
    let (regular_room, regular_agent) = app
        .create_session(
            crate::session::CreateSessionRequest::new(worktree.clone(), worktree.clone())
                .with_alias("mobian-6")
                .with_agent_defaults(dev_stub_defaults.clone()),
        )
        .expect("regular room should be created");

    // 2. Non-default real Row 1134 Assistant (hidden backing Room with assistant metadata).
    let mut planner_req =
        crate::session::CreateSessionRequest::new(worktree.clone(), worktree.clone())
            .with_hidden(true)
            .with_agent_defaults(dev_stub_defaults.clone());
    planner_req.assistant = Some(crate::session::SessionAssistant::new("Planner".into()));
    let (planner_room, planner_agent) = app
        .create_session(planner_req)
        .expect("planner assistant room should be created");

    // 3. Default real Row 1134 Assistant (must sort first, using its Assistant name, not agent-1).
    let mut chief_meta = crate::session::SessionAssistant::new("Chief of Staff".into());
    chief_meta.default_since_ms = Some(1_000);
    let mut chief_req =
        crate::session::CreateSessionRequest::new(worktree.clone(), worktree.clone())
            .with_hidden(true)
            .with_agent_defaults(dev_stub_defaults.clone());
    chief_req.assistant = Some(chief_meta);
    let (chief_room, chief_agent) = app
        .create_session(chief_req)
        .expect("chief assistant room should be created");

    // 4. Internal non-assistant hidden Room: must stay excluded from list AND refused by prompt.
    let (hidden_room, hidden_agent) = app
        .create_session(
            crate::session::CreateSessionRequest::new(worktree.clone(), worktree)
                .with_hidden(true)
                .with_agent_defaults(dev_stub_defaults),
        )
        .expect("internal hidden room should be created");

    let owner = regular_room.owner_user_id().to_owned();
    let state = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    )
    .runtime_state();
    let (broker, _host) = broker_for(
        &state,
        &owner,
        vec![AssetAccess::Read, AssetAccess::Activate],
    );

    let (_s1, list_req) = request("agents.list", json!({}));
    let listed = broker.dispatch(list_req).await.unwrap();
    let items = listed["items"].as_array().unwrap();

    // Exact ordering: default real Assistant -> other real Assistant -> regular Room agent.
    assert_eq!(items.len(), 3, "unexpected listed targets: {items:#?}");

    assert_eq!(items[0]["id"], chief_agent.id());
    assert_eq!(items[0]["kind"], "assistant");
    assert_eq!(items[0]["name"], "Chief of Staff");
    assert_eq!(items[0]["roomId"], chief_room.id());
    assert_eq!(items[0]["roomName"], "");
    assert_eq!(items[0]["machineName"], "mobian");

    assert_eq!(items[1]["id"], planner_agent.id());
    assert_eq!(items[1]["kind"], "assistant");
    assert_eq!(items[1]["name"], "Planner");
    assert_eq!(items[1]["roomId"], planner_room.id());
    assert_eq!(items[1]["roomName"], "");
    assert_eq!(items[1]["machineName"], "mobian");

    assert_eq!(items[2]["id"], regular_agent.id());
    assert_eq!(items[2]["kind"], "agent");
    assert_eq!(items[2]["roomId"], regular_room.id());
    assert_eq!(items[2]["roomName"], "mobian-6");
    assert_eq!(items[2]["machineName"], "mobian");

    assert!(
        items.iter().all(|item| item["id"] != hidden_agent.id()),
        "internal non-assistant hidden room must not appear in agents.list: {items:#?}"
    );

    // Prompting a real Assistant succeeds once picked and delivers to its hidden backing Room.
    allow_agent(
        &state,
        &owner,
        chief_agent.id(),
        crate::local::AppAgentPromptDecision::Always,
    )
    .await;
    let (_s2, prompt_chief) = request(
        "agents.prompt",
        json!({
            "targetId": chief_agent.id(),
            "kind": "assistant",
            "roomId": chief_room.id(),
            "text": "Todo due now: \"Review launch checklist\"",
        }),
    );
    let prompted = broker.dispatch(prompt_chief).await.unwrap();
    assert_eq!(prompted["ok"], true);
    assert!(prompted["promptId"]
        .as_str()
        .is_some_and(|id| !id.is_empty()));
    assert!(open_cards(&state, chief_room.id()).await.is_empty());
    let admitted = sent_prompts(&state, chief_room.id(), chief_agent.id(), 1)
        .await
        .remove(0);
    assert_eq!(admitted.prompt_origin(), PromptOrigin::Notification);
    assert!(admitted
        .prompt()
        .contains("Todo due now: \"Review launch checklist\""));

    // Prompting an internal non-assistant hidden Room is refused with AGENT_NOT_FOUND.
    let (_s3, prompt_hidden) = request(
        "agents.prompt",
        json!({
            "targetId": hidden_agent.id(),
            "roomId": hidden_room.id(),
            "text": "Should never reach internal hidden worker",
        }),
    );
    let hidden_err = broker.dispatch(prompt_hidden).await.unwrap_err();
    assert_eq!(hidden_err.code, "AGENT_NOT_FOUND");
}

/// All interaction cards open in the Room.
async fn open_cards(state: &crate::runtime::state::KernelRuntimeState, room: &str) -> Vec<String> {
    state
        .session_snapshot(room)
        .await
        .unwrap()
        .active_interactions()
        .iter()
        .map(|card| card.id().to_owned())
        .collect()
}

/// The agent's prompts once `count` of them arrived (the answer is applied off the card's thread).
async fn sent_prompts(
    state: &crate::runtime::state::KernelRuntimeState,
    room: &str,
    agent: &str,
    count: usize,
) -> Vec<PromptQueueItem> {
    for _ in 0..200 {
        let snapshot = state.session_snapshot(room).await.unwrap();
        let mut items: Vec<PromptQueueItem> = snapshot
            .active_prompt_for_agent(agent)
            .into_iter()
            .cloned()
            .collect();
        items.extend(
            snapshot
                .queued_prompts_for_agent(agent)
                .into_iter()
                .flatten()
                .cloned(),
        );
        if items.len() >= count {
            return items;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("{count} prompts never reached the agent");
}

/// Installs `inst-todo-1` if needed and stores the person's permission for one local agent.
async fn allow_agent(
    state: &crate::runtime::state::KernelRuntimeState,
    owner: &str,
    agent_id: &str,
    decision: crate::local::AppAgentPromptDecision,
) {
    use crate::local::{LocalDaemonRequest, SetAppAgentPermissionRequest};
    use crate::runtime::app_scheduled_events_runtime::tests::install_scheduled_test_app;
    if state
        .durable_state_store()
        .active_app_release_trust_binding(owner, "inst-todo-1")
        .is_err()
    {
        install_scheduled_test_app(state.durable_state_store(), owner, "inst-todo-1");
    }
    state
        .app_agent_permission_request(
            owner.to_owned(),
            "inst-todo-1".into(),
            LocalDaemonRequest::SetAppAgentPermission(SetAppAgentPermissionRequest {
                installation_id: "inst-todo-1".into(),
                agent_id: agent_id.to_owned(),
                decision,
                machine: None,
            }),
        )
        .await
        .unwrap();
}

fn prompt_request(agent: &str, text: &str) -> (impl Drop, BrokerRequest) {
    request("agents.prompt", json!({"targetId": agent, "text": text}))
}

#[tokio::test]
async fn an_app_given_no_agent_reaches_none_and_raises_no_card() {
    let (_dir, state, room, agent) = runtime_with_agent().await;
    let owner = room.owner_user_id().to_owned();
    let (broker, _host) = broker_for(&state, &owner, vec![AssetAccess::Activate]);

    let (_s1, first) = prompt_request(agent.id(), "Todo due now: \"Buy milk\"");
    let refused = broker.dispatch(first).await.unwrap_err();
    assert_eq!(refused.code, "PERMISSION_REQUIRED");
    assert!(open_cards(&state, room.id()).await.is_empty());

    let snapshot = state.session_snapshot(room.id()).await.unwrap();
    assert!(snapshot.active_prompt_for_agent(agent.id()).is_none());
    assert!(snapshot
        .queued_prompts_for_agent(agent.id())
        .into_iter()
        .flatten()
        .next()
        .is_none());
}

#[tokio::test]
async fn an_app_given_agent_a_reaches_agent_a_but_not_agent_b() {
    let (_dir, state, room, agent_a) = runtime_with_agent().await;
    let owner = room.owner_user_id().to_owned();
    let agent_b = state
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(room.id(), "dev-stub")
                .with_alias("other-assistant")
                .with_owner_user_id(&owner),
        )
        .await
        .expect("spawn second agent");
    let (broker, _host) = broker_for(&state, &owner, vec![AssetAccess::Activate]);

    // Picking agent A stores permission for agent A alone.
    allow_agent(
        &state,
        &owner,
        agent_a.id(),
        crate::local::AppAgentPromptDecision::Always,
    )
    .await;

    let (_s1, to_a) = prompt_request(agent_a.id(), "Todo due now: \"For A\"");
    let sent_a = broker.dispatch(to_a).await.unwrap();
    assert!(sent_a["promptId"].as_str().is_some_and(|id| !id.is_empty()));
    let delivered_a = sent_prompts(&state, room.id(), agent_a.id(), 1).await;
    assert!(delivered_a[0].prompt().contains("For A"));

    // Agent B was never picked: the App cannot reach agent B and no card is raised.
    let (_s2, to_b) = prompt_request(agent_b.id(), "Todo due now: \"For B\"");
    let refused_b = broker.dispatch(to_b).await.unwrap_err();
    assert_eq!(refused_b.code, "PERMISSION_REQUIRED");
    assert!(open_cards(&state, room.id()).await.is_empty());
    let snapshot = state.session_snapshot(room.id()).await.unwrap();
    assert!(snapshot.active_prompt_for_agent(agent_b.id()).is_none());
    assert!(snapshot
        .queued_prompts_for_agent(agent_b.id())
        .into_iter()
        .flatten()
        .next()
        .is_none());
}

#[tokio::test]
async fn a_message_repeated_under_its_key_reaches_the_agent_once() {
    let (_dir, state, room, agent) = runtime_with_agent().await;
    let owner = room.owner_user_id().to_owned();
    let (broker, _host) = broker_for(&state, &owner, vec![AssetAccess::Activate]);
    allow_agent(
        &state,
        &owner,
        agent.id(),
        crate::local::AppAgentPromptDecision::Always,
    )
    .await;
    let keyed = |key: &str| {
        request(
            "agents.prompt",
            json!({"targetId": agent.id(), "text": "Todo due now", "idempotencyKey": key}),
        )
    };

    let (_signal, first_req) = keyed("todo-1:1");
    let first_answer = broker.dispatch(first_req).await.unwrap();
    let first = sent_prompts(&state, room.id(), agent.id(), 1).await;
    assert_eq!(first.len(), 1);
    assert_eq!(first_answer, json!({"ok": true, "promptId": first[0].id()}));

    // Repeated after it was sent: the first answer again, from a new start of the App too.
    let (restarted, _host) = broker_for(&state, &owner, vec![AssetAccess::Activate]);
    let (_signal, repeated) = keyed("todo-1:1");
    let answer = restarted.dispatch(repeated).await.unwrap();
    assert_eq!(answer, json!({"ok": true, "promptId": first[0].id()}));

    // The App stops while its message is on the way, and sends it again once it is back.
    let (_signal, interrupted) = keyed("todo-2:1");
    let mut on_the_way = Box::pin(broker.dispatch(interrupted));
    assert!(futures_util::poll!(&mut on_the_way).is_pending());
    drop(on_the_way);
    let (_signal, repeated) = keyed("todo-2:1");
    let answer = restarted.dispatch(repeated).await.unwrap();
    let sent = sent_prompts(&state, room.id(), agent.id(), 2).await;
    assert_eq!(sent.len(), 2, "one message for each key");
    assert!(sent.iter().any(|prompt| answer["promptId"] == prompt.id()));

    let (_signal, empty) = keyed("");
    let refused = broker.dispatch(empty).await.unwrap_err();
    assert_eq!(refused.code, "INVALID_ARGUMENT");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn picked_permission_stays_until_revoked_in_settings_or_uninstalled() {
    use crate::local::{
        AppAgentPromptDecision, AppRequestErrorCode, LocalDaemonRequest,
        RevokeAppAgentPermissionRequest, SetAppAgentPermissionRequest,
    };
    use crate::runtime::app_scheduled_events_runtime::tests::{
        install_scheduled_test_app, owner_command,
    };
    let (_dir, state, room, agent) = runtime_with_agent().await;
    let owner = room.owner_user_id().to_owned();
    let (broker, _host) = broker_for(&state, &owner, vec![AssetAccess::Activate]);
    let answer = |agent_id: &str, decision| {
        let request = LocalDaemonRequest::SetAppAgentPermission(SetAppAgentPermissionRequest {
            installation_id: "inst-todo-1".into(),
            agent_id: agent_id.to_owned(),
            decision,
            machine: None,
        });
        state.app_agent_permission_request(owner.clone(), "inst-todo-1".into(), request)
    };
    let list = |state: crate::runtime::state::KernelRuntimeState, owner: String| async move {
        match state
            .app_agent_permission_request(
                owner,
                "inst-todo-1".into(),
                LocalDaemonRequest::ListAppAgentPermissions(crate::local::AppWorkerRequest {
                    installation_id: "inst-todo-1".into(),
                }),
            )
            .await
            .unwrap()
        {
            LocalDaemonResponse::AppAgentPermissions { permissions, .. } => permissions,
            other => panic!("{other:?}"),
        }
    };

    // Requires an installed App and an existing agent.
    assert!(matches!(
        answer(agent.id(), AppAgentPromptDecision::Always).await,
        Err(AppRequestErrorCode::NotFound)
    ));
    install_scheduled_test_app(state.durable_state_store(), &owner, "inst-todo-1");
    assert!(matches!(
        answer("agent-gone", AppAgentPromptDecision::Always).await,
        Err(AppRequestErrorCode::NotFound)
    ));

    // Picking stores Always and shows up in Settings > Apps.
    let kept = answer(agent.id(), AppAgentPromptDecision::Always)
        .await
        .unwrap();
    assert!(
        matches!(&kept, LocalDaemonResponse::AppAgentPermissions { permissions, .. }
                if permissions.len() == 1 && permissions[0].decision == AppAgentPromptDecision::Always),
        "{kept:?}"
    );
    let listed = list(state.clone(), owner.clone()).await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].agent_id, agent.id());
    assert!(listed[0].agent_name.starts_with("todo-assistant"));

    let (_s1, first) = prompt_request(agent.id(), "Buy milk");
    assert!(broker.dispatch(first).await.unwrap()["promptId"].is_string());
    assert!(open_cards(&state, room.id()).await.is_empty());

    // Revoking in Settings > Apps immediately stops the App without raising a card.
    state
        .app_agent_permission_request(
            owner.clone(),
            "inst-todo-1".into(),
            LocalDaemonRequest::RevokeAppAgentPermission(RevokeAppAgentPermissionRequest {
                installation_id: "inst-todo-1".into(),
                agent_id: agent.id().to_owned(),
            }),
        )
        .await
        .unwrap();
    assert!(list(state.clone(), owner.clone()).await.is_empty());
    let (_s2, after_revoke) = prompt_request(agent.id(), "Call Ana");
    assert_eq!(
        broker.dispatch(after_revoke).await.unwrap_err().code,
        "PERMISSION_REQUIRED"
    );
    assert!(open_cards(&state, room.id()).await.is_empty());

    // Deny is also enforced cleanly.
    answer(agent.id(), AppAgentPromptDecision::Deny)
        .await
        .unwrap();
    let (_s3, denied) = prompt_request(agent.id(), "Water plants");
    assert_eq!(
        broker.dispatch(denied).await.unwrap_err().code,
        "PERMISSION_DENIED"
    );

    // Uninstalling the App clears kept permissions.
    let uninstall = LocalDaemonRequest::UninstallApp(crate::local::UninstallAppRequest {
        installation_id: "inst-todo-1".into(),
        expected_generation: "1".into(),
        delete_data: false,
    });
    let uninstalled = state
        .execute_app_control_request(
            &owner_command(&owner, "cmd-uninstall-1473", &uninstall),
            &uninstall,
        )
        .await
        .expect("handled");
    assert!(matches!(
        uninstalled,
        LocalDaemonResponse::AppInstallation { .. }
    ));
    assert!(list(state.clone(), owner.clone()).await.is_empty());
}
