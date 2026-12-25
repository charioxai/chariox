//! Antigravity (`agy acp`) MCP wire-name encoding and decoding.
//!
//! Antigravity prefixes every tool from an MCP server with `mcp_<server>_` and
//! rejects any tool whose prefixed name does not match `^[a-zA-Z0-9_-]{1,64}$`.
//! Because Chariox's runtime MCP server is named `chariox` (`mcp_chariox_`, 12
//! bytes), canonical dotted tool names like `chariox.request_popup` and
//! `chariox.vault.use_env` are dropped unless projected onto valid wire names
//! of at most 52 ASCII `[a-zA-Z0-9_-]` bytes and mapped back on `tools/call`.

use std::collections::{BTreeMap, HashSet};

use sha2::{Digest, Sha256};

use crate::runtime::router::CommandRouter;
use crate::transport::runtime_tools::RuntimeToolSpec;

pub const SERVER_PREFIX: &str = "mcp_chariox_";
const MAX_AGY_FULL_TOOL_NAME_LEN: usize = 64;
const MAX_WIRE_NAME_LEN: usize = MAX_AGY_FULL_TOOL_NAME_LEN - SERVER_PREFIX.len();
const HASH_SUFFIX_LEN: usize = 8;
const MAX_HASHED_PREFIX_LEN: usize = MAX_WIRE_NAME_LEN - 1 - HASH_SUFFIX_LEN;

pub const SERVER_INSTRUCTIONS: &str = "Chariox runtime tools on this MCP server use underscores instead of dots (for example chariox.request_popup is chariox_request_popup, chariox.vault.use_env is chariox_vault_use_env, chariox.agents.run is chariox_agents_run, chariox.events.yield is chariox_events_yield).";

pub fn is_antigravity_run(router: &CommandRouter, auth_token: &str) -> bool {
    router
        .runtime_mcp_provider_run(auth_token)
        .is_some_and(|run| run.adapter_key() == "antigravity")
}

pub fn encode_tool_specs(tools: Vec<RuntimeToolSpec>) -> Vec<RuntimeToolSpec> {
    let canonicals: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
    let encoded = wire_names_for_canonicals(&canonicals);
    tools
        .into_iter()
        .zip(encoded)
        .map(|(mut tool, wire_name)| {
            tool.name = wire_name;
            tool
        })
        .collect()
}

/// Resolves an Antigravity `tools/call` wire name back to its canonical Chariox
/// tool name within the run's authorized catalog.
pub fn resolve_canonical_name(
    requested: &str,
    catalog_names: &[&str],
    extra_canonical: Option<&str>,
) -> Option<String> {
    let mut filtered = without_alias_twins_names(catalog_names);
    if let Some(extra) = extra_canonical {
        if !filtered.contains(&extra) {
            filtered.push(extra);
        }
    }
    if filtered.contains(&requested) {
        return Some(requested.to_owned());
    }
    let encoded = wire_names_for_canonicals(&filtered);
    filtered
        .into_iter()
        .zip(encoded)
        .find_map(|(canonical, wire)| (wire == requested).then(|| canonical.to_owned()))
}

fn without_alias_twins_names<'a>(names: &[&'a str]) -> Vec<&'a str> {
    let present: HashSet<&str> = names.iter().copied().collect();
    names
        .iter()
        .copied()
        .filter(|name| {
            name.starts_with("chariox.") || !present.contains(format!("chariox.{name}").as_str())
        })
        .collect()
}

fn wire_names_for_canonicals(canonicals: &[&str]) -> Vec<String> {
    let sanitized: Vec<String> = canonicals.iter().map(|name| sanitize_base(name)).collect();
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for base in &sanitized {
        *counts.entry(base.as_str()).or_insert(0) += 1;
    }
    canonicals
        .iter()
        .zip(sanitized.iter())
        .map(|(canonical, base)| {
            let collides = counts.get(base.as_str()).copied().unwrap_or(0) > 1;
            if !collides && base.len() <= MAX_WIRE_NAME_LEN {
                base.clone()
            } else {
                disambiguated_wire_name(canonical, base)
            }
        })
        .collect()
}

fn sanitize_base(canonical: &str) -> String {
    let mut out = String::with_capacity(canonical.len());
    for ch in canonical.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "tool".to_owned()
    } else {
        out
    }
}

fn disambiguated_wire_name(canonical: &str, base: &str) -> String {
    let digest = Sha256::digest(canonical.as_bytes());
    let mut suffix = String::with_capacity(HASH_SUFFIX_LEN);
    for byte in &digest[..HASH_SUFFIX_LEN / 2] {
        use std::fmt::Write as _;
        let _ = write!(&mut suffix, "{byte:02x}");
    }
    let prefix_len = base.len().min(MAX_HASHED_PREFIX_LEN);
    let prefix = base[..prefix_len].trim_end_matches('_');
    if prefix.is_empty() {
        format!("tool_{suffix}")
    } else {
        format!("{prefix}_{suffix}")
    }
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests {
    use super::*;

    fn spec(name: &str) -> RuntimeToolSpec {
        RuntimeToolSpec {
            name: name.to_owned(),
            description: String::new(),
            input_schema: serde_json::json!({"type": "object"}),
        }
    }

    fn valid_for_agy(wire: &str) -> bool {
        let full = format!("{SERVER_PREFIX}{wire}");
        !wire.is_empty()
            && full.len() <= MAX_AGY_FULL_TOOL_NAME_LEN
            && full
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    }

    #[test]
    fn encodes_standard_chariox_tools_as_clean_underscores_and_round_trips() {
        let canonicals = [
            "chariox.request_popup",
            "chariox.vault.use_env",
            "chariox.agents.run",
            "chariox.events.yield",
            "chariox_kernel_request",
            "patch_artifact",
            "validate_and_submit_intermediate_workflow_run_output",
        ];
        let encoded = encode_tool_specs(canonicals.iter().map(|name| spec(name)).collect());
        let wire_names: Vec<&str> = encoded.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(
            wire_names,
            [
                "chariox_request_popup",
                "chariox_vault_use_env",
                "chariox_agents_run",
                "chariox_events_yield",
                "chariox_kernel_request",
                "patch_artifact",
                "validate_and_submit_intermediate_workflow_run_output",
            ]
        );
        for (canonical, wire) in canonicals.iter().zip(wire_names.iter()) {
            assert!(valid_for_agy(wire), "{wire}");
            assert_eq!(
                resolve_canonical_name(wire, &canonicals, None).as_deref(),
                Some(*canonical)
            );
        }
    }

    #[test]
    fn truncates_long_and_disambiguates_colliding_dynamic_tool_names() {
        let long_a = "chariox.app.acme_workspace_assistant.export_quarterly_financial_report";
        let long_b = "chariox.app.acme_workspace_assistant.export_quarterly_financial_summary";
        let collide_a = "chariox.app.foo_bar";
        let collide_b = "chariox.app.foo.bar";
        let canonicals = [long_a, long_b, collide_a, collide_b];
        let wire_names = wire_names_for_canonicals(&canonicals);

        let unique: HashSet<&str> = wire_names.iter().map(String::as_str).collect();
        assert_eq!(unique.len(), canonicals.len());
        for (canonical, wire) in canonicals.iter().zip(wire_names.iter()) {
            assert!(
                valid_for_agy(wire),
                "invalid wire `{wire}` for `{canonical}`"
            );
            assert_eq!(
                resolve_canonical_name(wire, &canonicals, None).as_deref(),
                Some(*canonical)
            );
        }
    }
}
