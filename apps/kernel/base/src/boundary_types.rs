// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Handover and value types shared across the `chariox-kernel-base` / `chariox-kernel` boundary.

#[cfg(unix)]
use std::os::fd::{FromRawFd as _, OwnedFd};
#[cfg(unix)]
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use chariox_relay::protocol::{DaemonRegistration, RelayProviderAccountSummary};
use serde::{Deserialize, Serialize};

use crate::account_profile::ProviderAccountProfileRegistry;
use crate::app::leased_agent_table::LeasedAgentCount;
use crate::durable_state::DurableKernelStateStore;
use crate::error::DaemonError;
use crate::local::{LimitScope, VaultSecretStatus};
use crate::runtime::browser_controller_wire::CancellationSignal as BrowserCancellation;
use crate::runtime::projection::DaemonConfigProjectionStore;
use crate::runtime::stall_watchdog::Registration;
use crate::session::{RuntimeInteraction, SessionStateStore};

// ---------------------------------------------------------------------------
// LimitGrant & RequestedRaise (from runtime/state/sudo/limit_grant.rs)
// ---------------------------------------------------------------------------

/// The raise the owner named. A field the prompt does not name is not granted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitGrant {
    pub scope: LimitScope,
    /// "Machines at once" may be raised to this many, and no more (the account's limit only:
    /// acquiring without asking has no count).
    pub machines_at_once: Option<u32>,
    /// "Spend per day" may be raised to this amount (millionths of `currency`), and no more.
    pub spend_per_day: Option<(u64, String)>,
}

/// A raise an agent asks for: only the fields that go above the current value.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RequestedRaise {
    pub machines_at_once: Option<u32>,
    pub spend_per_day_micros: Option<u64>,
}

const MAX_MACHINES: u32 = 100;

impl LimitGrant {
    /// The grant a `/sudo` prompt names, or `None` when the prompt is anything else.
    pub fn parse(prompt: &str) -> Option<Self> {
        fn word(input: &str) -> (&str, &str) {
            let input = input.trim_start();
            input
                .find(char::is_whitespace)
                .map_or((input, ""), |at| (&input[..at], input[at..].trim_start()))
        }
        let prompt = prompt.trim().trim_end_matches('.');
        let (raise, rest) = word(prompt);
        if !raise.eq_ignore_ascii_case("raise") {
            return None;
        }
        let (scope_or_limits, rest) = word(rest);
        let (scope, rest) = if scope_or_limits.eq_ignore_ascii_case("limits") {
            (LimitScope::Account, rest)
        } else {
            let scope = if scope_or_limits.eq_ignore_ascii_case("account") {
                LimitScope::Account
            } else if scope_or_limits.eq_ignore_ascii_case("no-ask") {
                LimitScope::NoAsk
            } else {
                return None;
            };
            let (limits, rest) = word(rest);
            if !limits.eq_ignore_ascii_case("limits") {
                return None;
            }
            (scope, rest)
        };
        let (to, rest) = word(rest);
        if !to.eq_ignore_ascii_case("to") {
            return None;
        }
        let numeric = rest;
        let mut grant = LimitGrant {
            scope,
            machines_at_once: None,
            spend_per_day: None,
        };
        if !numeric.trim().is_empty() {
            let lowered = numeric.to_lowercase();
            let words: Vec<&str> = lowered.split_whitespace().collect();
            for clause in words.split(|word| *word == "and") {
                match clause {
                    [count, "machine" | "machines"] => {
                        if grant.machines_at_once.is_some() || scope == LimitScope::NoAsk {
                            return None;
                        }
                        let count: u32 = count
                            .parse()
                            .ok()
                            .filter(|n| (1..=MAX_MACHINES).contains(n))?;
                        grant.machines_at_once = Some(count);
                    }
                    [amount, currency, "a" | "per", "day"] => {
                        if grant.spend_per_day.is_some() {
                            return None;
                        }
                        let micros = spend_micros(amount)?;
                        if currency.len() != 3 || !currency.bytes().all(|b| b.is_ascii_alphabetic())
                        {
                            return None;
                        }
                        grant.spend_per_day = Some((micros, currency.to_uppercase()));
                    }
                    _ => return None,
                }
            }
        }
        (grant.machines_at_once.is_some() || grant.spend_per_day.is_some()).then_some(grant)
    }

    /// Whether the grant covers every field of `raise`, in the account's currency.
    /// A field the raise leaves alone needs no cover; an empty raise is covered by any grant.
    pub fn covers(&self, raise: &RequestedRaise, account_currency: &str) -> bool {
        let machines = raise
            .machines_at_once
            .is_none_or(|wanted| self.machines_at_once.is_some_and(|named| wanted <= named));
        let spend = raise.spend_per_day_micros.is_none_or(|wanted| {
            self.spend_per_day
                .as_ref()
                .is_some_and(|(named, currency)| {
                    wanted <= *named && currency.eq_ignore_ascii_case(account_currency)
                })
        });
        machines && spend
    }

    pub fn covers_change(&self, scope: LimitScope, raise: &RequestedRaise, currency: &str) -> bool {
        self.scope == scope && self.covers(raise, currency)
    }

    /// The typed owner step for this exact request; nothing representable is rounded or widened.
    pub fn prompt_for(scope: LimitScope, raise: &RequestedRaise, currency: &str) -> Option<String> {
        let mut clauses = Vec::new();
        if let Some(count) = raise.machines_at_once {
            clauses.push(format!("{count} machines"));
        }
        if let Some(micros) = raise.spend_per_day_micros {
            if micros % 10_000 != 0 {
                return None;
            }
            clauses.push(format!(
                "{}.{:02} {currency} a day",
                micros / 1_000_000,
                (micros % 1_000_000) / 10_000
            ));
        }
        let scope_name = match scope {
            LimitScope::Account => "account",
            LimitScope::NoAsk => "no-ask",
        };
        let prompt = format!("raise {scope_name} limits to {}", clauses.join(" and "));
        Self::parse(&prompt)
            .filter(|grant| grant.covers_change(scope, raise, currency))
            .map(|_| prompt)
    }
}

/// "10", "10.5", "0.07" -> millionths; nothing else (no sign, no third decimal, no separators).
fn spend_micros(text: &str) -> Option<u64> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    if whole.is_empty()
        || whole.len() > 9
        || fraction.len() > 2
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || !fraction.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let cents: u64 = format!("{fraction:0<2}").parse().ok()?;
    Some(whole.parse::<u64>().ok()? * 1_000_000 + cents * 10_000)
}

// ---------------------------------------------------------------------------
// LiveRoomInteraction (from card_registry/live_room_interaction.rs)
// ---------------------------------------------------------------------------

/// Owns the live publication permit for one Room card.
pub struct LiveRoomInteraction {
    presentation: RuntimeInteraction,
}

impl LiveRoomInteraction {
    pub fn admitted(presentation: RuntimeInteraction) -> Self {
        Self { presentation }
    }

    pub fn presentation(&self) -> &RuntimeInteraction {
        &self.presentation
    }

    pub fn into_presentation(self) -> RuntimeInteraction {
        self.presentation
    }
}

// ---------------------------------------------------------------------------
// SettingsOrigin, SettingChange, HeldSettingsSwap
// ---------------------------------------------------------------------------

/// Who asked for a settings change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SettingsOrigin {
    #[default]
    Person,
    Agent(String),
    /// An outside agent acting for the person through an owner grant.
    ExternalAgent,
    /// Automatic start-up backfill for stored agents missing an explicit model or variant.
    StartupDefault,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingChange {
    pub field: &'static str,
    pub old: String,
    pub new: String,
    /// Raw `(old_id, new_id)` pair for fields whose displayed labels (`old`/`new`) are not unique
    /// (for example, provider account profiles). Stored as one optional pair so a half-identified
    /// change cannot exist; change detection and merging compare these IDs while user-facing
    /// notices display `old`/`new` labels only.
    pub ids: Option<(String, String)>,
}

impl SettingChange {
    pub fn new(field: &'static str, old: impl Into<String>, new: impl Into<String>) -> Self {
        Self {
            field,
            old: old.into(),
            new: new.into(),
            ids: None,
        }
    }

    pub fn with_ids(
        field: &'static str,
        old: impl Into<String>,
        new: impl Into<String>,
        old_id: impl Into<String>,
        new_id: impl Into<String>,
    ) -> Self {
        Self {
            field,
            old: old.into(),
            new: new.into(),
            ids: Some((old_id.into(), new_id.into())),
        }
    }

    /// Whether this change actually moves from one identity/value to a different one.
    pub fn is_effective(&self) -> bool {
        match &self.ids {
            Some((old_id, new_id)) => old_id != new_id,
            None => self.old != self.new,
        }
    }

    /// Whether the displayed names before and after are the same.
    pub fn has_same_label(&self) -> bool {
        self.old == self.new
    }
}

/// A mid-turn settings swap whose continuation a planned hot reload refused: when admission
/// reopens it retries the same continuation and posts its notice only once it goes out.
#[cfg(unix)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldSettingsSwap {
    pub prompt_id: String,
    pub fallback_run_id: String,
    pub keeps_native_session: bool,
    pub changes: Vec<SettingChange>,
    pub by: SettingsOrigin,
}

// ---------------------------------------------------------------------------
// JobHandover (from runtime/state/jobs/handover.rs)
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[derive(Debug, Serialize, Deserialize)]
pub struct JobHandover {
    pub job: String,
    pub wake: String,
    pub exec: Option<crate::room_exec::JobExecHandover>,
    pub state_fd: i32,
    pub log_fd: i32,
}

#[cfg(unix)]
impl JobHandover {
    pub fn new(
        job: String,
        wake: String,
        exec: Option<crate::room_exec::JobExecHandover>,
        state_fd: i32,
        log_fd: i32,
    ) -> Self {
        Self {
            job,
            wake,
            exec,
            state_fd,
            log_fd,
        }
    }

    pub fn id(&self) -> &str {
        &self.job
    }

    pub fn wake_id(&self) -> &str {
        &self.wake
    }

    pub fn pid(&self) -> Option<u32> {
        self.exec
            .as_ref()
            .and_then(crate::room_exec::JobExecHandover::pid)
    }

    pub fn fds(&self) -> impl Iterator<Item = i32> + '_ {
        [self.state_fd, self.log_fd].into_iter().chain(
            self.exec
                .iter()
                .flat_map(crate::room_exec::JobExecHandover::fds),
        )
    }

    pub fn discard(self) {
        // The previous program named both sets of descriptors for this job alone.
        drop(unsafe { OwnedFd::from_raw_fd(self.state_fd) });
        drop(unsafe { OwnedFd::from_raw_fd(self.log_fd) });
        if let Some(exec) = self.exec {
            exec.discard();
        }
    }
}

// ---------------------------------------------------------------------------
// WaitingToolCallKind & WaitingToolCallHandover
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WaitingToolCallKind {
    Popup {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replaced: Option<String>,
    },
    BlockingSecret {
        credential: Box<crate::config::UserCredentialConfig>,
        overwrite: bool,
    },
    ActionCard {
        owner_user_id: String,
        request: Box<crate::local::LocalDaemonRequest>,
    },
}

/// Serialized into `hot_reload::Handover` for each waiting blocking card whose open MCP TCP
/// connection is inherited by the successor kernel program.
#[cfg(unix)]
#[derive(Debug, Serialize, Deserialize)]
pub struct WaitingToolCallHandover {
    pub interaction_id: String,
    pub session_id: String,
    pub card_type: String,
    pub interaction: crate::session::RuntimeInteraction,
    pub kind: WaitingToolCallKind,
    pub json_rpc_id: serde_json::Value,
    pub tool_name: String,
    pub socket_fd: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_unix_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_operation_owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder_agent_id: Option<String>,
    #[serde(default)]
    pub holder_tenure: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_approval: Option<crate::provider::NativeApprovalGoal>,
}

#[cfg(unix)]
impl WaitingToolCallHandover {
    pub fn socket_fd(&self) -> i32 {
        self.socket_fd
    }
}

// ---------------------------------------------------------------------------
// ProcessConfinement, OutputSnapshot, WatchedOrigin, WatchedHandover, WatchedProcessTransfer
// ---------------------------------------------------------------------------

/// Whether a kernel-owned watched process runs inside the default kernel-state
/// confinement sandbox or explicitly unconfined with owner authority.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessConfinement {
    #[default]
    Confined,
    Unconfined,
}

impl ProcessConfinement {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Confined => "confined",
            Self::Unconfined => "unconfined",
        }
    }

    pub fn parse(value: Option<&serde_json::Value>) -> Result<Self, DaemonError> {
        match value {
            None | Some(serde_json::Value::Null) => Ok(Self::Confined),
            Some(serde_json::Value::String(text)) => match text.as_str() {
                "confined" => Ok(Self::Confined),
                "unconfined" => Ok(Self::Unconfined),
                _ => Err(crate::durable_state::agent_lifecycle::error(
                    "confinement must be \"confined\" or \"unconfined\"",
                )),
            },
            Some(_) => Err(crate::durable_state::agent_lifecycle::error(
                "confinement must be \"confined\" or \"unconfined\"",
            )),
        }
    }

    pub fn from_wake_detail(detail: &serde_json::Value) -> Self {
        match detail["confinement"].as_str() {
            Some("unconfined") => Self::Unconfined,
            _ => Self::Confined,
        }
    }
}

/// An output's tail and the line of its one match. The match is carried, not
/// just flagged: its signal may have gone unheard while supervision stopped.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OutputSnapshot {
    pub tail: Vec<String>,
    pub matched: Option<String>,
}

impl OutputSnapshot {
    /// The line that matched before the snapshot, if one did.
    pub fn matched_line(&self) -> Option<String> {
        self.matched.clone()
    }
}

/// What the next program needs to know about a watched process besides the
/// wake itself.
#[cfg(unix)]
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WatchedOrigin {
    /// The agent's unit: the memory ceiling the process counts under.
    pub unit: String,
    pub session_id: String,
    /// The agent that lists the process in Health.
    pub agent: Option<String>,
    /// The room whose secrets scrub the output.
    pub protect_room: String,
    /// Whether the watched process runs confined (Bubblewrap/Seatbelt) or unconfined.
    #[serde(default)]
    pub confinement: ProcessConfinement,
    /// Set across hot reload for processes that received Vault credentials: the
    /// raw masks never cross exec/disk, so post-reload output is withheld while
    /// exit supervision continues.
    #[serde(default)]
    pub vault_output_withheld: bool,
    /// Optional Unix epoch ms deadline after which supervision terminates the session.
    #[serde(default)]
    pub deadline_ms: Option<u64>,
    /// Private disposable directory removed after the session physically settles.
    #[serde(default)]
    pub disposable_home_root: Option<PathBuf>,
}

/// One watched process handed to the next kernel program.
#[cfg(unix)]
#[derive(Debug, Serialize, Deserialize)]
pub struct WatchedHandover {
    pub wake: String,
    pub pid: u32,
    pub birth: u64,
    /// The read ends of its output pipes, which the next program inherits.
    pub fds: Vec<i32>,
    pub origin: WatchedOrigin,
    /// The memory domain the next program takes over.
    pub cgroup: Option<PathBuf>,
    pub output: OutputSnapshot,
}

#[cfg(unix)]
impl WatchedHandover {
    pub fn fds(&self) -> &[i32] {
        &self.fds
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn wake_id_for_test(&self) -> &str {
        &self.wake
    }
}

/// Owns what the old supervisor must keep alive until exec.
#[cfg(unix)]
pub struct WatchedProcessTransfer {
    pub handover: WatchedHandover,
    pub pipes: Vec<OwnedFd>,
    pub resources: Option<crate::runtime::process_resources::ProcessDomain>,
}

// ---------------------------------------------------------------------------
// KernelBrowserCapability, LoadedHandover, AgentRunFence
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum KernelBrowserCapability {
    Browser,
    Computer,
}

/// The user-domain tools each agent listed, carried across a hot reload.
#[cfg(unix)]
#[derive(Debug, Default, Serialize)]
pub struct LoadedHandover(pub Vec<(String, String, KernelBrowserCapability)>);

/// L12.1 handed over `{focus, grants, loaded}`; focus and grants ended with the
/// no-grant kernel browser, so a handover from that release keeps only `loaded`.
#[cfg(unix)]
impl<'de> Deserialize<'de> for LoadedHandover {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Shape {
            Loaded(Vec<(String, String, KernelBrowserCapability)>),
            Previous {
                loaded: Vec<(String, String, KernelBrowserCapability)>,
            },
        }
        Ok(match Shape::deserialize(deserializer)? {
            Shape::Loaded(loaded) | Shape::Previous { loaded } => Self(loaded),
        })
    }
}

/// The run fence an asynchronous App call retains: it is cancelled when the agent's run ends.
/// The gate serializes that cancellation with the App submission a commit makes, so ending a run
/// never overtakes a call that already passed its last check.
#[derive(Clone)]
pub struct AgentRunFence {
    pub cancellation: Arc<BrowserCancellation>,
    pub gate: Arc<Mutex<()>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentRunCancelled;

impl AgentRunFence {
    /// Safe in a durable queue budget even while a commit holds the gate.
    pub fn cancelled(&self) -> bool {
        self.cancellation.requested()
    }

    /// Runs `call` (the submission) with the run's gate held: the run cannot end between the
    /// final check and the submission.
    pub fn commit<T>(&self, call: impl FnOnce() -> T) -> Result<T, AgentRunCancelled> {
        let _gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        if self.cancelled() {
            return Err(AgentRunCancelled);
        }
        Ok(call())
    }
}

// ---------------------------------------------------------------------------
// Hold (from runtime/kernel_wedge_watchdog.rs)
// ---------------------------------------------------------------------------

/// The hold a recovery was decided on: the app lock's one continuous hold, or one registered
/// operation at the progress it had made. Anything else holding the kernel later is not it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    AppLock(u64),
    Operation(Registration),
}

impl Hold {
    /// Runs `act` only while this hold stands, and keeps it from ending (or the operation from
    /// advancing) until `act` returns, so a check is never stale by the time it acts. `act` must
    /// be quick and take no other lock.
    pub fn while_stands<R>(self, act: impl FnOnce() -> R) -> Option<R> {
        match self {
            Self::AppLock(id) => crate::runtime::app_lock::while_held(id, act),
            Self::Operation(registration) => {
                crate::runtime::stall_watchdog::while_stalled(registration, act)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// CapabilityExecutorHealthSnapshot
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CapabilityExecutorHealthSnapshot {
    pub max_concurrent_jobs: usize,
    pub available_permits: usize,
    pub submitted_jobs: u64,
    pub running_jobs: u64,
    pub completed_jobs: u64,
    pub failed_jobs: u64,
    pub rejected_jobs: u64,
    pub join_errors: u64,
}

// ---------------------------------------------------------------------------
// PromptProviderRun (from app/provider_prompt_launch.rs)
// ---------------------------------------------------------------------------

/// The provider run a turn goes to.
pub enum PromptProviderRun {
    /// A run that takes the turn now.
    Ready(String),
    /// A new process whose provider handshake has yet to run.
    Started(crate::app::StartedProviderLaunch),
    /// A new workflow-capable process whose provider handshake has yet to run.
    StartedWorkflow(crate::app::StartedProviderLaunch),
}

impl PromptProviderRun {
    /// The new process's provider handshake, which needs no app; a ready run has none.
    pub fn handshake(
        &self,
        spawn_gate: crate::provider::ProviderSpawnGate,
        start_cancel: crate::provider::ProviderStartCancellation,
    ) -> impl FnOnce() -> Result<Option<crate::provider::ProviderRuntimeBinding>, DaemonError>
           + Send
           + 'static {
        let started = match self {
            Self::Ready(_) => None,
            Self::Started(started) | Self::StartedWorkflow(started) => {
                Some((started.run.clone(), started.provider_credential_env.clone()))
            }
        };
        move || {
            let Some((run, credentials)) = started else {
                return Ok(None);
            };
            spawn_gate.refuse_if_closed()?;
            crate::provider::ProviderProcessService::initialize_runtime_binding_with_credentials_and_cancel(
                &run,
                &credentials,
                &spawn_gate,
                Some(&start_cancel),
            )
        }
    }

    /// The run the turn goes to; a started one takes turns once its handshake is applied.
    pub fn provider_run_id(&self) -> &str {
        match self {
            Self::Ready(provider_run_id) => provider_run_id,
            Self::Started(started) | Self::StartedWorkflow(started) => started.run.id(),
        }
    }

    /// Session and agent of a provider run whose handshake is still starting for a message.
    pub fn starting_target(&self) -> Option<(&str, &str)> {
        match self {
            Self::Ready(_) => None,
            Self::Started(started) | Self::StartedWorkflow(started) => {
                Some((started.run.session_id(), started.run.agent_instance_id()?))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// control_capabilities & RelayRegistrationSource (from skills_catalog_runtime & relay_runtime)
// ---------------------------------------------------------------------------

/// MP-08 / MP-10 / MP-11: only the kernel that owns the home catalog and finished its
/// startup reset serves Skills.
pub fn catalog_available(durable: &DurableKernelStateStore) -> bool {
    durable.owns_skill_catalog() && durable.skills_v2_reset_complete().unwrap_or(false)
}

/// MP-08 / MP-10 / MP-11: all status/registration paths project one kernel-owned gate.
pub fn control_capabilities(durable: &DurableKernelStateStore) -> Vec<String> {
    capabilities_for_readiness(catalog_available(durable))
}

pub fn capabilities_for_readiness(ready: bool) -> Vec<String> {
    crate::local::RUNTIME_CONTROL_CAPABILITIES
        .iter()
        .copied()
        .chain(
            ready
                .then_some([
                    crate::local::SKILLS_V2_RUNTIME_CAPABILITY,
                    crate::local::SKILLS_REPOSITORY_UPDATE_CAPABILITY,
                ])
                .into_iter()
                .flatten(),
        )
        .map(str::to_owned)
        .collect()
}

/// What a relay registration is built from. The runtime keeps a copy, so the relay connector
/// builds its registration without the app lock: built under it, a registration that waited for
/// one of these stores kept every app operation waiting with it (row 963).
#[derive(Clone)]
pub struct RelayRegistrationSource {
    pub config_projection: DaemonConfigProjectionStore,
    pub sessions: SessionStateStore,
    pub provider_account_profiles: ProviderAccountProfileRegistry,
    pub durable_state: DurableKernelStateStore,
    pub leased_agents: LeasedAgentCount,
    pub available_providers: Vec<String>,
    pub kernel_started_at_ms: u64,
}

impl RelayRegistrationSource {
    pub fn registration(&self) -> DaemonRegistration {
        // A renewal installs its token in the projection before the durable write lands.
        let config = self.config_projection.snapshot();
        let provider_accounts = self
            .provider_account_profiles
            .list(crate::session::DEFAULT_LOCAL_USER_ID, None)
            .unwrap_or_default()
            .into_iter()
            .map(|account| {
                let copyable = account.auth_state
                    == crate::account_profile::ProviderAccountAuthState::Authenticated
                    && (crate::account_profile::native_login_relative_paths(&account.provider)
                        .is_some()
                        || (account.provider == "claude"
                            && self
                                .provider_account_profiles
                                .credential_source_profile_id(
                                    crate::session::DEFAULT_LOCAL_USER_ID,
                                    &account.provider,
                                    &account.profile_id,
                                )
                                .and_then(|source| {
                                    crate::provider::provider_account_credential_uses_vault(
                                        crate::session::DEFAULT_LOCAL_USER_ID,
                                        &account.provider,
                                        &source,
                                    )
                                })
                                .unwrap_or(false)));
                RelayProviderAccountSummary {
                    provider: account.provider,
                    state: serde_json::to_value(account.auth_state)
                        .ok()
                        .and_then(|value| value.as_str().map(str::to_string))
                        .unwrap_or_else(|| "unknown".to_string()),
                    copyable,
                    auth_type: None,
                    account_id: Some(account.profile_id),
                    email: account.identity_summary,
                    organization_id: None,
                    organization_name: None,
                    subscription_type: account.plan,
                    alias: Some(account.label),
                }
            })
            .collect();
        DaemonRegistration {
            machine_alias: config.machine_name(),
            os_machine_name: config.os_machine_name(),
            machine_name_chosen: config.machine_name_chosen(),
            auth_token: config.relay_token.unwrap_or_default(),
            daemon_id: config.daemon_id,
            machine_id: config.host_machine_id,
            os_name: Some(config.os_name),
            kernel_started_at_ms: self.kernel_started_at_ms,
            daemon_alias: None,
            kernel_alias: None,
            public_key: config.relay_public_key,
            capabilities: [
                "kernel_websocket".to_string(),
                "relay_request_proxy".to_string(),
                "relay_peer_transport".to_string(),
                "execution_lease_management".to_string(),
                chariox_relay::auth::VISITOR_CAPABILITY.to_string(),
            ]
            .into_iter()
            .chain(control_capabilities(&self.durable_state))
            .collect(),
            available_providers: self.available_providers.clone(),
            provider_accounts,
            accepting_remote_leases: config.accept_remote_leases,
            leased_agent_count: self.leased_agents.get(),
            local_session_count: self.sessions.list_sessions().len() as u32,
            local_protocol: Some(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION),
        }
    }
}

// ---------------------------------------------------------------------------
// SecretRequest (from runtime/state/vault_secret_request.rs)
// ---------------------------------------------------------------------------

/// What the requesting agent may read back about its request. Never the value.
#[derive(Debug, Clone)]
pub struct SecretRequest {
    pub grant_id: String,
    pub credential_id: String,
    pub status: VaultSecretStatus,
    pub expires_at_ms: u64,
}
