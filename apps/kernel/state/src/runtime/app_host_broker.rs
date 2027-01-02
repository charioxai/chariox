// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Shared backend SDK and view-host path for clipboard write and link open.
//! Neither raises an approval card: a person press or an agent acting on the
//! person's words succeeds directly, and an unsolicited App call is refused
//! with an error.
use super::{app_approved_operations::ApprovedOperations, state::Acting};
use crate::local::AppHostAction;
use crate::runtime::bounded_process::AsyncChildOwner;
use chariox_app_runtime::{
    app_catalog::{Actor, CallerContext},
    app_outbox::EventCatalog,
    wire::RemoteError,
    worker_peer::BrokerRequest,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::Semaphore;

pub const MAX_CLIPBOARD_BYTES: usize = 256 * 1024;
pub const MAX_LINK_BYTES: usize = 8 * 1024;
const CLIPBOARD_HELPER_TIMEOUT: Duration = Duration::from_secs(2);
const OPEN_LINK_STARTUP_WAIT: Duration = Duration::from_millis(500);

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
        caller: &CallerContext,
        authority: super::app_view_authority::AppViewAuthority,
        budget: super::app_operation_budget::AppOperationBudget,
    ) -> Result<Value, RemoteError> {
        let caller_value = caller_context_value(caller);
        authorize_host_callers(std::slice::from_ref(&caller_value), method)?;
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
        {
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
        }
        execute_host_action(&action).await?;
        let operation_id = format!("host-action-{:032x}", rand::random::<u128>());
        Ok(json!({
            "operationId": operation_id,
            "state": "accepted",
            "action": action,
        }))
    }
}

pub(crate) fn caller_context_value(caller: &CallerContext) -> Value {
    match &caller.actor {
        Actor::Human(id) => json!({
            "kind": "human",
            "id": id,
            "operation_id": caller.operation_id,
        }),
        Actor::Agent(id) | Actor::AgentForOwner(id) => json!({
            "kind": "agent",
            "id": id,
            "operation_id": caller.operation_id,
        }),
        Actor::Background(_) => json!({
            "kind": "background",
            "operation_id": caller.operation_id,
        }),
    }
}

async fn execute_host_action(action: &AppHostAction) -> Result<(), RemoteError> {
    match action {
        AppHostAction::ClipboardWrite { text } => write_host_clipboard(text).await,
        AppHostAction::OpenLink { url } => open_host_link(url).await,
    }
}

fn env_non_empty(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty())
}

async fn write_host_clipboard(text: &str) -> Result<(), RemoteError> {
    let mut candidates: Vec<(&str, &[&str])> = Vec::new();
    if cfg!(target_os = "macos") {
        candidates.push(("pbcopy", &[]));
    } else {
        if env_non_empty("WAYLAND_DISPLAY") {
            candidates.push(("wl-copy", &[]));
        }
        if env_non_empty("DISPLAY") {
            candidates.push(("xclip", &["-selection", "clipboard"]));
            candidates.push(("xsel", &["--clipboard", "--input"]));
        }
    }
    for (program, args) in candidates {
        let mut child = match Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
        {
            Ok(child) => child,
            Err(_) => continue,
        };
        let stdin = child.stdin.take();
        let bytes = text.as_bytes();
        let outcome = tokio::time::timeout(CLIPBOARD_HELPER_TIMEOUT, async {
            if let Some(mut stdin) = stdin {
                stdin.write_all(bytes).await?;
                stdin.shutdown().await?;
                drop(stdin);
            }
            AsyncChildOwner::supervised_wait(&mut child).await
        })
        .await;
        match outcome {
            Ok(Ok(status)) if status.success() => return Ok(()),
            Ok(Ok(_)) => continue,
            Ok(Err(_)) | Err(_) => {
                let _ = child.kill().await;
                continue;
            }
        }
    }
    Err(RemoteError {
        code: "CLIPBOARD_UNAVAILABLE".into(),
        message: "The host clipboard is unavailable on this machine.".into(),
        retryable: Some(false),
    })
}

async fn open_host_link(url: &str) -> Result<(), RemoteError> {
    if !cfg!(target_os = "macos") && !env_non_empty("WAYLAND_DISPLAY") && !env_non_empty("DISPLAY")
    {
        return Err(RemoteError {
            code: "LINK_NOT_OPENED".into(),
            message: "The link could not be opened on this host.".into(),
            retryable: Some(false),
        });
    }
    let program = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let mut child = match Command::new(program)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => {
            return Err(RemoteError {
                code: "LINK_NOT_OPENED".into(),
                message: "The link could not be opened on this host.".into(),
                retryable: Some(false),
            });
        }
    };
    match tokio::time::timeout(
        OPEN_LINK_STARTUP_WAIT,
        AsyncChildOwner::supervised_wait(&mut child),
    )
    .await
    {
        Ok(Ok(status)) if status.success() => Ok(()),
        Ok(Ok(_)) | Ok(Err(_)) => Err(RemoteError {
            code: "LINK_NOT_OPENED".into(),
            message: "The link could not be opened on this host.".into(),
            retryable: Some(false),
        }),
        // On Linux xdg-open often launches the browser in the foreground and waits for it to
        // close; detach reaping once the opener has started cleanly.
        Err(_) => {
            tokio::spawn(async move {
                let _ = AsyncChildOwner::supervised_wait(&mut child).await;
            });
            Ok(())
        }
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

/// What an App does on the owner's computer needs the owner's consent, and a guest's words do not
/// carry it: an agent working on what a guest wrote gets this refusal instead of the action. So
/// does an Assistant on another machine whose kernel does not look for a guest's words, after the
/// machine list was read again (`assistant_word_refusal`).
pub(crate) async fn refuse_for_a_guest(
    state: &super::state::KernelRuntimeState,
    callers: &[Value],
) -> Result<(), RemoteError> {
    let refusal = |message: &str, retryable| RemoteError {
        code: "APPROVAL_REQUIRED".into(),
        message: message.into(),
        retryable: Some(retryable),
    };
    let agents: Vec<&str> = callers
        .iter()
        .filter(|caller| caller["kind"] == "agent")
        .filter_map(|caller| caller["id"].as_str())
        .collect();
    for agent in &agents {
        if state.agent_sends_for_a_guest(agent) {
            return Err(refusal(
                "A guest asked for this. It is done as soon as the owner asks for it in this Room.",
                false,
            ));
        }
    }
    for agent in agents {
        let Some(kernel) = agent.strip_prefix("assistant@") else {
            continue;
        };
        if let Some((message, retryable)) = state.assistant_word_refusal(kernel).await {
            return Err(refusal(message, retryable));
        }
    }
    Ok(())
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
        assert_eq!(
            authorize_host_callers(
                &[caller_context_value(&CallerContext {
                    actor: Actor::Background("cron".into()),
                    room_id: None,
                    operation_id: "bg-1".into(),
                    task_id: None,
                    turn_id: None,
                })],
                "host.open_link"
            )
            .unwrap_err()
            .code,
            "APPROVAL_REQUIRED"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn host_actions_execute_on_host_and_fail_explicitly_when_unavailable() {
        use std::os::unix::fs::PermissionsExt;

        struct EnvGuard(Vec<(&'static str, Option<std::ffi::OsString>)>);
        impl EnvGuard {
            fn capture(keys: &[&'static str]) -> Self {
                Self(keys.iter().map(|k| (*k, std::env::var_os(k))).collect())
            }
        }
        impl Drop for EnvGuard {
            fn drop(&mut self) {
                for (k, v) in &self.0 {
                    match v {
                        Some(val) => std::env::set_var(k, val),
                        None => std::env::remove_var(k),
                    }
                }
            }
        }

        let dir = crate::test_support::TestTempDir::new("chariox-r2248-host-exec");
        let copied_file = dir.path().join("copied.txt");
        let opened_file = dir.path().join("opened.txt");

        let clip_script = if cfg!(target_os = "macos") {
            "pbcopy"
        } else {
            "wl-copy"
        };
        let open_script = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };

        let clip_bin = dir.path().join(clip_script);
        std::fs::write(
            &clip_bin,
            format!(
                "#!/bin/sh\nPATH=/usr/bin:/bin\ncat > '{}'\n",
                copied_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&clip_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

        let open_bin = dir.path().join(open_script);
        std::fs::write(
            &open_bin,
            format!(
                "#!/bin/sh\nPATH=/usr/bin:/bin\nprintf '%s' \"$1\" > '{}'\n",
                opened_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&open_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

        let _guard = EnvGuard::capture(&["PATH", "WAYLAND_DISPLAY", "DISPLAY"]);
        std::env::set_var("PATH", dir.path());
        std::env::set_var("WAYLAND_DISPLAY", "wayland-0");
        std::env::remove_var("DISPLAY");

        execute_host_action(&AppHostAction::ClipboardWrite {
            text: "agent copied payload".into(),
        })
        .await
        .expect("host clipboard write must succeed when OS clipboard tool works");
        assert_eq!(
            std::fs::read_to_string(&copied_file).unwrap(),
            "agent copied payload"
        );

        execute_host_action(&AppHostAction::OpenLink {
            url: "https://example.org/docs".into(),
        })
        .await
        .expect("host link open must succeed when OS opener works");
        assert_eq!(
            std::fs::read_to_string(&opened_file).unwrap(),
            "https://example.org/docs"
        );

        // Headless Linux (no WAYLAND_DISPLAY or DISPLAY) fails immediately without invoking tools.
        if !cfg!(target_os = "macos") {
            std::env::remove_var("WAYLAND_DISPLAY");
            std::env::remove_var("DISPLAY");
            assert_eq!(
                execute_host_action(&AppHostAction::ClipboardWrite { text: "x".into() })
                    .await
                    .unwrap_err()
                    .code,
                "CLIPBOARD_UNAVAILABLE"
            );
            assert_eq!(
                execute_host_action(&AppHostAction::OpenLink {
                    url: "https://example.org/".into()
                })
                .await
                .unwrap_err()
                .code,
                "LINK_NOT_OPENED"
            );
            std::env::set_var("WAYLAND_DISPLAY", "wayland-0");
        }

        // Stalled clipboard helper times out within CLIPBOARD_HELPER_TIMEOUT; foreground opener
        // detaches after OPEN_LINK_STARTUP_WAIT instead of blocking indefinitely.
        let stall_dir = crate::test_support::TestTempDir::new("chariox-r2248-host-stall");
        let stall_clip = stall_dir.path().join(clip_script);
        std::fs::write(&stall_clip, "#!/bin/sh\nexec /bin/sleep 30\n").unwrap();
        std::fs::set_permissions(&stall_clip, std::fs::Permissions::from_mode(0o755)).unwrap();
        let stall_open = stall_dir.path().join(open_script);
        std::fs::write(&stall_open, "#!/bin/sh\nexec /bin/sleep 1\n").unwrap();
        std::fs::set_permissions(&stall_open, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("PATH", stall_dir.path());

        let clip_started = std::time::Instant::now();
        assert_eq!(
            execute_host_action(&AppHostAction::ClipboardWrite {
                text: "stalled".into()
            })
            .await
            .unwrap_err()
            .code,
            "CLIPBOARD_UNAVAILABLE"
        );
        assert!(
            clip_started.elapsed() < Duration::from_secs(5),
            "stalled clipboard helper must time out promptly"
        );

        let open_started = std::time::Instant::now();
        execute_host_action(&AppHostAction::OpenLink {
            url: "https://example.org/foreground".into(),
        })
        .await
        .expect("foreground-blocking link opener must detach cleanly after startup wait");
        assert!(
            open_started.elapsed() < Duration::from_millis(1500),
            "link opener must not block waiting for launched browser exit"
        );

        // When no host tool exists on PATH, fail explicitly instead of silently succeeding.
        let empty = crate::test_support::TestTempDir::new("chariox-r2248-host-empty");
        std::env::set_var("PATH", empty.path());
        assert_eq!(
            execute_host_action(&AppHostAction::ClipboardWrite { text: "x".into() })
                .await
                .unwrap_err()
                .code,
            "CLIPBOARD_UNAVAILABLE"
        );
        assert_eq!(
            execute_host_action(&AppHostAction::OpenLink {
                url: "https://example.org/".into()
            })
            .await
            .unwrap_err()
            .code,
            "LINK_NOT_OPENED"
        );
    }
}
