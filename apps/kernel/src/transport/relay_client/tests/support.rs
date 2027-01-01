#![allow(unused_imports)]
pub(super) use super::super::*;

pub(super) use chariox_relay::{
    protocol::{ClientTarget, RelayError},
    RelayConfig, RelayServer,
};
pub(super) use tokio::sync::oneshot;
pub(super) use tokio::time::{sleep, Duration};

pub(super) use crate::agent::CreateAgentRequest;
pub(super) use crate::app::RemoteLeaseRuntime;
pub(super) use crate::attachment::{AttachRequest, ClientCapabilityLevel};
pub(super) use crate::config::DaemonConfig;
pub(super) use crate::local::{
    AttachToSessionRequest, DetachFromSessionRequest, FocusAgentRequest, GetSessionStateRequest,
    LaunchProviderRunRequest, ListSessionsRequest, LocalDaemonRequest, LocalDaemonResponse,
    ResizeTerminalRequest, ResolveSessionRequest, RespondToInteractionRequest,
    SetRoomPinnedRequest, UpdateSessionConfigRequest, ValidateWorkflowHandoffRequest,
};
pub(super) use crate::runtime::command::KernelCommand;
pub(super) use crate::session::CreateSessionRequest;
pub(super) use crate::transport::relay_crypto;
pub(super) use crate::transport::relay_discovery;
pub(super) use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};
pub(super) use std::collections::BTreeMap;
pub(super) use std::sync::OnceLock;

pub(super) async fn relay_client_test_guard() -> tokio::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(())).lock().await
}

pub(super) struct RelayTestHome {
    previous: Option<std::ffi::OsString>,
    path: std::path::PathBuf,
    _env_guard: crate::env_lock::EnvGuard,
}

impl RelayTestHome {
    // Acquire the relay test guard first, matching the other relay fixtures.
    pub(super) fn new() -> Self {
        let env_guard = crate::env_lock::lock();
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "chariox-relay-trust-{}-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        ));
        std::fs::create_dir(&path).expect("isolated relay home should be created");
        let previous = std::env::var_os("CHARIOX_HOME");
        unsafe { std::env::set_var("CHARIOX_HOME", &path) };
        Self {
            previous,
            path,
            _env_guard: env_guard,
        }
    }
}

impl Drop for RelayTestHome {
    fn drop(&mut self) {
        unsafe {
            match &self.previous {
                Some(value) => std::env::set_var("CHARIOX_HOME", value),
                None => std::env::remove_var("CHARIOX_HOME"),
            }
        }
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

pub(super) fn run_async_with_large_test_stack<F, Fut>(name: &'static str, test: F)
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    std::thread::Builder::new()
        .name(name.to_string())
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_stack_size(32 * 1024 * 1024)
                .build()
                .unwrap_or_else(|error| panic!("{name} tokio runtime should build: {error}"))
                .block_on(test());
        })
        .unwrap_or_else(|error| panic!("{name} test thread should spawn: {error}"))
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

pub(super) fn create_test_session(app: &mut DaemonApp, workspace: &str, worktree: &str) -> String {
    crate::app::KernelSessionService::new(app)
        .create_session(CreateSessionRequest::new(workspace, worktree))
        .expect("session should be created")
        .0
        .id()
        .to_string()
}

pub(super) fn create_test_session_with_alias(
    app: &mut DaemonApp,
    workspace: &str,
    worktree: &str,
    alias: &str,
) -> (String, String) {
    let (session, agent) = crate::app::KernelSessionService::new(app)
        .create_session(CreateSessionRequest::new(workspace, worktree).with_alias(alias))
        .expect("session should be created");
    (session.id().to_string(), agent.id().to_string())
}

pub(super) fn attach_test_client(
    app: &mut DaemonApp,
    session_id: &str,
    client_id: &str,
    capability_level: ClientCapabilityLevel,
) -> String {
    crate::app::KernelSessionService::new(app)
        .attach(AttachRequest::new(session_id, client_id, capability_level))
        .expect("session should attach")
        .id()
        .to_string()
}

pub(super) async fn refresh_remote_inventory_projection_for_app_with_relay_state(
    app: &Arc<Mutex<DaemonApp>>,
) -> Result<(), DaemonError> {
    let (config_projection, remote_inventory_projection) = {
        let app = app.lock().await;
        (
            app.config_projection_store(),
            app.remote_relay_inventory_projection_store(),
        )
    };
    refresh_remote_inventory_projection(config_projection, remote_inventory_projection, None).await
}

pub(super) async fn wait_for_daemon_registration(
    registry: Arc<RwLock<chariox_relay::server::RelayRegistry>>,
    daemon_id: &str,
) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while tokio::time::Instant::now() < deadline {
        if registry.read().await.daemon(daemon_id).is_some() {
            return;
        }
        sleep(Duration::from_millis(25)).await;
    }
    panic!("daemon `{daemon_id}` did not register with relay");
}

/// The id of the home's turn for a prompt submitted after a turn that has just ended. The prompt
/// is queued when the home is still storing that end, and starts right after it.
pub(super) async fn next_home_turn(
    home: &Mutex<DaemonApp>,
    session_id: &str,
    agent_id: &str,
    text: &str,
) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let active = home
            .lock()
            .await
            .prompt_owner_active_prompt_for_agent(session_id, agent_id)
            .unwrap();
        if let Some(prompt) = active.filter(|prompt| prompt.prompt().trim() == text) {
            return prompt.id().to_string();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "prompt `{text}` becomes the agent's turn"
        );
        sleep(Duration::from_millis(20)).await;
    }
}

pub(super) async fn wait_for_active_interaction(
    app: Arc<Mutex<DaemonApp>>,
    session_id: &str,
    agent_id: &str,
) -> String {
    for _ in 0..80 {
        {
            let app = app.lock().await;
            if let Ok(session) = app.sessions().get_session(session_id) {
                if let Some(interaction) = session.active_interaction_for_agent(agent_id) {
                    return interaction.id().to_string();
                }
            }
        }
        sleep(Duration::from_millis(25)).await;
    }
    panic!("interaction for agent `{agent_id}` did not become active");
}

pub(super) async fn send_client_envelope<S>(
    socket: &mut tokio_tungstenite::WebSocketStream<S>,
    envelope: &RelayEnvelope,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    socket
        .send(Message::Text(
            serde_json::to_string(envelope)
                .expect("relay envelope should serialize")
                .into(),
        ))
        .await
        .expect("client envelope should send");
}

// These transport fixtures start after owner approval. The live pairing drill
// exercises issued-link redemption over the wire, including unpaired denial.
pub(super) fn approve_test_terminal(config: &DaemonConfig, public_key: &str) {
    if !crate::runtime::self_host_terminal_grants::required(config) {
        return;
    }
    let pin = crate::runtime::terminal_pairings::public_key_thumbprint(public_key);
    let client_id = format!("fixture-terminal-{pin}");
    let link = format!("fixture-issued-link-{pin}");
    crate::runtime::self_host_terminal_grants::register(
        config,
        &link,
        &client_id,
        crate::session::unix_epoch_ms() + 60_000,
        "cli",
        None,
        None,
    )
    .expect("owner fixture should issue a pairing link");
    crate::runtime::self_host_terminal_grants::redeem(
        config,
        &link,
        crate::config::PersistedClientPairing {
            client_id,
            public_key_thumbprint: pin,
            paired_at_ms: crate::session::unix_epoch_ms(),
            ..Default::default()
        },
    )
    .expect("approved fixture key should redeem its issued link");
}

fn paired_test_key(config: &DaemonConfig) -> String {
    // A real terminal profile keeps one key across requests and reconnects.
    static KEY: OnceLock<String> = OnceLock::new();
    let key = KEY
        .get_or_init(relay_crypto::generate_private_key_base64)
        .clone();
    let public_key = relay_crypto::public_key_from_private_key_base64(&key)
        .expect("terminal public key should derive");
    approve_test_terminal(config, &public_key);
    key
}

pub(super) async fn send_client_request<S>(
    socket: &mut tokio_tungstenite::WebSocketStream<S>,
    request_id: &str,
    config: &DaemonConfig,
    daemon_public_key: &str,
    request: LocalDaemonRequest,
) -> String
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let client_private_key = paired_test_key(config);
    let plaintext = serde_json::to_vec(&request).expect("request should serialize");
    let encrypted_request =
        relay_crypto::encrypt_payload_for_peer(&client_private_key, daemon_public_key, &plaintext)
            .expect("request should encrypt");
    send_client_envelope(
        socket,
        &RelayEnvelope::ClientRequest {
            request_id: request_id.to_string(),
            target: ClientTarget {
                daemon_id: Some(config.daemon_id.clone()),
                daemon_alias: None,
            },
            encrypted_request,
        },
    )
    .await;
    client_private_key
}

pub(super) async fn send_client_command_request<S>(
    socket: &mut tokio_tungstenite::WebSocketStream<S>,
    request_id: &str,
    command_id: &str,
    config: &DaemonConfig,
    daemon_public_key: &str,
    request: LocalDaemonRequest,
) -> String
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let client_private_key = paired_test_key(config);
    let plaintext = serde_json::to_vec(&serde_json::json!({
        "command_id": command_id,
        "request": request,
    }))
    .expect("request envelope should serialize");
    let encrypted_request =
        relay_crypto::encrypt_payload_for_peer(&client_private_key, daemon_public_key, &plaintext)
            .expect("request should encrypt");
    send_client_envelope(
        socket,
        &RelayEnvelope::ClientRequest {
            request_id: request_id.to_string(),
            target: ClientTarget {
                daemon_id: Some(config.daemon_id.clone()),
                daemon_alias: None,
            },
            encrypted_request,
        },
    )
    .await;
    client_private_key
}

pub(super) async fn expect_client_connected<S>(
    socket: &mut tokio_tungstenite::WebSocketStream<S>,
) -> String
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    match socket.next().await {
        Some(Ok(Message::Text(payload))) => {
            match serde_json::from_str::<RelayEnvelope>(&payload)
                .expect("relay envelope should parse")
            {
                RelayEnvelope::ClientConnected {
                    daemon_public_key, ..
                } => daemon_public_key,
                other => panic!("unexpected envelope: {other:?}"),
            }
        }
        other => panic!("unexpected relay message: {other:?}"),
    }
}

pub(super) async fn expect_client_response<S>(
    socket: &mut tokio_tungstenite::WebSocketStream<S>,
    request_id: &str,
    client_private_key: &str,
) -> LocalDaemonResponse
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    loop {
        match socket.next().await {
            Some(Ok(Message::Text(payload))) => {
                match serde_json::from_str::<RelayEnvelope>(&payload)
                    .expect("relay envelope should parse")
                {
                    RelayEnvelope::ClientResponse {
                        request_id: response_request_id,
                        encrypted_response,
                        error,
                    } => {
                        assert_eq!(response_request_id, request_id);
                        assert!(error.is_none(), "unexpected relay error: {error:?}");
                        let encrypted_response =
                            encrypted_response.expect("response payload should exist");
                        let decrypted = relay_crypto::decrypt_payload_for_private_key(
                            client_private_key,
                            &encrypted_response,
                        )
                        .expect("response should decrypt");
                        return serde_json::from_slice(&decrypted.plaintext)
                            .expect("local response should deserialize");
                    }
                    RelayEnvelope::ClientEvent { .. } => {}
                    other => panic!("unexpected envelope: {other:?}"),
                }
            }
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
            other => panic!("unexpected relay message: {other:?}"),
        }
    }
}

pub(super) async fn expect_json_client_response<S>(
    socket: &mut tokio_tungstenite::WebSocketStream<S>,
    request_id: &str,
    client_private_key: &str,
) -> serde_json::Value
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    loop {
        match socket.next().await {
            Some(Ok(Message::Text(payload))) => {
                match serde_json::from_str::<RelayEnvelope>(&payload)
                    .expect("relay envelope should parse")
                {
                    RelayEnvelope::ClientResponse {
                        request_id: response_request_id,
                        encrypted_response,
                        error,
                    } => {
                        assert_eq!(response_request_id, request_id);
                        assert!(error.is_none(), "unexpected relay error: {error:?}");
                        let encrypted_response =
                            encrypted_response.expect("response payload should exist");
                        let decrypted = relay_crypto::decrypt_payload_for_private_key(
                            client_private_key,
                            &encrypted_response,
                        )
                        .expect("response should decrypt");
                        return serde_json::from_slice(&decrypted.plaintext)
                            .expect("json response should deserialize");
                    }
                    RelayEnvelope::ClientEvent { .. } => {}
                    other => panic!("unexpected envelope: {other:?}"),
                }
            }
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
            other => panic!("unexpected relay message: {other:?}"),
        }
    }
}

pub(super) async fn expect_client_response_error<S>(
    socket: &mut tokio_tungstenite::WebSocketStream<S>,
    request_id: &str,
) -> RelayError
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    loop {
        match socket.next().await {
            Some(Ok(Message::Text(payload))) => {
                match serde_json::from_str::<RelayEnvelope>(&payload)
                    .expect("relay envelope should parse")
                {
                    RelayEnvelope::ClientResponse {
                        request_id: response_request_id,
                        encrypted_response,
                        error,
                    } => {
                        assert_eq!(response_request_id, request_id);
                        assert!(
                            encrypted_response.is_none(),
                            "error response should not include encrypted payload"
                        );
                        return error.expect("relay error should exist");
                    }
                    RelayEnvelope::ClientEvent { .. } => {}
                    other => panic!("unexpected envelope: {other:?}"),
                }
            }
            other => panic!("unexpected relay message: {other:?}"),
        }
    }
}

pub(super) async fn expect_client_event<S>(
    socket: &mut tokio_tungstenite::WebSocketStream<S>,
    client_private_key: &str,
) -> serde_json::Value
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    loop {
        match socket.next().await {
            Some(Ok(Message::Text(payload))) => {
                match serde_json::from_str::<RelayEnvelope>(&payload)
                    .expect("relay envelope should parse")
                {
                    RelayEnvelope::ClientEvent {
                        encrypted_event, ..
                    } => {
                        let decrypted = relay_crypto::decrypt_payload_for_private_key(
                            client_private_key,
                            &encrypted_event,
                        )
                        .expect("event should decrypt");
                        return serde_json::from_slice(&decrypted.plaintext)
                            .expect("event should deserialize");
                    }
                    RelayEnvelope::ClientResponse { .. } => continue,
                    other => panic!("unexpected envelope: {other:?}"),
                }
            }
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
            other => panic!("unexpected relay message: {other:?}"),
        }
    }
}

pub(super) async fn expect_client_event_envelope<S>(
    socket: &mut tokio_tungstenite::WebSocketStream<S>,
    client_private_key: &str,
) -> (u64, serde_json::Value)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    loop {
        match socket.next().await {
            Some(Ok(Message::Text(payload))) => {
                match serde_json::from_str::<RelayEnvelope>(&payload)
                    .expect("relay envelope should parse")
                {
                    RelayEnvelope::ClientEvent {
                        event_id,
                        encrypted_event,
                        ..
                    } => {
                        let decrypted = relay_crypto::decrypt_payload_for_private_key(
                            client_private_key,
                            &encrypted_event,
                        )
                        .expect("event should decrypt");
                        return (
                            event_id,
                            serde_json::from_slice(&decrypted.plaintext)
                                .expect("event should deserialize"),
                        );
                    }
                    RelayEnvelope::ClientResponse { .. } => continue,
                    other => panic!("unexpected envelope: {other:?}"),
                }
            }
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
            other => panic!("unexpected relay message: {other:?}"),
        }
    }
}

pub(super) async fn expect_named_client_event<S>(
    socket: &mut tokio_tungstenite::WebSocketStream<S>,
    client_private_key: &str,
    expected_event: &str,
) -> (u64, serde_json::Value)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    loop {
        let envelope = expect_client_event_envelope(socket, client_private_key).await;
        if envelope.1["event"] == serde_json::json!(expected_event) {
            return envelope;
        }
    }
}

pub(super) async fn decrypt_relay_event_from_channel(
    outgoing_rx: &mut mpsc::Receiver<RelayEnvelope>,
    client_private_key: &str,
) -> (u64, serde_json::Value) {
    match outgoing_rx
        .recv()
        .await
        .expect("relay event should be emitted")
    {
        RelayEnvelope::DaemonEvent {
            event_id,
            encrypted_event,
            ..
        } => {
            let decrypted =
                relay_crypto::decrypt_payload_for_private_key(client_private_key, &encrypted_event)
                    .expect("event should decrypt");
            let plaintext = crate::transport::terminal_output_wire::open(&decrypted.plaintext)
                .expect("terminal output should decode");
            (
                event_id,
                serde_json::from_slice(&plaintext).expect("event should deserialize"),
            )
        }
        other => panic!("unexpected relay envelope: {other:?}"),
    }
}

pub(super) async fn expect_client_error<S>(
    socket: &mut tokio_tungstenite::WebSocketStream<S>,
    request_id: &str,
    _client_private_key: &str,
) -> RelayError
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    match socket.next().await {
        Some(Ok(Message::Text(payload))) => {
            match serde_json::from_str::<RelayEnvelope>(&payload)
                .expect("relay envelope should parse")
            {
                RelayEnvelope::ClientResponse {
                    request_id: response_request_id,
                    encrypted_response,
                    error,
                } => {
                    assert_eq!(response_request_id, request_id);
                    assert!(encrypted_response.is_none());
                    error.expect("relay error should exist")
                }
                other => panic!("unexpected envelope: {other:?}"),
            }
        }
        other => panic!("unexpected relay message: {other:?}"),
    }
}

pub(super) fn leased_prompt_submission_request(
    leased_agent_id: &str,
    expected_profile: crate::transport::relay_peer::RelayAgentExecutionProfile,
    home_session_id: &str,
    home_agent_id: &str,
    home_prompt_id: &str,
    prompt: &str,
) -> RelayPeerRequest {
    RelayPeerRequest::SubmitLeasedPrompt {
        leased_agent_id: leased_agent_id.to_string(),
        expected_profile,
        provider_resume_state: None,
        prompt: prompt.to_string(),
        hidden_system_context: String::new(),
        attachments: Vec::new(),
        workflow_context: None,
        git_context: Some(crate::transport::relay_peer::RemoteGitTurnContext {
            home_session_id: home_session_id.to_string(),
            home_agent_id: home_agent_id.to_string(),
            home_prompt_id: home_prompt_id.to_string(),
            home_turn_id: format!("home-turn-{home_prompt_id}"),
            source_attachment_id: None,
            workspace_live_sync_mode: None,
            for_a_guest: None,
            prompt_origin: None,
            external_provider: None,
            external_provider_session_id: None,
            external_provider_turn_id: None,
            prompt_summary: "worker receipt restart fixture".to_string(),
        }),
        required_mcps: Vec::new(),
        remote_extension_manifest: Default::default(),
        native_skill_selections: Default::default(),
    }
}

pub(super) fn isolate_test_config(
    mut config: DaemonConfig,
    root: &std::path::Path,
    name: &str,
) -> DaemonConfig {
    let state_root = root.join(name);
    std::fs::create_dir_all(&state_root).expect("isolated daemon state root should be created");
    config.user_config_path = state_root.join("config.toml");
    config.local_socket_path =
        DaemonConfig::default_local_socket_path(&format!("fixture:{}", state_root.display()));
    config.user_config.state.path = Some(state_root.join("state.db").display().to_string());
    config.user_config.history.operational.path = Some(
        state_root
            .join("operational-history.db")
            .display()
            .to_string(),
    );
    config.user_config.artifacts.operational.root =
        Some(state_root.join("artifacts").display().to_string());
    config.user_config.artifacts.operational.index_path =
        Some(state_root.join("artifact-index.db").display().to_string());
    config.with_session_history_root(state_root.join("sessions"))
}

/// One short sentence that the message waits, without ids, for every client of this kernel.
pub(in crate::transport::relay_client) fn assert_plain_waiting_words(error: &DaemonError) {
    let told = "The other machine has not confirmed this message yet. It still waits in the queue and goes out by itself; do not send it again.";
    let local = crate::transport::kernel_protocol::map_kernel_error(error);
    let relayed = crate::transport::relay_client::request_errors::map_relay_error(error);
    assert_eq!(
        (local.code.as_str(), local.message.as_str(), local.retryable),
        ("prompt_steer_waiting", told, false)
    );
    assert_eq!(
        (
            relayed.code.as_str(),
            relayed.message.as_str(),
            relayed.retryable
        ),
        ("prompt_steer_waiting", told, false)
    );
}
