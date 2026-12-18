//! Upfront runtime tool lists and canonical tool deduplication for every provider.
//!
//! Every provider reads its startup list from `apps/kernel/agent_upfront_tools.json` and
//! discovers the rest on demand through `chariox.tools.find` (`lean_tools.rs`).
use std::sync::OnceLock;

use crate::transport::runtime_tools::RuntimeToolSpec;

/// The one list of tools a provider's agent holds before its first call
/// (`scripts/checks/agent-tools-on-demand.mjs` holds it to that list: a tool added
/// to it needs a reviewed `budget raised:` line). `agent` is what an agent needs when a wake
/// reaches it plus delegation and `chariox.tools.find`; a `sub_agent` reads its task, answers,
/// asks for help and loads other tools on demand; a workflow node must not have to search for the
/// tools its turn ends with.
const UPFRONT_TOOLS: &str = include_str!("../../../agent_upfront_tools.json");

/// Names `provider` holds upfront in `role`; empty for a provider or role the list does not name
/// as a list of names (`"*"` means the whole catalog).
pub(super) fn upfront_names(provider: &str, role: &str) -> &'static [String] {
    type Lists =
        std::collections::BTreeMap<String, std::collections::BTreeMap<String, serde_json::Value>>;
    static LISTS: OnceLock<std::collections::BTreeMap<(String, String), Vec<String>>> =
        OnceLock::new();
    LISTS
        .get_or_init(|| {
            let lists: Lists =
                serde_json::from_str(UPFRONT_TOOLS).expect("agent_upfront_tools.json is JSON");
            lists
                .into_iter()
                .flat_map(|(provider, roles)| {
                    roles.into_iter().filter_map(move |(role, names)| {
                        let names: Vec<String> = serde_json::from_value(names).ok()?;
                        Some(((provider.clone(), role), names))
                    })
                })
                .collect()
        })
        .get(&(provider.to_owned(), role.to_owned()))
        .map_or(&[], Vec::as_slice)
}

/// A tool listed under both `chariox.<name>` and a bare `<name>` is one tool
/// with two names. Every provider is told only the canonical one.
pub(super) fn without_alias_twins(tools: Vec<RuntimeToolSpec>) -> Vec<RuntimeToolSpec> {
    let names: std::collections::HashSet<String> =
        tools.iter().map(|tool| tool.name.clone()).collect();
    tools
        .into_iter()
        .filter(|tool| {
            tool.name.starts_with("chariox.") || !names.contains(&format!("chariox.{}", tool.name))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A workflow node must not have to search for the tools its turn ends with.
    #[test]
    fn every_workflow_turn_tool_loads_upfront() {
        for provider in ["antigravity", "claude", "codex", "opencode"] {
            for spec in crate::transport::runtime_tools::workflow_runtime_tool_specs() {
                if spec.name == crate::transport::runtime_tools::AGENT_APP_ACTION_TOOL_QUALIFIED {
                    continue;
                }
                assert!(
                    upfront_names(provider, "workflow_turn")
                        .iter()
                        .any(|name| name == &spec.name),
                    "{provider}: {} is deferred",
                    spec.name
                );
            }
        }
    }

    fn spec(name: &str) -> RuntimeToolSpec {
        RuntimeToolSpec {
            name: name.to_string(),
            description: String::new(),
            input_schema: serde_json::json!({"type": "object"}),
        }
    }

    #[test]
    fn a_bare_name_is_dropped_only_when_its_canonical_twin_is_listed() {
        let listed = without_alias_twins(vec![
            spec("chariox.request_popup"),
            spec("request_popup"),
            spec("patch_artifact"),
            spec("chariox.events.inbox"),
        ]);
        let names: Vec<&str> = listed.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "chariox.request_popup",
                "patch_artifact",
                "chariox.events.inbox"
            ]
        );
    }
}
