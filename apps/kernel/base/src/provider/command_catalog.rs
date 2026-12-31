use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCommandDescriptor {
    pub id: String,
    pub name: String,
    pub description: String,
    pub value: String,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderCommandCatalogSource {
    Shipped,
    Discovered,
    Merged,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderCommandCatalogDiscovery {
    None,
    ProviderApi,
    CustomFiles,
    Driver,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderBackendEntry {
    pub id: String,
    pub label: String,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn default_reports_usage_meters() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderLoginMethodEntry {
    pub value: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_origin: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub only_when_preferred: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCommandCatalog {
    pub provider: String,
    /// What people call the provider. Clients name providers from this and keep no list of their own.
    pub display_name: String,
    /// What a person can pick when starting an agent of this provider, the default first.
    pub backends: Vec<ProviderBackendEntry>,
    /// The provider's catalog lists other vendors' models, and every catalog id no
    /// provider claims belongs to it.
    pub hosts_third_party_models: bool,
    /// Sign-in methods this provider offers, in default order. Clients render pickers and Vault
    /// bindings from this list instead of keeping a provider table of their own.
    #[serde(default)]
    pub login_methods: Vec<ProviderLoginMethodEntry>,
    /// Whether this provider reports plan/quota usage meters (`false` means a signed-in account
    /// shows "Login saved" instead of waiting for meter readings).
    #[serde(default = "default_reports_usage_meters")]
    pub reports_usage_meters: bool,
    pub source: ProviderCommandCatalogSource,
    pub discovery: ProviderCommandCatalogDiscovery,
    #[serde(default)]
    pub commands: Vec<ProviderCommandDescriptor>,
}

pub fn default_provider_command_catalogs() -> BTreeMap<String, ProviderCommandCatalog> {
    provider_command_catalogs_from(&super::PROVIDERS)
}

pub fn provider_command_catalogs_from(
    providers: &[super::ProviderDescriptor],
) -> BTreeMap<String, ProviderCommandCatalog> {
    providers
        .iter()
        .map(|descriptor| {
            (
                descriptor.id.to_string(),
                ProviderCommandCatalog {
                    provider: descriptor.id.to_string(),
                    display_name: descriptor.display_name.to_string(),
                    backends: descriptor
                        .backends
                        .iter()
                        .map(|backend| ProviderBackendEntry {
                            id: backend.id.to_string(),
                            label: backend.label.to_string(),
                        })
                        .collect(),
                    hosts_third_party_models: descriptor.hosts_third_party_models,
                    login_methods: descriptor
                        .login_methods
                        .iter()
                        .map(|method| ProviderLoginMethodEntry {
                            value: method.value.to_string(),
                            label: method.label.to_string(),
                            vault_origin: method.vault_origin.map(str::to_string),
                            only_when_preferred: method.only_when_preferred,
                        })
                        .collect(),
                    reports_usage_meters: descriptor.reports_usage_meters,
                    source: ProviderCommandCatalogSource::Shipped,
                    discovery: ProviderCommandCatalogDiscovery::None,
                    commands: Vec::new(),
                },
            )
        })
        .collect()
}
