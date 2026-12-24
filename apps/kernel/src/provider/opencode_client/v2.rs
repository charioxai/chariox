//! The OpenCode 2 interface, translated into the kernel's own OpenCode types.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::DaemonError;
use crate::provider::opencode::MODEL_LIST_END;

use super::defaults::{OpenCodeAgentInfo, OpenCodeConfig, OpenCodeConfigAgent};
use super::{
    OpenCodeClient, OpenCodeProviderCatalog, OpenCodeProviderInfo, OpenCodeProviderModel,
    OpenCodeProviderModelLimit, OpenCodeSelectedModel,
};

/// A fresh server answers with an empty model list until its catalog is loaded.
const MODEL_LIST_WAIT: Duration = Duration::from_secs(15);
const MODEL_LIST_POLL: Duration = Duration::from_millis(250);
/// How long a list without the kernel's end mark must stay the same: OpenCode adds the
/// models of a key, its own and those of its settings one after the other.
const MODEL_LIST_SETTLED: Duration = Duration::from_secs(3);

#[derive(Deserialize)]
struct Answer<T> {
    data: T,
}

#[derive(Clone, Deserialize)]
struct Model {
    id: String,
    #[serde(rename = "providerID")]
    provider_id: String,
    name: String,
    #[serde(default)]
    status: String,
    enabled: bool,
    #[serde(default)]
    limit: Option<OpenCodeProviderModelLimit>,
    #[serde(default)]
    variants: Vec<Named>,
}

#[derive(Clone, Deserialize)]
struct Named {
    id: String,
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct ModelRef {
    id: String,
    #[serde(rename = "providerID")]
    provider_id: String,
    #[serde(default)]
    variant: Option<String>,
}

#[derive(Deserialize)]
struct Agent {
    id: String,
    mode: String,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    model: Option<ModelRef>,
    #[serde(default)]
    permissions: Vec<Value>,
}

#[derive(Deserialize)]
struct McpServer {
    name: String,
    status: Value,
}

pub(super) fn location_query(directory: &Path) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .append_pair("location[directory]", &directory.to_string_lossy())
        .finish()
}

impl OpenCodeClient {
    pub(super) fn v2_data<T: DeserializeOwned>(&self, path: &str) -> Result<T, DaemonError> {
        self.send_json_request::<Answer<T>>("GET", path, None)
            .map(|answer| answer.data)
    }

    /// For requests OpenCode answers without a body.
    pub(super) fn v2_send(
        &self,
        method: &'static str,
        path: &str,
        body: Option<&Value>,
        operation: &'static str,
    ) -> Result<(), DaemonError> {
        let (status, answer) = self.send_request(method, path, body)?;
        if status < 400 {
            return Ok(());
        }
        let detail = super::http::provider_error_message(&answer)
            .map(|message| format!(": {message}"))
            .unwrap_or_default();
        Err(self.protocol_error(
            operation,
            format!("OpenCode returned HTTP {status}{detail}"),
        ))
    }

    /// Every model of the server, or with `wanted` (`provider/model`) at least that one, if it has it.
    pub(super) fn v2_provider_catalog(
        &self,
        wanted: Option<&str>,
    ) -> Result<OpenCodeProviderCatalog, DaemonError> {
        let started = Instant::now();
        let mut seen = (started, 0);
        let (providers, models) = loop {
            // The providers first: with the end mark there, the models read after it are all.
            let providers: Vec<Named> = self.v2_data("/api/provider")?;
            let models: Vec<Model> = self.v2_data("/api/model")?;
            if models.len() != seen.1 {
                seen = (Instant::now(), models.len());
            }
            let found = wanted.is_some_and(|wanted| {
                models.iter().any(|model| {
                    model.enabled
                        && wanted.split_once('/')
                            == Some((model.provider_id.as_str(), model.id.as_str()))
                })
            });
            let ended = providers
                .iter()
                .any(|provider| provider.id == MODEL_LIST_END);
            let whole = found
                || seen.0.elapsed() >= MODEL_LIST_SETTLED
                || ended && !self.may_ask_a_gateway(&providers, &models);
            let late = started.elapsed() >= MODEL_LIST_WAIT;
            if !models.is_empty() && (whole || late) {
                break (providers, models);
            }
            if late {
                return Err(self.protocol_error(
                    "provider_catalog",
                    "OpenCode has not loaded its model list yet; retry".to_string(),
                ));
            }
            std::thread::sleep(MODEL_LIST_POLL);
        };
        let default: Option<ModelRef> = self.v2_data("/api/model/default")?;
        Ok(catalog(models, &providers, default))
    }

    /// OpenCode asks a gateway for its models in the background, also after the end mark: one the
    /// person named in the settings, or a provider that is listed and has no model yet.
    fn may_ask_a_gateway(&self, providers: &[Named], models: &[Model]) -> bool {
        let empty = providers.iter().any(|provider| {
            provider.id != MODEL_LIST_END
                && !models.iter().any(|model| model.provider_id == provider.id)
        });
        empty
            || self
                .send_json_request::<Value>("GET", "/api/config", None)
                .map_or(true, |config| names_a_provider(&config))
    }

    pub(super) fn v2_defaults_sources(
        &self,
    ) -> Result<(OpenCodeConfig, Vec<OpenCodeAgentInfo>), DaemonError> {
        let config = self.send_json_request("GET", "/api/config", None)?;
        let agents: Vec<Agent> = self.v2_data("/api/agent")?;
        Ok((
            merged_config(&config),
            agents.into_iter().map(agent_info).collect(),
        ))
    }

    /// The skills and agents of `directory`, in the form the kernel reads.
    pub(super) fn v2_skill_listing(&self, directory: &Path) -> Result<(Value, Value), DaemonError> {
        let query = location_query(directory);
        let skills: Vec<Value> = self.v2_data(&format!("/api/skill?{query}"))?;
        let agents: Vec<Agent> = self.v2_data(&format!("/api/agent?{query}"))?;
        Ok((
            skills.iter().map(skill_listing_entry).collect(),
            agents
                .into_iter()
                .map(|agent| {
                    json!({"name": agent.id,
                    "permission": agent.permissions.iter().map(|rule| json!({
                        "permission": rule["action"],
                        "pattern": rule["resource"],
                        "action": rule["effect"],
                    })).collect::<Vec<_>>()})
                })
                .collect(),
        ))
    }

    /// Loads the skills of `directory` again, unless a conversation is at work.
    pub(super) fn v2_reload_skills(&self, directory: &Path) -> Result<bool, DaemonError> {
        let active: BTreeMap<String, Value> = self.v2_data("/api/session/active")?;
        if !active.is_empty() {
            return Ok(false);
        }
        self.v2_send(
            "POST",
            &format!("/api/location/reload?{}", location_query(directory)),
            None,
            "skill_reload",
        )?;
        Ok(true)
    }

    /// Name, state and error of each tool server.
    pub(super) fn v2_mcp_status(&self) -> Result<Value, DaemonError> {
        let servers: Vec<McpServer> = self.v2_data("/api/mcp")?;
        Ok(Value::Object(
            servers
                .into_iter()
                .map(|server| (server.name, server.status))
                .collect(),
        ))
    }

    pub(super) fn v2_create_session(
        &self,
        permission: Option<&Value>,
    ) -> Result<String, DaemonError> {
        let mut body = json!({});
        if let Some(rules) = permission {
            body["permissions"] = permission_rules(rules);
        }
        let created: Answer<Value> = self.send_json_request("POST", "/api/session", Some(&body))?;
        created.data["id"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| {
                self.protocol_error(
                    "session_create",
                    "OpenCode created a conversation without an id".to_string(),
                )
            })
    }
}

fn catalog(
    models: Vec<Model>,
    providers: &[Named],
    default: Option<ModelRef>,
) -> OpenCodeProviderCatalog {
    let mut listed: BTreeMap<String, OpenCodeProviderInfo> = BTreeMap::new();
    for model in models.into_iter().filter(|model| model.enabled) {
        let name = providers
            .iter()
            .find(|provider| provider.id == model.provider_id && !provider.name.is_empty())
            .map_or(&model.provider_id, |provider| &provider.name);
        listed
            .entry(model.provider_id.clone())
            .or_insert_with(|| OpenCodeProviderInfo {
                id: model.provider_id.clone(),
                name: name.clone(),
                remote_machine_aliases: Vec::new(),
                models: BTreeMap::new(),
            })
            .models
            .insert(
                model.id.clone(),
                OpenCodeProviderModel {
                    id: model.id,
                    name: model.name,
                    status: model.status,
                    limit: model.limit,
                    variants: model
                        .variants
                        .into_iter()
                        .map(|variant| (variant.id, json!({})))
                        .collect(),
                    aliases: Vec::new(),
                    service_tiers: Vec::new(),
                    default_service_tier: None,
                },
            );
    }
    OpenCodeProviderCatalog {
        // OpenCode 2 lists only the models it can use now.
        connected: listed.keys().cloned().collect(),
        all: listed.into_values().collect(),
        default: default
            .map(|model| (model.provider_id, model.id))
            .into_iter()
            .collect(),
    }
}

/// Whether the settings name a provider besides the end mark.
fn names_a_provider(config: &Value) -> bool {
    config
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry["info"]["providers"].as_object())
        .flat_map(|providers| providers.keys())
        .any(|name| name != MODEL_LIST_END)
}

/// `provider/model#variant`, or an object with the same three values.
fn configured_model(value: &Value) -> Option<(String, Option<String>)> {
    if let Some(text) = value.as_str() {
        return Some(match text.split_once('#') {
            Some((model, variant)) => (model.to_string(), Some(variant.to_string())),
            None => (text.to_string(), None),
        });
    }
    Some((
        format!(
            "{}/{}",
            value.get("providerID")?.as_str()?,
            value.get("model")?.as_str()?
        ),
        value
            .get("variant")
            .and_then(Value::as_str)
            .map(str::to_string),
    ))
}

/// OpenCode lists its settings files from the most general to the most specific.
fn merged_config(entries: &Value) -> OpenCodeConfig {
    let mut merged = OpenCodeConfig {
        model: None,
        default_agent: None,
        agent: BTreeMap::new(),
        mode: BTreeMap::new(),
    };
    for info in entries
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.get("info"))
    {
        if let Some((model, _)) = info.get("model").and_then(configured_model) {
            merged.model = Some(model);
        }
        if let Some(agent) = info.get("default_agent").and_then(Value::as_str) {
            merged.default_agent = Some(agent.to_string());
        }
        for (name, agent) in info
            .get("agents")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            if let Some((model, variant)) = agent.get("model").and_then(configured_model) {
                merged.agent.insert(
                    name.clone(),
                    OpenCodeConfigAgent {
                        model: Some(model),
                        variant,
                    },
                );
            }
        }
    }
    merged
}

fn agent_info(agent: Agent) -> OpenCodeAgentInfo {
    let (model, variant) = match agent.model {
        Some(model) => (
            Some(OpenCodeSelectedModel {
                provider_id: model.provider_id,
                model_id: model.id,
            }),
            model.variant,
        ),
        None => (None, None),
    };
    OpenCodeAgentInfo {
        name: agent.id,
        mode: agent.mode,
        hidden: Some(agent.hidden),
        model,
        variant,
    }
}

fn skill_listing_entry(skill: &Value) -> Value {
    let path = skill["path"].as_str().unwrap_or_default();
    let mut entry = json!({
        "name": skill["name"],
        "description": skill["description"],
        "location": if path.starts_with("skill://") {
            crate::provider::skill_inventory::OPENCODE_BUILT_IN_LOCATION
        } else {
            path
        },
    });
    // Empty: OpenCode loads this skill's text only when it is used.
    if skill["content"]
        .as_str()
        .is_some_and(|text| !text.is_empty())
    {
        entry["content"] = skill["content"].clone();
    }
    entry
}

/// The kernel's rules under the names of version 2, where one name covers every
/// way to change a file and a repeated tool call is no longer asked about.
pub(super) fn permission_rules(rules: &Value) -> Value {
    let mut translated: Vec<Value> = Vec::new();
    for rule in rules.as_array().into_iter().flatten() {
        let action = match rule["permission"].as_str().unwrap_or("*") {
            "bash" => "shell",
            "task" => "subagent",
            "write" | "multiedit" | "apply_patch" => "edit",
            "doom_loop" => continue,
            other => other,
        };
        let next = json!({"action": action, "resource": rule["pattern"], "effect": rule["action"]});
        if !translated.contains(&next) {
            translated.push(next);
        }
    }
    Value::Array(translated)
}

#[cfg(test)]
#[path = "v2_tests.rs"]
mod tests;
