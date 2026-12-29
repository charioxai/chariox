// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Protocol 1025 through the relay entry points: `handle_relay_subscribe` for the `ui_surface` scope, the four
//! requests through `handle_daemon_request`, unsubscribe and a lost connection ending the surface, and the
//! direct socket refusing all of it.
use std::sync::atomic::AtomicU64;

use chariox_relay::auth::RelaySubjectKind;
use serde_json::{json, Value};

use super::super::daemon_requests::handle_daemon_request;
use super::super::subscriptions::{handle_relay_subscribe, handle_relay_unsubscribe};
use super::*;
use crate::runtime::ui_surface::{catalogue, UiSurfaces, CALL_DEADLINE};
use chariox_relay::protocol::{RelayCallerIdentity, RelayEnvelope};

const SCOPE: &str = "ui_surface";
const SENTINEL: &str = "__ui_surface__";

fn identity(owner: &str, kind: RelaySubjectKind) -> RelayCallerIdentity {
    RelayCallerIdentity {
        realm_id: "test".into(),
        subject: format!("client-{owner}"),
        subject_kind: kind,
        expires_at_ms: u64::MAX,
        token_id: None,
        user_id: Some(owner.into()),
        public_key_thumbprint: None,
    }
}

fn person(owner: &str) -> RelayCallerIdentity {
    identity(owner, RelaySubjectKind::Client)
}

struct Rig {
    router: Arc<CommandRouter>,
    tasks: super::super::subscriptions::RelaySubscriptionTasks,
    events: Arc<RelayEventRuntime>,
    outgoing_tx: RelayOutgoingSender,
    priority_rx: mpsc::Receiver<RelayEnvelope>,
    event_rx: mpsc::Receiver<RelayEnvelope>,
    cache: Arc<CommandResultCache>,
}

/// One client's keys: it signs its subscription with one and its requests with another, as a browser does.
struct Keys {
    subscription: String,
    request: String,
}

impl Keys {
    fn new() -> Self {
        Self {
            subscription: relay_crypto::generate_private_key_base64(),
            request: relay_crypto::generate_private_key_base64(),
        }
    }

    fn subscription_public(&self) -> String {
        relay_crypto::public_key_from_private_key_base64(&self.subscription).unwrap()
    }
}

fn rig() -> Rig {
    let mut config = crate::DaemonConfig::for_tests();
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        relay_url: "wss://cloud-relay".into(),
        user_id: "alice".into(),
        realm_id: "test".into(),
        ..Default::default()
    });
    let app = crate::DaemonApp::bootstrap(config).unwrap();
    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        4,
    ));
    let (outgoing_tx, priority_rx, event_rx) = RelayOutgoingSender::channel(256);
    Rig {
        router,
        tasks: Default::default(),
        events: Arc::new(RelayEventRuntime::for_tests(64)),
        outgoing_tx,
        priority_rx,
        event_rx,
        cache: Arc::new(CommandResultCache::default()),
    }
}

impl Rig {
    fn surfaces(&self) -> UiSurfaces {
        self.router.runtime_state().ui_surfaces().clone()
    }

    /// Subscribes `ui_surface` as `who`; the subscribe's own reply, `Err(code)` when refused.
    async fn subscribe(
        &mut self,
        id: &str,
        who: RelayCallerIdentity,
        keys: &Keys,
    ) -> Result<(), String> {
        handle_relay_subscribe(
            &self.router,
            &self.outgoing_tx,
            &self.tasks,
            &self.events,
            format!("req-{id}"),
            id.into(),
            SENTINEL.into(),
            SENTINEL.into(),
            Some(who),
            keys.subscription_public(),
            Some(SCOPE.into()),
            None,
            None,
        )
        .await
        .unwrap();
        loop {
            match tokio::time::timeout(Duration::from_secs(5), self.priority_rx.recv()).await {
                Ok(Some(RelayEnvelope::DaemonResponse {
                    relay_request_id,
                    encrypted_response,
                    error,
                })) if relay_request_id == format!("req-{id}") => {
                    return match error {
                        Some(error) => Err(error.code),
                        None => {
                            assert!(encrypted_response.is_some());
                            Ok(())
                        }
                    };
                }
                Ok(Some(_)) => continue,
                other => panic!("no subscribe reply: {other:?}"),
            }
        }
    }

    /// One request through the relay request entry point, signed with the client's request key.
    async fn request(
        &self,
        who: RelayCallerIdentity,
        keys: &Keys,
        request: Value,
    ) -> Result<Value, String> {
        let kernel =
            relay_crypto::public_key_from_private_key_base64(&self.router.relay_private_key())
                .unwrap();
        let encrypted = relay_crypto::encrypt_payload_for_peer(
            &keys.request,
            &kernel,
            &serde_json::to_vec(&request).unwrap(),
        )
        .unwrap();
        let outcome = handle_daemon_request(
            &self.router,
            &AtomicU64::new(1),
            Some(who),
            encrypted,
            &self.cache,
            &self.tasks,
            None,
        )
        .await;
        if let Some(error) = outcome.error {
            return Err(error.code);
        }
        let reply = relay_crypto::decrypt_payload_for_private_key(
            &keys.request,
            &outcome.encrypted_response.unwrap(),
        )
        .unwrap();
        Ok(serde_json::from_slice(&reply.plaintext).unwrap())
    }

    /// The next UI event on the subscription stream (heartbeats skipped), decrypted with the subscription key.
    async fn next_event(&mut self, keys: &Keys) -> Value {
        loop {
            let envelope = tokio::time::timeout(Duration::from_secs(5), self.event_rx.recv())
                .await
                .expect("a ui_surface event")
                .expect("the relay channel is open");
            let RelayEnvelope::DaemonEvent {
                encrypted_event, ..
            } = envelope
            else {
                continue;
            };
            let decrypted =
                relay_crypto::decrypt_payload_for_private_key(&keys.subscription, &encrypted_event)
                    .unwrap();
            let plaintext =
                crate::transport::terminal_output_wire::open(&decrypted.plaintext).unwrap();
            let event: Value = serde_json::from_slice(&plaintext).unwrap();
            if event["event"] != "heartbeat" {
                return event;
            }
        }
    }
}

/// Every open client, whoever's.
fn all_clients(surfaces: &UiSurfaces) -> Value {
    surfaces.clients(&crate::runtime::ui_surface::UiAudience {
        origin: None,
        person: &|_: &str| true,
    })
}

fn register(subscription: &str) -> Value {
    let registrations: Vec<_> = catalogue()
        .iter()
        .filter(|action| action.name == "app.open")
        .cloned()
        .collect();
    json!({"RegisterUiSurface": {
        "subscription_request_id": subscription, "name": "Mac · Chrome", "kind": "desktop",
        "registrations": registrations, "state": {"focused_at_ms": 1}
    }})
}

fn agent() -> crate::local::UiActionAgent {
    crate::local::UiActionAgent {
        id: "agent-1".into(),
        name: "Builder".into(),
        colour: crate::session::EnvironmentActorColor::Blue,
    }
}

/// An agent's call on `surface`, run apart so the test can play the screen.
fn spawn_call(
    surfaces: UiSurfaces,
    surface: String,
) -> JoinHandle<Result<Value, crate::runtime::ui_surface::UiSurfaceError>> {
    tokio::spawn(async move {
        surfaces
            .call(
                &surface,
                agent(),
                "app.open",
                json!({"app": "files"}),
                CALL_DEADLINE,
                std::future::pending(),
            )
            .await
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_relay_ui_surface_serves_its_owner_only() {
    let mut rig = rig();
    let alice = Keys::new();
    let bob = Keys::new();
    rig.subscribe("sub-a", person("alice"), &alice)
        .await
        .unwrap();
    assert_eq!(
        rig.subscribe("sub-a", person("bob"), &bob)
            .await
            .unwrap_err(),
        "ui_surface_not_yours",
        "another client cannot take over the subscription id"
    );
    assert_eq!(
        rig.request(person("bob"), &bob, register("sub-a"))
            .await
            .unwrap_err(),
        "ui_surface_not_yours"
    );
    let registered = rig
        .request(person("alice"), &alice, register("sub-a"))
        .await
        .unwrap();
    let surface = registered["UiSurfaceRegistered"]["surface_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let machine = KernelCaller::from_relay_identity(identity("worker", RelaySubjectKind::Machine));
    let refused = super::answer(
        &rig.router,
        &machine,
        &serde_json::from_value(register("sub-a")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        refused.unwrap_err().code,
        "invalid_ui_surface",
        "only a person's client registers"
    );

    let call = spawn_call(rig.surfaces(), surface.clone());
    let pushed = rig.next_event(&alice).await;
    assert_eq!(pushed["event"], "ui_action_requested");
    assert_eq!(pushed["surface_id"], surface.as_str());
    assert_eq!(pushed["agent"]["colour"], "blue");
    let call_id = pushed["call_id"].as_str().unwrap().to_owned();

    for foreign in [
        json!({"AnswerUiAction": {"call_id": call_id, "ok": true, "value": "forged"}}),
        json!({"UpdateUiState": {"surface_id": surface, "revision": 5, "state": {}}}),
        json!({"UnregisterUiSurface": {"surface_id": surface}}),
    ] {
        assert_eq!(
            rig.request(person("bob"), &bob, foreign.clone())
                .await
                .unwrap_err(),
            "ui_surface_not_yours",
            "{foreign}"
        );
    }
    let updated = rig
        .request(person("alice"), &alice, json!({"UpdateUiState": {"surface_id": surface, "revision": 1, "state": {"focused_at_ms": 2}}}))
        .await
        .unwrap();
    assert_eq!(updated, json!({"UiStateUpdated": {"revision": 1}}));
    let answered = rig
        .request(person("alice"), &alice, json!({"AnswerUiAction": {"call_id": call_id, "ok": true, "value": {"opened": "files"}}}))
        .await
        .unwrap();
    assert_eq!(answered, json!({"UiActionAnswered": {"call_id": call_id}}));
    assert_eq!(call.await.unwrap().unwrap(), json!({"opened": "files"}));
    let gone = rig
        .request(
            person("alice"),
            &alice,
            json!({"UnregisterUiSurface": {"surface_id": surface}}),
        )
        .await
        .unwrap();
    assert_eq!(
        gone,
        json!({"UiSurfaceUnregistered": {"surface_id": surface}})
    );
    assert_eq!(all_clients(&rig.surfaces()), json!([]));
    rig.router.runtime_state().shutdown_cleanup().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unsubscribe_and_a_lost_connection_end_the_surface_and_its_call() {
    let mut rig = rig();
    let alice = Keys::new();
    rig.subscribe("sub-a", person("alice"), &alice)
        .await
        .unwrap();
    let registered = rig
        .request(person("alice"), &alice, register("sub-a"))
        .await
        .unwrap();
    let surface = registered["UiSurfaceRegistered"]["surface_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let call = spawn_call(rig.surfaces(), surface);
    rig.next_event(&alice).await;
    handle_relay_unsubscribe(
        &rig.router,
        &rig.outgoing_tx,
        &rig.tasks,
        "req-unsub".into(),
        "sub-a".into(),
        alice.subscription_public(),
    )
    .await
    .unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(5), call)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ended.unwrap_err().code, "UI_CLIENT_GONE");
    assert_eq!(
        all_clients(&rig.surfaces()),
        json!([]),
        "no dead surface is left to pick"
    );

    rig.subscribe("sub-b", person("alice"), &alice)
        .await
        .unwrap();
    let registered = rig
        .request(person("alice"), &alice, register("sub-b"))
        .await
        .unwrap();
    let surface = registered["UiSurfaceRegistered"]["surface_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let call = spawn_call(rig.surfaces(), surface);
    rig.next_event(&alice).await;
    // The relay connection drops: every subscription task of it ends.
    super::super::subscriptions::abort_subscription_tasks(&rig.router, &rig.tasks).await;
    let ended = tokio::time::timeout(Duration::from_secs(5), call)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ended.unwrap_err().code, "UI_CLIENT_GONE");
    assert_eq!(all_clients(&rig.surfaces()), json!([]));
    rig.router.runtime_state().shutdown_cleanup().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_direct_socket_refuses_ui_surfaces() {
    let rig = rig();
    let (client_io, server_io) = tokio::io::duplex(1 << 20);
    let server = {
        let router = Arc::clone(&rig.router);
        tokio::spawn(async move {
            let socket = tokio_tungstenite::accept_async(server_io).await.unwrap();
            crate::runtime_transport::serve_admitted_test_socket(router, socket).await
        })
    };
    let (mut socket, _) = tokio_tungstenite::client_async("ws://localhost/", client_io)
        .await
        .unwrap();
    let mut frames = vec![json!({
        "type": "subscribe", "request_id": "ui-sub", "session_id": SENTINEL, "attachment_id": SENTINEL, "subscription_scope": SCOPE,
    })];
    for (index, request) in [
        register("ui-sub"),
        json!({"UpdateUiState": {"surface_id": "uis-1", "revision": 1, "state": {}}}),
        json!({"AnswerUiAction": {"call_id": "uic-1", "ok": true}}),
        json!({"UnregisterUiSurface": {"surface_id": "uis-1"}}),
    ]
    .into_iter()
    .enumerate()
    {
        frames.push(
            json!({"type": "request", "request_id": format!("ui-req-{index}"), "request": request}),
        );
    }
    for frame in &frames {
        socket
            .send(Message::Text(frame.to_string().into()))
            .await
            .unwrap();
    }
    let mut refused = BTreeMap::new();
    while refused.len() < frames.len() {
        let message = tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .expect("a reply to every frame")
            .unwrap()
            .unwrap();
        let Message::Text(text) = message else {
            continue;
        };
        let reply: Value = serde_json::from_str(&text).unwrap();
        if let Some(id) = reply["request_id"].as_str() {
            refused.insert(id.to_owned(), text.contains("ui_surface_relay_only"));
        }
    }
    assert!(refused.values().all(|refused| *refused), "{refused:?}");
    server.abort();
    rig.router.runtime_state().shutdown_cleanup().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejected_register_decode_reports_outdated_open_screen() {
    let mut rig = rig();
    let keys = Keys::new();
    let caller = person("alice");
    rig.subscribe("sub-old-decode", caller.clone(), &keys)
        .await
        .unwrap();

    let audience = crate::runtime::ui_surface::UiAudience {
        origin: Some(&crate::runtime::ui_surface::UiClient {
            id: "client-alice".into(),
            person: "alice".into(),
        }),
        person: &|person: &str| person == "alice",
    };
    // A rejected field tells us why decoding failed, but not which side is older.
    let mut request = register("sub-old-decode");
    request["RegisterUiSurface"]["registrations"][0]["effect"] = json!("navigate");
    for page in [None, Some(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION - 1)] {
        if let Some(number) = page {
            request["RegisterUiSurface"]["state"]["page_protocol"] = json!(number);
        }
        let code = rig
            .request(caller.clone(), &keys, request.clone())
            .await
            .expect_err("outdated RegisterUiSurface must fail");
        assert_eq!(code, "invalid_request");

        let refusal = rig
            .surfaces()
            .resolve(&crate::runtime::ui_surface::UiTarget::default(), &audience)
            .unwrap_err();
        assert_eq!(refusal.code, "UI_CLIENT_OUTDATED", "{}", refusal.message);
        let listed = rig.surfaces().clients(&audience);
        assert!(
            listed[0]["mismatch"]
                .as_str()
                .is_some_and(|s| s.contains("effect")),
            "{listed}"
        );
        let message = refusal.message.to_ascii_lowercase();
        if page.is_some() {
            assert!(message.contains("older web version"), "{message}");
            assert!(message.contains("reload the page"), "{message}");
            assert_eq!(listed[0]["action_required"], json!("reload_page"));
        } else {
            assert!(message.contains("different versions"), "{message}");
            assert!(!message.contains("older"), "{message}");
            assert!(!message.contains("reload"), "{message}");
            assert!(!message.contains("update this machine"), "{message}");
            assert_eq!(listed[0].get("action_required"), Some(&Value::Null));
        }
    }

    rig.router.runtime_state().shutdown_cleanup().await.unwrap();
}
