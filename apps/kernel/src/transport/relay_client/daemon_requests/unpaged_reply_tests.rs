//! Answers with no paging option stay answerable above the 1 MiB reply ceiling.

use super::collaborator_gate_tests::relay_user;
use super::*;
use crate::local::{
    CaptureVisibleRegionRequest, LocalDaemonResponse, RoomTerminalOperation, RoomTerminalRequest,
    RoomTerminalResult, ScreenshotRegion, ScreenshotSurface, VisibleRegionCapture,
};
use base64::Engine as _;

/// A Room and the client that asks for it over the relay.
struct Asker {
    router: CommandRouter,
    cache: Arc<CommandResultCache>,
    session_id: String,
    client_key: String,
    kernel_public_key: String,
    _worktree: crate::test_support::TestWorktree,
}

impl Asker {
    fn new(agent_count: u32) -> Self {
        let worktree = crate::test_support::TestWorktree::new("relay_unpaged_reply");
        let app = crate::DaemonApp::bootstrap(crate::DaemonConfig::for_tests()).unwrap();
        let mut session = app
            .sessions_mut()
            .create_session(worktree.session_request())
            .unwrap();
        let session_id = session.id().to_string();
        if agent_count > 0 {
            let agents = (0..agent_count)
                .map(|i| {
                    app.agents_mut()
                        .restore_agent(crate::agent::AgentInstance::new(
                            format!("agent-{i}"),
                            format!("a{i}"),
                            &session_id,
                            Some(format!("orchid-{i:0120}")),
                            "codex",
                            None,
                            None,
                            None,
                            crate::agent::GridPosition::new(i, 0, 1, 1),
                        ))
                })
                .collect();
            session.set_agents(agents);
            app.sessions_mut().restore_session(session);
        }
        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 8);
        let kernel_public_key =
            relay_crypto::public_key_from_private_key_base64(&router.relay_private_key()).unwrap();
        Self {
            router,
            cache: Arc::new(CommandResultCache::default()),
            session_id,
            client_key: relay_crypto::generate_private_key_base64(),
            kernel_public_key,
            _worktree: worktree,
        }
    }

    /// The terminal operation as a client sends it, and the answer as the client reads it.
    async fn terminal(
        &self,
        operation: RoomTerminalOperation,
    ) -> Result<(RoomTerminalResult, usize), RelayError> {
        let request = LocalDaemonRequest::RoomTerminal(RoomTerminalRequest {
            session_id: self.session_id.clone(),
            acting_agent: None,
            host_agent: None,
            operation,
        });
        let (response, size) = self.send(request).await?;
        let LocalDaemonResponse::RoomTerminal { result } = response else {
            panic!("a terminal answer");
        };
        Ok((result, size))
    }

    async fn send(
        &self,
        request: LocalDaemonRequest,
    ) -> Result<(LocalDaemonResponse, usize), RelayError> {
        let body = serde_json::json!({ "request": request }).to_string();
        let encrypted = relay_crypto::encrypt_payload_for_peer(
            &self.client_key,
            &self.kernel_public_key,
            body.as_bytes(),
        )
        .unwrap();
        let outcome = handle_daemon_request(
            &self.router,
            &AtomicU64::new(1),
            Some(relay_user("local")),
            encrypted,
            &self.cache,
            &Default::default(),
            None,
        )
        .await;
        if let Some(error) = outcome.error {
            return Err(error);
        }
        let plaintext = relay_crypto::decrypt_payload_for_private_key(
            &self.client_key,
            &outcome.encrypted_response.expect("an answer or an error"),
        )
        .unwrap()
        .plaintext;
        // Snapshot and output replies carry their bytes in CXT1 framing, as the client opens them.
        let json = crate::transport::terminal_output_wire::open(&plaintext).unwrap();
        Ok((serde_json::from_slice(&json).unwrap(), plaintext.len()))
    }
}

// Neither the initial view nor a later refresh has a cursor for the agent roster.
async fn check_large_room(open: bool) {
    const AGENTS: u32 = 2200;
    let asker = Asker::new(AGENTS);
    let session_id = asker.session_id.clone();
    let request = if open {
        LocalDaemonRequest::AttachSessionView(crate::local::AttachSessionViewRequest {
            session_id,
            client_id: "orchid".into(),
            capability_level: crate::attachment::ClientCapabilityLevel::FullTerminal,
            preferred_agent_id: None,
            latest_prompt_count: None,
        })
    } else {
        LocalDaemonRequest::GetSessionState(crate::local::GetSessionStateRequest { session_id })
    };
    let (answer, size) = asker.send(request).await.unwrap();
    assert!(size > MAX_REPLY_BYTES, "fixture only produced {size} bytes");
    let state = match answer {
        LocalDaemonResponse::SessionViewAttached { state, .. } if open => *state,
        state if !open => state,
        _ => panic!("missing initial Room view"),
    };
    let LocalDaemonResponse::SessionState { session, .. } = state else {
        panic!("missing Room state");
    };
    assert_eq!(session.id(), asker.session_id);
    assert_eq!(session.agents().len(), AGENTS as usize);
}

#[tokio::test]
async fn open_a_room_larger_than_one_relay_page() {
    check_large_room(true).await;
}

#[tokio::test]
async fn refresh_a_room_larger_than_one_relay_page() {
    check_large_room(false).await;
}

// MP-08 / MP-09 / MP-10 / MP-11 (relayproof r4, F1): a 240-column Room terminal with 5,000
// populated scrollback lines answers a Snapshot with more than 1 MiB. The snapshot has no
// cursor or length, and the web client needs it to attach, so it must not be refused as too
// large to send.
#[test]
fn a_wide_terminal_snapshot_above_the_reply_ceiling_is_answered_over_the_relay() {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(64 * 1024 * 1024)
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let asker = Asker::new(0);
                    let (RoomTerminalResult::Opened { terminal }, _) = asker
                        .terminal(RoomTerminalOperation::Open {
                            cols: 240,
                            rows: 24,
                            title: None,
                            command: Some(vec![
                                "sh".into(),
                                "-c".into(),
                                "i=0; while [ $i -lt 6500 ]; do printf '%0239d\\n' $i; \
                                 i=$((i+1)); done; sleep 120"
                                    .into(),
                            ]),
                            stdin: None,
                        })
                        .await
                        .expect("the owner opens the terminal")
                    else {
                        panic!("an opened terminal");
                    };
                    let mut answered = 0;
                    for _ in 0..200 {
                        let snapshot = asker
                            .terminal(RoomTerminalOperation::Snapshot {
                                terminal_id: terminal.terminal_id.clone(),
                            })
                            .await
                            .unwrap_or_else(|error| {
                                panic!(
                                    "the snapshot of a wide terminal was refused: {} ({})",
                                    error.code, error.message
                                )
                            });
                        if let (RoomTerminalResult::Snapshot { snapshot }, len) = snapshot {
                            if snapshot.scrollback_text.len() > 1_100_000 {
                                answered = len;
                                break;
                            }
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    }
                    assert!(
                        answered > 1024 * 1024,
                        "the terminal never filled its scrollback: {answered} bytes"
                    );
                    let _ = asker
                        .terminal(RoomTerminalOperation::Close {
                            terminal_id: terminal.terminal_id,
                        })
                        .await;
                });
        })
        .unwrap()
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

// MP-08 / MP-09 / MP-10 / MP-11 (relayproof r4, F2): the capture producer accepts images of
// several MiB and returns the whole image in one answer; a valid 1 MiB PNG is already over the
// ceiling once encoded as JSON.
#[test]
fn a_captured_image_above_the_reply_ceiling_is_sent() {
    let surface = ScreenshotSurface::KernelBrowser {
        tab_id: "tab-1".into(),
        generation: 2,
    };
    let request = LocalDaemonRequest::CaptureVisibleRegion(CaptureVisibleRegionRequest {
        capture_id: "capture-1".into(),
        surface: surface.clone(),
        region: ScreenshotRegion {
            x: 0,
            y: 0,
            width: 1280,
            height: 800,
            viewport_width: 1280,
            viewport_height: 800,
            frame_width: 1280,
            frame_height: 800,
        },
    });
    let png = vec![0x89u8; 1024 * 1024];
    let answer = serde_json::to_vec(&LocalDaemonResponse::VisibleRegionCaptured {
        capture: VisibleRegionCapture {
            capture_id: "capture-1".into(),
            surface,
            captured_at_ms: 1,
            width: 1280,
            height: 800,
            media_type: "image/png".into(),
            display_name: "capture.png".into(),
            sha256: "0".repeat(64),
            data_base64: base64::engine::general_purpose::STANDARD.encode(png),
        },
    })
    .unwrap();
    assert!(
        answer.len() > 1024 * 1024,
        "a 1 MiB image is over the ceiling as JSON"
    );
    let daemon = crate::config::DaemonConfig::for_tests();
    let client = crate::config::DaemonConfig::for_tests();
    let outcome = seal_reply(
        answer,
        None,
        SealContext {
            request_kind: relay_request_kind(&request),
            command_id: Some("capture-1"),
            received_at_ms: crate::session::unix_epoch_ms(),
            daemon_private_key: &daemon.relay_private_key,
            client_public_key: &client.relay_public_key,
            framed: false,
        },
    );
    assert!(
        outcome.error.is_none() && outcome.encrypted_response.is_some(),
        "the capture was refused: {:?}",
        outcome.error
    );
}

#[test]
fn browser_and_computer_screenshots_above_the_reply_ceiling_are_sent() {
    // The kernel browser's own screenshot command has no offset or size control and its host
    // returns up to 4 MiB of image data, so a valid answer between 1 and 24 MiB must not be refused.
    eprintln!("case a_kernel_browser_screenshot_above_the_reply_ceiling_is_sent");
    {
        let request = LocalDaemonRequest::KernelBrowser(crate::local::KernelBrowserRequest {
            command: crate::local::KernelBrowserCommand::Screenshot {
                tab_id: "tab-1".into(),
                generation: 2,
            },
        });
        let image = vec![0x89u8; 3 * 1024 * 1024];
        let answer = serde_json::to_vec(&serde_json::json!({"KernelBrowser":{"result":{
            "generation": 2,
            "tab_id": "tab-1",
            "document_id": "document",
            "mime_type": "image/png",
            "data_base64": base64::engine::general_purpose::STANDARD.encode(image),
            "width": 2560,
            "height": 1600,
        }}}))
        .unwrap();
        assert!(answer.len() > 1024 * 1024);
        let daemon = crate::config::DaemonConfig::for_tests();
        let client = crate::config::DaemonConfig::for_tests();
        let outcome = seal_reply(
            answer,
            None,
            SealContext {
                request_kind: relay_request_kind(&request),
                command_id: Some("screenshot-1"),
                received_at_ms: crate::session::unix_epoch_ms(),
                daemon_private_key: &daemon.relay_private_key,
                client_public_key: &client.relay_public_key,
                framed: false,
            },
        );
        assert!(
            outcome.error.is_none() && outcome.encrypted_response.is_some(),
            "the screenshot was refused: {:?}",
            outcome.error
        );
    }
    // The owned desktop's screenshot is the same kind of answer as the kernel browser's: one image
    // the caller cannot page, so a valid answer between 1 and 24 MiB must not be refused either.
    eprintln!("case a_kernel_computer_screenshot_above_the_reply_ceiling_is_sent");
    {
        let request = LocalDaemonRequest::KernelBrowser(crate::local::KernelBrowserRequest {
            command: crate::local::KernelBrowserCommand::Computer {
                command: crate::local::KernelComputerCommand::Screenshot {
                    target: crate::local::KernelDesktopTarget {
                        surface_id: "desktop-1".into(),
                        generation: "2".into(),
                    },
                },
            },
        });
        let image = vec![0x89u8; 3 * 1024 * 1024];
        let answer = serde_json::to_vec(&serde_json::json!({"KernelBrowser":{"result":{
            "mime_type": "image/png",
            "data_base64": base64::engine::general_purpose::STANDARD.encode(image),
            "width": 2560,
            "height": 1600,
        }}}))
        .unwrap();
        assert!(answer.len() > 1024 * 1024);
        let daemon = crate::config::DaemonConfig::for_tests();
        let client = crate::config::DaemonConfig::for_tests();
        let outcome = seal_reply(
            answer,
            None,
            SealContext {
                request_kind: relay_request_kind(&request),
                command_id: Some("screenshot-2"),
                received_at_ms: crate::session::unix_epoch_ms(),
                daemon_private_key: &daemon.relay_private_key,
                client_public_key: &client.relay_public_key,
                framed: false,
            },
        );
        assert!(
            outcome.error.is_none() && outcome.encrypted_response.is_some(),
            "the screenshot was refused: {:?}",
            outcome.error
        );
    }
}

#[tokio::test]
async fn outline_for_a_large_room_is_paged_under_the_reply_ceiling() {
    const AGENTS: u32 = 2200;
    let asker = Asker::new(AGENTS);
    let session_id = asker.session_id.clone();
    let all_ids: Vec<String> = (0..AGENTS).map(|i| format!("agent-{i}")).collect();

    // Ask for the entire 2,200-agent Room outline at once over the relay (1 MiB ceiling).
    // The kernel must bound each page cleanly under MAX_REPLY_BYTES and return remaining_agent_ids.
    let mut pending = all_ids.clone();
    let mut received = std::collections::BTreeSet::new();
    let mut pages = 0usize;
    while !pending.is_empty() {
        pages += 1;
        assert!(pages <= 200, "outline paging failed to make progress");
        let (answer, size) = asker
            .send(LocalDaemonRequest::GetSessionHistoryOutline(
                crate::local::GetSessionHistoryOutlineRequest {
                    session_id: session_id.clone(),
                    agent_ids: Some(pending.clone()),
                    latest_prompt_count: Some(2),
                    cursor: None,
                    after_sequence: None,
                    include_prefetched_content: pages == 1,
                },
            ))
            .await
            .expect("paged outline must succeed under 1 MiB relay ceiling");
        assert!(
            size <= MAX_REPLY_BYTES,
            "outline page {pages} exceeded MAX_REPLY_BYTES: {size} bytes"
        );
        let LocalDaemonResponse::SessionHistoryOutline {
            agents,
            remaining_agent_ids,
            ..
        } = answer
        else {
            panic!("expected SessionHistoryOutline");
        };
        assert!(
            !agents.is_empty(),
            "outline page {pages} returned no agents"
        );
        for agent in agents {
            assert!(
                received.insert(agent.agent_id.clone()),
                "duplicate agent {} in paged outline",
                agent.agent_id
            );
        }
        assert!(
            remaining_agent_ids.len() < pending.len(),
            "remaining_agent_ids must strictly shrink each page"
        );
        pending = remaining_agent_ids;
    }
    assert!(
        pages > 1,
        "2,200 agents must be split across multiple outline pages"
    );
    assert_eq!(received.len(), AGENTS as usize);
}

#[tokio::test]
async fn mutations_on_a_large_room_succeed_under_the_reply_ceiling() {
    const AGENTS: u32 = 2200;
    let asker = Asker::new(AGENTS);
    let session_id = asker.session_id.clone();

    // Confirm the fixture Room itself is over 1 MiB as a full SessionState snapshot.
    let (_, full_size) = asker
        .send(LocalDaemonRequest::GetSessionState(
            crate::local::GetSessionStateRequest {
                session_id: session_id.clone(),
            },
        ))
        .await
        .expect("large Room state snapshot");
    assert!(full_size > MAX_REPLY_BYTES, "fixture must exceed 1 MiB");

    let first_agent = format!("agent-{}", 0);
    let second_agent = format!("agent-{}", 1);

    // 1. HideAgent
    let (resp, size) = asker
        .send(LocalDaemonRequest::HideAgent(
            crate::local::HideAgentRequest {
                session_id: session_id.clone(),
                agent_id: first_agent.clone(),
                hidden: true,
            },
        ))
        .await
        .expect("HideAgent on >1 MiB Room must succeed under 1 MiB ceiling");
    assert!(size <= MAX_REPLY_BYTES, "HideAgent reply too large: {size}");
    let LocalDaemonResponse::AgentHidden { session, agent } = resp else {
        panic!("expected AgentHidden");
    };
    assert_eq!(session.id(), session_id);
    assert!(agent.hidden());

    // 2. AliasAgent
    let (resp, size) = asker
        .send(LocalDaemonRequest::AliasAgent(
            crate::local::AliasAgentRequest {
                session_id: session_id.clone(),
                agent_id: second_agent.clone(),
                alias: "renamed-worker".into(),
            },
        ))
        .await
        .expect("AliasAgent on >1 MiB Room must succeed under 1 MiB ceiling");
    assert!(
        size <= MAX_REPLY_BYTES,
        "AliasAgent reply too large: {size}"
    );
    let LocalDaemonResponse::AgentAliased { session, agent } = resp else {
        panic!("expected AgentAliased");
    };
    assert_eq!(session.id(), session_id);
    assert_eq!(agent.alias(), Some("renamed-worker"));

    // 3. UpdateAgentConfig
    let update_config_req: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
        "UpdateAgentConfig": {
            "session_id": session_id,
            "agent_id": second_agent,
            "instructions": "stay focused"
        }
    }))
    .unwrap();
    let (resp, size) = asker
        .send(update_config_req)
        .await
        .expect("UpdateAgentConfig on >1 MiB Room must succeed under 1 MiB ceiling");
    assert!(
        size <= MAX_REPLY_BYTES,
        "UpdateAgentConfig reply too large: {size}"
    );
    assert!(matches!(
        resp,
        LocalDaemonResponse::AgentConfigUpdated { .. }
    ));

    // 4. SetRoomPinned
    let (resp, size) = asker
        .send(LocalDaemonRequest::SetRoomPinned(
            crate::local::SetRoomPinnedRequest {
                session_id: session_id.clone(),
                pinned: true,
            },
        ))
        .await
        .expect("SetRoomPinned on >1 MiB Room must succeed under 1 MiB ceiling");
    assert!(
        size <= MAX_REPLY_BYTES,
        "SetRoomPinned reply too large: {size}"
    );
    let LocalDaemonResponse::RoomPinned { session } = resp else {
        panic!("expected RoomPinned");
    };
    assert_eq!(session.id(), session_id);
    assert!(session.pinned());

    // 5. AliasSession
    let (resp, size) = asker
        .send(LocalDaemonRequest::AliasSession(
            crate::local::AliasSessionRequest {
                session_id: session_id.clone(),
                alias: "large_room_renamed".into(),
            },
        ))
        .await
        .expect("AliasSession on >1 MiB Room must succeed under 1 MiB ceiling");
    assert!(
        size <= MAX_REPLY_BYTES,
        "AliasSession reply too large: {size}"
    );
    let LocalDaemonResponse::SessionAliased { session } = resp else {
        panic!("expected SessionAliased");
    };
    assert_eq!(session.alias(), Some("large_room_renamed"));

    // 6. CreateSessionInvite + RevokeSessionInvite
    let (resp, size) = asker
        .send(LocalDaemonRequest::CreateSessionInvite(
            crate::local::CreateSessionInviteRequest {
                session_id: session_id.clone(),
                expires_in_ms: None,
                max_uses: Some(1),
                collaboration_level: crate::session::CollaborationLevel::Transparent,
            },
        ))
        .await
        .expect("CreateSessionInvite on >1 MiB Room must succeed under 1 MiB ceiling");
    assert!(
        size <= MAX_REPLY_BYTES,
        "CreateSessionInvite reply too large: {size}"
    );
    let LocalDaemonResponse::SessionInviteCreated { invite, session } = resp else {
        panic!("expected SessionInviteCreated");
    };
    assert_eq!(session.id(), session_id);
    let (_, size) = asker
        .send(LocalDaemonRequest::RevokeSessionInvite(
            crate::local::RevokeSessionInviteRequest {
                session_id: session_id.clone(),
                invite_ref: invite.invite.invite_id().to_string(),
            },
        ))
        .await
        .expect("RevokeSessionInvite on >1 MiB Room must succeed under 1 MiB ceiling");
    assert!(
        size <= MAX_REPLY_BYTES,
        "RevokeSessionInvite reply too large: {size}"
    );

    // 7. CreateWorkflow (workflow mutations must carry workflows without the 2,200-agent roster!)
    let (resp, size) = asker
        .send(LocalDaemonRequest::CreateWorkflow(
            crate::local::CreateWorkflowRequest {
                session_id: session_id.clone(),
                alias: Some("large-room-wf".into()),
            },
        ))
        .await
        .expect("CreateWorkflow on >1 MiB Room must succeed under 1 MiB ceiling");
    assert!(
        size <= MAX_REPLY_BYTES,
        "CreateWorkflow reply too large: {size}"
    );
    let LocalDaemonResponse::WorkflowCreated { workflow, session } = resp else {
        panic!("expected WorkflowCreated");
    };
    assert_eq!(session.id(), session_id);
    assert!(
        session
            .workflows()
            .iter()
            .any(|wf| wf.id() == workflow.id()),
        "workflow mutation reply must still carry the Room's workflows"
    );

    // 8. ResolveSession
    let (resp, size) = asker
        .send(LocalDaemonRequest::ResolveSession(
            crate::local::ResolveSessionRequest {
                session_ref: session_id.clone(),
                workspace_id: None,
            },
        ))
        .await
        .expect("ResolveSession on >1 MiB Room must succeed under 1 MiB ceiling");
    assert!(
        size <= MAX_REPLY_BYTES,
        "ResolveSession reply too large: {size}"
    );
    let LocalDaemonResponse::SessionResolved { session } = resp else {
        panic!("expected SessionResolved");
    };
    assert_eq!(session.id(), session_id);

    // 9. EndSession -> RestoreSession -> DeleteSession
    let (resp, size) = asker
        .send(LocalDaemonRequest::EndSession(
            crate::local::EndSessionRequest {
                session_id: session_id.clone(),
            },
        ))
        .await
        .expect("EndSession on >1 MiB Room must succeed under 1 MiB ceiling");
    assert!(
        size <= MAX_REPLY_BYTES,
        "EndSession reply too large: {size}"
    );
    let LocalDaemonResponse::SessionEnded { session } = resp else {
        panic!("expected SessionEnded");
    };
    assert_eq!(session.status(), crate::session::SessionStatus::Ended);

    let (resp, size) = asker
        .send(LocalDaemonRequest::RestoreSession(
            crate::local::RestoreSessionRequest {
                session_id: session_id.clone(),
            },
        ))
        .await
        .expect("RestoreSession on >1 MiB Room must succeed under 1 MiB ceiling");
    assert!(
        size <= MAX_REPLY_BYTES,
        "RestoreSession reply too large: {size}"
    );
    let LocalDaemonResponse::SessionRestored { session } = resp else {
        panic!("expected SessionRestored");
    };
    assert_eq!(session.id(), session_id);

    let (resp, size) = asker
        .send(LocalDaemonRequest::DeleteSession(
            crate::local::DeleteSessionRequest {
                session_ref: session_id.clone(),
                workspace_id: None,
            },
        ))
        .await
        .expect("DeleteSession on >1 MiB Room must succeed under 1 MiB ceiling");
    assert!(
        size <= MAX_REPLY_BYTES,
        "DeleteSession reply too large: {size}"
    );
    let LocalDaemonResponse::SessionDeleted { session } = resp else {
        panic!("expected SessionDeleted");
    };
    assert_eq!(session.id(), session_id);
}

#[test]
fn large_direct_browser_client_response_uses_event_lane() {
    let small = chariox_relay::protocol::RelayEnvelope::ClientResponse {
        request_id: "r-small".into(),
        encrypted_response: Some(EncryptedRelayPayload {
            sender_public_key: "pk".into(),
            nonce: "n".into(),
            ciphertext: "a".repeat(1024),
        }),
        error: None,
    };
    let large = chariox_relay::protocol::RelayEnvelope::ClientResponse {
        request_id: "r-large".into(),
        encrypted_response: Some(EncryptedRelayPayload {
            sender_public_key: "pk".into(),
            nonce: "n".into(),
            ciphertext: "a".repeat(128 * 1024),
        }),
        error: None,
    };
    assert!(!super::super::relay_envelope_uses_event_lane(&small));
    assert!(super::super::relay_envelope_uses_event_lane(&large));
}
