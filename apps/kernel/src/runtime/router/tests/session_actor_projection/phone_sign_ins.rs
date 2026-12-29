// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 1926: the person signs in another device at their phone's screen, and every machine tells it
//! in the Inbox. Against a stand-in Cloud that keeps what this machine asks it.
use super::*;
use crate::local::{
    DeviceCommand, DeviceRequest, DeviceResult, GetPersonInboxRequest, InboxCardActionRun,
    InboxCardChange, ListInboxCardsRequest, PersonInboxCardBody, SetInboxCardStateRequest,
    SignInsCommand, SignInsResult,
};
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
use crate::local::{DevicePin, LockCommand, SignInsPermission};
use std::io::{Read, Write};
use std::sync::Mutex as StdMutex;
use std::time::Duration;

/// Open notices and the requests this Cloud answered (`METHOD path body`).
#[derive(Default)]
struct Cloud {
    open: Vec<(&'static str, &'static str)>,
    /// When all of them happened; a notice says the same each time it is read.
    at: String,
    asked: Vec<String>,
    refuses: bool,
    /// The phone may sign in other devices.
    allowed: bool,
    /// The phone approved the waiting code.
    approved: bool,
    /// Answers something that is no answer to the question.
    talks_nonsense: bool,
}

impl Cloud {
    fn mark(&self) -> serde_json::Value {
        match self.open.is_empty() {
            true => serde_json::Value::Null,
            false => format!("{:?}", self.open).into(),
        }
    }

    fn answer(&mut self, request: &str, body: &serde_json::Value) -> (u16, serde_json::Value) {
        self.asked.push(match body.is_null() {
            true => request.to_owned(),
            false => format!("{request} {body}"),
        });
        if self.refuses {
            return (503, serde_json::json!({ "error": "unavailable" }));
        }
        if self.talks_nonsense {
            return (200, serde_json::json!({ "hello": "world" }));
        }
        let leaves = |id: &serde_json::Value, open: &mut Vec<(&str, &str)>| {
            open.retain(|(_, open)| *id != *open);
            (204, serde_json::Value::Null)
        };
        match request {
            "POST /kernels/presence" => (
                200,
                serde_json::json!({ "phoneSignInNotices": self.mark() }),
            ),
            "GET /v1/phone-sign-ins/notices" => {
                let at = &self.at;
                let notices = self.open.iter().map(|(kind, id)| match *kind {
                    "signed_in" => serde_json::json!({
                        "kind": kind, "id": id, "device": "Firefox on Windows", "place": null,
                        "phoneName": "Sam's phone", "signedInAt": at, "expiresAt": at,
                    }),
                    _ => serde_json::json!({
                        "kind": kind, "id": id, "phoneName": "Sam's phone", "allowedAt": at,
                    }),
                });
                (
                    200,
                    serde_json::json!({ "notices": notices.collect::<Vec<_>>() }),
                )
            }
            "GET /v1/phone-sign-ins" => {
                let sign_ins = self.open.iter().map(|(_, id)| {
                    serde_json::json!({
                        "id": id, "device": "Firefox on Windows", "place": "Ghent, Belgium",
                        "phoneName": "Sam's phone", "signedInAt": "2026-12-23T19:21:00.000Z",
                        "expiresAt": "2027-01-22T19:21:00.000Z",
                    })
                });
                let permission = if self.allowed { "on" } else { "waiting" };
                (
                    200,
                    serde_json::json!({
                        "permission": permission, "signIns": sign_ins.collect::<Vec<_>>(),
                    }),
                )
            }
            "GET /v1/phone-sign-ins/code?userCode=KTRW-4H7M" => (
                200,
                serde_json::json!({
                    "userCode": "KTRW-4H7M", "device": "Firefox on Windows", "place": null,
                    "requestedAt": "2026-12-23T19:20:00.000Z",
                    "expiresAt": "2026-12-23T19:30:00.000Z", "signedInForDays": 30,
                    "approved": self.approved,
                }),
            ),
            "GET /v1/phone-sign-ins/code?userCode=AAAA%20BBBB" => (
                404,
                serde_json::json!({ "error": {
                    "code": "not_found",
                    "message": "No device is waiting with this code. Nothing was approved.",
                } }),
            ),
            "POST /v1/phone-sign-ins/code" => {
                if body["decision"] == "approve" {
                    self.approved = true;
                    self.open.push(("signed_in", "s1"));
                }
                (200, serde_json::json!({ "device": "Firefox on Windows" }))
            }
            "POST /v1/phone-sign-ins/permission" => {
                self.allowed = body["allowed"] == true;
                (200, serde_json::json!({ "permission": "on" }))
            }
            "POST /v1/phone-sign-ins/end" => leaves(&body["signInId"], &mut self.open),
            "POST /v1/phone-sign-ins/notices/clear" => leaves(&body["id"], &mut self.open),
            other => panic!("unexpected request {other}"),
        }
    }
}

fn serve(cloud: Arc<StdMutex<Cloud>>) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut request = Vec::new();
            let mut buffer = [0_u8; 4096];
            let (head, body) = loop {
                let read = stream.read(&mut buffer).unwrap_or(0);
                request.extend_from_slice(&buffer[..read]);
                let text = String::from_utf8_lossy(&request).into_owned();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let length = head
                        .lines()
                        .filter_map(|line| line.split_once(':'))
                        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                        .map_or(0, |(_, value)| value.trim().parse().unwrap());
                    if body.len() >= length {
                        break (head.to_owned(), body.to_owned());
                    }
                }
                if read == 0 {
                    break Default::default();
                }
            };
            let line = head.lines().next().unwrap_or_default();
            let Some((line, _)) = line.rsplit_once(' ') else {
                continue;
            };
            if !line.ends_with("/presence") {
                assert!(
                    head.contains("x-chariox-kernel-credential: synthetic-kernel-credential"),
                    "a machine asks with its own credential"
                );
            }
            let body = serde_json::from_str(&body).unwrap_or_default();
            let (status, answer) = cloud.lock().unwrap().answer(line, &body);
            let answer = match answer.is_null() {
                true => String::new(),
                false => answer.to_string(),
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status} Answer\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                answer.len()
            );
        }
    });
    api_url
}

struct Machine {
    router: CommandRouter,
    cloud: Arc<StdMutex<Cloud>>,
}

impl Machine {
    fn linked(open: &[(&'static str, &'static str)]) -> Self {
        let cloud = Arc::new(StdMutex::new(Cloud {
            open: open.to_vec(),
            at: chrono::Utc::now().to_rfc3339(),
            ..Default::default()
        }));
        let mut config = DaemonConfig::for_tests();
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            api_url: serve(Arc::clone(&cloud)),
            account_id: "account-1".into(),
            machine_id: Some("machine-1".into()),
            kernel_credential: Some("synthetic-kernel-credential".into()),
            ..Default::default()
        });
        let app = DaemonApp::bootstrap(config).unwrap();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
        Self { router, cloud }
    }

    /// One check-in, and the read it may have started.
    async fn checks_in(&self) {
        self.router
            .publish_cloud_kernel_presence(true, None, None)
            .await
            .unwrap();
        drop(
            self.router
                .runtime_state
                .phone_sign_in_notices_read
                .lock()
                .await,
        );
    }

    fn asked(&self, request: &str) -> usize {
        let cloud = self.cloud.lock().unwrap();
        cloud
            .asked
            .iter()
            .filter(|a| a.starts_with(request))
            .count()
    }

    async fn send(&self, request: LocalDaemonRequest) -> Result<LocalDaemonResponse, DaemonError> {
        let command = KernelCommand::from_local_request("phone-sign-ins", None, None, &request);
        self.router.dispatch(command, request).await
    }

    async fn send_as(
        &self,
        caller: crate::runtime::command::KernelCaller,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let mut command = KernelCommand::from_local_request("phone-sign-ins", None, None, &request);
        command.caller = caller;
        self.router.dispatch(command, request).await
    }

    /// The card id and title of every notice in the Inbox.
    async fn cards(&self) -> Vec<(String, String)> {
        let request = LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest);
        let LocalDaemonResponse::PersonInbox { cards, .. } = self.send(request).await.unwrap()
        else {
            panic!("expected the Inbox")
        };
        cards
            .into_iter()
            .map(|card| match card.body {
                PersonInboxCardBody::Notice(notice) => (card.card_id, notice.title),
                other => panic!("expected a notice, got {other:?}"),
            })
            .collect()
    }

    async fn change(
        &self,
        card_id: &str,
        change: InboxCardChange,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        self.send(LocalDaemonRequest::SetInboxCardState(
            SetInboxCardStateRequest {
                card_ids: vec![card_id.to_owned()],
                change,
            },
        ))
        .await
    }
}

const NOTICES: &str = "GET /v1/phone-sign-ins/notices";

#[tokio::test(flavor = "multi_thread")]
async fn a_machine_reads_the_notices_only_when_the_mark_changed() {
    let machine = Machine::linked(&[]);
    for _ in 0..5 {
        machine.checks_in().await;
    }
    assert_eq!(machine.asked("POST /kernels/presence"), 5);
    assert_eq!(
        machine.asked(NOTICES),
        0,
        "nothing is open, nothing is read"
    );

    machine.cloud.lock().unwrap().open.push(("signed_in", "s1"));
    for _ in 0..5 {
        machine.checks_in().await;
    }
    assert_eq!(machine.asked(NOTICES), 1, "one change, one read");
    let cards = machine.cards().await;
    assert_eq!(cards.len(), 1);
    assert_eq!(
        cards[0].1,
        "Firefox on Windows was signed in with Sam's phone"
    );

    machine.cloud.lock().unwrap().open.clear();
    machine.checks_in().await;
    assert!(
        machine.cards().await.is_empty(),
        "signed out or dismissed on another machine: the card leaves here too"
    );
    assert_eq!(machine.asked(NOTICES), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_that_failed_is_tried_at_the_next_check_in() {
    let machine = Machine::linked(&[("signed_in", "s1")]);
    let state = &machine.router.runtime_state;
    let profile = state.config_snapshot().await.cloud_relay.clone().unwrap();
    machine.cloud.lock().unwrap().refuses = true;
    state.phone_sign_in_notices_marked(&profile, Some("changed".into()));
    drop(state.phone_sign_in_notices_read.lock().await);
    assert!(machine.cards().await.is_empty());

    machine.cloud.lock().unwrap().refuses = false;
    machine.checks_in().await;
    assert_eq!(machine.cards().await.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn sign_out_on_the_card_ends_that_sign_in_and_only_then_closes_the_card() {
    let machine = Machine::linked(&[("signed_in", "s1"), ("phone_allowed", "phone-1")]);
    machine.checks_in().await;
    let cards = machine.cards().await;
    let card = |title: &str| {
        let found = cards.iter().find(|(_, shown)| shown.contains(title));
        found.expect("the card is shown").0.clone()
    };
    let (device, phone) = (card("was signed in"), card("may now sign in"));

    // An agent and the CLI are offered the same request as the button.
    let list = LocalDaemonRequest::ListInboxCards(ListInboxCardsRequest::default());
    let LocalDaemonResponse::InboxCards { entries, .. } = machine.send(list).await.unwrap() else {
        panic!("expected the listed cards")
    };
    let offered: Vec<_> = entries
        .iter()
        .flat_map(|entry| &entry.actions)
        .filter(|action| action.id == "sign_out")
        .collect();
    let [sign_out] = offered[..] else {
        panic!("only the signed-in device offers it, got {offered:?}")
    };
    let InboxCardActionRun::Send { request, .. } = &sign_out.run else {
        panic!("it can be sent")
    };

    machine.cloud.lock().unwrap().refuses = true;
    assert!(machine.send((**request).clone()).await.is_err());
    assert_eq!(
        machine.cards().await.len(),
        2,
        "not confirmed: the card stays"
    );

    machine.cloud.lock().unwrap().refuses = false;
    machine.send((**request).clone()).await.unwrap();
    assert_eq!(
        machine.cloud.lock().unwrap().asked.last().unwrap(),
        r#"POST /v1/phone-sign-ins/end {"signInId":"s1"}"#
    );
    let left = machine.cards().await;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].0, phone);

    for other in [phone.as_str(), "no-card"] {
        assert!(
            machine
                .change(other, InboxCardChange::SignOut {})
                .await
                .is_err(),
            "{other} has no device to sign out"
        );
    }
    assert_eq!(machine.asked("POST /v1/phone-sign-ins/end"), 2);
    // Another machine of the person was quicker, and the card has left here.
    machine
        .change(&device, InboxCardChange::SignOut {})
        .await
        .expect("the device is signed out, whoever did it");
}

/// The caller behind a browser that a phone let in, as the relay names it.
fn let_in_by_phone() -> crate::runtime::command::KernelCaller {
    let mut caller = crate::runtime::command::KernelCaller::for_source(
        &crate::runtime::command::KernelCommandSource::RelayClient,
    );
    caller.caller_id = "phone-browser:sam:0123".into();
    caller.client_id = Some(caller.caller_id.clone());
    caller.user_id = Some(crate::session::DEFAULT_LOCAL_USER_ID.into());
    caller.connection_class = Some(crate::local::KernelConnectionClass::Terminal);
    caller
}

fn an_agent() -> crate::runtime::command::KernelCaller {
    let mut caller = let_in_by_phone();
    caller.caller_id = "browser:sam:0123".into();
    caller.client_id = Some(caller.caller_id.clone());
    caller.metaagent_id = Some("agent-1".into());
    caller
}

#[tokio::test(flavor = "multi_thread")]
async fn the_new_device_cannot_take_the_notice_about_itself_away() {
    let machine = Machine::linked(&[("signed_in", "s1"), ("phone_allowed", "phone-1")]);
    machine.checks_in().await;
    let cards: Vec<_> = machine
        .cards()
        .await
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    {
        let caller = let_in_by_phone();
        let snooze = InboxCardChange::Snooze {
            until_ms: Some(u64::MAX / 4),
        };
        for change in [InboxCardChange::Dismiss {}, snooze] {
            let request = LocalDaemonRequest::SetInboxCardState(SetInboxCardStateRequest {
                card_ids: cards.clone(),
                change: change.clone(),
            });
            let answer = machine.send_as(caller.clone(), request).await;
            let told = answer.expect_err("refused").to_string();
            assert!(told.contains("signed in before"), "{change:?}: {told}");
        }
        for change in [
            InboxCardChange::Read { read: true },
            InboxCardChange::Seen {},
        ] {
            let request = LocalDaemonRequest::SetInboxCardState(SetInboxCardStateRequest {
                card_ids: cards.clone(),
                change,
            });
            let LocalDaemonResponse::PersonInbox { cards, .. } =
                machine.send_as(caller.clone(), request).await.unwrap()
            else {
                panic!("expected the Inbox")
            };
            for card in cards {
                let PersonInboxCardBody::Notice(notice) = card.body else {
                    panic!("expected a notice")
                };
                assert!(!notice.read, "looking there says nothing to the person");
            }
        }
    }
    machine.checks_in().await;
    assert_eq!(machine.cards().await.len(), 2);
    assert_eq!(machine.asked("POST /v1/phone-sign-ins/notices/clear"), 0);

    // It may sign itself out.
    let request = LocalDaemonRequest::SetInboxCardState(SetInboxCardStateRequest {
        card_ids: cards
            .iter()
            .filter(|id| id.contains(":signed_in:"))
            .cloned()
            .collect(),
        change: InboxCardChange::SignOut {},
    });
    machine.send_as(let_in_by_phone(), request).await.unwrap();
    assert_eq!(machine.cards().await.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_dismisses_and_snoozes_the_notice_and_the_person_still_finds_it() {
    const CLEAR: &str = "POST /v1/phone-sign-ins/notices/clear";
    let machine = Machine::linked(&[("signed_in", "s1"), ("phone_allowed", "phone-1")]);
    machine.checks_in().await;
    let cards: Vec<_> = machine
        .cards()
        .await
        .into_iter()
        .map(|card| card.0)
        .collect();
    let by_agent = |change| {
        let card_ids = cards.clone();
        machine.send_as(
            an_agent(),
            LocalDaemonRequest::SetInboxCardState(SetInboxCardStateRequest { card_ids, change }),
        )
    };
    let told = |answer: LocalDaemonResponse| {
        let LocalDaemonResponse::PersonInbox { cards, .. } = answer else {
            panic!("expected the Inbox")
        };
        cards
            .into_iter()
            .map(|card| {
                assert_eq!(card.snoozed_until_ms, None, "it stays in view");
                let PersonInboxCardBody::Notice(notice) = card.body else {
                    panic!("expected a notice")
                };
                let body = notice.body.unwrap();
                let last = body.lines().last().unwrap().to_owned();
                (notice.read, body.lines().count(), last)
            })
            .collect::<Vec<_>>()
    };

    let looked = by_agent(InboxCardChange::Read { read: true })
        .await
        .unwrap();
    for (read, lines, _) in told(looked) {
        assert_eq!(
            (read, lines),
            (false, 1),
            "an agent's look tells the person nothing"
        );
    }
    let later = InboxCardChange::Snooze {
        until_ms: Some(crate::session::unix_epoch_ms() + 60_000),
    };
    for (change, words) in [
        (InboxCardChange::Dismiss {}, "Dismissed by an agent."),
        (later, "Snoozed by an agent."),
        (InboxCardChange::Dismiss {}, "Dismissed by an agent."),
    ] {
        let answer = told(by_agent(change).await.unwrap());
        let expected = (true, 2, words.to_owned());
        assert_eq!(answer, [expected.clone(), expected]);
    }
    let past = InboxCardChange::Snooze { until_ms: Some(1) };
    assert!(by_agent(past).await.is_err(), "a snooze ends in the future");

    // Our Cloud keeps telling it, and the device stays among the person's sign-ins.
    machine.checks_in().await;
    assert_eq!(machine.cards().await.len(), 2);
    assert_eq!(machine.asked(CLEAR), 0);
    assert_eq!(machine.cloud.lock().unwrap().open.len(), 2);

    // The person takes it away for good.
    for card in &cards {
        let dismissed = machine.change(card, InboxCardChange::Dismiss {}).await;
        dismissed.unwrap();
    }
    assert!(machine.cards().await.is_empty());
    for _ in 0..50 {
        if machine.asked(CLEAR) == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(machine.cloud.lock().unwrap().open.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_let_in_by_a_phone_adds_no_machine_through_this_one() {
    let machine = Machine::linked(&[]);
    let request = LocalDaemonRequest::IssueOwnMachineEnrollment(
        crate::local::IssueOwnMachineEnrollmentRequest {},
    );
    assert_eq!(
        refusal_code(machine.send_as(let_in_by_phone(), request).await),
        "normal_sign_in_needed"
    );
    assert_eq!(machine.asked(""), 0, "our Cloud was asked nothing");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_card_that_was_seen_does_not_come_back_as_new() {
    let machine = Machine::linked(&[("signed_in", "s1")]);
    machine.checks_in().await;
    let (card, _) = machine.cards().await.remove(0);
    machine
        .change(&card, InboxCardChange::Read { read: true })
        .await
        .unwrap();
    machine
        .change(&card, InboxCardChange::Seen {})
        .await
        .unwrap();
    let state = &machine.router.runtime_state;
    let store = state.durable_state_store();
    let two_days_on = crate::session::unix_epoch_ms() + 2 * 24 * 60 * 60 * 1000;
    let owner = state.provider_account_authority_owner_user_id(&state.kernel_owner_user_id());
    let kept = store.person_inbox_all_notices(&owner, two_days_on).unwrap();
    let kept: Vec<_> = kept
        .iter()
        .map(|notice| (&notice.card_id, notice.read))
        .collect();
    assert_eq!(
        kept,
        [(&card, true)],
        "it is still known, so it is not told as new"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dismissal_that_did_not_get_through_is_told_again_at_the_next_check_in() {
    let machine = Machine::linked(&[("signed_in", "s1")]);
    machine.checks_in().await;
    let (card, _) = machine.cards().await.remove(0);
    machine.cloud.lock().unwrap().refuses = true;
    machine
        .change(&card, InboxCardChange::Dismiss {})
        .await
        .unwrap();
    const CLEAR: &str = "POST /v1/phone-sign-ins/notices/clear";
    let state = &machine.router.runtime_state;
    for _ in 0..50 {
        if machine.asked(CLEAR) == 1 && state.phone_sign_in_notices_read.lock().await.is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    machine.cloud.lock().unwrap().refuses = false;
    machine.checks_in().await;
    assert_eq!(machine.asked(CLEAR), 2);
    assert!(machine.cloud.lock().unwrap().open.is_empty());
    assert!(
        machine.cards().await.is_empty(),
        "and it did not come back here"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_card_dismissed_here_leaves_the_other_machines_and_does_not_come_back() {
    let machine = Machine::linked(&[("signed_in", "s1"), ("phone_allowed", "phone-1")]);
    machine.checks_in().await;
    let cards = machine.cards().await;
    let read = InboxCardChange::Read { read: true };
    machine.change(&cards[0].0, read).await.unwrap();
    for (card_id, _) in &cards {
        machine
            .change(card_id, InboxCardChange::Dismiss {})
            .await
            .unwrap();
    }
    for _ in 0..50 {
        if machine.cloud.lock().unwrap().open.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        machine.cloud.lock().unwrap().open.is_empty(),
        "the Cloud tells it to no machine any more"
    );
    assert_eq!(machine.asked("POST /v1/phone-sign-ins/notices/clear"), 2);
    machine.checks_in().await;
    assert!(machine.cards().await.is_empty());
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
const PIN: &str = "2580";

impl Machine {
    /// This machine is a phone with a PIN; the Cloud has been asked nothing yet.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    async fn phone(open: &[(&'static str, &'static str)]) -> Self {
        let phone = Self::linked(open);
        phone.has_a_screen();
        let new_pin = DevicePin::new(PIN);
        let set = LockCommand::SetPin {
            current_pin: None,
            new_pin,
        };
        phone.at_the_screen(DeviceCommand::Lock(set)).await.unwrap();
        phone
    }

    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    fn has_a_screen(&self) {
        let state = &self.router.runtime_state;
        state.device_services().set_own_screen_for_test();
    }

    async fn at_the_screen(&self, command: DeviceCommand) -> Result<DeviceResult, DaemonError> {
        self.device(command, true, None).await
    }

    async fn device(
        &self,
        command: DeviceCommand,
        at_the_screen: bool,
        agent: Option<&str>,
    ) -> Result<DeviceResult, DaemonError> {
        let request = LocalDaemonRequest::Device(DeviceRequest { command });
        let mut command = KernelCommand::from_local_request("phone", None, None, &request);
        command.same_computer = at_the_screen;
        command.caller.metaagent_id = agent.map(str::to_owned);
        match self.router.dispatch(command, request).await? {
            LocalDaemonResponse::Device { result } => Ok(result),
            other => panic!("expected a device answer, got {other:?}"),
        }
    }

    async fn sign_ins(&self, command: SignInsCommand) -> Result<SignInsResult, DaemonError> {
        match self.at_the_screen(DeviceCommand::SignIns(command)).await? {
            DeviceResult::SignIns { sign_ins } => Ok(sign_ins),
            other => panic!("expected the sign-ins, got {other:?}"),
        }
    }
}

fn refusal_code<T: std::fmt::Debug>(answer: Result<T, DaemonError>) -> String {
    match answer {
        Err(DaemonError::MachineRequest { code, .. }) => code,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
fn approve(pin: &str) -> SignInsCommand {
    SignInsCommand::Approve {
        code: "KTRW-4H7M".into(),
        pin: DevicePin::new(pin),
    }
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test(flavor = "multi_thread")]
async fn the_person_at_the_phone_signs_a_device_in_with_the_pin() {
    let phone = Machine::phone(&[]).await;
    let code = "KTRW-4H7M".to_owned();
    let SignInsResult::Waiting { waiting } = phone
        .sign_ins(SignInsCommand::ShowCode { code })
        .await
        .unwrap()
    else {
        panic!("expected the waiting device")
    };
    assert_eq!(waiting.device, "Firefox on Windows");
    assert_eq!((waiting.place, waiting.signed_in_for_days), (None, 30));
    assert!(!waiting.approved);

    assert_eq!(
        refusal_code(phone.sign_ins(approve("1111")).await),
        "pin_incorrect"
    );
    const DECIDED: &str = "POST /v1/phone-sign-ins/code";
    assert_eq!(phone.asked(DECIDED), 0, "a wrong PIN asks nobody anything");

    let device = "Firefox on Windows".to_owned();
    assert_eq!(
        phone.sign_ins(approve(PIN)).await.unwrap(),
        SignInsResult::Approved { device }
    );
    assert_eq!(phone.asked(DECIDED), 1);
    // A phone that did not hear the answer asks for the code again.
    let code = "KTRW-4H7M".to_owned();
    let shown = phone.sign_ins(SignInsCommand::ShowCode { code }).await;
    assert!(matches!(shown, Ok(SignInsResult::Waiting { waiting }) if waiting.approved));
    let asked = phone.cloud.lock().unwrap().asked.join("\n");
    assert!(!asked.contains(PIN), "the PIN stays on the phone: {asked}");

    // Told on the phone at once, before its next check-in.
    for _ in 0..50 {
        if !phone.cards().await.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(phone.cards().await.len(), 1);
    assert_eq!(phone.asked("POST /kernels/presence"), 0);

    let id = "s1".to_owned();
    phone
        .sign_ins(SignInsCommand::SignOut { id })
        .await
        .unwrap();
    let SignInsResult::State { devices, .. } =
        phone.sign_ins(SignInsCommand::Status {}).await.unwrap()
    else {
        panic!("expected the state")
    };
    assert!(devices.is_empty());
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test(flavor = "multi_thread")]
async fn nobody_but_the_person_at_the_unlocked_phone_may_ask() {
    let phone = Machine::phone(&[("signed_in", "s1")]).await;
    let every = || {
        let code = || "KTRW-4H7M".to_owned();
        [
            SignInsCommand::Status {},
            SignInsCommand::ShowCode { code: code() },
            approve(PIN),
            SignInsCommand::Refuse { code: code() },
            SignInsCommand::Allow {
                pin: DevicePin::new(PIN),
            },
            SignInsCommand::Disallow {},
            SignInsCommand::SignOut { id: "s1".into() },
        ]
    };
    for command in every() {
        let command = DeviceCommand::SignIns(command);
        for (at_the_screen, agent) in [(false, None), (true, Some("agent-1"))] {
            let answer = phone.device(command.clone(), at_the_screen, agent).await;
            assert!(answer.is_err(), "{command:?} from {agent:?}");
        }
    }
    phone
        .at_the_screen(DeviceCommand::Lock(LockCommand::Lock))
        .await
        .unwrap();
    for command in every() {
        assert!(
            phone.sign_ins(command.clone()).await.is_err(),
            "{command:?}"
        );
    }
    assert_eq!(phone.asked(""), 0, "our Cloud was asked nothing");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_machine_without_a_screen_is_no_phone_even_at_its_own_terminal() {
    let server = Machine::linked(&[("signed_in", "s1")]);
    let answer = server.sign_ins(SignInsCommand::Status {}).await;
    assert_eq!(refusal_code(answer), "sign_ins_refused");
    assert_eq!(server.asked(""), 0, "our Cloud was asked nothing");
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test(flavor = "multi_thread")]
async fn the_permission_needs_the_pin_on_the_phone() {
    let without_pin = Machine::linked(&[]);
    without_pin.has_a_screen();
    let state = without_pin.sign_ins(SignInsCommand::Status {}).await;
    assert_eq!(
        state.unwrap(),
        SignInsResult::State {
            permission: SignInsPermission::Waiting,
            pin_configured: false,
            devices: Vec::new(),
        }
    );
    let allow = |pin: &str| SignInsCommand::Allow {
        pin: DevicePin::new(pin),
    };
    assert_eq!(
        refusal_code(without_pin.sign_ins(allow(PIN)).await),
        "pin_not_set"
    );

    let phone = Machine::phone(&[]).await;
    assert_eq!(
        refusal_code(phone.sign_ins(allow("1111")).await),
        "pin_incorrect"
    );
    assert!(!phone.cloud.lock().unwrap().allowed);
    phone.sign_ins(allow(PIN)).await.unwrap();
    assert!(phone.cloud.lock().unwrap().allowed);
    phone.sign_ins(SignInsCommand::Disallow {}).await.unwrap();
    assert!(!phone.cloud.lock().unwrap().allowed);
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test(flavor = "multi_thread")]
async fn the_phone_says_what_happened_when_it_did_not_work() {
    let phone = Machine::phone(&[]).await;
    let code = "AAAA BBBB".to_owned();
    match phone.sign_ins(SignInsCommand::ShowCode { code }).await {
        Err(DaemonError::MachineRequest { code, message }) => {
            assert_eq!(code, "not_found");
            assert_eq!(
                message,
                "No device is waiting with this code. Nothing was approved."
            );
        }
        other => panic!("expected our Cloud's own sentence, got {other:?}"),
    }

    phone.cloud.lock().unwrap().talks_nonsense = true;
    assert_eq!(
        refusal_code(phone.sign_ins(SignInsCommand::Status {}).await),
        "sign_ins_not_understood"
    );
    phone.cloud.lock().unwrap().talks_nonsense = false;

    phone.cloud.lock().unwrap().refuses = true;
    assert_eq!(
        refusal_code(phone.sign_ins(SignInsCommand::Status {}).await),
        "sign_ins_server_down"
    );
    assert_eq!(
        refusal_code(phone.sign_ins(approve(PIN)).await),
        "sign_ins_unsure",
        "it was sent and nobody knows whether it worked"
    );

    let state = &phone.router.runtime_state;
    let mut profile = state.config_snapshot().await.cloud_relay.clone().unwrap();
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    profile.api_url = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let answer =
        crate::runtime::cloud_api_client::decide_phone_code(profile, "KTRW-4H7M", true).await;
    assert_eq!(refusal_code(answer), "sign_ins_offline");
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test(flavor = "multi_thread")]
async fn only_a_machine_with_its_own_screen_says_that_it_signs_in_devices() {
    let machine = Machine::linked(&[]);
    machine.checks_in().await;
    machine.has_a_screen();
    machine.checks_in().await;
    let asked = machine.cloud.lock().unwrap().asked.clone();
    let said: Vec<_> = asked
        .iter()
        .map(|asked| asked.contains(r#""signs_in_devices":true"#))
        .collect();
    assert_eq!(said, [false, true]);
}
