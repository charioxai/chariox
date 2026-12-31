use serde::{Deserialize, Serialize};

const MAX_FILL_TEXT_BYTES: usize = 65_536;
const MAX_DOCUMENT_URL_BYTES: usize = 2_048;
const MAX_DIALOG_PROMPT_TEXT_BYTES: usize = 2_048;
pub const MIN_BROWSER_ACTION_TIMEOUT_MS: u64 = 100;
pub const MAX_BROWSER_ACTION_TIMEOUT_MS: u64 = 5_000;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BrowserLocatorAction {
    Click,
    Fill {
        text: String,
        append: bool,
        submit: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_document_url: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        username_target: bool,
    },
    Submit,
}

impl std::fmt::Debug for BrowserLocatorAction {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Click => formatter.write_str("Click"),
            Self::Submit => formatter.write_str("Submit"),
            Self::Fill {
                append,
                submit,
                username_target,
                ..
            } => formatter
                .debug_struct("Fill")
                .field("text", &"[redacted]")
                .field("append", append)
                .field("submit", submit)
                .field("username_target", username_target)
                .finish(),
        }
    }
}

impl BrowserLocatorAction {
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Click | Self::Submit => Ok(()),
            Self::Fill {
                text,
                expected_document_url,
                username_target,
                ..
            } => {
                if text.len() > MAX_FILL_TEXT_BYTES {
                    return Err(format!(
                        "browser fill text exceeds {MAX_FILL_TEXT_BYTES} UTF-8 bytes"
                    ));
                }
                if *username_target && expected_document_url.is_none() {
                    return Err(
                        "browser username fill requires an expected document URL".to_string()
                    );
                }
                if let Some(expected_document_url) = expected_document_url {
                    if expected_document_url.is_empty()
                        || expected_document_url.len() > MAX_DOCUMENT_URL_BYTES
                        || url::Url::parse(expected_document_url).is_err()
                    {
                        return Err("browser fill expected document URL is invalid".to_string());
                    }
                }
                Ok(())
            }
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::Click => "click",
            Self::Fill { .. } => "fill",
            Self::Submit => "submit",
        }
    }

    pub fn controller_value(&self) -> serde_json::Value {
        match self {
            Self::Click => serde_json::json!({ "kind": "click" }),
            Self::Fill {
                text,
                append,
                submit,
                expected_document_url,
                username_target,
            } => {
                let mut value = serde_json::json!({
                    "kind": "fill",
                    "text": text,
                    "append": append,
                    "submit": submit,
                    "expected_document_url": expected_document_url,
                });
                if *username_target {
                    value["username_target"] = serde_json::json!(true);
                }
                value
            }
            Self::Submit => serde_json::json!({ "kind": "submit" }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserControllerActionResult {
    pub browser_generation: u64,
    pub target_id: String,
    pub document_id: String,
    pub action_kind: String,
    #[serde(default)]
    pub dialog_opened: bool,
    pub attempts: u64,
    pub elapsed_ms: u64,
}

impl BrowserControllerActionResult {
    pub fn validate(
        &self,
        expected_target_id: &str,
        expected_document_id: &str,
        expected_action_kind: &str,
    ) -> Result<(), String> {
        if self.browser_generation == 0 || self.attempts == 0 {
            return Err(
                "browser controller action returned a zero generation or attempt count".to_string(),
            );
        }
        if self.target_id != expected_target_id || self.document_id != expected_document_id {
            return Err(
                "browser controller action changed target or document identity".to_string(),
            );
        }
        if self.action_kind != expected_action_kind {
            return Err("browser controller action changed action kind".to_string());
        }
        Ok(())
    }

    pub fn into_room_result(
        self,
        session_id: String,
        environment_id: String,
        runtime_generation: u64,
        tab_id: String,
        document_revision: u64,
        element_ref: String,
    ) -> RoomBrowserActionResult {
        RoomBrowserActionResult {
            session_id,
            environment_id,
            runtime_generation,
            tab_id,
            document_revision,
            element_ref,
            action_kind: self.action_kind,
            dialog_opened: self.dialog_opened,
            attempts: self.attempts,
            elapsed_ms: self.elapsed_ms,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomBrowserActionResult {
    pub session_id: String,
    pub environment_id: String,
    pub runtime_generation: u64,
    pub tab_id: String,
    pub document_revision: u64,
    pub element_ref: String,
    pub action_kind: String,
    pub dialog_opened: bool,
    pub attempts: u64,
    pub elapsed_ms: u64,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BrowserDialogAction {
    Accept { prompt_text: Option<String> },
    Dismiss,
}

impl std::fmt::Debug for BrowserDialogAction {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Accept { prompt_text } => formatter
                .debug_struct("Accept")
                .field("prompt_text", &prompt_text.as_ref().map(|_| "[redacted]"))
                .finish(),
            Self::Dismiss => formatter.write_str("Dismiss"),
        }
    }
}

impl BrowserDialogAction {
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Accept {
                prompt_text: Some(text),
            } if text.len() > MAX_DIALOG_PROMPT_TEXT_BYTES => Err(format!(
                "browser dialog prompt text exceeds {MAX_DIALOG_PROMPT_TEXT_BYTES} UTF-8 bytes"
            )),
            _ => Ok(()),
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::Accept { .. } => "accept",
            Self::Dismiss => "dismiss",
        }
    }

    pub fn prompt_text(&self) -> Option<&str> {
        match self {
            Self::Accept { prompt_text } => prompt_text.as_deref(),
            Self::Dismiss => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserControllerDialogResult {
    pub browser_generation: u64,
    pub target_id: String,
    pub document_id: String,
    pub action: String,
}

impl BrowserControllerDialogResult {
    pub fn validate(
        &self,
        target_id: &str,
        document_id: &str,
        action: &BrowserDialogAction,
    ) -> Result<(), String> {
        if self.browser_generation == 0 {
            return Err("browser controller dialog returned a zero generation".to_string());
        }
        if self.target_id != target_id || self.document_id != document_id {
            return Err(
                "browser controller dialog changed target or document identity".to_string(),
            );
        }
        if self.action != action.kind() {
            return Err("browser controller dialog changed action kind".to_string());
        }
        Ok(())
    }

    pub fn into_room_result(
        self,
        session_id: String,
        environment_id: String,
        runtime_generation: u64,
        tab_id: String,
        document_revision: u64,
    ) -> RoomBrowserDialogResult {
        RoomBrowserDialogResult {
            session_id,
            environment_id,
            runtime_generation,
            tab_id,
            document_revision,
            action: self.action,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomBrowserDialogResult {
    pub session_id: String,
    pub environment_id: String,
    pub runtime_generation: u64,
    pub tab_id: String,
    pub document_revision: u64,
    pub action: String,
}

pub fn validate_browser_action_timeout(timeout_ms: u64) -> Result<(), String> {
    if (MIN_BROWSER_ACTION_TIMEOUT_MS..=MAX_BROWSER_ACTION_TIMEOUT_MS).contains(&timeout_ms) {
        Ok(())
    } else {
        Err(format!(
            "browser action timeout must be between {MIN_BROWSER_ACTION_TIMEOUT_MS} and {MAX_BROWSER_ACTION_TIMEOUT_MS} milliseconds"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_actions_bound_fill_text_timeout_and_controller_identity() {
        assert!(BrowserLocatorAction::Fill {
            text: "😀".repeat(20_000),
            append: false,
            submit: false,
            expected_document_url: None,
            username_target: false,
        }
        .validate()
        .is_err());
        assert!(BrowserLocatorAction::Fill {
            text: "secret".to_string(),
            append: false,
            submit: false,
            expected_document_url: Some("not a URL".to_string()),
            username_target: false,
        }
        .validate()
        .is_err());
        assert!(BrowserLocatorAction::Fill {
            text: "demo-user".to_string(),
            append: false,
            submit: false,
            expected_document_url: None,
            username_target: true,
        }
        .validate()
        .is_err());
        assert!(BrowserLocatorAction::Fill {
            text: "demo-user".to_string(),
            append: false,
            submit: false,
            expected_document_url: Some("https://github.com/login".to_string()),
            username_target: true,
        }
        .validate()
        .is_ok());
        assert!(validate_browser_action_timeout(99).is_err());
        assert!(validate_browser_action_timeout(5_001).is_err());
        assert!(BrowserDialogAction::Accept {
            prompt_text: Some("😀".repeat(600)),
        }
        .validate()
        .is_err());

        let mut result = BrowserControllerActionResult {
            browser_generation: 1,
            target_id: "target-a".to_string(),
            document_id: "loader-a".to_string(),
            action_kind: "click".to_string(),
            dialog_opened: true,
            attempts: 2,
            elapsed_ms: 50,
        };
        assert!(result.validate("target-a", "loader-a", "click").is_ok());
        result.document_id = "loader-b".to_string();
        assert!(result.validate("target-a", "loader-a", "click").is_err());
    }
}
