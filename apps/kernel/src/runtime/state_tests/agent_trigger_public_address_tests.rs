use super::agent_trigger_visitors::tests::Desk;
use crate::config::PersistedCloudRelayProfile;
use crate::error::DaemonError;
use crate::local::{LocalDaemonResponse, UpdateAgentTriggerRequest};
use crate::session::AgentTriggerBusyPolicy;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const URL: &str = "https://cloud.example/agent-triggers/desk/";
const DOWN: &str = r#"{"error":{"code":"dependency_unavailable","message":"later"}}"#;

/// A stand-in Cloud: what it was told, and the answers it gives before it says yes.
#[derive(Clone, Default)]
struct Cloud {
    told: Arc<Mutex<Vec<serde_json::Value>>>,
    refusals: Arc<Mutex<Vec<(u16, &'static str)>>>,
    /// Optional gate holding the first request until released (tests concurrent Room work & close).
    hold_first_seen: Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>>,
    hold_first_release: Arc<tokio::sync::Notify>,
    hold_first: Arc<std::sync::atomic::AtomicBool>,
}

impl Cloud {
    async fn link(&self, desk: &Desk) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut config = desk.runtime.owned.config_projection.snapshot();
        config.cloud_relay = Some(PersistedCloudRelayProfile {
            api_url: format!("http://{}", listener.local_addr().unwrap()),
            kernel_credential: Some("synthetic-kernel-credential".into()),
            ..Default::default()
        });
        desk.runtime.owned.config_projection.update(config);
        let cloud = self.clone();
        tokio::spawn(async move {
            loop {
                let Ok((socket, _)) = listener.accept().await else {
                    return;
                };
                let cloud = cloud.clone();
                tokio::spawn(async move {
                    cloud.answer(socket).await;
                });
            }
        });
    }

    async fn answer(&self, mut socket: tokio::net::TcpStream) {
        let mut bytes = Vec::new();
        let body = loop {
            let mut chunk = [0; 4096];
            let read = socket.read(&mut chunk).await.unwrap();
            if read == 0 {
                return;
            }
            bytes.extend_from_slice(&chunk[..read]);
            let text = String::from_utf8_lossy(&bytes).to_string();
            let Some((head, body)) = text.split_once("\r\n\r\n") else {
                continue;
            };
            // The whole body is there once it reads as JSON.
            let Ok(body) = serde_json::from_str::<serde_json::Value>(body) else {
                continue;
            };
            assert!(head.starts_with("POST /v1/agent-trigger-addresses HTTP/1.1"));
            assert!(head
                .to_ascii_lowercase()
                .contains("x-chariox-kernel-credential: synthetic-kernel-credential"));
            break body;
        };
        self.told.lock().unwrap().push(body);
        if self
            .hold_first
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            if let Some(seen) = self.hold_first_seen.lock().unwrap().take() {
                let _ = seen.send(());
            }
            self.hold_first_release.notified().await;
        }
        let refusal = self.refusals.lock().unwrap().pop();
        let (status, answer) = match refusal {
            Some((status, answer)) => (status, answer.to_string()),
            None => (200, serde_json::json!({ "url": URL }).to_string()),
        };
        let answer = format!(
            "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{answer}",
            answer.len()
        );
        socket.write_all(answer.as_bytes()).await.unwrap();
    }

    fn told_open(&self) -> Vec<bool> {
        let told = self.told.lock().unwrap();
        told.iter()
            .map(|body| body["open_to_everybody"].as_bool().unwrap())
            .collect()
    }

    async fn until_told(&self, wanted: &[bool]) {
        let told = tokio::time::timeout(Duration::from_secs(10), async {
            while self.told_open() != wanted {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        assert!(
            told.await.is_ok(),
            "{:?} instead of {wanted:?}",
            self.told_open()
        );
    }
}

async fn set(
    desk: &Desk,
    open: bool,
    prompt: Option<&str>,
) -> Result<AgentTriggerNow, DaemonError> {
    let answer = desk.runtime.update_agent_trigger(
        UpdateAgentTriggerRequest {
            session_id: desk.session.clone(),
            trigger_id: desk.trigger.clone(),
            busy_policy: None,
            prompt: prompt.map(str::to_string),
            enabled: None,
            new_key: false,
            open_to_everybody: Some(open),
            visitor_access: None,
        },
        "local",
    );
    match answer.await? {
        LocalDaemonResponse::AgentTriggerUpdated { trigger, .. } => Ok((
            trigger.open_to_everybody(),
            trigger.public_url().map(str::to_string),
        )),
        other => panic!("{other:?}"),
    }
}

/// Whether it is open, and its address.
type AgentTriggerNow = (bool, Option<String>);

fn is_open(desk: &Desk) -> bool {
    desk.runtime
        .owned
        .session_snapshot(&desk.session)
        .is_ok_and(|session| {
            session
                .agent_triggers()
                .iter()
                .any(|trigger| trigger.id() == desk.trigger && trigger.open_to_everybody())
        })
}

#[tokio::test]
async fn an_address_opens_once_cloud_has_it_and_keeps_it_when_shut() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    let cloud = Cloud::default();
    cloud.link(&desk).await;
    let address = Some(URL.to_string());
    assert_eq!(
        set(&desk, true, None).await.unwrap(),
        (true, address.clone())
    );
    assert_eq!(
        cloud.told.lock().unwrap()[0],
        serde_json::json!({"session_id": desk.session, "agent_id": desk.agent,
            "trigger_id": desk.trigger, "open_to_everybody": true}),
        "Cloud learns where the address leads and nothing else"
    );
    assert_eq!(
        set(&desk, false, None).await.unwrap(),
        (false, address.clone())
    );
    cloud.until_told(&[true, false]).await;
    assert_eq!(set(&desk, true, None).await.unwrap(), (true, address));
    let session = desk.runtime.owned.session_snapshot(&desk.session).unwrap();
    let kept = serde_json::to_value(session.agent_triggers()).unwrap();
    assert_eq!(kept[0]["public_url"], URL, "it is there after a restart");
}

#[tokio::test]
async fn an_address_stays_closed_while_cloud_does_not_have_it() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    let cloud = Cloud::default();
    cloud.link(&desk).await;
    cloud.refusals.lock().unwrap().extend([
        (
            403,
            r#"{"error":{"code":"authorization_denied","message":"This account is closed"}}"#,
        ),
        (503, DOWN),
    ]);
    let error = set(&desk, true, None).await.unwrap_err().to_string();
    assert!(error.contains("stays closed; try again"), "{error}");
    assert!(!is_open(&desk));
    let error = set(&desk, true, None).await.unwrap_err().to_string();
    assert!(error.contains("This account is closed"), "{error}");
    assert!(!is_open(&desk));
}

#[tokio::test]
async fn cloud_is_told_until_it_knows_that_an_address_is_shut() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    desk.runtime
        .owned
        .public_address_changes
        .set_retry_delays([Duration::from_millis(50); 3]);
    let cloud = Cloud::default();
    cloud.link(&desk).await;
    set(&desk, true, None).await.unwrap();
    cloud
        .refusals
        .lock()
        .unwrap()
        .extend([(503, DOWN), (503, DOWN)]);
    assert!(
        !set(&desk, false, None).await.unwrap().0,
        "shut here at once"
    );
    cloud.until_told(&[true, false, false, false]).await;
}

#[tokio::test]
async fn a_change_refused_here_leaves_no_open_address_in_cloud() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    let cloud = Cloud::default();
    cloud.link(&desk).await;
    assert!(set(&desk, true, Some(" ")).await.is_err());
    assert!(!is_open(&desk));
    cloud.until_told(&[true, false]).await;
}

#[tokio::test]
async fn a_removed_trigger_shuts_its_address() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    let cloud = Cloud::default();
    cloud.link(&desk).await;
    set(&desk, true, None).await.unwrap();
    let request = crate::local::DeleteAgentTriggerRequest {
        session_id: desk.session.clone(),
        trigger_id: desk.trigger.clone(),
    };
    desk.runtime
        .delete_agent_trigger(request, "local")
        .await
        .unwrap();
    cloud.until_told(&[true, false]).await;
}

#[tokio::test]
async fn a_machine_that_is_not_linked_opens_without_an_address_of_cloud() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    assert_eq!(set(&desk, true, None).await.unwrap(), (true, None));
    assert_eq!(set(&desk, false, None).await.unwrap(), (false, None));
}

/// Finding 3 (#4173 P2): waiting for Cloud to open an address must stay off the Room's main
/// serial command lane so other Room commands complete immediately, and closing shuts, persists,
/// and answers immediately without letting the late open reopen the address.
#[tokio::test]
async fn opening_while_cloud_hangs_does_not_block_room_and_closing_wins_immediately() {
    use crate::local::LocalDaemonRequest;
    use crate::runtime::command::KernelCommand;
    use crate::runtime::projection::{AgentRuntimeProjectionStore, SessionStateProjectionStore};
    use crate::runtime::session_actor::SessionRuntime;
    use crate::terminal::TerminalStreamStore;

    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    let cloud = Cloud::default();
    let (seen_tx, seen_rx) = tokio::sync::oneshot::channel();
    *cloud.hold_first_seen.lock().unwrap() = Some(seen_tx);
    cloud
        .hold_first
        .store(true, std::sync::atomic::Ordering::SeqCst);
    cloud.link(&desk).await;

    let session_runtime = SessionRuntime::with_queue_limit_and_focus_projection(
        desk.runtime.clone(),
        32,
        Default::default(),
        SessionStateProjectionStore::default(),
        AgentRuntimeProjectionStore::default(),
        TerminalStreamStore::default(),
    );

    // 1. Start opening the public address while Cloud hangs.
    let open_req = LocalDaemonRequest::UpdateAgentTrigger(UpdateAgentTriggerRequest {
        session_id: desk.session.clone(),
        trigger_id: desk.trigger.clone(),
        busy_policy: None,
        prompt: None,
        enabled: None,
        new_key: false,
        open_to_everybody: Some(true),
        visitor_access: None,
    });
    let open_cmd = KernelCommand::from_local_request("open-while-hanging", None, None, &open_req);
    let open_runtime = session_runtime.clone();
    let open_task = tokio::spawn(async move {
        open_runtime
            .dispatch_session_command(open_cmd, open_req)
            .await
    });

    // Wait until Cloud has received the open request and is actively holding it.
    tokio::time::timeout(Duration::from_secs(5), seen_rx)
        .await
        .expect("Cloud must receive the open request")
        .unwrap();

    // 2. Another Room main-lane command completes immediately while Cloud is hanging.
    let pin_req = LocalDaemonRequest::SetRoomPinned(crate::local::SetRoomPinnedRequest {
        session_id: desk.session.clone(),
        pinned: true,
    });
    let pin_cmd = KernelCommand::from_local_request("room-pin-during-open", None, None, &pin_req);
    tokio::time::timeout(
        Duration::from_secs(2),
        session_runtime.dispatch_session_command(pin_cmd, pin_req),
    )
    .await
    .expect("Room main lane must not freeze while Cloud opens a public address")
    .expect("SetRoomPinned must succeed");

    // 3. Closing shuts, persists, and answers immediately without waiting on Cloud or the open.
    let close_req = LocalDaemonRequest::UpdateAgentTrigger(UpdateAgentTriggerRequest {
        session_id: desk.session.clone(),
        trigger_id: desk.trigger.clone(),
        busy_policy: None,
        prompt: None,
        enabled: None,
        new_key: false,
        open_to_everybody: Some(false),
        visitor_access: None,
    });
    let close_cmd = KernelCommand::from_local_request("close-during-open", None, None, &close_req);
    let close_resp = tokio::time::timeout(
        Duration::from_secs(2),
        session_runtime.dispatch_session_command(close_cmd, close_req),
    )
    .await
    .expect("closing an address must not wait on an in-flight Cloud open")
    .expect("closing must succeed");
    match close_resp {
        LocalDaemonResponse::AgentTriggerUpdated { trigger, .. } => {
            assert!(
                !trigger.open_to_everybody(),
                "trigger must be closed immediately"
            );
        }
        other => panic!("unexpected response: {other:?}"),
    }
    assert!(!is_open(&desk));

    // 4. Release the hanging Cloud open: it must NOT reopen the address, and Cloud must be told closed.
    cloud.hold_first_release.notify_waiters();
    let open_result = tokio::time::timeout(Duration::from_secs(5), open_task)
        .await
        .expect("open task must finish after Cloud responds")
        .unwrap();
    assert!(
        open_result.is_err(),
        "late open finishing after close must fail instead of reopening: {open_result:?}"
    );
    assert!(
        !is_open(&desk),
        "address must remain closed after late Cloud open response"
    );
    cloud.until_told(&[true, false]).await;
}
