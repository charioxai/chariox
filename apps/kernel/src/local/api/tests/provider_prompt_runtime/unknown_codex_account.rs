//! MP-08 / MP-10 / MP-11: missing optional usage must not repeat first-use auth.
use super::*;
use crate::local::StartProviderLoginRequest;
use std::io::{Read, Write};

#[test]
#[ignore = "fake official app-server child for the first-prompt regression"]
fn first_prompt_codex_app_server() {
    let endpoint = std::env::var("UIQA_CODEX_LISTEN").unwrap();
    let listener = std::net::TcpListener::bind(endpoint.trim_start_matches("ws://")).unwrap();
    writeln!(
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(std::env::var("UIQA_CODEX_LAUNCHES").unwrap())
            .unwrap(),
        "{}",
        std::process::id()
    )
    .unwrap();
    for stream in listener.incoming() {
        let mut stream = stream.unwrap();
        std::thread::spawn(move || {
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let mut header = [0; 64];
            if stream
                .peek(&mut header)
                .is_ok_and(|n| header[..n].starts_with(b"GET /readyz "))
            {
                let _ = stream.read(&mut header);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
                return;
            }
            let Ok(mut socket) = tokio_tungstenite::tungstenite::accept(stream) else {
                return;
            };
            while let Ok(message) = socket.read() {
                let Ok(text) = message.to_text() else {
                    continue;
                };
                let Ok(request) = serde_json::from_str::<serde_json::Value>(text) else {
                    continue;
                };
                if let Some(log) = std::env::var_os("UIQA_CODEX_REQUESTS") {
                    let mut log = fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(log)
                        .unwrap();
                    writeln!(log, "{request}").unwrap();
                }
                let Some(id) = request.get("id") else {
                    continue;
                };
                let method = request["method"].as_str().unwrap_or_default();
                let gone_thread = std::env::var("UIQA_CODEX_GONE_THREAD").ok();
                let response = if matches!(method, "account/rateLimits/read" | "account/usage/read")
                {
                    serde_json::json!({"id":id,"error":{"code":-32601,"message":"optional usage unavailable"}})
                } else if method == "thread/resume"
                    && gone_thread.is_some()
                    && request["params"]["threadId"].as_str() == gone_thread.as_deref()
                {
                    // Codex's own refusal when the thread's rollout file is missing.
                    serde_json::json!({"id":id,"error":{"code":-32600,"message":format!(
                        "no rollout found for thread id {}",
                        gone_thread.unwrap()
                    )}})
                } else {
                    let result = match method {
                        "account/read" => {
                            let mut log = fs::OpenOptions::new()
                                .create(true)
                                .append(true)
                                .open(std::env::var("UIQA_CODEX_CHECKS").unwrap())
                                .unwrap();
                            writeln!(log, "check").unwrap();
                            if std::env::var_os("UIQA_CODEX_SIGNED_OUT").is_some() {
                                serde_json::json!({"account":null,"requiresOpenaiAuth":true})
                            } else {
                                serde_json::json!({"account":{},"requiresOpenaiAuth":true})
                            }
                        }
                        "account/login/start" => {
                            serde_json::json!({"type":"chatgptDeviceCode","loginId":"synthetic-pending","verificationUrl":"https://example.invalid/device","userCode":"SYNTHETIC"})
                        }
                        "thread/start" | "thread/resume" => {
                            serde_json::json!({"thread":{"id":"fixture-thread"},"model":"gpt-6-luna"})
                        }
                        "turn/start" => {
                            serde_json::json!({"turn":{"id":"fixture-turn","status":"inProgress"}})
                        }
                        _ => serde_json::json!({}),
                    };
                    serde_json::json!({"id":id,"result":result})
                };
                if socket
                    .send(tokio_tungstenite::tungstenite::Message::Text(
                        response.to_string().into(),
                    ))
                    .is_err()
                {
                    break;
                }
            }
        });
    }
}

pub(super) struct CodexPromptFixture {
    pub(super) harness: LocalRouterTestHarness,
    profile_id: String,
    checks: std::path::PathBuf,
    launches: std::path::PathBuf,
    pub(super) session_id: String,
    pub(super) agent_id: String,
    attachment_id: String,
    _worktree: crate::test_support::TestWorktree,
}

impl Drop for CodexPromptFixture {
    fn drop(&mut self) {
        crate::provider::invalidate_codex_account_endpoint("local", &self.profile_id);
    }
}

impl CodexPromptFixture {
    fn new(label: &str, signed_out: bool) -> Self {
        Self::with_server_env(label, signed_out, &[])
    }

    /// `server_env` is exported to the fake app-server, e.g. `UIQA_CODEX_GONE_THREAD`.
    pub(super) fn with_server_env(
        label: &str,
        signed_out: bool,
        server_env: &[(&str, &str)],
    ) -> Self {
        let worktree = crate::test_support::TestWorktree::new(label);
        let root = worktree.path().to_path_buf();
        std::env::set_var("CHARIOX_HOME", root.join("state"));
        std::env::set_var("HOME", root.join("home"));
        let source = root.join("codex-source");
        let executable = root.join("codex");
        let checks = root.join("checks");
        let launches = root.join("launches");
        let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
        let mut server_exports = if signed_out {
            "export UIQA_CODEX_SIGNED_OUT=1\n".to_string()
        } else {
            String::new()
        };
        for (name, value) in server_env {
            server_exports.push_str(&format!("export {name}={}\n", quote(value)));
        }
        fs::write(&source, format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo fixture; exit; fi\nwhile [ \"$#\" -gt 0 ]; do if [ \"$1\" = --listen ]; then shift; export UIQA_CODEX_LISTEN=\"$1\"; break; fi; shift; done\n{server_exports}export UIQA_CODEX_CHECKS={}\nexport UIQA_CODEX_LAUNCHES={}\nexec {} --exact {} --ignored --nocapture\n",
            quote(checks.to_str().unwrap()), quote(launches.to_str().unwrap()),
            quote(std::env::current_exe().unwrap().to_str().unwrap()),
            quote("local::api::tests::provider_prompt_runtime::unknown_codex_account::first_prompt_codex_app_server"),
        )).unwrap();
        assert!(std::process::Command::new("install")
            .args(["-m", "700"])
            .arg(&source)
            .arg(&executable)
            .status()
            .unwrap()
            .success());
        std::env::set_var("CHARIOX_CODEX_BIN", &executable);
        let harness = LocalRouterTestHarness::new();
        let profile = harness.with_app(|app| {
            let profile = app
                .provider_account_profile_registry()
                .create_managed("local", "codex", label)
                .unwrap();
            crate::test_support::seed_account_models(
                &app.provider_catalog_projection_store(),
                "local",
                "codex",
                &profile.profile_id,
                &["gpt-6-luna"],
            );
            profile
        });
        let (session, agent) = match harness
            .dispatch(LocalDaemonRequest::CreateSession(
                worktree.session_request(),
            ))
            .unwrap()
        {
            LocalDaemonResponse::SessionCreated {
                session,
                agent: Some(agent),
                ..
            } => (session, agent),
            _ => panic!("expected session"),
        };
        harness
            .dispatch(LocalDaemonRequest::UpdateAgentProfile(
                UpdateAgentProfileRequest {
                    session_id: session.id().into(),
                    agent_id: agent.id().into(),
                    provider: Some("codex".into()),
                    account_profile: Some(profile.profile_id.clone()),
                    model: Some("gpt-6-luna".into()),
                    effort: Some("low".into()),
                    clear_effort: false,
                    service_tier: None,
                    clear_service_tier: false,
                    reason: None,
                },
            ))
            .unwrap();
        let attachment = match harness
            .dispatch(LocalDaemonRequest::AttachToSession(
                AttachToSessionRequest {
                    session_id: session.id().into(),
                    client_id: "first-prompt".into(),
                    capability_level: ClientCapabilityLevel::FullTerminal,
                },
            ))
            .unwrap()
        {
            LocalDaemonResponse::SessionAttached { attachment } => attachment,
            _ => panic!("expected attachment"),
        };
        Self {
            harness,
            profile_id: profile.profile_id,
            checks,
            launches,
            session_id: session.id().into(),
            agent_id: agent.id().into(),
            attachment_id: attachment.id().into(),
            _worktree: worktree,
        }
    }

    fn submit(&self) -> Result<LocalDaemonResponse, DaemonError> {
        self.submit_text("reply briefly")
    }

    pub(super) fn submit_text(&self, prompt: &str) -> Result<LocalDaemonResponse, DaemonError> {
        self.harness
            .dispatch(LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
                session_id: self.session_id.clone(),
                attachment_id: self.attachment_id.clone(),
                target_agent_id: Some(self.agent_id.clone()),
                prompt: prompt.into(),
                attachments: Vec::new(),
            }))
    }

    fn count(path: &std::path::Path) -> usize {
        fs::read_to_string(path).unwrap_or_default().lines().count()
    }

    pub(super) fn end(&self) {
        self.harness
            .dispatch(LocalDaemonRequest::EndSession(EndSessionRequest {
                session_id: self.session_id.clone(),
            }))
            .unwrap();
    }
}

#[test]
fn unknown_codex_account_checks_once_without_optional_usage() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let fixture = CodexPromptFixture::new("unknown-codex-no-usage", false);
    for _ in 0..2 {
        assert!(matches!(
            fixture.submit().unwrap(),
            LocalDaemonResponse::PromptSubmitted { .. }
        ));
    }
    assert_eq!(CodexPromptFixture::count(&fixture.checks), 1,
        "MP-08: optional usage unavailability must not run account/read again during the cold launch");
    fixture.end();
}

#[test]
fn unknown_codex_first_prompt_keeps_pending_device_login_server() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let fixture = CodexPromptFixture::new("unknown-codex-pending-login", true);
    assert!(matches!(
        fixture
            .harness
            .dispatch(LocalDaemonRequest::StartProviderLogin(
                StartProviderLoginRequest {
                    provider: "codex".into(),
                    account_profile: fixture.profile_id.clone(),
                    method: Some("device_code".into()),
                }
            ))
            .unwrap(),
        LocalDaemonResponse::ProviderLoginStarted { .. }
    ));
    assert_eq!(CodexPromptFixture::count(&fixture.launches), 1);
    assert!(matches!(
        fixture.submit().unwrap_err(),
        DaemonError::ProviderProfileRefused {
            reason: crate::error::ProviderProfileRefusal::Unauthenticated,
            ..
        }
    ));
    assert_eq!(
        CodexPromptFixture::count(&fixture.launches),
        1,
        "MP-08: the first-prompt check must keep the server that owns the pending device challenge"
    );
    fixture.end();
}
