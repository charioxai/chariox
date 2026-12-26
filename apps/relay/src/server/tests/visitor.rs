//! Row 2091: a stranger's ticket opens one kernel's public address and nothing else.
use super::*;

const PAIR: &[RelayAction] = &[RelayAction::ClientConnect, RelayAction::PacketRoute];

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

fn ticket(daemon: &str) -> RelayTokenClaims {
    let mut claims = scoped_claim(
        "ticket",
        "agent-trigger:room:address",
        RelaySubjectKind::Visitor,
        "realm",
        PAIR.to_vec(),
        Some(vec![daemon]),
    );
    claims.public_key_thumbprint = Some("browser-key".into());
    claims.expires_at_ms = 100_000;
    claims
}

fn kernel_claim(id: &str) -> RelayTokenClaims {
    let mut claims = scoped_claim(
        id,
        id,
        RelaySubjectKind::Kernel,
        "realm",
        vec![RelayAction::DaemonRegister, RelayAction::DaemonHeartbeat],
        None,
    );
    claims.expires_at_ms = 100_000;
    claims
}

fn verifier(claims: Vec<(&str, RelayTokenClaims)>) -> RelayAuthVerifier {
    RelayAuthVerifier::ScopedToken(ScopedTokenVerifier::new(
        claims
            .into_iter()
            .map(|(token, claims)| (token.to_string(), claims))
            .collect::<BTreeMap<_, _>>(),
        Some(50),
    ))
}

async fn send(socket: &mut Socket, envelope: &RelayEnvelope) {
    socket
        .send(Message::Text(
            serde_json::to_string(envelope).unwrap().into(),
        ))
        .await
        .unwrap();
}

async fn receive(socket: &mut Socket) -> RelayEnvelope {
    loop {
        match timeout(Duration::from_secs(5), socket.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => return serde_json::from_str(&text).unwrap(),
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => {}
            other => panic!("expected a relay frame: {other:?}"),
        }
    }
}

fn target(id: &str) -> ClientTarget {
    ClientTarget {
        daemon_id: Some(id.into()),
        daemon_alias: None,
    }
}

fn connect(token: &str, id: &str) -> RelayEnvelope {
    RelayEnvelope::ClientConnect {
        auth_token: token.into(),
        target: target(id),
    }
}

fn request(id: &str) -> RelayEnvelope {
    RelayEnvelope::ClientRequest {
        request_id: "request".into(),
        target: target(id),
        encrypted_request: EncryptedRelayPayload {
            sender_public_key: "browser".into(),
            nonce: "nonce".into(),
            ciphertext: "ciphertext".into(),
        },
    }
}

#[test]
fn a_ticket_that_says_more_than_one_address_and_one_key_is_no_ticket() {
    let verify = |claims: RelayTokenClaims, action| {
        verifier(vec![("ticket", claims)]).verify(RelayAuthRequest {
            token: "ticket",
            action,
            target: Some("kernel"),
        })
    };
    let identity = verify(ticket("kernel"), RelayAction::ClientConnect).unwrap();
    assert_eq!(identity.subject_kind, RelaySubjectKind::Visitor);
    assert!(identity.user_id.is_none());
    type ClaimMutation = fn(&mut RelayTokenClaims);
    let broken: [(&str, ClaimMutation); 9] = [
        ("a user", |c| c.user_id = Some("owner".into())),
        ("a paired client", |c| c.client_id = Some("terminal".into())),
        ("a device", |c| c.device_id = Some("phone".into())),
        ("a machine", |c| c.machine_id = Some("machine".into())),
        ("no key", |c| c.public_key_thumbprint = None),
        ("an empty key", |c| {
            c.public_key_thumbprint = Some(String::new())
        }),
        ("every kernel", |c| c.allowed_targets = None),
        ("two kernels", |c| {
            c.allowed_targets = Some(vec!["kernel".into(), "other".into()])
        }),
        ("the kernel list", |c| {
            c.allowed_actions.push(RelayAction::ClientMetadataRead)
        }),
    ];
    for (what, change) in broken {
        let mut claims = ticket("kernel");
        change(&mut claims);
        assert_eq!(
            verify(claims, RelayAction::ClientConnect),
            Err(RelayAuthError::InvalidToken),
            "{what}"
        );
    }
    for action in [
        RelayAction::DaemonRegister,
        RelayAction::DaemonHeartbeat,
        RelayAction::ClientMetadataRead,
        RelayAction::PeerRequest,
        RelayAction::PeerEvent,
    ] {
        let mut claims = ticket("kernel");
        assert!(verify(claims.clone(), action).is_err(), "{action:?}");
        claims.allowed_actions = vec![action];
        assert!(verify(claims, action).is_err(), "{action:?} alone");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_visitor_reaches_only_a_kernel_that_knows_visitors_and_only_asks() {
    let server = RelayServer::with_auth_verifier(
        RelayConfig {
            host: "127.0.0.1".into(),
            port: 0,
            shared_token: None,
        },
        verifier(vec![
            ("new", ticket("new")),
            ("old", ticket("old")),
            ("person", {
                let mut claims = ticket("old");
                claims.subject = "terminal".into();
                claims.subject_kind = RelaySubjectKind::Client;
                claims
            }),
            ("kernel-new", {
                let mut claims = kernel_claim("new");
                claims.subject = "new".into();
                claims
            }),
            ("kernel-old", {
                let mut claims = kernel_claim("old");
                claims.subject = "old".into();
                claims
            }),
        ]),
    );
    let listener = server.bind_listener().await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let run = tokio::spawn(async move {
        server
            .run_listener_until(listener, async {
                let _ = stopped.await;
            })
            .await
            .unwrap()
    });
    let register = |id: &'static str, knows: bool| {
        let url = url.clone();
        async move {
            let (mut kernel, handshake) = connect_async_with_retry(&url).await.unwrap();
            let mut registration =
                test_registration_with_token(id, id, "Linux", 1, &format!("kernel-{id}"));
            // The relay confirms the registration from this protocol on.
            registration.local_protocol = Some(crate::protocol::DAEMON_REGISTERED_PROTOCOL);
            if knows {
                registration
                    .capabilities
                    .push(crate::auth::VISITOR_CAPABILITY.into());
            }
            send(
                &mut kernel,
                &signed_register(&url, &handshake, registration),
            )
            .await;
            assert!(matches!(
                receive(&mut kernel).await,
                RelayEnvelope::DaemonRegistered
            ));
            kernel
        }
    };
    let mut new = register("new", true).await;
    let mut old = register("old", false).await;

    // A kernel that does not know visitors could not even read the frame.
    let (mut visitor, _) = connect_async_with_retry(&url).await.unwrap();
    send(&mut visitor, &connect("old", "old")).await;
    assert!(matches!(
        receive(&mut visitor).await,
        RelayEnvelope::Close { reason, .. } if reason == crate::protocol::VISITORS_NOT_SUPPORTED_REASON
    ));
    assert!(timeout(Duration::from_millis(200), old.next())
        .await
        .is_err());
    // Its own connection stays: the owner's client still reaches it over the same one.
    let (mut person, _) = connect_async_with_retry(&url).await.unwrap();
    send(&mut person, &connect("person", "old")).await;
    assert!(matches!(
        receive(&mut person).await,
        RelayEnvelope::ClientConnected { .. }
    ));
    send(&mut person, &request("old")).await;
    assert!(matches!(
        receive(&mut old).await,
        RelayEnvelope::DaemonRequest { .. }
    ));

    let (mut visitor, _) = connect_async_with_retry(&url).await.unwrap();
    send(&mut visitor, &connect("new", "new")).await;
    assert!(matches!(
        receive(&mut visitor).await,
        RelayEnvelope::ClientConnected { ice_servers, .. } if ice_servers.is_empty()
    ));
    send(&mut visitor, &request("new")).await;
    let RelayEnvelope::DaemonRequest {
        caller_identity: Some(caller),
        ..
    } = receive(&mut new).await
    else {
        panic!("the kernel gets the request with who sent it")
    };
    assert_eq!(caller.subject_kind, RelaySubjectKind::Visitor);
    assert_eq!(caller.subject, "agent-trigger:room:address");
    assert_eq!(caller.public_key_thumbprint.as_deref(), Some("browser-key"));
    assert!(caller.user_id.is_none());

    // It listens to nothing: not to a Room, not to a screen.
    send(
        &mut visitor,
        &RelayEnvelope::ClientSubscribe {
            request_id: "listen".into(),
            subscription_id: "listen".into(),
            target: target("new"),
            session_id: "room".into(),
            attachment_id: "page".into(),
            client_public_key: "browser".into(),
            subscription_scope: None,
            resume_from_event_id: None,
            heartbeat_interval_ms: None,
        },
    )
    .await;
    assert!(matches!(
        receive(&mut visitor).await,
        RelayEnvelope::Close { .. }
    ));
    assert!(timeout(Duration::from_millis(200), new.next())
        .await
        .is_err());

    let _ = stop.send(());
    let _ = run.await;
}
