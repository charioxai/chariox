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
pub(crate) struct ProviderBackend {
    pub(crate) id: &'static str,
    pub(crate) label: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ProviderDescriptor {
    /// The adapter key and the account provider.
    pub(crate) id: &'static str,
    /// What people call it, in text the kernel shows or sends.
    pub(crate) display_name: &'static str,
    /// What a person can pick when starting an agent of this provider, the default first.
    /// A backend whose id differs from the provider id is another way to launch it
    /// (Claude: `claude-p`, `claude-headless`).
    pub(crate) backends: &'static [ProviderBackend],
    /// Whether the provider's own catalog lists other vendors' models (OpenCode does):
    /// every catalog id that no provider claims belongs to it.
    pub(crate) hosts_third_party_models: bool,
    pub(crate) capabilities: ProviderCapabilities,
}

/// In the order a new agent prefers an account when the owner chose none.
pub(crate) const PROVIDERS: [ProviderDescriptor; 4] = [
    ProviderDescriptor {
        id: "claude",
        display_name: "Claude",
        backends: &[
            ProviderBackend {
                id: "claude-p",
                label: "Claude -p",
            },
            ProviderBackend {
                id: "claude-headless",
                label: "Claude headless",
            },
        ],
        hosts_third_party_models: false,
        capabilities: ProviderCapabilities {
            native_login_command: true,
            waits_for_workflow_publication_completion: true,
            refreshes_mcp_catalog_by_notification: true,
        },
    },
    ProviderDescriptor {
        id: "codex",
        display_name: "Codex",
        backends: &[ProviderBackend {
            id: "codex",
            label: "Codex",
        }],
        hosts_third_party_models: false,
        capabilities: ProviderCapabilities {
            native_login_command: false,
            waits_for_workflow_publication_completion: true,
            refreshes_mcp_catalog_by_notification: false,
        },
    },
    ProviderDescriptor {
        id: "opencode",
        display_name: "OpenCode",
        backends: &[ProviderBackend {
            id: "opencode",
            label: "OpenCode",
        }],
        hosts_third_party_models: true,
        capabilities: ProviderCapabilities {
            native_login_command: true,
            waits_for_workflow_publication_completion: false,
            refreshes_mcp_catalog_by_notification: true,
        },
    },
    ProviderDescriptor {
        id: "antigravity",
        display_name: "Antigravity",
        backends: &[ProviderBackend {
            id: "antigravity",
            label: "Antigravity",
        }],
        hosts_third_party_models: false,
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
    provider_descriptor_in(&PROVIDERS, id)
}

pub(crate) fn provider_descriptor_in<'a>(
    providers: &'a [ProviderDescriptor],
    id: &str,
) -> Option<&'a ProviderDescriptor> {
    providers.iter().find(|descriptor| descriptor.id == id)
}

/// The provider an id belongs to, naming it directly or through a launch variant.
pub(crate) fn provider_descriptor_for_launch_id(id: &str) -> Option<&'static ProviderDescriptor> {
    provider_descriptor_for_launch_id_in(&PROVIDERS, id)
}

pub(crate) fn provider_descriptor_for_launch_id_in<'a>(
    providers: &'a [ProviderDescriptor],
    id: &str,
) -> Option<&'a ProviderDescriptor> {
    let id = id.trim().to_ascii_lowercase();
    providers.iter().find(|descriptor| {
        descriptor.id == id || descriptor.backends.iter().any(|backend| backend.id == id)
    })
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
            for backend in descriptor
                .backends
                .iter()
                .filter(|backend| backend.id != descriptor.id)
            {
                assert!(seen.insert(backend.id), "{}", backend.id);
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
            for backend in descriptor.backends {
                assert!(
                    advertised.iter().any(|id| id == backend.id),
                    "{}",
                    backend.id
                );
            }
        }
    }

    fn sample_copy_binding(
        provider: &str,
    ) -> crate::provider_account_copy::ProviderAccountCopyBinding {
        crate::provider_account_copy::ProviderAccountCopyBinding {
            operation_id: "copy-op-1".to_string(),
            provider: provider.to_string(),
            source_profile_id: "profile-1".to_string(),
            source_kernel_id: "kernel-source".to_string(),
            source_key_thumbprint: "a".repeat(64),
            target_kernel_id: "kernel-target".to_string(),
            target_key_thumbprint: "b".repeat(64),
            replace: false,
        }
    }

    #[test]
    fn fifth_provider_added_to_table_reaches_all_kernel_consumers() {
        const FIFTH: ProviderDescriptor = ProviderDescriptor {
            id: "dev-fifth",
            display_name: "Dev Fifth",
            backends: &[
                ProviderBackend {
                    id: "dev-fifth",
                    label: "Dev Fifth",
                },
                ProviderBackend {
                    id: "dev-fifth-cli",
                    label: "Dev Fifth CLI",
                },
            ],
            hosts_third_party_models: false,
            capabilities: ProviderCapabilities {
                native_login_command: true,
                waits_for_workflow_publication_completion: true,
                refreshes_mcp_catalog_by_notification: true,
            },
        };

        let registry = crate::provider::ProviderRegistry::new();
        let binding = sample_copy_binding(FIFTH.id);

        assert!(!crate::provider::provider_command_catalogs_from(&PROVIDERS).contains_key(FIFTH.id));
        assert!(!registry
            .advertised_provider_ids_from(&PROVIDERS)
            .iter()
            .any(|id| id == FIFTH.id || id == "dev-fifth-cli"));
        assert_eq!(
            crate::provider::canonical_provider_family_in(&PROVIDERS, FIFTH.id),
            None
        );
        assert_eq!(
            crate::provider::canonical_provider_family_in(&PROVIDERS, "dev-fifth-cli"),
            None
        );
        assert!(binding.validate_with_providers(&PROVIDERS).is_err());
        assert!(crate::account_profile::normalize_provider_in(&PROVIDERS, FIFTH.id).is_err());
        assert!(
            crate::account_profile::normalize_provider_in(&PROVIDERS, "dev-fifth-cli").is_err()
        );

        let with_fifth: Vec<ProviderDescriptor> = PROVIDERS
            .iter()
            .copied()
            .chain(std::iter::once(FIFTH))
            .collect();

        let catalogs = crate::provider::provider_command_catalogs_from(&with_fifth);
        let entry = catalogs
            .get(FIFTH.id)
            .expect("fifth provider should appear in default command catalogs");
        assert_eq!(entry.provider, FIFTH.id);
        assert_eq!(entry.display_name, FIFTH.display_name);
        assert_eq!(entry.backends.len(), 2);
        assert_eq!(entry.backends[0].id, "dev-fifth");
        assert_eq!(entry.backends[1].id, "dev-fifth-cli");

        let advertised = registry.advertised_provider_ids_from(&with_fifth);
        assert!(advertised.iter().any(|id| id == "dev-fifth"));
        assert!(advertised.iter().any(|id| id == "dev-fifth-cli"));

        assert_eq!(
            crate::provider::canonical_provider_family_in(&with_fifth, "dev-fifth"),
            Some("dev-fifth")
        );
        assert_eq!(
            crate::provider::canonical_provider_family_in(&with_fifth, " Dev-Fifth-CLI "),
            Some("dev-fifth")
        );

        assert!(binding.validate_with_providers(&with_fifth).is_ok());
        assert_eq!(
            crate::account_profile::normalize_provider_in(&with_fifth, "dev-fifth").ok(),
            Some("dev-fifth")
        );
        assert_eq!(
            crate::account_profile::normalize_provider_in(&with_fifth, "dev-fifth-cli").ok(),
            Some("dev-fifth")
        );
    }

    #[test]
    fn every_provider_in_table_reaches_every_real_consumer() {
        let catalogs = crate::provider::default_provider_command_catalogs();
        let advertised = crate::provider::ProviderRegistry::new().advertised_provider_ids();
        for descriptor in &PROVIDERS {
            let entry = catalogs
                .get(descriptor.id)
                .unwrap_or_else(|| panic!("missing catalog for {}", descriptor.id));
            assert_eq!(entry.display_name, descriptor.display_name);
            assert!(
                advertised.iter().any(|id| id == descriptor.id),
                "{}",
                descriptor.id
            );
            assert_eq!(
                crate::provider::canonical_provider_family(descriptor.id),
                Some(descriptor.id)
            );
            assert!(
                sample_copy_binding(descriptor.id).validate().is_ok(),
                "{}",
                descriptor.id
            );
            assert_eq!(
                crate::account_profile::normalize_provider(descriptor.id).ok(),
                Some(descriptor.id)
            );
            for backend in descriptor.backends {
                assert!(
                    advertised.iter().any(|id| id == backend.id),
                    "{}",
                    backend.id
                );
                assert_eq!(
                    crate::provider::canonical_provider_family(backend.id),
                    Some(descriptor.id)
                );
                assert_eq!(
                    crate::account_profile::normalize_provider(backend.id).ok(),
                    Some(descriptor.id)
                );
            }
        }
    }
}
