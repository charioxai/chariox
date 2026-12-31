//! NC-05 / NC-07: an agent notifies the person with `chariox.notify_person`, and the person
//! reads, snoozes and mutes cards through the kernel so every client shows the same Inbox.
use super::*;
use crate::local::{
    GetPersonInboxRequest, InboxCardChange, PersonInboxCard, PersonInboxCardBody,
    PersonInboxCardOriginKind, PersonInboxDelivery, PersonInboxItemTarget, PersonInboxOrigin,
    PersonInboxPriority, SetInboxCardStateRequest, SetInboxMuteRequest,
};

pub(super) struct Room {
    _env: TestMetaRuntimeEnv,
    pub(super) router: CommandRouter,
    auth: String,
    pub(super) session_id: String,
    pub(super) agent_id: String,
}

pub(super) fn room(label: &str) -> Room {
    let env = TestMetaRuntimeEnv::new(label);
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, actor) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    let run = launch_test_provider(
        &mut app,
        session.id(),
        actor.id(),
        "dev-stub",
        "dev-stub",
        "room-model",
    );
    Room {
        _env: env,
        auth: run.runtime_mcp_auth_token().unwrap().to_string(),
        session_id: session.id().to_owned(),
        agent_id: actor.id().to_owned(),
        router: CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4),
    }
}

impl Room {
    pub(super) async fn notify(&self, arguments: serde_json::Value) -> Result<String, DaemonError> {
        let result = self
            .router
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                &self.auth,
                "mcp__chariox__chariox_notify_person",
                arguments,
            )
            .await?;
        assert!(result.ok, "{:?}", result.payload);
        Ok(result.payload["card_id"].as_str().unwrap().to_owned())
    }

    async fn request(
        &self,
        request: LocalDaemonRequest,
    ) -> Result<(Vec<PersonInboxCard>, Vec<PersonInboxOrigin>), DaemonError> {
        let command = KernelCommand::from_local_request("inbox", None, None, &request);
        match self.router.dispatch(command, request).await? {
            LocalDaemonResponse::PersonInbox { cards, mutes, .. } => Ok((cards, mutes)),
            other => panic!("expected the Inbox, got {other:?}"),
        }
    }

    pub(super) async fn inbox(&self) -> Vec<PersonInboxCard> {
        self.request(LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest))
            .await
            .unwrap()
            .0
    }

    pub(super) async fn set(
        &self,
        card_ids: &[&str],
        change: InboxCardChange,
    ) -> Result<(), DaemonError> {
        self.request(LocalDaemonRequest::SetInboxCardState(
            SetInboxCardStateRequest {
                card_ids: card_ids.iter().map(|id| id.to_string()).collect(),
                change,
            },
        ))
        .await
        .map(drop)
    }

    async fn mute(&self, muted: bool) -> Vec<PersonInboxOrigin> {
        self.request(LocalDaemonRequest::SetInboxMute(SetInboxMuteRequest {
            origin: PersonInboxOrigin {
                session_id: self.session_id.clone(),
                agent_id: self.agent_id.clone(),
            },
            muted,
        }))
        .await
        .unwrap()
        .1
    }
}

fn notice(card: &PersonInboxCard) -> &crate::local::PersonInboxNotice {
    match &card.body {
        PersonInboxCardBody::Notice(notice) => notice,
        other => panic!("expected a notice, got {other:?}"),
    }
}

#[tokio::test]
async fn an_agent_notifies_the_owner_and_the_card_reaches_the_inbox_unread() {
    let room = room("notify-person");
    let card_id = room
        .notify(
            serde_json::json!({"title":"PR review done","body":"Two comments","priority":"high"}),
        )
        .await
        .unwrap();

    let cards = room.inbox().await;
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].card_id, card_id);
    assert_eq!(cards[0].session_id, room.session_id);
    assert_eq!(
        notice(&cards[0]).origin,
        crate::local::PersonInboxNoticeOrigin::Agent,
        "what an agent sends with notify_person is a requested notification"
    );
    let sent = notice(&cards[0]);
    assert_eq!(
        (
            sent.title.as_str(),
            sent.body.as_deref(),
            sent.priority,
            sent.read
        ),
        (
            "PR review done",
            Some("Two comments"),
            PersonInboxPriority::High,
            false
        )
    );
    assert_eq!(sent.agent_id, room.agent_id);
    assert!(sent.agent_name.is_some(), "the card names the agent");

    for refused in [
        serde_json::json!({"title":"Done","to":"someone"}),
        serde_json::json!({"title":"Two\nlines"}),
        serde_json::json!({"title":"Done","priority":"urgent"}),
    ] {
        assert!(room.notify(refused.clone()).await.is_err(), "{refused}");
    }
    assert_eq!(room.inbox().await.len(), 1);
}

#[tokio::test]
async fn read_snooze_and_mute_are_kept_by_the_kernel_and_a_needs_you_card_is_only_snoozed() {
    let room = room("inbox-card-state");
    let first = room
        .notify(serde_json::json!({"title":"First"}))
        .await
        .unwrap();
    let second = room
        .notify(serde_json::json!({"title":"Second"}))
        .await
        .unwrap();
    let _pending = room
        .router
        .runtime_state
        .create_kernel_operation_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &room.session_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            RuntimeInteraction::for_kernel_operation(
                "waiting",
                "operation-waiting",
                "Install App?",
                "Review this release",
                vec![RuntimeInteractionChoice::new(
                    "allow", "Install", "allow", None,
                )],
            ),
        )
        .await
        .unwrap();
    let read_of = |cards: &[PersonInboxCard], id: &str| {
        notice(cards.iter().find(|card| card.card_id == id).unwrap()).read
    };

    room.set(&[&first, &second], InboxCardChange::Read { read: true })
        .await
        .unwrap();
    let cards = room.inbox().await;
    assert!(read_of(&cards, &first) && read_of(&cards, &second));
    room.set(&[&second], InboxCardChange::Read { read: false })
        .await
        .unwrap();
    assert!(!read_of(&room.inbox().await, &second));
    assert!(
        room.set(&["waiting"], InboxCardChange::Read { read: true })
            .await
            .is_err(),
        "a needs-you card leaves when it is answered, not when it is read"
    );
    assert!(room
        .set(&["no-such-card"], InboxCardChange::Read { read: true })
        .await
        .is_err());

    let until = crate::session::unix_epoch_ms() + 3_600_000;
    room.set(
        &["waiting", &first],
        InboxCardChange::Snooze {
            until_ms: Some(until),
        },
    )
    .await
    .unwrap();
    let cards = room.inbox().await;
    let snoozed = |cards: &[PersonInboxCard], id: &str| {
        cards
            .iter()
            .find(|card| card.card_id == id)
            .unwrap()
            .snoozed_until_ms
    };
    assert_eq!(
        snoozed(&cards, "waiting"),
        Some(until),
        "a snoozed needs-you card stays listed"
    );
    assert_eq!(snoozed(&cards, &first), Some(until));
    assert!(room
        .set(&["waiting"], InboxCardChange::Snooze { until_ms: Some(1) })
        .await
        .is_err());
    room.set(&["waiting"], InboxCardChange::Snooze { until_ms: None })
        .await
        .unwrap();
    assert_eq!(snoozed(&room.inbox().await, "waiting"), None);

    assert_eq!(room.mute(true).await.len(), 1);
    let quiet = room
        .notify(serde_json::json!({"title":"Quiet"}))
        .await
        .unwrap();
    let cards = room.inbox().await;
    assert!(
        read_of(&cards, &quiet),
        "a muted agent's notice arrives read"
    );
    assert!(
        cards.iter().any(|card| card.card_id == "waiting"),
        "a mute never hides a needs-you card"
    );
    assert!(room.mute(false).await.is_empty());
    let loud = room
        .notify(serde_json::json!({"title":"Loud"}))
        .await
        .unwrap();
    assert!(!read_of(&room.inbox().await, &loud));

    // Dismissing a notice removes it from the Inbox for every client; a needs-you card refuses it.
    assert!(
        room.set(&["waiting"], InboxCardChange::Dismiss {})
            .await
            .is_err(),
        "needs-you cards close through RespondToInteraction, not SetInboxCardState Dismiss"
    );
    room.set(&[&first], InboxCardChange::Dismiss {})
        .await
        .unwrap();
    let cards = room.inbox().await;
    assert!(
        cards.iter().all(|card| card.card_id != first),
        "dismissed FYI notice leaves the Inbox"
    );
    assert!(
        cards.iter().any(|card| card.card_id == second),
        "other notices remain untouched"
    );
}

/// Plan 5.1: past the rate limit an origin's further notices fold into one card flagged Noisy.
#[tokio::test]
async fn an_agent_that_sends_fourteen_notices_leaves_five_cards_and_one_noisy_card() {
    let room = room("notify-person-fold");
    let mut last = String::new();
    for number in 1..=14 {
        last = room
            .notify(serde_json::json!({"title": format!("Review {number} done")}))
            .await
            .unwrap();
    }

    let cards = room.inbox().await;
    let single = cards.iter().filter(|card| notice(card).folded == 0).count();
    assert_eq!(single, 5, "the first five notices keep their own cards");
    let noisy: Vec<_> = cards
        .iter()
        .filter(|card| notice(card).folded > 0)
        .collect();
    assert_eq!(noisy.len(), 1, "every further notice folds into one card");
    assert_eq!(
        noisy[0].card_id, last,
        "a folded notice answers with the folded card's id"
    );
    let folded = notice(noisy[0]);
    assert_eq!(folded.folded, 9);
    assert!(
        folded.title.ends_with("sent 9 more notifications"),
        "{}",
        folded.title
    );
    assert_eq!(folded.body.as_deref(), Some("Latest: Review 14 done"));
    assert!(!folded.read);

    room.set(&[&last], InboxCardChange::Read { read: true })
        .await
        .unwrap();
    room.notify(serde_json::json!({"title": "Review 15 done"}))
        .await
        .unwrap();
    let cards = room.inbox().await;
    let folded = cards
        .iter()
        .map(notice)
        .find(|notice| notice.folded > 0)
        .unwrap();
    assert_eq!(folded.folded, 10);
    assert!(
        !folded.read,
        "a new folded notice makes the card unread again"
    );
}

/// Row 1226 under the row 1156 locked-privacy rule: a locked device's lock cards name only
/// each card's kind, never a notice's or a question's own words.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_locked_device_shows_high_notices_and_needs_you_cards_only_by_kind() {
    let room = room("lock-cards-by-kind");
    room.notify(serde_json::json!({
        "title": "LOCK_SECRET_NOTICE_TITLE",
        "body": "LOCK_SECRET_NOTICE_BODY",
        "priority": "high",
    }))
    .await
    .unwrap();
    let _pending = room
        .router
        .runtime_state
        .create_kernel_operation_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &room.session_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            RuntimeInteraction::for_kernel_operation(
                "lock-secret-question",
                "operation-lock-secret",
                "LOCK_SECRET_QUESTION_TITLE",
                "LOCK_SECRET_QUESTION_MESSAGE",
                vec![RuntimeInteractionChoice::new(
                    "allow", "Allow", "allow", None,
                )],
            ),
        )
        .await
        .unwrap();
    lock(
        &room,
        crate::local::LockCommand::SetPin {
            current_pin: None,
            new_pin: crate::local::DevicePin::new("2580"),
        },
    )
    .await;
    let locked = lock(&room, crate::local::LockCommand::Lock).await;
    assert!(locked.locked);

    let raw = serde_json::to_string(&locked).unwrap();
    assert!(
        !raw.contains("LOCK_SECRET"),
        "a locked device's lock cards carry no card's own words: {raw}"
    );
    let mut shown: Vec<_> = locked
        .cards
        .iter()
        .map(|card| (card.kind, card.title.as_str(), card.body.as_str()))
        .collect();
    shown.sort_by_key(|(_, title, _)| *title);
    assert_eq!(
        shown,
        [
            (
                crate::local::LockScreenCardKind::NeedsYou,
                "Needs you",
                "Unlock to review"
            ),
            (
                crate::local::LockScreenCardKind::Notice,
                "Notification",
                "Unlock to view"
            ),
        ]
    );
}

async fn lock(room: &Room, command: crate::local::LockCommand) -> crate::local::LockState {
    let request = LocalDaemonRequest::Device(crate::local::DeviceRequest {
        command: crate::local::DeviceCommand::Lock(command),
    });
    let command = KernelCommand::from_local_request("lock", None, None, &request);
    match room.router.dispatch(command, request).await.unwrap() {
        LocalDaemonResponse::Device {
            result: crate::local::DeviceResult::Lock { lock },
        } => *lock,
        other => panic!("expected the lock state, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn assistant_notify_person_and_request_popup_reach_inbox_while_other_hidden_rooms_stay_excluded(
) {
    let env = TestMetaRuntimeEnv::new("assistant-person-inbox");
    let hidden_workspace = env.root.join("hidden-worker");
    std::fs::create_dir_all(&hidden_workspace).unwrap();

    let mut config = DaemonConfig::for_tests();
    config.user_config_path = env.root.join("config.toml");
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();

    // Non-assistant hidden room (e.g. internal worker/app backing room) must stay excluded from Inbox.
    let (hidden_session, hidden_actor) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            CreateSessionRequest::new(
                hidden_workspace.to_string_lossy(),
                hidden_workspace.to_string_lossy(),
            )
            .with_hidden(true),
        )
        .unwrap();
    let hidden_run = launch_test_provider(
        &mut app,
        hidden_session.id(),
        hidden_actor.id(),
        "dev-stub",
        "dev-stub",
        "worker-model",
    );
    let hidden_auth = hidden_run.runtime_mcp_auth_token().unwrap().to_string();

    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);

    // Real Row 1134 Assistant created through the router (hidden backing Room with `assistant = Some`).
    let ensure_req: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
        "Assistants": {
            "action": "ensure_default",
            "provider": "managed-dev-stub",
            "model": "default",
        }
    }))
    .unwrap();
    let mut ensure_cmd =
        KernelCommand::from_local_request("ensure-assistant", None, None, &ensure_req);
    ensure_cmd.caller = router
        .local_terminal_caller(KernelCommandSource::LocalIpc, "assistants")
        .await;
    let assistant = match router.dispatch(ensure_cmd, ensure_req).await.unwrap() {
        LocalDaemonResponse::Assistants {
            result: crate::local::AssistantsResult::Ensured { assistant, .. },
        } => assistant,
        other => panic!("expected ensured assistant, got {other:?}"),
    };
    let assistant_session_id = assistant.thread.session_id.clone();
    let assistant_agent_id = assistant.thread.agent_id.clone();

    // `ensure_default` starts the assistant's own run in the background, and the
    // kernel refuses to replace a run that is still starting.
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let run = app
                .lock()
                .await
                .providers()
                .get_run_for_agent(&assistant_session_id, &assistant_agent_id);
            if run.is_some_and(|run| run.state() == crate::provider::ProviderRunState::Running) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the assistant's own provider run should reach Running before the test replaces it");

    let assistant_auth = {
        let mut locked = app.lock().await;
        let run = launch_test_provider(
            &mut locked,
            &assistant_session_id,
            &assistant_agent_id,
            "dev-stub",
            "dev-stub",
            "assistant-model",
        );
        run.runtime_mcp_auth_token().unwrap().to_string()
    };

    let store = router.runtime_state.durable_state_store();
    for (session_id, agent_id) in [
        (assistant_session_id.as_str(), assistant_agent_id.as_str()),
        (hidden_session.id(), hidden_actor.id()),
    ] {
        let (owner, prompt_id, run_id) = {
            let locked = app.lock().await;
            let session = locked.sessions().get_session(session_id).unwrap();
            let prompt_id = session
                .active_prompt_for_agent(agent_id)
                .unwrap()
                .id()
                .to_owned();
            let run_id = locked
                .providers()
                .get_run_for_agent(session_id, agent_id)
                .unwrap()
                .id()
                .to_owned();
            (session.owner_user_id().to_owned(), prompt_id, run_id)
        };
        if store
            .agent_turn_task(session_id, agent_id, &prompt_id)
            .unwrap()
            .is_none()
        {
            store
                .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
                    owner,
                    room: session_id.to_owned(),
                    agent: agent_id.to_owned(),
                    prompt: prompt_id,
                    run: Some(run_id),
                    now: crate::session::unix_epoch_ms(),
                })
                .unwrap();
        }
    }

    // Assistant calls notify_person (Normal + High) and request_popup (wait: false).
    let normal_res = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &assistant_auth,
            "mcp__chariox__chariox_notify_person",
            serde_json::json!({ "title": "Call Mom", "body": "Reminder at 19:00" }),
        )
        .await
        .unwrap();
    assert!(normal_res.ok, "{normal_res:?}");
    let normal_id = normal_res.payload["card_id"].as_str().unwrap().to_owned();

    let high_res = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &assistant_auth,
            "mcp__chariox__chariox_notify_person",
            serde_json::json!({ "title": "Call Mom urgent", "priority": "high" }),
        )
        .await
        .unwrap();
    assert!(high_res.ok, "{high_res:?}");
    let high_id = high_res.payload["card_id"].as_str().unwrap().to_owned();

    let popup_res = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &assistant_auth,
            crate::transport::runtime_tools::REQUEST_POPUP_TOOL,
            serde_json::json!({
                "wait": false,
                "message": "Call Mom now?",
                "choices": [
                    { "id": "yes", "label": "Yes", "reply": "Call now." },
                    { "id": "no", "label": "Later", "reply": "Later." }
                ]
            }),
        )
        .await
        .unwrap();
    assert!(popup_res.ok, "{popup_res:?}");
    let popup_id = popup_res.payload["interaction_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Non-assistant hidden room also calls notify_person and request_popup; both must stay excluded.
    let hidden_notice_res = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &hidden_auth,
            "mcp__chariox__chariox_notify_person",
            serde_json::json!({ "title": "Internal worker noise", "priority": "high" }),
        )
        .await
        .unwrap();
    assert!(hidden_notice_res.ok, "{hidden_notice_res:?}");
    let hidden_notice_id = hidden_notice_res.payload["card_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let hidden_popup_res = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &hidden_auth,
            crate::transport::runtime_tools::REQUEST_POPUP_TOOL,
            serde_json::json!({
                "wait": false,
                "message": "Internal worker popup?",
                "choices": [{ "id": "ok", "label": "OK", "reply": "OK" }]
            }),
        )
        .await
        .unwrap();
    assert!(hidden_popup_res.ok, "{hidden_popup_res:?}");
    let hidden_popup_id = hidden_popup_res.payload["interaction_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let read_inbox = || async {
        let req = LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest);
        let cmd = KernelCommand::from_local_request("inbox", None, None, &req);
        match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::PersonInbox { cards, mutes, .. } => (cards, mutes),
            other => panic!("expected PersonInbox, got {other:?}"),
        }
    };

    let (cards, _) = read_inbox().await;
    let normal_card = cards
        .iter()
        .find(|card| card.card_id == normal_id)
        .expect("assistant normal-priority notify_person must reach PersonInbox");
    assert_eq!(normal_card.session_id, assistant_session_id);
    assert_eq!(
        normal_card.origin.kind,
        PersonInboxCardOriginKind::Assistant
    );
    assert_eq!(normal_card.origin.label, assistant.name);
    assert_eq!(
        normal_card.origin.item_target,
        Some(PersonInboxItemTarget::OpenAssistant {
            session_id: Some(assistant_session_id.clone()),
        })
    );
    assert_eq!(normal_card.delivery, PersonInboxDelivery::BannerAndSound);
    assert_eq!(notice(normal_card).priority, PersonInboxPriority::Normal);
    assert!(!notice(normal_card).read);

    let high_card = cards
        .iter()
        .find(|card| card.card_id == high_id)
        .expect("assistant high-priority notify_person must reach PersonInbox");
    assert_eq!(high_card.session_id, assistant_session_id);
    assert_eq!(high_card.origin.kind, PersonInboxCardOriginKind::Assistant);
    assert_eq!(high_card.origin.label, assistant.name);
    assert_eq!(
        high_card.origin.item_target,
        Some(PersonInboxItemTarget::OpenAssistant {
            session_id: Some(assistant_session_id.clone()),
        })
    );
    assert_eq!(high_card.delivery, PersonInboxDelivery::BannerAndSound);
    assert_eq!(notice(high_card).priority, PersonInboxPriority::High);
    assert!(!notice(high_card).read);

    let popup_card = cards
        .iter()
        .find(|card| card.card_id == popup_id)
        .expect("assistant request_popup must reach PersonInbox as NeedsYou");
    assert_eq!(popup_card.session_id, assistant_session_id);
    assert_eq!(popup_card.origin.kind, PersonInboxCardOriginKind::Assistant);
    assert_eq!(popup_card.origin.label, assistant.name);
    assert_eq!(
        popup_card.origin.item_target,
        Some(PersonInboxItemTarget::OpenAssistant {
            session_id: Some(assistant_session_id.clone()),
        })
    );
    assert_eq!(popup_card.delivery, PersonInboxDelivery::BannerAndSound);
    assert!(matches!(
        popup_card.body,
        PersonInboxCardBody::NeedsYou { .. }
    ));

    assert!(
        cards.iter().all(|card| card.card_id != hidden_notice_id),
        "non-assistant hidden room notify_person must stay excluded from PersonInbox"
    );
    assert!(
        cards.iter().all(|card| card.card_id != hidden_popup_id),
        "non-assistant hidden room request_popup must stay excluded from PersonInbox"
    );

    // Owner can mark read, dismiss, and mute/unmute the Assistant origin.
    let read_req = LocalDaemonRequest::SetInboxCardState(SetInboxCardStateRequest {
        card_ids: vec![normal_id.clone()],
        change: InboxCardChange::Read { read: true },
    });
    let cmd = KernelCommand::from_local_request("inbox-read", None, None, &read_req);
    router.dispatch(cmd, read_req).await.unwrap();
    let (cards, _) = read_inbox().await;
    assert!(
        notice(cards.iter().find(|c| c.card_id == normal_id).unwrap()).read,
        "assistant notice can be marked read"
    );

    let dismiss_req = LocalDaemonRequest::SetInboxCardState(SetInboxCardStateRequest {
        card_ids: vec![normal_id.clone()],
        change: InboxCardChange::Dismiss {},
    });
    let cmd = KernelCommand::from_local_request("inbox-dismiss", None, None, &dismiss_req);
    router.dispatch(cmd, dismiss_req).await.unwrap();
    let (cards, _) = read_inbox().await;
    assert!(
        cards.iter().all(|c| c.card_id != normal_id),
        "assistant notice can be dismissed"
    );

    let mute_req = LocalDaemonRequest::SetInboxMute(SetInboxMuteRequest {
        origin: PersonInboxOrigin {
            session_id: assistant_session_id.clone(),
            agent_id: assistant_agent_id.clone(),
        },
        muted: true,
    });
    let cmd = KernelCommand::from_local_request("inbox-mute", None, None, &mute_req);
    let mutes = match router.dispatch(cmd, mute_req).await.unwrap() {
        LocalDaemonResponse::PersonInbox { mutes, .. } => mutes,
        other => panic!("expected PersonInbox after mute, got {other:?}"),
    };
    assert_eq!(mutes.len(), 1, "assistant origin can be muted");

    let quiet_res = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &assistant_auth,
            "mcp__chariox__chariox_notify_person",
            serde_json::json!({ "title": "Muted assistant notice" }),
        )
        .await
        .unwrap();
    let quiet_id = quiet_res.payload["card_id"].as_str().unwrap().to_owned();
    let (cards, _) = read_inbox().await;
    assert!(
        notice(cards.iter().find(|c| c.card_id == quiet_id).unwrap()).read,
        "muted assistant notice arrives read"
    );

    let unmute_req = LocalDaemonRequest::SetInboxMute(SetInboxMuteRequest {
        origin: PersonInboxOrigin {
            session_id: assistant_session_id,
            agent_id: assistant_agent_id,
        },
        muted: false,
    });
    let cmd = KernelCommand::from_local_request("inbox-unmute", None, None, &unmute_req);
    let mutes = match router.dispatch(cmd, unmute_req).await.unwrap() {
        LocalDaemonResponse::PersonInbox { mutes, .. } => mutes,
        other => panic!("expected PersonInbox after unmute, got {other:?}"),
    };
    assert!(mutes.is_empty(), "assistant origin can be unmuted");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn locked_device_lock_cards_expose_non_pii_origin_label_without_leaking_private_text() {
    let env = TestMetaRuntimeEnv::new("lock-origin-label");
    let regular_workspace = env.root.join("secret-divorce-room");
    let phone_workspace = env.root.join("secret-phone-room");
    std::fs::create_dir_all(&regular_workspace).unwrap();
    std::fs::create_dir_all(&phone_workspace).unwrap();

    let mut config = DaemonConfig::for_tests();
    config.user_config_path = env.root.join("config.toml");
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();

    let (regular_session, regular_actor) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            CreateSessionRequest::new(
                regular_workspace.to_string_lossy(),
                regular_workspace.to_string_lossy(),
            )
            .with_alias("Secret Divorce Room"),
        )
        .unwrap();
    let regular_run = launch_test_provider(
        &mut app,
        regular_session.id(),
        regular_actor.id(),
        "dev-stub",
        "dev-stub",
        "room-model",
    );
    let regular_auth = regular_run.runtime_mcp_auth_token().unwrap().to_string();

    let (phone_session, call_actor) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            CreateSessionRequest::new(
                phone_workspace.to_string_lossy(),
                phone_workspace.to_string_lossy(),
            )
            .with_alias("Secret Phone Room"),
        )
        .unwrap();
    let call_run = launch_test_provider(
        &mut app,
        phone_session.id(),
        call_actor.id(),
        "dev-stub",
        "dev-stub",
        "call-model",
    );
    let call_auth = call_run.runtime_mcp_auth_token().unwrap().to_string();

    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let owner = router.runtime_state.kernel_owner_user_id();

    // Give the regular agent a custom alias that must never appear on a locked screen.
    router
        .runtime_state
        .alias_agent(
            regular_session.id(),
            regular_actor.id(),
            &owner,
            Some("Secret Agent".to_owned()),
        )
        .await
        .unwrap();

    // Bind the Call agent via the private phone room binding.
    router
        .runtime_state
        .calls()
        .update_policy_and_call_agent(
            crate::calls::CallPolicy::default(),
            Some(crate::calls::CallAgentRef {
                session_id: phone_session.id().to_owned(),
                agent_id: call_actor.id().to_owned(),
            }),
        )
        .unwrap();

    // Create a custom-named Assistant whose private name must never leak on the lock screen.
    let create_req: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
        "Assistants": {
            "action": "create",
            "name": "Secret Private Lawyer",
            "provider": "managed-dev-stub",
            "model": "default",
        }
    }))
    .unwrap();
    let mut create_cmd =
        KernelCommand::from_local_request("create-assistant", None, None, &create_req);
    create_cmd.caller = router
        .local_terminal_caller(KernelCommandSource::LocalIpc, "assistants")
        .await;
    let assistant = match router.dispatch(create_cmd, create_req).await.unwrap() {
        LocalDaemonResponse::Assistants {
            result: crate::local::AssistantsResult::Created { assistant },
        } => assistant,
        other => panic!("expected created assistant, got {other:?}"),
    };
    let assistant_session_id = assistant.thread.session_id.clone();
    let assistant_agent_id = assistant.thread.agent_id.clone();
    // Creating an Assistant starts its provider in the background; a start with other settings
    // is refused until that one has finished.
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while !app
            .lock()
            .await
            .providers()
            .get_run_for_agent(&assistant_session_id, &assistant_agent_id)
            .is_some_and(|run| run.state() == crate::provider::ProviderRunState::Running)
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the Assistant's early provider start should finish");
    let assistant_auth = {
        let mut locked = app.lock().await;
        let run = launch_test_provider(
            &mut locked,
            &assistant_session_id,
            &assistant_agent_id,
            "dev-stub",
            "dev-stub",
            "assistant-model",
        );
        run.runtime_mcp_auth_token().unwrap().to_string()
    };

    // Emit banner-worthy notices from all four sources: regular RoomAgent, Call agent, Assistant, and Mail App.
    for (auth, title, body) in [
        (
            regular_auth.as_str(),
            "LOCK_SECRET_ROOM_TITLE",
            "LOCK_SECRET_ROOM_BODY",
        ),
        (
            call_auth.as_str(),
            "LOCK_SECRET_CALL_TITLE",
            "LOCK_SECRET_CALL_BODY",
        ),
        (
            assistant_auth.as_str(),
            "LOCK_SECRET_ASSISTANT_TITLE",
            "LOCK_SECRET_ASSISTANT_BODY",
        ),
    ] {
        let res = router
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                auth,
                "mcp__chariox__chariox_notify_person",
                serde_json::json!({
                    "title": title,
                    "body": body,
                    "priority": "high",
                }),
            )
            .await
            .unwrap();
        assert!(res.ok, "{res:?}");
    }

    let kernel_id = router.runtime_state.config_snapshot().await.daemon_id;
    let authority_owner = router
        .runtime_state
        .provider_account_authority_owner_user_id(&owner);
    crate::runtime::person_inbox::app::raise_app_notification_in_store(
        router.runtime_state.durable_state_store(),
        crate::runtime::person_inbox::app::AppNotificationInput {
            owner_user_id: &owner,
            authority_owner: &authority_owner,
            kernel_id: &kernel_id,
            app_id: crate::local::BUILTIN_MAIL_APP_ID,
            display_name: "Mail",
            item_id: "mail-secret-1",
            title: "LOCK_SECRET_MAIL_SUBJECT",
            body: Some("LOCK_SECRET_MAIL_BODY".to_owned()),
            item_data: None,
        },
    )
    .unwrap();

    for lock_cmd in [
        crate::local::LockCommand::SetPin {
            current_pin: None,
            new_pin: crate::local::DevicePin::new("2580"),
        },
        crate::local::LockCommand::Lock,
    ] {
        let req = LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command: crate::local::DeviceCommand::Lock(lock_cmd),
        });
        let cmd = KernelCommand::from_local_request("lock-origin-test", None, None, &req);
        let resp = router.dispatch(cmd, req).await.unwrap();
        if let LocalDaemonResponse::Device {
            result: crate::local::DeviceResult::Lock { lock },
        } = resp
        {
            if lock.locked {
                let raw = serde_json::to_string(&lock).unwrap();
                for forbidden in [
                    "LOCK_SECRET",
                    "Secret Divorce",
                    "Secret Agent",
                    "Secret Private Lawyer",
                    "Secret Phone Room",
                    "secret-divorce-room",
                    "secret-phone-room",
                    "mail-secret-1",
                ] {
                    assert!(
                        !raw.contains(forbidden),
                        "locked LockState leaked forbidden text {forbidden:?}: {raw}"
                    );
                }

                let val = serde_json::to_value(&lock).unwrap();
                let cards = val["cards"].as_array().expect("cards array");
                let mut shown: Vec<(String, Option<String>, String, String)> = cards
                    .iter()
                    .map(|card| {
                        (
                            card["kind"].as_str().unwrap().to_owned(),
                            card.get("origin_label")
                                .and_then(serde_json::Value::as_str)
                                .map(str::to_owned),
                            card["title"].as_str().unwrap().to_owned(),
                            card["body"].as_str().unwrap().to_owned(),
                        )
                    })
                    .collect();
                shown.sort();
                assert_eq!(
                    shown,
                    vec![
                        (
                            "notice".to_owned(),
                            None,
                            "Notification".to_owned(),
                            "Unlock to view".to_owned(),
                        ),
                        (
                            "notice".to_owned(),
                            Some("Assistant".to_owned()),
                            "Notification".to_owned(),
                            "Unlock to view".to_owned(),
                        ),
                        (
                            "notice".to_owned(),
                            Some("Call agent".to_owned()),
                            "Notification".to_owned(),
                            "Unlock to view".to_owned(),
                        ),
                        (
                            "notice".to_owned(),
                            Some("Mail".to_owned()),
                            "Notification".to_owned(),
                            "Unlock to view".to_owned(),
                        ),
                    ],
                    "expected non-PII origin_label on Assistant, Call agent, and Mail cards, and None on regular RoomAgent: {raw}"
                );
                return;
            }
        } else {
            panic!("expected lock response");
        }
    }
    panic!("lock command did not return locked=true");
}
