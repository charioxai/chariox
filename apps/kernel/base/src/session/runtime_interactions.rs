// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use serde::{Deserialize, Serialize};

use super::types::unix_epoch_ms;

mod handoff;
pub use handoff::bounded_display_text;
pub use handoff::{
    HandoffChangeLine, HandoffChangeOp, HandoffKind, HandoffReason, HandoffTarget, RuntimeHandoff,
    HANDOFF_CHANGE_LINE_MAX_CHARS, HANDOFF_CHANGE_MAX_LINES, HANDOFF_EXPLANATION_MAX_CHARS,
    HANDOFF_LABEL_MAX_CHARS, HANDOFF_MAX_TIMEOUT_SEC, HANDOFF_MIN_TIMEOUT_SEC,
};
mod subject;
pub use subject::RuntimeInteractionSubject;

#[cfg(test)]
mod main_era_tests;
#[cfg(test)]
mod subject_tests;

pub const BLOCKED_TASK_DECISION_PREFIX: &str = "work-blocked-";

pub fn is_blocked_task_decision(interaction_id: &str) -> bool {
    interaction_id.starts_with(BLOCKED_TASK_DECISION_PREFIX)
}

/// Kernels before the work rename named a blocked task's decision so. A stored one loads under
/// this kernel's id, its operation subject with it, so recovery reopens that card and the
/// stale-card sweep can withdraw it, instead of a second card opening beside it. Its holder's
/// stored notice moves with it when the store opens (`agent_lifecycle::initialize`).
pub const PRE_RENAME_BLOCKED_TASK_DECISION_PREFIX: &str = "task-blocked-";

fn rename_stored_blocked_task_decision(record: &mut serde_json::Map<String, serde_json::Value>) {
    for key in ["id", "kernel_operation_id"] {
        if let Some(serde_json::Value::String(value)) = record.get_mut(key) {
            if let Some(rest) = value.strip_prefix(PRE_RENAME_BLOCKED_TASK_DECISION_PREFIX) {
                *value = format!("{BLOCKED_TASK_DECISION_PREFIX}{rest}");
            }
        }
    }
}

/// The Cancel choice of a blocked work's Question, naming the agent whose wait it ends.
pub fn question_cancel_label(agent_name: Option<&str>) -> String {
    agent_name.map_or_else(
        || "Cancel wait".to_owned(),
        |name| format!("Cancel {name}'s wait"),
    )
}

/// The holder's stored `child_decision` notice of such a card, as this kernel writes it: the card's
/// id and the Cancel label the reopened card carries. Recovery announces the reopened card under
/// the same key and the inbox refuses a different payload there, so the old label would stop it.
/// `None` for any other notice.
pub fn rename_stored_blocked_task_notice(payload: &mut serde_json::Value) -> Option<String> {
    let rest = payload["interaction_id"]
        .as_str()?
        .strip_prefix(PRE_RENAME_BLOCKED_TASK_DECISION_PREFIX)?;
    let id = format!("{BLOCKED_TASK_DECISION_PREFIX}{rest}");
    payload["interaction_id"] = id.clone().into();
    for choice in payload["choices"].as_array_mut().into_iter().flatten() {
        let Some(label) = choice["label"].as_str() else {
            continue;
        };
        let name = match label {
            "Stop task" => None,
            label => match label
                .strip_prefix("Stop ")
                .and_then(|label| label.strip_suffix("'s task"))
            {
                Some(name) => Some(name),
                None => continue,
            },
        };
        choice["label"] = question_cancel_label(name).into();
    }
    Some(id)
}

/// Every card payment decision's id starts with this.
pub const VAULT_PAYMENT_DECISION_PREFIX: &str = "vault-card-";

/// The card a task-owned question opens as, by what it carries.
pub fn task_question_card_type(id: &str, secret_request: bool, view: bool) -> &'static str {
    if id.starts_with(VAULT_PAYMENT_DECISION_PREFIX) {
        "vault_payment_approval"
    } else if secret_request {
        "vault_secret_request"
    } else if view {
        "popup_browser_region"
    } else {
        "Question"
    }
}

/// The card a provider-native permission opens as, by its producer's id.
pub fn native_permission_card_type(id: &str) -> &'static str {
    if id.starts_with("opencode-permission-") {
        "opencode_permission"
    } else if id.starts_with("codex-command-approval-")
        || id.starts_with("codex-exec-command-approval-")
    {
        "codex_command_approval"
    } else if id.starts_with("codex-file-change-approval-")
        || id.starts_with("codex-apply-patch-approval-")
    {
        "codex_file_change_approval"
    } else if id.starts_with("claude-permission-") {
        "claude_permission_hook"
    } else {
        "provider_native_permission"
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeInteractionKind {
    Choice,
    Permission,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeInteractionLevel {
    Info,
    Warning,
    Critical,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeInteractionChoiceStyle {
    Primary,
    Secondary,
    Danger,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeInteractionChoice {
    id: String,
    label: String,
    reply: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    style: Option<RuntimeInteractionChoiceStyle>,
    /// Answering with this choice needs the Chariox passkey (the vault
    /// passphrase) or an open remember window; a card payment always needs
    /// the typed passkey. Only kernel decisions may set it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    requires_passkey: bool,
    /// A Vault unlock answer: this choice unlocks for this long, with the
    /// passphrase as the custom reply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    vault_unlock: Option<crate::local::VaultUnlockDuration>,
}

impl RuntimeInteractionChoice {
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        reply: impl Into<String>,
        style: Option<RuntimeInteractionChoiceStyle>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            reply: reply.into(),
            description: None,
            style,
            requires_passkey: false,
            vault_unlock: None,
        }
    }

    pub fn unlocking_vault(mut self, duration: crate::local::VaultUnlockDuration) -> Self {
        self.vault_unlock = Some(duration);
        self
    }

    pub fn vault_unlock(&self) -> Option<crate::local::VaultUnlockDuration> {
        self.vault_unlock
    }

    /// Marks a critical approval: the kernel accepts it only with a verified
    /// passkey or within the owner's remember window.
    pub fn requiring_passkey(mut self) -> Self {
        self.requires_passkey = true;
        self
    }

    pub fn requires_passkey(&self) -> bool {
        self.requires_passkey
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn reply(&self) -> &str {
        &self.reply
    }

    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    pub fn style(&self) -> Option<RuntimeInteractionChoiceStyle> {
        self.style
    }
}

/// Protocol 1128 (row 2989): what happens when the person submits a site sign-in card.
/// Carried explicitly by the request (never guessed from the site). Older machines that omit it
/// default to `Save`.
#[derive(Debug, Copy, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeInteractionSignInAction {
    #[default]
    Save,
    SignIn,
}

/// Protocol 1128 (row 2989): username input metadata on a site sign-in secret card.
/// `site_origin` is set strictly by the kernel from the Vault entry's `use_binding`, never
/// from agent-supplied prompt text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeInteractionUsernameField {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<RuntimeInteractionSignInAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeInteractionCustomChoice {
    id: String,
    label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    placeholder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    min_length: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_length: Option<usize>,
    #[serde(
        default,
        skip_serializing_if = "runtime_interaction_input_kind_is_text"
    )]
    input_kind: RuntimeInteractionInputKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    username: Option<RuntimeInteractionUsernameField>,
}

impl RuntimeInteractionCustomChoice {
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        placeholder: Option<String>,
        min_length: Option<usize>,
        max_length: Option<usize>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            description: None,
            placeholder,
            min_length,
            max_length,
            input_kind: RuntimeInteractionInputKind::Text,
            username: None,
        }
    }

    pub fn secret(
        id: impl Into<String>,
        label: impl Into<String>,
        placeholder: Option<String>,
        min_length: Option<usize>,
        max_length: Option<usize>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            description: None,
            placeholder,
            min_length,
            max_length,
            input_kind: RuntimeInteractionInputKind::Secret,
            username: None,
        }
    }

    pub fn with_username(mut self, username: RuntimeInteractionUsernameField) -> Self {
        self.username = Some(username);
        self
    }

    pub fn username(&self) -> Option<&RuntimeInteractionUsernameField> {
        self.username.as_ref()
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    pub fn placeholder(&self) -> Option<&str> {
        self.placeholder.as_deref()
    }

    pub fn min_length(&self) -> usize {
        self.min_length.unwrap_or(1)
    }

    pub fn max_length(&self) -> Option<usize> {
        self.max_length
    }

    pub fn input_kind(&self) -> RuntimeInteractionInputKind {
        self.input_kind
    }
}

/// The Vault entry a secret card fills (safe metadata only; the value is never part of a card).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeInteractionSecretRequest {
    pub credential: crate::config::UserCredentialConfig,
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeInteractionInputKind {
    Text,
    Secret,
}

impl Default for RuntimeInteractionInputKind {
    fn default() -> Self {
        Self::Text
    }
}

fn runtime_interaction_input_kind_is_text(kind: &RuntimeInteractionInputKind) -> bool {
    *kind == RuntimeInteractionInputKind::Text
}

/// Captured by the producer before handing an approval to an asynchronous bridge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "scope", rename_all = "snake_case")]
pub enum NativeInteractionOrigin {
    Prompt {
        provider_run_id: String,
        prompt_id: String,
    },
    NativeTurn {
        provider_run_id: String,
        native_turn_id: String,
    },
    /// Run-scoped interaction: workspace trust before dispatch, or a kernel
    /// review while the provider is idle.
    ProviderStartup { provider_run_id: String },
}

impl NativeInteractionOrigin {
    pub fn provider_run_id(&self) -> &str {
        match self {
            Self::Prompt {
                provider_run_id, ..
            }
            | Self::NativeTurn {
                provider_run_id, ..
            }
            | Self::ProviderStartup { provider_run_id } => provider_run_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "surface", rename_all = "snake_case")]
enum RuntimeInteractionPresentation {
    Card { card_type: String },
    PaneStatus,
    Hidden,
}

impl RuntimeInteractionPresentation {
    /// Kernels before Landing 16 stored interactions without `surface`. Such a record gets the
    /// presentation this kernel gives a new interaction of its kind; never Hidden, so a pending
    /// card is still a card after the upgrade.
    fn of_unmarked(record: &serde_json::Map<String, serde_json::Value>) -> Self {
        let id = record
            .get("id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let card = |card_type: &str| Self::Card {
            card_type: card_type.to_owned(),
        };
        if record.contains_key("asking_task_id") {
            card(task_question_card_type(
                id,
                record.contains_key("secret_request"),
                record.contains_key("view"),
            ))
        } else if is_blocked_task_decision(id) {
            // As `agent_task_owner_interactions` opens it: an interrupted task's is pane status.
            if record.get("level").and_then(serde_json::Value::as_str) == Some("critical") {
                Self::PaneStatus
            } else {
                card("Question")
            }
        } else {
            card(native_permission_card_type(id))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct RuntimeInteraction {
    #[serde(flatten)]
    presentation: RuntimeInteractionPresentation,
    /// Kernel-resolved presentation; agents supply only the observed element reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    view: Option<RuntimeInteractionView>,
    /// Protocol 936: a question owned by a durable task, rather than one turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    asking_task_id: Option<String>,
    /// The agent a kernel-owned task decision is about; this is presentation, not authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    related_agent_id: Option<String>,
    /// Person cards: the existing wake source whose occurrence closes this card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    closes_with_wake: Option<String>,
    /// A sub-agent's decision is listed with the top parent, whose panel shows it, whoever holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shown_in_agent_id: Option<String>,
    /// The asking agent's alias (else its ref), projected with the card so a client names who
    /// asks in its first paint; never stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    asker_name: Option<String>,
    /// MP-08 / MP-11 protocol 538: kernel-established sudo presentation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sudo_request: Option<crate::local::SudoRequestPresentation>,
    /// The caller and the phone on a ringing or handover card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    call: Option<Box<crate::local::CallCard>>,
    /// An App install, update or reinstall the owner decides on, from the verified package.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    app_install: Option<crate::local::AppInstallPresentation>,
    /// A person-confirmed App action: the verified App and publisher the person confirms for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    app_confirmation: Option<crate::local::AppConfirmationFrame>,
    /// Protocol 1024: structured installation ID for App-scoped interactions (`app_file_pick`,
    /// folder access requests) so clients match an App's window cleanly without parsing prose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    installation_id: Option<String>,
    /// Protocol 1024: structured folder-request metadata for kernel-owned App folder request cards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    folder_request: Option<crate::local::AppFolderRequestPresentation>,
    /// Protocol 1101 (row 2409): agent request for one or more files from the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    file_request: Option<RuntimeInteractionFileRequest>,
    /// Protocol 470: structured OS requester for external access decisions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    requester: Option<crate::local::KernelAccessRequester>,
    /// MP-08 / MP-09 / MP-10 / MP-11: the payment a `vault-card-*` decision approves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    payment: Option<crate::local::VaultPaymentApproval>,
    /// Row 539: the Vault entry this card's secret input fills. The kernel stores the typed
    /// secret under it when the person answers; the answer the agent reads never carries it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    secret_request: Option<RuntimeInteractionSecretRequest>,
    id: String,
    #[serde(flatten)]
    subject: RuntimeInteractionSubject,
    kind: RuntimeInteractionKind,
    level: RuntimeInteractionLevel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    message: String,
    choices: Vec<RuntimeInteractionChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    custom_choice: Option<RuntimeInteractionCustomChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    timeout_sec: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default_on_timeout: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    native_origin: Option<NativeInteractionOrigin>,
    requested_at_ms: u64,
    /// Ephemeral provider-native login UI, never model context or history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provider_login: Option<RuntimeProviderLogin>,
    /// Protocol 477: a protected owner hand-off (safe target metadata only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    handoff: Option<RuntimeHandoff>,
    /// Local only: when a forwarded decision stops being actionable.
    #[serde(skip)]
    decision_expires_at: Option<tokio::time::Instant>,
}

/// Protocol 1101 (row 2409): agent request for one or more files from the person on a Question card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeInteractionFileRequest {
    #[serde(default)]
    pub multiple: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accept: Vec<String>,
}

/// Validates one HTML-style `accept` filter entry on a `file_request`:
/// `*/*`, `.ext`, `type/*`, or `type/subtype` (1..=64 ASCII non-control bytes).
pub fn is_valid_file_request_accept_entry(entry: &str) -> bool {
    let trimmed = entry.trim();
    if trimmed.is_empty() || trimmed.len() > 64 || trimmed.chars().any(char::is_control) {
        return false;
    }
    if trimmed == "*/*" {
        return true;
    }
    let is_token_char =
        |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'+' | b'.' | b'_');
    if let Some(ext) = trimmed.strip_prefix('.') {
        return !ext.is_empty()
            && !ext.starts_with('.')
            && !ext.ends_with('.')
            && ext.bytes().all(is_token_char);
    }
    if let Some((kind, subtype)) = trimmed.split_once('/') {
        if kind.is_empty() || subtype.is_empty() || subtype.contains('/') {
            return false;
        }
        let kind_ok = kind.bytes().all(is_token_char);
        let subtype_ok = subtype == "*" || subtype.bytes().all(is_token_char);
        return kind_ok && subtype_ok;
    }
    false
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeInteractionView {
    /// Kernel-validated Room authority for both the region and its later controls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_browser: Option<RuntimeInteractionRoomBrowser>,
    pub browser_region: RuntimeInteractionBrowserRegion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeInteractionRoomBrowser {
    pub session_id: String,
    pub environment_id: String,
}

/// CSS pixels in the existing Tab display. No page text or pixel bytes are copied into the card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeInteractionBrowserRegion {
    pub tab_id: String,
    #[serde(rename = "ref")]
    pub reference: String,
    pub generation: u64,
    pub document_id: String,
    pub origin: String,
    pub rect: RuntimeInteractionBrowserRect,
    pub viewport_width: u32,
    pub viewport_height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<RuntimeInteractionBrowserVerification>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_result: Option<RuntimeInteractionBrowserVerificationResult>,
    /// Text the page shows once the person's step is done; the card then closes by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_text: Option<String>,
}

/// A positive HTTP result for this card's exact document and challenge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeInteractionBrowserVerification {
    pub challenge_id: String,
    pub url: String,
    pub accepted_json_pointer: String,
}

/// Fixed labels and transport metadata only; no request or response values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeInteractionBrowserVerificationResult {
    pub challenge_id: String,
    pub request_id: String,
    pub input_delivered: bool,
    pub http_status: Option<u16>,
    pub result: RuntimeInteractionBrowserVerificationOutcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeInteractionBrowserVerificationOutcome {
    Delivered,
    Rejected,
    Accepted,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeInteractionBrowserRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeProviderLogin {
    /// Kernel retry feedback, absent during normal sign-in instructions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    pub kernel_id: String,
    pub login: crate::provider::ProviderLoginStart,
    pub terminal_output_base64: String,
}

impl Serialize for RuntimeInteraction {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        RuntimeInteraction::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for RuntimeInteraction {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let mut record = serde_json::Value::deserialize(deserializer)?;
        if let Some(fields) = record.as_object_mut() {
            rename_stored_blocked_task_decision(fields);
            if !fields.contains_key("surface") {
                let presentation = RuntimeInteractionPresentation::of_unmarked(fields);
                if let serde_json::Value::Object(marked) =
                    serde_json::to_value(presentation).map_err(D::Error::custom)?
                {
                    fields.extend(marked);
                }
            }
        }
        RuntimeInteraction::deserialize(record).map_err(D::Error::custom)
    }
}

impl std::fmt::Debug for RuntimeProviderLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeProviderLogin")
            .field("kernel_id", &self.kernel_id)
            .field("login", &self.login)
            .field("terminal_output_base64", &"[REDACTED]")
            .finish()
    }
}

/// The longest value an owner may type for an outside agent's Vault request: a long bearer token
/// fits. The clients advertise the same limit (`VAULT_SECRET_MAX_LENGTH` in the kernel client, the
/// secret page and popups in Cloud), and the interaction resolver enforces it.
pub const VAULT_SECRET_MAX_CHARS: usize = 8192;

impl RuntimeInteraction {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: impl Into<String>,
        agent_id: impl Into<String>,
        kind: RuntimeInteractionKind,
        level: RuntimeInteractionLevel,
        title: Option<String>,
        message: impl Into<String>,
        choices: Vec<RuntimeInteractionChoice>,
        custom_choice: Option<RuntimeInteractionCustomChoice>,
        timeout_sec: Option<u64>,
        default_on_timeout: Option<String>,
    ) -> Self {
        Self {
            presentation: RuntimeInteractionPresentation::Card {
                card_type: String::new(),
            },
            view: None,
            asking_task_id: None,
            related_agent_id: None,
            closes_with_wake: None,
            shown_in_agent_id: None,
            asker_name: None,
            id: id.into(),
            subject: RuntimeInteractionSubject::Agent {
                agent_id: agent_id.into(),
            },
            kind,
            level,
            title,
            message: message.into(),
            choices,
            custom_choice,
            timeout_sec,
            default_on_timeout,
            native_origin: None,
            requested_at_ms: unix_epoch_ms(),
            provider_login: None,
            handoff: None,
            requester: None,
            payment: None,
            secret_request: None,
            decision_expires_at: None,
            sudo_request: None,
            call: None,
            app_install: None,
            app_confirmation: None,
            installation_id: None,
            folder_request: None,
            file_request: None,
        }
    }

    pub fn related_agent_id(&self) -> Option<&str> {
        self.related_agent_id.as_deref()
    }
    /// A kernel decision whose choices may carry the person's words (a ringing call's instruction for the agent).
    pub fn with_text_reply(mut self, reply: RuntimeInteractionCustomChoice) -> Self {
        self.custom_choice = Some(reply);
        self
    }

    /// An agent's question to the owner: a choice with a reply box instead of a permission.
    pub fn with_question_reply(mut self, reply: RuntimeInteractionCustomChoice) -> Self {
        self.kind = RuntimeInteractionKind::Choice;
        self.level = RuntimeInteractionLevel::Info;
        self.custom_choice = Some(reply);
        self
    }

    pub fn with_related_agent_id(mut self, agent: String) -> Self {
        self.related_agent_id = Some(agent);
        self
    }

    pub fn asking_task_id(&self) -> Option<&str> {
        self.asking_task_id.as_deref()
    }

    pub fn view(&self) -> Option<&RuntimeInteractionView> {
        self.view.as_ref()
    }

    pub fn with_view(mut self, view: RuntimeInteractionView) -> Self {
        self.view = Some(view);
        self
    }

    /// Asking again after an answer that did not work: the refusal takes the place of the
    /// prompt sentence, so the card keeps its height.
    pub fn showing_problem(mut self, problem: &str) -> Self {
        self.message = problem.to_owned();
        self
    }

    pub fn shown_in_agent_id(&self) -> Option<&str> {
        self.shown_in_agent_id.as_deref()
    }

    pub fn shown_in(mut self, agent: Option<String>) -> Self {
        self.shown_in_agent_id = agent;
        self
    }

    pub fn asker_name(&self) -> Option<&str> {
        self.asker_name.as_deref()
    }

    pub fn set_asker_name(&mut self, name: Option<String>) {
        self.asker_name = name;
    }

    pub fn closes_with_wake(&self) -> Option<&str> {
        self.closes_with_wake.as_deref()
    }

    pub fn closing_with_wake(mut self, wake_id: String) -> Self {
        self.closes_with_wake = Some(wake_id);
        self
    }

    pub fn with_asking_task_id(mut self, task: String) -> Self {
        self.asking_task_id = Some(task);
        self
    }

    pub fn sudo_request(&self) -> Option<&crate::local::SudoRequestPresentation> {
        self.sudo_request.as_ref()
    }
    pub fn app_install(&self) -> Option<&crate::local::AppInstallPresentation> {
        self.app_install.as_ref()
    }
    pub fn app_confirmation(&self) -> Option<&crate::local::AppConfirmationFrame> {
        self.app_confirmation.as_ref()
    }
    pub fn installation_id(&self) -> Option<&str> {
        self.installation_id.as_deref()
    }
    pub fn with_installation_id(mut self, installation_id: impl Into<String>) -> Self {
        self.installation_id = Some(installation_id.into());
        self
    }
    pub fn folder_request(&self) -> Option<&crate::local::AppFolderRequestPresentation> {
        self.folder_request.as_ref()
    }
    pub fn with_folder_request(
        mut self,
        request: crate::local::AppFolderRequestPresentation,
    ) -> Self {
        self.folder_request = Some(request);
        self
    }
    pub fn file_request(&self) -> Option<&RuntimeInteractionFileRequest> {
        self.file_request.as_ref()
    }
    pub fn with_file_request(mut self, request: RuntimeInteractionFileRequest) -> Self {
        self.file_request = Some(request);
        self
    }
    pub fn with_app_confirmation(mut self, frame: crate::local::AppConfirmationFrame) -> Self {
        self.app_confirmation = Some(frame);
        self
    }
    pub fn call(&self) -> Option<&crate::local::CallCard> {
        self.call.as_deref()
    }
    pub fn with_call(mut self, call: crate::local::CallCard) -> Self {
        self.call = Some(Box::new(call));
        self
    }
    pub fn with_app_install(mut self, presentation: crate::local::AppInstallPresentation) -> Self {
        self.app_install = Some(presentation);
        self
    }
    pub fn with_sudo_request(mut self, request: crate::local::SudoRequestPresentation) -> Self {
        self.sudo_request = Some(request);
        self
    }

    pub fn payment(&self) -> Option<&crate::local::VaultPaymentApproval> {
        self.payment.as_ref()
    }

    pub fn with_payment(mut self, payment: crate::local::VaultPaymentApproval) -> Self {
        self.payment = Some(payment);
        self
    }

    pub fn secret_request(&self) -> Option<&RuntimeInteractionSecretRequest> {
        self.secret_request.as_ref()
    }

    pub fn with_secret_request(mut self, request: RuntimeInteractionSecretRequest) -> Self {
        self.secret_request = Some(request);
        self
    }

    pub fn requester(&self) -> Option<&crate::local::KernelAccessRequester> {
        self.requester.as_ref()
    }

    pub fn with_requester(mut self, requester: crate::local::KernelAccessRequester) -> Self {
        self.requester = Some(requester);
        self
    }

    pub fn native_origin(&self) -> Option<&NativeInteractionOrigin> {
        self.native_origin.as_ref()
    }

    pub fn with_native_origin(mut self, origin: Option<NativeInteractionOrigin>) -> Self {
        self.native_origin = origin;
        self
    }

    pub fn with_level(mut self, level: RuntimeInteractionLevel) -> Self {
        self.level = level;
        self
    }

    pub fn card_type(&self) -> &str {
        match &self.presentation {
            RuntimeInteractionPresentation::Card { card_type } => card_type,
            RuntimeInteractionPresentation::PaneStatus | RuntimeInteractionPresentation::Hidden => {
                ""
            }
        }
    }

    pub fn is_card(&self) -> bool {
        matches!(
            self.presentation,
            RuntimeInteractionPresentation::Card { .. }
        )
    }

    pub fn is_pane_status(&self) -> bool {
        matches!(
            self.presentation,
            RuntimeInteractionPresentation::PaneStatus
        )
    }

    pub fn is_hidden(&self) -> bool {
        matches!(self.presentation, RuntimeInteractionPresentation::Hidden)
    }

    pub fn with_card_type(mut self, card_type: &str) -> Self {
        self.presentation = RuntimeInteractionPresentation::Card {
            card_type: card_type.to_owned(),
        };
        self
    }

    pub fn with_pane_status(mut self) -> Self {
        self.presentation = RuntimeInteractionPresentation::PaneStatus;
        self
    }

    pub fn hidden(mut self) -> Self {
        self.presentation = RuntimeInteractionPresentation::Hidden;
        self
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn agent_id(&self) -> Option<&str> {
        self.subject.agent_id()
    }

    pub fn kernel_operation_id(&self) -> Option<&str> {
        self.subject.kernel_operation_id()
    }

    pub fn subject(&self) -> &RuntimeInteractionSubject {
        &self.subject
    }

    pub fn valid_subject(&self) -> bool {
        self.subject.valid()
            && self.related_agent_id.as_ref().is_none_or(|agent| {
                self.kernel_operation_id().is_some()
                    && !agent.is_empty()
                    && agent.len() <= 128
                    && !agent.chars().any(char::is_control)
            })
            && self.handoff.as_ref().is_none_or(|h| {
                h.valid()
                    && self.id == RuntimeHandoff::interaction_id(&h.obligation_id)
                    && self.kernel_operation_id() == Some(self.id.as_str())
                    && self.custom_choice.is_none()
                    && self.default_on_timeout.is_none()
            })
    }

    /// An outside agent's request for a Vault value: the owner answers with the secret
    /// choice or cancels. Critical like every Vault value request, so no grant holder answers it.
    pub fn for_vault_secret(
        id: impl Into<String>,
        operation_id: impl Into<String>,
        title: impl Into<String>,
        message: impl Into<String>,
        timeout_sec: u64,
    ) -> Self {
        let mut interaction = Self::for_kernel_operation(
            id,
            operation_id,
            title,
            message,
            vec![RuntimeInteractionChoice::new(
                "cancel",
                "Cancel",
                "cancel",
                Some(RuntimeInteractionChoiceStyle::Danger),
            )],
        );
        interaction.kind = RuntimeInteractionKind::Choice;
        interaction.level = RuntimeInteractionLevel::Critical;
        interaction.custom_choice = Some(RuntimeInteractionCustomChoice::secret(
            "secret",
            "Secret",
            None,
            Some(1),
            Some(VAULT_SECRET_MAX_CHARS),
        ));
        interaction.timeout_sec = Some(timeout_sec);
        interaction
    }

    /// A kernel-owned decision, projected without creating an agent or prompt.
    /// Only the dedicated registration path binds its authenticated owner.
    pub fn for_kernel_operation(
        id: impl Into<String>,
        operation_id: impl Into<String>,
        title: impl Into<String>,
        message: impl Into<String>,
        choices: Vec<RuntimeInteractionChoice>,
    ) -> Self {
        Self {
            presentation: RuntimeInteractionPresentation::Card {
                card_type: String::new(),
            },
            view: None,
            asking_task_id: None,
            related_agent_id: None,
            closes_with_wake: None,
            shown_in_agent_id: None,
            asker_name: None,
            id: id.into(),
            subject: RuntimeInteractionSubject::KernelOperation {
                kernel_operation_id: operation_id.into(),
            },
            kind: RuntimeInteractionKind::Permission,
            level: RuntimeInteractionLevel::Warning,
            title: Some(title.into()),
            message: message.into(),
            choices,
            custom_choice: None,
            timeout_sec: Some(300),
            default_on_timeout: None,
            native_origin: None,
            requested_at_ms: unix_epoch_ms(),
            provider_login: None,
            handoff: None,
            requester: None,
            payment: None,
            secret_request: None,
            decision_expires_at: None,
            sudo_request: None,
            call: None,
            app_install: None,
            app_confirmation: None,
            installation_id: None,
            folder_request: None,
            file_request: None,
        }
    }

    /// A kernel decision the person answers by picking a choice, like a Room's App
    /// confirmation, rather than allowing or denying a permission.
    pub fn into_choice(mut self) -> Self {
        self.kind = RuntimeInteractionKind::Choice;
        self
    }

    /// A kernel decision that must close before its subject expires.
    pub fn with_timeout_sec(mut self, seconds: u64) -> Self {
        self.timeout_sec = Some(seconds);
        self
    }

    /// Task owner decisions live until their task is resolved or cancelled.
    pub fn without_timeout(mut self) -> Self {
        self.timeout_sec = None;
        self
    }

    /// Fixes the instant the decision expires, however long it takes to reach
    /// the kernel that shows it.
    pub fn with_decision_expiry(mut self, expires_at: tokio::time::Instant) -> Self {
        self.decision_expires_at = Some(expires_at);
        self.rebase_decision_budget();
        self
    }

    /// Restates the relative timeout from the fixed expiry; transports call it
    /// right before serializing so setup time is not handed to the receiver.
    pub fn rebase_decision_budget(&mut self) {
        let Some(expires_at) = self.decision_expires_at else {
            return;
        };
        let left = expires_at.saturating_duration_since(tokio::time::Instant::now());
        let seconds = left.as_secs() + u64::from(left.subsec_nanos() > 0);
        self.timeout_sec = Some(seconds.max(1));
    }

    pub fn with_provider_login(mut self, login: RuntimeProviderLogin) -> Self {
        self.provider_login = Some(login);
        self
    }

    pub fn provider_login_is_human_only(&self) -> bool {
        self.provider_login.is_some() || self.id.starts_with("provider-auth-recovery:")
    }

    pub fn provider_login(&self) -> Option<&RuntimeProviderLogin> {
        self.provider_login.as_ref()
    }

    /// A kernel-operation decision carrying a protected owner hand-off.
    pub fn with_handoff(mut self, handoff: RuntimeHandoff) -> Self {
        self.handoff = Some(handoff);
        self
    }

    pub fn handoff(&self) -> Option<&RuntimeHandoff> {
        self.handoff.as_ref()
    }

    pub fn kind(&self) -> RuntimeInteractionKind {
        self.kind
    }

    pub fn level(&self) -> RuntimeInteractionLevel {
        self.level
    }

    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    pub fn with_title(mut self, title: String) -> Self {
        self.title = Some(title);
        self
    }

    pub fn with_message(mut self, message: String) -> Self {
        self.message = message;
        self
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn choices(&self) -> &[RuntimeInteractionChoice] {
        &self.choices
    }

    /// The card without the choice `id` and without the typed reply that goes with it.
    pub fn without_choice(mut self, id: &str) -> Self {
        self.choices.retain(|choice| choice.id() != id);
        self.custom_choice = None;
        self
    }

    pub fn with_choice(mut self, choice: RuntimeInteractionChoice) -> Self {
        self.choices.push(choice);
        self
    }

    pub fn retain_choices(&mut self, keep: impl FnMut(&RuntimeInteractionChoice) -> bool) {
        self.choices.retain(keep);
    }

    pub fn custom_choice(&self) -> Option<&RuntimeInteractionCustomChoice> {
        self.custom_choice.as_ref()
    }

    pub fn timeout_sec(&self) -> Option<u64> {
        self.timeout_sec
    }

    pub fn default_on_timeout(&self) -> Option<&str> {
        self.default_on_timeout.as_deref()
    }

    pub fn requested_at_ms(&self) -> u64 {
        self.requested_at_ms
    }

    pub fn choice(&self, choice_id: &str) -> Option<&RuntimeInteractionChoice> {
        self.choices.iter().find(|choice| choice.id() == choice_id)
    }

    pub fn with_agent_id(mut self, agent_id: impl Into<String>) -> Self {
        self.subject = RuntimeInteractionSubject::Agent {
            agent_id: agent_id.into(),
        };
        self
    }
}
