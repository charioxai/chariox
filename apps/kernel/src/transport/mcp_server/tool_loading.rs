//! Upfront runtime tool lists and canonical tool deduplication for every provider.
//!
//! Every provider reads its startup list from `apps/kernel/agent_upfront_tools.json` and
//! discovers the rest on demand through `chariox.tools.find` (`lean_tools.rs`).
use std::sync::OnceLock;

use crate::config::{ToolLoadingMode, UserAgentsConfig};
use crate::transport::runtime_tools::RuntimeToolSpec;

/// The one list of tools a provider's agent holds before its first call
/// (`scripts/checks/agent-tools-on-demand.mjs` holds it to that list: a tool added
/// to it needs a reviewed `budget raised:` line). `agent` is what an agent needs when a wake
/// reaches it plus delegation and `chariox.tools.find`; `assistant` loads the app and extension
/// tools upfront; a `sub_agent` reads its task, answers, asks for help and loads other tools on
/// demand; a workflow node must not have to search for the tools its turn ends with.
const UPFRONT_TOOLS: &str = include_str!("../../../agent_upfront_tools.json");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ToolLoadingRole {
    Agent,
    SubAgent,
    Assistant,
}

impl ToolLoadingRole {
    pub(super) fn for_run(run: &crate::provider::RuntimeProviderRun) -> Self {
        if run.is_assistant() {
            Self::Assistant
        } else if run.is_sub_agent() {
            Self::SubAgent
        } else {
            Self::Agent
        }
    }

    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::SubAgent => "sub_agent",
            Self::Assistant => "assistant",
        }
    }

    pub(super) fn tool_loading_mode(self, agents: &UserAgentsConfig) -> ToolLoadingMode {
        match self {
            Self::Assistant => agents.assistant_tool_loading_mode(),
            Self::Agent => agents.room_agent_tool_loading_mode(),
            Self::SubAgent => ToolLoadingMode::OnDemand,
        }
    }
}

/// Names `provider` holds upfront in `role`; empty for a provider or role the list does not name
/// or marks with `"*"` or `"deferred-by-provider"`.
pub(super) fn upfront_names(provider: &str, role: &str) -> &'static [String] {
    static LISTS: OnceLock<std::collections::HashMap<(String, String), Vec<String>>> =
        OnceLock::new();
    LISTS
        .get_or_init(|| {
            let parsed: serde_json::Value = serde_json::from_str(UPFRONT_TOOLS)
                .expect("apps/kernel/agent_upfront_tools.json must be valid JSON");
            let mut out = std::collections::HashMap::new();
            for (provider, roles) in parsed
                .as_object()
                .expect("agent_upfront_tools.json must be an object")
            {
                for (role, names) in roles.as_object().expect("provider roles must be an object") {
                    if let Some(names) = names.as_array() {
                        out.insert(
                            (provider.clone(), role.clone()),
                            names
                                .iter()
                                .map(|name| {
                                    name.as_str()
                                        .expect("upfront tool name must be a string")
                                        .to_owned()
                                })
                                .collect(),
                        );
                    }
                }
            }
            out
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
