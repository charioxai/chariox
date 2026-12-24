use std::collections::BTreeMap;

use crate::attachment::ClientCapabilityLevel;
use crate::local::{
    AliasSessionRequest, AttachToSessionRequest, DestroyAgentRequest, EndSessionRequest,
    FocusAgentRequest, GetDaemonHealthRequest, LocalDaemonRequest, PollRuntimeNoticesRequest,
    RequestCredentialEnrollmentInteractionRequest, RespondToInteractionRequest,
    SetCredentialSecretRequest, SetProviderAccountCredentialRequest, SpawnAgentRequest,
    SubmitPromptRequest, UpdateSessionConfigRequest,
};
use crate::runtime::command::{
    KernelCaller, KernelCallerKind, KernelCommand, KernelCommandPriority, KernelCommandSource,
};
use crate::session::CreateSessionRequest;
use chariox_relay::auth::RelaySubjectKind;
use chariox_relay::protocol::RelayCallerIdentity;

#[test]
fn normalizes_prompt_submit_to_interactive_kernel_command() {
    let command = KernelCommand::from_local_request(
        "cmd-1",
        Some("corr-1".to_string()),
        None,
        &LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            session_id: "session-1".to_string(),
            attachment_id: "attachment-1".to_string(),
            target_agent_id: Some("agent-1".to_string()),
            prompt: "hello".to_string(),
            attachments: Vec::new(),
        }),
    );

    assert_eq!(command.command_id, "cmd-1");
    assert_eq!(command.command_type, "prompt.submit");
    assert_eq!(command.correlation_id, "corr-1");
    assert_eq!(command.priority, KernelCommandPriority::Interactive);
    assert_eq!(command.session_id.as_deref(), Some("session-1"));
    assert_eq!(command.attachment_id.as_deref(), Some("attachment-1"));
    assert_eq!(command.agent_id.as_deref(), Some("agent-1"));
}

#[test]
fn normalizes_runtime_identity_observation_to_distinct_interactive_metadata() {
    let request = LocalDaemonRequest::ObserveKernelRuntimeIdentity(
        crate::local::ObserveKernelRuntimeIdentityRequest {
            environment_id: "environment-1".to_string(),
            expected_generation: 4,
        },
    );
    let command = KernelCommand::from_local_request("observe-1", None, None, &request);

    assert_eq!(command.command_type, "kernel.runtime_identity.observe");
    assert_eq!(command.priority, KernelCommandPriority::Interactive);
    assert_eq!(
        command.payload,
        serde_json::json!({
            "ObserveKernelRuntimeIdentity": {
                "environmentId": "environment-1",
                "expectedGeneration": 4,
            }
        })
    );
}

#[test]
fn durable_prompt_fingerprint_is_stable_and_payload_sensitive() {
    let request = |prompt: &str| {
        LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            session_id: "session-1".to_string(),
            attachment_id: "attachment-1".to_string(),
            target_agent_id: Some("agent-1".to_string()),
            prompt: prompt.to_string(),
            attachments: Vec::new(),
        })
    };
    let first = KernelCommand::from_local_request("cmd-1", None, None, &request("hello"));
    let retry = KernelCommand::from_local_request("cmd-1", None, None, &request("hello"));
    let conflict = KernelCommand::from_local_request("cmd-1", None, None, &request("changed"));

    assert_eq!(
        first.durable_request_fingerprint(),
        retry.durable_request_fingerprint()
    );
    assert_ne!(
        first.durable_request_fingerprint(),
        conflict.durable_request_fingerprint()
    );
    assert!(first.durable_request_fingerprint().starts_with("sha256:"));
    assert_eq!(first.durable_operation_id(Some("2")), "cmd-1:2");
}

#[test]
fn a_steer_receipt_ignores_only_the_reconnected_attachment() {
    let request = |attachment: &str, prompt: &str| {
        LocalDaemonRequest::SteerActivePrompt(crate::local::SteerActivePromptRequest {
            session_id: "room".into(),
            attachment_id: attachment.into(),
            target_agent_id: "agent".into(),
            expected_active_prompt_id: "turn".into(),
            require_exact_turn: false,
            prompt: prompt.into(),
            attachments: vec![],
        })
    };
    let first_request = request("before", "hello");
    let retry_request = request("after", "hello");
    let first = KernelCommand::from_local_request("id", None, None, &first_request);
    let mut retry = KernelCommand::from_local_request("id", None, None, &retry_request);
    assert_eq!(
        first.durable_request_fingerprint(),
        retry.durable_request_fingerprint()
    );
    let changed =
        KernelCommand::from_local_request("id", None, None, &request("after", "changed"));
    assert_ne!(
        first.durable_request_fingerprint(),
        changed.durable_request_fingerprint()
    );
    use crate::runtime_transport::command_cache::CommandFingerprint;
    let receipt = CommandFingerprint::for_app_control(&first, &first_request);
    assert_eq!(
        receipt,
        CommandFingerprint::for_app_control(&retry, &retry_request)
    );
    retry.caller.caller_id = "another-caller".into();
    assert_ne!(
        receipt,
        CommandFingerprint::for_app_control(&retry, &retry_request)
    );
    assert_ne!(
        receipt.clone().with_gateway_grant("grant-a"),
        receipt.with_gateway_grant("grant-b")
    );
}

#[test]
fn normalizes_attach_and_focus_as_interactive_commands() {
    let create = KernelCommand::from_local_request(
        "create-1",
        None,
        None,
        &LocalDaemonRequest::CreateSession(CreateSessionRequest::new("workspace", "worktree")),
    );
    let attach = KernelCommand::from_local_request(
        "attach-1",
        None,
        None,
        &LocalDaemonRequest::AttachToSession(AttachToSessionRequest {
            session_id: "session-1".to_string(),
            client_id: "cli-1".to_string(),
            capability_level: ClientCapabilityLevel::FullTerminal,
        }),
    );
    let focus = KernelCommand::from_local_request(
        "focus-1",
        None,
        None,
        &LocalDaemonRequest::FocusAgent(FocusAgentRequest {
            session_id: "session-1".to_string(),
            agent_id: "agent-2".to_string(),
        }),
    );

    assert_eq!(create.command_type, "session.create");
    assert_eq!(create.priority, KernelCommandPriority::Interactive);
    assert_eq!(create.session_id.as_deref(), None);
    assert_eq!(attach.command_type, "session.attach");
    assert_eq!(attach.priority, KernelCommandPriority::Interactive);
    assert_eq!(attach.correlation_id, "attach-1");
    assert_eq!(focus.command_type, "agent.focus");
    assert_eq!(focus.priority, KernelCommandPriority::Interactive);
    assert_eq!(focus.agent_id.as_deref(), Some("agent-2"));
}

#[test]
fn normalizes_end_session_as_interactive_command() {
    let command = KernelCommand::from_local_request(
        "end-1",
        None,
        None,
        &LocalDaemonRequest::EndSession(EndSessionRequest {
            session_id: "session-1".to_string(),
        }),
    );

    assert_eq!(command.command_type, "session.end");
    assert_eq!(command.priority, KernelCommandPriority::Interactive);
    assert_eq!(command.session_id.as_deref(), Some("session-1"));
}

#[test]
fn normalizes_session_runtime_commands_as_interactive_commands() {
    let notice = KernelCommand::from_local_request(
        "notice-1",
        None,
        None,
        &LocalDaemonRequest::PollRuntimeNotices(PollRuntimeNoticesRequest {
            session_id: "session-1".to_string(),
            attachment_id: "attachment-1".to_string(),
        }),
    );
    let config = KernelCommand::from_local_request(
        "config-1",
        None,
        None,
        &LocalDaemonRequest::UpdateSessionConfig(UpdateSessionConfigRequest {
            session_id: "session-1".to_string(),
            attachment_id: "attachment-1".to_string(),
            values: BTreeMap::from([("theme".to_string(), "compact".to_string())]),
            requires_idle: false,
        }),
    );
    let alias = KernelCommand::from_local_request(
        "alias-1",
        None,
        None,
        &LocalDaemonRequest::AliasSession(AliasSessionRequest {
            session_id: "session-1".to_string(),
            alias: "review".to_string(),
        }),
    );
    let spawn = KernelCommand::from_local_request(
        "spawn-1",
        None,
        None,
        &LocalDaemonRequest::SpawnAgent(SpawnAgentRequest {
            instructions: None,
            initial_task: None,
            peer_spawn: None,
            max_context_tokens: None,
            no_subscribe: false,
            account_profile: None,
            session_id: "session-1".to_string(),
            alias: Some("reviewer".to_string()),
            provider: Some("claude-code".to_string()),
            model: None,
            effort: None,
            service_tier: None,
            execution_mode: None,
            permission_level: None,
            worktree_id: None,
            kernel_ref: None,
            slice_ref: None,
            worktree_placement: None,
            metaagent: false,
        }),
    );
    let destroy = KernelCommand::from_local_request(
        "destroy-1",
        None,
        None,
        &LocalDaemonRequest::DestroyAgent(DestroyAgentRequest {
            session_id: "session-1".to_string(),
            agent_id: "agent-2".to_string(),
        }),
    );

    assert_eq!(notice.command_type, "runtime_notice.poll");
    assert_eq!(notice.priority, KernelCommandPriority::Interactive);
    assert_eq!(notice.session_id.as_deref(), Some("session-1"));
    assert_eq!(notice.attachment_id.as_deref(), Some("attachment-1"));
    assert_eq!(config.command_type, "session.config.update");
    assert_eq!(config.priority, KernelCommandPriority::Interactive);
    assert_eq!(config.session_id.as_deref(), Some("session-1"));
    assert_eq!(config.attachment_id.as_deref(), Some("attachment-1"));
    assert_eq!(alias.command_type, "session.alias");
    assert_eq!(alias.priority, KernelCommandPriority::Interactive);
    assert_eq!(alias.session_id.as_deref(), Some("session-1"));
    assert_eq!(spawn.command_type, "agent.spawn");
    assert_eq!(spawn.priority, KernelCommandPriority::Interactive);
    assert_eq!(spawn.session_id.as_deref(), Some("session-1"));
    assert_eq!(destroy.command_type, "agent.destroy");
    assert_eq!(destroy.priority, KernelCommandPriority::Interactive);
    assert_eq!(destroy.session_id.as_deref(), Some("session-1"));
    assert_eq!(destroy.agent_id.as_deref(), Some("agent-2"));
}

#[test]
fn normalizes_daemon_health_as_normal_command() {
    let command = KernelCommand::from_local_request(
        "health-1",
        None,
        None,
        &LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest),
    );

    assert_eq!(command.command_type, "daemon.health.get");
    assert_eq!(command.priority, KernelCommandPriority::Normal);
}

#[test]
fn redacts_credential_secret_payloads() {
    let command = KernelCommand::from_local_request(
        "credential-1",
        None,
        None,
        &LocalDaemonRequest::SetCredentialSecret(SetCredentialSecretRequest {
            session_id: None,
            agent_id: None,
            key: "github-token".to_string(),
            value: "super-secret".to_string(),
        }),
    );

    assert_eq!(command.command_type, "credential.secret.set");
    assert_eq!(
        command.payload["SetCredentialSecret"]["key"],
        "github-token"
    );
    assert_eq!(
        command.payload["SetCredentialSecret"]["value"],
        "[redacted]"
    );
    assert!(!serde_json::to_string(&command.payload)
        .unwrap()
        .contains("super-secret"));
}

#[test]
fn redacts_provider_account_credential_payloads() {
    let request =
        LocalDaemonRequest::SetProviderAccountCredential(SetProviderAccountCredentialRequest {
            session_id: Some("session-1".to_string()),
            agent_id: Some("agent-1".to_string()),
            provider: "claude".to_string(),
            account_profile: "work".to_string(),
            value: "super-secret-setup-token".to_string(),
            run: false,
            overwrite: true,
        });
    let command = KernelCommand::from_local_request(
        "credential-2",
        None,
        Some("attachment-1".to_string()),
        &request,
    );

    assert_eq!(command.command_type, "provider_account.credential.set");
    assert_eq!(
        command.payload["SetProviderAccountCredential"]["value"],
        "[redacted]"
    );
    assert!(!format!("{request:?}").contains("super-secret-setup-token"));
    assert!(!serde_json::to_string(&command.payload)
        .unwrap()
        .contains("super-secret-setup-token"));
}

#[test]
fn wifi_join_records_only_the_vault_reference() {
    let request = LocalDaemonRequest::Device(crate::local::DeviceRequest {
        command: crate::local::DeviceCommand::Wifi(crate::local::WifiCommand::Connect {
            ssid: "Neighbour".into(),
            password_ref: Some("home-wifi".into()),
            selection_id: None,
            request_password: false,
        }),
    });
    let command = KernelCommand::from_local_request("wifi-1", None, None, &request);
    assert_eq!(command.command_type, "device");
    let join = &command.payload["Device"]["command"];
    assert_eq!(join["ssid"], "Neighbour");
    assert_eq!(join["password_ref"], "home-wifi");
    assert!(join.get("password").is_none());
}

#[test]
fn redacts_typed_sim_pins() {
    let request = LocalDaemonRequest::Device(crate::local::DeviceRequest {
        command: crate::local::DeviceCommand::Mobile(crate::local::MobileCommand::UnlockSim {
            pin: crate::local::SimPin::new("4711"),
        }),
    });
    let command = KernelCommand::from_local_request("sim-1", None, None, &request);

    assert_eq!(command.command_type, "device");
    assert_eq!(command.payload["Device"]["command"]["pin"], "[redacted]");
    assert_eq!(command.payload["Device"]["command"]["action"], "unlock_sim");
    assert!(!serde_json::to_string(&command.payload)
        .unwrap()
        .contains("4711"));
    assert!(!format!("{request:?}").contains("4711"));
}

#[test]
fn redacts_typed_sim_puks_and_new_pins() {
    let request = LocalDaemonRequest::Device(crate::local::DeviceRequest {
        command: crate::local::DeviceCommand::Mobile(
            crate::local::MobileCommand::UnlockSimPuk {
                puk: crate::local::SimPuk::new("87654321"),
                new_pin: crate::local::SimPin::new("2468"),
            },
        ),
    });
    let command = KernelCommand::from_local_request("sim-puk-1", None, None, &request);

    assert_eq!(command.command_type, "device");
    assert_eq!(
        command.payload["Device"]["command"]["action"],
        "unlock_sim_puk"
    );
    assert_eq!(command.payload["Device"]["command"]["puk"], "[redacted]");
    assert_eq!(
        command.payload["Device"]["command"]["new_pin"],
        "[redacted]"
    );
    let serialized = serde_json::to_string(&command.payload).unwrap();
    assert!(!serialized.contains("87654321"));
    assert!(!serialized.contains("2468"));
    let debug = format!("{request:?}");
    assert!(!debug.contains("87654321"));
    assert!(!debug.contains("2468"));
}

#[test]
fn redacts_contact_data() {
    let contact = [
        "Ana",
        "García",
        "612 345",
        "ana@example.org",
        "harbour",
        "Harbour",
        "ana1",
        "SECRETPHOTO",
    ];
    let details = serde_json::json!({
        "name": "Ana García",
        "phones": [{"number": "+34 612 345 678", "label": "mobile"}],
        "emails": [{"address": "ana@example.org"}],
        "aliases": ["Ana"],
        "handles": [{"namespace": "example.chat", "value": "ana1"}],
        "note": "met at the harbour",
        "organization": "Harbour Ltd",
        "photo": "SECRETPHOTO",
        "favorite": true,
        "is_me": false,
    });
    let card = "BEGIN:VCARD\r\nFN:Ana García\r\nTEL:+34 612 345 678\r\nEND:VCARD";
    for (command, told) in [
        (
            serde_json::json!({"action": "create", "contact": details}),
            serde_json::json!({"action": "create", "contact": "[redacted]"}),
        ),
        (
            serde_json::json!({"action": "update", "id": "one", "was": details, "now": details}),
            serde_json::json!({"action": "update", "id": "one", "contact": "[redacted]"}),
        ),
        (
            serde_json::json!({"action": "list", "query": "García", "limit": 20}),
            serde_json::json!({"action": "list", "query": "[redacted]", "limit": 20, "offset": null}),
        ),
        (
            serde_json::json!({"action": "list", "offset": 50}),
            serde_json::json!({"action": "list", "query": null, "limit": null, "offset": 50}),
        ),
        (
            serde_json::json!({"action": "get", "id": "one"}),
            serde_json::json!({"action": "get", "id": "one"}),
        ),
        (
            serde_json::json!({"action": "by_number", "number": "+34 612 345 678"}),
            serde_json::json!({"action": "by_number", "number": "[redacted]"}),
        ),
        (
            serde_json::json!({"action": "delete", "id": "one"}),
            serde_json::json!({"action": "delete", "id": "one"}),
        ),
        (
            serde_json::json!({"action": "preview_import", "vcard_text": card}),
            serde_json::json!({"action": "preview_import", "source": "[redacted]"}),
        ),
        (
            serde_json::json!({"action": "import_vcard", "path": "/home/Ana/García/harbour.vcf"}),
            serde_json::json!({"action": "import_vcard", "source": "[redacted]"}),
        ),
        (
            serde_json::json!({"action": "undo_import", "batch_id": "imp-1"}),
            serde_json::json!({"action": "undo_import", "batch_id": "imp-1"}),
        ),
        (
            serde_json::json!({"action": "export_vcard", "ids": ["one"]}),
            serde_json::json!({"action": "export_vcard", "ids_count": 1, "offset": null}),
        ),
    ] {
        let request: LocalDaemonRequest =
            serde_json::from_value(serde_json::json!({"PersonContacts": {"command": command}}))
                .unwrap();
        let command = KernelCommand::from_local_request("contacts-1", None, None, &request);

        assert_eq!(command.command_type, "person_contacts");
        assert_eq!(command.payload["PersonContacts"]["command"], told);
        let debug = format!("{request:?} {command:?}");
        for word in contact {
            assert!(!debug.contains(word), "{word} in {debug}");
        }
    }
}

#[test]
fn redacts_contacts_in_the_debug_text_of_a_reply() {
    let response: crate::local::LocalDaemonResponse =
        serde_json::from_value(serde_json::json!({
            "PersonContacts": {"contacts": {"kind": "contact", "contact": {"id": "one", "details": {
                "name": "Ana García",
                "phones": [{"number": "+34 612 345 678", "label": "mobile"}],
                "emails": [{"address": "ana@example.org"}],
                "note": "met at the harbour",
                "organization": "Harbour Ltd",
                "favorite": true,
                "is_me": true,
                "photo": "SECRETPHOTO"
            }}}}
        }))
        .unwrap();

    let debug = format!("{response:?}");

    for word in [
        "Ana",
        "García",
        "612",
        "ana@example.org",
        "harbour",
        "Harbour",
        "SECRETPHOTO",
    ] {
        assert!(!debug.contains(word), "{word} in {debug}");
    }

    let exported: crate::local::LocalDaemonResponse =
        serde_json::from_value(serde_json::json!({
            "PersonContacts": {"contacts": {
                "kind": "exported",
                "vcard_text": "BEGIN:VCARD\r\nFN:Ana García\r\nTEL:+1 555 0101\r\nEND:VCARD",
                "count": 1
            }}
        }))
        .unwrap();
    let exported_debug = format!("{exported:?}");
    for word in ["Ana", "García", "555", "BEGIN:VCARD"] {
        assert!(!exported_debug.contains(word), "{word} in {exported_debug}");
    }

    let preview: crate::local::LocalDaemonResponse =
        serde_json::from_value(serde_json::json!({
            "PersonContacts": {"contacts": {
                "kind": "import_preview",
                "total_in_file": 1,
                "new_count": 0,
                "merge_count": 1,
                "unchanged_count": 0,
                "skipped_count": 0,
                "items": [{
                    "action": "merge",
                    "name": "Ana García",
                    "existing_id": "pas-id-1",
                    "existing_name": "Ana Existing",
                    "phones": [{"number": "+1 555 0101"}],
                    "emails": [{"address": "ana@example.org"}],
                    "has_photo": true
                }]
            }}
        }))
        .unwrap();
    let preview_debug = format!("{preview:?}");
    for word in ["Ana", "García", "555", "ana@example.org", "Existing"] {
        assert!(!preview_debug.contains(word), "{word} in {preview_debug}");
    }
}

#[test]
fn redacts_credential_enrollment_interaction_secrets() {
    let callback = "https://localhost/callback?code=callback-secret";
    let response_request =
        LocalDaemonRequest::RespondToInteraction(RespondToInteractionRequest {
            session_id: "session-1".to_string(),
            interaction_id: "interaction-1".to_string(),
            choice_id: "submit_callback".to_string(),
            custom_reply: Some(callback.to_string()),
            passkey: Some(crate::local::ApprovalPasskey::new("passkey-secret")),
            passkey_remember_minutes: Some(5),
        });
    let response_command =
        KernelCommand::from_local_request("credential-response", None, None, &response_request);
    let authorization_url = "https://claude.com/oauth/authorize?state=provider-secret";
    let helper_request = LocalDaemonRequest::RequestCredentialEnrollmentInteraction(
        RequestCredentialEnrollmentInteractionRequest {
            session_id: "session-1".to_string(),
            agent_id: "agent-1".to_string(),
            enrollment_id: "enrollment-1".to_string(),
            profile_id: "profile-1".to_string(),
            target_version: 1,
            provider_authorization_url: authorization_url.to_string(),
            timeout_sec: Some(30),
        },
    );
    let helper_command =
        KernelCommand::from_local_request("credential-helper", None, None, &helper_request);

    let response_payload = serde_json::to_string(&response_command.payload).unwrap();
    let helper_payload = serde_json::to_string(&helper_command.payload).unwrap();
    assert!(!response_payload.contains(callback));
    assert!(!response_payload.contains("passkey-secret"));
    assert_eq!(
        response_command.payload["RespondToInteraction"]["passkey"],
        "[redacted]"
    );
    assert!(!format!("{response_request:?}").contains("passkey-secret"));
    assert!(!helper_payload.contains(authorization_url));
    assert_eq!(
        response_command.payload["RespondToInteraction"]["custom_reply"],
        "[redacted]"
    );
    assert_eq!(
        helper_command.payload["RequestCredentialEnrollmentInteraction"]
            ["provider_authorization_url"],
        "[redacted]"
    );
}

#[test]
fn can_normalize_local_ipc_commands_with_ipc_source() {
    let request = LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
        session_id: "session-1".to_string(),
        attachment_id: "attachment-1".to_string(),
        target_agent_id: Some("agent-1".to_string()),
        prompt: "hello".to_string(),
        attachments: Vec::new(),
    });
    let command = KernelCommand::from_local_request_with_source(
        "ipc-1",
        KernelCommandSource::LocalIpc,
        None,
        None,
        &request,
    );

    assert_eq!(command.source, KernelCommandSource::LocalIpc);
    assert_eq!(command.caller.caller_kind, KernelCallerKind::LocalClient);
    assert_eq!(command.caller.caller_id, "local-ipc");
    assert_eq!(command.command_type, "prompt.submit");
    assert_eq!(command.priority, KernelCommandPriority::Interactive);
    assert_eq!(command.correlation_id, "ipc-1");
}

#[test]
fn relay_identity_becomes_kernel_command_caller() {
    let request = LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest);
    let command = KernelCommand::from_local_request_with_caller(
        "relay-1",
        KernelCommandSource::RelayClient,
        KernelCaller::from_relay_identity(RelayCallerIdentity {
            realm_id: "realm-1".to_string(),
            subject: "client-1".to_string(),
            subject_kind: RelaySubjectKind::Client,
            expires_at_ms: 20,
            token_id: Some("token-1".to_string()),
            user_id: Some("user-1".to_string()),
            public_key_thumbprint: Some("thumbprint-1".to_string()),
        }),
        None,
        None,
        &request,
    );

    assert_eq!(command.source, KernelCommandSource::RelayClient);
    assert_eq!(command.caller.caller_kind, KernelCallerKind::RemoteClient);
    assert_eq!(command.caller.caller_id, "client-1");
    assert_eq!(command.caller.user_id.as_deref(), Some("user-1"));
    assert_eq!(command.caller.client_id.as_deref(), Some("client-1"));
    assert_eq!(command.caller.realm_id.as_deref(), Some("realm-1"));
    assert_eq!(
        command.caller.public_key_thumbprint.as_deref(),
        Some("thumbprint-1")
    );
}

#[test]
fn relay_service_identity_becomes_verified_hosted_service_caller() {
    let request = LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest);
    let command = KernelCommand::from_local_request_with_caller(
        "relay-service-1",
        KernelCommandSource::RelayClient,
        KernelCaller::from_relay_identity(RelayCallerIdentity {
            realm_id: "realm-1".to_string(),
            subject: "deployment-credential-enrollment:enrollment-1".to_string(),
            subject_kind: RelaySubjectKind::Service,
            expires_at_ms: 20,
            token_id: Some("service-token-1".to_string()),
            user_id: Some("user-1".to_string()),
            public_key_thumbprint: Some("service-thumbprint-1".to_string()),
        }),
        None,
        None,
        &request,
    );

    assert_eq!(command.source, KernelCommandSource::RelayClient);
    assert_eq!(command.caller.caller_kind, KernelCallerKind::HostedService);
    assert_eq!(
        command.caller.caller_id,
        "deployment-credential-enrollment:enrollment-1"
    );
    assert_eq!(command.caller.user_id.as_deref(), Some("user-1"));
    assert_eq!(command.caller.realm_id.as_deref(), Some("realm-1"));
    assert!(command.caller.client_id.is_none());
    assert!(command.caller.machine_id.is_none());
}

#[test]
fn relay_callers_get_their_connection_class_and_keep_terminal_status() {
    use crate::local::KernelConnectionClass;
    let identity = |subject_kind, user_id: Option<&str>| RelayCallerIdentity {
        realm_id: "realm-1".to_string(),
        subject: "subject-1".to_string(),
        subject_kind,
        expires_at_ms: 20,
        token_id: None,
        user_id: user_id.map(str::to_string),
        public_key_thumbprint: None,
    };
    let request = LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest);
    for (identity, class, terminal) in [
        (
            Some(identity(RelaySubjectKind::Client, Some("user-1"))),
            KernelConnectionClass::Terminal,
            true,
        ),
        (
            Some(identity(RelaySubjectKind::Client, None)),
            KernelConnectionClass::Unauthenticated,
            false,
        ),
        (
            Some(identity(RelaySubjectKind::Kernel, Some("user-1"))),
            KernelConnectionClass::RelayPeer,
            false,
        ),
        (
            Some(identity(RelaySubjectKind::Machine, None)),
            KernelConnectionClass::RelayPeer,
            false,
        ),
        (
            Some(identity(RelaySubjectKind::Service, Some("user-1"))),
            KernelConnectionClass::RelayPeer,
            false,
        ),
        (None, KernelConnectionClass::Unauthenticated, false),
    ] {
        let command = KernelCommand::from_local_request_with_caller(
            "relay-class",
            KernelCommandSource::RelayClient,
            KernelCaller::for_relay_request(identity),
            None,
            None,
            &request,
        );
        assert_eq!(command.caller.connection_class, Some(class));
        // Terminal status follows the class assigned by admission.
        assert_eq!(command.is_terminal_caller(), terminal);
    }
}

#[test]
fn terminal_status_requires_the_admitted_terminal_class() {
    use crate::local::KernelConnectionClass;
    let request = LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest);
    for source in [
        KernelCommandSource::LocalCli,
        KernelCommandSource::LocalIpc,
        KernelCommandSource::RelayClient,
    ] {
        for class in [
            None,
            Some(KernelConnectionClass::Unauthenticated),
            Some(KernelConnectionClass::ExternalAgent),
            Some(KernelConnectionClass::KernelAgent),
            Some(KernelConnectionClass::Host),
            Some(KernelConnectionClass::RelayPeer),
            Some(KernelConnectionClass::Terminal),
        ] {
            let mut caller = KernelCaller::for_source(&source);
            caller.connection_class = class;
            for metaagent in [None, Some("agent-1".to_string())] {
                caller.metaagent_id = metaagent.clone();
                let command = KernelCommand::from_local_request_with_caller(
                    "class",
                    source.clone(),
                    caller.clone(),
                    None,
                    None,
                    &request,
                );
                assert_eq!(
                    command.is_terminal_caller(),
                    class == Some(KernelConnectionClass::Terminal) && metaagent.is_none()
                );
            }
        }
    }
}

#[test]
fn local_and_kernel_callers_without_admission_have_no_connection_class() {
    let request = LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest);
    for source in [
        KernelCommandSource::LocalCli,
        KernelCommandSource::LocalIpc,
        KernelCommandSource::DaemonBackground,
    ] {
        let command =
            KernelCommand::from_local_request_with_source("own", source, None, None, &request);
        assert_eq!(command.caller.connection_class, None);
    }
    // An absent class reads back as absent from older serialized callers.
    let caller: KernelCaller = serde_json::from_value(serde_json::json!({
        "caller_id": "local-cli",
        "caller_kind": "local_client",
    }))
    .unwrap();
    assert_eq!(caller.connection_class, None);
    assert!(serde_json::to_value(&caller)
        .unwrap()
        .get("connection_class")
        .is_none());
}
