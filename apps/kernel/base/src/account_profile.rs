// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Kernel-owned provider account profiles.
//!
//! Provider CLIs continue to own credential formats. This registry stores only
//! stable Chariox selection metadata and host-local provider root locators.

#[cfg(target_os = "macos")]
use crate::runtime::bounded_process::BoundedCommandExt as _;
#[path = "account_profile_removal.rs"]
mod removal;
pub use removal::{
    CompletedLocalAccountRemoval, LocalAccountRemoval, PendingProviderAccountRemoval,
    PendingRemovalAgentFallback, UndoneLocalAccountRemoval,
    PROVIDER_ACCOUNT_REMOVE_UNDO_DISPLAY_MS, PROVIDER_ACCOUNT_REMOVE_UNDO_GRACE_MS,
    PROVIDER_ACCOUNT_REMOVE_UNDO_KERNEL_MS,
};
#[path = "account_profile_copy.rs"]
pub mod account_copy;
#[path = "account_profile_copy_serial.rs"]
mod copy_serial;
pub use copy_serial::CopyLogoutRole;
#[cfg(any(test, feature = "test-support"))]
pub use copy_serial::{CopyLogoutEvent, CopyLogoutPhase};
#[path = "account_profile_vault_login.rs"]
mod vault_login;
pub use vault_login::{VaultLoginOpen, VaultLoginSeal};
#[path = "account_profile_discovery.rs"]
mod discovery;
#[path = "account_profile_identity.rs"]
mod identity;
#[path = "account_profile_usage.rs"]
mod usage;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};

use base64::Engine as _;
use rand::{distributions::Alphanumeric, Rng};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::DaemonError;

#[path = "account_copy_notice.rs"]
mod copy_notice;

#[path = "account_profile_authority.rs"]
mod authority;
pub use authority::{
    bind_provider_account_authority, copy_provider_account_selection,
    provider_account_authority_for_launch, provider_account_authority_for_run,
    provider_account_authority_owner_for_lease, provider_account_authority_owner_for_profile,
    provider_account_selection_for_run, ResolvedProviderAccount,
};

const REGISTRY_VERSION: u32 = 1;
const MAX_MATERIALIZATION_BYTES: usize = 64 * 1024 * 1024;

pub fn provider_supports_managed_account_profiles(provider: &str) -> bool {
    crate::provider::canonical_provider_family(provider).is_some()
}

/// Relative paths (under `materialization_destination`) that hold a provider's
/// portable native login. Adding a file-login provider is one entry here.
pub fn native_login_relative_paths(provider: &str) -> Option<&'static [&'static str]> {
    match provider {
        "codex" => Some(&["auth.json"]),
        "opencode" => Some(&["data/opencode/credentials.json"]),
        "antigravity" => Some(&[
            "antigravity-acp/antigravity-oauth-token",
            "antigravity-acp/jetski_state.pbtxt",
        ]),
        _ => None,
    }
}
#[cfg(test)]
#[path = "account_profile_authority_tests.rs"]
mod authority_tests;
#[cfg(unix)]
#[path = "account_profile_managed_fs.rs"]
mod managed_fs;
#[cfg(test)]
#[path = "account_profile_materialization_tests.rs"]
mod materialization_tests;
#[path = "account_profile_replica_refresh.rs"]
mod replica_refresh;
pub const MAX_MANAGED_CONTEXT_MATERIALIZATION_BYTES: usize = 16 * 1024 * 1024;
#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static FAIL_REPLICA_ROLLBACK_STAGING_SYNC_ONCE: std::cell::Cell<bool> = const {
        std::cell::Cell::new(false)
    };
    static FAIL_REPLICA_ROLLBACK_CLEANUP_ONCE: std::cell::Cell<bool> = const {
        std::cell::Cell::new(false)
    };
    static FAIL_MANAGED_CONTEXT_ROLLBACK_CLEANUP_ONCE: std::cell::Cell<bool> = const {
        std::cell::Cell::new(false)
    };
    static FAIL_ACCOUNT_PROFILE_REGISTRY_PARENT_SYNC_ONCE: std::cell::Cell<bool> = const {
        std::cell::Cell::new(false)
    };
    /// Runs once on this thread while its next registry read guard is held, so a test can queue
    /// a writer at exactly the point where a second read on the same thread would freeze.
    static WHILE_REGISTRY_READ_HELD: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Makes the next deletion of a managed-context rollback on this thread fail, as when another
/// process still writes into the account's files while the rollback removes them.
#[cfg(any(test, feature = "test-support"))]
pub fn fail_next_managed_context_rollback_cleanup() {
    FAIL_MANAGED_CONTEXT_ROLLBACK_CLEANUP_ONCE.with(|fail| fail.set(true));
}

/// Provider accounts belong to the person operating the home kernel. Local
/// clients identify that person as `local`, while the owner's Cloud clients
/// use the configured Cloud user id. Only that configured id aliases the host
/// owner; collaborators retain independent account namespaces.
pub fn provider_account_authority_owner_user_id(
    config: &crate::config::DaemonConfig,
    runtime_owner_user_id: &str,
) -> String {
    if config.owner_user_id() == Some(runtime_owner_user_id) {
        crate::session::DEFAULT_LOCAL_USER_ID.to_string()
    } else {
        runtime_owner_user_id.to_string()
    }
}

/// The provider a new agent gets when none was chosen (`default` is only a
/// placeholder, not a provider): the owner's signed-in default account
/// (Claude, Codex, then OpenCode). With nothing signed in no provider can run
/// new work, and the placeholder stays. The owner is mapped to the account
/// authority, so an owner's Cloud clients find the home kernel's accounts.
pub fn resolve_placeholder_provider(
    config: &crate::config::DaemonConfig,
    profiles: &ProviderAccountProfileRegistry,
    runtime_owner_user_id: &str,
    provider: &str,
) -> String {
    let provider = provider.trim();
    if !provider.is_empty() && provider != "default" {
        return provider.to_owned();
    }
    let owner = provider_account_authority_owner_user_id(config, runtime_owner_user_id);
    let accounts = profiles.list(&owner, None).unwrap_or_else(|error| {
        crate::logging::warn_with_fields(
            "daemon.account_profile",
            "provider accounts unreadable; the new agent keeps the default placeholder",
            serde_json::json!({ "error": error.to_string() }),
        );
        Vec::new()
    });
    let rank = crate::provider::provider_default_rank;
    accounts
        .iter()
        .filter(|account| {
            account.is_default && account.auth_state == ProviderAccountAuthState::Authenticated
        })
        .min_by_key(|account| rank(&account.provider))
        .map_or_else(|| provider.to_owned(), |account| account.provider.clone())
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderAccountMaterializationFile {
    pub relative_path: String,
    pub contents_base64: String,
}

impl std::fmt::Debug for ProviderAccountMaterializationFile {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProviderAccountMaterializationFile")
            .field("relative_path", &self.relative_path)
            .field("contents_base64", &"[REDACTED]")
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderAccountReplicaMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_account_id: Option<String>,
    pub owner_user_id: String,
    pub provider: String,
    pub profile_id: String,
    pub label: String,
    pub origin: ProviderAccountProfileOrigin,
    pub is_default: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderAccountMaterialization {
    pub profile: ProviderAccountReplicaMetadata,
    pub files: Vec<ProviderAccountMaterializationFile>,
    pub generated_at_ms: u64,
}

impl ProviderAccountMaterialization {
    /// A signed-out OpenCode profile exports no login: no auth store at all, or one that lists no service.
    pub fn is_credentialless_opencode(&self) -> bool {
        let auth_store = native_login_relative_paths("opencode")
            .and_then(|paths| paths.first().copied())
            .expect("opencode native path");
        self.profile.provider == "opencode"
            && self.files.iter().all(|file| {
                file.relative_path == auth_store
                    && base64::engine::general_purpose::STANDARD
                        .decode(&file.contents_base64)
                        .is_ok_and(|contents| crate::provider::opencode_names_no_sign_in(&contents))
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagedContextProviderAccountReceipt {
    pub context_id: String,
    pub package_sha256: String,
    pub materialization_sha256: String,
    pub provider: String,
    pub profile_id: String,
}

impl std::fmt::Debug for ProviderAccountMaterialization {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProviderAccountMaterialization")
            .field("profile", &self.profile)
            .field("file_count", &self.files.len())
            .field("generated_at_ms", &self.generated_at_ms)
            .finish()
    }
}

/// Ambient credential variables must never override the provider-native state
/// selected by an account profile. OpenCode supports many upstreams, so its
/// list intentionally covers the common official provider integrations.
pub fn provider_auth_env_vars(provider: &str) -> &'static [&'static str] {
    match crate::provider::canonical_provider_family(provider) {
        Some("codex") => &["OPENAI_API_KEY", "CODEX_API_KEY"],
        Some("claude") => &[
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_CUSTOM_HEADERS",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
            "CLAUDE_CODE_USE_FOUNDRY",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "CLAUDE_CODE_OAUTH_REFRESH_TOKEN",
            "CLAUDE_CODE_OAUTH_SCOPES",
            "CLAUDE_CONFIG_DIR",
        ],
        Some("opencode") => &[
            "OPENAI_API_KEY",
            "ANTHROPIC_API_KEY",
            "AZURE_OPENAI_API_KEY",
            "OPENROUTER_API_KEY",
            "FIREWORKS_API_KEY",
            "GOOGLE_GENERATIVE_AI_API_KEY",
            "GEMINI_API_KEY",
            "GROQ_API_KEY",
            "MISTRAL_API_KEY",
            "COHERE_API_KEY",
            "DEEPSEEK_API_KEY",
            "XAI_API_KEY",
            "AWS_ACCESS_KEY_ID",
            "AWS_SECRET_ACCESS_KEY",
            "AWS_SESSION_TOKEN",
        ],
        Some("antigravity") => &[
            "GEMINI_API_KEY",
            "GOOGLE_API_KEY",
            "GOOGLE_GENERATIVE_AI_API_KEY",
        ],
        _ => &[],
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderAccountProfileOrigin {
    Default,
    CharioxCreated,
    Linked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderAccountAuthState {
    Unknown,
    NotConfigured,
    Authenticated,
    Expired,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderAccountUsageAvailability {
    Available,
    Partial,
    Unavailable,
    Stale,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderAccountUsageMeterKind {
    RollingLimit,
    CreditBalance,
    SpendLimit,
    TokenUsage,
    LocalCost,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderAccountUsageMeterScope {
    Account,
    Workspace,
    Model,
    UpstreamProvider,
    Plan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderAccountUsageMeterState {
    Healthy,
    Warning,
    Exhausted,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderAccountMaterializationTargetKind {
    Worker,
    Slice,
    /// Row 577: a tracked copy of the account's Vault token at an enrolled kernel, made by the
    /// product account copy. The target kernel owns it from then on.
    Copy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderAccountMaterializationState {
    Materialized,
    Stale,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderAccountMaterializationStatus {
    pub target_kind: ProviderAccountMaterializationTargetKind,
    pub target_ref: String,
    pub state: ProviderAccountMaterializationState,
    pub observed_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderAccountUsageMeter {
    pub meter_id: String,
    pub label: String,
    /// OpenCode child service that owns this meter, for example
    /// `opencode-go`. Absent for provider-wide meters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
    pub kind: ProviderAccountUsageMeterKind,
    pub scope: ProviderAccountUsageMeterScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_duration_minutes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at_ms: Option<u64>,
    pub state: ProviderAccountUsageMeterState,
    pub source: String,
    pub observed_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderAccountUsageSnapshot {
    pub profile_id: String,
    pub provider: String,
    pub availability: ProviderAccountUsageAvailability,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub meters: Vec<ProviderAccountUsageMeter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at_ms: Option<u64>,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub management_url: Option<String>,
}

/// The source of a meter the kernel set from a provider's refusal of a turn.
pub const PROVIDER_REFUSAL_SOURCE: &str = "provider.refusal";
/// A refusal meter's id is this prefix and the model the provider refused.
const PROVIDER_REFUSAL_METER_PREFIX: &str = "provider_refusal/";

/// The model a refusal meter is kept under: the requested id, `default` for none.
fn refusal_model_key(model: Option<&str>) -> &str {
    model
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .unwrap_or("default")
}

/// Subscription usage is provider-observed during runs, so a persisted
/// snapshot that has not been re-observed within this horizon must no longer
/// be presented as fresh provider data. Missing data is never fabricated.
pub const PROVIDER_USAGE_STALE_AFTER_MS: u64 = 24 * 60 * 60 * 1000;
pub const PROVIDER_USAGE_REFRESH_RETRY_AFTER_MS: u64 = 5 * 60 * 1_000;

impl ProviderAccountUsageMeter {
    /// A window nobody has observed for longer than the stale horizon, whose
    /// reset has passed, is one the provider stopped reporting (Claude has no
    /// 5-hour window any more): it is dropped, not shown as a current meter.
    pub fn is_retired(&self, now_ms: u64) -> bool {
        self.resets_at_ms
            .is_some_and(|resets_at_ms| resets_at_ms <= now_ms)
            && now_ms.saturating_sub(self.observed_at_ms) > PROVIDER_USAGE_STALE_AFTER_MS
    }

    /// A window whose reset time has passed no longer describes the account:
    /// the percent it carried belongs to the previous window. The meter stays
    /// listed, with its observation time, as "not measured yet" until a new
    /// reading replaces it. A stale percent is never shown and zero is never assumed.
    pub fn expire_measurement(&mut self, now_ms: u64) {
        if self
            .resets_at_ms
            .is_some_and(|resets_at_ms| resets_at_ms <= now_ms)
            && self.state != ProviderAccountUsageMeterState::Unknown
        {
            self.used_percent = None;
            self.used = None;
            self.remaining = None;
            self.state = ProviderAccountUsageMeterState::Unknown;
        }
    }
}

impl ProviderAccountUsageSnapshot {
    /// Marks how the readings arrived: `event` for provider output during a
    /// turn, `refresh` for the kernel's own periodic or on-demand read.
    pub fn with_reading_source(mut self, source: &str) -> Self {
        self.source = source.to_string();
        for meter in &mut self.meters {
            meter.source = source.to_string();
        }
        self
    }

    pub fn unavailable(profile_id: impl Into<String>, provider: impl Into<String>) -> Self {
        let provider = provider.into();
        Self {
            profile_id: profile_id.into(),
            provider: provider.clone(),
            availability: ProviderAccountUsageAvailability::Unavailable,
            meters: Vec::new(),
            observed_at_ms: None,
            source: "provider_not_observed".to_string(),
            management_url: match provider.as_str() {
                "codex" => Some("https://chatgpt.com/codex/settings/usage".to_string()),
                "claude" => Some("https://claude.ai/settings/usage".to_string()),
                "opencode" => Some("https://opencode.ai/console".to_string()),
                "antigravity" => {
                    Some(crate::provider::ANTIGRAVITY_USAGE_MANAGEMENT_URL.to_string())
                }
                _ => None,
            },
        }
    }

    /// Downgrades observed-but-aging snapshots to `stale`. Client-facing
    /// reads (list/get) and refresh paths whose provider has no pull-based
    /// usage seam both apply it, so aged meters are never presented as fresh.
    /// Snapshots without meters (including `provider_not_observed`) are honest
    /// missing data and stay untouched; error states are never masked.
    pub fn reconciled_freshness(mut self, now_ms: u64) -> Self {
        let had_meters = !self.meters.is_empty();
        self.meters.retain(|meter| !meter.is_retired(now_ms));
        if had_meters
            && self.meters.is_empty()
            && matches!(
                self.availability,
                ProviderAccountUsageAvailability::Available
                    | ProviderAccountUsageAvailability::Partial
            )
        {
            self.availability = ProviderAccountUsageAvailability::Stale;
        }
        for meter in &mut self.meters {
            meter.expire_measurement(now_ms);
        }
        if self.meters.is_empty() {
            return self;
        }
        // Meter merges keep per-meter observation times, so the newest
        // observation across the snapshot and its meters decides freshness;
        // neither timestamp alone is authoritative.
        let newest_observed = self
            .observed_at_ms
            .into_iter()
            .chain(self.meters.iter().map(|meter| meter.observed_at_ms))
            .max();
        let fresh = newest_observed.is_some_and(|observed_at_ms| {
            now_ms.saturating_sub(observed_at_ms) <= PROVIDER_USAGE_STALE_AFTER_MS
        });
        if !fresh
            && matches!(
                self.availability,
                ProviderAccountUsageAvailability::Available
                    | ProviderAccountUsageAvailability::Partial
            )
        {
            self.availability = ProviderAccountUsageAvailability::Stale;
        }
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProviderAccountUsageBlock {
    exhausted_labels: Vec<String>,
    /// When the last blocking meter resets; absent when one names no time.
    resets_at_ms: Option<u64>,
    requires_exhausted_credits: bool,
}

pub fn is_opencode_go_model(model: Option<&str>) -> bool {
    model.is_some_and(|model| model.starts_with("opencode-go/"))
}

/// The same model bucket is used for admission, reset scheduling and recovery.
fn usage_meter_applies_to_model(
    provider: &str,
    model: Option<&str>,
    meter: &ProviderAccountUsageMeter,
) -> bool {
    if meter.source == PROVIDER_REFUSAL_SOURCE {
        return meter
            .meter_id
            .strip_prefix(PROVIDER_REFUSAL_METER_PREFIX)
            .is_some_and(|refused| refused == refusal_model_key(model));
    }
    if provider == "codex" && meter.meter_id.starts_with("rolling/") {
        if let Some(model) = model
            .map(str::trim)
            .map(|model| model.strip_prefix("codex/").unwrap_or(model))
            .filter(|model| !model.is_empty() && *model != "default")
        {
            let selected = if model == "gpt-5.3-codex-spark" {
                "codex_bengalfox"
            } else {
                "codex"
            };
            if let Some((_, bucket)) = meter.meter_id.rsplit_once('/') {
                if matches!(bucket, "codex" | "codex_bengalfox") {
                    return bucket == selected;
                }
            }
        }
    }
    if provider == "antigravity" && meter.meter_id.starts_with("rolling/") {
        if let Some(model) = model
            .map(str::trim)
            .map(|model| model.strip_prefix("antigravity/").unwrap_or(model))
            .filter(|model| !model.is_empty() && *model != "default")
        {
            let lower = model.to_ascii_lowercase();
            let selected = if lower.starts_with("claude") || lower.starts_with("gpt") {
                "3p"
            } else {
                "gemini"
            };
            if let Some((_, bucket)) = meter.meter_id.rsplit_once('/') {
                if matches!(bucket, "gemini" | "3p") {
                    return bucket == selected;
                }
            }
        }
    }
    true
}

fn provider_account_usage_block(
    provider: &str,
    model: Option<&str>,
    usage: &ProviderAccountUsageSnapshot,
    now_ms: u64,
) -> Option<ProviderAccountUsageBlock> {
    let provider = crate::provider::canonical_provider_family(provider).unwrap_or(provider);
    // OpenCode owns service fallback (Go may draw Zen credits); its own refusal is the run error.
    if provider == "opencode" {
        return None;
    }
    let usage = usage.clone().reconciled_freshness(now_ms);
    if !matches!(
        usage.availability,
        ProviderAccountUsageAvailability::Available | ProviderAccountUsageAvailability::Partial
    ) {
        return None;
    }

    let is_currently_exhausted = |meter: &&ProviderAccountUsageMeter| {
        usage_meter_is_fresh(meter, now_ms)
            && meter.state == ProviderAccountUsageMeterState::Exhausted
            && meter
                .resets_at_ms
                .is_none_or(|resets_at_ms| resets_at_ms > now_ms)
    };
    // A refusal is no reading of what the provider holds now: the next turn asks it again.
    let relevant_meters = usage.meters.iter().filter(|meter| {
        meter.source != PROVIDER_REFUSAL_SOURCE
            && usage_meter_applies_to_model(provider, model, meter)
    });
    let exhausted = relevant_meters
        .filter(is_currently_exhausted)
        .collect::<Vec<_>>();
    if exhausted.is_empty() {
        return None;
    }

    if matches!(provider, "codex" | "claude" | "antigravity") {
        let exhausted_usage = exhausted
            .iter()
            .copied()
            .filter(|meter| {
                !matches!(
                    meter.kind,
                    ProviderAccountUsageMeterKind::CreditBalance
                        | ProviderAccountUsageMeterKind::SpendLimit
                )
            })
            .collect::<Vec<_>>();
        let credit_capacity = usage
            .meters
            .iter()
            .filter(|meter| {
                matches!(
                    meter.kind,
                    ProviderAccountUsageMeterKind::CreditBalance
                        | ProviderAccountUsageMeterKind::SpendLimit
                )
            })
            .collect::<Vec<_>>();
        // Credits may pay past an exhausted allowance, so only credits reported exhausted block it.
        // Antigravity reports no credit balance at all, and its own refusal ("Individual quota
        // reached") says the exhausted allowance is the limit, so its allowance alone blocks.
        let credits_may_pay = if credit_capacity.is_empty() {
            provider != "antigravity"
        } else {
            !credit_capacity.iter().all(is_currently_exhausted)
        };
        if exhausted_usage.is_empty() || credits_may_pay {
            return None;
        }
        // The account runs again when its allowance resets; credits name no reset of their own.
        let resets_at_ms = block_resets_at_ms(exhausted_usage.iter().copied());
        return Some(ProviderAccountUsageBlock {
            resets_at_ms,
            exhausted_labels: exhausted_usage
                .into_iter()
                .chain(credit_capacity)
                .map(|meter| meter.label.clone())
                .collect(),
            requires_exhausted_credits: true,
        });
    }

    Some(ProviderAccountUsageBlock {
        resets_at_ms: block_resets_at_ms(exhausted.iter().copied()),
        exhausted_labels: exhausted
            .into_iter()
            .map(|meter| meter.label.clone())
            .collect(),
        requires_exhausted_credits: false,
    })
}

/// The instant the last of `meters` resets, or `None` when one names no time.
fn block_resets_at_ms<'a>(
    meters: impl Iterator<Item = &'a ProviderAccountUsageMeter>,
) -> Option<u64> {
    meters
        .map(|meter| meter.resets_at_ms)
        .try_fold(0, |latest, reset| reset.map(|reset| latest.max(reset)))
}

fn usage_meter_is_fresh(meter: &ProviderAccountUsageMeter, now_ms: u64) -> bool {
    now_ms.saturating_sub(meter.observed_at_ms) <= PROVIDER_USAGE_STALE_AFTER_MS
}

/// How far a window's end may fall before the reset a refusal stated and still be that limit's:
/// the provider's text names the reset to the minute or the hour.
const REFUSAL_RESET_TOLERANCE_MS: u64 = 60 * 60 * 1000;

/// A short healthy window need not mean a longer exhausted allowance has reset.
/// Only readings for the refused model can clear its mark.
fn reading_ends_refusal(
    provider: &str,
    mark: &ProviderAccountUsageMeter,
    reading: &[ProviderAccountUsageMeter],
    now_ms: u64,
) -> bool {
    let model = mark.meter_id.strip_prefix(PROVIDER_REFUSAL_METER_PREFIX);
    let reading = reading
        .iter()
        .filter(|meter| usage_meter_applies_to_model(provider, model, meter))
        .collect::<Vec<_>>();
    let reset = mark.resets_at_ms;
    if reset.is_some_and(|reset| reset <= now_ms)
        || reading.iter().any(|meter| {
            matches!(
                meter.kind,
                ProviderAccountUsageMeterKind::CreditBalance
                    | ProviderAccountUsageMeterKind::SpendLimit
            )
        })
    {
        return true;
    }
    let windows = reading
        .iter()
        .filter(|meter| meter.kind == ProviderAccountUsageMeterKind::RollingLimit)
        .collect::<Vec<_>>();
    let used_up = windows.iter().any(|meter| {
        meter.state == ProviderAccountUsageMeterState::Exhausted
            && meter.resets_at_ms.is_none_or(|at| at > now_ms)
    });
    let back = windows.iter().any(|meter| {
        matches!(
            meter.state,
            ProviderAccountUsageMeterState::Healthy | ProviderAccountUsageMeterState::Warning
        ) && reset.is_none_or(|reset| {
            meter
                .resets_at_ms
                .is_some_and(|at| at.saturating_add(REFUSAL_RESET_TOLERANCE_MS) >= reset)
        })
    });
    !used_up && back
}

/// Read-side projection so list/get responses report honest freshness for
/// run-gated usage without mutating persisted state.
fn project_usage_freshness(mut profile: ProviderAccountProfile) -> ProviderAccountProfile {
    profile.usage = profile
        .usage
        .reconciled_freshness(crate::session::unix_epoch_ms());
    profile
}

/// Version of the credential-kind contract shared with clients. Bump when the
/// serialized `credential_kind`/`credential_kind_not_reported_reason` shapes
/// change meaningfully.
pub const PROVIDER_CREDENTIAL_KIND_CONTRACT_VERSION: u32 = 1;

/// Provider-observed account/billing class for a credential. This is
/// deliberately separate from enrollment method and profile origin: an
/// imported/linked profile may carry any of these classes, so the kind stays
/// explicitly unknown (no value + a not-reported reason) until the
/// provider-native adapter actually reports it. Never secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderCredentialKind {
    /// Subscription-backed access confirmed by the provider-native flow.
    Subscription,
    /// Static provider API key.
    ApiKey,
    /// Prepaid credit balance.
    Prepaid,
    /// More than one of the above on one account.
    Mixed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderAccountServiceCredentialType {
    ApiKey,
    Oauth,
    Unknown,
}

/// One provider service configured inside a parent account profile. OpenCode
/// can hold several independent upstream credentials in one isolated store.
/// This projection contains no credential material.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderAccountService {
    pub service_id: String,
    pub label: String,
    pub auth_state: ProviderAccountAuthState,
    pub credential_type: ProviderAccountServiceCredentialType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing_kind: Option<ProviderCredentialKind>,
}

/// Enrollment methods a provider adapter can run through its own native CLI /
/// app-server flow. Empty for providers without reliable programmatic
/// enrollment; callers must reject selections clearly instead of guessing.
pub fn supported_provider_enrollment_methods(provider: &str) -> Vec<&'static str> {
    crate::provider::provider_descriptor_for_launch_id(provider)
        .map(|descriptor| {
            descriptor
                .login_methods
                .iter()
                .map(|method| method.value)
                .collect()
        })
        .unwrap_or_default()
}

/// The one origin a Vault entry must be bound to for the kernel to type it into
/// this API-key login. Methods that take no API key have none.
pub fn provider_enrollment_vault_origin(
    provider: &str,
    method: Option<&str>,
) -> Option<&'static str> {
    let method = method?;
    crate::provider::provider_descriptor_for_launch_id(provider)?
        .login_methods
        .iter()
        .find(|entry| entry.value == method)
        .and_then(|entry| entry.vault_origin)
}

/// Validates a client-selected enrollment method against what the provider
/// adapter actually supports. `None` keeps the provider's historical default.
pub fn validate_provider_enrollment_method(
    provider: &str,
    method: Option<&str>,
) -> Result<(), DaemonError> {
    let Some(method) = method.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(());
    };
    let supported = supported_provider_enrollment_methods(provider);
    if supported.contains(&method) {
        return Ok(());
    }
    Err(DaemonError::LocalTransport {
        operation: "start provider login",
        message: if supported.is_empty() {
            format!(
                "provider `{provider}` does not expose a reliable enrollment method; \
                 enroll through the provider's own CLI/app"
            )
        } else {
            format!(
                "enrollment method `{method}` is not supported for `{provider}`; \
                 supported methods: {}",
                supported.join(", ")
            )
        },
    })
}

/// Safe account metadata projected to clients. Host-local paths are
/// deliberately absent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderAccountProfile {
    pub owner_user_id: String,
    pub provider: String,
    pub profile_id: String,
    pub label: String,
    pub origin: ProviderAccountProfileOrigin,
    pub is_default: bool,
    pub auth_state: ProviderAccountAuthState,
    /// Actionable native sign-in failure, without provider output or credentials.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_error: Option<String>,
    /// Versioned credential-kind contract (v1). `None` on records written
    /// before the contract existed; readers must treat it as not-reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_kind: Option<ProviderCredentialKind>,
    /// Set only when the adapter cannot reliably report the kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_kind_not_reported_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected_provider_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_validated_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub services: Vec<ProviderAccountService>,
    pub usage: ProviderAccountUsageSnapshot,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub materializations: Vec<ProviderAccountMaterializationStatus>,
    /// Filled by the kernel when it answers a read; never stored.
    #[serde(
        default,
        skip_serializing_if = "ProviderAccountContextTransfer::is_available"
    )]
    pub context_transfer: ProviderAccountContextTransfer,
    /// The enrollment method a client offers first for this account. Filled by the kernel when it
    /// answers a read; never stored. Absent when the client's own order holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_login_method: Option<String>,
}

/// Whether a managed machine's context transfer can carry this login. Provider-native
/// files and Vault credentials both travel; a login whose Vault is not a Chariox Vault
/// cannot be sealed for the new machine and is left out of the default selection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderAccountContextTransfer {
    #[default]
    Available,
    Unavailable,
}

impl ProviderAccountContextTransfer {
    fn is_available(&self) -> bool {
        *self == Self::Available
    }
}

impl ProviderAccountProfile {
    pub fn is_installed_at(
        &self,
        target_kind: ProviderAccountMaterializationTargetKind,
        target_ref: &str,
    ) -> bool {
        self.materializations.iter().any(|status| {
            status.target_kind == target_kind
                && status.target_ref == target_ref
                && matches!(
                    status.state,
                    ProviderAccountMaterializationState::Materialized
                        | ProviderAccountMaterializationState::Stale
                )
        })
    }

    /// A limit failure confirms exhaustion; the latest relevant quota windows name its reset.
    pub fn usage_limit_reset_at_ms(&self, model: Option<&str>, now_ms: u64) -> Option<u64> {
        let mut resets = self
            .usage
            .meters
            .iter()
            .filter(|meter| {
                usage_meter_applies_to_model(&self.provider, model, meter)
                    && usage_meter_is_fresh(meter, now_ms)
                    && meter.kind == ProviderAccountUsageMeterKind::RollingLimit
                    && meter.state == ProviderAccountUsageMeterState::Exhausted
                    && meter.resets_at_ms.is_none_or(|at| at > now_ms)
            })
            .peekable();
        resets.peek()?;
        resets.try_fold(0, |latest, meter| Some(latest.max(meter.resets_at_ms?)))
    }

    /// Missing or stale observations do not prove that a stopped turn can go on.
    pub fn usage_capacity_observed_after(
        &self,
        model: Option<&str>,
        after_ms: u64,
        now_ms: u64,
    ) -> bool {
        if self.auth_state != ProviderAccountAuthState::Authenticated
            || !matches!(
                self.usage.availability,
                ProviderAccountUsageAvailability::Available
                    | ProviderAccountUsageAvailability::Partial
            )
            || !self
                .usage
                .observed_at_ms
                .is_some_and(|at| at > after_ms && at <= now_ms)
        {
            return false;
        }
        let meters = self
            .usage
            .meters
            .iter()
            .filter(|meter| {
                usage_meter_applies_to_model(&self.provider, model, meter)
                    && !meter.is_retired(now_ms)
            })
            .collect::<Vec<_>>();
        let healthy = |meter: &&ProviderAccountUsageMeter| {
            meter.observed_at_ms > after_ms
                && meter.observed_at_ms <= now_ms
                && usage_meter_is_fresh(meter, now_ms)
                && matches!(
                    meter.state,
                    ProviderAccountUsageMeterState::Healthy
                        | ProviderAccountUsageMeterState::Warning
                )
        };
        let quotas = meters
            .iter()
            .copied()
            .filter(|meter| meter.kind == ProviderAccountUsageMeterKind::RollingLimit)
            .collect::<Vec<_>>();
        let credits = meters
            .iter()
            .copied()
            .filter(|meter| {
                matches!(
                    meter.kind,
                    ProviderAccountUsageMeterKind::CreditBalance
                        | ProviderAccountUsageMeterKind::SpendLimit
                )
            })
            .collect::<Vec<_>>();
        (!quotas.is_empty() && quotas.iter().all(healthy))
            || (!credits.is_empty() && credits.iter().all(healthy))
    }

    /// Whether this account currently reports at least one applicable quota or credit meter for
    /// `model`, so later meter polls can observe capacity returning without a named reset time.
    pub fn has_usage_meter(&self, model: Option<&str>, now_ms: u64) -> bool {
        if self.auth_state != ProviderAccountAuthState::Authenticated
            || !matches!(
                self.usage.availability,
                ProviderAccountUsageAvailability::Available
                    | ProviderAccountUsageAvailability::Partial
            )
        {
            return false;
        }
        self.usage.meters.iter().any(|meter| {
            meter.source != PROVIDER_REFUSAL_SOURCE
                && usage_meter_applies_to_model(&self.provider, model, meter)
                && !meter.is_retired(now_ms)
                && usage_meter_is_fresh(meter, now_ms)
                && matches!(
                    meter.kind,
                    ProviderAccountUsageMeterKind::RollingLimit
                        | ProviderAccountUsageMeterKind::CreditBalance
                        | ProviderAccountUsageMeterKind::SpendLimit
                )
        })
    }

    /// Reuse prompt admission's plan/model and freshness policy. Missing
    /// reporting and authentication failures are not evidence of exhaustion.
    /// When this account's usage is back for `model`: `Some(None)` when it is
    /// blocked and no time is known, `None` when it is not blocked.
    pub fn blocked_until(&self, model: &str, now_ms: u64) -> Option<Option<u64>> {
        if self.auth_state != ProviderAccountAuthState::Authenticated {
            return None;
        }
        provider_account_usage_block(&self.provider, Some(model), &self.usage, now_ms)
            .map(|block| block.resets_at_ms)
    }

    pub fn has_confirmed_exhaustion(&self, model: &str, now_ms: u64) -> bool {
        self.auth_state == ProviderAccountAuthState::Authenticated
            && provider_account_usage_block(&self.provider, Some(model), &self.usage, now_ms)
                .is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "provider", rename_all = "snake_case")]
pub enum ProviderAccountLocator {
    Codex {
        codex_home: PathBuf,
    },
    Claude {
        claude_config_dir: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ambient_default: Option<bool>,
    },
    Opencode {
        xdg_data_home: PathBuf,
        xdg_config_home: PathBuf,
        xdg_state_home: PathBuf,
        xdg_cache_home: PathBuf,
        opencode_config_dir: PathBuf,
    },
    Antigravity {
        gemini_dir: PathBuf,
    },
}

impl ProviderAccountLocator {
    fn managed(provider: &str, root: &Path) -> Result<Self, DaemonError> {
        match provider {
            "codex" => Ok(Self::Codex {
                codex_home: root.join("codex"),
            }),
            "claude" => Ok(Self::Claude {
                claude_config_dir: root.join("claude"),
                ambient_default: Some(false),
            }),
            "opencode" => {
                let config = root.join("config");
                Ok(Self::Opencode {
                    xdg_data_home: root.join("data"),
                    xdg_config_home: config.clone(),
                    xdg_state_home: root.join("state"),
                    xdg_cache_home: root.join("cache"),
                    opencode_config_dir: config.join("opencode"),
                })
            }
            "antigravity" => Ok(Self::Antigravity {
                gemini_dir: root.join("antigravity"),
            }),
            _ => Err(unsupported_provider(provider)),
        }
    }

    fn linked(provider: &str, root: PathBuf) -> Result<Self, DaemonError> {
        match provider {
            "codex" => Ok(Self::Codex { codex_home: root }),
            "claude" => Ok(Self::Claude {
                claude_config_dir: root,
                ambient_default: Some(false),
            }),
            "opencode" => Self::managed(provider, &root),
            "antigravity" => Ok(Self::Antigravity { gemini_dir: root }),
            _ => Err(unsupported_provider(provider)),
        }
    }

    fn effective_default(provider: &str, home: &Path) -> Result<Self, DaemonError> {
        match provider {
            "codex" => Ok(Self::Codex {
                codex_home: std::env::var_os("CODEX_HOME")
                    .filter(|value| !value.is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.join(".codex")),
            }),
            "claude" => {
                let configured = std::env::var_os("CLAUDE_CONFIG_DIR")
                    .filter(|value| !value.is_empty())
                    .map(PathBuf::from);
                Ok(Self::Claude {
                    claude_config_dir: configured.clone().unwrap_or_else(|| home.join(".claude")),
                    ambient_default: Some(configured.is_none()),
                })
            }
            "opencode" => {
                let data = effective_xdg("XDG_DATA_HOME", home.join(".local/share"));
                let config = effective_xdg("XDG_CONFIG_HOME", home.join(".config"));
                let state = effective_xdg("XDG_STATE_HOME", home.join(".local/state"));
                let cache = effective_xdg("XDG_CACHE_HOME", home.join(".cache"));
                let opencode_config_dir = std::env::var_os("OPENCODE_CONFIG_DIR")
                    .filter(|value| !value.is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| config.join("opencode"));
                Ok(Self::Opencode {
                    xdg_data_home: data,
                    xdg_config_home: config,
                    xdg_state_home: state,
                    xdg_cache_home: cache,
                    opencode_config_dir,
                })
            }
            "antigravity" => Ok(Self::Antigravity {
                gemini_dir: std::env::var_os(crate::provider::ANTIGRAVITY_GEMINI_DIR_ENV)
                    .or_else(|| std::env::var_os("GEMINI_HOME"))
                    .filter(|value| !value.is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.join(".gemini")),
            }),
            _ => Err(unsupported_provider(provider)),
        }
    }

    fn home_relative(provider: &str, home: &Path) -> Result<Self, DaemonError> {
        match provider {
            "codex" => Ok(Self::Codex {
                codex_home: home.join(".codex"),
            }),
            "claude" => Ok(Self::Claude {
                claude_config_dir: home.join(".claude"),
                ambient_default: Some(false),
            }),
            "opencode" => {
                let config = home.join(".config");
                Ok(Self::Opencode {
                    xdg_data_home: home.join(".local/share"),
                    xdg_config_home: config.clone(),
                    xdg_state_home: home.join(".local/state"),
                    xdg_cache_home: home.join(".cache"),
                    opencode_config_dir: config.join("opencode"),
                })
            }
            "antigravity" => Ok(Self::Antigravity {
                gemini_dir: home.join(".gemini"),
            }),
            _ => Err(unsupported_provider(provider)),
        }
    }

    fn same_credential_scope(&self, other: &Self) -> bool {
        // Claude's ambient scope differs from an explicit directory, and its
        // Keychain service hashes the literal config path. Keep those scopes.
        if matches!(self, Self::Claude { .. })
            || std::mem::discriminant(self) != std::mem::discriminant(other)
        {
            return self == other;
        }
        self.roots()
            .into_iter()
            .zip(other.roots())
            .all(|(left, right)| {
                left == right
                    || matches!((left.canonicalize(), right.canonicalize()),
                (Ok(left), Ok(right)) if left == right)
            })
    }

    fn roots(&self) -> Vec<&Path> {
        match self {
            Self::Codex { codex_home } => vec![codex_home],
            Self::Claude {
                claude_config_dir, ..
            } => vec![claude_config_dir],
            Self::Opencode {
                xdg_data_home,
                xdg_config_home,
                xdg_state_home,
                xdg_cache_home,
                opencode_config_dir,
            } => vec![
                xdg_data_home,
                xdg_config_home,
                xdg_state_home,
                xdg_cache_home,
                opencode_config_dir,
            ],
            Self::Antigravity { gemini_dir } => vec![gemini_dir],
        }
    }

    fn provider_id(&self) -> &'static str {
        match self {
            Self::Codex { .. } => "codex",
            Self::Claude { .. } => "claude",
            Self::Opencode { .. } => "opencode",
            Self::Antigravity { .. } => "antigravity",
        }
    }

    pub fn environment(&self) -> BTreeMap<String, String> {
        match self {
            Self::Codex { codex_home } => {
                BTreeMap::from([("CODEX_HOME".to_string(), codex_home.display().to_string())])
            }
            Self::Claude {
                claude_config_dir, ..
            } => BTreeMap::from([(
                "CLAUDE_CONFIG_DIR".to_string(),
                claude_config_dir.display().to_string(),
            )]),
            Self::Antigravity { gemini_dir } => BTreeMap::from([(
                crate::provider::ANTIGRAVITY_GEMINI_DIR_ENV.to_string(),
                gemini_dir.display().to_string(),
            )]),
            Self::Opencode {
                xdg_data_home,
                xdg_config_home,
                xdg_state_home,
                xdg_cache_home,
                opencode_config_dir,
            } => BTreeMap::from([
                (
                    "XDG_DATA_HOME".to_string(),
                    xdg_data_home.display().to_string(),
                ),
                (
                    "XDG_CONFIG_HOME".to_string(),
                    xdg_config_home.display().to_string(),
                ),
                (
                    "XDG_STATE_HOME".to_string(),
                    xdg_state_home.display().to_string(),
                ),
                (
                    "XDG_CACHE_HOME".to_string(),
                    xdg_cache_home.display().to_string(),
                ),
                (
                    "OPENCODE_CONFIG_DIR".to_string(),
                    opencode_config_dir.display().to_string(),
                ),
            ]),
        }
    }
}

/// Kernel-internal: whether the kernel chose a profile's label. An automatic
/// label follows the account's email once known; an explicit one (a user
/// rename, or a replica's source label) is never replaced. Not projected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderAccountLabelSource {
    /// A `<provider>-<n>` fallback: the identity is unknown or not an email.
    AutomaticAlias,
    /// Derived from the account email; re-derived only if that email changes.
    AutomaticIdentity,
    /// Set by the user (rename) or carried from a replica's source; kept as-is.
    Explicit,
}

impl ProviderAccountLabelSource {
    fn is_automatic(self) -> bool {
        matches!(self, Self::AutomaticAlias | Self::AutomaticIdentity)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredProviderAccountProfile {
    #[serde(flatten)]
    pub public: ProviderAccountProfile,
    pub locator: ProviderAccountLocator,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub antigravity_account_id: Option<String>,
    /// `None` only on records written before label tracking; `open` infers it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label_source: Option<ProviderAccountLabelSource>,
    #[serde(default)]
    pub materialized_replica: bool,
    #[serde(default)]
    pub pending_native_validation: bool,
    #[serde(default)]
    pub legacy_unpinned_replica: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replica_previous_default_profile_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replica_root_identity: Option<(u64, u64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_context_replica: Option<ManagedContextReplicaBinding>,
    /// Which account of which kernel a managed-context transfer or an account copy installed here, so a lease from that kernel can use it instead of making a second copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transferred_from: Option<TransferredAccountOrigin>,
    /// Only same-kernel copies depend on another registration; remote provenance is independent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_credential_source: Option<String>,
    /// Whether a check ever found this account signed in. `None` on records written before this
    /// was kept: nobody knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_in_once: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferredAccountOrigin {
    pub source_kernel_id: String,
    pub source_profile_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_account_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_machine_label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ManagedContextReplicaBinding {
    context_id: String,
    package_sha256: String,
    materialization_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replaced_profile: Option<ReplacedProviderAccountProfile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous_default_profile_id: Option<String>,
    /// The login is a Vault credential written by the transfer, which a rollback removes too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    vault_login: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ReplacedProviderAccountProfile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local_credential_source: Option<String>,
    public: ProviderAccountProfile,
    locator: ProviderAccountLocator,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provider_account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    antigravity_account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    label_source: Option<ProviderAccountLabelSource>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegistryDocument {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    account_copies: Vec<account_copy::AccountCopyRecord>,
    version: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    claude_account_merges: Vec<identity::ClaudeAccountMerge>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    credential_copy_notices: Vec<copy_notice::CredentialCopyNotice>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    credential_copies_issued: Vec<copy_notice::IssuedCredentialCopy>,
    #[serde(default)]
    pub profiles: Vec<StoredProviderAccountProfile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pending_replica_cleanup: Vec<PendingReplicaCleanup>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pending_account_removals: Vec<LocalAccountRemoval>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    seen_machine_locations: Vec<discovery::SeenMachineLocation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PendingReplicaCleanup {
    owner_user_id: String,
    provider: String,
    profile_id: String,
    root_identity: Option<(u64, u64)>,
}

impl Default for RegistryDocument {
    fn default() -> Self {
        Self {
            account_copies: Vec::new(),
            version: REGISTRY_VERSION,
            claude_account_merges: Vec::new(),
            credential_copy_notices: Vec::new(),
            credential_copies_issued: Vec::new(),
            profiles: Vec::new(),
            pending_replica_cleanup: Vec::new(),
            pending_account_removals: Vec::new(),
            seen_machine_locations: Vec::new(),
        }
    }
}

type UsageSampleObserver = Arc<dyn Fn(&ProviderAccountProfile) + Send + Sync>;

#[derive(Clone)]
pub struct ProviderAccountProfileRegistry {
    path: PathBuf,
    document: Arc<RwLock<RegistryDocument>>,
    usage_refresh_attempts: Arc<ProviderAccountUsageRefreshCoordinator>,
    /// Counts saved changes, so the relay connector republishes the logins it
    /// advertises when one is added, renamed or signed out after it connected.
    generation: Arc<AtomicU64>,
    /// Profiles whose Vault login an import or its rollback is writing right now.
    vault_login_slots: vault_login::VaultLoginSlots,
    copy_logout_serial: copy_serial::CopyLogoutSerial,
    /// Tells the kernel when who is signed in changed, however it changed.
    auth_changes: Arc<discovery::AuthChanges>,
    /// Machine locations whose last probe found no usable login; memory only.
    probe_backoff: Arc<discovery::ProbeBackoff>,
    /// Invoked in registration order after `update_usage` persists new provider meter observations.
    usage_sample_observers: Arc<Mutex<Vec<UsageSampleObserver>>>,
    removal_state: Arc<removal::RemovalUndoState>,
}

type ProviderAccountUsageRefreshKey = (String, String, String);

struct ProviderAccountUsageRefreshAttempt {
    attempted_at_ms: u64,
    in_flight: bool,
}

#[derive(Default)]
struct ProviderAccountUsageRefreshCoordinator {
    attempts: Mutex<BTreeMap<ProviderAccountUsageRefreshKey, ProviderAccountUsageRefreshAttempt>>,
    completed: Condvar,
}

pub struct ProviderAccountUsageRefreshLease {
    coordinator: Arc<ProviderAccountUsageRefreshCoordinator>,
    key: ProviderAccountUsageRefreshKey,
}

impl Drop for ProviderAccountUsageRefreshLease {
    fn drop(&mut self) {
        let mut attempts = self
            .coordinator
            .attempts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(attempt) = attempts.get_mut(&self.key) {
            attempt.attempted_at_ms = crate::session::unix_epoch_ms();
            attempt.in_flight = false;
        }
        self.coordinator.completed.notify_all();
    }
}

impl ProviderAccountProfileRegistry {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, DaemonError> {
        let path = path.into();
        let (mut document, migrated_legacy_replicas) = if path.exists() {
            let bytes = fs::read(&path).map_err(registry_io("read account profile registry"))?;
            let raw_document: serde_json::Value =
                serde_json::from_slice(&bytes).map_err(|error| {
                    registry_error("read account profile registry", error.to_string())
                })?;
            let old_format_replicas = raw_document
                .get("profiles")
                .and_then(serde_json::Value::as_array)
                .map(|profiles| {
                    profiles
                        .iter()
                        .map(|profile| {
                            profile.get("pending_native_validation").is_none()
                                && profile.get("replica_root_identity").is_none()
                                && profile.get("legacy_unpinned_replica").is_none()
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let mut document: RegistryDocument =
                serde_json::from_value(raw_document).map_err(|error| {
                    registry_error("read account profile registry", error.to_string())
                })?;
            if document.version != REGISTRY_VERSION {
                return Err(registry_error(
                    "read account profile registry",
                    format!(
                        "unsupported registry version {}, expected {REGISTRY_VERSION}",
                        document.version
                    ),
                ));
            }
            let migrated = migrate_legacy_replica_metadata(&mut document, &old_format_replicas);
            (document, migrated)
        } else {
            (RegistryDocument::default(), false)
        };
        let changed = migrated_legacy_replicas
            | migrate_legacy_default_profile_ids(&mut document)
            | migrate_legacy_default_profile_labels(&mut document)
            | migrate_legacy_managed_claude_scope(&mut document)
            | migrate_automatic_labels(&mut document)
            | document.backfill_claude_account_ids()
            | document.remember_claude_merges();
        let auth_changes = Arc::new(discovery::AuthChanges::new(&document));
        let registry = Self {
            path,
            document: Arc::new(RwLock::new(document)),
            usage_refresh_attempts: Arc::new(ProviderAccountUsageRefreshCoordinator::default()),
            generation: Arc::new(AtomicU64::new(0)),
            vault_login_slots: vault_login::VaultLoginSlots::default(),
            copy_logout_serial: copy_serial::CopyLogoutSerial::default(),
            auth_changes,
            probe_backoff: Arc::default(),
            usage_sample_observers: Arc::new(Mutex::new(Vec::new())),
            removal_state: Arc::new(removal::RemovalUndoState::default()),
        };
        if changed {
            let document = registry.read_document()?;
            registry.persist_locked(&document)?;
        }
        let interrupted_replicas = {
            let document = registry.read_document()?;
            document
                .profiles
                .iter()
                .filter(|profile| {
                    profile.materialized_replica && profile.managed_context_replica.is_none()
                })
                .map(|profile| {
                    (
                        profile.public.owner_user_id.clone(),
                        profile.public.provider.clone(),
                        profile.public.profile_id.clone(),
                    )
                })
                .chain(document.pending_replica_cleanup.iter().map(|pending| {
                    (
                        pending.owner_user_id.clone(),
                        pending.provider.clone(),
                        pending.profile_id.clone(),
                    )
                }))
                .collect::<BTreeSet<_>>()
        };
        for (owner, provider, profile_id) in interrupted_replicas {
            registry.reconcile_materialized_replica_rollback(&owner, &provider, &profile_id)?;
        }
        Ok(registry)
    }

    pub fn with_usage_sample_observer(
        self,
        observer: impl Fn(&ProviderAccountProfile) + Send + Sync + 'static,
    ) -> Self {
        self.add_usage_sample_observer(observer);
        self
    }

    pub fn add_usage_sample_observer(
        &self,
        observer: impl Fn(&ProviderAccountProfile) + Send + Sync + 'static,
    ) {
        if let Ok(mut observers) = self.usage_sample_observers.lock() {
            observers.push(Arc::new(observer));
        }
    }

    pub fn migrate_effective_defaults(
        &self,
        owner_user_id: &str,
        home: &Path,
    ) -> Result<Vec<ProviderAccountProfile>, DaemonError> {
        let mut document = self.write_document()?;
        let mut changed = false;
        for provider in crate::provider::PROVIDER_IDS {
            if let Some(profile) = document.profiles.iter_mut().find(|profile| {
                profile.public.owner_user_id == owner_user_id && profile.public.provider == provider
            }) {
                if provider == "claude"
                    && profile.public.origin == ProviderAccountProfileOrigin::Default
                {
                    let ProviderAccountLocator::Claude {
                        ambient_default, ..
                    } = &mut profile.locator
                    else {
                        continue;
                    };
                    if ambient_default.is_none() {
                        // Legacy registries did not preserve whether this path came from an
                        // ambient default or an explicit CLAUDE_CONFIG_DIR. The two are
                        // indistinguishable when the explicit value was `$HOME/.claude`, so
                        // preserve scoped behavior rather than risk switching accounts.
                        *ambient_default = Some(false);
                        changed = true;
                    }
                }
                continue;
            }
            let locator = ProviderAccountLocator::effective_default(provider, home)?;
            create_private_roots(&locator)?;
            if let ProviderAccountLocator::Codex { codex_home } = &locator {
                enforce_codex_file_credentials(codex_home)?;
            }
            let label = next_automatic_label(&document, owner_user_id, provider);
            let profile_id = unique_profile_id(&document, owner_user_id, provider, &label);
            let profile = new_public_profile(
                owner_user_id,
                provider,
                &profile_id,
                &label,
                ProviderAccountProfileOrigin::Default,
                true,
            );
            document.profiles.push(StoredProviderAccountProfile {
                public: profile,
                provider_account_id: locator.claude_account_id(),
                antigravity_account_id: locator.antigravity_account_id(),
                locator,
                label_source: Some(ProviderAccountLabelSource::AutomaticAlias),
                materialized_replica: false,
                pending_native_validation: false,
                legacy_unpinned_replica: false,
                replica_previous_default_profile_id: None,
                replica_root_identity: None,
                managed_context_replica: None,
                transferred_from: None,
                local_credential_source: None,
                signed_in_once: None,
            });
            changed = true;
        }
        if changed {
            self.persist_locked(&document)?;
        }
        Ok(document
            .profiles
            .iter()
            .filter(|profile| profile.public.owner_user_id == owner_user_id)
            .map(|profile| profile.public.clone())
            .collect())
    }

    pub fn list(
        &self,
        owner_user_id: &str,
        provider: Option<&str>,
    ) -> Result<Vec<ProviderAccountProfile>, DaemonError> {
        let provider = provider.map(normalize_provider).transpose()?;
        let document = self.read_document()?;
        Ok(document
            .profiles
            .iter()
            .filter(|profile| {
                profile.public.owner_user_id == owner_user_id
                    && provider.is_none_or(|provider| profile.public.provider == provider)
            })
            .filter_map(|profile| document.visible_profile(profile))
            .collect())
    }

    pub fn list_bindings(
        &self,
        owner_user_id: &str,
        provider: &str,
    ) -> Result<Vec<ProviderAccountProfile>, DaemonError> {
        let provider = normalize_provider(provider)?;
        let document = self.read_document()?;
        Ok(document
            .profiles
            .iter()
            .filter(|stored| {
                stored.public.owner_user_id == owner_user_id && stored.public.provider == provider
            })
            .map(|stored| project_usage_freshness(stored.public.clone()))
            .collect())
    }

    pub fn list_all(&self) -> Result<Vec<ProviderAccountProfile>, DaemonError> {
        let document = self.read_document()?;
        Ok(document
            .profiles
            .iter()
            .map(|profile| profile.public.clone())
            .collect())
    }

    /// What a provider catalog was discovered for in this registry: which accounts exist, which
    /// one is each provider's default and how each is signed in. Labels and usage leave it as is.
    pub fn catalog_revision(&self) -> String {
        let document = self
            .document
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut hasher = Sha256::new();
        for stored in &document.profiles {
            let profile = &stored.public;
            let services: Vec<_> = profile
                .services
                .iter()
                .map(|service| (&service.service_id, service.auth_state))
                .collect();
            let entry = (
                &profile.owner_user_id,
                &profile.provider,
                &profile.profile_id,
                profile.is_default,
                profile.auth_state,
                services,
            );
            hasher.update(serde_json::to_vec(&entry).expect("account sign-in state serializes"));
        }
        format!("{:x}", hasher.finalize())
    }

    pub fn get(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<ProviderAccountProfile, DaemonError> {
        let provider = normalize_provider(provider)?;
        let document = self.read_document()?;
        resolve_stored_profile(&document, owner_user_id, provider, profile_id)
            .map(|profile| project_usage_freshness(profile.public.clone()))
    }

    pub fn find(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<Option<ProviderAccountProfile>, DaemonError> {
        let provider = normalize_provider(provider)?;
        let document = self.read_document()?;
        Ok(
            find_stored_profile(&document, owner_user_id, provider, profile_id)
                .map(|profile| project_usage_freshness(profile.public.clone())),
        )
    }

    /// Whether `profile_id` is a replica another kernel registered here, not an account of this
    /// kernel's own.
    pub fn is_materialized_replica(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<bool, DaemonError> {
        let provider = normalize_provider(provider)?;
        let document = self.read_document()?;
        Ok(
            find_stored_profile(&document, owner_user_id, provider, profile_id)
                .is_some_and(|profile| profile.materialized_replica),
        )
    }

    pub fn require_authenticated(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
        model: Option<&str>,
        operation: &'static str,
    ) -> Result<ProviderAccountProfile, DaemonError> {
        let profile = self.get(owner_user_id, provider, profile_id)?;
        // Leased prompt admission retains its existing generic code; other
        // refusals keep their reason for the local and relay projections.
        let refused = |reason: crate::error::ProviderProfileRefusal,
                       usage: Option<crate::error::UsageExhaustion>| {
            if operation == crate::transport::relay_peer::ADMIT_LEASED_PROMPT_ACCOUNT_OPERATION {
                DaemonError::LocalTransport {
                    operation,
                    message: crate::error::external_request_failure_message(reason.code()).into(),
                }
            } else {
                DaemonError::ProviderProfileRefused {
                    reason,
                    provider: profile.provider.clone(),
                    account_name: profile.label.clone(),
                    requester: None,
                    usage: usage.map(Box::new),
                }
            }
        };
        let auth_state = if provider == "opencode" && is_opencode_go_model(model) {
            profile
                .services
                .iter()
                .find(|service| service.service_id == "opencode-go")
                .map_or(ProviderAccountAuthState::NotConfigured, |service| {
                    service.auth_state
                })
        } else {
            profile.auth_state
        };
        // MP-08/MP-10/MP-11: a registered Claude token is admitted to the
        // kernel's first-use check. Unknown/expired observations must not ask
        // the user to replace a potentially valid token before that check. A
        // home's Claude replica holds no token: the home supplies it to every
        // launch of the lease, and that launch runs the same check.
        let deferred_claude_check = matches!(
            profile.auth_state,
            ProviderAccountAuthState::Unknown | ProviderAccountAuthState::Expired
        ) && profile.provider == "claude"
            && (crate::provider::provider_account_credential_registered(
                owner_user_id,
                "claude",
                &profile.profile_id,
            )? || self.is_home_token_claude_replica(owner_user_id, &profile.profile_id)?);
        if auth_state == ProviderAccountAuthState::Authenticated || deferred_claude_check {
            if let Some(block) = provider_account_usage_block(
                &profile.provider,
                model,
                &profile.usage,
                crate::session::unix_epoch_ms(),
            ) {
                return Err(refused(
                    crate::error::ProviderProfileRefusal::UsageExhausted,
                    Some(crate::error::UsageExhaustion {
                        meters: block.exhausted_labels,
                        resets_at_ms: block.resets_at_ms,
                    }),
                ));
            }
            return Ok(profile);
        }
        Err(refused(
            if auth_state == ProviderAccountAuthState::Unknown {
                crate::error::ProviderProfileRefusal::Unverified
            } else {
                crate::error::ProviderProfileRefusal::Unauthenticated
            },
            None,
        ))
    }

    pub fn require_agent_authenticated(
        &self,
        owner_user_id: &str,
        agent: &crate::agent::AgentInstance,
        operation: &'static str,
    ) -> Result<(), DaemonError> {
        let Some(provider) = crate::provider::canonical_provider_family(agent.provider()) else {
            return Ok(());
        };
        self.require_account_for_model(
            owner_user_id,
            provider,
            agent.provider_account_profile(),
            agent.model(),
            operation,
        )
        .map_err(|error| {
            error.for_provider_profile_requester(
                crate::error::provider_profile_refusal::agent_requester(agent),
            )
        })
    }

    /// The one policy for whether `model` may run on the account: an account that is signed in
    /// and usable, except that OpenCode runs its free models with no account, as plain
    /// `opencode` does. The running server's connected catalog refuses a model that needs an
    /// account and names the models that are available. A configured profile and a substitute
    /// are both admitted by it.
    pub fn require_account_for_model(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
        model: Option<&str>,
        operation: &'static str,
    ) -> Result<(), DaemonError> {
        if provider == "opencode" && !is_opencode_go_model(model) {
            self.get(owner_user_id, provider, profile_id)?;
            return Ok(());
        }
        self.require_authenticated(owner_user_id, provider, profile_id, model, operation)?;
        Ok(())
    }

    /// Test-only view of the stored (unprojected) profile.
    #[cfg(test)]
    fn get_raw_for_test(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<ProviderAccountProfile, DaemonError> {
        let provider = normalize_provider(provider)?;
        let document = self.read_document()?;
        resolve_stored_profile(&document, owner_user_id, provider, profile_id)
            .map(|profile| profile.public.clone())
    }

    /// Authenticated Antigravity sibling profiles that have not yet recorded either a
    /// non-placeholder `default_project_id.txt` account ID or a Google account email.
    pub fn antigravity_profiles_missing_account_id(
        &self,
        owner_user_id: &str,
        exclude_profile_id: &str,
    ) -> Result<Vec<String>, DaemonError> {
        let document = self.read_document()?;
        Ok(document
            .profiles
            .iter()
            .filter(|stored| {
                stored.public.owner_user_id == owner_user_id
                    && stored.public.provider == "antigravity"
                    && stored.public.profile_id != exclude_profile_id
                    && stored.public.auth_state == ProviderAccountAuthState::Authenticated
                    && stored.resolved_antigravity_account_id().is_none()
                    && normalized_account_identity(stored.public.identity_summary.as_deref())
                        .is_none()
            })
            .map(|stored| stored.public.profile_id.clone())
            .collect())
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing update_observation operation signature and explicit context arguments"
    )]
    pub fn update_observation(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
        auth_state: ProviderAccountAuthState,
        identity_summary: Option<String>,
        plan: Option<String>,
        detected_provider_version: Option<String>,
        usage: Option<ProviderAccountUsageSnapshot>,
    ) -> Result<ProviderAccountProfile, DaemonError> {
        let provider = normalize_provider(provider)?;
        let mut document = self.write_document()?;
        let profile_index = resolved_profile_index(&document, owner_user_id, provider, profile_id)?;
        let stored = &mut document.profiles[profile_index];
        if provider == "claude" && auth_state == ProviderAccountAuthState::Authenticated {
            stored.observe_claude_account_id()?;
        }
        if provider == "antigravity" && auth_state == ProviderAccountAuthState::Authenticated {
            stored.observe_antigravity_account_id();
        }
        let has_provider_id = stored.provider_account_id.is_some();
        let incoming_antigravity_id = (provider == "antigravity")
            .then(|| stored.resolved_antigravity_account_id())
            .flatten();
        if auth_state == ProviderAccountAuthState::Authenticated {
            let duplicate_by_antigravity_id =
                incoming_antigravity_id.as_ref().and_then(|incoming_id| {
                    document
                        .profiles
                        .iter()
                        .enumerate()
                        .find_map(|(index, candidate)| {
                            (index != profile_index
                                && candidate.public.owner_user_id == owner_user_id
                                && candidate.public.provider == provider
                                && !candidate.locator.same_credential_scope(
                                    &document.profiles[profile_index].locator,
                                )
                                && candidate.public.auth_state
                                    == ProviderAccountAuthState::Authenticated
                                && candidate.resolved_antigravity_account_id().is_some_and(
                                    |candidate_id| candidate_id.eq_ignore_ascii_case(incoming_id),
                                ))
                            .then_some(index)
                        })
                });
            let duplicate_index = duplicate_by_antigravity_id.or_else(|| {
                let identity = normalized_account_identity(identity_summary.as_deref())?;
                document
                    .profiles
                    .iter()
                    .enumerate()
                    .find_map(|(index, candidate)| {
                        (index != profile_index
                            && candidate.public.owner_user_id == owner_user_id
                            && candidate.public.provider == provider
                            && !candidate
                                .locator
                                .same_credential_scope(&document.profiles[profile_index].locator)
                            && !(has_provider_id && candidate.provider_account_id.is_some())
                            && candidate.public.auth_state
                                == ProviderAccountAuthState::Authenticated
                            && normalized_account_identity(
                                candidate.public.identity_summary.as_deref(),
                            )
                            .is_some_and(|candidate_identity| {
                                candidate_identity.eq_ignore_ascii_case(identity)
                            }))
                        .then_some(index)
                    })
            });
            if let Some(duplicate_index) = duplicate_index {
                let incoming_wins = provider != "antigravity"
                    && document.profiles[profile_index].public.is_default
                    && !document.profiles[duplicate_index].public.is_default;
                let losing_index = if incoming_wins {
                    duplicate_index
                } else {
                    profile_index
                };
                document.profiles[losing_index].public.auth_state = ProviderAccountAuthState::Error;
                document.profiles[losing_index].public.last_validated_at_ms =
                    Some(crate::session::unix_epoch_ms());
                if !incoming_wins {
                    document.profiles[losing_index].antigravity_account_id = None;
                    let existing_label = document.profiles[duplicate_index].public.label.clone();
                    self.persist_locked(&document)?;
                    return Err(DaemonError::DuplicateProviderAccount {
                        provider: provider.to_string(),
                        existing_label,
                    });
                }
            }
        }
        let profile = &mut document.profiles[profile_index];
        let previous_identity = profile.public.identity_summary.take();
        profile.public.auth_state = auth_state;
        if auth_state == ProviderAccountAuthState::Authenticated {
            profile.signed_in_once = Some(true);
        }
        profile.public.auth_error = matches!(
            auth_state,
            ProviderAccountAuthState::Error | ProviderAccountAuthState::Expired
        )
        .then(|| native_sign_in_advice(&profile.public));
        profile.public.identity_summary = identity_summary;
        profile.public.plan = plan;
        profile.public.detected_provider_version = detected_provider_version;
        profile.public.last_validated_at_ms = Some(crate::session::unix_epoch_ms());
        if let Some(mut usage) = usage {
            if usage.management_url.is_none() {
                usage.management_url = profile.public.usage.management_url.clone();
            }
            profile.public.usage = usage;
        }
        if auth_state == ProviderAccountAuthState::Authenticated {
            refresh_automatic_label(&mut document, profile_index, previous_identity.as_deref());
        }
        let result = document.profiles[profile_index].public.clone();
        let scope = document.profiles[profile_index].locator.clone();
        for (index, peer) in document.profiles.iter_mut().enumerate() {
            if index == profile_index
                || peer.public.provider != provider
                || !peer.locator.same_credential_scope(&scope)
            {
                continue;
            }
            // One native credential has one authentication state, including across aliases.
            peer.public.auth_state = result.auth_state;
            if auth_state == ProviderAccountAuthState::Authenticated {
                peer.signed_in_once = Some(true);
            }
            peer.public.auth_error = result
                .auth_error
                .as_ref()
                .map(|_| native_sign_in_advice(&peer.public));
            peer.public.identity_summary = result.identity_summary.clone();
            peer.public.plan = result.plan.clone();
            peer.public.detected_provider_version = result.detected_provider_version.clone();
            peer.public.last_validated_at_ms = result.last_validated_at_ms;
        }
        if provider == "claude" && has_provider_id {
            document.remember_claude_merges();
        }
        self.persist_locked(&document)?;
        Ok(result)
    }

    pub fn mark_logged_out(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<ProviderAccountProfile, DaemonError> {
        let provider = normalize_provider(provider)?;
        let mut document = self.write_document()?;
        let profile =
            resolve_stored_profile_mut(&mut document, owner_user_id, provider, profile_id)?;
        profile.public.auth_state = ProviderAccountAuthState::NotConfigured;
        profile.public.auth_error = None;
        profile.public.identity_summary = None;
        profile.public.plan = None;
        profile.public.services.clear();
        profile.public.last_validated_at_ms = Some(crate::session::unix_epoch_ms());
        profile.public.usage = ProviderAccountUsageSnapshot::unavailable(profile_id, provider);
        profile.antigravity_account_id = None;
        let result = profile.public.clone();
        let locator = profile.locator.clone();
        for peer in &mut document.profiles {
            if peer.public.provider == provider && peer.locator.same_credential_scope(&locator) {
                peer.public.auth_state = result.auth_state;
                peer.public.auth_error = None;
                peer.public.identity_summary = None;
                peer.public.plan = None;
                peer.public.services.clear();
                peer.public.last_validated_at_ms = result.last_validated_at_ms;
                peer.public.usage =
                    ProviderAccountUsageSnapshot::unavailable(&peer.public.profile_id, provider);
                peer.antigravity_account_id = None;
            }
        }
        self.persist_locked(&document)?;
        Ok(result)
    }

    /// The provider refused a turn on `model` because its usage is used up. The
    /// mark names that model's limit and when it resets, for the usage view and
    /// the stopped turn's resume; it refuses no work, since a refusal of one model
    /// says nothing of the others and the provider answers every later turn itself.
    /// A later refusal replaces it. A reading that shows the limit has ended clears it.
    pub fn mark_usage_refused(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
        model: &str,
        resets_at_ms: Option<u64>,
    ) -> Result<ProviderAccountProfile, DaemonError> {
        let now_ms = crate::session::unix_epoch_ms();
        let model = refusal_model_key(Some(model));
        self.update_usage(
            owner_user_id,
            provider,
            profile_id,
            ProviderAccountUsageSnapshot {
                profile_id: profile_id.to_string(),
                provider: provider.to_string(),
                availability: ProviderAccountUsageAvailability::Available,
                meters: vec![ProviderAccountUsageMeter {
                    meter_id: format!("{PROVIDER_REFUSAL_METER_PREFIX}{model}"),
                    label: format!("{model} usage limit"),
                    service_id: None,
                    kind: ProviderAccountUsageMeterKind::RollingLimit,
                    scope: ProviderAccountUsageMeterScope::Model,
                    used_percent: Some(100.0),
                    used: None,
                    remaining: None,
                    total: None,
                    unit: None,
                    window_duration_minutes: None,
                    resets_at_ms,
                    state: ProviderAccountUsageMeterState::Exhausted,
                    source: PROVIDER_REFUSAL_SOURCE.to_string(),
                    observed_at_ms: now_ms,
                }],
                observed_at_ms: Some(now_ms),
                source: PROVIDER_REFUSAL_SOURCE.to_string(),
                management_url: None,
            },
        )
    }

    pub fn update_usage(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
        mut usage: ProviderAccountUsageSnapshot,
    ) -> Result<ProviderAccountProfile, DaemonError> {
        let provider = normalize_provider(provider)?;
        let mut document = self.write_document()?;
        let profile =
            resolve_stored_profile_mut(&mut document, owner_user_id, provider, profile_id)?;
        usage.profile_id = profile.public.profile_id.clone();
        usage.provider = provider.to_string();
        if usage.availability != ProviderAccountUsageAvailability::Unavailable {
            let now_ms = crate::session::unix_epoch_ms();
            let mut merged = profile.public.usage.meters.clone();
            if usage.source != PROVIDER_REFUSAL_SOURCE {
                let observed_at_ms = usage.observed_at_ms.unwrap_or(now_ms);
                merged.retain_mut(|meter| {
                    if meter.source != PROVIDER_REFUSAL_SOURCE {
                        return true;
                    }
                    if reading_ends_refusal(provider, meter, &usage.meters, now_ms) {
                        return false;
                    }
                    meter.observed_at_ms = meter.observed_at_ms.max(observed_at_ms);
                    true
                });
            }
            for meter in usage.meters.drain(..) {
                if let Some(existing) = merged
                    .iter_mut()
                    .find(|existing| existing.meter_id == meter.meter_id)
                {
                    *existing = meter;
                } else {
                    merged.push(meter);
                }
            }
            merged.retain(|meter| !meter.is_retired(now_ms));
            usage.meters = merged;
        }
        if usage.management_url.is_none() {
            usage.management_url = profile.public.usage.management_url.clone();
        }
        profile.public.usage = usage;
        let result = profile.public.clone();
        self.persist_locked(&document)?;
        drop(document);
        let observers = self
            .usage_sample_observers
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        for observer in observers {
            observer(&result);
        }
        Ok(result)
    }

    /// Records usage observed in provider output. Usage is advisory account
    /// metadata: a leased worker run carries the home kernel's profile, which
    /// this registry may not contain, and must never drop the output with it.
    pub fn record_observed_usage(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
        usage: ProviderAccountUsageSnapshot,
    ) {
        if let Err(error) = self.update_usage(
            owner_user_id,
            provider,
            profile_id,
            usage.with_reading_source("event"),
        ) {
            crate::logging::debug_with_fields(
                "daemon.provider",
                "observed provider usage not recorded",
                serde_json::json!({
                    "provider": provider,
                    "account_profile": profile_id,
                    "error": error.to_string(),
                }),
            );
        }
    }

    pub fn acquire_usage_refresh_attempt(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
        now_ms: u64,
        retry_after_ms: u64,
    ) -> Result<Option<ProviderAccountUsageRefreshLease>, DaemonError> {
        let profile = self.get(owner_user_id, provider, profile_id)?;
        let key = (profile.owner_user_id, profile.provider, profile.profile_id);
        let mut attempts = self
            .usage_refresh_attempts
            .attempts
            .lock()
            .map_err(|error| registry_error("acquire account usage refresh", error.to_string()))?;
        attempts.retain(|_, attempt| {
            attempt.in_flight || now_ms.saturating_sub(attempt.attempted_at_ms) < retry_after_ms
        });
        loop {
            match attempts.get(&key) {
                Some(attempt) if attempt.in_flight => {
                    attempts = self
                        .usage_refresh_attempts
                        .completed
                        .wait(attempts)
                        .map_err(|error| {
                            registry_error("wait for account usage refresh", error.to_string())
                        })?;
                }
                Some(_) => return Ok(None),
                None => {
                    attempts.insert(
                        key.clone(),
                        ProviderAccountUsageRefreshAttempt {
                            attempted_at_ms: now_ms,
                            in_flight: true,
                        },
                    );
                    return Ok(Some(ProviderAccountUsageRefreshLease {
                        coordinator: self.usage_refresh_attempts.clone(),
                        key,
                    }));
                }
            }
        }
    }

    pub fn update_services(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
        mut services: Vec<ProviderAccountService>,
    ) -> Result<ProviderAccountProfile, DaemonError> {
        let provider = normalize_provider(provider)?;
        let mut document = self.write_document()?;
        let profile =
            resolve_stored_profile_mut(&mut document, owner_user_id, provider, profile_id)?;
        services.sort_by(|left, right| left.service_id.cmp(&right.service_id));
        services.dedup_by(|left, right| left.service_id == right.service_id);
        if provider == "opencode" {
            profile.public.usage.management_url = Some(
                if services
                    .iter()
                    .any(|service| service.service_id == "opencode-go")
                {
                    "https://opencode.ai/console/go"
                } else {
                    "https://opencode.ai/console"
                }
                .to_string(),
            );
        }
        profile.public.services = services;
        let result = profile.public.clone();
        self.persist_locked(&document)?;
        Ok(result)
    }

    pub fn update_materialization_status(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
        status: ProviderAccountMaterializationStatus,
    ) -> Result<ProviderAccountProfile, DaemonError> {
        let provider = normalize_provider(provider)?;
        let mut document = self.write_document()?;
        let profile =
            resolve_stored_profile_mut(&mut document, owner_user_id, provider, profile_id)?;
        if let Some(existing) = profile.public.materializations.iter_mut().find(|existing| {
            existing.target_kind == status.target_kind && existing.target_ref == status.target_ref
        }) {
            *existing = status;
        } else {
            profile.public.materializations.push(status);
        }
        let result = profile.public.clone();
        self.persist_locked(&document)?;
        Ok(result)
    }

    pub fn resolve_environment(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<BTreeMap<String, String>, DaemonError> {
        let provider = normalize_provider(provider)?;
        let source_profile_id =
            self.credential_source_profile_id(owner_user_id, provider, profile_id)?;
        let (origin, locator, materialized_replica) = {
            let document = self.read_document()?;
            let profile =
                resolve_stored_profile(&document, owner_user_id, provider, &source_profile_id)?;
            (
                profile.public.origin,
                profile.locator.clone(),
                profile.materialized_replica,
            )
        };
        if crate::provider::managed_provider_isolation_required()
            && origin == ProviderAccountProfileOrigin::Linked
            && !materialized_replica
        {
            return Err(registry_error(
                "resolve account profile",
                "managed kernels cannot mount a host-linked provider account; transfer or materialize the account into the managed kernel first",
            ));
        }
        if origin == ProviderAccountProfileOrigin::Default {
            create_private_roots(&locator)?;
            if let ProviderAccountLocator::Codex { codex_home } = &locator {
                enforce_codex_file_credentials(codex_home)?;
            }
        }
        let mut environment = locator.environment();
        // Preserve Claude's provider-native default credential scope. Injecting the
        // conventional config directory can select a different credential store, including
        // a scoped Keychain service on macOS. Managed isolation changes HOME, so it
        // must retain the explicit directory to bind the selected credential profile.
        if provider == "claude"
            && !crate::provider::managed_provider_isolation_required()
            && origin == ProviderAccountProfileOrigin::Default
            && matches!(
                locator,
                ProviderAccountLocator::Claude {
                    ambient_default: Some(true),
                    ..
                }
            )
        {
            environment.remove("CLAUDE_CONFIG_DIR");
        }
        Ok(environment)
    }

    /// The access a Claude sign-in holds now, without what renews it.
    pub fn claude_access(
        &self,
        owner_user_id: &str,
        profile_id: &str,
    ) -> Result<Option<ClaudeAccess>, DaemonError> {
        let locator = {
            let document = self.read_document()?;
            resolve_stored_profile(&document, owner_user_id, "claude", profile_id)?
                .locator
                .clone()
        };
        let ProviderAccountLocator::Claude {
            claude_config_dir, ..
        } = locator
        else {
            return Ok(None);
        };
        let credentials = read_bounded_regular_file_no_follow(
            &claude_config_dir.join(".credentials.json"),
            MAX_MATERIALIZATION_BYTES,
            ".credentials.json",
        )?;
        Ok(credentials.as_deref().and_then(ClaudeAccess::read))
    }

    pub fn has_portable_claude_credentials(
        &self,
        owner_user_id: &str,
        profile_id: &str,
    ) -> Result<bool, DaemonError> {
        let locator = {
            let document = self.read_document()?;
            resolve_stored_profile(&document, owner_user_id, "claude", profile_id)?
                .locator
                .clone()
        };
        let ProviderAccountLocator::Claude {
            claude_config_dir, ..
        } = locator
        else {
            return Ok(false);
        };
        let credentials = read_bounded_regular_file_no_follow(
            &claude_config_dir.join(".credentials.json"),
            MAX_MATERIALIZATION_BYTES,
            ".credentials.json",
        )?;
        Ok(credentials
            .as_deref()
            .is_some_and(claude_credentials_are_portable))
    }

    pub fn create_managed(
        &self,
        owner_user_id: &str,
        provider: &str,
        label: &str,
    ) -> Result<ProviderAccountProfile, DaemonError> {
        let provider = normalize_provider(provider)?;
        let mut document = self.write_document()?;
        let (label, label_source) =
            resolved_new_profile_label(&document, owner_user_id, provider, label)?;
        // An unsuccessful enrollment retains its isolated provider root so a
        // retry can reuse it, including when the first client lost its reply.
        if let Some(existing) = document.profiles.iter().find(|stored| {
            stored.public.owner_user_id == owner_user_id
                && stored.public.provider == provider
                && stored.public.label.eq_ignore_ascii_case(&label)
                && stored.public.origin == ProviderAccountProfileOrigin::CharioxCreated
                && !stored.materialized_replica
                && matches!(
                    stored.public.auth_state,
                    ProviderAccountAuthState::Unknown | ProviderAccountAuthState::NotConfigured
                )
                && stored.public.identity_summary.is_none()
                && stored.public.plan.is_none()
        }) {
            return Ok(existing.public.clone());
        }
        ensure_unique_label(&document, owner_user_id, provider, &label)?;
        let profile_id = unique_profile_id(&document, owner_user_id, provider, &label);
        let managed_root = self
            .path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("provider-accounts")
            .join(safe_path_component(owner_user_id))
            .join(provider)
            .join(&profile_id);
        let locator = ProviderAccountLocator::managed(provider, &managed_root)?;
        create_private_roots(&locator)?;
        if let ProviderAccountLocator::Codex { codex_home } = &locator {
            enforce_codex_file_credentials(codex_home)?;
        }
        let profile = new_public_profile(
            owner_user_id,
            provider,
            &profile_id,
            &label,
            ProviderAccountProfileOrigin::CharioxCreated,
            false,
        );
        document.profiles.push(StoredProviderAccountProfile {
            public: profile.clone(),
            provider_account_id: None,
            antigravity_account_id: None,
            locator,
            label_source: Some(label_source),
            materialized_replica: false,
            pending_native_validation: false,
            legacy_unpinned_replica: false,
            replica_previous_default_profile_id: None,
            replica_root_identity: None,
            managed_context_replica: None,
            transferred_from: None,
            local_credential_source: None,
            signed_in_once: Some(false),
        });
        self.persist_locked(&document)?;
        Ok(profile)
    }

    pub fn link_existing(
        &self,
        owner_user_id: &str,
        provider: &str,
        label: &str,
        path: &Path,
    ) -> Result<ProviderAccountProfile, DaemonError> {
        let provider = normalize_provider(provider)?;
        if crate::provider::managed_provider_isolation_required() {
            return Err(registry_error(
                "link account profile",
                "managed kernels cannot link arbitrary host provider-account paths; transfer or materialize the account instead",
            ));
        }
        let canonical = validate_linked_root(path)?;
        let mut document = self.write_document()?;
        let locator = ProviderAccountLocator::linked(provider, canonical.clone())?;
        if let Some(existing) = document.profiles.iter().find(|stored| {
            stored.public.owner_user_id == owner_user_id
                && stored.public.provider == provider
                && stored.locator.same_credential_scope(&locator)
        }) {
            return Err(registry_error(
                "link account profile",
                format!(
                    "this {provider} account directory is already registered as `{}` ({}); use that profile instead",
                    existing.public.label, existing.public.profile_id,
                ),
            ));
        }
        let provider_account_id = locator.claude_account_id();
        if let Some(existing) = provider_account_id
            .as_deref()
            .and_then(|id| document.claude_account(owner_user_id, id))
        {
            return Err(registry_error(
                "link account profile",
                format!(
                    "This is the same Claude account as `{}`. Use that account instead.",
                    existing.public.label
                ),
            ));
        }
        let antigravity_account_id = locator.antigravity_account_id();
        if let Some(existing) = antigravity_account_id
            .as_deref()
            .and_then(|id| document.antigravity_account(owner_user_id, id))
        {
            return Err(registry_error(
                "link account profile",
                format!(
                    "This is the same Antigravity account as `{}`. Use that account instead.",
                    existing.public.label
                ),
            ));
        }
        let (label, label_source) =
            resolved_new_profile_label(&document, owner_user_id, provider, label)?;
        ensure_unique_label(&document, owner_user_id, provider, &label)?;
        document.remember_machine_location(provider, &canonical);
        let profile_id = unique_profile_id(&document, owner_user_id, provider, &label);
        let profile = new_public_profile(
            owner_user_id,
            provider,
            &profile_id,
            &label,
            ProviderAccountProfileOrigin::Linked,
            false,
        );
        if let ProviderAccountLocator::Codex { codex_home } = &locator {
            enforce_codex_file_credentials(codex_home)?;
        }
        document.profiles.push(StoredProviderAccountProfile {
            public: profile.clone(),
            provider_account_id,
            antigravity_account_id: locator.antigravity_account_id(),
            locator,
            label_source: Some(label_source),
            materialized_replica: false,
            pending_native_validation: false,
            legacy_unpinned_replica: false,
            replica_previous_default_profile_id: None,
            replica_root_identity: None,
            managed_context_replica: None,
            transferred_from: None,
            local_credential_source: None,
            signed_in_once: None,
        });
        self.persist_locked(&document)?;
        Ok(profile)
    }

    /// Register the kernel host's current provider-native scope without copying
    /// credentials, rewriting provider settings, or redirecting existing profiles.
    pub fn import_native_default(
        &self,
        owner_user_id: &str,
        provider: &str,
        home: &Path,
    ) -> Result<ProviderAccountProfile, DaemonError> {
        let provider = normalize_provider(provider)?;
        if crate::provider::managed_provider_isolation_required() {
            return Err(registry_error(
                "import native account profile",
                "managed kernels cannot import host-native accounts; transfer the account instead",
            ));
        }
        let locator = ProviderAccountLocator::effective_default(provider, home)?;
        if locator.roots().iter().any(|root| !root.is_absolute()) {
            return Err(registry_error(
                "import native account profile",
                "native provider account roots must be absolute",
            ));
        }
        let mut document = self.write_document()?;
        if let Some(existing) = document.profiles.iter().find(|entry| {
            entry.public.owner_user_id == owner_user_id
                && entry.public.provider == provider
                && entry.locator == locator
        }) {
            return Ok(project_usage_freshness(existing.public.clone()));
        }
        let provider_account_id = locator.claude_account_id();
        if let Some(existing) = provider_account_id
            .as_deref()
            .and_then(|id| document.claude_visible_profile(owner_user_id, id))
        {
            return Ok(existing);
        }
        let label = next_automatic_label(&document, owner_user_id, provider);
        let profile_id = unique_profile_id(&document, owner_user_id, provider, &label);
        let is_first = !document.profiles.iter().any(|entry| {
            entry.public.owner_user_id == owner_user_id && entry.public.provider == provider
        });
        let profile = new_public_profile(
            owner_user_id,
            provider,
            &profile_id,
            &label,
            ProviderAccountProfileOrigin::Default,
            is_first,
        );
        document.profiles.push(StoredProviderAccountProfile {
            public: profile.clone(),
            provider_account_id,
            antigravity_account_id: locator.antigravity_account_id(),
            locator,
            label_source: Some(ProviderAccountLabelSource::AutomaticAlias),
            materialized_replica: false,
            pending_native_validation: false,
            legacy_unpinned_replica: false,
            replica_previous_default_profile_id: None,
            replica_root_identity: None,
            managed_context_replica: None,
            transferred_from: None,
            local_credential_source: None,
            signed_in_once: None,
        });
        self.persist_locked(&document)?;
        Ok(profile)
    }

    pub fn rename(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
        label: &str,
    ) -> Result<ProviderAccountProfile, DaemonError> {
        let provider = normalize_provider(provider)?;
        let label = validate_label(label)?;
        let mut document = self.write_document()?;
        let index = resolved_profile_index(&document, owner_user_id, provider, profile_id)?;
        // An account that groups several bindings is renamed where its name is kept.
        let holder = document.name_holder(&document.profiles[index]);
        let holder_id = holder.public.profile_id.clone();
        ensure_unique_label_except(&document, owner_user_id, provider, label, &holder_id)?;
        let profile =
            resolve_stored_profile_mut(&mut document, owner_user_id, provider, &holder_id)?;
        profile.public.label = label.to_string();
        profile.label_source = Some(ProviderAccountLabelSource::Explicit);
        let result = profile.public.clone();
        self.persist_locked(&document)?;
        Ok(project_usage_freshness(result))
    }

    pub fn set_default(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<ProviderAccountProfile, DaemonError> {
        let provider = normalize_provider(provider)?;
        let mut document = self.write_document()?;
        let resolved_id = resolve_stored_profile(&document, owner_user_id, provider, profile_id)?
            .public
            .profile_id
            .clone();
        for profile in &mut document.profiles {
            if profile.public.owner_user_id == owner_user_id && profile.public.provider == provider
            {
                profile.public.is_default = profile.public.profile_id == resolved_id;
            }
        }
        let result = resolve_stored_profile(&document, owner_user_id, provider, &resolved_id)?
            .public
            .clone();
        self.persist_locked(&document)?;
        Ok(project_usage_freshness(result))
    }

    pub fn ensure_profile_removable(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
        deletes_data: bool,
    ) -> Result<(), DaemonError> {
        let provider = normalize_provider(provider)?;
        let document = self.read_document()?;
        let index = resolved_profile_index(&document, owner_user_id, provider, profile_id)?;
        ensure_no_credential_dependents(&document, index, deletes_data)
    }

    pub fn ensure_managed_profile_deletable(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
        confirmation_profile_id: &str,
    ) -> Result<(), DaemonError> {
        let document = self.read_document()?;
        self.validate_managed_profile_delete(
            &document,
            owner_user_id,
            provider,
            profile_id,
            confirmation_profile_id,
        )?;
        Ok(())
    }

    fn validate_managed_profile_delete(
        &self,
        document: &RegistryDocument,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
        confirmation_profile_id: &str,
    ) -> Result<(&'static str, usize, PathBuf), DaemonError> {
        if profile_id != confirmation_profile_id {
            return Err(registry_error(
                "delete account profile",
                "destructive confirmation does not match profile id",
            ));
        }
        let provider = normalize_provider(provider)?;
        let index = resolved_profile_index(document, owner_user_id, provider, profile_id)?;
        let stored = &document.profiles[index];
        if stored.public.origin != ProviderAccountProfileOrigin::CharioxCreated {
            return Err(registry_error(
                "delete account profile",
                "only Chariox-created profile data can be deleted",
            ));
        }
        ensure_no_credential_dependents(document, index, true)?;
        let managed_root = self
            .path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("provider-accounts")
            .join(safe_path_component(owner_user_id))
            .join(provider)
            .join(&stored.public.profile_id);
        let expected_locator = ProviderAccountLocator::managed(provider, &managed_root)?;
        if stored.locator != expected_locator {
            return Err(registry_error(
                "delete account profile",
                "managed profile root does not match its registration",
            ));
        }
        Ok((provider, index, managed_root))
    }

    pub fn remove_registration(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<ProviderAccountProfile, DaemonError> {
        let provider = normalize_provider(provider)?;
        let mut document = self.write_document()?;
        let index = resolved_profile_index(&document, owner_user_id, provider, profile_id)?;
        ensure_no_credential_dependents(&document, index, false)?;
        let removed = take_registration(&mut document, owner_user_id, provider, index);
        self.persist_locked(&document)?;
        Ok(project_usage_freshness(removed.public))
    }

    pub fn delete_managed_profile_data(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
        confirmation_profile_id: &str,
    ) -> Result<ProviderAccountProfile, DaemonError> {
        let mut document = self.write_document()?;
        let (provider, index, managed_root) = self.validate_managed_profile_delete(
            &document,
            owner_user_id,
            provider,
            profile_id,
            confirmation_profile_id,
        )?;
        if path_entry_exists(&managed_root)? {
            remove_managed_root(&managed_root, &self.path)?;
        }
        let removed = document.profiles.remove(index);
        if removed.public.is_default {
            if let Some(next) = document.profiles.iter_mut().find(|profile| {
                profile.public.owner_user_id == owner_user_id && profile.public.provider == provider
            }) {
                next.public.is_default = true;
            }
        }
        self.persist_locked(&document)?;
        Ok(project_usage_freshness(removed.public))
    }

    #[cfg(test)]
    fn rollback_materialized_replica(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<ProviderAccountProfile, DaemonError> {
        self.rollback_materialized_replica_restoring_default(
            owner_user_id,
            provider,
            profile_id,
            None,
        )
    }

    pub fn reconcile_materialized_replica_rollback(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<(), DaemonError> {
        let provider = normalize_provider(provider)?;
        let profile_id = validate_profile_id(profile_id)?;
        let managed_root = self
            .path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("provider-accounts")
            .join(safe_path_component(owner_user_id))
            .join(provider)
            .join(profile_id);
        let rollback_root = materialized_replica_rollback_root(&managed_root);
        let (stored, pending_cleanup) = {
            let document = self.read_document()?;
            (
                document
                    .profiles
                    .iter()
                    .find(|stored| {
                        stored.public.owner_user_id == owner_user_id
                            && stored.public.provider == provider
                            && stored.public.profile_id == profile_id
                    })
                    .cloned(),
                document
                    .pending_replica_cleanup
                    .iter()
                    .find(|pending| {
                        pending.owner_user_id == owner_user_id
                            && pending.provider == provider
                            && pending.profile_id == profile_id
                    })
                    .cloned(),
            )
        };
        if !path_entry_exists(&rollback_root)? {
            if let Some(pending_cleanup) = pending_cleanup {
                #[cfg(unix)]
                {
                    let parent = managed_fs::ManagedProviderParent::open_if_exists(
                        &self.path,
                        &safe_path_component(owner_user_id),
                        provider,
                    )?;
                    if let Some(parent) = parent {
                        if parent.exists(profile_id)? {
                            if stored.is_some() {
                                return Err(registry_error(
                                    "recover materialized account rollback",
                                    "pending cleanup conflicts with an authoritative provider account",
                                ));
                            }
                            let expected_identity =
                                pending_cleanup.root_identity.ok_or_else(|| {
                                    registry_error(
                                        "recover materialized account rollback",
                                        "rollback cleanup identity is unavailable",
                                    )
                                })?;
                            parent.remove_matching(profile_id, expected_identity)?;
                            parent.sync()?;
                        }
                    }
                }
                #[cfg(not(unix))]
                if path_entry_exists(&managed_root)? {
                    // Remote replica rollback requires a pinned no-follow parent. Non-Unix
                    // managed hosts are not supported, so keep the cleanup record and fail closed.
                    return Err(registry_error(
                        "recover materialized account rollback",
                        "pending cleanup has an unresolved managed account root",
                    ));
                }
                self.clear_pending_replica_cleanup(owner_user_id, provider, profile_id)?;
            }
            if stored.as_ref().is_some_and(|profile| {
                profile.pending_native_validation && !profile.legacy_unpinned_replica
            }) {
                self.rollback_materialized_replica_restoring_default(
                    owner_user_id,
                    provider,
                    profile_id,
                    None,
                )?;
            }
            return Ok(());
        }
        if let Some(stored) = stored {
            if pending_cleanup.is_some()
                || !stored.materialized_replica
                || stored.managed_context_replica.is_some()
                || !stored.pending_native_validation
            {
                return Err(registry_error(
                    "recover materialized account rollback",
                    "rollback state conflicts with an authoritative provider account",
                ));
            }
            self.rollback_materialized_replica_restoring_default(
                owner_user_id,
                provider,
                profile_id,
                None,
            )?;
        } else {
            let pending_cleanup = pending_cleanup.ok_or_else(|| {
                registry_error(
                    "recover materialized account rollback",
                    "rollback cleanup identity is unavailable",
                )
            })?;
            if path_entry_exists(&managed_root)? {
                return Err(registry_error(
                    "recover materialized account rollback",
                    "materialized account profile and rollback state both exist",
                ));
            }
            #[cfg(unix)]
            {
                let expected_identity = pending_cleanup.root_identity.ok_or_else(|| {
                    registry_error(
                        "recover materialized account rollback",
                        "rollback cleanup identity is unavailable",
                    )
                })?;
                let parent = managed_fs::ManagedProviderParent::open(
                    &self.path,
                    &safe_path_component(owner_user_id),
                    provider,
                )?;
                let name = rollback_root
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or_else(|| {
                        registry_error(
                            "recover materialized account rollback",
                            "invalid rollback path",
                        )
                    })?;
                parent.remove_matching(name, expected_identity)?;
                parent.sync()?;
            }
            #[cfg(not(unix))]
            {
                remove_managed_root(&rollback_root, &self.path)?;
                if let Some(parent) = rollback_root.parent() {
                    sync_directory(parent)?;
                }
            }
            self.clear_pending_replica_cleanup(owner_user_id, provider, profile_id)?;
        }
        Ok(())
    }

    fn clear_pending_replica_cleanup(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<(), DaemonError> {
        let mut document = self.write_document()?;
        let previous = document.clone();
        document.pending_replica_cleanup.retain(|pending| {
            pending.owner_user_id != owner_user_id
                || pending.provider != provider
                || pending.profile_id != profile_id
        });
        if document.pending_replica_cleanup.len() != previous.pending_replica_cleanup.len() {
            if let Err(error) = self.persist_locked(&document) {
                *document = previous;
                self.persist_locked(&document)?;
                return Err(error);
            }
        }
        Ok(())
    }

    pub fn rollback_materialized_replica_restoring_default(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
        previous_default_profile_id: Option<&str>,
    ) -> Result<ProviderAccountProfile, DaemonError> {
        let provider = normalize_provider(provider)?;
        let profile_id = validate_profile_id(profile_id)?;
        let managed_root = self
            .path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("provider-accounts")
            .join(safe_path_component(owner_user_id))
            .join(provider)
            .join(profile_id);
        let rollback_root = materialized_replica_rollback_root(&managed_root);
        let expected_locator = ProviderAccountLocator::managed(provider, &managed_root)?;
        let mut document = self.write_document()?;
        let index = resolved_profile_index(&document, owner_user_id, provider, profile_id)?;
        let stored = &document.profiles[index];
        if !stored.materialized_replica
            || stored.managed_context_replica.is_some()
            || stored.public.origin != ProviderAccountProfileOrigin::CharioxCreated
            || !stored.pending_native_validation
            || stored.locator != expected_locator
        {
            return Err(registry_error(
                "roll back materialized account profile",
                "refusing to roll back an authoritative, authenticated, or managed-context provider account",
            ));
        }
        #[cfg(unix)]
        let expected_root_identity = stored.replica_root_identity.ok_or_else(|| {
            registry_error(
                "roll back materialized account profile",
                "materialized account root identity is unavailable",
            )
        })?;
        if document.pending_replica_cleanup.iter().any(|pending| {
            pending.owner_user_id == owner_user_id
                && pending.provider == provider
                && pending.profile_id == profile_id
        }) {
            return Err(registry_error(
                "roll back materialized account profile",
                "rollback cleanup is already pending",
            ));
        }
        let pending_cleanup = PendingReplicaCleanup {
            owner_user_id: owner_user_id.to_string(),
            provider: provider.to_string(),
            profile_id: profile_id.to_string(),
            root_identity: stored.replica_root_identity,
        };
        let previous_default_profile_id = previous_default_profile_id
            .or(stored.replica_previous_default_profile_id.as_deref())
            .map(validate_profile_id)
            .transpose()?
            .map(str::to_string);
        if stored.public.is_default {
            if let Some(previous_default_profile_id) = previous_default_profile_id.as_deref() {
                if previous_default_profile_id == profile_id
                    || !document.profiles.iter().any(|profile| {
                        profile.public.owner_user_id == owner_user_id
                            && profile.public.provider == provider
                            && profile.public.profile_id == previous_default_profile_id
                    })
                {
                    return Err(registry_error(
                        "roll back materialized account profile",
                        "previous default provider account is unavailable",
                    ));
                }
            }
        }

        #[cfg(unix)]
        let managed_parent = managed_fs::ManagedProviderParent::open_if_exists(
            &self.path,
            &safe_path_component(owner_user_id),
            provider,
        )?;
        #[cfg(unix)]
        let rollback_name = rollback_root
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| {
                registry_error(
                    "roll back materialized account profile",
                    "invalid rollback path",
                )
            })?;
        #[cfg(unix)]
        let managed_root_exists = managed_parent
            .as_ref()
            .map(|parent| parent.exists(profile_id))
            .transpose()?
            .unwrap_or(false);
        #[cfg(not(unix))]
        let managed_root_exists = path_entry_exists(&managed_root)?;
        #[cfg(unix)]
        let rollback_root_exists = managed_parent
            .as_ref()
            .map(|parent| parent.exists(rollback_name))
            .transpose()?
            .unwrap_or(false);
        #[cfg(not(unix))]
        let rollback_root_exists = path_entry_exists(&rollback_root)?;
        if managed_root_exists && rollback_root_exists {
            return Err(registry_error(
                "roll back materialized account profile",
                "materialized account profile and rollback state both exist",
            ));
        }
        let root_missing = !managed_root_exists && !rollback_root_exists;
        if root_missing && !stored.pending_native_validation {
            return Err(registry_error(
                "roll back materialized account profile",
                "materialized account profile data is missing",
            ));
        }
        if rollback_root_exists {
            #[cfg(unix)]
            require_replica_root_identity(
                managed_parent
                    .as_ref()
                    .expect("existing rollback root has a parent"),
                rollback_name,
                expected_root_identity,
            )?;
            #[cfg(not(unix))]
            validate_managed_directory(
                &rollback_root,
                "inspect materialized account profile rollback",
            )?;
        } else if managed_root_exists {
            #[cfg(unix)]
            {
                let managed_parent = managed_parent
                    .as_ref()
                    .expect("existing materialized root has a parent");
                require_replica_root_identity(managed_parent, profile_id, expected_root_identity)?;
                managed_parent.rename(profile_id, rollback_name)?;
                require_replica_root_identity(
                    managed_parent,
                    rollback_name,
                    expected_root_identity,
                )?;
                #[cfg(any(test, feature = "test-support"))]
                if FAIL_REPLICA_ROLLBACK_STAGING_SYNC_ONCE.with(|fail| fail.replace(false)) {
                    return Err(registry_error(
                        "sync materialized account rollback directory",
                        "injected staging sync failure",
                    ));
                }
                managed_parent.sync()?;
            }
            #[cfg(not(unix))]
            {
                validate_managed_directory(
                    &managed_root,
                    "roll back materialized account profile",
                )?;
                fs::rename(&managed_root, &rollback_root)
                    .map_err(registry_io("roll back materialized account profile"))?;
                sync_directory(managed_root.parent().unwrap_or_else(|| Path::new(".")))?;
            }
        }

        let original_document = document.clone();
        let removed = document.profiles.remove(index);
        document.pending_replica_cleanup.push(pending_cleanup);
        if removed.public.is_default {
            if let Some(previous_default_profile_id) = previous_default_profile_id.as_deref() {
                let previous_default = document
                    .profiles
                    .iter_mut()
                    .find(|profile| {
                        profile.public.owner_user_id == owner_user_id
                            && profile.public.provider == provider
                            && profile.public.profile_id == previous_default_profile_id
                    })
                    .expect("previous default was validated while the registry lock was held");
                previous_default.public.is_default = true;
            }
        }
        if let Err(error) = self.persist_locked(&document) {
            *document = original_document;
            let registry_restore_error = self.persist_locked(&document).err();
            #[cfg(unix)]
            let root_restore_error = (!root_missing)
                .then(|| {
                    let managed_parent = managed_parent
                        .as_ref()
                        .expect("staged materialized root has a parent");
                    require_replica_root_identity(
                        managed_parent,
                        rollback_name,
                        expected_root_identity,
                    )
                    .and_then(|_| managed_parent.rename(rollback_name, profile_id))
                    .and_then(|_| managed_parent.sync())
                    .err()
                })
                .flatten();
            #[cfg(not(unix))]
            let root_restore_error = (!root_missing)
                .then(|| {
                    fs::rename(&rollback_root, &managed_root)
                        .map_err(registry_io(
                            "restore materialized account profile after registry failure",
                        ))
                        .and_then(|_| {
                            sync_directory(managed_root.parent().unwrap_or_else(|| Path::new(".")))
                        })
                        .err()
                })
                .flatten();
            if registry_restore_error.is_some() || root_restore_error.is_some() {
                return Err(registry_error(
                    "roll back materialized account profile",
                    format!(
                        "{error}; registry restore: {}; account root restore: {}",
                        registry_restore_error
                            .map(|error| error.to_string())
                            .unwrap_or_else(|| "ok".to_string()),
                        root_restore_error
                            .map(|error| error.to_string())
                            .unwrap_or_else(|| "ok".to_string()),
                    ),
                ));
            }
            return Err(error);
        }
        #[cfg(any(test, feature = "test-support"))]
        if FAIL_REPLICA_ROLLBACK_CLEANUP_ONCE.with(|fail| fail.replace(false)) {
            return Err(registry_error(
                "clean materialized account rollback directory",
                "injected cleanup failure",
            ));
        }
        #[cfg(unix)]
        if !root_missing {
            let managed_parent = managed_parent
                .as_ref()
                .expect("staged materialized root has a parent");
            managed_parent.remove_matching(rollback_name, expected_root_identity)?;
            managed_parent.sync()?;
        }
        #[cfg(not(unix))]
        if !root_missing {
            remove_managed_root(&rollback_root, &self.path)?;
            if let Some(parent) = rollback_root.parent() {
                sync_directory(parent)?;
            }
        }
        drop(document);
        self.clear_pending_replica_cleanup(owner_user_id, provider, profile_id)?;
        Ok(project_usage_freshness(removed.public))
    }

    /// Asks OpenCode for its newest sign-ins before an export reads the file. The program runs
    /// outside the registry's lock.
    fn refresh_sign_ins_for_export(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<(), DaemonError> {
        if provider != "opencode" {
            return Ok(());
        }
        let environment = {
            let document = self.read_document()?;
            resolve_stored_profile(&document, owner_user_id, provider, profile_id)?
                .locator
                .environment()
        };
        crate::provider::refresh_used_opencode_sign_ins(&environment)
    }

    pub fn export_materialization(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<ProviderAccountMaterialization, DaemonError> {
        let provider = normalize_provider(provider)?;
        self.refresh_sign_ins_for_export(owner_user_id, provider, profile_id)?;
        // One read of the registry: a second read_document() while this guard is held deadlocks
        // the kernel as soon as a writer queues between the two (std's RwLock prefers writers).
        let (profile, mut files, credential_source) = {
            let document = self.read_document()?;
            let stored = resolve_stored_profile(&document, owner_user_id, provider, profile_id)?;
            let credential_source = (provider == "claude")
                .then(|| {
                    account_copy::credential_source_in_document(
                        &document,
                        owner_user_id,
                        provider,
                        profile_id,
                    )
                    .map(|source| source.public.profile_id.clone())
                })
                .transpose()?;
            let profile = ProviderAccountReplicaMetadata {
                provider_account_id: stored.provider_account_id.clone(),
                owner_user_id: stored.public.owner_user_id.clone(),
                provider: stored.public.provider.clone(),
                profile_id: stored.public.profile_id.clone(),
                label: stored.public.label.clone(),
                origin: stored.public.origin,
                is_default: stored.public.is_default,
            };
            (
                profile,
                materialization_files(&stored.locator)?,
                credential_source,
            )
        };
        // Row 274: a Claude login held as a Vault setup token is the one that crosses to another
        // machine (the launch carries it). The native refresh credential beside it never does.
        if let Some(source) = credential_source {
            if crate::provider::provider_account_credential_uses_vault(
                owner_user_id,
                provider,
                &source,
            )? {
                files.retain(|file| file.relative_path != ".credentials.json");
            }
        }
        Ok(ProviderAccountMaterialization {
            profile,
            files,
            generated_at_ms: crate::session::unix_epoch_ms(),
        })
    }

    pub fn materialize_deployment_profile(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
        label: &str,
        is_default: bool,
        source_home: &Path,
    ) -> Result<ProviderAccountProfile, DaemonError> {
        let provider = normalize_provider(provider)?;
        let profile_id = validate_profile_id(profile_id)?;
        if let Some(profile) = self
            .find(owner_user_id, provider, profile_id)?
            .filter(|profile| profile.profile_id == profile_id)
        {
            return Ok(profile);
        }
        let locator = ProviderAccountLocator::home_relative(provider, source_home)?;
        let mut files = materialization_files(&locator)?;
        let credential_path = if provider == "claude" {
            ".credentials.json"
        } else {
            native_login_relative_paths(provider)
                .and_then(|paths| paths.first().copied())
                .ok_or_else(|| unsupported_provider(provider))?
        };
        if provider == "opencode" && !materialization_has_file(&files, credential_path) {
            use base64::Engine as _;
            let data_home = source_home.join(".local/share");
            if let Some(contents) = crate::provider::opencode_sign_ins_of_home(&data_home)? {
                files.push(ProviderAccountMaterializationFile {
                    relative_path: credential_path.to_string(),
                    contents_base64: base64::engine::general_purpose::STANDARD.encode(contents),
                });
            }
        }
        require_materialization_file(&files, credential_path, provider, profile_id)?;
        self.materialize_replica(
            owner_user_id,
            &ProviderAccountMaterialization {
                profile: ProviderAccountReplicaMetadata {
                    provider_account_id: locator.claude_account_id(),
                    owner_user_id: owner_user_id.to_string(),
                    provider: provider.to_string(),
                    profile_id: profile_id.to_string(),
                    label: label.trim().to_string(),
                    origin: ProviderAccountProfileOrigin::Linked,
                    is_default,
                },
                files,
                generated_at_ms: crate::session::unix_epoch_ms(),
            },
        )
    }

    pub fn export_managed_context_materialization(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<ProviderAccountMaterialization, DaemonError> {
        self.export_managed_context_materialization_checked(owner_user_id, provider, profile_id)
            .map_err(AccountMaterializationExportError::into_daemon_error)
    }

    pub fn export_managed_context_materialization_checked(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<ProviderAccountMaterialization, AccountMaterializationExportError> {
        let provider =
            normalize_provider(provider).map_err(AccountMaterializationExportError::Other)?;
        self.refresh_sign_ins_for_export(owner_user_id, provider, profile_id)
            .map_err(AccountMaterializationExportError::Other)?;
        let document = self
            .read_document()
            .map_err(AccountMaterializationExportError::Other)?;
        let stored = resolve_stored_profile(&document, owner_user_id, provider, profile_id)
            .map_err(AccountMaterializationExportError::Other)?;
        let mut files = Vec::new();
        match &stored.locator {
            ProviderAccountLocator::Claude { .. } => {
                // #457: Claude accounts travel to rented machines only as a Vault setup token,
                // never as a full login file (.credentials.json or macOS Keychain).
                return Err(AccountMaterializationExportError::Other(registry_error(
                    "export managed context provider account",
                    format!(
                        "selected {provider} provider account `{profile_id}` has no transferable credentials; create a Claude setup token in Provider Accounts first"
                    ),
                )));
            }
            locator => {
                let paths = collect_native_login_files_bounded_checked(
                    locator,
                    provider,
                    MAX_MANAGED_CONTEXT_MATERIALIZATION_BYTES,
                    &mut files,
                )?;
                require_managed_materialization_file(&files, paths[0], provider, profile_id)
                    .map_err(AccountMaterializationExportError::Other)?;
            }
        }
        files.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
        Ok(ProviderAccountMaterialization {
            profile: ProviderAccountReplicaMetadata {
                provider_account_id: stored.provider_account_id.clone(),
                owner_user_id: stored.public.owner_user_id.clone(),
                provider: stored.public.provider.clone(),
                profile_id: stored.public.profile_id.clone(),
                label: stored.public.label.clone(),
                origin: stored.public.origin,
                is_default: stored.public.is_default,
            },
            files,
            generated_at_ms: crate::session::unix_epoch_ms(),
        })
    }

    pub fn materialize_replica(
        &self,
        owner_user_id: &str,
        materialization: &ProviderAccountMaterialization,
    ) -> Result<ProviderAccountProfile, DaemonError> {
        self.materialize_replica_internal(owner_user_id, materialization, None, false)
            .map(|(profile, _)| profile)
    }

    pub fn materialize_replica_with_rollback_state(
        &self,
        owner_user_id: &str,
        materialization: &ProviderAccountMaterialization,
    ) -> Result<(ProviderAccountProfile, Option<String>), DaemonError> {
        self.materialize_replica_internal(owner_user_id, materialization, None, true)
    }

    pub fn mark_materialized_replica_validated(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<(), DaemonError> {
        let provider = normalize_provider(provider)?;
        let profile_id = validate_profile_id(profile_id)?;
        let mut document = self.write_document()?;
        let index = resolved_profile_index(&document, owner_user_id, provider, profile_id)?;
        let stored = &document.profiles[index];
        if !stored.materialized_replica || stored.managed_context_replica.is_some() {
            return Err(registry_error(
                "validate materialized account profile",
                "profile is not a remote materialized replica",
            ));
        }
        if !stored.pending_native_validation {
            return Ok(());
        }
        if provider != "claude"
            && stored.public.auth_state != ProviderAccountAuthState::Authenticated
            && !(provider == "codex" && codex_locator_has_no_credentials(&stored.locator)?)
            && !(stored.public.auth_state == ProviderAccountAuthState::NotConfigured
                && opencode_locator_has_no_credentials(&stored.locator)?)
        {
            return Err(registry_error(
                "validate materialized account profile",
                "provider-native authentication has not succeeded",
            ));
        }
        #[cfg(unix)]
        {
            let parent = managed_fs::ManagedProviderParent::open(
                &self.path,
                &safe_path_component(owner_user_id),
                provider,
            )?;
            let expected_identity = stored.replica_root_identity.ok_or_else(|| {
                registry_error(
                    "validate materialized account profile",
                    "materialized account root identity is unavailable",
                )
            })?;
            require_replica_root_identity(&parent, profile_id, expected_identity)?;
        }
        #[cfg(not(unix))]
        return Err(registry_error(
            "validate materialized account profile",
            "remote replica validation requires a supported Unix managed host",
        ));

        let original = document.clone();
        document.profiles[index].pending_native_validation = false;
        if let Err(error) = self.persist_locked(&document) {
            *document = original;
            return Err(error);
        }
        Ok(())
    }

    /// An account made here whose sign-in never worked and that holds no credential: no agent can
    /// have run on it. An account that worked once, or of which that is not known, is none.
    pub fn is_failed_sign_in_trial(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<bool, DaemonError> {
        let provider = normalize_provider(provider)?;
        let stored = {
            let document = self.read_document()?;
            resolve_stored_profile(&document, owner_user_id, provider, profile_id)?.clone()
        };
        let public = &stored.public;
        let never_signed_in = match public.auth_state {
            ProviderAccountAuthState::NotConfigured
            | ProviderAccountAuthState::Unknown
            | ProviderAccountAuthState::Error => stored.signed_in_once != Some(true),
            ProviderAccountAuthState::Authenticated | ProviderAccountAuthState::Expired => false,
        };
        Ok(never_signed_in
            && public.origin == ProviderAccountProfileOrigin::CharioxCreated
            && !stored.materialized_replica
            && public.identity_summary.is_none()
            && public.plan.is_none()
            && !public
                .services
                .iter()
                .any(|service| service.auth_state == ProviderAccountAuthState::Authenticated)
            && !crate::provider::provider_account_credential_registered(
                owner_user_id,
                provider,
                &public.profile_id,
            )?)
    }

    /// A lease replica of a home Claude account carries no credential file:
    /// the worker refuses one and the home supplies its token to every launch.
    /// A deployment replica must carry one and validate it first.
    fn is_home_token_claude_replica(
        &self,
        owner_user_id: &str,
        profile_id: &str,
    ) -> Result<bool, DaemonError> {
        {
            let document = self.read_document()?;
            let stored = resolve_stored_profile(&document, owner_user_id, "claude", profile_id)?;
            if !stored.materialized_replica || stored.managed_context_replica.is_some() {
                return Ok(false);
            }
        }
        let environment = self.resolve_environment(owner_user_id, "claude", profile_id)?;
        Ok(environment
            .get("CLAUDE_CONFIG_DIR")
            .is_some_and(|dir| !Path::new(dir).join(".credentials.json").exists()))
    }

    pub fn is_legacy_unpinned_replica(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<bool, DaemonError> {
        let provider = normalize_provider(provider)?;
        let document = self.read_document()?;
        Ok(
            resolve_stored_profile(&document, owner_user_id, provider, profile_id)?
                .legacy_unpinned_replica,
        )
    }

    pub fn opencode_profile_has_no_credentials(
        &self,
        owner_user_id: &str,
        profile_id: &str,
    ) -> Result<bool, DaemonError> {
        let document = self.read_document()?;
        let stored = resolve_stored_profile(&document, owner_user_id, "opencode", profile_id)?;
        opencode_locator_has_no_credentials(&stored.locator)
    }

    #[cfg(unix)]
    pub fn legacy_replica_root_identity(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<Option<(u64, u64)>, DaemonError> {
        let provider = normalize_provider(provider)?;
        let profile_id = validate_profile_id(profile_id)?;
        if !self.is_legacy_unpinned_replica(owner_user_id, provider, profile_id)? {
            return Err(registry_error(
                "inspect legacy account profile",
                "profile is not an unpinned legacy replica",
            ));
        }
        let Some(parent) = managed_fs::ManagedProviderParent::open_if_exists(
            &self.path,
            &safe_path_component(owner_user_id),
            provider,
        )?
        else {
            return Ok(None);
        };
        if !parent.exists(profile_id)? {
            return Ok(None);
        }
        parent.identity(profile_id).map(Some)
    }

    #[cfg(not(unix))]
    pub fn legacy_replica_root_identity(
        &self,
        _owner_user_id: &str,
        _provider: &str,
        _profile_id: &str,
    ) -> Result<Option<(u64, u64)>, DaemonError> {
        Err(registry_error(
            "inspect legacy account profile",
            "remote replica validation requires a supported Unix managed host",
        ))
    }

    #[cfg(unix)]
    pub fn pin_validated_legacy_replica(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
        observed_identity: (u64, u64),
    ) -> Result<(), DaemonError> {
        let provider = normalize_provider(provider)?;
        let profile_id = validate_profile_id(profile_id)?;
        let mut document = self.write_document()?;
        let index = resolved_profile_index(&document, owner_user_id, provider, profile_id)?;
        let stored = &document.profiles[index];
        if !stored.legacy_unpinned_replica {
            return Ok(());
        }
        if stored.public.auth_state != ProviderAccountAuthState::Authenticated {
            return Err(registry_error(
                "validate legacy account profile",
                "provider-native authentication has not succeeded",
            ));
        }
        let expected_root = self
            .path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("provider-accounts")
            .join(safe_path_component(owner_user_id))
            .join(provider)
            .join(profile_id);
        if stored.locator != ProviderAccountLocator::managed(provider, &expected_root)? {
            return Err(registry_error(
                "validate legacy account profile",
                "legacy account locator does not match its managed root",
            ));
        }
        let parent = managed_fs::ManagedProviderParent::open(
            &self.path,
            &safe_path_component(owner_user_id),
            provider,
        )?;
        require_replica_root_identity(&parent, profile_id, observed_identity)?;
        let original = document.clone();
        document.profiles[index].replica_root_identity = Some(observed_identity);
        document.profiles[index].pending_native_validation = false;
        document.profiles[index].legacy_unpinned_replica = false;
        if let Err(error) = self.persist_locked(&document) {
            *document = original;
            return Err(error);
        }
        Ok(())
    }

    #[cfg(not(unix))]
    pub fn pin_validated_legacy_replica(
        &self,
        _owner_user_id: &str,
        _provider: &str,
        _profile_id: &str,
        _observed_identity: (u64, u64),
    ) -> Result<(), DaemonError> {
        Err(registry_error(
            "validate legacy account profile",
            "remote replica validation requires a supported Unix managed host",
        ))
    }

    #[cfg(unix)]
    pub fn retain_failed_legacy_replica(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
        observed_identity: Option<(u64, u64)>,
    ) -> Result<Option<PathBuf>, DaemonError> {
        let provider = normalize_provider(provider)?;
        let profile_id = validate_profile_id(profile_id)?;
        let managed_root = self
            .path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("provider-accounts")
            .join(safe_path_component(owner_user_id))
            .join(provider)
            .join(profile_id);
        let expected_locator = ProviderAccountLocator::managed(provider, &managed_root)?;
        let mut document = self.write_document()?;
        let index = resolved_profile_index(&document, owner_user_id, provider, profile_id)?;
        let stored = &document.profiles[index];
        if !stored.legacy_unpinned_replica
            || !stored.materialized_replica
            || stored.managed_context_replica.is_some()
            || stored.public.origin != ProviderAccountProfileOrigin::CharioxCreated
            || stored.public.auth_state == ProviderAccountAuthState::Authenticated
            || stored.locator != expected_locator
        {
            return Err(registry_error(
                "retain failed legacy account profile",
                "refusing to replace an authoritative or authenticated worker account",
            ));
        }
        let parent = managed_fs::ManagedProviderParent::open_if_exists(
            &self.path,
            &safe_path_component(owner_user_id),
            provider,
        )?;
        let retained = match (parent, observed_identity) {
            (Some(parent), Some(identity)) => {
                require_replica_root_identity(&parent, profile_id, identity)?;
                let retained_root = unique_sibling_path(&managed_root, "legacy-retained");
                let retained_name = retained_root
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or_else(|| {
                        registry_error(
                            "retain failed legacy account profile",
                            "invalid retained path",
                        )
                    })?;
                if parent.exists(retained_name)? {
                    return Err(registry_error(
                        "retain failed legacy account profile",
                        "retained account path is occupied",
                    ));
                }
                parent.rename(profile_id, retained_name)?;
                require_replica_root_identity(&parent, retained_name, identity)?;
                parent.sync()?;
                Some((retained_root, identity, parent))
            }
            (Some(parent), None) if parent.exists(profile_id)? => {
                return Err(registry_error(
                    "retain failed legacy account profile",
                    "legacy account root appeared after authentication observation",
                ));
            }
            (None, Some(_)) => {
                return Err(registry_error(
                    "retain failed legacy account profile",
                    "legacy account root disappeared after authentication observation",
                ));
            }
            _ => None,
        };
        let original = document.clone();
        let removed = document.profiles.remove(index);
        if removed.public.is_default {
            if let Some(next) = document.profiles.iter_mut().find(|profile| {
                profile.public.owner_user_id == owner_user_id && profile.public.provider == provider
            }) {
                next.public.is_default = true;
            }
        }
        if let Err(error) = self.persist_locked(&document) {
            *document = original;
            let registry_restore_error = self.persist_locked(&document).err();
            let root_restore_error = retained.as_ref().and_then(|(root, identity, parent)| {
                let name = root.file_name()?.to_str()?;
                require_replica_root_identity(parent, name, *identity)
                    .and_then(|_| {
                        if parent.exists(profile_id)? {
                            return Err(registry_error(
                                "restore legacy account profile",
                                "original account path is occupied",
                            ));
                        }
                        parent.rename(name, profile_id)?;
                        parent.sync()
                    })
                    .err()
            });
            if registry_restore_error.is_some() || root_restore_error.is_some() {
                return Err(registry_error(
                    "retain failed legacy account profile",
                    format!(
                        "{error}; registry restore: {}; account root restore: {}",
                        registry_restore_error
                            .map(|error| error.to_string())
                            .unwrap_or_else(|| "ok".to_string()),
                        root_restore_error
                            .map(|error| error.to_string())
                            .unwrap_or_else(|| "ok".to_string()),
                    ),
                ));
            }
            return Err(error);
        }
        Ok(retained.map(|(root, _, _)| root))
    }

    #[cfg(not(unix))]
    pub fn retain_failed_legacy_replica(
        &self,
        _owner_user_id: &str,
        _provider: &str,
        _profile_id: &str,
        _observed_identity: Option<(u64, u64)>,
    ) -> Result<Option<PathBuf>, DaemonError> {
        Err(registry_error(
            "retain failed legacy account profile",
            "remote replica recovery requires a supported Unix managed host",
        ))
    }

    pub fn materialize_managed_context_replica(
        &self,
        owner_user_id: &str,
        context_id: &str,
        package_sha256: &str,
        materialization: &ProviderAccountMaterialization,
    ) -> Result<ManagedContextProviderAccountReceipt, DaemonError> {
        if normalize_provider(&materialization.profile.provider)? == "claude" {
            return Err(registry_error(
                "materialize managed context provider account",
                "Claude accounts transfer to rented machines only via a Vault setup token",
            ));
        }
        let materialization_sha256 = provider_account_materialization_sha256(materialization)?;
        let mut target_materialization = materialization.clone();
        if materialization.profile.is_default {
            target_materialization.profile.profile_id = self
                .get(owner_user_id, &materialization.profile.provider, "default")?
                .profile_id;
        }
        let (profile, _) = self.materialize_replica_internal(
            owner_user_id,
            &target_materialization,
            Some(ManagedContextReplicaIntent {
                context_id,
                package_sha256,
                materialization_sha256: &materialization_sha256,
            }),
            false,
        )?;
        Ok(ManagedContextProviderAccountReceipt {
            context_id: context_id.to_string(),
            package_sha256: package_sha256.to_string(),
            materialization_sha256,
            provider: profile.provider,
            profile_id: profile.profile_id,
        })
    }

    /// Remembers which account of which kernel the managed-context transfer installed as `receipt`'s profile.
    pub fn record_transfer_origin(
        &self,
        owner_user_id: &str,
        receipt: &ManagedContextProviderAccountReceipt,
        source_kernel_id: &str,
        source_profile_id: &str,
    ) -> Result<(), DaemonError> {
        let mut document = self.write_document()?;
        let original = document.clone();
        let Some(stored) = document.profiles.iter_mut().find(|stored| {
            stored.public.owner_user_id == owner_user_id
                && stored.public.provider == receipt.provider
                && stored.public.profile_id == receipt.profile_id
        }) else {
            return Err(registry_error(
                "record transferred account origin",
                "the transferred account profile is missing",
            ));
        };
        stored.transferred_from = Some(TransferredAccountOrigin {
            source_kernel_id: source_kernel_id.to_string(),
            source_profile_id: source_profile_id.to_string(),
            source_account_label: None,
            source_machine_label: None,
        });
        if let Err(error) = self.persist_locked(&document) {
            *document = original;
            return Err(error);
        }
        Ok(())
    }

    /// The profile a managed-context transfer or an account copy installed from `source_profile_id` of `source_kernel_id`, if it is still here.
    pub fn transferred_profile(
        &self,
        owner_user_id: &str,
        provider: &str,
        source_kernel_id: &str,
        source_profile_id: &str,
    ) -> Result<Option<ProviderAccountProfile>, DaemonError> {
        let provider = normalize_provider(provider)?;
        Ok(self
            .read_document()?
            .profiles
            .iter()
            .find(|stored| {
                stored.public.owner_user_id == owner_user_id
                    && stored.public.provider == provider
                    && stored.transferred_from.as_ref().is_some_and(|origin| {
                        origin.source_kernel_id == source_kernel_id
                            && origin.source_profile_id == source_profile_id
                    })
            })
            .map(|stored| stored.public.clone()))
    }

    /// Whether `profile_id` of `owner_user_id` is a login a managed-context transfer or an account copy installed here.
    pub fn is_transferred_profile(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
    ) -> Result<bool, DaemonError> {
        let provider = normalize_provider(provider)?;
        let document = self.read_document()?;
        Ok(
            find_stored_profile(&document, owner_user_id, provider, profile_id)
                .is_some_and(|stored| stored.transferred_from.is_some()),
        )
    }

    fn materialize_replica_internal(
        &self,
        owner_user_id: &str,
        materialization: &ProviderAccountMaterialization,
        managed_context: Option<ManagedContextReplicaIntent<'_>>,
        pending_native_validation: bool,
    ) -> Result<(ProviderAccountProfile, Option<String>), DaemonError> {
        if materialization.profile.owner_user_id != owner_user_id {
            return Err(registry_error(
                "materialize account profile",
                "materialization owner does not match the execution lease owner",
            ));
        }
        let provider = normalize_provider(&materialization.profile.provider)?;
        let provider_account_id =
            identity::imported_claude_account_id(provider, &materialization.profile)?;
        let profile_id = validate_profile_id(&materialization.profile.profile_id)?;
        let allowed: &[&str] = if provider == "claude" {
            &[".credentials.json"]
        } else {
            native_login_relative_paths(provider).ok_or_else(|| unsupported_provider(provider))?
        };
        if materialization
            .files
            .iter()
            .any(|file| !allowed.contains(&file.relative_path.as_str()))
        {
            return Err(registry_error(
                "materialize account profile",
                "MP-08 / MP-10: provider homes transfer credentials only",
            ));
        }
        if managed_context.is_some() {
            validate_managed_context_materialization_shape(provider, materialization)?;
        }
        let managed_root = self
            .path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("provider-accounts")
            .join(safe_path_component(owner_user_id))
            .join(provider)
            .join(profile_id);
        let managed_parent = managed_root.parent().ok_or_else(|| {
            registry_error(
                "materialize account profile",
                "managed account profile has no parent directory",
            )
        })?;
        crate::private_directory::create(managed_parent)
            .map_err(registry_io("materialize account profile"))?;
        if managed_context.is_none() {
            self.reconcile_materialized_replica_rollback(owner_user_id, provider, profile_id)?;
        }
        let staging_root = managed_context
            .map(|intent| managed_context_staging_root(&managed_root, intent))
            .unwrap_or_else(|| unique_sibling_path(&managed_root, "stage"));
        if managed_context.is_some() {
            cleanup_managed_context_work_root(&staging_root, &self.path)?;
        }
        let locator = ProviderAccountLocator::managed(provider, &managed_root)?;
        let staging_locator = ProviderAccountLocator::managed(provider, &staging_root)?;
        let mut decoded_files = Vec::with_capacity(materialization.files.len());
        let mut decoded_bytes = 0usize;
        for file in &materialization.files {
            let contents = base64::engine::general_purpose::STANDARD
                .decode(&file.contents_base64)
                .map_err(|error| {
                    registry_error("materialize account profile", error.to_string())
                })?;
            decoded_bytes = decoded_bytes.saturating_add(contents.len());
            let maximum_bytes = if managed_context.is_some() {
                MAX_MANAGED_CONTEXT_MATERIALIZATION_BYTES
            } else {
                MAX_MATERIALIZATION_BYTES
            };
            if decoded_bytes > maximum_bytes {
                return Err(registry_error(
                    "materialize account profile",
                    "provider account materialization exceeds its safety limit",
                ));
            }
            let destination = materialization_destination(&staging_locator, &file.relative_path)?;
            if decoded_files
                .iter()
                .any(|(existing, _)| existing == &destination)
            {
                return Err(registry_error(
                    "materialize account profile",
                    "provider account materialization contains a duplicate path",
                ));
            }
            decoded_files.push((destination, contents));
        }

        let stage_result = (|| {
            create_private_roots(&staging_locator)?;
            for (destination, contents) in &decoded_files {
                atomic_write_private(destination, contents)?;
            }
            if let ProviderAccountLocator::Codex { codex_home } = &staging_locator {
                enforce_codex_file_credentials(codex_home)?;
            }
            sync_private_tree(&staging_root)
        })();
        if let Err(error) = stage_result {
            let _ = fs::remove_dir_all(&staging_root);
            return Err(error);
        }

        let mut document = match self.write_document() {
            Ok(document) => document,
            Err(error) => {
                let _ = fs::remove_dir_all(&staging_root);
                return Err(error);
            }
        };
        if let Err(error) = document.check_removal(owner_user_id, provider, profile_id) {
            let _ = fs::remove_dir_all(&staging_root);
            return Err(error);
        }
        let original_document = document.clone();
        let existing_profile = document.profiles.iter().find(|stored| {
            stored.public.owner_user_id == owner_user_id
                && stored.public.provider == provider
                && stored.public.profile_id == profile_id
        });
        if let (Some(intent), Some(stored)) = (managed_context, existing_profile) {
            if stored
                .managed_context_replica
                .as_ref()
                .is_some_and(|binding| binding.matches(intent))
            {
                let _ = fs::remove_dir_all(&staging_root);
                return Ok((stored.public.clone(), None));
            }
        }
        // No profile holds this import's copy, so a rollback of this same import already took
        // its profile away; files left under the rollback name mean that rollback could not
        // delete them. Finish it before publishing again: a publication beside them would make
        // every later rollback of this import refuse, and each retry fail the same way.
        if let Some(intent) = managed_context {
            let unfinished_rollback = managed_context_sibling_root(
                &managed_root,
                "rollback",
                intent.context_id,
                intent.package_sha256,
                intent.materialization_sha256,
            );
            if let Err(error) =
                cleanup_managed_context_rollback_root(&unfinished_rollback, &self.path)
            {
                let _ = fs::remove_dir_all(&staging_root);
                return Err(error);
            }
        }
        let replace_existing_replica = match existing_profile {
            Some(stored)
                if managed_context.is_some()
                    && managed_context_default_can_be_replaced(stored, materialization) =>
            {
                true
            }
            Some(stored) if managed_context.is_some() => {
                let _ = fs::remove_dir_all(&staging_root);
                return Err(registry_error(
                    "materialize managed account profile",
                    if stored.managed_context_replica.is_some() {
                        "provider account is already bound to another managed context"
                    } else {
                        "refusing to replace an existing provider account profile"
                    },
                ));
            }
            Some(stored) if !stored.materialized_replica => {
                let _ = fs::remove_dir_all(&staging_root);
                return Err(registry_error(
                    "materialize account profile",
                    "refusing to replace an authoritative local account profile",
                ));
            }
            Some(stored) if stored.managed_context_replica.is_some() => {
                let _ = fs::remove_dir_all(&staging_root);
                return Err(registry_error(
                    "materialize account profile",
                    "refusing to replace a managed-context provider account",
                ));
            }
            Some(_) => true,
            None => false,
        };
        let refresh_existing_replica = managed_context.is_none() && replace_existing_replica;
        let managed_root_exists = path_entry_exists(&managed_root)?;
        let adopt_interrupted_managed_publication = managed_context.is_some()
            && managed_root_exists
            && (existing_profile.is_none() || replace_existing_replica)
            && managed_context_root_matches_materialization(&managed_root, &staging_root)?;
        if managed_root_exists
            && !replace_existing_replica
            && !adopt_interrupted_managed_publication
        {
            let _ = fs::remove_dir_all(&staging_root);
            return Err(registry_error(
                "materialize account profile",
                "refusing to replace unregistered provider account data",
            ));
        }
        if managed_root_exists
            && managed_context.is_some()
            && (existing_profile.is_none() || replace_existing_replica)
            && !adopt_interrupted_managed_publication
        {
            let _ = fs::remove_dir_all(&staging_root);
            return Err(registry_error(
                "materialize managed account profile",
                "interrupted provider credential publication does not match the retry",
            ));
        }

        #[cfg(unix)]
        let replica_root_identity = if managed_context.is_none() {
            let identity = (|| {
                let parent = managed_fs::ManagedProviderParent::open(
                    &self.path,
                    &safe_path_component(owner_user_id),
                    provider,
                )?;
                let name = if managed_root_exists {
                    profile_id
                } else {
                    staging_root
                        .file_name()
                        .and_then(|name| name.to_str())
                        .ok_or_else(|| {
                            registry_error("materialize account profile", "invalid staging path")
                        })?
                };
                parent.identity(name)
            })();
            match identity {
                Ok(identity) => Some(identity),
                Err(error) => {
                    let _ = fs::remove_dir_all(&staging_root);
                    return Err(error);
                }
            }
        } else {
            None
        };
        #[cfg(not(unix))]
        let replica_root_identity = None;

        let mut file_refresh =
            if managed_context.is_none() && replace_existing_replica && managed_root_exists {
                match replica_refresh::ReplicaFileRefresh::publish(
                    &managed_root,
                    &staging_root,
                    &decoded_files,
                    provider,
                ) {
                    Ok(refresh) => Some(refresh),
                    Err(error) => {
                        let _ = fs::remove_dir_all(&staging_root);
                        return Err(error);
                    }
                }
            } else {
                None
            };
        let backup_root = (managed_root_exists
            && !adopt_interrupted_managed_publication
            && !refresh_existing_replica)
            .then(|| unique_sibling_path(&managed_root, "backup"));
        if let Some(backup_root) = &backup_root {
            if let Err(error) = fs::rename(&managed_root, backup_root) {
                let _ = fs::remove_dir_all(&staging_root);
                return Err(registry_io("materialize account profile")(error));
            }
        }
        let publication_result = if file_refresh.is_some() {
            fs::remove_dir_all(&staging_root).map_err(registry_io("clean account refresh staging"))
        } else if refresh_existing_replica {
            (|| {
                for (file, (_, contents)) in materialization.files.iter().zip(decoded_files.iter())
                {
                    let destination = materialization_destination(&locator, &file.relative_path)?;
                    atomic_write_private(&destination, contents)?;
                }
                if let ProviderAccountLocator::Codex { codex_home } = &locator {
                    enforce_codex_file_credentials(codex_home)?;
                }
                sync_private_tree(&managed_root)?;
                fs::remove_dir_all(&staging_root)
                    .map_err(registry_io("refresh materialized account profile"))?;
                sync_directory(managed_parent)
            })()
        } else if adopt_interrupted_managed_publication {
            fs::remove_dir_all(&staging_root)
                .map_err(registry_io("recover managed account profile publication"))
                .and_then(|_| sync_private_tree(&managed_root))
                .and_then(|_| sync_directory(managed_parent))
        } else {
            fs::rename(&staging_root, &managed_root)
                .map_err(registry_io("materialize account profile"))
                .and_then(|_| sync_directory(managed_parent))
        };
        if let Err(error) = publication_result {
            if let Some(refresh) = &mut file_refresh {
                refresh.rollback()?;
                return Err(error);
            }
            let failed_root = unique_sibling_path(&managed_root, "failed");
            let _ = fs::rename(&managed_root, &failed_root);
            if let Some(backup_root) = &backup_root {
                let _ = fs::rename(backup_root, &managed_root);
            }
            let _ = fs::remove_dir_all(&failed_root);
            return Err(error);
        }

        let replaced_profile = managed_context.and_then(|_| {
            existing_profile
                .filter(|stored| !stored.materialized_replica)
                .map(|stored| ReplacedProviderAccountProfile {
                    public: stored.public.clone(),
                    locator: stored.locator.clone(),
                    local_credential_source: stored.local_credential_source.clone(),
                    provider_account_id: stored.provider_account_id.clone(),
                    antigravity_account_id: stored.antigravity_account_id.clone(),
                    label_source: stored.label_source,
                })
        });
        let previous_default_profile_id = if materialization.profile.is_default {
            document
                .profiles
                .iter()
                .find(|stored| {
                    stored.public.owner_user_id == owner_user_id
                        && stored.public.provider == provider
                        && stored.public.profile_id != profile_id
                        && stored.public.is_default
                })
                .map(|stored| stored.public.profile_id.clone())
        } else {
            None
        };
        if let Some(previous_default_profile_id) = &previous_default_profile_id {
            if let Some(previous_default) = document.profiles.iter_mut().find(|stored| {
                stored.public.owner_user_id == owner_user_id
                    && stored.public.provider == provider
                    && stored.public.profile_id == *previous_default_profile_id
            }) {
                previous_default.public.is_default = false;
            }
        }
        let managed_context_binding = managed_context.map(|intent| ManagedContextReplicaBinding {
            context_id: intent.context_id.to_string(),
            package_sha256: intent.package_sha256.to_string(),
            materialization_sha256: intent.materialization_sha256.to_string(),
            replaced_profile,
            previous_default_profile_id: previous_default_profile_id.clone(),
            vault_login: false,
        });
        let result = if let Some(existing) = document.profiles.iter_mut().find(|stored| {
            stored.public.owner_user_id == owner_user_id
                && stored.public.provider == provider
                && stored.public.profile_id == profile_id
        }) {
            existing.public.label = materialization.profile.label.clone();
            existing.label_source = Some(ProviderAccountLabelSource::Explicit);
            existing.public.origin = materialization.profile.origin;
            existing.public.is_default = materialization.profile.is_default;
            existing.public.auth_state = ProviderAccountAuthState::Unknown;
            existing.public.identity_summary = None;
            existing.public.plan = None;
            existing.public.detected_provider_version = None;
            existing.public.last_validated_at_ms = None;
            existing.public.usage = ProviderAccountUsageSnapshot::unavailable(profile_id, provider);
            existing.provider_account_id = provider_account_id;
            existing.antigravity_account_id = None;
            existing.locator = locator;
            existing.materialized_replica = true;
            existing.pending_native_validation = pending_native_validation;
            existing.legacy_unpinned_replica = false;
            existing.replica_previous_default_profile_id = previous_default_profile_id.clone();
            existing.replica_root_identity = replica_root_identity;
            existing.managed_context_replica = managed_context_binding;
            existing.transferred_from = None;
            existing.local_credential_source = None;
            existing.public.clone()
        } else {
            let public = new_public_profile(
                owner_user_id,
                provider,
                profile_id,
                &materialization.profile.label,
                materialization.profile.origin,
                materialization.profile.is_default,
            );
            document.profiles.push(StoredProviderAccountProfile {
                public: public.clone(),
                provider_account_id,
                antigravity_account_id: None,
                locator,
                label_source: Some(ProviderAccountLabelSource::Explicit),
                materialized_replica: true,
                pending_native_validation,
                legacy_unpinned_replica: false,
                replica_previous_default_profile_id: previous_default_profile_id.clone(),
                replica_root_identity,
                managed_context_replica: managed_context_binding,
                transferred_from: None,
                local_credential_source: None,
                signed_in_once: None,
            });
            public
        };

        if provider == "claude" {
            document.remember_claude_merges();
        }
        if let Err(error) = self.persist_locked(&document) {
            *document = original_document;
            if let Err(rollback_error) = self.persist_locked(&document) {
                return Err(registry_error(
                    "materialize account profile",
                    format!(
                        "{error}; additionally failed to restore the account profile registry: {rollback_error}"
                    ),
                ));
            }
            if managed_context.is_some() {
                return Err(error);
            }
            if let Some(refresh) = &mut file_refresh {
                refresh.rollback()?;
                return Err(error);
            }
            if refresh_existing_replica {
                return Err(error);
            }
            let failed_root = unique_sibling_path(&managed_root, "failed");
            let _ = fs::rename(&managed_root, &failed_root);
            if let Some(backup_root) = &backup_root {
                let _ = fs::rename(backup_root, &managed_root);
            }
            let _ = fs::remove_dir_all(&failed_root);
            let _ = sync_directory(managed_parent);
            return Err(error);
        }
        if let Some(refresh) = &mut file_refresh {
            refresh.commit();
        }
        if let Some(backup_root) = &backup_root {
            let _ = fs::remove_dir_all(backup_root);
            let _ = sync_directory(managed_parent);
        }
        Ok((result, previous_default_profile_id))
    }

    pub fn rollback_managed_context_replica(
        &self,
        owner_user_id: &str,
        receipt: &ManagedContextProviderAccountReceipt,
    ) -> Result<(), DaemonError> {
        let provider = normalize_provider(&receipt.provider)?;
        let profile_id = validate_profile_id(&receipt.profile_id)?;
        let managed_root = self
            .path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("provider-accounts")
            .join(safe_path_component(owner_user_id))
            .join(provider)
            .join(profile_id);
        let rollback_root = managed_context_rollback_root(&managed_root, receipt);
        let mut document = self.write_document()?;
        let Some(index) = document.profiles.iter().position(|stored| {
            stored.public.owner_user_id == owner_user_id
                && stored.public.provider == provider
                && stored.public.profile_id == profile_id
        }) else {
            cleanup_managed_context_rollback_root(&rollback_root, &self.path)?;
            return Ok(());
        };
        let Some(binding) = document.profiles[index].managed_context_replica.clone() else {
            cleanup_managed_context_rollback_root(&rollback_root, &self.path)?;
            return Ok(());
        };
        if binding.context_id != receipt.context_id
            || binding.package_sha256 != receipt.package_sha256
            || binding.materialization_sha256 != receipt.materialization_sha256
        {
            return Err(registry_error(
                "roll back managed account profile",
                "provider account belongs to another managed context",
            ));
        }
        let expected_locator = ProviderAccountLocator::managed(provider, &managed_root)?;
        if document.profiles[index].locator != expected_locator {
            return Err(registry_error(
                "roll back managed account profile",
                "provider account root no longer matches the managed replica",
            ));
        }
        let managed_root_exists = path_entry_exists(&managed_root)?;
        let rollback_root_exists = path_entry_exists(&rollback_root)?;
        if managed_root_exists && rollback_root_exists {
            return Err(registry_error(
                "roll back managed account profile",
                "managed account profile and rollback state both exist",
            ));
        }
        if !managed_root_exists && !rollback_root_exists {
            return Err(registry_error(
                "roll back managed account profile",
                "managed account profile data is missing",
            ));
        }
        if rollback_root_exists {
            validate_managed_context_rollback_root(&rollback_root)?;
        } else {
            fs::rename(&managed_root, &rollback_root)
                .map_err(registry_io("roll back managed account profile"))?;
            sync_directory(managed_root.parent().unwrap_or_else(|| Path::new(".")))?;
        }
        let original_document = document.clone();
        if let Some(replaced) = binding.replaced_profile {
            document.profiles[index] = StoredProviderAccountProfile {
                public: replaced.public,
                locator: replaced.locator,
                provider_account_id: replaced.provider_account_id,
                antigravity_account_id: replaced.antigravity_account_id,
                label_source: replaced.label_source,
                materialized_replica: false,
                legacy_unpinned_replica: false,
                pending_native_validation: false,
                replica_previous_default_profile_id: None,
                replica_root_identity: None,
                managed_context_replica: None,
                transferred_from: None,
                local_credential_source: replaced.local_credential_source,
                signed_in_once: None,
            };
        } else {
            document.profiles.remove(index);
        }
        if let Some(previous_default_profile_id) = binding.previous_default_profile_id {
            if let Some(previous_default) = document.profiles.iter_mut().find(|stored| {
                stored.public.owner_user_id == owner_user_id
                    && stored.public.provider == provider
                    && stored.public.profile_id == previous_default_profile_id
            }) {
                previous_default.public.is_default = true;
            }
        }
        if let Err(error) = self.persist_locked(&document) {
            *document = original_document;
            if let Err(restore_error) = self.persist_locked(&document) {
                return Err(registry_error(
                    "roll back managed account profile",
                    format!(
                        "{error}; additionally failed to restore the account profile registry: {restore_error}"
                    ),
                ));
            }
            fs::rename(&rollback_root, &managed_root).map_err(registry_io(
                "restore managed account profile after registry failure",
            ))?;
            sync_directory(managed_root.parent().unwrap_or_else(|| Path::new(".")))?;
            return Err(error);
        }
        cleanup_managed_context_rollback_root(&rollback_root, &self.path)?;
        if let Some(parent) = managed_root.parent() {
            sync_directory(parent)?;
        }
        Ok(())
    }

    fn read_document(
        &self,
    ) -> Result<std::sync::RwLockReadGuard<'_, RegistryDocument>, DaemonError> {
        let document = self
            .document
            .read()
            .map_err(|error| registry_error("read account profile registry", error.to_string()))?;
        #[cfg(any(test, feature = "test-support"))]
        if let Some(while_held) = WHILE_REGISTRY_READ_HELD.with(|hook| hook.take()) {
            while_held();
        }
        Ok(document)
    }

    pub fn write_document(
        &self,
    ) -> Result<std::sync::RwLockWriteGuard<'_, RegistryDocument>, DaemonError> {
        self.document
            .write()
            .map_err(|error| registry_error("write account profile registry", error.to_string()))
    }

    pub fn persist_locked(&self, document: &RegistryDocument) -> Result<(), DaemonError> {
        let bytes = serde_json::to_vec_pretty(document)
            .map_err(|error| registry_error("write account profile registry", error.to_string()))?;
        atomic_write_private_internal(&self.path, &bytes, true)?;
        self.generation.fetch_add(1, Ordering::Release);
        self.auth_changes.observe(document);
        Ok(())
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }
}

fn credential_kind_for_new_profile(
    origin: ProviderAccountProfileOrigin,
    provider: &str,
) -> (Option<ProviderCredentialKind>, Option<String>) {
    // Only managed Codex profiles have a known account class up front: their
    // sole enrollment surface is the official app-server ChatGPT
    // subscription device-code flow. Everything else — including
    // linked/imported roots, which may hold subscription, API-key, prepaid,
    // or mixed credentials — stays explicitly unknown until the adapter
    // reports the class.
    if origin == ProviderAccountProfileOrigin::CharioxCreated
        && crate::provider::canonical_provider_family(provider) == Some("codex")
    {
        return (Some(ProviderCredentialKind::Subscription), None);
    }
    let reason = match origin {
        ProviderAccountProfileOrigin::Linked => {
            "imported credentials are not classified until the provider reports the account type"
        }
        _ => "the provider-native login does not report the resulting credential type",
    };
    (None, Some(reason.to_string()))
}

#[derive(Clone, Copy)]
struct ManagedContextReplicaIntent<'a> {
    context_id: &'a str,
    package_sha256: &'a str,
    materialization_sha256: &'a str,
}

impl ManagedContextReplicaBinding {
    fn matches(&self, intent: ManagedContextReplicaIntent<'_>) -> bool {
        self.context_id == intent.context_id
            && self.package_sha256 == intent.package_sha256
            && self.materialization_sha256 == intent.materialization_sha256
    }
}

fn managed_context_default_can_be_replaced(
    stored: &StoredProviderAccountProfile,
    materialization: &ProviderAccountMaterialization,
) -> bool {
    !stored.materialized_replica
        && stored.managed_context_replica.is_none()
        && stored.public.origin == ProviderAccountProfileOrigin::Default
        && stored.public.is_default
        && materialization.profile.is_default
}

fn validate_managed_context_materialization_shape(
    provider: &str,
    materialization: &ProviderAccountMaterialization,
) -> Result<(), DaemonError> {
    let (required, allowed): (&str, &[&str]) = if provider == "claude" {
        (".credentials.json", &[".credentials.json"])
    } else {
        let paths =
            native_login_relative_paths(provider).ok_or_else(|| unsupported_provider(provider))?;
        (paths[0], paths)
    };
    if !materialization
        .files
        .iter()
        .any(|file| file.relative_path == required)
        || materialization
            .files
            .iter()
            .any(|file| !allowed.contains(&file.relative_path.as_str()))
    {
        return Err(registry_error(
            "materialize managed account profile",
            "provider account materialization does not match the managed-context credential allowlist",
        ));
    }
    if provider == "claude" {
        let credentials = materialization
            .files
            .iter()
            .find(|file| file.relative_path == required)
            .and_then(|file| {
                base64::engine::general_purpose::STANDARD
                    .decode(&file.contents_base64)
                    .ok()
            });
        if !credentials
            .as_deref()
            .is_some_and(claude_credentials_are_portable)
        {
            return Err(registry_error(
                "materialize managed account profile",
                format!(
                    "{provider} account profile `{}` has no transferable credentials",
                    materialization.profile.profile_id
                ),
            ));
        }
    }
    Ok(())
}

pub fn provider_account_materialization_sha256(
    materialization: &ProviderAccountMaterialization,
) -> Result<String, DaemonError> {
    let bytes = serde_json::to_vec(materialization).map_err(|error| {
        registry_error("hash account profile materialization", error.to_string())
    })?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

fn path_entry_exists(path: &Path) -> Result<bool, DaemonError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(registry_io("inspect account profile path")(error)),
    }
}

fn managed_context_rollback_root(
    managed_root: &Path,
    receipt: &ManagedContextProviderAccountReceipt,
) -> PathBuf {
    managed_context_sibling_root(
        managed_root,
        "rollback",
        &receipt.context_id,
        &receipt.package_sha256,
        &receipt.materialization_sha256,
    )
}

fn materialized_replica_rollback_root(managed_root: &Path) -> PathBuf {
    let parent = managed_root.parent().unwrap_or_else(|| Path::new("."));
    let name = managed_root
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("profile");
    parent.join(format!(".{name}.materialized-replica-rollback"))
}

fn managed_context_staging_root(
    managed_root: &Path,
    intent: ManagedContextReplicaIntent<'_>,
) -> PathBuf {
    managed_context_sibling_root(
        managed_root,
        "stage",
        intent.context_id,
        intent.package_sha256,
        intent.materialization_sha256,
    )
}

fn managed_context_sibling_root(
    managed_root: &Path,
    purpose: &str,
    context_id: &str,
    package_sha256: &str,
    materialization_sha256: &str,
) -> PathBuf {
    let mut digest = Sha256::new();
    for value in [
        context_id.as_bytes(),
        package_sha256.as_bytes(),
        materialization_sha256.as_bytes(),
    ] {
        digest.update((value.len() as u64).to_be_bytes());
        digest.update(value);
    }
    let suffix = format!("{:x}", digest.finalize());
    let parent = managed_root.parent().unwrap_or_else(|| Path::new("."));
    let name = managed_root
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("profile");
    parent.join(format!(".{name}.managed-context-{purpose}-{suffix}"))
}

fn managed_context_root_matches_materialization(
    managed_root: &Path,
    staging_root: &Path,
) -> Result<bool, DaemonError> {
    validate_managed_context_rollback_root(managed_root)?;
    let expected = collect_managed_context_private_tree(staging_root)?;
    let mut seen = vec![false; expected.len()];
    let mut pending = vec![managed_root.to_path_buf()];
    let mut entry_count = 0usize;
    while let Some(directory) = pending.pop() {
        let entries = fs::read_dir(&directory)
            .map_err(registry_io("recover managed account profile publication"))?;
        for entry in entries {
            let entry =
                entry.map_err(registry_io("recover managed account profile publication"))?;
            entry_count = entry_count.saturating_add(1);
            if entry_count > 64 {
                return Err(registry_error(
                    "recover managed account profile publication",
                    "interrupted provider credential publication has too many entries",
                ));
            }
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path)
                .map_err(registry_io("recover managed account profile publication"))?;
            if metadata.file_type().is_symlink() {
                return Err(registry_error(
                    "recover managed account profile publication",
                    "interrupted provider credential publication contains a symbolic link",
                ));
            }
            if metadata.is_dir() {
                pending.push(path);
                continue;
            }
            if !metadata.is_file() {
                return Ok(false);
            }
            let relative = path.strip_prefix(managed_root).map_err(|error| {
                registry_error(
                    "recover managed account profile publication",
                    error.to_string(),
                )
            })?;
            let Some((index, (_, expected_contents))) = expected
                .iter()
                .enumerate()
                .find(|(_, (expected_path, _))| expected_path == relative)
            else {
                return Ok(false);
            };
            let actual = read_bounded_regular_file_no_follow(
                &path,
                expected_contents.len(),
                "managed-context credential",
            )?
            .ok_or_else(|| {
                registry_error(
                    "recover managed account profile publication",
                    "interrupted provider credential publication disappeared",
                )
            })?;
            if actual.as_slice() != *expected_contents || seen[index] {
                return Ok(false);
            }
            seen[index] = true;
        }
    }
    Ok(seen.into_iter().all(|seen| seen))
}

fn collect_managed_context_private_tree(
    root: &Path,
) -> Result<Vec<(PathBuf, Vec<u8>)>, DaemonError> {
    validate_managed_context_rollback_root(root)?;
    let mut files = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    let mut entry_count = 0usize;
    let mut total_bytes = 0usize;
    while let Some(directory) = pending.pop() {
        let entries = fs::read_dir(&directory)
            .map_err(registry_io("recover managed account profile publication"))?;
        for entry in entries {
            let entry =
                entry.map_err(registry_io("recover managed account profile publication"))?;
            entry_count = entry_count.saturating_add(1);
            if entry_count > 64 {
                return Err(registry_error(
                    "recover managed account profile publication",
                    "interrupted provider credential publication has too many entries",
                ));
            }
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path)
                .map_err(registry_io("recover managed account profile publication"))?;
            if metadata.file_type().is_symlink() {
                return Err(registry_error(
                    "recover managed account profile publication",
                    "interrupted provider credential publication contains a symbolic link",
                ));
            }
            if metadata.is_dir() {
                pending.push(path);
                continue;
            }
            if !metadata.is_file() {
                return Err(registry_error(
                    "recover managed account profile publication",
                    "interrupted provider credential publication contains an unsupported entry",
                ));
            }
            let remaining = MAX_MATERIALIZATION_BYTES.saturating_sub(total_bytes);
            let contents = read_bounded_regular_file_no_follow(
                &path,
                remaining,
                "managed-context credential",
            )?
            .ok_or_else(|| {
                registry_error(
                    "recover managed account profile publication",
                    "interrupted provider credential publication disappeared",
                )
            })?;
            total_bytes = total_bytes.saturating_add(contents.len());
            if total_bytes > MAX_MATERIALIZATION_BYTES {
                return Err(registry_error(
                    "recover managed account profile publication",
                    "interrupted provider credential publication exceeds its safety limit",
                ));
            }
            let relative = path.strip_prefix(root).map_err(|error| {
                registry_error(
                    "recover managed account profile publication",
                    error.to_string(),
                )
            })?;
            files.push((relative.to_path_buf(), contents));
        }
    }
    Ok(files)
}

fn validate_managed_context_rollback_root(root: &Path) -> Result<(), DaemonError> {
    validate_managed_directory(root, "inspect managed account profile rollback")
}

fn validate_managed_directory(root: &Path, operation: &'static str) -> Result<(), DaemonError> {
    let metadata = fs::symlink_metadata(root).map_err(registry_io(operation))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(registry_error(
            operation,
            "managed account profile path must be a regular directory",
        ));
    }
    Ok(())
}

fn cleanup_managed_context_rollback_root(
    rollback_root: &Path,
    registry_path: &Path,
) -> Result<(), DaemonError> {
    if !path_entry_exists(rollback_root)? {
        return Ok(());
    }
    validate_managed_context_rollback_root(rollback_root)?;
    #[cfg(any(test, feature = "test-support"))]
    if FAIL_MANAGED_CONTEXT_ROLLBACK_CLEANUP_ONCE.with(|fail| fail.replace(false)) {
        return Err(registry_error(
            "delete managed account profile rollback",
            "injected cleanup failure",
        ));
    }
    remove_managed_root(rollback_root, registry_path)?;
    if let Some(parent) = rollback_root.parent() {
        sync_directory(parent)?;
    }
    Ok(())
}

fn cleanup_managed_context_work_root(root: &Path, registry_path: &Path) -> Result<(), DaemonError> {
    if !path_entry_exists(root)? {
        return Ok(());
    }
    validate_managed_context_rollback_root(root)?;
    remove_managed_root(root, registry_path)?;
    if let Some(parent) = root.parent() {
        sync_directory(parent)?;
    }
    Ok(())
}

pub fn new_public_profile(
    owner_user_id: &str,
    provider: &str,
    profile_id: &str,
    label: &str,
    origin: ProviderAccountProfileOrigin,
    is_default: bool,
) -> ProviderAccountProfile {
    let (credential_kind, credential_kind_not_reported_reason) =
        credential_kind_for_new_profile(origin, provider);
    ProviderAccountProfile {
        owner_user_id: owner_user_id.to_string(),
        provider: provider.to_string(),
        profile_id: profile_id.to_string(),
        label: label.to_string(),
        origin,
        is_default,
        auth_state: ProviderAccountAuthState::Unknown,
        auth_error: None,
        credential_kind,
        credential_kind_not_reported_reason,
        identity_summary: None,
        plan: None,
        detected_provider_version: None,
        last_validated_at_ms: None,
        services: Vec::new(),
        usage: ProviderAccountUsageSnapshot::unavailable(profile_id, provider),
        materializations: Vec::new(),
        context_transfer: ProviderAccountContextTransfer::Available,
        preferred_login_method: None,
    }
}

pub fn native_sign_in_advice(profile: &ProviderAccountProfile) -> String {
    format!(
        "{} could not use the sign-in for `{}`; sign in again in Provider Accounts on this machine",
        profile.provider, profile.label,
    )
}

pub fn normalize_provider(provider: &str) -> Result<&'static str, DaemonError> {
    normalize_provider_in(&crate::provider::PROVIDERS, provider)
}

pub fn normalize_provider_in(
    providers: &[crate::provider::ProviderDescriptor],
    provider: &str,
) -> Result<&'static str, DaemonError> {
    crate::provider::canonical_provider_family_in(providers, provider)
        .ok_or_else(|| unsupported_provider(provider))
}

fn validate_label(label: &str) -> Result<&str, DaemonError> {
    let label = label.trim();
    if label.is_empty() || label.chars().count() > 80 {
        return Err(registry_error(
            "validate account profile",
            "label must contain between 1 and 80 characters",
        ));
    }
    if label.eq_ignore_ascii_case("default") {
        return Err(registry_error(
            "validate account profile",
            "`default` is reserved for the provider-level account pointer",
        ));
    }
    Ok(label)
}

fn resolved_new_profile_label(
    document: &RegistryDocument,
    owner_user_id: &str,
    provider: &str,
    requested: &str,
) -> Result<(String, ProviderAccountLabelSource), DaemonError> {
    let requested = requested.trim();
    if requested.is_empty() {
        Ok((
            next_automatic_label(document, owner_user_id, provider),
            ProviderAccountLabelSource::AutomaticAlias,
        ))
    } else {
        Ok((
            validate_label(requested)?.to_string(),
            ProviderAccountLabelSource::Explicit,
        ))
    }
}

/// The local part of an email identity, when the summary is a single, clean
/// address usable as a label. Non-email summaries keep the fallback alias.
fn identity_label_base(identity: Option<&str>) -> Option<&str> {
    let identity = normalized_account_identity(identity)?;
    if identity
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
    {
        return None;
    }
    let (local, domain) = identity.split_once('@')?;
    if local.is_empty()
        || local.chars().count() > 64
        || domain.contains('@')
        || !domain.contains('.')
        || domain.starts_with('.')
        || domain.ends_with('.')
    {
        return None;
    }
    validate_label(local).ok().map(|_| local)
}

/// Give an automatic label the account's email local part, suffixed `-2`,
/// `-3`, ... on a collision within the provider. A `<provider>-<n>` fallback
/// alias is always replaced once an email is known. A label already derived
/// from an email is kept only while `previous_identity` has the same local
/// part, so an unchanged email never churns the label (or its suffix) and a
/// changed one is always re-derived, whatever the old label looks like.
fn refresh_automatic_label(
    document: &mut RegistryDocument,
    index: usize,
    previous_identity: Option<&str>,
) -> bool {
    let profile = &document.profiles[index];
    let is_legacy_copy_label =
        account_copy::is_generated_copy_label(&profile.public.label, &profile.public.profile_id);
    let source = if is_legacy_copy_label {
        ProviderAccountLabelSource::AutomaticAlias
    } else if let Some(source) = profile.label_source.filter(|source| source.is_automatic()) {
        source
    } else {
        return false;
    };
    let Some(base) = identity_label_base(profile.public.identity_summary.as_deref()) else {
        return false;
    };
    if !is_legacy_copy_label
        && source == ProviderAccountLabelSource::AutomaticIdentity
        && identity_label_base(previous_identity)
            .is_some_and(|previous| previous.eq_ignore_ascii_case(base))
    {
        return false;
    }
    let machine_label = profile
        .transferred_from
        .as_ref()
        .and_then(|origin| origin.source_machine_label.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let desired = if let Some(machine) = machine_label {
        account_copy::format_copied_account_label(
            Some(base),
            Some(machine),
            &profile.public.provider,
        )
    } else {
        base.to_string()
    };
    let (owner_user_id, provider, profile_id) = (
        &profile.public.owner_user_id,
        &profile.public.provider,
        &profile.public.profile_id,
    );
    let label_taken = |candidate: &str| {
        document.profiles.iter().enumerate().any(|(other, stored)| {
            other != index
                && stored.public.owner_user_id == *owner_user_id
                && stored.public.provider == *provider
                && stored.public.label.eq_ignore_ascii_case(candidate)
        }) || document.reserves_label(owner_user_id, provider, candidate, profile_id)
    };
    let mut label = desired.clone();
    let mut suffix = 2_u64;
    while label_taken(&label) {
        label = format!("{desired}-{suffix}");
        suffix += 1;
    }
    document.profiles[index].public.label = label;
    document.profiles[index].label_source = Some(ProviderAccountLabelSource::AutomaticIdentity);
    true
}

fn next_automatic_label(
    document: &RegistryDocument,
    owner_user_id: &str,
    provider: &str,
) -> String {
    let mut index = 1_u64;
    loop {
        let candidate = format!("{provider}-{index}");
        if !document.profiles.iter().any(|profile| {
            profile.public.owner_user_id == owner_user_id
                && profile.public.provider == provider
                && profile.public.label.eq_ignore_ascii_case(&candidate)
        }) && !document.reserves_label(owner_user_id, provider, &candidate, "")
        {
            return candidate;
        }
        index += 1;
    }
}

fn ensure_unique_label(
    document: &RegistryDocument,
    owner_user_id: &str,
    provider: &str,
    label: &str,
) -> Result<(), DaemonError> {
    ensure_unique_label_except(document, owner_user_id, provider, label, "")
}

fn ensure_unique_label_except(
    document: &RegistryDocument,
    owner_user_id: &str,
    provider: &str,
    label: &str,
    excluded_profile_id: &str,
) -> Result<(), DaemonError> {
    if document.profiles.iter().any(|profile| {
        profile.public.owner_user_id == owner_user_id
            && profile.public.provider == provider
            && profile.public.profile_id != excluded_profile_id
            && profile.public.label.eq_ignore_ascii_case(label)
    }) || document.reserves_label(owner_user_id, provider, label, excluded_profile_id)
    {
        return Err(DaemonError::ProviderAccountNameTaken {
            label: label.to_string(),
        });
    }
    Ok(())
}

fn unique_profile_id(
    document: &RegistryDocument,
    owner_user_id: &str,
    provider: &str,
    label: &str,
) -> String {
    let slug = safe_path_component(label).to_ascii_lowercase();
    loop {
        let suffix: String = rand::thread_rng()
            .sample_iter(&Alphanumeric)
            .take(8)
            .map(char::from)
            .map(|value| value.to_ascii_lowercase())
            .collect();
        let candidate = format!("{slug}-{suffix}");
        if !document.profiles.iter().any(|profile| {
            profile.public.owner_user_id == owner_user_id
                && profile.public.provider == provider
                && profile.public.profile_id == candidate
        }) && !document.removing(owner_user_id, provider, &candidate)
        {
            return candidate;
        }
    }
}

fn migrate_legacy_replica_metadata(
    document: &mut RegistryDocument,
    old_format_replicas: &[bool],
) -> bool {
    let mut changed = false;
    for (index, profile) in document.profiles.iter_mut().enumerate() {
        if old_format_replicas.get(index) != Some(&true)
            || !profile.materialized_replica
            || profile.managed_context_replica.is_some()
            || profile.public.origin != ProviderAccountProfileOrigin::CharioxCreated
            || !matches!(profile.public.provider.as_str(), "codex" | "opencode")
        {
            continue;
        }
        profile.legacy_unpinned_replica = true;
        profile.pending_native_validation =
            profile.public.auth_state != ProviderAccountAuthState::Authenticated;
        changed = true;
    }
    changed
}

fn migrate_legacy_default_profile_ids(document: &mut RegistryDocument) -> bool {
    let legacy_profiles = document
        .profiles
        .iter()
        .enumerate()
        .filter(|(_, profile)| profile.public.profile_id == "default")
        .map(|(index, profile)| {
            (
                index,
                profile.public.owner_user_id.clone(),
                profile.public.provider.clone(),
            )
        })
        .collect::<Vec<_>>();
    for (index, owner_user_id, provider) in &legacy_profiles {
        let profile_id = unique_profile_id(document, owner_user_id, provider, "Native default");
        let profile = &mut document.profiles[*index].public;
        profile.profile_id = profile_id.clone();
        profile.usage.profile_id = profile_id;
    }
    !legacy_profiles.is_empty()
}

fn migrate_legacy_default_profile_labels(document: &mut RegistryDocument) -> bool {
    let legacy_profiles = document
        .profiles
        .iter()
        .enumerate()
        .filter(|(_, profile)| {
            profile.public.label.trim().is_empty()
                || profile.public.label.eq_ignore_ascii_case("default")
        })
        .map(|(index, profile)| {
            (
                index,
                profile.public.owner_user_id.clone(),
                profile.public.provider.clone(),
            )
        })
        .collect::<Vec<_>>();
    for (index, owner_user_id, provider) in &legacy_profiles {
        let label = next_automatic_label(document, owner_user_id, provider);
        document.profiles[*index].public.label = label;
        document.profiles[*index].label_source = Some(ProviderAccountLabelSource::AutomaticAlias);
    }
    !legacy_profiles.is_empty()
}

/// Records written before label tracking count as automatic only when they
/// still carry the `<provider>-<n>` alias or their last observed email local part;
/// a replica's label is its source's.
/// Every automatic label then follows a known account email.
fn migrate_automatic_labels(document: &mut RegistryDocument) -> bool {
    let mut changed = false;
    for index in 0..document.profiles.len() {
        let profile = &mut document.profiles[index];
        if profile.label_source.is_none() {
            let automatic = !profile.materialized_replica
                && (profile
                    .public
                    .label
                    .strip_prefix(profile.public.provider.as_str())
                    .and_then(|rest| rest.strip_prefix('-'))
                    .is_some_and(|number| {
                        !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
                    })
                    || identity_label_base(profile.public.identity_summary.as_deref())
                        == Some(profile.public.label.as_str()));
            profile.label_source = Some(if automatic {
                ProviderAccountLabelSource::AutomaticAlias
            } else {
                ProviderAccountLabelSource::Explicit
            });
            changed = true;
        }
        // Loading does not change the identity, so it is its own previous one.
        let identity = document.profiles[index].public.identity_summary.clone();
        changed |= refresh_automatic_label(document, index, identity.as_deref());
    }
    changed
}

fn migrate_legacy_managed_claude_scope(document: &mut RegistryDocument) -> bool {
    let mut changed = false;
    for profile in &mut document.profiles {
        if profile.public.origin != ProviderAccountProfileOrigin::CharioxCreated {
            continue;
        }
        if let ProviderAccountLocator::Claude {
            ambient_default, ..
        } = &mut profile.locator
        {
            if ambient_default.is_none() {
                *ambient_default = Some(false);
                changed = true;
            }
        }
    }
    changed
}

fn safe_path_component(value: &str) -> String {
    let mut result = String::new();
    let mut separator = false;
    for character in value.chars() {
        if character.is_ascii_alphanumeric() {
            result.push(character);
            separator = false;
        } else if !separator && !result.is_empty() {
            result.push('-');
            separator = true;
        }
    }
    while result.ends_with('-') {
        result.pop();
    }
    if result.is_empty() {
        "profile".to_string()
    } else {
        result
    }
}

pub fn account_owner_path_component(owner_user_id: &str) -> String {
    safe_path_component(owner_user_id)
}

fn resolve_stored_profile<'a>(
    document: &'a RegistryDocument,
    owner_user_id: &str,
    provider: &str,
    profile_id: &str,
) -> Result<&'a StoredProviderAccountProfile, DaemonError> {
    if let Some(found) = find_stored_profile(document, owner_user_id, provider, profile_id) {
        return Ok(found);
    }
    if document.removing_reference(owner_user_id, provider, profile_id) {
        return Err(registry_error(
            "resolve account profile",
            "This account is being removed. Undo the removal or choose another account.",
        ));
    }
    Err(missing_account_profile(provider, profile_id))
}

// MP-08 / MP-10 / MP-11: a profile ID is scoped to this kernel and owner.
// Provider run modes are not distinct credential families.
fn missing_account_profile(provider: &str, profile_id: &str) -> DaemonError {
    let provider = crate::provider::canonical_provider_family(provider).unwrap_or(provider);
    registry_error(
        "resolve account profile",
        format!(
            "account profile `{}` is not registered for {provider} on this kernel. Sign in on this machine, or copy login from the machine that owns the account, then select it again",
            profile_id.trim(),
        ),
    )
}

fn find_stored_profile<'a>(
    document: &'a RegistryDocument,
    owner_user_id: &str,
    provider: &str,
    profile_id: &str,
) -> Option<&'a StoredProviderAccountProfile> {
    let profile_id = profile_id.trim();
    let in_namespace = |profile: &&StoredProviderAccountProfile| {
        profile.public.owner_user_id == owner_user_id && profile.public.provider == provider
    };
    if let Some(exact) = document
        .profiles
        .iter()
        .filter(in_namespace)
        .find(|profile| profile.public.profile_id == profile_id)
        .filter(|_| profile_id != "default")
    {
        return Some(exact);
    }
    // A name or the default stands for the account the list shows, not for one binding of it.
    let named = if profile_id == "default" {
        document
            .profiles
            .iter()
            .filter(in_namespace)
            .find(|profile| profile.public.is_default)
    } else {
        document
            .profiles
            .iter()
            .filter(in_namespace)
            .find(|profile| profile.public.label == profile_id)
    };
    named.map(|profile| document.named_binding(profile))
}

fn resolve_stored_profile_mut<'a>(
    document: &'a mut RegistryDocument,
    owner_user_id: &str,
    provider: &str,
    profile_id: &str,
) -> Result<&'a mut StoredProviderAccountProfile, DaemonError> {
    let index = resolved_profile_index(document, owner_user_id, provider, profile_id)?;
    Ok(&mut document.profiles[index])
}

fn ensure_no_credential_dependents(
    document: &RegistryDocument,
    index: usize,
    deletes_data: bool,
) -> Result<(), DaemonError> {
    let source = &document.profiles[index];
    let dependent = document
        .profiles
        .iter()
        .enumerate()
        .any(|(other_index, other)| {
            other_index != index
                && other.public.provider == source.public.provider
                && ((other.public.owner_user_id == source.public.owner_user_id
                    && other.local_credential_source.as_deref()
                        == Some(source.public.profile_id.as_str()))
                    || (deletes_data && other.locator.same_credential_scope(&source.locator)))
        });
    if dependent {
        return Err(registry_error("mutate provider account profile", format!(
            "account profile `{}` supplies credentials to linked profiles; remove those links in Provider Accounts before removing the source or deleting its data",
            source.public.label,
        )));
    }
    Ok(())
}

fn take_registration_with_promotion(
    document: &mut RegistryDocument,
    owner_user_id: &str,
    provider: &str,
    index: usize,
) -> (StoredProviderAccountProfile, Option<String>) {
    let removed = document.profiles.remove(index);
    let mut promoted_default_profile_id = None;
    if removed.public.is_default {
        let next_index = document
            .profiles
            .iter()
            .position(|profile| {
                profile.public.owner_user_id == owner_user_id
                    && profile.public.provider == provider
                    && profile.public.auth_state == ProviderAccountAuthState::Authenticated
            })
            .or_else(|| {
                document.profiles.iter().position(|profile| {
                    profile.public.owner_user_id == owner_user_id
                        && profile.public.provider == provider
                })
            });
        if let Some(next_index) = next_index {
            document.profiles[next_index].public.is_default = true;
            promoted_default_profile_id =
                Some(document.profiles[next_index].public.profile_id.clone());
        }
    }
    (removed, promoted_default_profile_id)
}

fn take_registration(
    document: &mut RegistryDocument,
    owner_user_id: &str,
    provider: &str,
    index: usize,
) -> StoredProviderAccountProfile {
    take_registration_with_promotion(document, owner_user_id, provider, index).0
}

fn resolved_profile_index(
    document: &RegistryDocument,
    owner_user_id: &str,
    provider: &str,
    profile_id: &str,
) -> Result<usize, DaemonError> {
    let resolved = resolve_stored_profile(document, owner_user_id, provider, profile_id)?;
    document
        .profiles
        .iter()
        .position(|profile| std::ptr::eq(profile, resolved))
        .ok_or_else(|| registry_error("resolve account profile", "profile index disappeared"))
}

fn normalized_account_identity(identity: Option<&str>) -> Option<&str> {
    identity
        .map(str::trim)
        .filter(|identity| !identity.is_empty())
}

fn effective_xdg(name: &str, fallback: PathBuf) -> PathBuf {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or(fallback)
}

/// Row 1028: a Default profile's roots are the user's own (`~/.config`, `~/.cache`, CODEX_HOME).
/// A root that is already there keeps its mode; only a root the kernel creates is owner-only.
fn create_private_roots(locator: &ProviderAccountLocator) -> Result<(), DaemonError> {
    for root in locator.roots() {
        crate::private_directory::create(root)
            .map_err(registry_io("create managed account profile"))?;
    }
    Ok(())
}

fn validate_profile_id(profile_id: &str) -> Result<&str, DaemonError> {
    let profile_id = profile_id.trim();
    if profile_id.is_empty()
        || profile_id != safe_path_component(profile_id)
        || profile_id.chars().count() > 120
    {
        return Err(registry_error(
            "validate account profile",
            "profile id is not a safe stable identifier",
        ));
    }
    Ok(profile_id)
}

fn codex_locator_has_no_credentials(locator: &ProviderAccountLocator) -> Result<bool, DaemonError> {
    match locator {
        ProviderAccountLocator::Codex { codex_home } => {
            Ok(!path_entry_exists(&codex_home.join("auth.json"))?)
        }
        _ => Ok(false),
    }
}

fn opencode_locator_has_no_credentials(
    locator: &ProviderAccountLocator,
) -> Result<bool, DaemonError> {
    match locator {
        ProviderAccountLocator::Opencode { xdg_data_home, .. } => {
            let auth = xdg_data_home.join(crate::provider::OPENCODE_SIGN_INS_FILE);
            if !path_entry_exists(&auth)? {
                return Ok(true);
            }
            // Only a plain file can be read as an empty store; a link or directory is not signed out.
            let metadata =
                fs::symlink_metadata(&auth).map_err(registry_io("inspect account profile path"))?;
            if !metadata.is_file() || metadata.len() as usize > MAX_MATERIALIZATION_BYTES {
                return Ok(false);
            }
            let contents =
                fs::read(&auth).map_err(registry_io("read account profile auth store"))?;
            Ok(crate::provider::opencode_names_no_sign_in(&contents))
        }
        _ => Ok(false),
    }
}

fn materialization_files(
    locator: &ProviderAccountLocator,
) -> Result<Vec<ProviderAccountMaterializationFile>, DaemonError> {
    let mut files = Vec::new();
    match locator {
        ProviderAccountLocator::Claude {
            claude_config_dir,
            ambient_default,
        } => {
            {
                let name = ".credentials.json";
                collect_optional_file(claude_config_dir, name, name, &mut files)?;
            }
            discard_nonportable_claude_credentials(&mut files);
            if !materialization_has_file(&files, ".credentials.json") {
                collect_claude_keychain_credentials_for_scope(
                    claude_config_dir,
                    ambient_default == &Some(true),
                    &mut files,
                )?;
            }
        }
        other => {
            // Account transfer is not provider-session migration. Never traverse
            // databases, prompt history, locks, or node_modules.
            collect_native_login_files_bounded(
                other,
                other.provider_id(),
                MAX_MATERIALIZATION_BYTES,
                &mut files,
            )?;
        }
    }
    Ok(files)
}

fn collect_optional_file(
    root: &Path,
    source_relative_path: &str,
    transfer_relative_path: &str,
    files: &mut Vec<ProviderAccountMaterializationFile>,
) -> Result<(), DaemonError> {
    collect_optional_file_bounded(
        root,
        source_relative_path,
        transfer_relative_path,
        files,
        MAX_MATERIALIZATION_BYTES,
    )
}

pub enum AccountMaterializationExportError {
    SizeLimit(DaemonError),
    Other(DaemonError),
}

impl AccountMaterializationExportError {
    pub fn into_daemon_error(self) -> DaemonError {
        match self {
            Self::SizeLimit(error) | Self::Other(error) => error,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn as_daemon_error(&self) -> &DaemonError {
        match self {
            Self::SizeLimit(error) | Self::Other(error) => error,
        }
    }
}

fn collect_optional_file_bounded(
    root: &Path,
    source_relative_path: &str,
    transfer_relative_path: &str,
    files: &mut Vec<ProviderAccountMaterializationFile>,
    maximum_bytes: usize,
) -> Result<(), DaemonError> {
    collect_optional_file_bounded_checked(
        root,
        source_relative_path,
        transfer_relative_path,
        files,
        maximum_bytes,
    )
    .map_err(AccountMaterializationExportError::into_daemon_error)
}

fn collect_optional_file_bounded_checked(
    root: &Path,
    source_relative_path: &str,
    transfer_relative_path: &str,
    files: &mut Vec<ProviderAccountMaterializationFile>,
    maximum_bytes: usize,
) -> Result<(), AccountMaterializationExportError> {
    let source = root.join(source_relative_path);
    let existing_bytes = materialization_decoded_bytes(files);
    let remaining_bytes = maximum_bytes.saturating_sub(existing_bytes);
    let Some(contents) = read_bounded_regular_file_no_follow_checked(
        &source,
        remaining_bytes,
        source_relative_path,
    )?
    else {
        return Ok(());
    };
    if existing_bytes.saturating_add(contents.len()) > maximum_bytes {
        return Err(AccountMaterializationExportError::SizeLimit(
            registry_error(
                "export account profile",
                format!(
                    "provider account materialization exceeds the {} MiB safety limit",
                    maximum_bytes / (1024 * 1024)
                ),
            ),
        ));
    }
    files.push(ProviderAccountMaterializationFile {
        relative_path: transfer_relative_path.to_string(),
        contents_base64: base64::engine::general_purpose::STANDARD.encode(contents),
    });
    Ok(())
}

fn materialization_decoded_bytes(files: &[ProviderAccountMaterializationFile]) -> usize {
    files
        .iter()
        .map(|file| file.contents_base64.len().saturating_mul(3) / 4)
        .sum()
}

fn read_bounded_regular_file_no_follow(
    path: &Path,
    maximum_bytes: usize,
    source_relative_path: &str,
) -> Result<Option<Vec<u8>>, DaemonError> {
    read_bounded_regular_file_no_follow_checked(path, maximum_bytes, source_relative_path)
        .map_err(AccountMaterializationExportError::into_daemon_error)
}

fn read_bounded_regular_file_no_follow_checked(
    path: &Path,
    maximum_bytes: usize,
    source_relative_path: &str,
) -> Result<Option<Vec<u8>>, AccountMaterializationExportError> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(AccountMaterializationExportError::Other(registry_error(
                "export account profile",
                error.to_string(),
            )))
        }
    };
    let metadata = file
        .metadata()
        .map_err(registry_io("export account profile"))
        .map_err(AccountMaterializationExportError::Other)?;
    if !metadata.is_file() {
        return Err(AccountMaterializationExportError::Other(registry_error(
            "export account profile",
            format!("credential file `{source_relative_path}` must be a regular file"),
        )));
    }
    if metadata.len() > maximum_bytes as u64 {
        return Err(AccountMaterializationExportError::SizeLimit(
            registry_error(
                "export account profile",
                "provider account materialization exceeds its safety limit",
            ),
        ));
    }
    let mut contents = Vec::with_capacity(metadata.len() as usize);
    file.take(maximum_bytes.saturating_add(1) as u64)
        .read_to_end(&mut contents)
        .map_err(registry_io("export account profile"))
        .map_err(AccountMaterializationExportError::Other)?;
    if contents.len() > maximum_bytes {
        return Err(AccountMaterializationExportError::SizeLimit(
            registry_error(
                "export account profile",
                "provider account materialization exceeds its safety limit",
            ),
        ));
    }
    Ok(Some(contents))
}

fn validate_materialization_root(root: &Path) -> Result<(), DaemonError> {
    let metadata = match fs::symlink_metadata(root) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(registry_error("export account profile", error.to_string())),
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(registry_error(
            "export account profile",
            "provider account credential root must be a regular directory",
        ));
    }
    Ok(())
}

fn require_managed_materialization_file(
    files: &[ProviderAccountMaterializationFile],
    relative_path: &str,
    provider: &str,
    profile_id: &str,
) -> Result<(), DaemonError> {
    if materialization_decoded_bytes(files) > MAX_MANAGED_CONTEXT_MATERIALIZATION_BYTES {
        return Err(registry_error(
            "export managed account profile",
            "provider account materialization exceeds the 16 MiB managed-context limit",
        ));
    }
    require_materialization_file(files, relative_path, provider, profile_id)
}

fn require_materialization_file(
    files: &[ProviderAccountMaterializationFile],
    relative_path: &str,
    provider: &str,
    profile_id: &str,
) -> Result<(), DaemonError> {
    if materialization_has_file(files, relative_path) {
        return Ok(());
    }
    Err(registry_error(
        "export account profile",
        format!("{provider} account profile `{profile_id}` has no transferable credentials"),
    ))
}

fn collect_native_login_files_bounded(
    locator: &ProviderAccountLocator,
    provider: &str,
    maximum_bytes: usize,
    files: &mut Vec<ProviderAccountMaterializationFile>,
) -> Result<&'static [&'static str], DaemonError> {
    collect_native_login_files_bounded_checked(locator, provider, maximum_bytes, files)
        .map_err(AccountMaterializationExportError::into_daemon_error)
}

fn collect_native_login_files_bounded_checked(
    locator: &ProviderAccountLocator,
    provider: &str,
    maximum_bytes: usize,
    files: &mut Vec<ProviderAccountMaterializationFile>,
) -> Result<&'static [&'static str], AccountMaterializationExportError> {
    let paths = native_login_relative_paths(provider)
        .ok_or_else(|| AccountMaterializationExportError::Other(unsupported_provider(provider)))?;
    for relative_path in paths {
        let source = materialization_destination(locator, relative_path)
            .map_err(AccountMaterializationExportError::Other)?;
        let auth_root = source.parent().ok_or_else(|| {
            AccountMaterializationExportError::Other(registry_error(
                "export account profile",
                "credential path has no parent",
            ))
        })?;
        validate_materialization_root(auth_root)
            .map_err(AccountMaterializationExportError::Other)?;
        let file_name = source
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| {
                AccountMaterializationExportError::Other(registry_error(
                    "export account profile",
                    "credential file name is invalid",
                ))
            })?;
        collect_optional_file_bounded_checked(
            auth_root,
            file_name,
            relative_path,
            files,
            maximum_bytes,
        )?;
    }
    Ok(paths)
}

fn materialization_has_file(
    files: &[ProviderAccountMaterializationFile],
    relative_path: &str,
) -> bool {
    files.iter().any(|file| file.relative_path == relative_path)
}

fn discard_nonportable_claude_credentials(files: &mut Vec<ProviderAccountMaterializationFile>) {
    files.retain(|file| {
        file.relative_path != ".credentials.json"
            || base64::engine::general_purpose::STANDARD
                .decode(&file.contents_base64)
                .is_ok_and(|contents| claude_credentials_are_portable(&contents))
    });
}

/// A Claude sign-in's short-lived access.
pub struct ClaudeAccess {
    pub token: zeroize::Zeroizing<String>,
    pub ends_at_ms: u64,
}

impl ClaudeAccess {
    fn read(contents: &[u8]) -> Option<Self> {
        #[derive(serde::Deserialize)]
        struct File {
            #[serde(rename = "claudeAiOauth")]
            login: Login,
        }
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Login {
            access_token: String,
            expires_at: u64,
        }
        let login = serde_json::from_slice::<File>(contents).ok()?.login;
        let token = zeroize::Zeroizing::new(login.access_token);
        (!token.trim().is_empty()).then_some(Self {
            token,
            ends_at_ms: login.expires_at,
        })
    }
}

fn claude_credentials_are_portable(contents: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(contents)
        .ok()
        .is_some_and(|value| {
            value
                .pointer("/claudeAiOauth/refreshToken")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|refresh_token| !refresh_token.trim().is_empty())
        })
}

#[cfg(any(target_os = "macos", test))]
fn scoped_claude_keychain_service(claude_config_dir: &Path) -> String {
    let digest = format!(
        "{:x}",
        Sha256::digest(claude_config_dir.as_os_str().as_encoded_bytes())
    );
    format!("Claude Code-credentials-{}", &digest[..8])
}

#[cfg(any(target_os = "macos", test))]
fn claude_keychain_service_names(claude_config_dir: &Path, ambient_default: bool) -> Vec<String> {
    let scoped = scoped_claude_keychain_service(claude_config_dir);
    if ambient_default {
        vec![scoped, "Claude Code-credentials".to_string()]
    } else {
        vec![scoped]
    }
}

#[cfg(target_os = "macos")]
fn collect_claude_keychain_credentials_for_scope(
    claude_config_dir: &Path,
    ambient_default: bool,
    files: &mut Vec<ProviderAccountMaterializationFile>,
) -> Result<(), DaemonError> {
    for service in claude_keychain_service_names(claude_config_dir, ambient_default) {
        collect_claude_keychain_credentials(&service, files)?;
        if materialization_has_file(files, ".credentials.json") {
            break;
        }
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn collect_claude_keychain_credentials_for_scope(
    _claude_config_dir: &Path,
    _ambient_default: bool,
    _files: &mut [ProviderAccountMaterializationFile],
) -> Result<(), DaemonError> {
    Ok(())
}

#[cfg(target_os = "macos")]
fn collect_claude_keychain_credentials(
    service: &str,
    files: &mut Vec<ProviderAccountMaterializationFile>,
) -> Result<(), DaemonError> {
    let output = crate::process_spawn::command("security")
        .args(["find-generic-password", "-s", service, "-w"])
        .bounded_output()
        .map_err(registry_io("export Claude Keychain credentials"))?;
    if !output.status.success() || output.stdout.is_empty() {
        return Ok(());
    }
    if output.stdout.len() > MAX_MATERIALIZATION_BYTES {
        return Err(registry_error(
            "export Claude Keychain credentials",
            "Claude Keychain credential exceeds the materialization safety limit",
        ));
    }
    if !claude_credentials_are_portable(&output.stdout) {
        return Ok(());
    }
    files.push(ProviderAccountMaterializationFile {
        relative_path: ".credentials.json".to_string(),
        contents_base64: base64::engine::general_purpose::STANDARD.encode(output.stdout),
    });
    Ok(())
}

fn materialization_destination(
    locator: &ProviderAccountLocator,
    relative_path: &str,
) -> Result<PathBuf, DaemonError> {
    let relative = Path::new(relative_path);
    if relative.is_absolute()
        || relative
            .components()
            .any(|component| !matches!(component, std::path::Component::Normal(_)))
    {
        return Err(registry_error(
            "materialize account profile",
            "provider account materialization contains an unsafe relative path",
        ));
    }
    match locator {
        ProviderAccountLocator::Codex { codex_home } => Ok(codex_home.join(relative)),
        ProviderAccountLocator::Claude {
            claude_config_dir, ..
        } => Ok(claude_config_dir.join(relative)),
        ProviderAccountLocator::Opencode {
            xdg_data_home,
            xdg_config_home,
            xdg_state_home,
            opencode_config_dir,
            ..
        } => {
            let mut components = relative.components();
            let root = match components
                .next()
                .and_then(|component| component.as_os_str().to_str())
            {
                Some("data") => xdg_data_home,
                Some("config") => xdg_config_home,
                Some("state") => xdg_state_home,
                Some("opencode-config") => opencode_config_dir,
                _ => {
                    return Err(registry_error(
                        "materialize account profile",
                        "OpenCode materialization path has an unknown root",
                    ));
                }
            };
            Ok(root.join(components.as_path()))
        }
        ProviderAccountLocator::Antigravity { gemini_dir } => Ok(gemini_dir.join(relative)),
    }
}

fn enforce_codex_file_credentials(codex_home: &Path) -> Result<(), DaemonError> {
    let config_path = codex_home.join("config.toml");
    let existing = match fs::read_to_string(&config_path) {
        Ok(existing) => existing,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => {
            return Err(registry_error(
                "configure Codex account profile",
                error.to_string(),
            ));
        }
    };
    let mut replaced = false;
    let mut lines = existing
        .lines()
        .map(|line| {
            if line.trim_start().starts_with("cli_auth_credentials_store") {
                replaced = true;
                "cli_auth_credentials_store = \"file\"".to_string()
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>();
    if !replaced {
        lines.insert(0, "cli_auth_credentials_store = \"file\"".to_string());
    }
    let mut config = lines.join("\n");
    config.push('\n');
    // Every resolve of the default profile lands here, including the external
    // session poller's pass every two seconds; a settled file needs no fsync.
    if config == existing {
        return Ok(());
    }
    atomic_write_private(&config_path, config.as_bytes())
}

fn validate_linked_root(path: &Path) -> Result<PathBuf, DaemonError> {
    let canonical = fs::canonicalize(path).map_err(registry_io("link account profile"))?;
    let metadata = fs::metadata(&canonical).map_err(registry_io("link account profile"))?;
    if !metadata.is_dir() {
        return Err(registry_error(
            "link account profile",
            "linked provider root must be a directory",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.uid() != unsafe { libc::geteuid() } {
            return Err(registry_error(
                "link account profile",
                "linked provider root must be owned by the current user",
            ));
        }
        if metadata.permissions().mode() & 0o077 != 0 {
            let Some(path) = canonical.to_str().or_else(|| path.to_str()) else {
                return Err(registry_error(
                    "link account profile",
                    format!(
                        "Remove group and other permissions from the provider folder at {:?}, then link it again.",
                        canonical
                    ),
                ));
            };
            let quoted = path.replace('\'', "'\\''");
            return Err(registry_error(
                "link account profile",
                format!("Provider folder '{quoted}' is accessible by group or other users. Run chmod go-rwx -- '{quoted}' and link it again."),
            ));
        }
    }
    if canonical
        .ancestors()
        .any(|ancestor| ancestor.join(".git").exists())
    {
        return Err(registry_error(
            "link account profile",
            "repositories and workspaces cannot be provider credential roots",
        ));
    }
    Ok(canonical)
}

fn unique_sibling_path(path: &Path, purpose: &str) -> PathBuf {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("profile");
    loop {
        let suffix: String = rand::thread_rng()
            .sample_iter(&Alphanumeric)
            .take(12)
            .map(char::from)
            .collect();
        let candidate = parent.join(format!(".{name}.{purpose}-{suffix}"));
        if !candidate.exists() {
            return candidate;
        }
    }
}

fn sync_private_tree(root: &Path) -> Result<(), DaemonError> {
    let mut pending = vec![root.to_path_buf()];
    let mut directories = Vec::new();
    while let Some(directory) = pending.pop() {
        directories.push(directory.clone());
        for entry in
            fs::read_dir(&directory).map_err(registry_io("sync account profile replica"))?
        {
            let entry = entry.map_err(registry_io("sync account profile replica"))?;
            let metadata = entry
                .file_type()
                .map_err(registry_io("sync account profile replica"))?;
            if metadata.is_dir() {
                pending.push(entry.path());
            } else if metadata.is_file() {
                fs::File::open(entry.path())
                    .and_then(|file| file.sync_all())
                    .map_err(registry_io("sync account profile replica"))?;
            } else {
                return Err(registry_error(
                    "sync account profile replica",
                    "provider account replica contains an unsupported filesystem entry",
                ));
            }
        }
    }
    directories.sort_by_key(|directory| std::cmp::Reverse(directory.components().count()));
    for directory in directories {
        sync_directory(&directory)?;
    }
    Ok(())
}

fn sync_directory(path: &Path) -> Result<(), DaemonError> {
    fs::File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(registry_io("sync account profile directory"))
}

#[cfg(unix)]
fn require_replica_root_identity(
    parent: &managed_fs::ManagedProviderParent,
    name: &str,
    expected: (u64, u64),
) -> Result<(), DaemonError> {
    if parent.identity(name)? != expected {
        return Err(registry_error(
            "roll back materialized account profile",
            "materialized account root identity changed",
        ));
    }
    Ok(())
}

fn remove_managed_root(root: &Path, registry_path: &Path) -> Result<(), DaemonError> {
    #[cfg(unix)]
    {
        let managed_base = registry_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("provider-accounts");
        let relative = root.strip_prefix(&managed_base).map_err(|_| {
            registry_error(
                "delete managed account profile",
                "path is outside managed accounts",
            )
        })?;
        let components = relative
            .components()
            .map(|component| component.as_os_str().to_str())
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| {
                registry_error("delete managed account profile", "invalid account path")
            })?;
        let [owner, provider, name] = components.as_slice() else {
            return Err(registry_error(
                "delete managed account profile",
                "invalid account path",
            ));
        };
        let parent = managed_fs::ManagedProviderParent::open(registry_path, owner, provider)?;
        parent.remove(name)
    }
    #[cfg(not(unix))]
    {
        validate_managed_directory(root, "delete managed account profile")?;
        let managed_base = registry_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("provider-accounts");
        let canonical_base = fs::canonicalize(&managed_base)
            .map_err(registry_io("delete managed account profile"))?;
        let canonical_root =
            fs::canonicalize(root).map_err(registry_io("delete managed account profile"))?;
        if !canonical_root.starts_with(&canonical_base) || canonical_root == canonical_base {
            return Err(registry_error(
                "delete managed account profile",
                "refusing to delete a path outside the managed account root",
            ));
        }
        fs::remove_dir_all(root).map_err(registry_io("delete managed account profile"))
    }
}

pub fn atomic_write_private(path: &Path, bytes: &[u8]) -> Result<(), DaemonError> {
    atomic_write_private_internal(path, bytes, false)
}

/// Machine-level discovery files use the registry's private-file discipline.
pub fn write_private_machine_file(path: &Path, bytes: &[u8]) -> Result<(), DaemonError> {
    atomic_write_private(path, bytes)
}

fn atomic_write_private_internal(
    path: &Path,
    bytes: &[u8],
    _account_registry_write: bool,
) -> Result<(), DaemonError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    crate::private_directory::create(parent)
        .map_err(registry_io("write account profile registry"))?;
    let suffix: String = rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(8)
        .map(char::from)
        .collect();
    let temporary = parent.join(format!(".account-profiles-{suffix}.tmp"));
    let mut published = false;
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(registry_io("write account profile registry"))?;
        set_private_file_permissions(&temporary)?;
        file.write_all(bytes)
            .map_err(registry_io("write account profile registry"))?;
        file.sync_all()
            .map_err(registry_io("sync account profile registry"))?;
        drop(file);
        fs::rename(&temporary, path).map_err(registry_io("write account profile registry"))?;
        published = true;
        #[cfg(any(test, feature = "test-support"))]
        if _account_registry_write
            && FAIL_ACCOUNT_PROFILE_REGISTRY_PARENT_SYNC_ONCE.with(|fail| fail.replace(false))
        {
            return Err(registry_error(
                "sync account profile registry directory",
                "injected post-rename sync failure",
            ));
        }
        sync_directory(parent)
    })();
    if result.is_err() && !published {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(unix)]
fn set_private_file_permissions(path: &Path) -> Result<(), DaemonError> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
        .map_err(registry_io("secure account profile file"))
}

#[cfg(not(unix))]
fn set_private_file_permissions(_path: &Path) -> Result<(), DaemonError> {
    Ok(())
}

fn registry_io(operation: &'static str) -> impl FnOnce(std::io::Error) -> DaemonError {
    move |error| registry_error(operation, error.to_string())
}

fn registry_error(operation: &'static str, message: impl Into<String>) -> DaemonError {
    DaemonError::LocalTransport {
        operation,
        message: message.into(),
    }
}

fn unsupported_provider(provider: &str) -> DaemonError {
    registry_error(
        "validate account profile",
        format!("provider `{provider}` does not support managed account profiles"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    struct CapacityPolicyFixture {
        name: String,
        provider: String,
        model: String,
        now_ms: u64,
        meters: Vec<CapacityPolicyFixtureMeter>,
        expected_blocked: bool,
    }

    #[derive(Deserialize)]
    struct CapacityPolicyFixtureMeter {
        meter_id: String,
        label: String,
        #[serde(default)]
        service_id: Option<String>,
        kind: ProviderAccountUsageMeterKind,
        state: ProviderAccountUsageMeterState,
        observed_at_ms: u64,
        #[serde(default)]
        resets_at_ms: Option<u64>,
    }

    // MP-08 / MP-10 / MP-11: aliases share the same kernel-local account;
    // another kernel and another owner must never inherit its signed-in state.
    #[test]
    fn claude_modes_resolve_only_the_owning_kernel_profile() {
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestWorktree::new("claude-mode-account-scope");
        let source = ProviderAccountProfileRegistry::open(root.path().join("a.json")).unwrap();
        let target = ProviderAccountProfileRegistry::open(root.path().join("b.json")).unwrap();
        let profile = source.create_managed("local", "claude", "miguel").unwrap();
        source
            .update_observation(
                "local",
                "claude",
                &profile.profile_id,
                ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        for mode in ["claude", "claude-p", "claude-headless"] {
            assert_eq!(
                source
                    .get("local", mode, &profile.profile_id)
                    .unwrap()
                    .auth_state,
                ProviderAccountAuthState::Authenticated
            );
            source
                .require_authenticated("local", mode, &profile.profile_id, None, "test launch")
                .unwrap();
            assert!(source
                .resolve_environment("local", mode, &profile.profile_id)
                .unwrap()
                .contains_key("CLAUDE_CONFIG_DIR"));
            assert!(source
                .find("other-owner", mode, &profile.profile_id)
                .unwrap()
                .is_none());
        }
        for mode in ["claude", "claude-p", "claude-headless"] {
            let error = target.get("local", mode, &profile.profile_id).unwrap_err();
            let mapped = crate::transport::kernel_protocol::map_kernel_error(&error);
            assert!(
                !mapped.retryable,
                "missing {mode} profile requires user action"
            );
            assert!(mapped.message.contains("this kernel"));
            assert!(mapped.message.contains("copy login"));
        }
    }

    #[test]
    fn local_profile_refusals_name_the_account_and_the_recovery_action() {
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestWorktree::new("lane-profile-refusals");
        let registry =
            ProviderAccountProfileRegistry::open(root.path().join("profiles.json")).unwrap();
        let profile = registry
            .create_managed("local", "codex", "private-profile-label")
            .unwrap();
        for (state, code) in [
            (
                ProviderAccountAuthState::Unknown,
                "provider_profile_unverified",
            ),
            (
                ProviderAccountAuthState::NotConfigured,
                "provider_profile_unauthenticated",
            ),
            (
                ProviderAccountAuthState::Expired,
                "provider_profile_unauthenticated",
            ),
            (
                ProviderAccountAuthState::Error,
                "provider_profile_unauthenticated",
            ),
        ] {
            registry
                .update_observation(
                    "local",
                    "codex",
                    &profile.profile_id,
                    state,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
            let error = registry
                .require_authenticated("local", "codex", &profile.profile_id, None, "test launch")
                .unwrap_err();
            let mapped = crate::transport::kernel_protocol::map_kernel_error(&error);
            assert_eq!(mapped.code, code);
            assert!(!mapped.retryable);
            assert!(mapped.message.contains("Provider Accounts"));
            assert!(mapped.message.contains("private-profile-label"));
            assert!(!mapped.message.contains(&profile.profile_id));
        }
    }

    #[test]
    fn admission_capacity_matches_the_shared_client_projection_fixtures() {
        let fixtures: Vec<CapacityPolicyFixture> = serde_json::from_str(include_str!(
            "../../../../fixtures/provider-account-capacity.json"
        ))
        .expect("shared capacity fixtures must remain valid");

        for fixture in fixtures {
            let meters = fixture
                .meters
                .into_iter()
                .map(|meter| ProviderAccountUsageMeter {
                    meter_id: meter.meter_id,
                    label: meter.label,
                    service_id: meter.service_id,
                    kind: meter.kind,
                    scope: ProviderAccountUsageMeterScope::Account,
                    used_percent: None,
                    used: None,
                    remaining: None,
                    total: None,
                    unit: None,
                    window_duration_minutes: None,
                    resets_at_ms: meter.resets_at_ms,
                    state: meter.state,
                    source: "shared_fixture".to_string(),
                    observed_at_ms: meter.observed_at_ms,
                })
                .collect();
            let usage = capacity_snapshot(
                &fixture.provider,
                ProviderAccountUsageAvailability::Available,
                meters,
                fixture.now_ms,
            );
            assert_eq!(
                provider_account_usage_block(
                    &fixture.provider,
                    Some(&fixture.model),
                    &usage,
                    fixture.now_ms,
                )
                .is_some(),
                fixture.expected_blocked,
                "{}",
                fixture.name,
            );
        }
    }

    #[test]
    fn cloud_owner_aliases_local_accounts_without_aliasing_collaborators() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            kernel_id: None,
            kernel_credential: None,
            kernel_public_key_thumbprint: None,
            user_id: "cloud-owner".to_string(),
            ..Default::default()
        });

        assert_eq!(
            provider_account_authority_owner_user_id(&config, "cloud-owner"),
            crate::session::DEFAULT_LOCAL_USER_ID
        );
        assert_eq!(
            provider_account_authority_owner_user_id(&config, "collaborator"),
            "collaborator"
        );
        assert_eq!(
            provider_account_authority_owner_user_id(
                &config,
                crate::session::DEFAULT_LOCAL_USER_ID,
            ),
            crate::session::DEFAULT_LOCAL_USER_ID
        );
    }

    #[test]
    fn unfinished_account_name_can_be_reused_but_signed_in_name_cannot() {
        let (root, registry) = fixture();
        let first = registry
            .create_managed("owner-a", "claude", "chariox")
            .unwrap();
        let retry = registry
            .create_managed("owner-a", "claude", "CHARIOX")
            .unwrap();
        assert_eq!(retry.profile_id, first.profile_id);
        registry
            .update_observation(
                "owner-a",
                "claude",
                &first.profile_id,
                ProviderAccountAuthState::NotConfigured,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        assert_eq!(
            registry
                .create_managed("owner-a", "claude", "chariox")
                .unwrap()
                .profile_id,
            first.profile_id
        );
        registry
            .update_observation(
                "owner-a",
                "claude",
                &first.profile_id,
                ProviderAccountAuthState::Authenticated,
                Some("person@example.test".into()),
                Some("pro".into()),
                None,
                None,
            )
            .unwrap();
        let error = registry
            .create_managed("owner-a", "claude", "chariox")
            .unwrap_err();
        let mapped = crate::transport::kernel_protocol::map_kernel_error(&error);
        assert_eq!(mapped.code, "provider_account_name_taken");
        assert_eq!(
            mapped.message,
            "An account named chariox already exists. Choose another name."
        );
        fs::remove_dir_all(root).unwrap();
    }

    fn fixture() -> (PathBuf, ProviderAccountProfileRegistry) {
        let root = std::env::temp_dir().join(format!(
            "chariox-account-profile-test-{}-{}",
            std::process::id(),
            rand::thread_rng().gen::<u64>()
        ));
        fs::create_dir_all(&root).unwrap();
        let registry = ProviderAccountProfileRegistry::open(root.join("accounts.json")).unwrap();
        (root, registry)
    }

    fn codex_replica_materialization(
        profile_id: &str,
        is_default: bool,
    ) -> ProviderAccountMaterialization {
        ProviderAccountMaterialization {
            profile: ProviderAccountReplicaMetadata {
                provider_account_id: None,
                owner_user_id: "owner-a".to_string(),
                provider: "codex".to_string(),
                profile_id: profile_id.to_string(),
                label: profile_id.to_string(),
                origin: ProviderAccountProfileOrigin::CharioxCreated,
                is_default,
            },
            files: vec![ProviderAccountMaterializationFile {
                relative_path: "auth.json".to_string(),
                contents_base64: base64::engine::general_purpose::STANDARD
                    .encode(br#"{"token":"fixture"}"#),
            }],
            generated_at_ms: 1,
        }
    }

    fn remove_current_replica_fields(registry_path: &Path) {
        let mut document: serde_json::Value =
            serde_json::from_slice(&fs::read(registry_path).unwrap()).unwrap();
        let profile = document["profiles"][0].as_object_mut().unwrap();
        for field in [
            "pending_native_validation",
            "legacy_unpinned_replica",
            "replica_root_identity",
            "replica_previous_default_profile_id",
        ] {
            profile.remove(field);
        }
        fs::write(registry_path, serde_json::to_vec(&document).unwrap()).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn replica_pending_native_validation_rolls_back_after_reopen() {
        let (root, registry) = fixture();
        let registry_path = root.join("accounts.json");
        let original = codex_replica_materialization("interrupted", false);
        registry
            .materialize_replica_with_rollback_state("owner-a", &original)
            .expect("materialization should commit before native validation");
        drop(registry);

        let reopened = ProviderAccountProfileRegistry::open(&registry_path)
            .expect("reopen must recover the unfinished native validation");
        assert!(
            reopened.get("owner-a", "codex", "interrupted").is_err(),
            "an unvalidated replica must not become an authoritative worker profile"
        );
        reopened
            .materialize_replica_with_rollback_state("owner-a", &original)
            .expect("corrected materialization must be able to retry");
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn legacy_failed_codex_replica_is_retryable_after_reopen() {
        let (root, registry) = fixture();
        let registry_path = root.join("accounts.json");
        let original = codex_replica_materialization("legacy-failed", false);
        registry
            .materialize_replica_with_rollback_state("owner-a", &original)
            .expect("old materialization should commit");
        registry
            .update_observation(
                "owner-a",
                "codex",
                "legacy-failed",
                ProviderAccountAuthState::NotConfigured,
                None,
                None,
                None,
                None,
            )
            .expect("old native validation should record failure");
        drop(registry);

        remove_current_replica_fields(&registry_path);

        let reopened = ProviderAccountProfileRegistry::open(&registry_path)
            .expect("legacy failed replica should reconcile");
        reopened
            .get("owner-a", "codex", "legacy-failed")
            .expect("old worker data must remain registered until native validation");
        let observed_identity = reopened
            .legacy_replica_root_identity("owner-a", "codex", "legacy-failed")
            .expect("inspect old root");
        let retained = reopened
            .retain_failed_legacy_replica("owner-a", "codex", "legacy-failed", observed_identity)
            .expect("failed old replica should be retained")
            .expect("old root should exist");
        assert_eq!(
            fs::read(retained.join("codex/auth.json")).unwrap(),
            br#"{"token":"fixture"}"#
        );
        assert!(
            reopened.get("owner-a", "codex", "legacy-failed").is_err(),
            "a failed base-format replica must not block corrected materialization"
        );
        reopened
            .materialize_replica_with_rollback_state("owner-a", &original)
            .expect("corrected materialization should retry");
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn legacy_failed_replica_does_not_retain_a_root_swapped_after_observation() {
        let (root, registry) = fixture();
        let registry_path = root.join("accounts.json");
        registry
            .materialize_replica_with_rollback_state(
                "owner-a",
                &codex_replica_materialization("legacy-failed", false),
            )
            .expect("old materialization should commit");
        registry
            .update_observation(
                "owner-a",
                "codex",
                "legacy-failed",
                ProviderAccountAuthState::NotConfigured,
                None,
                None,
                None,
                None,
            )
            .expect("native observation should record failure");
        drop(registry);
        remove_current_replica_fields(&registry_path);
        let reopened = ProviderAccountProfileRegistry::open(&registry_path)
            .expect("old registry should reopen");
        let parent = managed_fs::ManagedProviderParent::open(&registry_path, "owner-a", "codex")
            .expect("provider parent should exist");
        let observed_identity = parent.identity("legacy-failed").expect("pin old root");
        reopened
            .update_observation(
                "owner-a",
                "codex",
                "legacy-failed",
                ProviderAccountAuthState::NotConfigured,
                None,
                None,
                None,
                None,
            )
            .expect("fresh native observation should complete");
        let provider_root = root.join("provider-accounts/owner-a/codex");
        let old_root = provider_root.join("legacy-failed");
        fs::rename(&old_root, provider_root.join("spare")).expect("move observed root away");
        fs::create_dir_all(&old_root).expect("install another real directory");
        fs::write(old_root.join("marker"), b"sibling").expect("mark replacement root");

        assert!(
            reopened
                .retain_failed_legacy_replica(
                    "owner-a",
                    "codex",
                    "legacy-failed",
                    Some(observed_identity),
                )
                .is_err(),
            "retention must reject a root that changed after observation"
        );
        assert_ne!(parent.identity("legacy-failed").unwrap(), observed_identity);
        assert_eq!(fs::read(old_root.join("marker")).unwrap(), b"sibling");

        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn legacy_failed_opencode_replica_is_retryable_after_reopen() {
        let (root, registry) = fixture();
        let registry_path = root.join("accounts.json");
        let mut original = codex_replica_materialization("legacy-opencode", false);
        original.profile.provider = "opencode".to_string();
        original.files[0].relative_path = "data/opencode/credentials.json".to_string();
        registry
            .materialize_replica_with_rollback_state("owner-a", &original)
            .expect("old OpenCode materialization should commit");
        registry
            .update_observation(
                "owner-a",
                "opencode",
                "legacy-opencode",
                ProviderAccountAuthState::Error,
                None,
                None,
                None,
                None,
            )
            .expect("old native validation should record failure");
        drop(registry);
        remove_current_replica_fields(&registry_path);

        let reopened = ProviderAccountProfileRegistry::open(&registry_path)
            .expect("legacy failed OpenCode replica should reconcile");
        let observed_identity = reopened
            .legacy_replica_root_identity("owner-a", "opencode", "legacy-opencode")
            .expect("inspect old root");
        let retained = reopened
            .retain_failed_legacy_replica(
                "owner-a",
                "opencode",
                "legacy-opencode",
                observed_identity,
            )
            .expect("failed old OpenCode replica should be retained")
            .expect("old root should exist");
        assert_eq!(
            fs::read(retained.join("data/opencode/credentials.json")).unwrap(),
            br#"{"token":"fixture"}"#
        );
        assert!(reopened
            .get("owner-a", "opencode", "legacy-opencode")
            .is_err());
        reopened
            .materialize_replica_with_rollback_state("owner-a", &original)
            .expect("corrected OpenCode materialization should retry");
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn legacy_authenticated_replica_preserves_worker_credentials() {
        let (root, registry) = fixture();
        let registry_path = root.join("accounts.json");
        registry
            .materialize_replica_with_rollback_state(
                "owner-a",
                &codex_replica_materialization("legacy-valid", false),
            )
            .expect("old materialization should commit");
        registry
            .update_observation(
                "owner-a",
                "codex",
                "legacy-valid",
                ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .expect("old native validation should succeed");
        registry
            .mark_materialized_replica_validated("owner-a", "codex", "legacy-valid")
            .expect("commit validation phase");
        let credential = root.join("provider-accounts/owner-a/codex/legacy-valid/codex/auth.json");
        fs::write(&credential, br#"{"token":"worker-owned"}"#)
            .expect("worker may rotate credentials");
        drop(registry);
        remove_current_replica_fields(&registry_path);

        let reopened = ProviderAccountProfileRegistry::open(&registry_path)
            .expect("legacy authenticated profile should survive reopen");
        reopened
            .get("owner-a", "codex", "legacy-valid")
            .expect("worker profile should remain registered");
        let observed_identity = reopened
            .legacy_replica_root_identity("owner-a", "codex", "legacy-valid")
            .expect("inspect old root")
            .expect("old root should exist");
        reopened
            .pin_validated_legacy_replica("owner-a", "codex", "legacy-valid", observed_identity)
            .expect("authenticated old worker profile should be pinned without replacement");
        assert_eq!(
            fs::read(&credential).unwrap(),
            br#"{"token":"worker-owned"}"#
        );
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn validated_replica_preserves_worker_owned_credentials_after_reopen() {
        let (root, registry) = fixture();
        let registry_path = root.join("accounts.json");
        registry
            .materialize_replica_with_rollback_state(
                "owner-a",
                &codex_replica_materialization("validated", false),
            )
            .expect("materialize replica");
        registry
            .update_observation(
                "owner-a",
                "codex",
                "validated",
                ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .expect("provider-native validation should succeed");
        registry
            .mark_materialized_replica_validated("owner-a", "codex", "validated")
            .expect("commit validation phase");
        let credential = root.join("provider-accounts/owner-a/codex/validated/codex/auth.json");
        fs::write(&credential, br#"{"token":"worker-owned"}"#)
            .expect("worker may rotate credentials");
        drop(registry);

        let reopened = ProviderAccountProfileRegistry::open(&registry_path)
            .expect("validated replica should survive restart");
        reopened
            .get("owner-a", "codex", "validated")
            .expect("validated worker profile should remain registered");
        assert_eq!(
            fs::read(&credential).expect("worker credentials should remain"),
            br#"{"token":"worker-owned"}"#
        );
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn validated_replica_cannot_be_rolled_back_after_auth_changes() {
        let (root, registry) = fixture();
        let registry_path = root.join("accounts.json");
        registry
            .materialize_replica_with_rollback_state(
                "owner-a",
                &codex_replica_materialization("validated", false),
            )
            .expect("materialize replica");
        registry
            .update_observation(
                "owner-a",
                "codex",
                "validated",
                ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .expect("native authentication succeeded");
        registry
            .mark_materialized_replica_validated("owner-a", "codex", "validated")
            .expect("validation is durable");
        registry
            .update_observation(
                "owner-a",
                "codex",
                "validated",
                ProviderAccountAuthState::NotConfigured,
                None,
                None,
                None,
                None,
            )
            .expect("worker later logs out");
        let managed_root = root.join("provider-accounts/owner-a/codex/validated");
        let rollback_root = materialized_replica_rollback_root(&managed_root);
        fs::rename(&managed_root, &rollback_root).expect("simulate stale rollback rename");
        let credential = rollback_root.join("codex/auth.json");
        drop(registry);

        assert!(
            ProviderAccountProfileRegistry::open(&registry_path).is_err(),
            "validated worker profile must not enter rollback recovery"
        );
        assert!(
            credential.is_file(),
            "worker credentials must not be deleted"
        );

        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn failed_rollback_registry_sync_recovers_pending_validation_after_reopen() {
        let (root, registry) = fixture();
        let registry_path = root.join("accounts.json");
        registry
            .materialize_replica_with_rollback_state(
                "owner-a",
                &codex_replica_materialization("interrupted", false),
            )
            .expect("materialize replica before native validation");
        FAIL_ACCOUNT_PROFILE_REGISTRY_PARENT_SYNC_ONCE.with(|fail| fail.set(true));
        registry
            .rollback_materialized_replica("owner-a", "codex", "interrupted")
            .expect_err("injected registry sync failure must interrupt rollback");
        drop(registry);

        let reopened = ProviderAccountProfileRegistry::open(&registry_path)
            .expect("reopen must recover the unfinished rollback");
        assert!(reopened.get("owner-a", "codex", "interrupted").is_err());
        let mut corrected = codex_replica_materialization("interrupted", false);
        corrected.files[0].contents_base64 =
            base64::engine::general_purpose::STANDARD.encode(br#"{"token":"corrected"}"#);
        reopened
            .materialize_replica_with_rollback_state("owner-a", &corrected)
            .expect("corrected materialization must retry after reopen");
        assert_eq!(
            fs::read_to_string(
                root.join("provider-accounts/owner-a/codex/interrupted/codex/auth.json")
            )
            .unwrap(),
            r#"{"token":"corrected"}"#
        );
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn missing_unvalidated_replica_root_does_not_block_corrected_retry() {
        let (root, registry) = fixture();
        let registry_path = root.join("accounts.json");
        registry
            .materialize_replica_with_rollback_state(
                "owner-a",
                &codex_replica_materialization("interrupted", false),
            )
            .expect("materialize replica before native validation");
        let managed_root = root.join("provider-accounts/owner-a/codex/interrupted");
        fs::remove_dir_all(&managed_root).expect("simulate worker removing the unvalidated root");
        drop(registry);

        let reopened = ProviderAccountProfileRegistry::open(&registry_path)
            .expect("missing unvalidated files must not make the registry unusable");
        assert!(reopened.get("owner-a", "codex", "interrupted").is_err());
        reopened
            .materialize_replica_with_rollback_state(
                "owner-a",
                &codex_replica_materialization("interrupted", false),
            )
            .expect("corrected transfer must be able to create a new root");
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn missing_unvalidated_replica_parent_does_not_block_corrected_retry() {
        let (root, registry) = fixture();
        let registry_path = root.join("accounts.json");
        let replica = codex_replica_materialization("interrupted", false);
        registry
            .materialize_replica_with_rollback_state("owner-a", &replica)
            .expect("materialize replica before native validation");
        let provider_parent = root.join("provider-accounts/owner-a/codex");
        fs::remove_dir_all(&provider_parent)
            .expect("simulate loss of the unvalidated provider directory");
        drop(registry);

        let reopened = ProviderAccountProfileRegistry::open(&registry_path)
            .expect("missing provider directory must not make the registry unusable");
        assert!(reopened.get("owner-a", "codex", "interrupted").is_err());
        reopened
            .materialize_replica_with_rollback_state("owner-a", &replica)
            .expect("corrected transfer must recreate the provider directory");
        assert!(provider_parent
            .join("interrupted/codex/auth.json")
            .is_file());
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn replica_rollback_rejects_a_symlink_swapped_managed_root() {
        use std::os::unix::fs::symlink;

        let (root, registry) = fixture();
        registry
            .materialize_replica("owner-a", &codex_replica_materialization("sibling", false))
            .expect("materialize sibling replica");
        registry
            .materialize_replica_with_rollback_state(
                "owner-a",
                &codex_replica_materialization("failed", false),
            )
            .expect("materialize failed replica");
        let provider_root = root.join("provider-accounts/owner-a/codex");
        let sibling_root = provider_root.join("sibling");
        let failed_root = provider_root.join("failed");
        let sibling_credential = sibling_root.join("codex/auth.json");
        fs::remove_dir_all(&failed_root).expect("swap out failed replica root");
        symlink(&sibling_root, &failed_root).expect("install swapped root symlink");

        let error = registry
            .rollback_materialized_replica("owner-a", "codex", "failed")
            .expect_err("rollback must reject a symlink-swapped root");

        assert!(error.to_string().contains("managed account"), "{error}");
        assert!(fs::symlink_metadata(&failed_root)
            .expect("swapped symlink should survive")
            .file_type()
            .is_symlink());
        assert_eq!(
            fs::read_to_string(&sibling_credential).expect("sibling credential should survive"),
            r#"{"token":"fixture"}"#
        );
        registry
            .get("owner-a", "codex", "failed")
            .expect("failed replica registration should remain recoverable");

        fs::remove_file(&failed_root).expect("remove test symlink");
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn replica_rollback_rejects_a_real_directory_swapped_managed_root_after_reopen() {
        let (root, registry) = fixture();
        registry
            .materialize_replica("owner-a", &codex_replica_materialization("sibling", false))
            .expect("materialize sibling replica");
        registry
            .materialize_replica("owner-a", &codex_replica_materialization("failed", false))
            .expect("materialize failed replica");
        let registry_path = root.join("accounts.json");
        let provider_root = root.join("provider-accounts/owner-a/codex");
        let failed_root = provider_root.join("failed");
        let sibling_root = provider_root.join("sibling");
        fs::write(failed_root.join("marker"), b"failed").unwrap();
        fs::write(sibling_root.join("marker"), b"sibling").unwrap();
        drop(registry);

        let reopened = ProviderAccountProfileRegistry::open(&registry_path)
            .expect("reopen registry before directory swap");
        let spare_root = provider_root.join("spare");
        fs::rename(&failed_root, &spare_root).unwrap();
        fs::rename(&sibling_root, &failed_root).unwrap();
        fs::rename(&spare_root, &sibling_root).unwrap();

        reopened
            .rollback_materialized_replica("owner-a", "codex", "failed")
            .expect_err("rollback must not delete a swapped sibling directory");
        assert_eq!(fs::read(failed_root.join("marker")).unwrap(), b"sibling");
        assert_eq!(fs::read(sibling_root.join("marker")).unwrap(), b"failed");
        reopened
            .get("owner-a", "codex", "failed")
            .expect("failed replica registration must remain");
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn replica_rollback_rejects_a_symlink_swapped_managed_ancestor() {
        use std::os::unix::fs::symlink;

        let (root, registry) = fixture();
        let mut sibling = codex_replica_materialization("failed", false);
        sibling.profile.owner_user_id = "owner-b".to_string();
        registry
            .materialize_replica("owner-b", &sibling)
            .expect("materialize sibling replica");
        registry
            .materialize_replica("owner-a", &codex_replica_materialization("failed", false))
            .expect("materialize failed replica");

        let owner_a_provider = root.join("provider-accounts/owner-a/codex");
        let owner_b_provider = root.join("provider-accounts/owner-b/codex");
        let preserved_owner_a = root.join("owner-a-provider-before-swap");
        let sibling_credential = owner_b_provider.join("failed/codex/auth.json");
        fs::rename(&owner_a_provider, &preserved_owner_a)
            .expect("move owner-a provider directory aside");
        symlink(&owner_b_provider, &owner_a_provider).expect("swap owner-a provider ancestor");

        let result = registry.rollback_materialized_replica("owner-a", "codex", "failed");
        assert!(result.is_err(), "rollback must reject a symlinked ancestor");
        assert_eq!(
            fs::read_to_string(&sibling_credential).expect("sibling credential must survive"),
            r#"{"token":"fixture"}"#
        );
        registry
            .get("owner-a", "codex", "failed")
            .expect("failed replica registration must remain");

        fs::remove_file(&owner_a_provider).expect("remove test symlink");
        fs::rename(&preserved_owner_a, &owner_a_provider)
            .expect("restore owner-a provider directory");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn replica_rollback_registry_failure_restores_registry_and_root_for_reopen() {
        let (root, registry) = fixture();
        let registry_path = root.join("accounts.json");
        registry
            .materialize_replica("owner-a", &codex_replica_materialization("failed", false))
            .expect("materialize failed replica");
        let managed_root = root.join("provider-accounts/owner-a/codex/failed");
        let credential = managed_root.join("codex/auth.json");

        FAIL_ACCOUNT_PROFILE_REGISTRY_PARENT_SYNC_ONCE.with(|fail| fail.set(true));
        registry
            .rollback_materialized_replica("owner-a", "codex", "failed")
            .expect_err("injected registry persistence failure must fail rollback");
        assert!(credential.is_file(), "replica root must be restored");
        registry
            .get("owner-a", "codex", "failed")
            .expect("in-memory registration must be restored");
        drop(registry);

        let reopened = ProviderAccountProfileRegistry::open(&registry_path)
            .expect("reopen registry after rollback failure");
        reopened
            .get("owner-a", "codex", "failed")
            .expect("durable registration must be restored");
        assert!(credential.is_file(), "durable replica root must survive");

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn replica_rollback_reopens_after_interrupted_root_staging() {
        let (root, registry) = fixture();
        let registry_path = root.join("accounts.json");
        registry
            .materialize_replica("owner-a", &codex_replica_materialization("first", false))
            .expect("materialize first replica");
        registry
            .materialize_replica("owner-a", &codex_replica_materialization("previous", true))
            .expect("materialize previous default");
        registry
            .materialize_replica_with_rollback_state(
                "owner-a",
                &codex_replica_materialization("failed", true),
            )
            .expect("materialize failed default");
        let managed_root = root.join("provider-accounts/owner-a/codex/failed");
        let rollback_root = materialized_replica_rollback_root(&managed_root);
        fs::rename(&managed_root, &rollback_root)
            .expect("simulate interruption after rollback root staging");
        drop(registry);

        let reopened = ProviderAccountProfileRegistry::open(&registry_path)
            .expect("reopen interrupted registry");
        assert!(reopened.get("owner-a", "codex", "failed").is_err());
        assert_eq!(
            reopened
                .get("owner-a", "codex", "default")
                .expect("restore exact prior default")
                .profile_id,
            "previous"
        );
        assert!(!rollback_root.exists(), "staged root must be cleaned");
        reopened
            .materialize_replica("owner-a", &codex_replica_materialization("failed", true))
            .expect("corrected materialization may retry after reopen");
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn replica_rollback_recovers_after_staging_sync_failure() {
        let (root, registry) = fixture();
        let registry_path = root.join("accounts.json");
        registry
            .materialize_replica("owner-a", &codex_replica_materialization("previous", true))
            .expect("materialize prior default");
        registry
            .materialize_replica_with_rollback_state(
                "owner-a",
                &codex_replica_materialization("failed", true),
            )
            .expect("materialize failed default");
        FAIL_REPLICA_ROLLBACK_STAGING_SYNC_ONCE.with(|fail| fail.set(true));
        let error = registry
            .rollback_materialized_replica("owner-a", "codex", "failed")
            .expect_err("injected staging sync failure must interrupt rollback");
        assert!(error.to_string().contains("injected staging sync failure"));
        let managed_root = root.join("provider-accounts/owner-a/codex/failed");
        let rollback_root = materialized_replica_rollback_root(&managed_root);
        assert!(
            rollback_root.is_dir(),
            "staged root must remain recoverable"
        );
        drop(registry);

        let reopened = ProviderAccountProfileRegistry::open(&registry_path)
            .expect("recover rollback when registry reopens");
        assert!(reopened.get("owner-a", "codex", "failed").is_err());
        assert_eq!(
            reopened
                .get("owner-a", "codex", "default")
                .expect("restore exact prior default")
                .profile_id,
            "previous"
        );
        assert!(!rollback_root.exists(), "staged root must be cleaned");
        reopened
            .materialize_replica("owner-a", &codex_replica_materialization("failed", true))
            .expect("corrected materialization may retry after reopen");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn replica_materialization_cleans_committed_rollback_residue_before_retry() {
        let (root, registry) = fixture();
        let registry_path = root.join("accounts.json");
        registry
            .materialize_replica_with_rollback_state(
                "owner-a",
                &codex_replica_materialization("failed", false),
            )
            .expect("materialize failed replica");
        FAIL_REPLICA_ROLLBACK_CLEANUP_ONCE.with(|fail| fail.set(true));
        let error = registry
            .rollback_materialized_replica("owner-a", "codex", "failed")
            .expect_err("injected cleanup failure must leave staged residue");
        assert!(error.to_string().contains("injected cleanup failure"));
        let managed_root = root.join("provider-accounts/owner-a/codex/failed");
        let rollback_root = materialized_replica_rollback_root(&managed_root);
        assert!(rollback_root.is_dir(), "rollback residue must remain");
        drop(registry);

        let reopened = ProviderAccountProfileRegistry::open(&registry_path)
            .expect("reopen registry with committed rollback residue");
        reopened
            .materialize_replica_with_rollback_state(
                "owner-a",
                &codex_replica_materialization("failed", false),
            )
            .expect("retry corrected materialization");
        assert!(
            !rollback_root.exists(),
            "committed rollback residue must be cleaned"
        );
        reopened
            .rollback_materialized_replica("owner-a", "codex", "failed")
            .expect("later failed validation can roll back without a collision");
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn missing_provider_parent_does_not_block_pending_cleanup_recovery() {
        let (root, registry) = fixture();
        let registry_path = root.join("accounts.json");
        let replica = codex_replica_materialization("failed", false);
        registry
            .materialize_replica_with_rollback_state("owner-a", &replica)
            .expect("materialize replica before rollback");
        FAIL_REPLICA_ROLLBACK_CLEANUP_ONCE.with(|fail| fail.set(true));
        registry
            .rollback_materialized_replica("owner-a", "codex", "failed")
            .expect_err("leave durable cleanup pending");
        let provider_parent = root.join("provider-accounts/owner-a/codex");
        fs::remove_dir_all(&provider_parent)
            .expect("simulate loss of the provider directory during cleanup");
        drop(registry);

        let reopened = ProviderAccountProfileRegistry::open(&registry_path)
            .expect("missing cleanup directory must not block registry reopen");
        reopened
            .materialize_replica("owner-a", &replica)
            .expect("corrected transfer must recreate the provider directory");
        assert!(provider_parent.join("failed/codex/auth.json").is_file());
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn replica_cleanup_reconciles_identity_matching_root_restored_after_registry_commit() {
        let (root, registry) = fixture();
        let registry_path = root.join("accounts.json");
        registry
            .materialize_replica_with_rollback_state(
                "owner-a",
                &codex_replica_materialization("failed", false),
            )
            .expect("materialize failed replica");
        FAIL_REPLICA_ROLLBACK_CLEANUP_ONCE.with(|fail| fail.set(true));
        registry
            .rollback_materialized_replica("owner-a", "codex", "failed")
            .expect_err("leave durable cleanup pending");
        let managed_root = root.join("provider-accounts/owner-a/codex/failed");
        let rollback_root = materialized_replica_rollback_root(&managed_root);
        fs::rename(&rollback_root, &managed_root)
            .expect("simulate root restoration after a failed registry restore");
        drop(registry);

        let reopened = ProviderAccountProfileRegistry::open(&registry_path)
            .expect("reconcile the pending cleanup at its restored name");
        reopened
            .materialize_replica("owner-a", &codex_replica_materialization("failed", false))
            .expect("corrected materialization must not be blocked by an orphaned root");
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn replica_cleanup_refuses_a_sibling_swapped_into_the_restored_root() {
        let (root, registry) = fixture();
        let registry_path = root.join("accounts.json");
        registry
            .materialize_replica("owner-a", &codex_replica_materialization("sibling", false))
            .expect("materialize sibling replica");
        registry
            .materialize_replica_with_rollback_state(
                "owner-a",
                &codex_replica_materialization("failed", false),
            )
            .expect("materialize failed replica");
        FAIL_REPLICA_ROLLBACK_CLEANUP_ONCE.with(|fail| fail.set(true));
        registry
            .rollback_materialized_replica("owner-a", "codex", "failed")
            .expect_err("leave durable cleanup pending");
        let provider_root = root.join("provider-accounts/owner-a/codex");
        let managed_root = provider_root.join("failed");
        let rollback_root = materialized_replica_rollback_root(&managed_root);
        let sibling_root = provider_root.join("sibling");
        fs::rename(&rollback_root, provider_root.join("spare")).unwrap();
        fs::rename(&sibling_root, &managed_root).unwrap();
        drop(registry);

        assert!(
            ProviderAccountProfileRegistry::open(&registry_path).is_err(),
            "cleanup must reject a different real directory at the restored name"
        );
        assert_eq!(
            fs::read_to_string(managed_root.join("codex/auth.json")).unwrap(),
            r#"{"token":"fixture"}"#,
            "sibling credentials must survive identity mismatch"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn replica_cleanup_rejects_a_real_directory_swapped_into_committed_residue() {
        let (root, registry) = fixture();
        let registry_path = root.join("accounts.json");
        registry
            .materialize_replica("owner-a", &codex_replica_materialization("sibling", false))
            .expect("materialize sibling replica");
        registry
            .materialize_replica_with_rollback_state(
                "owner-a",
                &codex_replica_materialization("failed", false),
            )
            .expect("materialize failed replica");
        let provider_root = root.join("provider-accounts/owner-a/codex");
        let failed_root = provider_root.join("failed");
        let sibling_root = provider_root.join("sibling");
        fs::write(failed_root.join("marker"), b"failed").unwrap();
        fs::write(sibling_root.join("marker"), b"sibling").unwrap();

        FAIL_REPLICA_ROLLBACK_CLEANUP_ONCE.with(|fail| fail.set(true));
        registry
            .rollback_materialized_replica("owner-a", "codex", "failed")
            .expect_err("injected cleanup failure leaves committed rollback residue");
        let rollback_root = materialized_replica_rollback_root(&failed_root);
        let spare_root = provider_root.join("spare");
        fs::rename(&rollback_root, &spare_root).unwrap();
        fs::rename(&sibling_root, &rollback_root).unwrap();
        fs::rename(&spare_root, &sibling_root).unwrap();
        drop(registry);

        let retry = ProviderAccountProfileRegistry::open(&registry_path).and_then(|reopened| {
            reopened.materialize_replica("owner-a", &codex_replica_materialization("failed", false))
        });
        let rollback_marker = fs::read(rollback_root.join("marker"));
        let sibling_marker = fs::read(sibling_root.join("marker"));
        let _ = fs::remove_dir_all(root);
        assert!(retry.is_err(), "retry must not delete a swapped sibling");
        assert_eq!(rollback_marker.unwrap(), b"sibling");
        assert_eq!(sibling_marker.unwrap(), b"failed");
    }

    #[test]
    fn replica_rollback_rejects_an_authenticated_worker_owned_profile() {
        let (root, registry) = fixture();
        registry
            .materialize_replica(
                "owner-a",
                &codex_replica_materialization("worker-owned", false),
            )
            .expect("materialize worker replica");
        registry
            .update_observation(
                "owner-a",
                "codex",
                "worker-owned",
                ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .expect("authenticate worker profile");

        registry
            .rollback_materialized_replica("owner-a", "codex", "worker-owned")
            .expect_err("authenticated worker-owned replica must not be rolled back");
        registry
            .require_authenticated(
                "owner-a",
                "codex",
                "worker-owned",
                None,
                "test worker profile",
            )
            .expect("authenticated worker-owned replica must survive");

        let _ = fs::remove_dir_all(root);
    }

    fn usage_meter(observed_at_ms: u64) -> ProviderAccountUsageMeter {
        ProviderAccountUsageMeter {
            meter_id: "rate_limit/five_hour".to_string(),
            label: "5-hour".to_string(),
            service_id: None,
            kind: ProviderAccountUsageMeterKind::RollingLimit,
            scope: ProviderAccountUsageMeterScope::Account,
            used_percent: Some(21.0),
            used: None,
            remaining: None,
            total: None,
            unit: None,
            window_duration_minutes: Some(5 * 60),
            resets_at_ms: None,
            state: ProviderAccountUsageMeterState::Healthy,
            source: "claude.status_line".to_string(),
            observed_at_ms,
        }
    }

    fn capacity_meter(
        label: &str,
        kind: ProviderAccountUsageMeterKind,
        state: ProviderAccountUsageMeterState,
        observed_at_ms: u64,
        resets_at_ms: Option<u64>,
    ) -> ProviderAccountUsageMeter {
        ProviderAccountUsageMeter {
            meter_id: label.to_ascii_lowercase().replace(' ', "_"),
            label: label.to_string(),
            service_id: None,
            kind,
            scope: ProviderAccountUsageMeterScope::Account,
            used_percent: None,
            used: None,
            remaining: None,
            total: None,
            unit: None,
            window_duration_minutes: None,
            resets_at_ms,
            state,
            source: "test".to_string(),
            observed_at_ms,
        }
    }

    fn capacity_snapshot(
        provider: &str,
        availability: ProviderAccountUsageAvailability,
        meters: Vec<ProviderAccountUsageMeter>,
        observed_at_ms: u64,
    ) -> ProviderAccountUsageSnapshot {
        ProviderAccountUsageSnapshot {
            profile_id: "profile-a".to_string(),
            provider: provider.to_string(),
            availability,
            meters,
            observed_at_ms: Some(observed_at_ms),
            source: "test".to_string(),
            management_url: None,
        }
    }

    #[test]
    fn usage_limit_recovery_requires_new_complete_capacity_and_uses_the_model_bucket() {
        let (root, registry) = fixture();
        let mut profile = registry.create_managed("owner-a", "codex", "Work").unwrap();
        profile.auth_state = ProviderAccountAuthState::Authenticated;
        let now = PROVIDER_USAGE_STALE_AFTER_MS * 2;
        let mut general = capacity_meter(
            "Weekly",
            ProviderAccountUsageMeterKind::RollingLimit,
            ProviderAccountUsageMeterState::Exhausted,
            now,
            Some(now + 60_000),
        );
        general.meter_id = "rolling/10080/codex".into();
        let mut spark = capacity_meter(
            "Spark",
            ProviderAccountUsageMeterKind::RollingLimit,
            ProviderAccountUsageMeterState::Healthy,
            now,
            Some(now + 120_000),
        );
        spark.meter_id = "rolling/300/codex_bengalfox".into();
        profile.usage = capacity_snapshot(
            "codex",
            ProviderAccountUsageAvailability::Available,
            vec![general.clone(), spark],
            now,
        );
        assert_eq!(
            profile.usage_limit_reset_at_ms(Some("gpt-5.6-luna"), now),
            Some(now + 60_000)
        );
        assert!(!profile.usage_capacity_observed_after(Some("gpt-5.6-luna"), now - 1, now));
        assert!(profile.usage_capacity_observed_after(Some("gpt-5.3-codex-spark"), now - 1, now));
        profile.usage.meters[0].state = ProviderAccountUsageMeterState::Healthy;
        assert!(profile.usage_capacity_observed_after(Some("gpt-5.6-luna"), now - 1, now));
        assert!(!profile.usage_capacity_observed_after(Some("gpt-5.6-luna"), now, now));
        profile.usage.meters.push(general);
        profile.usage.meters.last_mut().unwrap().observed_at_ms = now - 2;
        assert!(
            !profile.usage_capacity_observed_after(Some("gpt-5.6-luna"), now - 1, now),
            "an older exhausted window cannot be ignored"
        );
        profile.usage.availability = ProviderAccountUsageAvailability::Partial;
        assert!(profile.usage_capacity_observed_after(Some("gpt-5.3-codex-spark"), now - 1, now));
        let quota = profile.usage.meters[0].clone();
        let mut credits = capacity_meter(
            "Credits",
            ProviderAccountUsageMeterKind::CreditBalance,
            ProviderAccountUsageMeterState::Exhausted,
            now,
            None,
        );
        credits.meter_id = "credits/codex".into();
        profile.usage.meters = vec![quota, credits];
        assert!(profile.usage_capacity_observed_after(Some("gpt-5.6-luna"), now - 1, now));
        profile.usage.availability = ProviderAccountUsageAvailability::Unavailable;
        assert!(!profile.usage_capacity_observed_after(Some("gpt-5.6-luna"), now - 1, now));
        profile.usage.availability = ProviderAccountUsageAvailability::Partial;
        profile.usage.meters.clear();
        assert!(!profile.usage_capacity_observed_after(Some("gpt-5.6-luna"), now - 1, now));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn row_1273_has_usage_meter_ignores_synthetic_provider_refusal_and_stale_meters() {
        let now = PROVIDER_USAGE_STALE_AFTER_MS * 2;
        let (root, registry) = fixture();
        let created = registry
            .create_managed("owner-1", "claude", "Primary")
            .unwrap();
        let mut profile = registry
            .update_observation(
                "owner-1",
                "claude",
                &created.profile_id,
                ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .unwrap();

        // No meters yet -> false.
        assert!(!profile.has_usage_meter(Some("claude-sonnet-5-5"), now));

        // Recording a synthetic provider.refusal meter (as mark_usage_refused does on a real
        // provider turn failure without a named reset) must NOT count as a real usage meter.
        let refused = registry
            .mark_usage_refused(
                "owner-1",
                "claude",
                &created.profile_id,
                "claude-sonnet-5-5",
                None,
            )
            .unwrap();
        let refused_now = refused.usage.observed_at_ms.unwrap_or(now);
        assert!(
            !refused.has_usage_meter(Some("claude-sonnet-5-5"), refused_now),
            "synthetic provider.refusal meter must not count as a real usage meter"
        );

        // A stale real meter sitting beside a fresh synthetic refusal meter must also return false.
        let stale_real = capacity_meter(
            "Session",
            ProviderAccountUsageMeterKind::RollingLimit,
            ProviderAccountUsageMeterState::Exhausted,
            now - PROVIDER_USAGE_STALE_AFTER_MS - 1,
            None,
        );
        let mut synthetic_refusal = capacity_meter(
            "Refused",
            ProviderAccountUsageMeterKind::RollingLimit,
            ProviderAccountUsageMeterState::Exhausted,
            now,
            None,
        );
        synthetic_refusal.meter_id = "provider_refusal/claude-sonnet-5-5".into();
        synthetic_refusal.source = PROVIDER_REFUSAL_SOURCE.to_string();
        profile.usage = capacity_snapshot(
            "claude",
            ProviderAccountUsageAvailability::Available,
            vec![stale_real, synthetic_refusal.clone()],
            now,
        );
        assert!(
            !profile.has_usage_meter(Some("claude-sonnet-5-5"), now),
            "stale real meter beside fresh provider.refusal meter must not count"
        );

        // A fresh real quota meter returns true.
        let fresh_real = capacity_meter(
            "Session",
            ProviderAccountUsageMeterKind::RollingLimit,
            ProviderAccountUsageMeterState::Exhausted,
            now,
            None,
        );
        profile.usage.meters = vec![fresh_real, synthetic_refusal];
        assert!(profile.has_usage_meter(Some("claude-sonnet-5-5"), now));

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn antigravity_usage_admission_separates_gemini_and_third_party_allowances() {
        let now = PROVIDER_USAGE_STALE_AFTER_MS * 2;
        let gemini_weekly = ProviderAccountUsageMeter {
            meter_id: "rolling/10080/gemini".to_string(),
            ..capacity_meter(
                "Gemini weekly",
                ProviderAccountUsageMeterKind::RollingLimit,
                ProviderAccountUsageMeterState::Healthy,
                now,
                Some(now + 60_000),
            )
        };
        let third_party_weekly = ProviderAccountUsageMeter {
            meter_id: "rolling/10080/3p".to_string(),
            ..capacity_meter(
                "Claude/GPT weekly",
                ProviderAccountUsageMeterKind::RollingLimit,
                ProviderAccountUsageMeterState::Exhausted,
                now,
                Some(now + 120_000),
            )
        };
        let credits = capacity_meter(
            "AI Credits",
            ProviderAccountUsageMeterKind::CreditBalance,
            ProviderAccountUsageMeterState::Exhausted,
            now,
            None,
        );
        let usage = capacity_snapshot(
            "antigravity",
            ProviderAccountUsageAvailability::Available,
            vec![gemini_weekly, third_party_weekly, credits],
            now,
        );
        assert!(
            provider_account_usage_block("antigravity", Some("gemini-4-carbon"), &usage, now)
                .is_none(),
            "exhausted 3p quota must not block Gemini models"
        );
        assert!(
            provider_account_usage_block("antigravity", Some("claude-opus-5-5"), &usage, now)
                .is_some(),
            "exhausted 3p quota with exhausted credits should block Claude/GPT models"
        );
        // Row 1222: an account that reports no credit balance is held by its exhausted allowance.
        let without_credits = capacity_snapshot(
            "antigravity",
            ProviderAccountUsageAvailability::Available,
            vec![ProviderAccountUsageMeter {
                meter_id: "rolling/10080/gemini".to_string(),
                ..capacity_meter(
                    "Gemini weekly",
                    ProviderAccountUsageMeterKind::RollingLimit,
                    ProviderAccountUsageMeterState::Exhausted,
                    now,
                    Some(now + 60_000),
                )
            }],
            now,
        );
        let block = provider_account_usage_block(
            "antigravity",
            Some("gemini-4-neon"),
            &without_credits,
            now,
        )
        .expect("an exhausted Gemini allowance with no credits blocks Gemini models");
        assert_eq!(block.resets_at_ms, Some(now + 60_000));
        assert!(
            provider_account_usage_block(
                "antigravity",
                Some("claude-opus-5-5"),
                &without_credits,
                now
            )
            .is_none(),
            "the Gemini allowance does not hold Claude/GPT models"
        );
        let unavailable = ProviderAccountUsageSnapshot::unavailable("default", "antigravity");
        assert_eq!(
            unavailable.management_url.as_deref(),
            Some(crate::provider::ANTIGRAVITY_USAGE_MANAGEMENT_URL)
        );
    }

    #[test]
    fn a_refusal_holds_until_a_reading_shows_the_limit_that_stopped_the_turn_over() {
        let (root, registry) = fixture();
        let profile = registry
            .create_managed("owner-a", "claude", "Weekly")
            .unwrap();
        let id = profile.profile_id.as_str();
        registry
            .update_observation(
                "owner-a",
                "claude",
                id,
                ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        let now = crate::session::unix_epoch_ms();
        let reset = now + 2 * 86_400_000;
        let marked = |registry: &ProviderAccountProfileRegistry| {
            registry
                .get("owner-a", "claude", id)
                .unwrap()
                .usage_limit_reset_at_ms(Some("default"), now + 1_000)
                .is_some()
        };
        let reading = |meters| {
            capacity_snapshot(
                "claude",
                ProviderAccountUsageAvailability::Available,
                meters,
                now,
            )
            .with_reading_source("refresh")
        };
        let window = |label, state, resets| {
            capacity_meter(
                label,
                ProviderAccountUsageMeterKind::RollingLimit,
                state,
                now,
                Some(resets),
            )
        };
        registry
            .mark_usage_refused("owner-a", "claude", id, "default", Some(reset))
            .unwrap();
        assert!(marked(&registry));
        let profile = registry.get("owner-a", "claude", id).unwrap();
        assert_eq!(profile.blocked_until("default", now), None);
        assert_eq!(profile.usage_limit_reset_at_ms(Some("other"), now), None);
        // Only another window, with room: says nothing about the weekly limit.
        registry
            .update_usage(
                "owner-a",
                "claude",
                id,
                reading(vec![window(
                    "Session",
                    ProviderAccountUsageMeterState::Healthy,
                    now + 3_600_000,
                )]),
            )
            .unwrap();
        assert!(
            marked(&registry),
            "a 5-hour window with room is not the weekly one"
        );
        // The weekly window itself, still used up.
        registry
            .update_usage(
                "owner-a",
                "claude",
                id,
                reading(vec![window(
                    "Weekly",
                    ProviderAccountUsageMeterState::Exhausted,
                    reset,
                )]),
            )
            .unwrap();
        assert!(marked(&registry));
        let kept = registry.get("owner-a", "claude", id).unwrap();
        assert!(
            kept.usage
                .meters
                .iter()
                .filter(|meter| meter.source == PROVIDER_REFUSAL_SOURCE)
                .count()
                == 1,
            "the refusal still stands"
        );
        // The weekly window with room again ends the refusal.
        registry
            .update_usage(
                "owner-a",
                "claude",
                id,
                reading(vec![window(
                    "Weekly",
                    ProviderAccountUsageMeterState::Healthy,
                    reset,
                )]),
            )
            .unwrap();
        assert!(!marked(&registry));
        // A provider that reports its own credits answers for them, as Codex does.
        registry
            .mark_usage_refused("owner-a", "claude", id, "default", Some(reset))
            .unwrap();
        registry
            .update_usage(
                "owner-a",
                "claude",
                id,
                reading(vec![capacity_meter(
                    "Credits",
                    ProviderAccountUsageMeterKind::CreditBalance,
                    ProviderAccountUsageMeterState::Healthy,
                    now,
                    None,
                )]),
            )
            .unwrap();
        assert!(!marked(&registry));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn codex_usage_admission_separates_general_and_spark_allowances() {
        let now = PROVIDER_USAGE_STALE_AFTER_MS * 2;
        let general = ProviderAccountUsageMeter {
            meter_id: "rolling/10080/codex".to_string(),
            ..capacity_meter(
                "Weekly",
                ProviderAccountUsageMeterKind::RollingLimit,
                ProviderAccountUsageMeterState::Exhausted,
                now,
                Some(now + 60_000),
            )
        };
        let spark = ProviderAccountUsageMeter {
            meter_id: "rolling/300/codex_bengalfox".to_string(),
            ..capacity_meter(
                "Spark",
                ProviderAccountUsageMeterKind::RollingLimit,
                ProviderAccountUsageMeterState::Healthy,
                now,
                Some(now + 60_000),
            )
        };
        let credits = capacity_meter(
            "Credits",
            ProviderAccountUsageMeterKind::CreditBalance,
            ProviderAccountUsageMeterState::Exhausted,
            now,
            None,
        );
        let usage = capacity_snapshot(
            "codex",
            ProviderAccountUsageAvailability::Available,
            vec![general.clone(), spark.clone(), credits.clone()],
            now,
        );
        assert!(provider_account_usage_block("codex", Some("gpt-5.6-luna"), &usage, now).is_some());
        assert!(
            provider_account_usage_block("codex", Some("gpt-5.3-codex-spark"), &usage, now)
                .is_none()
        );
        assert!(provider_account_usage_block(
            "codex",
            Some("codex/gpt-5.3-codex-spark"),
            &usage,
            now
        )
        .is_none());
        let reverse = capacity_snapshot(
            "codex",
            ProviderAccountUsageAvailability::Available,
            vec![
                ProviderAccountUsageMeter {
                    state: ProviderAccountUsageMeterState::Healthy,
                    ..general
                },
                ProviderAccountUsageMeter {
                    state: ProviderAccountUsageMeterState::Exhausted,
                    ..spark
                },
                credits,
            ],
            now,
        );
        assert!(
            provider_account_usage_block("codex", Some("gpt-5.6-luna"), &reverse, now).is_none()
        );
        assert!(
            provider_account_usage_block("codex", Some("gpt-5.3-codex-spark"), &reverse, now)
                .is_some()
        );
        assert!(provider_account_usage_block(
            "codex",
            Some("codex/gpt-5.3-codex-spark"),
            &reverse,
            now
        )
        .is_some());
    }

    #[test]
    fn usage_admission_blocks_fresh_exhaustion_but_not_expired_or_stale_meters() {
        let now_ms = PROVIDER_USAGE_STALE_AFTER_MS * 2;
        let exhausted = capacity_meter(
            "Monthly",
            ProviderAccountUsageMeterKind::RollingLimit,
            ProviderAccountUsageMeterState::Exhausted,
            now_ms,
            Some(now_ms + 60_000),
        );
        let credits = capacity_meter(
            "Credits",
            ProviderAccountUsageMeterKind::CreditBalance,
            ProviderAccountUsageMeterState::Exhausted,
            now_ms,
            None,
        );
        assert!(provider_account_usage_block(
            "codex",
            Some("gpt-5.6-luna"),
            &capacity_snapshot(
                "codex",
                ProviderAccountUsageAvailability::Available,
                vec![exhausted.clone(), credits.clone()],
                now_ms,
            ),
            now_ms,
        )
        .is_some());
        assert!(provider_account_usage_block(
            "codex",
            Some("gpt-5.6-luna"),
            &capacity_snapshot(
                "codex",
                ProviderAccountUsageAvailability::Available,
                vec![
                    ProviderAccountUsageMeter {
                        resets_at_ms: Some(now_ms),
                        ..exhausted.clone()
                    },
                    credits.clone()
                ],
                now_ms,
            ),
            now_ms,
        )
        .is_none());
        assert!(provider_account_usage_block(
            "codex",
            Some("gpt-5.6-luna"),
            &capacity_snapshot(
                "codex",
                ProviderAccountUsageAvailability::Available,
                vec![
                    ProviderAccountUsageMeter {
                        observed_at_ms: now_ms.saturating_sub(PROVIDER_USAGE_STALE_AFTER_MS + 1),
                        ..exhausted.clone()
                    },
                    credits.clone()
                ],
                now_ms.saturating_sub(PROVIDER_USAGE_STALE_AFTER_MS + 1),
            ),
            now_ms,
        )
        .is_none());
        assert!(provider_account_usage_block(
            "codex",
            Some("gpt-5.6-luna"),
            &capacity_snapshot(
                "codex",
                ProviderAccountUsageAvailability::Stale,
                vec![exhausted, credits],
                now_ms,
            ),
            now_ms,
        )
        .is_none());
    }

    #[test]
    fn opencode_usage_is_reported_but_never_gates_admission() {
        // OpenCode owns service fallback (Go may draw Zen credits); its own refusal surfaces as the run error.
        let now_ms = PROVIDER_USAGE_STALE_AFTER_MS * 2;
        let exhausted = |service: &str, kind| ProviderAccountUsageMeter {
            service_id: Some(service.to_string()),
            ..capacity_meter(
                "Exhausted",
                kind,
                ProviderAccountUsageMeterState::Exhausted,
                now_ms,
                Some(now_ms + 60_000),
            )
        };
        let usage = capacity_snapshot(
            "opencode",
            ProviderAccountUsageAvailability::Available,
            vec![
                exhausted("opencode-go", ProviderAccountUsageMeterKind::RollingLimit),
                exhausted("opencode", ProviderAccountUsageMeterKind::CreditBalance),
            ],
            now_ms,
        );
        for model in [
            "opencode-go/glm-5.3-flash",
            "opencode/deepseek-v4-flash",
            "gpt-5.2",
            "openai/gpt-5.2",
        ] {
            assert!(
                provider_account_usage_block("opencode", Some(model), &usage, now_ms).is_none(),
                "{model}"
            );
        }
    }

    #[test]
    fn codex_and_claude_require_both_allowance_and_credit_exhaustion() {
        let now_ms = 10_000_000;
        let allowance = capacity_meter(
            "Weekly",
            ProviderAccountUsageMeterKind::RollingLimit,
            ProviderAccountUsageMeterState::Exhausted,
            now_ms,
            Some(now_ms + 60_000),
        );
        let exhausted_credits = capacity_meter(
            "Credits",
            ProviderAccountUsageMeterKind::CreditBalance,
            ProviderAccountUsageMeterState::Exhausted,
            now_ms,
            None,
        );
        let healthy_credits = ProviderAccountUsageMeter {
            state: ProviderAccountUsageMeterState::Healthy,
            ..exhausted_credits.clone()
        };

        for provider in ["codex", "claude"] {
            assert!(provider_account_usage_block(
                provider,
                None,
                &capacity_snapshot(
                    provider,
                    ProviderAccountUsageAvailability::Available,
                    vec![allowance.clone()],
                    now_ms,
                ),
                now_ms,
            )
            .is_none(), "{provider} usage exhaustion alone must remain runnable when paid credits may be available");
            assert!(provider_account_usage_block(
                provider,
                None,
                &capacity_snapshot(
                    provider,
                    ProviderAccountUsageAvailability::Available,
                    vec![exhausted_credits.clone()],
                    now_ms,
                ),
                now_ms,
            )
            .is_none(), "{provider} may still use its subscription allowance when only credits are exhausted");
            assert!(
                provider_account_usage_block(
                    provider,
                    None,
                    &capacity_snapshot(
                        provider,
                        ProviderAccountUsageAvailability::Available,
                        vec![allowance.clone(), healthy_credits.clone()],
                        now_ms,
                    ),
                    now_ms,
                )
                .is_none(),
                "{provider} paid credits keep the account runnable after subscription exhaustion"
            );
            let blocked = provider_account_usage_block(
                provider,
                None,
                &capacity_snapshot(
                    provider,
                    ProviderAccountUsageAvailability::Available,
                    vec![allowance.clone(), exhausted_credits.clone()],
                    now_ms,
                ),
                now_ms,
            )
            .expect("both exhausted capacity sources must block");
            assert!(blocked.requires_exhausted_credits);
        }
    }

    #[test]
    fn a_window_past_its_reset_is_not_measured_yet_and_a_live_window_keeps_its_percent() {
        let now_ms = crate::session::unix_epoch_ms();
        let mut ended = usage_meter(now_ms - 6 * 60 * 60 * 1000);
        ended.resets_at_ms = Some(now_ms - 60 * 60 * 1000);
        ended.used_percent = Some(99.0);
        ended.state = ProviderAccountUsageMeterState::Warning;
        let mut live = usage_meter(now_ms - 60_000);
        live.meter_id = "rate_limit/seven_day".to_string();
        live.resets_at_ms = Some(now_ms + 60 * 60 * 1000);
        live.used_percent = Some(5.0);
        let usage = capacity_snapshot(
            "claude",
            ProviderAccountUsageAvailability::Available,
            vec![ended, live],
            now_ms - 60_000,
        )
        .reconciled_freshness(now_ms);

        assert_eq!(usage.meters[0].used_percent, None);
        assert_eq!(
            usage.meters[0].state,
            ProviderAccountUsageMeterState::Unknown
        );
        assert_eq!(usage.meters[0].observed_at_ms, now_ms - 6 * 60 * 60 * 1000);
        assert_eq!(usage.meters[1].used_percent, Some(5.0));
        assert_eq!(
            usage.meters[1].state,
            ProviderAccountUsageMeterState::Healthy
        );
    }

    #[test]
    fn a_window_unobserved_for_a_day_past_its_reset_is_retired() {
        let now_ms = crate::session::unix_epoch_ms();
        let day = PROVIDER_USAGE_STALE_AFTER_MS;
        // Claude no longer reports a 5-hour window: this reading is days old.
        let mut retired = usage_meter(now_ms - 3 * day);
        retired.resets_at_ms = Some(now_ms - 3 * day + 60_000);
        // A 5-hour window Claude still sends stays, whatever its percent.
        let mut current = usage_meter(now_ms - 60_000);
        current.resets_at_ms = Some(now_ms + 60 * 60 * 1000);
        let mut weekly = usage_meter(now_ms - 2 * day);
        weekly.meter_id = "rate_limit/seven_day".to_string();
        weekly.resets_at_ms = Some(now_ms + 3 * day);

        let usage = capacity_snapshot(
            "claude",
            ProviderAccountUsageAvailability::Available,
            vec![retired.clone(), weekly],
            now_ms - 60_000,
        )
        .reconciled_freshness(now_ms);
        assert_eq!(usage.meters.len(), 1, "{:?}", usage.meters);
        assert_eq!(usage.meters[0].meter_id, "rate_limit/seven_day");

        let usage = capacity_snapshot(
            "claude",
            ProviderAccountUsageAvailability::Available,
            vec![current],
            now_ms - 60_000,
        )
        .reconciled_freshness(now_ms);
        assert_eq!(usage.meters.len(), 1);
        assert_eq!(usage.meters[0].used_percent, Some(21.0));
    }

    #[test]
    fn a_retired_window_is_not_stored_again_by_the_next_reading() {
        let (root, registry) = fixture();
        let profile = registry
            .create_managed("owner-a", "claude", "Work")
            .unwrap();
        let now_ms = crate::session::unix_epoch_ms();
        let day = PROVIDER_USAGE_STALE_AFTER_MS;
        let mut old_five_hour = usage_meter(now_ms - 3 * day);
        old_five_hour.resets_at_ms = Some(now_ms - 3 * day + 60_000);
        let mut weekly = usage_meter(now_ms);
        weekly.meter_id = "rate_limit/seven_day".to_string();
        weekly.used_percent = Some(18.0);
        weekly.resets_at_ms = Some(now_ms + 3 * day);
        registry
            .update_usage(
                "owner-a",
                "claude",
                &profile.profile_id,
                capacity_snapshot(
                    "claude",
                    ProviderAccountUsageAvailability::Available,
                    vec![old_five_hour],
                    now_ms - 3 * day,
                ),
            )
            .unwrap();

        registry
            .update_usage(
                "owner-a",
                "claude",
                &profile.profile_id,
                capacity_snapshot(
                    "claude",
                    ProviderAccountUsageAvailability::Available,
                    vec![weekly],
                    now_ms,
                ),
            )
            .unwrap();

        let stored = registry
            .get_raw_for_test("owner-a", "claude", &profile.profile_id)
            .unwrap()
            .usage;
        let ids: Vec<_> = stored.meters.iter().map(|m| m.meter_id.as_str()).collect();
        assert_eq!(ids, ["rate_limit/seven_day"]);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn each_reading_while_a_session_runs_refreshes_the_weekly_meter() {
        let (root, registry) = fixture();
        let profile = registry
            .create_managed("owner-a", "claude", "Work")
            .unwrap();
        let now_ms = crate::session::unix_epoch_ms();
        let reading = |observed_at_ms: u64, percent: f64| {
            let mut weekly = usage_meter(observed_at_ms);
            weekly.meter_id = "rate_limit/seven_day".to_string();
            weekly.used_percent = Some(percent);
            weekly.resets_at_ms = Some(now_ms + 3 * PROVIDER_USAGE_STALE_AFTER_MS);
            capacity_snapshot(
                "claude",
                ProviderAccountUsageAvailability::Available,
                vec![weekly],
                observed_at_ms,
            )
        };

        registry.record_observed_usage(
            "owner-a",
            "claude",
            &profile.profile_id,
            reading(now_ms - 240_000, 18.0),
        );
        registry.record_observed_usage(
            "owner-a",
            "claude",
            &profile.profile_id,
            reading(now_ms, 19.0),
        );

        let usage = registry
            .get("owner-a", "claude", &profile.profile_id)
            .unwrap()
            .usage;
        assert_eq!(
            usage.availability,
            ProviderAccountUsageAvailability::Available
        );
        assert_eq!(usage.meters.len(), 1);
        assert_eq!(usage.meters[0].used_percent, Some(19.0));
        assert_eq!(usage.meters[0].observed_at_ms, now_ms);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn readings_from_provider_output_are_stamped_as_events() {
        let (root, registry) = fixture();
        let profile = registry
            .create_managed("owner-a", "claude", "Work")
            .unwrap();
        let now_ms = crate::session::unix_epoch_ms();
        let mut reading = capacity_snapshot(
            "claude",
            ProviderAccountUsageAvailability::Available,
            vec![usage_meter(now_ms)],
            now_ms,
        );
        reading.source = "claude.status_line".to_string();

        registry.record_observed_usage("owner-a", "claude", &profile.profile_id, reading);

        let usage = registry
            .get("owner-a", "claude", &profile.profile_id)
            .unwrap()
            .usage;
        assert_eq!(usage.source, "event");
        assert_eq!(usage.meters[0].source, "event");
        assert_eq!(usage.meters[0].observed_at_ms, now_ms);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn reconciled_freshness_downgrades_only_aging_observed_snapshots() {
        let now_ms = 10_000_000_000_000;
        let fresh = ProviderAccountUsageSnapshot {
            profile_id: "profile-a".to_string(),
            provider: "claude".to_string(),
            availability: ProviderAccountUsageAvailability::Available,
            meters: vec![usage_meter(now_ms - 1_000)],
            observed_at_ms: Some(now_ms - 1_000),
            source: "claude.status_line".to_string(),
            management_url: None,
        }
        .reconciled_freshness(now_ms);
        assert_eq!(
            fresh.availability,
            ProviderAccountUsageAvailability::Available
        );

        let aging = ProviderAccountUsageSnapshot {
            observed_at_ms: Some(now_ms - PROVIDER_USAGE_STALE_AFTER_MS - 1_000),
            meters: vec![usage_meter(now_ms - PROVIDER_USAGE_STALE_AFTER_MS - 1_000)],
            ..fresh.clone()
        }
        .reconciled_freshness(now_ms);
        assert_eq!(aging.availability, ProviderAccountUsageAvailability::Stale);

        // Exactly at the horizon the snapshot is still fresh.
        let boundary = ProviderAccountUsageSnapshot {
            observed_at_ms: Some(now_ms - PROVIDER_USAGE_STALE_AFTER_MS),
            meters: vec![usage_meter(now_ms - PROVIDER_USAGE_STALE_AFTER_MS)],
            ..fresh.clone()
        }
        .reconciled_freshness(now_ms);
        assert_eq!(
            boundary.availability,
            ProviderAccountUsageAvailability::Available
        );

        // Partial snapshots age the same way; they are not exempt.
        let partial = ProviderAccountUsageSnapshot {
            availability: ProviderAccountUsageAvailability::Partial,
            observed_at_ms: Some(now_ms - PROVIDER_USAGE_STALE_AFTER_MS - 1_000),
            meters: vec![usage_meter(now_ms - PROVIDER_USAGE_STALE_AFTER_MS - 1_000)],
            ..fresh.clone()
        }
        .reconciled_freshness(now_ms);
        assert_eq!(
            partial.availability,
            ProviderAccountUsageAvailability::Stale
        );

        // The newest observation wins regardless of which timestamp carries
        // it, so a fresh meter re-observation keeps an old snapshot fresh and
        // a missing snapshot timestamp falls back to its meters.
        let refreshed_meter = ProviderAccountUsageSnapshot {
            observed_at_ms: Some(now_ms - PROVIDER_USAGE_STALE_AFTER_MS - 1_000),
            meters: vec![usage_meter(now_ms - 1_000)],
            ..fresh.clone()
        }
        .reconciled_freshness(now_ms);
        assert_eq!(
            refreshed_meter.availability,
            ProviderAccountUsageAvailability::Available
        );
        let meter_only_timestamp = ProviderAccountUsageSnapshot {
            observed_at_ms: None,
            meters: vec![usage_meter(now_ms - 1_000)],
            ..fresh.clone()
        }
        .reconciled_freshness(now_ms);
        assert_eq!(
            meter_only_timestamp.availability,
            ProviderAccountUsageAvailability::Available
        );

        let not_observed = ProviderAccountUsageSnapshot::unavailable("profile-a", "claude")
            .reconciled_freshness(now_ms);
        assert_eq!(
            not_observed.availability,
            ProviderAccountUsageAvailability::Unavailable
        );
        assert_eq!(not_observed.source, "provider_not_observed");

        let errored = ProviderAccountUsageSnapshot {
            availability: ProviderAccountUsageAvailability::Error,
            meters: vec![usage_meter(0)],
            ..not_observed
        }
        .reconciled_freshness(now_ms);
        assert_eq!(
            errored.availability,
            ProviderAccountUsageAvailability::Error
        );
    }

    #[test]
    fn provider_account_reads_project_usage_staleness_without_mutating_storage() {
        let root = std::env::temp_dir().join(format!(
            "chariox-usage-read-staleness-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let registry = ProviderAccountProfileRegistry::open(root.join("profiles.json"))
            .expect("registry should open");
        registry
            .migrate_effective_defaults("owner-a", &root.join("home"))
            .expect("defaults should migrate");
        let claude_profile = registry
            .list("owner-a", Some("claude"))
            .expect("profiles should list")
            .into_iter()
            .find(|profile| profile.provider == "claude")
            .expect("claude profile should migrate");
        let claude_profile_id = claude_profile.profile_id;
        let expected_management_url = claude_profile.usage.management_url;
        assert_eq!(
            expected_management_url.as_deref(),
            Some("https://claude.ai/settings/usage")
        );
        let now_ms = crate::session::unix_epoch_ms();
        let aged_snapshot = ProviderAccountUsageSnapshot {
            profile_id: claude_profile_id.clone(),
            provider: "claude".to_string(),
            availability: ProviderAccountUsageAvailability::Available,
            meters: vec![usage_meter(now_ms - PROVIDER_USAGE_STALE_AFTER_MS - 1_000)],
            observed_at_ms: Some(now_ms - PROVIDER_USAGE_STALE_AFTER_MS - 1_000),
            source: "claude.status_line".to_string(),
            management_url: None,
        };
        registry
            .update_usage(
                "owner-a",
                "claude",
                &claude_profile_id,
                aged_snapshot.clone(),
            )
            .expect("aged usage should persist");

        let fetched = registry
            .get("owner-a", "claude", &claude_profile_id)
            .expect("profile should resolve");
        assert_eq!(
            fetched.usage.availability,
            ProviderAccountUsageAvailability::Stale
        );
        let listed = registry
            .list("owner-a", Some("claude"))
            .expect("profiles should list");
        assert!(listed
            .iter()
            .all(|profile| profile.usage.availability == ProviderAccountUsageAvailability::Stale));
        let renamed = registry
            .rename("owner-a", "claude", &claude_profile_id, "Claude renamed")
            .expect("profile should rename");
        assert_eq!(
            renamed.usage.availability,
            ProviderAccountUsageAvailability::Stale
        );
        let defaulted = registry
            .set_default("owner-a", "claude", &claude_profile_id)
            .expect("profile should become default");
        assert_eq!(
            defaulted.usage.availability,
            ProviderAccountUsageAvailability::Stale
        );

        // Read-side projection must not rewrite the persisted document, and
        // update_usage preserves the profile's existing management_url when an
        // incoming snapshot omits it.
        let stored = ProviderAccountProfileRegistry::open(root.join("profiles.json"))
            .expect("registry should reopen");
        let expected_stored = ProviderAccountUsageSnapshot {
            management_url: expected_management_url,
            ..aged_snapshot.clone()
        };
        assert_eq!(
            stored
                .get_raw_for_test("owner-a", "claude", &claude_profile_id)
                .expect("stored profile should resolve")
                .usage,
            expected_stored
        );

        let fresh_snapshot = ProviderAccountUsageSnapshot {
            meters: vec![usage_meter(now_ms - 1_000)],
            observed_at_ms: Some(now_ms - 1_000),
            ..aged_snapshot
        };
        stored
            .update_usage("owner-a", "claude", &claude_profile_id, fresh_snapshot)
            .expect("fresh usage should persist");
        assert_eq!(
            stored
                .get("owner-a", "claude", &claude_profile_id)
                .expect("profile should resolve")
                .usage
                .availability,
            ProviderAccountUsageAvailability::Available
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn credential_kind_contract_is_versioned_and_grounded_in_observable_facts() {
        assert_eq!(PROVIDER_CREDENTIAL_KIND_CONTRACT_VERSION, 1);
        // The contract pins the wire names for every observable class so
        // clients can rely on them without ever seeing secret material.
        assert_eq!(
            serde_json::to_value(ProviderCredentialKind::Subscription).unwrap(),
            serde_json::json!("subscription")
        );
        assert_eq!(
            serde_json::to_value(ProviderCredentialKind::ApiKey).unwrap(),
            serde_json::json!("api_key")
        );
        assert_eq!(
            serde_json::to_value(ProviderCredentialKind::Prepaid).unwrap(),
            serde_json::json!("prepaid")
        );
        assert_eq!(
            serde_json::to_value(ProviderCredentialKind::Mixed).unwrap(),
            serde_json::json!("mixed")
        );

        let (root, registry) = fixture();
        let managed_codex = registry.create_managed("owner-a", "codex", "Work").unwrap();
        assert_eq!(
            managed_codex.credential_kind,
            Some(ProviderCredentialKind::Subscription)
        );
        assert_eq!(managed_codex.credential_kind_not_reported_reason, None);

        // Claude/OpenCode native logins do not report the resulting credential
        // type, so the contract requires an explicit not-reported reason.
        let managed_claude = registry
            .create_managed("owner-a", "claude", "Terminal Work")
            .unwrap();
        assert_eq!(managed_claude.credential_kind, None);
        assert_eq!(
            managed_claude
                .credential_kind_not_reported_reason
                .as_deref(),
            Some("the provider-native login does not report the resulting credential type")
        );

        // Linked/imported roots are origin facts, not class facts: they may
        // hold subscription, API-key, prepaid, or mixed credentials, so the
        // class stays explicitly unknown until the adapter reports it.
        let linked_root = std::env::temp_dir().join(format!(
            "chariox-linked-kind-{}",
            rand::thread_rng().gen::<u64>()
        ));
        crate::private_directory::create(&linked_root).unwrap();
        let linked = registry
            .link_existing("owner-a", "opencode", "Imported Work", &linked_root)
            .unwrap();
        assert_eq!(linked.credential_kind, None);
        assert_eq!(
            linked.credential_kind_not_reported_reason.as_deref(),
            Some(
                "imported credentials are not classified until the provider reports the account type"
            )
        );
        let _ = fs::remove_dir_all(&linked_root);

        // Legacy records written before the contract deserialize with no kind;
        // readers must treat that as not-reported.
        let legacy: ProviderAccountProfile = serde_json::from_str(
            r#"{"owner_user_id":"owner-a","provider":"codex","profile_id":"legacy",
                "label":"Legacy","origin":"default","is_default":true,
                "auth_state":"unknown","usage":{"profile_id":"legacy","provider":"codex",
                "availability":"unavailable","meters":[],"source":"provider_not_observed"}}"#,
        )
        .expect("legacy profile should deserialize");
        assert_eq!(legacy.credential_kind, None);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn enrollment_method_support_is_grounded_in_adapter_facts() {
        assert_eq!(
            supported_provider_enrollment_methods("codex"),
            &["device_code"]
        );
        assert_eq!(
            supported_provider_enrollment_methods("claude-p"),
            &["terminal", "setup_token"]
        );
        assert_eq!(
            supported_provider_enrollment_methods("opencode"),
            &["opencode_go_api_key", "opencode_zen_api_key", "terminal",]
        );
        let expected_empty: &[&str] = &[];
        assert_eq!(
            supported_provider_enrollment_methods("dev-stub"),
            expected_empty
        );

        validate_provider_enrollment_method("codex", Some("device_code")).unwrap();
        validate_provider_enrollment_method("claude", Some("terminal")).unwrap();
        validate_provider_enrollment_method("claude", Some("setup_token")).unwrap();
        assert!(validate_provider_enrollment_method("opencode", Some("setup_token")).is_err());
        validate_provider_enrollment_method("opencode", Some("opencode_go_api_key")).unwrap();
        validate_provider_enrollment_method("opencode", Some("opencode_zen_api_key")).unwrap();
        validate_provider_enrollment_method("opencode", None).unwrap();

        let unsupported = validate_provider_enrollment_method("codex", Some("api_key"))
            .expect_err("unsupported method must be rejected");
        match unsupported {
            DaemonError::LocalTransport { message, .. } => {
                assert!(message.contains("device_code"), "{message}");
                assert!(!message.contains("secret"), "{message}");
            }
            other => panic!("expected clear rejection, got {other:?}"),
        }
        assert!(validate_provider_enrollment_method("dev-stub", Some("terminal")).is_err());
    }

    fn strip_persisted_claude_scope_for_legacy_fixture(path: &Path) {
        let mut document: serde_json::Value =
            serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        let profile = document["profiles"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|profile| profile["provider"] == "claude")
            .unwrap();
        profile["locator"]
            .as_object_mut()
            .unwrap()
            .remove("ambient_default");
        fs::write(path, serde_json::to_vec_pretty(&document).unwrap()).unwrap();
    }

    #[test]
    fn legacy_created_claude_profile_remains_deletable() {
        let (root, registry) = fixture();
        let profile = registry
            .create_managed("owner-a", "claude", "legacy")
            .expect("create managed Claude profile");
        drop(registry);
        let registry_path = root.join("accounts.json");
        strip_persisted_claude_scope_for_legacy_fixture(&registry_path);

        let reopened = ProviderAccountProfileRegistry::open(&registry_path)
            .expect("load legacy managed Claude profile");
        reopened
            .delete_managed_profile_data(
                "owner-a",
                "claude",
                &profile.profile_id,
                &profile.profile_id,
            )
            .expect("legacy managed Claude profile should remain deletable");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn migrates_one_effective_default_per_provider_without_scanning() {
        let (root, registry) = fixture();
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();

        let first = registry
            .migrate_effective_defaults("owner-a", &home)
            .unwrap();
        let second = registry
            .migrate_effective_defaults("owner-a", &home)
            .unwrap();

        assert_eq!(first.len(), crate::provider::PROVIDER_IDS.len());
        assert_eq!(second.len(), crate::provider::PROVIDER_IDS.len());
        assert!(first.iter().all(|profile| profile.profile_id != "default"));
        assert!(first
            .iter()
            .all(|profile| profile.label == format!("{}-1", profile.provider)));
        assert_eq!(
            first
                .iter()
                .map(|profile| &profile.profile_id)
                .collect::<Vec<_>>(),
            second
                .iter()
                .map(|profile| &profile.profile_id)
                .collect::<Vec<_>>(),
        );
        assert!(first.iter().all(|profile| profile.is_default));
        for provider in crate::provider::PROVIDER_IDS {
            let environment = registry
                .resolve_environment("owner-a", provider, "default")
                .unwrap();
            for path in environment.values() {
                assert!(
                    Path::new(path).is_dir(),
                    "{provider} root {path} should exist"
                );
            }
        }
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn resolving_the_default_codex_profile_leaves_a_settled_config_in_place() {
        use std::os::unix::fs::MetadataExt;
        let (root, registry) = fixture();
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        registry
            .migrate_effective_defaults("owner-a", &home)
            .unwrap();
        let environment = registry
            .resolve_environment("owner-a", "codex", "default")
            .unwrap();
        let config_path = Path::new(&environment["CODEX_HOME"]).join("config.toml");
        let settled = fs::metadata(&config_path).unwrap().ino();

        registry
            .resolve_environment("owner-a", "codex", "default")
            .unwrap();

        assert_eq!(fs::metadata(&config_path).unwrap().ino(), settled);
        assert_eq!(
            fs::read_to_string(&config_path).unwrap(),
            "cli_auth_credentials_store = \"file\"\n"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn resolving_an_existing_default_repairs_missing_profile_roots() {
        let (root, registry) = fixture();
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        registry
            .migrate_effective_defaults("owner-a", &home)
            .unwrap();
        let environment = registry
            .resolve_environment("owner-a", "opencode", "default")
            .unwrap();
        fs::remove_dir_all(&environment["XDG_STATE_HOME"]).unwrap();
        fs::remove_dir_all(&environment["OPENCODE_CONFIG_DIR"]).unwrap();

        let repaired = registry
            .resolve_environment("owner-a", "opencode", "default")
            .unwrap();
        assert!(Path::new(&repaired["XDG_STATE_HOME"]).is_dir());
        assert!(Path::new(&repaired["OPENCODE_CONFIG_DIR"]).is_dir());
        let _ = fs::remove_dir_all(root);
    }

    /// Row 1028: the roots of the Default OpenCode profile are the user's own `~/.config` and
    /// `~/.cache`. Resolving the profile once set both to mode 700.
    #[cfg(unix)]
    #[test]
    fn resolving_a_default_profile_keeps_the_mode_of_the_users_existing_directories() {
        use std::os::unix::fs::PermissionsExt;
        crate::test_support::isolated_env_test!();
        for name in [
            "XDG_DATA_HOME",
            "XDG_CONFIG_HOME",
            "XDG_STATE_HOME",
            "XDG_CACHE_HOME",
            "OPENCODE_CONFIG_DIR",
        ] {
            std::env::remove_var(name);
        }
        let (root, registry) = fixture();
        let home = root.join("home");
        let mode = |path: PathBuf| fs::metadata(path).unwrap().permissions().mode() & 0o7777;
        for existing in [".config", ".cache"] {
            fs::create_dir_all(home.join(existing)).unwrap();
            fs::set_permissions(home.join(existing), fs::Permissions::from_mode(0o755)).unwrap();
        }

        registry
            .migrate_effective_defaults("owner-a", &home)
            .unwrap();
        registry
            .resolve_environment("owner-a", "opencode", "default")
            .unwrap();

        assert_eq!(mode(home.join(".config")), 0o755);
        assert_eq!(mode(home.join(".cache")), 0o755);
        // What the kernel created is owner-only.
        assert_eq!(mode(home.join(".config/opencode")), 0o700);
        assert_eq!(mode(home.join(".local/share")), 0o700);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn assigns_sequential_provider_aliases_when_labels_are_omitted() {
        let (root, registry) = fixture();
        registry
            .migrate_effective_defaults("owner-a", &root.join("home"))
            .unwrap();

        let second = registry.create_managed("owner-a", "codex", "").unwrap();
        let linked_root = root.join("linked-codex");
        crate::private_directory::create(&linked_root).unwrap();
        let third = registry
            .link_existing("owner-a", "codex", "   ", &linked_root)
            .unwrap();
        let named = registry
            .create_managed("owner-a", "codex", "client-work")
            .unwrap();

        assert_eq!(second.label, "codex-2");
        assert_eq!(third.label, "codex-3");
        assert_eq!(named.label, "client-work");
        let _ = fs::remove_dir_all(root);
    }

    fn observe_identity(
        registry: &ProviderAccountProfileRegistry,
        provider: &str,
        profile_id: &str,
        identity: Option<&str>,
    ) -> ProviderAccountProfile {
        registry
            .update_observation(
                "owner-a",
                provider,
                profile_id,
                ProviderAccountAuthState::Authenticated,
                identity.map(str::to_string),
                None,
                None,
                None,
            )
            .unwrap()
    }

    #[test]
    fn automatic_labels_take_the_account_email_local_part() {
        let (root, registry) = fixture();
        let native = registry
            .migrate_effective_defaults("owner-a", &root.join("home"))
            .unwrap()
            .into_iter()
            .find(|profile| profile.provider == "codex")
            .unwrap();
        let created = registry.create_managed("owner-a", "codex", "").unwrap();
        let unnamed = registry.create_managed("owner-a", "codex", "").unwrap();
        assert_eq!(native.label, "codex-1");
        assert_eq!(
            (created.label.as_str(), unnamed.label.as_str()),
            ("codex-2", "codex-3")
        );

        let native = observe_identity(
            &registry,
            "codex",
            "default",
            Some("kaissandra.ai@gmail.com"),
        );
        let created = observe_identity(
            &registry,
            "codex",
            &created.profile_id,
            Some("work@corp.test"),
        );
        let unnamed = observe_identity(&registry, "codex", &unnamed.profile_id, None);
        let not_an_email =
            observe_identity(&registry, "codex", &unnamed.profile_id, Some("API key"));

        assert_eq!(native.label, "kaissandra.ai");
        assert_eq!(created.label, "work");
        assert_eq!(unnamed.label, "codex-3");
        assert_eq!(not_an_email.label, "codex-3");
        let stored = fs::read_to_string(root.join("accounts.json")).unwrap();
        // The two codex profiles that learned an email are identity-derived; the
        // unnamed codex profile (and the other providers' defaults) stay aliases.
        assert_eq!(
            stored
                .matches("\"label_source\": \"automatic_identity\"")
                .count(),
            2
        );
        assert!(stored.contains("\"label_source\": \"automatic_alias\""));
        let reopened = ProviderAccountProfileRegistry::open(root.join("accounts.json")).unwrap();
        assert_eq!(
            reopened.get("owner-a", "codex", "default").unwrap().label,
            "kaissandra.ai"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn user_chosen_labels_are_never_replaced_by_the_account_email() {
        let (root, registry) = fixture();
        let named = registry
            .create_managed("owner-a", "codex", "Client")
            .unwrap();
        let renamed = registry.create_managed("owner-a", "codex", "").unwrap();
        registry
            .rename("owner-a", "codex", &renamed.profile_id, "Personal")
            .unwrap();

        let named = observe_identity(
            &registry,
            "codex",
            &named.profile_id,
            Some("client@corp.test"),
        );
        let renamed = observe_identity(
            &registry,
            "codex",
            &renamed.profile_id,
            Some("me@home.test"),
        );
        drop(registry);
        let registry = ProviderAccountProfileRegistry::open(root.join("accounts.json")).unwrap();

        assert_eq!(named.label, "Client");
        assert_eq!(renamed.label, "Personal");
        let labels = registry
            .list("owner-a", Some("codex"))
            .unwrap()
            .into_iter()
            .map(|profile| profile.label)
            .collect::<BTreeSet<_>>();
        assert_eq!(
            labels,
            BTreeSet::from(["Client".to_string(), "Personal".to_string()])
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn automatic_label_collisions_are_suffixed() {
        let (root, registry) = fixture();
        registry.create_managed("owner-a", "codex", "dev").unwrap();
        let first = registry.create_managed("owner-a", "codex", "").unwrap();
        let second = registry.create_managed("owner-a", "codex", "").unwrap();
        let other_provider = registry.create_managed("owner-a", "claude", "").unwrap();

        let first = observe_identity(
            &registry,
            "codex",
            &first.profile_id,
            Some("dev@example.test"),
        );
        let second = observe_identity(
            &registry,
            "codex",
            &second.profile_id,
            Some("DEV@other.test"),
        );
        let other_provider = observe_identity(
            &registry,
            "claude",
            &other_provider.profile_id,
            Some("dev@example.test"),
        );
        // A later observation keeps a suffixed label stable.
        let first_again = observe_identity(
            &registry,
            "codex",
            &first.profile_id,
            Some("dev@example.test"),
        );

        assert_eq!(first.label, "dev-2");
        assert_eq!(second.label, "DEV-3");
        assert_eq!(other_provider.label, "dev");
        assert_eq!(first_again.label, "dev-2");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn the_same_email_in_two_profiles_gets_a_suffixed_label() {
        let (root, registry) = fixture();
        registry
            .migrate_effective_defaults("owner-a", &root.join("home"))
            .unwrap();
        let secondary = registry.create_managed("owner-a", "codex", "").unwrap();
        let secondary = observe_identity(
            &registry,
            "codex",
            &secondary.profile_id,
            Some("dev@example.test"),
        );
        // The selected default wins the identity and takes a suffixed label.
        let native = observe_identity(&registry, "codex", "default", Some("dev@example.test"));

        assert_eq!(secondary.label, "dev");
        assert_eq!(native.label, "dev-2");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn legacy_automatic_labels_migrate_once_the_identity_is_known() {
        let (root, registry) = fixture();
        let known = registry.create_managed("owner-a", "codex", "").unwrap();
        let unknown = registry.create_managed("owner-a", "codex", "").unwrap();
        let chosen = registry
            .create_managed("owner-a", "codex", "Personal")
            .unwrap();
        observe_identity(&registry, "codex", &known.profile_id, None);
        {
            let mut document = registry.write_document().unwrap();
            for profile in &mut document.profiles {
                if profile.public.profile_id == known.profile_id {
                    profile.public.identity_summary = Some("known@example.test".to_string());
                }
                if profile.public.profile_id == chosen.profile_id {
                    profile.public.identity_summary = Some("chosen@example.test".to_string());
                }
            }
            registry.persist_locked(&document).unwrap();
        }
        drop(registry);
        let path = root.join("accounts.json");
        let mut raw: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        for profile in raw["profiles"].as_array_mut().unwrap() {
            profile.as_object_mut().unwrap().remove("label_source");
        }
        fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();

        let registry = ProviderAccountProfileRegistry::open(&path).unwrap();
        let label = |profile_id: &str| registry.get("owner-a", "codex", profile_id).unwrap().label;
        assert_eq!(label(&known.profile_id), "known");
        assert_eq!(label(&unknown.profile_id), "codex-2");
        assert_eq!(label(&chosen.profile_id), "Personal");
        let unknown = observe_identity(
            &registry,
            "codex",
            &unknown.profile_id,
            Some("later@example.test"),
        );
        assert_eq!(unknown.label, "later");
        let stored = fs::read_to_string(&path).unwrap();
        assert_eq!(
            stored
                .matches("\"label_source\": \"automatic_identity\"")
                .count(),
            2
        );
        assert_eq!(stored.matches("\"label_source\": \"explicit\"").count(), 1);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn an_email_local_part_equal_to_the_provider_replaces_the_fallback_alias() {
        let (root, registry) = fixture();
        let first = registry.create_managed("owner-a", "codex", "").unwrap();
        let second = registry.create_managed("owner-a", "codex", "").unwrap();
        assert_eq!(
            (first.label.as_str(), second.label.as_str()),
            ("codex-1", "codex-2")
        );

        // `codex-2` reads like a `codex` suffix, but it is a fallback alias, so
        // the known email `codex@` still claims the base label `codex`.
        let second = observe_identity(
            &registry,
            "codex",
            &second.profile_id,
            Some("codex@example.test"),
        );
        let second_again = observe_identity(
            &registry,
            "codex",
            &second.profile_id,
            Some("codex@example.test"),
        );

        assert_eq!(second.label, "codex");
        assert_eq!(second_again.label, "codex");
        assert_eq!(
            registry
                .get("owner-a", "codex", &first.profile_id)
                .unwrap()
                .label,
            "codex-1"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_changed_email_rederives_even_when_the_old_label_reads_like_a_suffix() {
        let (root, registry) = fixture();
        let profile = registry.create_managed("owner-a", "codex", "").unwrap();
        let first = observe_identity(
            &registry,
            "codex",
            &profile.profile_id,
            Some("dev-2@example.test"),
        );
        assert_eq!(first.label, "dev-2");

        // `dev-2` reads like a collision suffix of `dev`, but it came from the
        // old address; with `dev` free, the new address takes `dev`.
        let changed = observe_identity(
            &registry,
            "codex",
            &profile.profile_id,
            Some("dev@example.test"),
        );
        assert_eq!(changed.label, "dev");
        drop(registry);
        let registry = ProviderAccountProfileRegistry::open(root.join("accounts.json")).unwrap();
        assert_eq!(
            registry
                .get("owner-a", "codex", &profile.profile_id)
                .unwrap()
                .label,
            "dev"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn non_email_identity_summaries_keep_the_fallback_alias() {
        let (root, registry) = fixture();
        let profile = registry.create_managed("owner-a", "codex", "").unwrap();
        for summary in [
            "dev@corp test",
            "dev@@corp.test",
            "dev@corp",
            "dev@.corp",
            "@corp.test",
        ] {
            let observed = observe_identity(&registry, "codex", &profile.profile_id, Some(summary));
            assert_eq!(
                observed.label, "codex-1",
                "summary {summary:?} should not relabel"
            );
        }
        // A single clean address is still accepted.
        let observed = observe_identity(
            &registry,
            "codex",
            &profile.profile_id,
            Some("dev@corp.test"),
        );
        assert_eq!(observed.label, "dev");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn automatic_profile_label_follows_identity_and_preserves_renames() {
        let (root, registry) = fixture();
        let profile = registry.create_managed("owner-a", "codex", "").unwrap();
        let observe = |registry: &ProviderAccountProfileRegistry, identity: &str| {
            registry
                .update_observation(
                    "owner-a",
                    "codex",
                    &profile.profile_id,
                    ProviderAccountAuthState::Authenticated,
                    Some(identity.to_string()),
                    None,
                    None,
                    None,
                )
                .unwrap()
        };
        assert_eq!(observe(&registry, "first@example.test").label, "first");
        drop(registry);
        let registry = ProviderAccountProfileRegistry::open(root.join("accounts.json")).unwrap();
        assert_eq!(observe(&registry, "second@example.test").label, "second");
        registry
            .rename("owner-a", "codex", &profile.profile_id, "second")
            .unwrap();
        assert_eq!(observe(&registry, "third@example.test").label, "second");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn automatic_profile_labels_keep_explicit_names_and_avoid_collisions() {
        let (root, registry) = fixture();
        let named = registry
            .create_managed("owner-a", "codex", "first")
            .unwrap();
        let automatic = registry.create_managed("owner-a", "codex", "").unwrap();
        let observe = |profile_id: &str, identity: &str| {
            registry
                .update_observation(
                    "owner-a",
                    "codex",
                    profile_id,
                    ProviderAccountAuthState::Authenticated,
                    Some(identity.to_string()),
                    None,
                    None,
                    None,
                )
                .unwrap()
        };
        assert_eq!(
            observe(&named.profile_id, "custom@example.test").label,
            "first"
        );
        let renamed = observe(&automatic.profile_id, "first@example.test");
        assert_eq!(renamed.label, "first-2");
        assert_eq!(
            observe(&automatic.profile_id, "first@example.test").label,
            "first-2"
        );
        assert_eq!(
            observe(&automatic.profile_id, "default@example.test").label,
            "first-2"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn linking_registered_provider_root_reports_existing_profile() {
        let _lock = crate::env_lock::lock();
        let (root, registry) = fixture();
        let linked = root.join("linked-codex");
        crate::private_directory::create(&linked).unwrap();
        let first = registry
            .link_existing("owner-a", "codex", "first", &linked)
            .unwrap();
        let error = registry
            .link_existing("owner-a", "codex", "second", &linked.join("."))
            .unwrap_err();
        assert!(
            error.to_string().contains("already registered as `first`"),
            "{error}"
        );
        assert!(error.to_string().contains(&first.profile_id), "{error}");
        assert_eq!(registry.list("owner-a", Some("codex")).unwrap().len(), 1);
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn linking_native_codex_symlink_reports_existing_profile() {
        crate::test_support::isolated_env_test!();
        let _lock = crate::env_lock::lock();
        let previous = std::env::var_os("CODEX_HOME");
        let (root, registry) = fixture();
        let real = root.join("codex-real");
        let alias = root.join("codex-alias");
        crate::private_directory::create(&real).unwrap();
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        std::env::set_var("CODEX_HOME", &alias);
        let imported =
            registry.import_native_default("imported-owner", "codex", &root.join("home"));
        let migrated = registry.migrate_effective_defaults("migrated-owner", &root.join("home"));
        match previous {
            Some(value) => std::env::set_var("CODEX_HOME", value),
            None => std::env::remove_var("CODEX_HOME"),
        }
        let imported = imported.unwrap();
        let migrated = migrated
            .unwrap()
            .into_iter()
            .find(|profile| profile.provider == "codex")
            .unwrap();
        for profile in [imported, migrated] {
            for path in [&real, &alias] {
                let error = registry
                    .link_existing(&profile.owner_user_id, "codex", "second", path)
                    .expect_err(
                        "both spellings of a native root must report the existing registration",
                    );
                assert!(error.to_string().contains(&profile.profile_id), "{error}");
            }
            assert_eq!(
                registry
                    .list(&profile.owner_user_id, Some("codex"))
                    .unwrap()
                    .len(),
                1
            );
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn directory_matching_preserves_claude_credential_scopes() {
        let explicit = ProviderAccountLocator::Claude {
            claude_config_dir: PathBuf::from("/fixture/claude"),
            ambient_default: Some(false),
        };
        let ambient = ProviderAccountLocator::Claude {
            claude_config_dir: PathBuf::from("/fixture/claude"),
            ambient_default: Some(true),
        };
        let alias = ProviderAccountLocator::Claude {
            claude_config_dir: PathBuf::from("/fixture/claude/../claude"),
            ambient_default: Some(false),
        };
        assert!(explicit.same_credential_scope(&explicit));
        assert!(!explicit.same_credential_scope(&ambient));
        assert!(!explicit.same_credential_scope(&alias));
    }

    #[test]
    fn automatic_profile_label_migrates_legacy_identity_name() {
        let (root, registry) = fixture();
        let profile = registry
            .create_managed("owner-a", "codex", "legacy")
            .unwrap();
        let path = root.join("accounts.json");
        drop(registry);
        let mut document: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let stored = &mut document["profiles"][0];
        stored.as_object_mut().unwrap().remove("label_source");
        stored["identity_summary"] = serde_json::json!("legacy@example.test");
        fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
        let registry = ProviderAccountProfileRegistry::open(&path).unwrap();
        let updated = registry
            .update_observation(
                "owner-a",
                "codex",
                &profile.profile_id,
                ProviderAccountAuthState::Authenticated,
                Some("current@example.test".to_string()),
                None,
                None,
                None,
            )
            .unwrap();
        assert_eq!(updated.label, "current");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn reserves_default_for_the_provider_pointer() {
        let (root, registry) = fixture();
        let native = registry
            .migrate_effective_defaults("owner-a", &root.join("home"))
            .unwrap()
            .into_iter()
            .find(|profile| profile.provider == "codex")
            .unwrap();

        let rename_error = registry
            .rename("owner-a", "codex", &native.profile_id, "Default")
            .unwrap_err();
        let create_error = registry
            .create_managed("owner-a", "codex", "default")
            .unwrap_err();

        assert!(rename_error.to_string().contains("reserved"));
        assert!(create_error.to_string().contains("reserved"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn migrates_legacy_default_aliases_regardless_of_profile_origin() {
        let (root, registry) = fixture();
        let profile = registry
            .create_managed("owner-a", "codex", "legacy-name")
            .unwrap();
        {
            let mut document = registry.write_document().unwrap();
            document
                .profiles
                .iter_mut()
                .find(|candidate| candidate.public.profile_id == profile.profile_id)
                .unwrap()
                .public
                .label = "Default".to_string();
            registry.persist_locked(&document).unwrap();
        }
        drop(registry);
        let registry = ProviderAccountProfileRegistry::open(root.join("accounts.json")).unwrap();

        let migrated = registry
            .list("owner-a", Some("codex"))
            .unwrap()
            .into_iter()
            .find(|candidate| candidate.profile_id == profile.profile_id)
            .unwrap();

        assert_eq!(migrated.label, "codex-1");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn managed_default_claude_profile_retains_its_credential_directory() {
        crate::test_support::isolated_env_test!();
        let _lock = crate::env_lock::lock();
        struct Restore {
            variables: Vec<(&'static str, Option<std::ffi::OsString>)>,
            root: PathBuf,
        }
        impl Drop for Restore {
            fn drop(&mut self) {
                for (name, value) in &self.variables {
                    match value {
                        Some(value) => std::env::set_var(name, value),
                        None => std::env::remove_var(name),
                    }
                }
                let _ = fs::remove_dir_all(&self.root);
            }
        }
        let (root, registry) = fixture();
        let _restore = Restore {
            variables: ["CLAUDE_CONFIG_DIR", "CHARIOX_MANAGED_PROVIDER_ISOLATION"]
                .into_iter()
                .map(|name| (name, std::env::var_os(name)))
                .collect(),
            root: root.clone(),
        };
        std::env::remove_var("CLAUDE_CONFIG_DIR");
        std::env::set_var("CHARIOX_MANAGED_PROVIDER_ISOLATION", "1");
        let home = root.join("home");
        registry
            .migrate_effective_defaults("owner-a", &home)
            .unwrap();

        let environment = registry
            .resolve_environment("owner-a", "claude", "default")
            .unwrap();
        assert_eq!(
            environment.get("CLAUDE_CONFIG_DIR").map(PathBuf::from),
            Some(home.join(".claude")),
            "managed login and sandboxed verification must bind the same default profile"
        );
    }

    #[test]
    fn default_claude_profile_inherits_the_host_environment() {
        crate::test_support::isolated_env_test!();
        let (root, registry) = fixture();
        registry
            .migrate_effective_defaults("owner-a", &root.join("home"))
            .unwrap();

        let environment = registry
            .resolve_environment("owner-a", "claude", "default")
            .unwrap();

        assert!(!environment.contains_key("CLAUDE_CONFIG_DIR"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn explicit_claude_profiles_select_their_config_directories() {
        let (root, registry) = fixture();
        let managed = registry
            .create_managed("owner-a", "claude", "Managed")
            .unwrap();
        let linked_root = root.join("linked-claude");
        crate::private_directory::create(&linked_root).unwrap();
        let linked = registry
            .link_existing("owner-a", "claude", "Linked", &linked_root)
            .unwrap();

        let managed_environment = registry
            .resolve_environment("owner-a", "claude", &managed.profile_id)
            .unwrap();
        let linked_environment = registry
            .resolve_environment("owner-a", "claude", &linked.profile_id)
            .unwrap();

        assert!(managed_environment["CLAUDE_CONFIG_DIR"].contains(&managed.profile_id));
        assert_eq!(
            Path::new(&linked_environment["CLAUDE_CONFIG_DIR"]),
            linked_root.canonicalize().unwrap()
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn managed_profiles_are_isolated_and_codex_is_file_backed() {
        let (root, registry) = fixture();
        registry
            .migrate_effective_defaults("owner-a", &root.join("home"))
            .unwrap();

        let work = registry.create_managed("owner-a", "codex", "Work").unwrap();
        let personal = registry
            .create_managed("owner-a", "codex", "Personal")
            .unwrap();
        let work_env = registry
            .resolve_environment("owner-a", "codex", &work.profile_id)
            .unwrap();
        let personal_env = registry
            .resolve_environment("owner-a", "codex", &personal.profile_id)
            .unwrap();

        assert_ne!(work_env["CODEX_HOME"], personal_env["CODEX_HOME"]);
        let config =
            fs::read_to_string(Path::new(&work_env["CODEX_HOME"]).join("config.toml")).unwrap();
        assert_eq!(config, "cli_auth_credentials_store = \"file\"\n");
        let projected = serde_json::to_value(work).unwrap();
        assert!(projected.get("locator").is_none());
        assert!(!projected.to_string().contains("CODEX_HOME"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn deployment_profiles_materialize_from_isolated_provider_homes() {
        let (root, registry) = fixture();
        let source_home = root.join("mounted-profile/home");
        fs::create_dir_all(source_home.join(".codex")).unwrap();
        fs::write(
            source_home.join(".codex/auth.json"),
            "{\"token\":\"secret\"}",
        )
        .unwrap();
        fs::write(
            source_home.join(".codex/config.toml"),
            "model = \"gpt-test\"\n",
        )
        .unwrap();

        let profile = registry
            .materialize_deployment_profile(
                "local",
                "codex",
                "cloud-profile-2",
                "Codex validation",
                false,
                &source_home,
            )
            .unwrap();
        let environment = registry
            .resolve_environment("local", "codex", &profile.profile_id)
            .unwrap();
        let codex_home = Path::new(&environment["CODEX_HOME"]);

        assert_eq!(profile.profile_id, "cloud-profile-2");
        assert_eq!(profile.label, "Codex validation");
        assert_eq!(
            fs::read_to_string(codex_home.join("auth.json")).unwrap(),
            "{\"token\":\"secret\"}"
        );
        assert!(codex_home.starts_with(root.join("provider-accounts/local/codex/cloud-profile-2")));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn deployment_profiles_reject_nonrefreshable_claude_credentials_before_materialization() {
        let (root, registry) = fixture();
        let source_home = root.join("mounted-profile/home");
        fs::create_dir_all(source_home.join(".claude")).unwrap();
        fs::write(source_home.join(".claude/settings.json"), "{}").unwrap();
        fs::write(
            source_home.join(".claude/.credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"expired"}}"#,
        )
        .unwrap();

        let error = registry
            .materialize_deployment_profile(
                "local",
                "claude",
                "cloud-profile-2",
                "Claude validation",
                false,
                &source_home,
            )
            .expect_err("non-refreshable Claude credentials must fail before provisioning");

        assert!(error.to_string().contains("no transferable credentials"));
        assert!(registry.get("local", "claude", "cloud-profile-2").is_err());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn codex_file_mode_preserves_existing_configuration() {
        let (root, registry) = fixture();
        let profile = registry.create_managed("owner-a", "codex", "Work").unwrap();
        let environment = registry
            .resolve_environment("owner-a", "codex", &profile.profile_id)
            .unwrap();
        let codex_home = Path::new(&environment["CODEX_HOME"]);
        fs::write(
            codex_home.join("config.toml"),
            "model = \"gpt-5.5\"\ncli_auth_credentials_store = \"keyring\"\n",
        )
        .unwrap();

        enforce_codex_file_credentials(codex_home).unwrap();

        let config = fs::read_to_string(codex_home.join("config.toml")).unwrap();
        assert!(config.contains("model = \"gpt-5.5\""));
        assert!(config.contains("cli_auth_credentials_store = \"file\""));
        assert!(!config.contains("keyring"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn account_materialization_is_profile_specific_and_secret_debug_is_redacted() {
        let (source_root, source) = fixture();
        let profile = source.create_managed("owner-a", "codex", "Work").unwrap();
        let source_environment = source
            .resolve_environment("owner-a", "codex", &profile.profile_id)
            .unwrap();
        fs::write(
            Path::new(&source_environment["CODEX_HOME"]).join("auth.json"),
            br#"{"token":"never-log-this"}"#,
        )
        .unwrap();
        let materialization = source
            .export_materialization("owner-a", "codex", &profile.profile_id)
            .unwrap();
        assert!(!format!("{materialization:?}").contains("never-log-this"));

        let (target_root, target) = fixture();
        let materialized = target
            .materialize_replica("owner-a", &materialization)
            .unwrap();
        let target_environment = target
            .resolve_environment("owner-a", "codex", &materialized.profile_id)
            .unwrap();
        assert_ne!(
            source_environment["CODEX_HOME"],
            target_environment["CODEX_HOME"]
        );
        assert_eq!(
            fs::read_to_string(Path::new(&target_environment["CODEX_HOME"]).join("auth.json"))
                .unwrap(),
            r#"{"token":"never-log-this"}"#
        );
        assert!(target
            .materialize_replica("owner-b", &materialization)
            .is_err());
        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(target_root);
    }

    #[test]
    fn repeated_account_materialization_preserves_provider_runtime_state() {
        let (source_root, source) = fixture();
        let profile = source.create_managed("owner-a", "codex", "Work").unwrap();
        let source_environment = source
            .resolve_environment("owner-a", "codex", &profile.profile_id)
            .unwrap();
        let source_codex_home = Path::new(&source_environment["CODEX_HOME"]);
        fs::write(source_codex_home.join("auth.json"), br#"{"token":"first"}"#).unwrap();

        let (target_root, target) = fixture();
        let initial = source
            .export_materialization("owner-a", "codex", &profile.profile_id)
            .unwrap();
        let materialized = target.materialize_replica("owner-a", &initial).unwrap();
        let target_environment = target
            .resolve_environment("owner-a", "codex", &materialized.profile_id)
            .unwrap();
        let target_codex_home = Path::new(&target_environment["CODEX_HOME"]);
        fs::create_dir_all(target_codex_home.join("sessions/2026/09/02")).unwrap();
        let rollout = target_codex_home.join("sessions/2026/09/02/thread.jsonl");
        fs::write(&rollout, "provider-owned runtime state").unwrap();

        fs::write(
            source_codex_home.join("auth.json"),
            br#"{"token":"refreshed"}"#,
        )
        .unwrap();
        let refreshed = source
            .export_materialization("owner-a", "codex", &profile.profile_id)
            .unwrap();
        target.materialize_replica("owner-a", &refreshed).unwrap();

        assert_eq!(
            fs::read_to_string(target_codex_home.join("auth.json")).unwrap(),
            r#"{"token":"refreshed"}"#
        );
        assert_eq!(
            fs::read_to_string(rollout).unwrap(),
            "provider-owned runtime state"
        );
        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(target_root);
    }

    #[cfg(unix)]
    #[test]
    fn repeated_account_materialization_preserves_provider_runtime_links() {
        let (source_root, source) = fixture();
        let profile = source.create_managed("owner-a", "codex", "Work").unwrap();
        let source_environment = source
            .resolve_environment("owner-a", "codex", &profile.profile_id)
            .unwrap();
        let source_codex_home = Path::new(&source_environment["CODEX_HOME"]);
        fs::write(source_codex_home.join("auth.json"), br#"{"token":"first"}"#).unwrap();

        let (target_root, target) = fixture();
        let initial = source
            .export_materialization("owner-a", "codex", &profile.profile_id)
            .unwrap();
        let materialized = target.materialize_replica("owner-a", &initial).unwrap();
        let target_environment = target
            .resolve_environment("owner-a", "codex", &materialized.profile_id)
            .unwrap();
        let target_codex_home = Path::new(&target_environment["CODEX_HOME"]);
        fs::create_dir_all(target_codex_home.join("runtime")).unwrap();
        std::os::unix::fs::symlink("../auth.json", target_codex_home.join("runtime/auth-link"))
            .unwrap();

        fs::write(
            source_codex_home.join("auth.json"),
            br#"{"token":"refreshed"}"#,
        )
        .unwrap();
        let refreshed = source
            .export_materialization("owner-a", "codex", &profile.profile_id)
            .unwrap();
        target.materialize_replica("owner-a", &refreshed).unwrap();

        assert_eq!(
            fs::read_to_string(target_codex_home.join("auth.json")).unwrap(),
            r#"{"token":"refreshed"}"#
        );
        assert!(fs::read_to_string(target_codex_home.join("config.toml"))
            .unwrap()
            .contains("cli_auth_credentials_store = \"file\""));
        assert_eq!(
            fs::read_link(target_codex_home.join("runtime/auth-link")).unwrap(),
            PathBuf::from("../auth.json")
        );
        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(target_root);
    }

    #[test]
    fn repeated_account_materialization_bounds_old_and_new_files_independently() {
        let (source_root, source) = fixture();
        let profile = source.create_managed("owner-a", "codex", "Work").unwrap();
        let source_environment = source
            .resolve_environment("owner-a", "codex", &profile.profile_id)
            .unwrap();
        let source_codex_home = Path::new(&source_environment["CODEX_HOME"]);
        let old_auth = vec![b'a'; 40 * 1024 * 1024];
        fs::write(source_codex_home.join("auth.json"), &old_auth).unwrap();

        let (target_root, target) = fixture();
        let initial = source
            .export_materialization("owner-a", "codex", &profile.profile_id)
            .unwrap();
        let materialized = target.materialize_replica("owner-a", &initial).unwrap();
        let target_environment = target
            .resolve_environment("owner-a", "codex", &materialized.profile_id)
            .unwrap();
        let target_codex_home = Path::new(&target_environment["CODEX_HOME"]);

        let new_auth = vec![b'b'; 40 * 1024 * 1024];
        fs::write(source_codex_home.join("auth.json"), &new_auth).unwrap();
        let refreshed = source
            .export_materialization("owner-a", "codex", &profile.profile_id)
            .unwrap();
        let refresh_result = target.materialize_replica("owner-a", &refreshed);
        let published_auth = fs::read(target_codex_home.join("auth.json"));

        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(target_root);
        refresh_result.unwrap();
        assert_eq!(published_auth.unwrap(), new_auth);
    }

    #[test]
    fn repeated_account_materialization_rejects_nonportable_files() {
        let (source_root, source) = fixture();
        let profile = source.create_managed("owner-a", "codex", "Work").unwrap();
        let source_environment = source
            .resolve_environment("owner-a", "codex", &profile.profile_id)
            .unwrap();
        let source_codex_home = Path::new(&source_environment["CODEX_HOME"]);
        fs::write(source_codex_home.join("auth.json"), br#"{"token":"first"}"#).unwrap();

        let (target_root, target) = fixture();
        let initial = source
            .export_materialization("owner-a", "codex", &profile.profile_id)
            .unwrap();
        let materialized = target.materialize_replica("owner-a", &initial).unwrap();
        let target_environment = target
            .resolve_environment("owner-a", "codex", &materialized.profile_id)
            .unwrap();
        let target_codex_home = Path::new(&target_environment["CODEX_HOME"]);

        let mut refreshed = source
            .export_materialization("owner-a", "codex", &profile.profile_id)
            .unwrap();
        refreshed.files.push(ProviderAccountMaterializationFile {
            relative_path: "runtime-state.json".to_string(),
            contents_base64: base64::engine::general_purpose::STANDARD.encode(b"not portable"),
        });
        let refresh_result = target.materialize_replica("owner-a", &refreshed);
        let published_auth = fs::read_to_string(target_codex_home.join("auth.json"));

        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(target_root);
        assert!(refresh_result.is_err());
        assert_eq!(published_auth.unwrap(), r#"{"token":"first"}"#);
    }

    #[test]
    fn a_login_the_transfer_installed_is_found_by_the_account_and_kernel_it_came_from() {
        crate::test_support::isolated_env_test!();
        std::env::remove_var("CODEX_HOME");
        let (_source_root, source) = fixture();
        let source_profile = source
            .create_managed("owner-a", "codex", "Source default")
            .unwrap();
        source
            .set_default("owner-a", "codex", &source_profile.profile_id)
            .unwrap();
        let environment = source
            .resolve_environment("owner-a", "codex", "default")
            .unwrap();
        fs::write(
            Path::new(&environment["CODEX_HOME"]).join("auth.json"),
            br#"{"token":"source"}"#,
        )
        .unwrap();
        let materialization = source
            .export_managed_context_materialization("owner-a", "codex", "default")
            .unwrap();
        let (target_root, target) = fixture();
        target
            .migrate_effective_defaults("owner-a", &target_root.join("home"))
            .unwrap();
        let receipt = target
            .materialize_managed_context_replica(
                "owner-a",
                "context-a",
                &"a".repeat(64),
                &materialization,
            )
            .unwrap();

        assert!(
            target
                .transferred_profile(
                    "owner-a",
                    "codex",
                    "home-kernel",
                    &source_profile.profile_id
                )
                .unwrap()
                .is_none(),
            "nothing says where the login came from until the transfer records it"
        );
        target
            .record_transfer_origin(
                "owner-a",
                &receipt,
                "home-kernel",
                &source_profile.profile_id,
            )
            .unwrap();

        let found = target
            .transferred_profile(
                "owner-a",
                "codex",
                "home-kernel",
                &source_profile.profile_id,
            )
            .unwrap()
            .expect("the installed login");
        assert_eq!(found.profile_id, receipt.profile_id);
        for (kernel, profile) in [
            ("other-kernel", source_profile.profile_id.as_str()),
            ("home-kernel", "another-account"),
        ] {
            assert!(
                target
                    .transferred_profile("owner-a", "codex", kernel, profile)
                    .unwrap()
                    .is_none(),
                "only that account of that kernel"
            );
        }
        assert!(
            target
                .transferred_profile(
                    "owner-b",
                    "codex",
                    "home-kernel",
                    &source_profile.profile_id
                )
                .unwrap()
                .is_none(),
            "only that owner's"
        );
    }

    #[test]
    fn managed_context_replica_is_idempotent_and_restores_the_target_default() {
        crate::test_support::isolated_env_test!();
        // Exercise the home-directory fallback independently of the host profile.
        std::env::remove_var("CODEX_HOME");
        let (source_root, source) = fixture();
        let source_profile = source
            .create_managed("owner-a", "codex", "Source default")
            .unwrap();
        source
            .set_default("owner-a", "codex", &source_profile.profile_id)
            .unwrap();
        let source_environment = source
            .resolve_environment("owner-a", "codex", "default")
            .unwrap();
        fs::write(
            Path::new(&source_environment["CODEX_HOME"]).join("auth.json"),
            br#"{"token":"source"}"#,
        )
        .unwrap();
        let materialization = source
            .export_managed_context_materialization("owner-a", "codex", "default")
            .unwrap();

        let (target_root, target) = fixture();
        let target_home = target_root.join("home");
        let target_profiles = target
            .migrate_effective_defaults("owner-a", &target_home)
            .unwrap();
        let target_default_profile_id = target_profiles
            .iter()
            .find(|profile| profile.provider == "codex")
            .expect("target Codex default")
            .profile_id
            .clone();
        let receipt = target
            .materialize_managed_context_replica(
                "owner-a",
                "context-a",
                &"a".repeat(64),
                &materialization,
            )
            .unwrap();
        let imported_environment = target
            .resolve_environment("owner-a", "codex", "default")
            .unwrap();
        let imported_auth = Path::new(&imported_environment["CODEX_HOME"]).join("auth.json");
        assert_eq!(
            fs::read_to_string(&imported_auth).unwrap(),
            r#"{"token":"source"}"#
        );

        let observed = target
            .update_observation(
                "owner-a",
                "codex",
                "default",
                ProviderAccountAuthState::Authenticated,
                Some("alice@example.test".to_string()),
                None,
                None,
                None,
            )
            .unwrap();
        assert_eq!(observed.label, "Source default");
        drop(target);
        let target =
            ProviderAccountProfileRegistry::open(target_root.join("accounts.json")).unwrap();
        let observed = target
            .update_observation(
                "owner-a",
                "codex",
                "default",
                ProviderAccountAuthState::Authenticated,
                Some("bob@example.test".to_string()),
                None,
                None,
                None,
            )
            .unwrap();
        assert_eq!(observed.label, "Source default");

        fs::write(&imported_auth, br#"{"token":"rotated-on-target"}"#).unwrap();
        target
            .materialize_managed_context_replica(
                "owner-a",
                "context-a",
                &"a".repeat(64),
                &materialization,
            )
            .unwrap();
        assert_eq!(
            fs::read_to_string(&imported_auth).unwrap(),
            r#"{"token":"rotated-on-target"}"#
        );

        target
            .rollback_managed_context_replica("owner-a", &receipt)
            .unwrap();
        let restored = target.get("owner-a", "codex", "default").unwrap();
        assert_eq!(restored.profile_id, target_default_profile_id);
        assert_eq!(restored.profile_id, receipt.profile_id);
        let restored_environment = target
            .resolve_environment("owner-a", "codex", "default")
            .unwrap();
        assert_eq!(
            Path::new(&restored_environment["CODEX_HOME"]),
            target_home.join(".codex")
        );
        assert!(!imported_auth.exists());
        let observed = target
            .update_observation(
                "owner-a",
                "codex",
                "default",
                ProviderAccountAuthState::Authenticated,
                Some("restored@example.test".to_string()),
                None,
                None,
                None,
            )
            .unwrap();
        assert_eq!(
            observed.label, "restored",
            "rollback restores automatic naming ownership"
        );
        target
            .rollback_managed_context_replica("owner-a", &receipt)
            .unwrap();

        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(target_root);
    }

    #[test]
    fn managed_context_rollback_recovers_crash_and_deletion_failure() {
        let (source_root, source) = fixture();
        let source_profile = source
            .create_managed("owner-a", "codex", "Source")
            .expect("create source account");
        let source_environment = source
            .resolve_environment("owner-a", "codex", &source_profile.profile_id)
            .expect("resolve source account");
        fs::write(
            Path::new(&source_environment["CODEX_HOME"]).join("auth.json"),
            br#"{"token":"source"}"#,
        )
        .expect("write source credential");
        let materialization = source
            .export_managed_context_materialization("owner-a", "codex", &source_profile.profile_id)
            .expect("export source credential");

        let (target_root, target) = fixture();
        let registry_path = target_root.join("accounts.json");
        let receipt = target
            .materialize_managed_context_replica(
                "owner-a",
                "context-crash",
                &"a".repeat(64),
                &materialization,
            )
            .expect("materialize target credential");
        let managed_root = PathBuf::from(
            target
                .resolve_environment("owner-a", "codex", &source_profile.profile_id)
                .expect("resolve target account")["CODEX_HOME"]
                .clone(),
        );
        let rollback_root = managed_context_rollback_root(&managed_root, &receipt);
        fs::rename(&managed_root, &rollback_root).expect("simulate crash after rollback rename");
        drop(target);

        let target = ProviderAccountProfileRegistry::open(&registry_path)
            .expect("reopen registry after rollback crash");
        target
            .rollback_managed_context_replica("owner-a", &receipt)
            .expect("resume rollback after crash");
        assert!(!managed_root.exists());
        assert!(!rollback_root.exists());

        let receipt = target
            .materialize_managed_context_replica(
                "owner-a",
                "context-delete-failure",
                &"b".repeat(64),
                &materialization,
            )
            .expect("rematerialize target credential");
        let rollback_root = managed_context_rollback_root(&managed_root, &receipt);
        fs::rename(&managed_root, &rollback_root).expect("prepare failed cleanup state");
        FAIL_MANAGED_CONTEXT_ROLLBACK_CLEANUP_ONCE.with(|fail| fail.set(true));
        assert!(target
            .rollback_managed_context_replica("owner-a", &receipt)
            .is_err());
        assert!(target
            .get("owner-a", "codex", &source_profile.profile_id)
            .is_err());
        drop(target);

        let target = ProviderAccountProfileRegistry::open(&registry_path)
            .expect("reopen registry after cleanup failure");
        assert!(target
            .get("owner-a", "codex", &source_profile.profile_id)
            .is_err());
        target
            .rollback_managed_context_replica("owner-a", &receipt)
            .expect("finish receipt-bound cleanup after reopen");
        assert!(!rollback_root.exists());

        let receipt = target
            .materialize_managed_context_replica(
                "owner-a",
                "context-registry-sync-failure",
                &"c".repeat(64),
                &materialization,
            )
            .expect("rematerialize target credential for registry sync failure");
        let rollback_root = managed_context_rollback_root(&managed_root, &receipt);
        FAIL_ACCOUNT_PROFILE_REGISTRY_PARENT_SYNC_ONCE.with(|fail| fail.set(true));
        assert!(target
            .rollback_managed_context_replica("owner-a", &receipt)
            .is_err());
        assert!(managed_root.exists());
        assert!(!rollback_root.exists());
        drop(target);

        let target = ProviderAccountProfileRegistry::open(&registry_path)
            .expect("reopen registry after ambiguous registry commit");
        target
            .get("owner-a", "codex", &source_profile.profile_id)
            .expect("registry binding survives ambiguous rollback commit");
        assert!(managed_root.join("auth.json").is_file());
        target
            .rollback_managed_context_replica("owner-a", &receipt)
            .expect("retry rollback after registry recovery");
        assert!(!managed_root.exists());
        assert!(!rollback_root.exists());

        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(target_root);
    }

    #[test]
    fn managed_context_publication_recovers_pre_and_post_rename_crashes() {
        fn write_materialization_root(
            provider: &str,
            root: &Path,
            materialization: &ProviderAccountMaterialization,
        ) {
            let locator = ProviderAccountLocator::managed(provider, root).expect("root locator");
            create_private_roots(&locator).expect("create publication roots");
            for file in &materialization.files {
                let destination = materialization_destination(&locator, &file.relative_path)
                    .expect("materialization destination");
                let contents = base64::engine::general_purpose::STANDARD
                    .decode(&file.contents_base64)
                    .expect("decode credential");
                atomic_write_private(&destination, &contents).expect("write credential");
            }
            sync_private_tree(root).expect("sync publication root");
        }

        let (source_root, source) = fixture();
        let mut materializations = Vec::new();
        for (provider, environment_key, relative_path) in [
            ("codex", "CODEX_HOME", "auth.json"),
            ("opencode", "XDG_DATA_HOME", "opencode/credentials.json"),
        ] {
            let profile = source
                .create_managed("owner-a", provider, provider)
                .expect("create source account");
            let environment = source
                .resolve_environment("owner-a", provider, &profile.profile_id)
                .expect("resolve source account");
            let credential = Path::new(&environment[environment_key]).join(relative_path);
            fs::create_dir_all(credential.parent().expect("credential parent"))
                .expect("create credential parent");
            fs::write(&credential, format!(r#"{{"provider":"{provider}"}}"#))
                .expect("write source credential");
            materializations.push(
                source
                    .export_managed_context_materialization(
                        "owner-a",
                        provider,
                        &profile.profile_id,
                    )
                    .expect("export source account"),
            );
        }

        let (target_root, target) = fixture();
        let registry_path = target_root.join("accounts.json");
        let managed_base = target_root
            .join("provider-accounts")
            .join(safe_path_component("owner-a"));

        let codex_materialization = &materializations[0];
        let codex_sha = provider_account_materialization_sha256(codex_materialization)
            .expect("hash Codex materialization");
        let codex_package_sha = "a".repeat(64);
        let codex_intent = ManagedContextReplicaIntent {
            context_id: "context-publication-crash",
            package_sha256: &codex_package_sha,
            materialization_sha256: &codex_sha,
        };
        let codex_root = managed_base
            .join("codex")
            .join(&codex_materialization.profile.profile_id);
        let codex_stage = managed_context_staging_root(&codex_root, codex_intent);
        write_materialization_root("codex", &codex_stage, codex_materialization);
        drop(target);

        let target = ProviderAccountProfileRegistry::open(&registry_path)
            .expect("reopen after pre-rename crash");
        target
            .materialize_managed_context_replica(
                "owner-a",
                codex_intent.context_id,
                codex_intent.package_sha256,
                codex_materialization,
            )
            .expect("recover deterministic pre-rename stage");
        assert!(!codex_stage.exists());
        assert!(target
            .get(
                "owner-a",
                "codex",
                &codex_materialization.profile.profile_id,
            )
            .is_ok());

        let opencode_materialization = &materializations[1];
        let opencode_sha = provider_account_materialization_sha256(opencode_materialization)
            .expect("hash OpenCode materialization");
        let opencode_package_sha = "b".repeat(64);
        let opencode_intent = ManagedContextReplicaIntent {
            context_id: "context-publication-crash",
            package_sha256: &opencode_package_sha,
            materialization_sha256: &opencode_sha,
        };
        let opencode_root = managed_base
            .join("opencode")
            .join(&opencode_materialization.profile.profile_id);
        let opencode_stage = managed_context_staging_root(&opencode_root, opencode_intent);
        write_materialization_root("opencode", &opencode_stage, opencode_materialization);
        fs::rename(&opencode_stage, &opencode_root)
            .expect("simulate crash after live-root publication");
        sync_directory(opencode_root.parent().expect("OpenCode root parent"))
            .expect("sync simulated live-root publication");
        drop(target);

        let target = ProviderAccountProfileRegistry::open(&registry_path)
            .expect("reopen after post-rename crash");
        target
            .materialize_managed_context_replica(
                "owner-a",
                opencode_intent.context_id,
                opencode_intent.package_sha256,
                opencode_materialization,
            )
            .expect("adopt exact post-rename publication");
        assert!(!opencode_stage.exists());
        assert!(target
            .get(
                "owner-a",
                "codex",
                &codex_materialization.profile.profile_id,
            )
            .is_ok());
        assert!(target
            .get(
                "owner-a",
                "opencode",
                &opencode_materialization.profile.profile_id,
            )
            .is_ok());

        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(target_root);
    }

    #[test]
    fn managed_context_import_compensation_recovers_ambiguous_registry_commit() {
        let (source_root, source) = fixture();
        let source_profile = source
            .create_managed("owner-a", "codex", "Source")
            .expect("create source account");
        let source_environment = source
            .resolve_environment("owner-a", "codex", &source_profile.profile_id)
            .expect("resolve source account");
        fs::write(
            Path::new(&source_environment["CODEX_HOME"]).join("auth.json"),
            br#"{"token":"source"}"#,
        )
        .expect("write source credential");
        let materialization = source
            .export_managed_context_materialization("owner-a", "codex", &source_profile.profile_id)
            .expect("export source credential");

        let (target_root, target) = fixture();
        let registry_path = target_root.join("accounts.json");
        let managed_root = target_root
            .join("provider-accounts")
            .join(safe_path_component("owner-a"))
            .join("codex")
            .join(&source_profile.profile_id);
        let managed_credential = managed_root.join("codex/auth.json");
        FAIL_ACCOUNT_PROFILE_REGISTRY_PARENT_SYNC_ONCE.with(|fail| fail.set(true));
        let error = target
            .materialize_managed_context_replica(
                "owner-a",
                "context-ambiguous-import",
                &"a".repeat(64),
                &materialization,
            )
            .expect_err("inject ambiguous import registry commit");
        assert!(managed_credential.is_file(), "{error:?}");
        assert!(target
            .get("owner-a", "codex", &source_profile.profile_id)
            .is_err());
        drop(target);

        let target = ProviderAccountProfileRegistry::open(&registry_path)
            .expect("reopen after ambiguous import registry commit");
        assert!(target
            .get("owner-a", "codex", &source_profile.profile_id)
            .is_err());
        let receipt = target
            .materialize_managed_context_replica(
                "owner-a",
                "context-ambiguous-import",
                &"a".repeat(64),
                &materialization,
            )
            .expect("adopt intact credential root after registry recovery");
        assert_eq!(
            fs::read_to_string(&managed_credential).expect("read recovered credential"),
            r#"{"token":"source"}"#
        );
        target
            .rollback_managed_context_replica("owner-a", &receipt)
            .expect("clean recovered provider account");

        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(target_root);
    }

    #[test]
    fn managed_context_uses_supported_provider_credential_locations() {
        for (provider, environment_key, relative_path, transfer_path) in [
            ("codex", "CODEX_HOME", "auth.json", "auth.json"),
            (
                "opencode",
                "XDG_DATA_HOME",
                "opencode/credentials.json",
                "data/opencode/credentials.json",
            ),
        ] {
            let (source_root, source) = fixture();
            let source_profile = source
                .create_managed("owner-a", provider, "Work")
                .expect("create source provider account");
            let source_environment = source
                .resolve_environment("owner-a", provider, &source_profile.profile_id)
                .expect("resolve source provider account");
            let source_credential =
                Path::new(&source_environment[environment_key]).join(relative_path);
            fs::create_dir_all(source_credential.parent().expect("credential parent"))
                .expect("create credential parent");
            let credential_contents = format!(r#"{{"provider":"{provider}","token":"secret"}}"#);
            fs::write(&source_credential, &credential_contents).expect("write provider credential");
            let materialization = source
                .export_managed_context_materialization(
                    "owner-a",
                    provider,
                    &source_profile.profile_id,
                )
                .expect("export provider credential");
            assert_eq!(materialization.files.len(), 1);
            assert_eq!(materialization.files[0].relative_path, transfer_path);

            let (target_root, target) = fixture();
            let receipt = target
                .materialize_managed_context_replica(
                    "owner-a",
                    &format!("context-{provider}"),
                    &"a".repeat(64),
                    &materialization,
                )
                .expect("materialize provider credential");
            let target_environment = target
                .resolve_environment("owner-a", provider, &source_profile.profile_id)
                .expect("resolve target provider account");
            let target_credential =
                Path::new(&target_environment[environment_key]).join(relative_path);
            assert_eq!(
                fs::read_to_string(&target_credential).expect("read target provider credential"),
                credential_contents
            );
            target
                .rollback_managed_context_replica("owner-a", &receipt)
                .expect("roll back provider credential");
            assert!(!target_credential.exists());

            let _ = fs::remove_dir_all(source_root);
            let _ = fs::remove_dir_all(target_root);
        }
    }

    #[test]
    fn managed_context_refuses_claude_sign_in_files_on_export_and_import() {
        let (source_root, source) = fixture();
        let profile = source
            .create_managed("owner-a", "claude", "Work")
            .expect("create Claude account");
        let environment = source
            .resolve_environment("owner-a", "claude", &profile.profile_id)
            .expect("resolve Claude account");
        fs::write(
            Path::new(&environment["CLAUDE_CONFIG_DIR"]).join(".credentials.json"),
            br#"{"claudeAiOauth":{"refreshToken":"secret"}}"#,
        )
        .expect("write provider-owned credential fixture");

        let export_error = source
            .export_managed_context_materialization("owner-a", "claude", &profile.profile_id)
            .expect_err("Claude full login files must never export to managed contexts");
        assert!(
            export_error.to_string().contains("setup token"),
            "{export_error}"
        );

        let raw_materialization = source
            .export_materialization("owner-a", "claude", &profile.profile_id)
            .expect("ordinary local materialization");
        let (target_root, target) = fixture();
        let import_error = target
            .materialize_managed_context_replica(
                "owner-a",
                "context-claude",
                &"a".repeat(64),
                &raw_materialization,
            )
            .expect_err("managed context must refuse Claude file materializations");
        assert!(
            import_error.to_string().contains("setup token"),
            "{import_error}"
        );
        assert!(target
            .get("owner-a", "claude", &profile.profile_id)
            .is_err());

        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(target_root);
    }

    #[test]
    fn managed_context_rejects_invalid_claude_payloads_before_provisioning() {
        let (source_root, source) = fixture();
        let profile = source.create_managed("owner-a", "claude", "Work").unwrap();
        let environment = source
            .resolve_environment("owner-a", "claude", &profile.profile_id)
            .unwrap();
        fs::write(
            Path::new(&environment["CLAUDE_CONFIG_DIR"]).join(".credentials.json"),
            br#"{"claudeAiOauth":{"refreshToken":"secret"}}"#,
        )
        .unwrap();
        let valid = source
            .export_materialization("owner-a", "claude", &profile.profile_id)
            .unwrap();

        let mut empty = valid.clone();
        empty.files[0].contents_base64 = base64::engine::general_purpose::STANDARD.encode(b"");
        let mut whitespace_refresh_token = valid.clone();
        whitespace_refresh_token.files[0].contents_base64 =
            base64::engine::general_purpose::STANDARD
                .encode(br#"{"claudeAiOauth":{"refreshToken":" \t\n"}}"#);
        let mut nonrefreshable = valid.clone();
        nonrefreshable.files[0].contents_base64 = base64::engine::general_purpose::STANDARD
            .encode(br#"{"claudeAiOauth":{"accessToken":"expired"}}"#);
        let mut with_extra_file = valid.clone();
        with_extra_file
            .files
            .push(ProviderAccountMaterializationFile {
                relative_path: "settings.json".to_string(),
                contents_base64: base64::engine::general_purpose::STANDARD.encode(b"{}"),
            });

        for (context_id, materialization) in [
            ("context-claude-valid", valid),
            ("context-claude-empty", empty),
            (
                "context-claude-whitespace-refresh-token",
                whitespace_refresh_token,
            ),
            ("context-claude-nonrefreshable", nonrefreshable),
            ("context-claude-extra", with_extra_file),
        ] {
            let (target_root, target) = fixture();
            let registry_path = target_root.join("accounts.json");
            let registry_existed_before = registry_path.exists();
            let error = target
                .materialize_managed_context_replica(
                    "owner-a",
                    context_id,
                    &"a".repeat(64),
                    &materialization,
                )
                .expect_err("Claude file materializations must fail before provisioning");
            assert!(error.to_string().contains("setup token"), "{error}");
            assert!(target
                .get("owner-a", "claude", &profile.profile_id)
                .is_err());
            assert_eq!(registry_path.exists(), registry_existed_before);
            assert!(!target_root
                .join("provider-accounts")
                .join("owner-a")
                .join("claude")
                .join(&profile.profile_id)
                .exists());
            let _ = fs::remove_dir_all(target_root);
        }
        let _ = fs::remove_dir_all(source_root);
    }

    #[test]
    fn ambient_claude_profile_adds_legacy_fallback_after_the_scoped_service() {
        let config_dir = Path::new("/tmp/chariox-claude-profile");
        assert_eq!(
            claude_keychain_service_names(config_dir, false),
            vec!["Claude Code-credentials-bc2236e0"]
        );
        assert_eq!(
            claude_keychain_service_names(config_dir, true),
            vec![
                "Claude Code-credentials-bc2236e0",
                "Claude Code-credentials"
            ]
        );
    }

    #[test]
    fn claude_credentials_require_a_nonempty_refresh_token_for_transfer() {
        assert!(!claude_credentials_are_portable(
            br#"{"claudeAiOauth":{"accessToken":"","refreshToken":""}}"#
        ));
        assert!(!claude_credentials_are_portable(br#"{"token":"secret"}"#));
        assert!(claude_credentials_are_portable(
            br#"{"claudeAiOauth":{"refreshToken":"secret"}}"#
        ));
    }

    #[test]
    fn failed_replica_replacement_preserves_existing_credentials() {
        let (source_root, source) = fixture();
        let profile = source.create_managed("owner-a", "codex", "Work").unwrap();
        let source_environment = source
            .resolve_environment("owner-a", "codex", &profile.profile_id)
            .unwrap();
        fs::write(
            Path::new(&source_environment["CODEX_HOME"]).join("auth.json"),
            br#"{"token":"old"}"#,
        )
        .unwrap();
        let materialization = source
            .export_materialization("owner-a", "codex", &profile.profile_id)
            .unwrap();

        let (target_root, target) = fixture();
        let materialized = target
            .materialize_replica("owner-a", &materialization)
            .unwrap();
        let target_environment = target
            .resolve_environment("owner-a", "codex", &materialized.profile_id)
            .unwrap();
        let target_auth = Path::new(&target_environment["CODEX_HOME"]).join("auth.json");

        let mut invalid_replacement = materialization.clone();
        invalid_replacement
            .files
            .push(ProviderAccountMaterializationFile {
                relative_path: "replacement.json".to_string(),
                contents_base64: base64::engine::general_purpose::STANDARD.encode(b"new"),
            });
        invalid_replacement
            .files
            .push(ProviderAccountMaterializationFile {
                relative_path: "../escape".to_string(),
                contents_base64: base64::engine::general_purpose::STANDARD.encode(b"invalid"),
            });

        assert!(target
            .materialize_replica("owner-a", &invalid_replacement)
            .is_err());
        assert_eq!(
            fs::read_to_string(target_auth).unwrap(),
            r#"{"token":"old"}"#
        );
        assert!(target
            .get("owner-a", "codex", &materialized.profile_id)
            .is_ok());

        let _ = fs::remove_dir_all(source_root);
        let _ = fs::remove_dir_all(target_root);
    }

    #[test]
    fn default_alias_tracks_selected_provider_default() {
        crate::test_support::isolated_env_test!();
        let (root, registry) = fixture();
        let native_default = registry
            .migrate_effective_defaults("owner-a", &root.join("home"))
            .unwrap()
            .into_iter()
            .find(|profile| profile.provider == "claude")
            .unwrap();
        let work = registry
            .create_managed("owner-a", "claude", "Work")
            .unwrap();
        registry
            .set_default("owner-a", "claude", &work.profile_id)
            .unwrap();

        let default = registry.get("owner-a", "claude", "default").unwrap();
        assert_eq!(default.profile_id, work.profile_id);
        let environment = registry
            .resolve_environment("owner-a", "claude", "default")
            .unwrap();
        assert!(environment["CLAUDE_CONFIG_DIR"].contains(&work.profile_id));

        registry
            .set_default("owner-a", "claude", &native_default.profile_id)
            .unwrap();
        let restored = registry.get("owner-a", "claude", "default").unwrap();
        assert_eq!(restored.profile_id, native_default.profile_id);
        assert!(!registry
            .resolve_environment("owner-a", "claude", "default")
            .unwrap()
            .contains_key("CLAUDE_CONFIG_DIR"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_authenticating_the_same_identity_in_two_profiles() {
        let (root, registry) = fixture();
        registry
            .migrate_effective_defaults("owner-a", &root.join("home"))
            .unwrap();
        let secondary = registry
            .create_managed("owner-a", "codex", "Secondary")
            .unwrap();
        registry
            .update_observation(
                "owner-a",
                "codex",
                "default",
                ProviderAccountAuthState::Authenticated,
                Some("dev@example.test".to_string()),
                Some("plus".to_string()),
                None,
                None,
            )
            .unwrap();

        let error = registry
            .update_observation(
                "owner-a",
                "codex",
                &secondary.profile_id,
                ProviderAccountAuthState::Authenticated,
                Some("DEV@example.test".to_string()),
                Some("plus".to_string()),
                None,
                None,
            )
            .unwrap_err();

        assert!(
            matches!(
                error,
                DaemonError::DuplicateProviderAccount {
                    ref provider,
                    ref existing_label,
                } if provider == "codex" && existing_label == "dev"
            ),
            "expected DuplicateProviderAccount naming dev, got: {error}"
        );
        assert!(error.to_string().contains("already signed in as dev"));
        assert_eq!(
            registry
                .get("owner-a", "codex", &secondary.profile_id)
                .unwrap()
                .auth_state,
            ProviderAccountAuthState::Error,
        );
        assert_eq!(
            registry
                .get("owner-a", "codex", "default")
                .unwrap()
                .auth_state,
            ProviderAccountAuthState::Authenticated,
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn the_selected_default_profile_wins_an_existing_identity_collision() {
        let (root, registry) = fixture();
        registry
            .migrate_effective_defaults("owner-a", &root.join("home"))
            .unwrap();
        let secondary = registry
            .create_managed("owner-a", "codex", "Secondary")
            .unwrap();
        registry
            .update_observation(
                "owner-a",
                "codex",
                &secondary.profile_id,
                ProviderAccountAuthState::Authenticated,
                Some("dev@example.test".to_string()),
                None,
                None,
                None,
            )
            .unwrap();

        registry
            .update_observation(
                "owner-a",
                "codex",
                "default",
                ProviderAccountAuthState::Authenticated,
                Some("dev@example.test".to_string()),
                None,
                None,
                None,
            )
            .unwrap();

        assert_eq!(
            registry
                .get("owner-a", "codex", "default")
                .unwrap()
                .auth_state,
            ProviderAccountAuthState::Authenticated,
        );
        assert_eq!(
            registry
                .get("owner-a", "codex", &secondary.profile_id)
                .unwrap()
                .auth_state,
            ProviderAccountAuthState::Error,
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn ambient_default_claude_profile_preserves_native_credential_scope() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let previous = std::env::var_os("CLAUDE_CONFIG_DIR");
        std::env::remove_var("CLAUDE_CONFIG_DIR");

        let (root, registry) = fixture();
        registry
            .migrate_effective_defaults("owner-a", &root.join("home"))
            .unwrap();
        drop(registry);
        std::env::set_var("CLAUDE_CONFIG_DIR", root.join("later-explicit-config"));

        let registry = ProviderAccountProfileRegistry::open(root.join("accounts.json")).unwrap();
        registry
            .migrate_effective_defaults("owner-a", &root.join("home"))
            .unwrap();
        let environment = registry
            .resolve_environment("owner-a", "claude", "default")
            .unwrap();

        match previous {
            Some(value) => std::env::set_var("CLAUDE_CONFIG_DIR", value),
            None => std::env::remove_var("CLAUDE_CONFIG_DIR"),
        }
        assert!(!environment.contains_key("CLAUDE_CONFIG_DIR"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn explicit_native_import_preserves_existing_claude_scope_and_default() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let previous = std::env::var_os("CLAUDE_CONFIG_DIR");
        std::env::remove_var("CLAUDE_CONFIG_DIR");
        let (root, registry) = fixture();
        let home = root.join("home");
        let native_root = home.join(".claude");
        crate::private_directory::create(&native_root).unwrap();
        let native_file = native_root.join("settings.json");
        fs::write(&native_file, b"{\"provider_owned\":true}\n").unwrap();
        let existing = registry
            .link_existing("owner-a", "claude", "Legacy", &native_root)
            .unwrap();
        let canonical_native_root = native_root.canonicalize().unwrap();
        let existing = registry
            .set_default("owner-a", "claude", &existing.profile_id)
            .unwrap();

        let imported = registry.import_native_default("owner-a", "claude", &home);
        match previous {
            Some(value) => std::env::set_var("CLAUDE_CONFIG_DIR", value),
            None => std::env::remove_var("CLAUDE_CONFIG_DIR"),
        }
        let imported = imported.unwrap();
        assert_ne!(imported.profile_id, existing.profile_id);
        assert!(!imported.is_default);
        assert_eq!(
            registry.get("owner-a", "claude", "default").unwrap(),
            existing
        );
        assert!(!registry
            .resolve_environment("owner-a", "claude", &imported.profile_id)
            .unwrap()
            .contains_key("CLAUDE_CONFIG_DIR"));
        assert_eq!(
            registry
                .resolve_environment("owner-a", "claude", &existing.profile_id)
                .unwrap()
                .get("CLAUDE_CONFIG_DIR"),
            Some(&canonical_native_root.display().to_string())
        );
        assert_eq!(
            fs::read(&native_file).unwrap(),
            b"{\"provider_owned\":true}\n"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn native_import_is_idempotent_and_does_not_materialize_provider_state() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let previous = std::env::var_os("CLAUDE_CONFIG_DIR");
        std::env::remove_var("CLAUDE_CONFIG_DIR");
        let (root, registry) = fixture();
        let home = root.join("home");

        let first = registry
            .import_native_default("owner-a", "claude", &home)
            .unwrap();
        let repeated = registry
            .import_native_default("owner-a", "claude", &home)
            .unwrap();
        match previous {
            Some(value) => std::env::set_var("CLAUDE_CONFIG_DIR", value),
            None => std::env::remove_var("CLAUDE_CONFIG_DIR"),
        }

        assert_eq!(repeated, first);
        assert!(first.is_default);
        assert_eq!(registry.list("owner-a", Some("claude")).unwrap().len(), 1);
        assert!(!home.join(".claude").exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn managed_kernel_rejects_native_account_import() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let isolation_name = crate::provider::MANAGED_PROVIDER_ISOLATION_ENV;
        let previous = std::env::var_os(isolation_name);
        std::env::set_var(isolation_name, "1");
        let (root, registry) = fixture();

        let result = registry.import_native_default("owner-a", "claude", &root.join("home"));
        match previous {
            Some(value) => std::env::set_var(isolation_name, value),
            None => std::env::remove_var(isolation_name),
        }

        assert!(result
            .unwrap_err()
            .to_string()
            .contains("managed kernels cannot import host-native accounts"));
        assert!(registry.list("owner-a", Some("claude")).unwrap().is_empty());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn legacy_default_claude_profile_fails_safe_to_explicit_scope() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let previous = std::env::var_os("CLAUDE_CONFIG_DIR");
        std::env::remove_var("CLAUDE_CONFIG_DIR");

        let (root, registry) = fixture();
        let home = root.join("home");
        registry
            .migrate_effective_defaults("owner-a", &home)
            .unwrap();
        drop(registry);
        strip_persisted_claude_scope_for_legacy_fixture(&root.join("accounts.json"));

        let registry = ProviderAccountProfileRegistry::open(root.join("accounts.json")).unwrap();
        registry
            .migrate_effective_defaults("owner-a", &home)
            .unwrap();
        let environment = registry
            .resolve_environment("owner-a", "claude", "default")
            .unwrap();

        match previous {
            Some(value) => std::env::set_var("CLAUDE_CONFIG_DIR", value),
            None => std::env::remove_var("CLAUDE_CONFIG_DIR"),
        }
        assert_eq!(
            environment.get("CLAUDE_CONFIG_DIR"),
            Some(&home.join(".claude").display().to_string())
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn explicit_default_claude_config_dir_is_preserved() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let previous = std::env::var_os("CLAUDE_CONFIG_DIR");
        let (root, registry) = fixture();
        let explicit = root.join("explicit-claude-config");
        std::env::set_var("CLAUDE_CONFIG_DIR", &explicit);

        registry
            .migrate_effective_defaults("owner-a", &root.join("home"))
            .unwrap();
        drop(registry);
        strip_persisted_claude_scope_for_legacy_fixture(&root.join("accounts.json"));
        std::env::remove_var("CLAUDE_CONFIG_DIR");
        let registry = ProviderAccountProfileRegistry::open(root.join("accounts.json")).unwrap();
        registry
            .migrate_effective_defaults("owner-a", &root.join("home"))
            .unwrap();
        let environment = registry
            .resolve_environment("owner-a", "claude", "default")
            .unwrap();

        match previous {
            Some(value) => std::env::set_var("CLAUDE_CONFIG_DIR", value),
            None => std::env::remove_var("CLAUDE_CONFIG_DIR"),
        }
        assert_eq!(
            environment.get("CLAUDE_CONFIG_DIR"),
            Some(&explicit.display().to_string())
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn linked_profiles_are_never_deleted_by_registration_removal() {
        let (root, registry) = fixture();
        let linked = root.join("linked");
        crate::private_directory::create(&linked).unwrap();
        let profile = registry
            .link_existing("owner-a", "claude", "Existing", &linked)
            .unwrap();

        registry
            .remove_registration("owner-a", "claude", &profile.profile_id)
            .unwrap();

        assert!(linked.exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn managed_kernels_reject_host_linked_provider_account_roots() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let previous = std::env::var_os(crate::provider::MANAGED_PROVIDER_ISOLATION_ENV);
        std::env::remove_var(crate::provider::MANAGED_PROVIDER_ISOLATION_ENV);

        let (root, registry) = fixture();
        let control_state = root.join("var/lib/chariox/home");
        crate::private_directory::create(&control_state).unwrap();
        let linked = registry
            .link_existing("owner-a", "claude", "Control state", &control_state)
            .unwrap();

        std::env::set_var(crate::provider::MANAGED_PROVIDER_ISOLATION_ENV, "1");
        let resolve_error = registry
            .resolve_environment("owner-a", "claude", &linked.profile_id)
            .expect_err("legacy linked control state must not enter a managed sandbox");
        assert!(resolve_error
            .to_string()
            .contains("cannot mount a host-linked provider account"));
        let link_error = registry
            .link_existing("owner-a", "claude", "Second link", &control_state)
            .expect_err("managed kernels must reject new host path links");
        assert!(link_error
            .to_string()
            .contains("cannot link arbitrary host provider-account paths"));

        match previous {
            Some(value) => {
                std::env::set_var(crate::provider::MANAGED_PROVIDER_ISOLATION_ENV, value)
            }
            None => std::env::remove_var(crate::provider::MANAGED_PROVIDER_ISOLATION_ENV),
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn destructive_delete_requires_created_origin_and_exact_confirmation() {
        let (root, registry) = fixture();
        let profile = registry
            .create_managed("owner-a", "opencode", "Work")
            .unwrap();
        let managed_root = root
            .join("provider-accounts/owner-a/opencode")
            .join(&profile.profile_id);
        assert!(managed_root.is_dir());
        assert!(registry
            .delete_managed_profile_data(
                "owner-a",
                "opencode",
                &profile.profile_id,
                "wrong-profile"
            )
            .is_err());
        registry
            .delete_managed_profile_data(
                "owner-a",
                "opencode",
                &profile.profile_id,
                &profile.profile_id,
            )
            .unwrap();
        assert!(registry
            .list("owner-a", Some("opencode"))
            .unwrap()
            .is_empty());
        assert!(
            !managed_root.exists(),
            "managed profile root must be deleted"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn managed_claude_removal_retries_only_the_scoped_keychain_item() {
        crate::test_support::isolated_env_test!();
        use std::os::unix::fs::PermissionsExt;
        let root = crate::test_support::TestWorktree::new("remove-scoped-login");
        let home = root.path().join("home");
        fs::create_dir_all(&home).unwrap();
        std::env::set_var("HOME", &home);
        std::env::set_var("CHARIOX_HOME", home.join(".chariox"));
        let stand_in = home.join("fake-security");
        fs::write(
            &stand_in,
            r#"#!/bin/sh
[ "$#" = 3 ] && [ "$1" = delete-generic-password ] && [ "$2" = -s ] || exit 2
echo "$3" >> "$HOME/calls"
[ ! -f "$HOME/locked" ] || exit 1
[ -f "$HOME/$3" ] || exit 44
/bin/rm "$HOME/$3"
"#,
        )
        .unwrap();
        fs::set_permissions(&stand_in, fs::Permissions::from_mode(0o700)).unwrap();
        std::env::set_var("CHARIOX_TEST_KEYCHAIN_REMOVER", &stand_in);
        let config = crate::config::DaemonConfig::for_tests();
        let path = home.join("accounts.json");
        let registry = ProviderAccountProfileRegistry::open(&path).unwrap();
        let linked = home.join("linked");
        crate::private_directory::create(&linked).unwrap();
        let external = registry
            .link_existing("local", "claude", "Linked", &linked)
            .unwrap();
        let external_service = &claude_keychain_service_names(&linked, false)[0];
        let ambient = home.join("Claude Code-credentials");
        fs::write(&ambient, b"fixture").unwrap();
        fs::write(home.join(external_service), b"fixture").unwrap();
        let removal = registry
            .prepare_local_removal(&config, "local", "claude", &external.profile_id)
            .unwrap();
        registry
            .remove_local_account(&config, &removal, || Ok(()))
            .unwrap();
        assert!(!home.join("calls").exists());

        let native = registry
            .create_managed("local", "claude", "Native")
            .unwrap();
        let id = &native.profile_id;
        let folder = registry.managed_profile_root("local", "claude", id);
        let scope = &claude_keychain_service_names(&folder.join("claude"), false)[0];
        assert!(
            !crate::provider::provider_account_credential_registered("local", "claude", id)
                .unwrap()
        );
        fs::write(home.join(scope), b"fixture").unwrap();
        fs::write(home.join("locked"), b"").unwrap();
        let removal = registry
            .prepare_local_removal(&config, "local", "claude", id)
            .unwrap();
        assert!(registry
            .remove_local_account(&config, &removal, || Ok(()))
            .is_err());
        assert!(home.join(scope).exists() && folder.exists());
        assert!(registry
            .read_document()
            .unwrap()
            .removing("local", "claude", id));
        drop(registry);

        fs::remove_file(home.join("locked")).unwrap();
        let reopened = ProviderAccountProfileRegistry::open(&path).unwrap();
        reopened.finish_pending_account_removals(&config).unwrap();
        assert!(!home.join(scope).exists() && !folder.exists());
        assert!(!reopened
            .read_document()
            .unwrap()
            .removing("local", "claude", id));
        assert_eq!(
            fs::read_to_string(home.join("calls")).unwrap(),
            format!("{scope}\n{scope}\n")
        );
        // An already absent item is a completed deletion, including on replay.
        let empty = reopened.create_managed("local", "claude", "Empty").unwrap();
        let removal = reopened
            .prepare_local_removal(&config, "local", "claude", &empty.profile_id)
            .unwrap();
        reopened
            .remove_local_account(&config, &removal, || Ok(()))
            .unwrap();
        assert!(linked.exists() && home.join(external_service).exists() && ambient.exists());
    }

    #[cfg(unix)]
    #[test]
    fn interrupted_account_removal_finishes_only_the_original_login_after_unlock() {
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestWorktree::new("interrupted-local-account");
        let home = root.path().join("home");
        fs::create_dir_all(&home).unwrap();
        std::env::set_var("HOME", &home);
        std::env::set_var("CHARIOX_HOME", home.join(".chariox"));
        let mut config = crate::config::DaemonConfig::for_tests();
        let vault = home.join("fixture-vault");
        config.user_config.credential_vault.backend =
            crate::config::CredentialVaultBackend::CharioxEncrypted;
        config.user_config.credential_vault.path = vault.display().to_string();
        let unlock = || {
            crate::secret::unlock_chariox_encrypted_vault(
                &vault,
                "fixture-pass",
                crate::secret::VaultUnlockLease::KernelShutdown,
            )
            .unwrap();
        };
        unlock();
        let path = home.join("accounts.json");
        let registry = ProviderAccountProfileRegistry::open(&path).unwrap();
        let original = registry
            .create_managed("local", "claude", "Original")
            .unwrap();
        let id = original.profile_id.as_str();
        let credential = crate::provider::store_provider_account_credential(
            &config,
            "local",
            "claude",
            id,
            "sk-ant-oat01-SYNTHETIC-only-for-reopen",
            false,
        )
        .unwrap();
        let folder = home.join("provider-accounts/local/claude").join(id);
        let service = crate::secret::RuntimeSecretService::with_vault_config(
            Vec::new(),
            &config.user_config.credential_vault,
        )
        .unwrap();
        assert!(service
            .vault_slot_holds_value(&credential.credential_id)
            .unwrap());
        // Crash after the durable decision, before any of the three resources is deleted.
        {
            let expected = registry
                .prepare_local_removal(&config, "local", "claude", &original.profile_id)
                .unwrap();
            let mut document = registry.write_document().unwrap();
            registry
                .stage_local_removal(&config, &mut document, 0, &expected)
                .unwrap();
        }
        drop(registry);
        crate::secret::lock_chariox_encrypted_vault(&vault).unwrap();
        let reopened = ProviderAccountProfileRegistry::open(&path).unwrap();
        reopened.finish_pending_account_removals(&config).unwrap();
        assert!(reopened.get("local", "claude", id).is_err());
        let mut wrote = false;
        assert!(reopened
            .with_registered_login("local", "claude", id, || {
                wrote = true;
                Ok(())
            })
            .is_err());
        assert!(
            !wrote,
            "a verification that started before removal cannot revive the credential"
        );
        assert!(
            crate::provider::provider_account_credential_registered("local", "claude", id).unwrap()
        );
        unlock();
        reopened.finish_pending_account_removals(&config).unwrap();
        assert!(!service
            .vault_slot_holds_value(&credential.credential_id)
            .unwrap());
        assert!(
            !crate::provider::provider_account_credential_registered("local", "claude", id)
                .unwrap()
        );
        assert!(!folder.exists());

        // Reopening again cannot remove a new directory at the completed operation's path.
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("new"), b"replacement").unwrap();
        let again = ProviderAccountProfileRegistry::open(&path).unwrap();
        again.finish_pending_account_removals(&config).unwrap();
        assert_eq!(fs::read(folder.join("new")).unwrap(), b"replacement");
        crate::secret::lock_chariox_encrypted_vault(&vault).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn pending_removal_never_deletes_a_replacement_at_the_same_path() {
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestWorktree::new("replaced-local-account");
        let home = root.path().join("home");
        fs::create_dir_all(&home).unwrap();
        std::env::set_var("HOME", &home);
        std::env::set_var("CHARIOX_HOME", home.join(".chariox"));
        let config = crate::config::DaemonConfig::for_tests();
        let path = home.join("accounts.json");
        let registry = ProviderAccountProfileRegistry::open(&path).unwrap();
        let original = registry
            .create_managed("local", "codex", "Original")
            .unwrap();
        let folder = home
            .join("provider-accounts/local/codex")
            .join(&original.profile_id);
        {
            let expected = registry
                .prepare_local_removal(&config, "local", "codex", &original.profile_id)
                .unwrap();
            let mut document = registry.write_document().unwrap();
            registry
                .stage_local_removal(&config, &mut document, 0, &expected)
                .unwrap();
        }
        drop(registry);
        fs::rename(&folder, home.join("prior")).unwrap();
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("new"), b"replacement").unwrap();
        let reopened = ProviderAccountProfileRegistry::open(&path).unwrap();
        assert!(reopened.finish_pending_account_removals(&config).is_err());
        assert_eq!(fs::read(folder.join("new")).unwrap(), b"replacement");
    }

    #[test]
    fn deleting_managed_codex_profile_removes_its_root() {
        let (root, registry) = fixture();
        let profile = registry.create_managed("owner-a", "codex", "Work").unwrap();
        let managed_root = root
            .join("provider-accounts/owner-a/codex")
            .join(&profile.profile_id);
        assert!(managed_root.is_dir());

        registry
            .delete_managed_profile_data(
                "owner-a",
                "codex",
                &profile.profile_id,
                &profile.profile_id,
            )
            .expect("delete the exact managed Codex profile");
        assert!(
            !managed_root.exists(),
            "managed profile root must be deleted"
        );
        assert!(registry
            .get("owner-a", "codex", &profile.profile_id)
            .is_err());
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_insecure_linked_directories() {
        use std::os::unix::fs::PermissionsExt;

        let (root, registry) = fixture();
        let linked = root.join("Provider's account");
        fs::create_dir_all(&linked).unwrap();
        fs::set_permissions(&linked, fs::Permissions::from_mode(0o750)).unwrap();

        let refusal = registry
            .link_existing("owner-a", "opencode", "Linked", &linked)
            .unwrap_err();
        let path = linked.canonicalize().unwrap();
        let quoted = path.to_str().unwrap().replace('\'', "'\\''");
        assert!(refusal
            .to_string()
            .contains(&format!("chmod go-rwx -- '{quoted}'")));
        fs::set_permissions(&linked, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(registry
            .link_existing("owner-a", "opencode", "Linked", &linked)
            .is_ok());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn row1150_antigravity_duplicate_account_id_rejected_and_distinct_accounts_coexist() {
        let (root, registry) = fixture();
        let write_project_id = |profile_id: &str, project_id: &str| {
            let env = registry
                .resolve_environment("owner-a", "antigravity", profile_id)
                .unwrap();
            let gemini_dir = PathBuf::from(
                env.get(crate::provider::ANTIGRAVITY_GEMINI_DIR_ENV)
                    .unwrap(),
            );
            let cache_dir = gemini_dir.join("antigravity-acp").join("cache");
            fs::create_dir_all(&cache_dir).unwrap();
            fs::write(cache_dir.join("default_project_id.txt"), project_id).unwrap();
        };

        // Existing default (Account A) + non-default antigravity-test1 (Account B).
        let default = registry
            .create_managed("owner-a", "antigravity", "antigravity-primary")
            .unwrap();
        let default = registry
            .set_default("owner-a", "antigravity", &default.profile_id)
            .unwrap();
        assert!(default.is_default);
        write_project_id(&default.profile_id, "companion-alpha-11111");
        registry
            .update_observation(
                "owner-a",
                "antigravity",
                &default.profile_id,
                ProviderAccountAuthState::Authenticated,
                None,
                Some("google-one-ai-ultra".to_string()),
                Some("1.5.24".to_string()),
                None,
            )
            .unwrap();

        let test1 = registry
            .create_managed("owner-a", "antigravity", "antigravity-test1")
            .unwrap();
        write_project_id(&test1.profile_id, "companion-beta-22222");
        registry
            .update_observation(
                "owner-a",
                "antigravity",
                &test1.profile_id,
                ProviderAccountAuthState::Authenticated,
                None,
                Some("google-one-ai-pro".to_string()),
                Some("1.5.24".to_string()),
                None,
            )
            .expect("distinct Antigravity Google account must coexist");

        // Adding a third profile (antigravity-test2) with the SAME Google account as antigravity-test1
        // must be rejected naming antigravity-test1.
        let test2 = registry
            .create_managed("owner-a", "antigravity", "antigravity-test2")
            .unwrap();
        write_project_id(&test2.profile_id, "COMPANION-BETA-22222\n");
        let error = registry
            .update_observation(
                "owner-a",
                "antigravity",
                &test2.profile_id,
                ProviderAccountAuthState::Authenticated,
                None,
                Some("google-one-ai-pro".to_string()),
                Some("1.5.24".to_string()),
                None,
            )
            .unwrap_err();
        assert!(
            matches!(
                error,
                DaemonError::DuplicateProviderAccount {
                    ref provider,
                    ref existing_label,
                } if provider == "antigravity" && existing_label == "antigravity-test1"
            ),
            "expected DuplicateProviderAccount naming antigravity-test1, got: {error}"
        );
        assert_eq!(
            error.to_string(),
            "This Google account is already signed in as antigravity-test1. Use a different Google account."
        );
        // Existing profiles remain visible and authenticated.
        let listed = registry.list("owner-a", Some("antigravity")).unwrap();
        assert!(listed.iter().any(|p| p.profile_id == default.profile_id
            && p.auth_state == ProviderAccountAuthState::Authenticated));
        assert!(listed.iter().any(|p| p.profile_id == test1.profile_id
            && !p.is_default
            && p.auth_state == ProviderAccountAuthState::Authenticated));

        // Signing into a signed-out DEFAULT Antigravity profile with the same Google account
        // as an existing authenticated non-default profile must ALSO be rejected so the existing
        // named profile keeps the account.
        registry
            .mark_logged_out("owner-a", "antigravity", &default.profile_id)
            .unwrap();
        write_project_id(&default.profile_id, "companion-beta-22222");
        let default_dup_error = registry
            .update_observation(
                "owner-a",
                "antigravity",
                &default.profile_id,
                ProviderAccountAuthState::Authenticated,
                None,
                Some("google-one-ai-pro".to_string()),
                Some("1.5.24".to_string()),
                None,
            )
            .unwrap_err();
        assert!(
            matches!(
                default_dup_error,
                DaemonError::DuplicateProviderAccount {
                    ref provider,
                    ref existing_label,
                } if provider == "antigravity" && existing_label == "antigravity-test1"
            ),
            "expected default incoming duplicate to be rejected naming antigravity-test1, got: {default_dup_error}"
        );
        let listed_after = registry.list("owner-a", Some("antigravity")).unwrap();
        assert!(listed_after.iter().any(|p| p.profile_id == test1.profile_id
            && p.auth_state == ProviderAccountAuthState::Authenticated));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn row1150_antigravity_personal_accounts_sharing_default_cli_project_dedupe_by_email() {
        let (root, registry) = fixture();
        let write_project_id = |profile_id: &str, project_id: &str| {
            let env = registry
                .resolve_environment("owner-a", "antigravity", profile_id)
                .unwrap();
            let gemini_dir = PathBuf::from(
                env.get(crate::provider::ANTIGRAVITY_GEMINI_DIR_ENV)
                    .unwrap(),
            );
            let cache_dir = gemini_dir.join("antigravity-acp").join("cache");
            fs::create_dir_all(&cache_dir).unwrap();
            fs::write(cache_dir.join("default_project_id.txt"), project_id).unwrap();
        };

        let first = registry
            .create_managed("owner-a", "antigravity", "antigravity-test1")
            .unwrap();
        write_project_id(&first.profile_id, "default-cli-project\n");
        registry
            .update_observation(
                "owner-a",
                "antigravity",
                &first.profile_id,
                ProviderAccountAuthState::Authenticated,
                Some("alice@gmail.com".to_string()),
                Some("Google AI Ultra".to_string()),
                Some("1.5.24".to_string()),
                None,
            )
            .unwrap();

        // Different personal Google account with the same `default-cli-project` placeholder must coexist.
        let other = registry
            .create_managed("owner-a", "antigravity", "antigravity-other")
            .unwrap();
        write_project_id(&other.profile_id, "default-cli-project\n");
        registry
            .update_observation(
                "owner-a",
                "antigravity",
                &other.profile_id,
                ProviderAccountAuthState::Authenticated,
                Some("bob@gmail.com".to_string()),
                Some("Google AI Ultra".to_string()),
                Some("1.5.24".to_string()),
                None,
            )
            .expect("distinct personal Google account sharing default-cli-project must coexist");

        // Duplicate personal Google account (case-insensitive email) must be rejected naming antigravity-test1.
        let dup = registry
            .create_managed("owner-a", "antigravity", "antigravity-test2")
            .unwrap();
        write_project_id(&dup.profile_id, "default-cli-project\n");
        let error = registry
            .update_observation(
                "owner-a",
                "antigravity",
                &dup.profile_id,
                ProviderAccountAuthState::Authenticated,
                Some("Alice@gmail.com".to_string()),
                Some("Google AI Ultra".to_string()),
                Some("1.5.24".to_string()),
                None,
            )
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "This Google account is already signed in as antigravity-test1. Use a different Google account."
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn row2512_same_antigravity_account_under_multiple_names_is_shown_as_one() {
        let (root, registry) = fixture();
        let write_project_id = |profile_id: &str, project_id: &str| {
            let env = registry
                .resolve_environment("owner-a", "antigravity", profile_id)
                .unwrap();
            let gemini_dir = PathBuf::from(
                env.get(crate::provider::ANTIGRAVITY_GEMINI_DIR_ENV)
                    .unwrap(),
            );
            let cache_dir = gemini_dir.join("antigravity-acp").join("cache");
            fs::create_dir_all(&cache_dir).unwrap();
            fs::write(cache_dir.join("default_project_id.txt"), project_id).unwrap();
        };

        let first = registry
            .create_managed("owner-a", "antigravity", "Alice Work")
            .unwrap();
        let second = registry
            .create_managed("owner-a", "antigravity", "Alice Duplicate")
            .unwrap();
        let third = registry
            .create_managed("owner-a", "antigravity", "Alice Third")
            .unwrap();
        let bob = registry
            .create_managed("owner-a", "antigravity", "Bob Separate")
            .unwrap();

        write_project_id(&first.profile_id, "companion-alice-2512\n");
        write_project_id(&second.profile_id, "companion-alice-2512\n");
        write_project_id(&third.profile_id, "default-cli-project\n");
        write_project_id(&bob.profile_id, "default-cli-project\n");

        // Simulate three pre-existing entries belonging to the same Antigravity account
        // (matching transitively via project ID and email) plus one distinct account.
        {
            let mut document = registry.write_document().unwrap();
            for stored in &mut document.profiles {
                if stored.public.profile_id == first.profile_id {
                    stored.public.auth_state = ProviderAccountAuthState::Authenticated;
                    stored.public.identity_summary = Some("alice@invented.test".into());
                    stored.antigravity_account_id = Some("companion-alice-2512".into());
                } else if stored.public.profile_id == second.profile_id {
                    stored.public.auth_state = ProviderAccountAuthState::Authenticated;
                    stored.public.label = "Copied account 41a700be".into();
                    stored.public.profile_id = "copy-41a700be1111222233334444".into();
                    stored.antigravity_account_id = Some("companion-alice-2512".into());
                } else if stored.public.profile_id == third.profile_id {
                    stored.public.auth_state = ProviderAccountAuthState::Authenticated;
                    stored.public.identity_summary = Some("Alice@Invented.Test".into());
                } else if stored.public.profile_id == bob.profile_id {
                    stored.public.auth_state = ProviderAccountAuthState::Authenticated;
                    stored.public.identity_summary = Some("bob@invented.test".into());
                }
            }
            registry.persist_locked(&document).unwrap();
        }

        let listed = registry.list("owner-a", Some("antigravity")).unwrap();
        assert_eq!(
            listed.len(),
            2,
            "three entries for Alice plus one for Bob must collapse to two visible accounts: {listed:?}"
        );
        let alice = listed
            .iter()
            .find(|p| p.identity_summary.as_deref() == Some("alice@invented.test"))
            .expect("Alice visible once");
        assert_eq!(alice.label, "Alice Work");
        assert!(listed.iter().any(|p| p.label == "Bob Separate"));

        // Renaming the collapsed account updates its displayed name.
        let renamed = registry
            .rename("owner-a", "antigravity", &alice.profile_id, "Alice Primary")
            .unwrap();
        assert_eq!(renamed.label, "Alice Primary");
        let after_rename = registry.list("owner-a", Some("antigravity")).unwrap();
        assert_eq!(after_rename.len(), 2);
        assert!(after_rename.iter().any(|p| p.label == "Alice Primary"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn row2512_copied_account_carries_account_and_machine_names_and_upgrades_legacy_label() {
        assert_eq!(
            account_copy::format_copied_account_label(
                Some("Alice"),
                Some("Work Mac"),
                "antigravity",
            ),
            "Alice (Work Mac)"
        );
        assert_eq!(
            account_copy::format_copied_account_label(
                Some("Alice (Work Mac)"),
                Some("Work Mac"),
                "antigravity",
            ),
            "Alice (Work Mac)"
        );
        assert_eq!(
            account_copy::format_copied_account_label(None, Some("Work Mac"), "antigravity"),
            "Antigravity (Work Mac)"
        );

        let (root, registry) = fixture();
        let entry = registry
            .create_managed("owner-a", "antigravity", "placeholder")
            .unwrap();
        let copy_id = "copy-41a700be0011223344556677";
        {
            let mut document = registry.write_document().unwrap();
            let stored = document
                .profiles
                .iter_mut()
                .find(|p| p.public.profile_id == entry.profile_id)
                .unwrap();
            stored.public.profile_id = copy_id.into();
            stored.public.label = "Copied account 41a700be".into();
            stored.label_source = Some(ProviderAccountLabelSource::Explicit);
            stored.transferred_from = Some(TransferredAccountOrigin {
                source_kernel_id: "kernel-source".into(),
                source_profile_id: "src-1".into(),
                source_account_label: None,
                source_machine_label: None,
            });
            registry.persist_locked(&document).unwrap();
        }
        assert!(account_copy::is_generated_copy_label(
            "Copied account 41a700be",
            copy_id,
        ));

        // Applying origin metadata replaces the legacy hex placeholder with account + machine name.
        assert!(registry
            .apply_copied_account_labels(
                "owner-a",
                "antigravity",
                copy_id,
                Some("Alice"),
                Some("Falkenstein 28"),
            )
            .unwrap());
        let updated = registry.get("owner-a", "antigravity", copy_id).unwrap();
        assert_eq!(updated.label, "Alice (Falkenstein 28)");

        // Even without source_account_label, observing an identity upgrades a legacy label using source_machine_label.
        let legacy2 = registry
            .create_managed("owner-a", "antigravity", "placeholder-2")
            .unwrap();
        let copy_id2 = "copy-99bbccdd0011223344556677";
        {
            let mut document = registry.write_document().unwrap();
            let stored = document
                .profiles
                .iter_mut()
                .find(|p| p.public.profile_id == legacy2.profile_id)
                .unwrap();
            stored.public.profile_id = copy_id2.into();
            stored.public.label = "Copied account 99bbccdd".into();
            stored.label_source = Some(ProviderAccountLabelSource::Explicit);
            stored.transferred_from = Some(TransferredAccountOrigin {
                source_kernel_id: "kernel-source".into(),
                source_profile_id: "src-2".into(),
                source_account_label: None,
                source_machine_label: Some("Studio Mac".into()),
            });
            registry.persist_locked(&document).unwrap();
        }
        let observed = registry
            .update_observation(
                "owner-a",
                "antigravity",
                copy_id2,
                ProviderAccountAuthState::Authenticated,
                Some("carol@invented.test".into()),
                None,
                None,
                None,
            )
            .unwrap();
        assert_eq!(observed.label, "carol (Studio Mac)");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn row2512_unsigned_in_entry_is_removable_and_promotes_signed_in_default() {
        let (root, registry) = fixture();
        let unsigned = registry
            .create_managed("owner-a", "antigravity", "Empty Default")
            .unwrap();
        let signed = registry
            .create_managed("owner-a", "antigravity", "Signed Alice")
            .unwrap();
        registry
            .update_observation(
                "owner-a",
                "antigravity",
                &signed.profile_id,
                ProviderAccountAuthState::Authenticated,
                Some("alice@invented.test".into()),
                None,
                None,
                None,
            )
            .unwrap();
        // Force legacy unknown state with signed_in_once: None on default unsigned entry.
        {
            let mut document = registry.write_document().unwrap();
            let stored = document
                .profiles
                .iter_mut()
                .find(|p| p.public.profile_id == unsigned.profile_id)
                .unwrap();
            stored.public.is_default = true;
            stored.public.auth_state = ProviderAccountAuthState::Unknown;
            stored.signed_in_once = None;
            registry.persist_locked(&document).unwrap();
        }
        assert!(
            registry
                .is_failed_sign_in_trial("owner-a", "antigravity", &unsigned.profile_id)
                .unwrap(),
            "unsigned-in entry must be removable as a failed sign-in trial"
        );
        assert!(
            !registry
                .is_failed_sign_in_trial("owner-a", "antigravity", &signed.profile_id)
                .unwrap(),
            "authenticated entry must not be treated as unsigned-in"
        );
        registry
            .remove_registration("owner-a", "antigravity", &unsigned.profile_id)
            .unwrap();
        let remaining = registry.list("owner-a", Some("antigravity")).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].profile_id, signed.profile_id);
        assert!(remaining[0].is_default);
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn row2952_removal_cleans_stale_credential_copy_notices() {
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestWorktree::new("row2952-copy-notices-clean");
        let home = root.path().join("home");
        fs::create_dir_all(&home).unwrap();
        std::env::set_var("HOME", &home);
        std::env::set_var("CHARIOX_HOME", home.join(".chariox"));
        let config = crate::config::DaemonConfig::for_tests();
        let path = home.join("accounts.json");
        let registry = ProviderAccountProfileRegistry::open(&path).unwrap();
        let profile = registry.create_managed("local", "codex", "Copied").unwrap();
        let mat = ProviderAccountMaterialization {
            profile: ProviderAccountReplicaMetadata {
                provider_account_id: None,
                owner_user_id: "local".into(),
                provider: "codex".into(),
                profile_id: profile.profile_id.clone(),
                label: "Copied".into(),
                origin: profile.origin,
                is_default: false,
            },
            files: vec![ProviderAccountMaterializationFile {
                relative_path: "auth.json".to_string(),
                contents_base64: base64::engine::general_purpose::STANDARD
                    .encode(br#"{"tokens":{"refresh_token":"r1"}}"#),
            }],
            generated_at_ms: 1,
        };
        registry
            .record_credential_copy("local", &mat, "other-machine")
            .unwrap();
        assert!(!registry
            .read_document()
            .unwrap()
            .credential_copy_notices
            .is_empty());
        let removal = registry
            .prepare_local_removal(&config, "local", "codex", &profile.profile_id)
            .unwrap();
        let (_, pending) = registry
            .begin_undoable_local_removal(&config, &removal, 1_000, || Ok((Vec::new(), Vec::new())))
            .unwrap();
        assert_eq!(pending.undo_remaining_ms, pending.undo_display_ms);
        let (completed, err) = registry
            .finish_due_account_removals_at(&config, pending.finalize_at_ms)
            .unwrap();
        assert!(err.is_none());
        assert_eq!(completed.len(), 1);
        assert!(
            registry
                .read_document()
                .unwrap()
                .credential_copy_notices
                .is_empty(),
            "Row 2952: finalizing removal must prune stale credential_copy_notices"
        );
    }

    #[cfg(unix)]
    #[test]
    fn row2952_two_removals_and_one_undo_keeps_a_default() {
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestWorktree::new("row2952-two-removals-undo-default");
        let home = root.path().join("home");
        fs::create_dir_all(&home).unwrap();
        std::env::set_var("HOME", &home);
        std::env::set_var("CHARIOX_HOME", home.join(".chariox"));
        let config = crate::config::DaemonConfig::for_tests();
        let path = home.join("accounts.json");
        let registry = ProviderAccountProfileRegistry::open(&path).unwrap();
        let first = registry.create_managed("local", "codex", "First").unwrap();
        let first = registry
            .set_default("local", "codex", &first.profile_id)
            .unwrap();
        let second = registry.create_managed("local", "codex", "Second").unwrap();
        assert!(first.is_default && !second.is_default);

        // Remove non-default Second, then remove default First, then Undo Second.
        let rem_second = registry
            .prepare_local_removal(&config, "local", "codex", &second.profile_id)
            .unwrap();
        let (_, pending_second) = registry
            .begin_undoable_local_removal(&config, &rem_second, 1_000, || {
                Ok((Vec::new(), Vec::new()))
            })
            .unwrap();
        let rem_first = registry
            .prepare_local_removal(&config, "local", "codex", &first.profile_id)
            .unwrap();
        let (_, _pending_first) = registry
            .begin_undoable_local_removal(&config, &rem_first, 1_500, || {
                Ok((Vec::new(), Vec::new()))
            })
            .unwrap();
        let undone = registry
            .undo_local_removal("local", &pending_second.removal_id, 2_000)
            .unwrap();
        assert!(
            undone.profile.is_default,
            "Row 2952: undoing a non-default account when no other default remains must make it default"
        );
        let listed = registry.list("local", Some("codex")).unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].is_default);
    }

    #[cfg(unix)]
    #[test]
    fn row2952_bootstrap_preserves_pending_fallback_agents_until_runtime_finalizer() {
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestWorktree::new("row2952-bootstrap-fallback");
        let home = root.path().join("home");
        fs::create_dir_all(&home).unwrap();
        std::env::set_var("HOME", &home);
        std::env::set_var("CHARIOX_HOME", home.join(".chariox"));
        let config = crate::config::DaemonConfig::for_tests();
        let path = home.join("accounts.json");
        let registry = ProviderAccountProfileRegistry::open(&path).unwrap();
        let trial = registry.create_managed("local", "codex", "Trial").unwrap();
        let removal = registry
            .prepare_local_removal(&config, "local", "codex", &trial.profile_id)
            .unwrap();
        let (_, pending) = registry
            .begin_undoable_local_removal(&config, &removal, 1, || {
                Ok((
                    vec![PendingRemovalAgentFallback {
                        session_id: "sess-1".into(),
                        agent_id: "worker-a".into(),
                        agent_label: "Worker".into(),
                    }],
                    vec![trial.profile_id.clone()],
                ))
            })
            .unwrap();
        drop(registry);

        let reopened = ProviderAccountProfileRegistry::open(&path).unwrap();
        // Bootstrap finish_pending_account_removals must not discard fallback_agents.
        reopened.finish_pending_account_removals(&config).unwrap();
        assert!(
            reopened
                .read_document()
                .unwrap()
                .removing("local", "codex", &trial.profile_id),
            "pending removal with fallback_agents must wait for runtime finalizer"
        );
        // Runtime finalizer receives the CompletedLocalAccountRemoval with fallback_agents intact.
        let (completed, err) = reopened
            .finish_due_account_removals_at(&config, pending.finalize_at_ms.saturating_add(1))
            .unwrap();
        assert!(err.is_none());
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].fallback_agents.len(), 1);
        assert_eq!(completed[0].fallback_agents[0].agent_id, "worker-a");
    }

    #[cfg(unix)]
    #[test]
    fn row2952_bootstrap_defers_expired_undo_removal_even_without_fallback_agents() {
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestWorktree::new("row2952-defer-undo-no-fallbacks");
        let home = root.path().join("home");
        fs::create_dir_all(&home).unwrap();
        std::env::set_var("HOME", &home);
        std::env::set_var("CHARIOX_HOME", home.join(".chariox"));
        let config = crate::config::DaemonConfig::for_tests();
        let path = home.join("accounts.json");
        let registry = ProviderAccountProfileRegistry::open(&path).unwrap();
        let profile = registry.create_managed("local", "codex", "Solo").unwrap();
        let removal = registry
            .prepare_local_removal(&config, "local", "codex", &profile.profile_id)
            .unwrap();
        let (_, pending) = registry
            .begin_undoable_local_removal(&config, &removal, 1, || Ok((Vec::new(), Vec::new())))
            .unwrap();
        drop(registry);

        let reopened = ProviderAccountProfileRegistry::open(&path).unwrap();
        reopened.finish_pending_account_removals(&config).unwrap();
        assert!(
            reopened
                .read_document()
                .unwrap()
                .removing("local", "codex", &profile.profile_id),
            "expired Undo removal without fallback_agents must still wait for runtime bootstrap finalizer"
        );
        let (completed, err) = reopened
            .finish_due_account_removals_at(&config, pending.finalize_at_ms.saturating_add(1))
            .unwrap();
        assert!(err.is_none());
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].profile_id, profile.profile_id);
        assert!(completed[0].profile.is_some());
    }

    #[cfg(unix)]
    #[test]
    fn row2952_failed_local_cleanup_preserves_completed_fallback_and_continues_other_due_removals()
    {
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestWorktree::new("row2952-failed-cleanup-preserves");
        let home = root.path().join("home");
        fs::create_dir_all(&home).unwrap();
        std::env::set_var("HOME", &home);
        std::env::set_var("CHARIOX_HOME", home.join(".chariox"));
        let config = crate::config::DaemonConfig::for_tests();
        let path = home.join("accounts.json");
        let registry = ProviderAccountProfileRegistry::open(&path).unwrap();
        let first = registry.create_managed("local", "codex", "Broken").unwrap();
        let second = registry.create_managed("local", "codex", "Clean").unwrap();
        let first_folder = home
            .join("provider-accounts/local/codex")
            .join(&first.profile_id);
        let removal_first = registry
            .prepare_local_removal(&config, "local", "codex", &first.profile_id)
            .unwrap();
        let (_, pending_first) = registry
            .begin_undoable_local_removal(&config, &removal_first, 1, || {
                Ok((
                    vec![PendingRemovalAgentFallback {
                        session_id: "sess-1".into(),
                        agent_id: "worker-b".into(),
                        agent_label: "Worker".into(),
                    }],
                    vec![first.profile_id.clone()],
                ))
            })
            .unwrap();
        let removal_second = registry
            .prepare_local_removal(&config, "local", "codex", &second.profile_id)
            .unwrap();
        let (_, pending_second) = registry
            .begin_undoable_local_removal(&config, &removal_second, 1, || {
                Ok((Vec::new(), Vec::new()))
            })
            .unwrap();

        // Replace first's managed folder while keeping the original inode allocated so the
        // new directory is guaranteed a different inode mark and finish_local_removal fails.
        let kept_old_folder = home.join("kept-old-folder");
        fs::rename(&first_folder, &kept_old_folder).unwrap();
        fs::create_dir_all(&first_folder).unwrap();
        fs::write(first_folder.join("replacement"), b"keep").unwrap();

        let due_ms = pending_first
            .finalize_at_ms
            .max(pending_second.finalize_at_ms)
            .saturating_add(1);
        let (completed, err) = registry
            .finish_due_account_removals_at(&config, due_ms)
            .unwrap();
        assert!(err.is_some(), "changed folder mark must report failure");
        let first_done = completed
            .iter()
            .find(|entry| entry.profile_id == first.profile_id)
            .expect(
                "failed cleanup must still emit CompletedLocalAccountRemoval when clearing undo",
            );
        assert_eq!(first_done.fallback_agents.len(), 1);
        assert_eq!(first_done.fallback_agents[0].agent_id, "worker-b");
        let second_done = completed
            .iter()
            .find(|entry| entry.profile_id == second.profile_id)
            .expect("failure on first due removal must not abort unrelated second due removal");
        // Runtime cleanup metadata stays persisted until RuntimeState acknowledges it.
        assert!(registry
            .read_document()
            .unwrap()
            .removing("local", "codex", &second.profile_id));
        registry
            .acknowledge_runtime_cleanup(
                &second_done.owner,
                &second_done.provider,
                &second_done.profile_id,
                second_done.removal_id.as_deref(),
            )
            .unwrap();
        assert!(!registry
            .read_document()
            .unwrap()
            .removing("local", "codex", &second.profile_id));
    }

    #[cfg(unix)]
    #[test]
    fn row2952_automatic_labels_skip_pending_undo_reservations() {
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestWorktree::new("row2952-auto-label-reserve");
        let home = root.path().join("home");
        fs::create_dir_all(&home).unwrap();
        std::env::set_var("HOME", &home);
        std::env::set_var("CHARIOX_HOME", home.join(".chariox"));
        let config = crate::config::DaemonConfig::for_tests();
        let path = home.join("accounts.json");
        let registry = ProviderAccountProfileRegistry::open(&path).unwrap();
        let first = registry.create_managed("local", "codex", "").unwrap();
        assert_eq!(first.label, "codex-1");
        let removal = registry
            .prepare_local_removal(&config, "local", "codex", &first.profile_id)
            .unwrap();
        let (_, pending) = registry
            .begin_undoable_local_removal(&config, &removal, 1_000, || Ok((Vec::new(), Vec::new())))
            .unwrap();

        // Empty-label create_managed must skip reserved "codex-1" and pick "codex-2".
        let second = registry
            .create_managed("local", "codex", "")
            .expect("empty-label create_managed must not collide with pending removal label");
        assert_eq!(second.label, "codex-2");

        // Undo restores "codex-1" without duplicate labels.
        let undone = registry
            .undo_local_removal("local", &pending.removal_id, 1_500)
            .unwrap();
        assert_eq!(undone.profile.label, "codex-1");
    }

    #[cfg(unix)]
    #[test]
    fn row2952_pending_removal_notified_enabled_before_deadline_never_misses_wake() {
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestWorktree::new("row2952-notified-enable");
        let home = root.path().join("home");
        fs::create_dir_all(&home).unwrap();
        std::env::set_var("HOME", &home);
        std::env::set_var("CHARIOX_HOME", home.join(".chariox"));
        let config = crate::config::DaemonConfig::for_tests();
        let path = home.join("accounts.json");
        let registry = ProviderAccountProfileRegistry::open(&path).unwrap();
        let profile = registry.create_managed("local", "codex", "Wake").unwrap();
        let removal = registry
            .prepare_local_removal(&config, "local", "codex", &profile.profile_id)
            .unwrap();

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async {
            let notified = registry.pending_removal_change_notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            assert_eq!(registry.next_pending_removal_deadline_ms(), None);

            // Stage a removal BEFORE awaiting notified — must not drop the wake.
            registry
                .begin_undoable_local_removal(&config, &removal, 1_000, || {
                    Ok((Vec::new(), Vec::new()))
                })
                .unwrap();

            tokio::time::timeout(std::time::Duration::from_millis(200), notified)
                .await
                .expect(
                    "enabled Notified must wake immediately when removal was staged before await",
                );
        });
    }
}

#[cfg(all(test, unix))]
#[test]
fn mp11_fifo_input_fails_without_waiting_for_a_writer() {
    crate::test_support::assert_fifo_rejected(|path| {
        read_bounded_regular_file_no_follow(&path, 1024, "fixture").is_err()
    });
}
