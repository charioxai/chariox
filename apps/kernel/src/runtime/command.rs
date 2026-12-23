use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::local::LocalDaemonRequest;
use crate::session::unix_epoch_ms;

mod caller;
mod terminal_lifetime;
pub(crate) use terminal_lifetime::TerminalLifetime;
mod local_request_metadata;

pub(crate) use caller::relay_connection_class;
pub(crate) use caller::{caller_user_id, command_caller_user_id};
pub use caller::{KernelCaller, KernelCallerKind, KernelCommandSource};

use local_request_metadata::local_request_metadata;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KernelCommandPriority {
    Interactive,
    Normal,
    Background,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KernelCommand {
    pub command_id: String,
    pub command_type: String,
    pub submitted_at_ms: u64,
    pub source: KernelCommandSource,
    #[serde(default)]
    pub caller: KernelCaller,
    #[serde(skip)]
    pub(crate) terminal_lifetime: Option<TerminalLifetime>,
    #[serde(skip)]
    pub(crate) same_computer: bool,
    pub session_id: Option<String>,
    pub attachment_id: Option<String>,
    pub agent_id: Option<String>,
    pub provider_run_id: Option<String>,
    pub workflow_run_id: Option<String>,
    pub node_run_id: Option<String>,
    pub idempotency_key: Option<String>,
    pub causation_id: Option<String>,
    pub correlation_id: String,
    pub priority: KernelCommandPriority,
    pub payload: Value,
}

impl KernelCommand {
    pub(crate) fn external_grant_id(&self) -> Option<String> {
        // A request a gateway forwards for an external agent names no grant of this kernel.
        ((self.caller.connection_class == Some(crate::local::KernelConnectionClass::ExternalAgent)
            && self.caller.caller_kind != KernelCallerKind::RemoteClient)
            || (self.caller.connection_class
                == Some(crate::local::KernelConnectionClass::KernelAgent)
                && self.caller.caller_id.starts_with("sudo:")))
        .then(|| self.caller.caller_id.clone())
    }

    /// A command a kernel owner's Room agent sent through its reach tools.
    pub(crate) fn reach_caller_id(&self) -> Option<String> {
        (self.caller.connection_class == Some(crate::local::KernelConnectionClass::KernelAgent)
            && self
                .caller
                .caller_id
                .starts_with(crate::runtime::state::reach::REACH_PREFIX))
        .then(|| self.caller.caller_id.clone())
    }

    /// A command an elevated provider turn submitted through its sudo grant.
    pub(crate) fn is_sudo_command(&self) -> bool {
        self.external_grant_id()
            .is_some_and(|id| id.starts_with("sudo:") && self.causation_id.as_deref() == Some(&id))
    }

    pub(crate) fn durable_operation_id(&self, suffix: Option<&str>) -> String {
        match suffix {
            Some(suffix) => format!("{}:{suffix}", self.command_id),
            None => self.command_id.clone(),
        }
    }

    pub(crate) fn durable_request_fingerprint(&self) -> String {
        let payload = serde_json::to_vec(&serde_json::json!({
            "command_type": self.command_type,
            "source": self.source,
            "session_id": self.session_id,
            "attachment_id": receipt_attachment_id(self),
            "payload": receipt_payload(&self.payload),
        }))
        .unwrap_or_default();
        format!("sha256:{:x}", Sha256::digest(payload))
    }

    pub fn from_local_request(
        command_id: impl Into<String>,
        correlation_id: Option<String>,
        causation_id: Option<String>,
        request: &LocalDaemonRequest,
    ) -> Self {
        Self::from_local_request_with_source(
            command_id,
            KernelCommandSource::LocalCli,
            correlation_id,
            causation_id,
            request,
        )
    }

    pub fn from_local_request_with_source(
        command_id: impl Into<String>,
        source: KernelCommandSource,
        correlation_id: Option<String>,
        causation_id: Option<String>,
        request: &LocalDaemonRequest,
    ) -> Self {
        let caller = KernelCaller::for_source(&source);
        Self::from_local_request_with_caller(
            command_id,
            source,
            caller,
            correlation_id,
            causation_id,
            request,
        )
    }

    pub fn from_local_request_with_caller(
        command_id: impl Into<String>,
        source: KernelCommandSource,
        caller: KernelCaller,
        correlation_id: Option<String>,
        causation_id: Option<String>,
        request: &LocalDaemonRequest,
    ) -> Self {
        let command_id = command_id.into();
        let payload = local_request_payload(request);
        let metadata = local_request_metadata(request);
        Self {
            command_id: command_id.clone(),
            command_type: metadata.command_type.to_string(),
            submitted_at_ms: unix_epoch_ms(),
            source,
            caller,
            terminal_lifetime: None,
            same_computer: false,
            session_id: metadata.session_id,
            attachment_id: metadata.attachment_id,
            agent_id: metadata.agent_id,
            provider_run_id: metadata.provider_run_id,
            workflow_run_id: metadata.workflow_run_id,
            node_run_id: metadata.node_run_id,
            idempotency_key: None,
            causation_id,
            correlation_id: correlation_id.unwrap_or(command_id),
            priority: metadata.priority,
            payload,
        }
    }
}

// A reconnect replaces the transport attachment, not the steer the caller sent.
// Keep every other field (including prompt file attachments and the expected turn)
// in both the transport receipt and the durable queued-fallback identity.
pub(crate) fn receipt_payload(payload: &Value) -> Value {
    let mut payload = payload.clone();
    if let Some(Value::Object(steer)) = payload.get_mut("SteerActivePrompt") {
        steer.remove("attachment_id");
    }
    payload
}

pub(crate) fn receipt_attachment_id(command: &KernelCommand) -> Option<String> {
    if command.payload.get("SteerActivePrompt").is_some() {
        None
    } else {
        command.attachment_id.clone()
    }
}

fn local_request_payload(request: &LocalDaemonRequest) -> Value {
    match request {
        LocalDaemonRequest::PutAppPackageUploadChunk(request) => serde_json::json!({
            "PutAppPackageUploadChunk": {
                "handle": request.handle,
                "offset": request.offset,
                "chunk_sha256": request.chunk_sha256,
                "encoded_bytes": request.data_base64.len(),
            }
        }),
        LocalDaemonRequest::OwnerVault(_) => serde_json::json!({ "OwnerVault": "[redacted]" }),
        LocalDaemonRequest::SetProjectEnvironmentSecret(request) => serde_json::json!({
            "SetProjectEnvironmentSecret": {
                "project_id": request.project_id,
                "name": request.name,
                "source": "[redacted]"
            }
        }),
        LocalDaemonRequest::SetCredentialSecret(request) => serde_json::json!({
            "SetCredentialSecret": {
                "session_id": request.session_id,
                "agent_id": request.agent_id,
                "key": request.key,
                "value": "[redacted]"
            }
        }),
        LocalDaemonRequest::UnlockCredentialVault(_) => serde_json::json!({
            "UnlockCredentialVault": { "passphrase": "[redacted]" }
        }),
        LocalDaemonRequest::CreateCredentialVault(_) => serde_json::json!({
            "CreateCredentialVault": { "origin": "[redacted]" }
        }),
        LocalDaemonRequest::SealCredentialVaultKey(request) => serde_json::json!({
            "SealCredentialVaultKey": { "targetKernelId": request.target_kernel_id }
        }),
        LocalDaemonRequest::SetCredentialVaultUnlockAtStart(request) => serde_json::json!({
            "SetCredentialVaultUnlockAtStart": { "enabled": request.enabled }
        }),
        LocalDaemonRequest::SetProviderAccountCredential(request) => serde_json::json!({
            "SetProviderAccountCredential": {
                "session_id": request.session_id,
                "agent_id": request.agent_id,
                "provider": request.provider,
                "account_profile": request.account_profile,
                "value": "[redacted]",
                "run": request.run,
                "overwrite": request.overwrite
            }
        }),
        LocalDaemonRequest::AnswerUserDomainInteraction(request) => serde_json::json!({
            "AnswerUserDomainInteraction": {
                "interaction_id": request.interaction_id, "choice_id": request.choice_id,
                "passkey": request.passkey.as_ref().map(|_| "[redacted]"),
                "passkey_remember_minutes": request.passkey_remember_minutes,
            }
        }),
        LocalDaemonRequest::RespondToInteraction(request) => serde_json::json!({
            "RespondToInteraction": {
                "session_id": request.session_id,
                "interaction_id": request.interaction_id,
                "choice_id": request.choice_id,
                "custom_reply": request.custom_reply.as_ref().map(|_| "[redacted]"),
                "passkey": request.passkey.as_ref().map(|_| "[redacted]"),
                "passkey_remember_minutes": request.passkey_remember_minutes
            }
        }),
        LocalDaemonRequest::RespondToHandoff(request) => serde_json::json!({
            "RespondToHandoff": {
                "session_id": request.session_id,
                "interaction_id": request.interaction_id,
                "action": request.action.kind(),
            }
        }),
        LocalDaemonRequest::RequestCredentialEnrollmentInteraction(request) => {
            serde_json::json!({
                "RequestCredentialEnrollmentInteraction": {
                    "session_id": request.session_id,
                    "agent_id": request.agent_id,
                    "enrollment_id": request.enrollment_id,
                    "profile_id": request.profile_id,
                    "target_version": request.target_version,
                    "provider_authorization_url": "[redacted]",
                    "timeout_sec": request.timeout_sec
                }
            })
        }
        LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command:
                crate::local::DeviceCommand::Mobile(crate::local::MobileCommand::UnlockSim { .. }),
        }) => serde_json::json!({
            "Device": {
                "command": { "op": "mobile", "action": "unlock_sim", "pin": "[redacted]" }
            }
        }),
        LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command:
                crate::local::DeviceCommand::Mobile(crate::local::MobileCommand::UnlockSimPuk {
                    ..
                }),
        }) => serde_json::json!({
            "Device": {
                "command": {
                    "op": "mobile",
                    "action": "unlock_sim_puk",
                    "puk": "[redacted]",
                    "new_pin": "[redacted]"
                }
            }
        }),
        LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command: crate::local::DeviceCommand::Lock(crate::local::LockCommand::Unlock { .. }),
        }) => serde_json::json!({
            "Device": {
                "command": { "op": "lock", "action": "unlock", "pin": "[redacted]" }
            }
        }),
        LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command:
                crate::local::DeviceCommand::Lock(crate::local::LockCommand::SetPin {
                    current_pin, ..
                }),
        }) => serde_json::json!({
            "Device": {
                "command": {
                    "op": "lock",
                    "action": "set_pin",
                    "current_pin": current_pin.as_ref().map(|_| "[redacted]"),
                    "new_pin": "[redacted]"
                }
            }
        }),
        LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command: crate::local::DeviceCommand::Lock(crate::local::LockCommand::ClearPin { .. }),
        }) => serde_json::json!({
            "Device": {
                "command": { "op": "lock", "action": "clear_pin", "current_pin": "[redacted]" }
            }
        }),
        // Contact data is the person's. A command record tells the step and the contact's id,
        // and a receipt's fingerprint is taken from this record, so no name or number can be
        // guessed from a stored hash.
        LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command: crate::local::DeviceCommand::Contacts(command),
        }) => {
            use crate::local::ContactsCommand;
            let command = match command {
                ContactsCommand::List {
                    query,
                    limit,
                    offset,
                } => serde_json::json!({
                    "op": "contacts", "action": "list",
                    "query": query.as_ref().map(|_| "[redacted]"), "limit": limit, "offset": offset
                }),
                ContactsCommand::Create { .. } => serde_json::json!({
                    "op": "contacts", "action": "create", "contact": "[redacted]"
                }),
                ContactsCommand::Update { id, .. } => serde_json::json!({
                    "op": "contacts", "action": "update", "id": id, "contact": "[redacted]"
                }),
                ContactsCommand::Get { id } => serde_json::json!({
                    "op": "contacts", "action": "get", "id": id
                }),
                ContactsCommand::Delete { id } => serde_json::json!({
                    "op": "contacts", "action": "delete", "id": id
                }),
                ContactsCommand::PreviewImport { .. } => serde_json::json!({
                    "op": "contacts", "action": "preview_import", "vcard": "[redacted]"
                }),
                ContactsCommand::ImportVcard { .. } => serde_json::json!({
                    "op": "contacts", "action": "import_vcard", "vcard": "[redacted]"
                }),
                ContactsCommand::UndoImport { batch_id } => serde_json::json!({
                    "op": "contacts", "action": "undo_import", "batch_id": batch_id
                }),
                ContactsCommand::ExportVcard { ids } => serde_json::json!({
                    "op": "contacts", "action": "export_vcard",
                    "ids_count": ids.as_ref().map(Vec::len)
                }),
            };
            serde_json::json!({ "Device": { "command": command } })
        }
        // SMS bodies, phone numbers and rules belong to the person: redact them from command
        // records and receipt fingerprints so no message text or phone number hits logs or disk.
        LocalDaemonRequest::Messages(crate::local::MessagesRequest { command }) => {
            use crate::local::MessagesCommand;
            let redacted = match command {
                MessagesCommand::Status => serde_json::json!({ "op": "status" }),
                MessagesCommand::ListThreads { limit, before_ms } => serde_json::json!({
                    "op": "list_threads", "limit": limit, "before_ms": before_ms
                }),
                MessagesCommand::GetThread {
                    thread_id,
                    limit,
                    before_seq,
                } => serde_json::json!({
                    "op": "get_thread",
                    "thread_id": thread_id,
                    "limit": limit,
                    "before_seq": before_seq
                }),
                MessagesCommand::Send { .. } => serde_json::json!({
                    "op": "send", "to": "[redacted]", "body": "[redacted]"
                }),
                MessagesCommand::MarkRead {
                    thread_id,
                    up_to_seq,
                } => serde_json::json!({
                    "op": "mark_read", "thread_id": thread_id, "up_to_seq": up_to_seq
                }),
                MessagesCommand::DeleteMessage { message_id } => serde_json::json!({
                    "op": "delete_message", "message_id": message_id
                }),
                MessagesCommand::DeleteThread { thread_id } => serde_json::json!({
                    "op": "delete_thread", "thread_id": thread_id
                }),
                MessagesCommand::GetRules => serde_json::json!({ "op": "get_rules" }),
                MessagesCommand::SetRules { .. } => serde_json::json!({
                    "op": "set_rules", "rules": "[redacted]"
                }),
                MessagesCommand::ProposeAgentReply { thread_id, .. } => serde_json::json!({
                    "op": "propose_agent_reply", "thread_id": thread_id, "body": "[redacted]"
                }),
            };
            serde_json::json!({ "Messages": { "command": redacted } })
        }
        LocalDaemonRequest::LaunchProviderRun(_) | LocalDaemonRequest::LaunchProviderRuns(_) => {
            let mut payload = serde_json::to_value(request).unwrap_or(Value::Null);
            redact_server_passwords(&mut payload);
            payload
        }
        _ => serde_json::to_value(request).unwrap_or(Value::Null),
    }
}

/// The password a terminal client made for the server a launch starts, in one launch or in several.
fn redact_server_passwords(payload: &mut Value) {
    let redact = |launch: &mut Value| {
        if let Some(password) = launch.get_mut("native_server_password") {
            *password = "[redacted]".into();
        }
    };
    if let Some(launch) = payload.get_mut("LaunchProviderRun") {
        redact(launch);
    }
    if let Some(launches) = payload
        .pointer_mut("/LaunchProviderRuns/launches")
        .and_then(Value::as_array_mut)
    {
        launches.iter_mut().for_each(redact);
    }
}

#[cfg(test)]
mod tests {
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
        ];
        let device = |command: serde_json::Value| -> LocalDaemonRequest {
            serde_json::from_value(serde_json::json!({"Device": {"command": command}})).unwrap()
        };
        let fields = serde_json::json!({
            "name": "Ana García",
            "phones": [{"number": "+34 612 345 678", "label": "mobile"}],
            "emails": [{"address": "ana@example.org"}],
            "note": "met at the harbour",
            "organization": "Harbour Ltd",
        });
        let mut create = fields.clone();
        create["op"] = "contacts".into();
        create["action"] = "create".into();
        let mut update = create.clone();
        update["action"] = "update".into();
        update["id"] = "pas-id-1".into();
        for (request, payload) in [
            (
                device(create),
                serde_json::json!({"op": "contacts", "action": "create", "contact": "[redacted]"}),
            ),
            (
                device(update),
                serde_json::json!({
                    "op": "contacts", "action": "update", "id": "pas-id-1", "contact": "[redacted]"
                }),
            ),
            (
                device(serde_json::json!({
                    "op": "contacts", "action": "list", "query": "García", "limit": 20
                })),
                serde_json::json!({
                    "op": "contacts", "action": "list", "query": "[redacted]", "limit": 20, "offset": null
                }),
            ),
            (
                device(serde_json::json!({"op": "contacts", "action": "list", "offset": 50})),
                serde_json::json!({
                    "op": "contacts", "action": "list", "query": null, "limit": null, "offset": 50
                }),
            ),
            (
                device(serde_json::json!({"op": "contacts", "action": "get", "id": "pas-id-1"})),
                serde_json::json!({"op": "contacts", "action": "get", "id": "pas-id-1"}),
            ),
            (
                device(serde_json::json!({"op": "contacts", "action": "delete", "id": "pas-id-1"})),
                serde_json::json!({"op": "contacts", "action": "delete", "id": "pas-id-1"}),
            ),
            (
                device(serde_json::json!({
                    "op": "contacts", "action": "preview_import",
                    "vcard_text": "BEGIN:VCARD\r\nFN:Ana García\r\nTEL:+1 555 0101\r\nEND:VCARD"
                })),
                serde_json::json!({"op": "contacts", "action": "preview_import", "vcard": "[redacted]"}),
            ),
            (
                device(serde_json::json!({
                    "op": "contacts", "action": "import_vcard",
                    "path": "/home/Ana/García/harbour.vcf"
                })),
                serde_json::json!({"op": "contacts", "action": "import_vcard", "vcard": "[redacted]"}),
            ),
            (
                device(serde_json::json!({
                    "op": "contacts", "action": "undo_import", "batch_id": "imp-1"
                })),
                serde_json::json!({"op": "contacts", "action": "undo_import", "batch_id": "imp-1"}),
            ),
            (
                device(serde_json::json!({
                    "op": "contacts", "action": "export_vcard", "ids": ["pas-id-1"]
                })),
                serde_json::json!({"op": "contacts", "action": "export_vcard", "ids_count": 1}),
            ),
        ] {
            let command = KernelCommand::from_local_request("contacts-1", None, None, &request);

            assert_eq!(command.command_type, "device.contacts");
            assert_eq!(command.payload["Device"]["command"], payload);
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
                "Device": {"result": {"op": "contacts", "contacts": {"kind": "contact", "contact": {
                    "id": "pas-id-1",
                    "name": "Ana García",
                    "phones": [{"number": "+34 612 345 678", "label": "mobile"}],
                    "emails": [{"address": "ana@example.org"}],
                    "note": "met at the harbour",
                    "organization": "Harbour Ltd",
                    "favorite": true,
                    "is_me": true,
                    "photo_data_url": "data:image/png;base64,SECRETPHOTOBASE64"
                }}}}
            }))
            .unwrap();

        let debug = format!("{response:?}");

        assert!(debug.contains("pas-id-1"), "{debug}");
        for word in [
            "Ana",
            "García",
            "612",
            "ana@example.org",
            "harbour",
            "Harbour",
            "SECRETPHOTOBASE64",
        ] {
            assert!(!debug.contains(word), "{word} in {debug}");
        }

        let exported: crate::local::LocalDaemonResponse =
            serde_json::from_value(serde_json::json!({
                "Device": {"result": {"op": "contacts", "contacts": {
                    "kind": "exported",
                    "vcard_text": "BEGIN:VCARD\r\nFN:Ana García\r\nTEL:+1 555 0101\r\nEND:VCARD",
                    "count": 1
                }}}
            }))
            .unwrap();
        let exported_debug = format!("{exported:?}");
        for word in ["Ana", "García", "555", "BEGIN:VCARD"] {
            assert!(!exported_debug.contains(word), "{word} in {exported_debug}");
        }

        let preview: crate::local::LocalDaemonResponse =
            serde_json::from_value(serde_json::json!({
                "Device": {"result": {"op": "contacts", "contacts": {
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
                }}}
            }))
            .unwrap();
        let preview_debug = format!("{preview:?}");
        for word in ["Ana", "García", "555", "ana@example.org", "Existing"] {
            assert!(!preview_debug.contains(word), "{word} in {preview_debug}");
        }
    }

    #[test]
    fn redacts_the_server_password_of_a_native_terminal_launch() {
        let password = "made-up-server-password-0123456789-0123456789";
        let launch = serde_json::json!({
            "session_id": "session-1", "agent_id": "agent-1", "adapter_key": "opencode",
            "provider": "opencode", "account_profile": "default", "model": "default",
            "variant": null, "native_tui": true, "native_server_password": password,
        });
        let mut plain = launch.clone();
        plain
            .as_object_mut()
            .unwrap()
            .remove("native_server_password");
        for (request, redacted) in [
            (
                serde_json::json!({ "LaunchProviderRun": launch }),
                "/LaunchProviderRun/native_server_password",
            ),
            (
                serde_json::json!({ "LaunchProviderRuns": { "launches": [plain, launch] } }),
                "/LaunchProviderRuns/launches/1/native_server_password",
            ),
        ] {
            let request: LocalDaemonRequest = serde_json::from_value(request).unwrap();
            let command = KernelCommand::from_local_request("launch", None, None, &request);
            assert_eq!(
                command.payload.pointer(redacted).unwrap(),
                "[redacted]",
                "{redacted}"
            );
            assert!(!format!("{command:?}").contains(password), "{redacted}");
            // A launch without a password names none.
            assert!(command
                .payload
                .pointer("/LaunchProviderRuns/launches/0/native_server_password")
                .is_none());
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
}
