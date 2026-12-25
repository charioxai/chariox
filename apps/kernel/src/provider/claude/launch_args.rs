use crate::error::DaemonError;
use crate::provider::launch_contract::overrides_mark_sub_agent;
use crate::provider::{AgentExecutionMode, AgentPermissionLevel, LaunchProviderRequest};

use super::mcp_config::{request_has_claude_mcp_config, CLAUDE_MCP_CONFIG_PLACEHOLDER};

/// Claude Code names MCP tools `mcp__<server>__<tool>` with characters outside
/// `[A-Za-z0-9_-]` replaced by `_`; the runtime server is named `chariox`.
pub(crate) const CLAUDE_PERMISSION_PROMPT_TOOL: &str = "mcp__chariox__chariox_permission_prompt";
const CLAUDE_RUNTIME_TOOLS_PATTERN: &str = "mcp__chariox__*";

/// A sub-agent starts on a brief its parent already wrote, so it gets the tools
/// that do the work, not Claude's whole built-in set (about 9k tokens of tool
/// descriptions on every call), and no project instruction files (the parent
/// put what the task needs into the brief). Runtime tools are not built in, and
/// ToolSearch loads the ones the worker's start leaves out.
const SUB_AGENT_BUILTIN_TOOLS: &str = "Bash,Read,Edit,Write,Glob,Grep,ToolSearch";

pub(super) fn claude_launch_args(
    request: &LaunchProviderRequest,
) -> Result<Vec<String>, DaemonError> {
    let visitors_shared_folder =
        crate::provider::visitor_place::shared_folder(&request.provider_config_overrides);
    let mut args = claude_launch_args_from_parts(
        request.model.as_str(),
        request.variant.as_deref(),
        request.execution_mode.unwrap_or_default(),
        request.permission_level.unwrap_or_default(),
        request
            .resume_state
            .as_ref()
            .and_then(|state| state.claude_session_id()),
        request_has_claude_mcp_config(request)?,
        request.runtime_mcp_binding.is_some(),
    )?;
    if let Some(shared) = visitors_shared_folder {
        let files =
            request
                .working_directory
                .as_deref()
                .ok_or_else(|| DaemonError::LocalTransport {
                    operation: "visitor_place",
                    message: "a visitor's launch has no folder of its own".to_string(),
                })?;
        args = claude_args_without_execution_config(&args);
        args.extend(crate::provider::visitor_place::claude_args(
            shared,
            files,
            crate::provider::visitor_place::started_with(&request.provider_config_overrides)
                .change_files,
        ));
    } else if request_uses_metaagent_tools_only(request) {
        args.extend(["--tools".to_string(), String::new()]);
    } else if overrides_mark_sub_agent(&request.provider_config_overrides) {
        args.extend([
            "--tools".to_string(),
            SUB_AGENT_BUILTIN_TOOLS.to_string(),
            "--setting-sources".to_string(),
            "user".to_string(),
        ]);
    }
    Ok(args)
}

pub(super) fn request_uses_metaagent_tools_only(request: &LaunchProviderRequest) -> bool {
    request
        .provider_config_overrides
        .get("chariox.metaagent_tools_only")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

fn claude_launch_args_from_parts(
    model: &str,
    variant: Option<&str>,
    execution_mode: AgentExecutionMode,
    permission_level: AgentPermissionLevel,
    resume_session_id: Option<&str>,
    has_mcp_config: bool,
    has_runtime_mcp_binding: bool,
) -> Result<Vec<String>, DaemonError> {
    let mut args = vec![
        "-p".to_string(),
        "--input-format".to_string(),
        "stream-json".to_string(),
        "--output-format".to_string(),
        "stream-json".to_string(),
        "--verbose".to_string(),
        "--include-partial-messages".to_string(),
        "--replay-user-messages".to_string(),
    ];

    let model = normalized_claude_model(model);
    if !model.is_empty() && model != "default" {
        args.extend(["--model".to_string(), model]);
    }
    if let Some(variant) = variant.map(str::trim).filter(|value| !value.is_empty()) {
        args.extend(["--effort".to_string(), variant.to_string()]);
    }
    if let Some(session_id) = resume_session_id {
        args.extend(["--resume".to_string(), session_id.to_string()]);
    }
    if has_mcp_config {
        args.extend([
            "--mcp-config".to_string(),
            CLAUDE_MCP_CONFIG_PLACEHOLDER.to_string(),
        ]);
        args.push("--strict-mcp-config".to_string());
    }

    append_claude_execution_config_args(
        &mut args,
        execution_mode,
        permission_level,
        has_mcp_config && has_runtime_mcp_binding,
    );

    Ok(args)
}

pub(crate) fn claude_args_with_execution_config(
    args: &[String],
    execution_mode: AgentExecutionMode,
    permission_level: AgentPermissionLevel,
    has_runtime_mcp: bool,
) -> Vec<String> {
    if crate::provider::visitor_place::are_visitor_args(args) {
        return args.to_vec();
    }
    let mut args = claude_args_without_execution_config(args);
    append_claude_execution_config_args(
        &mut args,
        execution_mode,
        permission_level,
        has_runtime_mcp,
    );
    args
}

fn claude_args_without_execution_config(args: &[String]) -> Vec<String> {
    let mut sanitized = Vec::with_capacity(args.len());
    let mut skip_next = false;
    let mut args = args.iter().peekable();
    while let Some(arg) = args.next() {
        if skip_next {
            skip_next = false;
            continue;
        }
        if matches!(
            arg.as_str(),
            "--permission-mode" | "--permission-prompt-tool"
        ) {
            skip_next = true;
            continue;
        }
        if arg == "--allowedTools"
            && args.peek().map(|value| value.as_str()) == Some(CLAUDE_RUNTIME_TOOLS_PATTERN)
        {
            skip_next = true;
            continue;
        }
        if arg.starts_with("--permission-mode=")
            || matches!(
                arg.as_str(),
                "--allow-dangerously-skip-permissions" | "--dangerously-skip-permissions"
            )
        {
            continue;
        }
        sanitized.push(arg.clone());
    }
    sanitized
}

fn append_claude_execution_config_args(
    args: &mut Vec<String>,
    execution_mode: AgentExecutionMode,
    permission_level: AgentPermissionLevel,
    has_runtime_mcp: bool,
) {
    match (execution_mode, permission_level) {
        (AgentExecutionMode::Plan, _) => {
            args.extend(["--permission-mode".to_string(), "plan".to_string()]);
        }
        (AgentExecutionMode::Build, AgentPermissionLevel::Required) => {
            args.extend(["--permission-mode".to_string(), "default".to_string()]);
        }
        (AgentExecutionMode::Build, AgentPermissionLevel::Yolo) => {
            args.extend([
                "--permission-mode".to_string(),
                "bypassPermissions".to_string(),
                "--allow-dangerously-skip-permissions".to_string(),
            ]);
        }
    }
    // Print mode disables interactive tools, including ExitPlanMode, without
    // an approval surface. Plan mode needs it even when Build mode uses YOLO.
    if has_runtime_mcp
        && (execution_mode == AgentExecutionMode::Plan
            || permission_level == AgentPermissionLevel::Required)
    {
        args.extend([
            "--permission-prompt-tool".to_string(),
            CLAUDE_PERMISSION_PROMPT_TOOL.to_string(),
            "--allowedTools".to_string(),
            CLAUDE_RUNTIME_TOOLS_PATTERN.to_string(),
        ]);
    }
}

pub(crate) fn normalized_claude_model(model: &str) -> String {
    let model = model.trim();
    for prefix in ["claude/", "claude-headless/", "claude-p/"] {
        if let Some(stripped) = model.strip_prefix(prefix) {
            return stripped.to_string();
        }
    }
    model.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(
        execution_mode: AgentExecutionMode,
        permission_level: AgentPermissionLevel,
        has_runtime_mcp: bool,
    ) -> Vec<String> {
        claude_launch_args_from_parts(
            "sonnet",
            None,
            execution_mode,
            permission_level,
            None,
            has_runtime_mcp,
            has_runtime_mcp,
        )
        .expect("Claude args should build")
    }

    fn has_pair(args: &[String], flag: &str, value: &str) -> bool {
        args.windows(2).any(|pair| pair == [flag, value])
    }

    #[test]
    fn a_sub_agent_starts_with_the_working_tools_and_no_project_instructions() {
        let launch = |sub_agent| {
            claude_launch_args(
                &LaunchProviderRequest::new("session", "agent", "claude", "default", "sonnet")
                    .with_sub_agent(sub_agent),
            )
            .expect("Claude args should build")
        };
        let agent = launch(false);
        assert!(!agent
            .iter()
            .any(|arg| arg == "--tools" || arg == "--setting-sources"));
        let worker = launch(true);
        assert!(has_pair(&worker, "--tools", SUB_AGENT_BUILTIN_TOOLS));
        assert!(has_pair(&worker, "--setting-sources", "user"));
    }

    #[test]
    fn plan_launch_keeps_the_native_permission_surface_for_both_permission_levels() {
        for permission in [AgentPermissionLevel::Required, AgentPermissionLevel::Yolo] {
            let plan = args(AgentExecutionMode::Plan, permission, true);
            assert!(has_pair(&plan, "--permission-mode", "plan"));
            assert!(has_pair(
                &plan,
                "--permission-prompt-tool",
                CLAUDE_PERMISSION_PROMPT_TOOL
            ));
            assert!(has_pair(
                &plan,
                "--allowedTools",
                CLAUDE_RUNTIME_TOOLS_PATTERN
            ));
            assert!(!plan
                .iter()
                .any(|arg| arg == "--allow-dangerously-skip-permissions"));
        }
    }

    #[test]
    fn builds_only_bridge_required_permissions_with_runtime_mcp() {
        let required = args(
            AgentExecutionMode::Build,
            AgentPermissionLevel::Required,
            true,
        );
        assert!(has_pair(&required, "--permission-mode", "default"));
        assert!(has_pair(
            &required,
            "--permission-prompt-tool",
            "mcp__chariox__chariox_permission_prompt"
        ));
        assert!(has_pair(&required, "--allowedTools", "mcp__chariox__*"));

        for args in [
            args(
                AgentExecutionMode::Build,
                AgentPermissionLevel::Required,
                false,
            ),
            args(AgentExecutionMode::Build, AgentPermissionLevel::Yolo, true),
            args(
                AgentExecutionMode::Plan,
                AgentPermissionLevel::Required,
                false,
            ),
            args(AgentExecutionMode::Plan, AgentPermissionLevel::Yolo, false),
        ] {
            assert!(!args.iter().any(|arg| arg == "--permission-prompt-tool"));
            assert!(!args.iter().any(|arg| arg == "--allowedTools"));
        }
    }

    #[test]
    fn execution_config_switches_replace_plan_configuration() {
        for level in [AgentPermissionLevel::Required, AgentPermissionLevel::Yolo] {
            let original = args(AgentExecutionMode::Build, level, true);
            let plan =
                claude_args_with_execution_config(&original, AgentExecutionMode::Plan, level, true);
            assert_eq!(plan, args(AgentExecutionMode::Plan, level, true));
            let build =
                claude_args_with_execution_config(&plan, AgentExecutionMode::Build, level, true);
            assert_eq!(build, original);
        }
    }

    #[test]
    fn permission_prompt_tool_name_matches_the_runtime_mcp_tool() {
        let normalized = crate::transport::runtime_tools::PERMISSION_PROMPT_TOOL
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-') {
                    ch
                } else {
                    '_'
                }
            })
            .collect::<String>();
        assert_eq!(
            CLAUDE_PERMISSION_PROMPT_TOOL,
            format!("mcp__chariox__{normalized}")
        );
    }

    #[test]
    fn execution_config_switch_replaces_the_permission_prompt_bridge() {
        let required = args(
            AgentExecutionMode::Build,
            AgentPermissionLevel::Required,
            true,
        );
        let yolo = claude_args_with_execution_config(
            &required,
            AgentExecutionMode::Build,
            AgentPermissionLevel::Yolo,
            true,
        );
        assert!(has_pair(&yolo, "--permission-mode", "bypassPermissions"));
        assert!(!yolo.iter().any(|arg| arg == "--permission-prompt-tool"
            || arg == CLAUDE_PERMISSION_PROMPT_TOOL
            || arg == "--allowedTools"));
        assert!(!yolo.iter().any(|arg| arg == "--disallowedTools"));

        let required_again = claude_args_with_execution_config(
            &yolo,
            AgentExecutionMode::Build,
            AgentPermissionLevel::Required,
            true,
        );
        assert_eq!(required_again, required);
    }
}
