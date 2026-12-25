//! Self-contained runtime stores, signals, and dispatch traits shared across the
//! `chariox-kernel-base` / `chariox-kernel` boundary.

use std::any::Any;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use tokio::sync::{watch, Notify};

use crate::durable_state::{DurableKernelStateStore, QUIESCENCE_STATE_SNAPSHOT_KIND};
use crate::error::DaemonError;
use crate::local::{
    deployment_credential_enrollment_service_subject, ArmDeploymentCredentialEnrollmentRequest,
    KernelSudoTurn, RequestCredentialEnrollmentInteractionRequest,
};

// ---------------------------------------------------------------------------
// RuntimeChangeSignal (from runtime/state/mod.rs)
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct RuntimeChangeSignal {
    sequence: AtomicU64,
    notify: Notify,
}

impl RuntimeChangeSignal {
    pub fn sequence(&self) -> u64 {
        self.sequence.load(Ordering::Acquire)
    }

    pub fn record_change(&self) {
        self.sequence.fetch_add(1, Ordering::AcqRel);
        self.notify.notify_waiters();
    }

    pub async fn wait_for_change_after(&self, sequence: u64) {
        if self.sequence() != sequence {
            return;
        }
        let notified = self.notify.notified();
        if self.sequence() != sequence {
            return;
        }
        notified.await;
    }
}

// ---------------------------------------------------------------------------
// ProviderOutputDeadlineStore (from runtime/state/provider_output_deadline_store.rs)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct ProviderOutputDeadlineStore {
    inner: Arc<Mutex<ProviderOutputDeadlineState>>,
}

#[derive(Debug, Default)]
struct ProviderOutputDeadlineState {
    next_generation: u64,
    current: BTreeMap<String, (u64, u64)>,
    deadlines: BinaryHeap<Reverse<(u64, u64, String)>>,
}

impl ProviderOutputDeadlineStore {
    pub fn schedule(&self, provider_run_id: &str, due_at_ms: u64) {
        let mut state = self
            .inner
            .lock()
            .expect("provider output deadline store poisoned");
        state.next_generation = state.next_generation.saturating_add(1);
        let generation = state.next_generation;
        state
            .current
            .insert(provider_run_id.to_string(), (due_at_ms, generation));
        state.deadlines.push(Reverse((
            due_at_ms,
            generation,
            provider_run_id.to_string(),
        )));
    }

    /// Keeps an earlier check the run already has; otherwise sets this one.
    pub fn schedule_no_later_than(&self, provider_run_id: &str, due_at_ms: u64) {
        let earlier_pending = self
            .inner
            .lock()
            .expect("provider output deadline store poisoned")
            .current
            .get(provider_run_id)
            .is_some_and(|(pending_at_ms, _)| *pending_at_ms <= due_at_ms);
        if !earlier_pending {
            self.schedule(provider_run_id, due_at_ms);
        }
    }

    pub fn schedule_if_absent(&self, provider_run_id: &str, due_at_ms: u64) {
        let mut state = self
            .inner
            .lock()
            .expect("provider output deadline store poisoned");
        if state.current.contains_key(provider_run_id) {
            return;
        }
        state.next_generation = state.next_generation.saturating_add(1);
        let generation = state.next_generation;
        state
            .current
            .insert(provider_run_id.to_string(), (due_at_ms, generation));
        state.deadlines.push(Reverse((
            due_at_ms,
            generation,
            provider_run_id.to_string(),
        )));
    }

    pub fn clear(&self, provider_run_id: &str) {
        self.inner
            .lock()
            .expect("provider output deadline store poisoned")
            .current
            .remove(provider_run_id);
    }

    pub fn take_due_provider_run_ids(&self, now_ms: u64) -> BTreeSet<String> {
        let mut state = self
            .inner
            .lock()
            .expect("provider output deadline store poisoned");
        let mut due = BTreeSet::new();
        loop {
            let Some(Reverse((due_at_ms, generation, provider_run_id))) =
                state.deadlines.peek().cloned()
            else {
                break;
            };
            if due_at_ms > now_ms {
                break;
            }
            state.deadlines.pop();
            if state.current.get(&provider_run_id) == Some(&(due_at_ms, generation)) {
                state.current.remove(&provider_run_id);
                due.insert(provider_run_id);
            }
        }
        due
    }

    pub fn next_due_at_ms(&self) -> Option<u64> {
        let mut state = self
            .inner
            .lock()
            .expect("provider output deadline store poisoned");
        loop {
            let Reverse((due_at_ms, generation, provider_run_id)) = state.deadlines.peek()?.clone();
            if state.current.get(&provider_run_id) == Some(&(due_at_ms, generation)) {
                return Some(due_at_ms);
            }
            state.deadlines.pop();
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn contains(&self, provider_run_id: &str) -> bool {
        self.inner
            .lock()
            .expect("provider output deadline store poisoned")
            .current
            .contains_key(provider_run_id)
    }
}

// ---------------------------------------------------------------------------
// RuntimeToolCallActivity & RuntimeToolCallGuard
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct ActiveRuntimeToolCall {
    token: u64,
    tool_name: String,
    started_at_ms: u64,
}

#[derive(Clone, Default)]
pub struct RuntimeToolCallActivity {
    calls: Arc<Mutex<BTreeMap<String, Vec<ActiveRuntimeToolCall>>>>,
    next_token: Arc<AtomicU64>,
}

pub struct RuntimeToolCallGuard {
    activity: RuntimeToolCallActivity,
    token: u64,
    provider_run_ids: Vec<String>,
    output_deadlines: ProviderOutputDeadlineStore,
}

impl RuntimeToolCallActivity {
    #[cfg(any(test, feature = "test-support"))]
    pub fn begin(
        &self,
        provider_run_ids: impl IntoIterator<Item = String>,
        output_deadlines: ProviderOutputDeadlineStore,
    ) -> RuntimeToolCallGuard {
        self.begin_named("chariox", provider_run_ids, output_deadlines)
    }

    pub fn begin_named(
        &self,
        tool_name: &str,
        provider_run_ids: impl IntoIterator<Item = String>,
        output_deadlines: ProviderOutputDeadlineStore,
    ) -> RuntimeToolCallGuard {
        let provider_run_ids = provider_run_ids.into_iter().collect::<Vec<_>>();
        let token = self.next_token.fetch_add(1, Ordering::Relaxed);
        let started_at_ms = crate::session::unix_epoch_ms();
        let name = if tool_name.trim().is_empty() {
            "chariox".to_owned()
        } else {
            tool_name.trim().to_owned()
        };
        let mut calls = self.calls.lock().expect("runtime tool activity poisoned");
        for provider_run_id in &provider_run_ids {
            calls
                .entry(provider_run_id.clone())
                .or_default()
                .push(ActiveRuntimeToolCall {
                    token,
                    tool_name: name.clone(),
                    started_at_ms,
                });
        }
        RuntimeToolCallGuard {
            activity: self.clone(),
            token,
            provider_run_ids,
            output_deadlines,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn hold_for_test(&self, provider_run_id: &str) -> RuntimeToolCallGuard {
        self.begin(
            [provider_run_id.to_string()],
            ProviderOutputDeadlineStore::default(),
        )
    }

    pub fn active_count(&self, provider_run_id: &str) -> usize {
        self.calls
            .lock()
            .expect("runtime tool activity poisoned")
            .get(provider_run_id)
            .map_or(0, Vec::len)
    }

    /// Oldest in-flight Chariox runtime MCP tool call on `provider_run_id`.
    pub fn running_tool(&self, provider_run_id: &str) -> Option<(String, u64)> {
        self.calls
            .lock()
            .expect("runtime tool activity poisoned")
            .get(provider_run_id)?
            .iter()
            .min_by_key(|call| (call.started_at_ms, call.token))
            .map(|call| (call.tool_name.clone(), call.started_at_ms))
    }
}

impl Drop for RuntimeToolCallGuard {
    fn drop(&mut self) {
        let mut calls = self
            .activity
            .calls
            .lock()
            .expect("runtime tool activity poisoned");
        for provider_run_id in &self.provider_run_ids {
            let Some(entries) = calls.get_mut(provider_run_id) else {
                continue;
            };
            entries.retain(|call| call.token != self.token);
            if entries.is_empty() {
                calls.remove(provider_run_id);
                self.output_deadlines
                    .schedule(provider_run_id, crate::session::unix_epoch_ms());
            }
        }
    }
}

// ---------------------------------------------------------------------------
// SudoStore & SudoWindowProjection (from runtime/state/sudo/mod.rs)
// ---------------------------------------------------------------------------

pub type SudoStore = Arc<std::sync::Mutex<BTreeMap<String, KernelSudoTurn>>>;

/// MP-08/MP-10/MP-11: read-only projection access for App snapshots. Only
/// kernel runtime modules can obtain the store that mutates window authority.
#[derive(Clone, Default)]
pub struct SudoWindowProjection(SudoStore);

impl SudoWindowProjection {
    pub fn store(&self) -> SudoStore {
        self.0.clone()
    }

    pub fn windows_for_session(&self, session_id: &str) -> Vec<KernelSudoTurn> {
        self.0
            .lock()
            .expect("access state poisoned")
            .values()
            .filter(|turn| turn.session_id == session_id && turn.deadline.is_some())
            .cloned()
            .collect()
    }
}

// ---------------------------------------------------------------------------
// KernelResourceChanges (from transport/kernel_resource_feed.rs)
// ---------------------------------------------------------------------------

/// Bumped after every request that may change a watched resource.
#[derive(Clone)]
pub struct KernelResourceChanges(Arc<watch::Sender<u64>>);

impl Default for KernelResourceChanges {
    fn default() -> Self {
        Self(Arc::new(watch::channel(0).0))
    }
}

impl KernelResourceChanges {
    pub fn notify(&self) {
        self.0
            .send_modify(|sequence| *sequence = sequence.wrapping_add(1));
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.0.subscribe()
    }
}

// ---------------------------------------------------------------------------
// CredentialEnrollmentControl (from runtime/credential_enrollment_control.rs)
// ---------------------------------------------------------------------------

const ARM_TTL_MS: u64 = 5 * 60 * 1_000;
const MAX_ARM_ENTRIES: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialEnrollmentBinding {
    pub enrollment_id: String,
    pub profile_id: String,
    pub target_version: u64,
    pub session_id: String,
    pub agent_id: String,
}

impl CredentialEnrollmentBinding {
    pub fn from_arm(request: &ArmDeploymentCredentialEnrollmentRequest) -> Self {
        Self {
            enrollment_id: request.enrollment_id.clone(),
            profile_id: request.profile_id.clone(),
            target_version: request.target_version,
            session_id: request.session_id.clone(),
            agent_id: request.agent_id.clone(),
        }
    }

    pub fn from_interaction(request: &RequestCredentialEnrollmentInteractionRequest) -> Self {
        Self {
            enrollment_id: request.enrollment_id.clone(),
            profile_id: request.profile_id.clone(),
            target_version: request.target_version,
            session_id: request.session_id.clone(),
            agent_id: request.agent_id.clone(),
        }
    }
}

#[derive(Debug, Clone)]
struct CredentialEnrollmentArm {
    binding: CredentialEnrollmentBinding,
    owner_user_id: String,
    realm_id: String,
    expected_service_subject: String,
    expires_at_ms: u64,
}

#[derive(Debug, Clone)]
enum CredentialEnrollmentEntry {
    Armed(CredentialEnrollmentArm),
    Consumed { expires_at_ms: u64 },
}

impl CredentialEnrollmentEntry {
    fn expires_at_ms(&self) -> u64 {
        match self {
            Self::Armed(arm) => arm.expires_at_ms,
            Self::Consumed { expires_at_ms } => *expires_at_ms,
        }
    }
}

fn prune_expired_entries(entries: &mut BTreeMap<String, CredentialEnrollmentEntry>, now_ms: u64) {
    entries.retain(|_, entry| entry.expires_at_ms() > now_ms);
}

pub fn enrollment_error(message: &'static str) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "credential enrollment control",
        message: message.to_string(),
    }
}

#[derive(Clone)]
pub struct CredentialEnrollmentControl {
    entries: Arc<Mutex<BTreeMap<String, CredentialEnrollmentEntry>>>,
    arm_ttl_ms: u64,
    max_entries: usize,
}

impl Default for CredentialEnrollmentControl {
    fn default() -> Self {
        Self {
            entries: Arc::new(Mutex::new(BTreeMap::new())),
            arm_ttl_ms: ARM_TTL_MS,
            max_entries: MAX_ARM_ENTRIES,
        }
    }
}

impl CredentialEnrollmentControl {
    pub fn arm(
        &self,
        binding: CredentialEnrollmentBinding,
        owner_user_id: String,
        realm_id: String,
        now_ms: u64,
    ) -> Result<u64, DaemonError> {
        let mut entries = self.lock_entries();
        let expected_service_subject =
            deployment_credential_enrollment_service_subject(&binding.enrollment_id);
        if let Some(entry) = entries.get(&binding.enrollment_id) {
            return match entry {
                CredentialEnrollmentEntry::Armed(arm)
                    if arm.expires_at_ms > now_ms
                        && arm.binding == binding
                        && arm.owner_user_id == owner_user_id
                        && arm.realm_id == realm_id
                        && arm.expected_service_subject == expected_service_subject =>
                {
                    Ok(arm.expires_at_ms)
                }
                CredentialEnrollmentEntry::Armed(_)
                | CredentialEnrollmentEntry::Consumed { .. } => Err(enrollment_error(
                    "credential enrollment is already armed or consumed",
                )),
            };
        }
        prune_expired_entries(&mut entries, now_ms);
        if entries.len() >= self.max_entries {
            return Err(enrollment_error(
                "credential enrollment arm capacity is full",
            ));
        }
        let expires_at_ms = now_ms.saturating_add(self.arm_ttl_ms);
        let enrollment_id = binding.enrollment_id.clone();
        entries.insert(
            enrollment_id,
            CredentialEnrollmentEntry::Armed(CredentialEnrollmentArm {
                binding,
                owner_user_id,
                realm_id,
                expected_service_subject,
                expires_at_ms,
            }),
        );
        Ok(expires_at_ms)
    }

    pub fn consume(
        &self,
        binding: &CredentialEnrollmentBinding,
        service_subject: &str,
        service_user_id: Option<&str>,
        service_realm_id: Option<&str>,
        now_ms: u64,
    ) -> Result<(), DaemonError> {
        let mut entries = self.lock_entries();
        prune_expired_entries(&mut entries, now_ms);
        let arm = match entries.get(&binding.enrollment_id) {
            Some(CredentialEnrollmentEntry::Armed(arm)) => arm,
            Some(CredentialEnrollmentEntry::Consumed { .. }) | None => {
                return Err(enrollment_error(
                    "credential enrollment arm is unavailable or unauthorized",
                ));
            }
        };
        if arm.binding != *binding {
            return Err(enrollment_error(
                "credential enrollment arm is unavailable or unauthorized",
            ));
        }
        if arm.expected_service_subject != service_subject
            || service_user_id != Some(arm.owner_user_id.as_str())
            || service_realm_id != Some(arm.realm_id.as_str())
        {
            return Err(enrollment_error(
                "credential enrollment arm is unavailable or unauthorized",
            ));
        }
        let expires_at_ms = now_ms.saturating_add(self.arm_ttl_ms);
        entries.insert(
            binding.enrollment_id.clone(),
            CredentialEnrollmentEntry::Consumed { expires_at_ms },
        );
        Ok(())
    }

    fn lock_entries(
        &self,
    ) -> std::sync::MutexGuard<'_, BTreeMap<String, CredentialEnrollmentEntry>> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_limits(arm_ttl_ms: u64, max_entries: usize) -> Self {
        Self {
            entries: Arc::new(Mutex::new(BTreeMap::new())),
            arm_ttl_ms,
            max_entries,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn entry_count(&self) -> usize {
        self.lock_entries().len()
    }
}

// ---------------------------------------------------------------------------
// ManagedActivityObservation & ManagedKernelQuiescenceGate
// ---------------------------------------------------------------------------

pub const QUIESCENCE_EVENT_KIND: &str = QUIESCENCE_STATE_SNAPSHOT_KIND;
pub const QUIESCENCE_STATE_SCHEMA_VERSION: u8 = 1;
pub const MAX_QUIESCENCE_TOMBSTONES: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedActivityObservation {
    /// Agents running a turn, or idle but woken by something they registered.
    pub working_agent_count: u8,
    pub changed_at_ms: u64,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedKernelQuiescenceChallenge {
    pub challenge_id: String,
    pub account_id: String,
    pub environment_id: String,
    pub machine_id: String,
    pub kernel_id: String,
    pub desired_revision: u64,
    pub idle_sequence: u32,
    pub idle_deadline_at: String,
    pub stop_operation_id: String,
    pub nonce: String,
}

impl std::fmt::Debug for ManagedKernelQuiescenceChallenge {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ManagedKernelQuiescenceChallenge")
            .field("challenge_id", &self.challenge_id)
            .field("account_id", &self.account_id)
            .field("environment_id", &self.environment_id)
            .field("machine_id", &self.machine_id)
            .field("kernel_id", &self.kernel_id)
            .field("desired_revision", &self.desired_revision)
            .field("idle_sequence", &self.idle_sequence)
            .field("idle_deadline_at", &self.idle_deadline_at)
            .field("stop_operation_id", &self.stop_operation_id)
            .field("nonce", &"[redacted]")
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManagedKernelQuiescenceOutcome {
    Stopped,
    KeepRunning,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedQuiescenceState {
    #[serde(default)]
    pub schema_version: u8,
    pub kernel_id: String,
    pub reservation: Option<PersistedReservation>,
    pub tombstones: Vec<PersistedReservation>,
    #[serde(default)]
    pub replay_floor: Option<PersistedQuiescenceReplayFloor>,
}

// Cloud uniquely keys (desiredRevision, idleSequence) per account/environment;
// the caller still validates machine and kernel identity against its live binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedQuiescenceReplayFloor {
    pub account_id: String,
    pub environment_id: String,
    pub desired_revision: u64,
    pub idle_sequence: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedReservation {
    pub challenge: ManagedKernelQuiescenceChallenge,
    pub local_idle_transition_sequence: u64,
    pub local_idle_changed_at_ms: u64,
    pub decisions: Vec<PersistedReleaseDecision>,
    pub admission_fenced: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedReleaseDecision {
    pub outcome: ManagedKernelQuiescenceOutcome,
    pub result_sequence: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ConfirmedActivity {
    cloud_sequence: u32,
    local_transition_sequence: u64,
    working_agent_count: u8,
    changed_at_ms: u64,
}

#[derive(Debug)]
pub struct GateInner {
    pub state: PersistedQuiescenceState,
    confirmed_activity: Option<ConfirmedActivity>,
    restore_error: Option<String>,
}

/// Shared durable fence for real provider starts and activity admissions.
/// `admission_lock` serializes reservation with all admission commits.
pub struct ManagedKernelQuiescenceGate {
    store: DurableKernelStateStore,
    kernel_id: String,
    mutation_lock: Arc<Mutex<()>>,

    admission_lock: Mutex<()>,
    pub inner: Mutex<GateInner>,
}

pub struct ManagedKernelAdmissionGuard<'a> {
    _guard: MutexGuard<'a, ()>,
}

impl ManagedKernelQuiescenceGate {
    pub fn restore(
        store: DurableKernelStateStore,
        kernel_id: String,
        mutation_lock: Arc<Mutex<()>>,
    ) -> Result<Arc<Self>, DaemonError> {
        let persisted = store
            .load_subject_events_by_kind(&kernel_id, QUIESCENCE_EVENT_KIND, 1)?
            .into_iter()
            .last()
            .map(|event| {
                let state: PersistedQuiescenceState = serde_json::from_value(event.payload)
                    .map_err(|error| {
                        quiescence_error(format!("stored quiescence state is invalid: {error}"))
                    })?;
                let (state, migrated) = normalize_persisted_state(state, &kernel_id)?;
                if migrated {
                    persist_quiescence_state(&store, &kernel_id, &state)?;
                }
                Ok(state)
            })
            .transpose()?
            .unwrap_or(PersistedQuiescenceState {
                schema_version: QUIESCENCE_STATE_SCHEMA_VERSION,
                kernel_id: kernel_id.clone(),
                reservation: None,
                tombstones: Vec::new(),
                replay_floor: None,
            });
        Ok(Arc::new(Self {
            store,
            kernel_id,
            mutation_lock,

            admission_lock: Mutex::new(()),
            inner: Mutex::new(GateInner {
                state: persisted,
                // The Cloud sequence-to-local-transition binding is intentionally
                // process-local; it must be re-confirmed by the reporter after restart.
                confirmed_activity: None,
                restore_error: None,
            }),
        }))
    }

    pub fn unavailable(
        store: DurableKernelStateStore,
        kernel_id: String,
        mutation_lock: Arc<Mutex<()>>,
        error: impl Into<String>,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            kernel_id: kernel_id.clone(),
            mutation_lock,

            admission_lock: Mutex::new(()),
            inner: Mutex::new(GateInner {
                state: PersistedQuiescenceState {
                    schema_version: QUIESCENCE_STATE_SCHEMA_VERSION,
                    kernel_id,
                    reservation: None,
                    tombstones: Vec::new(),
                    replay_floor: None,
                },
                confirmed_activity: None,
                restore_error: Some(error.into()),
            }),
        })
    }

    pub fn admission_guard(&self) -> Result<ManagedKernelAdmissionGuard<'_>, DaemonError> {
        let guard = self
            .admission_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.ensure_admission_open()?;
        Ok(ManagedKernelAdmissionGuard { _guard: guard })
    }

    pub fn with_open_admission<T>(
        &self,
        action: impl FnOnce() -> Result<T, DaemonError>,
    ) -> Result<T, DaemonError> {
        let _guard = self.admission_guard()?;
        action()
    }

    fn ensure_admission_open(&self) -> Result<(), DaemonError> {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(error) = &inner.restore_error {
            return Err(quiescence_error(format!(
                "admission is closed because quiescence state could not be restored: {error}"
            )));
        }
        if inner
            .state
            .reservation
            .as_ref()
            .is_some_and(|reservation| reservation.admission_fenced)
        {
            return Err(quiescence_error(
                "managed kernel provider admission is fenced pending an authoritative Cloud release",
            ));
        }
        Ok(())
    }

    pub fn confirm_activity_report(
        &self,
        cloud_sequence: u32,
        local_transition_sequence: u64,
        observation: ManagedActivityObservation,
    ) {
        let _admission = self
            .admission_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if inner.restore_error.is_some() {
            return;
        }
        inner.confirmed_activity = Some(ConfirmedActivity {
            cloud_sequence,
            local_transition_sequence,
            working_agent_count: observation.working_agent_count,
            changed_at_ms: observation.changed_at_ms,
        });
    }

    /// Called while the shared admission lock is held, then checks current durable
    /// activity under the same mutation boundary before persisting a fence.
    pub fn reserve_if_current(
        &self,
        challenge: ManagedKernelQuiescenceChallenge,
        current: impl FnOnce() -> Result<(u64, ManagedActivityObservation), DaemonError>,
    ) -> Result<bool, DaemonError> {
        let _admission = self
            .admission_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if inner.restore_error.is_some() {
                return Ok(false);
            }
            if !challenge_is_after_replay_floor(&inner.state, &challenge) {
                return Ok(false);
            }
            if inner
                .state
                .tombstones
                .iter()
                .any(|tombstone| tombstone.challenge.challenge_id == challenge.challenge_id)
            {
                return Ok(false);
            }
            if let Some(existing) = inner.state.reservation.as_ref() {
                if existing.challenge.challenge_id == challenge.challenge_id
                    && existing.challenge != challenge
                {
                    return Ok(false);
                }
                if existing.challenge == challenge {
                    if existing.decisions.iter().any(|decision| {
                        decision.outcome == ManagedKernelQuiescenceOutcome::KeepRunning
                    }) {
                        return Ok(false);
                    }
                    if existing.admission_fenced {
                        return Ok(true);
                    }
                }
                if existing.admission_fenced {
                    return Ok(false);
                }
            }
        }
        let _mutation = self
            .mutation_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (transition_sequence, observation) = current()?;
        if observation.working_agent_count != 0 {
            return Ok(false);
        }
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let confirmed = inner.confirmed_activity;
        if !confirmed.is_some_and(|confirmed| {
            confirmed.cloud_sequence == challenge.idle_sequence
                && confirmed.local_transition_sequence == transition_sequence
                && confirmed.working_agent_count == 0
                && confirmed.changed_at_ms == observation.changed_at_ms
        }) {
            return Ok(false);
        }
        let reservation = PersistedReservation {
            challenge,
            local_idle_transition_sequence: transition_sequence,
            local_idle_changed_at_ms: observation.changed_at_ms,
            decisions: Vec::new(),
            admission_fenced: true,
        };
        let mut state = inner.state.clone();
        state.reservation = Some(reservation);
        self.persist_state(&state)?;
        inner.state = state;
        Ok(true)
    }

    pub fn apply_release(
        &self,
        challenge: &ManagedKernelQuiescenceChallenge,
        outcome: ManagedKernelQuiescenceOutcome,
        result_sequence: u64,
        current: impl FnOnce() -> Result<(u64, ManagedActivityObservation), DaemonError>,
    ) -> Result<(), DaemonError> {
        let _admission = self
            .admission_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(error) = &inner.restore_error {
            return Err(quiescence_error(format!(
                "cannot apply Cloud release without restored state: {error}"
            )));
        }
        if let Some(tombstone) = inner
            .state
            .tombstones
            .iter()
            .find(|tombstone| tombstone.challenge.challenge_id == challenge.challenge_id)
        {
            if &tombstone.challenge == challenge
                && tombstone.decisions.iter().any(|decision| {
                    decision.outcome == outcome && decision.result_sequence == result_sequence
                })
            {
                return Ok(());
            }
            return Err(quiescence_error(
                "Cloud release conflicts with a durable challenge tombstone",
            ));
        }
        if !challenge_is_after_replay_floor(&inner.state, challenge) {
            return Err(quiescence_error(
                "Cloud release replays a canceled or stale quiescence challenge",
            ));
        }
        let existing_matches = inner
            .state
            .reservation
            .as_ref()
            .is_some_and(|existing| existing.challenge == *challenge);
        if !existing_matches {
            let can_revoke_before_reservation = inner
                .state
                .reservation
                .as_ref()
                .is_none_or(|existing| !existing.admission_fenced);
            if can_revoke_before_reservation
                && outcome == ManagedKernelQuiescenceOutcome::KeepRunning
                && result_sequence == 1
            {
                drop(inner);
                return self.record_pre_dispatch_keep_running(challenge, result_sequence, current);
            }
            return Err(quiescence_error(
                "Cloud release has no matching durable reservation",
            ));
        }
        let existing = inner
            .state
            .reservation
            .as_ref()
            .expect("matching reservation was checked");
        if &existing.challenge != challenge {
            return Err(quiescence_error(
                "Cloud release does not match the durable reservation",
            ));
        }
        if existing.decisions.iter().any(|decision| {
            decision.outcome == outcome && decision.result_sequence == result_sequence
        }) {
            return Ok(());
        }
        if result_sequence != existing.decisions.len() as u64 + 1
            || existing.decisions.len() >= 2
            || existing.decisions.last().is_some_and(|decision| {
                decision.outcome != ManagedKernelQuiescenceOutcome::Stopped
                    || outcome != ManagedKernelQuiescenceOutcome::KeepRunning
            })
        {
            return Err(quiescence_error(
                "Cloud release sequence or outcome is not authoritative",
            ));
        }
        let mut state = inner.state.clone();
        let tombstone = {
            let reservation = state
                .reservation
                .as_mut()
                .expect("reservation validated above");
            reservation.decisions.push(PersistedReleaseDecision {
                outcome,
                result_sequence,
            });
            reservation.admission_fenced = outcome != ManagedKernelQuiescenceOutcome::KeepRunning;
            (outcome == ManagedKernelQuiescenceOutcome::KeepRunning).then(|| reservation.clone())
        };
        if let Some(tombstone) = tombstone {
            remember_canceled_challenge(&mut state, tombstone)?;
        }
        self.persist_state(&state)?;
        inner.state = state;
        Ok(())
    }

    /// The caller holds `admission_lock`; only an authenticated first keep-running
    /// result for a challenge that has never reserved admission may use this path.
    fn record_pre_dispatch_keep_running(
        &self,
        challenge: &ManagedKernelQuiescenceChallenge,
        result_sequence: u64,
        current: impl FnOnce() -> Result<(u64, ManagedActivityObservation), DaemonError>,
    ) -> Result<(), DaemonError> {
        if result_sequence != 1 {
            return Err(quiescence_error(
                "pre-dispatch keep-running must be the first challenge decision",
            ));
        }
        let _mutation = self
            .mutation_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (transition_sequence, observation) = current()?;
        if observation.working_agent_count != 0 {
            return Err(quiescence_error(
                "pre-dispatch keep-running release is not bound to current idle activity",
            ));
        }
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if inner.restore_error.is_some()
            || inner
                .state
                .reservation
                .as_ref()
                .is_some_and(|reservation| reservation.admission_fenced)
        {
            return Err(quiescence_error(
                "pre-dispatch keep-running cannot alter an active admission fence",
            ));
        }
        if !challenge_is_after_replay_floor(&inner.state, challenge) {
            return Err(quiescence_error(
                "pre-dispatch keep-running replays a canceled or stale challenge",
            ));
        }
        let current_confirmation = inner.confirmed_activity;
        if !current_confirmation.is_some_and(|confirmed| {
            confirmed.cloud_sequence == challenge.idle_sequence
                && confirmed.local_transition_sequence == transition_sequence
                && confirmed.working_agent_count == 0
                && confirmed.changed_at_ms == observation.changed_at_ms
        }) {
            return Err(quiescence_error(
                "pre-dispatch keep-running release is stale or unconfirmed",
            ));
        }
        if inner
            .state
            .reservation
            .as_ref()
            .is_some_and(|reservation| reservation.challenge.challenge_id == challenge.challenge_id)
        {
            return Err(quiescence_error(
                "pre-dispatch keep-running conflicts with another challenge tuple",
            ));
        }
        let mut state = inner.state.clone();
        let tombstone = PersistedReservation {
            challenge: challenge.clone(),
            local_idle_transition_sequence: transition_sequence,
            local_idle_changed_at_ms: observation.changed_at_ms,
            decisions: vec![PersistedReleaseDecision {
                outcome: ManagedKernelQuiescenceOutcome::KeepRunning,
                result_sequence,
            }],
            admission_fenced: false,
        };
        remember_canceled_challenge(&mut state, tombstone)?;
        self.persist_state(&state)?;
        inner.state = state;
        Ok(())
    }

    fn persist_state(&self, state: &PersistedQuiescenceState) -> Result<(), DaemonError> {
        validate_persisted_state(state, &self.kernel_id)?;
        persist_quiescence_state(&self.store, &self.kernel_id, state)
    }
}

fn validate_persisted_state(
    state: &PersistedQuiescenceState,
    kernel_id: &str,
) -> Result<(), DaemonError> {
    if state.schema_version != QUIESCENCE_STATE_SCHEMA_VERSION
        || state.kernel_id != kernel_id
        || state.tombstones.len() > MAX_QUIESCENCE_TOMBSTONES
        || !valid_persisted_records(state, kernel_id)
    {
        return Err(quiescence_error(
            "stored quiescence identity or fence state is invalid",
        ));
    }

    let Some(floor) = state.replay_floor.as_ref() else {
        if state.tombstones.is_empty()
            && !state
                .reservation
                .as_ref()
                .is_some_and(reservation_was_canceled)
        {
            return Ok(());
        }
        return Err(quiescence_error(
            "stored quiescence tombstones are missing their replay floor",
        ));
    };
    if !valid_replay_floor(floor) || state.tombstones.is_empty() {
        return Err(quiescence_error(
            "stored quiescence replay floor is invalid",
        ));
    }

    let mut previous_order = None;
    let mut seen_orders = std::collections::HashSet::with_capacity(state.tombstones.len());
    for tombstone in &state.tombstones {
        let challenge = &tombstone.challenge;
        let order = replay_order(challenge);
        if !replay_floor_matches_scope(floor, challenge)
            || order > replay_floor_order(floor)
            || previous_order.is_some_and(|previous| previous >= order)
            || !seen_orders.insert(order)
        {
            return Err(quiescence_error(
                "stored quiescence tombstones do not match their replay floor",
            ));
        }
        previous_order = Some(order);
    }
    if previous_order != Some(replay_floor_order(floor)) {
        return Err(quiescence_error(
            "stored quiescence replay floor is not the latest retained cancellation",
        ));
    }

    if let Some(reservation) = state.reservation.as_ref() {
        let challenge = &reservation.challenge;
        let order = replay_order(challenge);
        if !replay_floor_matches_scope(floor, challenge) {
            return Err(quiescence_error(
                "stored quiescence reservation changed replay scope",
            ));
        }
        if reservation_was_canceled(reservation) {
            if order > replay_floor_order(floor) {
                return Err(quiescence_error(
                    "stored canceled reservation is newer than its replay floor",
                ));
            }
        } else if order <= replay_floor_order(floor) {
            return Err(quiescence_error(
                "stored active reservation is stale against its replay floor",
            ));
        }
        if let Some(tombstone) = state
            .tombstones
            .iter()
            .find(|tombstone| replay_order(&tombstone.challenge) == order)
        {
            if tombstone != reservation {
                return Err(quiescence_error(
                    "stored quiescence order overlaps another challenge tuple",
                ));
            }
        }
    }
    Ok(())
}

fn normalize_persisted_state(
    mut state: PersistedQuiescenceState,
    kernel_id: &str,
) -> Result<(PersistedQuiescenceState, bool), DaemonError> {
    match state.schema_version {
        0 => {
            if state.kernel_id != kernel_id
                || state.replay_floor.is_some()
                || !valid_persisted_records(&state, kernel_id)
            {
                return Err(quiescence_error("legacy quiescence state is invalid"));
            }
            if let Some(reservation) = state
                .reservation
                .as_ref()
                .filter(|reservation| reservation_was_canceled(reservation))
            {
                if let Some(existing) = state.tombstones.iter().find(|tombstone| {
                    tombstone.challenge.challenge_id == reservation.challenge.challenge_id
                }) {
                    if existing != reservation {
                        return Err(quiescence_error(
                            "stored quiescence cancellation mirror is inconsistent",
                        ));
                    }
                } else {
                    state.tombstones.push(reservation.clone());
                }
            }
            state.replay_floor = derive_replay_floor(&state.tombstones, kernel_id)?;
            state.schema_version = QUIESCENCE_STATE_SCHEMA_VERSION;
            sort_and_prune_tombstones(&mut state.tombstones);
            validate_persisted_state(&state, kernel_id)?;
            Ok((state, true))
        }
        QUIESCENCE_STATE_SCHEMA_VERSION => {
            validate_persisted_state(&state, kernel_id)?;
            Ok((state, false))
        }
        _ => Err(quiescence_error(
            "stored quiescence state has an unsupported schema version",
        )),
    }
}

fn valid_persisted_records(state: &PersistedQuiescenceState, kernel_id: &str) -> bool {
    let mut challenge_ids = std::collections::HashSet::with_capacity(state.tombstones.len());
    let tombstones_valid = state.tombstones.iter().all(|tombstone| {
        valid_reservation(tombstone, kernel_id)
            && !tombstone.admission_fenced
            && reservation_was_canceled(tombstone)
            && challenge_ids.insert(tombstone.challenge.challenge_id.as_str())
    });
    tombstones_valid
        && state.reservation.as_ref().is_none_or(|reservation| {
            valid_reservation(reservation, kernel_id)
                && state
                    .tombstones
                    .iter()
                    .find(|tombstone| {
                        tombstone.challenge.challenge_id == reservation.challenge.challenge_id
                    })
                    .is_none_or(|tombstone| tombstone == reservation)
        })
}

fn derive_replay_floor(
    tombstones: &[PersistedReservation],
    kernel_id: &str,
) -> Result<Option<PersistedQuiescenceReplayFloor>, DaemonError> {
    let mut floor: Option<PersistedQuiescenceReplayFloor> = None;
    let mut seen_orders = std::collections::HashSet::with_capacity(tombstones.len());
    for tombstone in tombstones {
        let candidate = replay_floor_for(&tombstone.challenge);
        let order = replay_order(&tombstone.challenge);
        if tombstone.challenge.kernel_id != kernel_id || !seen_orders.insert(order) {
            return Err(quiescence_error(
                "legacy quiescence tombstones have an ambiguous replay order",
            ));
        }
        if let Some(current) = floor.as_ref() {
            if !replay_floors_share_scope(current, &candidate) {
                return Err(quiescence_error(
                    "legacy quiescence tombstones span multiple replay scopes",
                ));
            }
            if order > replay_floor_order(current) {
                floor = Some(candidate);
            }
        } else {
            floor = Some(candidate);
        }
    }
    Ok(floor)
}

fn remember_canceled_challenge(
    state: &mut PersistedQuiescenceState,
    tombstone: PersistedReservation,
) -> Result<(), DaemonError> {
    let candidate = replay_floor_for(&tombstone.challenge);
    if let Some(floor) = state.replay_floor.as_ref() {
        if !replay_floors_share_scope(floor, &candidate)
            || replay_order(&tombstone.challenge) <= replay_floor_order(floor)
        {
            return Err(quiescence_error(
                "canceled quiescence challenge does not advance its replay floor",
            ));
        }
    }
    state.schema_version = QUIESCENCE_STATE_SCHEMA_VERSION;
    state.replay_floor = Some(candidate);
    state.tombstones.push(tombstone);
    sort_and_prune_tombstones(&mut state.tombstones);
    Ok(())
}

fn sort_and_prune_tombstones(tombstones: &mut Vec<PersistedReservation>) {
    tombstones.sort_by_key(|tombstone| replay_order(&tombstone.challenge));
    let excess = tombstones.len().saturating_sub(MAX_QUIESCENCE_TOMBSTONES);
    if excess > 0 {
        tombstones.drain(..excess);
    }
}

fn challenge_is_after_replay_floor(
    state: &PersistedQuiescenceState,
    challenge: &ManagedKernelQuiescenceChallenge,
) -> bool {
    state.replay_floor.as_ref().is_none_or(|floor| {
        replay_floor_matches_scope(floor, challenge)
            && replay_order(challenge) > replay_floor_order(floor)
    })
}

pub fn replay_floor_for(
    challenge: &ManagedKernelQuiescenceChallenge,
) -> PersistedQuiescenceReplayFloor {
    PersistedQuiescenceReplayFloor {
        account_id: challenge.account_id.clone(),
        environment_id: challenge.environment_id.clone(),
        desired_revision: challenge.desired_revision,
        idle_sequence: challenge.idle_sequence,
    }
}

fn replay_floor_matches_scope(
    floor: &PersistedQuiescenceReplayFloor,
    challenge: &ManagedKernelQuiescenceChallenge,
) -> bool {
    floor.account_id == challenge.account_id && floor.environment_id == challenge.environment_id
}

fn replay_floors_share_scope(
    left: &PersistedQuiescenceReplayFloor,
    right: &PersistedQuiescenceReplayFloor,
) -> bool {
    left.account_id == right.account_id && left.environment_id == right.environment_id
}

fn replay_order(challenge: &ManagedKernelQuiescenceChallenge) -> (u64, u32) {
    (challenge.desired_revision, challenge.idle_sequence)
}

fn replay_floor_order(floor: &PersistedQuiescenceReplayFloor) -> (u64, u32) {
    (floor.desired_revision, floor.idle_sequence)
}

fn valid_replay_floor(floor: &PersistedQuiescenceReplayFloor) -> bool {
    !floor.account_id.is_empty()
        && !floor.environment_id.is_empty()
        && floor.desired_revision > 0
        && floor.idle_sequence > 0
}

fn reservation_was_canceled(reservation: &PersistedReservation) -> bool {
    reservation
        .decisions
        .last()
        .is_some_and(|decision| decision.outcome == ManagedKernelQuiescenceOutcome::KeepRunning)
}

fn valid_reservation(reservation: &PersistedReservation, kernel_id: &str) -> bool {
    !reservation.challenge.challenge_id.is_empty()
        && !reservation.challenge.account_id.is_empty()
        && !reservation.challenge.environment_id.is_empty()
        && !reservation.challenge.machine_id.is_empty()
        && reservation.challenge.kernel_id == kernel_id
        && reservation.challenge.desired_revision > 0
        && reservation.challenge.idle_sequence > 0
        && !reservation.challenge.idle_deadline_at.is_empty()
        && !reservation.challenge.stop_operation_id.is_empty()
        && !reservation.challenge.nonce.is_empty()
        && reservation.local_idle_transition_sequence > 0
        && reservation.local_idle_changed_at_ms > 0
        && reservation.decisions.len() <= 2
        && reservation
            .decisions
            .iter()
            .all(|decision| decision.result_sequence > 0)
        && match reservation.decisions.as_slice() {
            [] => true,
            [first] => {
                first.result_sequence == 1
                    && matches!(
                        first.outcome,
                        ManagedKernelQuiescenceOutcome::Stopped
                            | ManagedKernelQuiescenceOutcome::KeepRunning
                    )
            }
            [first, second] => {
                first.outcome == ManagedKernelQuiescenceOutcome::Stopped
                    && first.result_sequence == 1
                    && second.outcome == ManagedKernelQuiescenceOutcome::KeepRunning
                    && second.result_sequence == 2
            }
            _ => false,
        }
        && reservation.admission_fenced
            == reservation.decisions.last().is_none_or(|decision| {
                decision.outcome != ManagedKernelQuiescenceOutcome::KeepRunning
            })
}

pub fn persist_quiescence_state(
    store: &DurableKernelStateStore,
    kernel_id: &str,
    state: &PersistedQuiescenceState,
) -> Result<(), DaemonError> {
    validate_persisted_state(state, kernel_id)?;
    store.append_quiescence_snapshot(
        kernel_id,
        serde_json::to_value(state).map_err(|error| {
            quiescence_error(format!(
                "could not encode durable quiescence state: {error}"
            ))
        })?,
    )?;
    Ok(())
}

pub fn quiescence_error(message: impl Into<String>) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "manage kernel quiescence",
        message: message.into(),
    }
}

// ---------------------------------------------------------------------------
// PrivateAssessmentDispatcher trait (implemented by PrivateAssessmentDispatch in upper)
// ---------------------------------------------------------------------------

pub trait PrivateAssessmentDispatcher: Send + Sync {
    fn for_app_dispatch(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &str,
        prompt: &str,
        run: &str,
        origin: crate::session::PromptOrigin,
    ) -> Result<Option<crate::prompt_assembly::AssessmentEvidence>, DaemonError>;

    fn as_any(&self) -> &dyn Any;
}

// ---------------------------------------------------------------------------
// MCP catalog invalidation signal (shared between lower mutators and upper mcp_server)
// ---------------------------------------------------------------------------

pub fn mcp_catalog_changes() -> &'static tokio::sync::broadcast::Sender<()> {
    static CHANGES: std::sync::OnceLock<tokio::sync::broadcast::Sender<()>> =
        std::sync::OnceLock::new();
    CHANGES.get_or_init(|| tokio::sync::broadcast::channel(64).0)
}

pub fn mcp_catalog_changed() {
    let _ = mcp_catalog_changes().send(());
}

pub fn lean_tools_find_spec() -> crate::transport::runtime_tools::RuntimeToolSpec {
    crate::transport::runtime_tools::RuntimeToolSpec {
        name: "chariox.tools.find".to_owned(),
        description:
            "Load Chariox tools by name or topic, or call one now via call:{name,arguments}."
                .to_owned(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "query": {"type": "string"},
                "names": {"type": "array", "items": {"type": "string"}},
                "call": {
                    "type": "object",
                    "properties": {
                        "name": {"type": "string"},
                        "arguments": {"type": "object"}
                    },
                    "required": ["name"],
                    "additionalProperties": false
                }
            },
            "additionalProperties": false
        }),
    }
}

// ---------------------------------------------------------------------------
// EventDeliveryConnectionHealth (shared between event_delivery_client & event_catalog_control)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct EventDeliveryConnectionHealth {
    pub connected: bool,
    pub last_connected_at_ms: Option<u64>,
    pub last_error: Option<String>,
}

static EVENT_DELIVERY_HEALTH: std::sync::OnceLock<Mutex<EventDeliveryConnectionHealth>> =
    std::sync::OnceLock::new();

pub fn event_delivery_health_snapshot() -> EventDeliveryConnectionHealth {
    EVENT_DELIVERY_HEALTH
        .get_or_init(|| Mutex::new(EventDeliveryConnectionHealth::default()))
        .lock()
        .expect("event delivery health lock should not be poisoned")
        .clone()
}

pub fn record_event_delivery_connected(now_ms: u64) {
    let mut health = EVENT_DELIVERY_HEALTH
        .get_or_init(|| Mutex::new(EventDeliveryConnectionHealth::default()))
        .lock()
        .expect("event delivery health lock should not be poisoned");
    health.connected = true;
    health.last_connected_at_ms = Some(now_ms);
    health.last_error = None;
}

pub fn record_event_delivery_disconnected(error: Option<String>) {
    let mut health = EVENT_DELIVERY_HEALTH
        .get_or_init(|| Mutex::new(EventDeliveryConnectionHealth::default()))
        .lock()
        .expect("event delivery health lock should not be poisoned");
    health.connected = false;
    health.last_error = error;
}
