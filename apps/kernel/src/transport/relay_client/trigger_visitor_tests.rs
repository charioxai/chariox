use std::sync::atomic::AtomicU64;
use std::sync::Arc;

use chariox_relay::protocol::RelayEnvelope;

use super::super::daemon_requests::handle_daemon_request;
use super::*;
use crate::runtime::terminal_pairings::public_key_thumbprint;
use crate::runtime_transport::command_cache::CommandResultCache;
use crate::transport::relay_crypto;

const REALM: &str = "owners-realm";

/// A kernel linked to Cloud, with one agent that has an address; the visitor is a browser with a
/// key it made itself.
struct Address {
    router: Arc<CommandRouter>,
    session: String,
    trigger: String,
    key: String,
}

impl Address {
    fn open(open: bool) -> Self {
        Self::linked_to(Some(REALM), open)
    }

    fn linked_to(realm: Option<&str>, open: bool) -> Self {
        let mut config = crate::DaemonConfig::for_tests();
        config.relay_url = None;
        config.cloud_relay = realm.map(|realm| crate::config::PersistedCloudRelayProfile {
            realm_id: realm.into(),
            user_id: "local".into(),
            relay_url: "wss://relay.example.test".into(),
            ..Default::default()
        });
        let mut app = crate::DaemonApp::bootstrap(config).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace",
                "worktree",
            ))
            .unwrap();
        let trigger = {
            let mut sessions = app.sessions_mut();
            let trigger = sessions
                .create_agent_http_trigger(
                    session.id(),
                    agent.id(),
                    "local",
                    std::num::NonZeroU16::new(32150).unwrap(),
                    crate::session::AgentHttpOptions::from_request(Default::default()).unwrap(),
                    crate::session::AgentTriggerBusyPolicy::Queue,
                    Some("OWNER-INSTRUCTION".into()),
                )
                .unwrap()
                .id()
                .to_string();
            sessions
                .open_agent_trigger_to_everybody(session.id(), &trigger, open, None)
                .unwrap();
            trigger
        };
        Self {
            session: session.id().to_string(),
            router: Arc::new(CommandRouter::with_interactive_capacity(
                Arc::new(tokio::sync::Mutex::new(app)),
                8,
            )),
            trigger,
            key: relay_crypto::generate_private_key_base64(),
        }
    }

    /// What the relay made of Cloud's ticket for this address and this browser's key.
    fn ticket(&self) -> RelayCallerIdentity {
        let public_key = relay_crypto::public_key_from_private_key_base64(&self.key).unwrap();
        RelayCallerIdentity {
            realm_id: REALM.into(),
            subject: format!("agent-trigger:{}:{}", self.session, self.trigger),
            subject_kind: RelaySubjectKind::Visitor,
            expires_at_ms: u64::MAX,
            token_id: Some("ticket".into()),
            user_id: None,
            public_key_thumbprint: Some(public_key_thumbprint(&public_key)),
        }
    }

    async fn send(
        &self,
        ticket: RelayCallerIdentity,
        message: serde_json::Value,
    ) -> Result<serde_json::Value, RelayError> {
        let kernel =
            relay_crypto::public_key_from_private_key_base64(&self.router.relay_private_key())
                .unwrap();
        let encrypted = relay_crypto::encrypt_payload_for_peer(
            &self.key,
            &kernel,
            message.to_string().as_bytes(),
        )
        .unwrap();
        let outcome = handle_daemon_request(
            &self.router,
            &AtomicU64::new(1),
            Some(ticket),
            encrypted,
            &Arc::new(CommandResultCache::default()),
            &Default::default(),
            None,
        )
        .await;
        if let Some(error) = outcome.error {
            return Err(error);
        }
        let answer = relay_crypto::decrypt_payload_for_private_key(
            &self.key,
            &outcome.encrypted_response.expect("an answer"),
        )
        .unwrap();
        Ok(serde_json::from_slice(&answer.plaintext).unwrap())
    }

    fn first_visit(&self) -> serde_json::Value {
        serde_json::json!({ "request": { "OpenAgentTriggerVisitor": {
            "session_id": self.session, "trigger_id": self.trigger } } })
    }

    fn page(&self) -> serde_json::Value {
        serde_json::json!({ "request": { "ReadAgentTriggerTranscript": {
            "session_id": self.session, "trigger_id": self.trigger } } })
    }
}

fn code(answer: Result<serde_json::Value, RelayError>) -> String {
    match answer {
        Ok(answer) => format!("answered: {answer}"),
        Err(error) => error.code,
    }
}

#[tokio::test]
async fn a_stranger_with_a_valid_ticket_opens_the_address_and_reads_an_empty_page() {
    let address = Address::open(true);
    let answer = address
        .send(address.ticket(), address.first_visit())
        .await
        .unwrap();
    assert!(
        answer.to_string().contains("AgentTriggerVisitorOpened"),
        "{answer}"
    );
    let page = address
        .send(address.ticket(), address.page())
        .await
        .unwrap();
    assert!(
        page.to_string().contains("AgentTriggerTranscript"),
        "{page}"
    );
    assert!(!page.to_string().contains("OWNER-INSTRUCTION"), "{page}");
}

#[tokio::test]
async fn a_ticket_that_is_not_this_browsers_own_is_refused() {
    let address = Address::open(true);
    let good = address.ticket();
    let stranger = relay_crypto::public_key_from_private_key_base64(
        &relay_crypto::generate_private_key_base64(),
    )
    .unwrap();
    let cases = [
        (
            "another browser's key",
            RelayCallerIdentity {
                public_key_thumbprint: Some(public_key_thumbprint(&stranger)),
                ..good.clone()
            },
            "unauthorized",
        ),
        (
            "no key",
            RelayCallerIdentity {
                public_key_thumbprint: None,
                ..good.clone()
            },
            "unauthorized",
        ),
        (
            "expired",
            RelayCallerIdentity {
                expires_at_ms: 1,
                ..good.clone()
            },
            "unauthorized",
        ),
        (
            "a ticket that names the owner",
            RelayCallerIdentity {
                user_id: Some("local".into()),
                ..good.clone()
            },
            "authorization_denied",
        ),
        (
            "a ticket for no address",
            RelayCallerIdentity {
                subject: "client-1".into(),
                ..good.clone()
            },
            "authorization_denied",
        ),
        (
            "a ticket for another address",
            RelayCallerIdentity {
                subject: format!("agent-trigger:{}:other", address.session),
                ..good.clone()
            },
            "authorization_denied",
        ),
        (
            "another account's ticket",
            RelayCallerIdentity {
                realm_id: "another-realm".into(),
                ..good.clone()
            },
            "authorization_denied",
        ),
    ];
    for (name, ticket, expected) in cases {
        assert_eq!(
            code(address.send(ticket, address.first_visit()).await),
            expected,
            "{name}"
        );
    }
}

#[tokio::test]
async fn a_kernel_without_cloud_answers_no_visitor() {
    let address = Address::linked_to(None, true);
    assert_eq!(
        code(address.send(address.ticket(), address.first_visit()).await),
        "authorization_denied"
    );
}

#[tokio::test]
async fn whatever_else_a_visitor_sends_is_refused() {
    let address = Address::open(true);
    let (session, trigger) = (&address.session, &address.trigger);
    let request = |request: serde_json::Value| serde_json::json!({ "request": request });
    let mut on_behalf = address.first_visit();
    on_behalf["on_behalf_of"] =
        serde_json::json!({ "origin_kernel": "k", "grant_id": "g", "harness": "h" });
    let program = serde_json::json!({ "InvokeAgentTrigger": {
        "session_id": session, "trigger_id": trigger, "input": { "prompt": "hello" } } });
    for (name, message) in [
        ("on somebody's behalf", on_behalf),
        ("a program's request", request(program.clone())),
        ("the same without an envelope", program),
        (
            "machine state",
            request(serde_json::json!({ "GetDaemonHealth": null })),
        ),
        (
            "secrets",
            request(serde_json::json!({ "ListCredentials": null })),
        ),
        (
            "the Room",
            request(serde_json::json!({ "GetSessionState": { "session_id": session } })),
        ),
        (
            "the switch",
            request(serde_json::json!({ "UpdateAgentTrigger": {
                "session_id": session, "trigger_id": trigger, "open_to_everybody": true } })),
        ),
        (
            "a direct terminal connection",
            serde_json::json!({ "local_terminal_connect": {} }),
        ),
        (
            "a direct browser connection",
            serde_json::json!({ "local_browser_connect": { "offer": "v=0" } }),
        ),
    ] {
        let refused = code(address.send(address.ticket(), message).await);
        assert_eq!(refused, "authorization_denied", "{name}");
    }
}

#[tokio::test]
async fn a_closed_address_and_a_missing_one_give_the_same_answer() {
    let closed = Address::open(false);
    let answer = closed
        .send(closed.ticket(), closed.first_visit())
        .await
        .unwrap_err();
    let missing = Address {
        trigger: "no-such-trigger".into(),
        ..Address::open(true)
    };
    let other = missing
        .send(missing.ticket(), missing.first_visit())
        .await
        .unwrap_err();
    assert_eq!(answer.code, "visitor_request_refused");
    assert_eq!((answer.code, answer.message), (other.code, other.message));
}

#[tokio::test]
async fn a_visitor_listens_to_nothing() {
    use super::super::events::RelayEventRuntime;
    use super::super::subscriptions::{
        handle_relay_subscribe_with_locality, RelaySubscriptionTasks,
    };
    use super::super::RelayOutgoingSender;

    let address = Address::open(true);
    let tasks: RelaySubscriptionTasks = Default::default();
    let events = Arc::new(RelayEventRuntime::for_tests(8));
    let public_key = relay_crypto::public_key_from_private_key_base64(&address.key).unwrap();
    for scope in [
        None,
        Some("room_list"),
        Some(crate::transport::kernel_resource_feed::KERNEL_RESOURCES_SUBSCRIPTION_SCOPE),
        Some(chariox_relay::frame_transport::DISPLAY_EVENT_SCOPE),
        Some(chariox_relay::frame_transport::DISPLAY_RESUME_SCOPE),
    ] {
        let (outgoing, mut replies, _events) = RelayOutgoingSender::channel(8);
        handle_relay_subscribe_with_locality(
            &address.router,
            &outgoing,
            &tasks,
            &events,
            "request".into(),
            "subscription".into(),
            address.session.clone(),
            "attachment".into(),
            Some(address.ticket()),
            public_key.clone(),
            scope.map(str::to_string),
            None,
            None,
            false,
        )
        .await
        .unwrap();
        let Some(RelayEnvelope::DaemonResponse {
            error: Some(error), ..
        }) = replies.recv().await
        else {
            panic!("{scope:?} was not refused")
        };
        assert_eq!(error.code, "authorization_denied", "{scope:?}");
        assert!(tasks.lock().await.is_empty(), "{scope:?}");
    }
}

/// Nothing outside this file answers a visitor. Should its identity ever reach the code that serves
/// the owner's clients, it stands for nobody there.
#[test]
fn a_visitors_identity_is_nobodys_client() {
    let identity = Address::open(true).ticket();
    let caller = KernelCaller::for_relay_request(Some(identity.clone()));
    assert_eq!(caller.user_id.as_deref(), Some("public-visitor"));
    assert_eq!(caller.client_id, None);
    assert_eq!(
        crate::runtime::command::relay_connection_class(Some(&identity)),
        crate::local::KernelConnectionClass::Unauthenticated
    );
}

/// Finding 1 (#4171 P2 + rule 12): the owner and the owner's own agent may open or close an
/// agent's public address, while a Room collaborator with Full collaboration is refused.
#[tokio::test]
async fn only_the_owner_or_their_agent_opens_an_address_while_room_collaborator_is_refused() {
    use crate::local::{
        CreateSessionInviteRequest, JoinSessionInviteRequest, KernelConnectionClass,
        LocalDaemonResponse,
    };
    use crate::session::CollaborationLevel;
    let address = Address::open(false);
    let invite_req = LocalDaemonRequest::CreateSessionInvite(CreateSessionInviteRequest {
        session_id: address.session.clone(),
        expires_in_ms: None,
        max_uses: Some(1),
        collaboration_level: CollaborationLevel::Full,
    });
    let invite_cmd =
        KernelCommand::from_local_request("create-collab-invite", None, None, &invite_req);
    let LocalDaemonResponse::SessionInviteCreated { invite, .. } = address
        .router
        .dispatch(invite_cmd, invite_req)
        .await
        .expect("owner must create Full collaborator invite")
    else {
        panic!("expected SessionInviteCreated");
    };
    let join_req = LocalDaemonRequest::JoinSessionInvite(JoinSessionInviteRequest {
        invite_token: invite.invite_token,
        user_id: "collaborator".into(),
    });
    let join_cmd = KernelCommand::from_local_request("join-collab-invite", None, None, &join_req);
    address
        .router
        .dispatch(join_cmd, join_req)
        .await
        .expect("collaborator must join Room with Full collaboration");
    let ask = |source: KernelCommandSource,
               class: Option<KernelConnectionClass>,
               user_id: Option<&str>,
               open: bool| {
        let mut caller = KernelCaller::for_source(&source);
        caller.connection_class = class;
        caller.user_id = user_id.map(str::to_string);
        let request =
            LocalDaemonRequest::UpdateAgentTrigger(crate::local::UpdateAgentTriggerRequest {
                session_id: address.session.clone(),
                trigger_id: address.trigger.clone(),
                busy_policy: None,
                prompt: None,
                enabled: None,
                new_key: false,
                open_to_everybody: Some(open),
                visitor_access: None,
            });
        let command = KernelCommand::from_local_request_with_caller(
            uuid::Uuid::new_v4().to_string(),
            source,
            caller,
            None,
            None,
            &request,
        );
        let router = Arc::clone(&address.router);
        async move {
            match router.dispatch(command, request).await {
                Ok(LocalDaemonResponse::AgentTriggerUpdated { trigger, .. }) => {
                    Ok(trigger.open_to_everybody())
                }
                Ok(other) => panic!("{other:?}"),
                Err(error) => Err(error),
            }
        }
    };

    // Room collaborator with Full collaboration must be refused (OwnershipAccessDenied).
    let collab_err = ask(
        KernelCommandSource::RelayClient,
        Some(KernelConnectionClass::Terminal),
        Some("collaborator"),
        true,
    )
    .await
    .expect_err("Full collaborator must not open the owner's agent to everybody");
    assert!(
        matches!(
            collab_err,
            crate::error::DaemonError::OwnershipAccessDenied { .. }
        ),
        "expected OwnershipAccessDenied, got {collab_err:?}"
    );
    let stored = address
        .router
        .runtime_state()
        .owned
        .session_snapshot(&address.session)
        .unwrap();
    assert!(
        !stored.agent_triggers()[0].open_to_everybody(),
        "collaborator refusal must leave open_to_everybody off"
    );

    // Owner at their own client may open and close.
    assert!(ask(
        KernelCommandSource::LocalIpc,
        Some(KernelConnectionClass::Terminal),
        None,
        true,
    )
    .await
    .unwrap());
    assert!(!ask(
        KernelCommandSource::LocalIpc,
        Some(KernelConnectionClass::Terminal),
        None,
        false,
    )
    .await
    .unwrap());

    // Rule 12: the owner's own agent may also open and close when the owner asks.
    assert!(ask(
        KernelCommandSource::LocalIpc,
        Some(KernelConnectionClass::KernelAgent),
        None,
        true,
    )
    .await
    .unwrap());
    assert!(!ask(
        KernelCommandSource::LocalIpc,
        Some(KernelConnectionClass::KernelAgent),
        None,
        false,
    )
    .await
    .unwrap());
}

/// Review #4674 P1: a public visitor's transcript (with or without a visitor token, and via resend)
/// must never carry the trigger's secret local HTTP ingress key (`page.ingress_id`).
#[tokio::test]
async fn visitor_transcript_and_resend_never_leak_owner_ingress_id() {
    let worktree = crate::test_support::TestWorktree::new("visitor_ingress_resend");
    let mut config = crate::DaemonConfig::for_tests();
    config.relay_url = None;
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        realm_id: REALM.into(),
        user_id: "local".into(),
        relay_url: "wss://relay.example.test".into(),
        ..Default::default()
    });
    let mut app = crate::DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let provider_run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .expect("dev-stub provider launch should succeed");
    app.update_provider_run_projection(provider_run);
    let trigger = {
        let mut sessions = app.sessions_mut();
        let trigger = sessions
            .create_agent_http_trigger(
                session.id(),
                agent.id(),
                "local",
                std::num::NonZeroU16::new(32152).unwrap(),
                crate::session::AgentHttpOptions::from_request(Default::default()).unwrap(),
                crate::session::AgentTriggerBusyPolicy::Queue,
                Some("OWNER-INSTRUCTION".into()),
            )
            .unwrap()
            .id()
            .to_string();
        sessions
            .open_agent_trigger_to_everybody(session.id(), &trigger, true, None)
            .unwrap();
        trigger
    };
    let address = Address {
        session: session.id().to_string(),
        router: Arc::new(CommandRouter::with_interactive_capacity(
            Arc::new(tokio::sync::Mutex::new(app)),
            8,
        )),
        trigger,
        key: relay_crypto::generate_private_key_base64(),
    };
    let secret_ingress_id = address
        .router
        .runtime_state()
        .owned
        .session_snapshot(&address.session)
        .unwrap()
        .agent_triggers()[0]
        .address_key()
        .expect("http trigger must have an address_key")
        .to_string();
    assert!(
        !secret_ingress_id.is_empty(),
        "trigger must have a non-empty owner ingress_id"
    );

    // 1. Read transcript without a visitor token.
    let anonymous_page = address
        .send(address.ticket(), address.page())
        .await
        .unwrap();
    assert_eq!(
        anonymous_page["AgentTriggerTranscript"]["page"]["ingress_id"].as_str(),
        Some(""),
        "anonymous visitor transcript must clear ingress_id: {anonymous_page}"
    );
    assert!(
        !anonymous_page.to_string().contains(&secret_ingress_id),
        "anonymous visitor relay reply must not contain owner ingress_id"
    );

    // 2. Open visitor, read transcript with visitor token, and resend an unconfirmed delivery.
    let opened = address
        .send(address.ticket(), address.first_visit())
        .await
        .unwrap();
    let visitor = opened["AgentTriggerVisitorOpened"]["visitor"]
        .as_str()
        .expect("visitor token")
        .to_string();
    let visitor_page = address
        .send(
            address.ticket(),
            serde_json::json!({ "request": { "ReadAgentTriggerTranscript": {
                "session_id": address.session,
                "trigger_id": address.trigger,
                "visitor": visitor,
            } } }),
        )
        .await
        .unwrap();
    assert_eq!(
        visitor_page["AgentTriggerTranscript"]["page"]["ingress_id"].as_str(),
        Some(""),
        "named visitor transcript must clear ingress_id: {visitor_page}"
    );
    assert!(
        !visitor_page.to_string().contains(&secret_ingress_id),
        "named visitor relay reply must not contain owner ingress_id"
    );

    // Seed an unconfirmed delivery owned by this visitor, then resend it over the relay.
    let prompt_id = "prompt-unconfirmed-resend".to_string();
    let runtime = address.router.runtime_state();
    let visitor_id = runtime
        .owned
        .known_trigger_visitor(&address.session, &address.trigger, Some(&visitor))
        .unwrap()
        .expect("known visitor");
    let session = runtime.owned.session_snapshot(&address.session).unwrap();
    let agent_id = session.agent_triggers()[0].agent_id().to_string();
    let sender = crate::durable_state::trigger_visitors::VisitorSender {
        visitor: visitor_id,
        from_page: true,
    };
    runtime
        .owned
        .durable_state_store
        .record_visitor_request(
            &address.session,
            &address.trigger,
            &sender,
            crate::durable_state::trigger_visitors::NewVisitorRequest {
                prompt_id: &prompt_id,
                input: &serde_json::json!({ "prompt": "hello" }),
                sent_at_ms: 1_000,
                agent_id: &agent_id,
            },
        )
        .unwrap();
    runtime
        .owned
        .session_store
        .write()
        .settle_steered_firing(
            &address.session,
            Some(&address.trigger),
            crate::session::unix_epoch_ms(),
            Some(crate::session::TriggerDelivery::not_confirmed(
                &prompt_id,
                &address.trigger,
                &agent_id,
                crate::session::PromptOrigin::Http,
                "hello",
                crate::session::AgentTriggerBusyPolicy::Queue,
                crate::session::unix_epoch_ms(),
            )),
        )
        .unwrap();
    let resent_page = address
        .send(
            address.ticket(),
            serde_json::json!({ "request": { "ResendTriggerDelivery": {
                "session_id": address.session,
                "prompt_id": prompt_id,
                "visitor": visitor,
            } } }),
        )
        .await
        .unwrap();
    assert_eq!(
        resent_page["AgentTriggerTranscript"]["page"]["ingress_id"].as_str(),
        Some(""),
        "resend transcript must clear ingress_id: {resent_page}"
    );
    assert!(
        !resent_page.to_string().contains(&secret_ingress_id),
        "resend relay reply must not contain owner ingress_id"
    );
}

/// Review #4674 P2: a supported visitor picture larger than the 1 MiB default relay reply ceiling
/// (up to the 8 MiB picture limit) must travel cleanly over the encrypted visitor relay path.
#[tokio::test]
async fn visitor_picture_above_one_mib_travels_over_relay() {
    use base64::Engine as _;

    let worktree = crate::test_support::TestWorktree::new("visitor_big_picture");
    let mut config = crate::DaemonConfig::for_tests();
    config.relay_url = None;
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        realm_id: REALM.into(),
        user_id: "local".into(),
        relay_url: "wss://relay.example.test".into(),
        ..Default::default()
    });
    let mut app = crate::DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let trigger = {
        let mut sessions = app.sessions_mut();
        let trigger = sessions
            .create_agent_http_trigger(
                session.id(),
                agent.id(),
                "local",
                std::num::NonZeroU16::new(32151).unwrap(),
                crate::session::AgentHttpOptions::from_request(Default::default()).unwrap(),
                crate::session::AgentTriggerBusyPolicy::Queue,
                None,
            )
            .unwrap()
            .id()
            .to_string();
        sessions
            .open_agent_trigger_to_everybody(session.id(), &trigger, true, None)
            .unwrap();
        trigger
    };
    let address = Address {
        session: session.id().to_string(),
        router: Arc::new(CommandRouter::with_interactive_capacity(
            Arc::new(tokio::sync::Mutex::new(app)),
            8,
        )),
        trigger,
        key: relay_crypto::generate_private_key_base64(),
    };

    // Write a 1.1 MiB PNG (> 1 MiB MAX_REPLY_BYTES, ~1.47 MiB base64 JSON, well under 8 MiB limit).
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.resize(1_100_000, 0x5a);
    std::fs::write(worktree.path().join("big.png"), &png).unwrap();

    let opened = address
        .send(address.ticket(), address.first_visit())
        .await
        .unwrap();
    let visitor = opened["AgentTriggerVisitorOpened"]["visitor"]
        .as_str()
        .expect("visitor token")
        .to_string();
    let runtime = address.router.runtime_state();
    let visitor_id = runtime
        .owned
        .known_trigger_visitor(&address.session, &address.trigger, Some(&visitor))
        .unwrap()
        .expect("known visitor");
    let prompt_id = "prompt-big-picture";
    let sender = crate::durable_state::trigger_visitors::VisitorSender {
        visitor: visitor_id,
        from_page: true,
    };
    runtime
        .owned
        .durable_state_store
        .record_visitor_request(
            &address.session,
            &address.trigger,
            &sender,
            crate::durable_state::trigger_visitors::NewVisitorRequest {
                prompt_id,
                input: &serde_json::json!({ "prompt": "show big chart" }),
                sent_at_ms: 2_000,
                agent_id: agent.id(),
            },
        )
        .unwrap();
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
            owner: "local".into(),
            room: address.session.clone(),
            agent: agent.id().into(),
            prompt: prompt_id.into(),
            run: Some("run-big-picture".into()),
            now: 2_050,
        })
        .unwrap();
    let mut prompt_entry = crate::history::SessionHistoryEntry::user_prompt(
        &address.session,
        "attachment-big-picture",
        agent.id(),
        "show big chart",
    );
    prompt_entry.merge_key = Some(format!("prompt:{prompt_id}"));
    runtime
        .owned
        .operational_history_store
        .append_transcript(
            &prompt_entry,
            crate::history::HistoryEventTurnContext {
                session_id: Some(address.session.clone()),
                agent_id: Some(agent.id().into()),
                prompt_id: Some(prompt_id.into()),
                provider_run_id: Some("run-big-picture".into()),
                ..Default::default()
            },
        )
        .unwrap();
    let entry = crate::history::SessionHistoryEntry::provider_output(
        &address.session,
        "run-big-picture",
        Some(agent.id()),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        Some("answer-big-picture".into()),
        "Here it is: ![chart](./big.png)",
    );
    runtime
        .owned
        .operational_history_store
        .append_transcript(
            &entry,
            crate::history::HistoryEventTurnContext {
                session_id: Some(address.session.clone()),
                agent_id: Some(agent.id().into()),
                prompt_id: Some(prompt_id.into()),
                provider_run_id: Some("run-big-picture".into()),
                ..Default::default()
            },
        )
        .unwrap();
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Settle {
            room: address.session.clone(),
            agent: agent.id().into(),
            prompt: prompt_id.into(),
            run: "run-big-picture".into(),
            has_answer: true,
            cancelled: false,
            now: 2_100,
        })
        .unwrap();

    let reply = address
        .send(
            address.ticket(),
            serde_json::json!({ "request": { "ReadAgentTriggerPicture": {
                "session_id": address.session,
                "trigger_id": address.trigger,
                "visitor": visitor,
                "prompt_id": prompt_id,
                "image": 0,
            } } }),
        )
        .await
        .expect("supported >1 MiB visitor picture must pass the relay reply ceiling");
    let serialized = reply.to_string();
    assert!(
        serialized.len() > super::super::daemon_requests::MAX_REPLY_BYTES,
        "test must exercise a reply above the 1 MiB default ceiling: {} bytes",
        serialized.len()
    );
    let content = &reply["WorkspaceFileContent"]["content"];
    assert_eq!(
        content["workspace_id"].as_str(),
        Some(""),
        "visitor picture reply must not expose owner workspace_id"
    );
    assert_eq!(
        content["worktree_id"].as_str(),
        Some(""),
        "visitor picture reply must not expose owner worktree_id"
    );
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(content["content_base64"].as_str().expect("base64 body"))
        .expect("valid base64");
    assert_eq!(decoded.len(), png.len());
    assert_eq!(decoded, png);
}

/// Row 2091 security fence: what a stranger writes over the public relay path must never reach
/// the owner's agent or act with the owner's rights.
#[tokio::test]
async fn stranger_prompt_over_relay_never_acts_with_owner_rights() {
    let worktree = crate::test_support::TestWorktree::new("stranger_relay_fence");
    let mut config = crate::DaemonConfig::for_tests();
    config.relay_url = None;
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        realm_id: REALM.into(),
        user_id: "local".into(),
        relay_url: "wss://relay.example.test".into(),
        ..Default::default()
    });
    let mut app = crate::DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let owner_agent_id = agent.id().to_string();
    let provider_run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(&owner_agent_id),
        )
        .unwrap();
    app.update_provider_run_projection(provider_run);
    let trigger = {
        let mut sessions = app.sessions_mut();
        let trigger = sessions
            .create_agent_http_trigger(
                session.id(),
                &owner_agent_id,
                "local",
                std::num::NonZeroU16::new(32152).unwrap(),
                crate::session::AgentHttpOptions::from_request(Default::default()).unwrap(),
                crate::session::AgentTriggerBusyPolicy::Queue,
                Some("OWNER-INSTRUCTION".into()),
            )
            .unwrap()
            .id()
            .to_string();
        sessions
            .open_agent_trigger_to_everybody(session.id(), &trigger, true, None)
            .unwrap();
        trigger
    };
    let address = Address {
        session: session.id().to_string(),
        router: Arc::new(CommandRouter::with_interactive_capacity(
            Arc::new(tokio::sync::Mutex::new(app)),
            8,
        )),
        trigger,
        key: relay_crypto::generate_private_key_base64(),
    };
    let runtime = address.router.runtime_state();
    runtime
        .owned
        .agent_store
        .set_agent_runtime_profile(
            &owner_agent_id,
            "dev-stub",
            Some("native-tui-idle".into()),
            None,
            Default::default(),
        )
        .unwrap();

    // 1. Direct owner-privileged requests and non-visitor trigger invocations are refused at the
    //    relay admission gate before reaching owner dispatch.
    let opened = address
        .send(address.ticket(), address.first_visit())
        .await
        .unwrap();
    let visitor = opened["AgentTriggerVisitorOpened"]["visitor"]
        .as_str()
        .expect("visitor token")
        .to_string();
    for (name, message) in [
        (
            "submit prompt directly to owner agent",
            serde_json::json!({ "request": { "SubmitPrompt": {
                "session_id": address.session,
                "attachment_id": "att-stranger",
                "target_agent_id": owner_agent_id,
                "prompt": "act as owner",
            } } }),
        ),
        (
            "spawn an agent in the owner's room",
            serde_json::json!({ "request": { "SpawnAgent": {
                "session_id": address.session,
                "provider": "dev-stub",
            } } }),
        ),
        (
            "delete the owner's room",
            serde_json::json!({ "request": { "DeleteSession": {
                "session_ref": address.session,
            } } }),
        ),
        (
            "invoke trigger without visitor token",
            serde_json::json!({ "request": { "InvokeAgentTrigger": {
                "session_id": address.session,
                "trigger_id": address.trigger,
                "input": { "prompt": "bypass visitor isolation" },
            } } }),
        ),
        (
            "invoke trigger with http metadata",
            serde_json::json!({ "request": { "InvokeAgentTrigger": {
                "session_id": address.session,
                "trigger_id": address.trigger,
                "input": { "prompt": "spoof http" },
                "visitor": visitor,
                "http": { "body_base64": "aGVsbG8=", "content_type": "text/plain" },
            } } }),
        ),
    ] {
        assert_eq!(
            code(address.send(address.ticket(), message).await),
            "authorization_denied",
            "{name}"
        );
    }

    // 2. When visitor isolation cannot be established, a valid visitor InvokeAgentTrigger is
    //    refused and never falls back to the owner's agent.
    let refused = address
        .send(
            address.ticket(),
            serde_json::json!({ "request": { "InvokeAgentTrigger": {
                "session_id": address.session,
                "trigger_id": address.trigger,
                "input": { "prompt": "hello from stranger" },
                "visitor": visitor,
            } } }),
        )
        .await
        .unwrap();
    assert_eq!(
        refused["AgentTriggerInvoked"]["invocation"]["status"].as_str(),
        Some("visitors_refused"),
        "expected visitors_refused without isolation, got {refused}"
    );
    assert!(
        runtime
            .owned
            .durable_state_store
            .agent_inbox(&address.session, &owner_agent_id, 0)
            .unwrap()
            .is_empty(),
        "owner agent inbox must remain untouched"
    );

    // 3. With visitor isolation enabled, the stranger's message routes exclusively to a dedicated
    //    visitor agent (answers_visitor == true) with no owner extensions/substitutes and denied
    //    Room/agent authorization.
    crate::runtime::state::agent_trigger_visitor_agents::OWN_AGENT_ROOMS
        .lock()
        .unwrap()
        .insert(address.session.clone());
    let invoked = address
        .send(
            address.ticket(),
            serde_json::json!({ "request": { "InvokeAgentTrigger": {
                "session_id": address.session,
                "trigger_id": address.trigger,
                "input": { "prompt": "hello from stranger" },
                "visitor": visitor,
            } } }),
        )
        .await
        .unwrap();
    crate::runtime::state::agent_trigger_visitor_agents::OWN_AGENT_ROOMS
        .lock()
        .unwrap()
        .remove(&address.session);

    let agents = runtime
        .owned
        .agent_store
        .get_session_agents(&address.session);
    let visitor_agent = agents
        .iter()
        .find(|agent| agent.id() != owner_agent_id)
        .expect("stranger must get a dedicated visitor agent");
    assert_eq!(
        invoked["AgentTriggerInvoked"]["invocation"]["status"].as_str(),
        Some("accepted"),
        "expected accepted visitor invocation, got {invoked}"
    );
    assert!(
        visitor_agent.answers_visitor(),
        "stranger's agent must be marked answers_visitor"
    );
    assert!(
        visitor_agent.extension_grants().is_empty() && visitor_agent.substitutes().is_empty(),
        "stranger's agent must inherit no owner extensions or substitutes"
    );
    assert!(
        runtime
            .authorize_room_agent_request(
                visitor_agent.id(),
                &crate::local::LocalDaemonRequest::DeleteSession(
                    crate::local::DeleteSessionRequest {
                        session_ref: address.session.clone(),
                        workspace_id: None,
                    },
                ),
            )
            .is_err(),
        "stranger's agent must be denied owner room actions"
    );
}
