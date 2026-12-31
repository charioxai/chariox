// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! OpenCode native permission request bridging into runtime interactions.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use crate::error::DaemonError;
use crate::provider::opencode_client::OpenCodePermissionRequest;
use crate::provider::run_actor::{
    ProviderNativeInteractionBridge, ProviderNativeInteractionResolution,
};
use crate::provider::{OpenCodeClient, RuntimeProviderRun};

use super::OpenCodeRuntimeState;

pub fn handle_permission_request(
    run: &RuntimeProviderRun,
    state: &mut OpenCodeRuntimeState,
    provider_run_id: &str,
    native_interaction_bridge: Option<Arc<dyn ProviderNativeInteractionBridge>>,
    request: &OpenCodePermissionRequest,
) -> Result<(), DaemonError> {
    crate::logging::debug_with_fields(
        "provider.opencode.permission",
        "received opencode permission request",
        serde_json::json!({
            "provider_run_id": provider_run_id,
            "session_id": state.session_id(),
            "request_id": request.id,
            "permission": request.permission,
            "tool": request.tool,
            "command": request.command,
            "cwd": request.cwd,
            "patterns": request.patterns,
        }),
    );
    let origin = permission_origin(run, state, request);
    let response = resolve_permission_interaction(run, native_interaction_bridge, request, origin)?;
    crate::logging::debug_with_fields(
        "provider.opencode.permission",
        "replying to opencode permission request",
        serde_json::json!({
            "provider_run_id": provider_run_id,
            "session_id": state.session_id(),
            "request_id": request.id,
            "response": response,
        }),
    );
    let client = OpenCodeClient::new(provider_run_id, state.base_url())?;
    if response == "always" {
        // The rules come first: the answer lets the turn go on to its next question.
        state
            .session_allowed
            .extend(request.session_patterns.iter().map(|pattern| {
                serde_json::json!({
                    "permission": request.permission, "pattern": pattern, "action": "allow",
                })
            }));
        client.update_session_permissions(
            state.session_id(),
            crate::provider::opencode_binding::session_rules(run, &state.session_allowed),
        )?;
        return client.reply_permission(state.session_id(), &request.id, "once");
    }
    client.reply_permission(state.session_id(), &request.id, response)
}

fn permission_origin(
    run: &RuntimeProviderRun,
    state: &OpenCodeRuntimeState,
    request: &OpenCodePermissionRequest,
) -> Option<crate::session::NativeInteractionOrigin> {
    let message_id = request.message_id.as_ref()?;
    let parent = state.message_parent_ids.get(message_id)?.as_deref()?;
    match state.active_user_message_id.as_deref() {
        Some(active) if state.matches_prompt_parent(Some(active), Some(parent)) => {
            state.native_approval_origin.clone()
        }
        Some(_) => None,
        None => Some(crate::session::NativeInteractionOrigin::NativeTurn {
            provider_run_id: run.id().into(),
            native_turn_id: parent.into(),
        }),
    }
}

fn resolve_permission_interaction(
    run: &RuntimeProviderRun,
    native_interaction_bridge: Option<Arc<dyn ProviderNativeInteractionBridge>>,
    request: &OpenCodePermissionRequest,
    origin: Option<crate::session::NativeInteractionOrigin>,
) -> Result<&'static str, DaemonError> {
    if request_touches_unfenced_workspace_live_sync_root(run, request) {
        crate::logging::warn_with_fields(
            "provider.opencode.permission",
            "rejecting opencode native write request for protected workspace live sync root",
            serde_json::json!({
                "provider_run_id": run.id(),
                "session_id": run.session_id(),
                "request_id": request.id,
                "permission": request.permission,
                "patterns": request.patterns,
                "cwd": request.cwd,
            }),
        );
        return Ok("reject");
    }
    let Some(bridge) = native_interaction_bridge else {
        return Ok("reject");
    };
    let Some(agent_id) = run.agent_instance_id() else {
        return Ok("reject");
    };
    let level = match request.permission.as_str() {
        "edit" | "task" => crate::session::RuntimeInteractionLevel::Critical,
        _ => crate::session::RuntimeInteractionLevel::Warning,
    };
    let title = Some(format!(
        "OpenCode {} approval required",
        humanize_permission_name(&request.permission)
    ));
    let mut message = format!(
        "Approve OpenCode {} request?",
        humanize_permission_name(&request.permission).to_lowercase()
    );
    if let Some(tool) = request
        .tool
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        message.push_str(&format!("\n\ntool: {tool}"));
    }
    if let Some(command) = request
        .command
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        message.push_str(&format!("\n\ncommand: {command}"));
    }
    if let Some(cwd) = request
        .cwd
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        message.push_str(&format!("\n\ncwd: {cwd}"));
    }
    if let Some(reason) = request
        .reason
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        message.push_str(&format!("\n\nreason: {reason}"));
    }
    if !request.patterns.is_empty() {
        message.push_str(&format!("\n\npatterns: {}", request.patterns.join(", ")));
    }
    let interaction = crate::session::RuntimeInteraction::new(
        format!("opencode-permission-{}", request.id),
        agent_id,
        crate::session::RuntimeInteractionKind::Permission,
        level,
        title,
        message,
        vec![
            crate::session::RuntimeInteractionChoice::new(
                "allow_once",
                "Allow once",
                "allow_once",
                Some(crate::session::RuntimeInteractionChoiceStyle::Primary),
            ),
            crate::session::RuntimeInteractionChoice::new(
                "allow_session",
                "Allow for session",
                "allow_session",
                Some(crate::session::RuntimeInteractionChoiceStyle::Secondary),
            ),
            crate::session::RuntimeInteractionChoice::new(
                "deny",
                "Deny",
                "deny",
                Some(crate::session::RuntimeInteractionChoiceStyle::Danger),
            ),
        ],
        None,
        None,
        None,
    );
    crate::logging::debug_with_fields(
        "provider.opencode.permission",
        "bridging opencode permission request to runtime interaction",
        serde_json::json!({
            "provider_run_id": run.id(),
            "session_id": run.session_id(),
            "agent_id": agent_id,
            "request_id": request.id,
            "interaction_id": interaction.id(),
            "permission": request.permission,
        }),
    );
    let interaction = interaction.with_native_origin(origin);
    let resolution = bridge.request_blocking(run.session_id(), interaction)?;
    crate::logging::debug_with_fields(
        "provider.opencode.permission",
        "runtime interaction resolved for opencode permission request",
        serde_json::json!({
            "provider_run_id": run.id(),
            "session_id": run.session_id(),
            "request_id": request.id,
            "status": resolution.status,
            "choice_id": resolution.choice_id,
            "reply": resolution.reply,
        }),
    );
    Ok(map_permission_resolution_to_opencode_response(&resolution))
}

fn request_touches_unfenced_workspace_live_sync_root(
    run: &RuntimeProviderRun,
    request: &OpenCodePermissionRequest,
) -> bool {
    if !run.requires_workspace_live_sync() || crate::provider::workspace_write_fence_active(run) {
        return false;
    }
    if !matches!(
        request.permission.as_str(),
        "bash" | "edit" | "write" | "multiedit" | "apply_patch" | "external_directory"
    ) {
        return false;
    }
    let cwd = request.cwd.as_deref().map(Path::new);
    run.workspace_live_sync_roots().iter().any(|root| {
        request
            .command
            .as_deref()
            .is_some_and(|command| text_mentions_root_path(command, root))
            || request
                .patterns
                .iter()
                .any(|pattern| path_text_touches_root(pattern, root, cwd))
            || (request.patterns.is_empty()
                && request.permission != "bash"
                && request
                    .cwd
                    .as_deref()
                    .is_some_and(|cwd| path_text_touches_root(cwd, root, None)))
            || (request.permission == "bash"
                && request
                    .command
                    .as_deref()
                    .is_some_and(|command| bash_relative_write_touches_root(command, cwd, root)))
    })
}

fn path_text_touches_root(text: &str, root: &Path, cwd: Option<&Path>) -> bool {
    if text_mentions_root_path(text, root) {
        return true;
    }
    let trimmed = text
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim_end_matches('*')
        .trim_end_matches('/');
    let path = Path::new(trimmed);
    let resolved = if path.is_absolute() {
        Some(path.to_path_buf())
    } else {
        cwd.filter(|cwd| cwd.is_absolute())
            .map(|cwd| cwd.join(path))
    };
    resolved
        .as_deref()
        .is_some_and(|path| normalize_path(path).starts_with(normalize_path(root)))
}

fn text_mentions_root_path(text: &str, root: &Path) -> bool {
    let root_text = root.to_string_lossy();
    let mut remaining = text;
    while let Some(index) = remaining.find(root_text.as_ref()) {
        let after_index = index + root_text.len();
        let after = remaining[after_index..].chars().next();
        if match after {
            None => true,
            Some(ch) => {
                ch == '/'
                    || ch.is_whitespace()
                    || matches!(ch, '"' | '\'' | '`' | ',' | ';' | '&' | '|')
            }
        } {
            return true;
        }
        remaining = &remaining[after_index..];
    }
    false
}

fn bash_relative_write_touches_root(command: &str, cwd: Option<&Path>, root: &Path) -> bool {
    let Some(cwd) = cwd else {
        return false;
    };
    if !path_text_touches_root(&cwd.display().to_string(), root, None) {
        return false;
    }
    let tokens = shell_like_tokens(command);
    tokens
        .iter()
        .enumerate()
        .any(|(index, token)| match redirect_target_token(token) {
            Some(target) => path_text_touches_root(target, root, Some(cwd)),
            None if is_redirect_token(token) => tokens
                .get(index + 1)
                .is_some_and(|target| path_text_touches_root(target, root, Some(cwd))),
            None if is_write_command(token) => write_command_operands_touch_root(
                token,
                tokens.get(index + 1..).unwrap_or(&[]),
                cwd,
                root,
            ),
            None => false,
        })
}

fn shell_like_tokens(command: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    for ch in command.chars() {
        match quote {
            Some(active) if ch == active => quote = None,
            Some(_) => current.push(ch),
            None if ch == '\'' || ch == '"' => quote = Some(ch),
            None if ch.is_whitespace() || matches!(ch, ';' | '&' | '|') => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            None => current.push(ch),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn is_redirect_token(token: &str) -> bool {
    matches!(
        token,
        ">" | ">>" | "<>" | ">|" | "1>" | "1>>" | "2>" | "2>>" | "&>"
    )
}

fn redirect_target_token(token: &str) -> Option<&str> {
    [">>", ">", "1>>", "1>", "2>>", "2>", "&>", ">|", "<>"]
        .iter()
        .find_map(|prefix| {
            token
                .strip_prefix(prefix)
                .filter(|target| !target.is_empty())
        })
}

fn is_write_command(token: &str) -> bool {
    matches!(
        token,
        "touch" | "mkdir" | "rm" | "rmdir" | "mv" | "cp" | "install" | "tee" | "sed"
    )
}

fn write_command_operands_touch_root(
    command: &str,
    operands: &[String],
    cwd: &Path,
    root: &Path,
) -> bool {
    let mut sed_in_place = command != "sed";
    for operand in operands {
        if operand == "--" {
            continue;
        }
        if command == "sed" && (operand == "-i" || operand.starts_with("-i")) {
            sed_in_place = true;
            continue;
        }
        if operand.starts_with('-') {
            continue;
        }
        if sed_in_place && path_text_touches_root(operand, root, Some(cwd)) {
            return true;
        }
    }
    false
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            _ => normalized.push(component.as_os_str()),
        }
    }
    normalized
}

fn map_permission_resolution_to_opencode_response(
    resolution: &ProviderNativeInteractionResolution,
) -> &'static str {
    match resolution.choice_id.as_deref() {
        Some("allow_once") => "once",
        Some("allow_session") => "always",
        Some("deny") | None => "reject",
        Some(_) => "reject",
    }
}

fn humanize_permission_name(permission: &str) -> String {
    match permission {
        "bash" => "Bash".to_string(),
        "edit" => "Edit".to_string(),
        "task" => "Task".to_string(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => "Permission".to_string(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn approval_lifetime_withdrawn_opencode_permission_is_rejected() {
        let resolution = crate::provider::ProviderNativeInteractionResolution {
            status: "timed_out".into(),
            choice_id: None,
            reply: None,
            withdrawn: false,
            files: Vec::new(),
            site_login: false,
        };
        assert_eq!(
            super::map_permission_resolution_to_opencode_response(&resolution),
            "reject"
        );
    }

    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use super::request_touches_unfenced_workspace_live_sync_root;
    use crate::provider::opencode_client::OpenCodePermissionRequest;
    use crate::provider::{
        AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult, RuntimeProviderRun,
    };

    struct AnsweringBridge(
        std::sync::Mutex<Vec<crate::session::RuntimeInteraction>>,
        &'static str,
    );

    impl crate::provider::ProviderNativeInteractionBridge for AnsweringBridge {
        fn request_blocking(
            &self,
            _session_id: &str,
            interaction: crate::session::RuntimeInteraction,
        ) -> Result<crate::provider::ProviderNativeInteractionResolution, crate::error::DaemonError>
        {
            self.0.lock().unwrap().push(interaction);
            Ok(crate::provider::ProviderNativeInteractionResolution {
                status: "answered".into(),
                choice_id: Some(self.1.into()),
                reply: Some("allow".into()),
                withdrawn: false,
                files: Vec::new(),
                site_login: false,
            })
        }
    }

    /// An OpenCode setup turn (a queued prompt it is not) asks to run `gh repo create`; this is what the
    /// provider is told, given the bridge the turn was started with.
    fn permission_reply_of_a_setup_turn(
        bridge: Option<std::sync::Arc<dyn crate::provider::ProviderNativeInteractionBridge>>,
    ) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let finished = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let captured = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let server = {
            let (finished, captured) = (finished.clone(), captured.clone());
            std::thread::spawn(move || {
                // The drain also reads the session's state; only the reply to the permission is captured.
                while !finished.load(std::sync::atomic::Ordering::Relaxed) {
                    let Ok((mut stream, _)) = listener.accept() else {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                        continue;
                    };
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                        .unwrap();
                    let mut text = String::new();
                    let reply = loop {
                        let mut buffer = [0; 1024];
                        let size = stream.read(&mut buffer).unwrap();
                        assert!(size > 0, "the provider sent a partial request: {text}");
                        text.push_str(std::str::from_utf8(&buffer[..size]).unwrap());
                        if text.starts_with("POST /api/session/opencode-session-1/permission/") {
                            if text.contains("\"decision\"") {
                                *captured.lock().unwrap() = text.clone();
                                break "{}".to_string();
                            }
                        } else if text.contains("\r\n\r\n") {
                            break crate::provider::opencode_client::wire_fixture::answer(
                                &text,
                                &serde_json::json!({"opencode-session-1": {"type": "busy"}}),
                                &serde_json::json!([]),
                            )
                            .unwrap_or_else(|| "{}".to_string());
                        }
                    };
                    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).unwrap();
                }
            })
        };
        let run =
            run("/tmp/chariox-workspace", false).projected_for_home_agent("session-1", "agent-1");
        let (events, receiver) = std::sync::mpsc::channel();
        let mut state = super::super::OpenCodeRuntimeState::new(
            endpoint,
            "opencode-session-1".into(),
            crate::provider::opencode_client::OpenCodeEventSubscription::for_tests(receiver),
        );
        state.note_prompt_submitted("user-setup".into());
        state.native_approval_origin = bridge
            .as_deref()
            .map(|bridge| crate::provider::setup_turn_origin(bridge, &run));
        state
            .message_parent_ids
            .insert("assistant-message".into(), Some("user-setup".into()));
        events
            .send(crate::provider::OpenCodeEvent::PermissionAsked {
                request: request(
                    "bash",
                    Some("gh repo create folder --private --source=. --push"),
                    Some("/tmp/folder"),
                    &["gh repo create *"],
                ),
            })
            .unwrap();
        crate::provider::opencode_runtime::drain_opencode_events(&run, &mut state, bridge).unwrap();
        finished.store(true, std::sync::atomic::Ordering::Relaxed);
        server.join().unwrap();
        let reply = captured.lock().unwrap().clone();
        reply
    }

    #[test]
    fn a_setup_turn_asks_the_person_and_runs_the_command_they_allow() {
        let bridge = std::sync::Arc::new(AnsweringBridge(Default::default(), "allow_once"));
        let reply = permission_reply_of_a_setup_turn(Some(bridge.clone()));
        assert!(reply.contains("\"decision\":\"once\""), "{reply}");
        let asked = bridge.0.lock().unwrap();
        assert_eq!(asked.len(), 1);
        assert!(asked[0]
            .message()
            .contains("gh repo create folder --private"));
        assert!(
            matches!(
                asked[0].native_origin(),
                Some(crate::session::NativeInteractionOrigin::ProviderStartup { .. })
            ),
            "the card belongs to the run: {:?}",
            asked[0].native_origin()
        );
    }

    /// OpenCode 2 keeps its own "always" for every later conversation of the project; the person
    /// allowed it for this one.
    #[test]
    fn allowing_for_the_session_stays_in_the_session() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut text = String::new();
                while !text.ends_with('}') {
                    let mut buffer = [0; 4096];
                    let size = stream.read(&mut buffer).unwrap();
                    assert!(size > 0, "a partial request: {text}");
                    text.push_str(std::str::from_utf8(&buffer[..size]).unwrap());
                }
                requests.push(text);
                write!(
                    stream,
                    "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
            }
            requests
        });
        let run =
            run("/tmp/chariox-workspace", false).projected_for_home_agent("session-1", "agent-1");
        let bridge = std::sync::Arc::new(AnsweringBridge(Default::default(), "allow_session"));
        let (_events, receiver) = std::sync::mpsc::channel();
        let mut state = super::super::OpenCodeRuntimeState::new(
            endpoint,
            "opencode-session-1".into(),
            crate::provider::opencode_client::OpenCodeEventSubscription::for_tests(receiver),
        );
        state.note_prompt_submitted("user-setup".into());
        state.native_approval_origin = Some(crate::provider::setup_turn_origin(&*bridge, &run));
        state
            .message_parent_ids
            .insert("assistant-message".into(), Some("user-setup".into()));
        let mut asked = request("bash", Some("cat note.txt"), None, &["cat note.txt"]);
        asked.session_patterns = vec!["cat *".into()];
        super::handle_permission_request(&run, &mut state, "run-1", Some(bridge), &asked).unwrap();
        let requests = server.join().unwrap();
        assert!(
            requests[0].starts_with("PATCH /api/session/opencode-session-1 "),
            "the rule stands before the turn goes on: {}",
            requests[0]
        );
        assert!(
            requests[0].ends_with(r#"{"action":"shell","effect":"allow","resource":"cat *"}]}"#),
            "the last rule counts: {}",
            requests[0]
        );
        assert!(
            requests[1].ends_with(r#"{"decision":"once"}"#),
            "{}",
            requests[1]
        );
        assert_eq!(state.session_allowed.len(), 1);
    }

    #[test]
    fn a_setup_turn_without_the_bridge_still_rejects() {
        let reply = permission_reply_of_a_setup_turn(None);
        assert!(reply.contains("\"decision\":\"reject\""), "{reply}");
    }

    fn request(
        permission: &str,
        command: Option<&str>,
        cwd: Option<&str>,
        patterns: &[&str],
    ) -> OpenCodePermissionRequest {
        OpenCodePermissionRequest {
            id: "permission-1".to_string(),
            session_id: "opencode-session-1".to_string(),
            permission: permission.to_string(),
            tool: Some(permission.to_string()),
            message_id: Some("assistant-message".into()),
            command: command.map(str::to_string),
            cwd: cwd.map(str::to_string),
            reason: None,
            session_patterns: Vec::new(),
            patterns: patterns.iter().map(|value| value.to_string()).collect(),
        }
    }

    fn run(protected_root: &str, fenced: bool) -> RuntimeProviderRun {
        let mut pty_env = BTreeMap::new();
        if fenced {
            pty_env.insert(
                "CHARIOX_WORKSPACE_WRITE_FENCE".to_string(),
                "macos-seatbelt".to_string(),
            );
        }
        let request =
            LaunchProviderRequest::new("session-1", "agent-1", "opencode", "opencode", "gpt-5.2")
                .with_workspace_live_sync_managed()
                .with_workspace_live_sync_roots(vec![PathBuf::from(protected_root)]);
        RuntimeProviderRun::new(
            "provider-run-1",
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "opencode:test".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env,
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: Some("http://127.0.0.1:1".to_string()),
            },
        )
    }

    #[test]
    fn approval_lifetime_opencode_buffered_request_refuses_previous_user_message() {
        let run = run("/tmp/chariox-workspace", true);
        let mut state = super::super::OpenCodeRuntimeState::new(
            "http://127.0.0.1:1".into(),
            "opencode-session-1".into(),
            crate::provider::opencode_client::OpenCodeEventSubscription::for_tests(
                std::sync::mpsc::channel().1,
            ),
        );
        state.note_prompt_submitted("user-B".into());
        let origin = crate::session::NativeInteractionOrigin::Prompt {
            provider_run_id: run.id().into(),
            prompt_id: "prompt-B".into(),
        };
        state.native_approval_origin = Some(origin.clone());
        state
            .message_parent_ids
            .insert("assistant-message".into(), Some("user-A".into()));
        let request = request("bash", None, None, &[]);
        assert_eq!(super::permission_origin(&run, &state, &request), None);
        state
            .message_parent_ids
            .insert("assistant-message".into(), Some("user-B".into()));
        assert_eq!(
            super::permission_origin(&run, &state, &request),
            Some(origin)
        );
        state.active_user_message_id = None;
        state
            .message_parent_ids
            .insert("assistant-message".into(), Some("native-user-A".into()));
        assert_eq!(
            super::permission_origin(&run, &state, &request),
            Some(crate::session::NativeInteractionOrigin::NativeTurn {
                provider_run_id: run.id().into(),
                native_turn_id: "native-user-A".into(),
            })
        );
    }

    #[test]
    fn workspace_live_sync_rejects_only_unfenced_writes_into_the_protected_root() {
        // (fenced, tool, command, cwd, patterns, touches the protected root)
        type Case = (
            bool,
            &'static str,
            Option<&'static str>,
            Option<&'static str>,
            &'static [&'static str],
            bool,
        );
        let cases: [Case; 7] = [
            (
                false,
                "bash",
                Some("printf x > /tmp/chariox-workspace/src/main.rs"),
                None,
                &[],
                true,
            ),
            (
                false,
                "bash",
                Some("printf x > /tmp/outside-repo/file.txt"),
                Some("/tmp/outside-repo"),
                &["/tmp/outside-repo/*"],
                false,
            ),
            (
                false,
                "bash",
                Some("printf x > /tmp/outside-repo/file.txt"),
                Some("/tmp/chariox-workspace"),
                &[],
                false,
            ),
            (
                false,
                "bash",
                Some("printf x > src/main.rs"),
                Some("/tmp/chariox-workspace"),
                &[],
                true,
            ),
            (
                false,
                "edit",
                None,
                Some("/tmp/chariox-workspace"),
                &["src/main.rs"],
                true,
            ),
            (
                false,
                "bash",
                Some("printf x > /tmp/chariox-workspace-copy/file.txt"),
                None,
                &["/tmp/chariox-workspace-copy/*"],
                false,
            ),
            // A fenced workspace leaves native bash to the platform fence.
            (
                true,
                "bash",
                Some("printf x > /tmp/chariox-workspace/src/main.rs"),
                None,
                &[],
                false,
            ),
        ];
        for (fenced, tool, command, cwd, patterns, touches) in cases {
            let run = run("/tmp/chariox-workspace", fenced);
            let request = request(tool, command, cwd, patterns);
            assert_eq!(
                request_touches_unfenced_workspace_live_sync_root(&run, &request),
                touches,
                "{tool} {command:?} from {cwd:?} with {patterns:?}, fenced {fenced}"
            );
        }
    }
}
