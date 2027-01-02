// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MP-08/MP-11: direct loopback admission over real sockets and real dispatch.

use super::super::daemon_requests::{handle_daemon_request, RelayRequestOutcome};
use super::*;
use crate::config::{DaemonConfig, PersistedCloudRelayProfile};
use crate::local::{ListSessionsRequest, LocalDaemonRequest};
use crate::runtime_transport::command_cache::CommandResultCache;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

const ORIGIN: &str = "https://cloud.example.test";
// MP-11: renewal warnings and their capture have process-wide state.
static BROWSER_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Debug builds of the shared dispatch path need the kernel's large stacks.
pub(super) fn large_stack(test: impl std::future::Future<Output = ()> + Send + 'static) {
    let _guard = BROWSER_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                // The connection runs here, so it gets the stack a real kernel gives it.
                .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
                .build()
                .unwrap()
                .block_on(test)
        })
        .unwrap()
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

struct Scratch(std::path::PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) struct Browser {
    pub(super) private_key: String,
    pub(super) public_key: String,
}

impl Browser {
    pub(super) fn new() -> Self {
        let private_key = relay_crypto::generate_private_key_base64();
        let public_key = relay_crypto::public_key_from_private_key_base64(&private_key).unwrap();
        Self {
            private_key,
            public_key,
        }
    }

    pub(super) fn identity(&self) -> RelayCallerIdentity {
        RelayCallerIdentity {
            realm_id: "realm-1".into(),
            subject: "browser:user-1:tab".into(),
            subject_kind: RelaySubjectKind::Client,
            expires_at_ms: crate::session::unix_epoch_ms() + GRANT_TTL_MS,
            token_id: Some("token-1".into()),
            user_id: Some("user-1".into()),
            public_key_thumbprint: Some(crate::runtime::terminal_pairings::public_key_thumbprint(
                &self.public_key,
            )),
        }
    }
}

pub(super) struct Kernel {
    pub(super) direct: Arc<LocalBrowserDirect>,
    pub(super) projection: crate::runtime::projection::DaemonConfigProjectionStore,
    daemon_id: String,
    daemon_public_key: String,
    _shutdown: watch::Sender<bool>,
    _scratch: Scratch,
}

impl Kernel {
    pub(super) fn new() -> Self {
        Self::with_pairing(true)
    }

    pub(super) fn clear_cloud_pairing(&self) {
        let mut config = self.projection.snapshot();
        config.cloud_relay = None;
        self.projection.update(config);
        self.direct.refresh_authority();
    }

    pub(super) fn update_config(&self, change: impl FnOnce(&mut DaemonConfig)) {
        let mut config = self.projection.snapshot();
        change(&mut config);
        self.projection.update(config);
        self.direct.refresh_authority();
    }

    pub(super) fn configure_self_hosted_relay(&self) {
        let mut config = self.projection.snapshot();
        config.cloud_relay = None;
        config.relay_url = Some("ws://127.0.0.1:1/relay".into());
        self.projection.update(config);
        self.direct.refresh_authority();
    }

    /// Links an account whose relay is `relay_url`; `removed`: the account removed this kernel.
    pub(super) fn link_account_relay(&self, relay_url: &str, removed: bool) {
        let mut config = self.projection.snapshot();
        config.relay_url = None;
        config.cloud_relay = Some(PersistedCloudRelayProfile {
            relay_url: relay_url.into(),
            user_id: "owner".into(),
            realm_id: "realm".into(),
            kernel_removal_pending: removed,
            ..Default::default()
        });
        self.projection.update(config);
    }

    /// `paired_at_start: false` pairs only after the carrier exists, as when a
    /// running kernel completes `/cloud link`.
    fn with_pairing(paired_at_start: bool) -> Self {
        Self::build(paired_at_start, Some(0))
    }

    fn build(paired_at_start: bool, port: Option<u16>) -> Self {
        Self::build_on(paired_at_start, port, Arc::new(rtc::host_addresses))
    }

    /// `interfaces` stands in for the machine's network interfaces.
    fn build_on(paired_at_start: bool, port: Option<u16>, interfaces: rtc::Interfaces) -> Self {
        Self::build_with_rtc(
            paired_at_start,
            port,
            rtc::RtcEndpoint::new(Some(0), interfaces),
        )
    }

    /// A kernel no account was ever linked to, started with this Cloud address.
    pub(super) fn never_linked(cloud_sign_in_origin: String) -> Self {
        let mut config = DaemonConfig::for_tests();
        config.cloud_sign_in_origin = Some(cloud_sign_in_origin);
        let rtc = rtc::RtcEndpoint::new(Some(0), Arc::new(rtc::host_addresses));
        Self::start(config, Some(0), rtc)
    }

    fn build_with_rtc(paired_at_start: bool, port: Option<u16>, rtc: rtc::RtcEndpoint) -> Self {
        let mut config = DaemonConfig::for_tests();
        let profile = PersistedCloudRelayProfile {
            kernel_credential: None,
            kernel_id: None,
            kernel_public_key_thumbprint: None,
            api_url: ORIGIN.into(),
            email: "user@example.test".into(),
            account_id: "account-1".into(),
            user_id: "user-1".into(),
            account_slug: "account".into(),
            realm_id: "realm-1".into(),
            relay_url: "wss://relay.example.test".into(),
            issuer_id: "issuer-1".into(),
            client_id: None,
            client_alias: None,
            machine_id: None,
            machine_credential: None,
            cloud_session_token: None,
            cloud_session_expires_at_ms: None,
            kernel_unlinked: false,
            kernel_removal_pending: false,
            token_expires_at_ms: None,
            direct_lease_public_key: None,
        };
        if paired_at_start {
            config.cloud_relay = Some(profile);
            return Self::start(config, port, rtc);
        }
        let kernel = Self::start(config, port, rtc);
        let mut paired = kernel.projection.snapshot();
        paired.cloud_relay = Some(profile);
        kernel.projection.update(paired);
        kernel
    }

    fn start(config: DaemonConfig, port: Option<u16>, rtc: rtc::RtcEndpoint) -> Self {
        let scratch = Scratch(
            std::path::PathBuf::from(config.user_config.state.path.as_ref().unwrap())
                .parent()
                .unwrap()
                .to_path_buf(),
        );
        let daemon_id = config.daemon_id.clone();
        let daemon_public_key = config.relay_public_key.clone();
        let app = DaemonApp::bootstrap(config).unwrap();
        let projection = app.config_projection_store();
        let router = Arc::new(CommandRouter::with_interactive_capacity(
            Arc::new(Mutex::new(app)),
            4,
        ));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let direct = LocalBrowserDirect::with_port(
            router,
            Arc::new(AtomicU64::new(1)),
            Arc::new(RelayEventRuntime::for_tests(64)),
            Arc::new(CommandResultCache::default()),
            shutdown_rx,
            port,
            rtc,
        );
        Self {
            direct,
            projection,
            daemon_id,
            daemon_public_key,
            _shutdown: shutdown_tx,
            _scratch: scratch,
        }
    }

    /// Mints a grant exactly as the relay carrier does.
    pub(super) async fn mint(
        &self,
        browser: &Browser,
        identity: RelayCallerIdentity,
    ) -> Result<Grant, RelayError> {
        let request = relay_crypto::encrypt_payload_for_peer(
            &browser.private_key,
            &self.daemon_public_key,
            br#"{"local_browser_connect":{}}"#,
        )
        .unwrap();
        let outcome = handle_daemon_request(
            &self.direct.router,
            &self.direct.command_sequence,
            Some(identity),
            request,
            &self.direct.command_result_cache,
            &Default::default(),
            Some(&self.direct),
        )
        .await;
        if let Some(error) = outcome.error {
            return Err(error);
        }
        let plaintext = relay_crypto::decrypt_payload_for_private_key(
            &browser.private_key,
            &outcome.encrypted_response.unwrap(),
        )
        .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&plaintext.plaintext).unwrap();
        Ok(serde_json::from_value(value["LocalBrowserConnectIssued"].clone()).unwrap())
    }
}

#[derive(Debug, Clone, serde::Deserialize)]
pub(super) struct Grant {
    pub(super) endpoint: String,
    pub(super) grant: String,
    kernel_id: String,
    endpoint_epoch: String,
    expires_at_ms: u64,
    #[serde(default)]
    expires_in_ms: Option<u64>,
}

type ClientSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn upgrade(endpoint: &str, origins: &[&str]) -> Result<ClientSocket, u16> {
    let mut request = endpoint.into_client_request().unwrap();
    for origin in origins {
        request
            .headers_mut()
            .append("origin", HeaderValue::from_str(origin).unwrap());
    }
    match tokio_tungstenite::connect_async(request).await {
        Ok((socket, _)) => Ok(socket),
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
            Err(response.status().as_u16())
        }
        Err(error) => panic!("unexpected upgrade failure: {error}"),
    }
}

async fn next_json(socket: &mut ClientSocket) -> serde_json::Value {
    loop {
        match timeout(Duration::from_secs(5), socket.next())
            .await
            .unwrap()
        {
            Some(Ok(Message::Text(text))) => return serde_json::from_str(&text).unwrap(),
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
            other => panic!("expected a text frame, got {other:?}"),
        }
    }
}

async fn send_json(socket: &mut ClientSocket, value: serde_json::Value) {
    socket
        .send(Message::Text(value.to_string().into()))
        .await
        .unwrap();
}

fn proof(browser: &Browser, kernel: &Kernel, plaintext: serde_json::Value) -> serde_json::Value {
    serde_json::to_value(
        relay_crypto::encrypt_payload_for_peer(
            &browser.private_key,
            &kernel.daemon_public_key,
            plaintext.to_string().as_bytes(),
        )
        .unwrap(),
    )
    .unwrap()
}

/// Runs the browser half of the handshake; returns the server's verdict frame.
async fn connect(
    kernel: &Kernel,
    browser: &Browser,
    grant: &Grant,
) -> (ClientSocket, serde_json::Value) {
    let mut socket = upgrade(&grant.endpoint, &[ORIGIN])
        .await
        .expect("upgrade admitted");
    let challenge = next_json(&mut socket).await;
    assert_eq!(challenge["kind"], "local_challenge");
    assert_eq!(challenge["kernel_id"], kernel.daemon_id.as_str());
    let proof = proof(
        browser,
        kernel,
        serde_json::json!({
            "grant": grant.grant,
            "challenge": challenge["challenge"],
            "origin": ORIGIN,
            "kernel_id": grant.kernel_id,
            "endpoint_epoch": grant.endpoint_epoch,
        }),
    );
    send_json(
        &mut socket,
        serde_json::json!({"kind": "local_connect", "proof": proof}),
    )
    .await;
    let verdict = next_json(&mut socket).await;
    if verdict["kind"] == "local_connected" {
        assert!(
            kernel
                .direct
                .leases
                .lock()
                .unwrap()
                .contains_key(&grant.grant),
            "connected was acknowledged before the lease became renewable"
        );
    }
    (socket, verdict)
}

#[test]
fn mp08_mp11_direct_carrier_dispatches_large_prompt_attachment() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let grant = kernel.mint(&browser, browser.identity()).await.unwrap();
        let (mut socket, verdict) = connect(&kernel, &browser, &grant).await;
        assert_eq!(verdict["kind"], "local_connected");
        let attachment = crate::session::PromptAttachment::new(
            "chariox-terminal://prompt-attachment/alpine.jpg",
            "image/jpeg",
            Some("alpine.jpg".into()),
        )
        .with_contents_base64(base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            vec![42; 4_835_079],
        ));
        let request = LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
            notify: None,
            session_id: "missing-session".into(),
            attachment_id: "client".into(),
            target_agent_id: None,
            prompt: "Describe the image".into(),
            attachments: vec![attachment],
        });
        send_json(&mut socket, serde_json::json!({
            "kind": "client_request", "request_id": "large", "target": {"daemon_id": kernel.daemon_id},
            "encrypted_request": proof(&browser, &kernel, serde_json::to_value(request).unwrap()),
        })).await;
        let response = next_json(&mut socket).await;
        assert_eq!(response["request_id"], "large");
        assert_eq!(
            response["error"]["code"], "session_not_found",
            "large attachment must reach dispatch"
        );
    });
}

#[test]
fn mp08_mp11_direct_carrier_refuses_oversize_without_closing() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let grant = kernel.mint(&browser, browser.identity()).await.unwrap();
        let (mut socket, verdict) = connect(&kernel, &browser, &grant).await;
        assert_eq!(verdict["kind"], "local_connected");
        let attachment = crate::session::PromptAttachment::new(
            "chariox-terminal://prompt-attachment/alpine-original.jpg",
            "image/jpeg",
            Some("alpine-original.jpg".into()),
        )
        .with_contents_base64(base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            vec![42; 14_679_474],
        ));
        let request = LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
            notify: None,
            session_id: "missing-session".into(),
            attachment_id: "client".into(),
            target_agent_id: None,
            prompt: "Describe the image".into(),
            attachments: vec![attachment],
        });
        send_json(&mut socket, serde_json::json!({
            "kind": "client_request", "request_id": "oversize", "target": {"daemon_id": kernel.daemon_id},
            "encrypted_request": proof(&browser, &kernel, serde_json::to_value(request).unwrap()),
        })).await;
        let refused = next_json(&mut socket).await;
        assert_eq!(refused["request_id"], "oversize");
        assert_eq!(refused["error"]["code"], "request_too_large");
        assert_eq!(refused["error"]["retryable"], false);
        assert!(refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains("12 MiB"));
        assert!(refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains("file.transfer"));
        send_json(&mut socket, serde_json::json!({
            "kind": "client_request", "request_id": "after-refusal", "target": {"daemon_id": kernel.daemon_id},
            "encrypted_request": proof(&browser, &kernel, serde_json::to_value(LocalDaemonRequest::ListSessions(ListSessionsRequest)).unwrap()),
        })).await;
        let response = next_json(&mut socket).await;
        assert_eq!(response["request_id"], "after-refusal");
        assert!(response["error"].is_null(), "carrier must remain usable");
    });
}

#[test]
fn mp08_mp11_direct_carrier_rejects_huge_frame_header_without_body() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let grant = kernel.mint(&browser, browser.identity()).await.unwrap();
        let (mut socket, verdict) = connect(&kernel, &browser, &grant).await;
        assert_eq!(verdict["kind"], "local_connected");
        // Send only a masked frame header: rejecting it must not wait for or
        // allocate the declared body. The stream is plain loopback WebSocket.
        let declared = chariox_relay::frame_transport::MAX_MESSAGE_BYTES as u64 * 2;
        let mut header = vec![0x81, 0xff];
        header.extend_from_slice(&declared.to_be_bytes());
        header.extend_from_slice(&[0; 4]);
        let tokio_tungstenite::MaybeTlsStream::Plain(stream) = socket.get_mut() else {
            panic!("expected plain loopback stream");
        };
        tokio::io::AsyncWriteExt::write_all(stream, &header)
            .await
            .unwrap();
        let closed = timeout(Duration::from_secs(5), socket.next())
            .await
            .expect("carrier waited for an abusive frame body");
        match closed {
            Some(Ok(Message::Text(text))) => {
                let close: serde_json::Value = serde_json::from_str(&text).unwrap();
                assert_eq!(close["kind"], "close");
            }
            None | Some(Err(_)) | Some(Ok(Message::Close(_))) => {}
            other => panic!("expected carrier closure, got {other:?}"),
        }
    });
}

#[test]
fn mp08_mp11_paired_browser_upgrades_and_dispatches_through_shared_relay_path() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let grant = kernel.mint(&browser, browser.identity()).await.unwrap();
        assert!(grant.endpoint.starts_with("ws://127.0.0.1:"));
        assert!(grant.endpoint.ends_with(LOCAL_BROWSER_PATH));
        assert!(grant.expires_at_ms <= crate::session::unix_epoch_ms() + GRANT_TTL_MS);

        let (mut socket, verdict) = connect(&kernel, &browser, &grant).await;
        assert_eq!(verdict["kind"], "local_connected", "{verdict}");
        assert_eq!(
            verdict["daemon_public_key"],
            kernel.daemon_public_key.as_str()
        );
        let kernel_proof: EncryptedRelayPayload =
            serde_json::from_value(verdict["proof"].clone()).unwrap();
        assert_eq!(kernel_proof.sender_public_key, kernel.daemon_public_key);
        let kernel_proof =
            relay_crypto::decrypt_payload_for_private_key(&browser.private_key, &kernel_proof)
                .unwrap();
        let kernel_proof: serde_json::Value =
            serde_json::from_slice(&kernel_proof.plaintext).unwrap();
        assert_eq!(kernel_proof["grant"], grant.grant.as_str());

        let request_key = Browser::new();
        let request = relay_crypto::encrypt_payload_for_peer(
            &request_key.private_key,
            &kernel.daemon_public_key,
            &serde_json::to_vec(&LocalDaemonRequest::ListSessions(ListSessionsRequest)).unwrap(),
        )
        .unwrap();
        send_json(
            &mut socket,
            serde_json::json!({
                "kind": "client_request",
                "request_id": "list-1",
                "target": {"daemon_id": kernel.daemon_id},
                "encrypted_request": request,
            }),
        )
        .await;
        let response = next_json(&mut socket).await;
        assert_eq!(response["kind"], "client_response", "{response}");
        assert_eq!(response["request_id"], "list-1");
        assert!(response["error"].is_null(), "{response}");
        let response: EncryptedRelayPayload =
            serde_json::from_value(response["encrypted_response"].clone()).unwrap();
        let response =
            relay_crypto::decrypt_payload_for_private_key(&request_key.private_key, &response)
                .unwrap();
        let response: serde_json::Value = serde_json::from_slice(&response.plaintext).unwrap();
        assert!(response.get("SessionsListed").is_some(), "{response}");

        send_json(
            &mut socket,
            serde_json::json!({
                "kind": "client_request",
                "request_id": "elsewhere",
                "target": {"daemon_id": "another-kernel"},
                "encrypted_request": request_key_payload(&kernel),
            }),
        )
        .await;
        let mismatch = next_json(&mut socket).await;
        assert_eq!(mismatch["error"]["code"], "target_mismatch");
    });
}

fn request_key_payload(kernel: &Kernel) -> EncryptedRelayPayload {
    relay_crypto::encrypt_payload_for_peer(
        &Browser::new().private_key,
        &kernel.daemon_public_key,
        b"{}",
    )
    .unwrap()
}

#[test]
fn mp08_kernel_paired_after_start_admits_its_first_browser() {
    large_stack(async {
        let kernel = Kernel::with_pairing(false);
        let browser = Browser::new();
        let grant = kernel.mint(&browser, browser.identity()).await.unwrap();
        let (_socket, verdict) = connect(&kernel, &browser, &grant).await;
        assert_eq!(verdict["kind"], "local_connected", "{verdict}");
    });
}

#[test]
fn mp08_default_endpoint_lets_several_kernels_share_a_machine() {
    large_stack(async {
        let browser = Browser::new();
        let first = Kernel::build(true, configured_port(None));
        let second = Kernel::build(true, configured_port(None));
        let first_grant = first.mint(&browser, browser.identity()).await.unwrap();
        let second_grant = second.mint(&browser, browser.identity()).await.unwrap();
        assert_ne!(first_grant.endpoint, second_grant.endpoint);
        for (kernel, grant) in [(&first, &first_grant), (&second, &second_grant)] {
            let (_socket, verdict) = connect(kernel, &browser, grant).await;
            assert_eq!(verdict["kind"], "local_connected", "{verdict}");
        }
    });
}

#[test]
fn mp11_idle_local_connections_cannot_pin_handshake_slots() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let grant = kernel.mint(&browser, browser.identity()).await.unwrap();
        let address = grant
            .endpoint
            .trim_start_matches("ws://")
            .trim_end_matches(LOCAL_BROWSER_PATH);
        let mut idle = Vec::new();
        for _ in 0..admission::MAX_PENDING_HANDSHAKES * 2 {
            idle.push(tokio::net::TcpStream::connect(address).await.unwrap());
        }
        sleep(Duration::from_millis(200)).await;
        // Well inside the five-second handshake deadline the idle peers hold.
        let (_socket, verdict) =
            timeout(Duration::from_secs(2), connect(&kernel, &browser, &grant))
                .await
                .expect("paired browser admitted while idle peers hold the endpoint");
        assert_eq!(verdict["kind"], "local_connected", "{verdict}");
    });
}

#[test]
fn mp11_upgrade_refuses_foreign_missing_null_and_duplicate_origins() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let grant = kernel.mint(&browser, browser.identity()).await.unwrap();
        for origins in [
            vec!["https://evil.example.test"],
            vec![],
            vec!["null"],
            vec![ORIGIN, ORIGIN],
            vec!["https://sub.cloud.example.test"],
            vec!["http://cloud.example.test"],
        ] {
            assert_eq!(
                upgrade(&grant.endpoint, &origins).await.err(),
                Some(403),
                "{origins:?}"
            );
        }
        let localhost = grant.endpoint.replace("127.0.0.1", "localhost");
        assert_eq!(upgrade(&localhost, &[ORIGIN]).await.err(), Some(403));
        let other_path = grant.endpoint.replace(LOCAL_BROWSER_PATH, "/kernel");
        assert_eq!(upgrade(&other_path, &[ORIGIN]).await.err(), Some(403));
        // Refusals did not spend the grant.
        let (_socket, verdict) = connect(&kernel, &browser, &grant).await;
        assert_eq!(verdict["kind"], "local_connected", "{verdict}");
    });
}

#[test]
fn mp11_grant_is_single_use_and_bound_to_key_challenge_and_expiry() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();

        // Wrong key: the proof is not from the key bound into the relay identity.
        let grant = kernel.mint(&browser, browser.identity()).await.unwrap();
        let (_socket, verdict) = connect(&kernel, &Browser::new(), &grant).await;
        assert_eq!(verdict["kind"], "close");
        assert_eq!(
            verdict["reason"],
            "local browser key does not match its grant"
        );

        // Replay: a redeemed grant cannot admit a second connection.
        let grant = kernel.mint(&browser, browser.identity()).await.unwrap();
        let (_first, verdict) = connect(&kernel, &browser, &grant).await;
        assert_eq!(verdict["kind"], "local_connected");
        let (_second, verdict) = connect(&kernel, &browser, &grant).await;
        assert_eq!(
            verdict["reason"],
            "local browser grant is unknown or already used"
        );

        // Replay of a whole proof onto a fresh connection fails its challenge.
        let grant = kernel.mint(&browser, browser.identity()).await.unwrap();
        let mut socket = upgrade(&grant.endpoint, &[ORIGIN]).await.unwrap();
        let _challenge = next_json(&mut socket).await;
        let stale = proof(
            &browser,
            &kernel,
            serde_json::json!({
                "grant": grant.grant, "challenge": "previous-challenge", "origin": ORIGIN,
                "kernel_id": grant.kernel_id, "endpoint_epoch": grant.endpoint_epoch,
            }),
        );
        send_json(
            &mut socket,
            serde_json::json!({"kind": "local_connect", "proof": stale}),
        )
        .await;
        assert_eq!(
            next_json(&mut socket).await["reason"],
            "local browser proof is not bound to this connection"
        );

        // Expired grant.
        let grant = kernel.mint(&browser, browser.identity()).await.unwrap();
        kernel
            .direct
            .grants
            .lock()
            .unwrap()
            .get_mut(&grant.grant)
            .unwrap()
            .expires_at_ms = 1;
        let (_socket, verdict) = connect(&kernel, &browser, &grant).await;
        assert_eq!(verdict["reason"], "local browser grant has expired");
    });
}

#[test]
fn mp11_grant_minting_requires_relay_carrier_and_bound_live_identity() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let mut unbound = browser.identity();
        unbound.public_key_thumbprint = None;
        assert_eq!(
            kernel.mint(&browser, unbound).await.unwrap_err().code,
            "unauthorized"
        );
        let mut other_key = browser.identity();
        other_key.public_key_thumbprint = Some("not-this-key".into());
        assert_eq!(
            kernel.mint(&browser, other_key).await.unwrap_err().code,
            "unauthorized"
        );
        let mut expired = browser.identity();
        expired.expires_at_ms = 1;
        assert_eq!(
            kernel.mint(&browser, expired).await.unwrap_err().code,
            "unauthorized"
        );
        let mut other_realm = browser.identity();
        other_realm.realm_id = "realm-2".into();
        assert_eq!(
            kernel.mint(&browser, other_realm).await.unwrap_err().code,
            "unauthorized"
        );

        let request = relay_crypto::encrypt_payload_for_peer(
            &browser.private_key,
            &kernel.daemon_public_key,
            br#"{"local_browser_connect":{}}"#,
        )
        .unwrap();
        let direct_carrier = handle_daemon_request(
            &kernel.direct.router,
            &kernel.direct.command_sequence,
            Some(browser.identity()),
            request,
            &kernel.direct.command_result_cache,
            &Default::default(),
            None,
        )
        .await;
        assert_eq!(
            direct_carrier.error.unwrap().code,
            "local_browser_unavailable"
        );
    });
}

#[test]
fn mp11_revocation_and_identity_expiry_close_admitted_sessions() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let grant = kernel.mint(&browser, browser.identity()).await.unwrap();
        let (mut socket, verdict) = connect(&kernel, &browser, &grant).await;
        assert_eq!(verdict["kind"], "local_connected");
        // Logout clears the Cloud pairing; the authority watcher retires the session.
        let mut unpaired = kernel.projection.snapshot();
        unpaired.cloud_relay = None;
        kernel.projection.update(unpaired);
        let close = next_json(&mut socket).await;
        assert_eq!(
            close,
            serde_json::json!({"kind": "close", "reason": "local browser authority revoked"})
        );
        // An unpaired kernel cannot mint another grant.
        assert_eq!(
            kernel
                .mint(&browser, browser.identity())
                .await
                .unwrap_err()
                .code,
            "local_browser_unavailable"
        );

        let kernel = Kernel::new();
        let mut short = browser.identity();
        short.expires_at_ms = crate::session::unix_epoch_ms() + 300;
        let grant = kernel.mint(&browser, short).await.unwrap();
        let (mut socket, verdict) = connect(&kernel, &browser, &grant).await;
        assert_eq!(verdict["kind"], "local_connected");
        assert_eq!(
            next_json(&mut socket).await["reason"],
            "relay token expired"
        );
    });
}

#[test]
fn mp11_authority_tracks_pairing_origin_and_kernel_key() {
    let mut config = DaemonConfig::for_tests();
    assert_eq!(current_authority(&config), None);
    config.cloud_relay = Some(PersistedCloudRelayProfile {
        kernel_credential: None,
        kernel_id: None,
        kernel_public_key_thumbprint: None,
        api_url: "https://cloud.example.test/".into(),
        email: String::new(),
        account_id: "account-1".into(),
        user_id: "user-1".into(),
        account_slug: String::new(),
        realm_id: "realm-1".into(),
        relay_url: String::new(),
        issuer_id: String::new(),
        client_id: None,
        client_alias: None,
        machine_id: None,
        machine_credential: None,
        cloud_session_token: None,
        cloud_session_expires_at_ms: None,
        kernel_unlinked: false,
        kernel_removal_pending: false,
        token_expires_at_ms: None,
        direct_lease_public_key: None,
    });
    let paired = current_authority(&config).unwrap();
    assert_eq!(paired.origin, ORIGIN);
    config.relay_public_key = "rotated".into();
    assert_ne!(current_authority(&config), Some(paired));

    assert_eq!(paired_cloud_origin("http://cloud.example.test"), None);
    assert_eq!(
        paired_cloud_origin("http://127.0.0.1:3000/api").as_deref(),
        Some("http://127.0.0.1:3000")
    );
    assert_eq!(
        paired_cloud_origin("https://val.example:8443/x").as_deref(),
        Some("https://val.example:8443")
    );
    assert_eq!(configured_port(None), Some(0));
    assert_eq!(configured_port(Some("off")), None);
    assert_eq!(configured_port(Some("43999")), Some(43999));
}

#[test]
fn local_browser_wire_includes_direct_renewal() {
    use sha2::{Digest, Sha256};
    assert_eq!(
        crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let payload = EncryptedRelayPayload {
        sender_public_key: "key".into(),
        nonce: "nonce".into(),
        ciphertext: "ciphertext".into(),
    };
    let server = [
        admission::ServerHandshakeFrame::LocalChallenge {
            kernel_id: "kernel",
            endpoint_epoch: "epoch",
            challenge: "challenge",
        },
        admission::ServerHandshakeFrame::LocalConnected {
            daemon_public_key: "kernel-key".into(),
            proof: payload.clone(),
        },
        admission::ServerHandshakeFrame::Close { reason: "reason" },
    ]
    .map(|frame| serde_json::to_value(frame).unwrap());
    let connect = serde_json::json!({"kind": "local_connect", "proof": payload});
    assert!(matches!(
        serde_json::from_value::<admission::ClientHandshakeFrame>(connect.clone()).unwrap(),
        admission::ClientHandshakeFrame::LocalConnect { .. }
    ));
    assert!(serde_json::from_value::<admission::ClientHandshakeFrame>(
        serde_json::json!({"kind": "local_connect", "proof": payload, "grant": "leak"})
    )
    .is_err());
    let wire = serde_json::json!({
        "local_protocol": crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
        "path": LOCAL_BROWSER_PATH,
        "default_port": configured_port(None),
        "request": {"local_browser_connect": {}},
        "terminal_request": {"local_terminal_connect": {}},
        "terminal_renew_request": {"local_terminal_renew": {"grant": "grant", "sequence": 1}},
        "terminal_response": ["LocalTerminalConnectIssued", "endpoint", "grant", "kernel_id", "endpoint_epoch", "expires_at_ms", "expires_in_ms", "paired_origin"],
        "terminal_renew_response": ["LocalTerminalLeaseRenewed", "expires_at_ms", "expires_in_ms", "next_sequence"],
        "direct_renew_request": {"kind": "direct_renew", "sequence": 1, "proof": "signed"},
        "direct_renew_response": ["direct_renewed", "next_sequence", "expires_at_ms", "expires_in_ms"],
        "direct_lease_ms": 300_000,
        "screen_signal": {"path": signal::PATH, "request": ["screen_offer_v1", "target", "admission", "ice", "offer"], "ice": ["host", "stun", "turn"], "response": ["screen_answer_v1", "offer_nonce", "LocalBrowserConnectIssued"]},
        "renew_request": {"local_browser_renew": {"grant": "grant", "sequence": 1}},
        "renew_response": ["LocalBrowserLeaseRenewed", "expires_at_ms", "expires_in_ms", "next_sequence"],
        "lease_ms": GRANT_TTL_MS,
        "response": ["LocalBrowserConnectIssued", "endpoint", "grant", "kernel_id", "endpoint_epoch", "expires_at_ms", "expires_in_ms"],
        "proof": ["grant", "challenge", "origin", "kernel_id", "endpoint_epoch"],
        "kernel_proof": ["grant", "challenge"],
        "client": connect,
        "server": server,
    });
    assert_eq!(
        format!("{:x}", Sha256::digest(serde_json::to_vec(&wire).unwrap())),
        "1b79abef589e7ee32ca5badcf9308d9dd91b1a2ab9bed1cdb4772caa5d6aeb38"
    );
}

#[test]
fn mp11_admitted_session_expires_without_relay_lease_renewal() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let grant = kernel.mint(&browser, browser.identity()).await.unwrap();
        kernel
            .direct
            .grants
            .lock()
            .unwrap()
            .get_mut(&grant.grant)
            .unwrap()
            .expires_at_ms = crate::session::unix_epoch_ms() + 200;
        let (mut socket, verdict) = connect(&kernel, &browser, &grant).await;
        assert_eq!(verdict["kind"], "local_connected");
        let closed = timeout(Duration::from_secs(1), next_json(&mut socket)).await;
        assert!(
            closed.is_ok(),
            "admitted browser outlived its relay-renewed lease"
        );
        assert_eq!(closed.unwrap()["kind"], "close");
    });
}

// MP-11: real encrypted relay dispatch, not an independently authorized path.
async fn renew(
    kernel: &Kernel,
    browser: &Browser,
    identity: RelayCallerIdentity,
    grant: &Grant,
    sequence: u64,
    via_relay: bool,
) -> RelayRequestOutcome {
    let request = relay_crypto::encrypt_payload_for_peer(
        &browser.private_key,
        &kernel.daemon_public_key,
        serde_json::json!({"local_browser_renew": {"grant": grant.grant, "sequence": sequence}})
            .to_string()
            .as_bytes(),
    )
    .unwrap();
    handle_daemon_request(
        &kernel.direct.router,
        &kernel.direct.command_sequence,
        Some(identity),
        request,
        &kernel.direct.command_result_cache,
        &Default::default(),
        if via_relay {
            Some(&kernel.direct)
        } else {
            None
        },
    )
    .await
}

#[test]
fn mp11_renewal_requires_relay_live_same_key_user_and_one_use_sequence() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let grant = kernel.mint(&browser, browser.identity()).await.unwrap();
        assert!(
            renew(&kernel, &browser, browser.identity(), &grant, 1, true)
                .await
                .error
                .is_some(),
            "unredeemed grant renewed"
        );
        let (mut socket, verdict) = connect(&kernel, &browser, &grant).await;
        assert_eq!(verdict["kind"], "local_connected");
        assert!(
            renew(&kernel, &browser, browser.identity(), &grant, 1, false)
                .await
                .error
                .is_some(),
            "direct carrier renewed itself"
        );
        let foreign = Browser::new();
        assert!(
            renew(&kernel, &foreign, foreign.identity(), &grant, 1, true)
                .await
                .error
                .is_some(),
            "foreign key renewed"
        );
        let mut other_user = browser.identity();
        other_user.user_id = Some("other-user".into());
        assert!(
            renew(&kernel, &browser, other_user, &grant, 1, true)
                .await
                .error
                .is_some(),
            "foreign user renewed"
        );
        let mut expired = browser.identity();
        expired.expires_at_ms = 1;
        assert!(
            renew(&kernel, &browser, expired, &grant, 1, true)
                .await
                .error
                .is_some(),
            "expired identity renewed"
        );
        let mut long = browser.identity();
        long.expires_at_ms += GRANT_TTL_MS;
        assert!(
            renew(&kernel, &browser, long, &grant, 1, true)
                .await
                .error
                .is_some(),
            "long-lived identity renewed"
        );
        let mut short_identity = browser.identity();
        short_identity.expires_at_ms = crate::session::unix_epoch_ms() + 20_000;
        assert!(
            renew(&kernel, &browser, short_identity.clone(), &grant, 1, true)
                .await
                .error
                .is_none(),
            "valid relay renewal denied"
        );
        assert!(
            renew(&kernel, &browser, short_identity.clone(), &grant, 1, true)
                .await
                .error
                .is_some(),
            "renewal replay accepted"
        );
        socket.close(None).await.unwrap();
        for _ in 0..100 {
            if !kernel
                .direct
                .leases
                .lock()
                .unwrap()
                .contains_key(&grant.grant)
            {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        assert!(
            renew(&kernel, &browser, short_identity, &grant, 2, true)
                .await
                .error
                .is_some(),
            "retired session renewed"
        );
    });
}

/// MP-08/MP-11 (F5): Cloud mints each 10-second lease token with a new
/// subject. The session must keep dispatching as the caller it was admitted
/// as, or the kernel browser refuses the displays and mirrors it opened.
#[test]
fn mp08_mp11_renewal_with_a_new_cloud_subject_keeps_the_session_caller() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let grant = kernel.mint(&browser, browser.identity()).await.unwrap();
        let (_socket, verdict) = connect(&kernel, &browser, &grant).await;
        assert_eq!(verdict["kind"], "local_connected");
        let mut renewed = browser.identity();
        renewed.subject = "browser:user-1:next-lease-token".into();
        renewed.expires_at_ms = crate::session::unix_epoch_ms() + 20_000;
        let outcome = renew(&kernel, &browser, renewed.clone(), &grant, 1, true).await;
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        let session = kernel.direct.leases.lock().unwrap()[&grant.grant]
            .expiry
            .borrow()
            .identity
            .clone();
        assert_eq!(session.subject, browser.identity().subject);
        assert_eq!(session.expires_at_ms, renewed.expires_at_ms);
        assert_eq!(
            crate::runtime::command::KernelCaller::from_relay_identity(session).caller_id,
            crate::runtime::command::KernelCaller::from_relay_identity(browser.identity())
                .caller_id,
        );
    });
}

#[test]
fn mp11_relay_renewal_extends_the_socket_only_to_short_identity_expiry() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let grant = kernel.mint(&browser, browser.identity()).await.unwrap();
        kernel
            .direct
            .grants
            .lock()
            .unwrap()
            .get_mut(&grant.grant)
            .unwrap()
            .expires_at_ms = crate::session::unix_epoch_ms() + 300;
        let (mut socket, verdict) = connect(&kernel, &browser, &grant).await;
        assert_eq!(verdict["kind"], "local_connected");
        let mut short = browser.identity();
        short.expires_at_ms = crate::session::unix_epoch_ms() + 900;
        assert!(renew(&kernel, &browser, short.clone(), &grant, 1, true)
            .await
            .error
            .is_none());
        sleep(Duration::from_millis(350)).await;
        let request = relay_crypto::encrypt_payload_for_peer(
            &browser.private_key,
            &kernel.daemon_public_key,
            &serde_json::to_vec(&LocalDaemonRequest::ListSessions(ListSessionsRequest)).unwrap(),
        )
        .unwrap();
        send_json(
            &mut socket,
            serde_json::json!({ "kind": "client_request", "request_id": "lease-live",
            "target": { "daemon_id": kernel.daemon_id }, "encrypted_request": request }),
        )
        .await;
        let response = next_json(&mut socket).await;
        assert_eq!(
            response["kind"], "client_response",
            "renewed socket did not outlive initial lease"
        );
        assert!(response["error"].is_null());
        let close = timeout(Duration::from_secs(1), next_json(&mut socket))
            .await
            .unwrap();
        assert_eq!(close["kind"], "close");
        assert!(
            renew(&kernel, &browser, short, &grant, 2, true)
                .await
                .error
                .is_some(),
            "expired socket revived"
        );
    });
}

#[test]
fn abandoning_admission_retires_the_lease_before_session_start() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let grant = kernel.mint(&browser, browser.identity()).await.unwrap();
        let identity = browser.identity();
        let proof = identity.public_key_thumbprint.as_deref().unwrap();
        let redeemed = kernel.direct.redeem_grant(&grant.grant, proof).unwrap();
        let active = kernel.direct.activate_lease(redeemed);
        assert!(kernel
            .direct
            .leases
            .lock()
            .unwrap()
            .contains_key(&grant.grant));
        drop(active);
        assert!(kernel
            .direct
            .renew_lease(&identity, &grant.grant, 1)
            .is_err());
        assert!(kernel.direct.redeem_grant(&grant.grant, proof).is_err());
    });
}

/// Only a grant redeemed over its loopback endpoint can renew.
async fn redeemed(kernel: &Kernel, browser: &Browser, grant: &Grant) -> ClientSocket {
    let (socket, verdict) = connect(kernel, browser, grant).await;
    assert_eq!(verdict["kind"], "local_connected");
    socket
}

fn renewed_lease(browser: &Browser, outcome: RelayRequestOutcome) -> serde_json::Value {
    assert!(
        outcome.error.is_none(),
        "renewal refused: {:?}",
        outcome.error
    );
    let plaintext = relay_crypto::decrypt_payload_for_private_key(
        &browser.private_key,
        &outcome.encrypted_response.unwrap(),
    )
    .unwrap();
    serde_json::from_slice::<serde_json::Value>(&plaintext.plaintext).unwrap()
        ["LocalBrowserLeaseRenewed"]
        .clone()
}

async fn admitted_lease(kernel: &Kernel, browser: &Browser) -> (ClientSocket, Grant) {
    let grant = kernel.mint(browser, browser.identity()).await.unwrap();
    let socket = redeemed(kernel, browser, &grant).await;
    (socket, grant)
}

#[test]
fn mp11_short_leases_tolerate_bounded_clock_skew_with_cloud() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let now = crate::session::unix_epoch_ms;

        // This kernel's clock is 5 s behind Cloud: a fresh 30-second identity
        // looks like 35 s, but the lease stays 30 s on this clock.
        let mut behind = browser.identity();
        behind.expires_at_ms = now() + 35_000;
        let grant = kernel.mint(&browser, behind.clone()).await.unwrap();
        assert!(grant.expires_at_ms <= now() + 30_000);
        let (_socket, grant) = admitted_lease(&kernel, &browser).await;
        let lease = renewed_lease(
            &browser,
            renew(&kernel, &browser, behind, &grant, 1, true).await,
        );
        assert!(lease["expires_at_ms"].as_u64().unwrap() <= now() + 30_000);

        // This kernel's clock is 15 s ahead: the lease ends with the identity,
        // because every relay dispatch requires a live identity, and still
        // outlasts the 10-second renewal cadence.
        let mut ahead = browser.identity();
        ahead.expires_at_ms = now() + 15_000;
        let lease = renewed_lease(
            &browser,
            renew(&kernel, &browser, ahead.clone(), &grant, 2, true).await,
        );
        assert_eq!(lease["expires_at_ms"], ahead.expires_at_ms);

        // Beyond the allowance, long-lived and expired identities stay refused.
        let mut long = browser.identity();
        long.expires_at_ms = now() + GRANT_TTL_MS + CLOCK_SKEW_ALLOWANCE_MS + 1_000;
        assert_eq!(
            kernel.mint(&browser, long.clone()).await.unwrap_err().code,
            "unauthorized"
        );
        assert!(renew(&kernel, &browser, long, &grant, 3, true)
            .await
            .error
            .is_some());
        let mut expired = browser.identity();
        expired.expires_at_ms = now() - 1;
        assert!(renew(&kernel, &browser, expired, &grant, 3, true)
            .await
            .error
            .is_some());
    });
}

#[test]
fn mp11_renewal_recovers_a_lost_response_without_accepting_replays() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let (_socket, grant) = admitted_lease(&kernel, &browser).await;
        // Sequence 1 was spent but its response was lost: the browser retries
        // with the next sequence, whether or not the kernel applied 1.
        let lease = renewed_lease(
            &browser,
            renew(&kernel, &browser, browser.identity(), &grant, 2, true).await,
        );
        assert_eq!(lease["next_sequence"], 3);
        for replay in [1, 2] {
            assert!(
                renew(&kernel, &browser, browser.identity(), &grant, replay, true)
                    .await
                    .error
                    .is_some(),
                "sequence {replay} replayed"
            );
        }
        let lease = renewed_lease(
            &browser,
            renew(&kernel, &browser, browser.identity(), &grant, 3, true).await,
        );
        assert_eq!(lease["next_sequence"], 4);
    });
}

// MP-08/MP-11: a clock step has an actionable reason and does not spend the sequence.
#[test]
fn mp11_renewal_skew_refusal_is_distinct_and_sequence_stays_usable() {
    large_stack(async {
        super::super::daemon_requests::renewal_refusals::reset_for_test();
        let capture = crate::logging::capture::start();
        let kernel = Kernel::new();
        let browser = Browser::new();
        let (_socket, grant) = admitted_lease(&kernel, &browser).await;
        let mut skewed = browser.identity();
        skewed.expires_at_ms += CLOCK_SKEW_ALLOWANCE_MS + 1_000;
        let error = renew(&kernel, &browser, skewed, &grant, 1, true)
            .await
            .error
            .expect("skewed identity renewed");
        assert!(
            capture.records().iter().any(|record| record
                .contains("local browser lease renewal refused")
                && record.contains("local_browser_lease_clock_skew")
                && record.contains("system clock is synchronized")),
            "encrypted renewal refusal produced no actionable kernel warning"
        );
        assert_eq!(error.code, "local_browser_lease_clock_skew");
        assert!(error.message.contains("system clock is synchronized"));
        assert!(error
            .message
            .contains("expires more than 40 seconds ahead of the kernel clock"));
        // An expired identity (including a kernel clock ahead of Cloud) is
        // refused by ordinary relay authentication, not this ceiling check.
        let mut expired = browser.identity();
        expired.expires_at_ms = crate::session::unix_epoch_ms() - 1;
        let error = renew(&kernel, &browser, expired, &grant, 1, true)
            .await
            .error
            .expect("expired identity renewed");
        assert_eq!(error.code, "unauthorized");
        let lease = renewed_lease(
            &browser,
            renew(&kernel, &browser, browser.identity(), &grant, 1, true).await,
        );
        assert_eq!(lease["next_sequence"], 2);
    });
}

// MP-08/MP-11: all carriers share the process warning budget, including relay-only refusals.
#[test]
fn mp11_renewal_refusal_warning_budget_is_shared_across_carriers() {
    large_stack(async {
        super::super::daemon_requests::renewal_refusals::reset_for_test();
        let prior_capture = crate::logging::capture::start();
        crate::logging::warn_with_fields(
            "daemon.local_browser",
            "local browser lease renewal refused",
            serde_json::json!({"code": "local_browser_lease_denied"}),
        );
        let capture = crate::logging::capture::start();
        let capture_start = capture.records().len();
        let browser = Browser::new();
        for _ in 0..2 {
            let kernel = Kernel::new();
            let grant = kernel.mint(&browser, browser.identity()).await.unwrap();
            for via_relay in [true, false] {
                assert!(
                    renew(&kernel, &browser, browser.identity(), &grant, 1, via_relay)
                        .await
                        .error
                        .is_some()
                );
            }
        }
        assert_eq!(
            capture
                .records()
                .iter()
                .skip(capture_start)
                .filter(|record| {
                    record.contains("local browser lease renewal refused")
                        && (record.contains("local_browser_lease_denied")
                            || record.contains("local_browser_unavailable"))
                })
                .count(),
            1,
            "carriers must share the kernel process warning budget"
        );
        drop(prior_capture);
    });
}

#[test]
fn mp11_admitted_direct_command_settles_once_after_disconnect_and_relay_retry() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let grant = kernel.mint(&browser, browser.identity()).await.unwrap();
        let (mut socket, verdict) = connect(&kernel, &browser, &grant).await;
        assert_eq!(verdict["kind"], "local_connected");
        let (reserved, release) = kernel
            .direct
            .command_result_cache
            .pause_next_dispatch_for_test()
            .await;
        let workspace = std::env::current_dir()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let request = LocalDaemonRequest::CreateSession(crate::session::CreateSessionRequest::new(
            &workspace, &workspace,
        ));
        let envelope =
            serde_json::json!({ "command_id": "mp11-disconnect-create", "request": request });
        let encrypted = relay_crypto::encrypt_payload_for_peer(
            &browser.private_key,
            &kernel.daemon_public_key,
            envelope.to_string().as_bytes(),
        )
        .unwrap();
        send_json(&mut socket, serde_json::json!({ "kind": "client_request", "request_id": "create", "target": {"daemon_id": kernel.daemon_id}, "encrypted_request": encrypted })).await;
        timeout(Duration::from_secs(2), reserved)
            .await
            .expect("command was not reserved")
            .unwrap();
        socket.close(None).await.unwrap();
        for _ in 0..200 {
            if !kernel
                .direct
                .leases
                .lock()
                .unwrap()
                .contains_key(&grant.grant)
            {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        assert!(
            !kernel
                .direct
                .leases
                .lock()
                .unwrap()
                .contains_key(&grant.grant),
            "direct session did not close"
        );
        let _ = release.send(());
        let display_subscriptions = Default::default();
        let retry = handle_daemon_request(
            &kernel.direct.router,
            &kernel.direct.command_sequence,
            Some(browser.identity()),
            encrypted.clone(),
            &kernel.direct.command_result_cache,
            &display_subscriptions,
            Some(&kernel.direct),
        );
        let outcome = timeout(Duration::from_secs(2), retry)
            .await
            .expect("accepted direct command left a pending cache receipt after disconnect");
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        let first = relay_crypto::decrypt_payload_for_private_key(
            &browser.private_key,
            &outcome.encrypted_response.unwrap(),
        )
        .unwrap();
        let replay = handle_daemon_request(
            &kernel.direct.router,
            &kernel.direct.command_sequence,
            Some(browser.identity()),
            encrypted,
            &kernel.direct.command_result_cache,
            &Default::default(),
            Some(&kernel.direct),
        )
        .await;
        // A second retry within ten seconds is not answered with the result again (nor run
        // again): it is told the answer was already given and may ask later.
        let refused = replay.error.expect("a second retry waits out the window");
        assert_eq!(refused.code, "duplicate_command_unavailable");
        assert!(refused.retryable && replay.encrypted_response.is_none());
        drop(first);
        let sessions = relay_crypto::encrypt_payload_for_peer(
            &browser.private_key,
            &kernel.daemon_public_key,
            serde_json::to_vec(&LocalDaemonRequest::ListSessions(ListSessionsRequest))
                .unwrap()
                .as_slice(),
        )
        .unwrap();
        let listed = handle_daemon_request(
            &kernel.direct.router,
            &kernel.direct.command_sequence,
            Some(browser.identity()),
            sessions,
            &kernel.direct.command_result_cache,
            &Default::default(),
            Some(&kernel.direct),
        )
        .await;
        let list = relay_crypto::decrypt_payload_for_private_key(
            &browser.private_key,
            &listed.encrypted_response.unwrap(),
        )
        .unwrap();
        let list: serde_json::Value = serde_json::from_slice(&list.plaintext).unwrap();
        assert_eq!(
            list["SessionsListed"]["sessions"].as_array().unwrap().len(),
            1
        );
    });
}

// A command that finishes after several retry windows was retried inside each of them. The
// client abandons a stalled attempt and keeps the newest, so every retry that waited for the
// original receives the result: answering one waiter left the live attempt of a slice operation
// that ran for minutes with `duplicate_command_unavailable`.
#[test]
fn every_retry_of_a_pending_command_is_answered_when_it_finishes() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        kernel.mint(&browser, browser.identity()).await.unwrap();
        let cache = kernel.direct.command_result_cache.clone();
        cache.set_retry_answer_interval_for_test(Duration::from_millis(300));
        let (reserved, release) = cache.pause_next_dispatch_for_test().await;
        let workspace = std::env::current_dir()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let request = LocalDaemonRequest::CreateSession(crate::session::CreateSessionRequest::new(
            &workspace, &workspace,
        ));
        let envelope =
            serde_json::json!({ "command_id": "retry-window-create", "request": request });
        let encrypted = relay_crypto::encrypt_payload_for_peer(
            &browser.private_key,
            &kernel.daemon_public_key,
            envelope.to_string().as_bytes(),
        )
        .unwrap();
        let ask = |direct: Arc<LocalBrowserDirect>, identity, encrypted| {
            tokio::spawn(async move {
                handle_daemon_request(
                    &direct.router,
                    &direct.command_sequence,
                    Some(identity),
                    encrypted,
                    &direct.command_result_cache,
                    &Default::default(),
                    Some(&direct),
                )
                .await
            })
        };
        let original = ask(kernel.direct.clone(), browser.identity(), encrypted.clone());
        timeout(Duration::from_secs(2), reserved)
            .await
            .expect("command was not reserved")
            .unwrap();
        // The command stays pending across three retry windows of 300 ms.
        let mut retries = Vec::new();
        for _ in 0..3 {
            sleep(Duration::from_millis(350)).await;
            retries.push(ask(
                kernel.direct.clone(),
                browser.identity(),
                encrypted.clone(),
            ));
        }
        let _ = release.send(());
        assert!(timeout(Duration::from_secs(10), original)
            .await
            .expect("the original command did not finish")
            .unwrap()
            .error
            .is_none());
        for retry in retries {
            let outcome = timeout(Duration::from_secs(10), retry)
                .await
                .expect("a retry was left waiting")
                .unwrap();
            assert!(
                outcome.error.is_none(),
                "a retry that waited for the original is answered, not told the result is unavailable"
            );
        }
    });
}

// MP-08/MP-11: an ordinary paired CLI identity may outlive its explicit
// terminal lease. Only authenticated relay renewal extends that short lease.
pub(super) async fn terminal_request(
    kernel: &Kernel,
    terminal: &Browser,
    identity: RelayCallerIdentity,
    body: serde_json::Value,
    via_relay: bool,
) -> Result<serde_json::Value, RelayError> {
    let request = relay_crypto::encrypt_payload_for_peer(
        &terminal.private_key,
        &kernel.daemon_public_key,
        body.to_string().as_bytes(),
    )
    .unwrap();
    let outcome = handle_daemon_request(
        &kernel.direct.router,
        &kernel.direct.command_sequence,
        Some(identity),
        request,
        &kernel.direct.command_result_cache,
        &Default::default(),
        if via_relay {
            Some(&kernel.direct)
        } else {
            None
        },
    )
    .await;
    if let Some(error) = outcome.error {
        return Err(error);
    }
    let plaintext = relay_crypto::decrypt_payload_for_private_key(
        &terminal.private_key,
        &outcome.encrypted_response.unwrap(),
    )
    .unwrap();
    Ok(serde_json::from_slice(&plaintext.plaintext).unwrap())
}

#[test]
fn mp08_mp11_terminal_short_lease_uses_shared_bound_admission() {
    large_stack(async {
        let kernel = Kernel::new();
        let terminal = Browser::new();
        let mut identity = terminal.identity();
        identity.subject = "terminal:cli-1".into();
        identity.expires_at_ms = crate::session::unix_epoch_ms() + 900_000;
        assert!(
            kernel.mint(&terminal, identity.clone()).await.is_err(),
            "browser admission must still refuse long-lived identities"
        );
        let before = crate::session::unix_epoch_ms();
        let issued = terminal_request(
            &kernel,
            &terminal,
            identity.clone(),
            serde_json::json!({"local_terminal_connect": {}}),
            true,
        )
        .await
        .unwrap();
        let issued = &issued["LocalTerminalConnectIssued"];
        assert_eq!(issued["paired_origin"], ORIGIN);
        assert!(issued["expires_at_ms"].as_u64().unwrap() <= before + 30_100);
        let grant: Grant = serde_json::from_value(issued.clone()).unwrap();
        let (mut socket, verdict) = connect(&kernel, &terminal, &grant).await;
        assert_eq!(verdict["kind"], "local_connected");
        let renewal =
            serde_json::json!({"local_terminal_renew": {"grant": grant.grant, "sequence": 1}});
        assert!(
            terminal_request(&kernel, &terminal, identity.clone(), renewal.clone(), false)
                .await
                .is_err()
        );
        let mut foreign = identity.clone();
        foreign.user_id = Some("another-user".into());
        assert!(
            terminal_request(&kernel, &terminal, foreign, renewal.clone(), true)
                .await
                .is_err()
        );
        let mut unbound = identity.clone();
        unbound.public_key_thumbprint = None;
        assert!(
            terminal_request(&kernel, &terminal, unbound, renewal.clone(), true)
                .await
                .is_err()
        );
        let renewed = terminal_request(&kernel, &terminal, identity.clone(), renewal.clone(), true)
            .await
            .unwrap();
        assert_eq!(renewed["LocalTerminalLeaseRenewed"]["next_sequence"], 2);
        assert!(
            renewed["LocalTerminalLeaseRenewed"]["expires_at_ms"]
                .as_u64()
                .unwrap()
                <= crate::session::unix_epoch_ms() + 30_000
        );
        assert!(
            terminal_request(&kernel, &terminal, identity.clone(), renewal, true)
                .await
                .is_err()
        );
        assert!(
            renew(&kernel, &terminal, terminal.identity(), &grant, 2, true)
                .await
                .error
                .is_some(),
            "browser renewal cannot change a terminal lease"
        );
        socket.close(None).await.unwrap();
        assert!(terminal_request(
            &kernel,
            &terminal,
            identity,
            serde_json::json!({"local_terminal_connect": {}}),
            false
        )
        .await
        .is_err());
    });
}

/// MP-08/MP-11 protocol 917: a WebRTC client over real UDP, driven by str0m.
struct RtcClient {
    rtc: str0m::Rtc,
    socket: tokio::net::UdpSocket,
    channel: str0m::channel::ChannelId,
    open: bool,
    frames: std::collections::VecDeque<serde_json::Value>,
    partial: Vec<u8>,
    pings: usize,
    answer_pings: bool,
    /// Bytes per second the client's downlink delivers, like a slow link;
    /// later datagrams wait in the socket buffer or are lost there.
    downlink: Option<(u64, std::time::Instant, u64)>,
}

impl RtcClient {
    /// Offers one data channel from a socket on the first usable host address.
    fn offer() -> (Self, String) {
        let ip = rtc::host_addresses_for_tests()
            .into_iter()
            .find(|ip| ip.is_ipv4())
            .expect("a non-loopback IPv4 interface for the WebRTC test");
        Self::offer_from(ip)
    }

    fn offer_from(ip: std::net::IpAddr) -> (Self, String) {
        let socket = std::net::UdpSocket::bind((ip, 0)).unwrap();
        socket.set_nonblocking(true).unwrap();
        let socket = tokio::net::UdpSocket::from_std(socket).unwrap();
        let mut rtc = str0m::RtcConfig::new()
            .set_crypto_provider(Arc::new(str0m::crypto::from_feature_flags()))
            .build(std::time::Instant::now());
        rtc.add_local_candidate(
            str0m::Candidate::host(socket.local_addr().unwrap(), "udp").unwrap(),
        );
        let mut api = rtc.sdp_api();
        let channel = api.add_channel("chariox".into());
        let (offer, pending) = api.apply().unwrap();
        let client = Self {
            rtc,
            socket,
            channel,
            open: false,
            frames: Default::default(),
            partial: Vec::new(),
            pings: 0,
            answer_pings: true,
            downlink: None,
        };
        PENDING_OFFER.with(|slot| *slot.borrow_mut() = Some(pending));
        (client, offer.to_sdp_string())
    }

    fn accept(&mut self, answer: &str) {
        let pending = PENDING_OFFER.with(|slot| slot.borrow_mut().take()).unwrap();
        let answer = str0m::change::SdpAnswer::from_sdp_string(answer).unwrap();
        self.rtc.sdp_api().accept_answer(pending, answer).unwrap();
    }

    /// Drives the peer until `ready` holds or five seconds pass.
    async fn pump(&mut self, ready: impl Fn(&Self) -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !ready(self) {
            assert!(
                std::time::Instant::now() < deadline,
                "WebRTC client timed out"
            );
            self.step().await;
        }
    }

    /// Sends every pending transmit and handles one datagram or timeout.
    async fn step(&mut self) {
        let wait = loop {
            match self.rtc.poll_output().unwrap() {
                str0m::Output::Transmit(transmit) => {
                    let _ = self
                        .socket
                        .send_to(&transmit.contents, transmit.destination)
                        .await;
                }
                str0m::Output::Event(str0m::Event::ChannelOpen(id, _)) if id == self.channel => {
                    self.open = true;
                }
                str0m::Output::Event(str0m::Event::ChannelData(data)) => {
                    let (&kind, payload) = data.data.split_first().unwrap();
                    match kind {
                        0 | 1 => {
                            self.partial.extend_from_slice(payload);
                            if kind == 0 {
                                let frame = std::mem::take(&mut self.partial);
                                self.frames
                                    .push_back(serde_json::from_slice(&frame).unwrap());
                            }
                        }
                        2 => {
                            self.pings += 1;
                            if self.answer_pings {
                                let mut channel = self.rtc.channel(self.channel).unwrap();
                                assert!(channel.write(true, &[3]).unwrap());
                            }
                        }
                        _ => {}
                    }
                }
                str0m::Output::Event(_) => {}
                str0m::Output::Timeout(at) => {
                    break at
                        .saturating_duration_since(std::time::Instant::now())
                        .min(Duration::from_millis(20))
                }
            }
        };
        let mut buf = [0_u8; 2048];
        let input = match timeout(wait, self.socket.recv_from(&mut buf)).await {
            Ok(Ok((len, source))) => {
                if let Some((rate, since, received)) = self.downlink.as_mut() {
                    *received += len as u64;
                    let due = *since + Duration::from_secs_f64(*received as f64 / *rate as f64);
                    tokio::time::sleep_until(due.into()).await;
                }
                str0m::Input::Receive(
                    std::time::Instant::now(),
                    str0m::net::Receive {
                        proto: str0m::net::Protocol::Udp,
                        source,
                        destination: self.socket.local_addr().unwrap(),
                        contents: buf[..len].try_into().unwrap(),
                    },
                )
            }
            _ => str0m::Input::Timeout(std::time::Instant::now()),
        };
        self.rtc.handle_input(input).unwrap();
    }

    /// Sends a text frame in 16 KiB fragments, as the browser does.
    async fn send_json(&mut self, value: serde_json::Value) {
        let text = value.to_string();
        let mut chunks = text.as_bytes().chunks(16 * 1024).peekable();
        while let Some(chunk) = chunks.next() {
            let mut fragment = vec![if chunks.peek().is_some() { 1 } else { 0 }];
            fragment.extend_from_slice(chunk);
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while !self
                .rtc
                .channel(self.channel)
                .unwrap()
                .write(true, &fragment)
                .unwrap()
            {
                assert!(std::time::Instant::now() < deadline, "SCTP stayed full");
                self.step().await;
            }
        }
    }

    async fn next_json(&mut self) -> serde_json::Value {
        self.pump(|client| !client.frames.is_empty()).await;
        self.frames.pop_front().unwrap()
    }
}

thread_local! {
    static PENDING_OFFER: std::cell::RefCell<Option<str0m::change::SdpPendingOffer>> =
        const { std::cell::RefCell::new(None) };
}

impl Kernel {
    /// Mints a data-channel grant exactly as the relay carrier does.
    async fn mint_rtc(&self, browser: &Browser, offer: &str) -> serde_json::Value {
        let body = serde_json::json!({"local_browser_connect": {"offer": offer}});
        let request = relay_crypto::encrypt_payload_for_peer(
            &browser.private_key,
            &self.daemon_public_key,
            body.to_string().as_bytes(),
        )
        .unwrap();
        let outcome = handle_daemon_request(
            &self.direct.router,
            &self.direct.command_sequence,
            Some(browser.identity()),
            request,
            &self.direct.command_result_cache,
            &Default::default(),
            Some(&self.direct),
        )
        .await;
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        let plaintext = relay_crypto::decrypt_payload_for_private_key(
            &browser.private_key,
            &outcome.encrypted_response.unwrap(),
        )
        .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&plaintext.plaintext).unwrap();
        value["LocalBrowserConnectIssued"].clone()
    }
}

async fn rtc_handshake(
    kernel: &Kernel,
    browser: &Browser,
    client: &mut RtcClient,
    issued: &serde_json::Value,
    grant: &str,
) -> serde_json::Value {
    client.pump(|client| client.open).await;
    let challenge = client.next_json().await;
    assert_eq!(challenge["kind"], "local_challenge", "{challenge}");
    assert_eq!(challenge["endpoint_epoch"], issued["endpoint_epoch"]);
    let proof = proof(
        browser,
        kernel,
        serde_json::json!({
            "grant": grant,
            "challenge": challenge["challenge"],
            "origin": ORIGIN,
            "kernel_id": issued["kernel_id"],
            "endpoint_epoch": issued["endpoint_epoch"],
        }),
    );
    client
        .send_json(serde_json::json!({"kind": "local_connect", "proof": proof}))
        .await;
    client.next_json().await
}

#[test]
fn mp08_webrtc_offer_admits_a_data_channel_that_dispatches_through_the_relay_path() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let (mut client, offer) = RtcClient::offer();
        let issued = kernel.mint_rtc(&browser, &offer).await;
        assert!(issued.get("endpoint").is_none(), "{issued}");
        client.accept(issued["answer"].as_str().expect("an SDP answer"));
        let grant = issued["grant"].as_str().unwrap().to_owned();
        let verdict = rtc_handshake(&kernel, &browser, &mut client, &issued, &grant).await;
        assert_eq!(verdict["kind"], "local_connected", "{verdict}");

        // A frame spanning several 16 KiB fragments reaches dispatch whole.
        let attachment = crate::session::PromptAttachment::new(
            "chariox-terminal://prompt-attachment/large.jpg",
            "image/jpeg",
            Some("large.jpg".into()),
        )
        .with_contents_base64(base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            vec![42; 100_000],
        ));
        let request = LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
            notify: None,
            session_id: "missing-session".into(),
            attachment_id: "client".into(),
            target_agent_id: None,
            prompt: "Describe the image".into(),
            attachments: vec![attachment],
        });
        client.send_json(serde_json::json!({
            "kind": "client_request", "request_id": "large",
            "target": {"daemon_id": kernel.daemon_id},
            "encrypted_request": proof(&browser, &kernel, serde_json::to_value(request).unwrap()),
        })).await;
        let response = client.next_json().await;
        assert_eq!(response["request_id"], "large", "{response}");
        assert_eq!(response["error"]["code"], "session_not_found", "{response}");

        let request_key = Browser::new();
        client.send_json(serde_json::json!({
            "kind": "client_request", "request_id": "list-2",
            "target": {"daemon_id": kernel.daemon_id},
            "encrypted_request": relay_crypto::encrypt_payload_for_peer(
                &request_key.private_key,
                &kernel.daemon_public_key,
                &serde_json::to_vec(&LocalDaemonRequest::ListSessions(ListSessionsRequest)).unwrap(),
            ).unwrap(),
        })).await;
        let response = client.next_json().await;
        assert_eq!(response["kind"], "client_response", "{response}");
        assert_eq!(response["request_id"], "list-2");
        let response: EncryptedRelayPayload =
            serde_json::from_value(response["encrypted_response"].clone()).unwrap();
        let response =
            relay_crypto::decrypt_payload_for_private_key(&request_key.private_key, &response)
                .unwrap();
        let response: serde_json::Value = serde_json::from_slice(&response.plaintext).unwrap();
        assert!(response.get("SessionsListed").is_some(), "{response}");
    });
}

#[test]
fn mp11_webrtc_channel_admits_only_the_grant_issued_with_its_offer() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let loopback = kernel.mint(&browser, browser.identity()).await.unwrap();
        let (mut client, offer) = RtcClient::offer();
        let issued = kernel.mint_rtc(&browser, &offer).await;
        client.accept(issued["answer"].as_str().unwrap());
        let verdict = rtc_handshake(&kernel, &browser, &mut client, &issued, &loopback.grant).await;
        assert_eq!(verdict["kind"], "close", "{verdict}");
        assert_eq!(
            verdict["reason"],
            "direct grant belongs to another connection"
        );
        // The other carrier's grant was not spent by the refused attempt.
        let (_socket, verdict) = connect(&kernel, &browser, &loopback).await;
        assert_eq!(verdict["kind"], "local_connected", "{verdict}");
    });
}

/// MP-08 TR-15: a kernel behind NAT answers with the public address its socket
/// maps to, learned from the STUN responder on its relay's host, so a browser
/// behind another NAT can reach it.
#[test]
fn mp08_webrtc_answer_offers_the_address_the_relay_stun_responder_sees() {
    large_stack(async {
        let mapped_ip: std::net::IpAddr = "203.0.113.9".parse().unwrap();
        let responder = tokio::net::UdpSocket::bind(("127.0.0.2", 0)).await.unwrap();
        let stun_port = responder.local_addr().unwrap().port();
        // A NAT in front of the kernel: every socket appears at 203.0.113.9.
        tokio::spawn(async move {
            let mut buf = [0_u8; 1500];
            while let Ok((len, source)) = responder.recv_from(&mut buf).await {
                let mapped = std::net::SocketAddr::new(mapped_ip, source.port());
                if let Some(answer) = chariox_relay::stun::binding_response(&buf[..len], mapped) {
                    let _ = responder.send_to(&answer, source).await;
                }
            }
        });
        let kernel = Kernel::build_with_rtc(
            true,
            Some(0),
            rtc::RtcEndpoint::new(Some(0), Arc::new(rtc::host_addresses)).with_stun_port(stun_port),
        );
        let mut config = kernel.projection.snapshot();
        config.relay_url = Some("wss://127.0.0.2:8443/".into());
        kernel.projection.update(config);
        let browser = Browser::new();
        let (mut client, offer) = RtcClient::offer();
        let issued = kernel.mint_rtc(&browser, &offer).await;
        let answer = issued["answer"].as_str().expect("an SDP answer");
        let reflexive: Vec<&str> = answer
            .lines()
            .filter(|line| line.contains(" typ srflx"))
            .collect();
        assert!(
            !reflexive.is_empty() && reflexive.iter().all(|line| line.contains("203.0.113.9")),
            "{answer}"
        );
        // The host path still connects alongside the reflexive candidate.
        client.accept(answer);
        let grant = issued["grant"].as_str().unwrap().to_owned();
        let verdict = rtc_handshake(&kernel, &browser, &mut client, &issued, &grant).await;
        assert_eq!(verdict["kind"], "local_connected", "{verdict}");
    });
}

/// c#794 review (row 236): a grant's end is in the kernel's clock, and it can be shorter than the 30 s maximum (bounded by the caller's
/// identity). Each grant and renewal answer also says how long it lasts from now, so a page whose clock is off by any amount renews it
/// before it ends.
#[test]
fn row236_grant_and_renewal_answers_carry_the_remaining_lifetime() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let (_client, offer) = RtcClient::offer();
        let issued = kernel.mint_rtc(&browser, &offer).await;
        let first = issued["expires_in_ms"]
            .as_u64()
            .expect("the connect answer says how long the grant lasts");
        assert!(first > 29_000 && first <= GRANT_TTL_MS, "{issued}");
        let grant = kernel.mint(&browser, browser.identity()).await.unwrap();
        let _socket = redeemed(&kernel, &browser, &grant).await;
        let mut short = browser.identity();
        short.expires_at_ms = crate::session::unix_epoch_ms() + 15_000;
        let outcome = renew(&kernel, &browser, short, &grant, 1, true).await;
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        let plaintext = relay_crypto::decrypt_payload_for_private_key(
            &browser.private_key,
            &outcome.encrypted_response.unwrap(),
        )
        .unwrap();
        let answer: serde_json::Value = serde_json::from_slice(&plaintext.plaintext).unwrap();
        let renewed = answer["LocalBrowserLeaseRenewed"]["expires_in_ms"]
            .as_u64()
            .expect("the renewal answer says how long it lasts");
        assert!(
            renewed > 14_000 && renewed <= 15_000,
            "a grant shortened by its identity lasts what remains of it: {answer}"
        );
    });
}

/// Local 1014 (provisional): the snapshot pins the four grant answers that carry `expires_in_ms`, and the kernel's own answers
/// carry every field it names.
#[test]
fn mp08_local_browser_expires_in_1014_snapshot_and_hash() {
    use sha2::{Digest, Sha256};
    let bytes = include_bytes!(
        "../../../local/api/tests/protocol_shapes/local-browser-expires-in-1014.json"
    );
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "74c9f5cf362acdd1e9f627e1f5bcfc4499d55536eb3bf091874efc000d3794c9"
    );
    let fixture: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(
        fixture["local_protocol"],
        crate::local::LOCAL_DAEMON_PROTOCOL_VERSION
    );
    let fields = |name: &str| -> Vec<String> {
        fixture[name]
            .as_array()
            .unwrap()
            .iter()
            .map(|field| field.as_str().unwrap().to_owned())
            .collect()
    };
    let connect_fields = fields("LocalBrowserConnectIssued");
    let mut renew_fields = fields("LocalBrowserLeaseRenewed");
    renew_fields.sort();
    large_stack(async move {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let (_client, offer) = RtcClient::offer();
        let issued = kernel.mint_rtc(&browser, &offer).await;
        for field in [
            "answer",
            "grant",
            "kernel_id",
            "endpoint_epoch",
            "expires_at_ms",
            "expires_in_ms",
        ] {
            assert!(
                issued.get(field).is_some(),
                "WebRTC connect answer lacks {field}: {issued}"
            );
        }
        // The loopback connect answer is the snapshot's LocalBrowserConnectIssued: Grant parses every other field it names.
        let mut pinned = connect_fields.clone();
        pinned.sort();
        assert_eq!(
            pinned,
            [
                "endpoint",
                "endpoint_epoch",
                "expires_at_ms",
                "expires_in_ms",
                "grant",
                "kernel_id"
            ]
        );
        let grant = kernel.mint(&browser, browser.identity()).await.unwrap();
        assert!(
            grant
                .expires_in_ms
                .is_some_and(|ms| ms > 29_000 && ms <= GRANT_TTL_MS),
            "{grant:?}"
        );
        let _socket = redeemed(&kernel, &browser, &grant).await;
        let outcome = renew(&kernel, &browser, browser.identity(), &grant, 1, true).await;
        let renewed = renewed_lease(&browser, outcome);
        let mut keys: Vec<String> = renewed.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(keys, renew_fields, "{renewed}");
    });
    for name in ["LocalTerminalConnectIssued", "LocalTerminalLeaseRenewed"] {
        assert!(
            fields(name).iter().any(|field| field == "expires_in_ms"),
            "{name}"
        );
    }
}

/// Row 252 (webperf-r18 lab): the kernel's grant waited for its STUN lookup (300 + 400 ms when nothing answers) before it answered,
/// and the browser's first transcript waited for the grant. An unanswered lookup no longer holds the answer: it carries the host
/// candidates at once, and the host path still connects.
#[test]
fn row252_an_unanswered_stun_lookup_does_not_hold_the_webrtc_answer() {
    large_stack(async {
        // A STUN responder that never answers.
        let silent = tokio::net::UdpSocket::bind(("127.0.0.2", 0)).await.unwrap();
        let stun_port = silent.local_addr().unwrap().port();
        let kernel = Kernel::build_with_rtc(
            true,
            Some(0),
            rtc::RtcEndpoint::new(Some(0), Arc::new(rtc::host_addresses)).with_stun_port(stun_port),
        );
        let mut config = kernel.projection.snapshot();
        config.relay_url = Some("wss://127.0.0.2:8443/".into());
        kernel.projection.update(config);
        let browser = Browser::new();
        for round in 0..2 {
            let (mut client, offer) = RtcClient::offer();
            let started = std::time::Instant::now();
            let issued = kernel.mint_rtc(&browser, &offer).await;
            let waited = started.elapsed();
            assert!(
                waited < std::time::Duration::from_millis(250),
                "round {round}: the answer waited {waited:?} for STUN"
            );
            let answer = issued["answer"].as_str().expect("an SDP answer");
            assert!(
                answer.lines().any(|line| line.contains(" typ host")),
                "{answer}"
            );
            client.accept(answer);
            let grant = issued["grant"].as_str().unwrap().to_owned();
            let verdict = rtc_handshake(&kernel, &browser, &mut client, &issued, &grant).await;
            assert_eq!(
                verdict["kind"], "local_connected",
                "round {round}: {verdict}"
            );
        }
        drop(silent);
    });
}

/// Row 252: the reflexive address is learned once per endpoint and reused, so later answers neither wait for nor repeat the lookup.
#[test]
fn row252_a_later_webrtc_answer_reuses_the_reflexive_address_without_asking_again() {
    large_stack(async {
        let mapped_ip: std::net::IpAddr = "203.0.113.9".parse().unwrap();
        let responder = tokio::net::UdpSocket::bind(("127.0.0.2", 0)).await.unwrap();
        let stun_port = responder.local_addr().unwrap().port();
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = Arc::clone(&asked);
        tokio::spawn(async move {
            let mut buf = [0_u8; 1500];
            while let Ok((len, source)) = responder.recv_from(&mut buf).await {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mapped = std::net::SocketAddr::new(mapped_ip, source.port());
                if let Some(answer) = chariox_relay::stun::binding_response(&buf[..len], mapped) {
                    let _ = responder.send_to(&answer, source).await;
                }
            }
        });
        let kernel = Kernel::build_with_rtc(
            true,
            Some(0),
            rtc::RtcEndpoint::new(Some(0), Arc::new(rtc::host_addresses)).with_stun_port(stun_port),
        );
        let mut config = kernel.projection.snapshot();
        config.relay_url = Some("wss://127.0.0.2:8443/".into());
        kernel.projection.update(config);
        let browser = Browser::new();
        let (_first_client, first_offer) = RtcClient::offer();
        let first = kernel.mint_rtc(&browser, &first_offer).await;
        assert!(
            first["answer"]
                .as_str()
                .unwrap()
                .lines()
                .any(|line| line.contains(" typ srflx")),
            "{first}"
        );
        let after_first = asked.load(std::sync::atomic::Ordering::SeqCst);
        let (_second_client, second_offer) = RtcClient::offer();
        let started = std::time::Instant::now();
        let second = kernel.mint_rtc(&browser, &second_offer).await;
        assert!(
            started.elapsed() < std::time::Duration::from_millis(100),
            "the second answer waited {:?}",
            started.elapsed()
        );
        assert!(
            second["answer"]
                .as_str()
                .unwrap()
                .lines()
                .any(|line| line.contains(" typ srflx") && line.contains("203.0.113.9")),
            "{second}"
        );
        assert_eq!(
            asked.load(std::sync::atomic::Ordering::SeqCst),
            after_first,
            "the known reflexive address is not asked for again"
        );
    });
}

/// MP-08 protocol 917: an RTC-only kernel (no loopback grant ever minted)
/// still retires an admitted data channel when the Cloud pairing is cleared.
#[test]
fn mp11_webrtc_session_closes_when_the_pairing_is_cleared() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let (mut client, offer) = RtcClient::offer();
        let issued = kernel.mint_rtc(&browser, &offer).await;
        client.accept(issued["answer"].as_str().unwrap());
        let grant = issued["grant"].as_str().unwrap().to_owned();
        let verdict = rtc_handshake(&kernel, &browser, &mut client, &issued, &grant).await;
        assert_eq!(verdict["kind"], "local_connected", "{verdict}");
        let mut unpaired = kernel.projection.snapshot();
        unpaired.cloud_relay = None;
        kernel.projection.update(unpaired);
        assert_eq!(
            client.next_json().await,
            serde_json::json!({"kind": "close", "reason": "local browser authority revoked"})
        );
    });
}

/// MP-08 TR-16: an admitted channel hears from the kernel every second even
/// when the session has nothing to send, so the browser can tell a dead direct
/// path from a quiet one within a few seconds and move to the relay.
#[test]
fn mp08_webrtc_idle_channel_carries_a_keepalive_every_second() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let (mut client, offer) = RtcClient::offer();
        let issued = kernel.mint_rtc(&browser, &offer).await;
        client.accept(issued["answer"].as_str().unwrap());
        let grant = issued["grant"].as_str().unwrap().to_owned();
        let verdict = rtc_handshake(&kernel, &browser, &mut client, &issued, &grant).await;
        assert_eq!(verdict["kind"], "local_connected", "{verdict}");
        let started = std::time::Instant::now();
        client.pump(|client| client.pings >= 3).await;
        assert!(
            started.elapsed() < Duration::from_millis(3_600),
            "three keepalives took {:?}",
            started.elapsed()
        );
    });
}

/// MP-08 TR-16: a browser that stopped answering has left this path (UDP
/// dropped, it moved to the relay); the kernel ends the session within a few
/// seconds so its displays and leases stop serving a dead carrier.
#[test]
fn mp08_webrtc_peer_that_stops_answering_is_closed_within_three_seconds() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let (mut client, offer) = RtcClient::offer();
        let issued = kernel.mint_rtc(&browser, &offer).await;
        client.accept(issued["answer"].as_str().unwrap());
        let grant = issued["grant"].as_str().unwrap().to_owned();
        let verdict = rtc_handshake(&kernel, &browser, &mut client, &issued, &grant).await;
        assert_eq!(verdict["kind"], "local_connected", "{verdict}");
        client.answer_pings = false;
        let silent = std::time::Instant::now();
        while silent.elapsed() < Duration::from_millis(3_800) {
            client.step().await;
        }
        let before = client.pings;
        let quiet = std::time::Instant::now();
        while quiet.elapsed() < Duration::from_millis(2_500) {
            client.step().await;
        }
        assert_eq!(
            client.pings, before,
            "the kernel kept serving a browser that stopped answering"
        );
    });
}

/// MP-08 TR-16: frames already handed to SCTP delay the keepalive on a slow
/// link; a browser that keeps acknowledging them is alive, so the kernel keeps
/// the path while more than a megabyte drains at 1 Mbit/s.
#[test]
fn mp08_webrtc_slow_link_draining_queued_frames_stays_connected() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let (mut client, offer) = RtcClient::offer();
        let issued = kernel.mint_rtc(&browser, &offer).await;
        client.accept(issued["answer"].as_str().unwrap());
        let grant = issued["grant"].as_str().unwrap().to_owned();
        let verdict = rtc_handshake(&kernel, &browser, &mut client, &issued, &grant).await;
        assert_eq!(verdict["kind"], "local_connected", "{verdict}");
        // Each refusal echoes its 700 KB request id: 1.4 MB queued for the browser.
        let ids: Vec<String> = ["a", "b"].iter().map(|id| id.repeat(700_000)).collect();
        for id in &ids {
            client
                .send_json(serde_json::json!({
                    "kind": "client_request", "request_id": id,
                    "target": {"daemon_id": "another-kernel"},
                    "encrypted_request": proof(&browser, &kernel, serde_json::json!({})),
                }))
                .await;
        }
        client.downlink = Some((125_000, std::time::Instant::now(), 0));
        let started = std::time::Instant::now();
        let mut received = Vec::new();
        while received.len() < ids.len() {
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "the kernel ended a slow direct path that kept receiving ({} of {} frames, {:?})",
                received.len(),
                ids.len(),
                started.elapsed()
            );
            client.step().await;
            while let Some(frame) = client.frames.pop_front() {
                received.push(frame);
            }
        }
        assert!(
            started.elapsed() > Duration::from_secs(5),
            "the shaped link drained in {:?}",
            started.elapsed()
        );
        for (frame, id) in received.iter().zip(&ids) {
            assert_eq!(frame["request_id"].as_str(), Some(id.as_str()));
        }
    });
}

/// MP-08 TR-15: after the machine changes network a new offer is answered from
/// the interfaces that exist now; the address it left is no longer offered.
#[test]
fn mp08_webrtc_offer_after_a_network_change_uses_the_current_interfaces() {
    large_stack(async {
        let before: std::net::IpAddr = "127.0.0.2".parse().unwrap();
        let after: std::net::IpAddr = "127.0.0.3".parse().unwrap();
        let interfaces = Arc::new(std::sync::Mutex::new(vec![before]));
        let listing = Arc::clone(&interfaces);
        let kernel = Kernel::build_on(
            true,
            Some(0),
            Arc::new(move || listing.lock().unwrap().clone()),
        );
        let browser = Browser::new();
        for (ip, absent) in [(before, after), (after, before)] {
            *interfaces.lock().unwrap() = vec![ip];
            let (mut client, offer) = RtcClient::offer_from(ip);
            let issued = kernel.mint_rtc(&browser, &offer).await;
            let answer = issued["answer"].as_str().expect("an SDP answer");
            assert!(
                answer.contains(&format!(" {ip} ")) && !answer.contains(&format!(" {absent} ")),
                "{answer}"
            );
            client.accept(answer);
            let grant = issued["grant"].as_str().unwrap().to_owned();
            let verdict = rtc_handshake(&kernel, &browser, &mut client, &issued, &grant).await;
            assert_eq!(verdict["kind"], "local_connected", "{verdict}");
        }
    });
}

#[test]
fn a_hot_reload_tells_a_direct_browser_it_is_a_reload() {
    large_stack(async {
        for reload in [false, true] {
            let kernel = Kernel::new();
            let browser = Browser::new();
            let grant = kernel.mint(&browser, browser.identity()).await.unwrap();
            let (mut socket, verdict) = connect(&kernel, &browser, &grant).await;
            assert_eq!(verdict["kind"], "local_connected");
            let prepared = reload.then(crate::hot_reload::PreparedForTests::new);
            kernel._shutdown.send(true).unwrap();
            let close = next_json(&mut socket).await;
            drop(prepared);
            let expected = if reload {
                serde_json::json!({"kind": "close", "reason": "daemon shutting down", "kernel_reload": true})
            } else {
                serde_json::json!({"kind": "close", "reason": "daemon shutting down"})
            };
            assert_eq!(close, expected, "reload: {reload}");
        }
    });
}

#[test]
fn a_hot_reload_delivers_its_close_frame_over_webrtc_before_stopping_udp() {
    large_stack(async {
        for reload in [false, true] {
            let kernel = Kernel::new();
            let browser = Browser::new();
            let (mut client, offer) = RtcClient::offer();
            let issued = kernel.mint_rtc(&browser, &offer).await;
            client.accept(issued["answer"].as_str().unwrap());
            let grant = issued["grant"].as_str().unwrap().to_owned();
            let verdict = rtc_handshake(&kernel, &browser, &mut client, &issued, &grant).await;
            assert_eq!(verdict["kind"], "local_connected");
            let prepared = reload.then(crate::hot_reload::PreparedForTests::new);
            kernel._shutdown.send(true).unwrap();
            client
                .pump(|client| client.frames.iter().any(|frame| frame["kind"] == "close"))
                .await;
            let close = client
                .frames
                .iter()
                .find(|frame| frame["kind"] == "close")
                .unwrap();
            assert_eq!(close["reason"], "daemon shutting down");
            assert_eq!(close["kernel_reload"].as_bool().unwrap_or(false), reload);
            // Keep acknowledging SCTP while the driver drains, then join it as
            // the relay connector does before the process can exec.
            let drain = kernel.direct.wait_stopped();
            tokio::pin!(drain);
            loop {
                tokio::select! {
                    _ = &mut drain => break,
                    _ = client.step() => {}
                }
            }
            drop(prepared);
        }
    });
}

// Row 441: revoking a direct session stops the mutations it queued but that have not begun.
async fn relay_session_count(kernel: &Kernel, browser: &Browser) -> usize {
    let request = relay_crypto::encrypt_payload_for_peer(
        &browser.private_key,
        &kernel.daemon_public_key,
        serde_json::to_vec(&LocalDaemonRequest::ListSessions(ListSessionsRequest))
            .unwrap()
            .as_slice(),
    )
    .unwrap();
    let outcome = handle_daemon_request(
        &kernel.direct.router,
        &kernel.direct.command_sequence,
        Some(browser.identity()),
        request,
        &kernel.direct.command_result_cache,
        &Default::default(),
        None,
    )
    .await;
    assert!(outcome.error.is_none(), "{:?}", outcome.error);
    let plaintext = relay_crypto::decrypt_payload_for_private_key(
        &browser.private_key,
        &outcome.encrypted_response.unwrap(),
    )
    .unwrap();
    let value: serde_json::Value = serde_json::from_slice(&plaintext.plaintext).unwrap();
    value["SessionsListed"]["sessions"]
        .as_array()
        .expect("sessions")
        .len()
}

fn create_session_frame(
    kernel: &Kernel,
    browser: &Browser,
    id: &str,
    workspace: &str,
) -> serde_json::Value {
    let request = LocalDaemonRequest::CreateSession(crate::session::CreateSessionRequest::new(
        workspace, workspace,
    ));
    serde_json::json!({
        "kind": "client_request", "request_id": id,
        "target": {"daemon_id": kernel.daemon_id},
        "encrypted_request": proof(browser, kernel, serde_json::json!({"command_id": id, "request": request})),
    })
}

#[test]
fn mp11_revoked_direct_session_does_not_start_a_mutation_that_had_not_begun() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let grant = kernel.mint(&browser, browser.identity()).await.unwrap();
        let (mut socket, verdict) = connect(&kernel, &browser, &grant).await;
        assert_eq!(verdict["kind"], "local_connected");
        let workspace = std::env::current_dir()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let before = relay_session_count(&kernel, &browser).await;
        // The command is accepted and reserved but held before it dispatches: it has not begun.
        let (reserved, release) = kernel
            .direct
            .command_result_cache
            .pause_next_dispatch_for_test()
            .await;
        send_json(
            &mut socket,
            create_session_frame(&kernel, &browser, "queued-441", &workspace),
        )
        .await;
        timeout(Duration::from_secs(5), reserved)
            .await
            .expect("the command was not reserved")
            .unwrap();
        let mut unpaired = kernel.projection.snapshot();
        unpaired.cloud_relay = None;
        kernel.projection.update(unpaired);
        let closed = timeout(Duration::from_secs(5), next_json(&mut socket))
            .await
            .expect("the session closes");
        assert_eq!(
            closed,
            serde_json::json!({"kind": "close", "reason": "local browser authority revoked"})
        );
        let _ = release.send(());
        sleep(Duration::from_millis(1000)).await;
        assert_eq!(
            relay_session_count(&kernel, &browser).await,
            before,
            "a mutation the revoked session had queued began after the revoke"
        );
    });
}

/// A relay request for `request` under `command_id`, answered through the same dispatch the direct session uses.
async fn dispatch_as_session(
    kernel: &Kernel,
    browser: &Browser,
    gate: Option<crate::runtime::start_gate::StartGate>,
    command_id: &str,
    request: &LocalDaemonRequest,
) -> RelayRequestOutcome {
    let encrypted = relay_crypto::encrypt_payload_for_peer(
        &browser.private_key,
        &kernel.daemon_public_key,
        serde_json::json!({"command_id": command_id, "request": request})
            .to_string()
            .as_bytes(),
    )
    .unwrap();
    crate::runtime::start_gate::scope(
        gate,
        handle_daemon_request(
            &kernel.direct.router,
            &kernel.direct.command_sequence,
            Some(browser.identity()),
            encrypted,
            &kernel.direct.command_result_cache,
            &Default::default(),
            None,
        ),
    )
    .await
}

fn new_room_request() -> LocalDaemonRequest {
    let workspace = std::env::current_dir()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    LocalDaemonRequest::CreateSession(crate::session::CreateSessionRequest::new(
        &workspace, &workspace,
    ))
}

#[test]
fn mp11_cancelled_mutation_does_not_run_and_a_retry_runs_it_afresh() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let before = relay_session_count(&kernel, &browser).await;
        let gate = crate::runtime::start_gate::StartGate::default();
        gate.cancel();
        let outcome = dispatch_as_session(
            &kernel,
            &browser,
            Some(gate),
            "cancelled-441",
            &new_room_request(),
        )
        .await;
        assert_eq!(
            outcome.error.as_ref().map(|error| error.code.as_str()),
            Some("request_cancelled")
        );
        assert_eq!(
            relay_session_count(&kernel, &browser).await,
            before,
            "a cancelled mutation must not run"
        );
        // The reservation was released, not cached: the same command id runs when its client asks again.
        let retry = dispatch_as_session(
            &kernel,
            &browser,
            None,
            "cancelled-441",
            &new_room_request(),
        )
        .await;
        assert!(retry.error.is_none(), "{:?}", retry.error);
        assert_eq!(relay_session_count(&kernel, &browser).await, before + 1);
    });
}

#[test]
fn mp11_cancel_leaves_reads_alone_and_a_begun_mutation_keeps_its_result_for_retries() {
    large_stack(async {
        let kernel = Kernel::new();
        let browser = Browser::new();
        let before = relay_session_count(&kernel, &browser).await;
        let gate = crate::runtime::start_gate::StartGate::default();
        gate.cancel();
        let read = dispatch_as_session(
            &kernel,
            &browser,
            Some(gate),
            "read-441",
            &LocalDaemonRequest::ListSessions(ListSessionsRequest),
        )
        .await;
        assert!(
            read.error.is_none(),
            "a read is never cancelled: {:?}",
            read.error
        );

        let begun = crate::runtime::start_gate::StartGate::default();
        let first = dispatch_as_session(
            &kernel,
            &browser,
            Some(begun.clone()),
            "begun-441",
            &new_room_request(),
        )
        .await;
        assert!(first.error.is_none(), "{:?}", first.error);
        begun.cancel();
        assert!(!begun.is_cancelled(), "a begun request is not cancelled");
        let retry =
            dispatch_as_session(&kernel, &browser, None, "begun-441", &new_room_request()).await;
        assert_eq!(
            relay_crypto::decrypt_payload_for_private_key(
                &browser.private_key,
                &retry.encrypted_response.unwrap()
            )
            .unwrap()
            .plaintext,
            relay_crypto::decrypt_payload_for_private_key(
                &browser.private_key,
                &first.encrypted_response.unwrap()
            )
            .unwrap()
            .plaintext,
            "a relay retry sees the original result"
        );
        assert_eq!(
            relay_session_count(&kernel, &browser).await,
            before + 1,
            "the retry did not run it again"
        );
    });
}

#[test]
fn mp11_revoking_cancels_unbegun_requests_before_the_revoking_call_returns() {
    large_stack(async {
        let kernel = Kernel::new();
        let waiting = crate::runtime::start_gate::StartGate::default();
        let begun = crate::runtime::start_gate::StartGate::default();
        assert!(begun.begin());
        let admitted = kernel.direct.authority.borrow().clone().expect("paired");
        kernel
            .direct
            .register_start_gate(1, &admitted, waiting.clone());
        kernel
            .direct
            .register_start_gate(1, &admitted, begun.clone());
        let mut unpaired = kernel.projection.snapshot();
        unpaired.cloud_relay = None;
        kernel.projection.update(unpaired);
        // No await since the update: the cut is part of it, not a poll that follows.
        assert!(waiting.is_cancelled());
        assert!(!begun.is_cancelled());
    });
}

#[test]
fn mp11_a_request_admitted_before_a_logout_cannot_register_a_waiting_gate_after_it() {
    large_stack(async {
        let kernel = Kernel::new();
        // A frame passed the session's admission check under this authority and is about to register its gate.
        let admitted = kernel.direct.authority.borrow().clone().expect("paired");
        let mut unpaired = kernel.projection.snapshot();
        unpaired.cloud_relay = None;
        kernel.projection.update(unpaired);
        // The logout published the new authority and drained the gates; only now does the frame register.
        let late = crate::runtime::start_gate::StartGate::default();
        kernel
            .direct
            .register_start_gate(1, &admitted, late.clone());
        assert!(
            late.is_cancelled(),
            "a gate registered under a retired authority was left able to begin"
        );
    });
}

#[test]
fn mp11_one_sessions_ending_does_not_cancel_the_mutations_another_session_queued() {
    large_stack(async {
        let kernel = Kernel::new();
        let (a, b) = (Browser::new(), Browser::new());
        let grant_a = kernel.mint(&a, a.identity()).await.unwrap();
        let (mut socket_a, verdict) = connect(&kernel, &a, &grant_a).await;
        assert_eq!(verdict["kind"], "local_connected");
        let lease_a = kernel
            .direct
            .leases
            .lock()
            .unwrap()
            .keys()
            .next()
            .cloned()
            .expect("the lease of A");
        let grant_b = kernel.mint(&b, b.identity()).await.unwrap();
        let (mut socket_b, verdict) = connect(&kernel, &b, &grant_b).await;
        assert_eq!(verdict["kind"], "local_connected");
        let workspace = std::env::current_dir()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let before = relay_session_count(&kernel, &b).await;
        // A's next frame is held after admission: A is inside its guarded I/O when its own lease runs out.
        let (frame_reached, _frame_release) = kernel.direct.pause_next_frame_for_test().await;
        send_json(
            &mut socket_a,
            create_session_frame(&kernel, &a, "a-held-441", &workspace),
        )
        .await;
        timeout(Duration::from_secs(5), frame_reached)
            .await
            .expect("A's frame was not held")
            .unwrap();
        // B's mutation is accepted and reserved but held before it dispatches: it has not begun.
        let (reserved, release) = kernel
            .direct
            .command_result_cache
            .pause_next_dispatch_for_test()
            .await;
        send_json(
            &mut socket_b,
            create_session_frame(&kernel, &b, "b-queued-441", &workspace),
        )
        .await;
        timeout(Duration::from_secs(5), reserved)
            .await
            .expect("B's command was not reserved")
            .unwrap();
        // Only A's lease expires. The pairing authority does not change.
        kernel
            .direct
            .leases
            .lock()
            .unwrap()
            .get(&lease_a)
            .expect("A's lease")
            .expiry
            .send_modify(|lease| lease.expires_at_ms = crate::session::unix_epoch_ms() + 100);
        let closed = timeout(Duration::from_secs(5), next_json(&mut socket_a))
            .await
            .expect("A's session ends");
        assert_eq!(closed["kind"], "close");
        let _ = release.send(());
        sleep(Duration::from_millis(1000)).await;
        assert_eq!(
            relay_session_count(&kernel, &b).await,
            before + 1,
            "B's queued mutation was cancelled by A's session ending ({closed})"
        );
    });
}

#[test]
fn direct_renew_uses_the_open_screen_and_rechecks_its_authority() {
    crate::test_support::isolated_env_test!();
    large_stack(async {
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;
        use ed25519_dalek::{Signer, SigningKey};

        let key = SigningKey::from_bytes(&rand::random());
        let other = SigningKey::from_bytes(&rand::random());
        // This test runs in its own process.
        unsafe {
            std::env::set_var(
                "CHARIOX_DIRECT_LEASE_PUBLIC_KEY",
                URL_SAFE_NO_PAD.encode(key.verifying_key().as_bytes()),
            )
        };
        let kernel = Kernel::new();
        // The key pinned on the machine wins over the one Cloud sent.
        let mut config = kernel.projection.snapshot();
        config.cloud_relay.as_mut().unwrap().direct_lease_public_key =
            Some(URL_SAFE_NO_PAD.encode(other.verifying_key().as_bytes()));
        kernel.projection.update(config);
        let browser = Browser::new();
        let identity = browser.identity();
        let now = crate::session::unix_epoch_ms();
        let scope = serde_json::json!({
            "account_id": "account-1", "realm_id": identity.realm_id,
            "user_id": identity.user_id, "subject": identity.subject,
            "target_id": kernel.daemon_id, "public_key_thumbprint": identity.public_key_thumbprint,
            "token_id": "renewal", "issued_at_ms": now, "expires_at_ms": now + 300_000,
        });
        let sign = |key: &SigningKey, scope: &serde_json::Value| {
            let encoded = URL_SAFE_NO_PAD.encode(scope.to_string());
            let signature = key.sign(format!("chariox-direct-lease-v1.{encoded}").as_bytes());
            serde_json::json!({
                "kind": "direct_renew", "sequence": 1,
                "proof": format!("{encoded}.{}", URL_SAFE_NO_PAD.encode(signature.to_bytes())),
            })
        };
        let grant = kernel.mint(&browser, identity.clone()).await.unwrap();
        let (mut socket, verdict) = connect(&kernel, &browser, &grant).await;
        assert_eq!(verdict["kind"], "local_connected");
        let request = sign(&key, &scope);
        send_json(&mut socket, request.clone()).await;
        let reply = next_json(&mut socket).await;
        assert_eq!(reply["kind"], "direct_renewed");
        assert_eq!(reply["next_sequence"], 2);
        assert_eq!(reply["expires_at_ms"], now + 300_000);
        send_json(&mut socket, request.clone()).await;
        assert_eq!(next_json(&mut socket).await["kind"], "close");

        let mut refused = vec![sign(&other, &scope)];
        for field in [
            "account_id",
            "realm_id",
            "user_id",
            "subject",
            "target_id",
            "public_key_thumbprint",
        ] {
            let mut foreign = scope.clone();
            foreign[field] = "different".into();
            refused.push(sign(&key, &foreign));
        }
        for issued in [now - 301_000, now + 60_000] {
            let mut invalid = scope.clone();
            invalid["issued_at_ms"] = issued.into();
            invalid["expires_at_ms"] = (issued + 300_000).into();
            refused.push(sign(&key, &invalid));
        }
        for invalid in refused {
            let grant = kernel.mint(&browser, browser.identity()).await.unwrap();
            let (mut socket, verdict) = connect(&kernel, &browser, &grant).await;
            assert_eq!(verdict["kind"], "local_connected");
            send_json(&mut socket, invalid).await;
            assert_eq!(next_json(&mut socket).await["kind"], "close");
        }

        let grant = kernel.mint(&browser, browser.identity()).await.unwrap();
        let (mut socket, _) = connect(&kernel, &browser, &grant).await;
        send_json(&mut socket, request).await;
        assert_eq!(next_json(&mut socket).await["kind"], "direct_renewed");
        let mut revoked = kernel.projection.snapshot();
        revoked.cloud_relay.as_mut().unwrap().kernel_removal_pending = true;
        kernel.projection.update(revoked);
        assert_eq!(
            next_json(&mut socket).await["reason"],
            "local browser authority revoked"
        );
    });
}

mod screen_signal;

#[test]
fn local_browser_revocation_uses_config_watch_without_250ms_poll() {
    let source = std::fs::read_to_string(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("src/transport/relay_client/local_browser.rs"),
    )
    .expect("local_browser.rs should be readable");
    assert!(
        !source.contains("AUTHORITY_POLL_INTERVAL"),
        "local_browser must rely on the config update observer instead of polling every 250 ms"
    );
    assert!(
        source.contains("observe_relay_config_updates"),
        "local_browser must stay subscribed to config updates for immediate revocation"
    );
}
