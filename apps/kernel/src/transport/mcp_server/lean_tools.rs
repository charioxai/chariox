// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Progressive tool discovery for every provider: a run lists only its upfront tools
//! (`agent_upfront_tools.json`), `chariox.tools.find` and the Browser and Computer tools its agent
//! loaded with their own loader. Finding a tool adds it to that run's
//! listing and emits the standard `notifications/tools/list_changed`, while `call:{name,arguments}`
//! executes newly discovered tools immediately in the same turn. The loaded set lives and dies
//! with the run's token: a new run starts lean again.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use serde_json::Value;

use super::tool_loading::{upfront_names, ToolLoadingRole};
use crate::config::ToolLoadingMode;
use crate::transport::runtime_tools::RuntimeToolSpec;

pub const FIND_TOOL: &str = "chariox.tools.find";
const FIND_LIMIT: usize = 8;
const LEAN_AGENT_INSTRUCTIONS: &str = "Chariox runtime tools: chariox.agents.run, chariox.events.inbox, chariox.events.ack and chariox.tools.find are loaded. Load any other tool on demand with chariox.tools.find (by query or names), or invoke it in the same turn with call:{name,arguments}.";
const LEAN_SUB_AGENT_INSTRUCTIONS: &str = "Chariox runtime tools: chariox.events.inbox, chariox.events.ack, chariox.events.blocked and chariox.tools.find are loaded. Load any other tool (for example chariox.events.yield, chariox.send_agent_message, chariox.vault.use_env) with chariox.tools.find, or invoke it in the same turn with call:{name,arguments}.";
const LEAN_ASSISTANT_INSTRUCTIONS: &str = "Chariox assistant tools: chariox.ui_invoke (call directly for app.open with \"messages\", \"phone\" [opens the Phone screen only — never dials], \"browser\", \"files\", \"notifications\", \"contacts\", \"store\", or app.open_installed), chariox.list_extensions, chariox.request_extension, chariox.load_kernel_browser and chariox.tools.find are loaded; on a phone chariox.call.* tools are also loaded — call chariox.call.request (or chariox.call.place) right away with no question first whenever the person asks to call someone in any wording. Load any other Chariox tool on demand with chariox.tools.find (by query or names), or invoke it in the same turn with call:{name,arguments}.";
const LEAN_ASSISTANT_ON_DEMAND_INSTRUCTIONS: &str = "Chariox assistant tools are loaded on demand. On a phone, use chariox.call.* directly. When the person asks to call someone in any wording, call chariox.call.request right away without asking first. app.open \"phone\" only opens the Phone screen. Load any other Chariox tool (for example chariox.ui_invoke, chariox.list_extensions, chariox.request_extension, chariox.load_kernel_browser, chariox.messages.list_threads) with chariox.tools.find (by query or names), or invoke it in the same turn with call:{name,arguments}.";

/// Name, description and schema.
type ListedTool = (String, String, Value);

/// How one lean run lists its tools.
#[derive(Debug, Clone)]
pub struct LeanListing {
    provider: String,
    role: ToolLoadingRole,
    mode: ToolLoadingMode,
    loads: LeanLoads,
}

/// The tools each run of one kernel has loaded through `chariox.tools.find`, by run token.
#[derive(Clone, Default, Debug)]
pub struct LeanLoads(std::sync::Arc<Mutex<BTreeMap<String, BTreeSet<String>>>>);

impl LeanLoads {
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, BTreeSet<String>>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Forgets the loaded tools of runs that ended.
    pub fn retain_runs(&self, running: &BTreeSet<String>) {
        self.lock().retain(|token, _| running.contains(token));
    }
}

/// What `chariox.tools.find` does for one invocation: either returns discovery data directly,
/// or resolves and dispatches a tool in the same turn for providers whose active-turn toolbox
/// stays fixed until the next turn (such as `agy`).
#[derive(Debug, PartialEq)]
pub enum LeanFindAction {
    Response(Value),
    Call { tool_name: String, arguments: Value },
}

fn resolve_catalog_tool<'a>(
    raw_name: &str,
    catalog: &'a [RuntimeToolSpec],
) -> Option<&'a RuntimeToolSpec> {
    let bare = raw_name
        .strip_prefix(super::antigravity_names::SERVER_PREFIX)
        .or_else(|| raw_name.strip_prefix("mcp__chariox__"))
        .unwrap_or(raw_name);
    let prefixed = (!bare.starts_with("chariox.") && !bare.starts_with("chariox_"))
        .then(|| format!("chariox.{bare}"));
    let prefixed_underscored = prefixed.as_deref().map(|name| name.replace('.', "_"));
    let canonical_names: Vec<&str> = catalog.iter().map(|tool| tool.name.as_str()).collect();
    let resolved = super::antigravity_names::resolve_canonical_name(bare, &canonical_names, None);
    catalog.iter().find(|tool| {
        resolved.as_deref() == Some(tool.name.as_str())
            || tool.name == bare
            || tool.name.replace('.', "_") == bare
            || prefixed.as_deref() == Some(tool.name.as_str())
            || prefixed_underscored.as_deref() == Some(tool.name.replace('.', "_").as_str())
    })
}

fn is_find_tool_name(raw_name: &str) -> bool {
    let bare = raw_name
        .strip_prefix(super::antigravity_names::SERVER_PREFIX)
        .unwrap_or(raw_name);
    bare == FIND_TOOL || bare == FIND_TOOL.replace('.', "_")
}

impl LeanListing {
    /// `Some` for any run whose provider has an explicit upfront list in `agent_upfront_tools.json`;
    /// `None` only for providers with `"*"` or no upfront list (such as `dev-stub`).
    pub fn for_run(
        router: &crate::runtime::router::CommandRouter,
        auth_token: &str,
    ) -> Option<Self> {
        let run = router.runtime_mcp_provider_run(auth_token)?;
        let provider = run.adapter_key();
        let role = ToolLoadingRole::for_run(&run);
        let mode = role.tool_loading_mode(&router.user_agents_config());
        if role == ToolLoadingRole::Agent && mode == ToolLoadingMode::Upfront {
            return None;
        }
        let lean = Self {
            provider: provider.to_owned(),
            role,
            mode,
            loads: router.lean_loads().clone(),
        };
        (!upfront_names(&lean.provider, lean.role.as_str()).is_empty()).then_some(lean)
    }

    pub fn instructions(&self) -> &'static str {
        match (self.role, self.mode) {
            (ToolLoadingRole::Agent, _) => LEAN_AGENT_INSTRUCTIONS,
            (ToolLoadingRole::SubAgent, _) => LEAN_SUB_AGENT_INSTRUCTIONS,
            (ToolLoadingRole::Assistant, ToolLoadingMode::Upfront) => LEAN_ASSISTANT_INSTRUCTIONS,
            (ToolLoadingRole::Assistant, ToolLoadingMode::OnDemand) => {
                LEAN_ASSISTANT_ON_DEMAND_INSTRUCTIONS
            }
        }
    }

    fn upfront(&self) -> &'static [String] {
        if self.role == ToolLoadingRole::Assistant && self.mode == ToolLoadingMode::OnDemand {
            &[]
        } else {
            upfront_names(&self.provider, self.role.as_str())
        }
    }

    fn lists(&self, token: &str, name: &str) -> bool {
        // A live call cannot wait for a second discovery round.
        name.starts_with("chariox.call.")
            || chariox_kernel_base::boundary_helpers::listed_once_loaded(name)
            || self.upfront().iter().any(|upfront| upfront == name)
            || upfront_names(&self.provider, "workflow_turn")
                .iter()
                .any(|upfront| upfront == name)
            || self
                .loads
                .lock()
                .get(token)
                .is_some_and(|names| names.contains(name))
    }

    /// The tools this run lists now, from the full authorised catalog.
    pub fn view_with_granted(
        &self,
        token: &str,
        tools: Vec<RuntimeToolSpec>,
        granted: &BTreeSet<String>,
    ) -> Vec<RuntimeToolSpec> {
        let mut view: Vec<RuntimeToolSpec> = tools
            .into_iter()
            .filter(|tool| self.lists(token, &tool.name) || granted.contains(&tool.name))
            .collect();
        view.push(find_spec());
        view
    }

    /// The same view of a `(name, description, schema)` listing, including
    /// tools of granted Apps, scripts and connectors.
    pub fn view_listing_with_granted(
        &self,
        token: &str,
        listing: Option<(Vec<ListedTool>, BTreeSet<String>)>,
    ) -> Option<Vec<ListedTool>> {
        listing.map(|(tools, granted)| {
            tools
                .into_iter()
                .filter(|tool| self.lists(token, &tool.0) || granted.contains(&tool.0))
                .collect()
        })
    }

    /// Handles `chariox.tools.find`: loads tools out of `catalog` (returning descriptions and
    /// input schemas plus same-turn invocation guidance) or resolves `call: {name, arguments}` so
    /// a newly found tool can run immediately in the same turn.
    pub fn handle(
        &self,
        token: &str,
        arguments: &Value,
        catalog: &[RuntimeToolSpec],
    ) -> Result<LeanFindAction, (i64, String)> {
        if let Some(call) = arguments.get("call").filter(|value| !value.is_null()) {
            if arguments.get("names").is_some_and(|v| !v.is_null())
                || arguments.get("query").is_some_and(|v| !v.is_null())
            {
                return Err((
                    -32602,
                    "pass either query/names to load tools or call to invoke one, not both".into(),
                ));
            }
            let Some(call_obj) = call.as_object() else {
                return Err((-32602, "call must be a JSON object with name".into()));
            };
            let Some(raw_name) = call_obj
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
            else {
                return Err((-32602, "call.name must be a non-empty tool name".into()));
            };
            if is_find_tool_name(raw_name) {
                return Err((-32602, "chariox.tools.find cannot call itself".into()));
            }
            let call_args = match call_obj.get("arguments") {
                None | Some(Value::Null) => serde_json::json!({}),
                Some(value @ Value::Object(_)) => value.clone(),
                Some(_) => {
                    return Err((-32602, "call.arguments must be a JSON object".into()));
                }
            };
            let Some(resolved) = resolve_catalog_tool(raw_name, catalog) else {
                let wire_find = if self.provider == "antigravity" {
                    FIND_TOOL.replace('.', "_")
                } else {
                    FIND_TOOL.to_owned()
                };
                return Err((
                    -32602,
                    format!(
                        "tool `{raw_name}` is not available to this agent; call {wire_find} with {{}} to list available tools"
                    ),
                ));
            };
            self.loads
                .lock()
                .entry(token.to_owned())
                .or_default()
                .insert(resolved.name.clone());
            return Ok(LeanFindAction::Call {
                tool_name: resolved.name.clone(),
                arguments: call_args,
            });
        }
        Ok(LeanFindAction::Response(
            self.find(token, arguments, catalog),
        ))
    }

    /// Loads the tools `arguments` ask for out of `catalog` and says what happened.
    pub fn find(&self, token: &str, arguments: &Value, catalog: &[RuntimeToolSpec]) -> Value {
        let mut wanted: Vec<&RuntimeToolSpec> = Vec::new();
        for name in arguments["names"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if let Some(tool) = resolve_catalog_tool(name, catalog) {
                wanted.push(tool);
            }
        }
        let words: Vec<String> = arguments["query"]
            .as_str()
            .unwrap_or_default()
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| word.len() > 1)
            .map(str::to_owned)
            .collect();
        if !words.is_empty() {
            let mut scored: Vec<(usize, &RuntimeToolSpec)> = catalog
                .iter()
                .filter_map(|tool| {
                    let name = tool.name.to_lowercase();
                    let description = tool.description.to_lowercase();
                    let score: usize = words
                        .iter()
                        .map(|word| {
                            3 * usize::from(name.contains(word))
                                + usize::from(description.contains(word))
                        })
                        .sum();
                    (score > 0).then_some((score, tool))
                })
                .collect();
            scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
            wanted.extend(scored.into_iter().map(|(_, tool)| tool));
        }
        if wanted.is_empty() && words.is_empty() && arguments["names"].is_null() {
            let unloaded: Vec<&str> = catalog
                .iter()
                .filter(|tool| !self.lists(token, &tool.name))
                .map(|tool| tool.name.as_str())
                .collect();
            return serde_json::json!({ "available": unloaded });
        }
        let mut seen = BTreeSet::new();
        wanted.retain(|tool| seen.insert(tool.name.clone()));
        wanted.truncate(FIND_LIMIT);
        let mut set = self.loads.lock();
        let entry = set.entry(token.to_owned()).or_default();
        let is_antigravity = self.provider == "antigravity";
        let found: Vec<Value> = wanted
            .iter()
            .map(|tool| {
                entry.insert(tool.name.clone());
                let input_schema = if is_antigravity {
                    super::antigravity_schemas::normalize_schema_node(tool.input_schema.clone())
                } else {
                    crate::transport::runtime_tools::normalize_provider_tool_input_schema(
                        tool.input_schema.clone(),
                    )
                };
                serde_json::json!({
                    "name": tool.name,
                    "description": tool.description,
                    "input_schema": input_schema,
                })
            })
            .collect();
        if found.is_empty() {
            return serde_json::json!({ "loaded": found });
        }
        let wire_find = if is_antigravity {
            FIND_TOOL.replace('.', "_")
        } else {
            FIND_TOOL.to_owned()
        };
        serde_json::json!({
            "loaded": found,
            "call_in_this_turn": format!(
                "To run a loaded tool in this turn, call {wire_find} with {{\"call\":{{\"name\":\"<tool>\",\"arguments\":{{...}}}}}}; from the next turn it is also directly callable."
            ),
        })
    }
}

pub fn find_spec() -> RuntimeToolSpec {
    RuntimeToolSpec {
        name: FIND_TOOL.to_owned(),
        description:
            "Load Chariox tools by name or topic, or call one now via call:{name,arguments}."
                .to_owned(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "query": {"type": "string"},
                "names": {"type": "array", "items": {"type": "string"}},
                "call": {
                    "type": "object",
                    "properties": {
                        "name": {"type": "string"},
                        "arguments": {"type": "object"}
                    },
                    "required": ["name"],
                    "additionalProperties": false
                }
            },
            "additionalProperties": false
        }),
    }
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests {
    use super::*;

    fn spec(name: &str) -> RuntimeToolSpec {
        RuntimeToolSpec {
            name: name.to_owned(),
            description: format!("desc for {name}"),
            input_schema: serde_json::json!({"type": "object"}),
        }
    }

    #[test]
    fn find_matches_canonical_underscore_prefixed_and_hashed_antigravity_names() {
        let long_canonical =
            "chariox.app.acme_workspace_assistant.export_quarterly_financial_report";
        let catalog = vec![
            spec("chariox.vault.use_env"),
            spec("chariox.request_popup"),
            spec(long_canonical),
        ];
        let encoded = super::super::antigravity_names::encode_tool_specs(catalog.clone());
        let long_wire = encoded[2].name.clone();
        assert_ne!(long_wire, long_canonical.replace('.', "_"));
        let long_prefixed = format!(
            "{}{long_wire}",
            super::super::antigravity_names::SERVER_PREFIX
        );

        let lean = LeanListing {
            provider: "antigravity".to_owned(),
            role: ToolLoadingRole::Agent,
            mode: ToolLoadingMode::OnDemand,
            loads: LeanLoads::default(),
        };
        let found = lean.find(
            "tok-1",
            &serde_json::json!({
                "names": [
                    "chariox.vault.use_env",
                    "mcp_chariox_chariox_request_popup",
                    long_prefixed,
                ]
            }),
            &catalog,
        );
        let loaded: Vec<&str> = found["loaded"]
            .as_array()
            .expect("loaded array")
            .iter()
            .filter_map(|item| item["name"].as_str())
            .collect();
        assert_eq!(
            loaded,
            vec![
                "chariox.vault.use_env",
                "chariox.request_popup",
                long_canonical,
            ]
        );
        assert!(
            found["loaded"]
                .as_array()
                .unwrap()
                .iter()
                .all(|item| item["input_schema"].is_object()),
            "loaded items must include input_schema: {found}"
        );
        assert!(
            found["call_in_this_turn"]
                .as_str()
                .is_some_and(|s| s.contains("chariox_tools_find")),
            "antigravity find result should explain same-turn invocation: {found}"
        );
    }

    #[test]
    fn handle_call_resolves_wire_names_loads_tool_and_rejects_invalid_calls() {
        let long_canonical =
            "chariox.app.acme_workspace_assistant.export_quarterly_financial_report";
        let catalog = vec![spec("chariox.list_session_agents"), spec(long_canonical)];
        let encoded = super::super::antigravity_names::encode_tool_specs(catalog.clone());
        let long_prefixed = format!(
            "{}{}",
            super::super::antigravity_names::SERVER_PREFIX,
            encoded[1].name
        );
        let lean = LeanListing {
            provider: "antigravity".to_owned(),
            role: ToolLoadingRole::Agent,
            mode: ToolLoadingMode::OnDemand,
            loads: LeanLoads::default(),
        };

        assert_eq!(
            lean.handle(
                "tok-call",
                &serde_json::json!({"call": {"name": "mcp_chariox_chariox_list_session_agents"}}),
                &catalog,
            ),
            Ok(LeanFindAction::Call {
                tool_name: "chariox.list_session_agents".into(),
                arguments: serde_json::json!({}),
            })
        );
        assert!(lean.lists("tok-call", "chariox.list_session_agents"));

        assert_eq!(
            lean.handle(
                "tok-call",
                &serde_json::json!({
                    "call": {
                        "name": long_prefixed,
                        "arguments": {"quarter": "Q4"}
                    }
                }),
                &catalog,
            ),
            Ok(LeanFindAction::Call {
                tool_name: long_canonical.into(),
                arguments: serde_json::json!({"quarter": "Q4"}),
            })
        );

        assert!(lean
            .handle(
                "tok-call",
                &serde_json::json!({"call": {"name": "chariox_tools_find"}}),
                &catalog,
            )
            .is_err());
        assert!(lean
            .handle(
                "tok-call",
                &serde_json::json!({"call": {"name": "chariox.not_authorized"}}),
                &catalog,
            )
            .is_err());
        assert!(!lean.lists("tok-call", "chariox.not_authorized"));
        assert!(lean
            .handle(
                "tok-call",
                &serde_json::json!({
                    "names": ["chariox.list_session_agents"],
                    "call": {"name": "chariox.list_session_agents"}
                }),
                &catalog,
            )
            .is_err());
        assert!(lean
            .handle(
                "tok-call",
                &serde_json::json!({
                    "call": {"name": "chariox.list_session_agents", "arguments": "not-an-object"}
                }),
                &catalog,
            )
            .is_err());
    }

    #[test]
    fn find_and_call_resolve_stripped_bare_request_popup_alias() {
        let catalog = vec![spec("chariox.request_popup")];
        let lean = LeanListing {
            provider: "opencode".to_owned(),
            role: ToolLoadingRole::Agent,
            mode: ToolLoadingMode::OnDemand,
            loads: LeanLoads::default(),
        };
        let found = lean.find(
            "tok-alias",
            &serde_json::json!({"names": ["request_popup"]}),
            &catalog,
        );
        let loaded: Vec<&str> = found["loaded"]
            .as_array()
            .expect("loaded array")
            .iter()
            .filter_map(|item| item["name"].as_str())
            .collect();
        assert_eq!(loaded, vec!["chariox.request_popup"]);

        for alias in ["request_popup", "mcp__chariox__request_popup"] {
            assert_eq!(
                lean.handle(
                    "tok-alias-call",
                    &serde_json::json!({
                        "call": {
                            "name": alias,
                            "arguments": {"message": "Sign in", "choices": []}
                        }
                    }),
                    &catalog,
                ),
                Ok(LeanFindAction::Call {
                    tool_name: "chariox.request_popup".into(),
                    arguments: serde_json::json!({"message": "Sign in", "choices": []}),
                }),
                "alias `{alias}` should resolve to chariox.request_popup"
            );
        }
    }
}
