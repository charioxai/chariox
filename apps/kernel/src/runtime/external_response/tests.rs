use super::*;
use crate::config::{
    UserCredentialConfig, UserCredentialInjectionConfig, UserCredentialSourceConfig,
};
use crate::local::{KernelConnectionClass, LocalDaemonRequest};

// Shaped like a vendor key, so the redactor cuts it out of any message it rides on.
const CANARY: &str = "sk-ant-api03-generated-test-only-secret";

#[test]
fn lane_refusals_have_safe_actionable_codes_through_external_projection() {
    use crate::transport::kernel_protocol::map_kernel_error;
    let cases = [
        (
            DaemonError::AgentNotInSession {
                session_id: CANARY.into(),
                agent_id: CANARY.into(),
            },
            "agent_not_in_session",
            "ListAgents",
        ),
        (
            DaemonError::AgentNotFound {
                agent_id: CANARY.into(),
            },
            "agent_not_found",
            "ListAgents",
        ),
        (
            DaemonError::AttachmentNotFound {
                attachment_id: CANARY.into(),
            },
            "attachment_not_found",
            "AttachToSession",
        ),
        (
            DaemonError::AttachmentNotInSession {
                session_id: CANARY.into(),
                attachment_id: CANARY.into(),
            },
            "attachment_not_in_session",
            "AttachToSession",
        ),
        (
            DaemonError::NoActivePrompt {
                session_id: CANARY.into(),
            },
            "no_active_prompt",
            "GetSessionState",
        ),
    ];
    for (error, code, action) in cases {
        let projected = protect_error(error);
        let mapped = map_kernel_error(&projected);
        assert_eq!(mapped.code, code);
        assert!(!mapped.retryable);
        assert!(mapped.message.contains(action), "{}", mapped.message);
        assert!(!mapped.message.contains(CANARY));
    }
}

#[test]
fn a_locked_receiving_vault_keeps_its_code_and_remediation_for_a_granted_agent() {
    use crate::transport::kernel_protocol::map_kernel_error;
    let protected = protect_error(crate::managed_context::target_vault::secret_import_refused());
    let mapped = map_kernel_error(&protected);
    assert_eq!(mapped.code, "target_vault_locked");
    assert!(mapped.retryable);
    assert!(
        mapped.message.contains("Vault is locked") && mapped.message.contains("repeat"),
        "{}",
        mapped.message
    );
}

// MP-08 / MP-10 / MP-11: notification metadata remains usable through both
// the typed executor and cached wire boundary for grants and sudo callers.
#[test]
fn external_response_preserves_workflow_notification_metadata() {
    let source = serde_json::json!({
        "kind":"workflow_exit", "source_id":"source", "owner_user_id":"local", "kernel_id":"home",
        "session_id":"source-room", "workflow_id":"source-workflow",
        "exit_node_id":"node-1", "enabled":true, "available":true
    });
    let subscription = serde_json::json!({
        "subscription_id":"subscription", "source_id":"source", "owner_user_id":"local",
        "target_kernel_id":"home", "session_id":"target-room", "workflow_id":"target-workflow",
        "publication_id":"publication", "endpoint_id":"endpoint", "queue_id":"queue",
        "source_available":true, "source_kernel_id":"home"
    });
    for value in [
        serde_json::json!({"WorkflowNotificationSourceRegistered":{"source":source}}),
        serde_json::json!({"WorkflowNotificationAttached":{"subscription":subscription}}),
        serde_json::json!({"WorkflowNotificationDetached":{"subscription_id":"subscription"}}),
        serde_json::json!({"WorkflowNotifications":{
            "sources":[], "subscriptions":[subscription], "listeners":[subscription],
            "diagnostics":[{"source_id":"source", "occurrence_id":"occurrence", "code":"expired"}]
        }}),
    ] {
        let response: LocalDaemonResponse = serde_json::from_value(value).unwrap();
        let expected = serde_json::to_value(&response).unwrap();
        for class in [
            KernelConnectionClass::ExternalAgent,
            KernelConnectionClass::KernelAgent,
        ] {
            let projected = finish_response(&command(class), Ok(response.clone())).unwrap();
            assert_eq!(serde_json::to_value(projected).unwrap(), expected);
        }
        let mut cached = expected.clone();
        project_response_value(&mut cached).unwrap();
        assert_eq!(cached, expected);
    }
}

// MP-08 / MP-11: exercise executor projection BEFORE transport mapping for
// both external grants and the sudo MCP caller, including nested cleanup.
#[test]
fn external_response_preserves_executor_error_codes_and_retryability() {
    use crate::transport::kernel_protocol::map_kernel_error;
    for class in [
        KernelConnectionClass::ExternalAgent,
        KernelConnectionClass::KernelAgent,
    ] {
        let caller = command(class);
        let errors = vec![
            DaemonError::SessionNotFound {
                session_id: CANARY.into(),
            },
            DaemonError::AttachmentNotFound {
                attachment_id: CANARY.into(),
            },
            DaemonError::AttachmentNotInSession {
                session_id: CANARY.into(),
                attachment_id: CANARY.into(),
            },
            DaemonError::NoActiveProviderRun {
                session_id: CANARY.into(),
            },
            DaemonError::ProviderRunNotFound {
                provider_run_id: CANARY.into(),
            },
            DaemonError::WorkspaceClaimConflict {
                workspace_id: CANARY.into(),
                worktree_id: CANARY.into(),
                existing_session_id: CANARY.into(),
                existing_operation: Box::new(CANARY.into()),
                existing_workflow_run_id: Some(Box::new(CANARY.into())),
                requested_session_id: CANARY.into(),
                requested_operation: Box::new(CANARY.into()),
            },
            DaemonError::ProviderAdapterNotFound {
                adapter_key: CANARY.into(),
            },
            DaemonError::ProviderProtocol {
                provider_run_id: CANARY.into(),
                operation: CANARY,
                message: CANARY.into(),
            },
            DaemonError::LocalTransport {
                operation: "credential_vault_locked",
                message: CANARY.into(),
            },
            DaemonError::LocalTransport {
                operation: CANARY,
                message: CANARY.into(),
            },
            DaemonError::RelayTransport {
                operation: CANARY,
                code: CANARY.into(),
                message: CANARY.into(),
                retryable: false,
            },
            DaemonError::RelayTransport {
                operation: CANARY,
                code: CANARY.into(),
                message: CANARY.into(),
                retryable: true,
            },
            DaemonError::RelayPeerCleanupAbsent {
                worker_kernel_id: CANARY.into(),
                resource_id: CANARY.into(),
                code: CANARY,
            },
            DaemonError::PtySpawn {
                provider_run_id: CANARY.into(),
                message: CANARY.into(),
            },
            DaemonError::PtyCleanup {
                provider_run_id: CANARY.into(),
                message: CANARY.into(),
            },
            DaemonError::PtyWrite {
                provider_run_id: CANARY.into(),
                message: CANARY.into(),
            },
            DaemonError::PtyResize {
                provider_run_id: CANARY.into(),
                cols: 80,
                rows: 24,
                message: CANARY.into(),
            },
            DaemonError::AgentNotFound {
                agent_id: CANARY.into(),
            },
            DaemonError::AgentWorkerCleanup {
                agent_id: CANARY.into(),
                source: Box::new(DaemonError::SessionNotFound {
                    session_id: CANARY.into(),
                }),
            },
        ];
        for error in errors {
            let original = map_kernel_error(&error);
            let protected = finish_response(&caller, Err(error)).unwrap_err();
            let projected = map_kernel_error(&protected);
            assert_eq!(
                (projected.code, projected.retryable),
                (original.code, original.retryable)
            );
            assert!(!protected.to_string().contains(CANARY));
            assert!(!format!("{protected:?}").contains(CANARY));
        }
    }
}

fn credential() -> UserCredentialConfig {
    UserCredentialConfig {
        id: format!("response-canary-{:016x}", rand::random::<u64>()),
        description: None,
        source: UserCredentialSourceConfig::Env {
            name: "UNUSED_TEST_ONLY".into(),
        },
        allowed_hosts: vec!["example.com".into()],
        allowed_uses: vec![crate::config::UserCredentialUse::Http],
        injection: UserCredentialInjectionConfig::Header {
            name: "Authorization".into(),
            value: CANARY.into(),
        },
        metadata: None,
    }
}

fn command(class: KernelConnectionClass) -> KernelCommand {
    let request = LocalDaemonRequest::ListSessions(crate::local::ListSessionsRequest);
    let mut command = KernelCommand::from_local_request("response-test", None, None, &request);
    command.caller.connection_class = Some(class);
    command.caller.caller_id = match class {
        KernelConnectionClass::KernelAgent => "sudo:test",
        _ => "grant:test",
    }
    .into();
    command
}

fn secret_responses() -> Vec<LocalDaemonResponse> {
    let credential = credential();
    let path = std::path::PathBuf::from("test-only.yaml");
    let mut mcp = crate::mcp::CharioxMcpServerConfig::stdio("response-secret", "true", vec![]);
    if let crate::mcp::CharioxMcpTransportConfig::Stdio { env, .. } = &mut mcp.transport {
        env.insert("API_KEY".into(), CANARY.into());
    }
    let mut agent = crate::agent::AgentInstance::new(
        "reply-agent",
        "a1",
        "reply-session",
        None,
        "codex",
        None,
        None,
        None,
        crate::agent::GridPosition::new(0, 0, 1, 1),
    );
    agent.set_remote_execution(Some(crate::agent::RemoteAgentBinding {
        worker_kernel_id: "worker".into(),
        worker_machine_id: "machine".into(),
        execution_lease_id: "lease".into(),
        leased_agent_id: "leased".into(),
        active_worker_provider_run_id: None,
        relay_url: None,
        relay_token: Some(CANARY.into()),
        relay_peer_protocol_version: None,
        worker_worktree_id: None,
    }));
    let mut http = crate::mcp::CharioxMcpServerConfig::streamable_http(
        "response-header",
        "https://example.com/mcp",
    );
    if let crate::mcp::CharioxMcpTransportConfig::StreamableHttp { http_headers, .. } =
        &mut http.transport
    {
        http_headers.insert("Authorization".into(), CANARY.into());
    }
    vec![
        LocalDaemonResponse::AgentSpawned {
            agent,
            event_subscription_error: None,
            deadline_ms: None,
            branch: None,
        },
        LocalDaemonResponse::McpServer { mcp: http },
        LocalDaemonResponse::CredentialRegistered {
            credential: credential.clone(),
            path: path.clone(),
        },
        LocalDaemonResponse::CredentialUpserted {
            credential: credential.clone(),
            path: path.clone(),
        },
        LocalDaemonResponse::CredentialRemoved {
            credential: credential.clone(),
            path: path.clone(),
        },
        LocalDaemonResponse::Credential {
            credential: credential.clone(),
        },
        LocalDaemonResponse::CredentialsListed {
            credentials: vec![credential],
        },
        LocalDaemonResponse::McpServerInstalled {
            mcp: mcp.clone(),
            path: path.clone(),
        },
        LocalDaemonResponse::McpServerUpdated {
            mcp: mcp.clone(),
            path,
        },
        LocalDaemonResponse::McpServer { mcp: mcp.clone() },
        LocalDaemonResponse::McpServersListed { mcps: vec![mcp] },
        LocalDaemonResponse::ProviderLoginStarted {
            login: crate::provider::ProviderLoginStart {
                provider: "codex".into(),
                account_profile: "test".into(),
                login_kind: "device_code".into(),
                login_id: None,
                auth_url: Some(CANARY.into()),
                verification_url: None,
                user_code: Some(CANARY.into()),
            },
        },
    ]
}

// Generate the complete request-name inventory from the actual enum. Exercise
// the final router boundary for every command kind, independently of which
// executor produced a response. This is not a claim to execute all operations.
#[test]
fn external_response_all_request_variants_protect_secret_replies() {
    let source = include_str!("../../local/api/types/request.rs");
    let names: Vec<_> = source
        .lines()
        .filter_map(|line| {
            let declaration = line.strip_prefix("    ")?;
            let name = declaration.split(['(', '{', ',']).next()?.trim();
            (name.chars().next()?.is_ascii_uppercase()
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
            .then_some(name)
        })
        .collect();
    assert!(names.len() > 300);
    for class in [
        KernelConnectionClass::ExternalAgent,
        KernelConnectionClass::KernelAgent,
    ] {
        for name in &names {
            let mut command = command(class);
            command.command_type = (*name).into();
            for response in secret_responses() {
                if let Ok(projected) = finish_response(&command, Ok(response)) {
                    assert!(
                        !serde_json::to_string(&projected).unwrap().contains(CANARY),
                        "secret response escaped for {name}"
                    );
                }
            }
            let failure = DaemonError::LocalTransport {
                operation: "test-secret-parse",
                message: CANARY.into(),
            };
            let error = finish_response(&command, Err(failure)).unwrap_err();
            assert!(
                !error.to_string().contains(CANARY),
                "secret error escaped for {name}"
            );
        }
    }
}

// MP-08 / MP-11: #888's portability preflight acknowledgement is empty and
// carries no credential, so it is public on typed and raw reply paths.
#[test]
fn external_response_provider_portability_acknowledgement_is_public() {
    for class in [
        KernelConnectionClass::ExternalAgent,
        KernelConnectionClass::KernelAgent,
    ] {
        let projected = finish_response(
            &command(class),
            Ok(LocalDaemonResponse::ProviderAccountPortabilityPreflightPassed {}),
        )
        .unwrap();
        assert!(matches!(
            projected,
            LocalDaemonResponse::ProviderAccountPortabilityPreflightPassed {}
        ));
    }
    let mut raw = serde_json::json!({"ProviderAccountPortabilityPreflightPassed": {}});
    project_response_value(&mut raw).unwrap();
    assert_eq!(
        raw,
        serde_json::json!({"ProviderAccountPortabilityPreflightPassed": {}})
    );
}

#[test]
fn external_response_terminal_retains_owner_replies() {
    for response in secret_responses() {
        let projected =
            finish_response(&command(KernelConnectionClass::Terminal), Ok(response)).unwrap();
        assert!(serde_json::to_string(&projected).unwrap().contains(CANARY));
    }
}

#[test]
fn external_response_preserves_notification_metadata_and_sudo_extension() {
    let source = serde_json::json!({
        "kind":"workflow_exit", "source_id":"source", "owner_user_id":"owner", "kernel_id":"home",
        "session_id":"room", "workflow_id":"workflow", "exit_node_id":"node-1",
        "enabled":true, "available":true, "name":"review"
    });
    let subscription = serde_json::json!({
        "subscription_id":"subscription", "source_id":"source", "owner_user_id":"owner",
        "target_kernel_id":"worker", "target_kind":"workflow_endpoint", "session_id":"room",
        "workflow_id":"workflow", "publication_id":"publication", "endpoint_id":"endpoint",
        "queue_id":"queue", "source_available":true,
        "source_kernel_id":"home"
    });
    let turn = serde_json::json!({
        "entry_id":"sudo:window", "session_id":"room", "agent_id":"agent",
        "owner_user_id":"owner", "terminal_id":"terminal", "prompt_id":"prompt",
        "provider_run_id":"run", "task_id":"task", "duration_minutes":60,
        "expires_at_ms":3600000, "revision":2, "warning_sent":false
    });
    let replies = [
        serde_json::json!({"WorkflowNotificationSourceRegistered":{"source":source}}),
        serde_json::json!({"WorkflowNotificationAttached":{"subscription":subscription}}),
        serde_json::json!({"WorkflowNotificationDetached":{"subscription_id":"subscription"}}),
        serde_json::json!({"WorkflowNotifications":{"sources":[],"subscriptions":[],"listeners":[],"diagnostics":[]}}),
        serde_json::json!({"KernelSudoExtended":{"turn":turn}}),
    ];
    for reply in replies {
        let response: LocalDaemonResponse = serde_json::from_value(reply).unwrap();
        let expected = serde_json::to_value(&response).unwrap();
        for class in [
            KernelConnectionClass::ExternalAgent,
            KernelConnectionClass::KernelAgent,
        ] {
            let projected = finish_response(&command(class), Ok(response.clone())).unwrap();
            assert_eq!(serde_json::to_value(projected).unwrap(), expected);
        }
        let mut raw = expected.clone();
        project_response_value(&mut raw).unwrap();
        assert_eq!(raw, expected);
    }
}

// A grant holder that picks a taken session alias learns which session holds it.
#[test]
fn external_response_tells_a_grant_holder_which_session_holds_an_alias() {
    let caller = command(KernelConnectionClass::ExternalAgent);
    let told = finish_response(
        &caller,
        Err(DaemonError::SessionAliasConflict {
            workspace_id: "w1".into(),
            alias: "main".into(),
            session_id: "s-7".into(),
        }),
    )
    .unwrap_err();
    assert!(told.to_string().contains("`s-7`"), "{told}");
    assert_eq!(
        crate::transport::kernel_protocol::map_kernel_error(&told).code,
        "session_alias_conflict"
    );
}

#[test]
fn external_response_tells_a_grant_holder_what_is_wrong_with_its_terminal() {
    let caller = command(KernelConnectionClass::ExternalAgent);
    let said = "this Room has no terminal `t-1`";
    // The terminal service's refusal, here or on a worker (which answers through the relay).
    for error in [
        crate::room_terminal::refused_for_test(said),
        DaemonError::RelayTransport {
            operation: "relay request",
            code: crate::room_terminal::REFUSED_CODE.into(),
            message: said.into(),
            retryable: false,
        },
    ] {
        let told = finish_response(&caller, Err(error)).unwrap_err();
        assert!(told.to_string().contains(said), "{told}");
        assert_eq!(
            crate::transport::kernel_protocol::map_kernel_error(&told).code,
            crate::room_terminal::REFUSED_CODE
        );
    }
    // The machine that relays a worker's refusal passes it on with its code and words.
    let relayed =
        crate::transport::kernel_protocol::map_kernel_error(&DaemonError::RelayTransport {
            operation: "relay request",
            code: crate::room_terminal::REFUSED_CODE.into(),
            message: said.into(),
            retryable: false,
        });
    assert_eq!(
        (relayed.code.as_str(), relayed.message.as_str()),
        (crate::room_terminal::REFUSED_CODE, said)
    );
    // Any other failure keeps its words; only secret-shaped text is cut out.
    for other in [
        DaemonError::LocalTransport {
            operation: "list sessions",
            message: format!("{said} {CANARY}"),
        },
        DaemonError::RelayTransport {
            operation: "relay request",
            code: "transport_error".into(),
            message: format!("{said} {CANARY}"),
            retryable: false,
        },
    ] {
        let told = finish_response(&caller, Err(other))
            .unwrap_err()
            .to_string();
        assert!(told.contains(said), "{told}");
        assert!(!told.contains(CANARY), "{told}");
    }
}

// A real external caller reads the reason the kernel gave, so it and its owner can act on it;
// only secret-shaped text is cut out, and the code and retry flag are the shared mapper's.
#[test]
fn a_refusal_reaches_an_external_caller_with_its_reason_and_without_secrets() {
    let caller = command(KernelConnectionClass::ExternalAgent);
    let told = finish_response(
        &caller,
        Err(DaemonError::LocalTransport {
            operation: "session.create",
            message: format!(
                "default project `p1` is archived; restore it before creating a session ({CANARY})"
            ),
        }),
    )
    .unwrap_err();
    let told = told.to_string();
    assert!(
        told.contains("default project `p1` is archived; restore it before creating a session"),
        "{told}"
    );
    assert!(!told.contains(CANARY), "{told}");
}

#[test]
fn external_response_retains_only_exact_public_authority_errors() {
    let caller = command(KernelConnectionClass::ExternalAgent);
    let reasons = crate::runtime::kernel_access::Refusal::ALL.map(|reason| reason.message());
    for message in [
        "grant revoked or expired",
        "sudo request refused",
        "sudo request expired; answer the popup in a Chariox terminal",
    ]
    .into_iter()
    .chain(reasons)
    {
        let error = finish_response(&caller, Err(crate::runtime::kernel_access::error(message)))
            .unwrap_err();
        assert!(error.to_string().contains(message));
        let tainted = finish_response(
            &caller,
            Err(crate::runtime::kernel_access::error(format!(
                "{message}: {CANARY}"
            ))),
        )
        .unwrap_err();
        assert!(!tainted.to_string().contains(CANARY));
    }
}

#[test]
fn external_response_redacts_nested_remote_bindings_without_scanning_history() {
    let mut value = serde_json::json!({"sessions":[{"agents":[{"remote_execution":{
        "worker_kernel_id":"worker", "relay_token":CANARY
    }}]}],"nested_credential":{"injection":{"kind":"header","name":"Authorization","value":CANARY}},
    "interaction":{"provider_login":{"login":{"auth_url":CANARY},"terminal_output_base64":CANARY},
        "message":CANARY,"title":CANARY,"choices":[{"label":CANARY}]},"history_text":CANARY});
    // MP-11: exercise the common structured-secret projection used at delivery.
    redact_secret_values(&mut value);
    assert!(value["sessions"][0]["agents"][0]["remote_execution"]
        .get("relay_token")
        .is_none());
    assert_eq!(value["history_text"], CANARY);
    assert!(value["interaction"].get("provider_login").is_none());
    assert!(!value["interaction"].to_string().contains(CANARY));
    assert_eq!(
        value["nested_credential"]["injection"]["value"],
        "[REDACTED]"
    );
}

#[tokio::test]
async fn external_response_register_and_remove_existing_literal_credentials() {
    use std::sync::Arc;
    use tokio::sync::Mutex;
    let worktree = crate::test_support::TestWorktree::new("response-credential");
    let mut app =
        crate::test_support::bootstrap_authenticated_app(crate::config::DaemonConfig::for_tests())
            .unwrap();
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app)),
        32,
    );
    let grant = router
        .runtime_state()
        .insert_access_grant_for_test(session.id());
    let credential = credential();
    let registry = crate::credential::CharioxCredentialRegistry::user().unwrap();
    let (_, path) = registry.upsert(credential.clone()).unwrap();
    for request in [
        LocalDaemonRequest::RegisterCredential(crate::local::RegisterCredentialRequest {
            source_path: path.clone(),
        }),
        LocalDaemonRequest::RemoveCredential(crate::local::RemoveCredentialRequest {
            id: credential.id.clone(),
        }),
    ] {
        let mut caller = command(KernelConnectionClass::ExternalAgent);
        caller.caller.caller_id = grant.clone();
        let response = router.dispatch(caller, request).await.unwrap();
        // Both mutations succeed and retain their public acknowledgement.
        assert!(!serde_json::to_string(&response).unwrap().contains(CANARY));
    }
    assert!(!path.exists());
}

#[test]
fn own_machine_enrollment_reaches_agents_unchanged() {
    let response = LocalDaemonResponse::OwnMachineEnrollment {
        enrollment: crate::local::OwnMachineEnrollmentCommand {
            command: " (curl -fsSL https://downloads.example/install.sh)".into(),
            expires_at: "2026-11-03T13:10:00Z".into(),
        },
    };
    let expected = serde_json::to_value(&response).unwrap();
    for class in [
        KernelConnectionClass::ExternalAgent,
        KernelConnectionClass::KernelAgent,
    ] {
        let projected = finish_response(&command(class), Ok(response.clone())).unwrap();
        assert_eq!(serde_json::to_value(projected).unwrap(), expected);
    }
    let mut cached = expected.clone();
    project_response_value(&mut cached).unwrap();
    assert_eq!(cached, expected);
}

// MP-08 / MP-11: a missing session says so, and a secret-shaped reference is cut out of the words.
#[test]
fn mp11_missing_session_reason_is_public_without_secret_shaped_reference() {
    for class in [
        KernelConnectionClass::ExternalAgent,
        KernelConnectionClass::KernelAgent,
    ] {
        let caller = command(class);
        let error = finish_response(
            &caller,
            Err(DaemonError::SessionNotFound {
                session_id: CANARY.into(),
            }),
        )
        .unwrap_err();
        let mapped = crate::transport::kernel_protocol::map_kernel_error(&error);
        assert_eq!(mapped.code, "session_not_found");
        assert!(
            mapped.message.contains("was not found"),
            "{}",
            mapped.message
        );
        assert!(!mapped.message.contains(CANARY));
    }
}

// A device reply is the machine's Wi-Fi, Bluetooth and mobile state and holds no credential:
// a grant holder admitted to ask also gets the answer, on the typed and the cached path.
#[test]
fn device_replies_reach_grant_holders_unchanged() {
    use crate::local::{DeviceResult, WifiNetwork, WifiSecurity, WifiState};
    let response = LocalDaemonResponse::Device {
        result: DeviceResult::Wifi {
            wifi: WifiState {
                enabled: true,
                radio_available: true,
                networks: vec![WifiNetwork {
                    ssid: "Home".into(),
                    strength: 80,
                    security: WifiSecurity::Password,
                    connected: true,
                    saved: true,
                }],
            },
        },
    };
    let expected = serde_json::to_value(&response).unwrap();
    for class in [
        KernelConnectionClass::ExternalAgent,
        KernelConnectionClass::KernelAgent,
    ] {
        let projected = finish_response(&command(class), Ok(response.clone())).unwrap();
        assert_eq!(serde_json::to_value(projected).unwrap(), expected);
    }
    let mut cached = expected.clone();
    project_response_value(&mut cached).unwrap();
    assert_eq!(cached, expected);
}

// MP-08 / MP-09 / MP-10 / MP-11: both outside agent paths receive idle success.
#[test]
fn nothing_to_stop_is_public_through_typed_and_cached_projection() {
    let response = LocalDaemonResponse::NothingToStop {
        session_id: "room".into(),
        agent_id: "agent".into(),
    };
    let expected = serde_json::to_value(&response).unwrap();
    for class in [
        KernelConnectionClass::ExternalAgent,
        KernelConnectionClass::KernelAgent,
    ] {
        let projected = finish_response(&command(class), Ok(response.clone())).unwrap();
        assert_eq!(serde_json::to_value(projected).unwrap(), expected);
    }
    let mut cached = expected.clone();
    project_response_value(&mut cached).unwrap();
    assert_eq!(cached, expected);
}

// Row 623: owner agents can list Vault entry metadata locally and across the relay
// without ever seeing literal header secrets, internal vault_key, or provider_run_id.
#[test]
fn row_623_credentials_listed_redacts_secrets_and_internal_metadata_across_all_agent_paths() {
    let mut header_entry = credential();
    header_entry.description = Some("Example API".into());
    header_entry.allowed_uses.clear();
    header_entry.metadata = Some(crate::config::UserCredentialMetadataConfig {
        use_binding: Some(crate::config::VaultUseBinding {
            target: crate::config::VaultUseTarget::Site {
                origin: "https://api.example.com".into(),
            },
            extra_targets: Vec::new(),
            value_kind: crate::config::VaultValueKind::Secret,
        }),
        payment_card: Some(crate::config::PaymentCardSummary {
            last4: "4242".into(),
            expiry_month: 12,
            expiry_year: 2030,
            name: Some("Ada Lovelace".into()),
            brand: Some("Visa".into()),
        }),
        created_by_kind: Some("owner".into()),
        created_by_id: Some("local".into()),
        session_id: None,
        provider: None,
        provider_run_id: Some("internal-provider-run-secret".into()),
        vault_key: Some("internal-vault-key-secret".into()),
        copied_from: None,
        created_at_ms: Some(1_700_000_000_000),
        updated_at_ms: Some(1_700_000_000_000),
    });
    let response = LocalDaemonResponse::CredentialsListed {
        credentials: vec![header_entry],
    };
    let assert_redacted = |value: &serde_json::Value| {
        let serialized = serde_json::to_string(value).unwrap();
        assert!(!serialized.contains(CANARY), "secret leaked: {serialized}");
        assert!(
            !serialized.contains("internal-vault-key-secret"),
            "vault_key leaked: {serialized}"
        );
        assert!(
            !serialized.contains("internal-provider-run-secret"),
            "provider_run_id leaked: {serialized}"
        );
        let entry = &value["CredentialsListed"]["credentials"][0];
        assert_eq!(entry["description"], "Example API");
        assert_eq!(entry["allowed_hosts"][0], "example.com");
        assert_eq!(entry["injection"]["kind"], "header");
        assert_eq!(entry["injection"]["name"], "Authorization");
        assert_eq!(entry["injection"]["value"], "[REDACTED]");
        assert_eq!(entry["metadata"]["payment_card"]["last4"], "4242");
        assert!(entry["metadata"].get("vault_key").is_none());
        assert!(entry["metadata"].get("provider_run_id").is_none());
    };

    let mut reach_caller = command(KernelConnectionClass::KernelAgent);
    reach_caller.caller.caller_id = "reach:agent-1".into();
    for caller in [
        command(KernelConnectionClass::ExternalAgent),
        command(KernelConnectionClass::KernelAgent),
        reach_caller.clone(),
    ] {
        let projected = finish_response(&caller, Ok(response.clone())).unwrap();
        assert_redacted(&serde_json::to_value(projected).unwrap());
    }

    let mut on_behalf_of_wire = serde_json::to_value(&response).unwrap();
    redact_on_behalf_of_credential_response(&mut on_behalf_of_wire);
    assert_redacted(&on_behalf_of_wire);

    // Ensure reach: callers only redact credential responses and keep non-credential owner responses.
    let login = LocalDaemonResponse::ProviderLoginStarted {
        login: crate::provider::ProviderLoginStart {
            provider: "codex".into(),
            account_profile: "default".into(),
            login_kind: "device_code".into(),
            login_id: Some("login-1".into()),
            auth_url: Some("https://example.invalid/device".into()),
            verification_url: None,
            user_code: Some("ABCD-1234".into()),
        },
    };
    let reach_login = finish_response(&reach_caller, Ok(login.clone())).unwrap();
    assert_eq!(
        serde_json::to_value(reach_login).unwrap(),
        serde_json::to_value(login).unwrap()
    );
}

// Row 2273: owner agents receive KernelBrowser replies (both typed and cached wire paths)
// while credential redaction still applies and Notes/OwnerVault stay withheld.
#[test]
fn row_2273_kernel_browser_replies_reach_owner_agents_while_notes_stay_withheld() {
    let browser = LocalDaemonResponse::KernelBrowser {
        result: serde_json::json!({
            "generation": 1,
            "tab_id": "tab-blank",
            "url": "about:blank",
        }),
    };
    let expected = serde_json::to_value(&browser).unwrap();
    for class in [
        KernelConnectionClass::ExternalAgent,
        KernelConnectionClass::KernelAgent,
    ] {
        let projected = finish_response(&command(class), Ok(browser.clone())).unwrap();
        assert_eq!(serde_json::to_value(projected).unwrap(), expected);
        let withheld = finish_response(
            &command(class),
            Ok(LocalDaemonResponse::Notes {
                result: crate::local::NoteResult::SelectionChanged { selection: None },
            }),
        )
        .unwrap_err();
        assert!(
            withheld.to_string().contains("external response withheld"),
            "{withheld}"
        );
    }
    let mut cached = expected.clone();
    project_response_value(&mut cached).unwrap();
    assert_eq!(cached, expected);
}
