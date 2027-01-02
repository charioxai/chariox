use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::{watch, Mutex};

use crate::agent::{AgentInstance, CreateAgentRequest};
use crate::app::{
    AttachedProviderTranscriptCursorKey, AttachedProviderTranscriptCursorStore, DaemonApp,
    ExternalProviderSessionAttachmentRef,
};
use crate::error::DaemonError;
use crate::history::{
    ExternalImportHistoryEntry, SessionHistoryEntry, EXTERNAL_PROVIDER_HISTORY_UPDATED_STATUS,
};
use crate::local::{
    ExternalProviderSessionRecord, ImportExternalProviderAgentRequest,
    ImportExternalProviderSessionRequest, ListExternalProviderSessionsRequest, LocalDaemonRequest,
    LocalDaemonResponse,
};
use crate::provider::{
    external_provider_import_model, external_provider_session_providers,
    normalized_observed_prompt_text, observed_prompt_segments_without_system_context,
    ExternalProviderImportMetadata, ExternalProviderObservationPolicy,
    ExternalProviderObservedCursor, LaunchProviderRequest, ObservedExternalProviderTurn,
    ObservedExternalProviderTurnRole, ProviderResumeState, ProviderRunState, RuntimeProviderRun,
};
use crate::runtime::state::KernelRuntimeState;
use crate::session::{CreateSessionRequest, PromptQueueItem, RuntimeSession, SessionAgentDefaults};

pub mod alias;
pub mod history;
pub mod import;
pub mod poller;
pub mod targets;

use self::alias::*;
use self::history::*;
use self::import::*;
use self::poller::*;
pub use self::poller::{
    execute_external_provider_session_request,
    refresh_attached_external_provider_histories_for_session,
};
pub use self::targets::ExternalObserverStores;
use self::targets::*;

pub const EXTERNAL_PROVIDER_SESSION_DISCOVERY_INTERVAL: Duration = Duration::from_secs(30);
pub const EXTERNAL_PROVIDER_ATTACHED_HISTORY_REFRESH_INTERVAL: Duration = Duration::from_secs(2);
pub const EXTERNAL_PROVIDER_DISCOVERY_SLOW_SIGNATURE: Duration = Duration::from_millis(250);
pub const EXTERNAL_PROVIDER_DISCOVERY_SLOW_REFRESH: Duration = Duration::from_millis(500);
pub const EXTERNAL_PROVIDER_DISCOVERY_FULL_SCAN_AFTER_CACHED_CHECKS: u32 = 10;
pub const EXTERNAL_PROVIDER_IMPORT_ALIAS_MAX_LEN: usize = 64;

pub fn registered_external_provider_profile_roots(
    runtime_state: &KernelRuntimeState,
) -> Vec<crate::app::ExternalProviderSessionProfileRoot> {
    let registry = runtime_state.provider_account_profile_registry();
    registry
        .list_all()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|profile| {
            let environment = registry
                .resolve_environment(
                    &profile.owner_user_id,
                    &profile.provider,
                    &profile.profile_id,
                )
                .ok()?;
            let roots = profile_roots(&profile.provider, &environment);
            (!roots.is_empty()).then_some(crate::app::ExternalProviderSessionProfileRoot {
                owner_user_id: profile.owner_user_id,
                provider: profile.provider,
                account_profile: profile.profile_id,
                roots,
            })
        })
        .collect()
}

/// The roots of one target's profile. Polls and attaches call this for each
/// target, so it resolves that profile alone.
pub fn registered_external_provider_profile_roots_for(
    runtime_state: &KernelRuntimeState,
    owner_user_id: &str,
    provider: &str,
    account_profile: &str,
) -> Vec<PathBuf> {
    let account_owner_user_id =
        runtime_state.provider_account_authority_owner_user_id(owner_user_id);
    // A worker keeps its leased profile under the lease owner's own id, not the local alias.
    let registry = runtime_state.provider_account_profile_registry();
    let environment = [account_owner_user_id.as_str(), owner_user_id]
        .into_iter()
        .find_map(|owner| {
            registry
                .resolve_environment(owner, provider, account_profile)
                .ok()
        });
    environment
        .map(|environment| profile_roots(provider, &environment))
        .unwrap_or_default()
}

/// What `provider` itself recorded of one of its sessions, read where `account_profile` keeps it,
/// or in the provider's usual place for an agent without a registered account.
pub async fn read_provider_session_turns(
    runtime_state: &KernelRuntimeState,
    owner_user_id: &str,
    provider: &str,
    account_profile: Option<&str>,
    provider_session_id: &str,
) -> Result<Vec<crate::provider::ObservedExternalProviderTurn>, DaemonError> {
    let runtime_state = runtime_state.clone();
    let owner_user_id = owner_user_id.to_string();
    let provider = provider.to_string();
    let account_profile = account_profile.map(str::to_string);
    let provider_session_id = provider_session_id.to_string();
    crate::shutdown::spawn_blocking("provider session record", move || {
        let roots = account_profile
            .as_deref()
            .map(|profile| {
                registered_external_provider_profile_roots_for(
                    &runtime_state,
                    &owner_user_id,
                    &provider,
                    profile,
                )
            })
            .unwrap_or_default();
        if roots.is_empty() {
            crate::app::read_external_provider_observed_turns(&provider, &provider_session_id)
        } else {
            crate::app::read_external_provider_observed_turns_for_profile(
                &provider,
                &provider_session_id,
                &roots,
            )
        }
    })
    .await
    .map_err(|error| DaemonError::LocalTransport {
        operation: "read provider session record",
        message: error.to_string(),
    })
}

/// Where a provider keeps its sessions under a profile's environment.
pub fn profile_roots(
    provider: &str,
    environment: &std::collections::BTreeMap<String, String>,
) -> Vec<PathBuf> {
    match provider {
        "codex" => environment
            .get("CODEX_HOME")
            .map(PathBuf::from)
            .into_iter()
            .collect(),
        "claude" => environment
            .get("CLAUDE_CONFIG_DIR")
            .map(PathBuf::from)
            .into_iter()
            .collect(),
        "opencode" => {
            let mut roots = Vec::new();
            if let Some(path) = environment.get("XDG_DATA_HOME") {
                roots.push(PathBuf::from(path).join("opencode"));
            }
            if let Some(path) = environment.get("OPENCODE_CONFIG_DIR") {
                roots.push(PathBuf::from(path));
            }
            roots.sort();
            roots.dedup();
            roots
        }
        "antigravity" => environment
            .get(crate::provider::ANTIGRAVITY_GEMINI_DIR_ENV)
            .or_else(|| environment.get("GEMINI_HOME"))
            .map(PathBuf::from)
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

#[derive(Debug, Default)]
pub struct ExternalProviderSessionDiscoveryCache {
    pub signature: Option<crate::app::ExternalProviderSessionDiscoverySignature>,
    pub candidate_paths: Option<Vec<(String, PathBuf)>>,
    pub cached_signature_checks: u32,
}

#[derive(Debug)]
pub struct ExternalProviderSessionDiscoverySignatureRead {
    pub signature: crate::app::ExternalProviderSessionDiscoverySignature,
    pub candidate_paths: Vec<(String, PathBuf)>,
    pub full_scan: bool,
}

/// Runs one tick of the poller's work, giving it up when the kernel shuts down: a tick scans provider files and waits for the
/// app lock, and shutdown (a hot reload too) must not wait for it to end. Nothing the tick leaves half done is kept.
pub async fn unless_shutdown<T>(
    shutdown_rx: &mut watch::Receiver<bool>,
    tick: impl std::future::Future<Output = T>,
) -> Option<T> {
    tokio::select! {
        output = tick => Some(output),
        _ = shutdown_rx.wait_for(|stopped| *stopped) => None,
    }
}

pub async fn run_external_provider_session_discovery_poller(
    app: Arc<Mutex<DaemonApp>>,
    runtime_state: KernelRuntimeState,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut cache = ExternalProviderSessionDiscoveryCache::default();
    if unless_shutdown(
        &mut shutdown_rx,
        refresh_external_provider_session_index(
            &app,
            Some(&runtime_state),
            Some(&mut cache),
            false,
        ),
    )
    .await
    .is_none()
    {
        return;
    }
    let mut discovery_interval =
        tokio::time::interval(EXTERNAL_PROVIDER_SESSION_DISCOVERY_INTERVAL);
    discovery_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    discovery_interval.tick().await;
    let mut history_interval =
        tokio::time::interval(EXTERNAL_PROVIDER_ATTACHED_HISTORY_REFRESH_INTERVAL);
    history_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    history_interval.tick().await;
    let mut has_responsive_targets = true;
    loop {
        let history_wake = runtime_state.external_history_wake_notified();
        tokio::pin!(history_wake);
        let history_tick = if has_responsive_targets {
            tokio::select! {
                _ = shutdown_rx.wait_for(|stopped| *stopped) => return,
                _ = discovery_interval.tick() => false,
                _ = history_interval.tick() => true,
                _ = &mut history_wake => true,
            }
        } else {
            // Park the 2 s attached-history timer while no responsive targets exist;
            // explicit external imports/attaches wake immediately and the 30 s discovery tick backstops.
            tokio::select! {
                _ = shutdown_rx.wait_for(|stopped| *stopped) => return,
                _ = discovery_interval.tick() => false,
                _ = &mut history_wake => {
                    history_interval.reset();
                    true
                }
            }
        };
        let finished = if history_tick {
            match unless_shutdown(
                &mut shutdown_rx,
                refresh_attached_external_provider_histories_matching(
                    &app,
                    Some(&runtime_state),
                    None,
                    None,
                    true,
                    true,
                ),
            )
            .await
            {
                Some(had_targets) => {
                    has_responsive_targets = had_targets;
                    true
                }
                None => false,
            }
        } else {
            let discovered = unless_shutdown(
                &mut shutdown_rx,
                refresh_external_provider_session_index(
                    &app,
                    Some(&runtime_state),
                    Some(&mut cache),
                    false,
                ),
            )
            .await
            .is_some();
            if discovered && !has_responsive_targets {
                if let Some(had_targets) = unless_shutdown(
                    &mut shutdown_rx,
                    refresh_attached_external_provider_histories_matching(
                        &app,
                        Some(&runtime_state),
                        None,
                        None,
                        true,
                        true,
                    ),
                )
                .await
                {
                    has_responsive_targets = had_targets;
                } else {
                    return;
                }
            }
            discovered
        };
        if !finished {
            return;
        }
    }
}

#[derive(Debug, Clone)]
pub struct AttachedExternalObserverTarget {
    pub owner_user_id: String,
    pub session_id: String,
    pub agent_id: String,
    pub provider_run_id: Option<String>,
    pub external_session_id: String,
    pub provider: String,
    pub account_profile: String,
    pub provider_session_id: String,
    pub observed_cursor: ExternalProviderObservedCursor,
    pub cursor_source: AttachedExternalObserverCursorSource,
    pub needs_responsive_refresh: bool,
    pub observation_generation: u64,
}

#[derive(Debug, Clone)]
pub enum AttachedExternalObserverCursorSource {
    Imported(ExternalProviderImportMetadata),
    CharioxOwned(AttachedProviderTranscriptCursorKey),
}

#[derive(Debug, Clone)]
pub struct AttachedExternalObserverRead {
    pub target: AttachedExternalObserverTarget,
    pub turns: Vec<ObservedExternalProviderTurn>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AttachedExternalObserverAppendOutcome {
    pub changed_count: usize,
    pub active_relevant_changed_count: usize,
    pub session_id: String,
    pub agent_id: String,
    pub provider_run_id: Option<String>,
}
