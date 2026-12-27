//! Small, room-scoped durable headers. Result bodies are opened by status, never by list reads.
use super::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Read;

const MAX_SUMMARY_BYTES: u64 = 64 * 1024;
const RECENT_FINISHED_JOBS_SHOWN: usize = 64;

#[derive(Clone, Serialize, Deserialize)]
struct RecentFinishedEntry {
    agent_id: String,
    job_id: String,
    started_at_ms: u64,
}

fn recent_index_lock() -> &'static std::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(Default::default)
}

#[derive(Serialize, Deserialize)]
pub struct Summary {
    pub view: crate::local::JobView,
    workspace: PathBuf,
    pub cwd: PathBuf,
    command_hash: String,
    /// The launch that runs the job while it is queued or running.
    exec_id: Option<String>,
    /// What a held row offers instead of waiting: a remote run, why none, and its estimate.
    #[serde(default)]
    pub remote_available: bool,
    #[serde(default)]
    pub remote_refusal: Option<String>,
    #[serde(default)]
    pub estimated_minutes: Option<u64>,
    #[serde(default)]
    pub memory_mib: u64,
    record_bytes: u64,
    record_modified_ns: String,
}

fn room_hash(room: &str) -> String {
    format!("{:x}", Sha256::digest(room.as_bytes()))
}

fn summaries_root(state: &KernelRuntimeState) -> PathBuf {
    state
        .owned
        .config_projection
        .snapshot()
        .private_runtime_state_root()
        .join("jobs/summaries")
}

fn live_root(state: &KernelRuntimeState) -> PathBuf {
    state
        .owned
        .config_projection
        .snapshot()
        .private_runtime_state_root()
        .join("jobs/live")
}

fn recent_index_path_for_hash(state: &KernelRuntimeState, hash: &str) -> PathBuf {
    state
        .owned
        .config_projection
        .snapshot()
        .private_runtime_state_root()
        .join("jobs/recent")
        .join(format!("{hash}.json"))
}

fn directory(state: &KernelRuntimeState, room: &str) -> PathBuf {
    summaries_root(state).join(room_hash(room))
}

fn live_directory(state: &KernelRuntimeState, room: &str) -> PathBuf {
    live_root(state).join(room_hash(room))
}

pub fn command_hash(command: &crate::local::JobCommand) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(command).expect("job command"))
    )
}

impl Summary {
    pub fn new(record: &Record, record_bytes: u64, record_modified_ns: String) -> Self {
        Self {
            view: view(record),
            workspace: record.workspace.clone(),
            cwd: record.cwd.clone(),
            command_hash: command_hash(&record.request.command),
            exec_id: record.exec_id.clone(),
            remote_available: record.remote_available,
            remote_refusal: record.remote_refusal.clone(),
            estimated_minutes: record.estimated_minutes,
            memory_mib: record
                .memory_mib
                .unwrap_or_else(|| u64::from(record.request.needs.memory_gib.unwrap_or(0)) * 1024),
            record_bytes,
            record_modified_ns,
        }
    }

    /// Whether this job is still live (queued, starting, or running) with no saved result or error.
    pub fn is_live(&self) -> bool {
        let view = &self.view;
        view.result.is_none() && view.state != "finished" && view.read_error.is_none()
    }

    /// The launch that runs this job while it is queued or running, from the header alone; a
    /// finished job, or one whose saved result cannot be read, holds none.
    pub fn live_exec(&self) -> Option<&str> {
        self.is_live().then_some(self.exec_id.as_deref()).flatten()
    }

    pub fn matches(&self, record: &Record, command_hash: &str) -> bool {
        self.workspace == record.workspace
            && self.cwd == record.cwd
            && self.command_hash == command_hash
    }
}

/// What a list shows of `record`.
pub fn view(record: &Record) -> crate::local::JobView {
    crate::local::JobView {
        job_id: record.job_id.clone(),
        agent_id: record.agent_id.clone(),
        command: validate(&record.request)
            .map(|argv| crate::runtime::process_resources::command_line(&argv))
            .unwrap_or_else(|_| "Job".into())
            .chars()
            .take(200)
            .collect(),
        state: record.state.clone(),
        placement: record.placement,
        started_at_ms: record.started_at_ms,
        machine_label: record.machine_label.clone(),
        address: record.address.clone(),
        class_id: record.class_id.clone(),
        rate_per_minute: record.rate_per_minute.clone(),
        estimate_micros: record.estimate_micros,
        deleted: record.deleted,
        result: record
            .result
            .as_ref()
            .map(|result| crate::local::JobResultSummary {
                exit_code: result.exit_code,
                reason: ((record.placement == JobPlacement::Remote
                    && record.machine_label.is_none())
                    || result.outcome == crate::local::JobOutcome::MachineLost)
                    .then(|| {
                        let reason = if result.output_tail.starts_with(super::local::RESTART_REASON)
                        {
                            super::local::RESTART_REASON
                        } else {
                            &result.output_tail
                        };
                        reason.chars().take(512).collect()
                    }),
                files_back_count: result.files_back.len() as u64,
                conflicts_count: result.conflicts.len() as u64,
                ran_on: result.ran_on.clone(),
                duration_ms: result.duration_ms,
                outcome: result.outcome,
            }),
        read_error: None,
    }
}

pub fn save(state: &KernelRuntimeState, record: &Record, bytes: u64) -> Result<(), DaemonError> {
    if !record
        .agent_id
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        || record.agent_id.is_empty()
    {
        return Err(ledger::error("invalid job agent_id"));
    }
    let path = directory(state, &record.room_id)
        .join(&record.agent_id)
        .join(format!("{}.json", record.job_id));
    let live_path = live_directory(state, &record.room_id)
        .join(&record.agent_id)
        .join(format!("{}.json", record.job_id));
    let body = path_for_body(state, &record.job_id);
    let modified =
        modified_ns(&std::fs::metadata(body).map_err(|error| ledger::error(error.to_string()))?)
            .map_err(|error| ledger::error(error.to_string()))?;
    let summary = Summary::new(record, bytes, modified);
    let encoded = serde_json::to_vec(&summary).map_err(|error| ledger::error(error.to_string()))?;
    super::record::atomic_write(&path, &encoded)?;
    if summary.is_live() {
        super::record::atomic_write(&live_path, &encoded)?;
        remove_recent_finished(state, &record.room_id, &record.job_id);
    } else {
        record_recent_finished(
            state,
            &record.room_id,
            RecentFinishedEntry {
                agent_id: record.agent_id.clone(),
                job_id: record.job_id.clone(),
                started_at_ms: record.started_at_ms,
            },
        );
        remove_if_present(&live_path)?;
    }
    Ok(())
}

fn header_matches_body(path: &Path, id: &str, agent: &str, bytes: u64, modified: &str) -> bool {
    read_header(path).is_some_and(|summary| {
        summary.view.job_id == id
            && summary.view.agent_id == agent
            && summary.record_bytes == bytes
            && summary.record_modified_ns == modified
    })
}

/// Reconciles `jobs/live/` (and canonical `jobs/summaries/` if stale) from the truth `record`
/// without rewriting its body file: a finished record removes any stale `jobs/live/` index entry,
/// and a live record writes or refreshes `jobs/live/` whenever missing or older than the record.
pub fn ensure_live(state: &KernelRuntimeState, record: &Record) {
    let summary_path = directory(state, &record.room_id)
        .join(&record.agent_id)
        .join(format!("{}.json", record.job_id));
    let live_path = live_directory(state, &record.room_id)
        .join(&record.agent_id)
        .join(format!("{}.json", record.job_id));
    let body = path_for_body(state, &record.job_id);
    let body_meta = std::fs::metadata(&body)
        .ok()
        .filter(|meta| meta.is_file())
        .and_then(|meta| Some((meta.len(), modified_ns(&meta).ok()?)));

    if record.result.is_some() || record.state == "finished" {
        if let Some((bytes, modified)) = body_meta {
            if !header_matches_body(
                &summary_path,
                &record.job_id,
                &record.agent_id,
                bytes,
                &modified,
            ) {
                let summary = Summary::new(record, bytes, modified);
                if let Ok(encoded) = serde_json::to_vec(&summary) {
                    let _ = super::record::atomic_write(&summary_path, &encoded);
                }
            }
        }
        record_recent_finished(
            state,
            &record.room_id,
            RecentFinishedEntry {
                agent_id: record.agent_id.clone(),
                job_id: record.job_id.clone(),
                started_at_ms: record.started_at_ms,
            },
        );
        let _ = remove_if_present(&live_path);
        return;
    }

    let Some((bytes, modified)) = body_meta else {
        return;
    };
    let summary_fresh = header_matches_body(
        &summary_path,
        &record.job_id,
        &record.agent_id,
        bytes,
        &modified,
    );
    let live_fresh = header_matches_body(
        &live_path,
        &record.job_id,
        &record.agent_id,
        bytes,
        &modified,
    );
    if summary_fresh && live_fresh {
        return;
    }
    let summary = Summary::new(record, bytes, modified);
    if let Ok(encoded) = serde_json::to_vec(&summary) {
        if !summary_fresh {
            let _ = super::record::atomic_write(&summary_path, &encoded);
        }
        if !live_fresh {
            let _ = super::record::atomic_write(&live_path, &encoded);
        }
        remove_recent_finished(state, &record.room_id, &record.job_id);
    }
}

pub fn remove(state: &KernelRuntimeState, record: &Record) -> Result<(), DaemonError> {
    let path = directory(state, &record.room_id)
        .join(&record.agent_id)
        .join(format!("{}.json", record.job_id));
    let live_path = live_directory(state, &record.room_id)
        .join(&record.agent_id)
        .join(format!("{}.json", record.job_id));
    remove_if_present(&live_path)?;
    remove_recent_finished(state, &record.room_id, &record.job_id);
    remove_if_present(&path)
}

fn remove_if_present(path: &Path) -> Result<(), DaemonError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(ledger::error(error.to_string())),
    }
}

fn read_recent_finished_entries_if_valid(path: &Path) -> Option<Vec<RecentFinishedEntry>> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn write_recent_finished_entries_for_hash(
    state: &KernelRuntimeState,
    hash: &str,
    entries: &[RecentFinishedEntry],
) {
    let path = recent_index_path_for_hash(state, hash);
    if let Ok(bytes) = serde_json::to_vec(entries) {
        let _ = super::record::atomic_write(&path, &bytes);
    }
}

/// Rebuilds `jobs/recent/<room_hash>.json` (and any missing `jobs/live/` entries for live jobs)
/// once from canonical `jobs/summaries/<room_hash>/` and truth `jobs/<id>.json` records without
/// modifying any truth record. Caller must hold `recent_index_lock()`.
fn rebuild_room_indexes_locked(state: &KernelRuntimeState, hash: &str) -> Vec<RecentFinishedEntry> {
    let summaries_dir = summaries_root(state).join(hash);
    if !summaries_dir.is_dir() {
        return vec![];
    }
    let live_dir = live_root(state).join(hash);
    let mut finished = Vec::new();
    let Ok(agents) = std::fs::read_dir(&summaries_dir) else {
        return vec![];
    };
    for agent_entry in agents.filter_map(Result::ok) {
        let agent = agent_entry.file_name();
        let Some(agent) = agent.to_str() else {
            continue;
        };
        let Ok(files) = std::fs::read_dir(agent_entry.path()) else {
            continue;
        };
        for file_entry in files.filter_map(Result::ok) {
            let path = file_entry.path();
            if !path.extension().is_some_and(|ext| ext == "json") {
                continue;
            }
            let Some(id) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            let summary = load_summary_file(state, &path, id, agent);
            if summary.is_live() {
                let live_path = live_dir.join(agent).join(format!("{id}.json"));
                if !header_matches_body(
                    &live_path,
                    id,
                    agent,
                    summary.record_bytes,
                    &summary.record_modified_ns,
                ) {
                    if let Ok(encoded) = serde_json::to_vec(&summary) {
                        let _ = super::record::atomic_write(&live_path, &encoded);
                    }
                }
            } else {
                finished.push(RecentFinishedEntry {
                    agent_id: agent.to_owned(),
                    job_id: id.to_owned(),
                    started_at_ms: summary.view.started_at_ms,
                });
            }
        }
    }
    finished.sort_by(|a, b| (b.started_at_ms, &b.job_id).cmp(&(a.started_at_ms, &a.job_id)));
    let mut seen = std::collections::HashSet::new();
    finished.retain(|entry| seen.insert(entry.job_id.clone()));
    finished.truncate(RECENT_FINISHED_JOBS_SHOWN);
    write_recent_finished_entries_for_hash(state, hash, &finished);
    finished
}

fn read_or_rebuild_recent_finished_locked(
    state: &KernelRuntimeState,
    hash: &str,
) -> Vec<RecentFinishedEntry> {
    let path = recent_index_path_for_hash(state, hash);
    if let Some(entries) = read_recent_finished_entries_if_valid(&path) {
        return entries;
    }
    rebuild_room_indexes_locked(state, hash)
}

fn read_recent_finished_entries(
    state: &KernelRuntimeState,
    room: &str,
) -> Vec<RecentFinishedEntry> {
    let hash = room_hash(room);
    let path = recent_index_path_for_hash(state, &hash);
    if let Some(entries) = read_recent_finished_entries_if_valid(&path) {
        return entries;
    }
    let _guard = recent_index_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    read_or_rebuild_recent_finished_locked(state, &hash)
}

fn ensure_room_indexes_ready(state: &KernelRuntimeState, room: &str) {
    let hash = room_hash(room);
    let path = recent_index_path_for_hash(state, &hash);
    if path.is_file() {
        return;
    }
    if !summaries_root(state).join(&hash).is_dir() {
        return;
    }
    let _guard = recent_index_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _ = read_or_rebuild_recent_finished_locked(state, &hash);
}

/// Rebuilds missing or half-written `jobs/recent/` (and missing `jobs/live/` entries) once at
/// kernel start for every existing Room directory under `jobs/summaries/`, without touching
/// truth `jobs/<id>.json` records.
pub fn rebuild_missing_indexes_on_startup(state: &KernelRuntimeState) {
    let Ok(rooms) = std::fs::read_dir(summaries_root(state)) else {
        return;
    };
    for room_entry in rooms.filter_map(Result::ok) {
        if !room_entry.path().is_dir() {
            continue;
        }
        let hash = room_entry.file_name();
        let Some(hash) = hash.to_str() else {
            continue;
        };
        let path = recent_index_path_for_hash(state, hash);
        if read_recent_finished_entries_if_valid(&path).is_some() {
            continue;
        }
        let _guard = recent_index_lock()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _ = read_or_rebuild_recent_finished_locked(state, hash);
    }
}

fn record_recent_finished(state: &KernelRuntimeState, room: &str, entry: RecentFinishedEntry) {
    let hash = room_hash(room);
    let _guard = recent_index_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut entries = read_or_rebuild_recent_finished_locked(state, &hash);
    entries.retain(|existing| existing.job_id != entry.job_id);
    entries.push(entry);
    entries.sort_by(|a, b| (b.started_at_ms, &b.job_id).cmp(&(a.started_at_ms, &a.job_id)));
    entries.truncate(RECENT_FINISHED_JOBS_SHOWN);
    write_recent_finished_entries_for_hash(state, &hash, &entries);
}

fn remove_recent_finished(state: &KernelRuntimeState, room: &str, job_id: &str) {
    let hash = room_hash(room);
    let _guard = recent_index_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let path = recent_index_path_for_hash(state, &hash);
    if !path.is_file() {
        return;
    }
    let mut entries = read_or_rebuild_recent_finished_locked(state, &hash);
    let before = entries.len();
    entries.retain(|existing| existing.job_id != job_id);
    if entries.len() != before {
        write_recent_finished_entries_for_hash(state, &hash, &entries);
    }
}

/// Rebuilds a stale, half-written, or missing summary file from the truth `jobs/<id>.json`
/// record without ever modifying the truth record.
fn reconcile_summary_from_body(
    state: &KernelRuntimeState,
    summary_path: &Path,
    id: &str,
    agent: &str,
) -> Option<Summary> {
    let expected_hash = summary_path
        .parent()
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())?;
    let body = path_for_body(state, id);
    let metadata = std::fs::metadata(&body).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let modified = modified_ns(&metadata).ok()?;
    let bytes = std::fs::read(&body).ok()?;
    let record = serde_json::from_slice::<Record>(&bytes).ok()?;
    if record.job_id != id
        || record.agent_id != agent
        || room_hash(&record.room_id) != expected_hash
    {
        return None;
    }
    let rebuilt = Summary::new(&record, metadata.len(), modified);
    if let Ok(encoded) = serde_json::to_vec(&rebuilt) {
        let canonical_summary_path = summaries_root(state)
            .join(expected_hash)
            .join(agent)
            .join(format!("{id}.json"));
        let _ = super::record::atomic_write(&canonical_summary_path, &encoded);
        let live_path = live_root(state)
            .join(expected_hash)
            .join(agent)
            .join(format!("{id}.json"));
        if rebuilt.is_live() {
            let _ = super::record::atomic_write(&live_path, &encoded);
        } else {
            let _ = remove_if_present(&live_path);
        }
    }
    Some(rebuilt)
}

fn load_summary_file(state: &KernelRuntimeState, path: &Path, id: &str, agent: &str) -> Summary {
    let parsed = read_header(path)
        .filter(|summary| summary.view.job_id == id && summary.view.agent_id == agent);
    let body = path_for_body(state, id);
    // Presence, size and modification checks never open a potentially large or damaged result
    // while the summary matches the body. When the summary is half-written or older than the
    // truth record, rebuild the summary copy from the truth record without modifying the record.
    match std::fs::metadata(&body) {
        Ok(metadata) if metadata.is_file() => {
            if let Some(summary) = parsed {
                if metadata.len() == summary.record_bytes
                    && modified_ns(&metadata).is_ok_and(|stamp| stamp == summary.record_modified_ns)
                {
                    return summary;
                }
                if let Some(rebuilt) = reconcile_summary_from_body(state, path, id, agent) {
                    return rebuilt;
                }
                let mut summary = summary;
                summary.view.read_error =
                    Some("Job result is unreadable; open it to check the saved result".into());
                summary
            } else {
                if let Some(rebuilt) = reconcile_summary_from_body(state, path, id, agent) {
                    return rebuilt;
                }
                let mut summary = unreadable(id, agent);
                summary.view.read_error =
                    Some("Job result is unreadable; open it to check the saved result".into());
                summary
            }
        }
        Ok(_) => {
            let mut summary = parsed.unwrap_or_else(|| unreadable(id, agent));
            summary.view.read_error =
                Some("Job result is unreadable; open it to check the saved result".into());
            summary
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut summary = parsed.unwrap_or_else(|| unreadable(id, agent));
            summary.view.read_error = Some("Job result is missing".into());
            summary
        }
        Err(_) => {
            let mut summary = parsed.unwrap_or_else(|| unreadable(id, agent));
            summary.view.read_error = Some("Job result cannot be read".into());
            summary
        }
    }
}

fn read_dir_tree(state: &KernelRuntimeState, root: PathBuf) -> Vec<Summary> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return vec![];
    };
    entries
        .filter_map(Result::ok)
        .flat_map(|agent| {
            std::fs::read_dir(agent.path())
                .into_iter()
                .flatten()
                .filter_map(Result::ok)
        })
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .map(|entry| {
            let path = entry.path();
            let id = path
                .file_stem()
                .and_then(|id| id.to_str())
                .unwrap_or_default();
            let agent = path
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|id| id.to_str())
                .unwrap_or_default();
            load_summary_file(state, &path, id, agent)
        })
        .collect()
}

fn read_agent_dir(state: &KernelRuntimeState, root: PathBuf, agent: &str) -> Vec<Summary> {
    let Ok(entries) = std::fs::read_dir(root.join(agent)) else {
        return vec![];
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .map(|entry| {
            let path = entry.path();
            let id = path
                .file_stem()
                .and_then(|id| id.to_str())
                .unwrap_or_default();
            load_summary_file(state, &path, id, agent)
        })
        .collect()
}

fn reconcile_live_index_entry(
    state: &KernelRuntimeState,
    room: &str,
    live_path: &Path,
    id: &str,
    agent: &str,
) -> Summary {
    let summary = load_summary_file(state, live_path, id, agent);
    if summary.view.read_error.is_none() && summary.is_live() {
        return summary;
    }

    // `jobs/live/` is only an index; when stale or out of sync after a mid-write stop, reconcile
    // first from canonical `jobs/summaries/` and then from the truth record `jobs/<id>.json`.
    let summary_path = directory(state, room)
        .join(agent)
        .join(format!("{id}.json"));
    let canonical = load_summary_file(state, &summary_path, id, agent);
    if canonical.view.read_error.is_none() {
        if canonical.is_live() {
            if let Ok(encoded) = serde_json::to_vec(&canonical) {
                let _ = super::record::atomic_write(live_path, &encoded);
            }
            remove_recent_finished(state, room, id);
        } else {
            record_recent_finished(
                state,
                room,
                RecentFinishedEntry {
                    agent_id: agent.to_owned(),
                    job_id: id.to_owned(),
                    started_at_ms: canonical.view.started_at_ms,
                },
            );
            let _ = remove_if_present(live_path);
        }
        return canonical;
    }

    let body = path_for_body(state, id);
    let Ok(metadata) = std::fs::metadata(&body) else {
        return summary;
    };
    if !metadata.is_file() {
        return summary;
    }
    let Ok(modified) = modified_ns(&metadata) else {
        return summary;
    };
    let Ok(bytes) = std::fs::read(&body) else {
        return summary;
    };
    let Ok(record) = serde_json::from_slice::<Record>(&bytes) else {
        return summary;
    };
    if record.job_id != id || record.room_id != room || record.agent_id != agent {
        return summary;
    }
    let rebuilt = Summary::new(&record, metadata.len(), modified);
    if let Ok(encoded) = serde_json::to_vec(&rebuilt) {
        let _ = super::record::atomic_write(&summary_path, &encoded);
        if rebuilt.is_live() {
            let _ = super::record::atomic_write(live_path, &encoded);
            remove_recent_finished(state, room, id);
        } else {
            record_recent_finished(
                state,
                room,
                RecentFinishedEntry {
                    agent_id: record.agent_id.clone(),
                    job_id: record.job_id.clone(),
                    started_at_ms: record.started_at_ms,
                },
            );
            let _ = remove_if_present(live_path);
        }
    }
    rebuilt
}

fn read_live_dir_tree(state: &KernelRuntimeState, room: &str) -> Vec<Summary> {
    let Ok(entries) = std::fs::read_dir(live_directory(state, room)) else {
        return vec![];
    };
    entries
        .filter_map(Result::ok)
        .flat_map(|agent| {
            std::fs::read_dir(agent.path())
                .into_iter()
                .flatten()
                .filter_map(Result::ok)
        })
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .map(|entry| {
            let path = entry.path();
            let id = path
                .file_stem()
                .and_then(|id| id.to_str())
                .unwrap_or_default();
            let agent = path
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|id| id.to_str())
                .unwrap_or_default();
            reconcile_live_index_entry(state, room, &path, id, agent)
        })
        .collect()
}

fn read_live_agent_dir(state: &KernelRuntimeState, room: &str, agent: &str) -> Vec<Summary> {
    let Ok(entries) = std::fs::read_dir(live_directory(state, room).join(agent)) else {
        return vec![];
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .map(|entry| {
            let path = entry.path();
            let id = path
                .file_stem()
                .and_then(|id| id.to_str())
                .unwrap_or_default();
            reconcile_live_index_entry(state, room, &path, id, agent)
        })
        .collect()
}

/// Reads only live (queued/starting/running) job headers for `room`, never touching finished jobs.
pub fn read_live(state: &KernelRuntimeState, room: &str) -> Vec<Summary> {
    ensure_room_indexes_ready(state, room);
    read_live_dir_tree(state, room)
        .into_iter()
        .filter(Summary::is_live)
        .collect()
}

/// Reads only live job headers of one `agent` in `room`, never touching finished jobs.
pub fn read_live_for_agent(state: &KernelRuntimeState, room: &str, agent: &str) -> Vec<Summary> {
    ensure_room_indexes_ready(state, room);
    read_live_agent_dir(state, room, agent)
        .into_iter()
        .filter(Summary::is_live)
        .collect()
}

/// Reads all saved job headers of one `agent` in `room` without scanning other agents.
pub fn read_for_agent(state: &KernelRuntimeState, room: &str, agent: &str) -> Vec<Summary> {
    read_agent_dir(state, directory(state, room), agent)
}

/// Reads all live jobs plus the bounded recent-finished window for Room snapshots and state views
/// without scanning historical finished job files on disk.
pub fn read_session_view(state: &KernelRuntimeState, room: &str) -> Vec<Summary> {
    let recent = read_recent_finished_entries(state, room);
    let mut rows = read_live_dir_tree(state, room);
    let mut seen: std::collections::HashSet<String> =
        rows.iter().map(|s| s.view.job_id.clone()).collect();
    let base = directory(state, room);
    for entry in recent {
        if !seen.insert(entry.job_id.clone()) {
            continue;
        }
        let path = base
            .join(&entry.agent_id)
            .join(format!("{}.json", entry.job_id));
        if path.is_file() {
            rows.push(load_summary_file(
                state,
                &path,
                &entry.job_id,
                &entry.agent_id,
            ));
        }
    }
    rows
}

pub fn read(state: &KernelRuntimeState, room: &str) -> Vec<Summary> {
    read_dir_tree(state, directory(state, room))
}

fn unreadable(id: &str, agent: &str) -> Summary {
    Summary {
        view: crate::local::JobView {
            job_id: id.into(),
            agent_id: agent.into(),
            command: "Job".into(),
            state: "finished".into(),
            placement: JobPlacement::Local,
            started_at_ms: 0,
            machine_label: None,
            address: None,
            class_id: None,
            rate_per_minute: None,
            estimate_micros: None,
            deleted: false,
            result: None,
            read_error: Some(
                "Job summary is unreadable; open the job to check its saved result".into(),
            ),
        },
        workspace: PathBuf::new(),
        cwd: PathBuf::new(),
        command_hash: String::new(),
        exec_id: None,
        remote_available: false,
        remote_refusal: None,
        estimated_minutes: None,
        memory_mib: 0,
        record_bytes: 0,
        record_modified_ns: String::new(),
    }
}

pub fn mark_read_error(
    state: &KernelRuntimeState,
    task: &AgentTaskExecution,
    id: &str,
    error: &str,
) {
    let path = directory(state, &task.room_id)
        .join(&task.agent_id)
        .join(format!("{id}.json"));
    let live_path = live_directory(state, &task.room_id)
        .join(&task.agent_id)
        .join(format!("{id}.json"));
    let summary = read_header(&path);
    let Some(mut summary) = summary else {
        let _ = remove_if_present(&live_path);
        return;
    };
    summary.view.read_error = Some(error.to_owned());
    let started_at_ms = summary.view.started_at_ms;
    match serde_json::to_vec(&summary)
        .map_err(|error| ledger::error(error.to_string()))
        .and_then(|bytes| super::record::atomic_write(&path, &bytes))
    {
        Ok(()) => {
            record_recent_finished(
                state,
                &task.room_id,
                RecentFinishedEntry {
                    agent_id: task.agent_id.clone(),
                    job_id: id.to_owned(),
                    started_at_ms,
                },
            );
            let _ = remove_if_present(&live_path);
            state
                .owned
                .session_projection
                .record_session_change(&task.room_id)
        }
        Err(error) => tracing::warn!(%error, "job summary could not record the unreadable result"),
    }
}

fn path_for_body(state: &KernelRuntimeState, id: &str) -> PathBuf {
    state
        .owned
        .config_projection
        .snapshot()
        .private_runtime_state_root()
        .join("jobs")
        .join(format!("{id}.json"))
}

fn modified_ns(metadata: &std::fs::Metadata) -> std::io::Result<String> {
    metadata
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos().to_string())
        .map_err(std::io::Error::other)
}

fn read_header(path: &Path) -> Option<Summary> {
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_SUMMARY_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_SUMMARY_BYTES {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}
