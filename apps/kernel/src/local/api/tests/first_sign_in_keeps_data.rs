// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1902: what a person made on this computer before their first sign-in is still there after it.
use super::cloud_kernel_ownership::{device_start, serve_cloud};
use super::*;
use crate::local::{
    GetPersonInboxRequest, LocalUiDesk, LocalUiStatePayload, MessagesCommand, MessagesRequest,
    MessagesResult, PersonInboxCardBody, PersonInboxPriority, PollCloudRelayLoginRequest,
    ReadLocalUiStateRequest, SaveLocalUiStateRequest, SetUsageAlertRequest,
    StartCloudRelayLoginRequest, UsageAlertTarget, UsageAlertUnit,
};
use crate::messages::sms_backend::MockSmsBackend;
use std::net::TcpListener;
use std::sync::Arc;

const PERSON: &str = "person-row1902";

/// A computer nobody has signed in on yet.
struct Computer {
    harness: LocalRouterTestHarness,
    key: String,
    _home: crate::test_support::TestTempDir,
}

impl Computer {
    fn never_signed_in(label: &str) -> Self {
        let home = crate::test_support::TestTempDir::new(label);
        std::env::set_var("CHARIOX_HOME", home.path());
        let mut config = DaemonConfig::for_tests();
        config.daemon_id = "kernel-row1902".into();
        config.host_machine_id = "machine-row1902".into();
        config.room_agent_tools = true;
        config.user_config.state.path =
            Some(home.path().join("a/state.db").to_string_lossy().into());
        let key =
            crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
        let harness = LocalRouterTestHarness::with_config(config);
        assert_ne!(harness.runtime_state().kernel_owner_user_id(), PERSON);
        Self {
            harness,
            key,
            _home: home,
        }
    }

    /// The person's own terminal on this computer asks.
    fn ask(&self, request: LocalDaemonRequest) -> LocalDaemonResponse {
        self.harness.dispatch_from_this_computer(request).unwrap()
    }

    fn ask_json(&self, request: LocalDaemonRequest) -> serde_json::Value {
        serde_json::to_value(self.ask(request)).unwrap()
    }

    /// The sign-in as a person does it: start, approve on the page, the kernel fetches the approval.
    fn sign_in(&self) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let profile = serde_json::json!({
            "email": "person@example.test",
            "accountId": "account-row1902",
            "userId": PERSON,
            "accountSlug": "fixture",
            "realmId": "realm-row1902",
            "relayUrl": "wss://relay.example.test",
            "issuerId": "fixture",
            "kernelId": "kernel-row1902",
            "machineId": "machine-row1902",
            "publicKeyThumbprint": self.key,
        });
        let cloud = serve_cloud(
            listener,
            vec![
                ("/auth/device/start", "200 OK", device_start()),
                (
                    "/auth/device/poll",
                    "200 OK",
                    serde_json::json!({
                        "status": "approved",
                        "profile": profile,
                        "kernelCredential": "synthetic-kernel-grant",
                    }),
                ),
            ],
        );
        self.ask(LocalDaemonRequest::StartCloudRelayLogin(
            StartCloudRelayLoginRequest {
                api_url: url.clone(),
                client_id: None,
                client_alias: None,
                machine_id: None,
            },
        ));
        self.ask(LocalDaemonRequest::PollCloudRelayLogin(
            PollCloudRelayLoginRequest {
                api_url: url,
                device_code: "synthetic-device".into(),
                supports_access_denied: None,
            },
        ));
        cloud.join().unwrap();
        assert_eq!(
            self.harness.runtime_state().kernel_owner_user_id(),
            PERSON,
            "the sign-in itself must have worked"
        );
    }

    fn new_room(&self) -> (crate::session::RuntimeSession, crate::agent::AgentInstance) {
        let LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } = self.ask(LocalDaemonRequest::CreateSession(
            self.harness.fixture_session_request("row1902-room"),
        ))
        else {
            panic!("expected a new Room with its agent");
        };
        (session, agent)
    }

    /// The Room itself is handed over today; without it the other kinds would prove nothing.
    fn assert_room_is_listed(&self, room: &str) {
        let LocalDaemonResponse::SessionsListed { sessions } =
            self.ask(LocalDaemonRequest::ListSessions(ListSessionsRequest))
        else {
            panic!("expected the Room list");
        };
        assert!(
            sessions.iter().any(|session| session.id() == room),
            "the Room from before the sign-in must be listed"
        );
    }

    fn receive_text(&self, modem: &MockSmsBackend, from: &str, text: &str, at_ms: u64) {
        let item = modem.push_incoming(from, text, at_ms);
        let state = self.harness.runtime_state();
        let owner = state.kernel_owner_user_id();
        self.harness.block_on_test_task(async move {
            let event = state
                .messages_service()
                .ingest_modem_sms(&owner, item)
                .await
                .unwrap()
                .expect("a new text");
            state.handle_incoming_sms_event(event).await;
        });
    }

    fn text_previews(&self) -> Vec<String> {
        let LocalDaemonResponse::Messages {
            result: MessagesResult::Threads { threads, .. },
        } = self.ask(LocalDaemonRequest::Messages(MessagesRequest {
            command: MessagesCommand::ListThreads {
                limit: None,
                before_ms: None,
            },
        }))
        else {
            panic!("expected the list of texts");
        };
        let mut previews: Vec<_> = threads
            .into_iter()
            .map(|thread| thread.last_message_preview)
            .collect();
        previews.sort();
        previews
    }

    fn notice_titles(&self) -> Vec<String> {
        let LocalDaemonResponse::PersonInbox { cards, .. } =
            self.ask(LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest))
        else {
            panic!("expected the notifications");
        };
        cards
            .into_iter()
            .filter_map(|card| match card.body {
                PersonInboxCardBody::Notice(notice) => Some(notice.title),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn row1902_texts_from_before_the_first_sign_in_stay_visible() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let computer = Computer::never_signed_in("row1902-texts");
    let modem = Arc::new(MockSmsBackend::capable("mock-modem"));
    computer
        .harness
        .runtime_state()
        .set_messages_backend(Arc::clone(&modem) as _);
    computer.receive_text(&modem, "+15550000101", "before", 1_700_000_010_000);
    assert_eq!(computer.text_previews(), ["before"]);

    computer.sign_in();
    computer.receive_text(&modem, "+15550000102", "after", 1_700_000_020_000);
    assert_eq!(
        computer.text_previews(),
        ["after", "before"],
        "row 1902: a text from before the first sign-in is hidden after it"
    );
}

#[test]
fn row1902_desks_from_before_the_first_sign_in_stay_visible() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let computer = Computer::never_signed_in("row1902-desks");
    let desks = LocalUiStatePayload {
        desks: ["desk-1", "desk-2"]
            .map(|id| LocalUiDesk {
                id: id.into(),
                name: Some(format!("Name of {id}")),
            })
            .into(),
        active_desk_id: "desk-2".into(),
        drafts: Vec::new(),
    };
    let stored = || {
        let LocalDaemonResponse::LocalUiStateSnapshot { state, .. } = computer.ask(
            LocalDaemonRequest::ReadLocalUiState(ReadLocalUiStateRequest {}),
        ) else {
            panic!("expected the desks");
        };
        state
    };
    computer.ask(LocalDaemonRequest::SaveLocalUiState(
        SaveLocalUiStateRequest {
            expected_revision: 0,
            state: desks.clone(),
        },
    ));
    assert_eq!(stored(), Some(desks.clone()));

    computer.sign_in();
    assert_eq!(
        stored(),
        Some(desks),
        "row 1902: the desks from before the first sign-in are hidden after it"
    );
}

#[test]
fn row1902_usage_alert_of_a_room_from_before_the_first_sign_in_stays_set() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let computer = Computer::never_signed_in("row1902-usage-alert");
    let (room, agent) = computer.new_room();
    let set = |threshold: f64| {
        computer.ask(LocalDaemonRequest::SetUsageAlert(SetUsageAlertRequest {
            target: UsageAlertTarget::Agent {
                session_id: room.id().into(),
                agent_id: agent.id().into(),
            },
            unit: UsageAlertUnit::PercentPerHour,
            threshold: Some(threshold),
        }));
    };
    let shown = || {
        computer.ask_json(LocalDaemonRequest::GetAgentUsageSnapshot(
            crate::local::GetAgentUsageSnapshotRequest {
                session_id: room.id().into(),
                agent_id: agent.id().into(),
            },
        ))["AgentUsageSnapshot"]["snapshot"]["alert"]["threshold"]
            .clone()
    };
    set(5.0);
    assert_eq!(shown(), 5.0);

    computer.sign_in();
    computer.assert_room_is_listed(room.id());
    let after_sign_in = shown();
    // The same alert can be set and shown again, so an empty answer above means it was lost.
    set(7.0);
    assert_eq!(shown(), 7.0);
    assert_eq!(
        after_sign_in, 5.0,
        "row 1902: a Room's usage alert from before the first sign-in is gone after it"
    );
}

#[test]
fn row1902_searchable_history_from_before_the_first_sign_in_is_still_found() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let computer = Computer::never_signed_in("row1902-history");
    let (room, agent) = computer.new_room();
    computer
        .harness
        .launch_workflow_test_provider(room.id(), agent.id());
    let run = computer.harness.with_app(|app| {
        app.providers()
            .get_run_for_agent(room.id(), agent.id())
            .unwrap()
            .id()
            .to_owned()
    });
    let say = |text: &str| {
        let owner = computer.harness.with_app(|app| {
            app.sessions()
                .get_session(room.id())
                .unwrap()
                .owner_user_id()
                .to_owned()
        });
        computer
            .harness
            .runtime_state()
            .operational_history_store()
            .append_operational_event(
                crate::history::HistoryEventKind::UserPrompt,
                Some(crate::history::HistoryEventRole::User),
                Some(text.into()),
                Default::default(),
                crate::history::HistoryEventTurnContext {
                    session_id: Some(room.id().into()),
                    agent_id: Some(agent.id().into()),
                    public_history_owner_user_id: Some(owner),
                    ..Default::default()
                },
            )
            .unwrap();
    };
    let found = |word: &str| {
        let token = computer
            .harness
            .runtime_state()
            .runtime_mcp_auth_token_for_provider_run(&run)
            .expect("the agent's own token");
        let result = computer
            .harness
            .dispatch_runtime_tool(
                &token,
                "chariox.history.search",
                serde_json::json!({ "query": word }),
            )
            .unwrap();
        assert!(result.ok, "{:?}", result.payload);
        result.payload["hits"].as_array().unwrap().len()
    };
    say("row1902beforemarker");
    assert_eq!(found("row1902beforemarker"), 1);

    computer.sign_in();
    computer.assert_room_is_listed(room.id());
    say("row1902aftermarker");
    assert_eq!(found("row1902aftermarker"), 1, "the search itself works");
    assert_eq!(
        found("row1902beforemarker"),
        1,
        "row 1902: the Room's history from before the first sign-in is not found after it"
    );
}

/// A notice keeps the owner its Room had when it was made; the Inbox drops it once the Room has a new one.
#[test]
fn row1902_notifications_from_before_the_first_sign_in_stay_visible() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let computer = Computer::never_signed_in("row1902-notifications");
    let (room, agent) = computer.new_room();
    crate::runtime::person_inbox::notify_person(
        &computer.harness.runtime_state(),
        &room,
        agent.id(),
        agent.owner_user_id(),
        crate::runtime::person_inbox::PersonNotice {
            title: "Made before".into(),
            body: None,
            link: None,
            priority: PersonInboxPriority::Normal,
        },
    )
    .unwrap();
    assert_eq!(computer.notice_titles(), ["Made before"]);

    computer.sign_in();
    computer.assert_room_is_listed(room.id());
    assert_eq!(
        computer.notice_titles(),
        ["Made before"],
        "row 1902: a Room's notification from before the first sign-in is hidden after it"
    );
}

/// Opening the notification leads to the text, and reading the text clears it.
#[test]
fn row1902_a_text_notification_from_before_the_first_sign_in_opens_its_text_and_clears() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let computer = Computer::never_signed_in("row1902-text-notification");
    let modem = Arc::new(MockSmsBackend::capable("mock-modem"));
    computer
        .harness
        .runtime_state()
        .set_messages_backend(Arc::clone(&modem) as _);
    computer.receive_text(&modem, "+15550000101", "before", 1_700_000_010_000);
    assert_eq!(computer.notice_titles().len(), 1);

    computer.sign_in();
    let LocalDaemonResponse::PersonInbox { cards, .. } =
        computer.ask(LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest))
    else {
        panic!("expected the notifications");
    };
    let opened = cards
        .into_iter()
        .find_map(|card| match card.body {
            PersonInboxCardBody::Notice(notice) => match notice.action {
                Some(crate::local::PersonInboxNoticeAction::OpenMessages { thread_id, .. }) => {
                    Some(thread_id)
                }
                _ => None,
            },
            _ => None,
        })
        .expect("the text's notification is still there");
    let ask =
        |command| computer.ask_json(LocalDaemonRequest::Messages(MessagesRequest { command }));
    let thread = ask(MessagesCommand::GetThread {
        thread_id: opened.clone(),
        limit: None,
        before_seq: None,
    });
    assert!(thread.to_string().contains("before"), "{thread}");
    ask(MessagesCommand::MarkRead {
        thread_id: opened,
        up_to_seq: None,
    });
    assert!(computer.notice_titles().is_empty());
}
