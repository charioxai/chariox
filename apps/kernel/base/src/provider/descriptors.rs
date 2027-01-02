//! The one table of providers. Everything that needs to know which providers exist,
//! what to call them, or which behaviour they have reads this table instead of
//! writing the names again. A new provider is its adapter plus one entry here.

/// What a provider can do, where the kernel's behaviour differs by provider.
#[derive(Debug, Clone, Copy)]
pub struct ProviderCapabilities {
    /// The provider's own tool has a login command the kernel can run for the owner.
    pub native_login_command: bool,
    /// A turn that publishes a workflow is not over until the provider reports it.
    pub waits_for_workflow_publication_completion: bool,
    /// A running provider learns of a changed MCP catalog from the standard
    /// `tools/list_changed` notification, so the kernel makes no provider call.
    pub refreshes_mcp_catalog_by_notification: bool,
    /// The provider's utility assessment path does not persist private evidence in a durable session.
    pub nonpersistent_private_assessment: bool,
    /// Model resolution waits for a fresh native catalog instead of using a stale bundled list.
    pub requires_fresh_model_catalog: bool,
    /// Native-only skill selections are confirmed by prompt submission or its prompt hook receipt.
    pub confirms_native_skill_selection_on_prompt: bool,
    /// Prompt submission confirms pipe delivery only; a hook receipt settles prompt skill loads.
    pub settles_prompt_skill_receipts_by_hook: bool,
    /// Native skill loads are reported as completed native skill tool calls rather than prompt submission.
    pub confirms_native_skill_by_tool_call: bool,
    /// Reloading MCP servers during continuation reuses the running provider process.
    pub reuses_run_for_mcp_continuation_reload: bool,
    /// Context handoff briefs can run as a blocking metadata-only utility prompt on this provider.
    pub blocking_handoff_brief_utility: bool,
    /// The provider's server runs in a kernel PTY that a hot reload hands over to the next
    /// program, so its running turn continues.
    pub hands_over_pty_on_hot_reload: bool,
    /// A waiting blocking tool call's MCP TCP socket can be handed over across hot reload.
    pub hands_over_waiting_tool_call_on_hot_reload: bool,
    /// Native skill inventory is scanned directly from the filesystem without a provider RPC.
    pub reads_skill_inventory_from_filesystem: bool,
    /// Disconnecting a shared login removes only the local credential file without revoking other holders.
    pub discards_shared_login_locally: bool,
    /// Label for the terminal sign-in response prompt.
    pub login_response_label: &'static str,
    /// Placeholder text for the terminal sign-in response prompt.
    pub login_response_placeholder: &'static str,
    /// Preference rank when importing duplicate MCP/skill capabilities across providers (lower wins).
    pub capability_import_rank: u8,
    /// How the kernel reads the usage of this provider's accounts.
    pub account_usage_read: AccountUsageRead,
    /// A fresh account copy is verified by observing the provider's auth status, which also
    /// records the services the login holds.
    pub verifies_account_copy_by_auth_status: bool,
    /// How a lease on another kernel gets this provider's account login.
    pub lease_account_handoff: LeaseAccountHandoff,
}

/// How the kernel reads a provider's account usage through its official tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountUsageRead {
    /// The provider has no account usage source.
    Unavailable,
    /// A read costs no model turn, so every account is kept current.
    Free,
    /// Every read costs a model turn, so only accounts with prompt work are read.
    CostsATurn,
}

/// Row 577 / Row 713: how a lease on another kernel gets a provider's account login.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseAccountHandoff {
    /// The home sends the account inside `EnsureRemoteProviderAccount`.
    Materialized,
    /// Only as the home's tracked account copy (`CopyProviderAccountToKernel`), on every kernel.
    TrackedCopy,
    /// As the tracked account copy on worker kernels; a managed slice keeps its materialized
    /// replica.
    TrackedCopyOutsideManagedSlices,
}

impl LeaseAccountHandoff {
    fn uses_tracked_copy(self, managed_slice: bool) -> bool {
        match self {
            Self::Materialized => false,
            Self::TrackedCopy => true,
            Self::TrackedCopyOutsideManagedSlices => !managed_slice,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderLoginMethod {
    pub value: &'static str,
    pub label: &'static str,
    /// When set, the sign-in method accepts an owner Vault entry bound to this origin.
    pub vault_origin: Option<&'static str>,
    /// Offered only when the machine explicitly names a preferred login method; omitted from the
    /// default picker when no preference is reported.
    pub only_when_preferred: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct ProviderBackend {
    pub id: &'static str,
    pub label: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct ProviderDescriptor {
    /// The adapter key and the account provider.
    pub id: &'static str,
    /// What people call it, in text the kernel shows or sends.
    pub display_name: &'static str,
    /// Short lowercase prefix for numbered fallback account names (`claude1`, `chatgpt1`, `antigravity1`, `opencode1`).
    pub short_account_prefix: &'static str,
    /// What a person can pick when starting an agent of this provider, the default first.
    pub backends: &'static [ProviderBackend],
    /// Older backend ids still accepted for stored Rooms, agents, workflows, and settings
    /// (e.g. `claude-headless`), never advertised in provider pickers.
    pub retired_backends: &'static [&'static str],
    /// Whether the provider's own catalog lists other vendors' models (OpenCode does):
    /// every catalog id that no provider claims belongs to it.
    pub hosts_third_party_models: bool,
    /// Enrollment methods this provider's adapter can run, in default order.
    pub login_methods: &'static [ProviderLoginMethod],
    /// Whether this provider reports plan/quota usage meters (`false` shows "Login saved" once
    /// authenticated instead of waiting for usage meter readings).
    pub reports_usage_meters: bool,
    /// Non-retrying lookup of this provider's installed CLI binary on disk.
    pub peek_executable: fn() -> Option<std::path::PathBuf>,
    /// Environment variable keys that select this provider's account root directories.
    pub account_root_env_keys: &'static [&'static str],
    /// Invalidates cached per-account endpoints/catalogs for `(owner_user_id, account_profile)`.
    pub invalidate_account_cache: fn(&str, &str),
    /// Reports whether a parsed auth JSON file contains a renewable OAuth login for this provider.
    pub is_renewable_login: fn(&serde_json::Value) -> bool,
    pub capabilities: ProviderCapabilities,
}

fn nonempty_json_str(value: Option<&serde_json::Value>) -> bool {
    value
        .and_then(serde_json::Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
}

fn claude_renewable_login(value: &serde_json::Value) -> bool {
    nonempty_json_str(value.pointer("/claudeAiOauth/refreshToken"))
}

fn codex_renewable_login(value: &serde_json::Value) -> bool {
    value.get("auth_mode").and_then(serde_json::Value::as_str) != Some("apikey")
        && !nonempty_json_str(value.get("OPENAI_API_KEY"))
        && nonempty_json_str(value.pointer("/tokens/refresh_token"))
}

fn opencode_renewable_login(value: &serde_json::Value) -> bool {
    value.as_array().is_some_and(|sign_ins| {
        sign_ins.iter().any(|sign_in| {
            sign_in["integrationID"] == "openai"
                && sign_in["active"] != false
                && sign_in["value"]["type"] == "oauth"
                && nonempty_json_str(sign_in["value"].get("refresh"))
        })
    })
}

fn antigravity_renewable_login(value: &serde_json::Value) -> bool {
    nonempty_json_str(value.get("refresh_token")) || nonempty_json_str(value.get("refreshToken"))
}

/// In the order a new agent prefers an account when the owner chose none.
pub const PROVIDERS: [ProviderDescriptor; 4] = [
    ProviderDescriptor {
        id: "claude",
        display_name: "Claude",
        short_account_prefix: "claude",
        backends: &[ProviderBackend {
            id: "claude-p",
            label: "Claude",
        }],
        retired_backends: &["claude-headless"],
        hosts_third_party_models: false,
        login_methods: &[
            ProviderLoginMethod {
                value: "terminal",
                label: "Claude (this machine)",
                vault_origin: None,
                only_when_preferred: false,
            },
            ProviderLoginMethod {
                value: "setup_token",
                label: "Claude (other machines)",
                vault_origin: None,
                only_when_preferred: true,
            },
        ],
        reports_usage_meters: true,
        peek_executable: super::claude::peek_claude_executable,
        account_root_env_keys: &["CLAUDE_CONFIG_DIR"],
        invalidate_account_cache: super::invalidate_claude_account_catalog,
        is_renewable_login: claude_renewable_login,
        capabilities: ProviderCapabilities {
            native_login_command: true,
            waits_for_workflow_publication_completion: true,
            refreshes_mcp_catalog_by_notification: true,
            nonpersistent_private_assessment: true,
            requires_fresh_model_catalog: false,
            confirms_native_skill_selection_on_prompt: true,
            settles_prompt_skill_receipts_by_hook: true,
            confirms_native_skill_by_tool_call: false,
            reuses_run_for_mcp_continuation_reload: false,
            blocking_handoff_brief_utility: false,
            hands_over_pty_on_hot_reload: false,
            hands_over_waiting_tool_call_on_hot_reload: true,
            reads_skill_inventory_from_filesystem: true,
            discards_shared_login_locally: true,
            login_response_label: "Sign-in code",
            login_response_placeholder: "Paste the whole code",
            capability_import_rank: 2,
            account_usage_read: AccountUsageRead::CostsATurn,
            verifies_account_copy_by_auth_status: false,
            lease_account_handoff: LeaseAccountHandoff::TrackedCopy,
        },
    },
    ProviderDescriptor {
        id: "codex",
        display_name: "Codex",
        short_account_prefix: "chatgpt",
        backends: &[ProviderBackend {
            id: "codex",
            label: "Codex",
        }],
        retired_backends: &[],
        hosts_third_party_models: false,
        login_methods: &[ProviderLoginMethod {
            value: "device_code",
            label: "ChatGPT subscription",
            vault_origin: None,
            only_when_preferred: false,
        }],
        reports_usage_meters: true,
        peek_executable: super::codex::peek_codex_executable,
        account_root_env_keys: &["CODEX_HOME"],
        invalidate_account_cache: super::invalidate_codex_account_endpoint,
        is_renewable_login: codex_renewable_login,
        capabilities: ProviderCapabilities {
            native_login_command: false,
            waits_for_workflow_publication_completion: true,
            refreshes_mcp_catalog_by_notification: false,
            nonpersistent_private_assessment: true,
            requires_fresh_model_catalog: false,
            confirms_native_skill_selection_on_prompt: true,
            settles_prompt_skill_receipts_by_hook: false,
            confirms_native_skill_by_tool_call: false,
            reuses_run_for_mcp_continuation_reload: false,
            blocking_handoff_brief_utility: true,
            hands_over_pty_on_hot_reload: true,
            hands_over_waiting_tool_call_on_hot_reload: true,
            reads_skill_inventory_from_filesystem: false,
            discards_shared_login_locally: true,
            login_response_label: "Send response",
            login_response_placeholder: "Enter your response",
            capability_import_rank: 0,
            account_usage_read: AccountUsageRead::Free,
            verifies_account_copy_by_auth_status: false,
            lease_account_handoff: LeaseAccountHandoff::TrackedCopyOutsideManagedSlices,
        },
    },
    ProviderDescriptor {
        id: "opencode",
        display_name: "OpenCode",
        short_account_prefix: "opencode",
        backends: &[ProviderBackend {
            id: "opencode",
            label: "OpenCode",
        }],
        retired_backends: &[],
        hosts_third_party_models: true,
        login_methods: &[
            ProviderLoginMethod {
                value: "opencode_go_api_key",
                label: "OpenCode Go",
                vault_origin: Some("https://opencode.ai"),
                only_when_preferred: false,
            },
            ProviderLoginMethod {
                value: "opencode_zen_api_key",
                label: "OpenCode Zen",
                vault_origin: Some("https://opencode.ai"),
                only_when_preferred: false,
            },
            ProviderLoginMethod {
                value: "terminal",
                label: "Other OpenCode provider",
                vault_origin: None,
                only_when_preferred: false,
            },
        ],
        reports_usage_meters: false,
        peek_executable: super::opencode::peek_opencode_executable,
        account_root_env_keys: &[
            "OPENCODE_CONFIG_DIR",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_STATE_HOME",
            "XDG_CACHE_HOME",
        ],
        invalidate_account_cache: super::invalidate_opencode_account_endpoint,
        is_renewable_login: opencode_renewable_login,
        capabilities: ProviderCapabilities {
            native_login_command: true,
            waits_for_workflow_publication_completion: false,
            refreshes_mcp_catalog_by_notification: true,
            nonpersistent_private_assessment: false,
            requires_fresh_model_catalog: true,
            confirms_native_skill_selection_on_prompt: false,
            settles_prompt_skill_receipts_by_hook: false,
            confirms_native_skill_by_tool_call: true,
            reuses_run_for_mcp_continuation_reload: true,
            blocking_handoff_brief_utility: false,
            hands_over_pty_on_hot_reload: true,
            hands_over_waiting_tool_call_on_hot_reload: false,
            reads_skill_inventory_from_filesystem: false,
            discards_shared_login_locally: false,
            login_response_label: "Send response",
            login_response_placeholder: "Enter your response",
            capability_import_rank: 1,
            account_usage_read: AccountUsageRead::Free,
            verifies_account_copy_by_auth_status: true,
            lease_account_handoff: LeaseAccountHandoff::Materialized,
        },
    },
    ProviderDescriptor {
        id: "antigravity",
        display_name: "Antigravity",
        short_account_prefix: "antigravity",
        backends: &[ProviderBackend {
            id: "antigravity",
            label: "Antigravity",
        }],
        retired_backends: &[],
        hosts_third_party_models: false,
        login_methods: &[ProviderLoginMethod {
            value: "terminal",
            label: "Google Antigravity sign-in",
            vault_origin: None,
            only_when_preferred: false,
        }],
        reports_usage_meters: false,
        peek_executable: super::antigravity::peek_antigravity_executable,
        account_root_env_keys: &[super::ANTIGRAVITY_GEMINI_DIR_ENV, "GEMINI_HOME"],
        invalidate_account_cache: super::invalidate_antigravity_account_catalog,
        is_renewable_login: antigravity_renewable_login,
        capabilities: ProviderCapabilities {
            native_login_command: true,
            waits_for_workflow_publication_completion: true,
            refreshes_mcp_catalog_by_notification: true,
            nonpersistent_private_assessment: false,
            requires_fresh_model_catalog: false,
            confirms_native_skill_selection_on_prompt: false,
            settles_prompt_skill_receipts_by_hook: false,
            confirms_native_skill_by_tool_call: false,
            reuses_run_for_mcp_continuation_reload: false,
            blocking_handoff_brief_utility: false,
            hands_over_pty_on_hot_reload: false,
            hands_over_waiting_tool_call_on_hot_reload: false,
            reads_skill_inventory_from_filesystem: true,
            discards_shared_login_locally: false,
            login_response_label: "Sign-in code",
            login_response_placeholder: "Paste the code or callback URL",
            capability_import_rank: 3,
            account_usage_read: AccountUsageRead::Free,
            verifies_account_copy_by_auth_status: true,
            lease_account_handoff: LeaseAccountHandoff::Materialized,
        },
    },
];

/// The table's entries by name, for code that holds a typed value of one provider
/// (a hot-reload handover, a resolved executable).
pub const CLAUDE: ProviderDescriptor = PROVIDERS[0];
pub const CODEX: ProviderDescriptor = PROVIDERS[1];
pub const OPENCODE: ProviderDescriptor = PROVIDERS[2];
pub const ANTIGRAVITY: ProviderDescriptor = PROVIDERS[3];

/// The provider ids of `PROVIDERS`, for places that need a `'static` slice.
pub const PROVIDER_IDS: [&str; PROVIDERS.len()] = {
    let mut ids = [""; PROVIDERS.len()];
    let mut index = 0;
    while index < PROVIDERS.len() {
        ids[index] = PROVIDERS[index].id;
        index += 1;
    }
    ids
};

/// Row 577 / Row 713: whether a lease of `provider` gets its login only as the home's tracked
/// account copy, never inside `EnsureRemoteProviderAccount`, on a managed slice or a worker kernel.
pub fn lease_account_uses_tracked_copy(provider: &str, managed_slice: bool) -> bool {
    provider_descriptor_for_launch_id(provider).is_some_and(|descriptor| {
        descriptor
            .capabilities
            .lease_account_handoff
            .uses_tracked_copy(managed_slice)
    })
}

/// Resolves the official executable of a registered provider harness by id.
pub fn resolve_provider_executable(
    id: &str,
) -> Option<Result<std::path::PathBuf, crate::error::DaemonError>> {
    let descriptor = provider_descriptor(id)?;
    if descriptor.id == CLAUDE.id {
        Some(super::resolve_claude_executable())
    } else if descriptor.id == CODEX.id {
        Some(super::resolve_codex_executable())
    } else if descriptor.id == OPENCODE.id {
        Some(super::resolve_opencode_executable())
    } else if descriptor.id == ANTIGRAVITY.id {
        Some(super::resolve_antigravity_executable())
    } else {
        None
    }
}

/// The provider with exactly this id (its adapter key or account provider).
pub fn provider_descriptor(id: &str) -> Option<&'static ProviderDescriptor> {
    provider_descriptor_in(&PROVIDERS, id)
}

pub fn provider_descriptor_in<'a>(
    providers: &'a [ProviderDescriptor],
    id: &str,
) -> Option<&'a ProviderDescriptor> {
    providers.iter().find(|descriptor| descriptor.id == id)
}

/// The provider an id belongs to, naming it directly or through a launch variant.
pub fn provider_descriptor_for_launch_id(id: &str) -> Option<&'static ProviderDescriptor> {
    provider_descriptor_for_launch_id_in(&PROVIDERS, id)
}

pub fn provider_descriptor_for_launch_id_in<'a>(
    providers: &'a [ProviderDescriptor],
    id: &str,
) -> Option<&'a ProviderDescriptor> {
    let id = id.trim().to_ascii_lowercase();
    providers.iter().find(|descriptor| {
        descriptor.id == id
            || descriptor.backends.iter().any(|backend| backend.id == id)
            || descriptor.retired_backends.contains(&id.as_str())
    })
}

/// The position of a provider in the default account order; unknown ids come last.
pub fn provider_default_rank(id: &str) -> usize {
    PROVIDERS
        .iter()
        .position(|descriptor| descriptor.id == id)
        .unwrap_or(usize::MAX)
}

/// Validates a serialized provider harness id against `PROVIDERS`.
pub fn deserialize_provider_harness<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let id = <String as serde::Deserialize>::deserialize(deserializer)?;
    if provider_descriptor(&id).is_some() {
        Ok(id)
    } else {
        Err(serde::de::Error::custom(format!(
            "unknown provider harness `{id}`"
        )))
    }
}

/// Validates an optional serialized provider harness id against `PROVIDERS`.
pub fn deserialize_optional_provider_harness<'de, D>(
    deserializer: D,
) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    match <Option<String> as serde::Deserialize>::deserialize(deserializer)? {
        Some(id) if provider_descriptor(&id).is_some() => Ok(Some(id)),
        Some(id) => Err(serde::de::Error::custom(format!(
            "unknown provider harness `{id}`"
        ))),
        None => Ok(None),
    }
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
    fn named_entries_are_the_providers_they_name() {
        assert_eq!(
            [CLAUDE.id, CODEX.id, OPENCODE.id, ANTIGRAVITY.id],
            ["claude", "codex", "opencode", "antigravity"]
        );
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
            short_account_prefix: "fifth",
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
            retired_backends: &[],
            hosts_third_party_models: false,
            login_methods: &[
                ProviderLoginMethod {
                    value: "fifth_api_key",
                    label: "Fifth API key",
                    vault_origin: Some("https://fifth.example"),
                    only_when_preferred: false,
                },
                ProviderLoginMethod {
                    value: "fifth_token",
                    label: "Fifth token",
                    vault_origin: None,
                    only_when_preferred: true,
                },
            ],
            reports_usage_meters: false,
            peek_executable: || None,
            account_root_env_keys: &[],
            invalidate_account_cache: |_, _| {},
            is_renewable_login: |_| false,
            capabilities: ProviderCapabilities {
                native_login_command: true,
                waits_for_workflow_publication_completion: true,
                refreshes_mcp_catalog_by_notification: true,
                nonpersistent_private_assessment: false,
                requires_fresh_model_catalog: false,
                confirms_native_skill_selection_on_prompt: false,
                settles_prompt_skill_receipts_by_hook: false,
                confirms_native_skill_by_tool_call: false,
                reuses_run_for_mcp_continuation_reload: false,
                blocking_handoff_brief_utility: false,
                hands_over_pty_on_hot_reload: false,
                hands_over_waiting_tool_call_on_hot_reload: false,
                reads_skill_inventory_from_filesystem: false,
                discards_shared_login_locally: false,
                login_response_label: "Send response",
                login_response_placeholder: "Enter your response",
                capability_import_rank: 4,
                account_usage_read: AccountUsageRead::Unavailable,
                verifies_account_copy_by_auth_status: false,
                lease_account_handoff: LeaseAccountHandoff::Materialized,
            },
        };

        let registry = crate::provider::ProviderRegistry::new();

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
        assert_eq!(entry.login_methods.len(), 2);
        assert_eq!(entry.login_methods[0].value, "fifth_api_key");
        assert_eq!(
            entry.login_methods[0].vault_origin.as_deref(),
            Some("https://fifth.example")
        );
        assert!(!entry.login_methods[0].only_when_preferred);
        assert_eq!(entry.login_methods[1].value, "fifth_token");
        assert!(entry.login_methods[1].only_when_preferred);
        assert!(!entry.reports_usage_meters);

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

    #[test]
    fn provider_harness_deserialization_validates_against_table() {
        #[derive(serde::Deserialize)]
        struct Required {
            #[serde(deserialize_with = "deserialize_provider_harness")]
            harness: String,
        }
        #[derive(serde::Deserialize)]
        struct Optional {
            #[serde(default, deserialize_with = "deserialize_optional_provider_harness")]
            harness: Option<String>,
        }
        for id in PROVIDER_IDS {
            let req: Required =
                serde_json::from_value(serde_json::json!({ "harness": id })).unwrap();
            assert_eq!(req.harness, id);
            let opt: Optional =
                serde_json::from_value(serde_json::json!({ "harness": id })).unwrap();
            assert_eq!(opt.harness.as_deref(), Some(id));
        }
        assert!(
            serde_json::from_value::<Required>(serde_json::json!({ "harness": "vim" })).is_err()
        );
        assert!(
            serde_json::from_value::<Optional>(serde_json::json!({ "harness": "vim" })).is_err()
        );
        let absent: Optional = serde_json::from_value(serde_json::json!({})).unwrap();
        assert_eq!(absent.harness, None);
        let null_value: Optional =
            serde_json::from_value(serde_json::json!({ "harness": null })).unwrap();
        assert_eq!(null_value.harness, None);
    }
}
