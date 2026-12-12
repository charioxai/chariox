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
    pub source: ProviderCommandCatalogSource,
    pub discovery: ProviderCommandCatalogDiscovery,
    #[serde(default)]
    pub commands: Vec<ProviderCommandDescriptor>,
}

pub fn default_provider_command_catalogs() -> BTreeMap<String, ProviderCommandCatalog> {
    provider_command_catalogs_from(&super::PROVIDERS)
}

pub(crate) fn provider_command_catalogs_from(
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
                    source: ProviderCommandCatalogSource::Shipped,
                    discovery: ProviderCommandCatalogDiscovery::None,
                    commands: Vec::new(),
                },
            )
        })
        .collect()
}
