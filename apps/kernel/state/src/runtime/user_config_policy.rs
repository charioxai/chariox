// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::error::DaemonError;
use crate::local::{UserConfigMutationEffect, UserConfigProviderReloadSummary};
use crate::runtime::state::{KernelRuntimeState, ProviderReloadOutcome, ProviderReloadTrigger};

pub enum UserConfigMutation {
    Set { path: String, value: String },
    Unset { path: String },
}

pub fn summarize_provider_reload_outcomes(
    outcomes: &[ProviderReloadOutcome],
) -> UserConfigProviderReloadSummary {
    let mut summary = UserConfigProviderReloadSummary {
        reloaded: 0,
        deferred: 0,
        unaffected: 0,
    };
    for outcome in outcomes {
        match outcome {
            ProviderReloadOutcome::Reloaded | ProviderReloadOutcome::ToolsRefreshed => {
                summary.reloaded += 1
            }
            ProviderReloadOutcome::Deferred => summary.deferred += 1,
            ProviderReloadOutcome::Unaffected => summary.unaffected += 1,
        }
    }
    summary
}

pub async fn user_config_mutation_effects(
    runtime_state: &KernelRuntimeState,
    path: &str,
) -> Result<Vec<UserConfigMutationEffect>, DaemonError> {
    if path.starts_with("web_bot_auth.") {
        runtime_state
            .apply_web_bot_auth_browser_policy(path == "web_bot_auth.signature_agent")
            .await?;
        return Ok(vec![UserConfigMutationEffect {
            kind: "runtime_config".into(),
            path: path.into(),
            message:
                "Web Bot Auth project policy updated for this kernel and its open browser tabs"
                    .into(),
            provider_reload: None,
        }]);
    }
    if path == "providers.workspace_live_sync" {
        let outcomes = runtime_state
            .apply_provider_reload_policy(ProviderReloadTrigger::UserConfigChanged {
                path: path.to_string(),
            })
            .await?;
        let summary = summarize_provider_reload_outcomes(&outcomes);
        let message = if summary.reloaded == 0 && summary.deferred == 0 {
            "workspace live sync policy updated; no running provider needed reload".to_string()
        } else {
            format!(
                "workspace live sync policy updated; provider reloads: {} reloaded, {} deferred, {} unaffected",
                summary.reloaded, summary.deferred, summary.unaffected
            )
        };
        return Ok(vec![UserConfigMutationEffect {
            kind: "provider_reload".to_string(),
            path: path.to_string(),
            message,
            provider_reload: Some(summary),
        }]);
    }

    if path.starts_with("kernel.resource_protection.") {
        return Ok(vec![UserConfigMutationEffect {
            kind: "runtime_config".into(),
            path: path.into(),
            message: "resource protection updated for this running kernel".into(),
            provider_reload: None,
        }]);
    }

    if path == "agents.offload_default_policy" {
        return Ok(vec![UserConfigMutationEffect {
            kind: "runtime_config".to_string(),
            path: path.to_string(),
            message: "default remote job policy updated for this running kernel".to_string(),
            provider_reload: None,
        }]);
    }

    if path.starts_with("agents.offload_") {
        return Ok(vec![UserConfigMutationEffect {
            kind: "runtime_config".to_string(),
            path: path.to_string(),
            message: "agent offload and machine acquisition approval setting updated for this running kernel"
                .to_string(),
            provider_reload: None,
        }]);
    }

    if path == "browser.h264" {
        runtime_state.apply_browser_h264().await?;
        return Ok(vec![UserConfigMutationEffect {
            kind: "runtime_config".to_string(),
            path: path.to_string(),
            message: "video codec updated for this running kernel and its open browsers"
                .to_string(),
            provider_reload: None,
        }]);
    }

    if path == "agents.usage_limit_resume" {
        return Ok(vec![UserConfigMutationEffect {
            kind: "runtime_config".to_string(),
            path: path.to_string(),
            message: "usage limit handling updated for this running kernel".to_string(),
            provider_reload: None,
        }]);
    }

    if matches!(
        path,
        "agents.assistant_tool_loading" | "agents.room_agent_tool_loading"
    ) {
        runtime_state.invalidate_runtime_mcp_catalogs(path == "agents.assistant_tool_loading");
        return Ok(vec![UserConfigMutationEffect {
            kind: "runtime_config".to_string(),
            path: path.to_string(),
            message: "agent tool loading mode updated for this running kernel".to_string(),
            provider_reload: None,
        }]);
    }

    if path == "relay.accept_remote_leases" {
        return Ok(vec![UserConfigMutationEffect {
            kind: "runtime_config".to_string(),
            path: path.to_string(),
            message: "remote lease acceptance updated for this running kernel".to_string(),
            provider_reload: None,
        }]);
    }

    if user_config_path_requires_daemon_restart(path) {
        return Ok(vec![UserConfigMutationEffect {
            kind: "restart_required".to_string(),
            path: path.to_string(),
            message: format!("`{path}` was updated; restart the daemon for it to take effect"),
            provider_reload: None,
        }]);
    }

    if user_config_path_is_unwired(path) {
        return Ok(vec![UserConfigMutationEffect {
            kind: "no_runtime_effect".to_string(),
            path: path.to_string(),
            message: format!(
                "`{path}` was updated, but this key is not currently wired to runtime behavior"
            ),
            provider_reload: None,
        }]);
    }

    Ok(Vec::new())
}

pub fn user_config_path_requires_daemon_restart(path: &str) -> bool {
    matches!(
        path,
        "history.operational.backend"
            | "history.operational.path"
            | "state.backend"
            | "state.path"
            | "kernel.websocket_host"
            | "kernel.websocket_port"
            | "kernel.runtime_mcp_host"
            | "kernel.runtime_mcp_port"
    )
}

pub fn user_config_path_is_unwired(path: &str) -> bool {
    matches!(
        path,
        "ui.multi_agent_response_layout"
            | "ui.max_agents_per_screen"
            | "relay.url"
            | "history.operational.retention_days"
            | "history.operational.keep_pinned_sessions"
            | "history.operational.archive_inactive_after_days"
            | "history.operational.archive_deleted_agents"
            | "history.archive.archive_deleted_agents"
            | "history.archive.archive_before_delete"
            | "history.archive.delete_operational_after_verified_archive"
            | "artifacts.operational.retention_days"
            | "slices.linux.idle_timeout_minutes"
    ) || path.starts_with("ui.worktree_aliases.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_config_policy_summarizes_provider_reload_outcomes() {
        let summary = summarize_provider_reload_outcomes(&[
            ProviderReloadOutcome::Reloaded,
            ProviderReloadOutcome::Deferred,
            ProviderReloadOutcome::Unaffected,
            ProviderReloadOutcome::Reloaded,
        ]);

        assert_eq!(summary.reloaded, 2);
        assert_eq!(summary.deferred, 1);
        assert_eq!(summary.unaffected, 1);
    }

    #[test]
    fn user_config_policy_identifies_restart_paths() {
        assert!(user_config_path_requires_daemon_restart("state.path"));
        assert!(user_config_path_requires_daemon_restart(
            "kernel.runtime_mcp_port"
        ));
        assert!(!user_config_path_requires_daemon_restart(
            "providers.default"
        ));
        assert!(!user_config_path_requires_daemon_restart(
            "ui.multi_agent_response_layout"
        ));
    }

    #[test]
    fn user_config_policy_identifies_unwired_paths() {
        assert!(user_config_path_is_unwired("ui.worktree_aliases.repo"));
        assert!(!user_config_path_is_unwired(
            "kernel_access.grant_default_minutes"
        ));
        assert!(user_config_path_is_unwired(
            "history.archive.archive_before_delete"
        ));
        assert!(!user_config_path_is_unwired("providers.default"));
        assert!(!user_config_path_is_unwired("providers.model"));
        assert!(!user_config_path_is_unwired("providers.effort"));
        assert!(!user_config_path_is_unwired("relay.accept_remote_leases"));
        assert!(!user_config_path_is_unwired("mcp.servers"));
        assert!(!user_config_path_is_unwired("kernel.runtime_mcp_port"));
    }
}
