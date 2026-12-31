// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ManageCredentialVaultArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeCredentialConfigInput {
    pub use_binding: crate::config::VaultUseBinding,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<crate::config::UserCredentialSourceConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_hosts: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_uses: Vec<crate::config::UserCredentialUse>,
    pub injection: crate::config::UserCredentialInjectionConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestCredentialSecretArgs {
    pub credential: RuntimeCredentialConfigInput,
    pub prompt: RequestCredentialSecretPromptArgs,
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestCredentialSecretUsernameArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// What happens when the person submits the card: `sign_in` if the agent signs in right away,
    /// `save` if it only stores the entry in the Vault. Defaults to `save` when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<crate::session::RuntimeInteractionSignInAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestCredentialSecretPromptArgs {
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_length: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_length: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_sec: Option<u64>,
    /// Row 2989: for a site browser sign-in card, ask the person for both username and password
    /// on one card and store them encrypted together as a `site_login` Vault entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<RequestCredentialSecretUsernameArgs>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpRequestArgs {
    pub url: String,
    #[serde(default = "default_http_method")]
    pub method: String,
    #[serde(default)]
    pub headers: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub body_text: Option<String>,
    #[serde(default)]
    pub body_json: Option<serde_json::Value>,
    #[serde(default = "default_http_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default = "default_http_max_response_bytes")]
    pub max_response_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpRequestWithCredentialArgs {
    pub credential_id: String,
    pub url: String,
    #[serde(default = "default_http_method")]
    pub method: String,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub headers: std::collections::BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_json: Option<serde_json::Value>,
    #[serde(default = "default_http_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default = "default_http_max_response_bytes")]
    pub max_response_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendSecretToTerminalArgs {
    pub credential_id: String,
    #[serde(default = "default_append_newline")]
    pub append_newline: bool,
}

#[derive(Debug, Copy, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserCredentialField {
    #[default]
    Password,
    Username,
}

impl BrowserCredentialField {
    pub fn is_password(&self) -> bool {
        matches!(self, Self::Password)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasteSecretToSliceArgs {
    pub credential_id: String,
    #[serde(default, skip_serializing_if = "BrowserCredentialField::is_password")]
    pub field: BrowserCredentialField,
    #[serde(default)]
    pub submit: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasteSecretToComputerArgs {
    pub credential_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestPopupChoiceArgs {
    pub id: String,
    pub label: String,
    pub reply: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<crate::session::RuntimeInteractionChoiceStyle>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestPopupCustomChoiceArgs {
    pub id: String,
    /// The agent's own label for the free-text box; absent means a plain box with no label of ours.
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_length: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_length: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestPopupFileRequestArgs {
    #[serde(default)]
    pub multiple: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accept: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestPopupArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<RequestPopupViewArgs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_request: Option<RequestPopupFileRequestArgs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<bool>,
    pub message: String,
    pub choices: Vec<RequestPopupChoiceArgs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_choice: Option<RequestPopupCustomChoiceArgs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<crate::session::RuntimeInteractionLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_sec: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_on_timeout: Option<String>,
    /// Person cards: the card closes by itself when this wake source occurs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<RequestPopupUntilArgs>,
    /// Person cards: one kernel request the kernel runs the moment the person approves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<RequestPopupActionArgs>,
    /// With wait:false: a key identifies one ask within the current turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestPopupViewArgs {
    /// Explicitly use this already-bound home Room environment, never a user-domain tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_environment_id: Option<String>,
    pub browser_region: RequestPopupBrowserRegionArgs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestPopupBrowserRegionArgs {
    pub tab_id: String,
    #[serde(rename = "ref")]
    pub reference: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<crate::session::RuntimeInteractionBrowserVerification>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestPopupActionArgs {
    /// One externally tagged kernel request, as `chariox_kernel_request` takes it.
    pub request: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestPopupUntilArgs {
    /// The `wake_id` an `events.*` tool returned for a source this agent armed.
    pub wake_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SliceScreenshotArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default)]
    pub return_image_base64: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SliceOcrArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SliceFindTextArgs {
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SliceMouseArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u32>,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_x: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_y: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub horizontal_steps: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub button: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SliceKeyboardArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u32>,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<u16>,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
pub struct SliceClipboardWriteArgs {
    pub text: String,
}

impl SliceClipboardWriteArgs {
    pub fn into_zeroizing(mut self) -> zeroize::Zeroizing<String> {
        zeroize::Zeroizing::new(std::mem::take(&mut self.text))
    }
}

impl std::fmt::Debug for SliceClipboardWriteArgs {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SliceClipboardWriteArgs")
            .field("text", &"[redacted clipboard text]")
            .finish()
    }
}

impl zeroize::Zeroize for SliceClipboardWriteArgs {
    fn zeroize(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.text);
    }
}

impl Drop for SliceClipboardWriteArgs {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(self);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SliceOpenUrlArgs {
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SliceBrowserFindArgs {
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SliceBrowserTabArgs {
    pub tab_id: String,
    pub action: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SliceBrowserHistoryArgs {
    pub tab_id: String,
    pub action: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SliceBrowserFillArgs {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SliceBrowserClickArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SliceBrowserSubmitArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SliceBrowserDialogArgs {
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_text: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SliceBrowserStatusArgs {
    #[serde(default)]
    pub cursor: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SliceBrowserEventsArgs {
    pub browser_generation: u64,
    #[serde(default)]
    pub cursor: u64,
    #[serde(default = "default_browser_event_limit")]
    pub limit: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SliceBrowserDownloadsArgs {
    #[serde(default)]
    pub cancel: Option<SliceBrowserDownloadCancelArgs>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SliceBrowserDownloadCancelArgs {
    pub browser_generation: u64,
    pub guid: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SliceBrowserUploadArgs {
    pub field_id: String,
    #[serde(default)]
    pub files: Vec<std::path::PathBuf>,
    #[serde(default)]
    pub artifact_ids: Vec<String>,
}

impl std::fmt::Debug for SliceBrowserUploadArgs {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SliceBrowserUploadArgs")
            .field("field_id", &self.field_id)
            .field("file_count", &self.files.len())
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SliceBrowserPermissionArgs {
    pub permission: String,
    pub setting: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SliceBrowserWaitForTextArgs {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SliceBrowserWaitForSelectorArgs {
    pub selector: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SliceBrowserWaitForIdleArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

fn default_append_newline() -> bool {
    true
}

fn default_browser_event_limit() -> u16 {
    100
}

fn default_http_method() -> String {
    "GET".to_string()
}

fn default_http_timeout_ms() -> u64 {
    30_000
}

fn default_http_max_response_bytes() -> u64 {
    1_048_576
}

pub fn credential_runtime_tool_specs() -> Vec<RuntimeToolSpec> {
    let canonical = vec![
        RuntimeToolSpec {
            name: LIST_CREDENTIAL_HANDLES_TOOL.to_string(),
            description: "List Chariox Vault credential handles (id, name/description, allowed hosts and uses) available to this runtime. Values are never returned; use a handle id or unique name with chariox.kernel_browser_paste_secret, chariox.vault.fill_field, chariox.vault.use_env, chariox.vault.write_file or chariox.http_request_with_credential.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        RuntimeToolSpec {
            name: REQUEST_CREDENTIAL_SECRET_TOOL.to_string(),
            description: "Ask the person for a secret on one redacted card; the kernel stores it as a Vault credential for its use_binding. Returns interaction_id and registration_id: yield on the latter; you wake with stored:true and its credential_id, or cancelled, never the secret. Asking again while the card is open returns the same ids; events.cancel_wake with wake_id=interaction_id withdraws it. use_binding: command_environment (name, origin) or command_stdin for use_env, file for write_file, totp for browser 2FA, site for browser/HTTP/MCP; one entry per use. totp: base32 key or otpauth URI; backup_codes: one per line or a JSON array.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "required": ["credential", "prompt"],
                "properties": {
                    "credential": credential_creation_schema(),
                    "prompt": {
                        "type": "object",
                        "required": ["message"],
                        "properties": {
                            "title": {"type": "string"},
                            "message": {"type": "string"},
                            "placeholder": {"type": "string"},
                            "min_length": {"type": "integer", "minimum": 1},
                            "max_length": {"type": "integer", "minimum": 1},
                            "timeout_sec": {"type": "integer", "minimum": 1},
                            "username": {
                                "type": "object",
                                "description": "Optional site sign-in username field (only valid for site browser entries). Both username and password are stored encrypted together in the Vault.",
                                "properties": {
                                    "label": {"type": "string", "minLength": 1, "maxLength": 80},
                                    "placeholder": {"type": "string", "maxLength": 120},
                                    "value": {"type": "string", "maxLength": 512},
                                    "action": {
                                        "type": "string",
                                        "enum": ["save", "sign_in"],
                                        "description": "Set to sign_in when the agent will sign in right away after the person submits; set to save (or omit) when only saving to the Vault."
                                    }
                                },
                                "additionalProperties": false
                            }
                        },
                        "additionalProperties": false
                    },
                    "overwrite": {"type": "boolean"}
                },
                "additionalProperties": false
            }),
        },
        RuntimeToolSpec {
            name: HTTP_REQUEST_WITH_CREDENTIAL_TOOL.to_string(),
            description: "Perform an HTTP request using a Chariox credential handle. Chariox resolves and injects/signs the secret outside the model context, enforces the exact use binding (payment cards ask the owner once), and returns only the HTTP status/body.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "required": ["credential_id", "url"],
                "properties": {
                    "credential_id": {"type": "string"},
                    "method": {
                        "type": "string",
                        "enum": ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"]
                    },
                    "url": {"type": "string"},
                    "headers": {
                        "type": "object",
                        "additionalProperties": {"type": "string"}
                    },
                    "body_text": {"type": "string"},
                    "body_json": {},
                    "timeout_ms": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional per-call timeout. Defaults to 30000."
                    },
                    "max_response_bytes": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional response body cap. Defaults to 1048576."
                    }
                },
                "additionalProperties": false
            }),
        },
        RuntimeToolSpec {
            name: SEND_SECRET_TO_TERMINAL_TOOL.to_string(),
            description: "Write a terminal credential directly to the current provider PTY stdin. The secret value is not returned, recorded as terminal input, or placed in model context.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "required": ["credential_id"],
                "properties": {
                    "credential_id": {"type": "string"},
                    "append_newline": {"type": "boolean"}
                },
                "additionalProperties": false
            }),
        },
        RuntimeToolSpec {
            name: PASTE_SECRET_TO_SLICE_TOOL.to_string(),
            description: "Paste a browser credential into an editable password field after validating the current Chariox slice browser target. Unmasked fields are rejected before the secret is resolved, and the secret value is not returned to the model. Prefer submit=false, then click the observed Next/Sign in button; submit=true requires a native form and reports the page it lands on in submitted:{navigated,url,title} (a navigation is success, do not paste again). For a password step use submit=false and click the observed Next or Sign in button through the Browser tools; use submit=true only when the password field belongs to a known native form. An HTTP Basic credential is not a browser credential: browser registrations require injection.kind=browser.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "required": ["credential_id"],
                "properties": {
                    "credential_id": {"type": "string"},
                    "field": {
                        "type": "string",
                        "enum": ["password", "username"],
                        "default": "password",
                        "description": "Which value of a site_login entry to fill: password (default) or username (into an observed text/email input only)."
                    },
                    "submit": {"type": "boolean", "description": "Submit the native containing browser form after filling. Defaults to false. For a separate Next/Sign in button, use false and click the observed button instead."},
                    "expected_host": {"type": "string", "description": "Optional expected current browser host. The paste fails before secret resolution if the browser is on a different host."},
                    "expected_url": {"type": "string", "description": "Optional expected current browser URL prefix. The paste fails before secret resolution if the browser URL does not start with this value."},
                    "selector": {"type": "string", "description": "Optional CSS selector for the intended fillable field."},
                    "field_id": {"type": "string", "description": "Optional opaque field id returned by slice_browser_find or slice_browser_status."}
                },
                "additionalProperties": false
            }),
        },
        RuntimeToolSpec {
            name: PASTE_SECRET_TO_COMPUTER_TOOL.to_string(),
            description: "After explicit user approval, type a computer credential into the already-focused desktop control without exposing the value to the model or clipboard. Establish physical desktop focus with slice_mouse action=click before requesting the credential; browser DOM focus alone does not establish native keyboard focus. Do this before any credential insertion, since active credential observations fence later agent pointer input. Approval binds the exact focused window and control; input aborts if focus changes. Prefer a masked control. An explicitly approved unmasked control can expose the credential on screen or to the application. Agent capture is withheld during insertion; do not capture an unmasked value afterward.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "required": ["credential_id"],
                "properties": {
                    "credential_id": {"type": "string"}
                },
                "additionalProperties": false
            }),
        },
        RuntimeToolSpec {
            name: MANAGE_CREDENTIAL_VAULT_TOOL.to_string(),
            description: "Check, extend, lock or change the passphrase of the Chariox Vault, or ask the person to unlock it. Secrets are never returned to the model.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["status", "extend", "extend_60m", "lock", "change_passphrase", "popup"],
                        "description": "Defaults to popup. An unlocked Vault raises no card: popup and status return its state and unlock time; extend (30 minutes) and extend_60m push it out; lock clears the keys; change_passphrase asks the person for the passphrases. A locked Vault asks the person to unlock it."
                    }
                },
                "additionalProperties": false
            }),
        },
        RuntimeToolSpec {
            name: REQUEST_POPUP_TOOL.to_string(),
            description: "Ask a Question with free text and optional fixed choices; use choices:[] for a free-text-only Question. custom_choice sets its label and limits. Use wait:false when other work can continue, especially slow person steps (login, CAPTCHA, approval): returns interaction_id and registration_id; your parent, or else the person and their followers, gets your title and message. After you yield or end the turn, attributed answers arrive in your inbox and wake you. Withdraw an open wait:false card when it is no longer needed with chariox.events.cancel_wake (wake_id = interaction_id) or `agent withdraw <interaction_id>`. A `FOR <name>:` reply wakes nobody. wait:true blocks until answer or timeout; a card outlives a cut call or an ended turn and its answer wakes you. Cancel returns status cancelled and choice_id cancel. Each choice returns its exact reply. default_on_timeout must name an existing choice; otherwise timeout returns status timed_out without choice_id or reply. An unavailable browser card is not successful verification: continue the owner's request, regain access, take a fresh snapshot and show a new card; honor later pause or stop instructions.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "required": ["message", "choices"],
                "properties": {
                    "wait": {"type": "boolean", "default": true},
                    "title": {"type": "string"},
                    "message": {"type": "string", "description": "Tell the person what to do (for example, press Send Code and enter the email code). Leave scheduling and bookkeeping out."},
                    "level": {
                        "type": "string",
                        "enum": ["info", "warning", "critical"]
                    },
                    "timeout_sec": {"type": "integer", "minimum": 1},
                    "default_on_timeout": {"type": "string"},
                    "idempotency_key": {"type": "string", "minLength": 1, "description": "wait:false only. The same key in this turn returns the same interaction_id and deduplicated:true. A later turn opens a new card."},
                    "view": {
                        "type": "object", "required": ["browser_region"], "additionalProperties": false,
                        "properties": {"room_environment_id": {"type":"string","minLength":1,"description":"Bound home Room environment ID. Omit for user-domain browser."}, "browser_region": {
                            "type": "object", "required": ["tab_id", "ref"], "additionalProperties": false,
                            "properties": {"tab_id": {"type": "string", "minLength": 1}, "ref": {"type": "string", "minLength": 1},
                                "done_text": {"type":"string","minLength":1,"maxLength":200,"description":"Short new text that appears inside the element after the person's step (e.g. a field label). It closes the card and lets you continue. Use when the element stays and no verification applies."},
                                "verification": {"type":"object", "required":["challenge_id","url","accepted_json_pointer"], "additionalProperties":false,
                                    "properties":{"challenge_id":{"type":"string","minLength":1,"maxLength":128},"url":{"type":"string"},"accepted_json_pointer":{"type":"string","minLength":2,"maxLength":128}},
                                    "description":"For an actual site verification: one unique challenge id, exact same-origin POST URL without query/credentials, and JSON pointer to a boolean true on acceptance. Use wait:false and only Cancel, with no until or custom reply. The card remains on rejection, records only delivery/HTTP status/classification, and closes only on a positive response from this document. Show the card before requesting a fresh code; the person types inside its live region while you wait. Never infer acceptance from disappearance."}}
                        }},
                        "description": "Live element of your snapshot (tab_id, node_ref as ref) the person acts on; the card follows it and closes with condition_met when it goes or its document changes. No done_text: it offers Done (their word)."
                    },
                    "until": {
                        "type": "object",
                        "required": ["wake_id"],
                        "properties": {"wake_id": {"type": "string"}},
                        "additionalProperties": false,
                        "description": "With wait:false only. The wake_id of a source you armed (events.timer, events.process, events.terminal). When it occurs the card closes on every client by itself and you are told how it resolved; no answer is needed."
                    },
                    "action": {
                        "type": "object",
                        "required": ["request"],
                        "properties": {"request": {"type": "object"}},
                        "additionalProperties": false,
                        "description": "A card that asks for one specific action. request is one kernel request (the shape chariox_kernel_request takes). The card shows the kernel's own description of exactly that request (your title and message are ignored) and asks for the Chariox passkey. The person decides: nothing runs before they approve; on approval the kernel runs it and returns its result; on Cancel nothing runs (status cancelled). Blocks until decided (wait is ignored). A read of your own Room (ListAgents, GetSessionState and the like, with this Room's session_id) asks nobody: it runs at once with ran true. To act without asking, use chariox_kernel_request."
                    },
                    "file_request": {
                        "type": "object",
                        "properties": {
                            "multiple": {"type": "boolean", "default": false},
                            "accept": {
                                "type": "array",
                                "maxItems": 16,
                                "items": {"type": "string", "minLength": 1, "maxLength": 64},
                                "description": "Optional file type filters: file extensions like \".txt\" or \".pdf\", MIME types like \"application/pdf\", MIME wildcards like \"image/*\", or \"*/*\"."
                            }
                        },
                        "additionalProperties": false,
                        "description": "Ask the person to choose one or more files (up to 8 files, 512 KiB total). The kernel sanitizes names, saves private copies, and returns their paths in files."
                    },
                    "custom_choice": {
                        "type": "object",
                        "required": ["id"],
                        "properties": {
                            "id": {"type": "string"},
                            "label": {"type": "string", "description": "Optional label of the free-text box."},
                            "placeholder": {"type": "string"},
                            "min_length": {"type": "integer", "minimum": 1},
                            "max_length": {"type": "integer", "minimum": 1}
                        },
                        "additionalProperties": false
                    },
                    "choices": {
                        "type": "array",
                        "minItems": 0,
                        "items": {
                            "type": "object",
                            "required": ["id", "label", "reply"],
                            "properties": {
                                "id": {"type": "string"},
                                "label": {"type": "string"},
                                "reply": {"type": "string"},
                                "style": {
                                    "type": "string",
                                    "enum": ["primary", "secondary", "danger"]
                                }
                            },
                            "additionalProperties": false
                        }
                    }
                },
                "additionalProperties": false
            }),
        },
    ];
    let mut canonical = canonical;
    let mut plain = canonical
        .iter()
        .find(|spec| spec.name == HTTP_REQUEST_WITH_CREDENTIAL_TOOL)
        .expect("credential HTTP tool is registered")
        .clone();
    plain.name = HTTP_REQUEST_TOOL.to_string();
    plain.description = "Perform a kernel HTTP request. Projects opted into Web Bot Auth identify their operator with a fresh HTTP Message Signature. Returns the status and bounded response body; redirects must be requested explicitly.".to_string();
    plain.input_schema["required"] = serde_json::json!(["url"]);
    plain.input_schema["properties"]
        .as_object_mut()
        .expect("HTTP schema properties")
        .remove("credential_id");
    canonical.push(plain);
    let aliases = canonical
        .iter()
        .filter_map(credential_alias_spec)
        .collect::<Vec<_>>();
    let mut specs = canonical;
    specs.extend(aliases);
    specs
}

fn credential_creation_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "required": ["id", "injection", "use_binding"],
        "properties": {
            "use_binding": {
                "type":"object", "required":["target"], "additionalProperties":false,
                "properties":{
                    "value_kind":{"type":"string","enum":["secret","payment_card","site_login"],"default":"secret"},
                    "target":{"oneOf":[
                        {"type":"object","required":["kind","origin"],"additionalProperties":false,
                            "properties":{"kind":{"const":"site"},"origin":{"type":"string","description":"One canonical HTTPS origin (HTTP only on loopback)"}}},
                        {"type":"object","required":["kind","name","origin"],"additionalProperties":false,
                            "properties":{"kind":{"const":"command_environment"},"name":{"type":"string","description":"Exact environment variable name for vault.use_env"},"origin":{"type":"string"}}},
                        {"type":"object","required":["kind","origin"],"additionalProperties":false,
                            "properties":{"kind":{"const":"command_stdin"},"origin":{"type":"string"}}},
                        {"type":"object","required":["kind","path"],"additionalProperties":false,
                            "properties":{"kind":{"const":"file"},"path":{"type":"string","description":"One absolute canonical workspace file path for vault.write_file"}}},
                        {"type":"object","required":["kind","origin"],"additionalProperties":false,
                            "properties":{"kind":{"const":"totp"},"origin":{"type":"string"}}}
                    ]}
                }
            },
            "id": {"type": "string"},
            "description": {"type": "string"},
            "source": {
                "type": "object",
                "required": ["type", "key"],
                "properties": {
                    "type": {"type": "string", "enum": ["vault"]},
                    "key": {"type": "string"}
                },
                "additionalProperties": false
            },
            "allowed_hosts": {
                "type": "array",
                "items": {"type": "string"}
            },
            "allowed_uses": {
                "type": "array",
                "items": {
                    "type": "string",
                    "enum": ["http", "pty", "env", "file", "connector", "browser", "computer", "mcp"]
                }
            },
            "injection": {
                "type": "object",
                "required": ["kind"],
                "properties": {
                    "kind": {
                        "type": "string",
                        "enum": ["header", "query", "basic", "hmac", "pty", "env", "file", "browser", "computer", "totp", "backup_codes"]
                    },
                    "name": {"type": "string"},
                    "value": {"type": "string"},
                    "username": {"type": "string"},
                    "timestamp_header": {"type": "string"},
                    "signature_header": {"type": "string"},
                    "algorithm": {"type":"string", "enum":["sha1","sha256","sha512"], "default":"sha1"},
                    "digits": {"type":"integer", "enum":[6,8], "default":6},
                    "period_s": {"type":"integer", "minimum":1, "maximum":3600, "default":30}
                },
                "additionalProperties": false
            }
        },
        "additionalProperties": false
    })
}

fn credential_alias_spec(spec: &RuntimeToolSpec) -> Option<RuntimeToolSpec> {
    let alias = match spec.name.as_str() {
        LIST_CREDENTIAL_HANDLES_TOOL => LIST_CREDENTIAL_HANDLES_TOOL_ALIAS,
        REQUEST_CREDENTIAL_SECRET_TOOL => REQUEST_CREDENTIAL_SECRET_TOOL_ALIAS,
        HTTP_REQUEST_WITH_CREDENTIAL_TOOL => HTTP_REQUEST_WITH_CREDENTIAL_TOOL_ALIAS,
        HTTP_REQUEST_TOOL => HTTP_REQUEST_TOOL_ALIAS,
        SEND_SECRET_TO_TERMINAL_TOOL => SEND_SECRET_TO_TERMINAL_TOOL_ALIAS,
        PASTE_SECRET_TO_SLICE_TOOL => PASTE_SECRET_TO_SLICE_TOOL_ALIAS,
        PASTE_SECRET_TO_COMPUTER_TOOL => PASTE_SECRET_TO_COMPUTER_TOOL_ALIAS,
        MANAGE_CREDENTIAL_VAULT_TOOL => MANAGE_CREDENTIAL_VAULT_TOOL_ALIAS,
        REQUEST_POPUP_TOOL => REQUEST_POPUP_TOOL_ALIAS,
        _ => return None,
    };
    let mut spec = spec.clone();
    spec.name = alias.to_string();
    spec.description = format!("{} Alias for `{}`.", spec.description, alias);
    Some(spec)
}

#[cfg(test)]
mod creation_tests {
    use super::*;

    #[test]
    fn credential_catalog_rejects_incomplete_or_mixed_use_targets() {
        let spec = credential_runtime_tool_specs()
            .into_iter()
            .find(|s| s.name == REQUEST_CREDENTIAL_SECRET_TOOL)
            .unwrap();
        for target in [
            serde_json::json!({"kind":"command_environment","origin":"https://example.com"}),
            serde_json::json!({"kind":"command_environment","name":"API_KEY"}),
            serde_json::json!({"kind":"command_stdin"}),
            serde_json::json!({"kind":"file","path":"/work/.env","origin":"https://example.com"}),
            serde_json::json!({"kind":"site","origin":"https://example.com","name":"API_KEY"}),
        ] {
            let args = serde_json::json!({"credential":{"id":"invalid", "injection":{"kind":"env"},
                "use_binding":{"target":target}}, "prompt":{"message":"Provide a value"}});
            assert!(
                super::super::validate_json_output_schema(
                    "credential catalog",
                    &spec.input_schema,
                    &args.to_string()
                )
                .is_err(),
                "incomplete or mixed target must be refused: {target}"
            );
        }
    }

    #[test]
    fn credential_catalog_accepts_each_declared_use_target() {
        let spec = credential_runtime_tool_specs()
            .into_iter()
            .find(|s| s.name == REQUEST_CREDENTIAL_SECRET_TOOL)
            .unwrap();
        for (target, injection, allowed_use) in [
            (
                serde_json::json!({"kind":"site","origin":"https://example.com"}),
                "browser",
                "browser",
            ),
            (
                serde_json::json!({"kind":"command_environment","name":"API_KEY","origin":"https://example.com"}),
                "env",
                "env",
            ),
            (
                serde_json::json!({"kind":"command_stdin","origin":"https://example.com"}),
                "env",
                "env",
            ),
            (
                serde_json::json!({"kind":"file","path":"/work/project/.env"}),
                "file",
                "file",
            ),
            (
                serde_json::json!({"kind":"totp","origin":"https://example.com"}),
                "totp",
                "browser",
            ),
        ] {
            let args = serde_json::json!({
                "credential":{"id":"declared-use", "injection":{"kind":injection},
                    "allowed_uses":[allowed_use], "use_binding":{"target":target}},
                "prompt":{"message":"Provide a value for this use"}
            });
            super::super::validate_json_output_schema(
                "credential catalog",
                &spec.input_schema,
                &args.to_string(),
            )
            .unwrap_or_else(|e| panic!("advertised {target} use must be creatable: {e}"));
            serde_json::from_value::<RequestCredentialSecretArgs>(args).unwrap();
        }
    }
}

pub fn canonical_credential_tool_name(tool_name: &str) -> Option<&'static str> {
    match tool_name {
        HTTP_REQUEST_TOOL
        | HTTP_REQUEST_TOOL_ALIAS
        | "chariox_http_request"
        | "mcp__chariox__http_request"
        | "mcp__chariox__chariox_http_request" => Some(HTTP_REQUEST_TOOL),
        LIST_CREDENTIAL_HANDLES_TOOL
        | LIST_CREDENTIAL_HANDLES_TOOL_ALIAS
        | "chariox_list_credential_handles"
        | "mcp__chariox__list_credential_handles"
        | "mcp__chariox__chariox_list_credential_handles" => Some(LIST_CREDENTIAL_HANDLES_TOOL),
        REQUEST_CREDENTIAL_SECRET_TOOL
        | REQUEST_CREDENTIAL_SECRET_TOOL_ALIAS
        | "chariox_request_credential_secret"
        | "mcp__chariox__request_credential_secret"
        | "mcp__chariox__chariox_request_credential_secret" => Some(REQUEST_CREDENTIAL_SECRET_TOOL),
        HTTP_REQUEST_WITH_CREDENTIAL_TOOL
        | HTTP_REQUEST_WITH_CREDENTIAL_TOOL_ALIAS
        | "chariox_http_request_with_credential"
        | "mcp__chariox__http_request_with_credential"
        | "mcp__chariox__chariox_http_request_with_credential" => {
            Some(HTTP_REQUEST_WITH_CREDENTIAL_TOOL)
        }
        SEND_SECRET_TO_TERMINAL_TOOL
        | SEND_SECRET_TO_TERMINAL_TOOL_ALIAS
        | "chariox_send_secret_to_terminal"
        | "mcp__chariox__send_secret_to_terminal"
        | "mcp__chariox__chariox_send_secret_to_terminal" => Some(SEND_SECRET_TO_TERMINAL_TOOL),
        PASTE_SECRET_TO_SLICE_TOOL
        | PASTE_SECRET_TO_SLICE_TOOL_ALIAS
        | "chariox_paste_secret_to_slice"
        | "mcp__chariox__paste_secret_to_slice"
        | "mcp__chariox__chariox_paste_secret_to_slice" => Some(PASTE_SECRET_TO_SLICE_TOOL),
        PASTE_SECRET_TO_COMPUTER_TOOL
        | PASTE_SECRET_TO_COMPUTER_TOOL_ALIAS
        | "chariox_paste_secret_to_computer"
        | "mcp__chariox__paste_secret_to_computer"
        | "mcp__chariox__chariox_paste_secret_to_computer" => Some(PASTE_SECRET_TO_COMPUTER_TOOL),
        MANAGE_CREDENTIAL_VAULT_TOOL
        | MANAGE_CREDENTIAL_VAULT_TOOL_ALIAS
        | "chariox_manage_credential_vault"
        | "mcp__chariox__manage_credential_vault"
        | "mcp__chariox__chariox_manage_credential_vault" => Some(MANAGE_CREDENTIAL_VAULT_TOOL),
        REQUEST_POPUP_TOOL
        | REQUEST_POPUP_TOOL_ALIAS
        | "chariox_request_popup"
        | "mcp__chariox__request_popup"
        | "mcp__chariox__chariox_request_popup" => Some(REQUEST_POPUP_TOOL),
        _ => None,
    }
}

// MP-08/MP-10/MP-11: common provider and client attachment operations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum SliceBrowserArtifactArgs {
    Capture {
        kind: crate::runtime::browser_artifact::BrowserArtifactKind,
        browser_generation: u64,
        #[serde(default)]
        guid: Option<String>,
        #[serde(default)]
        return_image_base64: bool,
    },
    Read {
        artifact_id: String,
        #[serde(default)]
        offset: u64,
        max_bytes: u32,
    },
    Inspect {
        artifact_id: String,
    },
}
