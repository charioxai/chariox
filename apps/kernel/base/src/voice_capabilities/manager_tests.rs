// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, Notify};
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::Message;
use zeroize::Zeroizing;

use super::duplex::{
    AgentToolInvoker, BoxFuture, DuplexAction, DuplexGuidance, DuplexMark, ToolInvocationOutcome,
    TurnEnd, DUPLEX_AGENT_TOOL_NAME,
};
use super::gemini_live::GEMINI_LIVE_OUTPUT_SAMPLE_RATE_HZ;
use super::manager::{
    duplex_vault_key, endpoint_overrides_from, AgentPromptHandler, AgentToolInvocation,
    DuplexFront, DuplexSessionManager, KernelVaultKeyResolver, SpokenAgentToolBridge,
    StartDuplexSessionRequest, VaultKeyResolver, EMPTY_AGENT_REPLY_FALLBACK,
    MAX_DUPLEX_AUDIO_CHUNK_BYTES, MAX_SESSIONS_PER_OWNER,
};
use super::{providers_matching_capabilities, VoiceCapability};
use crate::config::{CredentialVaultBackend, UserCredentialVaultConfig};
use crate::device_shared::voice_types::{vault_key, VoiceProvider};
use crate::error::DaemonError;
use crate::test_temp_dir::TestTempDir;

const OWNER_A: &str = "user-a";
const OWNER_B: &str = "user-b";
const OWNER_C: &str = "user-c";
const SYNTHETIC_KEY: &str = "sk-duplex-synthetic-test-key-999";

struct StaticKeyResolver {
    key: String,
}

impl VaultKeyResolver for StaticKeyResolver {
    fn resolve_key(
        &self,
        _owner_id: &str,
        _provider_id: &str,
        _vault: Option<&UserCredentialVaultConfig>,
    ) -> Result<Zeroizing<String>, DaemonError> {
        Ok(Zeroizing::new(self.key.clone()))
    }
}

fn error_code(error: &DaemonError) -> &str {
    match error {
        DaemonError::RelayTransport { code, .. } => code.as_str(),
        other => panic!("expected RelayTransport error, got: {other:?}"),
    }
}

fn error_message(error: &DaemonError) -> &str {
    match error {
        DaemonError::RelayTransport { message, .. } => message.as_str(),
        other => panic!("expected RelayTransport error, got: {other:?}"),
    }
}

fn setup_vault(dir: &Path, label: &str) -> UserCredentialVaultConfig {
    let vault = UserCredentialVaultConfig {
        backend: CredentialVaultBackend::CharioxEncrypted,
        service: format!("duplex-test-{label}"),
        path: dir.join("vault.json").display().to_string(),
        ..Default::default()
    };
    std::fs::create_dir_all(dir).unwrap();
    crate::secret::create_chariox_encrypted_vault_for_test(
        Path::new(&vault.path),
        "synthetic-passphrase",
    )
    .unwrap();
    crate::secret::unlock_chariox_encrypted_vault(
        &vault.path,
        "synthetic-passphrase",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    vault
}

fn store_duplex_key(
    vault: &UserCredentialVaultConfig,
    owner_id: &str,
    provider_id: &str,
    secret: &str,
) {
    crate::secret::RuntimeSecretService::with_vault_config(Vec::new(), vault)
        .unwrap()
        .set_vault_secret(&duplex_vault_key(owner_id, provider_id), secret)
        .unwrap();
}

fn bridge_returning(reply: impl Into<String>) -> Arc<dyn AgentToolInvoker> {
    let reply = reply.into();
    let handler: AgentPromptHandler = Arc::new(move |_invocation| {
        let reply = reply.clone();
        Box::pin(async move { Ok(reply) })
    });
    Arc::new(SpokenAgentToolBridge::new(handler))
}

fn base_request(
    owner_id: &str,
    provider_id: &str,
    vault: Option<UserCredentialVaultConfig>,
    invoker: Arc<dyn AgentToolInvoker>,
) -> StartDuplexSessionRequest {
    StartDuplexSessionRequest {
        owner_id: owner_id.to_owned(),
        provider_id: provider_id.to_owned(),
        room_session_id: format!("room-{owner_id}"),
        agent_id: format!("agent-{owner_id}"),
        voice: Some("alloy".to_owned()),
        instructions: Some("Be concise and direct.".to_owned()),
        tool_description: None,
        vault,
        invoker,
        turn_end: TurnEnd::Certain,
        interrupt_response: true,
        stream_handover_speech: false,
    }
}

async fn next_ws_json(ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>) -> Value {
    while let Some(frame) = ws.next().await {
        match frame.expect("valid websocket frame") {
            Message::Text(text) => {
                return serde_json::from_str(text.as_str()).expect("valid JSON websocket frame");
            }
            Message::Ping(_) | Message::Pong(_) => continue,
            other => panic!("unexpected websocket frame from duplex client: {other:?}"),
        }
    }
    panic!("websocket closed before expected client frame");
}

async fn spawn_sink_ws_server(max_connections: usize) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ws_url = format!("ws://{addr}");
    let handle = tokio::spawn(async move {
        for _ in 0..max_connections {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                while let Some(frame) = ws.next().await {
                    match frame {
                        Ok(Message::Close(_)) | Err(_) => break,
                        Ok(_) => {}
                    }
                }
            });
        }
    });
    (ws_url, handle)
}

#[tokio::test]
async fn spoken_agent_tool_bridge_strips_code_handles_fallbacks_and_enforces_timeout() {
    let seen: Arc<Mutex<Vec<AgentToolInvocation>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = Arc::clone(&seen);
    let markdown_with_code = "\
## Build Status

All **42 tests** passed cleanly in `manager.rs`.

```rust
fn secret_impl() {
    let should_never_be_spoken = 12345;
    println!(\"raw rust code\");
}
```

diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,2 +1,3 @@
-old_fn();
+new_fn();

Traceback (most recent call last):
  File \"/tmp/app.py\", line 10, in main

2026-12-05T04:15:00Z INFO kernel::duplex raw log line

Ready to deploy.
";
    let handler: AgentPromptHandler = Arc::new(move |invocation| {
        seen_clone.lock().unwrap().push(invocation);
        Box::pin(async move { Ok(markdown_with_code.to_owned()) })
    });
    let bridge = SpokenAgentToolBridge::new(handler);
    let spoken = bridge
        .invoke_agent("room-1", "agent-1", "Did tests pass?")
        .await
        .unwrap();

    assert!(spoken.contains("All 42 tests passed cleanly in manager.rs."));
    assert!(spoken.contains("Ready to deploy."));
    assert!(!spoken.contains("secret_impl"));
    assert!(!spoken.contains("should_never_be_spoken"));
    assert!(!spoken.contains("diff --git"));
    assert!(!spoken.contains("new_fn"));
    assert!(!spoken.contains("Traceback"));
    assert!(!spoken.contains("raw log line"));

    {
        let recorded = seen.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].room_session_id, "room-1");
        assert_eq!(recorded[0].agent_id, "agent-1");
        assert_eq!(recorded[0].prompt, "Did tests pass?");
    }

    // Code-only output never invents "Done. I updated the code."; the duplex bridge returns the
    // truthful non-claiming hint instead.
    let code_only_bridge = bridge_returning("```rust\nfn main() {}\n```");
    let code_only_reply = code_only_bridge
        .invoke_agent("room-1", "agent-1", "Apply fix")
        .await
        .unwrap();
    assert_eq!(code_only_reply, EMPTY_AGENT_REPLY_FALLBACK);

    // Empty / whitespace output falls back to concise completion cue.
    let empty_bridge = bridge_returning("   \n\t  ");
    let empty_reply = empty_bridge
        .invoke_agent("room-1", "agent-1", "Check status")
        .await
        .unwrap();
    assert_eq!(empty_reply, EMPTY_AGENT_REPLY_FALLBACK);

    // Slow handler exceeds bounded timeout cleanly.
    let slow_handler: AgentPromptHandler = Arc::new(|_| {
        Box::pin(async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            Ok("too late".to_owned())
        })
    });
    let timeout_bridge =
        SpokenAgentToolBridge::new(slow_handler).with_timeout(Duration::from_millis(25));
    let timeout_err = timeout_bridge
        .invoke_agent("room-1", "agent-1", "Run slow task")
        .await
        .unwrap_err();
    assert_eq!(error_code(&timeout_err), "voice_duplex_agent_timeout");
}

#[tokio::test]
async fn spoken_agent_tool_bridge_empty_reply_uses_truthful_fallback() {
    let empty_bridge = bridge_returning("");
    let reply = empty_bridge
        .invoke_agent("room-1", "agent-1", "Check status")
        .await
        .unwrap();
    assert_eq!(
        reply,
        "The agent finished. Its reply has nothing that can be read aloud."
    );
}

#[tokio::test]
async fn spoken_agent_tool_bridge_code_only_reply_uses_truthful_fallback() {
    let code_only_bridge = bridge_returning("```sh\ncargo test --workspace\n```");
    let reply = code_only_bridge
        .invoke_agent("room-1", "agent-1", "Run tests")
        .await
        .unwrap();
    assert_eq!(
        reply,
        "The agent finished. Its reply has nothing that can be read aloud."
    );
}

#[tokio::test]
async fn manager_rejects_non_duplex_and_unknown_providers() {
    let manager = DuplexSessionManager::new();
    for provider_id in [
        "local-whisper",
        "local-piper",
        "elevenlabs",
        "unknown-provider",
    ] {
        let err = manager
            .start_session(base_request(
                OWNER_A,
                provider_id,
                None,
                bridge_returning("ok"),
            ))
            .await
            .err()
            .expect("non-duplex provider must fail");
        assert_eq!(error_code(&err), "voice_duplex_provider_unsupported");
        assert!(
            error_message(&err).contains("openai"),
            "error should suggest duplex-capable providers: {}",
            error_message(&err)
        );
    }
    assert_eq!(manager.active_session_count(), 0);
}

#[tokio::test]
async fn manager_rejects_locked_vault_and_missing_key_without_leaking_secrets() {
    // Vault handle matches crate::voice::vault_key for shared cloud providers.
    assert_eq!(
        Some(duplex_vault_key(OWNER_A, "openai")),
        vault_key(OWNER_A, VoiceProvider::Openai)
    );
    assert_eq!(
        Some(duplex_vault_key(OWNER_A, "elevenlabs")),
        vault_key(OWNER_A, VoiceProvider::Elevenlabs)
    );
    assert_ne!(
        duplex_vault_key(OWNER_A, "openai"),
        duplex_vault_key(OWNER_B, "openai")
    );

    let tmp = TestTempDir::new("duplex-vault-lock");
    let vault = setup_vault(tmp.path(), "lock");
    let manager = DuplexSessionManager::new();

    // 1. No Vault config at all -> voice_no_key.
    let err = manager
        .start_session(base_request(
            OWNER_A,
            "openai",
            None,
            bridge_returning("ok"),
        ))
        .await
        .err()
        .expect("missing vault config must fail");
    assert_eq!(error_code(&err), "voice_no_key");

    // 2. Unlocked Vault without key -> voice_no_key.
    let err = manager
        .start_session(base_request(
            OWNER_A,
            "openai",
            Some(vault.clone()),
            bridge_returning("ok"),
        ))
        .await
        .err()
        .expect("missing vault key must fail");
    assert_eq!(error_code(&err), "voice_no_key");

    // 3. Key stored for OWNER_A -> OWNER_B still sees voice_no_key.
    store_duplex_key(&vault, OWNER_A, "openai", SYNTHETIC_KEY);
    let err = manager
        .start_session(base_request(
            OWNER_B,
            "openai",
            Some(vault.clone()),
            bridge_returning("ok"),
        ))
        .await
        .err()
        .expect("other owner must not read OWNER_A key");
    assert_eq!(error_code(&err), "voice_no_key");
    assert!(!error_message(&err).contains(SYNTHETIC_KEY));

    // 4. Relocked Vault refuses immediately without caching or leaking secret value.
    crate::secret::lock_chariox_encrypted_vault(&vault.path).unwrap();
    let err = manager
        .start_session(base_request(
            OWNER_A,
            "openai",
            Some(vault),
            bridge_returning("ok"),
        ))
        .await
        .err()
        .expect("locked vault must fail");
    assert_eq!(error_code(&err), "voice_vault_locked");
    assert!(!error_message(&err).contains(SYNTHETIC_KEY));
    assert!(!err.to_string().contains(SYNTHETIC_KEY));
    assert_eq!(manager.active_session_count(), 0);
}

#[tokio::test]
async fn manager_enforces_owner_isolation_and_capacity_limits() {
    let (ws_url, server_handle) = spawn_sink_ws_server(8).await;
    let resolver: Arc<dyn VaultKeyResolver> = Arc::new(StaticKeyResolver {
        key: SYNTHETIC_KEY.to_owned(),
    });
    let manager =
        DuplexSessionManager::with_test_config(resolver, Some(ws_url), MAX_SESSIONS_PER_OWNER, 3);

    // Owner A opens up to MAX_SESSIONS_PER_OWNER (2) sessions.
    let a1 = manager
        .start_session(base_request(
            OWNER_A,
            "openai",
            None,
            bridge_returning("ok"),
        ))
        .await
        .unwrap();
    let a2 = manager
        .start_session(base_request(
            OWNER_A,
            "openai",
            None,
            bridge_returning("ok"),
        ))
        .await
        .unwrap();
    assert_eq!(manager.list_sessions(OWNER_A).len(), 2);
    assert_eq!(manager.active_session_count(), 2);

    // 3rd session for Owner A fails with per-owner limit.
    let owner_limit_err = manager
        .start_session(base_request(
            OWNER_A,
            "openai",
            None,
            bridge_returning("ok"),
        ))
        .await
        .err()
        .expect("exceeding per-owner limit must fail");
    assert_eq!(error_code(&owner_limit_err), "voice_duplex_owner_limit");

    // Owner B can still open a session (total now 3 == test global cap).
    let b1 = manager
        .start_session(base_request(
            OWNER_B,
            "openai",
            None,
            bridge_returning("ok"),
        ))
        .await
        .unwrap();
    assert_eq!(manager.list_sessions(OWNER_B).len(), 1);
    assert_eq!(manager.list_sessions(OWNER_A).len(), 2);
    assert_eq!(manager.active_session_count(), 3);

    // Non-secret metadata never contains the API key.
    let summary_json = serde_json::to_string(&manager.list_sessions(OWNER_A)).unwrap();
    assert!(!summary_json.contains(SYNTHETIC_KEY));

    // Owner C hits global capacity limit (3).
    let global_limit_err = manager
        .start_session(base_request(
            OWNER_C,
            "openai",
            None,
            bridge_returning("ok"),
        ))
        .await
        .err()
        .expect("exceeding global limit must fail");
    assert_eq!(error_code(&global_limit_err), "voice_duplex_capacity");

    // Cross-owner isolation: Owner B cannot inspect, subscribe, send audio, barge in, or stop Owner A's session.
    let a1_id = &a1.summary.session_id;
    assert_eq!(
        error_code(&manager.get_session(OWNER_B, a1_id).unwrap_err()),
        "voice_duplex_session_unknown"
    );
    assert_eq!(
        error_code(&manager.subscribe_actions(OWNER_B, a1_id).unwrap_err()),
        "voice_duplex_session_unknown"
    );
    assert_eq!(
        error_code(
            &manager
                .send_audio_pcm16(OWNER_B, a1_id, &[0, 0, 1, 0])
                .await
                .unwrap_err()
        ),
        "voice_duplex_session_unknown"
    );
    assert_eq!(
        error_code(&manager.barge_in(OWNER_B, a1_id).await.unwrap_err()),
        "voice_duplex_session_unknown"
    );
    assert_eq!(
        error_code(&manager.stop_session(OWNER_B, a1_id).await.unwrap_err()),
        "voice_duplex_session_unknown"
    );

    // PCM16 validation rejects odd-length and oversized chunks for the legitimate owner.
    assert_eq!(
        error_code(
            &manager
                .send_audio_pcm16(OWNER_A, a1_id, &[1, 2, 3])
                .await
                .unwrap_err()
        ),
        "voice_duplex_invalid_audio"
    );
    let oversized = vec![0_u8; MAX_DUPLEX_AUDIO_CHUNK_BYTES + 2];
    assert_eq!(
        error_code(
            &manager
                .send_audio_pcm16(OWNER_A, a1_id, &oversized)
                .await
                .unwrap_err()
        ),
        "voice_duplex_audio_too_large"
    );

    // Stopping all of Owner A's sessions frees capacity while leaving Owner B untouched.
    let stopped_a = manager.stop_owner_sessions(OWNER_A).await;
    assert_eq!(stopped_a.len(), 2);
    assert!(manager.list_sessions(OWNER_A).is_empty());
    assert_eq!(manager.list_sessions(OWNER_B).len(), 1);
    assert_eq!(
        manager
            .get_session(OWNER_B, &b1.summary.session_id)
            .unwrap(),
        b1.summary
    );

    // Owner C can now start a session after capacity was freed.
    let c1 = manager
        .start_session(base_request(
            OWNER_C,
            "openai",
            None,
            bridge_returning("ok"),
        ))
        .await
        .unwrap();
    assert_eq!(manager.list_sessions(OWNER_C).len(), 1);

    manager
        .stop_session(OWNER_B, &b1.summary.session_id)
        .await
        .unwrap();
    manager
        .stop_session(OWNER_C, &c1.summary.session_id)
        .await
        .unwrap();
    assert_eq!(manager.active_session_count(), 0);
    drop(a2);
    server_handle.abort();
}

#[tokio::test]
async fn manager_loopback_websocket_e2e_tool_bridge_spoken_stripping_barge_in_and_cleanup() {
    let tmp = TestTempDir::new("duplex-e2e-ws");
    let vault = setup_vault(tmp.path(), "e2e");
    store_duplex_key(&vault, OWNER_A, "openai", SYNTHETIC_KEY);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ws_url = format!("ws://{addr}");
    let user_audio_pcm: Vec<u8> = vec![0x01, 0x02, 0x03, 0x04, 0x05, 0x06];
    let expected_audio_b64 = base64::engine::general_purpose::STANDARD.encode(&user_audio_pcm);

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let captured_auth: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let captured_beta: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let auth_clone = Arc::clone(&captured_auth);
        let beta_clone = Arc::clone(&captured_beta);

        #[allow(clippy::result_large_err)]
        let mut ws =
            tokio_tungstenite::accept_hdr_async(stream, move |req: &Request, resp: Response| {
                *auth_clone.lock().unwrap() = req
                    .headers()
                    .get("Authorization")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned);
                *beta_clone.lock().unwrap() = req
                    .headers()
                    .get("OpenAI-Beta")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned);
                Ok(resp)
            })
            .await
            .unwrap();

        assert_eq!(
            captured_auth.lock().unwrap().as_deref(),
            Some("Bearer sk-duplex-synthetic-test-key-999")
        );
        // The retired beta interface is selected by this header; GA requests must not send it.
        assert_eq!(captured_beta.lock().unwrap().as_deref(), None);

        // 1. GA session.update registers ask_chariox_agent + semantic_vad.
        let session_update = next_ws_json(&mut ws).await;
        assert_eq!(session_update["type"], "session.update");
        assert_eq!(session_update["session"]["type"], "realtime");
        assert_eq!(
            session_update["session"]["tools"][0]["name"],
            DUPLEX_AGENT_TOOL_NAME
        );
        assert_eq!(
            session_update["session"]["audio"]["input"]["turn_detection"]["type"],
            "semantic_vad"
        );

        // 2. Client sends user PCM16 audio chunk.
        let audio_append = next_ws_json(&mut ws).await;
        assert_eq!(audio_append["type"], "input_audio_buffer.append");
        assert_eq!(audio_append["audio"], expected_audio_b64);

        // 3. Server sends response.function_call_arguments.done invoking ask_chariox_agent.
        let tool_call = json!({
            "type": "response.function_call_arguments.done",
            "call_id": "fc_e2e_1",
            "name": DUPLEX_AGENT_TOOL_NAME,
            "arguments": r#"{"prompt":"Summarize the refactor"}"#,
        });
        ws.send(Message::Text(tool_call.to_string().into()))
            .await
            .unwrap();

        // 4. Client returns conversation.item.create + response.create with stripped spoken prose.
        let item_create = next_ws_json(&mut ws).await;
        assert_eq!(item_create["type"], "conversation.item.create");
        assert_eq!(item_create["item"]["type"], "function_call_output");
        assert_eq!(item_create["item"]["call_id"], "fc_e2e_1");
        let tool_output = item_create["item"]["output"].as_str().unwrap();
        assert!(
            tool_output.contains("Refactored the duplex manager cleanly."),
            "expected clean prose, got: {tool_output}"
        );
        assert!(
            tool_output.contains("All unit tests pass."),
            "expected trailing prose, got: {tool_output}"
        );
        assert!(
            !tool_output.contains("fn secret_rust_code"),
            "fenced Rust code block must be stripped before sending to duplex WS: {tool_output}"
        );
        assert!(
            !tool_output.contains("let x = 42"),
            "fenced Rust body must be stripped: {tool_output}"
        );

        let response_create = next_ws_json(&mut ws).await;
        assert_eq!(response_create["type"], "response.create");

        // 5. Client triggers barge_in -> server receives response.cancel.
        let cancel_frame = next_ws_json(&mut ws).await;
        assert_eq!(cancel_frame["type"], "response.cancel");

        // 6. Client calls stop_session -> server receives Close / EOF cleanly.
        while let Some(frame) = ws.next().await {
            match frame {
                Ok(Message::Close(_)) | Err(_) => break,
                Ok(_) => {}
            }
        }
    });

    let agent_reply = "\
Refactored the duplex manager cleanly.

```rust
fn secret_rust_code() {
    let x = 42;
    println!(\"{x}\");
}
```

All unit tests pass.
";
    let invoker = bridge_returning(agent_reply);
    let manager = DuplexSessionManager::with_test_config(
        Arc::new(KernelVaultKeyResolver),
        Some(ws_url),
        MAX_SESSIONS_PER_OWNER,
        16,
    );

    let mut started = manager
        .start_session(base_request(OWNER_A, "openai", Some(vault), invoker))
        .await
        .unwrap();
    let session_id = started.summary.session_id.clone();
    assert_eq!(started.summary.owner_id, OWNER_A);
    assert_eq!(started.summary.provider_id, "openai");
    assert_eq!(manager.active_session_count(), 1);
    assert!(!serde_json::to_string(&started.summary)
        .unwrap()
        .contains(SYNTHETIC_KEY));

    // Send user audio chunk over the active duplex session.
    manager
        .send_audio_pcm16(OWNER_A, &session_id, &user_audio_pcm)
        .await
        .unwrap();

    // Wait for tool completion action from SpokenAgentToolBridge.
    let tool_action = tokio::time::timeout(Duration::from_secs(5), started.actions.recv())
        .await
        .unwrap()
        .unwrap();
    match tool_action {
        DuplexAction::AgentToolCompleted {
            call_id,
            prompt,
            reply,
            stored_in_pane,
            readback_id,
        } => {
            assert_eq!(call_id, "fc_e2e_1");
            assert_eq!(prompt, "Summarize the refactor");
            assert!(reply.contains("Refactored the duplex manager cleanly."));
            assert!(!reply.contains("secret_rust_code"));
            assert!(stored_in_pane);
            assert_eq!(readback_id, Some(1));
        }
        other => panic!("expected AgentToolCompleted, got: {other:?}"),
    }

    // Trigger barge_in -> server receives response.cancel and subscribers see StopPlayback.
    manager.barge_in(OWNER_A, &session_id).await.unwrap();
    let barge_action = tokio::time::timeout(Duration::from_secs(5), started.actions.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(barge_action, DuplexAction::StopPlayback);

    // Stop session -> releases capacity and closes WS cleanly.
    let stopped = manager.stop_session(OWNER_A, &session_id).await.unwrap();
    assert_eq!(stopped.session_id, session_id);
    assert_eq!(manager.active_session_count(), 0);
    assert!(manager.list_sessions(OWNER_A).is_empty());

    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn manager_drop_cancels_active_session_tasks_cleanly() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ws_url = format!("ws://{addr}");

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _ = next_ws_json(&mut ws).await;
        // Wait until client disconnects when manager drops.
        while let Some(frame) = ws.next().await {
            if matches!(frame, Ok(Message::Close(_)) | Err(_)) {
                break;
            }
        }
    });

    let resolver: Arc<dyn VaultKeyResolver> = Arc::new(StaticKeyResolver {
        key: SYNTHETIC_KEY.to_owned(),
    });
    let manager = DuplexSessionManager::with_test_config(resolver, Some(ws_url), 2, 16);
    let _started = manager
        .start_session(base_request(
            OWNER_A,
            "openai",
            None,
            bridge_returning("ok"),
        ))
        .await
        .unwrap();
    assert_eq!(manager.active_session_count(), 1);

    drop(manager);

    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn manager_immediate_remote_close_and_idle_barge_in_recover_cleanly() {
    // 1. Immediate remote Close right after session.update must never leak a dead session/slot.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ws_url = format!("ws://{addr}");
    let close_server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _ = next_ws_json(&mut ws).await;
        let _ = ws.send(Message::Close(None)).await;
    });

    let resolver: Arc<dyn VaultKeyResolver> = Arc::new(StaticKeyResolver {
        key: SYNTHETIC_KEY.to_owned(),
    });
    let manager = DuplexSessionManager::with_test_config(Arc::clone(&resolver), Some(ws_url), 1, 2);
    let mut started = manager
        .start_session(base_request(
            OWNER_A,
            "openai",
            None,
            bridge_returning("ok"),
        ))
        .await
        .unwrap();
    let closed_action = tokio::time::timeout(Duration::from_secs(5), started.actions.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(closed_action, DuplexAction::Closed { .. }));
    for _ in 0..50 {
        if manager.active_session_count() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(manager.active_session_count(), 0);
    assert!(manager.list_sessions(OWNER_A).is_empty());
    close_server.await.unwrap();

    // 2. Idle barge_in -> server replies response_cancel_not_active -> subsequent AudioDelta
    //    without ResponseStarted still plays instead of wedging interrupted=true.
    let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr2 = listener2.local_addr().unwrap();
    let ws_url2 = format!("ws://{addr2}");
    let expected_pcm: Vec<u8> = vec![10, 20, 30, 40];
    let audio_b64 = base64::engine::general_purpose::STANDARD.encode(&expected_pcm);
    let recover_server = tokio::spawn(async move {
        let (stream, _) = listener2.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _ = next_ws_json(&mut ws).await;
        let cancel_frame = next_ws_json(&mut ws).await;
        assert_eq!(cancel_frame["type"], "response.cancel");
        ws.send(Message::Text(
            json!({
                "type": "error",
                "error": {
                    "code": "response_cancel_not_active",
                    "message": "No active response found"
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({
                "type": "response.output_audio.delta",
                "delta": audio_b64
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        while let Some(frame) = ws.next().await {
            if matches!(frame, Ok(Message::Close(_)) | Err(_)) {
                break;
            }
        }
    });

    let manager2 = DuplexSessionManager::with_test_config(resolver, Some(ws_url2), 2, 4);
    let mut started2 = manager2
        .start_session(base_request(
            OWNER_A,
            "openai",
            None,
            bridge_returning("ok"),
        ))
        .await
        .unwrap();
    manager2
        .barge_in(OWNER_A, &started2.summary.session_id)
        .await
        .unwrap();
    let stop_action = tokio::time::timeout(Duration::from_secs(5), started2.actions.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stop_action, DuplexAction::StopPlayback);

    let play_action = tokio::time::timeout(Duration::from_secs(5), started2.actions.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(play_action, DuplexAction::PlayAudio { ref pcm, .. } if pcm == &expected_pcm),
        "AudioDelta after response_cancel_not_active must play cleanly, got: {play_action:?}"
    );
    manager2
        .stop_session(OWNER_A, &started2.summary.session_id)
        .await
        .unwrap();
    recover_server.await.unwrap();
}

fn static_resolver() -> Arc<dyn VaultKeyResolver> {
    Arc::new(StaticKeyResolver {
        key: SYNTHETIC_KEY.to_owned(),
    })
}

/// Serves one duplex connection: takes the client's setup frame, sends `frames`,
/// closes, and returns every later client frame.
async fn spawn_scripted_ws_server(
    frames: Vec<Value>,
) -> (String, tokio::task::JoinHandle<Vec<Value>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_url = format!("ws://{}", listener.local_addr().unwrap());
    let handle = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _setup = next_ws_json(&mut ws).await;
        for frame in frames {
            ws.send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();
        }
        let _ = ws.close(None).await;
        let mut later: Vec<Value> = Vec::new();
        while let Some(Ok(frame)) = ws.next().await {
            if let Message::Text(text) = frame {
                later.push(serde_json::from_str(text.as_str()).unwrap());
            }
        }
        later
    });
    (ws_url, handle)
}

async fn actions_until_closed(
    actions: &mut broadcast::Receiver<DuplexAction>,
) -> Vec<DuplexAction> {
    let mut seen = Vec::new();
    loop {
        let action = tokio::time::timeout(Duration::from_secs(5), actions.recv())
            .await
            .expect("duplex action within 5s")
            .expect("open duplex action stream");
        let closed = matches!(action, DuplexAction::Closed { .. });
        seen.push(action);
        if closed {
            return seen;
        }
    }
}

/// Runs one managed session of `provider_id` against a scripted stand-in endpoint and
/// returns the actions before `Closed` and the client frames after setup.
async fn run_scripted_session(
    provider_id: &str,
    frames: Vec<Value>,
) -> (Vec<DuplexAction>, Vec<Value>) {
    let (ws_url, server) = spawn_scripted_ws_server(frames).await;
    let manager = DuplexSessionManager::with_test_config(static_resolver(), Some(ws_url), 2, 4);
    let mut started = manager
        .start_session(base_request(
            OWNER_A,
            provider_id,
            None,
            bridge_returning("ok"),
        ))
        .await
        .unwrap();
    assert!(started.summary.endpoint_overridden);
    let mut actions = actions_until_closed(&mut started.actions).await;
    assert!(matches!(actions.pop(), Some(DuplexAction::Closed { .. })));
    let later = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
    (actions, later)
}

fn transcript(role: &str, text: &str) -> DuplexAction {
    DuplexAction::Transcript {
        role: role.to_owned(),
        text: text.to_owned(),
    }
}

fn mark(mark: DuplexMark) -> DuplexAction {
    DuplexAction::Mark(mark)
}

fn play(pcm: &[u8], sample_rate_hz: u32) -> DuplexAction {
    DuplexAction::PlayAudio {
        pcm: pcm.to_vec(),
        sample_rate_hz,
    }
}

#[tokio::test]
async fn manager_joins_openai_transcript_deltas_into_one_line() {
    let delta =
        |text: &str| json!({ "type": "response.output_audio_transcript.delta", "delta": text });
    let (actions, _) = run_scripted_session(
        "openai",
        vec![
            json!({ "type": "response.created" }),
            delta("The office "),
            delta("is at "),
            delta("42 Main Street."),
            json!({
                "type": "response.output_audio_transcript.done",
                "transcript": "The office is at 42 Main Street."
            }),
            json!({ "type": "response.done" }),
        ],
    )
    .await;
    let lines: Vec<&DuplexAction> = actions
        .iter()
        .filter(|action| matches!(action, DuplexAction::Transcript { .. }))
        .collect();
    assert_eq!(
        lines,
        vec![&transcript("assistant", "The office is at 42 Main Street.")]
    );
}

#[tokio::test]
async fn manager_emits_caller_and_response_marks_in_order() {
    let audio_b64 = base64::engine::general_purpose::STANDARD.encode([1_u8, 2, 3, 4]);
    let (actions, later) = run_scripted_session(
        "openai",
        vec![
            json!({ "type": "input_audio_buffer.speech_started" }),
            json!({ "type": "input_audio_buffer.speech_stopped" }),
            json!({
                "type": "conversation.item.input_audio_transcription.completed",
                "transcript": "Where is the office?"
            }),
            json!({ "type": "response.created" }),
            json!({ "type": "response.output_audio.delta", "delta": audio_b64 }),
            json!({ "type": "response.output_audio_transcript.delta", "delta": "On Main " }),
            json!({ "type": "response.output_audio_transcript.delta", "delta": "Street." }),
            json!({
                "type": "response.output_audio_transcript.done",
                "transcript": "On Main Street."
            }),
            json!({ "type": "response.done" }),
        ],
    )
    .await;
    assert_eq!(
        actions,
        vec![
            mark(DuplexMark::CallerSpeechStarted),
            DuplexAction::StopPlayback,
            mark(DuplexMark::CallerSpeechStopped),
            transcript("user", "Where is the office?"),
            mark(DuplexMark::ResponseStarted),
            play(&[1, 2, 3, 4], 24_000),
            transcript("assistant", "On Main Street."),
            mark(DuplexMark::ResponseFinished),
        ]
    );
    // Caller speech while no reply plays must not cancel anything upstream.
    assert!(later.is_empty(), "unexpected client frames: {later:?}");
}

#[tokio::test]
async fn manager_flushes_gemini_transcript_deltas_into_one_line_per_turn() {
    let content = |content: Value| json!({ "serverContent": content });
    let audio_b64 = base64::engine::general_purpose::STANDARD.encode([1_u8, 2, 3, 4]);
    let (actions, _) = run_scripted_session(
        "gemini",
        vec![
            content(json!({ "inputTranscription": { "text": "Is Monday " } })),
            content(json!({ "inputTranscription": { "text": "free?" } })),
            content(json!({ "outputTranscription": { "text": "Monday " } })),
            content(json!({ "modelTurn": { "parts": [{
                "inlineData": { "mimeType": "audio/pcm;rate=24000", "data": audio_b64 }
            }] } })),
            content(json!({ "outputTranscription": { "text": "is free." } })),
            content(json!({ "generationComplete": true })),
            content(json!({ "turnComplete": true })),
        ],
    )
    .await;
    assert_eq!(
        actions,
        vec![
            mark(DuplexMark::CallerWords),
            mark(DuplexMark::CallerWords),
            transcript("user", "Is Monday free?"),
            mark(DuplexMark::ResponseStarted),
            play(&[1, 2, 3, 4], GEMINI_LIVE_OUTPUT_SAMPLE_RATE_HZ),
            transcript("assistant", "Monday is free."),
            mark(DuplexMark::ResponseFinished),
        ]
    );
}

#[tokio::test]
async fn manager_stops_playback_on_gemini_interruption_without_ending_the_mic_stream() {
    let audio_b64 = base64::engine::general_purpose::STANDARD.encode([5_u8, 6, 7, 8]);
    let audio = json!({ "serverContent": { "modelTurn": { "parts": [{
        "inlineData": { "mimeType": "audio/pcm;rate=24000", "data": audio_b64 }
    }] } } });
    let (actions, later) = run_scripted_session(
        "gemini",
        vec![
            audio.clone(),
            json!({ "serverContent": { "interrupted": true } }),
            json!({ "serverContent": { "turnComplete": true } }),
            audio,
        ],
    )
    .await;
    assert_eq!(
        actions,
        vec![
            mark(DuplexMark::ResponseStarted),
            play(&[5, 6, 7, 8], 24_000),
            mark(DuplexMark::CallerSpeechStarted),
            DuplexAction::StopPlayback,
            mark(DuplexMark::ResponseFinished),
            mark(DuplexMark::ResponseStarted),
            play(&[5, 6, 7, 8], 24_000),
        ]
    );
    // Gemini already cancelled its reply; sending `audioStreamEnd` would end the caller's mic stream.
    assert!(later.is_empty(), "unexpected client frames: {later:?}");
}

#[test]
fn endpoint_override_variables_map_each_front_to_its_stand_in() {
    let overrides = endpoint_overrides_from(|name| match name {
        "CHARIOX_DUPLEX_VOICE_ENDPOINT_OPENAI" => Some(" ws://127.0.0.1:9/v1/realtime ".to_owned()),
        "CHARIOX_DUPLEX_VOICE_ENDPOINT_GEMINI" => Some("  ".to_owned()),
        _ => None,
    });
    assert_eq!(
        overrides,
        HashMap::from([(
            DuplexFront::OpenAiRealtime,
            "ws://127.0.0.1:9/v1/realtime".to_owned()
        )])
    );
    assert!(endpoint_overrides_from(|_| None).is_empty());
}

#[test]
fn with_endpoint_overrides_keeps_trimmed_per_kernel_endpoints_and_ignores_blanks() {
    let manager = DuplexSessionManager::with_endpoint_overrides(HashMap::from([
        (
            DuplexFront::OpenAiRealtime,
            " ws://127.0.0.1:9/v1/realtime ".to_owned(),
        ),
        (DuplexFront::GeminiLive, "   ".to_owned()),
    ]));
    assert!(manager.endpoint_overridden("openai"));
    assert!(!manager.endpoint_overridden("gemini"));
}

#[test]
fn every_duplex_provider_has_a_realtime_front() {
    let duplex: Vec<&str> = providers_matching_capabilities(&[VoiceCapability::Duplex])
        .into_iter()
        .map(|provider| provider.id)
        .collect();
    assert_eq!(duplex, vec!["openai", "gemini"]);
    for provider_id in duplex {
        assert!(
            DuplexFront::for_provider(provider_id).is_some(),
            "duplex provider `{provider_id}` has no realtime transport"
        );
    }
}

/// Answers only after the test releases it, like an agent still running a long task.
struct GatedAgentInvoker {
    release: Arc<Notify>,
}

impl AgentToolInvoker for GatedAgentInvoker {
    fn invoke_agent<'a>(
        &'a self,
        _session_id: &'a str,
        _agent_id: &'a str,
        _prompt: &'a str,
    ) -> BoxFuture<'a, Result<String, DaemonError>> {
        Box::pin(async move {
            self.release.notified().await;
            Ok("Slow agent finished.".to_owned())
        })
    }
}

#[tokio::test]
async fn manager_slow_agent_tool_does_not_block_caller_barge_in() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_url = format!("ws://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _ = next_ws_json(&mut ws).await;
        for frame in [
            json!({ "type": "response.created" }),
            json!({
                "type": "response.function_call_arguments.done",
                "call_id": "fc_slow",
                "name": DUPLEX_AGENT_TOOL_NAME,
                "arguments": r#"{"prompt":"Run the full test suite"}"#,
            }),
            json!({ "type": "input_audio_buffer.speech_started" }),
        ] {
            ws.send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();
        }
        // The cancel reaches the service while the agent is still working.
        assert_eq!(next_ws_json(&mut ws).await["type"], "response.cancel");
        let item = next_ws_json(&mut ws).await;
        assert_eq!(item["item"]["call_id"], "fc_slow");
        assert_eq!(item["item"]["output"], "Slow agent finished.");
        assert_eq!(next_ws_json(&mut ws).await["type"], "response.create");
        while let Some(frame) = ws.next().await {
            if matches!(frame, Ok(Message::Close(_)) | Err(_)) {
                break;
            }
        }
    });

    let release = Arc::new(Notify::new());
    let invoker = Arc::new(GatedAgentInvoker {
        release: Arc::clone(&release),
    });
    let manager = DuplexSessionManager::with_test_config(static_resolver(), Some(ws_url), 2, 4);
    let mut started = manager
        .start_session(base_request(OWNER_A, "openai", None, invoker))
        .await
        .unwrap();

    let mut early = Vec::new();
    for _ in 0..3 {
        early.push(
            tokio::time::timeout(Duration::from_secs(5), started.actions.recv())
                .await
                .expect("barge-in must not wait for the agent")
                .unwrap(),
        );
    }
    assert_eq!(
        early,
        vec![
            mark(DuplexMark::ResponseStarted),
            mark(DuplexMark::CallerSpeechStarted),
            DuplexAction::StopPlayback,
        ]
    );

    release.notify_one();
    let completed = tokio::time::timeout(Duration::from_secs(5), started.actions.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        completed,
        DuplexAction::AgentToolCompleted {
            call_id: "fc_slow".into(),
            prompt: "Run the full test suite".into(),
            reply: "Slow agent finished.".into(),
            stored_in_pane: true,
            readback_id: Some(1),
        }
    );
    manager
        .stop_session(OWNER_A, &started.summary.session_id)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
}

struct StreamingTestInvoker {
    sentences: Vec<String>,
    release_tail: Arc<Notify>,
    fail_after_first: bool,
}

impl AgentToolInvoker for StreamingTestInvoker {
    fn invoke_agent<'a>(
        &'a self,
        _session_id: &'a str,
        _agent_id: &'a str,
        _prompt: &'a str,
    ) -> BoxFuture<'a, Result<String, DaemonError>> {
        let joined = self.sentences.join(" ");
        Box::pin(async move { Ok(joined) })
    }

    fn invoke_agent_streaming<'a>(
        &'a self,
        _session_id: &'a str,
        _agent_id: &'a str,
        _prompt: &'a str,
        on_sentence: tokio::sync::mpsc::UnboundedSender<String>,
    ) -> BoxFuture<'a, Result<ToolInvocationOutcome, DaemonError>> {
        let sentences = self.sentences.clone();
        let release_tail = Arc::clone(&self.release_tail);
        let fail_after_first = self.fail_after_first;
        Box::pin(async move {
            if let Some(first) = sentences.first() {
                let _ = on_sentence.send(first.clone());
            }
            release_tail.notified().await;
            if fail_after_first {
                return Err(DaemonError::RelayTransport {
                    operation: "voice_conversation",
                    code: "agent_failed".to_owned(),
                    message: "The staging host timed out.".to_owned(),
                    retryable: true,
                });
            }
            for s in sentences.iter().skip(1) {
                let _ = on_sentence.send(s.clone());
            }
            Ok(ToolInvocationOutcome {
                reply: sentences.join(" "),
                streamed_all: true,
                stored_in_pane: true,
            })
        })
    }
}

#[tokio::test]
async fn talk_silent_handover_speaks_ack_streams_sentences_in_order_and_never_repeats() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ws_url = format!("ws://{addr}");
    let release_tail = Arc::new(Notify::new());
    let release_for_server = Arc::clone(&release_tail);

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let update = next_ws_json(&mut ws).await;
        assert_eq!(update["type"], "session.update");
        let tool_desc = update["session"]["tools"][0]["description"]
            .as_str()
            .unwrap();
        assert!(
            tool_desc.contains("Do not call this for simple questions"),
            "tool description must keep simple questions on live voice: {tool_desc}"
        );

        // 1. Silent tool call (no audio deltas before function_call_arguments.done).
        ws.send(Message::Text(
            json!({ "type": "response.created" }).to_string().into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({
                "type": "response.function_call_arguments.done",
                "call_id": "fc_stream_1",
                "name": DUPLEX_AGENT_TOOL_NAME,
                "arguments": r#"{"prompt":"Check the staging server status."}"#,
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({ "type": "response.done" }).to_string().into(),
        ))
        .await
        .unwrap();

        // Expect immediate out-of-band handover ack OR sentence 1 (in order) BEFORE tail is released.
        let mut oob_instructions = Vec::new();
        for _ in 0..2 {
            let frame = tokio::time::timeout(Duration::from_secs(5), next_ws_json(&mut ws))
                .await
                .expect("must receive out-of-band speech before agent finishes");
            assert_eq!(frame["type"], "response.create");
            assert_eq!(frame["response"]["conversation"], "none");
            assert_eq!(frame["response"]["output_modalities"], json!(["audio"]));
            let instr = frame["response"]["instructions"]
                .as_str()
                .unwrap()
                .to_owned();
            oob_instructions.push(instr);
            ws.send(Message::Text(
                json!({ "type": "response.created" }).to_string().into(),
            ))
            .await
            .unwrap();
            ws.send(Message::Text(
                json!({ "type": "response.done" }).to_string().into(),
            ))
            .await
            .unwrap();
            if oob_instructions
                .last()
                .is_some_and(|s| s.contains("Staging is healthy."))
            {
                break;
            }
        }
        assert!(
            oob_instructions
                .iter()
                .any(|s| s.contains("Staging is healthy.")),
            "sentence 1 must be spoken before agent finishes: {oob_instructions:?}"
        );
        if oob_instructions.len() == 2 {
            assert!(
                oob_instructions[0].contains("same language")
                    && oob_instructions[0].contains("Claim no result"),
                "handover ack must match person's language and claim no result: {}",
                oob_instructions[0]
            );
        }

        // Now let the agent emit sentence 2 and finish.
        release_for_server.notify_one();

        let mut saw_sentence2 = false;
        let mut saw_tool_item = false;
        while !saw_sentence2 || !saw_tool_item {
            let frame = tokio::time::timeout(Duration::from_secs(5), next_ws_json(&mut ws))
                .await
                .expect("expected sentence 2 and tool output item");
            match frame["type"].as_str().unwrap() {
                "response.create" => {
                    assert_eq!(frame["response"]["conversation"], "none");
                    let instr = frame["response"]["instructions"].as_str().unwrap();
                    assert!(
                        instr.contains("Memory is steady."),
                        "unexpected extra response.create: {frame}"
                    );
                    saw_sentence2 = true;
                    ws.send(Message::Text(
                        json!({ "type": "response.created" }).to_string().into(),
                    ))
                    .await
                    .unwrap();
                    ws.send(Message::Text(
                        json!({ "type": "response.done" }).to_string().into(),
                    ))
                    .await
                    .unwrap();
                }
                "conversation.item.create" => {
                    assert_eq!(frame["item"]["type"], "function_call_output");
                    assert_eq!(frame["item"]["call_id"], "fc_stream_1");
                    saw_tool_item = true;
                }
                other => panic!("unexpected frame {other}: {frame}"),
            }
        }

        // Verify NO duplicate in-band response.create arrives after function_call_output.
        let extra = tokio::time::timeout(Duration::from_millis(200), ws.next()).await;
        assert!(
            extra.is_err(),
            "must not emit duplicate response.create after streamed sentences: {extra:?}"
        );

        // 2. Spoken handover: if the live voice already emitted audio before ToolCall, no extra ack is queued.
        ws.send(Message::Text(
            json!({ "type": "response.created" }).to_string().into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({
                "type": "response.output_audio.delta",
                "delta": base64::engine::general_purpose::STANDARD.encode([0u8; 40]),
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({
                "type": "response.function_call_arguments.done",
                "call_id": "fc_spoken_2",
                "name": DUPLEX_AGENT_TOOL_NAME,
                "arguments": r#"{"prompt":"Check disk space."}"#,
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({ "type": "response.done" }).to_string().into(),
        ))
        .await
        .unwrap();
        let next = tokio::time::timeout(Duration::from_secs(5), next_ws_json(&mut ws))
            .await
            .unwrap();
        assert_eq!(next["type"], "response.create");
        let instr = next["response"]["instructions"].as_str().unwrap();
        assert!(
            instr.contains("Staging is healthy.") && !instr.contains("Claim no result"),
            "must not emit handover ack when live voice already spoke before calling the tool: {instr}"
        );
        ws.send(Message::Text(
            json!({ "type": "response.created" }).to_string().into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({ "type": "response.done" }).to_string().into(),
        ))
        .await
        .unwrap();
        release_for_server.notify_one();
    });

    let invoker = Arc::new(StreamingTestInvoker {
        sentences: vec![
            "Staging is healthy.".to_owned(),
            "Memory is steady.".to_owned(),
        ],
        release_tail: Arc::clone(&release_tail),
        fail_after_first: false,
    });
    let manager = DuplexSessionManager::with_test_config(static_resolver(), Some(ws_url), 2, 4);
    let mut req = base_request(OWNER_A, "openai", None, invoker);
    req.interrupt_response = false;
    req.stream_handover_speech = true;
    req.tool_description = Some(
        "Ask the focused Chariox agent to check or act on the person's machine, workspace, files, \
         code, commands, tools, apps, messages, calls, calendar, or personal plans. Do not call \
         this for simple questions or general knowledge you can answer yourself."
            .to_owned(),
    );
    let started = manager.start_session(req).await.unwrap();

    tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .unwrap()
        .unwrap();
    manager
        .stop_session(OWNER_A, &started.summary.session_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn talk_error_after_sentence_one_is_spoken_aloud() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ws_url = format!("ws://{addr}");
    let release_tail = Arc::new(Notify::new());
    let release_for_server = Arc::clone(&release_tail);

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _ = next_ws_json(&mut ws).await;

        ws.send(Message::Text(
            json!({ "type": "response.created" }).to_string().into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({
                "type": "response.output_audio.delta",
                "delta": base64::engine::general_purpose::STANDARD.encode([0u8; 40]),
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({
                "type": "response.function_call_arguments.done",
                "call_id": "fc_err_1",
                "name": DUPLEX_AGENT_TOOL_NAME,
                "arguments": r#"{"prompt":"Check staging."}"#,
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({ "type": "response.done" }).to_string().into(),
        ))
        .await
        .unwrap();

        let s1 = next_ws_json(&mut ws).await;
        assert_eq!(s1["type"], "response.create");
        assert!(s1["response"]["instructions"]
            .as_str()
            .unwrap()
            .contains("Checking the staging logs."));
        ws.send(Message::Text(
            json!({ "type": "response.created" }).to_string().into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({ "type": "response.done" }).to_string().into(),
        ))
        .await
        .unwrap();

        release_for_server.notify_one();

        let mut saw_error_spoken = false;
        let mut saw_tool_item = false;
        while !saw_error_spoken || !saw_tool_item {
            let frame = tokio::time::timeout(Duration::from_secs(5), next_ws_json(&mut ws))
                .await
                .unwrap();
            match frame["type"].as_str().unwrap() {
                "response.create" => {
                    let instr = frame["response"]["instructions"].as_str().unwrap();
                    assert!(
                        instr.contains("The staging host timed out."),
                        "error after sentence 1 must be spoken aloud: {instr}"
                    );
                    saw_error_spoken = true;
                    ws.send(Message::Text(
                        json!({ "type": "response.created" }).to_string().into(),
                    ))
                    .await
                    .unwrap();
                    ws.send(Message::Text(
                        json!({ "type": "response.done" }).to_string().into(),
                    ))
                    .await
                    .unwrap();
                }
                "conversation.item.create" => {
                    assert_eq!(frame["item"]["type"], "function_call_output");
                    saw_tool_item = true;
                }
                other => panic!("unexpected frame {other}: {frame}"),
            }
        }
    });

    let invoker = Arc::new(StreamingTestInvoker {
        sentences: vec!["Checking the staging logs.".to_owned()],
        release_tail: Arc::clone(&release_tail),
        fail_after_first: true,
    });
    let manager = DuplexSessionManager::with_test_config(static_resolver(), Some(ws_url), 2, 4);
    let mut req = base_request(OWNER_A, "openai", None, invoker);
    req.interrupt_response = false;
    req.stream_handover_speech = true;
    req.tool_description = Some(
        "Ask the focused Chariox agent to check or act on the person's machine, workspace, files, \
         code, commands, tools, apps, messages, calls, calendar, or personal plans. Do not call \
         this for simple questions or general knowledge you can answer yourself."
            .to_owned(),
    );
    let started = manager.start_session(req).await.unwrap();

    tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .unwrap()
        .unwrap();
    manager
        .stop_session(OWNER_A, &started.summary.session_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn talk_mute_cancels_active_and_queued_streamed_speech_immediately() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ws_url = format!("ws://{addr}");
    let release_tail = Arc::new(Notify::new());
    let release_for_server = Arc::clone(&release_tail);
    let s1_started = Arc::new(Notify::new());
    let s1_started_server = Arc::clone(&s1_started);

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _ = next_ws_json(&mut ws).await;

        ws.send(Message::Text(
            json!({ "type": "response.created" }).to_string().into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({
                "type": "response.output_audio.delta",
                "delta": base64::engine::general_purpose::STANDARD.encode([0u8; 40]),
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({
                "type": "response.function_call_arguments.done",
                "call_id": "fc_mute_1",
                "name": DUPLEX_AGENT_TOOL_NAME,
                "arguments": r#"{"prompt":"Check staging."}"#,
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({ "type": "response.done" }).to_string().into(),
        ))
        .await
        .unwrap();

        let s1 = next_ws_json(&mut ws).await;
        assert_eq!(s1["type"], "response.create");
        ws.send(Message::Text(
            json!({ "type": "response.created" }).to_string().into(),
        ))
        .await
        .unwrap();
        // Signal caller to press Mute while sentence 1 is speaking and before sentence 2 arrives.
        s1_started_server.notify_one();

        let cancel = tokio::time::timeout(Duration::from_secs(5), next_ws_json(&mut ws))
            .await
            .expect("mute must immediately send response.cancel");
        assert_eq!(cancel["type"], "response.cancel");
        ws.send(Message::Text(
            json!({ "type": "response.done" }).to_string().into(),
        ))
        .await
        .unwrap();

        // Release sentence 2 + tool completion: sentence 2 must NOT be spoken, only function_call_output sent.
        release_for_server.notify_one();
        let item = tokio::time::timeout(Duration::from_secs(5), next_ws_json(&mut ws))
            .await
            .expect("function_call_output must still close the tool call");
        assert_eq!(item["type"], "conversation.item.create");
        assert_eq!(item["item"]["type"], "function_call_output");

        let extra = tokio::time::timeout(Duration::from_millis(200), ws.next()).await;
        assert!(
            extra.is_err(),
            "muted call must never send sentence 2 or response.create: {extra:?}"
        );
    });

    let invoker = Arc::new(StreamingTestInvoker {
        sentences: vec![
            "First sentence.".to_owned(),
            "Second sentence that must stay silent after mute.".to_owned(),
        ],
        release_tail: Arc::clone(&release_tail),
        fail_after_first: false,
    });
    let manager = DuplexSessionManager::with_test_config(static_resolver(), Some(ws_url), 2, 4);
    let mut req = base_request(OWNER_A, "openai", None, invoker);
    req.interrupt_response = false;
    req.stream_handover_speech = true;
    req.tool_description = Some(
        "Ask the focused Chariox agent to check or act on the person's machine, workspace, files, \
         code, commands, tools, apps, messages, calls, calendar, or personal plans. Do not call \
         this for simple questions or general knowledge you can answer yourself."
            .to_owned(),
    );
    let started = manager.start_session(req).await.unwrap();

    s1_started.notified().await;
    manager.cancel_speech(OWNER_A, &started.summary.session_id);

    tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .unwrap()
        .unwrap();
    manager
        .stop_session(OWNER_A, &started.summary.session_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn row2505_active_response_defers_request_response_and_requeues_rejected_oob_sentence() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ws_url = format!("ws://{addr}");

    let active_ready = Arc::new(Notify::new());
    let active_ready_server = Arc::clone(&active_ready);
    let req_sent = Arc::new(Notify::new());
    let req_sent_server = Arc::clone(&req_sent);
    let release_tail = Arc::new(Notify::new());
    let release_tail_server = Arc::clone(&release_tail);
    let tool_sent = Arc::new(Notify::new());
    let tool_sent_server = Arc::clone(&tool_sent);
    let post_tool_req_sent = Arc::new(Notify::new());
    let post_tool_req_sent_server = Arc::clone(&post_tool_req_sent);

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _ = next_ws_json(&mut ws).await; // session.update

        // Part A: server has an active response (no OOB in-flight); RequestResponse must wait for response.done.
        ws.send(Message::Text(
            json!({
                "type": "response.created",
                "response": { "conversation_id": "conv_live_1" }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        active_ready_server.notify_one();
        req_sent_server.notified().await;

        let premature = tokio::time::timeout(Duration::from_millis(150), ws.next()).await;
        assert!(
            premature.is_err(),
            "RequestResponse must not send response.create while response_active is true: {premature:?}"
        );

        // Once response.done arrives, the deferred RequestResponse fires cleanly.
        ws.send(Message::Text(
            json!({ "type": "response.done" }).to_string().into(),
        ))
        .await
        .unwrap();
        let deferred = tokio::time::timeout(Duration::from_secs(5), next_ws_json(&mut ws))
            .await
            .expect("deferred RequestResponse must fire after response.done");
        assert_eq!(deferred["type"], "response.create");
        assert!(
            deferred["response"]["conversation"].is_null(),
            "deferred RequestResponse must be in-band: {deferred}"
        );
        ws.send(Message::Text(
            json!({
                "type": "response.created",
                "response": { "conversation_id": "conv_live_1" }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({ "type": "response.done" }).to_string().into(),
        ))
        .await
        .unwrap();

        // Part B: OOB sentence rejected with conversation_already_has_active_response must be
        // re-queued and spoken once the active server response finishes.
        ws.send(Message::Text(
            json!({
                "type": "response.created",
                "response": { "conversation_id": "conv_live_1" }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({
                "type": "response.output_audio.delta",
                "delta": base64::engine::general_purpose::STANDARD.encode([0u8; 40]),
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({
                "type": "response.function_call_arguments.done",
                "call_id": "fc_requeue_1",
                "name": DUPLEX_AGENT_TOOL_NAME,
                "arguments": r#"{"prompt":"Check trains."}"#,
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({ "type": "response.done" }).to_string().into(),
        ))
        .await
        .unwrap();

        // First attempt at OOB sentence 1.
        let attempt1 = tokio::time::timeout(Duration::from_secs(5), next_ws_json(&mut ws))
            .await
            .expect("first OOB attempt");
        assert_eq!(attempt1["type"], "response.create");
        assert_eq!(attempt1["response"]["conversation"], "none");
        assert!(attempt1["response"]["instructions"]
            .as_str()
            .unwrap()
            .contains("First streamed sentence."));

        // Server rejects it because an auto-started response was already active, then finishes that response.
        ws.send(Message::Text(
            json!({
                "type": "error",
                "error": {
                    "code": "conversation_already_has_active_response",
                    "message": "Conversation already has an active response in progress"
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({ "type": "response.done" }).to_string().into(),
        ))
        .await
        .unwrap();

        // Rejected OOB sentence MUST be re-sent after response.done (not silently dropped).
        let retry = tokio::time::timeout(Duration::from_secs(5), next_ws_json(&mut ws))
            .await
            .expect("rejected OOB sentence must be retried after response.done");
        assert_eq!(retry["type"], "response.create");
        assert_eq!(retry["response"]["conversation"], "none");
        assert!(retry["response"]["instructions"]
            .as_str()
            .unwrap()
            .contains("First streamed sentence."));
        ws.send(Message::Text(
            json!({
                "type": "response.created",
                "response": { "conversation_id": null }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({ "type": "response.done" }).to_string().into(),
        ))
        .await
        .unwrap();

        // Finish tool call 1 cleanly.
        release_tail_server.notify_one();
        let item = tokio::time::timeout(Duration::from_secs(5), next_ws_json(&mut ws))
            .await
            .expect("tool output item");
        assert_eq!(item["type"], "conversation.item.create");

        // Part C: idle send_tool_result (non-streamed) must mark in-flight busy so a RequestResponse
        // arriving before response.created does not send a colliding second response.create.
        ws.send(Message::Text(
            json!({
                "type": "response.created",
                "response": { "conversation_id": "conv_live_1" }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({
                "type": "response.output_audio.delta",
                "delta": base64::engine::general_purpose::STANDARD.encode([0u8; 40]),
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({
                "type": "response.function_call_arguments.done",
                "call_id": "fc_idle_2",
                "name": DUPLEX_AGENT_TOOL_NAME,
                "arguments": r#"{"prompt":"Quick check."}"#,
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({ "type": "response.done" }).to_string().into(),
        ))
        .await
        .unwrap();
        let item2 = tokio::time::timeout(Duration::from_secs(5), next_ws_json(&mut ws))
            .await
            .expect("idle tool output item");
        assert_eq!(item2["type"], "conversation.item.create");
        let resp2 = tokio::time::timeout(Duration::from_secs(5), next_ws_json(&mut ws))
            .await
            .expect("idle tool response.create");
        assert_eq!(resp2["type"], "response.create");

        // Do NOT send response.created yet — let caller fire RequestResponse right now.
        tool_sent_server.notify_one();
        post_tool_req_sent_server.notified().await;

        let colliding = tokio::time::timeout(Duration::from_millis(150), ws.next()).await;
        assert!(
            colliding.is_err(),
            "RequestResponse must not collide with in-flight idle send_tool_result before response.created: {colliding:?}"
        );

        ws.send(Message::Text(
            json!({
                "type": "response.created",
                "response": { "conversation_id": "conv_live_1" }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({ "type": "response.done" }).to_string().into(),
        ))
        .await
        .unwrap();
        let followup = tokio::time::timeout(Duration::from_secs(5), next_ws_json(&mut ws))
            .await
            .expect("queued RequestResponse must flush after idle tool response finishes");
        assert_eq!(followup["type"], "response.create");
    });

    struct TwoStageInvoker {
        release_tail: Arc<Notify>,
        calls: std::sync::atomic::AtomicUsize,
    }
    impl AgentToolInvoker for TwoStageInvoker {
        fn invoke_agent<'a>(
            &'a self,
            _session_id: &'a str,
            _agent_id: &'a str,
            _prompt: &'a str,
        ) -> BoxFuture<'a, Result<String, DaemonError>> {
            Box::pin(async { Ok("Quick answer.".to_owned()) })
        }
        fn invoke_agent_streaming<'a>(
            &'a self,
            _session_id: &'a str,
            _agent_id: &'a str,
            _prompt: &'a str,
            on_sentence: tokio::sync::mpsc::UnboundedSender<String>,
        ) -> BoxFuture<'a, Result<ToolInvocationOutcome, DaemonError>> {
            let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let release = Arc::clone(&self.release_tail);
            Box::pin(async move {
                if n == 0 {
                    let _ = on_sentence.send("First streamed sentence.".to_owned());
                    release.notified().await;
                    Ok(ToolInvocationOutcome {
                        reply: "First streamed sentence.".to_owned(),
                        streamed_all: true,
                        stored_in_pane: true,
                    })
                } else {
                    // Non-streamed completion to exercise idle send_tool_result.
                    Ok(ToolInvocationOutcome {
                        reply: "Quick answer.".to_owned(),
                        streamed_all: false,
                        stored_in_pane: true,
                    })
                }
            })
        }
    }

    let invoker = Arc::new(TwoStageInvoker {
        release_tail: Arc::clone(&release_tail),
        calls: std::sync::atomic::AtomicUsize::new(0),
    });
    let manager = DuplexSessionManager::with_test_config(static_resolver(), Some(ws_url), 2, 4);
    let mut req = base_request(OWNER_A, "openai", None, invoker);
    req.interrupt_response = false;
    req.stream_handover_speech = true;
    req.tool_description = Some(
        "Ask the focused Chariox agent to check or act on the person's machine, workspace, files, \
         code, commands, tools, apps, messages, calls, calendar, or personal plans. Do not call \
         this for simple questions or general knowledge you can answer yourself."
            .to_owned(),
    );
    let started = manager.start_session(req).await.unwrap();

    active_ready.notified().await;
    // Brief yield so manager loop handles response.created before RequestResponse.
    tokio::time::sleep(Duration::from_millis(30)).await;
    manager
        .request_response(OWNER_A, &started.summary.session_id)
        .await
        .unwrap();
    req_sent.notify_one();

    tool_sent.notified().await;
    manager
        .request_response(OWNER_A, &started.summary.session_id)
        .await
        .unwrap();
    post_tool_req_sent.notify_one();

    tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .unwrap()
        .unwrap();
    manager
        .stop_session(OWNER_A, &started.summary.session_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn row_2521_odd_byte_audio_deltas_stay_sample_aligned_and_reset_on_interruption() {
    let sine_pcm16 = |freq_hz: f32, samples: usize| -> Vec<u8> {
        let mut out = Vec::with_capacity(samples * 2);
        for i in 0..samples {
            let phase = 2.0 * std::f32::consts::PI * freq_hz * (i as f32) / 24_000.0;
            let s = (0.1 * 32_767.0 * phase.sin()).round() as i16;
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    };

    // Reply 1: clean 440 Hz -20 dBFS sine wave (1,600 samples = 3,200 B) split at odd 1,599 + 1,601 B.
    let reply1_expected = sine_pcm16(440.0, 1_600);
    let reply1_part1 = base64::engine::general_purpose::STANDARD.encode(&reply1_expected[..1_599]);
    let reply1_part2 = base64::engine::general_purpose::STANDARD.encode(&reply1_expected[1_599..]);
    // Reply 2: truncated odd-length delta (159 B) interrupted by barge-in.
    let reply2_odd = base64::engine::general_purpose::STANDARD.encode(vec![0x5A_u8; 159]);
    // Reply 3: clean 880 Hz sine wave (800 samples = 1,600 B) after interruption.
    let reply3_expected = sine_pcm16(880.0, 800);
    let reply3_b64 = base64::engine::general_purpose::STANDARD.encode(&reply3_expected);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_url = format!("ws://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _setup = next_ws_json(&mut ws).await;

        for frame in [
            json!({ "type": "response.created" }),
            json!({ "type": "response.output_audio.delta", "delta": reply1_part1 }),
            json!({ "type": "response.output_audio.delta", "delta": reply1_part2 }),
            json!({ "type": "response.done" }),
            json!({ "type": "response.created" }),
            json!({ "type": "response.output_audio.delta", "delta": reply2_odd }),
            json!({ "type": "input_audio_buffer.speech_started" }),
        ] {
            ws.send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();
        }
        let cancel = next_ws_json(&mut ws).await;
        assert_eq!(cancel["type"], "response.cancel");

        for frame in [
            json!({ "type": "response.created" }),
            json!({ "type": "response.output_audio.delta", "delta": reply3_b64 }),
            json!({ "type": "response.done" }),
        ] {
            ws.send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();
        }
        while let Some(frame) = ws.next().await {
            if matches!(frame, Ok(Message::Close(_)) | Err(_)) {
                break;
            }
        }
    });

    let manager = DuplexSessionManager::with_test_config(static_resolver(), Some(ws_url), 2, 4);
    let mut started = manager
        .start_session(base_request(
            OWNER_A,
            "openai",
            None,
            bridge_returning("ok"),
        ))
        .await
        .unwrap();

    let mut reply1_got = Vec::new();
    let mut reply3_got = Vec::new();
    let mut reply_idx = 0usize;
    let mut saw_stop = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        let action = tokio::time::timeout(Duration::from_secs(3), started.actions.recv())
            .await
            .expect("timed out waiting for duplex action")
            .expect("action channel closed early");
        match action {
            DuplexAction::Mark(DuplexMark::ResponseStarted) => {
                reply_idx += 1;
            }
            DuplexAction::PlayAudio { pcm, .. } => {
                assert!(
                    pcm.len().is_multiple_of(2),
                    "Row 2521: every PlayAudio chunk leaving the kernel must be PCM16LE even-byte aligned (reply {reply_idx}, got {} bytes)",
                    pcm.len()
                );
                if reply_idx == 1 {
                    reply1_got.extend_from_slice(&pcm);
                } else if reply_idx == 3 {
                    reply3_got.extend_from_slice(&pcm);
                }
            }
            DuplexAction::StopPlayback => {
                saw_stop = true;
            }
            DuplexAction::Mark(DuplexMark::ResponseFinished) if reply_idx == 3 => {
                break;
            }
            _ => {}
        }
    }

    assert!(saw_stop, "interruption must emit StopPlayback");
    assert_eq!(
        reply1_got, reply1_expected,
        "Row 2521: odd-byte split across AudioDelta must reassemble sample-for-sample without byte-swap"
    );
    assert_eq!(
        reply3_got, reply3_expected,
        "Row 2521: leftover odd byte from an interrupted reply must reset before the next reply"
    );

    manager
        .stop_session(OWNER_A, &started.summary.session_id)
        .await
        .unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn row_2521_manager_numbers_readbacks_so_intervening_inband_reply_never_steals_late_readback()
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_url = format!("ws://{}", listener.local_addr().unwrap());

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _setup = next_ws_json(&mut ws).await;

        // 1) Initial in-band reply starts and triggers ask_chariox_agent while still active.
        for frame in [
            json!({ "type": "response.created", "response": { "conversation_id": "conv_1" } }),
            json!({
                "type": "response.function_call_arguments.done",
                "call_id": "fc_late",
                "name": "ask_chariox_agent",
                "arguments": "{\"prompt\":\"Check status\"}"
            }),
        ] {
            ws.send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();
        }

        // Manager returns function_call_output while response_active == true (defers response.create).
        let tool_item = next_ws_json(&mut ws).await;
        assert_eq!(tool_item["type"], "conversation.item.create");
        assert_eq!(tool_item["item"]["call_id"], "fc_late");

        // 2) Initial reply finishes; manager flushes deferred response.create #1 for readback #1.
        ws.send(Message::Text(
            json!({ "type": "response.done" }).to_string().into(),
        ))
        .await
        .unwrap();
        let first_create = next_ws_json(&mut ws).await;
        assert_eq!(first_create["type"], "response.create");

        // 3) Simulate a colliding in-band reply rejecting response.create #1, then finishing.
        for frame in [
            json!({
                "type": "error",
                "error": {
                    "code": "conversation_already_has_active_response",
                    "message": "Conversation already has an active response"
                }
            }),
            json!({ "type": "response.done" }),
        ] {
            ws.send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();
        }

        // 4) Manager retries response.create #2 with readback_id #1 still preserved.
        let retry_create = next_ws_json(&mut ws).await;
        assert_eq!(retry_create["type"], "response.create");
        let retry_meta = retry_create["response"]["metadata"].clone();
        for frame in [
            json!({
                "type": "response.created",
                "response": { "conversation_id": "conv_1", "metadata": retry_meta }
            }),
            json!({
                "type": "response.output_audio_transcript.done",
                "transcript": "All green."
            }),
            json!({ "type": "response.done" }),
        ] {
            ws.send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();
        }

        // 5) Subsequent unsolicited direct reply starts with no in-flight readback.
        for frame in [
            json!({ "type": "response.created", "response": { "conversation_id": "conv_1" } }),
            json!({
                "type": "response.output_audio_transcript.done",
                "transcript": "Anything else?"
            }),
            json!({ "type": "response.done" }),
        ] {
            ws.send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();
        }

        while let Some(frame) = ws.next().await {
            if matches!(frame, Ok(Message::Close(_)) | Err(_)) {
                break;
            }
        }
    });

    let manager = DuplexSessionManager::with_test_config(static_resolver(), Some(ws_url), 2, 4);
    let mut started = manager
        .start_session(base_request(
            OWNER_A,
            "openai",
            None,
            bridge_returning("All green."),
        ))
        .await
        .unwrap();

    let mut actions = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        let action = tokio::time::timeout(Duration::from_secs(3), started.actions.recv())
            .await
            .expect("timed out waiting for duplex action")
            .expect("action channel closed early");
        let done = matches!(
            &action,
            DuplexAction::Transcript { text, .. } if text == "Anything else?"
        );
        actions.push(action);
        if done {
            break;
        }
    }

    let tool_readback_id = actions
        .iter()
        .find_map(|action| match action {
            DuplexAction::AgentToolCompleted {
                call_id,
                stored_in_pane,
                readback_id,
                ..
            } if call_id == "fc_late" => {
                assert!(*stored_in_pane);
                *readback_id
            }
            _ => None,
        })
        .expect("tool completion must carry a readback_id");
    let readback_mark_pos = actions
        .iter()
        .position(|action| {
            *action
                == mark(DuplexMark::ReadbackResponseStarted {
                    readback_id: tool_readback_id,
                })
        })
        .expect("retried readback response must carry its matching ReadbackResponseStarted mark");
    let readback_text_pos = actions
        .iter()
        .position(
            |action| matches!(action, DuplexAction::Transcript { text, .. } if text == "All green."),
        )
        .expect("readback transcript must arrive");
    assert!(
        readback_mark_pos < readback_text_pos,
        "ReadbackResponseStarted must precede the readback transcript: {actions:?}"
    );
    let direct_mark_pos = actions
        .iter()
        .rposition(|action| *action == mark(DuplexMark::ResponseStarted))
        .expect("later direct reply must emit plain ResponseStarted");
    let direct_text_pos = actions
        .iter()
        .position(
            |action| matches!(action, DuplexAction::Transcript { text, .. } if text == "Anything else?"),
        )
        .expect("direct transcript must arrive");
    assert!(
        direct_mark_pos > readback_text_pos && direct_mark_pos < direct_text_pos,
        "later direct reply must emit plain ResponseStarted before its transcript: {actions:?}"
    );

    manager
        .stop_session(OWNER_A, &started.summary.session_id)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn row_2521_two_queued_pane_readbacks_preserve_both_ids_in_order() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_url = format!("ws://{}", listener.local_addr().unwrap());

    let active_ready = Arc::new(Notify::new());
    let active_ready_srv = Arc::clone(&active_ready);
    let both_queued = Arc::new(Notify::new());
    let both_queued_srv = Arc::clone(&both_queued);

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _setup = next_ws_json(&mut ws).await;

        // Active initial reply blocks both queued pane-stored readbacks.
        ws.send(Message::Text(
            json!({ "type": "response.created", "response": { "conversation_id": "conv_1" } })
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
        active_ready_srv.notify_one();
        both_queued_srv.notified().await;

        // Finish the initial reply so queued readback #101 starts first.
        ws.send(Message::Text(
            json!({ "type": "response.done" }).to_string().into(),
        ))
        .await
        .unwrap();

        let mut seen_creates = Vec::new();
        for transcript_text in ["First pane answer.", "Second pane answer."] {
            let create = loop {
                let frame = tokio::time::timeout(Duration::from_secs(3), next_ws_json(&mut ws))
                    .await
                    .expect("timed out waiting for queued response.create");
                if frame["type"] == "response.create" {
                    break frame;
                }
            };
            let meta = create["response"]["metadata"].clone();
            seen_creates.push(create);
            for frame in [
                json!({
                    "type": "response.created",
                    "response": { "conversation_id": "conv_1", "metadata": meta }
                }),
                json!({
                    "type": "response.output_audio_transcript.done",
                    "transcript": transcript_text
                }),
                json!({ "type": "response.done" }),
            ] {
                ws.send(Message::Text(frame.to_string().into()))
                    .await
                    .unwrap();
            }
        }
        assert_eq!(
            seen_creates.len(),
            2,
            "both queued pane-stored readbacks must produce their own response.create"
        );

        while let Some(frame) = ws.next().await {
            if matches!(frame, Ok(Message::Close(_)) | Err(_)) {
                break;
            }
        }
    });

    let manager = DuplexSessionManager::with_test_config(static_resolver(), Some(ws_url), 2, 4);
    let mut started = manager
        .start_session(base_request(
            OWNER_A,
            "openai",
            None,
            bridge_returning("ok"),
        ))
        .await
        .unwrap();
    let sid = started.summary.session_id.clone();

    active_ready.notified().await;
    loop {
        let action = tokio::time::timeout(Duration::from_secs(3), started.actions.recv())
            .await
            .unwrap()
            .unwrap();
        if action == mark(DuplexMark::ResponseStarted) {
            break;
        }
    }

    manager
        .send_guidance(
            OWNER_A,
            &sid,
            DuplexGuidance::new("Read answer one.")
                .with_speak_now(true)
                .with_readback_id(101),
        )
        .await
        .unwrap();
    manager
        .send_guidance(
            OWNER_A,
            &sid,
            DuplexGuidance::new("Read answer two.")
                .with_speak_now(true)
                .with_readback_id(102),
        )
        .await
        .unwrap();
    both_queued.notify_one();

    let mut actions = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        let action = tokio::time::timeout(Duration::from_secs(3), started.actions.recv())
            .await
            .expect("timed out waiting for second readback")
            .unwrap();
        let done = matches!(
            &action,
            DuplexAction::Transcript { text, .. } if text == "Second pane answer."
        );
        actions.push(action);
        if done {
            break;
        }
    }

    let pos_101 = actions
        .iter()
        .position(|a| *a == mark(DuplexMark::ReadbackResponseStarted { readback_id: 101 }))
        .expect("first queued readback must emit ReadbackResponseStarted { readback_id: 101 }");
    let pos_102 = actions
        .iter()
        .position(|a| *a == mark(DuplexMark::ReadbackResponseStarted { readback_id: 102 }))
        .expect("second queued readback must emit ReadbackResponseStarted { readback_id: 102 }");
    assert!(
        pos_101 < pos_102,
        "queued readbacks must keep FIFO order: {actions:?}"
    );

    manager.stop_session(OWNER_A, &sid).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn row_2521_non_oob_provider_preserves_readback_id_when_guidance_arrives_while_busy() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_url = format!("ws://{}", listener.local_addr().unwrap());

    let active_ready = Arc::new(Notify::new());
    let active_ready_srv = Arc::clone(&active_ready);
    let guidance_queued = Arc::new(Notify::new());
    let guidance_queued_srv = Arc::clone(&guidance_queued);

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _setup = next_ws_json(&mut ws).await;

        // Active Gemini Live turn is underway (no side channel / supports_out_of_band == false).
        ws.send(Message::Text(
            json!({
                "serverContent": {
                    "outputTranscription": { "text": "Checking now." }
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        active_ready_srv.notify_one();
        guidance_queued_srv.notified().await;

        // Readback guidance must wait until the active turn finishes instead of firing into it.
        let premature = tokio::time::timeout(Duration::from_millis(150), ws.next()).await;
        assert!(
            premature.is_err(),
            "non-OOB provider must defer spoken guidance while a reply is active: {premature:?}"
        );

        // Finish the active turn; deferred readback guidance fires now.
        ws.send(Message::Text(
            json!({ "serverContent": { "turnComplete": true } })
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
        let guidance_frame = tokio::time::timeout(Duration::from_secs(3), next_ws_json(&mut ws))
            .await
            .expect("deferred guidance must flush after turnComplete");
        assert!(
            guidance_frame.get("clientContent").is_some(),
            "expected Gemini clientContent guidance frame: {guidance_frame}"
        );

        // Gemini speaks the pane-stored readback.
        for frame in [
            json!({
                "serverContent": {
                    "outputTranscription": { "text": "Bench four lights are green." }
                }
            }),
            json!({ "serverContent": { "turnComplete": true } }),
        ] {
            ws.send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();
        }

        while let Some(frame) = ws.next().await {
            if matches!(frame, Ok(Message::Close(_)) | Err(_)) {
                break;
            }
        }
    });

    let manager = DuplexSessionManager::with_test_config(static_resolver(), Some(ws_url), 2, 4);
    let mut started = manager
        .start_session(base_request(
            OWNER_A,
            "gemini",
            None,
            bridge_returning("ok"),
        ))
        .await
        .unwrap();
    let sid = started.summary.session_id.clone();

    active_ready.notified().await;
    loop {
        let action = tokio::time::timeout(Duration::from_secs(3), started.actions.recv())
            .await
            .unwrap()
            .unwrap();
        if action == mark(DuplexMark::ResponseStarted) {
            break;
        }
    }

    manager
        .send_guidance(
            OWNER_A,
            &sid,
            DuplexGuidance::new("Read bench four answer.")
                .with_speak_now(true)
                .with_readback_id(77),
        )
        .await
        .unwrap();
    guidance_queued.notify_one();

    let mut actions = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        let action = tokio::time::timeout(Duration::from_secs(3), started.actions.recv())
            .await
            .expect("timed out waiting for Gemini readback")
            .unwrap();
        let done = matches!(
            &action,
            DuplexAction::Transcript { text, .. } if text == "Bench four lights are green."
        );
        actions.push(action);
        if done {
            break;
        }
    }

    let rb_pos = actions
        .iter()
        .position(|a| *a == mark(DuplexMark::ReadbackResponseStarted { readback_id: 77 }))
        .expect("Gemini Live readback must emit ReadbackResponseStarted { readback_id: 77 }");
    let text_pos = actions
        .iter()
        .position(|a| {
            matches!(
                a,
                DuplexAction::Transcript { text, .. } if text == "Bench four lights are green."
            )
        })
        .expect("readback transcript must arrive");
    assert!(
        rb_pos < text_pos,
        "ReadbackResponseStarted must precede Gemini readback transcript: {actions:?}"
    );

    manager.stop_session(OWNER_A, &sid).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn row_2521_intervening_direct_reply_does_not_steal_readback_id() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_url = format!("ws://{}", listener.local_addr().unwrap());

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _setup = next_ws_json(&mut ws).await;

        // 1) Voice invokes ask_chariox_agent while idle; manager sends function_call_output + response.create(metadata).
        ws.send(Message::Text(
            json!({
                "type": "response.function_call_arguments.done",
                "call_id": "fc_race",
                "name": "ask_chariox_agent",
                "arguments": "{\"prompt\":\"Check bench lights\"}"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

        let tool_item = next_ws_json(&mut ws).await;
        assert_eq!(tool_item["type"], "conversation.item.create");
        let first_create = next_ws_json(&mut ws).await;
        assert_eq!(first_create["type"], "response.create");
        let first_meta = first_create["response"]["metadata"].clone();
        assert!(
            first_meta["chariox_readback_id"].is_string(),
            "readback response.create must stamp response.metadata.chariox_readback_id: {first_create}"
        );

        // 2) Before processing our response.create, server-VAD starts an intervening direct reply
        //    (NO chariox_readback_id metadata) and rejects our colliding response.create.
        for frame in [
            json!({ "type": "response.created", "response": { "conversation_id": "conv_1" } }),
            json!({
                "type": "error",
                "error": {
                    "code": "conversation_already_has_active_response",
                    "message": "Conversation already has an active response"
                }
            }),
            json!({
                "type": "response.output_audio_transcript.done",
                "transcript": "Sure, one moment."
            }),
            json!({ "type": "response.done" }),
        ] {
            ws.send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();
        }

        // 3) Manager retries response.create with the exact same metadata.chariox_readback_id.
        let retry_create = tokio::time::timeout(Duration::from_secs(3), next_ws_json(&mut ws))
            .await
            .expect("manager must retry colliding readback response.create");
        assert_eq!(retry_create["type"], "response.create");
        assert_eq!(retry_create["response"]["metadata"], first_meta);

        for frame in [
            json!({
                "type": "response.created",
                "response": { "conversation_id": "conv_1", "metadata": first_meta }
            }),
            json!({
                "type": "response.output_audio_transcript.done",
                "transcript": "All bench lights are green."
            }),
            json!({ "type": "response.done" }),
        ] {
            ws.send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();
        }

        while let Some(frame) = ws.next().await {
            if matches!(frame, Ok(Message::Close(_)) | Err(_)) {
                break;
            }
        }
    });

    let manager = DuplexSessionManager::with_test_config(static_resolver(), Some(ws_url), 2, 4);
    let mut started = manager
        .start_session(base_request(
            OWNER_A,
            "openai",
            None,
            bridge_returning("All bench lights are green."),
        ))
        .await
        .unwrap();

    let mut actions = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        let action = tokio::time::timeout(Duration::from_secs(3), started.actions.recv())
            .await
            .expect("timed out waiting for retried readback")
            .unwrap();
        let done = matches!(
            &action,
            DuplexAction::Transcript { text, .. } if text == "All bench lights are green."
        );
        actions.push(action);
        if done {
            break;
        }
    }

    let tool_readback_id = actions
        .iter()
        .find_map(|action| match action {
            DuplexAction::AgentToolCompleted {
                call_id,
                readback_id,
                ..
            } if call_id == "fc_race" => *readback_id,
            _ => None,
        })
        .expect("tool completion must carry readback_id");
    let direct_mark_pos = actions
        .iter()
        .position(|a| *a == mark(DuplexMark::ResponseStarted))
        .expect("intervening direct reply must emit plain ResponseStarted");
    let direct_text_pos = actions
        .iter()
        .position(|a| {
            matches!(
                a,
                DuplexAction::Transcript { text, .. } if text == "Sure, one moment."
            )
        })
        .expect("intervening direct transcript must arrive");
    let readback_mark_pos = actions
        .iter()
        .position(|a| {
            *a == mark(DuplexMark::ReadbackResponseStarted {
                readback_id: tool_readback_id,
            })
        })
        .expect("retried readback must emit ReadbackResponseStarted with its exact id");
    let readback_text_pos = actions
        .iter()
        .position(|a| {
            matches!(
                a,
                DuplexAction::Transcript { text, .. } if text == "All bench lights are green."
            )
        })
        .expect("readback transcript must arrive");
    assert!(
        direct_mark_pos < direct_text_pos
            && direct_text_pos < readback_mark_pos
            && readback_mark_pos < readback_text_pos,
        "intervening direct reply must mirror as ResponseStarted before ReadbackResponseStarted suppresses the actual readback: {actions:?}"
    );

    manager
        .stop_session(OWNER_A, &started.summary.session_id)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
}
