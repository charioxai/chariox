use crate::error::DaemonError;

use super::{slice_tool_payload, SliceScreenCommandOutput};

pub(super) fn slice_browser_tool_result(
    slice_id: &str,
    agent_id: &str,
    output: SliceScreenCommandOutput,
) -> crate::transport::runtime_tools::RuntimeToolResult {
    let mut payload = slice_tool_payload(slice_id, agent_id, &output);
    if let Ok(browser) = slice_browser_json(&output) {
        payload["browser"] = browser;
    }
    crate::transport::runtime_tools::RuntimeToolResult {
        ok: output.success,
        payload,
    }
}

pub(super) fn slice_browser_json(
    output: &SliceScreenCommandOutput,
) -> Result<serde_json::Value, DaemonError> {
    serde_json::from_str::<serde_json::Value>(&output.stdout).map_err(|error| {
        DaemonError::LocalTransport {
            operation: "slice_browser_json",
            message: format!("slice browser command did not return JSON: {error}"),
        }
    })
}

pub fn browser_status_url(status: &serde_json::Value) -> Result<String, DaemonError> {
    status
        .get("url")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(ToString::to_string)
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "runtime_tool_paste_secret_to_slice",
            message: "slice browser status did not include a current URL".to_string(),
        })
}

pub fn ensure_browser_target_matches_expectations(
    status: &serde_json::Value,
    args: &crate::transport::runtime_tools::PasteSecretToSliceArgs,
) -> Result<(), DaemonError> {
    let current_url = browser_status_url(status)?;
    if let Some(expected_url) = args.expected_url.as_deref().map(str::trim) {
        if !expected_url.is_empty() && !current_url.starts_with(expected_url) {
            return Err(DaemonError::LocalTransport {
                operation: "runtime_tool_paste_secret_to_slice",
                message: format!(
                    "slice browser URL `{current_url}` does not match expected URL prefix `{expected_url}`"
                ),
            });
        }
    }
    if let Some(expected_host) = args.expected_host.as_deref().map(str::trim) {
        if !expected_host.is_empty() {
            let url =
                url::Url::parse(&current_url).map_err(|error| DaemonError::LocalTransport {
                    operation: "runtime_tool_paste_secret_to_slice",
                    message: format!("slice browser URL is invalid: {error}"),
                })?;
            let host = url.host_str().unwrap_or("");
            let host_with_port = match url.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_string(),
            };
            if expected_host != host && expected_host != host_with_port {
                return Err(DaemonError::LocalTransport {
                    operation: "runtime_tool_paste_secret_to_slice",
                    message: format!(
                        "slice browser host `{host_with_port}` does not match expected host `{expected_host}`"
                    ),
                });
            }
        }
    }
    Ok(())
}

pub fn ensure_browser_fill_target(
    status: &serde_json::Value,
    target: Option<&str>,
) -> Result<(), DaemonError> {
    if let Some(target) = target.map(str::trim).filter(|value| !value.is_empty()) {
        let found = status
            .get("fields")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|fields| {
                fields.iter().any(|field| {
                    let selector_matches = field
                        .get("selector")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|field_selector| field_selector == target);
                    let field_id_matches = field
                        .get("field_id")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|field_id| field_id == target);
                    selector_matches || field_id_matches
                })
            });
        if found {
            return Ok(());
        }
        return Err(DaemonError::LocalTransport {
            operation: "runtime_tool_paste_secret_to_slice",
            message: format!("slice browser field `{target}` was not found or is not fillable"),
        });
    }

    let focused = status.get("focusedElement");
    let focused_kind = focused
        .and_then(|value| value.get("kind"))
        .and_then(serde_json::Value::as_str);
    if focused_kind == Some("field") {
        return Ok(());
    }
    Err(DaemonError::LocalTransport {
        operation: "runtime_tool_paste_secret_to_slice",
        message: "paste_secret_to_slice requires a focused fillable browser field or a selector/field_id returned by slice_browser_find".to_string(),
    })
}

pub fn ensure_browser_secret_target_is_editable(
    status: &serde_json::Value,
    target: Option<&str>,
) -> Result<(), DaemonError> {
    let target = target.map(str::trim).filter(|value| !value.is_empty());
    let field = match target {
        Some(target) => status
            .get("fields")
            .and_then(serde_json::Value::as_array)
            .and_then(|fields| {
                fields.iter().find(|field| {
                    ["selector", "field_id"].iter().any(|key| {
                        field
                            .get(key)
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(|value| value == target)
                    })
                })
            }),
        None => status.get("focusedElement"),
    };
    let is_editable_field = field.is_some_and(|field| {
        field.get("kind").and_then(serde_json::Value::as_str) == Some("field")
            && field
                .get("tag")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|tag| {
                    tag.eq_ignore_ascii_case("input")
                        || tag.eq_ignore_ascii_case("textarea")
                        || field
                            .get("contentEditable")
                            .and_then(serde_json::Value::as_bool)
                            == Some(true)
                })
            && field.get("disabled").and_then(serde_json::Value::as_bool) != Some(true)
            && field.get("readOnly").and_then(serde_json::Value::as_bool) != Some(true)
    });
    if is_editable_field {
        return Ok(());
    }
    Err(DaemonError::LocalTransport {
        operation: "runtime_tool_paste_secret_to_slice",
        message:
            "paste_secret_to_slice requires an editable text field tracked for capture protection"
                .to_string(),
    })
}

pub fn ensure_browser_username_target_is_editable(
    status: &serde_json::Value,
    target: Option<&str>,
) -> Result<(), DaemonError> {
    let target = target.map(str::trim).filter(|value| !value.is_empty());
    let field = match target {
        Some(target) => status
            .get("fields")
            .and_then(serde_json::Value::as_array)
            .and_then(|fields| {
                fields.iter().find(|field| {
                    ["selector", "field_id"].iter().any(|key| {
                        field
                            .get(key)
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(|value| value == target)
                    })
                })
            }),
        None => status.get("focusedElement"),
    };
    let is_username_field = field.is_some_and(|field| {
        let is_input = field.get("kind").and_then(serde_json::Value::as_str) == Some("field")
            && field
                .get("tag")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|tag| tag.eq_ignore_ascii_case("input"))
            && field
                .get("contentEditable")
                .and_then(serde_json::Value::as_bool)
                != Some(true)
            && field.get("disabled").and_then(serde_json::Value::as_bool) != Some(true)
            && field.get("readOnly").and_then(serde_json::Value::as_bool) != Some(true);
        if !is_input {
            return false;
        }
        let input_type = field
            .get("type")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("text");
        if !input_type.eq_ignore_ascii_case("text") && !input_type.eq_ignore_ascii_case("email") {
            return false;
        }
        if field
            .get("role")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|role| role.trim().eq_ignore_ascii_case("searchbox"))
        {
            return false;
        }
        if field
            .get("inputMode")
            .or_else(|| field.get("inputmode"))
            .and_then(serde_json::Value::as_str)
            .is_some_and(|mode| {
                matches!(
                    mode.trim().to_ascii_lowercase().as_str(),
                    "numeric" | "decimal" | "tel" | "url" | "search"
                )
            })
        {
            return false;
        }
        if field
            .get("autocomplete")
            .and_then(serde_json::Value::as_str)
            .is_some_and(
                crate::runtime::state::kernel_browser_secret_runtime::autocomplete_forbids_username,
            )
        {
            return false;
        }
        true
    });
    if is_username_field {
        return Ok(());
    }
    Err(DaemonError::LocalTransport {
        operation: "runtime_tool_paste_secret_to_slice",
        message: "paste_secret_to_slice with field=username requires an observed editable text or email input (never search, address, free text, payment, or code fields)".to_string(),
    })
}

pub fn browser_selector(selector: Option<&str>, field_id: Option<&str>) -> Option<String> {
    selector
        .or(field_id)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
}

pub fn required_browser_selector(
    selector: Option<&str>,
    field_id: Option<&str>,
    operation: &'static str,
) -> Result<String, DaemonError> {
    browser_selector(selector, field_id).ok_or_else(|| DaemonError::LocalTransport {
        operation,
        message: "selector or field_id is required".to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_target_expectation_rejects_wrong_host() {
        let status = serde_json::json!({
            "url": "https://example.com/signup",
            "focusedElement": {"kind": "field"},
            "fields": []
        });
        let args = crate::transport::runtime_tools::PasteSecretToSliceArgs {
            credential_id: "demo".to_string(),
            field: crate::transport::runtime_tools::BrowserCredentialField::Password,
            submit: false,
            expected_host: Some("accounts.google.com".to_string()),
            expected_url: None,
            selector: None,
            field_id: None,
        };

        let error = ensure_browser_target_matches_expectations(&status, &args)
            .expect_err("wrong expected_host should fail");

        assert!(error.to_string().contains("does not match expected host"));
    }

    #[test]
    fn browser_fill_target_requires_focused_field_or_selector() {
        let status = serde_json::json!({
            "url": "https://example.com/signup",
            "focusedElement": {"kind": "button"},
            "fields": [{"selector": "#password", "field_id": "field:1"}]
        });

        ensure_browser_fill_target(&status, Some("#password"))
            .expect("known fillable selector should pass");
        ensure_browser_fill_target(&status, Some("field:1"))
            .expect("known fillable field id should pass");
        assert!(ensure_browser_fill_target(&status, None).is_err());
    }

    #[test]
    fn browser_secret_target_requires_an_editable_password_field() {
        let status = serde_json::json!({
            "focusedElement": {
                "kind": "field",
                "selector": "#password",
                "field_id": "field:password",
                "tag": "input",
                "type": "password",
                "disabled": false,
                "readOnly": false
            },
            "fields": [
                {
                    "kind": "field",
                    "selector": "#email",
                    "field_id": "field:email",
                    "tag": "input",
                    "type": "email",
                    "disabled": false,
                    "readOnly": false
                },
                {
                    "kind": "field",
                    "selector": "#password",
                    "field_id": "field:password",
                    "tag": "input",
                    "type": "password",
                    "disabled": false,
                    "readOnly": false
                },
                {
                    "kind": "field",
                    "selector": "#readonly-password",
                    "field_id": "field:readonly-password",
                    "tag": "input",
                    "type": "password",
                    "disabled": false,
                    "readOnly": true
                }
            ]
        });

        ensure_browser_secret_target_is_editable(&status, None)
            .expect("focused password field should be accepted");
        ensure_browser_secret_target_is_editable(&status, Some("#password"))
            .expect("password selector should be accepted");
        ensure_browser_secret_target_is_editable(&status, Some("field:password"))
            .expect("opaque password field id should be accepted");
        ensure_browser_secret_target_is_editable(&status, Some("field:email"))
            .expect("plain field admitted and tracked");
        assert!(
            ensure_browser_secret_target_is_editable(&status, Some("field:readonly-password"))
                .is_err()
        );
    }

    #[test]
    fn browser_username_target_accepts_only_text_or_email_inputs() {
        let status = serde_json::json!({
            "fields": [
                {"kind":"field","field_id":"f:text","tag":"input","type":"text","disabled":false,"readOnly":false},
                {"kind":"field","field_id":"f:email","tag":"input","type":"email","disabled":false,"readOnly":false,"autocomplete":"username"},
                {"kind":"field","field_id":"f:search","tag":"input","type":"search","disabled":false,"readOnly":false},
                {"kind":"field","field_id":"f:searchbox","tag":"input","type":"text","role":"searchbox","disabled":false,"readOnly":false},
                {"kind":"field","field_id":"f:url","tag":"input","type":"url","disabled":false,"readOnly":false},
                {"kind":"field","field_id":"f:password","tag":"input","type":"password","disabled":false,"readOnly":false},
                {"kind":"field","field_id":"f:textarea","tag":"textarea","disabled":false,"readOnly":false},
                {"kind":"field","field_id":"f:cc","tag":"input","type":"text","autocomplete":"cc-number","disabled":false,"readOnly":false},
                {"kind":"field","field_id":"f:otp","tag":"input","type":"text","autocomplete":"one-time-code","disabled":false,"readOnly":false},
                {"kind":"field","field_id":"f:addr","tag":"input","type":"text","autocomplete":"street-address","disabled":false,"readOnly":false},
                {"kind":"field","field_id":"f:num","tag":"input","type":"text","inputMode":"numeric","disabled":false,"readOnly":false}
            ]
        });
        ensure_browser_username_target_is_editable(&status, Some("f:text"))
            .expect("text input accepted");
        ensure_browser_username_target_is_editable(&status, Some("f:email"))
            .expect("email input accepted");
        for rejected in [
            "f:search",
            "f:searchbox",
            "f:url",
            "f:password",
            "f:textarea",
            "f:cc",
            "f:otp",
            "f:addr",
            "f:num",
        ] {
            assert!(
                ensure_browser_username_target_is_editable(&status, Some(rejected)).is_err(),
                "{rejected} must be refused for username fill"
            );
        }
    }
}
