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
pub struct ProviderCommandCatalog {
    pub provider: String,
    /// What people call the provider. Clients name providers from this and keep no list of their own.
    pub display_name: String,
    /// Other ids a launch or a model id may carry for this provider.
    pub launch_variants: Vec<String>,
    pub source: ProviderCommandCatalogSource,
    pub discovery: ProviderCommandCatalogDiscovery,
    #[serde(default)]
    pub commands: Vec<ProviderCommandDescriptor>,
}

pub fn default_provider_command_catalogs() -> BTreeMap<String, ProviderCommandCatalog> {
    super::PROVIDERS
        .iter()
        .map(|descriptor| {
            (
                descriptor.id.to_string(),
                ProviderCommandCatalog {
                    provider: descriptor.id.to_string(),
                    display_name: descriptor.display_name.to_string(),
                    launch_variants: descriptor
                        .launch_variants
                        .iter()
                        .map(|variant| variant.to_string())
                        .collect(),
                    source: ProviderCommandCatalogSource::Shipped,
                    discovery: ProviderCommandCatalogDiscovery::None,
                    commands: Vec::new(),
                },
            )
        })
        .collect()
}
