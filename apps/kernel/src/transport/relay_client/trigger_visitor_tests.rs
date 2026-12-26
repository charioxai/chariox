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
    assert_eq!(
        ask(
            KernelCommandSource::LocalIpc,
            Some(KernelConnectionClass::Terminal),
            None,
            true,
        )
        .await
        .unwrap(),
        true
    );
    assert_eq!(
        ask(
            KernelCommandSource::LocalIpc,
            Some(KernelConnectionClass::Terminal),
            None,
            false,
        )
        .await
        .unwrap(),
        false
    );

    // Rule 12: the owner's own agent may also open and close when the owner asks.
    assert_eq!(
        ask(
            KernelCommandSource::LocalIpc,
            Some(KernelConnectionClass::KernelAgent),
            None,
            true,
        )
        .await
        .unwrap(),
        true
    );
    assert_eq!(
        ask(
            KernelCommandSource::LocalIpc,
            Some(KernelConnectionClass::KernelAgent),
            None,
            false,
        )
        .await
        .unwrap(),
        false
    );
}
