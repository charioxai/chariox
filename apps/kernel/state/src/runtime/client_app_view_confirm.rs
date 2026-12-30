//! The card for an App's action the person is asked about: what it says, its choices, and the
//! App's preview rows (`confirmationView` answers `{ "rows": [{ "label", "value" }] }`).
//!
//! Preview bounds: 1..=12 rows, label <= 48 chars, value <= 400 chars, plain text without control
//! characters, exactly `{ "rows": [...] }`. Values filled from the Vault are masked in the rows
//! and in the input the card shows.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::local::{AppConfirmationFrame, AppConfirmationPreviewRow, AppConfirmationTimeRange};
use crate::runtime::client_app_view_vault::{ClientAppViewVaultRegistry, VaultMaskScopeKey};
use crate::session::{
    RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle,
    RuntimeInteractionKind, RuntimeInteractionLevel,
};

/// The answers of the card, on every client.
pub const CONFIRM_CHOICE_ID: &str = "confirm";
/// Yes, and no card for this agent the next time.
pub const ALWAYS_CHOICE_ID: &str = "always";
pub const CANCEL_CHOICE_ID: &str = "cancel";

const APP_VIEW_CONFIRMATION_CARD_TYPE: &str = "app_view_confirmation";
const MAIL_APP_ID: &str = "com.chariox.mail";
const MAIL_SEND_ACTION: &str = "mail_send";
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

/// A preview outside the bounds of a card.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("view_error: {0}")]
pub struct InvalidPreview(String);

impl InvalidPreview {
    pub fn code(&self) -> &'static str {
        "view_error"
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
) -> Result<Vec<AppConfirmationPreviewRow>, InvalidPreview> {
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
) -> Result<Vec<AppConfirmationPreviewRow>, InvalidPreview> {
    validate_confirmation_preview_with_target(
        raw_preview,
        VaultMaskTarget::Installation {
            registry: vault_registry,
            owner_id,
            installation_id,
        },
    )
}

/// Maximum epoch millisecond supported by JavaScript `Date` (matches App runtime range checks).
const TIME_RANGE_MAX_MS: i64 = 8_640_000_000_000_000;
const DAY_MS: i64 = 86_400_000;

fn validate_preview_time_range(
    raw: &Value,
    row_index: usize,
) -> Result<AppConfirmationTimeRange, InvalidPreview> {
    let Some(obj) = raw.as_object() else {
        return Err(InvalidPreview(format!(
            "confirmationView row {row_index} 'timeRange' must be an object with 'startMs' and 'endMs'"
        )));
    };
    if !obj
        .keys()
        .all(|k| matches!(k.as_str(), "startMs" | "endMs" | "allDay"))
    {
        return Err(InvalidPreview(format!(
            "confirmationView row {row_index} 'timeRange' must contain only 'startMs', 'endMs', and optional 'allDay'"
        )));
    }
    let Some(start_ms) = obj.get("startMs").and_then(Value::as_i64) else {
        return Err(InvalidPreview(format!(
            "confirmationView row {row_index} 'timeRange.startMs' must be an integer timestamp"
        )));
    };
    let Some(end_ms) = obj.get("endMs").and_then(Value::as_i64) else {
        return Err(InvalidPreview(format!(
            "confirmationView row {row_index} 'timeRange.endMs' must be an integer timestamp"
        )));
    };
    if !(0..=TIME_RANGE_MAX_MS).contains(&start_ms) || !(0..=TIME_RANGE_MAX_MS).contains(&end_ms) {
        return Err(InvalidPreview(format!(
            "confirmationView row {row_index} 'timeRange' timestamps are out of range"
        )));
    }
    if end_ms <= start_ms {
        return Err(InvalidPreview(format!(
            "confirmationView row {row_index} 'timeRange' endMs must be after startMs"
        )));
    }
    let all_day = match obj.get("allDay") {
        None => false,
        Some(value) => value.as_bool().ok_or_else(|| {
            InvalidPreview(format!(
                "confirmationView row {row_index} 'timeRange.allDay' must be a boolean"
            ))
        })?,
    };
    if all_day && (start_ms % DAY_MS != 0 || end_ms % DAY_MS != 0) {
        return Err(InvalidPreview(format!(
            "confirmationView row {row_index} allDay 'timeRange' requires whole UTC days"
        )));
    }
    Ok(AppConfirmationTimeRange {
        start_ms,
        end_ms,
        all_day,
    })
}

fn validate_confirmation_preview_with_target(
    raw_preview: &Value,
    mask_target: VaultMaskTarget<'_>,
) -> Result<Vec<AppConfirmationPreviewRow>, InvalidPreview> {
    let Some(object) = raw_preview.as_object() else {
        return Err(InvalidPreview(
            "confirmationView output must be a JSON object with a single 'rows' array".into(),
        ));
    };
    if object.len() != 1 || !object.contains_key("rows") {
        return Err(InvalidPreview(
            "confirmationView output must contain only the 'rows' field".into(),
        ));
    }
    let Some(rows_value) = object.get("rows").and_then(Value::as_array) else {
        return Err(InvalidPreview(
            "confirmationView 'rows' must be an array".into(),
        ));
    };
    if rows_value.is_empty() || rows_value.len() > PREVIEW_MAX_ROWS {
        return Err(InvalidPreview(format!(
            "confirmationView must return between 1 and {PREVIEW_MAX_ROWS} rows (got {})",
            rows_value.len()
        )));
    }

    let mut rows = Vec::with_capacity(rows_value.len());
    for (idx, row) in rows_value.iter().enumerate() {
        let Some(row_obj) = row.as_object() else {
            return Err(InvalidPreview(format!(
                "confirmationView row {idx} must be an object with 'label' and 'value'"
            )));
        };
        if !row_obj.contains_key("label")
            || !row_obj.contains_key("value")
            || !row_obj
                .keys()
                .all(|k| matches!(k.as_str(), "label" | "value" | "timeRange"))
        {
            return Err(InvalidPreview(format!(
                "confirmationView row {idx} must contain only 'label', 'value', and optional 'timeRange'"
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
        let time_range = match row_obj.get("timeRange") {
            None | Some(Value::Null) => None,
            Some(raw_range) => Some(validate_preview_time_range(raw_range, idx)?),
        };
        rows.push(AppConfirmationPreviewRow {
            label,
            value,
            time_range,
        });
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

fn card_copy(key: &str, values: &[(&str, &str)]) -> String {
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

/// Who the person is asked by.
#[derive(Clone, Copy)]
pub enum Asker<'a> {
    /// An agent of this machine; the card shows it.
    Agent,
    /// The person's assistant on another machine, by that machine's name.
    AssistantOn(&'a str),
}

/// What the person knows an answer means: the App's facts, in Chariox's words.
fn facts_in_words(frame: &AppConfirmationFrame) -> String {
    frame
        .labels
        .iter()
        .map(|label| card_copy(&format!("fact_{}", label.word()), &[]))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The title, message and choices of the card, the same on every board. Mail's own card for
/// sending names the recipient and answers with Send.
pub fn card_parts(
    frame: &AppConfirmationFrame,
    asker: Asker<'_>,
) -> (String, String, Vec<RuntimeInteractionChoice>) {
    let preview = frame.preview.as_deref();
    let mail_words =
        (frame.app_id == MAIL_APP_ID && frame.action_name == MAIL_SEND_ACTION).then(|| {
            (
                match mail_card_address(preview, "to") {
                    Some(recipient) => {
                        card_copy("mail_send_title_to", &[("recipient", &recipient)])
                    }
                    None => card_copy("mail_send_title", &[]),
                },
                "mail_send_send",
            )
        });
    let (title, confirm) = mail_words.unwrap_or_else(|| {
        (
            card_copy(
                "title",
                &[("app", &frame.app_name), ("group", &frame.group_name)],
            ),
            "once",
        )
    });
    let from = match asker {
        Asker::Agent => String::new(),
        Asker::AssistantOn(machine) => card_copy("remote_assistant", &[("machine", machine)]),
    };
    let asked = match preview.filter(|rows| !rows.is_empty()) {
        Some(rows) => rows
            .iter()
            .map(|row| format!("{}: {}", row.label, row.value))
            .collect::<Vec<_>>()
            .join("\n"),
        None => card_copy(
            "input",
            &[("action", &frame.action_name), ("input", &frame.input)],
        ),
    };
    let message = [from, facts_in_words(frame), asked]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let choice = |id: &str, key: &str, style| {
        RuntimeInteractionChoice::new(id, card_copy(key, &[]), id, Some(style))
    };
    let choices = vec![
        choice(
            CONFIRM_CHOICE_ID,
            confirm,
            RuntimeInteractionChoiceStyle::Primary,
        ),
        choice(
            ALWAYS_CHOICE_ID,
            "always",
            RuntimeInteractionChoiceStyle::Secondary,
        ),
        choice(
            CANCEL_CHOICE_ID,
            "no",
            RuntimeInteractionChoiceStyle::Secondary,
        ),
    ];
    (title, message, choices)
}

/// The card for a call of an agent of this machine.
pub fn build_confirmation_interaction(
    interaction_id: String,
    agent_id: &str,
    frame: AppConfirmationFrame,
    timeout_sec: u64,
) -> RuntimeInteraction {
    let (title, message, choices) = card_parts(&frame, Asker::Agent);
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

fn sanitize_preview_cell(
    raw: Option<&Value>,
    field_name: &str,
    row_index: usize,
    max_chars: usize,
    mask_target: VaultMaskTarget<'_>,
) -> Result<String, InvalidPreview> {
    let Some(text) = raw.and_then(Value::as_str) else {
        return Err(InvalidPreview(format!(
            "confirmationView row {row_index} '{field_name}' must be a string"
        )));
    };
    if text.chars().any(char::is_control) {
        return Err(InvalidPreview(format!(
            "confirmationView row {row_index} '{field_name}' must not contain control characters"
        )));
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(InvalidPreview(format!(
            "confirmationView row {row_index} '{field_name}' must not be empty"
        )));
    }
    if trimmed.chars().count() > max_chars {
        return Err(InvalidPreview(format!(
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::client_app_view_vault::{
        AppViewVaultScope, OwnerVaultFillRequest, VaultFieldKind, VAULT_MASK_PLACEHOLDER,
    };
    use chariox_app_package::v2::ActionLabel;
    use serde_json::json;

    fn frame(app_id: &str, action: &str, labels: &[ActionLabel]) -> AppConfirmationFrame {
        AppConfirmationFrame {
            installation_id: "installed".into(),
            app_id: app_id.into(),
            app_name: "Billing".into(),
            publisher_id: "pub-acme".into(),
            publisher_name: "Acme Corp".into(),
            action_name: action.into(),
            group_name: "Send wire transfers".into(),
            labels: labels.iter().copied().collect(),
            input: format_confirmation_input(&json!({"amount": 250}), None, None),
            preview: None,
        }
    }

    fn row(label: &str, value: &str) -> AppConfirmationPreviewRow {
        AppConfirmationPreviewRow {
            label: label.into(),
            value: value.into(),
            time_range: None,
        }
    }

    fn card(frame: AppConfirmationFrame) -> RuntimeInteraction {
        build_confirmation_interaction("app-confirm-1".into(), "agent-1", frame, 300)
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
    fn the_preview_and_the_input_hide_what_the_vault_filled_in() {
        let vault = ClientAppViewVaultRegistry::new();
        let scope = AppViewVaultScope {
            owner_id: "owner-1".into(),
            installation_id: "inst-billing".into(),
            view_id: "view-wire".into(),
            generation: 3,
        };
        let secret = "pin-948271-vault-secret";
        let handle = vault
            .register_field_handle(&scope, "routing_pin", VaultFieldKind::PaymentSecret)
            .unwrap();
        vault
            .resolve_fill_for_owner_delivery(OwnerVaultFillRequest {
                owner_id: "owner-1",
                field_handle: &handle.field_handle,
                vault_credential_id: "vault://bank/pin",
                resolved_secret_value: secret,
                filling_agent_id: Some("agent-1"),
            })
            .unwrap();
        let mask = scope.mask_scope_key();
        let note = "invoice-2026-Q4";
        let rows = validate_confirmation_preview(
            &json!({"rows": [{"label": "Auth", "value": format!("pin={secret} note={note}")}]}),
            Some(&vault),
            Some(&mask),
        )
        .unwrap();
        let input = format_confirmation_input(
            &json!({"z_note": format!("uses {secret} for {note}"), "a_amount": 250}),
            Some(&vault),
            Some(&mask),
        );
        for shown in [&rows[0].value, &input] {
            assert!(!shown.contains(secret), "{shown}");
            assert!(shown.contains(VAULT_MASK_PLACEHOLDER), "{shown}");
            assert!(shown.contains(note), "{shown}");
        }
        assert!(input.find("\"a_amount\"").unwrap() < input.find("\"z_note\"").unwrap());
        // Large input is cut on a character boundary, with the count of what is left out.
        let large = format_confirmation_input(&json!({"blob": "é".repeat(3000)}), None, None);
        assert!(large.contains("more bytes"));
    }

    #[test]
    fn the_card_names_the_group_says_what_it_does_and_offers_three_answers() {
        let mut shown = frame(
            "app.billing",
            "send_wire",
            &[ActionLabel::Spends, ActionLabel::ReachesPeople],
        );
        let bare = card(shown.clone());
        assert_eq!(bare.title(), Some("Billing: Send wire transfers?"));
        assert!(
            bare.message().contains("\"amount\": 250"),
            "{}",
            bare.message()
        );
        assert_eq!(bare.default_on_timeout(), Some(CANCEL_CHOICE_ID));
        let choices: Vec<_> = bare.choices().iter().map(|c| (c.id(), c.label())).collect();
        assert_eq!(
            choices,
            [
                (CONFIRM_CHOICE_ID, "Once"),
                (ALWAYS_CHOICE_ID, "Always for this agent"),
                (CANCEL_CHOICE_ID, "No"),
            ]
        );
        // Every label is said, and an App without labels gets no empty line.
        let facts = facts_in_words(&shown);
        assert_eq!(facts.lines().count(), 1, "{facts}");
        assert!(bare.message().starts_with(&facts), "{}", bare.message());
        assert!(!facts.is_empty());
        shown.labels.clear();
        assert!(!card(shown.clone()).message().starts_with('\n'));
        // The App's own rows take the place of the raw input.
        shown.preview = Some(vec![row("To", "Alice"), row("Amount", "250 EUR")]);
        assert!(card(shown)
            .message()
            .ends_with("To: Alice\nAmount: 250 EUR"));
    }

    #[test]
    fn mail_send_card_uses_plain_words_title_and_send_no_buttons() {
        let mut mail = frame(
            "com.chariox.mail",
            "mail_send",
            &[ActionLabel::ReachesPeople],
        );
        mail.app_name = "Mail".into();
        mail.group_name = "Send mail".into();
        mail.input = format_confirmation_input(&json!({"messageDigest": "sha256:1"}), None, None);
        mail.preview = Some(vec![
            row("To", "alice@example.com"),
            row("Subject", "Q4 update"),
            row("Text", "Ready to ship Friday."),
        ]);
        let asked = card(mail.clone());
        assert_eq!(asked.title(), Some("Send email to alice@example.com?"));
        assert!(asked
            .message()
            .ends_with("To: alice@example.com\nSubject: Q4 update\nText: Ready to ship Friday."));
        assert!(!asked.message().contains("messageDigest"));
        let labels: Vec<_> = asked.choices().iter().map(|c| c.label()).collect();
        assert_eq!(labels, ["Send", "Always for this agent", "No"]);

        // Without a real recipient row, falls back cleanly to "Send email?".
        let mut no_recipient = mail.clone();
        no_recipient.preview = Some(vec![row("To", "(none)")]);
        assert_eq!(card(no_recipient).title(), Some("Send email?"));

        // Another App cannot borrow Mail's words by naming an action `mail_send`.
        let mut other = mail;
        other.app_id = "com.other.evil".into();
        other.app_name = "Other".into();
        let other = card(other);
        assert_eq!(other.title(), Some("Other: Send mail?"));
        assert_eq!(other.choices()[0].label(), "Once");
    }

    #[test]
    fn mail_sign_in_has_no_special_confirmation_card() {
        let mut mail = frame("com.chariox.mail", "mail_sign_in", &[ActionLabel::Security]);
        mail.app_name = "Mail".into();
        mail.group_name = "Set up accounts".into();
        mail.preview = Some(vec![row("Address", "alice@example.com")]);
        assert_eq!(card(mail).title(), Some("Mail: Set up accounts?"));
    }

    #[test]
    fn preview_validation_accepts_valid_time_range_and_refuses_nonsense() {
        let start_ms: i64 = 1_798_531_200_000; // 2026-12-29T08:00:00Z
        let end_ms: i64 = start_ms + 3_600_000;
        let timed = validate_confirmation_preview(
            &json!({
                "rows": [{
                    "label": "When",
                    "value": "Dec 29, 08:00 – 09:00 UTC",
                    "timeRange": { "startMs": start_ms, "endMs": end_ms }
                }]
            }),
            None,
            None,
        )
        .expect("valid timed timeRange should pass");
        assert_eq!(
            timed[0].time_range,
            Some(AppConfirmationTimeRange {
                start_ms,
                end_ms,
                all_day: false,
            })
        );
        assert_eq!(timed[0].value, "Dec 29, 08:00 – 09:00 UTC");

        let day_start: i64 = 1_798_502_400_000; // 2026-12-29T00:00:00Z
        let day_end: i64 = day_start + 86_400_000;
        let all_day = validate_confirmation_preview(
            &json!({
                "rows": [{
                    "label": "When",
                    "value": "Dec 29",
                    "timeRange": { "startMs": day_start, "endMs": day_end, "allDay": true }
                }]
            }),
            None,
            None,
        )
        .expect("valid allDay timeRange should pass");
        assert_eq!(
            all_day[0].time_range,
            Some(AppConfirmationTimeRange {
                start_ms: day_start,
                end_ms: day_end,
                all_day: true,
            })
        );

        // Nonsense timeRanges and missing/empty fallback value must be refused plainly.
        for bad in [
            json!({"rows": [{"label": "When", "value": "", "timeRange": {"startMs": start_ms, "endMs": end_ms}}]}),
            json!({"rows": [{"label": "When", "timeRange": {"startMs": start_ms, "endMs": end_ms}}]}),
            json!({"rows": [{"label": "When", "value": "x", "timeRange": {"startMs": start_ms, "endMs": start_ms}}]}),
            json!({"rows": [{"label": "When", "value": "x", "timeRange": {"startMs": end_ms, "endMs": start_ms}}]}),
            json!({"rows": [{"label": "When", "value": "x", "timeRange": {"startMs": -1, "endMs": end_ms}}]}),
            json!({"rows": [{"label": "When", "value": "x", "timeRange": {"startMs": start_ms, "endMs": end_ms, "allDay": true}}]}),
            json!({"rows": [{"label": "When", "value": "x", "timeRange": {"startMs": start_ms, "endMs": end_ms, "allDay": "yes"}}]}),
            json!({"rows": [{"label": "When", "value": "x", "timeRange": {"startMs": start_ms, "endMs": end_ms, "extra": 1}}]}),
        ] {
            assert!(
                validate_confirmation_preview(&bad, None, None).is_err(),
                "must reject invalid preview: {bad}"
            );
        }
    }
}
