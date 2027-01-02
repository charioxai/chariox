//! Session-scoped read model: only launch-owned observations reach clients.
use super::{admission, samples_for_key, ProcessSample};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum SessionProcessOwner {
    Agent(String),
    Terminal(String),
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SessionProcess {
    pub owner: SessionProcessOwner,
    #[serde(flatten)]
    pub process: ProcessSample,
    /// Set on a command's own process; what it started waits with it.
    pub state: SessionProcessState,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remote_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_refusal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate: Option<crate::local::RemoteJobEstimate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<crate::local::RemoteJobPlacement>,
}

impl SessionProcess {
    /// Whether this process belongs to a freeform (non-archived) Room agent or sub-agent in
    /// `session` that `viewer` may see in the tree.
    pub fn visible_to_user(&self, session: &crate::session::RuntimeSession, viewer: &str) -> bool {
        matches!(&self.owner, SessionProcessOwner::Agent(agent_id)
            if session.can_view_agent_work(viewer, agent_id))
    }

    /// Whether this process belongs to an unarchived freeform Room agent or sub-agent in
    /// `session` (before per-viewer redaction).
    pub fn belongs_to_session_agent(&self, session: &crate::session::RuntimeSession) -> bool {
        matches!(&self.owner, SessionProcessOwner::Agent(agent_id)
        if session.agents().iter().any(|agent| {
            agent.id() == agent_id && agent.visible_in_freeform()
        }))
    }
}

/// A quiet process is repeated this often, so a client that stops hearing of a row can tell a
/// finished process from a feed that went silent.
const REPEAT_QUIET_PROCESS_MS: u64 = 30_000;
const MEANINGFUL_RESIDENT_SET_BYTES: u64 = 1024 * 1024;

/// Whether clients that already hold `published` learn nothing from `current`: the same processes in
/// the same state, sampled again. A row's sample time and age move on every sample and its memory
/// jitters, so those alone are not a change; memory counts from 1 MiB or 5 %, whichever is larger,
/// and a row not repeated for 30 s is sent again. `published` is the last list that was sent, so
/// a slow drift adds up against it instead of slipping through one small step at a time.
pub fn same_to_clients(published: &[SessionProcess], current: &[SessionProcess]) -> bool {
    published.len() == current.len()
        && published.iter().zip(current).all(|(before, now)| {
            let (a, b) = (&before.process, &now.process);
            let meaningful = MEANINGFUL_RESIDENT_SET_BYTES
                .max(a.resident_set_bytes.max(b.resident_set_bytes) / 20);
            before.owner == now.owner
                && before.state == now.state
                && before.remote_available == now.remote_available
                && before.remote_refusal == now.remote_refusal
                && before.estimate == now.estimate
                && before.placement == now.placement
                && a.process_id == b.process_id
                && a.pid == b.pid
                && a.command == b.command
                && a.cpu_millis == b.cpu_millis
                && a.disk_io_bytes == b.disk_io_bytes
                && a.disk_written_bytes == b.disk_written_bytes
                && a.deleted_open_bytes == b.deleted_open_bytes
                && a.outlived == b.outlived
                && a.resident_set_bytes.abs_diff(b.resident_set_bytes) < meaningful
                && b.sampled_at_ms.saturating_sub(a.sampled_at_ms) < REPEAT_QUIET_PROCESS_MS
        })
}

/// Whether a command runs or waits for room (admission).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SessionProcessState {
    #[default]
    Running,
    /// Stopped before it grew, in line for room for its expected need.
    Held(Waiting),
    /// Stopped while growing into a full pool or disk; continues with room.
    Paused(Waiting),
}

/// The one description of a waiting command: the row clients show, the notice
/// its agent reads and the event the room's followers get all come from it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Waiting {
    pub reason: admission::WaitReason,
    /// Place in line among commands waiting for the same reason, from 1.
    pub position: u32,
    pub need_bytes: u64,
    pub free_bytes: u64,
    pub command_line: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// When it began to wait (Unix ms).
    pub since_ms: u64,
}

/// Whom a workload's processes are listed under when no run or terminal does:
/// what an ended workload left running, or what an agent started through a
/// runtime tool.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Listing {
    pub session_id: String,
    pub owner: SessionProcessOwner,
    /// The agent that opened a terminal owner, which stays after the terminal
    /// is closed: archiving that agent ends its terminals' jobs too.
    pub opened_by: Option<String>,
}

pub fn for_session(
    session_id: &str,
    providers: &crate::provider::ProviderProcessServiceStore,
    terminals: &crate::room_terminal::RoomTerminalService,
) -> Vec<SessionProcess> {
    let mut rows = Vec::new();
    for (owner, key) in observed_keys_for_session(session_id, providers, terminals) {
        let states = states_for_key(&key);
        rows.extend(
            samples_for_key(&key)
                .into_iter()
                .map(|process| SessionProcess {
                    remote_available: false,
                    remote_refusal: None,
                    estimate: None,
                    placement: None,
                    owner: owner.clone(),
                    state: states.get(&process.pid).cloned().unwrap_or_default(),
                    process,
                }),
        );
    }
    rows.sort_by_key(|row| row.process.pid);
    rows.dedup_by_key(|row| row.process.pid);
    rows
}

/// Non-blocking snapshot of observed agent processes for a session, used by callers
/// (such as the wake scheduler's agent tree publisher) that must never wait on the
/// process registry, provider store, or terminal mutexes. Returns `None` on any
/// lock contention so callers skip publication instead of publishing partial state.
pub fn try_for_session(
    session_id: &str,
    providers: &crate::provider::ProviderProcessServiceStore,
) -> Option<Vec<SessionProcess>> {
    let snapshot = {
        let mut registry = match super::registry().try_lock() {
            Ok(registry) => registry,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        registry.retain(|_, state| state.strong_count() > 0);
        registry
            .iter()
            .filter_map(|(key, state)| Some((key.clone(), state.upgrade()?)))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let observed_keys = snapshot.keys().cloned().collect::<Vec<_>>();
    let mut owners_by_key = std::collections::HashMap::<String, SessionProcessOwner>::new();
    for (agent, run) in providers.try_observed_run_owners_for_session(session_id, &observed_keys)? {
        owners_by_key.insert(run, SessionProcessOwner::Agent(agent));
    }
    let now_ms = crate::session::unix_epoch_ms();
    let mut rows = Vec::new();
    for (key, state) in &snapshot {
        let observation = match state.try_lock() {
            Ok(observation) => observation,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        let mut owners = Vec::new();
        if let Some(owner) = owners_by_key.get(key) {
            owners.push(owner.clone());
        }
        if let Some(listing) = observation.listed.as_ref().filter(|listing| {
            listing.session_id == session_id
                && matches!(listing.owner, SessionProcessOwner::Agent(_))
        }) {
            if !owners.contains(&listing.owner) {
                owners.push(listing.owner.clone());
            }
        }
        if owners.is_empty() {
            continue;
        }
        let states = states_of_observation(&observation);
        for owner in owners {
            rows.extend(observation.current_samples(now_ms).cloned().map(|process| {
                SessionProcess {
                    remote_available: false,
                    remote_refusal: None,
                    estimate: None,
                    placement: None,
                    owner: owner.clone(),
                    state: states.get(&process.pid).cloned().unwrap_or_default(),
                    process,
                }
            }));
        }
    }
    rows.sort_by_key(|row| row.process.pid);
    rows.dedup_by_key(|row| row.process.pid);
    Some(rows)
}

/// Non-blocking in-memory set of agents in `session_id` that currently have a held or paused
/// command in the process registry. Never scans `/proc`; returns `None` on lock contention.
pub fn try_waiting_agent_ids_for_session(
    session_id: &str,
    providers: &crate::provider::ProviderProcessServiceStore,
) -> Option<std::collections::BTreeSet<String>> {
    let snapshot = {
        let mut registry = match super::registry().try_lock() {
            Ok(registry) => registry,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        registry.retain(|_, state| state.strong_count() > 0);
        registry
            .iter()
            .filter_map(|(key, state)| Some((key.clone(), state.upgrade()?)))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let observed_keys = snapshot.keys().cloned().collect::<Vec<_>>();
    let mut owners_by_key = std::collections::HashMap::<String, String>::new();
    for (agent, run) in providers.try_observed_run_owners_for_session(session_id, &observed_keys)? {
        owners_by_key.insert(run, agent);
    }
    let mut waiting_agents = std::collections::BTreeSet::new();
    for (key, state) in &snapshot {
        let observation = match state.try_lock() {
            Ok(observation) => observation,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        let has_waiting = observation
            .admission
            .values()
            .any(|entry| entry.wait.is_some())
            || !observation.frozen.is_empty();
        if !has_waiting {
            continue;
        }
        if let Some(agent_id) = owners_by_key.get(key) {
            waiting_agents.insert(agent_id.clone());
        }
        if let Some(listing) = observation
            .listed
            .as_ref()
            .filter(|listing| listing.session_id == session_id)
        {
            if let SessionProcessOwner::Agent(agent_id) = &listing.owner {
                waiting_agents.insert(agent_id.clone());
            }
        }
    }
    Some(waiting_agents)
}

/// Agents in `processes` that have a held or paused command.
pub fn waiting_agent_ids_from_processes(
    processes: &[SessionProcess],
) -> std::collections::BTreeSet<String> {
    processes
        .iter()
        .filter_map(|row| match (&row.owner, &row.state) {
            (
                SessionProcessOwner::Agent(agent_id),
                SessionProcessState::Held(_) | SessionProcessState::Paused(_),
            ) => Some(agent_id.clone()),
            _ => None,
        })
        .collect()
}

/// The row for a command: running, or waiting with everything clients show.
pub fn state_of(entry: &admission::Entry) -> SessionProcessState {
    let Some(wait) = entry.wait else {
        return SessionProcessState::Running;
    };
    let waiting = Waiting {
        reason: wait.reason(),
        position: entry.position,
        need_bytes: entry.need,
        free_bytes: entry.free,
        command_line: entry
            .seen
            .as_ref()
            .map(|seen| seen.line.clone())
            .unwrap_or_default(),
        cwd: entry
            .seen
            .as_ref()
            .and_then(|seen| seen.cwd.as_ref())
            .map(|cwd| cwd.display().to_string()),
        since_ms: entry.since_ms,
    };
    match wait {
        admission::Wait::Held(_) => SessionProcessState::Held(waiting),
        admission::Wait::Paused(_) => SessionProcessState::Paused(waiting),
    }
}

fn states_of_observation(
    observation: &super::Observation,
) -> std::collections::BTreeMap<u32, SessionProcessState> {
    observation
        .admission
        .iter()
        .filter_map(|(pid, entry)| {
            let state = state_of(entry);
            (state != SessionProcessState::Running).then_some((*pid, state))
        })
        .chain(
            observation
                .frozen
                .iter()
                .map(|(pid, (since_ms, command))| (*pid, frozen_state(command, *since_ms))),
        )
        .collect()
}

/// The waiting commands of one workload, by their own process.
pub fn states_for_key(key: &str) -> std::collections::BTreeMap<u32, SessionProcessState> {
    let Some(state) = super::registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(key)
        .and_then(std::sync::Weak::upgrade)
    else {
        return Default::default();
    };
    let observation = state.lock().unwrap_or_else(|e| e.into_inner());
    states_of_observation(&observation)
}

/// A workload memory exhaustion froze reads as paused for memory.
pub fn frozen_state(command: &str, since_ms: u64) -> SessionProcessState {
    SessionProcessState::Paused(Waiting {
        reason: admission::WaitReason::Memory,
        position: 1,
        need_bytes: 0,
        free_bytes: 0,
        command_line: command.to_string(),
        cwd: None,
        since_ms,
    })
}

pub fn keys_for_session(
    session_id: &str,
    providers: &crate::provider::ProviderProcessServiceStore,
    terminals: &crate::room_terminal::RoomTerminalService,
) -> Vec<(SessionProcessOwner, String)> {
    let mut keys = providers
        .run_owners_for_session(session_id)
        .into_iter()
        .map(|(agent, run)| (SessionProcessOwner::Agent(agent), run))
        .collect::<Vec<_>>();
    keys.extend(terminals.process_keys(session_id));
    keys.extend(listed_keys(
        |listing| listing.session_id == session_id,
        false,
    ));
    keys
}

// Reads need only observed workloads. Command control uses keys_for_session,
// which also includes launches that have not created their process domain yet.
fn observed_keys_for_session(
    session_id: &str,
    providers: &crate::provider::ProviderProcessServiceStore,
    terminals: &crate::room_terminal::RoomTerminalService,
) -> Vec<(SessionProcessOwner, String)> {
    let observed_keys = {
        let mut registry = super::registry().lock().unwrap_or_else(|e| e.into_inner());
        registry.retain(|_, state| state.strong_count() > 0);
        registry.keys().cloned().collect::<Vec<_>>()
    };
    let mut keys = providers
        .observed_run_owners_for_session(session_id, &observed_keys)
        .into_iter()
        .map(|(agent, run)| (SessionProcessOwner::Agent(agent), run))
        .collect::<Vec<_>>();
    keys.extend(terminals.process_keys(session_id));
    keys.extend(listed_keys(
        |listing| listing.session_id == session_id,
        false,
    ));
    keys
}

#[cfg(any(test, feature = "test-support"))]
pub fn released_keys_for_session(session_id: &str) -> Vec<(SessionProcessOwner, String)> {
    released_keys(|listing| listing.session_id == session_id)
}

/// Processes an ended workload left running (`setsid nohup job &`).
pub fn released_keys(select: impl Fn(&Listing) -> bool) -> Vec<(SessionProcessOwner, String)> {
    listed_keys(select, true)
}

/// Workloads listed under an explicit owner: what an ended workload left
/// running, and processes an agent started through a runtime tool.
fn listed_keys(
    select: impl Fn(&Listing) -> bool,
    released_only: bool,
) -> Vec<(SessionProcessOwner, String)> {
    let mut registry = super::registry().lock().unwrap_or_else(|e| e.into_inner());
    registry.retain(|_, state| state.strong_count() > 0);
    registry
        .iter()
        .filter_map(|(key, state)| {
            let state = state.upgrade()?;
            let observation = state.lock().unwrap_or_else(|e| e.into_inner());
            let listing = observation.listed.as_ref()?;
            (select(listing) && (observation.released || !released_only))
                .then(|| (listing.owner.clone(), key.clone()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{ProviderProcessService, ProviderProcessServiceStore};

    #[test]
    fn try_for_session_returns_none_on_any_lock_contention_and_skips_terminals() {
        let providers = ProviderProcessServiceStore::new(ProviderProcessService::new());
        let agent_obs = super::super::register_paused_process_for_test(
            "try-for-session-agent",
            Some(("session-try", SessionProcessOwner::Agent("agent-1".into()))),
            410_001,
            "cargo build",
        );
        let _terminal_obs = super::super::register_paused_process_for_test(
            "try-for-session-term",
            Some((
                "session-try",
                SessionProcessOwner::Terminal("term-1".into()),
            )),
            410_002,
            "sleep 60",
        );

        let rows = try_for_session("session-try", &providers).expect("uncontended snapshot");
        assert_eq!(
            rows.len(),
            1,
            "only Agent rows belong in tree snapshot: {rows:?}"
        );
        assert_eq!(rows[0].owner, SessionProcessOwner::Agent("agent-1".into()));
        assert!(matches!(rows[0].state, SessionProcessState::Paused(_)));

        {
            let _registry = super::super::hold_registry_for_test();
            assert_eq!(try_for_session("session-try", &providers), None);
        }
        {
            let _obs = agent_obs.hold_state_for_test();
            assert_eq!(try_for_session("session-try", &providers), None);
        }
        {
            let (locked_tx, locked_rx) = std::sync::mpsc::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            let holder_providers = providers.clone();
            let holder = std::thread::spawn(move || {
                let _provider_lock = holder_providers.write();
                let _ = locked_tx.send(());
                let _ = release_rx.recv();
            });
            locked_rx
                .recv_timeout(std::time::Duration::from_secs(2))
                .expect("holder acquires provider_store lock");
            let contended = try_for_session("session-try", &providers);
            let _ = release_tx.send(());
            holder.join().expect("holder thread exits cleanly");
            assert_eq!(contended, None);
        }
    }
}
