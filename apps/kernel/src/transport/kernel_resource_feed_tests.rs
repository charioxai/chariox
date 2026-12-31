// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
use chariox_kernel_state::runtime::state::DaemonAppStateExt as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::{mpsc, Mutex};

use super::*;
use crate::local::{KernelResourceWatch, UpsertCredentialRequest};
use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};

/// A kernel with its own CHARIOX_HOME, so credentials land in a scratch directory.
struct Kernel {
    router: Arc<CommandRouter>,
    root: PathBuf,
    previous_home: Option<std::ffi::OsString>,
    _environment: crate::env_lock::EnvGuard,
}

impl Kernel {
    fn new() -> Self {
        Self::with(|_, _| {})
    }

    /// A kernel whose app `prepare` changed before its router was made; it is handed the
    /// kernel's scratch directory.
    fn with(prepare: impl FnOnce(&mut crate::DaemonApp, &std::path::Path)) -> Self {
        Self::with_config(|_| crate::DaemonConfig::for_tests(), prepare)
    }

    fn with_config(
        make_config: impl FnOnce(&std::path::Path) -> crate::DaemonConfig,
        prepare: impl FnOnce(&mut crate::DaemonApp, &std::path::Path),
    ) -> Self {
        let environment = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-resource-feed-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let previous_home = std::env::var_os("CHARIOX_HOME");
        std::env::set_var("CHARIOX_HOME", root.join("home"));
        let config = make_config(&root);
        let mut app = crate::DaemonApp::bootstrap(config).unwrap();
        prepare(&mut app, &root);
        let router = Arc::new(CommandRouter::with_interactive_capacity(
            Arc::new(Mutex::new(app)),
            8,
        ));
        Self {
            router,
            root,
            previous_home,
            _environment: environment,
        }
    }

    fn feed(
        &self,
    ) -> (
        KernelResourceWatchSender,
        mpsc::UnboundedReceiver<KernelEvent>,
    ) {
        let (inbox, updates) = watch_inbox();
        let (events_tx, events) = mpsc::unbounded_channel();
        tokio::spawn(run_kernel_resource_feed(
            Arc::clone(&self.router),
            KernelCommandSource::RelayClient,
            updates,
            Duration::from_secs(60),
            move |event| {
                let sent = events_tx.send(event).is_ok();
                async move { sent }
            },
        ));
        (inbox, events)
    }

    async fn upsert_credential(&self, id: &str) {
        let request = LocalDaemonRequest::UpsertCredential(UpsertCredentialRequest {
            credential: crate::config::UserCredentialConfig {
                id: id.into(),
                description: None,
                source: crate::config::UserCredentialSourceConfig::Vault { key: id.into() },
                allowed_hosts: vec!["fixture.test".into()],
                allowed_uses: vec![crate::config::UserCredentialUse::Browser],
                injection: crate::config::UserCredentialInjectionConfig::Browser,
                metadata: None,
            },
        });
        // The owner changes the Vault from a terminal of their own.
        let terminal = self
            .router
            .local_terminal_caller(KernelCommandSource::LocalCli, "owner-terminal")
            .await;
        let command = KernelCommand::from_local_request_with_caller(
            format!("upsert-{id}"),
            KernelCommandSource::LocalCli,
            terminal,
            None,
            None,
            &request,
        );
        self.router.dispatch(command, request).await.unwrap();
    }
}

impl Drop for Kernel {
    fn drop(&mut self) {
        match &self.previous_home {
            Some(previous) => std::env::set_var("CHARIOX_HOME", previous),
            None => std::env::remove_var("CHARIOX_HOME"),
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// A web client of `user_id`, signed in through the relay.
fn relay_client(user_id: &str) -> KernelCaller {
    KernelCaller::for_relay_request(Some(chariox_relay::protocol::RelayCallerIdentity {
        realm_id: "test".into(),
        subject: format!("client-{user_id}"),
        subject_kind: chariox_relay::auth::RelaySubjectKind::Client,
        expires_at_ms: u64::MAX,
        token_id: None,
        user_id: Some(user_id.into()),
        public_key_thumbprint: None,
    }))
}

fn owner() -> KernelCaller {
    relay_client(crate::session::DEFAULT_LOCAL_USER_ID)
}

fn collaborator() -> KernelCaller {
    relay_client("member")
}

fn watch(resource: &str, known_revision: Option<&str>) -> KernelResourceWatch {
    KernelResourceWatch {
        resource: resource.into(),
        params: json!({}),
        known_revision: known_revision.map(str::to_owned),
    }
}

async fn next_change(events: &mut mpsc::UnboundedReceiver<KernelEvent>) -> (String, Value) {
    next_change_within(events, Duration::from_secs(10)).await
}

async fn next_change_within(
    events: &mut mpsc::UnboundedReceiver<KernelEvent>,
    time: Duration,
) -> (String, Value) {
    loop {
        let event = tokio::time::timeout(time, events.recv())
            .await
            .expect("a kernel_resource_changed event in time")
            .expect("the feed is running");
        if let KernelEvent::KernelResourceChanged { revision, body, .. } = event {
            return (revision, serde_json::to_value(body).unwrap());
        }
    }
}

fn credential_ids(body: &Value) -> Vec<String> {
    body["snapshot"]["data"]["credentials"]
        .as_array()
        .expect("a snapshot of the credential list")
        .iter()
        .map(|credential| credential["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn a_watched_resource_is_answered_then_pushed_on_change() {
    let kernel = Kernel::new();
    let (inbox, mut events) = kernel.feed();
    let refused = submit_watch_set(&inbox, vec![watch("vault_entries", None)], owner())
        .await
        .unwrap();
    assert!(refused.is_empty(), "{refused:?}");
    let (first, body) = next_change(&mut events).await;
    assert!(credential_ids(&body).is_empty());

    kernel.upsert_credential("login").await;
    let (second, body) = next_change(&mut events).await;
    assert_ne!(first, second, "a change carries a new revision");
    assert_eq!(credential_ids(&body), ["login"]);
}

#[tokio::test]
async fn messages_failed_send_pushes_a_new_revision_to_another_client() {
    use crate::messages::sms_backend::MockSmsBackend;

    let kernel = Kernel::new();
    let backend = Arc::new(MockSmsBackend::capable("mock-modem"));
    kernel
        .router
        .runtime_state()
        .set_messages_backend(backend.clone());
    let (inbox, mut events) = kernel.feed();
    let refused = submit_watch_set(&inbox, vec![watch("messages", None)], owner())
        .await
        .unwrap();
    assert!(refused.is_empty());
    let (first, body) = next_change(&mut events).await;
    let revision = |body: &Value| {
        body["snapshot"]["data"]["result"]["status"]["threads_revision"]
            .as_u64()
            .unwrap()
    };
    let before = revision(&body);

    backend.fail_next_send("network unavailable");
    let request = LocalDaemonRequest::Messages(MessagesRequest {
        command: MessagesCommand::Send {
            to: "+15550000101".into(),
            body: "Test delivery".into(),
        },
    });
    let terminal = kernel
        .router
        .local_terminal_caller(KernelCommandSource::LocalCli, "sending-terminal")
        .await;
    let command = KernelCommand::from_local_request_with_caller(
        "failed-sms",
        KernelCommandSource::LocalCli,
        terminal,
        None,
        None,
        &request,
    );
    let error = kernel.router.dispatch(command, request).await.unwrap_err();
    assert!(
        matches!(error, DaemonError::RelayTransport { code, .. } if code == "messages_send_failed")
    );

    let (second, body) = tokio::time::timeout(Duration::from_secs(3), next_change(&mut events))
        .await
        .expect("a failed delivery must wake the other Messages client");
    assert_ne!(first, second);
    assert_eq!(revision(&body), before + 1);
    assert!(!body.to_string().contains("Test delivery"));
}

#[tokio::test]
async fn the_revision_a_client_holds_is_answered_unchanged() {
    let kernel = Kernel::new();
    kernel.upsert_credential("login").await;
    let (inbox, mut events) = kernel.feed();
    submit_watch_set(&inbox, vec![watch("vault_entries", None)], owner())
        .await
        .unwrap();
    let (revision, _) = next_change(&mut events).await;

    // A reload: a new subscription, holding that revision.
    let (inbox, mut events) = kernel.feed();
    submit_watch_set(
        &inbox,
        vec![watch("vault_entries", Some(&revision))],
        owner(),
    )
    .await
    .unwrap();
    let (answered, body) = next_change(&mut events).await;
    assert_eq!(answered, revision);
    assert_eq!(body, json!({ "unchanged": {} }));

    // A copy the kernel no longer has gets the snapshot.
    let (inbox, mut events) = kernel.feed();
    submit_watch_set(&inbox, vec![watch("vault_entries", Some("stale"))], owner())
        .await
        .unwrap();
    let (_, body) = next_change(&mut events).await;
    assert_eq!(credential_ids(&body), ["login"]);
}

#[tokio::test]
async fn a_watch_set_keeps_answered_keys_and_answers_new_ones() {
    let kernel = Kernel::new();
    let (inbox, mut events) = kernel.feed();
    submit_watch_set(&inbox, vec![watch("vault_entries", None)], owner())
        .await
        .unwrap();
    let (revision, _) = next_change(&mut events).await;
    submit_watch_set(
        &inbox,
        vec![
            watch("vault_entries", Some(&revision)),
            watch("vault_status", None),
        ],
        owner(),
    )
    .await
    .unwrap();
    let (resource, body) = loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .unwrap()
            .unwrap();
        if let KernelEvent::KernelResourceChanged { resource, body, .. } = event {
            break (resource, body);
        }
    };
    assert_eq!(resource, "vault_status");
    let body = serde_json::to_value(body).unwrap();
    assert_eq!(body["snapshot"]["data"]["status"]["unlocked"], json!(false));
    // Heartbeats keep arriving; no resource is answered again.
    let answered_again = tokio::time::timeout(Duration::from_millis(300), async {
        while let Some(event) = events.recv().await {
            if let KernelEvent::KernelResourceChanged { resource, .. } = event {
                return resource;
            }
        }
        std::future::pending().await
    })
    .await;
    assert!(
        answered_again.is_err(),
        "the kept vault_entries watch is not answered again: {answered_again:?}"
    );
}

#[tokio::test]
async fn refused_watches_are_listed_and_never_answered_empty() {
    let kernel = Kernel::new();
    let (inbox, mut events) = kernel.feed();
    let refused = submit_watch_set(
        &inbox,
        vec![
            watch("room_list_v9", None),
            KernelResourceWatch {
                resource: "vault_entries".into(),
                params: json!({ "session_id": "room" }),
                known_revision: None,
            },
        ],
        owner(),
    )
    .await
    .unwrap();
    let codes = refused
        .iter()
        .map(|refusal| (refusal.resource.as_str(), refusal.code.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(
        codes,
        [
            ("room_list_v9", "unknown_resource"),
            ("vault_entries", "invalid_params")
        ]
    );

    // A Room collaborator is refused the owner's Vault, as ListCredentials refuses it.
    let refused = submit_watch_set(
        &inbox,
        vec![watch("vault_entries", None), watch("vault_status", None)],
        collaborator(),
    )
    .await
    .unwrap();
    assert_eq!(refused.len(), 2, "{refused:?}");
    assert!(
        tokio::time::timeout(Duration::from_millis(300), async {
            loop {
                if let Some(KernelEvent::KernelResourceChanged { .. }) = events.recv().await {
                    return;
                }
            }
        })
        .await
        .is_err(),
        "a refused watch gets no snapshot"
    );
}

// A Room collaborator owns no Apps on this kernel (Apps are per user and the owner's cannot be opened by
// anyone else): the Desktop's App list is answered empty, not refused, so no client treats it as a failure.
#[tokio::test]
async fn a_collaborators_app_list_is_answered_empty_and_the_owners_is_not_changed() {
    let kernel = Kernel::new();
    let (inbox, mut events) = kernel.feed();
    let refused = submit_watch_set(
        &inbox,
        vec![watch("app_installations", None)],
        collaborator(),
    )
    .await
    .unwrap();
    assert!(
        refused.is_empty(),
        "the collaborator's watch was refused: {refused:?}"
    );
    let (_, body) = next_change(&mut events).await;
    assert_eq!(body["snapshot"]["data"], json!({ "installations": [] }));

    let (owner_inbox, mut owner_events) = kernel.feed();
    let refused = submit_watch_set(
        &owner_inbox,
        vec![watch("app_installations", None)],
        owner(),
    )
    .await
    .unwrap();
    assert!(refused.is_empty(), "{refused:?}");
    let (_, body) = next_change(&mut owner_events).await;
    assert_eq!(
        body["snapshot"]["data"],
        json!({ "installations": [], "builtin_apps_missing": null }),
        "the owner reads the kernel's own list"
    );
}

impl Kernel {
    /// The owner's web client brings one person document entry.
    async fn sync_person_doc(&self, ms: u64) {
        let request = LocalDaemonRequest::SyncPersonDoc(crate::local::SyncPersonDocRequest {
            after: 0,
            entries: vec![json!({
                "by": "you", "op": "set", "path": "appearance.active",
                "stamp": {"ms": ms, "n": 0, "r": "00000000000000aa"}, "value": "dusk"
            })],
        });
        let command = KernelCommand::from_local_request_with_caller(
            format!("person-doc-{ms}"),
            KernelCommandSource::RelayClient,
            owner(),
            None,
            None,
            &request,
        );
        self.router.dispatch(command, request).await.unwrap();
    }
}

#[tokio::test]
async fn the_person_contacts_resource_moves_with_a_contact_and_says_nothing_of_it() {
    let kernel = Kernel::new();
    let (inbox, mut events) = kernel.feed();
    let refused = submit_watch_set(&inbox, vec![watch("person_contacts", None)], owner())
        .await
        .unwrap();
    assert!(refused.is_empty(), "{refused:?}");
    let (_, body) = next_change(&mut events).await;
    assert_eq!(
        body["snapshot"]["data"],
        json!({ "sequence": 0, "photos": 0, "book": { "state": "not_taken_over" } })
    );

    let details = crate::local::ContactDetails {
        name: "Anna".into(),
        ..Default::default()
    };
    kernel
        .router
        .runtime_state()
        .change_person_contacts(|_| {
            Ok(vec![
                crate::durable_state::person_contacts::ContactChange::Create {
                    id: "a".into(),
                    details: details.into(),
                },
            ])
        })
        .unwrap();
    let (_, body) = next_change(&mut events).await;
    assert_eq!(
        body["snapshot"]["data"],
        json!({ "sequence": 1, "photos": 0, "book": { "state": "not_taken_over" } })
    );

    let (inbox, _events) = kernel.feed();
    let refused = submit_watch_set(&inbox, vec![watch("person_contacts", None)], collaborator())
        .await
        .unwrap();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0].code, "not_owner");
}

#[tokio::test]
async fn the_person_doc_resource_is_the_kernel_sequence_and_moves_only_with_a_new_entry() {
    let kernel = Kernel::new();
    let (inbox, mut events) = kernel.feed();
    let refused = submit_watch_set(&inbox, vec![watch("person_doc", None)], owner())
        .await
        .unwrap();
    assert!(refused.is_empty(), "{refused:?}");
    let (first, body) = next_change(&mut events).await;
    assert_eq!(
        body["snapshot"]["data"],
        json!({ "sequence": 0, "preview": null })
    );

    kernel.sync_person_doc(1).await;
    let (second, body) = next_change(&mut events).await;
    assert_ne!(second, first);
    assert_eq!(
        body["snapshot"]["data"],
        json!({ "sequence": 1, "preview": null })
    );

    // The same entry again changes nothing: no event.
    kernel.sync_person_doc(1).await;
    let moved = tokio::time::timeout(Duration::from_millis(300), next_change(&mut events)).await;
    assert!(moved.is_err(), "a duplicate moved the revision: {moved:?}");

    kernel.sync_person_doc(2).await;
    let (_, body) = next_change(&mut events).await;
    assert_eq!(body["snapshot"]["data"]["sequence"], 2);

    let (inbox, _events) = kernel.feed();
    let refused = submit_watch_set(&inbox, vec![watch("person_doc", None)], collaborator())
        .await
        .unwrap();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0].code, "not_owner");
}

#[tokio::test]
async fn the_calls_resource_moves_with_the_modem_and_every_call_change() {
    use crate::calls::watcher::ModemSignal;
    let kernel = Kernel::new();
    let (inbox, mut events) = kernel.feed();
    let refused = submit_watch_set(&inbox, vec![watch("calls", None)], owner())
        .await
        .unwrap();
    assert!(refused.is_empty(), "{refused:?}");
    let (_, body) = next_change(&mut events).await;
    let status = &body["snapshot"]["data"]["result"]["status"];
    assert_eq!(status["modem"], json!({ "state": "no_modem" }));
    assert_eq!(status["open_calls"], json!([]));

    let runtime = kernel.router.runtime_state();
    runtime.reconcile_calls(ModemSignal::Modems).await;
    let (_, body) = next_change(&mut events).await;
    assert_eq!(
        body["snapshot"]["data"]["result"]["status"]["modem"]["state"],
        "watching"
    );

    let (modem, _) = runtime.calls().test_parts();
    modem.simulate_incoming_call("0", "+491701234567").unwrap();
    runtime.reconcile_calls(ModemSignal::Calls).await;
    let (_, body) = next_change(&mut events).await;
    let open = &body["snapshot"]["data"]["result"]["status"]["open_calls"];
    assert_eq!(open[0]["call"]["state"], json!({ "phase": "ringing_in" }));
    assert_eq!(open[0]["call"]["number"], "+491701234567");
    assert_eq!(open[0]["lines"], json!([]));

    let (inbox, _events) = kernel.feed();
    let refused = submit_watch_set(&inbox, vec![watch("calls", None)], collaborator())
        .await
        .unwrap();
    assert_eq!(
        refused.len(),
        1,
        "only the owner sees the phone: {refused:?}"
    );
}

#[tokio::test]
async fn calls_feed_streams_the_agent_and_caller_with_their_transcript_sequences() {
    use crate::calls::{agent_call::DISCLOSURE_INCOMING, watcher::ModemSignal, AgentBinding};
    use crate::local::CallActor;

    let kernel = Kernel::new();
    let runtime = kernel.router.runtime_state();
    runtime.reconcile_calls(ModemSignal::Modems).await;
    let calls = runtime.calls();
    let (modem, _) = calls.test_parts();
    modem.simulate_incoming_call("0", "+491701234567").unwrap();
    runtime.reconcile_calls(ModemSignal::Calls).await;
    let call_id = calls.open_calls()[0].call_id.clone();
    let (inbox, mut events) = kernel.feed();
    assert!(
        submit_watch_set(&inbox, vec![watch("calls", None)], owner())
            .await
            .unwrap()
            .is_empty()
    );
    next_change(&mut events).await;

    let (answered, conversation) = calls
        .answer_by_agent(
            &call_id,
            AgentBinding {
                owner_id: "owner-1".into(),
                live_voice: Default::default(),
                session_id: "room".into(),
                agent_id: "agent".into(),
                instruction: "Take a message".into(),
                opening: None,
                context: Default::default(),
                system_prompt_additions: None,
            },
            CallActor::Person {
                client: "web".into(),
            },
        )
        .await
        .unwrap();
    runtime.publish_calls(vec![answered]).await;

    async fn next_line(events: &mut mpsc::UnboundedReceiver<KernelEvent>) -> Value {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let event = serde_json::to_value(events.recv().await.unwrap()).unwrap();
                if event["event"] == "call_transcript" {
                    return event;
                }
            }
        })
        .await
        .expect("a live transcript line before the periodic refresh")
    }
    let greeting = next_line(&mut events).await;
    assert_eq!(greeting["call_id"], call_id);
    assert_eq!(greeting["line"]["speaker"], "agent");
    assert_eq!(greeting["line"]["text"], DISCLOSURE_INCOMING);
    assert_eq!(greeting["line"]["seq"], 1);

    // A snapshot change between utterances must neither replay the greeting nor renumber speech.
    conversation.note("Waiting for a message");
    conversation.caller_partial("This is");
    let draft = next_line(&mut events).await;
    assert_eq!(draft["line"]["seq"], 3);
    assert_eq!(draft["line"]["final"], false);
    assert_eq!(draft["line"]["text"], "This is");
    assert!(
        conversation.lines_after(2).is_empty(),
        "a partial must not reach history or the agent"
    );
    conversation.caller_partial("This is Anna");
    let update = next_line(&mut events).await;
    assert_eq!(update["line"]["seq"], 3);
    assert_eq!(update["line"]["text"], "This is Anna");
    conversation.note("Still listening");
    // A reconnect must not advance past the pending caller line to the later note.
    let read = |after_seq| {
        let request = LocalDaemonRequest::Call(crate::local::CallRequest {
            command: crate::local::CallCommand::Read {
                call_id: call_id.clone(),
                after_seq,
            },
        });
        let command = KernelCommand::from_local_request_with_caller(
            format!("read-transcript-{after_seq}"),
            KernelCommandSource::RelayClient,
            owner(),
            None,
            None,
            &request,
        );
        let router = kernel.router.clone();
        async move {
            let crate::local::LocalDaemonResponse::Call {
                result:
                    crate::local::CallResult::Call {
                        lines, next_seq, ..
                    },
            } = router.dispatch(command, request).await.unwrap()
            else {
                panic!("expected the transcript");
            };
            (lines, next_seq)
        }
    };
    let (page, cursor) = read(0).await;
    assert_eq!(cursor, 2, "a read skipped past the provisional caption");
    assert_eq!(page.len(), 2);
    calls
        .test_voice()
        .caller_says("This is Anna. Please call me back about Friday.");
    let reply = next_line(&mut events).await;
    assert_eq!(reply["call_id"], call_id);
    assert_eq!(reply["line"]["speaker"], "caller");
    assert_eq!(reply["line"]["seq"], 3);
    assert_eq!(reply["line"]["final"], true);
    assert_eq!(
        reply["line"]["text"],
        "This is Anna. Please call me back about Friday."
    );
    assert_eq!(reply["line"], json!(calls.lines(&call_id, 2)[0]));
    let (page, cursor) = read(cursor).await;
    assert_eq!(cursor, 4);
    assert_eq!(page.len(), 2);
    assert_eq!(reply["line"], json!(page[0]));
    assert_eq!(page[1].text, "Still listening");
    calls
        .agent_hang_up(&call_id, None, "A message from Anna")
        .await
        .unwrap();
}

#[tokio::test]
async fn calls_feed_clears_tentative_caller_caption_on_empty_transcript() {
    use crate::calls::{watcher::ModemSignal, AgentBinding};
    use crate::local::CallActor;

    let kernel = Kernel::new();
    let runtime = kernel.router.runtime_state();
    runtime.reconcile_calls(ModemSignal::Modems).await;
    let calls = runtime.calls();
    let (modem, _) = calls.test_parts();
    modem.simulate_incoming_call("0", "+491701234568").unwrap();
    runtime.reconcile_calls(ModemSignal::Calls).await;
    let call_id = calls.open_calls()[0].call_id.clone();
    let (inbox, mut events) = kernel.feed();
    assert!(
        submit_watch_set(&inbox, vec![watch("calls", None)], owner())
            .await
            .unwrap()
            .is_empty()
    );
    next_change(&mut events).await;

    let (answered, conversation) = calls
        .answer_by_agent(
            &call_id,
            AgentBinding {
                owner_id: "owner".into(),
                live_voice: Default::default(),
                session_id: "room".into(),
                agent_id: "agent".into(),
                instruction: "Take a message".into(),
                opening: None,
                context: Default::default(),
                system_prompt_additions: None,
            },
            CallActor::Person {
                client: "web".into(),
            },
        )
        .await
        .unwrap();
    runtime.publish_calls(vec![answered]).await;

    async fn next_line(events: &mut mpsc::UnboundedReceiver<KernelEvent>) -> Value {
        tokio::time::timeout(Duration::from_millis(1500), async {
            loop {
                let event = serde_json::to_value(events.recv().await.unwrap()).unwrap();
                if event["event"] == "call_transcript" {
                    return event;
                }
            }
        })
        .await
        .expect("expected a live call_transcript event")
    }

    let greeting = next_line(&mut events).await;
    assert_eq!(greeting["line"]["seq"], 1);

    conversation.caller_partial("Uh");
    let draft = next_line(&mut events).await;
    assert_eq!(draft["line"]["seq"], 2);
    assert_eq!(draft["line"]["final"], false);
    assert_eq!(draft["line"]["text"], "Uh");

    // EmptyTranscript clears the tentative caption; the feed must notify connected clients.
    conversation.clear_partial();
    let cleared = next_line(&mut events).await;
    assert_eq!(cleared["call_id"], call_id);
    assert_eq!(cleared["line"]["speaker"], "caller");
    assert_eq!(cleared["line"]["seq"], 2);
    assert_eq!(cleared["line"]["final"], true);
    assert_eq!(cleared["line"]["text"], "");

    // Next real caller utterance advances cleanly to seq 3 without replaying earlier lines.
    calls.test_voice().caller_says("Hello there");
    let next = next_line(&mut events).await;
    assert_eq!(next["line"]["speaker"], "caller");
    assert_eq!(next["line"]["seq"], 3);
    assert_eq!(next["line"]["final"], true);
    assert_eq!(next["line"]["text"], "Hello there");

    calls
        .agent_hang_up(&call_id, None, "Caller greeted")
        .await
        .unwrap();
}

#[tokio::test]
async fn the_call_audio_resource_streams_downlink_frames_and_detaches_on_disconnect() {
    use crate::calls::bridge::CallAudioUse;
    use crate::calls::watcher::ModemSignal;
    use crate::local::{CallActor, CallAudioOwner};
    use base64::Engine as _;

    let kernel = Kernel::new();
    let runtime = kernel.router.runtime_state();
    runtime.reconcile_calls(ModemSignal::Modems).await;
    let (modem, bridge) = runtime.calls().test_parts();
    let modem_call = modem.simulate_incoming_call("0", "+491709998877").unwrap();
    runtime.reconcile_calls(ModemSignal::Calls).await;
    let call_id = runtime.calls().open_calls()[0].call_id.clone();

    let answered = runtime
        .calls()
        .answer_for_remote(
            &call_id,
            CallActor::Person {
                client: "laptop-feed-test".to_string(),
            },
        )
        .await
        .unwrap();
    let stream_id = match answered.audio_owner {
        Some(CallAudioOwner::Remote { stream_id }) => stream_id,
        other => panic!("expected Remote audio owner, got {other:?}"),
    };

    let call_audio_watch = KernelResourceWatch {
        resource: "call_audio".to_string(),
        params: json!({ "call_id": call_id, "stream_id": stream_id }),
        known_revision: None,
    };

    // Collaborator cannot watch call_audio.
    let (collab_inbox, _collab_events) = kernel.feed();
    let refused = submit_watch_set(
        &collab_inbox,
        vec![call_audio_watch.clone()],
        collaborator(),
    )
    .await
    .unwrap();
    assert_eq!(refused.len(), 1, "collaborator must be refused");

    // Owner watches call_audio: gets ready snapshot, then live PCM frame pushed via bridge RX.
    let (inbox, mut events) = kernel.feed();
    let refused = submit_watch_set(&inbox, vec![call_audio_watch.clone()], owner())
        .await
        .unwrap();
    assert!(refused.is_empty(), "{refused:?}");

    let (_, ready_body) = next_change(&mut events).await;
    assert_eq!(ready_body["snapshot"]["data"]["kind"], "ready");
    assert_eq!(ready_body["snapshot"]["data"]["stream_id"], stream_id);

    let pcm = [0x11u8, 0x22u8].repeat(160);
    bridge.push_rx_audio(&modem_call.id, &pcm).unwrap();
    let (_, frame_body) = next_change(&mut events).await;
    assert_eq!(frame_body["snapshot"]["data"]["kind"], "frame");
    assert_eq!(frame_body["snapshot"]["data"]["sample_rate_hz"], 16_000);
    let b64 = frame_body["snapshot"]["data"]["pcm_base64"]
        .as_str()
        .unwrap();
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .unwrap();
    assert_eq!(decoded, pcm);

    // Replacing the watch set while keeping the same call_audio watch (e.g. adding "calls")
    // must preserve the live audio feed without detaching the remote session.
    let refused = submit_watch_set(
        &inbox,
        vec![
            call_audio_watch.clone(),
            KernelResourceWatch {
                resource: "calls".to_string(),
                params: json!({}),
                known_revision: None,
            },
        ],
        owner(),
    )
    .await
    .unwrap();
    assert!(refused.is_empty(), "{refused:?}");
    assert_eq!(
        bridge.audio_use(&modem_call.id),
        Some(CallAudioUse::KernelVoice),
        "retaining call_audio in a replacement watch set must not detach back to the handset"
    );
    let pcm2 = [0x33u8, 0x44u8].repeat(160);
    bridge.push_rx_audio(&modem_call.id, &pcm2).unwrap();
    let frame2_body = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let (_, body) = next_change(&mut events).await;
            if body["snapshot"]["data"]["kind"] == "frame" {
                return body;
            }
        }
    })
    .await
    .expect("PCM must keep streaming after replacement watch set keeps call_audio");
    let decoded2 = base64::engine::general_purpose::STANDARD
        .decode(
            frame2_body["snapshot"]["data"]["pcm_base64"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
    assert_eq!(decoded2, pcm2);

    // Dropping the feed (client disconnect) automatically hands audio back to the phone handset.
    drop(inbox);
    drop(events);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        if bridge.audio_use(&modem_call.id) == Some(CallAudioUse::Person) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for disconnect auto-detach to phone handset"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let after = runtime.calls().open_call(&call_id).unwrap();
    assert_eq!(after.audio_owner, Some(CallAudioOwner::Phone));
}

#[test]
fn an_unlocked_vault_is_read_again_when_its_lease_ends() {
    let ends_at_ms = crate::session::unix_epoch_ms() + 2_000;
    let unlocked = json!({ "status": { "unlocked": true, "expires_at_ms": ends_at_ms } });
    assert_eq!(lease_end(&unlocked), Some(ends_at_ms));
    let locked = json!({ "status": { "unlocked": false, "expires_at_ms": ends_at_ms } });
    assert_eq!(lease_end(&locked), None);
    assert_eq!(lease_end(&json!({ "credentials": [] })), None);
}

#[tokio::test]
async fn expired_lease_refreshes_only_the_expired_resource_and_never_spins() {
    let kernel = Kernel::new();
    let mut feed = Feed {
        router: Arc::clone(&kernel.router),
        source: KernelCommandSource::RelayClient,
        caller: None,
        same_computer: false,
        watched: BTreeMap::new(),
        following: BTreeMap::new(),
        reads: 0,
        transcript_sequences: None,
    };
    let now_ms = 1_797_588_000_000_u64;
    let expired_ms = now_ms - 5_000;
    let now_instant = Instant::now();
    feed.watched.insert(
        FeedResource::VaultStatus,
        Watched {
            resource: "vault_status".into(),
            params: json!({}),
            revision: "rev-vault".into(),
            lease_ends_at_ms: Some(expired_ms),
            lease_refreshed_at_ms: None,
            vault_unlocked: false,
            retry: false,
            waits: None,
            unanswered: false,
        },
    );
    feed.watched.insert(
        FeedResource::AppInstallations { session_id: None },
        Watched {
            resource: "app_installations".into(),
            params: json!({}),
            revision: "rev-apps".into(),
            lease_ends_at_ms: None,
            lease_refreshed_at_ms: None,
            vault_unlocked: false,
            retry: false,
            waits: None,
            unanswered: false,
        },
    );

    // Before expiry is handled, next_lease_end arms once.
    assert!(feed.next_lease_end_at(now_ms, now_instant).is_some());

    // Expiry selects ONLY the expired resource, never unrelated AppInstallations.
    let expired = feed.take_expired_lease_resources(now_ms);
    assert_eq!(expired, vec![FeedResource::VaultStatus]);

    // If the refreshed payload still reports the same expired lease timestamp,
    // the feed must NOT re-arm a 50 ms busy-loop.
    assert_eq!(feed.next_lease_end_at(now_ms, now_instant), None);
    assert!(feed.take_expired_lease_resources(now_ms).is_empty());

    // A periodic read coinciding with an expiry must deliver both. An
    // unsuccessful read remains eligible even without a new signal.
    let vault = feed.watched.get_mut(&FeedResource::VaultStatus).unwrap();
    assert!(!Feed::needs_poll(&FeedResource::VaultStatus, vault));
    vault.retry = true;
    assert!(Feed::needs_poll(&FeedResource::VaultStatus, vault));
    vault.retry = false;
    vault.lease_refreshed_at_ms = None;
    assert_eq!(
        feed.timed_resources(now_ms, true),
        vec![
            FeedResource::VaultStatus,
            FeedResource::AppInstallations { session_id: None }
        ]
    );
    let vault = feed.watched.get_mut(&FeedResource::VaultStatus).unwrap();
    vault.vault_unlocked = true;
    assert!(Feed::needs_poll(&FeedResource::VaultStatus, vault));

    // A genuinely new future lease timestamp resets the guard and arms cleanly.
    let future_ms = now_ms + 30_000;
    let watched = feed.watched.get_mut(&FeedResource::VaultStatus).unwrap();
    if watched.lease_ends_at_ms != Some(future_ms) {
        watched.lease_ends_at_ms = Some(future_ms);
        watched.lease_refreshed_at_ms = None;
    }
    let next = feed.next_lease_end_at(now_ms, now_instant).unwrap();
    assert_eq!(
        next,
        now_instant + Duration::from_millis(30_000) + LEASE_END_GRACE
    );
}

#[tokio::test]
async fn app_installations_feed_refresh_verifies_release_archive_once() {
    let kernel = Kernel::with(|app, _| {
        crate::durable_state::app_state::fixture_staged_inbox_installation(
            &app.durable_state_store(),
            crate::session::DEFAULT_LOCAL_USER_ID,
        );
    });
    let store = kernel.router.runtime_state().durable_state_store().clone();
    let (inbox, mut events) = kernel.feed();
    let caller = owner();
    let refused = submit_watch_set(
        &inbox,
        vec![watch("app_installations", None)],
        caller.clone(),
    )
    .await
    .unwrap();
    assert!(refused.is_empty(), "{refused:?}");
    let (_, body) = next_change(&mut events).await;
    assert_eq!(
        body["snapshot"]["data"]["installations"]
            .as_array()
            .map(Vec::len),
        Some(1),
        "owner must see the installed App in app_installations"
    );
    assert_eq!(store.active_release_verify_count(), 1);

    // Trigger repeated feed refreshes + direct ListAppInstallations calls:
    // the signed .cxapp archive must not be re-read or re-verified.
    for i in 0..5 {
        kernel.router.kernel_resource_changes().notify();
        tokio::time::sleep(Duration::from_millis(20)).await;
        let list = LocalDaemonRequest::ListAppInstallations(ListAppInstallationsRequest {
            session_id: None,
            after: None,
            limit: Some(50),
        });
        let resp = kernel
            .router
            .dispatch(
                KernelCommand::from_local_request_with_caller(
                    format!("list-apps-{i}"),
                    KernelCommandSource::RelayClient,
                    caller.clone(),
                    None,
                    None,
                    &list,
                ),
                list,
            )
            .await
            .unwrap();
        assert!(matches!(
            resp,
            crate::local::LocalDaemonResponse::AppInstallationsListed { .. }
        ));
    }
    assert_eq!(
        store.active_release_verify_count(),
        1,
        "repeated feed refreshes and ListAppInstallations calls must reuse the verified cache"
    );
}

#[tokio::test]
async fn app_installation_commits_signal_second_resource_feed_immediately() {
    use crate::durable_state::{
        app_publishers::AppPublisherMutation,
        apps::{AppRegistryMutation, AppRegistryOutcome},
    };
    use crate::runtime::{
        app_operation_budget::AppOperationBudget, app_worker::FirstInstallHealth,
    };
    use chariox_app_package::{verify_app, VerificationPolicy};
    use chariox_app_runtime::{
        app_catalog::AppCatalog,
        app_outbox::EventCatalog,
        installation::{CapabilityApproval, CapabilityDecision, VerifiedInstallCandidate},
        publisher_trust::TrustDecision,
    };

    let kernel = Kernel::new();
    let store = kernel.router.runtime_state().durable_state_store().clone();
    let owner_id = crate::session::DEFAULT_LOCAL_USER_ID;
    let caller = owner();

    // Two independent resource feeds (60 s poll interval, 10 s unsignalled interval).
    let (inbox1, mut events1) = kernel.feed();
    let (inbox2, mut events2) = kernel.feed();
    for inbox in [&inbox1, &inbox2] {
        let refused = submit_watch_set(
            inbox,
            vec![watch("app_installations", None)],
            caller.clone(),
        )
        .await
        .unwrap();
        assert!(refused.is_empty(), "{refused:?}");
    }
    let (_, init1) = next_change_within(&mut events1, Duration::from_secs(2)).await;
    let (_, init2) = next_change_within(&mut events2, Duration::from_secs(2)).await;
    assert_eq!(
        init1["snapshot"]["data"]["installations"]
            .as_array()
            .map(Vec::len),
        Some(0)
    );
    assert_eq!(
        init2["snapshot"]["data"]["installations"]
            .as_array()
            .map(Vec::len),
        Some(0)
    );

    // Reads must never self-notify kernel_resource_changes.
    let mut changes = kernel.router.kernel_resource_changes().subscribe();
    changes.borrow_and_update();
    let _ = store.list_app_installations(owner_id, None, 50).unwrap();
    assert!(
        !changes.has_changed().unwrap(),
        "list_app_installations read must never self-notify kernel_resource_changes"
    );

    // 1. Commit a first install through the real durable `commit_first_app_install` path
    //    (the background boundary of Store installs and auto-updates, which has no router.dispatch).
    let (bytes_v1, publisher) = crate::durable_state::app_state::fixture_inbox_package();
    store
        .mutate_app_publisher(
            owner_id,
            AppPublisherMutation::Enroll {
                publisher: publisher.clone(),
                expected_revision: 0,
                decision: TrustDecision {
                    decision_id: "feed-trust-1".into(),
                    authority_ref: "kernel-fixture".into(),
                },
                now_ms: 1,
            },
        )
        .unwrap();
    let trust = store
        .trusted_app_publisher(owner_id, &publisher.publisher_id, &publisher.key_id)
        .unwrap();
    let package_v1 = verify_app(
        &bytes_v1,
        &VerificationPolicy::new(
            crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
            vec![publisher.clone()],
        ),
    )
    .unwrap();
    let candidate = VerifiedInstallCandidate::from_verified(&package_v1, &trust).unwrap();
    let budget = || AppOperationBudget::from_supervisor(|| false);
    let op = store
        .begin_first_app_install(owner_id, "feed-first-install", candidate, budget())
        .unwrap();
    let installation_id = op.token.installation_id.clone();
    store
        .mutate_app_installation(
            owner_id,
            AppRegistryMutation::Decide {
                token: op.token.clone(),
                decision: CapabilityDecision::Approved {
                    approval: CapabilityApproval {
                        decision_id: "feed-approve-1".into(),
                        authority_ref: "kernel-fixture".into(),
                    },
                },
                now_ms: 2,
            },
        )
        .unwrap();
    let admission = Arc::new(
        store
            .claim_first_app_install(owner_id, "feed-first-install", "attempt-1", budget())
            .unwrap(),
    );
    let app_catalog =
        Arc::new(AppCatalog::compile(&package_v1, admission.binding(), admission.trust()).unwrap());
    let health = FirstInstallHealth::fixture(
        Arc::new(EventCatalog::compile(&package_v1, app_catalog).unwrap()),
        budget(),
    );
    store
        .commit_first_app_install(admission, health, budget())
        .unwrap();

    // Both feeds hear the commit immediately (< 2 s, never waiting for the 10 s unsignalled poll).
    let (_, after_install1) = next_change_within(&mut events1, Duration::from_secs(2)).await;
    let (_, after_install2) = next_change_within(&mut events2, Duration::from_secs(2)).await;
    for body in [&after_install1, &after_install2] {
        let installs = body["snapshot"]["data"]["installations"]
            .as_array()
            .unwrap();
        assert_eq!(installs.len(), 1);
        assert_eq!(installs[0]["installation_id"], installation_id);
        assert_eq!(installs[0]["generation"], "1");
    }

    // 2. Background update commit to v2.0.0 -> both feeds hear generation 2 immediately.
    let pkg_v2 = crate::durable_state::app_state::fixture_inbox_package_version("2.0.0", 0);
    crate::durable_state::app_state::fixture_update_installation(
        &store,
        owner_id,
        &installation_id,
        pkg_v2,
    );
    let (_, after_update1) = next_change_within(&mut events1, Duration::from_secs(2)).await;
    let (_, after_update2) = next_change_within(&mut events2, Duration::from_secs(2)).await;
    for body in [&after_update1, &after_update2] {
        let installs = body["snapshot"]["data"]["installations"]
            .as_array()
            .unwrap();
        assert_eq!(installs[0]["generation"], "2");
        assert_eq!(installs[0]["active_release"]["version"], "2.0.0");
    }

    // 3. Staged update rolled back via Abort -> notifies kernel_resource_changes immediately.
    let (bytes_v3, pub_v3) =
        crate::durable_state::app_state::fixture_inbox_package_version("3.0.0", 0);
    let pkg_v3 = verify_app(
        &bytes_v3,
        &VerificationPolicy::new(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION, vec![pub_v3]),
    )
    .unwrap();
    let cand_v3 = VerifiedInstallCandidate::from_verified(&pkg_v3, &trust).unwrap();
    let AppRegistryOutcome::Update(staged) = store
        .mutate_verified_app_installation(
            owner_id,
            crate::durable_state::app_installation_staging::AppVerifiedInstallationMutation::Stage {
                installation_id: installation_id.clone(),
                expected_generation: 2,
                candidate: cand_v3,
                now_ms: 20,
            },
        )
        .unwrap()
    else {
        panic!("expected staged update");
    };
    changes.borrow_and_update();
    store
        .mutate_app_installation(
            owner_id,
            AppRegistryMutation::Abort {
                token: staged.token,
                reason: "rollback_test".into(),
                now_ms: 21,
            },
        )
        .unwrap();
    assert!(
        changes.has_changed().unwrap(),
        "AppRegistryMutation::Abort (rollback) must signal kernel_resource_changes"
    );

    // 4. Uninstall -> both feeds hear the uninstalled state immediately.
    store
        .mutate_app_installation(
            owner_id,
            AppRegistryMutation::Uninstall {
                installation_id: installation_id.clone(),
                expected_generation: 2,
                now_ms: 22,
            },
        )
        .unwrap();
    let (_, after_uninstall1) = next_change_within(&mut events1, Duration::from_secs(2)).await;
    let (_, after_uninstall2) = next_change_within(&mut events2, Duration::from_secs(2)).await;
    for body in [&after_uninstall1, &after_uninstall2] {
        let installs = body["snapshot"]["data"]["installations"]
            .as_array()
            .unwrap();
        assert_eq!(installs[0]["installation_id"], installation_id);
        assert!(
            installs[0]["active_release"].is_null() && installs[0]["data_kept"] == true,
            "feed must reflect uninstalled state immediately: {}",
            installs[0]
        );
    }
}

#[test]
fn only_resource_changing_commands_signal_the_feed() {
    for changing in [
        "credential.upsert",
        "credential_vault.unlock",
        "credential_vault.lock",
        "provider_account.rename",
        "provider.logout",
        "app.uninstall",
    ] {
        assert!(may_change_resources(changing), "{changing}");
    }
    for unrelated in [
        "credential.list",
        "credential_list",
        "credential_vault.status",
        "credential_vault_status",
        "vault.item_get",
        "provider_account.list",
        "provider_account.profile_status",
        "machine_file.folder_sync_list",
        "machine_file.folder_sync_status",
        "kernel_browser",
        "prompt.submit",
        "app.user_view.call",
    ] {
        assert!(!may_change_resources(unrelated), "{unrelated}");
    }
}

#[tokio::test]
async fn resource_feed_read_never_self_notifies_kernel_resource_changes() {
    let kernel = Kernel::new();
    let mut changes = kernel.router.kernel_resource_changes().subscribe();
    changes.borrow_and_update();

    let request = LocalDaemonRequest::GetCredentialVaultStatus(GetCredentialVaultStatusRequest);
    let mut command = KernelCommand::from_local_request_with_caller(
        "kernel-resources-self-notify-guard",
        KernelCommandSource::RelayClient,
        owner(),
        None,
        None,
        &request,
    );
    // Simulate a future FeedResource read whose command_type accidentally
    // matches `CHANGING_COMMANDS` (e.g. an underscore read suffix): feed reads
    // must never self-notify `kernel_resource_changes`.
    command.command_type = "credential_vault.synthetic_read".into();
    assert!(may_change_resources(&command.command_type));

    kernel
        .router
        .dispatch_resource_feed_read(command.clone(), request.clone())
        .await
        .expect("resource feed read should succeed");
    assert!(
        !changes.has_changed().unwrap(),
        "Feed::dispatch reads must never self-notify kernel_resource_changes"
    );

    kernel
        .router
        .dispatch(command, request)
        .await
        .expect("ordinary dispatch should succeed");
    assert!(
        changes.has_changed().unwrap(),
        "ordinary changing commands must still notify kernel_resource_changes"
    );
}

#[tokio::test]
async fn person_doc_feed_reads_sequence_without_durable_write_transaction() {
    let kernel = Kernel::new();
    let (inbox, mut events) = kernel.feed();
    let refused = submit_watch_set(&inbox, vec![watch("person_doc", None)], owner())
        .await
        .unwrap();
    assert!(refused.is_empty());
    let (_, initial) = next_change(&mut events).await;
    assert_eq!(initial["snapshot"]["data"]["sequence"], 0);

    // A real SyncPersonDoc write advances the sequence via the durable writer.
    kernel.sync_person_doc(100).await;
    let (_, updated) = next_change(&mut events).await;
    assert!(
        updated["snapshot"]["data"]["sequence"]
            .as_u64()
            .unwrap_or(0)
            >= 1
    );

    // Repeated feed refreshes must read MAX(sequence) without invoking the
    // durable writer's BEGIN IMMEDIATE merge path.
    let before_merges = crate::durable_state::DurableKernelStateStore::person_doc_merge_tx_count();
    for _ in 0..5 {
        kernel.router.kernel_resource_changes().notify();
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(
        crate::durable_state::DurableKernelStateStore::person_doc_merge_tx_count(),
        before_merges,
        "FeedResource::PersonDoc refreshes must not enqueue BEGIN IMMEDIATE merge transactions"
    );
}

#[test]
fn an_account_check_alone_does_not_change_the_accounts_revision() {
    let checked_at = |at: u64| {
        let mut accounts = serde_json::json!({ "profiles": [{ "provider": "codex", "profile_id": "work", "auth_state": "authenticated", "last_validated_at_ms": at }] });
        without_validation_times(&mut accounts);
        accounts
    };
    assert_eq!(revision_of(&checked_at(1)), revision_of(&checked_at(2)));
    assert!(checked_at(1)["profiles"][0]
        .get("last_validated_at_ms")
        .is_none());
    let mut signed_out = checked_at(1);
    signed_out["profiles"][0]["auth_state"] = "not_configured".into();
    assert_ne!(
        revision_of(&checked_at(1)),
        revision_of(&signed_out),
        "what a client draws still changes the revision"
    );
}

#[tokio::test]
async fn file_changes_are_native_bounded_and_resync_after_resubscription() {
    let kernel = Kernel::new();
    let dir = kernel.root.join("visible");
    std::fs::create_dir(&dir).unwrap();
    let params = json!({"paths":[dir.display().to_string()]});
    let interest = KernelResourceWatch {
        resource: "file_changes".into(),
        params: params.clone(),
        known_revision: None,
    };
    let (inbox, mut events) = kernel.feed();
    assert!(submit_watch_set(&inbox, vec![interest.clone()], owner())
        .await
        .unwrap()
        .is_empty());
    let (first, _) = next_change(&mut events).await;
    for i in 0..20 {
        std::fs::write(dir.join(format!("{i}.txt")), "native").unwrap();
    }
    let (second, _) = tokio::time::timeout(Duration::from_millis(250), next_change(&mut events))
        .await
        .unwrap();
    assert_ne!(first, second);
    // A complete interest replacement registers first, then sends a baseline even
    // when the client remembers the old epoch: reconnect cannot miss a gap.
    let interest = KernelResourceWatch {
        known_revision: Some(second.clone()),
        ..interest
    };
    assert!(submit_watch_set(&inbox, vec![interest], owner())
        .await
        .unwrap()
        .is_empty());
    let (resumed, _) = next_change(&mut events).await;
    assert_ne!(second, resumed);
    assert!(submit_watch_set(&inbox, vec![], owner())
        .await
        .unwrap()
        .is_empty());
    while events.try_recv().is_ok() {}
    std::fs::write(dir.join("closed"), "no subscriber").unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(80), next_change(&mut events))
            .await
            .is_err()
    );
    let too_many = KernelResourceWatch {
        resource: "file_changes".into(),
        params: json!({"paths": vec![dir.display().to_string(); 65]}),
        known_revision: None,
    };
    assert_eq!(
        submit_watch_set(&inbox, vec![too_many], owner())
            .await
            .unwrap()
            .len(),
        1
    );
    let denied = KernelResourceWatch {
        resource: "file_changes".into(),
        params,
        known_revision: None,
    };
    assert_eq!(
        submit_watch_set(&inbox, vec![denied], collaborator())
            .await
            .unwrap()
            .len(),
        1
    );
    drop(inbox);
    drop(events);
    kernel
        .router
        .runtime_state()
        .shutdown_cleanup()
        .await
        .unwrap();
}

impl Kernel {
    fn enrolled(owner_user_id: &str) -> Self {
        let environment = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-resource-feed-owner-view-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let previous_home = std::env::var_os("CHARIOX_HOME");
        std::env::set_var("CHARIOX_HOME", root.join("home"));
        let mut config = crate::DaemonConfig::for_tests();
        config.relay_url = None;
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            realm_id: "test".into(),
            user_id: owner_user_id.into(),
            relay_url: "wss://relay.example.test".into(),
            ..Default::default()
        });
        let app = crate::DaemonApp::bootstrap(config).unwrap();
        let router = Arc::new(CommandRouter::with_interactive_capacity(
            Arc::new(Mutex::new(app)),
            8,
        ));
        Self {
            router,
            root,
            previous_home,
            _environment: environment,
        }
    }

    async fn publish_owner_view(
        &self,
        caller: KernelCaller,
        generation: &str,
        tab_id: &str,
        room_label: &str,
    ) -> Result<crate::local::LocalDaemonResponse, DaemonError> {
        let request = LocalDaemonRequest::OwnerView(crate::local::OwnerViewRequest::Publish {
            generation: generation.into(),
            tab_id: tab_id.into(),
            rows: crate::local::OwnerViewRows {
                navigator: vec![room_label.into()],
                settings: vec![],
            },
            browser: None,
            snapshot: None,
        });
        let command = KernelCommand::from_local_request_with_caller(
            format!("publish-{tab_id}-{room_label}"),
            KernelCommandSource::RelayClient,
            caller,
            None,
            None,
            &request,
        );
        self.router.dispatch(command, request).await
    }
}

#[tokio::test]
async fn owner_view_feed_disconnect_lets_new_owner_tab_take_over_without_rewatching() {
    let kernel = Kernel::enrolled("cloud-owner");
    let owner_caller = relay_client("cloud-owner");
    let state = kernel.router.runtime_state();
    let mut session = crate::session::RuntimeSession::new(
        "room-owner-view",
        crate::session::ProjectId::test(),
        None,
        "/tmp/ws",
        "/tmp/ws",
        "machine-test",
        "daemon-test",
    );
    session.set_owner_user_id("cloud-owner");
    let mut agent = crate::agent::AgentInstance::new(
        "agent-watch",
        "agent-watch",
        session.id(),
        Some("watcher".into()),
        "codex",
        None,
        None,
        None,
        crate::agent::GridPosition::new(0, 0, 1, 1),
    );
    agent.set_owner_user_id("cloud-owner");

    // Agent watches once.
    let watched = state
        .owner_view_runtime_tool(&session, &agent, json!({ "operation": "watch" }))
        .unwrap();
    assert!(watched.ok);
    assert_eq!(watched.payload["status"], "waiting_for_owner_tab");

    // Tab A opens, watches owner_view, and binds sharing.
    let (inbox_a, mut events_a) = kernel.feed();
    assert!(submit_watch_set(
        &inbox_a,
        vec![watch("owner_view", None)],
        owner_caller.clone()
    )
    .await
    .unwrap()
    .is_empty());
    let (_, initial_a) = next_change(&mut events_a).await;
    let gen_a = initial_a["snapshot"]["data"]["generation"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(initial_a["snapshot"]["data"]["tab_id"].is_null());
    let tab_a = "e400ab77-217b-4509-b64b-c1cf40551a90";
    let tab_b = "e400ab77-217b-4509-b64b-c1cf40551a91";
    kernel
        .publish_owner_view(owner_caller.clone(), &gen_a, tab_a, "Tab A Room")
        .await
        .unwrap();
    let read_a = state
        .owner_view_runtime_tool(&session, &agent, json!({ "operation": "read" }))
        .unwrap();
    assert_eq!(read_a.payload["rows"]["navigator"][0], "Tab A Room");

    // While Tab A is open, Tab B cannot publish.
    assert!(kernel
        .publish_owner_view(owner_caller.clone(), &gen_a, tab_b, "Stolen")
        .await
        .is_err());

    // Owner closes Tab A (its resource feed disconnects).
    drop(inbox_a);
    drop(events_a);
    // Give the feed task a tick to exit and drop its OwnerViewFeedGuard.
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Owner opens Tab B: immediately sees tab_id: null with watcher still attached.
    let (inbox_b, mut events_b) = kernel.feed();
    assert!(submit_watch_set(
        &inbox_b,
        vec![watch("owner_view", None)],
        owner_caller.clone()
    )
    .await
    .unwrap()
    .is_empty());
    let (_, initial_b) = next_change(&mut events_b).await;
    assert!(
        initial_b["snapshot"]["data"]["tab_id"].is_null(),
        "closing Tab A must release tab_id so Tab B can claim sharing: {initial_b}"
    );
    assert_eq!(
        initial_b["snapshot"]["data"]["watchers"][0]["agent_id"],
        "agent-watch"
    );
    let gen_b = initial_b["snapshot"]["data"]["generation"]
        .as_str()
        .unwrap()
        .to_owned();
    kernel
        .publish_owner_view(owner_caller.clone(), &gen_b, tab_b, "Tab B Room")
        .await
        .unwrap();

    // Agent reads Tab B's presentation WITHOUT ever calling watch again.
    let read_b = state
        .owner_view_runtime_tool(&session, &agent, json!({ "operation": "read" }))
        .unwrap();
    assert!(read_b.ok);
    assert_eq!(read_b.payload["status"], "watching");
    assert_eq!(read_b.payload["rows"]["navigator"][0], "Tab B Room");

    drop(inbox_b);
    drop(events_b);
    state.shutdown_cleanup().await.unwrap();
}

#[tokio::test]
async fn owner_view_sibling_tab_takes_over_after_bound_tab_feed_closes() {
    let kernel = Kernel::enrolled("cloud-owner");
    let owner_caller = relay_client("cloud-owner");
    let state = kernel.router.runtime_state();
    state.set_owner_view_reconfirm_window_for_tests(Duration::from_millis(80));
    let mut session = crate::session::RuntimeSession::new(
        "room-owner-view-sibling",
        crate::session::ProjectId::test(),
        None,
        "/tmp/ws",
        "/tmp/ws",
        "machine-test",
        "daemon-test",
    );
    session.set_owner_user_id("cloud-owner");
    let mut agent = crate::agent::AgentInstance::new(
        "agent-watch-2",
        "agent-watch-2",
        session.id(),
        Some("watcher".into()),
        "codex",
        None,
        None,
        None,
        crate::agent::GridPosition::new(0, 0, 1, 1),
    );
    agent.set_owner_user_id("cloud-owner");

    state
        .owner_view_runtime_tool(&session, &agent, json!({ "operation": "watch" }))
        .unwrap();

    // Both Tab A and Tab B are open simultaneously.
    let (inbox_a, mut events_a) = kernel.feed();
    let (inbox_b, mut events_b) = kernel.feed();
    assert!(submit_watch_set(
        &inbox_a,
        vec![watch("owner_view", None)],
        owner_caller.clone()
    )
    .await
    .unwrap()
    .is_empty());
    assert!(submit_watch_set(
        &inbox_b,
        vec![watch("owner_view", None)],
        owner_caller.clone()
    )
    .await
    .unwrap()
    .is_empty());
    let (_, initial_a) = next_change(&mut events_a).await;
    let _ = next_change(&mut events_b).await;
    let gen_a = initial_a["snapshot"]["data"]["generation"]
        .as_str()
        .unwrap()
        .to_owned();
    let tab_a = "e400ab77-217b-4509-b64b-c1cf40551a90";
    let tab_b = "e400ab77-217b-4509-b64b-c1cf40551a91";
    kernel
        .publish_owner_view(owner_caller.clone(), &gen_a, tab_a, "Tab A Room")
        .await
        .unwrap();
    // Tab B observes that Tab A bound sharing.
    let (_, bound_b) = next_change(&mut events_b).await;
    assert_eq!(bound_b["snapshot"]["data"]["tab_id"], tab_a);

    // Owner closes Tab A while Tab B stays open.
    drop(inbox_a);
    drop(events_a);

    // Tab B receives the rotated reconfirm status, then automatically receives tab_id: null once
    // Tab A fails to reconfirm within the window.
    let mut released_gen = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        let (_, update) = next_change(&mut events_b).await;
        if update["snapshot"]["data"]["tab_id"].is_null() {
            released_gen = update["snapshot"]["data"]["generation"]
                .as_str()
                .map(str::to_owned);
            break;
        }
    }
    let gen_b =
        released_gen.expect("sibling Tab B should receive tab_id: null after bound Tab A closes");
    kernel
        .publish_owner_view(owner_caller.clone(), &gen_b, tab_b, "Sibling Tab B Room")
        .await
        .unwrap();
    let read_b = state
        .owner_view_runtime_tool(&session, &agent, json!({ "operation": "read" }))
        .unwrap();
    assert!(read_b.ok);
    assert_eq!(read_b.payload["rows"]["navigator"][0], "Sibling Tab B Room");

    drop(inbox_b);
    drop(events_b);
    state.shutdown_cleanup().await.unwrap();
}

/// The device resources: what a settings panel shows is answered when it is watched and pushed
/// when the device services say it changed, and never read to find a change.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
mod device {
    use super::*;
    use crate::device::test_bus::PrivateBus;
    use crate::device::test_services::{
        modem, modem_gains, modem_leaves, network_without_modem, properties_changed, ModemTexts,
        ObjectsWorld, UPowerWorld, DISCHARGING, DISPLAY_DEVICE, LEVEL_NONE, LOCK_NONE,
        MESSAGING_INTERFACE, MODEM_3GPP_INTERFACE, MODEM_INTERFACE, MODEM_MANAGER,
        MODEM_MANAGER_PATH, MODEM_PATH, REGISTERED_HOME, UPOWER_DEVICE,
    };
    use crate::device::{DeviceEnvironment, DeviceServices};
    use std::sync::atomic::Ordering;

    fn area(area: &str, known_revision: Option<&str>) -> KernelResourceWatch {
        KernelResourceWatch {
            resource: "device_area".into(),
            params: json!({ "area": area }),
            known_revision: known_revision.map(str::to_owned),
        }
    }

    async fn watching(
        kernel: &Kernel,
        watch: KernelResourceWatch,
    ) -> (
        KernelResourceWatchSender,
        mpsc::UnboundedReceiver<KernelEvent>,
    ) {
        let (inbox, events) = kernel.feed();
        let refused = submit_watch_set(&inbox, vec![watch], owner())
            .await
            .unwrap();
        assert!(refused.is_empty(), "{refused:?}");
        (inbox, events)
    }

    /// A kernel on a machine with a screen backlight at half brightness and no bus.
    fn kernel_with_a_screen() -> (Kernel, PathBuf) {
        let mut brightness = PathBuf::new();
        let kernel = Kernel::with(|app, root| {
            let panel = root.join("backlight").join("ae94000.dsi.0");
            std::fs::create_dir_all(&panel).unwrap();
            std::fs::write(panel.join("max_brightness"), "200\n").unwrap();
            std::fs::write(panel.join("brightness"), "100\n").unwrap();
            brightness = panel.join("brightness");
            app.set_device_services(Arc::new(DeviceServices::new(DeviceEnvironment {
                backlight_dir: root.join("backlight"),
                ..DeviceEnvironment::without_buses(root)
            })));
        });
        (kernel, brightness)
    }

    /// No resource is answered or pushed for `time`; the feed's heartbeat is no resource.
    async fn no_change(events: &mut mpsc::UnboundedReceiver<KernelEvent>, time: Duration) {
        let until = tokio::time::Instant::now() + time;
        while let Ok(event) = tokio::time::timeout_at(until, events.recv()).await {
            assert!(
                !matches!(event, Some(KernelEvent::KernelResourceChanged { .. })),
                "{event:?}"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn do_not_disturb_reaches_every_watching_client() {
        let kernel = Kernel::new();
        let (_first, mut a) = watching(&kernel, area("notifications", None)).await;
        let (_second, mut b) = watching(&kernel, area("notifications", None)).await;
        let quiet = |body: &Value| {
            body["snapshot"]["data"]["result"]["notifications"]["do_not_disturb"]
                .as_bool()
                .unwrap()
        };
        assert!(!quiet(&next_change(&mut a).await.1));
        assert!(!quiet(&next_change(&mut b).await.1));
        let command = serde_json::from_value(
            json!({"op":"notifications","action":"set_do_not_disturb","enabled":true}),
        )
        .unwrap();
        kernel
            .router
            .runtime_state()
            .device_request(command)
            .await
            .unwrap();
        assert!(quiet(&next_change(&mut a).await.1));
        assert!(quiet(&next_change(&mut b).await.1));
    }

    fn brightness(body: &Value) -> &Value {
        &body["snapshot"]["data"]["result"]["display"]["brightness_percent"]
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_device_area_is_answered_with_its_status_and_pushed_when_it_changes() {
        let (kernel, file) = kernel_with_a_screen();
        let (_inbox, mut events) = watching(&kernel, area("display", None)).await;
        let (first, body) = next_change(&mut events).await;
        assert_eq!(body["snapshot"]["data"]["result"]["op"], "display");
        assert_eq!(brightness(&body), 50);

        // The phone shell's slider moves: nobody asked the kernel anything.
        std::fs::write(&file, "160\n").unwrap();
        let (second, body) = next_change(&mut events).await;
        assert_eq!(brightness(&body), 80);
        assert_ne!(first, second);

        // Written again with the value it has: the panel shows the same, and nothing is sent.
        std::fs::write(&file, "160\n").unwrap();
        no_change(&mut events, Duration::from_secs(2)).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_client_that_comes_back_is_told_unchanged_or_what_it_missed() {
        let (kernel, file) = kernel_with_a_screen();
        let (inbox, mut events) = watching(&kernel, area("display", None)).await;
        let (held, _) = next_change(&mut events).await;
        drop((inbox, events));

        // A reload with the copy it holds.
        let (inbox, mut events) = watching(&kernel, area("display", Some(&held))).await;
        let (answered, body) = next_change(&mut events).await;
        assert_eq!(
            (answered.as_str(), &body),
            (held.as_str(), &json!({ "unchanged": {} }))
        );
        drop((inbox, events));

        // The brightness changes while no client is there, and nothing follows it.
        std::fs::write(&file, "20\n").unwrap();
        let (_inbox, mut events) = watching(&kernel, area("display", Some(&held))).await;
        let (caught_up, body) = next_change(&mut events).await;
        assert_eq!(brightness(&body), 10);
        assert_ne!(caught_up, held);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_device_area_is_read_when_its_service_says_it_changed_and_at_no_other_time() {
        let upower = UPowerWorld::charging_at(60.0);
        let mut bus = None;
        let kernel = Kernel::with(|app, root| {
            let system = PrivateBus::start(root, "system");
            app.set_device_services(Arc::new(DeviceServices::new(system.environment(root))));
            bus = Some(system);
        });
        let bus = bus.unwrap();
        let service = upower.serve(&bus).await;
        let (_inbox, mut events) = watching(&kernel, area("power", None)).await;
        let (_, body) = next_change(&mut events).await;
        assert_eq!(
            body["snapshot"]["data"]["result"]["power"]["battery_percent"],
            60
        );
        // Once its follower has its signals, the battery is read once more for what changed
        // meanwhile, and after that only when UPower says so.
        for _ in 0..500 {
            if upower.reads.load(Ordering::SeqCst) == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(upower.reads.load(Ordering::SeqCst), 2);

        // The battery moves and UPower has not said so yet. What makes the feed read its other
        // resources again (a request that changes one, its ten-second round) reads no device.
        upower.set(DISCHARGING, 41.0, LEVEL_NONE);
        kernel.router.kernel_resource_changes().notify();
        no_change(&mut events, Duration::from_secs(2)).await;
        assert_eq!(upower.reads.load(Ordering::SeqCst), 2);

        // UPower says it: one reading, one snapshot.
        properties_changed(
            &service,
            DISPLAY_DEVICE,
            UPOWER_DEVICE,
            vec![("Percentage", zbus::zvariant::Value::from(41.0))],
        )
        .await;
        let (_, body) = next_change(&mut events).await;
        assert_eq!(upower.reads.load(Ordering::SeqCst), 3);
        let power = &body["snapshot"]["data"]["result"]["power"];
        assert_eq!(power["battery_percent"], 41);
        assert_eq!(power["state"], "discharging");
    }

    fn sms_status(body: &Value) -> &Value {
        &body["snapshot"]["data"]["result"]["status"]
    }

    /// A kernel whose texts go through the ModemManager of `bus`, followed as at a real start.
    fn kernel_with_texts_on(bus: &PrivateBus) -> Kernel {
        let kernel = Kernel::new();
        let state = kernel.router.runtime_state();
        state.set_messages_backend(Arc::new(
            crate::messages::sms_backend::linux_dbus::ZbusModemSmsBackend::for_address(
                bus.address.clone(),
            ),
        ));
        tokio::spawn(async move { state.run_messages_watcher().await });
        kernel
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_messages_resource_follows_a_modem_that_is_late_leaves_and_comes_back() {
        let temp = crate::test_temp_dir::TestTempDir::new("late-sms-modem");
        let bus = PrivateBus::start(temp.path(), "system");
        let kernel = kernel_with_texts_on(&bus);
        let (_inbox, mut events) = watching(&kernel, watch("messages", None)).await;
        let (_, body) = next_change(&mut events).await;
        assert_eq!(sms_status(&body)["sms_capable"], false);
        let early = sms_status(&body)["threads_revision"].as_u64().unwrap();
        let service = kernel.router.runtime_state().messages_service();

        // ModemManager starts without its modem: still no texts, and nothing to send.
        let modems = ObjectsWorld::default();
        let manager = modems.serve(&bus, MODEM_MANAGER, MODEM_MANAGER_PATH).await;
        no_change(&mut events, Duration::from_secs(1)).await;

        // The modem is ready: a page that has been open all the time hears of it.
        modem_gains(&modems, &manager, MESSAGING_INTERFACE).await;
        let (_, body) = next_change(&mut events).await;
        assert_eq!(sms_status(&body)["sms_capable"], true);
        assert!(
            sms_status(&body)["threads_revision"].as_u64().unwrap() > early,
            "an open Messages window lists its threads again"
        );
        assert!(service.sms_capable_cached(), "agents get their tools");

        modem_leaves(&modems, &manager).await;
        let (_, body) = next_change(&mut events).await;
        assert_eq!(sms_status(&body)["sms_capable"], false);
        assert!(!service.sms_capable_cached());

        // ModemManager itself stops and starts again, with the modem ready at once.
        modem_gains(&modems, &manager, MESSAGING_INTERFACE).await;
        assert_eq!(
            sms_status(&next_change(&mut events).await.1)["sms_capable"],
            true
        );
        manager.close().await.unwrap();
        assert_eq!(
            sms_status(&next_change(&mut events).await.1)["sms_capable"],
            false
        );
        let _manager = modems.serve(&bus, MODEM_MANAGER, MODEM_MANAGER_PATH).await;
        assert_eq!(
            sms_status(&next_change(&mut events).await.1)["sms_capable"],
            true
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_page_that_opens_while_the_modem_does_not_answer_hears_of_it_later() {
        let temp = crate::test_temp_dir::TestTempDir::new("silent-sms-modem");
        let bus = PrivateBus::start(temp.path(), "system");
        let modems = ObjectsWorld::default();
        modems.silent.store(true, Ordering::SeqCst);
        let manager = modems.serve(&bus, MODEM_MANAGER, MODEM_MANAGER_PATH).await;
        modem_gains(&modems, &manager, MESSAGING_INTERFACE).await;
        let kernel = kernel_with_texts_on(&bus);

        // The second time the modem answers what it answered before: no change that anything tells.
        let mut pages = Vec::new();
        for _ in 0..2 {
            modems.silent.store(true, Ordering::SeqCst);
            let (inbox, mut events) = kernel.feed();
            let refused = submit_watch_set(&inbox, vec![watch("messages", None)], owner())
                .await
                .unwrap();
            let codes: Vec<_> = refused.iter().map(|refusal| &refusal.code).collect();
            // The general name of a refusal that is worth another try.
            assert_eq!(codes, ["local_transport_error"]);
            modems.silent.store(false, Ordering::SeqCst);
            // The kernel asks again after a pause and passes the answer on.
            let (_, body) = next_change_within(&mut events, Duration::from_secs(30)).await;
            assert_eq!(sms_status(&body)["sms_capable"], true);
            pages.push((inbox, events));
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_modem_that_does_not_answer_holds_up_nothing_else_on_the_page() {
        use crate::messages::sms_backend::MockSmsBackend;

        let kernel = Kernel::new();
        let state = kernel.router.runtime_state();
        let modem = Arc::new(MockSmsBackend::capable("mock-modem"));
        modem.set_silence(Some(Duration::from_millis(100)));
        state.set_messages_backend(modem.clone());
        tokio::spawn(async move { state.run_messages_watcher().await });
        let (inbox, mut events) = kernel.feed();
        let watches = vec![watch("messages", None), watch("vault_entries", None)];
        let refused = submit_watch_set(&inbox, watches, owner()).await.unwrap();
        assert_eq!(refused.len(), 1, "{refused:?}");
        let (empty, body) = next_change(&mut events).await;
        assert!(credential_ids(&body).is_empty());

        // As long as a real modem's question stays open. The page has had time to ask again.
        modem.set_silence(Some(Duration::from_secs(20)));
        tokio::time::sleep(UNSIGNALLED_CHANGE_INTERVAL + Duration::from_secs(1)).await;
        kernel.upsert_credential("login").await;
        let (login, body) = next_change_within(&mut events, Duration::from_secs(5)).await;
        assert_eq!(credential_ids(&body), ["login"]);
        assert_ne!(login, empty);

        // A window opens: the page sends all its watches again.
        let watches = vec![
            watch("messages", None),
            watch("vault_entries", Some(&login)),
            watch("folder_syncs", None),
        ];
        let sent = submit_watch_set(&inbox, watches, owner());
        let again = tokio::time::timeout(Duration::from_secs(5), sent)
            .await
            .expect("the window does not wait for the modem")
            .unwrap();
        assert_eq!(again, refused);
        let (_, body) = next_change(&mut events).await;
        assert_eq!(body["snapshot"]["data"]["syncs"], json!([]));

        modem.set_silence(None);
        let (_, body) = next_change(&mut events).await;
        assert_eq!(sms_status(&body)["sms_capable"], true);
    }

    /// The texts of the one conversation, once there are `count`; later ones would show too.
    async fn texts_read(kernel: &Kernel, count: usize) -> Vec<(String, u64)> {
        let service = kernel.router.runtime_state().messages_service();
        let owner = kernel.router.runtime_state().kernel_owner_user_id();
        let read = || {
            let (threads, _) = service.list_threads(&owner, None, None).unwrap();
            let Some(thread) = threads.first() else {
                return Vec::new();
            };
            let (_, texts) = service
                .get_thread(&owner, &thread.thread_id, None, None)
                .unwrap();
            texts
                .into_iter()
                .map(|text| (text.body, text.timestamp_ms))
                .collect::<Vec<_>>()
        };
        for _ in 0..500 {
            if read().len() >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        read()
    }

    /// When the stand-in's text of `minute` was sent: 2026-12-23 at 12 o'clock in UTC+1.
    fn sent_at(minute: u64) -> u64 {
        1_798_023_600_000 + minute * 60_000
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn after_a_late_start_waiting_and_new_texts_are_read_once_the_modem_is_enabled() {
        let temp = crate::test_temp_dir::TestTempDir::new("sms-modem-late-start");
        let bus = PrivateBus::start(temp.path(), "system");
        let kernel = kernel_with_texts_on(&bus);
        // The kernel listens long before ModemManager runs.
        tokio::time::sleep(Duration::from_secs(1)).await;
        let modems = ObjectsWorld::default();
        modems.set(MODEM_PATH, MESSAGING_INTERFACE, Vec::new());
        let manager = modems.serve(&bus, MODEM_MANAGER, MODEM_MANAGER_PATH).await;
        let texts = ModemTexts::default();
        texts.serve(&manager).await;
        texts
            .stores(
                &manager,
                "/org/freedesktop/ModemManager1/SMS/0",
                "waited",
                1,
            )
            .await;
        assert_eq!(texts_read(&kernel, 0).await, [], "not enabled yet");

        texts.enable(&manager).await;
        let waited = ("waited".to_owned(), sent_at(1));
        assert_eq!(texts_read(&kernel, 1).await, std::slice::from_ref(&waited));

        texts
            .receives(&manager, "/org/freedesktop/ModemManager1/SMS/1", "new", 2)
            .await;
        let new = ("new".to_owned(), sent_at(2));
        assert_eq!(texts_read(&kernel, 2).await, [waited, new]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn after_a_restart_each_text_is_read_once_the_modem_is_enabled_again() {
        let temp = crate::test_temp_dir::TestTempDir::new("sms-modem-restart");
        let bus = PrivateBus::start(temp.path(), "system");
        let modems = ObjectsWorld::default();
        modems.set(MODEM_PATH, MESSAGING_INTERFACE, Vec::new());
        let manager = modems.serve(&bus, MODEM_MANAGER, MODEM_MANAGER_PATH).await;
        let before = ModemTexts::default();
        before.serve(&manager).await;
        before.enable(&manager).await;
        let kernel = kernel_with_texts_on(&bus);
        assert_eq!(texts_read(&kernel, 0).await, []);
        // The modem crashes after the kernel read this text and before it was deleted.
        before.keeps.store(true, Ordering::SeqCst);
        before
            .receives(&manager, "/org/freedesktop/ModemManager1/SMS/4", "kept", 1)
            .await;
        let kept = ("kept".to_owned(), sent_at(1));
        assert_eq!(texts_read(&kernel, 1).await, std::slice::from_ref(&kept));
        manager.close().await.unwrap();

        // It comes back with its texts numbered anew, and one that came in between.
        let manager = modems.serve(&bus, MODEM_MANAGER, MODEM_MANAGER_PATH).await;
        let after = ModemTexts::default();
        after.serve(&manager).await;
        after
            .stores(&manager, "/org/freedesktop/ModemManager1/SMS/0", "kept", 1)
            .await;
        after
            .stores(
                &manager,
                "/org/freedesktop/ModemManager1/SMS/1",
                "between",
                2,
            )
            .await;
        after.enable(&manager).await;
        let between = ("between".to_owned(), sent_at(2));
        assert_eq!(
            texts_read(&kernel, 2).await,
            [kept.clone(), between.clone()]
        );

        after
            .receives(&manager, "/org/freedesktop/ModemManager1/SMS/2", "later", 3)
            .await;
        let later = ("later".to_owned(), sent_at(3));
        assert_eq!(texts_read(&kernel, 3).await, [kept, between, later]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_mobile_area_follows_a_modem_that_is_late() {
        let mut bus = None;
        let kernel = Kernel::with(|app, root| {
            let system = PrivateBus::start(root, "system");
            app.set_device_services(Arc::new(DeviceServices::new(system.environment(root))));
            bus = Some(system);
        });
        let bus = bus.unwrap();
        let _network = network_without_modem(&bus).await;
        let modems = ObjectsWorld::default();
        let manager = modems.serve(&bus, MODEM_MANAGER, MODEM_MANAGER_PATH).await;
        // ModemManager runs and has no modem yet: the watch is refused, and still followed.
        let (inbox, mut events) = kernel.feed();
        let refused = submit_watch_set(&inbox, vec![area("modem", None)], owner())
            .await
            .unwrap();
        let codes: Vec<_> = refused.iter().map(|refusal| &refusal.code).collect();
        assert_eq!(codes, ["mobile_absent"]);
        no_change(&mut events, Duration::from_secs(1)).await;

        modem(&modems, LOCK_NONE, None);
        modem_gains(&modems, &manager, MODEM_INTERFACE).await;
        let (_, body) = next_change(&mut events).await;
        let early = body["snapshot"]["data"]["result"]["mobile"].clone();
        assert!(early.is_object(), "{body}");

        modem(&modems, LOCK_NONE, Some(REGISTERED_HOME));
        modem_gains(&modems, &manager, MODEM_3GPP_INTERFACE).await;
        let (_, body) = next_change(&mut events).await;
        assert_ne!(body["snapshot"]["data"]["result"]["mobile"], early);
    }

    /// The phone's status bar and Messages both ask ModemManager.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_mobile_area_and_messages_wait_for_a_stuck_modem_together_and_once() {
        let mut bus = None;
        let kernel = Kernel::with(|app, root| {
            let system = PrivateBus::start(root, "system");
            let mut environment = system.environment(root);
            environment.waits.call = Duration::from_secs(3);
            app.set_device_services(Arc::new(DeviceServices::new(environment)));
            bus = Some(system);
        });
        let bus = bus.unwrap();
        let _network = network_without_modem(&bus).await;
        let modems = ObjectsWorld::default();
        let manager = modems.serve(&bus, MODEM_MANAGER, MODEM_MANAGER_PATH).await;
        modem(&modems, LOCK_NONE, Some(REGISTERED_HOME));
        modem_gains(&modems, &manager, MESSAGING_INTERFACE).await;
        let state = kernel.router.runtime_state();
        state.set_messages_backend(Arc::new(
            crate::messages::sms_backend::linux_dbus::ZbusModemSmsBackend::for_address(
                bus.address.clone(),
            ),
        ));
        tokio::spawn(async move { state.run_messages_watcher().await });
        let (_first, mut first) = watching(&kernel, watch("messages", None)).await;
        let (_, body) = next_change(&mut first).await;
        assert_eq!(sms_status(&body)["sms_capable"], true);

        // A page opens while ModemManager is stuck: one question, for both.
        modems.stuck.store(true, Ordering::SeqCst);
        let (inbox, mut events) = kernel.feed();
        let both = || vec![area("modem", None), watch("messages", None)];
        let sent = submit_watch_set(&inbox, both(), owner());
        let refused = tokio::time::timeout(Duration::from_secs(8), sent)
            .await
            .expect("Messages does not ask what the mobile area just asked")
            .unwrap();
        let codes: Vec<_> = refused.iter().map(|refusal| &refusal.code).collect();
        assert_eq!(codes, ["mobile_unavailable", "local_transport_error"]);

        // More of the page, and a change elsewhere, do not wait at all.
        let mut more = both();
        more.push(area("notifications", None));
        let sent = submit_watch_set(&inbox, more, owner());
        let again = tokio::time::timeout(Duration::from_secs(2), sent)
            .await
            .expect("the page's next watches do not wait for the modem")
            .unwrap();
        assert_eq!(again, refused);
        next_change(&mut events).await;
        for enabled in [true, false] {
            let command = serde_json::from_value(
                json!({"op":"notifications","action":"set_do_not_disturb","enabled":enabled}),
            )
            .unwrap();
            let state = kernel.router.runtime_state();
            state.device_request(command).await.unwrap();
            let (_, body) = next_change_within(&mut events, Duration::from_secs(2)).await;
            let shown = &body["snapshot"]["data"]["result"]["notifications"];
            assert_eq!(shown["do_not_disturb"], enabled);
        }

        // It answers what it answered before the page opened: both hear of it.
        modems.stuck.store(false, Ordering::SeqCst);
        let (mut mobile, mut texts) = (false, false);
        while !(mobile && texts) {
            let (_, body) = next_change_within(&mut events, Duration::from_secs(30)).await;
            mobile |= body["snapshot"]["data"]["result"]["mobile"].is_object();
            texts |= sms_status(&body)["sms_capable"] == true;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_areas_are_a_resource_and_an_area_the_machine_lacks_refuses_its_watch() {
        let kernel = Kernel::new();
        let (inbox, mut events) = kernel.feed();
        let unknown = KernelResourceWatch {
            resource: "device_area".into(),
            params: json!({ "area": "toaster" }),
            known_revision: None,
        };
        let refused = submit_watch_set(
            &inbox,
            vec![watch("device_areas", None), area("power", None), unknown],
            owner(),
        )
        .await
        .unwrap();

        let (_, body) = next_change(&mut events).await;
        let areas = body["snapshot"]["data"]["result"]["areas"]
            .as_array()
            .unwrap();
        assert_eq!(areas.len(), crate::local::DeviceArea::ALL.len());
        for (area, expected) in areas.iter().zip(crate::local::DeviceArea::ALL) {
            assert_eq!(area["area"], json!(expected));
            if expected == crate::local::DeviceArea::Notifications {
                assert_eq!(
                    area["availability"],
                    json!({"state":"available","service":"Chariox"})
                );
            } else {
                assert_eq!(area["availability"]["state"], "absent");
            }
        }
        let codes: Vec<_> = refused
            .iter()
            .map(|refusal| {
                (
                    refusal.params["area"].as_str().unwrap(),
                    refusal.code.as_str(),
                )
            })
            .collect();
        assert_eq!(
            codes,
            [
                ("power", "device_bus_unavailable"),
                ("toaster", "invalid_params")
            ],
            "a refused watch carries the request's own code, never an empty snapshot"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn locked_device_screen_can_watch_lock_area_and_is_refused_other_resources() {
        let kernel = Kernel::new();
        let phone_thumbprint = "phone-browser-thumbprint-feed-test";
        kernel
            .router
            .runtime_state()
            .device_services()
            .record_device_screen_thumbprint(phone_thumbprint);

        let device_screen =
            KernelCaller::for_relay_request(Some(chariox_relay::protocol::RelayCallerIdentity {
                realm_id: "test".into(),
                subject: "client-phone".into(),
                subject_kind: chariox_relay::auth::RelaySubjectKind::Client,
                expires_at_ms: u64::MAX,
                token_id: None,
                user_id: Some(crate::session::DEFAULT_LOCAL_USER_ID.into()),
                public_key_thumbprint: Some(phone_thumbprint.into()),
            }));
        let remote_owner =
            KernelCaller::for_relay_request(Some(chariox_relay::protocol::RelayCallerIdentity {
                realm_id: "test".into(),
                subject: "client-laptop".into(),
                subject_kind: chariox_relay::auth::RelaySubjectKind::Client,
                expires_at_ms: u64::MAX,
                token_id: None,
                user_id: Some(crate::session::DEFAULT_LOCAL_USER_ID.into()),
                public_key_thumbprint: Some("laptop-browser-thumbprint".into()),
            }));

        // Configure a PIN and lock the device.
        let set_pin = LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command: crate::local::DeviceCommand::Lock(crate::local::LockCommand::SetPin {
                current_pin: None,
                new_pin: crate::local::DevicePin::new("2580"),
            }),
        });
        let terminal = kernel
            .router
            .local_terminal_caller(KernelCommandSource::LocalCli, "phone-terminal")
            .await;
        kernel
            .router
            .dispatch(
                KernelCommand::from_local_request_with_caller(
                    "set-pin",
                    KernelCommandSource::LocalCli,
                    terminal.clone(),
                    None,
                    None,
                    &set_pin,
                ),
                set_pin,
            )
            .await
            .unwrap();
        let lock_req = LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command: crate::local::DeviceCommand::Lock(crate::local::LockCommand::Lock),
        });
        kernel
            .router
            .dispatch(
                KernelCommand::from_local_request_with_caller(
                    "lock-now",
                    KernelCommandSource::LocalCli,
                    terminal.clone(),
                    None,
                    None,
                    &lock_req,
                ),
                lock_req,
            )
            .await
            .unwrap();

        // Phone's own screen (matched via persisted thumbprint even over relay with same_computer=false)
        // can watch device_area lock, while vault_entries and contacts are refused with device_locked.
        let (phone_inbox, mut phone_events) = kernel.feed();
        let refused = submit_watch_set(
            &phone_inbox,
            vec![
                area("lock", None),
                watch("vault_entries", None),
                watch("person_contacts", None),
            ],
            device_screen.clone(),
        )
        .await
        .unwrap();
        let refused_codes: Vec<_> = refused
            .iter()
            .map(|r| (r.resource.as_str(), r.code.as_str()))
            .collect();
        assert_eq!(
            refused_codes,
            [
                ("vault_entries", "device_locked"),
                ("person_contacts", "device_locked"),
            ]
        );
        let (_, body) = next_change(&mut phone_events).await;
        assert_eq!(body["snapshot"]["data"]["result"]["lock"]["locked"], true);

        // Remote owner client on laptop is NOT blocked by the phone's screen lock.
        let (laptop_inbox, mut laptop_events) = kernel.feed();
        let laptop_refused = submit_watch_set(
            &laptop_inbox,
            vec![watch("vault_entries", None)],
            remote_owner,
        )
        .await
        .unwrap();
        assert!(laptop_refused.is_empty(), "{laptop_refused:?}");
        let (_, laptop_body) = next_change(&mut laptop_events).await;
        assert!(laptop_body["snapshot"]["data"]["credentials"].is_array());

        // Unlocking pushes unlocked state on the phone's watched lock resource.
        let unlock_req = LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command: crate::local::DeviceCommand::Lock(crate::local::LockCommand::Unlock {
                pin: crate::local::DevicePin::new("2580"),
            }),
        });
        kernel
            .router
            .dispatch(
                KernelCommand::from_local_request_with_caller(
                    "unlock-now",
                    KernelCommandSource::LocalCli,
                    terminal,
                    None,
                    None,
                    &unlock_req,
                ),
                unlock_req,
            )
            .await
            .unwrap();
        let (_, unlocked_body) = next_change(&mut phone_events).await;
        assert_eq!(
            unlocked_body["snapshot"]["data"]["result"]["lock"]["locked"],
            false
        );

        // After unlock, phone screen can watch vault_entries again.
        let after_refused = submit_watch_set(
            &phone_inbox,
            vec![watch("vault_entries", None)],
            device_screen,
        )
        .await
        .unwrap();
        assert!(after_refused.is_empty(), "{after_refused:?}");
    }

    /// Without a PIN a locked phone opens with a swipe, so no refusal may ask for a PIN.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_locked_screen_names_the_way_to_unlock_it_when_app_sound_is_refused() {
        for (pin, words) in [
            (
                None,
                "This device is locked. Swipe up on its screen to unlock.",
            ),
            (
                Some("2580"),
                "This device is locked. Enter your PIN to unlock.",
            ),
        ] {
            let kernel = Kernel::new();
            let thumbprint = "phone-browser-thumbprint-app-sound";
            kernel
                .router
                .runtime_state()
                .device_services()
                .record_device_screen_thumbprint(thumbprint);
            let device_screen = KernelCaller::for_relay_request(Some(
                chariox_relay::protocol::RelayCallerIdentity {
                    realm_id: "test".into(),
                    subject: "client-phone".into(),
                    subject_kind: chariox_relay::auth::RelaySubjectKind::Client,
                    expires_at_ms: u64::MAX,
                    token_id: None,
                    user_id: Some(crate::session::DEFAULT_LOCAL_USER_ID.into()),
                    public_key_thumbprint: Some(thumbprint.into()),
                },
            ));
            let terminal = kernel
                .router
                .local_terminal_caller(KernelCommandSource::LocalCli, "phone-terminal")
                .await;
            let set_pin = pin.map(|pin| crate::local::LockCommand::SetPin {
                current_pin: None,
                new_pin: crate::local::DevicePin::new(pin),
            });
            for command in set_pin.into_iter().chain([crate::local::LockCommand::Lock]) {
                let request = LocalDaemonRequest::Device(crate::local::DeviceRequest {
                    command: crate::local::DeviceCommand::Lock(command),
                });
                let command = KernelCommand::from_local_request_with_caller(
                    "lock-the-phone",
                    KernelCommandSource::LocalCli,
                    terminal.clone(),
                    None,
                    None,
                    &request,
                );
                kernel.router.dispatch(command, request).await.unwrap();
            }
            let (phone_inbox, _events) = kernel.feed();
            let refused =
                submit_watch_set(&phone_inbox, vec![watch("app_sound", None)], device_screen)
                    .await
                    .unwrap();
            assert_eq!(refused.len(), 1, "{refused:?}");
            assert_eq!(refused[0].code, "device_locked");
            assert_eq!(refused[0].message, words);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn locked_feed_scrubs_inbox_and_messages_and_pushes_notification_counts_only() {
        let kernel = Kernel::new();
        let owner = crate::session::DEFAULT_LOCAL_USER_ID.to_owned();
        let terminal = kernel
            .router
            .local_terminal_caller(KernelCommandSource::LocalCli, "phone-terminal-r1156")
            .await;
        let device_screen =
            KernelCaller::for_relay_request(Some(chariox_relay::protocol::RelayCallerIdentity {
                realm_id: "test".into(),
                subject: "client-phone-r1156".into(),
                subject_kind: chariox_relay::auth::RelaySubjectKind::Client,
                expires_at_ms: u64::MAX,
                token_id: None,
                user_id: Some(owner.clone()),
                public_key_thumbprint: Some("phone-r1156-feed".into()),
            }));
        kernel
            .router
            .runtime_state()
            .device_services()
            .record_device_screen_thumbprint("phone-r1156-feed");

        // Configure PIN and lock.
        for req in [
            LocalDaemonRequest::Device(crate::local::DeviceRequest {
                command: crate::local::DeviceCommand::Lock(crate::local::LockCommand::SetPin {
                    current_pin: None,
                    new_pin: crate::local::DevicePin::new("2580"),
                }),
            }),
            LocalDaemonRequest::Device(crate::local::DeviceRequest {
                command: crate::local::DeviceCommand::Lock(crate::local::LockCommand::Lock),
            }),
        ] {
            kernel
                .router
                .dispatch(
                    KernelCommand::from_local_request_with_caller(
                        "setup-lock",
                        KernelCommandSource::LocalCli,
                        terminal.clone(),
                        None,
                        None,
                        &req,
                    ),
                    req,
                )
                .await
                .unwrap();
        }

        // Add a private inbox notice with secret content.
        kernel
            .router
            .runtime_state()
            .durable_state_store()
            .replace_person_notice(crate::durable_state::StoredNotice {
                card_id: "feed-secret-card".into(),
                owner_user_id: owner.clone(),
                session_id: String::new(),
                agent_id: "device:battery".into(),
                title: "PRIVATE_LOCK_SECRET_TITLE".into(),
                body: Some("PRIVATE_LOCK_SECRET_BODY".into()),
                link: None,
                priority: crate::local::PersonInboxPriority::High,
                created_at_ms: crate::session::unix_epoch_ms(),
                read: false,
                seen_at_ms: None,
                folded: 0,
            })
            .unwrap();

        let (phone_inbox, mut phone_events) = kernel.feed();
        let refused = submit_watch_set(
            &phone_inbox,
            vec![
                area("lock", None),
                watch("person_inbox", None),
                watch("calls", None),
                watch("messages", None),
                watch("vault_entries", None),
            ],
            device_screen.clone(),
        )
        .await
        .unwrap();
        let refused_names: Vec<_> = refused
            .iter()
            .map(|r| (r.resource.as_str(), r.code.as_str()))
            .collect();
        assert_eq!(refused_names, [("vault_entries", "device_locked")]);

        // Collect initial snapshots for lock, person_inbox, calls, messages: none may contain
        // private notice title or body!
        let mut saw_lock = false;
        let mut saw_inbox = false;
        for _ in 0..4 {
            let (_revision, body) = next_change(&mut phone_events).await;
            let raw = serde_json::to_string(&body).unwrap();
            assert!(
                !raw.contains("PRIVATE_LOCK_SECRET_TITLE")
                    && !raw.contains("PRIVATE_LOCK_SECRET_BODY"),
                "locked feed leaked private notice: {raw}"
            );
            let data = &body["snapshot"]["data"];
            if data["result"]["op"] == "lock" {
                saw_lock = true;
                assert_eq!(data["result"]["lock"]["locked"], true);
                assert!(data["result"]["lock"]["notifications"]
                    .as_array()
                    .is_some_and(|items| !items.is_empty()));
            } else if data.get("cards").is_some() {
                saw_inbox = true;
                assert_eq!(data["cards"], serde_json::json!([]));
            }
        }
        assert!(saw_lock && saw_inbox);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn locked_device_area_lock_projects_redacted_sms_and_high_notices_and_respects_dnd() {
        let kernel = Kernel::new();
        kernel
            .router
            .runtime_state()
            .device_services()
            .record_device_screen_thumbprint("phone-lock-notif-thumbprint");
        let device_screen =
            KernelCaller::for_relay_request(Some(chariox_relay::protocol::RelayCallerIdentity {
                realm_id: "test".into(),
                subject: "client-phone".into(),
                subject_kind: chariox_relay::auth::RelaySubjectKind::Client,
                expires_at_ms: u64::MAX,
                token_id: None,
                user_id: Some(crate::session::DEFAULT_LOCAL_USER_ID.into()),
                public_key_thumbprint: Some("phone-lock-notif-thumbprint".into()),
            }));
        let terminal = kernel
            .router
            .local_terminal_caller(KernelCommandSource::LocalCli, "phone-terminal")
            .await;

        let dispatch_local = |id: &str, request: LocalDaemonRequest, caller: KernelCaller| {
            let router = Arc::clone(&kernel.router);
            let cmd = KernelCommand::from_local_request_with_caller(
                id,
                KernelCommandSource::LocalCli,
                caller,
                None,
                None,
                &request,
            );
            async move { router.dispatch(cmd, request).await }
        };

        dispatch_local(
            "set-pin",
            LocalDaemonRequest::Device(crate::local::DeviceRequest {
                command: crate::local::DeviceCommand::Lock(crate::local::LockCommand::SetPin {
                    current_pin: None,
                    new_pin: crate::local::DevicePin::new("2580"),
                }),
            }),
            terminal.clone(),
        )
        .await
        .unwrap();
        dispatch_local(
            "lock-now",
            LocalDaemonRequest::Device(crate::local::DeviceRequest {
                command: crate::local::DeviceCommand::Lock(crate::local::LockCommand::Lock),
            }),
            terminal.clone(),
        )
        .await
        .unwrap();

        // The locked device screen follows device_area(lock); its scrubbed Inbox and Messages watches
        // are row 1156's (`locked_feed_scrubs_inbox_and_messages_and_pushes_notification_counts_only`).
        let (phone_inbox, mut phone_events) = kernel.feed();
        let refused = submit_watch_set(
            &phone_inbox,
            vec![area("lock", None)],
            device_screen.clone(),
        )
        .await
        .unwrap();
        assert!(refused.is_empty(), "{refused:?}");
        let (_, initial_body) = next_change(&mut phone_events).await;
        assert_eq!(
            initial_body["snapshot"]["data"]["result"]["lock"]["locked"],
            true
        );
        assert_eq!(
            initial_body["snapshot"]["data"]["result"]["lock"]["do_not_disturb"],
            false
        );
        assert!(
            initial_body["snapshot"]["data"]["result"]["lock"]["cards"].is_null(),
            "empty cards list is omitted"
        );

        // Incoming private SMS arrives: device_area(lock) pushes redacted generic notice with opaque card_id and zero sender/body leak.
        // An incoming text is stored before its notice is raised.
        kernel
            .router
            .runtime_state()
            .durable_state_store()
            .record_sms_message(crate::durable_state::StoredSmsRecord {
                message_id: "sms-msg-1".into(),
                thread_id: "thread-1".into(),
                owner_user_id: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                peer: "Mom".into(),
                can_reply: true,
                direction: crate::local::SmsDirection::Inbound,
                state: crate::local::SmsDeliveryState::Received,
                body: "Secret gate code zqvxkplm".into(),
                timestamp_ms: crate::session::unix_epoch_ms(),
                read_at_ms: None,
                sent_by: crate::local::SmsSenderKind::Peer,
                agent_id: None,
                session_id: None,
                modem_sms_path: None,
                error_code: None,
                error_message: None,
            })
            .unwrap();
        kernel
            .router
            .runtime_state()
            .notify_incoming_sms(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "thread-1",
                "sms-msg-1",
                "Mom",
            )
            .await
            .unwrap();
        let (_, sms_body) = next_change(&mut phone_events).await;
        let sms_json = sms_body.to_string();
        assert!(
            !sms_json.contains("Mom")
                && !sms_json.contains("zqvxkplm")
                && !sms_json.contains("thread-1")
                && !sms_json.contains(crate::session::DEFAULT_LOCAL_USER_ID),
            "locked screen feed must never leak private SMS sender, body, owner, or thread id: {sms_json}"
        );
        let cards = sms_body["snapshot"]["data"]["result"]["lock"]["cards"]
            .as_array()
            .expect("cards array present");
        assert_eq!(cards.len(), 1);
        let card_id = cards[0]["card_id"].as_str().expect("opaque card_id");
        assert_eq!(card_id.len(), 32);
        assert_eq!(cards[0]["kind"], "message");
        assert_eq!(cards[0]["title"], "New message");
        assert_eq!(cards[0]["body"], "Unlock to view");

        // Remote DND suppresses cards on device_area(lock) immediately.
        let remote_owner =
            KernelCaller::for_relay_request(Some(chariox_relay::protocol::RelayCallerIdentity {
                realm_id: "test".into(),
                subject: "client-laptop".into(),
                subject_kind: chariox_relay::auth::RelaySubjectKind::Client,
                expires_at_ms: u64::MAX,
                token_id: None,
                user_id: Some(crate::session::DEFAULT_LOCAL_USER_ID.into()),
                public_key_thumbprint: Some("laptop-thumbprint".into()),
            }));
        let dnd_req = LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command: crate::local::DeviceCommand::Notifications(
                crate::local::NotificationsCommand::SetDoNotDisturb { enabled: true },
            ),
        });
        let dnd_cmd = KernelCommand::from_local_request_with_caller(
            "dnd-on",
            KernelCommandSource::RelayClient,
            remote_owner.clone(),
            None,
            None,
            &dnd_req,
        );
        kernel.router.dispatch(dnd_cmd, dnd_req).await.unwrap();
        let (_, dnd_body) = next_change(&mut phone_events).await;
        assert_eq!(
            dnd_body["snapshot"]["data"]["result"]["lock"]["do_not_disturb"],
            true
        );
        assert!(
            dnd_body["snapshot"]["data"]["result"]["lock"]["cards"].is_null(),
            "DND hides lock-screen cards"
        );

        // Turning DND off restores visibility; remote read clearance removes the SMS card.
        let dnd_off_req = LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command: crate::local::DeviceCommand::Notifications(
                crate::local::NotificationsCommand::SetDoNotDisturb { enabled: false },
            ),
        });
        let dnd_off_cmd = KernelCommand::from_local_request_with_caller(
            "dnd-off",
            KernelCommandSource::RelayClient,
            remote_owner,
            None,
            None,
            &dnd_off_req,
        );
        kernel
            .router
            .dispatch(dnd_off_cmd, dnd_off_req)
            .await
            .unwrap();
        let (_, restored_body) = next_change(&mut phone_events).await;
        assert_eq!(
            restored_body["snapshot"]["data"]["result"]["lock"]["cards"]
                .as_array()
                .map(Vec::len),
            Some(1)
        );

        // Another client reads the thread: no unread text is left, so the notice clears.
        kernel
            .router
            .runtime_state()
            .durable_state_store()
            .mark_sms_thread_read(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "thread-1",
                None,
                crate::session::unix_epoch_ms(),
            )
            .unwrap();
        kernel
            .router
            .runtime_state()
            .clear_thread_sms_notice(crate::session::DEFAULT_LOCAL_USER_ID, "thread-1")
            .unwrap();
        let (_, cleared_body) = next_change(&mut phone_events).await;
        assert!(
            cleared_body["snapshot"]["data"]["result"]["lock"]["cards"].is_null(),
            "remote read clearance removes SMS card from device_area(lock)"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn locked_device_screen_gets_redacted_sms_until_another_client_reads_it() {
        let kernel = Kernel::new();
        let phone_thumbprint = "phone-browser-thumbprint-sms-lock-test";
        kernel
            .router
            .runtime_state()
            .device_services()
            .record_device_screen_thumbprint(phone_thumbprint);
        let device_screen =
            KernelCaller::for_relay_request(Some(chariox_relay::protocol::RelayCallerIdentity {
                realm_id: "test".into(),
                subject: "client-phone".into(),
                subject_kind: chariox_relay::auth::RelaySubjectKind::Client,
                expires_at_ms: u64::MAX,
                token_id: None,
                user_id: Some(crate::session::DEFAULT_LOCAL_USER_ID.into()),
                public_key_thumbprint: Some(phone_thumbprint.into()),
            }));
        let remote_owner =
            KernelCaller::for_relay_request(Some(chariox_relay::protocol::RelayCallerIdentity {
                realm_id: "test".into(),
                subject: "client-laptop".into(),
                subject_kind: chariox_relay::auth::RelaySubjectKind::Client,
                expires_at_ms: u64::MAX,
                token_id: None,
                user_id: Some(crate::session::DEFAULT_LOCAL_USER_ID.into()),
                public_key_thumbprint: Some("laptop-browser-thumbprint".into()),
            }));
        let terminal = kernel
            .router
            .local_terminal_caller(KernelCommandSource::LocalCli, "phone-terminal")
            .await;

        let set_pin = LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command: crate::local::DeviceCommand::Lock(crate::local::LockCommand::SetPin {
                current_pin: None,
                new_pin: crate::local::DevicePin::new("2580"),
            }),
        });
        kernel
            .router
            .dispatch(
                KernelCommand::from_local_request_with_caller(
                    "set-pin-sms",
                    KernelCommandSource::LocalCli,
                    terminal.clone(),
                    None,
                    None,
                    &set_pin,
                ),
                set_pin,
            )
            .await
            .unwrap();
        let lock_req = LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command: crate::local::DeviceCommand::Lock(crate::local::LockCommand::Lock),
        });
        kernel
            .router
            .dispatch(
                KernelCommand::from_local_request_with_caller(
                    "lock-sms",
                    KernelCommandSource::LocalCli,
                    terminal,
                    None,
                    None,
                    &lock_req,
                ),
                lock_req,
            )
            .await
            .unwrap();

        let state = kernel.router.runtime_state();
        let backend = Arc::new(crate::messages::sms_backend::MockSmsBackend::capable(
            "private-modem",
        ));
        state.set_messages_backend(backend.clone());

        // The locked device screen follows device_area(lock) (its scrubbed Inbox and Messages
        // watches are row 1156's).
        let (phone_inbox, mut phone_events) = kernel.feed();
        let refused = submit_watch_set(
            &phone_inbox,
            vec![area("lock", None)],
            device_screen.clone(),
        )
        .await
        .unwrap();
        assert!(refused.is_empty(), "{refused:?}");
        let (_, body) = next_change(&mut phone_events).await;
        assert_eq!(body["snapshot"]["data"]["result"]["lock"]["locked"], true);

        let peer = "PrivateSender";
        let item = backend.push_incoming(peer, "private text", 1_700_000_010_000);
        let incoming = state
            .messages_service()
            .ingest_modem_sms(&state.kernel_owner_user_id(), item)
            .await
            .unwrap()
            .unwrap();
        let thread_id = incoming.thread.thread_id.clone();
        state.handle_incoming_sms_event(incoming).await;

        // Only the generic indicator may change. The normal Messages feed stays refused.
        let (_, notice) = next_change(&mut phone_events).await;
        let cards = notice["snapshot"]["data"]["result"]["lock"]["cards"]
            .as_array()
            .expect("lock cards");
        assert_eq!(cards.len(), 1);
        let id = cards[0]["card_id"].as_str().expect("opaque card id");
        assert!(
            !id.is_empty()
                && !id.contains(&thread_id)
                && !id.contains(&state.kernel_owner_user_id())
        );
        let created = cards[0]["created_at_ms"]
            .as_u64()
            .expect("notification time");
        let mut expected = body.clone();
        expected["snapshot"]["data"]["result"]["lock"]["cards"] = json!([{
            "card_id": id,
            "kind": "message",
            "title": "New message",
            "body": "Unlock to view",
            "origin_label": "Messages",
            "created_at_ms": created,
        }]);
        // Row 1156's counts come with it: a count, a kind and a time, never words.
        let counts = notice["snapshot"]["data"]["result"]["lock"]["notifications"].clone();
        assert!(counts
            .as_array()
            .is_some_and(
                |counts| counts
                    .iter()
                    .all(|count| count.as_object().is_some_and(|fields| fields
                        .keys()
                        .all(|key| ["kind", "count", "latest_at_ms"].contains(&key.as_str()))))
            ));
        expected["snapshot"]["data"]["result"]["lock"]["notifications"] = counts;
        assert_eq!(notice, expected);
        assert!(!notice.to_string().contains(peer));
        assert!(!notice.to_string().contains("private text"));

        let (reconnected, mut resumed) = kernel.feed();
        assert!(submit_watch_set(
            &reconnected,
            vec![area("lock", None)],
            device_screen.clone()
        )
        .await
        .unwrap()
        .is_empty());
        assert_eq!(next_change(&mut resumed).await.1, expected);

        let read = LocalDaemonRequest::Messages(MessagesRequest {
            command: MessagesCommand::MarkRead {
                thread_id,
                up_to_seq: None,
            },
        });
        let mut command = KernelCommand::from_local_request_with_caller(
            "read-on-desktop",
            KernelCommandSource::RelayClient,
            remote_owner,
            None,
            None,
            &read,
        );
        command.same_computer = false;
        kernel.router.dispatch(command, read).await.unwrap();
        assert_eq!(next_change(&mut phone_events).await.1, body);
        assert_eq!(next_change(&mut resumed).await.1, body);
    }

    #[tokio::test]
    async fn row_1347_browser_audio_streams_remote_opus_skips_same_computer_and_detaches_on_disconnect(
    ) {
        use base64::Engine as _;

        let kernel = Kernel::new();
        let runtime = kernel.router.runtime_state();
        let fixture_dir = crate::test_support::TestTempDir::new("browser-audio-feed");
        runtime.install_kernel_browser_fixture(
            crate::session::DEFAULT_LOCAL_USER_ID,
            fixture_dir.path(),
        );

        let audio_watch = KernelResourceWatch {
            resource: "browser_audio".to_string(),
            params: json!({ "tab_id": "host-tab-fixture", "generation": 1 }),
            known_revision: None,
        };

        // 1. Collaborator cannot watch browser_audio.
        let (collab_inbox, _collab_events) = kernel.feed();
        let refused = submit_watch_set_with_locality(
            &collab_inbox,
            vec![audio_watch.clone()],
            collaborator(),
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            refused.len(),
            1,
            "collaborator must be refused browser_audio"
        );
        assert_eq!(refused[0].code, "browser_audio_watch_refused");

        // 2. Same-computer owner gets local_audio and never starts host tabCapture (preserves row 1346 local audio).
        let (local_inbox, mut local_events) = kernel.feed();
        let refused =
            submit_watch_set_with_locality(&local_inbox, vec![audio_watch.clone()], owner(), true)
                .await
                .unwrap();
        assert!(refused.is_empty(), "{refused:?}");
        let (_, local_body) = next_change(&mut local_events).await;
        assert_eq!(local_body["snapshot"]["data"]["kind"], "local_audio");
        assert_eq!(local_body["snapshot"]["data"]["tab_id"], "host-tab-fixture");
        assert!(
            !fixture_dir.path().join("audio-subscribes").exists(),
            "same_computer viewer must not subscribe to host tabCapture"
        );
        drop(local_inbox);

        // 2b. Device's own screen connecting over relay (same_computer=false, matched via persisted
        // screen thumbprint) also gets local_audio and never starts host tabCapture, including across
        // replacement watch sets.
        let phone_thumbprint = "phone-screen-browser-audio-thumbprint";
        kernel
            .router
            .runtime_state()
            .device_services()
            .record_device_screen_thumbprint(phone_thumbprint);
        let device_screen =
            KernelCaller::for_relay_request(Some(chariox_relay::protocol::RelayCallerIdentity {
                realm_id: "test".into(),
                subject: "client-phone-kiosk".into(),
                subject_kind: chariox_relay::auth::RelaySubjectKind::Client,
                expires_at_ms: u64::MAX,
                token_id: None,
                user_id: Some(crate::session::DEFAULT_LOCAL_USER_ID.into()),
                public_key_thumbprint: Some(phone_thumbprint.into()),
            }));
        let (phone_inbox, mut phone_events) = kernel.feed();
        let refused = submit_watch_set_with_locality(
            &phone_inbox,
            vec![audio_watch.clone()],
            device_screen.clone(),
            false,
        )
        .await
        .unwrap();
        assert!(refused.is_empty(), "{refused:?}");
        let (_, phone_local_body) = next_change(&mut phone_events).await;
        assert_eq!(phone_local_body["snapshot"]["data"]["kind"], "local_audio");
        assert_eq!(
            phone_local_body["snapshot"]["data"]["tab_id"],
            "host-tab-fixture"
        );
        assert!(
            !fixture_dir.path().join("audio-subscribes").exists(),
            "device screen over relay must not start host tabCapture"
        );
        let refused = submit_watch_set_with_locality(
            &phone_inbox,
            vec![audio_watch.clone(), watch("vault_status", None)],
            device_screen,
            false,
        )
        .await
        .unwrap();
        assert!(refused.is_empty(), "{refused:?}");
        assert!(
            !fixture_dir.path().join("audio-subscribes").exists(),
            "retaining browser_audio on device screen over relay must not start host tabCapture"
        );
        drop(phone_inbox);

        // 3. Remote owner gets ready metadata, then live Opus frames pushed from the browser host.
        let (remote_inbox, mut remote_events) = kernel.feed();
        let refused = submit_watch_set_with_locality(
            &remote_inbox,
            vec![audio_watch.clone()],
            owner(),
            false,
        )
        .await
        .unwrap();
        assert!(refused.is_empty(), "{refused:?}");

        let (_, ready_body) = next_change(&mut remote_events).await;
        assert_eq!(ready_body["snapshot"]["data"]["kind"], "ready");
        assert_eq!(ready_body["snapshot"]["data"]["codec"], "opus");
        assert_eq!(ready_body["snapshot"]["data"]["sample_rate_hz"], 48_000);
        assert_eq!(ready_body["snapshot"]["data"]["channels"], 2);

        let opus_bytes = b"OpusTestPacket1347";
        let opus_b64 = base64::engine::general_purpose::STANDARD.encode(opus_bytes);
        std::fs::write(fixture_dir.path().join("audio-frame.b64"), &opus_b64).unwrap();
        let (_, frame_body) = next_change(&mut remote_events).await;
        assert_eq!(frame_body["snapshot"]["data"]["kind"], "frame");
        assert_eq!(frame_body["snapshot"]["data"]["codec"], "opus");
        assert_eq!(frame_body["snapshot"]["data"]["sample_rate_hz"], 48_000);
        assert_eq!(frame_body["snapshot"]["data"]["data_base64"], opus_b64);

        // 4. Retaining browser_audio in a replacement watch set keeps the same subscription without re-subscribing.
        let refused = submit_watch_set_with_locality(
            &remote_inbox,
            vec![audio_watch.clone(), watch("vault_status", None)],
            owner(),
            false,
        )
        .await
        .unwrap();
        assert!(refused.is_empty(), "{refused:?}");
        let subscribes =
            std::fs::read_to_string(fixture_dir.path().join("audio-subscribes")).unwrap();
        assert_eq!(
            subscribes.lines().count(),
            1,
            "retaining browser_audio across watch-set replacement must not re-subscribe"
        );

        // 5. Removing browser_audio immediately unsubscribes on the browser host.
        let refused = submit_watch_set_with_locality(&remote_inbox, vec![], owner(), false)
            .await
            .unwrap();
        assert!(refused.is_empty(), "{refused:?}");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while !fixture_dir.path().join("audio-unsubscribes").exists() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "removing browser_audio watch must call audio_unsubscribe on host"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        drop(remote_inbox);
    }

    #[tokio::test]
    async fn row_2272_remote_browser_audio_silences_host_speaker_unless_local_viewer_watches() {
        use base64::Engine as _;

        let kernel = Kernel::new();
        let runtime = kernel.router.runtime_state();
        let fixture_dir = crate::test_support::TestTempDir::new("browser-audio-r2272");
        runtime.install_kernel_browser_fixture(
            crate::session::DEFAULT_LOCAL_USER_ID,
            fixture_dir.path(),
        );

        let audio_watch = KernelResourceWatch {
            resource: "browser_audio".to_string(),
            params: json!({ "tab_id": "host-tab-fixture", "generation": 1 }),
            known_revision: None,
        };

        let phone_thumbprint = "phone-screen-r2272-thumbprint";
        runtime
            .device_services()
            .record_device_screen_thumbprint(phone_thumbprint);
        let device_screen =
            KernelCaller::for_relay_request(Some(chariox_relay::protocol::RelayCallerIdentity {
                realm_id: "test".into(),
                subject: "client-phone-kiosk".into(),
                subject_kind: chariox_relay::auth::RelaySubjectKind::Client,
                expires_at_ms: u64::MAX,
                token_id: None,
                user_id: Some(crate::session::DEFAULT_LOCAL_USER_ID.into()),
                public_key_thumbprint: Some(phone_thumbprint.into()),
            }));

        // 0. Local-only (device screen watching its own page): returns local_audio, ZERO host RPCs.
        let (own_inbox, mut own_events) = kernel.feed();
        let refused = submit_watch_set_with_locality(
            &own_inbox,
            vec![audio_watch.clone()],
            device_screen.clone(),
            false,
        )
        .await
        .unwrap();
        assert!(refused.is_empty(), "{refused:?}");
        let (_, own_body) = next_change(&mut own_events).await;
        assert_eq!(own_body["snapshot"]["data"]["kind"], "local_audio");
        assert!(!fixture_dir.path().join("audio-subscribes").exists());
        assert!(!fixture_dir.path().join("audio-speakers").exists());
        drop(own_inbox);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!fixture_dir.path().join("audio-speakers").exists());

        // 1. Remote-only viewer: subscribes with speaker=false so host speakers stay silent.
        let (remote_inbox, mut remote_events) = kernel.feed();
        let refused = submit_watch_set_with_locality(
            &remote_inbox,
            vec![audio_watch.clone()],
            owner(),
            false,
        )
        .await
        .unwrap();
        assert!(refused.is_empty(), "{refused:?}");
        let (_, ready_body) = next_change(&mut remote_events).await;
        assert_eq!(ready_body["snapshot"]["data"]["kind"], "ready");
        let subscribes =
            std::fs::read_to_string(fixture_dir.path().join("audio-subscribes")).unwrap();
        assert_eq!(
            subscribes.trim(),
            "subscribe speaker=false",
            "remote-only viewer must silence host speaker"
        );
        assert!(
            !fixture_dir.path().join("audio-speakers").exists(),
            "no audio_set_speaker needed before local viewer joins"
        );

        // 2. Local viewer joins while remote watches: turns host speaker ON without re-subscribing.
        let (local1_inbox, mut local1_events) = kernel.feed();
        let refused =
            submit_watch_set_with_locality(&local1_inbox, vec![audio_watch.clone()], owner(), true)
                .await
                .unwrap();
        assert!(refused.is_empty(), "{refused:?}");
        let (_, local1_body) = next_change(&mut local1_events).await;
        assert_eq!(local1_body["snapshot"]["data"]["kind"], "local_audio");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            let log = std::fs::read_to_string(fixture_dir.path().join("audio-speakers"))
                .unwrap_or_default();
            if log.lines().collect::<Vec<_>>() == ["speaker=true"] {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "local viewer join must send speaker=true; got {log:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        // 3. Second local viewer (device screen) joins, then first local viewer leaves: speaker stays ON.
        let (local2_inbox, mut local2_events) = kernel.feed();
        let refused = submit_watch_set_with_locality(
            &local2_inbox,
            vec![audio_watch.clone()],
            device_screen.clone(),
            false,
        )
        .await
        .unwrap();
        assert!(refused.is_empty(), "{refused:?}");
        assert_eq!(
            next_change(&mut local2_events).await.1["snapshot"]["data"]["kind"],
            "local_audio"
        );
        let refused = submit_watch_set_with_locality(&local1_inbox, vec![], owner(), true)
            .await
            .unwrap();
        assert!(refused.is_empty(), "{refused:?}");
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(
            std::fs::read_to_string(fixture_dir.path().join("audio-speakers"))
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            ["speaker=true"],
            "host speaker must stay on while another local viewer remains"
        );

        // 4. Last local viewer leaves while remote watches: turns host speaker OFF; Opus still streams.
        let refused =
            submit_watch_set_with_locality(&local2_inbox, vec![], device_screen.clone(), false)
                .await
                .unwrap();
        assert!(refused.is_empty(), "{refused:?}");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            let log = std::fs::read_to_string(fixture_dir.path().join("audio-speakers"))
                .unwrap_or_default();
            if log.lines().collect::<Vec<_>>() == ["speaker=true", "speaker=false"] {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "last local viewer leave must send speaker=false; got {log:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let opus_b64 = base64::engine::general_purpose::STANDARD.encode(b"OpusStillFlows2272");
        std::fs::write(fixture_dir.path().join("audio-frame.b64"), &opus_b64).unwrap();
        let (_, frame_body) = next_change(&mut remote_events).await;
        assert_eq!(frame_body["snapshot"]["data"]["kind"], "frame");
        assert_eq!(frame_body["snapshot"]["data"]["data_base64"], opus_b64);

        // 5. Remote leaves, then a local viewer opens BEFORE a new remote viewer joins:
        //    the new remote subscribe starts directly with speaker=true.
        let refused = submit_watch_set_with_locality(&remote_inbox, vec![], owner(), false)
            .await
            .unwrap();
        assert!(refused.is_empty(), "{refused:?}");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while !fixture_dir.path().join("audio-unsubscribes").exists() {
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let (local3_inbox, mut local3_events) = kernel.feed();
        submit_watch_set_with_locality(&local3_inbox, vec![audio_watch.clone()], owner(), true)
            .await
            .unwrap();
        assert_eq!(
            next_change(&mut local3_events).await.1["snapshot"]["data"]["kind"],
            "local_audio"
        );
        let (remote2_inbox, mut remote2_events) = kernel.feed();
        submit_watch_set_with_locality(&remote2_inbox, vec![audio_watch], owner(), false)
            .await
            .unwrap();
        assert_eq!(
            next_change(&mut remote2_events).await.1["snapshot"]["data"]["kind"],
            "ready"
        );
        assert_eq!(
            std::fs::read_to_string(fixture_dir.path().join("audio-subscribes"))
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            ["subscribe speaker=false", "subscribe speaker=true"],
            "remote subscribe while a local viewer is open must pass speaker=true"
        );

        drop(remote2_inbox);
        drop(local3_inbox);
        drop(local2_inbox);
        drop(local1_inbox);
        drop(remote_inbox);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn locked_screen_evicts_active_voice_conversation_watch_and_refuses_resubscribe() {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;

        let stand_in = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let stand_in_addr = stand_in.local_addr().unwrap();
        let (push_tx, mut push_rx) = mpsc::unbounded_channel::<Value>();
        stand_in.set_nonblocking(true).unwrap();
        let listener = tokio::net::TcpListener::from_std(stand_in).unwrap();
        let stand_in_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            loop {
                tokio::select! {
                    frame = ws.next() => {
                        if frame.is_none() {
                            break;
                        }
                    }
                    outgoing = push_rx.recv() => {
                        let Some(payload) = outgoing else { break };
                        if ws.send(Message::Text(payload.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });

        let workspace = crate::test_support::TestWorktree::new("feed-lock-voice");
        let mut session_id = String::new();
        let mut agent_id = String::new();
        let mut vault_path = String::new();
        let kernel = Kernel::with_config(
            |root| {
                let path = root.join("vault.json");
                crate::secret::create_chariox_encrypted_vault_for_test(
                    &path,
                    "synthetic-passphrase",
                )
                .unwrap();
                vault_path = path.display().to_string();
                crate::secret::unlock_chariox_encrypted_vault(
                    &path,
                    "synthetic-passphrase",
                    crate::secret::VaultUnlockLease::KernelShutdown,
                )
                .unwrap();
                let mut config = crate::DaemonConfig::for_tests();
                config.duplex_voice_endpoint_overrides_for_tests.insert(
                    crate::voice_capabilities::DuplexFront::OpenAiRealtime,
                    format!("ws://{stand_in_addr}/v1/realtime"),
                );
                config.user_config.credential_vault = crate::config::UserCredentialVaultConfig {
                    backend: crate::config::CredentialVaultBackend::CharioxEncrypted,
                    service: "feed-lock-voice".into(),
                    path: vault_path.clone(),
                    ..Default::default()
                };
                config
            },
            |app, _| {
                let (session, agent) = crate::app::KernelSessionService::new(app)
                    .create_session(workspace.session_request())
                    .unwrap();
                session_id = session.id().to_owned();
                agent_id = agent.id().to_owned();
            },
        );
        let vault = kernel.router.runtime_state().credential_vault_config();
        crate::secret::RuntimeSecretService::with_vault_config(Vec::new(), &vault)
            .unwrap()
            .set_vault_secret(
                &crate::voice_capabilities::duplex_vault_key(
                    crate::session::DEFAULT_LOCAL_USER_ID,
                    "openai",
                ),
                "synthetic-live-voice-key",
            )
            .unwrap();

        let phone_thumbprint = "phone-voice-lock-thumbprint";
        kernel
            .router
            .runtime_state()
            .device_services()
            .record_device_screen_thumbprint(phone_thumbprint);
        let device_screen =
            KernelCaller::for_relay_request(Some(chariox_relay::protocol::RelayCallerIdentity {
                realm_id: "test".into(),
                subject: "client-phone".into(),
                subject_kind: chariox_relay::auth::RelaySubjectKind::Client,
                expires_at_ms: u64::MAX,
                token_id: None,
                user_id: Some(crate::session::DEFAULT_LOCAL_USER_ID.into()),
                public_key_thumbprint: Some(phone_thumbprint.into()),
            }));
        let remote_owner =
            KernelCaller::for_relay_request(Some(chariox_relay::protocol::RelayCallerIdentity {
                realm_id: "test".into(),
                subject: "client-laptop".into(),
                subject_kind: chariox_relay::auth::RelaySubjectKind::Client,
                expires_at_ms: u64::MAX,
                token_id: None,
                user_id: Some(crate::session::DEFAULT_LOCAL_USER_ID.into()),
                public_key_thumbprint: Some("laptop-voice-thumbprint".into()),
            }));
        let terminal = kernel
            .router
            .local_terminal_caller(KernelCommandSource::LocalCli, "phone-terminal")
            .await;

        let set_pin = LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command: crate::local::DeviceCommand::Lock(crate::local::LockCommand::SetPin {
                current_pin: None,
                new_pin: crate::local::DevicePin::new("2580"),
            }),
        });
        kernel
            .router
            .dispatch(
                KernelCommand::from_local_request_with_caller(
                    "set-pin-voice",
                    KernelCommandSource::LocalCli,
                    terminal.clone(),
                    None,
                    None,
                    &set_pin,
                ),
                set_pin,
            )
            .await
            .unwrap();

        // Start a live conversation from the remote owner so it remains active when the phone
        // screen locks, proving the phone screen's own watch is evicted independently while the
        // remote owner keeps streaming.
        let start_req =
            LocalDaemonRequest::VoiceConversation(crate::local::VoiceConversationRequest {
                command: crate::local::VoiceConversationCommand::Start {
                    target: crate::local::VoiceConversationTarget {
                        session_id: session_id.clone(),
                        agent_id: agent_id.clone(),
                    },
                },
            });
        let mut start_cmd = KernelCommand::from_local_request_with_caller(
            "start-remote-voice",
            KernelCommandSource::RelayClient,
            remote_owner.clone(),
            None,
            None,
            &start_req,
        );
        start_cmd.same_computer = false;
        let crate::local::LocalDaemonResponse::VoiceConversation {
            result: crate::local::VoiceConversationResult::Conversation { conversation },
        } = kernel.router.dispatch(start_cmd, start_req).await.unwrap()
        else {
            panic!("expected started voice conversation");
        };

        let voice_watch = KernelResourceWatch {
            resource: crate::local::VOICE_CONVERSATION_RESOURCE.into(),
            params: json!({ "conversation_id": conversation.conversation_id }),
            known_revision: None,
        };
        let (phone_inbox, mut phone_events) = kernel.feed();
        let (laptop_inbox, mut laptop_events) = kernel.feed();
        let phone_refused = submit_watch_set(
            &phone_inbox,
            vec![area("lock", None), voice_watch.clone()],
            device_screen.clone(),
        )
        .await
        .unwrap();
        assert!(phone_refused.is_empty(), "{phone_refused:?}");
        let laptop_refused = submit_watch_set(
            &laptop_inbox,
            vec![voice_watch.clone()],
            remote_owner.clone(),
        )
        .await
        .unwrap();
        assert!(laptop_refused.is_empty(), "{laptop_refused:?}");

        // Drain initial snapshots: lock + voice Ready on phone, voice Ready on laptop.
        let mut phone_ready = false;
        for _ in 0..2 {
            let (_, body) = next_change(&mut phone_events).await;
            if body["snapshot"]["data"]["kind"] == "ready" {
                phone_ready = true;
            }
        }
        assert!(phone_ready);
        let (_, laptop_initial) = next_change(&mut laptop_events).await;
        assert_eq!(laptop_initial["snapshot"]["data"]["kind"], "ready");

        // Before lock: both phone and laptop receive downlink audio + caption frames.
        push_tx
            .send(json!({ "type": "response.output_audio.delta", "delta": "AQIDBA==" }))
            .unwrap();
        push_tx
            .send(json!({
                "type": "response.output_audio_transcript.done",
                "transcript": "Before lock caption."
            }))
            .unwrap();
        async fn wait_voice_caption(
            events: &mut mpsc::UnboundedReceiver<KernelEvent>,
            expected: &str,
        ) {
            let mut saw_audio = false;
            let mut saw_caption = false;
            tokio::time::timeout(Duration::from_secs(5), async {
                while !(saw_audio && saw_caption) {
                    let event = events.recv().await.expect("feed open");
                    if let KernelEvent::KernelResourceChanged { resource, body, .. } = event {
                        if resource != crate::local::VOICE_CONVERSATION_RESOURCE {
                            continue;
                        }
                        let raw = serde_json::to_value(&body).unwrap();
                        let kind = raw["snapshot"]["data"]["kind"].as_str();
                        if kind == Some("audio") {
                            saw_audio = true;
                        } else if kind == Some("caption")
                            && raw["snapshot"]["data"]["text"]
                                .as_str()
                                .is_some_and(|text| text.contains(expected))
                        {
                            saw_caption = true;
                        }
                    }
                }
            })
            .await
            .unwrap_or_else(|_| panic!("expected audio and caption `{expected}`"));
        }
        wait_voice_caption(&mut phone_events, "Before lock caption.").await;
        wait_voice_caption(&mut laptop_events, "Before lock caption.").await;

        // Engage the device screen lock mid-conversation.
        let lock_req = LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command: crate::local::DeviceCommand::Lock(crate::local::LockCommand::Lock),
        });
        kernel
            .router
            .dispatch(
                KernelCommand::from_local_request_with_caller(
                    "lock-mid-voice",
                    KernelCommandSource::LocalCli,
                    terminal,
                    None,
                    None,
                    &lock_req,
                ),
                lock_req,
            )
            .await
            .unwrap();
        // Wait for the lock snapshot on the phone feed so lock_changes has definitely fired.
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let event = phone_events.recv().await.expect("phone feed open");
                if let KernelEvent::KernelResourceChanged { resource, body, .. } = event {
                    let raw = serde_json::to_value(&body).unwrap();
                    if resource == "device_area"
                        && raw["snapshot"]["data"]["result"]["lock"]["locked"] == true
                    {
                        break;
                    }
                }
            }
        })
        .await
        .expect("phone feed should push locked snapshot");

        // After lock: emit more downlink audio and a secret caption.
        push_tx
            .send(json!({ "type": "response.output_audio.delta", "delta": "BQYHCA==" }))
            .unwrap();
        push_tx
            .send(json!({
                "type": "response.output_audio_transcript.done",
                "transcript": "SECRET_AFTER_LOCK"
            }))
            .unwrap();

        // Remote owner laptop still receives both the downlink audio and updated caption.
        wait_voice_caption(&mut laptop_events, "SECRET_AFTER_LOCK").await;

        // Locked phone screen MUST NOT receive any voice_conversation frames after lock.
        let leaked = tokio::time::timeout(Duration::from_millis(250), async {
            while let Some(event) = phone_events.recv().await {
                if let KernelEvent::KernelResourceChanged { resource, body, .. } = event {
                    if resource == crate::local::VOICE_CONVERSATION_RESOURCE {
                        return Some(serde_json::to_value(&body).unwrap());
                    }
                }
            }
            None
        })
        .await;
        assert!(
            !matches!(leaked, Ok(Some(_))),
            "locked device screen leaked voice_conversation frame after lock: {leaked:?}"
        );

        // Attempting to re-subscribe to voice_conversation while locked must be refused.
        let resub_refused = submit_watch_set(
            &phone_inbox,
            vec![area("lock", None), voice_watch],
            device_screen,
        )
        .await
        .unwrap();
        let codes: Vec<_> = resub_refused
            .iter()
            .map(|r| (r.resource.as_str(), r.code.as_str()))
            .collect();
        assert_eq!(
            codes,
            [(crate::local::VOICE_CONVERSATION_RESOURCE, "device_locked")]
        );

        let end_req =
            LocalDaemonRequest::VoiceConversation(crate::local::VoiceConversationRequest {
                command: crate::local::VoiceConversationCommand::End {
                    conversation_id: conversation.conversation_id,
                },
            });
        let mut end_cmd = KernelCommand::from_local_request_with_caller(
            "end-remote-voice",
            KernelCommandSource::RelayClient,
            remote_owner,
            None,
            None,
            &end_req,
        );
        end_cmd.same_computer = false;
        let _ = kernel.router.dispatch(end_cmd, end_req).await;
        stand_in_task.abort();
        let _ = crate::secret::lock_chariox_encrypted_vault(&vault_path);
    }
}

#[tokio::test]
async fn folder_syncs_watch_is_accepted_and_pushes_snapshot_on_change() {
    let kernel = Kernel::new();
    let (inbox, mut events) = kernel.feed();

    let refused = submit_watch_set(&inbox, vec![watch("folder_syncs", None)], owner())
        .await
        .unwrap();
    assert!(refused.is_empty(), "{refused:?}");

    let (rev1, body) = next_change(&mut events).await;
    assert_eq!(body["snapshot"]["data"]["syncs"], json!([]));

    // Holding the current revision is answered unchanged on reconnect.
    let (inbox2, mut events2) = kernel.feed();
    let refused2 = submit_watch_set(&inbox2, vec![watch("folder_syncs", Some(&rev1))], owner())
        .await
        .unwrap();
    assert!(refused2.is_empty(), "{refused2:?}");
    let (rev2, body2) = next_change(&mut events2).await;
    assert_eq!(rev2, rev1);
    assert_eq!(body2, json!({ "unchanged": {} }));

    drop(inbox);
    drop(events);
    drop(inbox2);
    drop(events2);
}

#[tokio::test]
async fn watching_folder_syncs_never_self_notifies_kernel_resource_changes() {
    let kernel = Kernel::new();
    let mut changes = kernel.router.kernel_resource_changes().subscribe();
    changes.borrow_and_update();

    let (inbox, mut events) = kernel.feed();
    let refused = submit_watch_set(&inbox, vec![watch("folder_syncs", None)], owner())
        .await
        .unwrap();
    assert!(refused.is_empty(), "{refused:?}");

    let (_rev, body) = next_change(&mut events).await;
    assert_eq!(body["snapshot"]["data"]["syncs"], json!([]));
    assert!(
        !changes.has_changed().unwrap(),
        "watching folder_syncs must never self-notify kernel_resource_changes"
    );

    drop(inbox);
    drop(events);
    kernel
        .router
        .runtime_state()
        .shutdown_cleanup()
        .await
        .unwrap();
}

fn command_type_for_request(request: &LocalDaemonRequest) -> String {
    KernelCommand::from_local_request_with_caller(
        "feed-contract-audit",
        KernelCommandSource::LocalCli,
        owner(),
        None,
        None,
        request,
    )
    .command_type
}

fn feed_resource_read_request(resource: &FeedResource) -> Option<LocalDaemonRequest> {
    // Exhaustive match (no wildcard) so every new FeedResource variant must be
    // covered by the self-notification contract test.
    match resource {
        FeedResource::VaultStatus => Some(LocalDaemonRequest::GetCredentialVaultStatus(
            GetCredentialVaultStatusRequest,
        )),
        FeedResource::VaultEntries => {
            Some(LocalDaemonRequest::ListCredentials(ListCredentialsRequest))
        }
        FeedResource::ProviderAccounts | FeedResource::ProviderAccountCopies => {
            Some(LocalDaemonRequest::ListProviderAccountProfiles(
                ListProviderAccountProfilesRequest { provider: None },
            ))
        }
        FeedResource::ArchivedRooms => Some(LocalDaemonRequest::ListArchivedSessions(
            crate::local::ListArchivedSessionsRequest,
        )),
        FeedResource::AppInstallations { session_id } => Some(
            LocalDaemonRequest::ListAppInstallations(ListAppInstallationsRequest {
                session_id: session_id.clone(),
                after: None,
                limit: Some(APP_INSTALLATION_PAGE),
            }),
        ),
        FeedResource::OwnerView => Some(LocalDaemonRequest::OwnerView(
            crate::local::OwnerViewRequest::Status {},
        )),
        FeedResource::PersonInbox => {
            Some(LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest))
        }
        FeedResource::PersonContacts => Some(first_contact_request()),
        FeedResource::PersonDoc => Some(LocalDaemonRequest::SyncPersonDoc(SyncPersonDocRequest {
            after: u64::MAX,
            entries: Vec::new(),
        })),
        FeedResource::MachineRoomResources { session_id } => Some(
            LocalDaemonRequest::GetMachineRoomResources(GetMachineRoomResourcesRequest {
                session_id: session_id.clone(),
            }),
        ),
        FeedResource::Calls => Some(LocalDaemonRequest::Call(crate::local::CallRequest {
            command: crate::local::CallCommand::Status,
        })),
        FeedResource::PaneFeed {
            session_id,
            agent_id,
        } => Some(LocalDaemonRequest::GetPaneFeed(GetPaneFeedRequest {
            session_id: session_id.clone(),
            agent_id: agent_id.clone(),
        })),
        FeedResource::DeviceAreas => Some(LocalDaemonRequest::Device(DeviceRequest {
            command: DeviceCommand::Areas,
        })),
        FeedResource::DeviceArea { area } => Some(LocalDaemonRequest::Device(DeviceRequest {
            command: DeviceCommand::status_of(*area),
        })),
        FeedResource::Messages => Some(LocalDaemonRequest::Messages(MessagesRequest {
            command: MessagesCommand::Status,
        })),
        FeedResource::AgentTexts => Some(LocalDaemonRequest::ListAppAgentRules(
            crate::local::AppWorkerRequest {
                installation_id: crate::runtime::state::agent_texts::AGENT_TEXTS_ID.into(),
            },
        )),
        FeedResource::FolderSyncs => Some(LocalDaemonRequest::ListFolderSyncs(
            ListFolderSyncsRequest {},
        )),
    }
}

fn extract_local_request_metadata_pairs(source: &str) -> Vec<(String, String)> {
    const PREFIX: &str = "LocalDaemonRequest::";
    let mut pairs = Vec::new();
    let mut cursor = 0;
    while let Some(rel) = source[cursor..].find(PREFIX) {
        let start = cursor + rel + PREFIX.len();
        let variant_end = source[start..]
            .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
            .map_or(source.len(), |offset| start + offset);
        let variant = &source[start..variant_end];
        let Some(arrow_rel) = source[variant_end..].find("=>") else {
            break;
        };
        let arm_start = variant_end + arrow_rel + 2;
        let arm_end = source[arm_start..]
            .find(PREFIX)
            .map_or(source.len(), |offset| arm_start + offset);
        let arm = &source[arm_start..arm_end];
        if !arm.contains("unreachable!") {
            let trimmed = arm.trim_start();
            if let Some(rest) = trimmed.strip_prefix('"') {
                if let Some(end) = rest.find('"') {
                    pairs.push((variant.to_string(), rest[..end].to_string()));
                }
            } else {
                let mut scan = arm;
                while let Some(pos) = scan.find("LocalRequestMetadata::new(\"") {
                    let after = &scan[pos + "LocalRequestMetadata::new(\"".len()..];
                    if let Some(end) = after.find('"') {
                        pairs.push((variant.to_string(), after[..end].to_string()));
                        scan = &after[end + 1..];
                    } else {
                        break;
                    }
                }
            }
        }
        cursor = variant_end;
    }
    pairs
}

#[test]
fn all_feed_resources_and_local_read_commands_never_signal_resource_changes() {
    // 1. Every FeedResource variant (and every DeviceArea) resolves to a read
    // command with `may_change_resources == false`.
    let mut resources = vec![
        FeedResource::VaultStatus,
        FeedResource::VaultEntries,
        FeedResource::ProviderAccounts,
        FeedResource::ProviderAccountCopies,
        FeedResource::ArchivedRooms,
        FeedResource::AppInstallations { session_id: None },
        FeedResource::OwnerView,
        FeedResource::PersonInbox,
        FeedResource::PersonDoc,
        FeedResource::PersonContacts,
        FeedResource::MachineRoomResources {
            session_id: "session-audit".into(),
        },
        FeedResource::Calls,
        FeedResource::PaneFeed {
            session_id: "session-audit".into(),
            agent_id: "agent-audit".into(),
        },
        FeedResource::DeviceAreas,
        FeedResource::Messages,
        FeedResource::AgentTexts,
        FeedResource::FolderSyncs,
    ];
    for area in DeviceArea::ALL {
        resources.push(FeedResource::DeviceArea { area });
    }
    for resource in &resources {
        if let Some(request) = feed_resource_read_request(resource) {
            let command_type = command_type_for_request(&request);
            assert!(
                !may_change_resources(&command_type),
                "FeedResource::{resource:?} dispatches `{command_type}`, which must not match may_change_resources()"
            );
        }
    }

    // 2. Folder-sync read vs mutating commands match the dot-separated contract.
    for read_req in [
        LocalDaemonRequest::ListFolderSyncs(ListFolderSyncsRequest {}),
        LocalDaemonRequest::GetFolderSyncStatus(crate::local::GetFolderSyncStatusRequest {
            sync_id: "sync-1".into(),
        }),
    ] {
        let command_type = command_type_for_request(&read_req);
        assert!(
            !may_change_resources(&command_type),
            "folder-sync read `{command_type}` must not match may_change_resources()"
        );
    }
    for write_req in [
        LocalDaemonRequest::CreateFolderSync(crate::local::CreateFolderSyncRequest {
            name: None,
            path: "/tmp/sync".into(),
            machines: Vec::new(),
            ignore_patterns: Vec::new(),
        }),
        LocalDaemonRequest::SetFolderSyncPaused(crate::local::SetFolderSyncPausedRequest {
            sync_id: "sync-1".into(),
            paused: true,
        }),
        LocalDaemonRequest::RemoveFolderSync(crate::local::RemoveFolderSyncRequest {
            sync_id: "sync-1".into(),
        }),
    ] {
        let command_type = command_type_for_request(&write_req);
        assert!(
            may_change_resources(&command_type),
            "folder-sync mutation `{command_type}` must signal kernel_resource_changes"
        );
    }

    // 3. Exhaustive audit of every LocalDaemonRequest mapping in local_request_metadata.rs:
    // no read-verb variant and no read-suffixed command name may match may_change_resources().
    const METADATA_SOURCE: &str =
        include_str!("../../base/src/runtime/command/local_request_metadata.rs");
    let pairs = extract_local_request_metadata_pairs(METADATA_SOURCE);
    assert!(
        pairs.len() >= 200,
        "expected >=200 LocalDaemonRequest metadata mappings, found {}",
        pairs.len()
    );

    const READ_VARIANT_PREFIXES: [&str; 15] = [
        "Get", "List", "Read", "Query", "Search", "Inspect", "Peek", "Browse", "Preview", "Stat",
        "Show", "Check", "Validate", "Observe", "Suggest",
    ];
    const READ_LIKE_SUFFIXES: [&str; 36] = [
        ".list",
        "_list",
        ".get",
        "_get",
        ".status",
        "_status",
        ".read",
        "_read",
        ".query",
        "_query",
        ".check",
        "_check",
        ".probe",
        "_probe",
        ".inspect",
        "_inspect",
        ".peek",
        "_peek",
        ".overview",
        "_overview",
        ".preview",
        "_preview",
        ".browse",
        "_browse",
        ".search",
        "_search",
        ".stat",
        "_stat",
        ".show",
        "_show",
        ".audit",
        "_audit",
        ".trace",
        "_trace",
        ".copy_offers",
        ".list_archived",
    ];

    for (variant, command_type) in &pairs {
        if READ_VARIANT_PREFIXES
            .iter()
            .any(|prefix| variant.starts_with(prefix))
        {
            assert!(
                !may_change_resources(command_type),
                "read LocalDaemonRequest::{variant} maps to `{command_type}`, which triggers may_change_resources()"
            );
        }
        if READ_LIKE_SUFFIXES
            .iter()
            .any(|suffix| command_type.ends_with(suffix))
        {
            assert!(
                !may_change_resources(command_type),
                "read-like command `{command_type}` (LocalDaemonRequest::{variant}) triggers may_change_resources()"
            );
        }
    }
}

#[tokio::test]
async fn row1435_auth_change_pushes_before_next_poll() {
    let kernel = Kernel::new();
    // Watching provider_accounts pushes immediately on registry auth_revision change without waiting 10s.
    let (inbox, mut events) = kernel.feed();
    let refused = submit_watch_set(&inbox, vec![watch("provider_accounts", None)], owner())
        .await
        .unwrap();
    assert!(refused.is_empty());
    let (first_rev, _) = next_change(&mut events).await;

    let registry = kernel
        .router
        .runtime_state()
        .provider_account_profile_registry()
        .clone();
    let default_claude = registry
        .list(crate::session::DEFAULT_LOCAL_USER_ID, Some("claude"))
        .unwrap()
        .into_iter()
        .find(|p| p.is_default)
        .expect("default claude profile");
    registry
        .mark_logged_out(
            crate::session::DEFAULT_LOCAL_USER_ID,
            "claude",
            &default_claude.profile_id,
        )
        .unwrap();

    let (second_rev, _) = tokio::time::timeout(Duration::from_secs(2), next_change(&mut events))
        .await
        .expect("provider_accounts must push immediately on auth_revision change");
    assert_ne!(first_rev, second_rev);
}

/// Row 1764: a browser host that plays what it is told and has a frame for whoever reads.
const SOUND_HOST: &str = r##"set -eu
state() { cat "$1/state" 2>/dev/null || echo stopped; }
told() { printf '{"id":%s,"ok":true,"result":{"state":"%s","position_ms":0,"duration_ms":30000,"signal":%s}}\n' "$2" "$(state "$1")" "$(cat "$1/signal" 2>/dev/null || echo 0)"; }
now() { printf '%s' "$2" > "$1/state"; printf '%s' "$(( $(cat "$1/signal" 2>/dev/null || echo 0) + 1 ))" > "$1/signal"; }
while IFS= read -r request; do
 printf '%s\n' "$request" >> "$1/requests.log"
 id=${request#*:}; id=${id%%,*}
 case "$request" in
  *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
  *'"action":"play"'*) now "$1" playing; told "$1" "$id" ;;
  *'"action":"pause"'*) now "$1" paused; told "$1" "$id" ;;
  *'"action":"wait"'*) ( sleep 0.05; told "$1" "$id" ) & ;;
  *'"action":"frames"'*) ( sleep 0.02; if test "$(state "$1")" = playing; then printf '{"id":%s,"ok":true,"result":{"listening":true,"frames":[{"seq":7,"codec":"opus","sample_rate_hz":48000,"channels":2,"duration_us":20000,"timestamp_us":0,"data_base64":"T3B1cw=="}]}}\n' "$id"; else printf '{"id":%s,"ok":true,"result":{"listening":false,"frames":[]}}\n' "$id"; fi ) & ;;
  *'"op":"start"'*) printf '{"id":%s,"ok":true,"result":{"generation":1,"tabs":[]}}\n' "$id" ;;
  *) printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
 esac
done
"##;

/// A machine whose browser host plays `one.wav`, with the folder it is in and what the App asks for.
fn kernel_with_a_song() -> (Kernel, crate::test_support::TestTempDir, Value) {
    let kernel = Kernel::new();
    let runtime = kernel.router.runtime_state();
    let me = crate::session::DEFAULT_LOCAL_USER_ID;
    let files = crate::test_support::TestTempDir::new("app-sound-feed");
    std::fs::write(files.path().join("one.wav"), "tone").unwrap();
    let script = files.path().join("host.sh");
    std::fs::write(&script, SOUND_HOST).unwrap();
    let user = runtime.provider_account_authority_owner_user_id(me);
    runtime
        .kernel_browser_host_for_test()
        .install_fixture_backend(&user, &script, files.path());
    let grant = runtime
        .app_control()
        .folder_grants()
        .grant_folder(
            me,
            "music",
            None,
            &files.path().to_string_lossy(),
            crate::local::AppFolderAccessMode::ReadOnly,
            1,
        )
        .unwrap()
        .grant_id;
    let play = json!({ "action": "play", "list": { "items": [
        { "id": "one", "title": "One", "line": "The Tones", "source": { "kind": "song", "grantId": grant, "path": "one.wav" } }
    ] } });
    (kernel, files, play)
}

#[tokio::test]
async fn row_1764_what_an_app_plays_is_heard_on_the_screen_the_person_used_and_on_no_other() {
    let (kernel, files, play) = kernel_with_a_song();
    let runtime = kernel.router.runtime_state();
    let me = crate::session::DEFAULT_LOCAL_USER_ID;

    let (stranger, _events) = kernel.feed();
    let refused = submit_watch_set(&stranger, vec![watch("app_sound", None)], collaborator())
        .await
        .unwrap();
    assert_eq!(refused[0].code, "app_sound_watch_refused");

    let (own, mut own_events) = kernel.feed();
    let watches = vec![watch("app_sound", None)];
    let refused = submit_watch_set_with_locality(&own, watches.clone(), owner(), true)
        .await
        .unwrap();
    assert!(refused.is_empty(), "{refused:?}");
    let kind = |body: &Value| body["snapshot"]["data"]["kind"].clone();
    assert_eq!(kind(&next_change(&mut own_events).await.1), "local_audio");

    let mut tablet = owner();
    tablet.client_id = Some("client-tablet".into());
    let (other, mut other_events) = kernel.feed();
    submit_watch_set(&other, watches.clone(), tablet)
        .await
        .unwrap();
    assert_eq!(kind(&next_change(&mut other_events).await.1), "idle");
    let (laptop, mut events) = kernel.feed();
    submit_watch_set(&laptop, watches.clone(), owner())
        .await
        .unwrap();
    assert_eq!(kind(&next_change(&mut events).await.1), "idle");

    // The terminal program on another computer writes last, but it has no sound.
    let mut terminal = owner();
    terminal.client_id = Some("client-terminal".into());
    for (id, writer) in [("laptop", owner()), ("terminal", terminal)] {
        let request = LocalDaemonRequest::ListSessions(crate::local::ListSessionsRequest);
        runtime.note_sound_place(&KernelCommand::from_local_request_with_caller(
            id,
            KernelCommandSource::RelayClient,
            writer,
            None,
            None,
            &request,
        ));
    }
    let play = serde_json::from_value(play).unwrap();
    let status = runtime.app_sound(me, "music", play).await.unwrap();
    assert_eq!(status["state"], "playing", "{status}");
    let requests = || std::fs::read_to_string(files.path().join("requests.log")).unwrap();
    assert!(
        requests().contains("\"listener\":true"),
        "never on this machine's speaker: {}",
        requests()
    );
    let (_, frame) = next_change(&mut events).await;
    assert_eq!(frame["snapshot"]["data"]["kind"], "frame");
    assert_eq!(frame["snapshot"]["data"]["data_base64"], "T3B1cw==");

    let pause = serde_json::from_value(json!({ "action": "pause" })).unwrap();
    runtime.app_sound(me, "music", pause).await.unwrap();
    while kind(&next_change(&mut events).await.1) != "idle" {}
    for (screen, events) in [("tablet", &mut other_events), ("own", &mut own_events)] {
        while let Ok(event) = events.try_recv() {
            assert!(
                !matches!(event, KernelEvent::KernelResourceChanged { .. }),
                "{screen} stays silent: {event:?}"
            );
        }
    }
}

/// Row 1764: the locked screen of this device names what plays here and pauses it without a PIN. No other screen
/// and no agent is told or can press there.
#[tokio::test]
async fn row_1764_the_locked_screen_of_this_device_shows_and_pauses_what_plays_here() {
    use crate::local::{DeviceCommand, DevicePin, DeviceRequest, LockCommand};
    let (kernel, files, play) = kernel_with_a_song();
    let runtime = kernel.router.runtime_state();
    let me = crate::session::DEFAULT_LOCAL_USER_ID;
    runtime
        .device_services()
        .record_device_screen_thumbprint("phone-screen-sound-test");
    let mut phone = owner();
    phone.client_id = Some("client-phone".into());
    phone.public_key_thumbprint = Some("phone-screen-sound-test".into());
    let desk = kernel
        .router
        .local_terminal_caller(KernelCommandSource::LocalCli, "desk")
        .await;
    let asked = std::cell::Cell::new(0);
    let ask = |command: LockCommand, caller: KernelCaller| {
        asked.set(asked.get() + 1);
        let id = format!("lock-request-{}", asked.get());
        let source = if caller.caller_id.starts_with("local-terminal:") {
            KernelCommandSource::LocalCli
        } else {
            KernelCommandSource::RelayClient
        };
        let router = Arc::clone(&kernel.router);
        async move {
            let request = LocalDaemonRequest::Device(DeviceRequest {
                command: DeviceCommand::Lock(command),
            });
            let command = KernelCommand::from_local_request_with_caller(
                id, source, caller, None, None, &request,
            );
            router.dispatch(command, request).await.map(|reply| {
                serde_json::to_value(reply).unwrap()["Device"]["result"]["lock"].clone()
            })
        }
    };
    let pin = || DevicePin::new("2580");
    let set = LockCommand::SetPin {
        current_pin: None,
        new_pin: pin(),
    };
    ask(set, desk.clone()).await.unwrap();

    let play = serde_json::from_value(play).unwrap();
    let status = runtime.app_sound(me, "music", play).await.unwrap();
    assert_eq!(status["state"], "playing", "{status}");
    let open = ask(LockCommand::Status, phone.clone()).await.unwrap();
    assert!(open.get("sound").is_none(), "not locked: {open}");
    ask(LockCommand::Lock, desk.clone()).await.unwrap();

    let (screen, mut events) = kernel.feed();
    let lock_area = KernelResourceWatch {
        params: json!({ "area": "lock" }),
        ..watch("device_area", None)
    };
    submit_watch_set(&screen, vec![lock_area], phone.clone())
        .await
        .unwrap();
    let sound = |body: Value| body["snapshot"]["data"]["result"]["lock"]["sound"].clone();
    let shown = |playing: bool| json!({ "title": "One", "line": "The Tones", "playing": playing });
    assert_eq!(sound(next_change(&mut events).await.1), shown(true));

    ask(LockCommand::PauseSound, phone.clone()).await.unwrap();
    assert_eq!(sound(next_change(&mut events).await.1), shown(false));
    let requests = std::fs::read_to_string(files.path().join("requests.log")).unwrap();
    assert!(requests.contains("\"action\":\"pause\""), "{requests}");
    ask(LockCommand::ResumeSound, phone.clone()).await.unwrap();
    assert_eq!(sound(next_change(&mut events).await.1), shown(true));

    // The owner's laptop: not told by the lock state, and its press is refused.
    let elsewhere = ask(LockCommand::Status, owner()).await.unwrap();
    assert_eq!(elsewhere["locked"], true);
    assert!(elsewhere.get("sound").is_none(), "{elsewhere}");
    let refused = ask(LockCommand::PauseSound, owner()).await.unwrap_err();
    assert!(
        refused.to_string().contains("own screen"),
        "in plain words: {refused}"
    );
    let still = ask(LockCommand::Status, phone.clone()).await.unwrap();
    assert_eq!(still["sound"], shown(true));

    ask(LockCommand::Unlock { pin: pin() }, desk).await.unwrap();
    let unlocked = ask(LockCommand::Status, phone).await.unwrap();
    assert_eq!(unlocked["locked"], false);
    assert!(unlocked.get("sound").is_none(), "{unlocked}");
}

#[tokio::test]
async fn row_2121_a_cloud_page_that_reloads_with_a_new_key_keeps_its_music_and_another_tab_does_not(
) {
    let (kernel, _files, play) = kernel_with_a_song();
    let runtime = kernel.router.runtime_state();
    let me = crate::session::DEFAULT_LOCAL_USER_ID;

    let app_sound_tab = |tab: &str| KernelResourceWatch {
        params: json!({ "tab": tab }),
        ..watch("app_sound", None)
    };
    async fn next_sound_event(events: &mut mpsc::UnboundedReceiver<KernelEvent>) -> (Value, Value) {
        loop {
            let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
                .await
                .expect("a kernel_resource_changed event in time")
                .expect("the feed is running");
            if let KernelEvent::KernelResourceChanged {
                resource,
                params,
                body,
                ..
            } = event
            {
                assert_eq!(resource, "app_sound");
                return (params, serde_json::to_value(body).unwrap());
            }
        }
    }

    // Invalid params are refused cleanly.
    let (bad_feed, _bad_events) = kernel.feed();
    for bad in [
        json!({ "extra": true }),
        json!({ "tab": "" }),
        json!({ "tab": "bad tab!" }),
        json!({ "tab": 42 }),
        json!({ "tab": "a".repeat(129) }),
    ] {
        let refused = submit_watch_set(
            &bad_feed,
            vec![KernelResourceWatch {
                params: bad.clone(),
                ..watch("app_sound", None)
            }],
            owner(),
        )
        .await
        .unwrap();
        assert_eq!(refused.len(), 1, "expected refusal for {bad}");
        assert_eq!(refused[0].code, "app_sound_watch_refused");
    }

    let mut tab1_before = owner();
    tab1_before.client_id = Some("cloud-page-1".into());
    let mut tab2 = owner();
    tab2.client_id = Some("cloud-page-other".into());

    let (tab2_feed, mut tab2_events) = kernel.feed();
    let refused = submit_watch_set(&tab2_feed, vec![app_sound_tab("tab-beta")], tab2)
        .await
        .unwrap();
    assert!(refused.is_empty(), "{refused:?}");
    let (params, body) = next_sound_event(&mut tab2_events).await;
    assert_eq!(params, json!({ "tab": "tab-beta" }));
    assert_eq!(body["snapshot"]["data"]["kind"], "idle");

    let (tab1_old_feed, mut tab1_old_events) = kernel.feed();
    let refused = submit_watch_set(
        &tab1_old_feed,
        vec![app_sound_tab("tab-alpha")],
        tab1_before.clone(),
    )
    .await
    .unwrap();
    assert!(refused.is_empty(), "{refused:?}");
    let (params, body) = next_sound_event(&mut tab1_old_events).await;
    assert_eq!(params, json!({ "tab": "tab-alpha" }));
    assert_eq!(body["snapshot"]["data"]["kind"], "idle");

    let request = LocalDaemonRequest::ListSessions(crate::local::ListSessionsRequest);
    runtime.note_sound_place(&KernelCommand::from_local_request_with_caller(
        "cloud-page-1-used",
        KernelCommandSource::RelayClient,
        tab1_before,
        None,
        None,
        &request,
    ));
    let play = serde_json::from_value(play).unwrap();
    let status = runtime.app_sound(me, "music", play).await.unwrap();
    assert_eq!(status["state"], "playing", "{status}");

    let (params, frame) = next_sound_event(&mut tab1_old_events).await;
    assert_eq!(params, json!({ "tab": "tab-alpha" }));
    assert_eq!(frame["snapshot"]["data"]["kind"], "frame");
    assert_eq!(frame["snapshot"]["data"]["data_base64"], "T3B1cw==");

    // Cloud page reloads: old feed drops and a new keypair connects with the same tab id.
    drop(tab1_old_feed);
    drop(tab1_old_events);

    let mut tab1_after = owner();
    tab1_after.client_id = Some("cloud-page-2".into());
    let (tab1_new_feed, mut tab1_new_events) = kernel.feed();
    let refused = submit_watch_set(&tab1_new_feed, vec![app_sound_tab("tab-alpha")], tab1_after)
        .await
        .unwrap();
    assert!(refused.is_empty(), "{refused:?}");
    let (params, initial) = next_sound_event(&mut tab1_new_events).await;
    assert_eq!(params, json!({ "tab": "tab-alpha" }));
    assert_eq!(initial["snapshot"]["data"]["kind"], "idle");
    let (params, frame) = next_sound_event(&mut tab1_new_events).await;
    assert_eq!(params, json!({ "tab": "tab-alpha" }));
    assert_eq!(frame["snapshot"]["data"]["kind"], "frame");
    assert_eq!(frame["snapshot"]["data"]["data_base64"], "T3B1cw==");

    // Another tab never gets the frames.
    while let Ok(event) = tab2_events.try_recv() {
        assert!(
            !matches!(event, KernelEvent::KernelResourceChanged { .. }),
            "another tab stays silent: {event:?}"
        );
    }
}

#[tokio::test]
async fn row2068_agent_texts_feed_pushes_on_change_from_other_client_or_agent() {
    let kernel = Kernel::new();
    let mut changes = kernel.router.kernel_resource_changes().subscribe();
    changes.borrow_and_update();

    let (inbox, mut events) = kernel.feed();
    let refused_init = submit_watch_set(&inbox, vec![watch("agent_texts", None)], owner())
        .await
        .unwrap();
    assert_eq!(refused_init, Vec::new());
    let switch_in = |body: Value| {
        body["snapshot"]["data"]["groups"][0]["value"]
            .as_str()
            .map(str::to_owned)
    };
    let (rev1, body1) = next_change(&mut events).await;
    assert_eq!(switch_in(body1).as_deref(), Some("allow"));
    assert!(
        !changes.has_changed().unwrap(),
        "watching agent_texts must never self-notify kernel_resource_changes"
    );

    // Re-watching with the known revision answers unchanged.
    let (inbox2, mut events2) = kernel.feed();
    let refused = submit_watch_set(&inbox2, vec![watch("agent_texts", Some(&rev1))], owner())
        .await
        .unwrap();
    assert_eq!(refused, Vec::new());
    let (rev2, body2) = next_change(&mut events2).await;
    assert_eq!(rev2, rev1);
    assert!(
        body2.get("unchanged").is_some(),
        "expected unchanged: {body2}"
    );

    // Changing Send texts from another device pushes immediately to open watchers.
    let set_switch = |value: crate::durable_state::app_agent_rules::AgentSwitch,
                      caller: KernelCaller,
                      id: &'static str| {
        let router = Arc::clone(&kernel.router);
        async move {
            let request =
                LocalDaemonRequest::SetAppAgentRule(crate::local::SetAppAgentRuleRequest {
                    installation_id: crate::runtime::state::agent_texts::AGENT_TEXTS_ID.into(),
                    change: crate::local::AppAgentRuleChange::Switch {
                        group: "send".into(),
                        value,
                    },
                });
            let command = KernelCommand::from_local_request_with_caller(
                id.to_owned(),
                KernelCommandSource::RelayClient,
                caller,
                None,
                None,
                &request,
            );
            router.dispatch(command, request).await
        }
    };
    set_switch(
        crate::durable_state::app_agent_rules::AgentSwitch::Ask,
        owner(),
        "row2068-other-device",
    )
    .await
    .unwrap();
    let (_, body_ask) = next_change(&mut events).await;
    assert_eq!(switch_in(body_ask).as_deref(), Some("ask"));

    // An agent tightening Send texts to Off also pushes immediately without polling.
    let mut agent_caller = owner();
    agent_caller.caller_kind = crate::runtime::command::KernelCallerKind::Metaagent;
    set_switch(
        crate::durable_state::app_agent_rules::AgentSwitch::Off,
        agent_caller,
        "row2068-agent-tighten",
    )
    .await
    .unwrap();
    let (_, body_off) = next_change(&mut events).await;
    assert_eq!(switch_in(body_off).as_deref(), Some("off"));

    // A non-owner collaborator cannot watch agent_texts.
    let (other_inbox, _) = kernel.feed();
    let refused_other = submit_watch_set(
        &other_inbox,
        vec![watch("agent_texts", None)],
        collaborator(),
    )
    .await
    .unwrap();
    assert_eq!(refused_other.len(), 1);
    drop(inbox);
    drop(inbox2);
}
