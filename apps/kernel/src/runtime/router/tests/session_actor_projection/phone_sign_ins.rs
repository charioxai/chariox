//! Row 1926: a device that was signed in with a phone, told in the Inbox of this machine, against
//! a stand-in Cloud that counts what this machine asks it.
use super::*;
use crate::local::{
    GetPersonInboxRequest, InboxCardActionRun, InboxCardChange, ListInboxCardsRequest,
    PersonInboxCardBody, SetInboxCardStateRequest,
};
use std::io::{Read, Write};
use std::sync::Mutex as StdMutex;
use std::time::Duration;

/// Open notices and the requests this Cloud answered (`METHOD path body`).
#[derive(Default)]
struct Cloud {
    open: Vec<(&'static str, &'static str)>,
    asked: Vec<String>,
    refuses: bool,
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
                let at = chrono::Utc::now().to_rfc3339();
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

    for other in [phone.as_str(), device.as_str(), "no-card"] {
        assert!(
            machine
                .change(other, InboxCardChange::SignOut {})
                .await
                .is_err(),
            "{other} has no device to sign out"
        );
    }
    assert_eq!(machine.asked("POST /v1/phone-sign-ins/end"), 2);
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
