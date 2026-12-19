//! Which runtime tools a Claude Code run has before its first call.
//!
//! Claude Code loads MCP tools on demand through its own `ToolSearch` and
//! lists only their names. The tools below are marked to load upfront with the
//! documented `anthropic/alwaysLoad` tool metadata; every other tool costs a
//! name until the agent asks for it.
use std::sync::OnceLock;

use crate::config::{ToolLoadingMode, UserAgentsConfig};
use crate::transport::runtime_tools::RuntimeToolSpec;

pub(super) const ALWAYS_LOAD_META_KEY: &str = "anthropic/alwaysLoad";

/// The one list of tools a provider's agent holds before its first call
/// (`scripts/checks/agent-tools-on-demand.mjs` holds it to that list: a tool added
/// to it needs a reviewed `budget raised:` line). `agent` is what an agent needs when a wake
/// reaches it plus delegation and the permission prompt; a `sub_agent` reads its task, answers
/// and asks for help; a workflow node must not have to search for the tools its turn ends with.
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

/// Shown to Claude Code at session start, before any tool is loaded: it says
/// that more tools exist and how to load them.
const CLAUDE_SERVER_INSTRUCTIONS: &str = "Chariox runtime tools: chariox.agents.run (delegate to sub-agents and get their answers in one call), chariox.events.inbox and .ack are loaded. Load any other (for example chariox.events.yield, chariox.vault.use_env, chariox.send_agent_message) with ToolSearch before use, by purpose or `select:mcp__chariox__chariox_<name with dots as underscores>`, several per call.";

/// A tool listed under both `chariox.<name>` and a bare `<name>` is one tool
/// with two names. Every provider is told only the canonical one: an extra name
/// costs a deferred tool list about 16 tokens and an eager one its whole schema.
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

const CLAUDE_SUB_AGENT_SERVER_INSTRUCTIONS: &str = "Chariox runtime tools. Your inbox tools (chariox.events.inbox, chariox.events.ack, chariox.events.blocked) are loaded. Every other Chariox tool is loaded on demand: load it with ToolSearch before use, by purpose or with `select:mcp__chariox__chariox_<name with dots as underscores>`, for example `select:mcp__chariox__chariox_send_agent_message`. Waiting (chariox.events.yield, process, timer), messages to other agents (chariox.send_agent_message) and Vault-filled commands (chariox.vault.use_env) are the ones a worker most often needs.";

const CLAUDE_ASSISTANT_SERVER_INSTRUCTIONS: &str = "Chariox assistant tools: chariox.ui_invoke (call directly for app.open with \"messages\", \"phone\", \"browser\", \"files\", \"notifications\", \"contacts\", \"store\", or app.open_installed), chariox.list_extensions, chariox.request_extension, and chariox.load_kernel_browser are already loaded—call them directly without ToolSearch. Load any other Chariox tool (for example chariox.ui_catalog, chariox.messages.list_threads, chariox_kernel_request, chariox.events.inbox) with ToolSearch before use, by purpose or `select:mcp__chariox__chariox_<name with dots as underscores>`, several per call.";

const CLAUDE_ASSISTANT_ON_DEMAND_SERVER_INSTRUCTIONS: &str = "Chariox assistant tools are loaded on demand. Load any Chariox tool (for example chariox.ui_invoke, chariox.list_extensions, chariox.request_extension, chariox.load_kernel_browser, chariox.messages.list_threads) with ToolSearch before use, by purpose or `select:mcp__chariox__chariox_<name with dots as underscores>`, several per call.";

const CLAUDE_UPFRONT_SERVER_INSTRUCTIONS: &str = "Chariox runtime tools are loaded upfront for this Room agent; call any authorized Chariox tool directly without ToolSearch.";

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

/// How one Claude Code run loads the runtime tools.
#[derive(Debug, Clone, Copy)]
pub(super) struct ClaudeLoading {
    role: ToolLoadingRole,
    mode: ToolLoadingMode,
}

impl ClaudeLoading {
    /// `None` for a run that is not Claude Code: it loads its tools its own way.
    pub(super) fn for_run(
        router: &crate::runtime::router::CommandRouter,
        auth_token: &str,
    ) -> Option<Self> {
        let run = router.runtime_mcp_provider_run(auth_token)?;
        let role = ToolLoadingRole::for_run(&run);
        let mode = role.tool_loading_mode(&router.user_agents_config());
        (run.adapter_key() == "claude").then_some(Self { role, mode })
    }

    pub(super) fn instructions(self) -> &'static str {
        match (self.role, self.mode) {
            (ToolLoadingRole::Agent, ToolLoadingMode::Upfront) => {
                CLAUDE_UPFRONT_SERVER_INSTRUCTIONS
            }
            (ToolLoadingRole::Agent, ToolLoadingMode::OnDemand) => CLAUDE_SERVER_INSTRUCTIONS,
            (ToolLoadingRole::SubAgent, _) => CLAUDE_SUB_AGENT_SERVER_INSTRUCTIONS,
            (ToolLoadingRole::Assistant, ToolLoadingMode::Upfront) => {
                CLAUDE_ASSISTANT_SERVER_INSTRUCTIONS
            }
            (ToolLoadingRole::Assistant, ToolLoadingMode::OnDemand) => {
                CLAUDE_ASSISTANT_ON_DEMAND_SERVER_INSTRUCTIONS
            }
        }
    }

    pub(super) fn loads_upfront(self, tool_name: &str) -> bool {
        match (self.role, self.mode) {
            (ToolLoadingRole::Agent, ToolLoadingMode::Upfront) => true,
            (ToolLoadingRole::Assistant, ToolLoadingMode::OnDemand) => {
                tool_name == "chariox.permission_prompt"
                    || upfront_names("claude", "workflow_turn")
                        .iter()
                        .any(|name| name == tool_name)
            }
            _ => [
                upfront_names("claude", self.role.as_str()),
                upfront_names("claude", "workflow_turn"),
            ]
            .iter()
            .any(|names| names.iter().any(|name| name == tool_name)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A workflow node must not have to search for the tools its turn ends with.
    #[test]
    fn every_workflow_turn_tool_loads_upfront() {
        for spec in crate::transport::runtime_tools::workflow_runtime_tool_specs() {
            if spec.name == crate::transport::runtime_tools::AGENT_APP_ACTION_TOOL_QUALIFIED {
                continue;
            }
            for role in [
                ToolLoadingRole::Agent,
                ToolLoadingRole::SubAgent,
                ToolLoadingRole::Assistant,
            ] {
                for mode in [ToolLoadingMode::Upfront, ToolLoadingMode::OnDemand] {
                    assert!(
                        ClaudeLoading { role, mode }.loads_upfront(&spec.name),
                        "{} is deferred for {:?}/{:?}",
                        spec.name,
                        role,
                        mode
                    );
                }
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
