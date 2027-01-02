// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Hot reload: a planned upgrade replaces the kernel program in place on
//! SIGUSR2. The kernel stops as for a planned restart, except that running
//! terminals and running agent turns are handed over instead of ended, and so
//! are the jobs that ended workloads left running (they stay their owners').
//! Then it `exec`s the installed program, keeping its PID, so their processes
//! stay its children and the new program adopts them. Everything else
//! (clients, the relay, idle provider processes) comes back as after any
//! restart.

use crate::config::ListenPort;
use crate::runtime::bounded_process::AsyncBoundedCommandExt as _;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::boundary_types::{
    HeldSettingsSwap, Hold, JobHandover, LoadedHandover, WaitingToolCallHandover, WatchedHandover,
    WatchedProcessTransfer,
};
use crate::room_terminal::{RoomTerminalService, TerminalHandover};

mod job_state_file;
mod read;

use read::{end_unreadable, read_handover, salvage_document, ReadHandover};

/// The handover this program writes and reads. A new program must print this
/// number, or the next one, for `--handover-format` before this one hands
/// over to it.
/// This includes the persisted terminal records used to restore the handed-over PTYs;
/// TerminalScope records cannot restore the earlier session-only records.
///
/// A change an older program cannot read bumps this number by one, and the
/// program that bumps it keeps reading the documents of the release before
/// (`PREVIOUS_HANDOVER_FORMAT`). A field added to a handover shape needs no
/// bump when it has a serde default. `handover_compatibility` in the tests
/// reads the previous release's documents and fails on either slip.
pub const HANDOVER_FORMAT: u32 = 18;
/// The format of the documents the previous release writes, which this one still reads.
pub const PREVIOUS_HANDOVER_FORMAT: u32 = 17;
const HANDOVER_ENV: &str = "CHARIOX_HANDOVER";
const VERIFY_TIMEOUT: Duration = Duration::from_secs(10);

// A part a release did not write is the part's default: the handover of the previous release
// is read whole (the lists and the user-domain access are read separately, part by part).
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Handover {
    format: u32,
    terminals: Vec<TerminalHandover>,
    providers: Vec<ProviderHandover>,
    attachments: Vec<AttachmentHandover>,
    // Jobs that workloads which ended left running stay their owners' (agent or
    // Room terminal): the next program watches them again.
    released_jobs: Vec<crate::runtime::process_resources::ReleasedJobs>,
    // Processes agents watch keep their wakes: the next program supervises the
    // same processes again, from the pipes handed over with them.
    watched: Vec<WatchedHandover>,
    // Local jobs and remote jobs whose output a reader follows. The key keeps its name so the
    // previous release's documents (local jobs only) read whole.
    local_jobs: Vec<JobHandover>,
    // Commands whose admission stopped them for room stay stopped, listed and
    // startable: the next program's admission is told which they are.
    admission: Vec<crate::runtime::process_resources::HeldCommand>,
    // Runs whose end was still not over: the next program finishes them and
    // reaps their leaders, which stay unreaped through the exec.
    pending_ends: Vec<crate::runtime::process_resources::PendingHandover>,
    // Focus and grants list agents' user-domain tools: a provider that listed
    // them must not see its tools change.
    user_domain: LoadedHandover,
    // Provider runs the owner cut off from the gateway: a handed-over run keeps its
    // id and tool token, so the revocation has to survive the swap with it.
    revoked_reach_runs: Vec<String>,
    // Background commands the owner's agents covered, by provider run (row 776): a handed-over
    // run keeps its id, so a command that outlived its shell stays in the run's tree.
    agent_covered: AgentCovered,
    // The agents this worker runs for other kernels: their leases and backing Rooms live in
    // memory only, and the home goes on with the same lease.
    leases: Vec<crate::app::LeaseHandover>,
    // Handed-over processes whose stop failed, each with the tree recorded for it: the next
    // program keeps stopping them and never adopts one (`RETIRING`).
    retiring: Vec<ProviderHandover>,
    // Row 692: waiting blocking card calls (`request_popup`, blocking secret cards, action cards)
    // keep their open MCP HTTP/1.1 connection alive across `exec` so the person's answer reaches
    // the waiting agent after the reload.
    waiting_tool_calls: Vec<WaitingToolCallHandover>,
    // A pipe holding the providers' launch credentials: they stay in memory.
    credentials_fd: Option<i32>,
    // A memory file holding the unlocked Vault keys, so a program update does
    // not lock the Vault again. Keys never reach the handover file.
    vault_fd: Option<i32>,
    // A memory file holding live local UI session cookies, so an open page
    // stays signed in across an in-place kernel restart. Tokens never reach
    // the handover file or disk.
    local_ui_sessions_fd: Option<i32>,
    listeners: BTreeMap<String, i32>,
}

impl Handover {
    fn with_terminals(terminals: Vec<TerminalHandover>) -> Self {
        Self {
            format: HANDOVER_FORMAT,
            terminals,
            providers: Vec::new(),
            attachments: Vec::new(),
            released_jobs: Vec::new(),
            watched: Vec::new(),
            local_jobs: Vec::new(),
            admission: Vec::new(),
            pending_ends: Vec::new(),
            user_domain: Default::default(),
            revoked_reach_runs: Vec::new(),
            agent_covered: AgentCovered::new(),
            leases: Vec::new(),
            retiring: Vec::new(),
            waiting_tool_calls: Vec::new(),
            credentials_fd: None,
            vault_fd: None,
            local_ui_sessions_fd: None,
            listeners: lock(&LISTENERS).clone(),
        }
    }

    /// The descriptors the handover names, which the next program inherits.
    fn inherited_fds(&self) -> Vec<i32> {
        self.terminals
            .iter()
            .map(TerminalHandover::master_fd)
            .chain(self.providers.iter().flat_map(ProviderHandover::fds))
            .chain(self.retiring.iter().flat_map(ProviderHandover::fds))
            .chain(
                self.watched
                    .iter()
                    .flat_map(|watched| watched.fds().iter().copied()),
            )
            .chain(self.local_jobs.iter().flat_map(JobHandover::fds))
            .chain(
                self.waiting_tool_calls
                    .iter()
                    .map(WaitingToolCallHandover::socket_fd),
            )
            .chain(self.credentials_fd)
            .chain(self.vault_fd)
            .chain(self.local_ui_sessions_fd)
            .chain(self.listeners.values().copied())
            .collect()
    }
}

/// A client's attachment to a session: the client resumes its subscription on
/// it after the swap. (`RuntimeAttachment` leaves its owner out of what it
/// serializes for clients.)
#[derive(Debug, Serialize, Deserialize)]
struct AttachmentHandover {
    id: String,
    session_id: String,
    client_id: String,
    capability_level: crate::attachment::ClientCapabilityLevel,
    owner_user_id: String,
}

/// A provider run whose turn was running: the next program adopts it as the
/// same run of the same agent, and the recovered prompt continues it.
#[derive(Serialize, Deserialize)]
pub struct ProviderHandover {
    session_id: String,
    agent_id: Option<String>,
    run_id: String,
    // The running process authenticates its kernel tool calls with it.
    runtime_mcp_auth_token: Option<String>,
    // The run as far as tool calls need it, until a recovered prompt claims the process: the
    // surviving process keeps calling its tools with the token it has (Vault, timers, events).
    // A program older than this field hands none over, and its runs authenticate at the claim.
    #[serde(default)]
    identity: Option<RunIdentity>,
    process: HandedOverProcess,
    // The process tree as the first program that took the process in read it, kept from one stop
    // attempt to the next and across swaps: a process that left the tree since is found by it
    // alone. A program older than this field hands none over; the next one reads it at receive.
    #[serde(default)]
    tree: Option<TreeStop>,
    // Row 637: a Stop landed while this reload was already handing over; the next program retires
    // and ends the process instead of letting a follow-up prompt adopt the stopped turn.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    deferred_stop: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandedOverProcess {
    Claude(Box<crate::provider::ClaudeHandover>),
    /// A Codex app-server keeps its PTY and port; the turn it runs continues.
    Codex {
        pty: crate::pty::PtyHandover,
        turn: Box<crate::provider::CodexHandover>,
    },
    /// An Antigravity ACP child keeps its stdio pipes open across `exec`.
    Antigravity(Box<crate::provider::AntigravityHandover>),
    /// An OpenCode server keeps its PTY and port; the turn it runs continues.
    OpenCode {
        pty: crate::pty::PtyHandover,
        turn: Box<crate::provider::OpenCodeHandover>,
    },
}

impl HandedOverProcess {
    fn adapter_key(&self) -> &'static str {
        match self {
            Self::Claude(_) => crate::provider::CLAUDE.id,
            Self::Codex { .. } => crate::provider::CODEX.id,
            Self::Antigravity(_) => crate::provider::ANTIGRAVITY.id,
            Self::OpenCode { .. } => crate::provider::OPENCODE.id,
        }
    }
}

impl std::fmt::Debug for ProviderHandover {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderHandover")
            .field("session_id", &self.session_id)
            .field("agent_id", &self.agent_id)
            .field("run_id", &self.run_id)
            .field("process", &self.process)
            .finish_non_exhaustive()
    }
}

impl ProviderHandover {
    fn fds(&self) -> Vec<i32> {
        match &self.process {
            HandedOverProcess::Claude(claude) => claude.fds().to_vec(),
            HandedOverProcess::Codex { pty, turn } => vec![pty.master_fd, turn.connection()],
            HandedOverProcess::Antigravity(antigravity) => antigravity.fds().to_vec(),
            HandedOverProcess::OpenCode { pty, .. } => vec![pty.master_fd],
        }
    }

    fn pid(&self) -> u32 {
        match &self.process {
            HandedOverProcess::Claude(claude) => claude.pid(),
            HandedOverProcess::Codex { pty, .. } => pty.pid,
            HandedOverProcess::Antigravity(antigravity) => antigravity.pid(),
            HandedOverProcess::OpenCode { pty, .. } => pty.pid,
        }
    }

    /// Records the process tree as it is now, once: a process that leaves the tree later (its
    /// parent gone, a session of its own) is still the tree's to end.
    fn record_tree(&mut self) -> std::io::Result<&mut TreeStop> {
        let root = self.pid();
        match &mut self.tree {
            Some(tree) => Ok(tree),
            empty => Ok(empty.insert(TreeStop::record(root)?)),
        }
    }
}

/// Records the trees of the providers this program takes in, before anything can leave them.
fn record_received_trees(providers: &mut [ProviderHandover]) {
    for provider in providers {
        if let Err(error) = provider.record_tree() {
            note_for_log(
                true,
                "a handed-over process tree could not be read; its stop reads it then",
                serde_json::json!({ "provider_run_id": provider.run_id, "error": error.to_string() }),
            );
        }
    }
}

/// One child tree of this program being ended: the processes it was recorded with (and any
/// found under them since), and whether the root still has to be reaped. A failed attempt keeps
/// both, so the next one ends exactly what is left.
struct TreeStop {
    root: u32,
    tree: crate::runtime::owned_process_signals::OwnedProcessSignals,
    root_waited: bool,
}

impl TreeStop {
    fn record(root: u32) -> std::io::Result<Self> {
        if root <= 1 {
            return Err(std::io::Error::other(format!("pid {root} names no child")));
        }
        Ok(Self {
            root,
            tree: crate::runtime::owned_process_signals::OwnedProcessSignals::for_pid(root)?,
            root_waited: false,
        })
    }

    /// Kills every process of the tree, then waits until each has exited (by its recorded birth)
    /// and the root is reaped. A signal that fails, a wait that fails or a member still running is
    /// an error.
    fn end(&mut self) -> std::io::Result<()> {
        self.tree.kill_owned_processes()?;
        for _ in 0..50 {
            if !self.root_waited {
                self.root_waited = self.reap_root()?;
            }
            if self.root_waited && !self.tree.has_running_owned_processes()? {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "a process of the tree did not exit after it was killed",
        ))
    }

    /// Whether the root needs no more waiting: reaped now, or no child of this program (reaped
    /// elsewhere), so nothing is left to reap and its end is read from its birth with the rest of
    /// the tree. An interrupted wait is asked again; any other failed wait is an error.
    fn reap_root(&self) -> std::io::Result<bool> {
        loop {
            let mut status = 0;
            // SAFETY: a non-blocking wait on one pid only reports on, or reaps, that child.
            let waited =
                unsafe { libc::waitpid(self.root as libc::pid_t, &mut status, libc::WNOHANG) };
            if waited == self.root as libc::pid_t {
                return Ok(true);
            }
            if waited == 0 {
                return Ok(false);
            }
            let error = std::io::Error::last_os_error();
            match error.raw_os_error() {
                Some(libc::EINTR) => continue,
                Some(libc::ECHILD) => return Ok(true),
                _ => return Err(error),
            }
        }
    }
}

/// A `TreeStop` as a swap carries it: every process recorded with its birth (the identity each
/// signal checks) and whether the root was reaped. The handover is the kernel's own document.
#[derive(Serialize, Deserialize)]
struct RecordedTree {
    processes: crate::runtime::owned_process_signals::ProcessWitness,
    root_waited: bool,
}

impl Serialize for TreeStop {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        RecordedTree {
            processes: self.tree.witness(),
            root_waited: self.root_waited,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for TreeStop {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let recorded = RecordedTree::deserialize(deserializer)?;
        if recorded.processes.pids().any(|pid| pid <= 1) {
            return Err(serde::de::Error::custom(
                "a recorded process tree names a process that is no child",
            ));
        }
        Ok(Self {
            root: recorded.processes.pid(),
            tree: recorded.processes.into_signals(),
            root_waited: recorded.root_waited,
        })
    }
}

/// A handed-over run as its tool calls read it. The run's own serialization leaves out what is
/// kept in memory only; the runtime state tool calls read is carried beside it: whether workflow
/// actions are offered (`workflow_tools_enabled`) and the workflow node whose fresh context the run
/// holds. The other runtime-only fields (resolved account, discovery and substitute markers,
/// settings staleness, sync roots, project environment revision, native checkpoint, last output
/// time) are read at launch, prompt dispatch, settlement and reload, which the claiming run does.
#[derive(Debug, Serialize, Deserialize)]
pub struct RunIdentity {
    run: crate::provider::RuntimeProviderRun,
    #[serde(default)]
    workflow_tools_enabled: bool,
    #[serde(default)]
    workflow_fresh_context_node_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    settings_stale: bool,
}

impl RunIdentity {
    pub fn of(run: &crate::provider::RuntimeProviderRun) -> Self {
        Self {
            run: run.handover_identity(),
            workflow_tools_enabled: run.workflow_tools_enabled(),
            workflow_fresh_context_node_run_id: run
                .workflow_fresh_context_node_run_id()
                .map(str::to_string),
            settings_stale: run.settings_stale(),
        }
    }

    pub fn into_run(self) -> crate::provider::RuntimeProviderRun {
        let mut run = self.run;
        if self.workflow_tools_enabled {
            run.enable_workflow_tools();
        }
        if let Some(node) = self.workflow_fresh_context_node_run_id {
            run.mark_workflow_fresh_context(node);
        }
        if self.settings_stale {
            run.mark_settings_stale();
        }
        run
    }
}

/// How this program was started, to start its successor the same way: the
/// kernel removes secrets from its environment once it has read them.
struct Start {
    program: PathBuf,
    args: Vec<OsString>,
    env: Vec<(OsString, OsString)>,
}

static START: OnceLock<Start> = OnceLock::new();
static RECEIVED_LOCAL_UI_SESSIONS: Mutex<BTreeMap<String, u64>> = Mutex::new(BTreeMap::new());
static RECEIVED_ADMISSION: Mutex<Vec<crate::runtime::process_resources::HeldCommand>> =
    Mutex::new(Vec::new());
static RECEIVED_JOBS: Mutex<Vec<crate::runtime::process_resources::ReleasedJobs>> =
    Mutex::new(Vec::new());
static RECEIVED_PENDING_ENDS: Mutex<Vec<crate::runtime::process_resources::PendingHandover>> =
    Mutex::new(Vec::new());
static RECEIVED_WATCHED: Mutex<Vec<WatchedHandover>> = Mutex::new(Vec::new());
static RECEIVED_JOB_READERS: Mutex<Vec<JobHandover>> = Mutex::new(Vec::new());
static RECEIVED_TERMINALS: Mutex<Vec<TerminalHandover>> = Mutex::new(Vec::new());
static RECEIVED_PROVIDERS: Mutex<Vec<ProviderHandover>> = Mutex::new(Vec::new());
// A retained goal approval remains authoritative while its process and reply
// channel are being adopted, even after its run has been claimed.
static RETAINED_GOAL_APPROVALS: Mutex<BTreeMap<String, crate::provider::NativeApprovalGoal>> =
    Mutex::new(BTreeMap::new());
static RECEIVED_ATTACHMENTS: Mutex<Vec<AttachmentHandover>> = Mutex::new(Vec::new());
static RECEIVED_USER_DOMAIN: Mutex<Option<LoadedHandover>> = Mutex::new(None);
static RECEIVED_REVOKED_REACH_RUNS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static RECEIVED_AGENT_COVERED: Mutex<AgentCovered> = Mutex::new(BTreeMap::new());
static RECEIVED_LEASES: Mutex<Vec<crate::app::LeaseHandover>> = Mutex::new(Vec::new());
static RECEIVED_WAITING_TOOL_CALLS: Mutex<Vec<WaitingToolCallHandover>> = Mutex::new(Vec::new());

type AgentCovered = BTreeMap<String, Vec<crate::runtime::kernel_access::process::ProcessIdentity>>;
// The handed-over runs' tool identities, from the handover until a recovered prompt claims the run:
// their processes are alive and keep calling the kernel's tools with the token they have.
static UNCLAIMED_RUNS: Mutex<BTreeMap<String, crate::provider::RuntimeProviderRun>> =
    Mutex::new(BTreeMap::new());
// Restored leases' runs, by run id, until the leased agent's next provider takes the run or the
// lease goes.
static LEASED_RUNS: Mutex<BTreeMap<String, LeasedRun>> = Mutex::new(BTreeMap::new());

/// A restored lease's run: the provider recovery launches for the agent's turn takes the run id
/// the home names. A Codex or Claude process that went on across the swap is the lease's with it,
/// its descriptors and tool token included: the provider adopts it, the lease's end ends it, and
/// the next swap hands it over with the lease.
struct LeasedRun {
    run: crate::provider::RuntimeProviderRun,
    process: Option<ProviderHandover>,
}
// Handed-over processes whose stop failed (a failed stop may leave one frozen): no launch adopts
// them; a swap hands them over as retirements (`Handover::retiring`), and each next stop, in this
// program or the next, goes on from the tree recorded for them.
static RETIRING: Mutex<Vec<ProviderHandover>> = Mutex::new(Vec::new());
// Claimed by a new run of the same agent, until its runtime adopts the process.
static ADOPTING: Mutex<BTreeMap<String, HandedOverProcess>> = Mutex::new(BTreeMap::new());

fn lock<T>(slot: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    slot.lock().unwrap_or_else(|e| e.into_inner())
}

/// Call before anything reads or removes the environment.
pub fn remember_start() {
    let mut args = std::env::args_os();
    let first = args.next().map(PathBuf::from);
    // The installed path, not the resolved file: an upgrade replaces what it names.
    let Some(program) = first
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::current_exe().ok())
    else {
        return;
    };
    let _ = START.set(Start {
        program,
        args: args.collect(),
        env: std::env::vars_os()
            .filter(|(name, _)| name != HANDOVER_ENV)
            .collect(),
    });
}

/// Reads the handover the previous program left when it started this one.
pub fn receive() {
    let Some(path) = std::env::var_os(HANDOVER_ENV) else {
        return;
    };
    std::env::remove_var(HANDOVER_ENV);
    let body = std::fs::read(&path);
    let _ = std::fs::remove_file(&path);
    let body = body.map_err(|error| error.to_string());
    let read = body
        .as_deref()
        .map_err(Clone::clone)
        .and_then(read_handover);
    let ReadHandover {
        handover,
        unreadable,
    } = match read {
        Ok(read) => read,
        Err(error) => {
            // The old program's listening sockets are open in this one whatever the
            // document says: keep serving on them, or the ports stay taken.
            if let Ok(body) = &body {
                keep_inherited_listeners(body);
                // Exec kept the previous program's children and descriptors whatever the
                // document says: what it names ends as after a restart, and only the
                // listeners stay open.
                let listeners: Vec<i32> = lock(&INHERITED_LISTENERS).values().copied().collect();
                end_unreadable(salvage_document(body), &listeners);
            }
            note_for_log(
                true,
                "the handover could not be read; running terminals end as after a restart",
                serde_json::json!({ "error": error }),
            );
            return;
        }
    };
    end_unreadable(unreadable, &handover.inherited_fds());
    // Children started from here on must not inherit them.
    for terminal in &handover.terminals {
        set_close_on_exec(terminal.master_fd(), true);
    }
    for provider in handover.providers.iter().chain(&handover.retiring) {
        for fd in provider.fds() {
            set_close_on_exec(fd, true);
        }
    }
    for watched in &handover.watched {
        for fd in watched.fds() {
            set_close_on_exec(*fd, true);
        }
    }
    for fd in handover.local_jobs.iter().flat_map(JobHandover::fds) {
        set_close_on_exec(fd, true);
    }
    for call in &handover.waiting_tool_calls {
        set_close_on_exec(call.socket_fd(), true);
    }
    let mut handover = handover;
    if let Some(fd) = handover.credentials_fd {
        receive_credentials(fd, &mut handover.providers);
    }
    if let Some(fd) = handover.vault_fd {
        receive_vault_unlocks(fd);
    }
    if let Some(fd) = handover.local_ui_sessions_fd {
        receive_local_ui_sessions(fd);
    }
    for fd in handover.listeners.values() {
        set_close_on_exec(*fd, true);
    }
    *lock(&INHERITED_LISTENERS) = std::mem::take(&mut handover.listeners);
    // Reading bootstrap environment must not start sampler/watchdog workers.
    // Activate these only after startup finishes consuming the environment.
    *lock(&RECEIVED_ADMISSION) = std::mem::take(&mut handover.admission);
    *lock(&RECEIVED_JOBS) = std::mem::take(&mut handover.released_jobs);
    *lock(&RECEIVED_PENDING_ENDS) = std::mem::take(&mut handover.pending_ends);
    *lock(&RECEIVED_WATCHED) = std::mem::take(&mut handover.watched);
    *lock(&RECEIVED_JOB_READERS) = std::mem::take(&mut handover.local_jobs);
    *lock(&RECEIVED_WAITING_TOOL_CALLS) = std::mem::take(&mut handover.waiting_tool_calls);
    note_for_log(
        false,
        "kernel program replaced in place",
        serde_json::json!({
            "terminals": handover.terminals.len(),
            "provider_runs": handover.providers.iter().map(|p| &p.run_id).collect::<Vec<_>>(),
            "attachments": handover.attachments.len(),
            "leased_agents": handover.leases.len(),
            "retiring_runs": handover.retiring.iter().map(|p| &p.run_id).collect::<Vec<_>>(),
        }),
    );
    receive_agent_covered(&mut handover);
    split_deferred_stop_providers(&mut handover);
    *lock(&UNCLAIMED_RUNS) = handover
        .providers
        .iter_mut()
        .filter_map(|p| {
            p.identity
                .take()
                .map(|identity| (p.run_id.clone(), identity.into_run()))
        })
        .collect();
    *lock(&RECEIVED_TERMINALS) = handover.terminals;
    *lock(&RETAINED_GOAL_APPROVALS) = handover
        .providers
        .iter()
        .filter_map(|provider| {
            let HandedOverProcess::Codex { turn, .. } = &provider.process else {
                return None;
            };
            Some((
                provider.run_id.clone(),
                turn.pending_goal_approval()?.clone(),
            ))
        })
        .collect();
    record_received_trees(&mut handover.providers);
    *lock(&RECEIVED_PROVIDERS) = handover.providers;
    record_received_trees(&mut handover.retiring);
    *lock(&RETIRING) = handover.retiring;
    *lock(&RECEIVED_ATTACHMENTS) = handover.attachments;
    *lock(&RECEIVED_USER_DOMAIN) = Some(handover.user_domain);
    *lock(&RECEIVED_REVOKED_REACH_RUNS) = handover.revoked_reach_runs;
    *lock(&RECEIVED_LEASES) = handover.leases;
}

// What `receive` has to say: the logger starts after it, so it is written once the logger is up.
static RECEIVE_NOTES: Mutex<Vec<(bool, &'static str, serde_json::Value)>> = Mutex::new(Vec::new());

pub fn note_for_log(error: bool, message: &'static str, fields: serde_json::Value) {
    lock(&RECEIVE_NOTES).push((error, message, fields));
}

fn write_received_notes() {
    for (error, message, fields) in std::mem::take(&mut *lock(&RECEIVE_NOTES)) {
        if error {
            crate::logging::error_with_fields("hot_reload.receive", message, fields);
        } else {
            crate::logging::info_with_fields("hot_reload.receive", message, fields);
        }
    }
}

/// The listening sockets a document that could not be read still names, as far as it can be
/// parsed at all.
fn keep_inherited_listeners(body: &[u8]) {
    let listeners = serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|document| document.get("listeners").cloned())
        .and_then(|listeners| serde_json::from_value::<BTreeMap<String, i32>>(listeners).ok());
    let Some(listeners) = listeners else {
        return;
    };
    for fd in listeners.values() {
        set_close_on_exec(*fd, true);
    }
    *lock(&INHERITED_LISTENERS) = listeners;
}

/// Start inherited watches after environment bootstrap, inside the runtime.
pub fn adopt_received_processes() {
    write_received_notes();
    let held = std::mem::take(&mut *lock(&RECEIVED_ADMISSION));
    let jobs = std::mem::take(&mut *lock(&RECEIVED_JOBS));
    // Admission must precede the first watch sample.
    crate::runtime::process_resources::adopt_admission(held);
    crate::runtime::process_resources::adopt_released(jobs);
    crate::runtime::process_resources::adopt_pending(std::mem::take(&mut *lock(
        &RECEIVED_PENDING_ENDS,
    )));
}

/// The watched processes the previous program handed over, once.
pub fn take_watched() -> Vec<WatchedHandover> {
    std::mem::take(&mut *lock(&RECEIVED_WATCHED))
}

pub fn take_terminals() -> Vec<TerminalHandover> {
    std::mem::take(&mut *lock(&RECEIVED_TERMINALS))
}

pub fn take_attachments() -> Vec<crate::attachment::RuntimeAttachment> {
    std::mem::take(&mut *lock(&RECEIVED_ATTACHMENTS))
        .into_iter()
        .map(|a| {
            crate::attachment::RuntimeAttachment::new(
                a.id,
                a.session_id,
                a.client_id,
                a.capability_level,
                a.owner_user_id,
            )
        })
        .collect()
}

/// Row 1900: accounts became one at this start. A run that worked on through the restart
/// acts for its agent's owner before a recovered prompt claims it, and so do its clients.
pub fn handed_over_things_change_owner(accounts: &[String], owner: &str) {
    for run in lock(&UNCLAIMED_RUNS).values_mut() {
        if accounts.iter().any(|old| old == run.owner_user_id()) {
            run.follow_joined_account(owner);
        }
    }
    for attachment in lock(&RECEIVED_ATTACHMENTS).iter_mut() {
        if accounts.contains(&attachment.owner_user_id) {
            attachment.owner_user_id = owner.into();
        }
    }
}

/// The leased agents the previous program handed over, once.
pub fn take_leases() -> Vec<crate::app::LeaseHandover> {
    std::mem::take(&mut *lock(&RECEIVED_LEASES))
}

pub fn has_received_handover() -> bool {
    lock(&RECEIVED_USER_DOMAIN).is_some()
}

pub fn take_user_domain() -> Option<LoadedHandover> {
    lock(&RECEIVED_USER_DOMAIN).take()
}

/// Keeps the covers of the runs this program adopts whose commands still run: the same
/// process by birth identity, which an exec keeps.
fn receive_agent_covered(handover: &mut Handover) {
    let mut covered = std::mem::take(&mut handover.agent_covered);
    covered.retain(|run_id, processes| {
        processes.retain(|process| {
            crate::runtime::kernel_access::process::inspect(process.pid)
                .is_ok_and(|(current, _)| current.same_process(process))
        });
        !processes.is_empty()
            && handover
                .providers
                .iter()
                .any(|provider| &provider.run_id == run_id)
    });
    *lock(&RECEIVED_AGENT_COVERED) = covered;
}

pub fn take_agent_covered() -> AgentCovered {
    std::mem::take(&mut *lock(&RECEIVED_AGENT_COVERED))
}

pub fn take_revoked_reach_runs() -> std::collections::HashSet<String> {
    std::mem::take(&mut *lock(&RECEIVED_REVOKED_REACH_RUNS))
        .into_iter()
        .collect()
}

// Listening sockets stay open across the swap: a connection that arrives
// meanwhile waits in the backlog for the new program instead of being refused.
static LISTENERS: Mutex<BTreeMap<String, i32>> = Mutex::new(BTreeMap::new());
static INHERITED_LISTENERS: Mutex<BTreeMap<String, i32>> = Mutex::new(BTreeMap::new());

/// The listener named `name`: the one the previous program listened on when
/// it has the same address, else a new one.
pub fn tcp_listener(
    name: &str,
    host: &str,
    port: ListenPort,
) -> std::io::Result<std::net::TcpListener> {
    use std::os::fd::{AsRawFd, FromRawFd};
    let same_host = |listener: &std::net::TcpListener| {
        listener.local_addr().is_ok_and(|address| {
            host.parse::<std::net::IpAddr>()
                .map_or(true, |ip| ip == address.ip())
        })
    };
    let same = |listener: &std::net::TcpListener| match port {
        ListenPort::Exact(port) => {
            same_host(listener) && listener.local_addr().is_ok_and(|a| a.port() == port)
        }
        // Providers of the previous program hold the port it got, whichever it is.
        ListenPort::PreferredElseAny(_) => same_host(listener),
    };
    // The kept copy holds the port, so binding it again here would fail.
    let kept = lock(&LISTENERS).get(name).and_then(|fd| {
        let copy = unsafe { libc::fcntl(*fd, libc::F_DUPFD_CLOEXEC, 3) };
        // SAFETY: a new descriptor of the kept listener, owned here.
        (copy >= 0).then(|| unsafe { std::net::TcpListener::from_raw_fd(copy) })
    });
    let inherited = || {
        lock(&INHERITED_LISTENERS).remove(name).map(|fd| {
            // SAFETY: the previous program named this fd for this listener alone.
            unsafe { std::net::TcpListener::from_raw_fd(fd) }
        })
    };
    // A kept listener answers only for the port it was bound to: with a
    // preferred port, a second bind in this process is another endpoint.
    let kept = kept.filter(|listener| matches!(port, ListenPort::Exact(_)) && same(listener));
    let listener = match kept.or_else(|| inherited().filter(same)) {
        Some(listener) => listener,
        None => match port {
            ListenPort::Exact(port) => std::net::TcpListener::bind((host, port))?,
            ListenPort::PreferredElseAny(port) => match std::net::TcpListener::bind((host, port)) {
                Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                    std::net::TcpListener::bind((host, 0))?
                }
                bound => bound?,
            },
        },
    };
    let kept = unsafe { libc::fcntl(listener.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
    if kept >= 0 {
        if let Some(previous) = lock(&LISTENERS).insert(name.to_string(), kept) {
            unsafe { libc::close(previous) };
        }
    }
    Ok(listener)
}

fn receive_credentials(fd: i32, providers: &mut [ProviderHandover]) {
    use std::io::Read;
    use std::os::fd::FromRawFd;
    // SAFETY: the previous program named this file for this handover alone.
    let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
    let mut body = zeroize::Zeroizing::new(Vec::new());
    if file.read_to_end(&mut body).is_err() {
        return;
    }
    let Ok(mut runs) = serde_json::from_slice::<BTreeMap<String, BTreeMap<String, String>>>(&body)
    else {
        return;
    };
    for provider in providers {
        let mut credentials = crate::provider::ProviderCredentialEnvironment::default();
        for (name, value) in runs.remove(&provider.run_id).unwrap_or_default() {
            credentials.insert(name, zeroize::Zeroizing::new(value));
        }
        match &mut provider.process {
            HandedOverProcess::Claude(claude) => claude.set_credentials(credentials),
            HandedOverProcess::OpenCode { turn, .. } => turn.set_credentials(credentials),
            HandedOverProcess::Codex { .. } | HandedOverProcess::Antigravity(_) => {}
        }
    }
}

/// Reads the Vault unlocks the previous program left and closes the
/// descriptor: it is read once. A Vault that cannot be restored stays locked.
fn receive_vault_unlocks(fd: i32) {
    use std::io::Read;
    use std::os::fd::FromRawFd;
    // SAFETY: the previous program named this file for this handover alone.
    let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
    let mut body = zeroize::Zeroizing::new(Vec::new());
    let restored = match file.read_to_end(&mut body) {
        Ok(_) => crate::secret::adopt_vault_unlocks(&body)
            .map(drop)
            .map_err(|error| error.to_string()),
        Err(error) => Err(error.to_string()),
    };
    if let Err(error) = restored {
        crate::logging::error_with_fields(
            "hot_reload.receive",
            "the Vault unlocks could not be restored; the Vault stays locked",
            serde_json::json!({ "error": error }),
        );
    }
}

/// Hands the Vault's unlocked keys to the next program in a descriptor it
/// inherits, or none when the Vault is locked.
fn send_vault_unlocks() -> std::io::Result<Option<i32>> {
    let body = crate::secret::hand_over_vault_unlocks().map_err(std::io::Error::other)?;
    if body.is_empty() {
        return Ok(None);
    }
    memory_file_for_next_program(c"chariox-handover-vault", &body).map(Some)
}

/// Stages live local UI session cookies for the kernel that replaces this one.
/// Ignored when no hot reload is prepared, so crashes and normal stops never
/// hand sessions over.
pub fn stage_local_ui_sessions(sessions: &BTreeMap<String, u64>) {
    let mut guard = lock(&PREPARED);
    let Some(prepared) = guard.as_mut() else {
        return;
    };
    if sessions.is_empty() {
        prepared.local_ui_sessions = None;
        return;
    }
    match serde_json::to_vec(sessions) {
        Ok(body) => {
            prepared.local_ui_sessions = Some(zeroize::Zeroizing::new(body));
        }
        Err(error) => {
            crate::logging::error_with_fields(
                "hot_reload",
                "the local UI sessions could not be serialized for handover",
                serde_json::json!({ "error": error.to_string() }),
            );
        }
    }
}

/// Takes the live local UI sessions handed over by the previous kernel, if any.
pub fn take_local_ui_sessions() -> BTreeMap<String, u64> {
    std::mem::take(&mut *lock(&RECEIVED_LOCAL_UI_SESSIONS))
}

/// Reads the local UI sessions the previous program left and closes the
/// descriptor: it is read once. Corrupt data is ignored safely.
fn receive_local_ui_sessions(fd: i32) {
    use std::io::Read;
    // SAFETY: the previous program named this memory file for this handover alone.
    let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
    let mut body = zeroize::Zeroizing::new(Vec::new());
    let restored = match file.read_to_end(&mut body) {
        Ok(_) => serde_json::from_slice::<BTreeMap<String, u64>>(&body)
            .map(|sessions| {
                *lock(&RECEIVED_LOCAL_UI_SESSIONS) = sessions;
            })
            .map_err(|error| error.to_string()),
        Err(error) => Err(error.to_string()),
    };
    if let Err(error) = restored {
        crate::logging::error_with_fields(
            "hot_reload.receive",
            "the local UI sessions could not be restored; open pages will sign in again",
            serde_json::json!({ "error": error }),
        );
    }
}

/// Hands live local UI sessions to the next program in an in-memory descriptor
/// it inherits, or none when there are no sessions to keep.
fn send_local_ui_sessions(
    body: Option<zeroize::Zeroizing<Vec<u8>>>,
) -> std::io::Result<Option<i32>> {
    let Some(body) = body else {
        return Ok(None);
    };
    if body.is_empty() {
        return Ok(None);
    }
    memory_file_for_next_program(c"chariox-handover-local-ui", &body).map(Some)
}

/// Hands the providers' credentials to the next program in a descriptor it
/// inherits. Nothing reads it before `exec`, so writing must never wait for a
/// reader.
fn send_credentials(providers: &[ProviderHandover]) -> std::io::Result<Option<i32>> {
    if providers.is_empty() {
        return Ok(None);
    }
    let runs: BTreeMap<&str, BTreeMap<&str, &str>> = providers
        .iter()
        .filter_map(|p| match &p.process {
            HandedOverProcess::Claude(claude) => {
                Some((p.run_id.as_str(), claude.credentials().iter().collect()))
            }
            HandedOverProcess::OpenCode { turn, .. } => {
                Some((p.run_id.as_str(), turn.credentials().iter().collect()))
            }
            HandedOverProcess::Codex { .. } | HandedOverProcess::Antigravity(_) => None,
        })
        .collect();
    let body = zeroize::Zeroizing::new(serde_json::to_vec(&runs)?);
    memory_file_for_next_program(c"chariox-handover-credentials", &body).map(Some)
}

/// A file only in memory, of any size, read from its start. It carries keys
/// and credentials: it is never a path on disk.
#[cfg(target_os = "linux")]
fn memory_file_for_next_program(name: &std::ffi::CStr, body: &[u8]) -> std::io::Result<i32> {
    use std::io::{Seek, Write};
    use std::os::fd::{FromRawFd, IntoRawFd};
    let fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the descriptor was just created here.
    let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
    file.write_all(body)?;
    file.rewind()?;
    Ok(file.into_raw_fd())
}

/// Without memory-only files: a pipe, which must hold the whole body since
/// nothing reads it before `exec`. A larger body fails the hot reload instead
/// of waiting for ever.
#[cfg(not(target_os = "linux"))]
fn memory_file_for_next_program(_name: &std::ffi::CStr, body: &[u8]) -> std::io::Result<i32> {
    use std::io::Write;
    use std::os::fd::{FromRawFd, IntoRawFd};
    const PIPE_CAPACITY: usize = 16 << 10;
    if body.len() > PIPE_CAPACITY {
        return Err(std::io::Error::other(format!(
            "{} bytes for the next program do not fit a pipe",
            body.len()
        )));
    }
    let mut fds = [0; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    for fd in fds {
        set_close_on_exec(fd, true);
    }
    // SAFETY: both ends were just created here.
    let (read, mut write) = unsafe {
        (
            std::fs::File::from_raw_fd(fds[0]),
            std::fs::File::from_raw_fd(fds[1]),
        )
    };
    write.write_all(body)?;
    drop(write);
    Ok(read.into_raw_fd())
}

/// The launch credentials of the agent's handed-over turn: its launch needs no
/// Vault, which may be locked in this program.
pub fn handed_over_credentials(
    session_id: &str,
    agent_id: Option<&str>,
) -> Option<crate::provider::ProviderCredentialEnvironment> {
    find_handed_over(|p| {
        if p.session_id != session_id || p.agent_id.as_deref() != agent_id {
            return None;
        }
        match &p.process {
            HandedOverProcess::Claude(claude) => Some(claude.credentials().clone()),
            // The app-server / ACP / OpenCode server keeps the login it runs with;
            // the launch only reconnects to it.
            HandedOverProcess::Codex { .. }
            | HandedOverProcess::Antigravity(_)
            | HandedOverProcess::OpenCode { .. } => None,
        }
    })
}

/// The first answer `find` gives for a handed-over process no provider has adopted yet: one no
/// lease holds, else one a restored lease holds.
fn find_handed_over<T>(find: impl Fn(&ProviderHandover) -> Option<T>) -> Option<T> {
    let received = lock(&RECEIVED_PROVIDERS).iter().find_map(&find);
    received.or_else(|| {
        lock(&LEASED_RUNS)
            .values()
            .filter_map(|leased| leased.process.as_ref())
            .find_map(find)
    })
}

/// Whether the agent's turn kept running across the hot reload.
pub fn provider_handed_over(session_id: &str, agent_id: &str) -> bool {
    find_handed_over(|p| {
        (p.session_id == session_id && p.agent_id.as_deref() == Some(agent_id)).then_some(())
    })
    .is_some()
}

pub fn handed_over_goal_approval(
    session_id: &str,
    agent_id: &str,
) -> Option<(String, crate::provider::NativeApprovalGoal)> {
    find_handed_over(|provider| {
        if provider.session_id != session_id || provider.agent_id.as_deref() != Some(agent_id) {
            return None;
        }
        let HandedOverProcess::Codex { turn, .. } = &provider.process else {
            return None;
        };
        Some((
            provider.run_id.clone(),
            turn.pending_goal_approval()?.clone(),
        ))
    })
}

pub fn retained_goal_approval(run_id: &str) -> Option<crate::provider::NativeApprovalGoal> {
    lock(&RETAINED_GOAL_APPROVALS).get(run_id).cloned()
}

pub fn release_retained_goal_approval(run_id: &str) {
    lock(&RETAINED_GOAL_APPROVALS).remove(run_id);
}

pub fn handed_over_run_id(
    session_id: &str,
    agent_id: Option<&str>,
    adapter_key: &str,
) -> Option<String> {
    find_handed_over(|p| {
        (p.session_id == session_id
            && p.agent_id.as_deref() == agent_id
            && p.process.adapter_key() == adapter_key)
            .then(|| p.run_id.clone())
    })
}

/// The handed-over runs no recovered prompt has claimed yet that hold this tool token: their
/// processes are alive and keep calling the kernel's tools, so the token must keep working.
pub fn unclaimed_runs_for_token(token: &str) -> Vec<crate::provider::RuntimeProviderRun> {
    let mut runs: Vec<_> = lock(&UNCLAIMED_RUNS)
        .values()
        .filter(|run| run.runtime_mcp_auth_token() == Some(token))
        .cloned()
        .collect();
    runs.extend(
        lock(&LEASED_RUNS)
            .values()
            .filter(|leased| {
                leased.process.is_some() && leased.run.runtime_mcp_auth_token() == Some(token)
            })
            .map(|leased| leased.run.clone()),
    );
    runs
}

/// The handed-over run of an agent that no recovered prompt has claimed yet: until then it is the
/// agent's current run, the one its event tools (timers, waits, inbox) name.
pub fn unclaimed_run_for_agent(
    session_id: &str,
    agent_id: &str,
) -> Option<crate::provider::RuntimeProviderRun> {
    let is_agents = |run: &crate::provider::RuntimeProviderRun| {
        run.session_id() == session_id && run.agent_instance_id() == Some(agent_id)
    };
    let unclaimed = lock(&UNCLAIMED_RUNS)
        .values()
        .find(|run| is_agents(run))
        .cloned();
    unclaimed.or_else(|| {
        lock(&LEASED_RUNS)
            .values()
            .find(|leased| leased.process.is_some() && is_agents(&leased.run))
            .map(|leased| leased.run.clone())
    })
}

/// A restored lease takes its agent's run at once, with the process that went on across the swap
/// for the agent: from now on the process is the lease's (see `LeasedRun`). Without one, the
/// agent's next provider takes the run's id, and until then no other run does.
pub fn restore_leased_run(
    session_id: &str,
    agent_id: &str,
    run: Option<crate::provider::RuntimeProviderRun>,
) {
    let process = {
        let mut received = lock(&RECEIVED_PROVIDERS);
        received
            .iter()
            .position(|p| p.session_id == session_id && p.agent_id.as_deref() == Some(agent_id))
            .map(|index| received.remove(index))
    };
    let run = match &process {
        Some(provider) => lock(&UNCLAIMED_RUNS)
            .remove(&provider.run_id)
            .or(run)
            .filter(|run| run.id() == provider.run_id),
        None => run,
    };
    match (run, process) {
        (Some(run), process) => {
            lock(&LEASED_RUNS).insert(run.id().to_string(), LeasedRun { run, process });
        }
        // A release that handed over no run with its process: recovery claims it as before.
        (None, Some(provider)) => lock(&RECEIVED_PROVIDERS).push(provider),
        (None, None) => {}
    }
}

/// The restored lease's run of the agent that no provider has taken yet: its launch settings are
/// the ones the turn's provider starts with, and the next swap hands it over with the lease.
pub fn reserved_leased_run_for_agent(
    session_id: &str,
    agent_id: &str,
) -> Option<crate::provider::RuntimeProviderRun> {
    lock(&LEASED_RUNS)
        .values()
        .find(|leased| {
            leased.run.session_id() == session_id
                && leased.run.agent_instance_id() == Some(agent_id)
        })
        .map(|leased| leased.run.clone())
}

/// The run as the next program reads it from the handover: through the serialized form.
#[cfg(any(test, feature = "test-support"))]
pub fn run_after_handover_for_tests(
    run: &crate::provider::RuntimeProviderRun,
) -> crate::provider::RuntimeProviderRun {
    let body = serde_json::to_vec(&RunIdentity::of(run)).unwrap();
    serde_json::from_slice::<RunIdentity>(&body)
        .unwrap()
        .into_run()
}

#[cfg(any(test, feature = "test-support"))]
pub fn hold_unclaimed_run_for_tests(run: crate::provider::RuntimeProviderRun) {
    lock(&UNCLAIMED_RUNS).insert(run.id().to_string(), run);
}

#[cfg(any(test, feature = "test-support"))]
pub fn forget_unclaimed_run_for_test(run_id: &str) {
    lock(&UNCLAIMED_RUNS).remove(run_id);
}

/// A new run of the agent takes the handed-over run's id and tool token, and
/// its runtime adopts the process instead of starting one.
pub fn claim_provider_run(
    session_id: &str,
    agent_id: Option<&str>,
    adapter_key: &str,
) -> Option<(String, Option<String>, bool)> {
    let matches = |p: &ProviderHandover| {
        p.session_id == session_id
            && p.agent_id.as_deref() == agent_id
            && p.process.adapter_key() == adapter_key
    };
    let received = {
        let mut providers = lock(&RECEIVED_PROVIDERS);
        let index = providers.iter().position(&matches);
        index.map(|index| providers.remove(index))
    };
    let (provider, unclaimed_run) = match received {
        Some(provider) => {
            let run = lock(&UNCLAIMED_RUNS).remove(&provider.run_id);
            (provider, run)
        }
        // A restored lease's process: the lease's run goes with it.
        None => {
            let mut leased = lock(&LEASED_RUNS);
            let run_id = leased
                .iter()
                .find(|(_, leased)| leased.process.as_ref().is_some_and(matches))?
                .0
                .clone();
            let entry = leased.remove(&run_id)?;
            (entry.process?, Some(entry.run))
        }
    };
    let settings_stale = unclaimed_run
        .as_ref()
        .is_some_and(crate::provider::RuntimeProviderRun::settings_stale);
    lock(&ADOPTING).insert(provider.run_id.clone(), provider.process);
    Some((
        provider.run_id,
        provider.runtime_mcp_auth_token,
        settings_stale,
    ))
}

pub fn take_claude(run_id: &str) -> Option<crate::provider::ClaudeHandover> {
    let mut adopting = lock(&ADOPTING);
    match adopting.remove(run_id)? {
        HandedOverProcess::Claude(claude) => Some(*claude),
        other => {
            adopting.insert(run_id.to_string(), other);
            None
        }
    }
}

/// A handed-over Claude turn this program adopts for `run_id`, as after a claim.
#[cfg(any(test, feature = "test-support"))]
pub fn adopt_claude_for_tests(run_id: &str, claude: crate::provider::ClaudeHandover) {
    lock(&ADOPTING).insert(
        run_id.to_string(),
        HandedOverProcess::Claude(Box::new(claude)),
    );
}

/// The PTY of a claimed run's handed-over provider server, to adopt instead
/// of starting a new one.
pub fn adopting_pty(run_id: &str) -> Option<crate::pty::PtyHandover> {
    match lock(&ADOPTING).get(run_id)? {
        HandedOverProcess::Codex { pty, .. } | HandedOverProcess::OpenCode { pty, .. } => {
            Some(pty.clone())
        }
        HandedOverProcess::Claude(_) | HandedOverProcess::Antigravity(_) => None,
    }
}

/// The directory of the claimed run's handed-over Claude process's hook files: its hooks write
/// and read these, whatever the next program planned for the run.
pub fn adopting_claude_hook_files_root(run_id: &str) -> Option<PathBuf> {
    match lock(&ADOPTING).get(run_id)? {
        HandedOverProcess::Claude(claude) => claude.hook_files_root(),
        HandedOverProcess::Codex { .. }
        | HandedOverProcess::Antigravity(_)
        | HandedOverProcess::OpenCode { .. } => None,
    }
}

/// The address the claimed run's handed-over Codex or OpenCode server listens on.
pub fn adopting_codex_endpoint(run_id: &str) -> Option<String> {
    match lock(&ADOPTING).get(run_id)? {
        HandedOverProcess::Codex { turn, .. } => Some(turn.endpoint().to_string()),
        HandedOverProcess::OpenCode { turn, .. } => Some(turn.base_url().to_string()),
        HandedOverProcess::Claude(_) | HandedOverProcess::Antigravity(_) => None,
    }
}

pub fn take_codex(run_id: &str) -> Option<crate::provider::CodexHandover> {
    let mut adopting = lock(&ADOPTING);
    match adopting.remove(run_id)? {
        HandedOverProcess::Codex { turn, .. } => Some(*turn),
        other => {
            adopting.insert(run_id.to_string(), other);
            None
        }
    }
}

pub fn take_antigravity(run_id: &str) -> Option<crate::provider::AntigravityHandover> {
    let mut adopting = lock(&ADOPTING);
    match adopting.remove(run_id)? {
        HandedOverProcess::Antigravity(antigravity) => Some(*antigravity),
        other => {
            adopting.insert(run_id.to_string(), other);
            None
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn adopt_antigravity_for_tests(
    run_id: &str,
    antigravity: crate::provider::AntigravityHandover,
) {
    lock(&ADOPTING).insert(
        run_id.to_string(),
        HandedOverProcess::Antigravity(Box::new(antigravity)),
    );
}

pub fn take_opencode(run_id: &str) -> Option<crate::provider::OpenCodeHandover> {
    let mut adopting = lock(&ADOPTING);
    match adopting.remove(run_id)? {
        HandedOverProcess::OpenCode { turn, .. } => Some(*turn),
        other => {
            adopting.insert(run_id.to_string(), other);
            None
        }
    }
}

/// Takes the turn over as the next program does, and returns what the handover file said.
#[cfg(any(test, feature = "test-support"))]
pub fn adopt_opencode_for_tests(run_id: &str, turn: crate::provider::OpenCodeHandover) -> String {
    let sent = [ProviderHandover {
        session_id: String::new(),
        agent_id: None,
        run_id: run_id.to_string(),
        runtime_mcp_auth_token: None,
        identity: None,
        process: HandedOverProcess::OpenCode {
            pty: crate::pty::PtyHandover {
                master_fd: -1,
                pid: 0,
                process_group: None,
                cgroup: None,
                agent: None,
                submissions: Default::default(),
            },
            turn: Box::new(turn),
        },
        tree: None,
        deferred_stop: false,
    }];
    let credentials = send_credentials(&sent).unwrap();
    let file = serde_json::to_string(&sent).unwrap();
    let mut received: Vec<ProviderHandover> = serde_json::from_str(&file).unwrap();
    receive_credentials(credentials.unwrap(), &mut received);
    let received = received.remove(0);
    lock(&ADOPTING).insert(received.run_id, received.process);
    file
}

/// A new run of a leased agent takes its reserved run's id: the home names it. A run whose
/// process went over is taken with its process (`claim_provider_run`).
pub fn claim_leased_run(
    session_id: &str,
    agent_id: Option<&str>,
    adapter_key: &str,
) -> Option<String> {
    let mut reserved = lock(&LEASED_RUNS);
    let run_id = reserved
        .values()
        .find(|leased| {
            leased.process.is_none()
                && leased.run.session_id() == session_id
                && leased.run.agent_instance_id() == agent_id
                && leased.run.adapter_key() == adapter_key
        })?
        .run
        .id()
        .to_string();
    reserved.remove(&run_id);
    Some(run_id)
}

/// The lease went: its run is no one's, and the process the lease held ends with it. A process
/// that does not stop stays retiring; the lease's next release stops it again.
pub fn release_leased_run(session_id: &str, agent_id: &str) -> std::io::Result<()> {
    let is_agents =
        |session: &str, agent: Option<&str>| session == session_id && agent == Some(agent_id);
    let processes: Vec<_> = {
        let mut leased = lock(&LEASED_RUNS);
        let run_ids: Vec<String> = leased
            .iter()
            .filter(|(_, held)| is_agents(held.run.session_id(), held.run.agent_instance_id()))
            .map(|(run_id, _)| run_id.clone())
            .collect();
        run_ids
            .iter()
            .filter_map(|run_id| leased.remove(run_id)?.process)
            .collect()
    };
    lock(&RETIRING).extend(processes.into_iter().inspect(|provider| {
        release_retained_goal_approval(&provider.run_id);
    }));
    end_retiring(
        |provider| is_agents(&provider.session_id, provider.agent_id.as_deref()),
        "a released lease's handed-over agent turn ends with it",
    )
}

/// Row 637: records a Stop that landed on a provider run while a hot reload is already handing
/// over so the replacement kernel retires and stops the process instead of adopting it.
pub fn note_deferred_stop(run_id: &str) {
    lock(&DEFERRED_STOP_RUNS).insert(run_id.to_string());
}

fn take_deferred_stop(run_id: &str) -> bool {
    lock(&DEFERRED_STOP_RUNS).remove(run_id)
}

fn split_deferred_stop_providers(handover: &mut Handover) {
    let mut live = Vec::with_capacity(handover.providers.len());
    for provider in std::mem::take(&mut handover.providers) {
        if provider.deferred_stop {
            release_retained_goal_approval(&provider.run_id);
            handover.retiring.push(provider);
        } else {
            live.push(provider);
        }
    }
    handover.providers = live;
}

/// Row 637: ends any handed-over provider run belonging to a `Cancelling` prompt before restart
/// recovery releases the prompt and promotes any queued follow-up turn.
pub fn end_cancelled_provider_run(session_id: &str, agent_id: &str) {
    let is_agents =
        |session: &str, agent: Option<&str>| session == session_id && agent == Some(agent_id);
    let mut to_retire = Vec::new();
    {
        let mut received = lock(&RECEIVED_PROVIDERS);
        let mut unclaimed = lock(&UNCLAIMED_RUNS);
        let mut kept = Vec::with_capacity(received.len());
        for provider in std::mem::take(&mut *received) {
            if is_agents(&provider.session_id, provider.agent_id.as_deref()) {
                unclaimed.remove(&provider.run_id);
                release_retained_goal_approval(&provider.run_id);
                to_retire.push(provider);
            } else {
                kept.push(provider);
            }
        }
        *received = kept;
    }
    {
        let mut leased = lock(&LEASED_RUNS);
        for held in leased.values_mut() {
            if is_agents(held.run.session_id(), held.run.agent_instance_id()) {
                if let Some(provider) = held.process.take() {
                    release_retained_goal_approval(&provider.run_id);
                    to_retire.push(provider);
                }
            }
        }
    }
    if !to_retire.is_empty() {
        lock(&RETIRING).extend(to_retire);
    }
    let _ = end_retiring(
        |provider| is_agents(&provider.session_id, provider.agent_id.as_deref()),
        "a cancelled turn's handed-over provider ends on recovery",
    );
}

static DEFERRED_STOP_RUNS: Mutex<std::collections::BTreeSet<String>> =
    Mutex::new(std::collections::BTreeSet::new());

/// Stops the retiring processes `which` picks once more; the ones that end are gone. Err: one did
/// not end, and it stays retiring.
fn end_retiring(
    which: impl Fn(&ProviderHandover) -> bool,
    reason: &'static str,
) -> std::io::Result<()> {
    let mut retiring = lock(&RETIRING);
    let mut failed = Ok(());
    for mut provider in std::mem::take(&mut *retiring) {
        if !which(&provider) {
            retiring.push(provider);
            continue;
        }
        match end_handed_over(&mut provider, reason) {
            Ok(()) => close_handed_over_fds(&provider),
            Err(error) => {
                warn_child_left_running(provider.pid(), &error);
                if failed.is_ok() {
                    failed = Err(error);
                }
                retiring.push(provider);
            }
        }
    }
    failed
}

/// A handed-over process whose stop failed retires: it is no run's provider any more.
fn retire(provider: ProviderHandover, error: &std::io::Error) {
    warn_child_left_running(provider.pid(), error);
    release_retained_goal_approval(&provider.run_id);
    lock(&RETIRING).push(provider);
}

/// The retiring processes go over to the next program, which keeps stopping them.
fn hand_over_retiring(handover: &mut Handover) {
    handover.retiring.append(&mut lock(&RETIRING));
}

/// New runs must not take a handed-over run's id.
pub fn is_handed_over_run(run_id: &str) -> bool {
    lock(&RECEIVED_PROVIDERS).iter().any(|p| p.run_id == run_id)
        || lock(&RETIRING).iter().any(|p| p.run_id == run_id)
        || lock(&ADOPTING).contains_key(run_id)
        || lock(&LEASED_RUNS).contains_key(run_id)
}

/// A swap before recovery claimed what the previous one handed over hands it over again, as it
/// came: the process with its descriptors, its tool token and its run. A restored lease's process
/// is not here: it goes over with its lease (`hand_over_leases`).
fn hand_over_unclaimed_providers(handover: &mut Handover) {
    let mut received = lock(&RECEIVED_PROVIDERS);
    let mut unclaimed = lock(&UNCLAIMED_RUNS);
    for mut provider in std::mem::take(&mut *received) {
        if provider.identity.is_none() {
            provider.identity = unclaimed
                .remove(&provider.run_id)
                .map(|run| RunIdentity::of(&run));
        }
        handover.providers.push(provider);
    }
}

/// Whether `run_id` belongs to a handed-over provider run of `agent_id` in `session_id` that is
/// still awaiting restart-recovery claim or adoption.
pub fn is_handed_over_run_for_agent(run_id: &str, session_id: &str, agent_id: &str) -> bool {
    lock(&RECEIVED_PROVIDERS).iter().any(|p| {
        p.run_id == run_id && p.session_id == session_id && p.agent_id.as_deref() == Some(agent_id)
    }) || lock(&UNCLAIMED_RUNS).get(run_id).is_some_and(|run| {
        run.session_id() == session_id && run.agent_instance_id() == Some(agent_id)
    }) || lock(&ADOPTING).contains_key(run_id)
}

/// Ends handed-over turns no recovered prompt claimed, as a restart would have, and stops the
/// retiring processes once more. A restored lease keeps its run for the agent's next turn.
pub fn end_unclaimed_providers() {
    const NOT_RESUMED: &str =
        "a handed-over agent turn was not resumed; ending it as after a restart";
    // One that still does not end is logged where its stop fails and stays retiring, for its
    // lease's release or the next program.
    let _ = end_retiring(|_| true, "a retiring handed-over process is stopped again");
    let unclaimed = std::mem::take(&mut *lock(&RECEIVED_PROVIDERS));
    lock(&UNCLAIMED_RUNS).clear();
    for mut provider in unclaimed {
        match end_handed_over(&mut provider, NOT_RESUMED) {
            Ok(()) => forget_handed_over(provider),
            Err(error) => retire(provider, &error),
        }
    }
    // A lease's process that does not stop retires: the lease keeps its run for the agent's next
    // provider, and its release stops the process again.
    for held in lock(&LEASED_RUNS).values_mut() {
        let Some(mut provider) = held.process.take() else {
            continue;
        };
        match end_handed_over(&mut provider, NOT_RESUMED) {
            Ok(()) => forget_handed_over(provider),
            Err(error) => retire(provider, &error),
        }
    }
}

/// Ends a handed-over process's tree, the one this program recorded for it. Its descriptors stay
/// open: the caller closes them with `forget_handed_over` once the process has ended.
fn end_handed_over(provider: &mut ProviderHandover, reason: &'static str) -> std::io::Result<()> {
    crate::logging::warn_with_fields(
        "hot_reload",
        reason,
        serde_json::json!({ "provider_run_id": provider.run_id }),
    );
    provider.record_tree()?.end()
}

fn forget_handed_over(provider: ProviderHandover) {
    release_retained_goal_approval(&provider.run_id);
    close_handed_over_fds(&provider);
}

fn close_handed_over_fds(provider: &ProviderHandover) {
    for fd in provider.fds() {
        unsafe { libc::close(fd) };
    }
}

/// Ends and reaps one child tree of this process, if `pid` is one of its
/// children: a number from a document that could not be read names nothing else.
fn end_own_child(pid: u32) {
    // SAFETY: a non-blocking wait on a pid only reports on, or reaps, a child.
    let mut status = 0;
    let waited = unsafe { libc::waitpid(pid as libc::pid_t, &mut status, libc::WNOHANG) };
    if waited == 0 {
        if let Err(error) = end_child(pid) {
            warn_child_left_running(pid, &error);
        }
    }
}

/// Ends a rejected local job's process tree using its recorded birth witness and
/// launch claim, including detached descendants and background children whose
/// root already exited, then reaps the root if it is still a child of ours.
fn end_witness(witness: crate::runtime::owned_process_signals::ProcessWitness) {
    let pid = witness.pid();
    if pid <= 1 || pid == std::process::id() {
        return;
    }
    let mut signals = witness.without_pid(std::process::id()).into_signals();
    let _ = signals.kill_group();
    let _ = signals.kill_owned_processes();
    end_own_child(pid);
}

/// Ends and reaps one child tree of this process, as it is now (`TreeStop`).
fn end_child(pid: u32) -> std::io::Result<()> {
    TreeStop::record(pid)?.end()
}

fn warn_child_left_running(pid: u32, error: &std::io::Error) {
    crate::logging::warn_with_fields(
        "hot_reload",
        "a child process did not stop; it keeps running",
        serde_json::json!({ "pid": pid, "error": error.to_string() }),
    );
}

/// Set, with the test's name, in the test process of its own a reload case
/// runs in (`replace_program_for_test`).
#[cfg(any(test, feature = "test-support"))]
pub const OWN_PROCESS_FOR_TEST: &str = "CHARIOX_RELOAD_CASE_PROCESS";

/// A replacement of the program as `replace_program` makes it, for
/// `children` a test knows to be its own and unreaped: the pending ends go
/// into the handover document, the children not kept end, the exec drops
/// this program's memory, and the next program reads the document and
/// adopts what it names. Only in a test process of its own: the exec takes
/// every pending run of the process, as a real one does.
#[cfg(any(test, feature = "test-support"))]
pub fn replace_program_for_test(children: &[u32]) {
    assert!(
        std::env::var_os(OWN_PROCESS_FOR_TEST).is_some(),
        "a simulated exec takes every pending run of its test process: run the case in a process of its own"
    );
    let handover = Handover {
        format: HANDOVER_FORMAT,
        pending_ends: crate::runtime::process_resources::hand_over_pending(),
        ..Handover::default()
    };
    let kept: Vec<u32> = handover
        .pending_ends
        .iter()
        .map(crate::runtime::process_resources::PendingHandover::leader)
        .collect();
    for pid in children.iter().filter(|pid| !kept.contains(pid)) {
        let _ = end_child(*pid);
    }
    let body = serde_json::to_vec(&handover).expect("the handover is written");
    crate::runtime::process_resources::exec_for_test();
    let read = read_handover(&body).expect("the handover is read");
    crate::runtime::process_resources::adopt_pending(read.handover.pending_ends);
}

/// While the kernel stops for a prepared hot reload.
pub fn handing_over() -> bool {
    lock(&PREPARED).is_some()
}

/// A stop signal arrived while the kernel stops for a hot reload: the person or supervisor that
/// sent it wants the process to end, so the reload is dropped and the kernel stops as for any
/// stop. Nothing replaces the program; a supervisor starts the installed one again.
pub fn reload_becomes_stop(signal: &str) {
    // Apart from the prepared swap: once `replace_program` took it to write the final handover,
    // this is what keeps the program from being replaced.
    STOP_INSTEAD.store(true, std::sync::atomic::Ordering::SeqCst);
    let message = format!(
        "kernel hot reload became a stop: {signal} arrived while it was handing over; the kernel exits within the stop budget"
    );
    eprintln!("{message}");
    crate::logging::warn_with_fields(
        "hot_reload",
        &message,
        serde_json::json!({ "signal": signal }),
    );
    crate::shutdown::reload_becomes_stop();
    if let Some(prepared) = lock(&PREPARED).take() {
        // Its terminals and stopped kernel state end as on a stop; their drops may block, so off this task.
        std::thread::spawn(move || drop(prepared));
    }
}

/// A stop signal arrived during the hot reload's handover: the program is not replaced.
static STOP_INSTEAD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A prepared hot reload (with nothing to hand over) until dropped.
#[cfg(any(test, feature = "test-support"))]
pub struct PreparedForTests;

#[cfg(any(test, feature = "test-support"))]
impl Default for PreparedForTests {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(any(test, feature = "test-support"))]
impl PreparedForTests {
    pub fn new() -> Self {
        *lock(&PREPARED) = Some(Prepared {
            handover: Handover {
                format: HANDOVER_FORMAT,
                ..Handover::default()
            },
            masters: Vec::new(),
            watched_resources: Vec::new(),
            kernel: None,
            path: PathBuf::new(),
            offered_ptys: BTreeMap::new(),
            local_job_guards: Vec::new(),
            local_ui_sessions: None,
            program: None,
        });
        Self
    }

    /// A swap prepared as on a SIGUSR2, with the running terminals of `terminals`.
    pub fn with_terminals(terminals: &RoomTerminalService) -> Self {
        let terminals = terminals
            .hand_over()
            .expect("the terminals are handed over");
        *lock(&PREPARED) = Some(Prepared::new(terminals, PathBuf::new(), None));
        Self
    }

    /// The descriptors the swap names for the next program to inherit.
    pub fn inherited_fds(&self) -> Vec<i32> {
        lock(&PREPARED)
            .as_ref()
            .expect("a prepared swap")
            .handover
            .inherited_fds()
    }

    /// The shell process IDs of the terminals the swap hands over.
    pub fn terminal_pids(&self) -> Vec<u32> {
        lock(&PREPARED)
            .as_ref()
            .expect("a prepared swap")
            .handover
            .terminals
            .iter()
            .map(crate::room_terminal::TerminalHandover::pid)
            .collect()
    }
}

/// The next program, started in process from the handover this swap prepared: the leases,
/// attachments and provider processes go through the document as `receive` reads it; the
/// descriptors it names stay open in this process.
#[cfg(any(test, feature = "test-support"))]
pub fn pass_prepared_to_next_program_for_tests(prepared: PreparedForTests) {
    pass_prepared_document_to_next_program_for_tests(prepared, |_| {});
}

/// As `pass_prepared_to_next_program_for_tests`, with the document as `edit` leaves it: a test
/// writes it as the previous release does. What the stopping program kept in memory alone does
/// not reach the next one, as across its `exec`.
#[cfg(any(test, feature = "test-support"))]
pub fn pass_prepared_document_to_next_program_for_tests(
    prepared: PreparedForTests,
    edit: impl FnOnce(&mut serde_json::Value),
) {
    let (mut handover, local_ui_sessions) = {
        let mut guard = lock(&PREPARED);
        let prepared_ref = guard.as_mut().expect("a prepared swap");
        (
            std::mem::take(&mut prepared_ref.handover),
            prepared_ref.local_ui_sessions.take(),
        )
    };
    drop(prepared);
    hand_over_unclaimed_providers(&mut handover);
    hand_over_retiring(&mut handover);
    handover.local_ui_sessions_fd =
        send_local_ui_sessions(local_ui_sessions).expect("local UI sessions hand over");
    let mut document = serde_json::to_value(Handover {
        format: HANDOVER_FORMAT,
        ..handover
    })
    .expect("the handover is written");
    edit(&mut document);
    let body = serde_json::to_vec(&document).expect("the handover is written");
    lock(&LEASED_RUNS).clear();
    let mut read = read_handover(&body).expect("the next program reads the handover");
    if let Some(fd) = read.handover.local_ui_sessions_fd {
        receive_local_ui_sessions(fd);
    }
    split_deferred_stop_providers(&mut read.handover);
    *lock(&UNCLAIMED_RUNS) = read
        .handover
        .providers
        .iter_mut()
        .filter_map(|p| {
            p.identity
                .take()
                .map(|identity| (p.run_id.clone(), identity.into_run()))
        })
        .collect();
    record_received_trees(&mut read.handover.providers);
    *lock(&RECEIVED_PROVIDERS) = read.handover.providers;
    record_received_trees(&mut read.handover.retiring);
    *lock(&RETIRING) = read.handover.retiring;
    *lock(&RECEIVED_ATTACHMENTS) = read.handover.attachments;
    *lock(&RECEIVED_USER_DOMAIN) = Some(read.handover.user_domain);
    *lock(&RECEIVED_LEASES) = read.handover.leases;
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for PreparedForTests {
    fn drop(&mut self) {
        *lock(&PREPARED) = None;
    }
}

/// Takes the stopped kernel's state when its run returns, before `finish`.
/// A prepared swap keeps it until `exec`: the PTY processes it hands over
/// would end with it.
pub fn keep_until_exec(kernel: Box<dyn std::any::Any + Send>) {
    if let Some(prepared) = lock(&PREPARED).as_mut() {
        prepared.kernel = Some(kernel);
    }
}

/// Keeps a running Claude turn for the next program.
pub fn hand_over_claude(
    run: &crate::provider::RuntimeProviderRun,
    claude: crate::provider::ClaudeHandover,
) {
    if let Some(prepared) = lock(&PREPARED).as_mut() {
        prepared.handover.providers.push(provider_handover(
            run,
            HandedOverProcess::Claude(Box::new(claude)),
        ));
    }
}

/// Keeps a running Antigravity turn for the next program.
pub fn hand_over_antigravity(
    run: &crate::provider::RuntimeProviderRun,
    antigravity: crate::provider::AntigravityHandover,
) {
    if let Some(prepared) = lock(&PREPARED).as_mut() {
        prepared.handover.providers.push(provider_handover(
            run,
            HandedOverProcess::Antigravity(Box::new(antigravity)),
        ));
    }
}

/// Keeps the processes agents watch and their output pipes until exec.
pub fn hand_over_watched(watched: Vec<WatchedProcessTransfer>) {
    if let Some(prepared) = lock(&PREPARED).as_mut() {
        for transfer in watched {
            prepared.handover.watched.push(transfer.handover);
            prepared.masters.extend(transfer.pipes);
            prepared.watched_resources.extend(transfer.resources);
        }
    }
}

pub fn hand_over_job(
    job_id: String,
    wake_id: String,
    exec: Option<crate::room_exec::JobExecHandover>,
    pipes: Vec<OwnedFd>,
    guard: Option<crate::room_exec::JobExecGuard>,
    log: OwnedFd,
    body: &[u8],
) -> std::io::Result<()> {
    let state = job_state_file::write(body)?;
    let mut prepared = lock(&PREPARED);
    let prepared = prepared
        .as_mut()
        .ok_or_else(|| std::io::Error::other("the kernel reload is no longer prepared"))?;
    prepared.handover.local_jobs.push(JobHandover::new(
        job_id,
        wake_id,
        exec,
        state.as_raw_fd(),
        log.as_raw_fd(),
    ));
    prepared.masters.extend(pipes);
    prepared.masters.push(state);
    prepared.masters.push(log);
    prepared.local_job_guards.extend(guard);
    Ok(())
}

pub fn job_wakes() -> Vec<String> {
    lock(&RECEIVED_JOB_READERS)
        .iter()
        .map(|job| job.wake_id().to_string())
        .collect()
}

pub fn take_job(id: &str) -> Option<JobHandover> {
    let mut jobs = lock(&RECEIVED_JOB_READERS);
    let index = jobs.iter().position(|job| job.id() == id)?;
    Some(jobs.swap_remove(index))
}

pub fn discard_unclaimed_jobs() {
    let jobs = std::mem::take(&mut *lock(&RECEIVED_JOB_READERS));
    for job in jobs {
        job.discard();
    }
}

pub fn read_job_state(fd: i32) -> std::io::Result<zeroize::Zeroizing<Vec<u8>>> {
    // The previous program named this descriptor for this job alone.
    job_state_file::read(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// Keeps the users' focus and grants for the next program.
pub fn hand_over_user_domain(access: LoadedHandover) {
    if let Some(prepared) = lock(&PREPARED).as_mut() {
        prepared.handover.user_domain = access;
    }
}

/// Keeps a waiting blocking card call and its open MCP TCP socket until `exec`.
pub fn hand_over_waiting_tool_call(call: WaitingToolCallHandover, socket: OwnedFd) -> bool {
    let mut prepared = lock(&PREPARED);
    let Some(prepared) = prepared.as_mut() else {
        return false;
    };
    prepared.handover.waiting_tool_calls.push(call);
    prepared.masters.push(socket);
    true
}

/// Whether `interaction_id` is currently held in an outgoing or received hot-reload handover.
pub fn is_handed_over_interaction(interaction_id: &str) -> bool {
    lock(&PREPARED).as_ref().is_some_and(|prepared| {
        prepared
            .handover
            .waiting_tool_calls
            .iter()
            .any(|call| call.interaction_id == interaction_id)
    }) || lock(&RECEIVED_WAITING_TOOL_CALLS)
        .iter()
        .any(|call| call.interaction_id == interaction_id)
}

/// Takes the waiting blocking card calls handed over by the previous kernel program, once.
pub fn take_waiting_tool_calls() -> Vec<WaitingToolCallHandover> {
    std::mem::take(&mut *lock(&RECEIVED_WAITING_TOOL_CALLS))
}

#[cfg(any(test, feature = "test-support"))]
pub fn roundtrip_waiting_tool_calls_for_tests() -> usize {
    use std::os::fd::IntoRawFd as _;

    let mut prepared = lock(&PREPARED);
    let Some(prepared) = prepared.as_mut() else {
        return 0;
    };
    let body = serde_json::to_vec(&prepared.handover).expect("handover serializes");
    let ReadHandover {
        handover,
        unreadable,
    } = read_handover(&body).expect("handover deserializes");
    assert!(unreadable.is_empty(), "handover parts readable");
    let count = handover.waiting_tool_calls.len();
    // Transfer socket fd ownership from `prepared.masters` to `RECEIVED_WAITING_TOOL_CALLS`
    // (mirroring `exec` keeping inherited descriptors open for the successor process).
    let waiting_fds: std::collections::BTreeSet<i32> = handover
        .waiting_tool_calls
        .iter()
        .map(WaitingToolCallHandover::socket_fd)
        .collect();
    let masters = std::mem::take(&mut prepared.masters);
    for fd in masters {
        if waiting_fds.contains(&fd.as_raw_fd()) {
            let _ = fd.into_raw_fd();
        }
    }
    prepared.handover.waiting_tool_calls.clear();
    *lock(&RECEIVED_WAITING_TOOL_CALLS) = handover.waiting_tool_calls;
    count
}

/// Keeps the owner's gateway revocations of live provider runs for the next program.
pub fn hand_over_revoked_reach_runs(runs: impl IntoIterator<Item = String>) {
    if let Some(prepared) = lock(&PREPARED).as_mut() {
        prepared.handover.revoked_reach_runs = runs.into_iter().collect();
    }
}

/// Keeps the covers of the owner's agents' background commands for the next program.
pub fn hand_over_agent_covered(covered: AgentCovered) {
    if let Some(prepared) = lock(&PREPARED).as_mut() {
        prepared.handover.agent_covered = covered;
    }
}

/// Keeps the leased agents for the next program, each lease with the process it holds, under the
/// lease's run.
pub fn hand_over_leases(leases: Vec<crate::app::LeaseHandover>) {
    if let Some(prepared) = lock(&PREPARED).as_mut() {
        let mut held = lock(&LEASED_RUNS);
        for lease in &leases {
            let (session_id, agent_id) = lease.backing_agent();
            for leased in held.values_mut().filter(|leased| {
                leased.run.session_id() == session_id
                    && leased.run.agent_instance_id() == Some(agent_id)
            }) {
                if let Some(mut provider) = leased.process.take() {
                    provider.identity = Some(RunIdentity::of(&leased.run));
                    prepared.handover.providers.push(provider);
                }
            }
        }
        prepared.handover.leases.extend(leases);
    }
}

/// Keeps the attachments of a stopping session for the next program.
pub fn hand_over_attachments(attachments: &[crate::attachment::RuntimeAttachment]) {
    if let Some(prepared) = lock(&PREPARED).as_mut() {
        prepared
            .handover
            .attachments
            .extend(attachments.iter().map(|a| AttachmentHandover {
                id: a.id().to_string(),
                session_id: a.session_id().to_string(),
                client_id: a.client_id().to_string(),
                capability_level: a.capability_level(),
                owner_user_id: a.owner_user_id().to_string(),
            }));
    }
}

/// Offers a provider server's PTY to a running turn that may be handed over.
/// The PTY of a run whose turn is not handed over ends before the swap.
pub fn offer_provider_pty(run_id: &str, pty: crate::pty::OutgoingPty) {
    if let Some(prepared) = lock(&PREPARED).as_mut() {
        prepared.masters.push(pty.master);
        prepared
            .offered_ptys
            .insert(run_id.to_string(), pty.handover);
    }
}

pub fn provider_pty_offered(run_id: &str) -> bool {
    lock(&PREPARED)
        .as_ref()
        .is_some_and(|prepared| prepared.offered_ptys.contains_key(run_id))
}

/// Keeps a running Codex turn, with the app-server PTY offered for its run
/// (`provider_pty_offered`), for the next program.
pub fn hand_over_codex(
    run: &crate::provider::RuntimeProviderRun,
    turn: crate::provider::CodexHandover,
) {
    let mut prepared = lock(&PREPARED);
    let Some(prepared) = prepared.as_mut() else {
        return;
    };
    let Some(pty) = prepared.offered_ptys.remove(run.id()) else {
        return;
    };
    prepared.handover.providers.push(provider_handover(
        run,
        HandedOverProcess::Codex {
            pty,
            turn: Box::new(turn),
        },
    ));
}

/// Keeps a running OpenCode turn, with the server PTY offered for its run
/// (`provider_pty_offered`), for the next program.
pub fn hand_over_opencode(
    run: &crate::provider::RuntimeProviderRun,
    turn: crate::provider::OpenCodeHandover,
) {
    let mut prepared = lock(&PREPARED);
    let Some(prepared) = prepared.as_mut() else {
        return;
    };
    let Some(pty) = prepared.offered_ptys.remove(run.id()) else {
        return;
    };
    prepared.handover.providers.push(provider_handover(
        run,
        HandedOverProcess::OpenCode {
            pty,
            turn: Box::new(turn),
        },
    ));
}

fn provider_handover(
    run: &crate::provider::RuntimeProviderRun,
    process: HandedOverProcess,
) -> ProviderHandover {
    ProviderHandover {
        session_id: run.session_id().to_string(),
        agent_id: run.agent_instance_id().map(str::to_string),
        run_id: run.id().to_string(),
        runtime_mcp_auth_token: run.runtime_mcp_auth_token().map(str::to_string),
        identity: Some(RunIdentity::of(run)),
        process,
        tree: None,
        deferred_stop: take_deferred_stop(run.id()),
    }
}

/// A prepared swap: the terminals are held and saved; the rest of the kernel
/// stops as for a planned restart before `finish` replaces the program.
struct Prepared {
    handover: Handover,
    // The PTY masters the handover names, owned by the swap alone until
    // `exec`: the terminals and runs that handed them over close their own
    // descriptors whenever the kernel's stop drops them.
    masters: Vec<OwnedFd>,
    watched_resources: Vec<crate::runtime::process_resources::ProcessDomain>,
    // The stopped kernel's state, which owns the handed-over PTY processes.
    kernel: Option<Box<dyn std::any::Any + Send>>,
    path: PathBuf,
    offered_ptys: BTreeMap<String, crate::pty::PtyHandover>,
    local_job_guards: Vec<crate::room_exec::JobExecGuard>,
    local_ui_sessions: Option<zeroize::Zeroizing<Vec<u8>>>,
    program: Option<PathBuf>,
}

impl Prepared {
    fn new(
        terminals: Vec<(TerminalHandover, OwnedFd)>,
        path: PathBuf,
        program: Option<PathBuf>,
    ) -> Self {
        let (terminals, masters) = terminals.into_iter().unzip();
        Self {
            handover: Handover::with_terminals(terminals),
            masters,
            watched_resources: Vec::new(),
            kernel: None,
            path,
            offered_ptys: BTreeMap::new(),
            local_job_guards: Vec::new(),
            local_ui_sessions: None,
            program,
        }
    }
}

static PREPARED: Mutex<Option<Prepared>> = Mutex::new(None);

/// Why a hot reload was not prepared; the kernel keeps running either way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReloadRefusal {
    /// It was requested to end one hold (the app lock's, or a registered operation's), and that
    /// hold no longer stood when the reload would have committed.
    HoldEnded,
    Refused(String),
}

impl std::fmt::Display for ReloadRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::HoldEnded => f.write_str(
                "the operation this reload was requested for finished or moved on; nothing was changed and every agent keeps running",
            ),
            Self::Refused(reason) => f.write_str(reason),
        }
    }
}

impl From<String> for ReloadRefusal {
    fn from(reason: String) -> Self {
        Self::Refused(reason)
    }
}

impl From<&str> for ReloadRefusal {
    fn from(reason: &str) -> Self {
        Self::Refused(reason.to_owned())
    }
}

type RestartAnswer = tokio::sync::oneshot::Sender<Result<(), ReloadRefusal>>;
/// A requested restart with the deadline its requester's wait gives it, fixed when it was enqueued:
/// time spent behind another reload counts against it. With `hold`, it commits only while that
/// hold stands.
struct RestartRequest {
    answer: RestartAnswer,
    deadline: Instant,
    hold: Option<Hold>,
    /// Who asked, for the kernel log: a reload always names its requester.
    requester: String,
    /// Optional explicit executable path (e.g. Setup's `current/bin/chariox-kernel`).
    program: Option<PathBuf>,
}
static RESTART_REQUESTS: OnceLock<tokio::sync::mpsc::UnboundedSender<RestartRequest>> =
    OnceLock::new();
/// How long the kernel keeps serving after it prepared a requested restart: the answer to the request leaves first.
const RESTART_REPLY_GRACE: Duration = Duration::from_millis(400);

/// Running agent turns whose runtime a command holds right now cannot be
/// handed over: they are not at a safe point. Set once by the provider runtime.
type BusyTurns = Box<dyn Fn() -> Vec<String> + Send + Sync>;
static BUSY_TURNS: OnceLock<BusyTurns> = OnceLock::new();

pub fn watch_busy_turns(probe: impl Fn() -> Vec<String> + Send + Sync + 'static) {
    let _ = BUSY_TURNS.set(Box::new(probe));
}

/// Unwritten operational history records still held in memory because `operational.db`
/// is busy. A hot reload must not stop and exec the next kernel while unwritten records
/// remain in memory; it waits up to `HISTORY_FLUSH_RELOAD_PATIENCE` and refuses with
/// the unwritten count if the file is still held, leaving the old kernel running.
type PendingHistory = Box<dyn Fn() -> usize + Send + Sync>;
static PENDING_HISTORY: Mutex<Option<PendingHistory>> = Mutex::new(None);
const HISTORY_FLUSH_RELOAD_PATIENCE: Duration = Duration::from_secs(15);

pub fn watch_pending_history(probe: impl Fn() -> usize + Send + Sync + 'static) {
    *lock(&PENDING_HISTORY) = Some(Box::new(probe));
}

fn pending_history_count() -> usize {
    lock(&PENDING_HISTORY).as_ref().map_or(0, |probe| probe())
}

const SAFE_POINT_POLL: Duration = Duration::from_millis(100);
const SAFE_POINT_STAGE: &str = "wait for running turns to reach a safe point";

/// Where the caller of a reload leaves its deadline, next to the handover.
/// A request, not a handover: nothing reads it after the signal.
fn reload_request_path(handover_path: &std::path::Path) -> PathBuf {
    handover_path.with_file_name("hot-reload-request.json")
}

/// The caller's deadline for this reload, once: the file is removed as it is
/// read, so one attempt's deadline never decides the next. No readable file
/// means no deadline: the reload waits for its safe point as long as it takes.
fn take_reload_deadline(handover_path: &std::path::Path) -> Option<Instant> {
    let path = reload_request_path(handover_path);
    let body = std::fs::read(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    let at_ms = serde_json::from_slice::<serde_json::Value>(&body)
        .ok()?
        .get("deadline_unix_ms")?
        .as_u64()?;
    let left_ms = at_ms.saturating_sub(crate::session::unix_epoch_ms());
    Some(Instant::now() + Duration::from_millis(left_ms))
}

/// New provider work (a prompt, a steer) is admitted while this is open. The reload closes
/// it once, right before accepting a safe point, so no command can take a turn's runtime
/// between the probe and the handover; a refused reload opens it again.
static ADMISSION_CLOSED: std::sync::RwLock<bool> = std::sync::RwLock::new(false);

const ADMISSION_CLOSED_REASON: &str =
    "the kernel is preparing a planned reload; try again in a moment";

thread_local! {
    /// Admissions this thread holds: a command admitted once (a queued prompt from its promotion
    /// to its submit) is not asked again, which with a reload waiting to close would deadlock.
    static ADMITTED_HERE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Held by a command while it registers its work, so a closing reload sees it. Never hold it
/// across an await: it is a read lock the reload's close waits for. It is taken inside the
/// provider service lock, never before it: a poll holds that lock while it asks for admission,
/// and with a reload's close waiting between them each would wait for the other.
pub struct ProviderWorkAdmission {
    _gate: Option<std::sync::RwLockReadGuard<'static, bool>>,
    #[cfg(any(test, feature = "test-support"))]
    _order: Option<crate::runtime::checked_lock::OrderedHold>,
}

impl ProviderWorkAdmission {
    /// Lets go of the gate's lock while this thread stays admitted. Only for work the reload's
    /// busy probe already counts, which no reload commits past: the provider calls that follow
    /// may take the provider service lock.
    pub fn release_gate(mut self) -> Self {
        self._gate = None;
        #[cfg(any(test, feature = "test-support"))]
        {
            self._order = None;
        }
        self
    }
}

impl Drop for ProviderWorkAdmission {
    fn drop(&mut self) {
        ADMITTED_HERE.with(|count| count.set(count.get() - 1));
    }
}

#[track_caller]
pub fn admit_provider_work() -> Result<ProviderWorkAdmission, &'static str> {
    if ADMITTED_HERE.with(std::cell::Cell::get) > 0 {
        ADMITTED_HERE.with(|count| count.set(count.get() + 1));
        return Ok(ProviderWorkAdmission {
            _gate: None,
            #[cfg(any(test, feature = "test-support"))]
            _order: None,
        });
    }
    #[cfg(any(test, feature = "test-support"))]
    let order = crate::runtime::checked_lock::OrderedHold::acquire(
        "hot_reload_admission",
        &ADMISSION_CLOSED as *const _ as usize,
    );
    let gate = admit_into(&ADMISSION_CLOSED)?;
    ADMITTED_HERE.with(|count| count.set(count.get() + 1));
    Ok(ProviderWorkAdmission {
        _gate: Some(gate),
        #[cfg(any(test, feature = "test-support"))]
        _order: Some(order),
    })
}

/// What a planned reload's closed admission held for one agent instead of refusing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeldForReloadWork {
    /// An agent's queue head that was not promoted while admission was closed.
    QueuedPrompt,
    /// A promoted prompt whose submit the reload refused (it stays active).
    PromotedPrompt { prompt_id: String },
    /// A mid-turn settings swap whose continuation the reload refused (the turn stays active).
    SettingsSwap(HeldSettingsSwap),
}

/// Work a planned reload's closed admission held instead of refusing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldForReload {
    pub session_id: String,
    pub agent_id: String,
    pub work: HeldForReloadWork,
}

/// What a reload holds. One that commits leaves it to the next kernel, whose restart recovery
/// starts idle queues and dispatches active prompts; one that opens admission again starts it here.
static HELD_FOR_RELOAD: Mutex<Vec<HeldForReload>> = Mutex::new(Vec::new());
type StartHeld = Box<dyn Fn(Vec<HeldForReload>) + Send + Sync>;
static START_HELD: Mutex<Option<StartHeld>> = Mutex::new(None);

/// Set by the serving runtime: how held work is started again.
pub fn start_held_with(start: impl Fn(Vec<HeldForReload>) + Send + Sync + 'static) {
    *lock(&START_HELD) = Some(Box::new(start));
}

/// A planned reload holding admission closed, until dropped.
#[cfg(any(test, feature = "test-support"))]
pub struct ReloadAdmissionClosedForTests(());

#[cfg(any(test, feature = "test-support"))]
impl Default for ReloadAdmissionClosedForTests {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(any(test, feature = "test-support"))]
impl ReloadAdmissionClosedForTests {
    pub fn new() -> Self {
        set_admission_closed(true);
        Self(())
    }

    /// The reload commits: this kernel ends without starting what it held, and the next one
    /// serves with admission open.
    pub fn commit(self) {
        lock(&HELD_FOR_RELOAD).clear();
        *lock(&START_HELD) = None;
        std::mem::forget(self);
        set_admission_closed(false);
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for ReloadAdmissionClosedForTests {
    fn drop(&mut self) {
        set_admission_closed(false);
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn held_for_reload_for_tests() -> Vec<HeldForReload> {
    lock(&HELD_FOR_RELOAD).clone()
}

/// Whether the provider's mailbox refused this work because a planned reload closed admission.
pub fn refused_for_reload(error: &crate::error::DaemonError) -> bool {
    matches!(error, crate::error::DaemonError::LocalTransport { message, .. }
        if message.ends_with(ADMISSION_CLOSED_REASON))
}

/// The work waits for the reload's outcome instead of being refused. Admission can open again
/// between the refusal and this call: then the work starts at once instead of waiting for a
/// reopen that already happened.
pub fn hold_for_reload(held: HeldForReload) {
    if let Some(held) = hold_into(&ADMISSION_CLOSED, &HELD_FOR_RELOAD, held) {
        start_held(vec![held]);
    }
}

/// Registers under the gate's read lock: a reopen takes the write lock before it drains, so it
/// drains every hold registered while the gate was closed. Returns the work when the gate is open.
fn hold_into(
    gate: &std::sync::RwLock<bool>,
    held_list: &Mutex<Vec<HeldForReload>>,
    held: HeldForReload,
) -> Option<HeldForReload> {
    // A thread holding an admission keeps the gate open, and a second read could deadlock
    // behind a waiting close.
    if ADMITTED_HERE.with(std::cell::Cell::get) > 0 {
        return Some(held);
    }
    let closed = gate
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if *closed {
        lock(held_list).push(held);
        None
    } else {
        Some(held)
    }
}

fn admit_into(
    gate: &std::sync::RwLock<bool>,
) -> Result<std::sync::RwLockReadGuard<'_, bool>, &'static str> {
    let guard = gate
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if *guard {
        Err(ADMISSION_CLOSED_REASON)
    } else {
        Ok(guard)
    }
}

fn set_admission_closed(closed: bool) {
    *ADMISSION_CLOSED
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = closed;
    // A new attempt starts clean; an opened gate is no longer committed.
    LATE_ABORTS.store(0, std::sync::atomic::Ordering::SeqCst);
    COMMITTED.store(false, std::sync::atomic::Ordering::SeqCst);
    if !closed {
        start_held(std::mem::take(&mut *lock(&HELD_FOR_RELOAD)));
    }
}

fn start_held(held: Vec<HeldForReload>) {
    if held.is_empty() {
        return;
    }
    if let Some(start) = lock(&START_HELD).as_ref() {
        start(held);
    }
}

/// Aborts admitted while the gate was closed and the reload not yet committed. An abort is never
/// refused (the cancellation is committed before it is queued), so it spoils the safe point
/// instead: the commit check sees it and the reload waits for the next one.
static LATE_ABORTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static COMMITTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Held by an abort while it registers its work: never refused, but counted when it lands
/// between the safe point and the commit.
pub fn admit_abort() -> std::sync::RwLockReadGuard<'static, bool> {
    admit_abort_into(&ADMISSION_CLOSED, &LATE_ABORTS, &COMMITTED)
}

fn admit_abort_into<'a>(
    gate: &'a std::sync::RwLock<bool>,
    late: &std::sync::atomic::AtomicUsize,
    committed: &std::sync::atomic::AtomicBool,
) -> std::sync::RwLockReadGuard<'a, bool> {
    let guard = gate
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if *guard && !committed.load(std::sync::atomic::Ordering::SeqCst) {
        late.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    guard
}

/// How the commit check ended. Every end but `Committed` opens admission again; the work it
/// held is the caller's to start once the terminals are released.
#[derive(Debug, PartialEq, Eq)]
enum SafePointCommit {
    Committed,
    /// Work landed or the deadline passed: a retry may commit.
    Spoiled(Vec<HeldForReload>),
    /// The hold the reload was requested for ended: nothing commits.
    HoldEnded(Vec<HeldForReload>),
}

/// The last step before the reload commits, with admission held shut by the write lock: no
/// abort arrived since the safe point and nothing is busy. Otherwise the safe point was
/// spoiled: admission opens again and the caller waits for the next one. The held work is taken
/// under the same lock, so a hold registered before the reopen is never left behind.
///
/// A reload requested for one `hold` commits on that same hold: the commit runs while the hold
/// cannot end (`Hold::while_stands`), so no check is ever stale by the time it acts.
#[cfg(test)]
fn commit_safe_point_into(
    gate: &std::sync::RwLock<bool>,
    late: &std::sync::atomic::AtomicUsize,
    committed: &std::sync::atomic::AtomicBool,
    held: &Mutex<Vec<HeldForReload>>,
    busy: &(dyn Fn() -> Vec<String> + Sync),
    deadline: Option<Instant>,
    hold: Option<Hold>,
) -> SafePointCommit {
    commit_safe_point_with_history(gate, late, committed, held, busy, &|| 0, deadline, hold)
}

#[expect(
    clippy::too_many_arguments,
    reason = "Keeps the reload safe-point gate, probes, deadline, and hold explicit for unit testing."
)]
fn commit_safe_point_with_history(
    gate: &std::sync::RwLock<bool>,
    late: &std::sync::atomic::AtomicUsize,
    committed: &std::sync::atomic::AtomicBool,
    held: &Mutex<Vec<HeldForReload>>,
    busy: &(dyn Fn() -> Vec<String> + Sync),
    pending_history: &(dyn Fn() -> usize + Sync),
    deadline: Option<Instant>,
    hold: Option<Hold>,
) -> SafePointCommit {
    let mut closed = gate
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // The caller's deadline decides here too: terminal preparation and this lock can have
    // used it up, and a reload that commits after it would start after the caller's rollback.
    let spoiled = late.swap(0, std::sync::atomic::Ordering::SeqCst) > 0
        || !busy().is_empty()
        || pending_history() > 0
        || deadline.is_some_and(|deadline| Instant::now() >= deadline);
    if spoiled {
        *closed = false;
        return SafePointCommit::Spoiled(std::mem::take(&mut *lock(held)));
    }
    let commit = || committed.store(true, std::sync::atomic::Ordering::SeqCst);
    let hold_ended = match hold {
        Some(hold) => hold.while_stands(commit).is_none(),
        None => {
            commit();
            false
        }
    };
    if hold_ended {
        *closed = false;
        return SafePointCommit::HoldEnded(std::mem::take(&mut *lock(held)));
    }
    SafePointCommit::Committed
}

fn hold_ended(hold: Option<Hold>) -> bool {
    hold.is_some_and(|hold| hold.while_stands(|| ()).is_none())
}

/// Waits until no running turn is held by a command, or the caller's deadline
/// passes: then the reload is refused with the busy turns named and nothing
/// has changed. The kernel keeps serving meanwhile. A safe point is accepted
/// only with admission closed and a second probe empty, so work admitted
/// between the first probe and the close is seen; an expired deadline is
/// never accepted, even by an empty probe. When `hold` is set, the wait stops
/// with `HoldEnded` as soon as that hold ends, before closing admission or
/// handing over terminals.
///
/// Each completed poll is progress on `progress`: a planned reload without a deadline (systemd's
/// `ExecReload` sends SIGUSR2) may wait as long as turns stay busy and is never taken for a wedged
/// kernel, while a poll that stops returning still ages.
#[cfg(test)]
async fn wait_for_safe_point(
    busy: &(dyn Fn() -> Vec<String> + Sync),
    deadline: Option<Instant>,
    hold: Option<Hold>,
    poll: Duration,
    close_admission: &(dyn Fn() + Sync),
    open_admission: &(dyn Fn() + Sync),
    progress: &crate::runtime::stall_watchdog::Watch,
) -> Result<(), ReloadRefusal> {
    let mut history_wait_since = None;
    wait_for_safe_point_with_history(
        busy,
        &|| 0,
        deadline,
        None,
        &mut history_wait_since,
        hold,
        poll,
        close_admission,
        open_admission,
        progress,
    )
    .await
}

#[expect(
    clippy::too_many_arguments,
    reason = "Keeps busy-turn and pending-history safe-point probes and deadlines explicit."
)]
async fn wait_for_safe_point_with_history(
    busy: &(dyn Fn() -> Vec<String> + Sync),
    pending_history: &(dyn Fn() -> usize + Sync),
    deadline: Option<Instant>,
    history_patience: Option<Duration>,
    history_wait_since: &mut Option<Instant>,
    hold: Option<Hold>,
    poll: Duration,
    close_admission: &(dyn Fn() + Sync),
    open_admission: &(dyn Fn() + Sync),
    progress: &crate::runtime::stall_watchdog::Watch,
) -> Result<(), ReloadRefusal> {
    loop {
        if hold_ended(hold) {
            return Err(ReloadRefusal::HoldEnded);
        }
        let now = Instant::now();
        let mut expired = deadline.is_some_and(|deadline| now >= deadline);
        let mut turns = busy();
        let mut unwritten = pending_history();
        if !turns.is_empty() || unwritten == 0 {
            *history_wait_since = None;
        }
        let mut history_expired = history_patience.is_some_and(|patience| {
            turns.is_empty()
                && unwritten > 0
                && now.saturating_duration_since(*history_wait_since.get_or_insert(now)) >= patience
        });
        if turns.is_empty() && unwritten == 0 && !expired {
            if hold_ended(hold) {
                return Err(ReloadRefusal::HoldEnded);
            }
            close_admission();
            if hold_ended(hold) {
                open_admission();
                return Err(ReloadRefusal::HoldEnded);
            }
            turns = busy();
            unwritten = pending_history();
            if hold_ended(hold) {
                open_admission();
                return Err(ReloadRefusal::HoldEnded);
            }
            if turns.is_empty()
                && unwritten == 0
                && !deadline.is_some_and(|deadline| Instant::now() >= deadline)
            {
                return Ok(());
            }
            // Spoiled by work admitted before the close, or the deadline passed while
            // the kernel was acquiring the safe point: admission opens again.
            open_admission();
            let now = Instant::now();
            expired = deadline.is_some_and(|deadline| now >= deadline);
            if !turns.is_empty() || unwritten == 0 {
                *history_wait_since = None;
            }
            history_expired = history_patience.is_some_and(|patience| {
                turns.is_empty()
                    && unwritten > 0
                    && now.saturating_duration_since(*history_wait_since.get_or_insert(now))
                        >= patience
            });
        }
        if unwritten > 0 && (expired || history_expired) {
            if hold_ended(hold) {
                return Err(ReloadRefusal::HoldEnded);
            }
            return Err(format!(
                "the history file is busy with {unwritten} unwritten record(s) in memory; hot reload refused so nothing is lost and the kernel keeps running"
            )
            .into());
        }
        if expired {
            if hold_ended(hold) {
                return Err(ReloadRefusal::HoldEnded);
            }
            turns.sort();
            return Err(if turns.is_empty() {
                "the reload's deadline passed before the kernel reached a safe point; nothing was changed and every agent keeps running".into()
            } else {
                format!(
                    "{} running agent turns are busy and cannot be handed over yet ({}); the reload's deadline passed, so nothing was changed and every agent keeps running",
                    turns.len(),
                    turns.join(", ")
                )
                .into()
            });
        }
        progress.stage(SAFE_POINT_STAGE, requested_reload_patience());
        tokio::time::sleep(poll).await;
    }
}

/// Completes when a hot reload is prepared, on a SIGUSR2 or on a request (`request_restart`). A refused request
/// changes nothing: the kernel keeps running and waits for the next one; a requester is told why.
pub async fn requested(terminals: RoomTerminalService, handover_path: PathBuf) {
    use tokio::signal::unix::{signal, SignalKind};
    let (restart_tx, mut restarts) = tokio::sync::mpsc::unbounded_channel::<RestartRequest>();
    let _ = RESTART_REQUESTS.set(restart_tx);
    let mut requests = match signal(SignalKind::user_defined2()) {
        Ok(requests) => requests,
        Err(error) => {
            crate::logging::warn_with_fields(
                "hot_reload",
                "failed to register the SIGUSR2 handler; hot reload is unavailable",
                serde_json::json!({ "error": error.to_string() }),
            );
            return std::future::pending().await;
        }
    };
    loop {
        let answer = tokio::select! {
            signalled = requests.recv() => { if signalled.is_none() { break; } None }
            asked = restarts.recv() => match asked { Some(request) => Some(request), None => break },
        };
        // A request answers within the requester's own wait: its deadline was fixed when it was
        // enqueued, so a reload it was told "did not prepare in time" never commits behind its back,
        // and a request that waited behind another reload past its deadline is refused unprepared.
        let requester = answer.as_ref().map_or_else(
            || "SIGUSR2".to_string(),
            |request| request.requester.clone(),
        );
        let (answer, requested_deadline, hold, program) = match answer {
            Some(request) => {
                if Instant::now() >= request.deadline || request.answer.is_closed() {
                    crate::logging::warn_with_fields(
                        "hot_reload",
                        "hot reload refused unprepared: its requester's wait had ended",
                        serde_json::json!({ "requester": request.requester }),
                    );
                    let _ = request.answer.send(Err(
                        "the hot reload did not prepare in time; nothing was changed and every agent keeps running".into(),
                    ));
                    continue;
                }
                // Its hold already ended: nothing to prepare (the commit checks it again).
                if hold_ended(request.hold) {
                    let _ = request.answer.send(Err(ReloadRefusal::HoldEnded));
                    continue;
                }
                (
                    Some(request.answer),
                    Some(request.deadline),
                    request.hold,
                    request.program,
                )
            }
            None => (None, None, None, None),
        };
        match prepare(
            &terminals,
            &handover_path,
            requested_deadline,
            hold,
            &requester,
            program.as_deref(),
        )
        .await
        {
            Ok(terminals) => {
                *PREPARED.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some(Prepared::new(terminals, handover_path, program));
                if let Some(answer) = answer {
                    let _ = answer.send(Ok(()));
                    tokio::time::sleep(RESTART_REPLY_GRACE).await;
                }
                return;
            }
            Err(reason) => {
                crate::logging::error_with_fields(
                    "hot_reload",
                    "hot reload refused; the kernel keeps running",
                    serde_json::json!({ "reason": reason.to_string(), "requester": requester }),
                );
                if let Some(answer) = answer {
                    let _ = answer.send(Err(reason));
                }
            }
        }
    }
    std::future::pending().await
}

/// A person's or agent's request to restart this kernel (row 551): the same preparation as a SIGUSR2, answered. `Ok` means the
/// hot reload is prepared and the kernel is stopping; `Err` is why it was refused and the kernel keeps running.
pub async fn request_restart(requester: String) -> Result<(), String> {
    request_restart_program(requester, None).await
}

/// Like `request_restart`, verifying and exec'ing an explicit installed program path (e.g.
/// Setup's `<root>/current/bin/chariox-kernel` after a Chariox self-update).
pub async fn request_restart_into(requester: String, program: PathBuf) -> Result<(), String> {
    request_restart_program(requester, Some(program)).await
}

async fn request_restart_program(
    requester: String,
    program: Option<PathBuf>,
) -> Result<(), String> {
    let Some(requests) = RESTART_REQUESTS.get() else {
        return Err("hot reload is unavailable on this kernel".into());
    };
    let reply = enqueue_restart(requests, None, requester, program)?;
    match tokio::time::timeout(request_wait(), reply).await {
        Ok(Ok(result)) => result.map_err(|refusal| refusal.to_string()),
        Ok(Err(_)) => Err("the kernel is already stopping".into()),
        Err(_) => Err("the hot reload did not prepare in time".into()),
    }
}

/// `request_restart` for a thread outside the runtime (the kernel's own watchdog): the same
/// request and wait, to end the `hold` that held the kernel, so it commits only while that hold
/// still stands. It cannot use the runtime's timer, which may be what stopped advancing.
pub fn request_restart_from_thread(
    hold: Option<Hold>,
    requester: String,
) -> Result<(), ReloadRefusal> {
    let Some(requests) = RESTART_REQUESTS.get() else {
        return Err("hot reload is unavailable on this kernel".into());
    };
    let mut reply = enqueue_restart(requests, hold, requester, None)?;
    let deadline = Instant::now() + request_wait();
    loop {
        match reply.try_recv() {
            Ok(result) => return result,
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                return Err("the kernel is already stopping".into());
            }
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {}
        }
        if Instant::now() >= deadline {
            return Err("the hot reload did not prepare in time".into());
        }
        std::thread::sleep(RESTART_REPLY_GRACE);
    }
}

/// How long the kernel's own watchdog waits for a prepared reload to replace the program.
pub fn reload_patience() -> Duration {
    request_wait()
}

/// Queues a restart request with its deadline, fixed now.
fn enqueue_restart(
    requests: &tokio::sync::mpsc::UnboundedSender<RestartRequest>,
    hold: Option<Hold>,
    requester: String,
    program: Option<PathBuf>,
) -> Result<tokio::sync::oneshot::Receiver<Result<(), ReloadRefusal>>, String> {
    let (answer, reply) = tokio::sync::oneshot::channel();
    requests
        .send(RestartRequest {
            answer,
            deadline: Instant::now() + requested_reload_patience(),
            hold,
            requester,
            program,
        })
        .map_err(|_| "hot reload is unavailable on this kernel".to_string())?;
    Ok(reply)
}

/// How long a requester of a restart waits for the answer.
fn request_wait() -> Duration {
    VERIFY_TIMEOUT * 3
}

/// A requester's own wait decides its reload's deadline (no number of its own): the refusal reaches
/// it, with the busy turns named, before it gives up, with the verification's time kept back.
fn requested_reload_patience() -> Duration {
    request_wait().saturating_sub(VERIFY_TIMEOUT)
}

async fn prepare(
    terminals: &RoomTerminalService,
    handover_path: &std::path::Path,
    requested_deadline: Option<Instant>,
    hold: Option<Hold>,
    requester: &str,
    program_override: Option<&std::path::Path>,
) -> Result<Vec<(TerminalHandover, OwnedFd)>, ReloadRefusal> {
    crate::logging::info_with_fields(
        "hot_reload",
        "hot reload requested; preparing",
        serde_json::json!({
            "requester": requester,
            "deadline_ms": requested_deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()).as_millis()),
        }),
    );
    // Row 678: a preparation that stops advancing is named from the stall watchdog's own thread,
    // so a reload that cannot proceed is never silent, even when this task is no longer polled.
    let progress = crate::runtime::stall_watchdog::progress_watch(
        "hot_reload",
        "hot_reload_prepare",
        VERIFY_TIMEOUT,
    );
    progress.stage("check the new kernel program", VERIFY_TIMEOUT);
    let start = START.get().ok_or("the kernel program path is unknown")?;
    let file_deadline = take_reload_deadline(handover_path);
    let deadline = match (file_deadline, requested_deadline) {
        (Some(file), Some(requested)) => Some(file.min(requested)),
        (file, requested) => file.or(requested),
    };
    let verified = verify(program_override.unwrap_or(&start.program)).await;
    if hold_ended(hold) {
        return Err(ReloadRefusal::HoldEnded);
    }
    verified?;
    let mut history_wait_since: Option<Instant> = None;
    loop {
        if hold_ended(hold) {
            return Err(ReloadRefusal::HoldEnded);
        }
        progress.stage(SAFE_POINT_STAGE, requested_reload_patience());
        let no_busy = || Vec::new();
        let busy_probe: &(dyn Fn() -> Vec<String> + Sync) = match BUSY_TURNS.get() {
            Some(busy) => busy.as_ref(),
            None => &no_busy,
        };
        wait_for_safe_point_with_history(
            busy_probe,
            &pending_history_count,
            deadline,
            Some(HISTORY_FLUSH_RELOAD_PATIENCE),
            &mut history_wait_since,
            hold,
            SAFE_POINT_POLL,
            &|| set_admission_closed(true),
            &|| set_admission_closed(false),
            &progress,
        )
        .await?;
        if hold_ended(hold) {
            set_admission_closed(false);
            return Err(ReloadRefusal::HoldEnded);
        }
        progress.stage("hand over running terminals", VERIFY_TIMEOUT);
        let handing = terminals.clone();
        let handed = match tokio::task::spawn_blocking(move || handing.hand_over()).await {
            Ok(Ok(handed)) => handed,
            Ok(Err(error)) => {
                terminals.release_handover();
                set_admission_closed(false);
                return Err(if hold_ended(hold) {
                    ReloadRefusal::HoldEnded
                } else {
                    error.to_string().into()
                });
            }
            Err(error) => {
                terminals.release_handover();
                set_admission_closed(false);
                return Err(if hold_ended(hold) {
                    ReloadRefusal::HoldEnded
                } else {
                    error.to_string().into()
                });
            }
        };
        let commit = commit_safe_point_with_history(
            &ADMISSION_CLOSED,
            &LATE_ABORTS,
            &COMMITTED,
            &HELD_FOR_RELOAD,
            busy_probe,
            &pending_history_count,
            deadline,
            hold,
        );
        let held = match commit {
            SafePointCommit::Committed => return Ok(handed),
            SafePointCommit::HoldEnded(held) => {
                terminals.release_handover();
                drop(handed);
                start_held(held);
                return Err(ReloadRefusal::HoldEnded);
            }
            SafePointCommit::Spoiled(held) => held,
        };
        // An abort, history write, or other work landed during terminal preparation:
        // that safe point is spoiled. Nothing was committed; prepare again within the
        // deadline. What the closed admission held starts once the terminals run on here.
        terminals.release_handover();
        drop(handed);
        start_held(held);
        if hold_ended(hold) {
            return Err(ReloadRefusal::HoldEnded);
        }
        let turns_empty = busy_probe().is_empty();
        let unwritten = pending_history_count();
        if !turns_empty || unwritten == 0 {
            history_wait_since = None;
        } else if history_wait_since
            .get_or_insert_with(Instant::now)
            .elapsed()
            >= HISTORY_FLUSH_RELOAD_PATIENCE
        {
            return Err(format!(
                "the history file is busy with {unwritten} unwritten record(s) in memory; hot reload refused so nothing is lost and the kernel keeps running"
            )
            .into());
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return Err("the reload's deadline passed before the kernel reached a safe point; nothing was changed and every agent keeps running".into());
        }
    }
}

/// After the kernel stopped for a prepared hot reload: replaces this program
/// with the installed one, handing over the terminals. Returns `None` when no
/// hot reload was prepared or a stop signal ended it, or why the new program could not start.
pub fn finish() -> Option<String> {
    let error = replace_program()?;
    // Nothing took over the jobs workloads left running: it was a restart.
    crate::runtime::process_resources::end_owner(None, None);
    Some(error)
}

fn replace_program() -> Option<String> {
    let mut prepared = PREPARED.lock().unwrap_or_else(|e| e.into_inner()).take()?;
    let start = START.get()?;
    // Read last: everything has stopped, so no workload ends after this.
    hand_over_unclaimed_providers(&mut prepared.handover);
    hand_over_retiring(&mut prepared.handover);
    prepared.handover.released_jobs = crate::runtime::process_resources::hand_over_released();
    prepared.handover.admission = crate::runtime::process_resources::hand_over_admission();
    // A run whose end its owner left pending ends first, as Stop ends it; one
    // still not over goes to the next program with its unreaped leader.
    prepared.handover.pending_ends = crate::runtime::process_resources::hand_over_pending();
    match send_credentials(&prepared.handover.providers) {
        Ok(fd) => prepared.handover.credentials_fd = fd,
        Err(error) => return Some(format!("the credentials could not be handed over: {error}")),
    }
    match send_vault_unlocks() {
        Ok(fd) => prepared.handover.vault_fd = fd,
        Err(error) => {
            return Some(format!(
                "the Vault unlocks could not be handed over: {error}"
            ));
        }
    }
    match send_local_ui_sessions(prepared.local_ui_sessions.take()) {
        Ok(fd) => prepared.handover.local_ui_sessions_fd = fd,
        Err(error) => {
            return Some(format!(
                "the local UI sessions could not be handed over: {error}"
            ))
        }
    }
    // SAFETY: `local_ui_sessions_fd` was created in this function and is owned
    // until `exec_in_place` replaces the process; on any error or stop before
    // `exec`, dropping this guard closes the memory descriptor immediately.
    let _local_ui_sessions_guard = prepared
        .handover
        .local_ui_sessions_fd
        .map(|fd| unsafe { OwnedFd::from_raw_fd(fd) });
    if let Err(error) = write_private(&prepared.path, &prepared.handover) {
        return Some(format!("the handover could not be written: {error}"));
    }
    // The kernel deleted the token file its supervisor wrote once it read it:
    // write it again for the new program to read the same way.
    let token_file = start
        .env
        .iter()
        .find(|(name, _)| name == crate::boundary_constants::KERNEL_LOCAL_AUTH_TOKEN_FILE_ENV)
        .map(|(_, path)| PathBuf::from(path));
    if let (Some(path), Some(token)) = (
        &token_file,
        crate::boundary_helpers::configured_kernel_local_auth_token(),
    ) {
        if let Err(error) = crate::config::write_private_file(path, token.as_bytes()) {
            return Some(format!(
                "the local auth token could not be handed over: {error}"
            ));
        }
    }
    let inherited: Vec<i32> = prepared
        .handover
        .inherited_fds()
        .into_iter()
        .chain(crate::slice::hand_over_managed_docker_broker())
        .collect();
    let program = prepared.program.as_deref().unwrap_or(&start.program);
    crate::logging::info_with_fields(
        "hot_reload",
        "replacing the kernel program in place",
        serde_json::json!({
            "program": program.display().to_string(),
            "terminals": prepared.handover.terminals.len(),
            "provider_runs": prepared.handover.providers.len(),
        }),
    );
    let kept: Vec<u32> = prepared
        .handover
        .terminals
        .iter()
        .map(TerminalHandover::pid)
        .chain(
            prepared
                .handover
                .providers
                .iter()
                .chain(&prepared.handover.retiring)
                .map(ProviderHandover::pid),
        )
        .chain(
            prepared
                .handover
                .released_jobs
                .iter()
                .flat_map(crate::runtime::process_resources::ReleasedJobs::pids),
        )
        .chain(prepared.handover.watched.iter().map(WatchedHandover::pid))
        .chain(
            prepared
                .handover
                .local_jobs
                .iter()
                .filter_map(JobHandover::pid),
        )
        .chain(
            prepared
                .handover
                .pending_ends
                .iter()
                .map(crate::runtime::process_resources::PendingHandover::leader),
        )
        .collect();
    end_children_except(&kept);
    let mut command = Command::new(program);
    command
        .args(&start.args)
        .env_clear()
        .envs(start.env.iter().map(|(name, value)| (name, value)))
        .env(HANDOVER_ENV, &prepared.path);
    // Decided where the exec runs, after the waits for the children and the process owner: a
    // stop that arrived up to then must not be lost to the new program.
    let error = crate::process_spawn::exec_in_place(command, inherited, || {
        STOP_INSTEAD.load(std::sync::atomic::Ordering::SeqCst)
    });
    let _ = std::fs::remove_file(&prepared.path);
    if let Some(path) = &token_file {
        let _ = std::fs::remove_file(path);
    }
    let Some(error) = error else {
        // A stop arrived during the handover. The stop budget already runs, so what the handover
        // holds ends here as on a stop, and what it released as after a failed exec.
        drop(prepared);
        crate::runtime::process_resources::end_owner(None, None);
        return None;
    };
    Some(error.to_string())
}

/// A planned restart leaves what the kernel did not stop to its service
/// manager (`KillMode=mixed` ends the rest of the unit). The exec keeps the
/// PID, so the kernel ends and reaps those children itself.
fn end_children_except(kept: &[u32]) {
    let own = std::process::id();
    let lister = Command::new("ps")
        .args(["-A", "-o", "pid=", "-o", "ppid="])
        .stdout(std::process::Stdio::piped())
        .spawn();
    // `ps` lists itself as a child too.
    let lister_pid = lister.as_ref().map_or(0, std::process::Child::id);
    let listed = lister.and_then(std::process::Child::wait_with_output);
    let Ok(listed) = listed else {
        crate::logging::warn_with_fields(
            "hot_reload",
            "child processes could not be listed; leftovers keep running",
            serde_json::json!({}),
        );
        return;
    };
    let children: Vec<u32> = String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse::<u32>().ok()?;
            let parent = fields.next()?.parse::<u32>().ok()?;
            (parent == own && pid > 1 && pid != lister_pid && !kept.contains(&pid)).then_some(pid)
        })
        .collect();
    for pid in &children {
        if let Err(error) = end_child(*pid) {
            warn_child_left_running(*pid, &error);
        }
    }
    if !children.is_empty() {
        crate::logging::info_with_fields(
            "hot_reload",
            "ended the children a planned restart leaves to the service manager",
            serde_json::json!({ "processes": children.len() }),
        );
    }
}

/// The new program must run here and take this handover format. Its release
/// signature and protocol were checked by the upgrade before it was installed.
async fn verify(program: &std::path::Path) -> Result<(), String> {
    let output = tokio::time::timeout(
        VERIFY_TIMEOUT,
        crate::process_spawn::async_command(program)
            .arg("--handover-format")
            .env_clear()
            .kill_on_drop(true)
            .bounded_output(),
    )
    .await
    .map_err(|_| "the new kernel program did not answer in time".to_string())?
    .map_err(|error| format!("the new kernel program does not run: {error}"))?;
    let format = String::from_utf8_lossy(&output.stdout);
    let takes = format
        .trim()
        .parse::<u32>()
        .is_ok_and(|format| format == HANDOVER_FORMAT || format == HANDOVER_FORMAT + 1);
    if !output.status.success() || !takes {
        return Err(format!(
            "the new kernel program takes no handover of format {HANDOVER_FORMAT}"
        ));
    }
    Ok(())
}

fn write_private(path: &std::path::Path, handover: &Handover) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let partial = path.with_extension("partial");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&partial)?;
    file.write_all(&serde_json::to_vec(handover)?)?;
    file.sync_all()?;
    std::fs::rename(partial, path)
}

pub fn set_close_on_exec(fd: i32, close: bool) {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        return;
    }
    let flags = if close {
        flags | libc::FD_CLOEXEC
    } else {
        flags & !libc::FD_CLOEXEC
    };
    unsafe { libc::fcntl(fd, libc::F_SETFD, flags) };
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::secret::{
        chariox_encrypted_vault_status, clear_chariox_encrypted_vault_unlock,
        create_chariox_encrypted_vault_for_test, unlock_existing_chariox_encrypted_vault,
        VaultUnlockLease,
    };

    async fn safe_point(
        busy: &(dyn Fn() -> Vec<String> + Sync),
        deadline: Option<Instant>,
        poll: Duration,
    ) -> Result<(), String> {
        wait_for_safe_point(busy, deadline, None, poll, &|| {}, &|| {}, &test_progress())
            .await
            .map_err(|refusal| refusal.to_string())
    }

    fn test_progress() -> crate::runtime::stall_watchdog::Watch {
        crate::runtime::stall_watchdog::progress_watch(
            "hot_reload_test",
            "safe_point",
            requested_reload_patience(),
        )
    }

    /// Row 813 review: a planned reload without a deadline waits for busy turns as long as they
    /// run. Each completed poll restarts the wait's age, so the wedge watchdog never counts it.
    #[tokio::test]
    async fn each_completed_safe_point_poll_restarts_the_age_of_the_reload_wait() {
        let progress = crate::runtime::stall_watchdog::progress_watch(
            "hot_reload_safe_point_age_test",
            "safe_point",
            requested_reload_patience(),
        );
        let started = Instant::now();
        let ages = std::sync::Mutex::new(Vec::new());
        let busy = || {
            ages.lock().unwrap().push(
                crate::runtime::stall_watchdog::open_operations()
                    .into_iter()
                    .find(|open| open.component == "hot_reload_safe_point_age_test")
                    .map(|open| open.open),
            );
            if started.elapsed() < Duration::from_millis(600) {
                vec!["run-a".to_string()]
            } else {
                Vec::new()
            }
        };
        wait_for_safe_point(
            &busy,
            None,
            None,
            Duration::from_millis(10),
            &|| {},
            &|| {},
            &progress,
        )
        .await
        .expect("the turn finished");
        let age = ages
            .into_inner()
            .unwrap()
            .last()
            .copied()
            .flatten()
            .expect("the reload wait is a registered operation");
        assert!(started.elapsed() >= Duration::from_millis(600));
        assert!(age < Duration::from_millis(300), "{age:?}");
    }

    #[tokio::test]
    async fn a_reload_accepts_no_safe_point_that_work_admitted_before_the_close_has_spoiled() {
        // The first probe is empty; work registered before admission closed shows in the second.
        let probes = std::sync::atomic::AtomicUsize::new(0);
        let closed = std::sync::atomic::AtomicBool::new(false);
        let reopened = std::sync::atomic::AtomicUsize::new(0);
        let probe = || {
            let probe = probes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if probe == 1 {
                vec!["run-a".to_string()]
            } else {
                Vec::new()
            }
        };
        wait_for_safe_point(
            &probe,
            Some(Instant::now() + Duration::from_secs(5)),
            None,
            Duration::from_millis(10),
            &|| closed.store(true, std::sync::atomic::Ordering::SeqCst),
            &|| {
                closed.store(false, std::sync::atomic::Ordering::SeqCst);
                reopened.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            },
            &test_progress(),
        )
        .await
        .expect("the work finished, the next probe pair is empty");
        assert_eq!(
            reopened.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "a spoiled safe point opens admission again before it waits"
        );
        assert!(
            closed.load(std::sync::atomic::Ordering::SeqCst),
            "the accepted safe point keeps admission closed"
        );
    }

    #[tokio::test]
    async fn a_reload_whose_deadline_passed_is_refused_even_when_nothing_is_busy() {
        let nothing_busy = || Vec::<String>::new();
        let closed = std::sync::atomic::AtomicBool::new(false);
        let reason = wait_for_safe_point(
            &nothing_busy,
            Some(Instant::now() - Duration::from_millis(1)),
            None,
            Duration::from_millis(10),
            &|| closed.store(true, std::sync::atomic::Ordering::SeqCst),
            &|| {},
            &test_progress(),
        )
        .await
        .expect_err("the caller has begun its own rollback: do not commit")
        .to_string();
        assert!(reason.contains("deadline passed"), "{reason}");
        assert!(reason.contains("every agent keeps running"), "{reason}");
        assert!(!closed.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn a_deadline_that_passes_while_the_safe_point_is_acquired_refuses_and_reopens_admission()
    {
        let nothing_busy = || Vec::<String>::new();
        let closed = std::sync::atomic::AtomicBool::new(false);
        let reason = wait_for_safe_point(
            &nothing_busy,
            Some(Instant::now() + Duration::from_millis(40)),
            None,
            Duration::from_millis(10),
            &|| {
                // Acquiring the admission lock took longer than the caller had left.
                std::thread::sleep(Duration::from_millis(80));
                closed.store(true, std::sync::atomic::Ordering::SeqCst);
            },
            &|| closed.store(false, std::sync::atomic::Ordering::SeqCst),
            &test_progress(),
        )
        .await
        .expect_err("the deadline passed before the safe point was accepted")
        .to_string();
        assert!(reason.contains("deadline passed"), "{reason}");
        assert!(
            !closed.load(std::sync::atomic::Ordering::SeqCst),
            "a refused reload leaves admission open"
        );
    }

    #[tokio::test]
    async fn a_hold_that_ends_while_acquiring_the_safe_point_reopens_admission_and_returns_hold_ended(
    ) {
        let mark = Mutex::new(Some(crate::runtime::app_lock::mark_holder(
            "safe_point_close_hold_test",
        )));
        let hold = Hold::AppLock(
            crate::runtime::app_lock::current_holder()
                .expect("hold is active")
                .id,
        );
        let nothing_busy = || Vec::<String>::new();
        let closed = std::sync::atomic::AtomicBool::new(false);
        let reopened = std::sync::atomic::AtomicUsize::new(0);
        let refusal = wait_for_safe_point(
            &nothing_busy,
            Some(Instant::now() + Duration::from_secs(5)),
            Some(hold),
            Duration::from_millis(10),
            &|| {
                closed.store(true, std::sync::atomic::Ordering::SeqCst);
                drop(mark.lock().unwrap().take());
            },
            &|| {
                closed.store(false, std::sync::atomic::Ordering::SeqCst);
                reopened.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            },
            &test_progress(),
        )
        .await
        .expect_err("the hold ended while acquiring the safe point");
        assert_eq!(refusal, ReloadRefusal::HoldEnded);
        assert_eq!(reopened.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(
            !closed.load(std::sync::atomic::Ordering::SeqCst),
            "admission is open again before terminal handover"
        );
    }

    #[tokio::test]
    async fn a_hold_that_ends_during_the_second_safe_point_probe_reopens_admission_and_returns_hold_ended(
    ) {
        let mark = Mutex::new(Some(crate::runtime::app_lock::mark_holder(
            "safe_point_second_probe_hold_test",
        )));
        let hold = Hold::AppLock(
            crate::runtime::app_lock::current_holder()
                .expect("hold is active")
                .id,
        );
        let probes = std::sync::atomic::AtomicUsize::new(0);
        let probe = || {
            if probes.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                drop(mark.lock().unwrap().take());
            }
            Vec::<String>::new()
        };
        let closed = std::sync::atomic::AtomicBool::new(false);
        let reopened = std::sync::atomic::AtomicUsize::new(0);
        let refusal = wait_for_safe_point(
            &probe,
            Some(Instant::now() + Duration::from_secs(5)),
            Some(hold),
            Duration::from_millis(10),
            &|| closed.store(true, std::sync::atomic::Ordering::SeqCst),
            &|| {
                closed.store(false, std::sync::atomic::Ordering::SeqCst);
                reopened.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            },
            &test_progress(),
        )
        .await
        .expect_err("the hold ended during the second safe-point probe");
        assert_eq!(refusal, ReloadRefusal::HoldEnded);
        assert_eq!(reopened.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(
            !closed.load(std::sync::atomic::Ordering::SeqCst),
            "admission is open again before terminal handover"
        );
    }

    #[test]
    fn the_commit_check_refuses_when_an_abort_landed_after_the_safe_point_and_reopens_admission() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let gate = std::sync::RwLock::new(true);
        let late = AtomicUsize::new(0);
        let committed = AtomicBool::new(false);
        let no_holds = Mutex::new(Vec::new());
        let nothing_busy = || Vec::<String>::new();
        // An abort is never refused while the gate is closed, but it is counted.
        drop(admit_abort_into(&gate, &late, &committed));
        assert_eq!(late.load(Ordering::SeqCst), 1);
        assert_eq!(
            commit_safe_point_into(
                &gate,
                &late,
                &committed,
                &no_holds,
                &nothing_busy,
                None,
                None
            ),
            SafePointCommit::Spoiled(Vec::new())
        );
        assert!(
            !*gate.read().unwrap(),
            "the spoiled safe point opens admission again"
        );
        assert!(!committed.load(Ordering::SeqCst));
        // The next attempt, with no late abort and nothing busy, commits and stays closed.
        *gate.write().unwrap() = true;
        assert_eq!(
            commit_safe_point_into(
                &gate,
                &late,
                &committed,
                &no_holds,
                &nothing_busy,
                None,
                None
            ),
            SafePointCommit::Committed
        );
        assert!(*gate.read().unwrap());
        assert!(committed.load(Ordering::SeqCst));
        // After the commit an abort is the shutdown's own: not counted.
        drop(admit_abort_into(&gate, &late, &committed));
        assert_eq!(late.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn the_commit_check_refuses_an_expired_deadline_even_when_nothing_is_busy() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let gate = std::sync::RwLock::new(true);
        let late = AtomicUsize::new(0);
        let committed = AtomicBool::new(false);
        let no_holds = Mutex::new(Vec::new());
        let nothing_busy = || Vec::<String>::new();
        // Terminal preparation used the caller's time up: the last probe is empty, too late.
        let expired = Instant::now() - Duration::from_millis(1);
        assert_eq!(
            commit_safe_point_into(
                &gate,
                &late,
                &committed,
                &no_holds,
                &nothing_busy,
                Some(expired),
                None
            ),
            SafePointCommit::Spoiled(Vec::new())
        );
        assert!(!*gate.read().unwrap(), "admission is open again");
        assert!(!committed.load(Ordering::SeqCst));
        *gate.write().unwrap() = true;
        assert_eq!(
            commit_safe_point_into(
                &gate,
                &late,
                &committed,
                &no_holds,
                &nothing_busy,
                Some(Instant::now() + Duration::from_secs(30)),
                None
            ),
            SafePointCommit::Committed
        );
    }

    /// Review P1 (6158077194): a reload the wedge watchdog requested for a stalled registered
    /// operation commits only on that same stall. Once the operation finished, or started a new
    /// stage, between the verdict and the commit, nothing commits.
    #[test]
    fn a_reload_for_a_registered_operation_that_moved_on_does_not_commit() {
        use crate::runtime::stall_watchdog::{open_operations, watch, STALL_THRESHOLD};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let late = AtomicUsize::new(0);
        let committed = AtomicBool::new(false);
        let no_holds = Mutex::new(Vec::new());
        let nothing_busy = || Vec::<String>::new();
        let stalled = |operation: &str| {
            open_operations()
                .into_iter()
                .find(|open| {
                    (open.component, open.operation) == ("hot_reload_stall_test", operation)
                })
                .map(|open| Hold::Operation(open.registration))
                .expect("the operation is registered")
        };
        let commit = |hold| {
            let gate = std::sync::RwLock::new(true);
            commit_safe_point_into(
                &gate,
                &late,
                &committed,
                &no_holds,
                &nothing_busy,
                None,
                Some(hold),
            )
        };
        let finishing = watch("hot_reload_stall_test", "finishes");
        let decided = stalled("finishes");
        drop(finishing);
        assert_eq!(commit(decided), SafePointCommit::HoldEnded(Vec::new()));
        let advancing = watch("hot_reload_stall_test", "advances");
        let decided = stalled("advances");
        advancing.stage("next stage", STALL_THRESHOLD);
        assert_eq!(commit(decided), SafePointCommit::HoldEnded(Vec::new()));
        assert!(!committed.load(Ordering::SeqCst), "nothing committed");
        assert_eq!(
            commit(stalled("advances")),
            SafePointCommit::Committed,
            "the same stall still standing commits"
        );
        assert!(committed.load(Ordering::SeqCst));
    }

    #[test]
    fn a_reload_for_a_hold_that_ended_does_not_commit_and_reopens_admission() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let gate = std::sync::RwLock::new(true);
        let late = AtomicUsize::new(0);
        let committed = AtomicBool::new(false);
        let holds = Mutex::new(vec![held("agent-a")]);
        let nothing_busy = || Vec::<String>::new();
        // No hold ever gets this id: the hold the watchdog decided on is gone at the commit.
        assert_eq!(
            commit_safe_point_into(
                &gate,
                &late,
                &committed,
                &holds,
                &nothing_busy,
                None,
                Some(Hold::AppLock(u64::MAX))
            ),
            SafePointCommit::HoldEnded(vec![held("agent-a")])
        );
        assert!(!*gate.read().unwrap(), "admission is open again");
        assert!(!committed.load(Ordering::SeqCst), "nothing committed");
        assert!(
            lock(&holds).is_empty(),
            "the reopen hands back what it held"
        );
    }

    #[tokio::test]
    async fn hot_reload_refuses_when_history_is_busy_even_with_full_queue_and_spoils_late_writes() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let root = crate::test_support::TestTempDir::new("hot-reload-busy-history");
        let store = crate::history::OperationalHistoryStore::open(root.path().join("history.db"))
            .expect("open history");
        store.set_writer_caller_wait_for_test(Duration::from_millis(80));
        store
            .set_writer_limits_for_test(2, crate::history::OPERATIONAL_HISTORY_PENDING_BYTES_LIMIT);

        // External writer holds operational.db so history stays queued up to a full queue.
        let mut other = rusqlite::Connection::open(store.path()).unwrap();
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let tx = other
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .unwrap();
            tx.execute(
                "CREATE TABLE IF NOT EXISTS _row3170_lock_probe (id INTEGER PRIMARY KEY)",
                [],
            )
            .unwrap();
            locked_tx.send(()).unwrap();
            let _ = release_rx.recv();
            tx.commit().unwrap();
        });
        locked_rx.recv().unwrap();

        for text in ["kept-1", "kept-2"] {
            let ev = crate::history::HistoryEvent::operational(
                store.reserve_sequence(),
                crate::history::HistoryEventKind::Notice,
                Some(crate::history::HistoryEventRole::System),
                Some(text.into()),
                Default::default(),
                crate::history::HistoryEventTurnContext {
                    session_id: Some("s1".into()),
                    agent_id: Some("a1".into()),
                    ..Default::default()
                },
            );
            assert_eq!(
                store.append_outcome(&ev).unwrap(),
                crate::history::HistoryWriteOutcome::KeptPending
            );
        }
        // Queue is now full (2/2).
        assert!(store.ensure_writable_for_admission().is_err());

        // 1. wait_for_safe_point_with_history refuses with the unwritten count and leaves admission open.
        let closed = AtomicBool::new(false);
        let mut history_wait_since = None;
        let err = wait_for_safe_point_with_history(
            &|| Vec::new(),
            &|| store.pending_write_counts().0,
            None,
            Some(Duration::from_millis(120)),
            &mut history_wait_since,
            None,
            Duration::from_millis(20),
            &|| closed.store(true, Ordering::SeqCst),
            &|| closed.store(false, Ordering::SeqCst),
            &test_progress(),
        )
        .await
        .expect_err("hot reload must be refused while unwritten records remain in memory");
        assert!(
            err.to_string().contains("2 unwritten record"),
            "refusal must name unwritten count, got: {err}"
        );
        assert!(
            !closed.load(Ordering::SeqCst),
            "admission must remain open when reload is refused"
        );
        assert_eq!(
            store.pending_write_counts().0,
            2,
            "old kernel must retain every pending record in memory after refusal"
        );

        // 2. Even if a write lands after safe point during terminal handover, commit is spoiled.
        let gate = std::sync::RwLock::new(true);
        let late = AtomicUsize::new(0);
        let committed = AtomicBool::new(false);
        let holds = Mutex::new(vec![held("agent-a")]);
        assert_eq!(
            commit_safe_point_with_history(
                &gate,
                &late,
                &committed,
                &holds,
                &|| Vec::new(),
                &|| store.pending_write_counts().0,
                None,
                None,
            ),
            SafePointCommit::Spoiled(vec![held("agent-a")])
        );
        assert!(!*gate.read().unwrap(), "spoiled commit reopens admission");
        assert!(
            !committed.load(Ordering::SeqCst),
            "handover must not commit"
        );

        // 3. Once the external lock clears, every retained record commits cleanly with zero loss,
        // and the next safe point succeeds.
        release_tx.send(()).unwrap();
        holder.join().unwrap();
        store.flush_pending_writes(Duration::from_secs(5)).unwrap();
        assert_eq!(store.pending_write_counts().0, 0);
        let events = store.load_session_events("s1", Some("a1")).unwrap();
        let texts: Vec<_> = events.iter().filter_map(|e| e.content.as_deref()).collect();
        assert_eq!(texts, ["kept-1", "kept-2"]);

        let mut history_wait_since = None;
        wait_for_safe_point_with_history(
            &|| Vec::new(),
            &|| store.pending_write_counts().0,
            None,
            Some(Duration::from_secs(1)),
            &mut history_wait_since,
            None,
            Duration::from_millis(20),
            &|| closed.store(true, Ordering::SeqCst),
            &|| closed.store(false, Ordering::SeqCst),
            &test_progress(),
        )
        .await
        .expect("safe point succeeds once pending history is flushed");
    }

    #[tokio::test]
    async fn hot_reload_starts_history_flush_patience_after_turns_finish() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let started = Instant::now();
        let closed = AtomicBool::new(false);
        let patience = Duration::from_millis(80);
        // Simulate a planned reload (deadline: None) while a turn runs longer than
        // the history flush patience (140 ms > 80 ms), then ends and leaves 1 normal
        // settlement write in flight for 30 ms (< 80 ms) before draining to 0.
        let busy_probe = || {
            if started.elapsed() < Duration::from_millis(140) {
                vec!["agent-long-turn".to_string()]
            } else {
                Vec::new()
            }
        };
        let pending_probe = || {
            let elapsed = started.elapsed();
            if elapsed >= Duration::from_millis(140) && elapsed < Duration::from_millis(170) {
                1
            } else {
                0
            }
        };
        let mut history_wait_since = None;
        wait_for_safe_point_with_history(
            &busy_probe,
            &pending_probe,
            None,
            Some(patience),
            &mut history_wait_since,
            None,
            Duration::from_millis(10),
            &|| closed.store(true, Ordering::SeqCst),
            &|| closed.store(false, Ordering::SeqCst),
            &test_progress(),
        )
        .await
        .expect("normal history flush after a long running turn must not be refused");
        assert!(closed.load(Ordering::SeqCst));
    }

    #[test]
    fn the_commit_check_refuses_when_something_is_busy_at_the_last_moment() {
        use std::sync::atomic::{AtomicBool, AtomicUsize};
        let gate = std::sync::RwLock::new(true);
        let late = AtomicUsize::new(0);
        let committed = AtomicBool::new(false);
        let no_holds = Mutex::new(Vec::new());
        let busy = || vec!["run-a".to_string()];
        assert_eq!(
            commit_safe_point_into(&gate, &late, &committed, &no_holds, &busy, None, None),
            SafePointCommit::Spoiled(Vec::new())
        );
        assert!(!*gate.read().unwrap());
    }

    fn held(agent: &str) -> HeldForReload {
        HeldForReload {
            session_id: "room-1".into(),
            agent_id: agent.into(),
            work: HeldForReloadWork::PromotedPrompt {
                prompt_id: format!("prompt-{agent}"),
            },
        }
    }

    #[test]
    fn a_spoiled_commit_hands_back_the_work_held_while_admission_was_closed() {
        use std::sync::atomic::{AtomicBool, AtomicUsize};
        let gate = std::sync::RwLock::new(true);
        let late = AtomicUsize::new(0);
        let committed = AtomicBool::new(false);
        let holds = Mutex::new(Vec::new());
        let busy = || vec!["run-a".to_string()];
        assert!(admit_into(&gate).is_err());
        assert_eq!(hold_into(&gate, &holds, held("agent-a")), None);
        assert_eq!(
            commit_safe_point_into(&gate, &late, &committed, &holds, &busy, None, None),
            SafePointCommit::Spoiled(vec![held("agent-a")]),
            "the reopen takes what was held, for the caller to start"
        );
        assert!(!*gate.read().unwrap());
        assert!(lock(&holds).is_empty());
    }

    #[test]
    fn a_hold_registered_after_admission_reopened_starts_at_once() {
        let gate = std::sync::RwLock::new(true);
        let holds = Mutex::new(Vec::new());
        // The refusal and the hold are not one step: the reload reopens admission between them,
        // and its drain finds nothing yet.
        assert!(admit_into(&gate).is_err());
        *gate.write().unwrap() = false;
        assert!(std::mem::take(&mut *lock(&holds)).is_empty());
        assert_eq!(
            hold_into(&gate, &holds, held("agent-a")),
            Some(held("agent-a")),
            "the hold is not parked behind a reopen that already happened"
        );
        assert!(lock(&holds).is_empty());
    }

    #[test]
    fn a_hold_racing_a_reopen_is_either_drained_by_it_or_started_at_once() {
        let gate = std::sync::Arc::new(std::sync::RwLock::new(true));
        for _ in 0..200 {
            *gate.write().unwrap() = true;
            let holds = std::sync::Arc::new(Mutex::new(Vec::new()));
            let reopen = {
                let (gate, holds) = (gate.clone(), holds.clone());
                std::thread::spawn(move || {
                    *gate.write().unwrap() = false;
                    std::mem::take(&mut *lock(&holds))
                })
            };
            let started = hold_into(&gate, &holds, held("agent-a"));
            let drained = reopen.join().unwrap();
            assert_eq!(
                usize::from(started.is_some()) + drained.len(),
                1,
                "the held work is started exactly once"
            );
            assert!(lock(&holds).is_empty());
        }
    }

    #[tokio::test]
    async fn a_requests_deadline_is_fixed_when_it_is_enqueued_not_when_it_is_dequeued() {
        let (requests, mut queue) = tokio::sync::mpsc::unbounded_channel::<RestartRequest>();
        let before = Instant::now();
        let _first = enqueue_restart(&requests, None, "test".into(), None).unwrap();
        let _second = enqueue_restart(&requests, None, "test".into(), None).unwrap();
        // Another reload holds the queue; the second request is dequeued much later.
        tokio::time::sleep(Duration::from_millis(60)).await;
        let first = queue.recv().await.unwrap();
        let second = queue.recv().await.unwrap();
        let patience = requested_reload_patience();
        for request in [&first, &second] {
            assert!(request.deadline >= before + patience);
            assert!(
                request.deadline <= Instant::now() + patience - Duration::from_millis(40),
                "the deadline did not restart when the request was dequeued"
            );
        }
    }

    #[test]
    fn a_requested_restart_is_refused_before_its_requester_stops_waiting() {
        // The refusal, with the busy turns named, reaches the requester inside its own wait,
        // and the verification keeps its time: a reload it was told did not prepare never commits.
        assert!(requested_reload_patience() + VERIFY_TIMEOUT <= request_wait());
        assert!(requested_reload_patience() > Duration::ZERO);
    }

    #[test]
    fn admission_is_refused_while_a_reload_holds_it_closed_and_opens_again() {
        let gate = std::sync::RwLock::new(false);
        assert!(admit_into(&gate).is_ok());
        *gate.write().unwrap() = true;
        let refused = admit_into(&gate).unwrap_err();
        assert!(refused.contains("try again"), "{refused}");
        *gate.write().unwrap() = false;
        assert!(admit_into(&gate).is_ok());
    }

    #[tokio::test]
    async fn a_reload_goes_ahead_when_every_running_turn_can_be_handed_over() {
        let nothing_busy = || Vec::<String>::new();
        safe_point(
            &nothing_busy,
            Some(Instant::now() + Duration::from_millis(200)),
            Duration::from_millis(10),
        )
        .await
        .expect("no busy turn: nothing to wait for");
    }

    #[tokio::test]
    async fn a_reload_waits_for_a_busy_turn_to_reach_a_safe_point() {
        let polls = std::sync::atomic::AtomicUsize::new(0);
        let busy_twice = || {
            if polls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < 2 {
                vec!["run-a".to_string()]
            } else {
                Vec::new()
            }
        };
        safe_point(
            &busy_twice,
            Some(Instant::now() + Duration::from_secs(5)),
            Duration::from_millis(10),
        )
        .await
        .expect("the turn became safe within the wait");
        assert!(polls.load(std::sync::atomic::Ordering::SeqCst) >= 3);
    }

    #[tokio::test]
    async fn a_reload_is_refused_with_the_busy_turns_named_when_none_reaches_a_safe_point() {
        let started = Instant::now();
        let busy = || vec!["run-b".to_string(), "run-a".to_string()];
        let reason = safe_point(
            &busy,
            Some(Instant::now() + Duration::from_millis(150)),
            Duration::from_millis(10),
        )
        .await
        .expect_err("a turn that never frees up refuses the reload");
        assert!(started.elapsed() >= Duration::from_millis(150));
        assert!(
            reason.contains("run-a") && reason.contains("run-b"),
            "{reason}"
        );
        assert!(reason.contains("2 running agent turns"), "{reason}");
        assert!(
            !reason.contains("Error") && !reason.contains("panicked"),
            "{reason}"
        );
    }

    #[tokio::test]
    async fn a_refused_reload_changes_nothing_and_a_second_attempt_can_go_ahead() {
        let busy = std::sync::atomic::AtomicBool::new(true);
        let probe = || {
            if busy.load(std::sync::atomic::Ordering::SeqCst) {
                vec!["run-a".to_string()]
            } else {
                Vec::new()
            }
        };
        safe_point(
            &probe,
            Some(Instant::now() + Duration::from_millis(50)),
            Duration::from_millis(10),
        )
        .await
        .unwrap_err();
        assert!(!handing_over(), "a refusal prepares no handover");
        busy.store(false, std::sync::atomic::Ordering::SeqCst);
        safe_point(
            &probe,
            Some(Instant::now() + Duration::from_millis(50)),
            Duration::from_millis(10),
        )
        .await
        .expect("the second attempt goes ahead");
    }

    #[tokio::test]
    async fn a_reload_without_a_deadline_waits_for_the_safe_point_however_long_it_takes() {
        let polls = std::sync::atomic::AtomicUsize::new(0);
        let busy_for_a_while = || {
            if polls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < 30 {
                vec!["run-a".to_string()]
            } else {
                Vec::new()
            }
        };
        safe_point(&busy_for_a_while, None, Duration::from_millis(5))
            .await
            .expect("no deadline: the kernel never gives up the reload on its own");
    }

    #[test]
    fn the_callers_deadline_is_read_once_from_the_request_file() {
        let dir = std::env::temp_dir().join(format!("hr-request-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let handover = dir.join("handover.json");
        assert_eq!(
            take_reload_deadline(&handover),
            None,
            "no file: no deadline"
        );
        let at = crate::session::unix_epoch_ms() + 5_000;
        std::fs::write(
            reload_request_path(&handover),
            serde_json::json!({ "deadline_unix_ms": at }).to_string(),
        )
        .unwrap();
        let deadline = take_reload_deadline(&handover).expect("the file names a deadline");
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(
            left > Duration::from_secs(3) && left <= Duration::from_secs(5),
            "{left:?}"
        );
        assert!(
            !reload_request_path(&handover).exists(),
            "a deadline belongs to one attempt"
        );
        assert_eq!(take_reload_deadline(&handover), None);
        std::fs::write(reload_request_path(&handover), "not json").unwrap();
        assert_eq!(
            take_reload_deadline(&handover),
            None,
            "an unreadable request is no deadline"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_deadline_already_past_refuses_a_busy_reload_at_once() {
        let dir = std::env::temp_dir().join(format!("hr-past-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let handover = dir.join("handover.json");
        std::fs::write(
            reload_request_path(&handover),
            serde_json::json!({ "deadline_unix_ms": 1 }).to_string(),
        )
        .unwrap();
        let deadline = take_reload_deadline(&handover).unwrap();
        assert!(deadline <= Instant::now());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_taken_preferred_port_falls_back_but_an_exact_port_fails() {
        let holder = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let taken = holder.local_addr().unwrap().port();

        let fallback = tcp_listener(
            "test_preferred",
            "127.0.0.1",
            ListenPort::PreferredElseAny(taken),
        )
        .expect("a taken preferred port falls back to one the OS assigns");
        let port = fallback.local_addr().unwrap().port();
        assert_ne!(port, taken);
        // The table is the process's: a later test that lists the descriptors
        // a hot reload hands over must not find this listener in it.
        let kept = lock(&LISTENERS).remove("test_preferred").unwrap();
        // SAFETY: the kept copy of the listener, owned by the table until removed.
        unsafe { libc::close(kept) };

        let error = tcp_listener("test_exact", "127.0.0.1", ListenPort::Exact(taken))
            .expect_err("a taken exact port is an error");
        assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
        assert!(lock(&LISTENERS).get("test_exact").is_none());
    }

    fn unlocked_vault() -> (crate::test_support::TestTempDir, PathBuf) {
        let owner = crate::test_support::TestTempDir::new("hot-reload-vault");
        let path = owner.join("vault");
        create_chariox_encrypted_vault_for_test(&path, "correct horse battery").unwrap();
        unlock_existing_chariox_encrypted_vault(
            &path,
            "correct horse battery",
            VaultUnlockLease::TtlMinutes(30),
        )
        .unwrap()
        .expect("the passphrase opens the test Vault");
        (owner, path)
    }

    fn is_open(fd: i32) -> bool {
        unsafe { libc::fcntl(fd, libc::F_GETFD) >= 0 }
    }

    #[test]
    fn unlocked_vault_survives_the_swap_and_its_descriptor_is_read_once() {
        crate::test_support::isolated_env_test!();
        let (_owner, path) = unlocked_vault();
        let before = chariox_encrypted_vault_status(&path).unwrap();
        let fd = send_vault_unlocks()
            .unwrap()
            .expect("an unlocked Vault is handed over");
        // The new program starts with nothing unlocked.
        clear_chariox_encrypted_vault_unlock(&path).unwrap();
        assert!(!chariox_encrypted_vault_status(&path).unwrap().unlocked);

        receive_vault_unlocks(fd);
        assert_eq!(chariox_encrypted_vault_status(&path).unwrap(), before);
        assert!(!is_open(fd), "the descriptor is consumed and closed");
        clear_chariox_encrypted_vault_unlock(&path).unwrap();
    }

    #[test]
    fn locked_vault_hands_nothing_over() {
        crate::test_support::isolated_env_test!();
        assert!(send_vault_unlocks().unwrap().is_none());
    }

    #[test]
    fn restart_without_a_handover_starts_locked() {
        crate::test_support::isolated_env_test!();
        let (_owner, path) = unlocked_vault();
        clear_chariox_encrypted_vault_unlock(&path).unwrap();
        std::env::remove_var(HANDOVER_ENV);
        receive();
        assert!(!chariox_encrypted_vault_status(&path).unwrap().unlocked);
    }

    #[test]
    fn handover_file_names_the_descriptor_not_the_keys() {
        let handover = Handover {
            vault_fd: Some(9),
            local_ui_sessions_fd: Some(11),
            ..Handover::default()
        };
        let json = serde_json::to_string(&handover).unwrap();
        assert!(json.contains("\"vault_fd\":9"));
        assert!(json.contains("\"local_ui_sessions_fd\":11"));
        assert!(!json.contains("key"));
    }

    #[test]
    fn local_ui_sessions_hand_over_in_memory_with_timestamps_unchanged() {
        let _ = take_local_ui_sessions();
        let mut sessions = BTreeMap::new();
        sessions.insert("cookie-alpha-secret".to_owned(), 1_700_000_001_234);
        sessions.insert("cookie-beta-secret".to_owned(), 1_700_000_009_876);

        let prepared = PreparedForTests::new();
        stage_local_ui_sessions(&sessions);

        let mut captured_doc = None;
        pass_prepared_document_to_next_program_for_tests(prepared, |doc| {
            captured_doc = Some(doc.to_string());
        });
        let doc = captured_doc.expect("handover document written");
        assert!(
            !doc.contains("cookie-alpha-secret") && !doc.contains("cookie-beta-secret"),
            "session cookies must never reach the handover JSON document: {doc}"
        );
        assert!(
            doc.contains("\"local_ui_sessions_fd\":"),
            "handover document must name the in-memory descriptor: {doc}"
        );

        assert_eq!(take_local_ui_sessions(), sessions);
        assert!(
            take_local_ui_sessions().is_empty(),
            "received local UI sessions must be consumed once"
        );
    }

    #[test]
    fn local_ui_sessions_are_not_handed_over_without_a_prepared_swap() {
        let _ = take_local_ui_sessions();
        let mut sessions = BTreeMap::new();
        sessions.insert("cookie-stopped-secret".to_owned(), 1_700_000_005_000);
        // No prepared swap (normal stop or crash): staging is a no-op.
        stage_local_ui_sessions(&sessions);
        assert!(take_local_ui_sessions().is_empty());

        // Staging during a prepared swap that is later dropped (stop) clears it.
        {
            let _prepared = PreparedForTests::new();
            stage_local_ui_sessions(&sessions);
        }
        let prepared = PreparedForTests::new();
        pass_prepared_to_next_program_for_tests(prepared);
        assert!(take_local_ui_sessions().is_empty());
    }

    /// The program a reload in these tests would replace the test with: it only says so.
    fn start_a_program_that_reports_it_replaced_the_kernel() {
        let _ = START.set(Start {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                "echo the-program-was-replaced >&2; exit 3".into(),
            ],
            env: Vec::new(),
        });
    }

    /// Runs `name` alone in a child process with `child` set, for a test that ends its process.
    /// The child's temporary directory is `temp`: a process that ends skips its own cleanup, so
    /// the caller owns and removes what the child leaves there.
    fn run_child(
        name: &str,
        child: &str,
        temp: &std::path::Path,
    ) -> (std::process::Output, String) {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([name.split_once("::").unwrap().1, "--exact", "--nocapture"])
            .env(child, "1")
            .env("TMPDIR", temp)
            .output()
            .unwrap();
        let diagnostic = String::from_utf8_lossy(&output.stderr).into_owned();
        (output, diagnostic)
    }

    #[test]
    fn a_stop_signal_while_the_final_handover_is_written_ends_the_reload_within_the_stop_budget() {
        const CHILD: &str = "CHARIOX_RELOAD_HANDOVER_WRITE_STOP_TEST";
        let name = concat!(
            module_path!(),
            "::a_stop_signal_while_the_final_handover_is_written_ends_the_reload_within_the_stop_budget"
        );
        if std::env::var_os(CHILD).is_some() {
            use std::os::unix::ffi::OsStrExt as _;
            // A kernel of its own, as the service starts it: the stop deadline ends it whole.
            crate::runtime::containment::establish().expect("the test kernel's own cgroup");
            let _watchdog = crate::shutdown::ShutdownWatchdog::install().unwrap();
            start_a_program_that_reports_it_replaced_the_kernel();
            // The handover write waits for a reader that never comes, as on a stalled filesystem.
            let path = std::env::temp_dir().join("handover.json");
            let partial =
                std::ffi::CString::new(path.with_extension("partial").as_os_str().as_bytes())
                    .unwrap();
            assert_eq!(unsafe { libc::mkfifo(partial.as_ptr(), 0o600) }, 0);
            *lock(&PREPARED) = Some(Prepared::new(Vec::new(), path, None));
            crate::shutdown::begin_hot_reload();
            let writing = std::thread::spawn(replace_program);
            std::thread::sleep(Duration::from_millis(300));
            assert!(!writing.is_finished(), "the handover write did not wait");
            eprintln!("stop-requested");
            reload_becomes_stop("SIGTERM");
            std::thread::sleep(Duration::from_secs(30));
            panic!("the stop did not end the hot reload");
        }
        let temp = tempfile::tempdir().unwrap();
        let started = Instant::now();
        let (output, diagnostic) = run_child(name, CHILD, temp.path());
        // The deadline's one write ended the kernel with all it started (`runtime::containment`).
        assert_eq!(
            std::os::unix::process::ExitStatusExt::signal(&output.status),
            Some(libc::SIGKILL),
            "{diagnostic}"
        );
        assert!(started.elapsed() < Duration::from_secs(25), "{diagnostic}");
        let stop = diagnostic.find("stop-requested").expect(&diagnostic);
        assert!(diagnostic[stop..].contains("abandoning"), "{diagnostic}");
        assert!(
            diagnostic.contains("ending every provider process and the kernel"),
            "{diagnostic}"
        );
        // The stop exits the child without its drops: what it made is here, for this test to end.
        let left: Vec<_> = std::fs::read_dir(temp.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, ["handover.partial"]);
    }

    #[test]
    fn a_stop_signal_that_arrived_during_the_final_handover_write_keeps_the_program() {
        const CHILD: &str = "CHARIOX_RELOAD_STOP_BEFORE_EXEC_TEST";
        let name = concat!(
            module_path!(),
            "::a_stop_signal_that_arrived_during_the_final_handover_write_keeps_the_program"
        );
        if std::env::var_os(CHILD).is_some() {
            start_a_program_that_reports_it_replaced_the_kernel();
            let path = std::env::temp_dir().join("handover.json");
            *lock(&PREPARED) = Some(Prepared::new(Vec::new(), path.clone(), None));
            // `replace_program` already holds the swap, as during its handover write.
            let prepared = lock(&PREPARED).take();
            reload_becomes_stop("SIGTERM");
            *lock(&PREPARED) = prepared;
            assert_eq!(replace_program(), None);
            assert!(!path.exists(), "the dropped handover was left behind");
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let (output, diagnostic) = run_child(name, CHILD, temp.path());
        assert!(output.status.success(), "{diagnostic}");
        assert!(
            !diagnostic.contains("the-program-was-replaced"),
            "{diagnostic}"
        );
    }

    /// Holds the process-spawn owner until released, as a slow spawn ahead of the exec does.
    struct HeldSpawn {
        held: std::sync::mpsc::Sender<()>,
        released: std::sync::mpsc::Receiver<()>,
    }

    impl portable_pty::SlavePty for HeldSpawn {
        fn spawn_command(
            &self,
            _command: portable_pty::CommandBuilder,
        ) -> anyhow::Result<Box<dyn portable_pty::Child + Send + Sync>> {
            let _ = self.held.send(());
            let _ = self.released.recv();
            anyhow::bail!("the held spawn was released")
        }
    }

    #[test]
    fn a_stop_signal_while_the_exec_waits_for_the_process_owner_keeps_the_program() {
        const CHILD: &str = "CHARIOX_RELOAD_STOP_WHILE_EXEC_WAITS_TEST";
        let name = concat!(
            module_path!(),
            "::a_stop_signal_while_the_exec_waits_for_the_process_owner_keeps_the_program"
        );
        if std::env::var_os(CHILD).is_some() {
            start_a_program_that_reports_it_replaced_the_kernel();
            let path = std::env::temp_dir().join("handover.json");
            *lock(&PREPARED) = Some(Prepared::new(Vec::new(), path.clone(), None));
            let (held, holding) = std::sync::mpsc::channel();
            let (release, released) = std::sync::mpsc::channel();
            let spawn = std::thread::spawn(move || {
                crate::process_spawn::spawn_pty(
                    Box::new(HeldSpawn { held, released }),
                    portable_pty::CommandBuilder::new("/bin/true"),
                    &crate::runtime::process_resources::Run::new("reload-held-spawn").unwrap(),
                )
            });
            holding.recv().unwrap();
            let (queued, exec_waits) = std::sync::mpsc::channel();
            crate::process_spawn::notify_next_queued_for_tests(queued);
            let replacing = std::thread::spawn(replace_program);
            // The handover is written and the children are ended: the exec waits for the owner.
            exec_waits
                .recv_timeout(Duration::from_secs(10))
                .expect("the exec never waited for the process owner");
            reload_becomes_stop("SIGTERM");
            release.send(()).unwrap();
            assert!(spawn.join().unwrap().is_err());
            assert_eq!(replacing.join().unwrap(), None);
            assert!(!path.exists(), "the dropped handover was left behind");
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let (output, diagnostic) = run_child(name, CHILD, temp.path());
        assert!(output.status.success(), "{diagnostic}");
        assert!(
            !diagnostic.contains("the-program-was-replaced"),
            "{diagnostic}"
        );
    }

    fn write_verify_script(path: &std::path::Path, body: &str) {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::write(path, body).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn open_test_terminal(root: &std::path::Path) -> (RoomTerminalService, PathBuf) {
        let terminals_root = root.join("terminals");
        let service = RoomTerminalService::new(terminals_root.clone()).unwrap();
        let opened = service
            .open(crate::room_terminal::OpenRoomTerminal {
                stdin: None,
                project_environment: Default::default(),
                scope: crate::room_terminal::TerminalScope::room("room-1"),
                working_directory: root.to_path_buf(),
                cols: 80,
                rows: 24,
                title: None,
                opened_by: crate::room_terminal::TerminalActor::User,
                command: Some(vec!["/bin/sh".into(), "-c".into(), "sleep 30".into()]),
            })
            .expect("terminal opens");
        let record_path = terminals_root.join(format!("{}.json", opened.terminal_id));
        assert!(record_path.exists(), "opened terminal saved its record");
        // Removing the record file before `prepare` lets the test detect whether
        // `RoomTerminalService::hand_over` ran and persisted it again.
        std::fs::remove_file(&record_path).unwrap();
        (service, record_path)
    }

    #[test]
    fn a_reload_whose_hold_ends_during_verification_refuses_before_closing_admission_or_handing_over_terminals(
    ) {
        const CHILD: &str = "CHARIOX_RELOAD_HOLD_ENDED_DURING_VERIFY_TEST";
        let name = concat!(
            module_path!(),
            "::a_reload_whose_hold_ends_during_verification_refuses_before_closing_admission_or_handing_over_terminals"
        );
        if std::env::var_os(CHILD).is_some() {
            use std::os::unix::ffi::OsStrExt as _;
            use std::sync::atomic::{AtomicUsize, Ordering};
            let temp = std::env::temp_dir();
            let started = temp.join("verify-started");
            let release = temp.join("verify-release");
            let fifo = std::ffi::CString::new(release.as_os_str().as_bytes()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
            let script = temp.join("fake-kernel.sh");
            write_verify_script(
                &script,
                &format!(
                    "#!/bin/sh\n: > '{}'\nread _ < '{}'\necho {HANDOVER_FORMAT}\n",
                    started.display(),
                    release.display(),
                ),
            );
            let _ = START.set(Start {
                program: script,
                args: Vec::new(),
                env: Vec::new(),
            });
            let probes = std::sync::Arc::new(AtomicUsize::new(0));
            let probe_count = probes.clone();
            watch_busy_turns(move || {
                probe_count.fetch_add(1, Ordering::SeqCst);
                Vec::new()
            });
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let _entered = runtime.enter();
            let (terminals, record_path) = open_test_terminal(&temp);
            let mark = crate::runtime::app_lock::mark_holder("verify_hold_test");
            let hold = Hold::AppLock(
                crate::runtime::app_lock::current_holder()
                    .expect("hold is active")
                    .id,
            );
            let releaser = std::thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(5);
                while !started.exists() {
                    assert!(Instant::now() < deadline, "verify script never started");
                    std::thread::sleep(Duration::from_millis(10));
                }
                drop(mark);
                std::fs::write(&release, b"\n").unwrap();
            });
            let result = runtime
                .block_on(tokio::time::timeout(
                    Duration::from_secs(15),
                    prepare(
                        &terminals,
                        &temp.join("handover.json"),
                        None,
                        Some(hold),
                        "test",
                        None,
                    ),
                ))
                .expect("prepare finished within timeout");
            releaser.join().unwrap();
            let record_rewritten = record_path.exists();
            terminals.shutdown();
            assert_eq!(result.err(), Some(ReloadRefusal::HoldEnded));
            assert_eq!(
                probes.load(Ordering::SeqCst),
                0,
                "safe-point wait and admission close must not run once the hold ended during verify"
            );
            assert!(
                !record_rewritten,
                "terminals must not be handed over once the hold ended during verify"
            );
            assert!(admit_provider_work().is_ok());
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let (output, diagnostic) = run_child(name, CHILD, temp.path());
        assert!(output.status.success(), "{diagnostic}");
    }

    #[test]
    fn a_reload_whose_hold_ends_during_safe_point_wait_refuses_before_closing_admission_or_handing_over_terminals(
    ) {
        const CHILD: &str = "CHARIOX_RELOAD_HOLD_ENDED_DURING_SAFE_POINT_TEST";
        let name = concat!(
            module_path!(),
            "::a_reload_whose_hold_ends_during_safe_point_wait_refuses_before_closing_admission_or_handing_over_terminals"
        );
        if std::env::var_os(CHILD).is_some() {
            use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
            let temp = std::env::temp_dir();
            let script = temp.join("fake-kernel.sh");
            write_verify_script(&script, &format!("#!/bin/sh\necho {HANDOVER_FORMAT}\n"));
            let _ = START.set(Start {
                program: script,
                args: Vec::new(),
                env: Vec::new(),
            });
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let _entered = runtime.enter();
            let (terminals, record_path) = open_test_terminal(&temp);
            let mark = std::sync::Arc::new(Mutex::new(Some(
                crate::runtime::app_lock::mark_holder("safe_point_hold_test"),
            )));
            let hold = Hold::AppLock(
                crate::runtime::app_lock::current_holder()
                    .expect("hold is active")
                    .id,
            );
            let probes = std::sync::Arc::new(AtomicUsize::new(0));
            let closed_seen = std::sync::Arc::new(AtomicBool::new(false));
            let probe_count = probes.clone();
            let closed_flag = closed_seen.clone();
            watch_busy_turns(move || {
                let n = probe_count.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    // The hold ends while a running turn keeps the reload waiting for a safe point.
                    drop(mark.lock().unwrap().take());
                    vec!["run-a".to_string()]
                } else {
                    // `commit_safe_point_into` holds the write lock while probing `busy`, so use
                    // `try_read` to observe a closed/locked gate without self-deadlocking.
                    let is_closed = match ADMISSION_CLOSED.try_read() {
                        Ok(closed) => *closed,
                        Err(_) => true,
                    };
                    if is_closed {
                        closed_flag.store(true, Ordering::SeqCst);
                    }
                    Vec::new()
                }
            });
            let result = runtime
                .block_on(tokio::time::timeout(
                    Duration::from_secs(15),
                    prepare(
                        &terminals,
                        &temp.join("handover.json"),
                        None,
                        Some(hold),
                        "test",
                        None,
                    ),
                ))
                .expect("prepare finished within timeout");
            let record_rewritten = record_path.exists();
            terminals.shutdown();
            assert_eq!(result.err(), Some(ReloadRefusal::HoldEnded));
            assert!(
                !closed_seen.load(Ordering::SeqCst),
                "provider admission must not close after the hold ended during the safe-point wait"
            );
            assert_eq!(
                probes.load(Ordering::SeqCst),
                1,
                "safe-point wait must stop before polling again or closing admission"
            );
            assert!(
                !record_rewritten,
                "terminals must not be handed over once the hold ended during the safe-point wait"
            );
            assert!(admit_provider_work().is_ok());
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let (output, diagnostic) = run_child(name, CHILD, temp.path());
        assert!(output.status.success(), "{diagnostic}");
    }

    #[test]
    fn row1900_a_run_that_worked_on_and_its_client_follow_the_joined_account() {
        for (run_id, owner) in [
            ("run-row1900-joined", "person-earlier"),
            ("run-row1900-other", "someone-else"),
        ] {
            let run = handed_over_run(run_id, owner);
            hold_unclaimed_run_for_tests(run_after_handover_for_tests(&run));
            lock(&RECEIVED_ATTACHMENTS).push(AttachmentHandover {
                id: run_id.into(),
                session_id: "session-1".into(),
                client_id: "client".into(),
                capability_level: crate::attachment::ClientCapabilityLevel::FullTerminal,
                owner_user_id: owner.into(),
            });
        }
        handed_over_things_change_owner(&["person-earlier".into()], "person-now");
        for (run_id, owner) in [
            ("run-row1900-joined", "person-now"),
            ("run-row1900-other", "someone-else"),
        ] {
            assert_eq!(lock(&UNCLAIMED_RUNS)[run_id].owner_user_id(), owner);
            forget_unclaimed_run_for_test(run_id);
            let mut attachments = lock(&RECEIVED_ATTACHMENTS);
            let index = attachments.iter().position(|it| it.id == run_id).unwrap();
            assert_eq!(attachments.remove(index).owner_user_id, owner);
        }
    }

    fn handed_over_run(run_id: &str, owner: &str) -> crate::provider::RuntimeProviderRun {
        let mut run = crate::provider::RuntimeProviderRun::new(
            run_id,
            &crate::provider::LaunchProviderRequest::new(
                "session-1",
                "antigravity",
                "antigravity",
                "default",
                "gemini-4-neon",
            ),
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: "antigravity:acp".into(),
                pty_target: None,
                pty_program: None,
                pty_args: vec![],
                pty_env: Default::default(),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: None,
            },
        );
        run.follow_joined_account(owner);
        run
    }

    #[test]
    fn row1088_run_identity_handover_preserves_settings_stale() {
        let mut run = crate::provider::RuntimeProviderRun::new(
            "run-stale-handover",
            &crate::provider::LaunchProviderRequest::new(
                "session-1",
                "antigravity",
                "antigravity",
                "default",
                "gemini-4-neon",
            ),
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: "antigravity:acp".into(),
                pty_target: None,
                pty_program: None,
                pty_args: vec![],
                pty_env: Default::default(),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: None,
            },
        );
        assert!(!run.settings_stale());
        assert!(!run_after_handover_for_tests(&run).settings_stale());
        run.mark_settings_stale();
        assert!(
            run_after_handover_for_tests(&run).settings_stale(),
            "hot-reload RunIdentity must retain settings_stale so adopted runs retire after turn end"
        );
    }

    #[test]
    fn row637_deferred_stop_during_handover_routes_provider_to_retiring_and_blocks_claim() {
        crate::test_support::isolated_env_test!();
        let mut child = Command::new("sleep").arg("60").spawn().unwrap();
        let pid = child.id();
        let prepared = PreparedForTests::new();
        let mut request = crate::provider::LaunchProviderRequest::new(
            "session-r637",
            "antigravity",
            "antigravity",
            "default",
            "gemini-4-neon",
        );
        request.agent_id = Some("agent-r637".into());
        let run = crate::provider::RuntimeProviderRun::new(
            "run-r637-deferred",
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: "antigravity:acp".into(),
                pty_target: None,
                pty_program: None,
                pty_args: vec![],
                pty_env: Default::default(),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: None,
            },
        );
        let (in_read, in_write) = os_pipe_fds();
        let (out_read, out_write) = os_pipe_fds();
        let (err_read, err_write) = os_pipe_fds();
        unsafe {
            libc::close(in_read);
            libc::close(out_write);
            libc::close(err_write);
        }
        let dummy_handover =
            crate::provider::AntigravityHandover::for_tests(pid, in_write, out_read, err_read);
        note_deferred_stop(run.id());
        hand_over_antigravity(&run, dummy_handover);

        let mut saw_deferred_stop = false;
        pass_prepared_document_to_next_program_for_tests(prepared, |doc| {
            saw_deferred_stop = doc["providers"][0]["deferred_stop"] == serde_json::json!(true);
        });
        assert!(
            saw_deferred_stop,
            "Handover JSON must carry deferred_stop=true for a run stopped during handover"
        );
        assert!(
            !provider_handed_over("session-r637", "agent-r637"),
            "a deferred-stop run must not remain adoptable in RECEIVED_PROVIDERS"
        );
        assert!(
            claim_provider_run("session-r637", Some("agent-r637"), "antigravity").is_none(),
            "a follow-up prompt must never claim a provider run whose Stop landed during handover"
        );
        end_cancelled_provider_run("session-r637", "agent-r637");
        match child.wait() {
            Ok(status) => assert!(
                !status.success(),
                "end_cancelled_provider_run must terminate the deferred-stop child process"
            ),
            Err(err) => assert_eq!(
                err.raw_os_error(),
                Some(libc::ECHILD),
                "unexpected wait error after end_cancelled_provider_run: {err}"
            ),
        }
        assert!(
            !std::path::Path::new(&format!("/proc/{pid}/stat")).exists(),
            "deferred-stop child process must be gone after end_cancelled_provider_run"
        );
    }

    #[test]
    fn row637_end_cancelled_provider_run_stops_received_provider_before_followup_claim() {
        crate::test_support::isolated_env_test!();
        let mut child = Command::new("sleep").arg("60").spawn().unwrap();
        let pid = child.id();
        let prepared = PreparedForTests::new();
        let mut request = crate::provider::LaunchProviderRequest::new(
            "session-r637-legacy",
            "antigravity",
            "antigravity",
            "default",
            "gemini-4-neon",
        );
        request.agent_id = Some("agent-r637-legacy".into());
        let run = crate::provider::RuntimeProviderRun::new(
            "run-r637-legacy",
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: "antigravity:acp".into(),
                pty_target: None,
                pty_program: None,
                pty_args: vec![],
                pty_env: Default::default(),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: None,
            },
        );
        let (in_read, in_write) = os_pipe_fds();
        let (out_read, out_write) = os_pipe_fds();
        let (err_read, err_write) = os_pipe_fds();
        unsafe {
            libc::close(in_read);
            libc::close(out_write);
            libc::close(err_write);
        }
        let dummy_handover =
            crate::provider::AntigravityHandover::for_tests(pid, in_write, out_read, err_read);
        hand_over_antigravity(&run, dummy_handover);

        pass_prepared_to_next_program_for_tests(prepared);
        assert!(provider_handed_over(
            "session-r637-legacy",
            "agent-r637-legacy"
        ));

        // Simulates restart_recovery_runtime seeing PromptStatus::Cancelling before promoting any queued prompt.
        end_cancelled_provider_run("session-r637-legacy", "agent-r637-legacy");
        match child.wait() {
            Ok(status) => assert!(
                !status.success(),
                "cancelled prompt recovery must terminate the handed-over child process"
            ),
            Err(err) => assert_eq!(
                err.raw_os_error(),
                Some(libc::ECHILD),
                "unexpected wait error after end_cancelled_provider_run: {err}"
            ),
        }
        assert!(
            !provider_handed_over("session-r637-legacy", "agent-r637-legacy"),
            "cancelled prompt recovery must clear RECEIVED_PROVIDERS before promoting queued prompts"
        );
        assert!(claim_provider_run(
            "session-r637-legacy",
            Some("agent-r637-legacy"),
            "antigravity"
        )
        .is_none());
        assert!(
            !std::path::Path::new(&format!("/proc/{pid}/stat")).exists(),
            "cancelled prompt recovery must end the handed-over child process"
        );
    }

    fn os_pipe_fds() -> (i32, i32) {
        let mut fds = [0i32; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        (fds[0], fds[1])
    }
}
