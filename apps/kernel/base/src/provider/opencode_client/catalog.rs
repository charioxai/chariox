//! OpenCode provider catalog contracts and fetch operation.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::DaemonError;

use super::OpenCodeClient;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenCodeProviderCatalog {
    pub all: Vec<OpenCodeProviderInfo>,
    pub default: BTreeMap<String, String>,
    pub connected: Vec<String>,
}

impl OpenCodeProviderCatalog {
    pub fn has_connected_models(&self) -> bool {
        self.all
            .iter()
            .any(|provider| !provider.models.is_empty() && self.connected.contains(&provider.id))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenCodeProviderInfo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub remote_machine_aliases: Vec<String>,
    #[serde(default)]
    pub models: BTreeMap<String, OpenCodeProviderModel>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderModelServiceTier {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenCodeProviderModel {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub limit: Option<OpenCodeProviderModelLimit>,
    #[serde(default)]
    pub variants: BTreeMap<String, serde_json::Value>,
    /// Other names the provider's own tool accepts for this model (Claude's `sonnet`, Codex's
    /// picker id), as its catalog lists them. A name the person types resolves to `id`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// Optional speed / service tiers offered by the provider for this model (e.g. Fast, Ultrafast).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub service_tiers: Vec<ProviderModelServiceTier>,
    /// Default service tier id reported by the provider catalog, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_service_tier: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenCodeProviderModelLimit {
    pub context: u64,
    #[serde(default)]
    pub input: Option<u64>,
    #[serde(default)]
    pub output: Option<u64>,
}

impl OpenCodeClient {
    pub fn provider_catalog(&self) -> Result<OpenCodeProviderCatalog, DaemonError> {
        self.v2_provider_catalog(None)
    }
}
