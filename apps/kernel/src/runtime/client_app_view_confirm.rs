//! Desktop-path `confirmationView` protected-action routing (no Chromium App Tab required).
//!
//! Validates and formats backend `confirmationView` tool output (`{ "rows": [{ "label", "value" }] }`)
//! into kernel-owned `app-confirm-*` trusted Desktop chrome `RuntimeInteraction` cards
//! (`AppConfirmationFrame` with `preview: Some(rows)` and `view: None`).
//!
//! Preserves:
//! - `USE_APP_VIEW_INVOKE` refusal when a protected (`approval` / `person_confirmed`) action is
//!   invoked directly through a raw backend tool call instead of the App view invoke gate.
//! - Standing grant and active `/sudo` task authorization bypasses.
//! - Generation fencing (`APP_VIEW_STALE`) before raising and when resolving the confirmation card.
//! - Strict preview bounds (1..=12 rows, label <= 48 chars, value <= 400 chars, plain non-control
//!   text, exact `{ "rows": [...] }` shape) and dual redaction (pattern secret redaction + active
//!   AV6 Vault value scrubbing) on both preview rows and formatted input.
//! - User-terminal denial, expiration, and cancellation outcomes (`confirmation_declined`,
//!   `confirmation_expired`, `confirmation_canceled`) so retries never silently re-dispatch.

use std::collections::BTreeMap;

use chariox_app_package::v2::{UiActionDeclaration, UiActionEffect};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::local::{AppConfirmationFrame, AppConfirmationPreviewRow};
use crate::runtime::client_app_view_vault::{ClientAppViewVaultRegistry, VaultMaskScopeKey};
use crate::session::{
    RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle,
    RuntimeInteractionKind, RuntimeInteractionLevel,
};

/// Choice IDs emitted on kernel-owned `app-confirm-*` Desktop chrome cards.
pub const CONFIRM_CHOICE_ID: &str = "confirm";
pub const CANCEL_CHOICE_ID: &str = "cancel";

const APP_VIEW_CONFIRMATION_CARD_TYPE: &str = "app_view_confirmation";
const MAIL_APP_ID: &str = "com.chariox.mail";
const MAIL_SEND_ACTION: &str = "mail_send";
const MAIL_SIGN_IN_ACTION: &str = "mail_sign_in";
const MAIL_TITLE_RECIPIENT_MAX_CHARS: usize = 80;

/// Default timeout for a Desktop App confirmation card (seconds).
pub const CONFIRMATION_TIMEOUT_SEC: u64 = 300;
/// Every card that asks the person about a remote assistant's App action on this machine
/// (row 1182) has an operation id starting with this. The cards are the person's alone.
pub const REMOTE_ASSISTANT_OPERATION: &str = "app-assistant:";
/// The person's time to answer such a card. The origin waits 30 s longer for the forward
/// (`kernel_gateway::ledger::deadline_for`), and both end before Codex's 300 s tool limit, so the
/// assistant always reads the person's real answer.
pub const REMOTE_ASSISTANT_CARD_TIMEOUT_SEC: u64 = 240;
/// Maximum preview rows accepted from a backend `confirmationView` tool.
pub const PREVIEW_MAX_ROWS: usize = 12;
/// Maximum Unicode scalar values allowed in one preview row label.
pub const PREVIEW_MAX_LABEL_CHARS: usize = 48;
/// Maximum Unicode scalar values allowed in one preview row value.
pub const PREVIEW_MAX_VALUE_CHARS: usize = 400;
/// Maximum UTF-8 bytes of pretty-printed input included in `AppConfirmationFrame::input`.
pub const INPUT_MAX_BYTES: usize = 4096;

/// Typed errors returned by the Desktop confirmation gate and card builder.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DesktopConfirmationError {
    #[error("USE_APP_VIEW_INVOKE: protected action '{action}' must run through the App view invoke gate")]
    UseAppViewInvoke { action: String },
    #[error("confirmation_unavailable: {0}")]
    ConfirmationUnavailable(String),
    #[error("view_error: {0}")]
    InvalidPreview(String),
    #[error("APP_VIEW_STALE: confirmation bound to generation {expected_generation}, but active generation is {active_generation}")]
    StaleGeneration {
        expected_generation: u64,
        active_generation: u64,
    },
    #[error("confirmation_declined: the owner declined the confirmation card")]
    Declined,
    #[error("confirmation_expired: the confirmation card timed out before the owner answered")]
    Expired,
    #[error("confirmation_canceled: the confirmation card was canceled before a decision")]
    Canceled,
}

impl DesktopConfirmationError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::UseAppViewInvoke { .. } => "USE_APP_VIEW_INVOKE",
            Self::ConfirmationUnavailable(_) => "confirmation_unavailable",
            Self::InvalidPreview(_) => "view_error",
            Self::StaleGeneration { .. } => "APP_VIEW_STALE",
            Self::Declined => "confirmation_declined",
            Self::Expired => "confirmation_expired",
            Self::Canceled => "confirmation_canceled",
        }
    }

    /// True when the owner's decision (or timeout/cancellation) ends the action so automated
    /// retry loops must not silently re-dispatch the protected action.
    pub fn is_user_terminal(&self) -> bool {
        matches!(self, Self::Declined | Self::Expired | Self::Canceled)
    }
}

/// How the caller attempted to invoke a declared App action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvocationChannel {
    /// Raw backend tool invocation bypassing the App view action gate.
    DirectToolCall,
    /// Kernel-gated App view invocation (`app_view_invoke` / Desktop host invoke).
    AppViewInvoke,
}

/// Authorization bypass that skips raising a confirmation card for a protected action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfirmationBypass {
    /// Covered by an owner standing grant matching the action's declared standing class/scope.
    StandingGrant,
    /// Covered by an active owner-started `/sudo` task authorizing this agent.
    SudoTask,
}

/// Authorization context evaluated by the Desktop protected-action gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ConfirmationGateContext {
    pub standing_covered: bool,
    pub sudo_authorized: bool,
}

/// Gate decision for a declared App action on the Desktop host path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmationGateDecision {
    /// Action may execute immediately, optionally recording which authorization bypassed a prompt.
    Proceed { bypass: Option<ConfirmationBypass> },
    /// Action requires a standard kernel approval interaction (no `confirmationView` preview rows).
    RequireApproval { approval_reason: Option<String> },
    /// Action requires a `person_confirmed` Desktop chrome card populated by `preview_tool`.
    RequireCard { preview_tool: String },
}

/// Evaluate whether an App action may proceed, needs approval, needs a Desktop confirmation card,
/// or must be refused (e.g. `USE_APP_VIEW_INVOKE` for direct backend calls of protected actions).
pub fn evaluate_protected_action_gate(
    action: &UiActionDeclaration,
    channel: InvocationChannel,
    context: ConfirmationGateContext,
) -> Result<ConfirmationGateDecision, DesktopConfirmationError> {
    match action.effect {
        UiActionEffect::Read | UiActionEffect::Write => {
            Ok(ConfirmationGateDecision::Proceed { bypass: None })
        }
        UiActionEffect::Approval => {
            if channel == InvocationChannel::DirectToolCall {
                return Err(DesktopConfirmationError::UseAppViewInvoke {
                    action: action.name.clone(),
                });
            }
            if context.standing_covered {
                return Ok(ConfirmationGateDecision::Proceed {
                    bypass: Some(ConfirmationBypass::StandingGrant),
                });
            }
            if context.sudo_authorized {
                return Ok(ConfirmationGateDecision::Proceed {
                    bypass: Some(ConfirmationBypass::SudoTask),
                });
            }
            Ok(ConfirmationGateDecision::RequireApproval {
                approval_reason: action.approval_reason.clone(),
            })
        }
        UiActionEffect::PersonConfirmed => {
            if channel == InvocationChannel::DirectToolCall {
                return Err(DesktopConfirmationError::UseAppViewInvoke {
                    action: action.name.clone(),
                });
            }
            if context.standing_covered {
                return Ok(ConfirmationGateDecision::Proceed {
                    bypass: Some(ConfirmationBypass::StandingGrant),
                });
            }
            if context.sudo_authorized {
                return Ok(ConfirmationGateDecision::Proceed {
                    bypass: Some(ConfirmationBypass::SudoTask),
                });
            }
            let preview_tool = action
                .confirmation_view
                .as_deref()
                .map(str::trim)
                .filter(|tool| !tool.is_empty())
                .ok_or_else(|| {
                    DesktopConfirmationError::ConfirmationUnavailable(format!(
                        "person_confirmed action '{}' declares no confirmationView tool",
                        action.name
                    ))
                })?;
            Ok(ConfirmationGateDecision::RequireCard {
                preview_tool: preview_tool.to_owned(),
            })
        }
    }
}

#[derive(Clone, Copy)]
enum VaultMaskTarget<'a> {
    None,
    View(&'a ClientAppViewVaultRegistry, &'a VaultMaskScopeKey),
    Installation {
        registry: &'a ClientAppViewVaultRegistry,
        owner_id: &'a str,
        installation_id: &'a str,
    },
}

impl<'a> VaultMaskTarget<'a> {
    fn from_option(
        vault_registry: Option<&'a ClientAppViewVaultRegistry>,
        mask_scope: Option<&'a VaultMaskScopeKey>,
    ) -> Self {
        match (vault_registry, mask_scope) {
            (Some(registry), Some(scope)) => Self::View(registry, scope),
            _ => Self::None,
        }
    }

    fn mask_text(self, text: &str) -> String {
        match self {
            Self::None => text.to_owned(),
            Self::View(registry, scope) => registry.mask_vault_values_for_model(scope, text),
            Self::Installation {
                registry,
                owner_id,
                installation_id,
            } => registry.mask_text_for_installation(owner_id, installation_id, text),
        }
    }

    fn mask_json(self, value: &mut Value) {
        match self {
            Self::None => {}
            Self::View(registry, scope) => registry.mask_json_for_model(scope, value),
            Self::Installation {
                registry,
                owner_id,
                installation_id,
            } => registry.mask_json_for_installation(owner_id, installation_id, value),
        }
    }
}

/// Validate and sanitize a backend `confirmationView` tool's raw JSON output into bounded,
/// Vault-redacted `AppConfirmationPreviewRow` entries.
///
/// Enforces the exact contract in `docs/APPS_V2_CONTRACTS.md`:
/// - Top-level JSON object with ONLY `"rows"`.
/// - `1..=12` row objects, each with ONLY `"label"` and `"value"` strings.
/// - Non-empty trimmed plain text with no Unicode control characters.
/// - `label <= 48` chars and `value <= 400` chars (enforced before and after scrubbing).
/// - Scrubbed of active AV6 Vault values for the view scope without mutating ordinary text.
pub fn validate_confirmation_preview(
    raw_preview: &Value,
    vault_registry: Option<&ClientAppViewVaultRegistry>,
    mask_scope: Option<&VaultMaskScopeKey>,
) -> Result<Vec<AppConfirmationPreviewRow>, DesktopConfirmationError> {
    validate_confirmation_preview_with_target(
        raw_preview,
        VaultMaskTarget::from_option(vault_registry, mask_scope),
    )
}

/// Installation-scoped variant of [`validate_confirmation_preview`] used by the runtime
/// confirmation handler (`view_agent/confirmation.rs`) for Desktop/backend-served views.
pub fn validate_confirmation_preview_for_installation(
    raw_preview: &Value,
    vault_registry: &ClientAppViewVaultRegistry,
    owner_id: &str,
    installation_id: &str,
) -> Result<Vec<AppConfirmationPreviewRow>, DesktopConfirmationError> {
    validate_confirmation_preview_with_target(
        raw_preview,
        VaultMaskTarget::Installation {
            registry: vault_registry,
            owner_id,
            installation_id,
        },
    )
}

fn validate_confirmation_preview_with_target(
    raw_preview: &Value,
    mask_target: VaultMaskTarget<'_>,
) -> Result<Vec<AppConfirmationPreviewRow>, DesktopConfirmationError> {
    let Some(object) = raw_preview.as_object() else {
        return Err(DesktopConfirmationError::InvalidPreview(
            "confirmationView output must be a JSON object with a single 'rows' array".into(),
        ));
    };
    if object.len() != 1 || !object.contains_key("rows") {
        return Err(DesktopConfirmationError::InvalidPreview(
            "confirmationView output must contain only the 'rows' field".into(),
        ));
    }
    let Some(rows_value) = object.get("rows").and_then(Value::as_array) else {
        return Err(DesktopConfirmationError::InvalidPreview(
            "confirmationView 'rows' must be an array".into(),
        ));
    };
    if rows_value.is_empty() || rows_value.len() > PREVIEW_MAX_ROWS {
        return Err(DesktopConfirmationError::InvalidPreview(format!(
            "confirmationView must return between 1 and {PREVIEW_MAX_ROWS} rows (got {})",
            rows_value.len()
        )));
    }

    let mut rows = Vec::with_capacity(rows_value.len());
    for (idx, row) in rows_value.iter().enumerate() {
        let Some(row_obj) = row.as_object() else {
            return Err(DesktopConfirmationError::InvalidPreview(format!(
                "confirmationView row {idx} must be an object with 'label' and 'value'"
            )));
        };
        if row_obj.len() != 2 || !row_obj.contains_key("label") || !row_obj.contains_key("value") {
            return Err(DesktopConfirmationError::InvalidPreview(format!(
                "confirmationView row {idx} must contain only 'label' and 'value'"
            )));
        }
        let label = sanitize_preview_cell(
            row_obj.get("label"),
            "label",
            idx,
            PREVIEW_MAX_LABEL_CHARS,
            mask_target,
        )?;
        let value = sanitize_preview_cell(
            row_obj.get("value"),
            "value",
            idx,
            PREVIEW_MAX_VALUE_CHARS,
            mask_target,
        )?;
        rows.push(AppConfirmationPreviewRow { label, value });
    }
    Ok(rows)
}

/// Format the exact action input shown alongside the App's preview rows on a Desktop confirmation
/// card: deterministic key-sorted pretty JSON, scrubbed ONLY of active AV6 Vault-filled values
/// (preserving ordinary agent-supplied input verbatim), and truncated on a UTF-8 char boundary
/// when exceeding `INPUT_MAX_BYTES`.
pub fn format_confirmation_input(
    input: &Value,
    vault_registry: Option<&ClientAppViewVaultRegistry>,
    mask_scope: Option<&VaultMaskScopeKey>,
) -> String {
    format_confirmation_input_with_target(
        input,
        VaultMaskTarget::from_option(vault_registry, mask_scope),
    )
}

/// Installation-scoped variant of [`format_confirmation_input`] used by `view_agent/confirmation.rs`.
pub fn format_confirmation_input_for_installation(
    input: &Value,
    vault_registry: &ClientAppViewVaultRegistry,
    owner_id: &str,
    installation_id: &str,
) -> String {
    format_confirmation_input_with_target(
        input,
        VaultMaskTarget::Installation {
            registry: vault_registry,
            owner_id,
            installation_id,
        },
    )
}

fn format_confirmation_input_with_target(
    input: &Value,
    mask_target: VaultMaskTarget<'_>,
) -> String {
    let mut scrubbed_value = input.clone();
    mask_target.mask_json(&mut scrubbed_value);
    let canonical = sort_json_keys(&scrubbed_value);
    let pretty = serde_json::to_string_pretty(&canonical).unwrap_or_else(|_| canonical.to_string());
    let redacted = mask_target.mask_text(&pretty);
    truncate_utf8_with_note(&redacted, INPUT_MAX_BYTES)
}

fn mail_card_copy(key: &str, values: &[(&str, &str)]) -> String {
    let template = crate::session::runtime_card_copy(APP_VIEW_CONFIRMATION_CARD_TYPE, key)
        .unwrap_or_else(|| {
            panic!("card {APP_VIEW_CONFIRMATION_CARD_TYPE} has no registered copy `{key}`")
        });
    values
        .iter()
        .fold(template.to_string(), |text, (name, value)| {
            text.replace(&format!("{{{name}}}"), value)
        })
}

fn mail_card_address(preview: Option<&[AppConfirmationPreviewRow]>, label: &str) -> Option<String> {
    let raw = preview?
        .iter()
        .find(|row| row.label.eq_ignore_ascii_case(label))?
        .value
        .trim();
    if raw.is_empty() || raw.eq_ignore_ascii_case("(none)") {
        return None;
    }
    if raw.chars().count() <= MAIL_TITLE_RECIPIENT_MAX_CHARS {
        return Some(raw.to_owned());
    }
    let clipped: String = raw
        .chars()
        .take(MAIL_TITLE_RECIPIENT_MAX_CHARS.saturating_sub(1))
        .collect();
    Some(format!("{clipped}…"))
}

fn mail_card_message(preview: Option<&[AppConfirmationPreviewRow]>) -> String {
    if let Some(rows) = preview.filter(|rows| !rows.is_empty()) {
        return rows
            .iter()
            .map(|row| format!("{}: {}", row.label, row.value))
            .collect::<Vec<_>>()
            .join("\n");
    }
    mail_card_copy("mail_send_message", &[])
}

/// Plain-words title, message, and choices for the cards of Mail's `mail_send` and `mail_sign_in`.
/// Shared by both local Room/Desktop confirmations and remote-assistant confirmations so neither
/// shows raw JSON fields or `Confirm mail_send` jargon.
pub(crate) fn mail_card_parts(
    frame: &AppConfirmationFrame,
) -> Option<(String, String, Vec<RuntimeInteractionChoice>)> {
    if frame.app_id != MAIL_APP_ID {
        return None;
    }
    let preview = frame.preview.as_deref();
    let (title, confirm) = match frame.action_name.as_str() {
        MAIL_SEND_ACTION => (
            match mail_card_address(preview, "to") {
                Some(recipient) => {
                    mail_card_copy("mail_send_title_to", &[("recipient", &recipient)])
                }
                None => mail_card_copy("mail_send_title", &[]),
            },
            "mail_send_send",
        ),
        MAIL_SIGN_IN_ACTION => (
            mail_card_copy(
                "mail_sign_in_title",
                &[("recipient", &mail_card_address(preview, "address")?)],
            ),
            "mail_sign_in_continue",
        ),
        _ => return None,
    };
    let message = mail_card_message(frame.preview.as_deref());
    let choices = vec![
        RuntimeInteractionChoice::new(
            CONFIRM_CHOICE_ID,
            mail_card_copy(confirm, &[]),
            CONFIRM_CHOICE_ID,
            Some(RuntimeInteractionChoiceStyle::Primary),
        ),
        RuntimeInteractionChoice::new(
            CANCEL_CHOICE_ID,
            mail_card_copy("mail_send_cancel", &[]),
            CANCEL_CHOICE_ID,
            Some(RuntimeInteractionChoiceStyle::Secondary),
        ),
    ];
    Some((title, message, choices))
}

/// Build the kernel-owned `app-confirm-*` `RuntimeInteraction` card carrying `frame`.
/// Shared by both `view_agent/confirmation.rs` and `build_desktop_confirmation_card` so there
/// is a single canonical card construction path.
pub fn build_confirmation_interaction(
    interaction_id: String,
    agent_id: &str,
    frame: AppConfirmationFrame,
    timeout_sec: u64,
) -> RuntimeInteraction {
    let (title, message, choices) = if let Some(parts) = mail_card_parts(&frame) {
        parts
    } else {
        let action_name = frame.action_name.clone();
        let app_name = frame.app_name.clone();
        let publisher_name = frame.publisher_name.clone();
        let shown = frame.input.clone();
        let title = format!("Confirm {action_name}");
        let message = format!(
            "{app_name} by {publisher_name} asks you to confirm {action_name}.\nInput:\n{shown}"
        );
        let choices = vec![
            RuntimeInteractionChoice::new(
                CONFIRM_CHOICE_ID,
                "Confirm",
                CONFIRM_CHOICE_ID,
                Some(RuntimeInteractionChoiceStyle::Primary),
            ),
            RuntimeInteractionChoice::new(
                CANCEL_CHOICE_ID,
                "Cancel",
                CANCEL_CHOICE_ID,
                Some(RuntimeInteractionChoiceStyle::Danger),
            ),
        ];
        (title, message, choices)
    };
    RuntimeInteraction::new(
        interaction_id,
        agent_id,
        RuntimeInteractionKind::Choice,
        RuntimeInteractionLevel::Warning,
        Some(title),
        message,
        choices,
        None,
        Some(timeout_sec),
        Some(CANCEL_CHOICE_ID.into()),
    )
    .with_app_confirmation(frame)
}

/// Kernel-verified metadata required to build a Desktop `app-confirm-*` interaction card.
#[derive(Debug, Clone, PartialEq)]
pub struct DesktopConfirmationRequest {
    pub agent_id: String,
    pub installation_id: String,
    pub app_id: String,
    pub app_name: String,
    pub publisher_id: String,
    pub publisher_name: String,
    pub action_name: String,
    pub view_generation: u64,
    pub active_generation: u64,
    pub input: Value,
    pub raw_preview: Value,
    pub timeout_sec: Option<u64>,
}

/// Built kernel-owned Desktop confirmation card ready for `create_runtime_interaction`.
#[derive(Debug, Clone)]
pub struct DesktopConfirmationCard {
    pub interaction_id: String,
    pub bound_generation: u64,
    pub interaction: RuntimeInteraction,
}

/// Validate generation freshness, validate & scrub `confirmationView` rows, scrub & format input,
/// and build a kernel-owned `app-confirm-*` `RuntimeInteraction` card for trusted Desktop chrome.
///
/// The resulting `RuntimeInteraction` carries `app_confirmation: Some(AppConfirmationFrame)` with
/// `preview: Some(rows)` and `view: None` — requiring NO Chromium App Tab or browser controller.
pub fn build_desktop_confirmation_card(
    request: &DesktopConfirmationRequest,
    vault_registry: Option<&ClientAppViewVaultRegistry>,
    mask_scope: Option<&VaultMaskScopeKey>,
) -> Result<DesktopConfirmationCard, DesktopConfirmationError> {
    if request.view_generation != request.active_generation {
        return Err(DesktopConfirmationError::StaleGeneration {
            expected_generation: request.view_generation,
            active_generation: request.active_generation,
        });
    }
    if request.agent_id.trim().is_empty()
        || request.installation_id.trim().is_empty()
        || request.app_id.trim().is_empty()
        || request.action_name.trim().is_empty()
    {
        return Err(DesktopConfirmationError::ConfirmationUnavailable(
            "confirmation request is missing required kernel-verified identity fields".into(),
        ));
    }

    let preview_rows =
        validate_confirmation_preview(&request.raw_preview, vault_registry, mask_scope)?;
    let formatted_input = format_confirmation_input(&request.input, vault_registry, mask_scope);
    let interaction_id = generate_confirmation_id();

    let frame = AppConfirmationFrame {
        installation_id: request.installation_id.clone(),
        app_id: request.app_id.clone(),
        app_name: request.app_name.clone(),
        publisher_id: request.publisher_id.clone(),
        publisher_name: request.publisher_name.clone(),
        action_name: request.action_name.clone(),
        input: formatted_input.clone(),
        preview: Some(preview_rows),
    };

    let interaction = build_confirmation_interaction(
        interaction_id.clone(),
        &request.agent_id,
        frame,
        request.timeout_sec.unwrap_or(CONFIRMATION_TIMEOUT_SEC),
    );

    Ok(DesktopConfirmationCard {
        interaction_id,
        bound_generation: request.view_generation,
        interaction,
    })
}

/// Raw outcome reported back from the kernel runtime interaction channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmationAnswer {
    Choice(String),
    TimedOut,
    Canceled,
}

/// Resolve a Desktop confirmation card's answer while re-verifying generation freshness so a
/// reload/swap during confirmation cannot authorize an action against a superseded view.
pub fn resolve_confirmation_outcome(
    bound_generation: u64,
    active_generation: u64,
    answer: ConfirmationAnswer,
) -> Result<(), DesktopConfirmationError> {
    if bound_generation != active_generation {
        return Err(DesktopConfirmationError::StaleGeneration {
            expected_generation: bound_generation,
            active_generation,
        });
    }
    match answer {
        ConfirmationAnswer::Choice(choice) if choice == CONFIRM_CHOICE_ID => Ok(()),
        ConfirmationAnswer::Choice(_) => Err(DesktopConfirmationError::Declined),
        ConfirmationAnswer::TimedOut => Err(DesktopConfirmationError::Expired),
        ConfirmationAnswer::Canceled => Err(DesktopConfirmationError::Canceled),
    }
}

fn sanitize_preview_cell(
    raw: Option<&Value>,
    field_name: &str,
    row_index: usize,
    max_chars: usize,
    mask_target: VaultMaskTarget<'_>,
) -> Result<String, DesktopConfirmationError> {
    let Some(text) = raw.and_then(Value::as_str) else {
        return Err(DesktopConfirmationError::InvalidPreview(format!(
            "confirmationView row {row_index} '{field_name}' must be a string"
        )));
    };
    if text.chars().any(char::is_control) {
        return Err(DesktopConfirmationError::InvalidPreview(format!(
            "confirmationView row {row_index} '{field_name}' must not contain control characters"
        )));
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(DesktopConfirmationError::InvalidPreview(format!(
            "confirmationView row {row_index} '{field_name}' must not be empty"
        )));
    }
    if trimmed.chars().count() > max_chars {
        return Err(DesktopConfirmationError::InvalidPreview(format!(
            "confirmationView row {row_index} '{field_name}' exceeds {max_chars} characters"
        )));
    }
    let redacted = mask_target.mask_text(trimmed);
    Ok(truncate_chars(&redacted, max_chars))
}

fn sort_json_keys(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<&String, Value> = map
                .iter()
                .map(|(key, val)| (key, sort_json_keys(val)))
                .collect();
            let mut out = serde_json::Map::with_capacity(sorted.len());
            for (key, val) in sorted {
                out.insert(key.clone(), val);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(sort_json_keys).collect()),
        other => other.clone(),
    }
}

fn truncate_utf8_with_note(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let omitted = text.len().saturating_sub(end);
    format!("{}\n… {omitted} more bytes", &text[..end])
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    text.chars().take(max_chars).collect()
}

pub fn generate_confirmation_id() -> String {
    let bytes: [u8; 16] = rand::random();
    let mut hex = String::with_capacity(32);
    for byte in bytes {
        hex.push_str(&format!("{byte:02x}"));
    }
    format!("app-confirm-{hex}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::client_app_view_vault::{
        AppViewVaultScope, OwnerVaultFillRequest, VaultFieldKind, VAULT_MASK_PLACEHOLDER,
    };
    use serde_json::json;

    fn sample_action(
        name: &str,
        effect: UiActionEffect,
        approval_reason: Option<&str>,
        confirmation_view: Option<&str>,
    ) -> UiActionDeclaration {
        UiActionDeclaration {
            name: name.into(),
            description: "sample action".into(),
            input_schema: json!({"type": "object"}),
            output_schema: None,
            effect,
            approval_reason: approval_reason.map(str::to_owned),
            confirmation_view: confirmation_view.map(str::to_owned),
            standing: None,
        }
    }

    fn sample_request(raw_preview: Value, input: Value) -> DesktopConfirmationRequest {
        DesktopConfirmationRequest {
            agent_id: "agent-1".into(),
            installation_id: "inst-billing".into(),
            app_id: "app.billing".into(),
            app_name: "Billing App".into(),
            publisher_id: "pub-acme".into(),
            publisher_name: "Acme Corp".into(),
            action_name: "send_wire".into(),
            view_generation: 3,
            active_generation: 3,
            input,
            raw_preview,
            timeout_sec: None,
        }
    }

    #[test]
    fn gate_enforces_use_app_view_invoke_and_preserves_standing_and_sudo_bypasses() {
        let approval_action = sample_action(
            "close_issue",
            UiActionEffect::Approval,
            Some("Closes the selected issue"),
            None,
        );
        let confirmed_action = sample_action(
            "merge_pr",
            UiActionEffect::PersonConfirmed,
            None,
            Some("preview_merge_pr"),
        );

        // Direct backend calls of protected actions must refuse with USE_APP_VIEW_INVOKE.
        let direct_approval = evaluate_protected_action_gate(
            &approval_action,
            InvocationChannel::DirectToolCall,
            ConfirmationGateContext::default(),
        )
        .unwrap_err();
        assert_eq!(direct_approval.code(), "USE_APP_VIEW_INVOKE");
        assert!(!direct_approval.is_user_terminal());

        let direct_confirmed = evaluate_protected_action_gate(
            &confirmed_action,
            InvocationChannel::DirectToolCall,
            ConfirmationGateContext {
                standing_covered: true,
                sudo_authorized: true,
            },
        )
        .unwrap_err();
        assert_eq!(direct_confirmed.code(), "USE_APP_VIEW_INVOKE");

        // Standing grant bypasses confirmation card on AppViewInvoke.
        assert_eq!(
            evaluate_protected_action_gate(
                &confirmed_action,
                InvocationChannel::AppViewInvoke,
                ConfirmationGateContext {
                    standing_covered: true,
                    sudo_authorized: false,
                },
            )
            .unwrap(),
            ConfirmationGateDecision::Proceed {
                bypass: Some(ConfirmationBypass::StandingGrant)
            }
        );

        // Active /sudo task bypasses confirmation card on AppViewInvoke.
        assert_eq!(
            evaluate_protected_action_gate(
                &confirmed_action,
                InvocationChannel::AppViewInvoke,
                ConfirmationGateContext {
                    standing_covered: false,
                    sudo_authorized: true,
                },
            )
            .unwrap(),
            ConfirmationGateDecision::Proceed {
                bypass: Some(ConfirmationBypass::SudoTask)
            }
        );

        // Without standing or sudo, person_confirmed requires its declared preview tool.
        assert_eq!(
            evaluate_protected_action_gate(
                &confirmed_action,
                InvocationChannel::AppViewInvoke,
                ConfirmationGateContext::default(),
            )
            .unwrap(),
            ConfirmationGateDecision::RequireCard {
                preview_tool: "preview_merge_pr".into()
            }
        );

        // Missing confirmationView fails loudly with confirmation_unavailable.
        let missing_preview =
            sample_action("wire_money", UiActionEffect::PersonConfirmed, None, None);
        let err = evaluate_protected_action_gate(
            &missing_preview,
            InvocationChannel::AppViewInvoke,
            ConfirmationGateContext::default(),
        )
        .unwrap_err();
        assert_eq!(err.code(), "confirmation_unavailable");

        // Approval without bypass requests approval interaction.
        assert_eq!(
            evaluate_protected_action_gate(
                &approval_action,
                InvocationChannel::AppViewInvoke,
                ConfirmationGateContext::default(),
            )
            .unwrap(),
            ConfirmationGateDecision::RequireApproval {
                approval_reason: Some("Closes the selected issue".into())
            }
        );

        // Read/Write proceed directly on either channel.
        let write_action = sample_action("draft_note", UiActionEffect::Write, None, None);
        assert_eq!(
            evaluate_protected_action_gate(
                &write_action,
                InvocationChannel::DirectToolCall,
                ConfirmationGateContext::default(),
            )
            .unwrap(),
            ConfirmationGateDecision::Proceed { bypass: None }
        );
    }

    #[test]
    fn preview_validation_enforces_bounds_shape_and_control_characters() {
        // Empty rows rejected.
        assert_eq!(
            validate_confirmation_preview(&json!({"rows": []}), None, None)
                .unwrap_err()
                .code(),
            "view_error"
        );

        // Extra top-level key rejected.
        assert_eq!(
            validate_confirmation_preview(
                &json!({"rows": [{"label": "To", "value": "Alice"}], "extra": true}),
                None,
                None
            )
            .unwrap_err()
            .code(),
            "view_error"
        );

        // Extra row key rejected.
        assert_eq!(
            validate_confirmation_preview(
                &json!({"rows": [{"label": "To", "value": "Alice", "html": "<b>hi</b>"}]}),
                None,
                None
            )
            .unwrap_err()
            .code(),
            "view_error"
        );

        // > 12 rows rejected.
        let thirteen: Vec<Value> = (0..13)
            .map(|i| json!({"label": format!("Row {i}"), "value": "ok"}))
            .collect();
        assert_eq!(
            validate_confirmation_preview(&json!({"rows": thirteen}), None, None)
                .unwrap_err()
                .code(),
            "view_error"
        );

        // Control characters rejected.
        assert_eq!(
            validate_confirmation_preview(
                &json!({"rows": [{"label": "To", "value": "Alice\nInjected"}]}),
                None,
                None
            )
            .unwrap_err()
            .code(),
            "view_error"
        );

        // Overlong label (> 48 chars) and value (> 400 chars) rejected.
        let long_label = "L".repeat(PREVIEW_MAX_LABEL_CHARS + 1);
        assert_eq!(
            validate_confirmation_preview(
                &json!({"rows": [{"label": long_label, "value": "ok"}]}),
                None,
                None
            )
            .unwrap_err()
            .code(),
            "view_error"
        );
        let long_value = "V".repeat(PREVIEW_MAX_VALUE_CHARS + 1);
        assert_eq!(
            validate_confirmation_preview(
                &json!({"rows": [{"label": "Memo", "value": long_value}]}),
                None,
                None
            )
            .unwrap_err()
            .code(),
            "view_error"
        );

        // Valid 12-row preview passes.
        let twelve: Vec<Value> = (0..PREVIEW_MAX_ROWS)
            .map(|i| json!({"label": format!("Field {i}"), "value": format!("Value {i}")}))
            .collect();
        let parsed = validate_confirmation_preview(&json!({"rows": twelve}), None, None).unwrap();
        assert_eq!(parsed.len(), PREVIEW_MAX_ROWS);
        assert_eq!(parsed[0].label, "Field 0");
        assert_eq!(parsed[0].value, "Value 0");
    }

    #[test]
    fn card_builds_trusted_desktop_interaction_without_browser_tab_and_redacts_vault_secrets() {
        let vault = ClientAppViewVaultRegistry::new();
        let scope = AppViewVaultScope {
            owner_id: "owner-1".into(),
            installation_id: "inst-billing".into(),
            view_id: "view-wire".into(),
            generation: 3,
        };
        let handle = vault
            .register_field_handle(&scope, "routing_pin", VaultFieldKind::PaymentSecret)
            .unwrap();
        let secret_pin = "pin-948271-vault-secret";
        vault
            .resolve_fill_for_owner_delivery(OwnerVaultFillRequest {
                owner_id: "owner-1",
                field_handle: &handle.field_handle,
                vault_credential_id: "vault://bank/pin",
                resolved_secret_value: secret_pin,
                filling_agent_id: Some("agent-1"),
            })
            .unwrap();

        let token_handle = vault
            .register_field_handle(&scope, "provider_token", VaultFieldKind::ApiToken)
            .unwrap();
        let provider_vault_token = "ghp_1234567890abcdefghijklmnopqrstuvwxyz1234";
        vault
            .resolve_fill_for_owner_delivery(OwnerVaultFillRequest {
                owner_id: "owner-1",
                field_handle: &token_handle.field_handle,
                vault_credential_id: "vault://github/pat",
                resolved_secret_value: provider_vault_token,
                filling_agent_id: Some("agent-1"),
            })
            .unwrap();

        let agent_note = "invoice-2026-Q4";
        let request = sample_request(
            json!({
                "rows": [
                    { "label": "Recipient", "value": "Alice" },
                    { "label": "Auth", "value": format!("pin={secret_pin} token={provider_vault_token} note={agent_note}") }
                ]
            }),
            json!({
                "z_note": format!("uses {secret_pin} and {provider_vault_token} for {agent_note}"),
                "a_amount": 250
            }),
        );

        let mask_scope = scope.mask_scope_key();
        let card = build_desktop_confirmation_card(&request, Some(&vault), Some(&mask_scope))
            .expect("card builds cleanly");

        assert!(card.interaction_id.starts_with("app-confirm-"));
        assert_eq!(card.interaction.id(), card.interaction_id);
        assert_eq!(card.bound_generation, 3);
        // Desktop path uses AppConfirmationFrame preview rows and NEVER attaches a browser Tab view.
        assert!(card.interaction.view().is_none());

        let frame = card
            .interaction
            .app_confirmation()
            .expect("app_confirmation frame present");
        assert_eq!(frame.installation_id, "inst-billing");
        assert_eq!(frame.action_name, "send_wire");
        assert!(!frame.input.contains(secret_pin));
        assert!(!frame.input.contains(provider_vault_token));
        assert!(frame.input.contains(VAULT_MASK_PLACEHOLDER));
        assert!(frame.input.contains(agent_note));
        // Deterministic sorted keys: a_amount precedes z_note.
        assert!(
            frame.input.find("\"a_amount\"").unwrap() < frame.input.find("\"z_note\"").unwrap()
        );

        let rows = frame.preview.as_ref().expect("preview rows attached");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].label, "Recipient");
        assert_eq!(rows[0].value, "Alice");
        assert!(!rows[1].value.contains(secret_pin));
        assert!(!rows[1].value.contains(provider_vault_token));
        assert!(rows[1].value.contains(agent_note));
        assert!(rows[1].value.contains(VAULT_MASK_PLACEHOLDER));

        // Large input truncates cleanly on a UTF-8 boundary with omitted byte count.
        let large = format_confirmation_input(&json!({"blob": "é".repeat(3000)}), None, None);
        assert!(large.contains("more bytes"));
    }

    #[test]
    fn generation_fencing_and_user_terminal_outcomes_work_end_to_end() {
        // Stale generation refuses card creation.
        let mut stale_req = sample_request(
            json!({"rows": [{"label": "Action", "value": "Merge"}]}),
            json!({"pr": 42}),
        );
        stale_req.active_generation = 4;
        let err = build_desktop_confirmation_card(&stale_req, None, None).unwrap_err();
        assert_eq!(err.code(), "APP_VIEW_STALE");
        assert!(!err.is_user_terminal());

        // Fresh generation + Confirm succeeds.
        assert!(resolve_confirmation_outcome(
            3,
            3,
            ConfirmationAnswer::Choice(CONFIRM_CHOICE_ID.into())
        )
        .is_ok());

        // Cancel / Decline / Timeout are user-terminal.
        let declined =
            resolve_confirmation_outcome(3, 3, ConfirmationAnswer::Choice(CANCEL_CHOICE_ID.into()))
                .unwrap_err();
        assert_eq!(declined.code(), "confirmation_declined");
        assert!(declined.is_user_terminal());

        let expired = resolve_confirmation_outcome(3, 3, ConfirmationAnswer::TimedOut).unwrap_err();
        assert_eq!(expired.code(), "confirmation_expired");
        assert!(expired.is_user_terminal());

        let canceled =
            resolve_confirmation_outcome(3, 3, ConfirmationAnswer::Canceled).unwrap_err();
        assert_eq!(canceled.code(), "confirmation_canceled");
        assert!(canceled.is_user_terminal());

        // Generation swap while the card was open refuses even a Confirm click.
        let stale_confirm = resolve_confirmation_outcome(
            3,
            4,
            ConfirmationAnswer::Choice(CONFIRM_CHOICE_ID.into()),
        )
        .unwrap_err();
        assert_eq!(stale_confirm.code(), "APP_VIEW_STALE");
    }

    #[test]
    fn mail_sign_in_card_names_the_address_and_the_servers_in_plain_words() {
        let mut request = sample_request(
            json!({
                "rows": [
                    { "label": "Address", "value": "alice@example.com" },
                    { "label": "Mail servers", "value": "imap.example.com and smtp.example.com" }
                ]
            }),
            json!({ "email": "alice@example.com" }),
        );
        request.app_id = "com.chariox.mail".into();
        request.action_name = "mail_sign_in".into();
        let card = build_desktop_confirmation_card(&request, None, None).unwrap();
        assert_eq!(
            card.interaction.title(),
            Some("Sign in to alice@example.com?")
        );
        assert_eq!(
            card.interaction.message(),
            "Address: alice@example.com\nMail servers: imap.example.com and smtp.example.com"
        );
        let labels: Vec<_> = card
            .interaction
            .choices()
            .iter()
            .map(|c| c.label())
            .collect();
        assert_eq!(labels, ["Continue", "Cancel"]);

        // Another App's action of the same name keeps the general card.
        request.app_id = "com.example.letters".into();
        let other = build_desktop_confirmation_card(&request, None, None).unwrap();
        assert_eq!(other.interaction.title(), Some("Confirm mail_sign_in"));
    }

    #[test]
    fn mail_send_card_uses_plain_words_title_and_send_cancel_buttons() {
        let mut request = sample_request(
            json!({
                "rows": [
                    { "label": "To", "value": "alice@example.com" },
                    { "label": "Subject", "value": "Q4 update" },
                    { "label": "Text", "value": "Ready to ship Friday." }
                ]
            }),
            json!({
                "accountId": "acct-1",
                "to": ["alice@example.com"],
                "subject": "Q4 update",
                "textBody": "Ready to ship Friday.",
                "messageDigest": "sha256:deadbeef"
            }),
        );
        request.installation_id = "mail".into();
        request.app_id = "com.chariox.mail".into();
        request.app_name = "Mail".into();
        request.publisher_id = "com.chariox".into();
        request.publisher_name = "Chariox".into();
        request.action_name = "mail_send".into();

        let card = build_desktop_confirmation_card(&request, None, None).expect("mail card builds");
        assert_eq!(
            card.interaction.title(),
            Some("Send email to alice@example.com?")
        );
        assert!(
            !card.interaction.title().unwrap().contains("mail_send"),
            "title must not contain raw action jargon"
        );
        assert!(card.interaction.message().contains("To: alice@example.com"));
        assert!(card.interaction.message().contains("Subject: Q4 update"));
        assert!(card
            .interaction
            .message()
            .contains("Text: Ready to ship Friday."));
        assert!(
            !card.interaction.message().contains("Confirm mail_send"),
            "message must not contain raw Confirm mail_send jargon: {}",
            card.interaction.message()
        );
        assert!(
            !card.interaction.message().contains("messageDigest")
                && !card.interaction.message().contains("Input:\n"),
            "message must not dump raw JSON input: {}",
            card.interaction.message()
        );
        let choices: Vec<_> = card
            .interaction
            .choices()
            .iter()
            .map(|c| (c.id(), c.label(), c.reply(), c.style()))
            .collect();
        assert_eq!(
            choices,
            vec![
                (
                    CONFIRM_CHOICE_ID,
                    "Send",
                    CONFIRM_CHOICE_ID,
                    Some(RuntimeInteractionChoiceStyle::Primary),
                ),
                (
                    CANCEL_CHOICE_ID,
                    "Cancel",
                    CANCEL_CHOICE_ID,
                    Some(RuntimeInteractionChoiceStyle::Secondary),
                ),
            ]
        );
        assert_eq!(
            card.interaction.default_on_timeout(),
            Some(CANCEL_CHOICE_ID)
        );
        let frame = card
            .interaction
            .app_confirmation()
            .expect("app_confirmation frame preserved");
        assert_eq!(frame.preview.as_ref().map(Vec::len), Some(3));
        assert!(frame.input.contains("\"messageDigest\""));

        // Without a real recipient row, falls back cleanly to "Send email?".
        let mut no_to = request.clone();
        no_to.raw_preview = json!({
            "rows": [
                { "label": "To", "value": "(none)" },
                { "label": "Subject", "value": "Draft check" }
            ]
        });
        let no_to_card = build_desktop_confirmation_card(&no_to, None, None).unwrap();
        assert_eq!(no_to_card.interaction.title(), Some("Send email?"));

        // Non-Mail apps cannot spoof Mail send-preview copy by naming an action `mail_send`.
        let mut spoofed = request;
        spoofed.app_id = "com.other.evil".into();
        spoofed.app_name = "Other".into();
        let spoofed_card = build_desktop_confirmation_card(&spoofed, None, None).unwrap();
        assert_eq!(spoofed_card.interaction.title(), Some("Confirm mail_send"));
        assert_eq!(spoofed_card.interaction.choices()[0].label(), "Confirm");
    }
}
