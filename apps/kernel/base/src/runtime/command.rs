// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::local::LocalDaemonRequest;
use crate::session::unix_epoch_ms;

mod caller;
mod terminal_lifetime;
pub use terminal_lifetime::TerminalLifetime;
mod local_request_metadata;

pub use caller::relay_connection_class;
pub use caller::{caller_user_id, command_caller_user_id};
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
    pub terminal_lifetime: Option<TerminalLifetime>,
    #[serde(skip)]
    pub same_computer: bool,
    #[serde(skip)]
    pub forwarded_assistant_origin: Option<String>,
    /// An agent on another of the owner's kernels sent this through its gateway. `None`: not forwarded for an agent.
    #[serde(skip)]
    pub forwarded_for_agent: Option<ForwardedAgent>,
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

/// The agent a request was forwarded for, as its own kernel describes it (row 1936).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForwardedAgent {
    InChariox {
        kernel: String,
        grant_id: String,
        /// Its kernel vouches that the person asked in its current turn.
        person_asked: bool,
        /// `OnBehalfOf.owners_consent`.
        owners_consent: Option<bool>,
    },
    /// It runs outside Chariox and has no turn there: it came in with an access grant.
    OutsideChariox {
        /// The name its kernel's word about that grant is kept under here (`OnBehalfOf::requester`).
        requester: String,
        owners_consent: Option<bool>,
    },
}

impl ForwardedAgent {
    /// The owner accepted it on its own kernel, and that kernel says so.
    pub fn is_accepted_outside_agent(&self) -> bool {
        matches!(
            self,
            Self::OutsideChariox {
                owners_consent: Some(true),
                ..
            }
        )
    }

    pub fn of(on_behalf_of: &crate::local::OnBehalfOf) -> Self {
        let in_chariox = [crate::boundary_constants::REACH_PREFIX, "sudo:"]
            .iter()
            .any(|prefix| on_behalf_of.grant_id.starts_with(prefix));
        if !in_chariox {
            return Self::OutsideChariox {
                requester: on_behalf_of.requester(),
                owners_consent: on_behalf_of.owners_consent,
            };
        }
        Self::InChariox {
            kernel: on_behalf_of.origin_kernel.clone(),
            grant_id: on_behalf_of.grant_id.clone(),
            person_asked: on_behalf_of.person_asked,
            owners_consent: on_behalf_of.owners_consent,
        }
    }
}

/// How the connected service begins the name of a browser that the person's phone signed in.
pub const LET_IN_BY_PHONE: &str = "phone-browser:";

impl KernelCaller {
    /// The name the connection was admitted with decides: `caller_id` can carry the name of the
    /// agent a gateway forwards for, which that agent's machine chooses.
    pub fn let_in_by_phone(&self) -> bool {
        self.caller_kind == KernelCallerKind::RemoteClient
            && self
                .client_id
                .as_deref()
                .unwrap_or(&self.caller_id)
                .starts_with(LET_IN_BY_PHONE)
    }
}

impl KernelCommand {
    /// Whether an agent, inside or outside a Room or on another machine through its gateway, asked
    /// for this, not the person from a client of theirs.
    pub fn is_from_an_agent(&self) -> bool {
        self.forwarded_for_agent.is_some()
            || self
                .caller
                .connection_class
                .is_some_and(crate::local::KernelConnectionClass::is_agent)
            || self
                .caller
                .metaagent_id
                .as_deref()
                .is_some_and(|id| !id.trim().is_empty())
    }

    pub fn external_grant_id(&self) -> Option<String> {
        // A request a gateway forwards for an external agent names no grant of this kernel.
        ((self.caller.connection_class == Some(crate::local::KernelConnectionClass::ExternalAgent)
            && self.caller.caller_kind != KernelCallerKind::RemoteClient)
            || (self.caller.connection_class
                == Some(crate::local::KernelConnectionClass::KernelAgent)
                && self.caller.caller_id.starts_with("sudo:")))
        .then(|| self.caller.caller_id.clone())
    }

    /// The user an agent acts for, when an agent sent this command; `None` for everyone else.
    pub fn agent_user(&self) -> Option<String> {
        matches!(
            self.caller.connection_class,
            Some(
                crate::local::KernelConnectionClass::ExternalAgent
                    | crate::local::KernelConnectionClass::KernelAgent
            )
        )
        .then(|| command_caller_user_id(self))
    }

    /// A command a kernel owner's Room agent sent through its reach tools.
    pub fn reach_caller_id(&self) -> Option<String> {
        (self.caller.connection_class == Some(crate::local::KernelConnectionClass::KernelAgent)
            && self
                .caller
                .caller_id
                .starts_with(crate::boundary_constants::REACH_PREFIX))
        .then(|| self.caller.caller_id.clone())
    }

    /// A command an elevated provider turn submitted through its sudo grant.
    pub fn is_sudo_command(&self) -> bool {
        self.external_grant_id()
            .is_some_and(|id| id.starts_with("sudo:") && self.causation_id.as_deref() == Some(&id))
    }

    /// A command another kernel of the owner forwarded for an agent under its live `/sudo` there.
    pub fn is_forwarded_sudo(&self) -> bool {
        self.caller.connection_class == Some(crate::local::KernelConnectionClass::ExternalAgent)
            && self.caller.caller_id.starts_with("sudo:")
    }

    pub fn durable_operation_id(&self, suffix: Option<&str>) -> String {
        match suffix {
            Some(suffix) => format!("{}:{suffix}", self.command_id),
            None => self.command_id.clone(),
        }
    }

    pub fn durable_request_fingerprint(&self) -> String {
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
            forwarded_assistant_origin: None,
            forwarded_for_agent: None,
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
pub fn receipt_payload(payload: &Value) -> Value {
    let mut payload = payload.clone();
    if let Some(Value::Object(steer)) = payload.get_mut("SteerActivePrompt") {
        steer.remove("attachment_id");
    }
    payload
}

pub fn receipt_attachment_id(command: &KernelCommand) -> Option<String> {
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
            command: crate::local::DeviceCommand::SignIns(sign_ins),
        }) => {
            use crate::local::SignInsCommand as S;
            // A code that still waits, and the PIN, stay out of every record.
            let action = match sign_ins {
                S::Status {} => "status",
                S::ShowCode { .. } => "show_code",
                S::Approve { .. } => "approve",
                S::Refuse { .. } => "refuse",
                S::Allow { .. } => "allow",
                S::Disallow {} => "disallow",
                S::SignOut { .. } => "sign_out",
            };
            serde_json::json!({
                "Device": { "command": { "op": "sign_ins", "action": action } }
            })
        }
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
        LocalDaemonRequest::PersonContacts(request) => serde_json::json!({
            "PersonContacts": { "command": request.command.without_contact() }
        }),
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
        _ => serde_json::to_value(request).unwrap_or(Value::Null),
    }
}
