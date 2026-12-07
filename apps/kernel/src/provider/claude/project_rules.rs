//! Keep Claude Code's built-in git/commit reminders from overriding repository rules.

use std::fs;
use std::path::{Path, PathBuf};

use crate::provider::launch_contract::overrides_mark_sub_agent;
use crate::provider::LaunchProviderRequest;

const MAX_RULES_DIR_DEPTH: usize = 4;

/// When the workspace carries project instructions (`AGENTS.md`, `CLAUDE.md`,
/// `CLAUDE.local.md`, `.claude/CLAUDE.md`, or `.claude/rules/**/*.md`), turn off
/// Claude Code's built-in git workflow instructions and commit/PR attribution
/// trailers unless the user or applicable project Claude settings already
/// configured them explicitly.
pub(super) fn apply_project_rules_precedence_settings(
    request: &LaunchProviderRequest,
    settings: &mut serde_json::Value,
) {
    let Some(working_directory) = request.working_directory.as_deref() else {
        return;
    };
    let ancestors = workspace_instruction_ancestors(working_directory);
    if !has_project_instructions(&ancestors) {
        return;
    }

    let mut explicit_git_instructions = false;
    let mut explicit_attribution = false;
    let is_sub_agent = overrides_mark_sub_agent(&request.provider_config_overrides);

    for settings_path in applicable_claude_settings_files(request, &ancestors, is_sub_agent) {
        let Ok(contents) = fs::read_to_string(&settings_path) else {
            continue;
        };
        let Ok(serde_json::Value::Object(map)) = serde_json::from_str(&contents) else {
            continue;
        };
        if map.contains_key("includeGitInstructions") {
            explicit_git_instructions = true;
        }
        if map.contains_key("attribution") || map.contains_key("includeCoAuthoredBy") {
            explicit_attribution = true;
        }
    }

    if !explicit_git_instructions {
        settings["includeGitInstructions"] = serde_json::json!(false);
    }
    if !explicit_attribution {
        settings["attribution"] = serde_json::json!({ "commit": "", "pr": "" });
    }
}

fn workspace_instruction_ancestors(working_directory: &Path) -> Vec<PathBuf> {
    let mut chain = Vec::new();
    for ancestor in working_directory.ancestors() {
        chain.push(ancestor.to_path_buf());
        if ancestor.join(".git").exists() {
            return chain;
        }
    }
    vec![working_directory.to_path_buf()]
}

fn has_project_instructions(ancestors: &[PathBuf]) -> bool {
    ancestors.iter().any(|dir| {
        dir.join("AGENTS.md").is_file()
            || dir.join("CLAUDE.md").is_file()
            || dir.join("CLAUDE.local.md").is_file()
            || dir.join(".claude").join("CLAUDE.md").is_file()
            || has_markdown_file(&dir.join(".claude").join("rules"), MAX_RULES_DIR_DEPTH)
    })
}

fn has_markdown_file(dir: &Path, depth_remaining: usize) -> bool {
    if depth_remaining == 0 || !dir.is_dir() {
        return false;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_file()
            && path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        {
            return true;
        }
        if file_type.is_dir() && has_markdown_file(&path, depth_remaining - 1) {
            return true;
        }
    }
    false
}

fn applicable_claude_settings_files(
    request: &LaunchProviderRequest,
    ancestors: &[PathBuf],
    is_sub_agent: bool,
) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Some(config_dir) = claude_settings_dir(request) {
        files.push(config_dir.join("settings.json"));
    }
    // Sub-agents pass `--setting-sources user`, so Claude ignores project settings
    // files; only user settings can take effect without `--settings`.
    if !is_sub_agent {
        for ancestor in ancestors {
            files.push(ancestor.join(".claude").join("settings.json"));
            files.push(ancestor.join(".claude").join("settings.local.json"));
        }
    }
    files
}

fn claude_settings_dir(request: &LaunchProviderRequest) -> Option<PathBuf> {
    let configured = request
        .provider_account_env
        .get(super::CLAUDE_CONFIG_DIR_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            if request
                .provider_env_remove
                .iter()
                .any(|key| key == super::CLAUDE_CONFIG_DIR_ENV)
            {
                None
            } else {
                std::env::var_os(super::CLAUDE_CONFIG_DIR_ENV)
                    .filter(|value| !value.is_empty())
                    .map(PathBuf::from)
            }
        });
    configured.or_else(|| {
        request
            .provider_account_env
            .get("HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                request
                    .provider_credential_env
                    .iter()
                    .find(|(name, value)| *name == "HOME" && !value.is_empty())
                    .map(|(_, value)| PathBuf::from(value))
            })
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|value| !value.is_empty())
                    .map(PathBuf::from)
            })
            .map(|home| home.join(".claude"))
    })
}
