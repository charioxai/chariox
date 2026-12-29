// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::fence::AppConfirmationInputStore;
use super::policy::AppTcpPolicy;
use super::stream::{ManagedStream, ReadOutcome, StreamTransport, TlsTransport};
use super::TcpAccountVault;
use crate::test_support::localhost_tls::generate_localhost_tls;
use base64::Engine;
use chariox_app_package::TcpAccess;
use rustls::pki_types::ServerName;
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use zeroize::Zeroizing;

#[test]
fn confirmation_input_pagination_preserves_multibyte_utf8_boundaries() {
    let store = AppConfirmationInputStore::default();
    let payload = "héllo 🌍 — ".repeat(200);
    let _guard = store.insert(
        "int-1".into(),
        "alice".into(),
        "sess-1".into(),
        payload.clone(),
    );
    let stored = store.get("int-1").unwrap();
    let mut rebuilt = String::new();
    let mut offset = 0u64;
    loop {
        let page = AppConfirmationInputStore::read_page(&stored.bytes, offset, Some(37));
        assert_eq!(page.total_bytes, payload.len() as u64);
        rebuilt.push_str(&page.chunk);
        match page.next_offset {
            Some(next) => offset = next,
            None => break,
        }
    }
    assert_eq!(rebuilt, payload);
}

#[test]
fn tcp_policy_blocks_ssrf_and_unlisted_ports() {
    let access = TcpAccess {
        allowed_ports: vec![993, 465, 587],
        allow_dynamic_hosts: true,
        dns_srv_prefixes: vec!["_imaps._tcp.".into()],
        require_tls: true,
        allow_start_tls: true,
    };
    let policy =
        AppTcpPolicy::with_test_tls(access, super::policy::build_tls_config().unwrap(), false);
    assert!(policy.check_port(993).is_ok());
    assert_eq!(policy.check_port(22).unwrap_err().0, "PORT_NOT_ALLOWED");
    assert_eq!(
        policy
            .check_ip("127.0.0.1".parse::<IpAddr>().unwrap())
            .unwrap_err()
            .0,
        "HOST_BLOCKED"
    );
    assert_eq!(
        policy
            .check_ip("169.254.169.254".parse::<IpAddr>().unwrap())
            .unwrap_err()
            .0,
        "HOST_BLOCKED"
    );
    for blocked in [
        "64:ff9b::127.0.0.1",
        "64:ff9b:1::1",
        "2002:7f00:1::1",
        "::127.0.0.1",
        "198.18.0.1",
        "240.0.0.1",
    ] {
        assert_eq!(
            policy
                .check_ip(blocked.parse::<IpAddr>().unwrap())
                .unwrap_err()
                .0,
            "HOST_BLOCKED",
            "expected SSRF range {blocked} to be blocked"
        );
    }
    assert_eq!(
        policy
            .check_ip("10.0.0.1".parse::<IpAddr>().unwrap())
            .unwrap_err()
            .0,
        "HOST_BLOCKED"
    );
    assert_eq!(
        policy
            .check_ip("fc00::1".parse::<IpAddr>().unwrap())
            .unwrap_err()
            .0,
        "HOST_BLOCKED"
    );
    assert!(policy
        .check_ip("93.184.216.34".parse::<IpAddr>().unwrap())
        .is_ok());
    assert!(policy.check_srv_prefix("_imaps._tcp.example.com").is_ok());
    assert_eq!(
        policy
            .check_srv_prefix("_ldap._tcp.example.com")
            .unwrap_err()
            .0,
        "DNS_SRV_FORBIDDEN"
    );
}

#[tokio::test]
async fn generic_secret_placeholder_substitution_and_read_scrubbing() {
    let stream = ManagedStream::spawn(
        &tokio::runtime::Handle::current(),
        "mail.example.test".into(),
        993,
        StreamTransport::Closed,
    );
    let placeholder = "__CHARIOX_VAULT_SECRET_0011223344556677__";
    let secret = "SuperSecretAppPassword!99";
    let user = "alice@example.test";

    stream.bind_account_secret(placeholder, secret, Some(user));

    // 1. Raw secret substitution
    let raw_cmd = format!("A001 LOGIN \"{user}\" \"{placeholder}\"\r\n");
    let sub_raw = stream.substitute_outbound(raw_cmd.as_bytes());
    assert_eq!(
        String::from_utf8_lossy(&sub_raw),
        format!("A001 LOGIN \"{user}\" \"{secret}\"\r\n")
    );

    // 2. SASL PLAIN base64 substitution
    let ph_plain = base64::engine::general_purpose::STANDARD
        .encode(format!("\0{user}\0{placeholder}").as_bytes());
    let expected_plain =
        base64::engine::general_purpose::STANDARD.encode(format!("\0{user}\0{secret}").as_bytes());
    let sub_plain = stream.substitute_outbound(format!("AUTH PLAIN {ph_plain}\r\n").as_bytes());
    assert_eq!(
        String::from_utf8_lossy(&sub_plain),
        format!("AUTH PLAIN {expected_plain}\r\n")
    );

    // 3. XOAUTH2 base64 substitution
    let ph_oauth = base64::engine::general_purpose::STANDARD
        .encode(format!("user={user}\x01auth=Bearer {placeholder}\x01\x01").as_bytes());
    let expected_oauth = base64::engine::general_purpose::STANDARD
        .encode(format!("user={user}\x01auth=Bearer {secret}\x01\x01").as_bytes());
    let sub_oauth = stream.substitute_outbound(format!("AUTH XOAUTH2 {ph_oauth}\r\n").as_bytes());
    assert_eq!(
        String::from_utf8_lossy(&sub_oauth),
        format!("AUTH XOAUTH2 {expected_oauth}\r\n")
    );

    let basic = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{placeholder}"));
    let encoded = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{secret}"));
    assert_eq!(
        stream.substitute_outbound(basic.as_bytes()).as_slice(),
        encoded.as_bytes()
    );

    // 4. Inbound read scrubbing removes echoed secret and encoded SASL payloads.
    let echoed = format!("* BAD echoed {secret} and {expected_plain} and {encoded}\r\n");
    let scrubbed = String::from_utf8(stream.scrub_inbound(echoed.into_bytes())).unwrap();
    assert!(!scrubbed.contains(secret));
    assert!(!scrubbed.contains(&expected_plain));
    assert!(!scrubbed.contains(&encoded));
    assert!(scrubbed.contains("[redacted]"));
}

#[tokio::test]
async fn tls_transport_echo_and_secret_substitution_end_to_end() {
    let dir = std::env::temp_dir().join(format!("chariox-tls-echo-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let (server_cfg, client_cfg) = generate_localhost_tls(&dir);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let acceptor = TlsAcceptor::from(server_cfg);

    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut tls = acceptor.accept(tcp).await.unwrap();
        let mut buf = [0u8; 256];
        let n = tls.read(&mut buf).await.unwrap();
        let received = String::from_utf8_lossy(&buf[..n]).to_string();
        tls.write_all(format!("ECHO:{received}").as_bytes())
            .await
            .unwrap();
        received
    });

    let io = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let tls = TlsTransport::handshake(
        io,
        client_cfg,
        ServerName::try_from("localhost".to_owned()).unwrap(),
    )
    .await
    .unwrap();
    let stream = ManagedStream::spawn(
        &tokio::runtime::Handle::current(),
        "localhost".into(),
        port,
        StreamTransport::Tls(Box::new(tls)),
    );
    stream.bind_account_secret("__PH__", "VaultPass42", Some("alice"));

    stream.write_all(b"HELLO __PH__").await.unwrap();
    let reply = match stream
        .read_some(256, std::time::Duration::from_secs(5))
        .await
        .unwrap()
    {
        ReadOutcome::Data(bytes) => String::from_utf8(bytes).unwrap(),
        _ => panic!("expected echo bytes"),
    };
    assert_eq!(reply, "ECHO:HELLO [redacted]");
    stream.close().await;
    let saw = server.await.unwrap();
    assert_eq!(saw, "HELLO VaultPass42");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn tls_transport_chunks_large_writes_past_rustls_buffer_limit() {
    let dir = std::env::temp_dir().join(format!("chariox-tcp-large-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let (server_cfg, client_cfg) = generate_localhost_tls(&dir);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let acceptor = tokio_rustls::TlsAcceptor::from(server_cfg);
    let payload = vec![b'A'; 262_144]; // 256 KiB > rustls 64 KiB internal send buffer

    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut tls = acceptor.accept(tcp).await.unwrap();
        let mut received = Vec::with_capacity(262_144);
        let mut buf = [0u8; 16_384];
        while received.len() < 262_144 {
            let n = tls.read(&mut buf).await.unwrap();
            if n == 0 {
                break;
            }
            received.extend_from_slice(&buf[..n]);
        }
        received.len()
    });

    let io = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let mut tls = TlsTransport::handshake(
        io,
        client_cfg,
        ServerName::try_from("localhost".to_owned()).unwrap(),
    )
    .await
    .unwrap();
    tls.write_all(&payload).await.unwrap();
    tls.shutdown().await;
    assert_eq!(server.await.unwrap(), 262_144);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cancelled_tcp_read_releases_lock_and_does_not_swallow_post_starttls_reply() {
    let dir = std::env::temp_dir().join(format!("chariox-tcp-cancel-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let (server_cfg, client_cfg) = generate_localhost_tls(&dir);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let acceptor = TlsAcceptor::from(server_cfg);

    let server = tokio::spawn(async move {
        let (mut tcp, _) = listener.accept().await.unwrap();
        tcp.write_all(b"220 ready\r\n").await.unwrap();
        let mut buf = [0u8; 64];
        let n = tcp.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"STARTTLS\r\n");
        tcp.write_all(b"220 go\r\n").await.unwrap();
        let mut tls = acceptor.accept(tcp).await.unwrap();
        let n2 = tls.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n2], b"EHLO test\r\n");
        tls.write_all(b"250-OK-POST-TLS\r\n").await.unwrap();
    });

    let io = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let stream = ManagedStream::spawn(
        &tokio::runtime::Handle::current(),
        "localhost".into(),
        port,
        StreamTransport::Plain(io),
    );
    // Read banner, send STARTTLS, read 220 go.
    let _ = stream
        .read_some(128, std::time::Duration::from_secs(3))
        .await
        .unwrap();
    stream.write_all(b"STARTTLS\r\n").await.unwrap();
    let _ = stream
        .read_some(128, std::time::Duration::from_secs(3))
        .await
        .unwrap();

    // Start an in-flight read (20 s timeout) just like BrokerSocket, then cancel it before upgrade_tls.
    let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
    let read_stream = Arc::clone(&stream);
    let inflight = tokio::spawn(async move {
        read_stream
            .read_some_cancellable(128, std::time::Duration::from_secs(20), async move {
                let _ = cancel_rx.await;
            })
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    let _ = cancel_tx.send(());
    let err = inflight.await.unwrap().unwrap_err();
    assert_eq!(err.0, "CANCELLED");

    stream
        .upgrade_tls(
            client_cfg,
            ServerName::try_from("localhost".to_owned()).unwrap(),
            std::time::Duration::from_secs(5),
        )
        .await
        .unwrap();
    stream.write_all(b"EHLO test\r\n").await.unwrap();
    let reply = match stream
        .read_some(128, std::time::Duration::from_secs(3))
        .await
        .unwrap()
    {
        ReadOutcome::Data(b) => String::from_utf8(b).unwrap(),
        _ => panic!("expected post-STARTTLS reply"),
    };
    assert_eq!(reply, "250-OK-POST-TLS\r\n");
    stream.close().await;
    server.await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn starttls_fails_closed_when_plaintext_is_buffered_before_upgrade() {
    let dir = std::env::temp_dir().join(format!("chariox-tcp-inject-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let (_server_cfg, client_cfg) = generate_localhost_tls(&dir);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    let _server = tokio::spawn(async move {
        let (mut tcp, _) = listener.accept().await.unwrap();
        // Attacker injects extra plaintext bytes right after 220 go.
        tcp.write_all(b"220 go\r\n250 INJECTED\r\n").await.unwrap();
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    });

    let io = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let stream = ManagedStream::spawn(
        &tokio::runtime::Handle::current(),
        "localhost".into(),
        port,
        StreamTransport::Plain(io),
    );
    // Read only the first 8 bytes ("220 go\r\n"), leaving "250 INJECTED\r\n" buffered.
    let _ = stream
        .read_some(8, std::time::Duration::from_secs(3))
        .await
        .unwrap();
    let err = stream
        .upgrade_tls(
            client_cfg,
            ServerName::try_from("localhost".to_owned()).unwrap(),
            std::time::Duration::from_secs(3),
        )
        .await
        .unwrap_err();
    assert_eq!(err.0, "STARTTLS_BUFFER_NOT_EMPTY");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn fence_account_streams_clears_substitutions_and_aborts_live_stream() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let _server = tokio::spawn(async move {
        let (_tcp, _) = listener.accept().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    });
    let io = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let stream = ManagedStream::spawn(
        &tokio::runtime::Handle::current(),
        "localhost".into(),
        port,
        StreamTransport::Plain(io),
    );
    stream.bind_account_secret("__PH_FENCE__", "TopSecret99", Some("alice"));
    assert_eq!(
        stream.substitute_outbound(b"__PH_FENCE__").as_slice(),
        b"TopSecret99"
    );
    super::register_account_stream("alice-owner", "inst-mail", "work", &stream);

    super::fence_account_streams("alice-owner", "inst-mail", "work");
    // Substitution pairs cleared immediately: placeholder is no longer substituted.
    assert_eq!(
        stream.substitute_outbound(b"__PH_FENCE__").as_slice(),
        b"__PH_FENCE__"
    );
    // Live read fails closed with STREAM_CLOSED.
    let err = stream
        .read_some(64, std::time::Duration::from_secs(2))
        .await
        .unwrap_err();
    assert_eq!(err.0, "STREAM_CLOSED");
}

#[allow(dead_code)]
struct UnusedVault(AtomicUsize);
impl TcpAccountVault for UnusedVault {
    fn secret(
        &self,
        _: &str,
        _: &str,
        _: u16,
    ) -> Result<(Option<String>, Zeroizing<String>), (&'static str, String)> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok((None, Zeroizing::new(String::new())))
    }
}

#[tokio::test]
async fn tcp_bind_account_oauth2_injects_token_and_maps_vault_errors_accurately() {
    use crate::durable_state::app_accounts::{
        AccountAuthKind, AccountBinding, AccountCommand, AccountEndpoint,
    };
    use crate::durable_state::DurableKernelStateStore;
    use crate::runtime::app_oauth::{
        OAuthError, OAuthTokenHttpClient, StoredOAuthCredential, TokenHttpResponse,
    };
    use chariox_app_package::RouteSafety;
    use std::sync::Mutex;

    struct TestOAuthVault {
        mode: Mutex<&'static str>,
        payload: Mutex<String>,
    }

    impl TcpAccountVault for TestOAuthVault {
        fn secret(
            &self,
            _credential_id: &str,
            _host: &str,
            _port: u16,
        ) -> Result<(Option<String>, Zeroizing<String>), (&'static str, String)> {
            match *self.mode.lock().unwrap() {
                "ok" => Ok((
                    Some("alice@gmail.com".into()),
                    Zeroizing::new(self.payload.lock().unwrap().clone()),
                )),
                "missing" => Err(("ACCOUNT_UNAVAILABLE", "credential removed".into())),
                "locked" => Err(("VAULT_LOCKED", "Vault is locked".into())),
                _ => unreachable!(),
            }
        }

        fn update_secret(
            &self,
            _credential_id: &str,
            _host: &str,
            _port: u16,
            new_secret: &str,
        ) -> Result<(), (&'static str, String)> {
            *self.payload.lock().unwrap() = new_secret.to_owned();
            Ok(())
        }
    }

    struct StubOAuthHttp;
    impl OAuthTokenHttpClient for StubOAuthHttp {
        fn post_form(
            &self,
            url: &str,
            _fields: &[(String, String)],
            _provider_id: Option<&str>,
        ) -> Result<TokenHttpResponse, OAuthError> {
            assert_eq!(url, "https://oauth2.googleapis.com/token");
            Ok(TokenHttpResponse {
                status: 200,
                body: Zeroizing::new(
                    r#"{"access_token":"ya29.fresh-oauth-token","refresh_token":"1//rotated-rt","expires_in":3600}"#
                        .into(),
                ),
            })
        }
    }

    let dir = std::env::temp_dir().join(format!("chariox-tcp-oauth-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let (server_cfg, client_cfg) = generate_localhost_tls(&dir);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let acceptor = TlsAcceptor::from(server_cfg);

    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut tls = acceptor.accept(tcp).await.unwrap();
        let mut buf = [0u8; 512];
        let n = tls.read(&mut buf).await.unwrap();
        let received = String::from_utf8_lossy(&buf[..n]).to_string();
        // Echo the token back to verify read scrubbing too.
        tls.write_all(b"* OK authenticated ya29.fresh-oauth-token\r\n")
            .await
            .unwrap();
        received
    });

    let store = DurableKernelStateStore::open(dir.join("kernel.sqlite")).unwrap();
    store
        .app_account_command(AccountCommand::Bind {
            owner: "owner-1".into(),
            installation: "inst-mail".into(),
            binding: AccountBinding {
                account: "gmail".into(),
                credential: "mail-oauth".into(),
                vault_credential_id: "cred-gmail".into(),
                vault_binding_id: "vb-oauth-1".into(),
                allow: RouteSafety::Write,
                auth_kind: AccountAuthKind::Oauth2,
                tcp_endpoints: vec![AccountEndpoint {
                    host: "localhost".into(),
                    port,
                    starttls: false,
                }],
                bound_at_ms: 1,
            },
        })
        .unwrap();

    let initial = StoredOAuthCredential {
        provider_id: "google".into(),
        client_id: "google-cid".into(),
        scopes: vec!["https://mail.google.com/".into()],
        username: Some("alice@gmail.com".into()),
        refresh_token: Zeroizing::new("1//initial-rt".into()),
        cached_access_token: None,
        access_token_expires_at_ms: 0,
        client_secret: None,
    };
    let vault = Arc::new(TestOAuthVault {
        mode: Mutex::new("missing"),
        payload: Mutex::new(serde_json::to_string(&initial).unwrap()),
    });
    let policy = AppTcpPolicy::with_test_tls(
        TcpAccess {
            allowed_ports: vec![port],
            allow_dynamic_hosts: true,
            dns_srv_prefixes: vec![],
            require_tls: true,
            allow_start_tls: false,
        },
        client_cfg,
        true,
    );
    let broker = super::AppTcpBroker::for_test(
        store,
        "owner-1".into(),
        "inst-mail".into(),
        policy,
        Arc::clone(&vault) as Arc<dyn TcpAccountVault>,
        Arc::new(StubOAuthHttp),
    );

    let connect_res = broker
        .handle_connect(
            broker.inner.policy.as_ref().unwrap(),
            serde_json::json!({
                "host": "localhost",
                "port": port,
                "tls": true,
                "sni": "localhost"
            }),
        )
        .await
        .unwrap();
    let stream_id = connect_res["streamId"].as_str().unwrap().to_owned();

    // 1. Non-lock Vault error maps to ACCOUNT_UNAVAILABLE (not vault_locked).
    let missing_err = broker
        .handle_bind_account(serde_json::json!({
            "streamId": stream_id,
            "accountLabel": "gmail",
            "expectedBindingId": "vb-oauth-1"
        }))
        .await
        .unwrap_err();
    assert_eq!(missing_err.code, "ACCOUNT_UNAVAILABLE");

    // 2. Lock Vault error maps to vault_locked.
    *vault.mode.lock().unwrap() = "locked";
    let locked_err = broker
        .handle_bind_account(serde_json::json!({
            "streamId": stream_id,
            "accountLabel": "gmail",
            "expectedBindingId": "vb-oauth-1"
        }))
        .await
        .unwrap_err();
    assert_eq!(locked_err.code, "vault_locked");

    // 3. Successful OAuth2 bind refreshes expired token, injects XOAUTH2, and scrubs echo.
    *vault.mode.lock().unwrap() = "ok";
    let bound = broker
        .handle_bind_account(serde_json::json!({
            "streamId": stream_id,
            "accountLabel": "gmail",
            "expectedBindingId": "vb-oauth-1"
        }))
        .await
        .unwrap();
    assert_eq!(bound["authKind"], "oauth2");
    let placeholder = bound["placeholder"].as_str().unwrap();
    assert!(!placeholder.contains("ya29.fresh-oauth-token"));

    let xoauth_placeholder = base64::engine::general_purpose::STANDARD.encode(format!(
        "user=alice@gmail.com\x01auth=Bearer {placeholder}\x01\x01"
    ));
    let wire_line = format!("A001 AUTHENTICATE XOAUTH2 {xoauth_placeholder}\r\n");
    broker
        .handle_write(serde_json::json!({
            "streamId": stream_id,
            "dataBase64": base64::engine::general_purpose::STANDARD.encode(wire_line.as_bytes())
        }))
        .await
        .unwrap();

    let server_seen = server.await.unwrap();
    let expected_xoauth = base64::engine::general_purpose::STANDARD
        .encode("user=alice@gmail.com\x01auth=Bearer ya29.fresh-oauth-token\x01\x01");
    assert!(
        server_seen.contains(&expected_xoauth),
        "expected server to receive real XOAUTH2 token, got: {server_seen}"
    );
    assert!(!server_seen.contains(placeholder));

    let stream = broker.get_stream(&stream_id).unwrap();
    let read_bytes = match stream
        .read_some(256, std::time::Duration::from_secs(3))
        .await
        .unwrap()
    {
        ReadOutcome::Data(b) => b,
        other => panic!("expected scrubbed read data, got {other:?}"),
    };
    let read_text = String::from_utf8(read_bytes).unwrap();
    assert!(!read_text.contains("ya29.fresh-oauth-token"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn tcp_bind_account_calendar_allows_direct_standalone_and_mail_shared_grants() {
    use crate::durable_state::app_accounts::{
        AccountAuthKind, AccountBinding, AccountCommand, AccountEndpoint,
    };
    use crate::durable_state::app_installation_staging::AppVerifiedInstallationMutation;
    use crate::durable_state::app_publishers::{AppPublisherMutation, BUILTIN_PIN_AUTHORITY};
    use crate::durable_state::apps::{AppRegistryMutation, AppRegistryOutcome};
    use crate::durable_state::DurableKernelStateStore;
    use crate::runtime::app_oauth::{
        OAuthError, OAuthTokenHttpClient, StoredOAuthCredential, TokenHttpResponse,
    };
    use chariox_app_package::{Limits, RouteSafety, TrustedPublisher, VerificationPolicy};
    use chariox_app_runtime::installation::{
        CapabilityApproval, CapabilityDecision, VerifiedInstallCandidate,
    };
    use chariox_app_runtime::publisher_trust::TrustDecision;
    use ed25519_dalek::SigningKey;
    use std::collections::BTreeMap;

    struct CalendarTestVault {
        oauth_payload: String,
    }
    impl TcpAccountVault for CalendarTestVault {
        fn secret(
            &self,
            credential_id: &str,
            _host: &str,
            _port: u16,
        ) -> Result<(Option<String>, Zeroizing<String>), (&'static str, String)> {
            match credential_id {
                "cred-dav" => Ok((
                    Some("alice@standin.test".into()),
                    Zeroizing::new("dav-app-pass".into()),
                )),
                "cred-google" | "cred-ms" => Ok((
                    Some("alice@example.test".into()),
                    Zeroizing::new(self.oauth_payload.clone()),
                )),
                _ => Err(("ACCOUNT_UNAVAILABLE", "unknown credential".into())),
            }
        }
        fn update_secret(
            &self,
            _credential_id: &str,
            _host: &str,
            _port: u16,
            _new_secret: &str,
        ) -> Result<(), (&'static str, String)> {
            Ok(())
        }
    }

    struct UnusedOAuthHttp;
    impl OAuthTokenHttpClient for UnusedOAuthHttp {
        fn post_form(
            &self,
            _url: &str,
            _fields: &[(String, String)],
            _provider_id: Option<&str>,
        ) -> Result<TokenHttpResponse, OAuthError> {
            unreachable!("cached token should not refresh")
        }
    }

    let dir = std::env::temp_dir().join(format!("chariox-tcp-cal-bind-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let (server_cfg, client_cfg) = generate_localhost_tls(&dir);
    let store = DurableKernelStateStore::open(dir.join("kernel.sqlite")).unwrap();

    let key = SigningKey::from_bytes(&[73; 32]);
    let publisher = TrustedPublisher {
        publisher_id: "com.chariox".into(),
        key_id: "builtin-test".into(),
        public_key: key.verifying_key(),
    };
    store
        .mutate_app_publisher(
            "owner-1",
            AppPublisherMutation::Enroll {
                publisher: publisher.clone(),
                expected_revision: 0,
                decision: TrustDecision {
                    decision_id: "pin-builtin".into(),
                    authority_ref: BUILTIN_PIN_AUTHORITY.into(),
                },
                now_ms: 1,
            },
        )
        .unwrap();

    let install_builtin = |installation_id: &str, app_id: &str| {
        let mut manifest: chariox_app_package::v2::ManifestV2 = serde_json::from_value(
            serde_json::json!({
                "schema": "chariox.app.v2",
                "appId": app_id,
                "version": "1.0.0",
                "displayName": app_id,
                "publisher": { "id": "com.chariox", "keyId": "builtin-test", "name": "Chariox" },
                "appContractVersion": 3,
                "resourcePolicy": "chariox.app.resources.v1",
                "brokerContract": "1.2.0",
                "requiredFeatures": [],
                "runtime": { "engine": "node", "entry": "runtime/index.mjs" },
                "build": { "language": "javascript", "toolchain": "node-lts@24", "sdkVersion": "0.1.0" },
                "ui": { "entry": "ui/index.html" },
                "capabilities": {}
            }),
        )
        .unwrap();
        manifest.required_features = manifest.derive_features();
        let files = BTreeMap::from([
            (
                "runtime/index.mjs".into(),
                b"export default function register() {}".to_vec(),
            ),
            (
                "ui/index.html".into(),
                b"<!doctype html><title>App</title>".to_vec(),
            ),
        ]);
        let bytes = chariox_app_package::v2::pack(&manifest, &files, &key, &[], &Limits::default())
            .unwrap();
        let trust = store
            .trusted_app_publisher("owner-1", "com.chariox", "builtin-test")
            .unwrap();
        let verified = chariox_app_package::verify_app(
            &bytes,
            &VerificationPolicy::new(
                crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                vec![publisher.clone()],
            ),
        )
        .unwrap();
        let candidate = VerifiedInstallCandidate::from_verified(&verified, &trust).unwrap();
        let AppRegistryOutcome::Update(record) = store
            .mutate_verified_app_installation(
                "owner-1",
                AppVerifiedInstallationMutation::CreateAndStage {
                    installation_id: installation_id.into(),
                    candidate,
                    now_ms: 2,
                },
            )
            .unwrap()
        else {
            panic!("expected stage");
        };
        for op in [
            AppRegistryMutation::Decide {
                token: record.token.clone(),
                decision: CapabilityDecision::Approved {
                    approval: CapabilityApproval {
                        decision_id: "approve".into(),
                        authority_ref: BUILTIN_PIN_AUTHORITY.into(),
                    },
                },
                now_ms: 3,
            },
            AppRegistryMutation::Quiesce {
                token: record.token.clone(),
                now_ms: 4,
            },
            AppRegistryMutation::MarkPrepared {
                token: record.token.clone(),
                now_ms: 5,
            },
        ] {
            store.mutate_app_installation("owner-1", op).unwrap();
        }
        store
            .mutate_verified_app_installation(
                "owner-1",
                AppVerifiedInstallationMutation::Commit {
                    token: record.token,
                    now_ms: 6,
                },
            )
            .unwrap();
    };
    install_builtin("inst-calendar", "com.chariox.calendar");
    install_builtin("inst-mail", crate::local::BUILTIN_MAIL_APP_ID);

    // 1. Direct standalone CalDAV grant on Calendar itself.
    store
        .app_account_command(AccountCommand::Bind {
            owner: "owner-1".into(),
            installation: "inst-calendar".into(),
            binding: AccountBinding {
                account: "work-dav".into(),
                credential: "calendar-account".into(),
                vault_credential_id: "cred-dav".into(),
                vault_binding_id: "vb-dav-1".into(),
                allow: RouteSafety::Write,
                auth_kind: AccountAuthKind::Secret,
                tcp_endpoints: vec![AccountEndpoint {
                    host: "caldav.example.test".into(),
                    port: 443,
                    starttls: false,
                }],
                bound_at_ms: 10,
            },
        })
        .unwrap();
    // 2. Direct standalone Google OAuth2 grant on Calendar itself.
    store
        .app_account_command(AccountCommand::Bind {
            owner: "owner-1".into(),
            installation: "inst-calendar".into(),
            binding: AccountBinding {
                account: "google-direct".into(),
                credential: "calendar-account".into(),
                vault_credential_id: "cred-google".into(),
                vault_binding_id: "vb-google-1".into(),
                allow: RouteSafety::Write,
                auth_kind: AccountAuthKind::Oauth2,
                tcp_endpoints: vec![AccountEndpoint {
                    host: "www.googleapis.com".into(),
                    port: 443,
                    starttls: false,
                }],
                bound_at_ms: 11,
            },
        })
        .unwrap();
    // 3. Mail-shared calendar grant on Mail.
    store
        .app_account_command(AccountCommand::Bind {
            owner: "owner-1".into(),
            installation: "inst-mail".into(),
            binding: AccountBinding {
                account: "ms-shared".into(),
                credential: "mail-calendar".into(),
                vault_credential_id: "cred-ms".into(),
                vault_binding_id: "vb-ms-1".into(),
                allow: RouteSafety::Write,
                auth_kind: AccountAuthKind::Oauth2,
                tcp_endpoints: vec![AccountEndpoint {
                    host: "graph.microsoft.com".into(),
                    port: 443,
                    starttls: false,
                }],
                bound_at_ms: 12,
            },
        })
        .unwrap();
    // 4. Mail-only account (not mail-calendar) must never bind as calendar.
    store
        .app_account_command(AccountCommand::Bind {
            owner: "owner-1".into(),
            installation: "inst-mail".into(),
            binding: AccountBinding {
                account: "mail-only".into(),
                credential: "mail-account".into(),
                vault_credential_id: "cred-google".into(),
                vault_binding_id: "vb-mail-only".into(),
                allow: RouteSafety::Write,
                auth_kind: AccountAuthKind::Oauth2,
                tcp_endpoints: vec![AccountEndpoint {
                    host: "www.googleapis.com".into(),
                    port: 443,
                    starttls: false,
                }],
                bound_at_ms: 13,
            },
        })
        .unwrap();

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let stored_oauth = StoredOAuthCredential {
        provider_id: "google".into(),
        client_id: "cid".into(),
        scopes: vec!["https://www.googleapis.com/auth/calendar".into()],
        username: Some("alice@example.test".into()),
        refresh_token: Zeroizing::new("1//rt".into()),
        cached_access_token: Some(Zeroizing::new("ya29.cached-calendar-token".into())),
        access_token_expires_at_ms: now_ms + 3_600_000,
        client_secret: None,
    };
    let vault = Arc::new(CalendarTestVault {
        oauth_payload: serde_json::to_string(&stored_oauth).unwrap(),
    });
    let policy = AppTcpPolicy::with_test_tls(
        TcpAccess {
            allowed_ports: vec![443],
            allow_dynamic_hosts: true,
            dns_srv_prefixes: vec![],
            require_tls: true,
            allow_start_tls: false,
        },
        Arc::clone(&client_cfg),
        true,
    );
    let broker = super::AppTcpBroker::for_test(
        store,
        "owner-1".into(),
        "inst-calendar".into(),
        policy,
        vault,
        Arc::new(UnusedOAuthHttp),
    );

    let accounts = broker.calendar_accounts().await.unwrap();
    let discovered: Vec<serde_json::Value> = accounts
        .iter()
        .map(|a| serde_json::to_value(a).unwrap())
        .collect();
    assert_eq!(discovered.len(), 3);

    // Helper to register a real TLS stream tagged with a logical port-443 peer host.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let acceptor = TlsAcceptor::from(server_cfg);
    let accept_task = tokio::spawn(async move {
        for _ in 0..4 {
            let (tcp, _) = listener.accept().await.unwrap();
            let _tls = acceptor.accept(tcp).await.unwrap();
        }
    });
    for (stream_id, host) in [
        ("s-dav", "caldav.example.test"),
        ("s-google", "www.googleapis.com"),
        ("s-ms", "graph.microsoft.com"),
        ("s-evil", "evil.example.test"),
    ] {
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let tls = TlsTransport::handshake(
            tcp,
            Arc::clone(&client_cfg),
            ServerName::try_from("localhost".to_string()).unwrap(),
        )
        .await
        .unwrap();
        let managed = ManagedStream::spawn(
            &tokio::runtime::Handle::current(),
            host.into(),
            443,
            StreamTransport::Tls(Box::new(tls)),
        );
        broker
            .inner
            .streams
            .lock()
            .unwrap()
            .insert(stream_id.into(), managed);
    }
    accept_task.await.unwrap();

    // Direct standalone CalDAV bind succeeds through the real handle_bind_account entry point.
    let dav_bound = broker
        .handle_bind_account(serde_json::json!({
            "streamId": "s-dav",
            "accountLabel": "work-dav",
            "expectedBindingId": "vb-dav-1",
            "calendar": true
        }))
        .await
        .unwrap();
    assert_eq!(dav_bound["authKind"], "secret");
    assert_eq!(dav_bound["bindingId"], "vb-dav-1");

    // Direct standalone Google OAuth2 bind succeeds.
    let google_bound = broker
        .handle_bind_account(serde_json::json!({
            "streamId": "s-google",
            "accountLabel": "google-direct",
            "expectedBindingId": "vb-google-1",
            "calendar": true
        }))
        .await
        .unwrap();
    assert_eq!(google_bound["authKind"], "oauth2");
    assert_eq!(google_bound["bindingId"], "vb-google-1");

    // Mail-shared Microsoft OAuth2 bind still succeeds.
    let ms_bound = broker
        .handle_bind_account(serde_json::json!({
            "streamId": "s-ms",
            "accountLabel": "ms-shared",
            "expectedBindingId": "vb-ms-1",
            "calendar": true
        }))
        .await
        .unwrap();
    assert_eq!(ms_bound["authKind"], "oauth2");
    assert_eq!(ms_bound["bindingId"], "vb-ms-1");

    // Non-calendar Mail grant is rejected.
    let mail_only_err = broker
        .handle_bind_account(serde_json::json!({
            "streamId": "s-google",
            "accountLabel": "mail-only",
            "expectedBindingId": "vb-mail-only",
            "calendar": true
        }))
        .await
        .unwrap_err();
    assert_eq!(mail_only_err.code, "ACCOUNT_UNKNOWN");

    // Direct grant cannot bind against an unbound host.
    let wrong_host_err = broker
        .handle_bind_account(serde_json::json!({
            "streamId": "s-evil",
            "accountLabel": "work-dav",
            "expectedBindingId": "vb-dav-1",
            "calendar": true
        }))
        .await
        .unwrap_err();
    assert_eq!(wrong_host_err.code, "ACCOUNT_UNKNOWN");

    let _ = std::fs::remove_dir_all(&dir);
}
