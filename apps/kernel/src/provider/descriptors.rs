//! The one table of providers. Everything that needs to know which providers exist,
//! what to call them, or which behaviour they have reads this table instead of
//! writing the names again. A new provider is its adapter plus one entry here.

/// What a provider can do, where the kernel's behaviour differs by provider.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ProviderCapabilities {
    /// The provider's own tool has a login command the kernel can run for the owner.
    pub(crate) native_login_command: bool,
    /// A turn that publishes a workflow is not over until the provider reports it.
    pub(crate) waits_for_workflow_publication_completion: bool,
    /// A running provider learns of a changed MCP catalog from the standard
    /// `tools/list_changed` notification, so the kernel makes no provider call.
    pub(crate) refreshes_mcp_catalog_by_notification: bool,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ProviderDescriptor {
    /// The adapter key and the account provider.
    pub(crate) id: &'static str,
    /// What people call it, in text the kernel shows or sends.
    pub(crate) display_name: &'static str,
    /// Other ids a launch or a model id may carry for this same provider.
    pub(crate) launch_variants: &'static [&'static str],
    pub(crate) capabilities: ProviderCapabilities,
}

/// In the order a new agent prefers an account when the owner chose none.
pub(crate) const PROVIDERS: [ProviderDescriptor; 4] = [
    ProviderDescriptor {
        id: "claude",
        display_name: "Claude",
        launch_variants: &["claude-headless", "claude-p"],
        capabilities: ProviderCapabilities {
            native_login_command: true,
            waits_for_workflow_publication_completion: true,
            refreshes_mcp_catalog_by_notification: true,
        },
    },
    ProviderDescriptor {
        id: "codex",
        display_name: "Codex",
        launch_variants: &[],
        capabilities: ProviderCapabilities {
            native_login_command: false,
            waits_for_workflow_publication_completion: true,
            refreshes_mcp_catalog_by_notification: false,
        },
    },
    ProviderDescriptor {
        id: "opencode",
        display_name: "OpenCode",
        launch_variants: &[],
        capabilities: ProviderCapabilities {
            native_login_command: true,
            waits_for_workflow_publication_completion: false,
            refreshes_mcp_catalog_by_notification: true,
        },
    },
    ProviderDescriptor {
        id: "antigravity",
        display_name: "Antigravity",
        launch_variants: &[],
        capabilities: ProviderCapabilities {
            native_login_command: true,
            waits_for_workflow_publication_completion: true,
            refreshes_mcp_catalog_by_notification: true,
        },
    },
];

/// The provider ids of `PROVIDERS`, for places that need a `'static` slice.
pub(crate) const PROVIDER_IDS: [&str; PROVIDERS.len()] = {
    let mut ids = [""; PROVIDERS.len()];
    let mut index = 0;
    while index < PROVIDERS.len() {
        ids[index] = PROVIDERS[index].id;
        index += 1;
    }
    ids
};

/// The provider with exactly this id (its adapter key or account provider).
pub(crate) fn provider_descriptor(id: &str) -> Option<&'static ProviderDescriptor> {
    PROVIDERS.iter().find(|descriptor| descriptor.id == id)
}

/// The provider an id belongs to, naming it directly or through a launch variant.
pub(crate) fn provider_descriptor_for_launch_id(id: &str) -> Option<&'static ProviderDescriptor> {
    let id = id.trim().to_ascii_lowercase();
    PROVIDERS
        .iter()
        .find(|descriptor| descriptor.id == id || descriptor.launch_variants.contains(&id.as_str()))
}

/// The position of a provider in the default account order; unknown ids come last.
pub(crate) fn provider_default_rank(id: &str) -> usize {
    PROVIDERS
        .iter()
        .position(|descriptor| descriptor.id == id)
        .unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_variants_do_not_collide_with_ids() {
        let mut seen = std::collections::BTreeSet::new();
        for descriptor in &PROVIDERS {
            assert!(seen.insert(descriptor.id), "{}", descriptor.id);
            for variant in descriptor.launch_variants {
                assert!(seen.insert(variant), "{variant}");
            }
        }
    }

    #[test]
    fn a_launch_variant_belongs_to_its_provider() {
        assert_eq!(
            provider_descriptor_for_launch_id(" Claude-P ").map(|d| d.id),
            Some("claude")
        );
        assert!(provider_descriptor_for_launch_id("dev-stub").is_none());
        assert!(provider_descriptor("claude-p").is_none());
    }

    #[test]
    fn every_provider_in_the_table_has_an_adapter_and_is_advertised() {
        let registry = crate::provider::ProviderRegistry::new();
        let advertised = registry.advertised_provider_ids();
        for descriptor in &PROVIDERS {
            assert!(
                registry.resolve(descriptor.id).is_some(),
                "{}",
                descriptor.id
            );
            assert!(advertised.iter().any(|id| id == descriptor.id));
            for variant in descriptor.launch_variants {
                assert!(advertised.iter().any(|id| id == variant), "{variant}");
            }
        }
    }
}
