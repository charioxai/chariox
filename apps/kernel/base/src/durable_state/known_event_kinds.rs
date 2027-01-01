// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Single authoritative registry of durable event kinds written to `durable_state_events`,
//! located alongside the durable writer so replay and startup classification never drift from
//! what the kernel actually appends.

use crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND;

/// Event kinds applied directly by `ReplayState::restore_durable_state_event_checked`.
pub const REPLAYED_EVENT_KINDS: &[&str] = &[
    "project.created",
    "project.updated",
    "project.deleted",
    "session.created",
    "session.updated",
    "sessions.updated",
    "session.ended",
    "session.deleted",
    "session.activity.updated",
    DURABLE_PROMPT_STATE_EVENT_KIND,
    "workflow.publication.materialized",
    "workflow.publication.reconfigured",
    "workflow.runtime.updated",
    "agent.created",
    "agents.created",
    "agent.updated",
    "agent.deleted",
    "agent.runtime_profile_updated",
    "agent.mcp_granted",
    "agent.mcp_revoked",
    "agent.skill_granted",
    "agent.skill_revoked",
    "agent.extension_granted",
    "agent.extension_revoked",
    "slice.created",
    "slice.updated",
    "slice.deleted",
    "slice.state.saved",
    "slice.state.deleted",
    "slice.backup.created",
    "slice.backup.restore.started",
    "slice.backup.restore.committed",
    "slice.backup.restore.rolled_back",
    "slice.backup.restore.acknowledged",
    "metaagent.event.recorded",
    "metaagent.event.delivery_updated",
    "metaagent.event.read",
    "metaagent.event.acked",
    "metaagent.subscription.created",
    "metaagent.subscription.deleted",
];

/// Exact event kinds written to `durable_state_events` for audit, projections, or dedicated
/// loaders rather than the main chronological `ReplayState` loop.
pub const KNOWN_NON_REPLAY_EVENT_KINDS: &[&str] = &[
    super::QUIESCENCE_STATE_SNAPSHOT_KIND,
    "managed_kernel.quiescence.audit",
    "managed_kernel.activity.changed",
    super::worker_prompt_receipts::EVENT_KIND,
    super::worker_steer_receipts::EVENT_KIND,
    super::remote_prompt_settlements::FINISHED_EVENT_KIND,
    super::steered_prompts::EVENT_KIND,
    "session.prompt.answer_turn",
    "assistant.default_cleared",
    "resource_register.changed",
    "decision_holder.changed",
    "event_connection.import.changed",
    "interaction.answered",
    "agent.settings_changed",
    "agent.worker_cleanup.already_absent",
    "agent.mcp_tool_call",
    "agent.remote_binding_refreshed",
    "agent.turn.completed",
    "agent.turn.failed",
    "agent.spawned",
    "agents.spawned",
    "owner.enrolled",
    "account.joined",
    "session.owner_changed",
    "app.user.updated",
    "provider.prompt.background_notifications",
    "provider.run.updated",
    "provider_account.materialized",
    "slice.audit",
    "slice.agent.relaunch",
    "workflow.run.started",
    "workflow.run.updated",
    "workflow.run.completed",
    "workflow.run.failed",
    "workflow.run.stopped",
    "workflow_code.applied",
    "workflow_code.run",
];

/// Domain prefixes written by dedicated stores/subsystems into `durable_state_events`.
pub const KNOWN_NON_REPLAY_EVENT_PREFIXES: &[&str] = &[
    "skills.v2.",
    "agent_release_notes.",
    "owner_view.",
    "person_inbox.",
    "goal.",
    "room.obligation.",
    "event_connection.",
    "workspace_live_sync.",
    "app.binding.",
    "workflow.gate.",
    "home_extension.",
    "extension.registration.",
    "kernel_access.",
    "kernel_gateway.",
    "kernel.enrollment_",
    "handoff.",
    "compute.",
    "critical_approval.",
    "remote_lease.",
    "metaagent.",
    "workflow_code_artifact.",
    "workflow_code_source.",
    "workflow_code_package.",
    "workflow_registry.",
];

/// True when `kind` is an intentionally non-replayed event written by this kernel version.
pub fn is_known_non_replay_event_kind(kind: &str) -> bool {
    KNOWN_NON_REPLAY_EVENT_KINDS.contains(&kind)
        || KNOWN_NON_REPLAY_EVENT_PREFIXES
            .iter()
            .any(|prefix| kind.starts_with(prefix))
}

/// True when `kind` is registered as either a replayed or non-replay event kind written by this
/// kernel version.
pub fn is_known_durable_event_kind(kind: &str) -> bool {
    REPLAYED_EVENT_KINDS.contains(&kind) || is_known_non_replay_event_kind(kind)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::path::{Path, PathBuf};

    fn collect_production_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if path.is_dir() {
                if matches!(
                    name_str.as_ref(),
                    "target" | "tests" | "state_tests" | "rule_tests"
                ) {
                    continue;
                }
                collect_production_rs_files(&path, out);
            } else if name_str.ends_with(".rs")
                && !name_str.ends_with("_tests.rs")
                && !name_str.ends_with("_test.rs")
                && name_str != "tests.rs"
            {
                out.push(path);
            }
        }
    }

    fn strip_cfg_test_tail(src: &str) -> &str {
        src.find("#[cfg(test)]").map_or(src, |idx| &src[..idx])
    }

    fn extract_local_str_consts(src: &str) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        for line in src.lines() {
            let trimmed = line.trim();
            if !trimmed.contains("const ") || !trimmed.contains(": &str") {
                continue;
            }
            let Some(after_const) = trimmed.split("const ").nth(1) else {
                continue;
            };
            let Some(ident) = after_const.split(':').next() else {
                continue;
            };
            let Some(eq_rhs) = trimmed.split('=').nth(1) else {
                continue;
            };
            let rhs = eq_rhs.trim().trim_end_matches(';').trim();
            if rhs.starts_with('"') && rhs.ends_with('"') && rhs.len() >= 2 {
                map.insert(ident.trim().to_string(), rhs[1..rhs.len() - 1].to_string());
            }
        }
        map
    }

    fn extract_first_arg(slice: &str) -> Option<String> {
        let mut depth = 0usize;
        let mut in_string = false;
        let mut escaped = false;
        for (idx, ch) in slice.char_indices() {
            if in_string {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_string = false;
                }
                continue;
            }
            match ch {
                '"' => in_string = true,
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => {
                    if depth == 0 {
                        return Some(slice[..idx].trim().to_string());
                    }
                    depth -= 1;
                }
                ',' if depth == 0 => {
                    return Some(slice[..idx].trim().to_string());
                }
                _ => {}
            }
        }
        None
    }

    #[test]
    fn every_written_durable_event_kind_is_registered() {
        let kernel_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("apps/kernel/base has apps/kernel parent");
        let mut files = Vec::new();
        collect_production_rs_files(kernel_root, &mut files);
        assert!(
            !files.is_empty(),
            "expected production Rust sources under {}",
            kernel_root.display()
        );

        let mut missing = Vec::new();
        let mut checked_literals = BTreeSet::new();

        for file in files {
            let Ok(raw) = fs::read_to_string(&file) else {
                continue;
            };
            let src = strip_cfg_test_tail(&raw);
            let local_consts = extract_local_str_consts(src);
            let rel = file
                .strip_prefix(kernel_root)
                .unwrap_or(&file)
                .display()
                .to_string();

            // Check every `.append_event(` and `.append_event_detached(` call site.
            for needle in [".append_event(", ".append_event_detached("] {
                let mut offset = 0;
                while let Some(pos) = src[offset..].find(needle) {
                    let arg_start = offset + pos + needle.len();
                    offset = arg_start;
                    let Some(arg) = extract_first_arg(&src[arg_start..]) else {
                        continue;
                    };
                    let resolved = if arg.starts_with('"') && arg.ends_with('"') && arg.len() >= 2 {
                        Some(arg[1..arg.len() - 1].to_string())
                    } else {
                        local_consts.get(&arg).cloned()
                    };
                    if let Some(kind) = resolved {
                        checked_literals.insert(kind.clone());
                        if !is_known_durable_event_kind(&kind) {
                            missing.push(format!("{rel}: unregistered append_event kind `{kind}`"));
                        }
                    }
                }
            }

            // Check literal kinds inserted directly into `durable_state_events`.
            let mut offset = 0;
            while let Some(pos) = src[offset..].find("INSERT INTO durable_state_events") {
                let window_end = (offset + pos + 320).min(src.len());
                let snippet = &src[offset + pos..window_end];
                offset += pos + 32;
                let mut s_off = 0;
                while let Some(q1) = snippet[s_off..].find('\'') {
                    let start = s_off + q1 + 1;
                    let Some(q2) = snippet[start..].find('\'') else {
                        break;
                    };
                    let lit = &snippet[start..start + q2];
                    s_off = start + q2 + 1;
                    if lit.contains('.') && !lit.starts_with("$.") {
                        checked_literals.insert(lit.to_string());
                        if !is_known_durable_event_kind(lit) {
                            missing.push(format!(
                                "{rel}: unregistered SQL durable_state_events kind `{lit}`"
                            ));
                        }
                    }
                }
            }
        }

        assert!(
            checked_literals.len() >= 30,
            "source scan should cover written durable event kinds, only found {}",
            checked_literals.len()
        );
        assert!(
            missing.is_empty(),
            "durable_state_events kinds written in kernel sources must be registered in durable_state::known_event_kinds:\n{}",
            missing.join("\n")
        );
    }

    #[test]
    fn every_replayed_event_kind_in_replay_rs_is_registered() {
        let replay_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("src/app/durable_runtime_state/replay.rs");
        let src = fs::read_to_string(&replay_path).expect("read replay.rs");
        let start = src
            .find("fn restore_durable_state_event_checked")
            .expect("find restore_durable_state_event_checked");
        let end = src[start..]
            .find("fn decode_snapshot_vec_resilient")
            .map(|rel| start + rel)
            .expect("find end of replay match");
        let body = &src[start..end];
        let mut missing = Vec::new();
        for line in body.lines() {
            let trimmed = line.trim();
            if !(trimmed.starts_with('"') || trimmed.starts_with("| \"")) {
                continue;
            }
            let rest = trimmed.trim_start_matches('|').trim();
            if let Some(rest) = rest.strip_prefix('"') {
                if let Some(end_q) = rest.find('"') {
                    let kind = &rest[..end_q];
                    if kind.contains('.')
                        && !kind.starts_with("durable_state.")
                        && !REPLAYED_EVENT_KINDS.contains(&kind)
                    {
                        missing.push(kind.to_string());
                    }
                }
            }
        }
        assert!(
            missing.is_empty(),
            "replay.rs handles event kinds missing from REPLAYED_EVENT_KINDS: {missing:?}"
        );
    }
}
