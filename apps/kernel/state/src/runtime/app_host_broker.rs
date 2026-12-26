//! Shared backend SDK and view-host path for clipboard write and link open.
//! Neither raises an approval card: a person press or an agent acting on the
//! person's words succeeds directly, and an unsolicited App call is refused
//! with an error.
use super::{app_approved_operations::ApprovedOperations, state::Acting};
use crate::local::AppHostAction;
use chariox_app_runtime::{
    app_outbox::EventCatalog, wire::RemoteError, worker_peer::BrokerRequest,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::Semaphore;

pub const MAX_CLIPBOARD_BYTES: usize = 256 * 1024;
pub const MAX_LINK_BYTES: usize = 8 * 1024;

#[derive(Clone)]
pub struct AppHostBroker {
    clipboard_write: bool,
    admission: Arc<Semaphore>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Clipboard {
    text: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Link {
    url: String,
}

impl AppHostBroker {
    pub fn new(
        _store: crate::durable_state::DurableKernelStateStore,
        _owner: String,
        catalog: Arc<EventCatalog>,
        admission: Arc<Semaphore>,
    ) -> Self {
        Self {
            clipboard_write: catalog.app_catalog().allows_clipboard_write(),
            admission,
        }
    }

    pub async fn dispatch(&self, request: BrokerRequest) -> Result<Value, RemoteError> {
        authorize_host_callers(&request.callers, &request.method)?;
        self.request(&request.method, request.params).await
    }

    pub async fn request(&self, method: &str, params: Value) -> Result<Value, RemoteError> {
        self.request_admitted(method, params, None).await
    }
    pub async fn request_view(
        &self,
        method: &str,
        params: Value,
        authority: super::app_view_authority::AppViewAuthority,
        budget: super::app_operation_budget::AppOperationBudget,
    ) -> Result<Value, RemoteError> {
        self.request_admitted(method, params, Some((authority, budget)))
            .await
    }
    async fn request_admitted(
        &self,
        method: &str,
        params: Value,
        authority: Option<(
            super::app_view_authority::AppViewAuthority,
            super::app_operation_budget::AppOperationBudget,
        )>,
    ) -> Result<Value, RemoteError> {
        if method == "host.clipboard_write" && !self.clipboard_write {
            return Err(error("CAPABILITY_REQUIRED"));
        }
        let action = parse_action(method, params)?;
        let _permit = self
            .admission
            .clone()
            .try_acquire_owned()
            .map_err(|_| error("APP_BUSY"))?;
        if let Some((authority, budget)) = authority {
            authority
                .enqueue(|| {
                    budget
                        .check()
                        .map_err(|_| super::app_view_authority::not_granted())
                })
                .map_err(|err| error(&err.code))?;
        }
        let operation_id = format!("host-action-{:032x}", rand::random::<u128>());
        Ok(json!({
            "operationId": operation_id,
            "state": "accepted",
            "action": action,
        }))
    }
}

/// Only a person's press in the App or an agent acting on the person's request may copy text or
/// open a link. An App calling by itself (background, schedule, event or no caller) is refused
/// directly with an error and raises no card.
pub(crate) fn authorize_host_callers(callers: &[Value], method: &str) -> Result<(), RemoteError> {
    let approved = ApprovedOperations::default();
    match Acting::of(callers, &approved) {
        Ok(Acting::Person) | Ok(Acting::Agent(_)) | Ok(Acting::Approved(_)) => Ok(()),
        _ => Err(RemoteError {
            code: "APPROVAL_REQUIRED".into(),
            message: match method {
                "host.clipboard_write" => {
                    "Copying to the clipboard requires a person action or an agent request.".into()
                }
                "host.open_link" => {
                    "Opening a link requires a person action or an agent request.".into()
                }
                _ => "This App host action requires a person action or an agent request.".into(),
            },
            retryable: Some(false),
        }),
    }
}

fn parse_action(method: &str, params: Value) -> Result<AppHostAction, RemoteError> {
    match method {
        "host.clipboard_write" => {
            let Clipboard { text } =
                serde_json::from_value(params).map_err(|_| error("INVALID_ARGUMENT"))?;
            if text.len() > MAX_CLIPBOARD_BYTES
                || text.escape_debug().to_string().len() > MAX_CLIPBOARD_BYTES
                || serde_json::to_string(&text)
                    .map_err(|_| error("INVALID_ARGUMENT"))?
                    .len()
                    > MAX_CLIPBOARD_BYTES + 2
            {
                return Err(error("LIMIT_EXCEEDED"));
            }
            Ok(AppHostAction::ClipboardWrite { text })
        }
        "host.open_link" => {
            let Link { url } =
                serde_json::from_value(params).map_err(|_| error("INVALID_ARGUMENT"))?;
            if url.len() > MAX_LINK_BYTES {
                return Err(error("LIMIT_EXCEEDED"));
            }
            // Preserve the exact URL. Refuse trimming, control/bidi characters
            // and parser repairs that could disguise what the human opens.
            if url.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c,
                '\u{00ad}' | '\u{061c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' |
                '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}'))
                || url.contains('\\')
            { return Err(error("INVALID_ARGUMENT")); }
            let parsed = url::Url::parse(&url).map_err(|_| error("INVALID_ARGUMENT"))?;
            if !matches!(parsed.scheme(), "http" | "https")
                || parsed.host_str().is_none()
                || !parsed.username().is_empty()
                || parsed.password().is_some()
                || !url
                    .to_ascii_lowercase()
                    .starts_with(&format!("{}://", parsed.scheme()))
                || url
                    .get(parsed.scheme().len() + 3..)
                    .is_none_or(|authority| authority.starts_with('/'))
            {
                return Err(error("INVALID_ARGUMENT"));
            }
            Ok(AppHostAction::OpenLink { url })
        }
        _ => Err(error("METHOD_UNAVAILABLE")),
    }
}

fn error(code: &str) -> RemoteError {
    RemoteError {
        code: code.into(),
        message: "App host request did not complete".into(),
        retryable: Some(matches!(code, "APP_BUSY" | "STORAGE_UNAVAILABLE")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn host_arguments_are_bounded_and_links_are_exact_http_urls() {
        for url in [
            "file:///tmp/a",
            "javascript:alert(1)",
            "data:text/plain,x",
            "mailto:a@b",
            "//example.org",
            "https:example.org",
            "https://trusted.example@evil.example/",
            "https://user:password@example.org/",
            "https://:password@example.org/",
            "https:///example.org",
            "https://example.org/\n",
            "https://example.org/\u{202e}abc",
            "https://example.org\\path",
        ] {
            assert_eq!(
                parse_action("host.open_link", json!({"url":url}))
                    .unwrap_err()
                    .code,
                "INVALID_ARGUMENT",
                "{url:?}"
            );
        }
        for url in [
            "https://example.org/a?b=%20#c",
            "HTTP://example.org",
            "http://localhost:8080",
            "https://bücher.example/path",
        ] {
            assert_eq!(
                parse_action("host.open_link", json!({"url":url})).unwrap(),
                AppHostAction::OpenLink { url: url.into() }
            );
        }
        assert!(parse_action(
            "host.clipboard_write",
            json!({"text":"é".repeat(MAX_CLIPBOARD_BYTES / 2)})
        )
        .is_ok());
        assert_eq!(
            parse_action(
                "host.clipboard_write",
                json!({"text":"é".repeat(MAX_CLIPBOARD_BYTES / 2 + 1)})
            )
            .unwrap_err()
            .code,
            "LIMIT_EXCEEDED"
        );
        assert_eq!(
            parse_action(
                "host.open_link",
                json!({"url": format!("https://example.org/{}", "x".repeat(MAX_LINK_BYTES))})
            )
            .unwrap_err()
            .code,
            "LIMIT_EXCEEDED"
        );
        assert_eq!(
            parse_action(
                "host.clipboard_write",
                json!({"text":"\u{1b}".repeat(MAX_CLIPBOARD_BYTES / 4)})
            )
            .unwrap_err()
            .code,
            "LIMIT_EXCEEDED"
        );
        assert!(parse_action("host.clipboard_write", json!({"text":"", "owner":"bob"})).is_err());
        assert!(parse_action("host.clipboard_read", json!({})).is_err());
    }

    #[test]
    fn host_actions_allow_person_or_agent_and_refuse_unsolicited_callers_without_cards() {
        let person = json!({"kind":"human","id":"owner"});
        let agent = json!({"kind":"agent","id":"assistant","operation_id":"op-1"});
        let background = json!({"kind":"background","id":"schedule"});
        assert!(authorize_host_callers(std::slice::from_ref(&person), "host.open_link").is_ok());
        assert!(
            authorize_host_callers(std::slice::from_ref(&agent), "host.clipboard_write").is_ok()
        );
        assert!(authorize_host_callers(&[person, agent], "host.open_link").is_ok());
        for unsolicited in [&[][..], std::slice::from_ref(&background)] {
            assert_eq!(
                authorize_host_callers(unsolicited, "host.open_link")
                    .unwrap_err()
                    .code,
                "APPROVAL_REQUIRED"
            );
            assert_eq!(
                authorize_host_callers(unsolicited, "host.clipboard_write")
                    .unwrap_err()
                    .code,
                "APPROVAL_REQUIRED"
            );
        }
    }
}
