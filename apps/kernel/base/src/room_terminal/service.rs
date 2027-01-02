// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Terminals of a Room or of the kernel on the kernel's `PtyManager`.
//!
//! The service is authority-free: callers have already decided who may
//! reach a Room's terminals and which actor a request speaks for.

use super::REFUSED_CODE;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use base64::Engine as _;
use rand::RngCore;
use tokio::sync::oneshot;

use super::events::{BoundEvents, CompletionEvents, WatchOwner};
use super::managed_work::ManagedWork;
use super::owner::{TerminalOwner, TerminalState};
use super::shell::login_shell;
use super::shell_marks::ShellIntegration;
use super::store::{TerminalRecord, TerminalStore};
use super::terminal::Terminal;
use super::types::{
    RoomTerminalDriver, RoomTerminalEvent, RoomTerminalEventKind, RoomTerminalInputResult,
    RoomTerminalOutcome, RoomTerminalOutput, RoomTerminalSnapshot, RoomTerminalSummary,
    RoomTerminalWaitResult, RoomTerminalWatch, TerminalActor, TerminalScope,
};
use crate::boundary_stores::ManagedKernelQuiescenceGate;
use crate::error::DaemonError;
use crate::pty::{PtyManager, PtySpawnRequest};
use crate::session::unix_epoch_ms;

#[cfg(unix)]
mod handover;
mod outside_events;
mod pump_task;

#[cfg(unix)]
pub use handover::TerminalHandover;

/// A one-command terminal (opened on the kernel with a command: what `chariox exec` runs) is the
/// kernel's to tidy: it goes as soon as its final output was read. When nobody reads it (the client
/// went away) it goes this long after the command exited: long enough for a client still on its
/// way to read the exit and the output, short enough that a crashed client leaves nothing behind.
pub const ONE_COMMAND_UNREAD_RETENTION: Duration = Duration::from_secs(60);
/// Any other ended terminal an agent opened and no human ever used (a Room terminal whose program
/// ended) stays listed this long, scrollback readable, so the agent can still see how it ended;
/// then the kernel removes it. A terminal a person opened, or one a person typed into, is never
/// removed by the kernel: like a program in a normal OS, only that person closes it.
/// Nothing counts terminals, ended or not, and there is no limit (Miguel 11-24).
pub const AGENT_ENDED_RETENTION: Duration = Duration::from_secs(60 * 60);
/// How often the kernel looks for ended terminals whose time is up. Listing and opening look
/// as well, so a terminal never shows after its time even between two of these.
const ENDED_SWEEP_INTERVAL: Duration = Duration::from_secs(5);
const MAX_INPUT_BYTES: usize = 64 * 1024;
const MAX_OUTPUT_PAGE_BYTES: usize = 256 * 1024;
/// A live reply waits while the program keeps writing: one more display frame each time the
/// output grew, up to four frames, so a burst is one page and an echo waits one frame.
const GATHER_FRAME: Duration = Duration::from_millis(16);
const GATHER_LIMIT: Duration = Duration::from_millis(64);
/// After interactive user input, flush echoed bytes immediately instead of
/// holding them for `GATHER_FRAME`.
const INTERACTIVE_ECHO_WINDOW: Duration = Duration::from_millis(200);
const PUMP_INTERVAL: Duration = Duration::from_millis(100);
const PERSIST_INTERVAL: Duration = Duration::from_secs(1);
/// Below the provider tool limit (Codex gives a tool call 300 s).
pub const MAX_WAIT: Duration = Duration::from_secs(240);

pub fn output_wait(wait: Duration) -> Duration {
    wait.min(MAX_WAIT)
}

/// Kernel-private tokens and configs the user's shell must not inherit.
pub const KERNEL_SECRET_ENVIRONMENT: &[&str] = &[
    "CHARIOX_KERNEL_LOCAL_AUTH_TOKEN",
    "CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE",
    "CHARIOX_RELAY_TOKEN",
    "CHARIOX_CLOUD_RELAY_CONFIG_JSON",
    "CHARIOX_CLOUD_RELAY_CONFIG_PATH",
];

pub struct OpenRoomTerminal {
    pub scope: TerminalScope,
    pub working_directory: PathBuf,
    pub cols: u16,
    pub rows: u16,
    pub title: Option<String>,
    pub opened_by: TerminalActor,
    /// Run this program (argv, no shell) instead of a login shell.
    pub command: Option<Vec<String>>,
    /// What `command` reads on standard input; the terminal when absent.
    pub stdin: Option<super::ProgramInput>,
    /// The Project's Variables and Secret values, as environment variables of this terminal.
    pub project_environment: BTreeMap<String, String>,
}

/// Plain user-facing notice when saved terminal records could not all be read
/// (no file paths, no internal names). Clears automatically once recovery succeeds.
pub const ROOM_TERMINALS_DEGRADED_NOTICE: &str = "Some saved terminals could not be read and were left untouched on disk. Restore or move the unreadable entry, and they will reappear automatically.";

const RECOVERY_RETRY_COOLDOWN: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
struct PathMetaStamp {
    is_dir: bool,
    len: u64,
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    ctime_sec: i64,
    #[cfg(unix)]
    ctime_nsec: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RecoveryWatchStamp {
    root: Option<PathMetaStamp>,
    skipped: Vec<(String, Option<PathMetaStamp>, Option<PathMetaStamp>)>,
}

fn path_meta_stamp(path: &std::path::Path) -> Option<PathMetaStamp> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(PathMetaStamp {
            is_dir: meta.is_dir(),
            len: meta.len(),
            modified: meta.modified().ok(),
            ino: meta.ino(),
            ctime_sec: meta.ctime(),
            ctime_nsec: meta.ctime_nsec(),
        })
    }
    #[cfg(not(unix))]
    {
        Some(PathMetaStamp {
            is_dir: meta.is_dir(),
            len: meta.len(),
            modified: meta.modified().ok(),
        })
    }
}

fn compute_watch_stamp(
    root: &std::path::Path,
    skipped_keys: &std::collections::BTreeSet<String>,
) -> RecoveryWatchStamp {
    let watch_root =
        skipped_keys.is_empty() || skipped_keys.iter().any(|key| key.starts_with("__"));
    let skipped = skipped_keys
        .iter()
        .filter(|key| !key.starts_with("__"))
        .map(|key| {
            let entry_stamp = path_meta_stamp(&root.join(key));
            let tmp_stamp = path_meta_stamp(&root.join(format!("{key}.tmp")));
            (key.clone(), entry_stamp, tmp_stamp)
        })
        .collect();
    RecoveryWatchStamp {
        root: watch_root.then(|| path_meta_stamp(root)).flatten(),
        skipped,
    }
}

struct RecoveryRetryState {
    last_attempt: Instant,
    last_stamp: RecoveryWatchStamp,
    logged_unreadable: std::collections::BTreeSet<String>,
    #[cfg(any(test, feature = "test-support"))]
    scan_count: usize,
}

#[derive(Clone)]
pub struct RoomTerminalService {
    inner: Arc<Inner>,
}

struct Inner {
    state: Mutex<State>,
    /// Serialize terminal creation, recovery retries, Room end, and kernel shutdown.
    lifecycle: Mutex<()>,
    store: TerminalStore,
    recovery_pending: AtomicBool,
    recovery_retry: Mutex<RecoveryRetryState>,
    events: BoundEvents,
    outside_events: std::sync::RwLock<Option<crate::durable_state::DurableKernelStateStore>>,
    shell_integration: ShellIntegration,
    /// The login shell a test opens terminals on, instead of the account's.
    #[cfg(any(test, feature = "test-support"))]
    shell_for_test: Mutex<Option<String>>,
    managed: ManagedWork,
    pump_runtime: OnceLock<tokio::runtime::Handle>,
    /// Set once the sweep of ended terminals runs.
    ended_sweep: OnceLock<()>,
    /// Test clock: added to the wall clock, so a test jumps over the retention.
    #[cfg(any(test, feature = "test-support"))]
    clock_skew_ms: std::sync::atomic::AtomicU64,
}

pub struct State {
    pub terminals: BTreeMap<String, Arc<TerminalOwner>>,
    pub shutdown: bool,
    closed_during_recovery: std::collections::BTreeSet<String>,
    ended_scopes_during_recovery: std::collections::BTreeSet<TerminalScope>,
}

impl RoomTerminalService {
    pub fn process_keys(
        &self,
        scope: impl Into<TerminalScope>,
    ) -> Vec<(
        crate::runtime::process_resources::SessionProcessOwner,
        String,
    )> {
        let scope = scope.into();
        let owners: Vec<_> = self
            .lock()
            .terminals
            .values()
            .filter(|owner| owner.scope == scope)
            .cloned()
            .collect();
        owners
            .iter()
            .filter_map(|owner| {
                let state = owner.lock();
                state.terminal.run_id.as_ref().map(|run| {
                    (
                        crate::runtime::process_resources::SessionProcessOwner::Terminal(
                            state.terminal.record.terminal_id.clone(),
                        ),
                        run.clone(),
                    )
                })
            })
            .collect()
    }
    /// Terminals that ran when the kernel last stopped come back as ended by
    /// the restart, scrollback kept; a hot reload's running terminals go on.
    pub fn new(store_root: PathBuf) -> Result<Self, DaemonError> {
        let shell_integration = ShellIntegration::install(&store_root.with_extension("shell"));
        let store = TerminalStore::new(store_root)?;
        let mut logged_unreadable = std::collections::BTreeSet::new();
        #[cfg(unix)]
        let (terminals, recovery_pending, skipped_keys) = {
            let handovers: BTreeMap<_, _> = crate::hot_reload::take_terminals()
                .into_iter()
                .map(|handover| (handover.terminal_id.clone(), handover))
                .collect();
            let report = store.recover_resilient(
                &handovers.keys().cloned().collect(),
                &Default::default(),
                &Default::default(),
                &mut logged_unreadable,
            );
            let mut degraded = report.is_degraded();
            let mut skipped_keys = report.skipped_keys;
            let (mut terminals, unadopted) = Self::adopt(report.records, handovers);
            for record in &unadopted {
                if let Err(error) = store.save(record) {
                    degraded = true;
                    terminals.remove(&record.terminal_id);
                    let key = format!("{}.json", record.terminal_id);
                    skipped_keys.insert(key.clone());
                    if logged_unreadable.insert(key) {
                        crate::logging::error_with_fields(
                            "room_terminal.recover",
                            "unadopted terminal update could not be saved; left untouched on disk",
                            serde_json::json!({ "reason": error.to_string() }),
                        );
                    }
                }
            }
            (terminals, degraded, skipped_keys)
        };
        #[cfg(not(unix))]
        let (terminals, recovery_pending, skipped_keys) = {
            let report = store.recover_resilient(
                &Default::default(),
                &Default::default(),
                &Default::default(),
                &mut logged_unreadable,
            );
            let degraded = report.is_degraded();
            let skipped_keys = report.skipped_keys;
            let terminals = report
                .records
                .into_iter()
                .map(|record| {
                    (
                        record.terminal_id.clone(),
                        Arc::new(TerminalOwner::new(
                            Terminal::recovered(record),
                            PtyManager::new(),
                        )),
                    )
                })
                .collect();
            (terminals, degraded, skipped_keys)
        };
        let initial_stamp = compute_watch_stamp(store.root(), &skipped_keys);
        let service = Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    terminals,
                    shutdown: false,
                    closed_during_recovery: std::collections::BTreeSet::new(),
                    ended_scopes_during_recovery: std::collections::BTreeSet::new(),
                }),
                lifecycle: Mutex::new(()),
                store,
                recovery_pending: AtomicBool::new(recovery_pending),
                recovery_retry: Mutex::new(RecoveryRetryState {
                    last_attempt: Instant::now(),
                    last_stamp: initial_stamp,
                    logged_unreadable,
                    #[cfg(any(test, feature = "test-support"))]
                    scan_count: 1,
                }),
                events: BoundEvents::default(),
                outside_events: std::sync::RwLock::new(None),
                shell_integration,
                #[cfg(any(test, feature = "test-support"))]
                shell_for_test: Mutex::new(None),
                managed: ManagedWork::default(),
                pump_runtime: OnceLock::new(),
                ended_sweep: OnceLock::new(),
                #[cfg(any(test, feature = "test-support"))]
                clock_skew_ms: std::sync::atomic::AtomicU64::new(0),
            }),
        };
        // Terminals that ended before a restart or hot reload follow the same clock from their
        // recorded end time: what is already due goes now.
        service.expire_ended();
        service.start_ended_sweep();
        for owner in service.owners() {
            if owner.lock().terminal.is_running() {
                service.start_pump(&owner);
            }
        }
        Ok(service)
    }

    /// Where fired watches go. Bound by the event core, which owns them: the service holds the
    /// sink weakly so the sink may hold the runtime that owns this service.
    pub fn bind_events(&self, events: Weak<dyn CompletionEvents>) {
        self.inner.events.bind(events);
    }

    /// Plain user-facing notice when some saved terminal records could not be read
    /// at startup and are awaiting automatic recovery.
    pub fn recovery_notice(&self) -> Option<&'static str> {
        self.inner
            .recovery_pending
            .load(Ordering::Acquire)
            .then_some(ROOM_TERMINALS_DEGRADED_NOTICE)
    }

    /// Re-scans the terminal store only when startup left unreadable or save-blocked
    /// records behind; a healthy kernel executes a single atomic load.
    /// Holds `lifecycle` over the full scan so concurrent opens cannot be rewritten as
    /// ended-by-restart, and throttles unchanged scans to at most once every 30 seconds.
    pub fn retry_pending_recovery(&self) {
        if !self.inner.recovery_pending.load(Ordering::Acquire) {
            return;
        }
        let _lifecycle = self
            .inner
            .lifecycle
            .lock()
            .expect("terminal lifecycle poisoned");
        if !self.inner.recovery_pending.load(Ordering::Acquire) {
            return;
        }
        let mut retry = self
            .inner
            .recovery_retry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let current_stamp = compute_watch_stamp(self.inner.store.root(), &retry.logged_unreadable);
        if retry.last_attempt.elapsed() < RECOVERY_RETRY_COOLDOWN
            && current_stamp == retry.last_stamp
        {
            return;
        }
        let (live_ids, closed_ids, ended_scopes): (
            std::collections::BTreeSet<String>,
            std::collections::BTreeSet<String>,
            std::collections::BTreeSet<TerminalScope>,
        ) = {
            let state = self.lock();
            if state.shutdown {
                return;
            }
            (
                state.terminals.keys().cloned().collect(),
                state.closed_during_recovery.clone(),
                state.ended_scopes_during_recovery.clone(),
            )
        };
        let report = self.inner.store.recover_resilient(
            &live_ids,
            &closed_ids,
            &ended_scopes,
            &mut retry.logged_unreadable,
        );
        let degraded = report.is_degraded();
        let next_stamp = compute_watch_stamp(self.inner.store.root(), &report.skipped_keys);
        retry.last_attempt = Instant::now();
        retry.last_stamp = next_stamp;
        #[cfg(any(test, feature = "test-support"))]
        {
            retry.scan_count += 1;
        }
        let mut state = self.lock();
        if state.shutdown {
            return;
        }
        for record in report.records {
            if state.closed_during_recovery.contains(&record.terminal_id)
                || state.ended_scopes_during_recovery.contains(&record.scope)
            {
                continue;
            }
            state
                .terminals
                .entry(record.terminal_id.clone())
                .or_insert_with(|| {
                    Arc::new(TerminalOwner::new(
                        Terminal::recovered(record),
                        PtyManager::new(),
                    ))
                });
        }
        if !degraded {
            state.closed_during_recovery.clear();
            state.ended_scopes_during_recovery.clear();
            self.inner.recovery_pending.store(false, Ordering::Release);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn recovery_scan_count(&self) -> usize {
        self.inner
            .recovery_retry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .scan_count
    }

    pub fn open(&self, spec: OpenRoomTerminal) -> Result<RoomTerminalSummary, DaemonError> {
        self.retry_pending_recovery();
        validate_size(spec.cols, spec.rows)?;
        self.expire_ended();
        self.start_ended_sweep();
        if !spec.working_directory.is_dir() {
            return Err(refused(format!(
                "the folder `{}` does not exist",
                spec.working_directory.display()
            )));
        }
        let (program, args) = match &spec.command {
            None => {
                let shell = self.login_shell()?;
                let args = self.inner.shell_integration.arguments(&shell);
                (shell, args)
            }
            Some(argv) => {
                let valid = !argv.is_empty()
                    && argv.len() <= 64
                    && !argv[0].is_empty()
                    && argv
                        .iter()
                        .all(|arg| arg.len() <= 4096 && !arg.contains('\0'));
                if !valid {
                    return Err(refused(
                        "command must contain 1-64 arguments, each at most 4096 bytes and \
                         without NUL. For a longer script, send it as stdin (up to 64 KiB, for \
                         example `bash -s`) or upload it to the kernel and pass it as a stdin file"
                            .to_string(),
                    ));
                }
                (argv[0].clone(), argv[1..].to_vec())
            }
        };
        // A program started now is work: it is admitted only while a managed
        // kernel is not being stopped. A shell alone is not work.
        let _admission = match spec.command {
            Some(_) => self
                .inner
                .managed
                .admission()
                .map_err(|error| refuse_fenced(&error))?,
            None => None,
        };
        let creation = self
            .inner
            .lifecycle
            .lock()
            .expect("terminal lifecycle poisoned");
        let title = {
            let state = self.lock();
            if state.shutdown {
                return Err(refused(
                    "this kernel is stopping, so it opens no terminals".to_string(),
                ));
            }
            // No limit on how many terminals a Room or the kernel holds: the machine's own
            // limits (descriptors, memory) refuse what does not fit, and say so.
            let in_scope: Vec<_> = state
                .terminals
                .values()
                .filter(|owner| owner.scope == spec.scope)
                .collect();
            spec.title
                .filter(|title| !title.trim().is_empty())
                .unwrap_or_else(|| next_title(&in_scope))
        };
        let user_interacted = spec.opened_by == TerminalActor::User;
        let terminal_id = random_terminal_id();
        let run_id = format!("room-terminal:{terminal_id}");
        let mut pty = PtyManager::new();
        let mut env = spec.project_environment.clone();
        env.insert("TERM".to_string(), "xterm-256color".to_string());
        let mut reports_first_prompt = false;
        if spec.command.is_none() {
            let marks = self.inner.shell_integration.environment(&program);
            reports_first_prompt = !marks.is_empty();
            env.extend(marks);
            if spec.opened_by == TerminalActor::User {
                if let Some(notice) = super::shell::macos_clipboard_notice() {
                    env.insert(super::shell::MACOS_CLIPBOARD_NOTICE_ENV.to_string(), notice);
                }
            }
        }
        let input = match (&spec.stdin, &spec.command) {
            (Some(input), Some(_)) => Some(super::program_input::prepare(
                input,
                &spec.working_directory,
                &terminal_id,
            )?),
            (Some(_), None) => {
                return Err(refused(
                    "stdin goes to a program: pass the command too".to_string(),
                ))
            }
            (None, _) => None,
        };
        let spooled = input
            .as_ref()
            .filter(|input| input.spooled)
            .map(|input| input.path.clone());
        let discard_spool = || {
            if let Some(path) = &spooled {
                let _ = std::fs::remove_file(path);
            }
        };
        // A command runs like `nohup`: when it exits, Linux hangs up the
        // terminal's foreground group, which would kill a job that is still
        // detaching (`setsid job &`). What stays in the session ends with the sweep.
        let (spawn_program, args) = match &spec.command {
            Some(argv) => {
                let (script, handed) = match &input {
                    Some(input) => (
                        input.wrapper_script(),
                        vec![input.path.display().to_string()],
                    ),
                    None => (super::program_input::NO_INPUT_WRAPPER, Vec::new()),
                };
                (
                    "/bin/sh".to_string(),
                    [
                        vec![
                            "-c".to_string(),
                            script.to_string(),
                            "chariox-command".to_string(),
                        ],
                        handed,
                        argv.clone(),
                    ]
                    .concat(),
                )
            }
            None => (program.clone(), args),
        };
        // What an agent runs never reaches the kernel's secrets; a person's own
        // terminal is theirs.
        let (spawn_program, args) = match &spec.opened_by {
            TerminalActor::Agent(_) => {
                let mut own = self.inner.shell_integration.files();
                own.push(spec.working_directory.clone());
                own.extend(input.as_ref().map(|input| input.path.clone()));
                match crate::provider::state_confinement::confine_command(
                    spawn_program,
                    args,
                    &mut env,
                    own,
                ) {
                    Ok(confined) => confined,
                    Err(error) => {
                        discard_spool();
                        return Err(error);
                    }
                }
            }
            TerminalActor::User => (spawn_program, args),
        };
        pty.spawn_interactive(PtySpawnRequest {
            agent: None,
            process_key: run_id.clone(),
            provider_run_id: run_id.clone(),
            program: spawn_program,
            args,
            env,
            env_remove: KERNEL_SECRET_ENVIRONMENT
                .iter()
                .map(|name| name.to_string())
                .collect(),
            working_directory: Some(spec.working_directory.clone()),
            cols: spec.cols,
            rows: spec.rows,
        })
        .inspect_err(|_| discard_spool())?;
        // A person's own command is counted but never waits for room; what an
        // agent submits may (each submitted Enter sets it for the command it
        // starts, below).
        crate::runtime::process_resources::bind_terminal_for_key(&run_id, reports_first_prompt);
        let shell_pid = pty
            .process_id(&run_id)
            .ok()
            .flatten()
            .and_then(|pid| i32::try_from(pid).ok());
        let record = TerminalRecord {
            terminal_id: terminal_id.clone(),
            scope: spec.scope.clone(),
            title,
            program,
            working_directory: spec.working_directory.display().to_string(),
            cols: spec.cols,
            rows: spec.rows,
            opened_by: spec.opened_by,
            command: spec.command,
            user_interacted,
            created_at_ms: unix_epoch_ms(),
            ended: None,
            ended_at_ms: None,
            scrollback_text: String::new(),
            screen_text: String::new(),
        };
        let terminal = Terminal::running(record, run_id.clone(), shell_pid, reports_first_prompt);
        let (owner, pending, summary) = {
            let mut state = self.lock();
            let pending = match self.inner.store.enqueue_save(&terminal.record) {
                Ok(pending) => pending,
                Err(error) => {
                    drop(state);
                    if let Some(sweep) = &terminal.session_sweep {
                        sweep.stop();
                    }
                    pty.remove_process(&run_id)?;
                    return Err(error);
                }
            };
            let summary = terminal.summary(RoomTerminalDriver::Free);
            let owner = Arc::new(TerminalOwner::new(terminal, pty));
            state.terminals.insert(terminal_id.clone(), owner.clone());
            (owner, pending, summary)
        };
        drop(creation);
        if let Err(error) = pending.wait() {
            self.lock().terminals.remove(&terminal_id);
            let _ = self.stop_owner(&owner, true);
            return Err(error);
        }
        self.report_work();
        self.start_pump(&owner);
        Ok(summary)
    }

    pub fn list(&self, scope: impl Into<TerminalScope>) -> Vec<RoomTerminalSummary> {
        self.retry_pending_recovery();
        self.expire_ended();
        let owners = self.owners_for_scope(&scope.into());
        let mut summaries = Vec::new();
        for owner in owners {
            let Ok(mut state) = owner.lock_open() else {
                continue;
            };
            let TerminalState { pty, terminal, .. } = &mut *state;
            let driver = terminal.current_driver(pty);
            summaries.push(terminal.summary(driver));
        }
        summaries.sort_by_key(|summary| summary.created_at_ms);
        summaries
    }

    pub fn snapshot(
        &self,
        scope: impl Into<TerminalScope>,
        terminal_id: &str,
    ) -> Result<RoomTerminalSnapshot, DaemonError> {
        self.retry_pending_recovery();
        let owner = self.find(&scope.into(), terminal_id)?;
        let mut state = owner.lock_open()?;
        let TerminalState { pty, terminal, .. } = &mut *state;
        let driver = terminal.current_driver(pty);
        Ok(terminal.snapshot(driver))
    }

    /// Write `input` for `actor`, as one unit, unless the one-driver rule
    /// refuses it.
    pub async fn input(
        &self,
        scope: impl Into<TerminalScope>,
        terminal_id: &str,
        actor: &TerminalActor,
        input: &[u8],
    ) -> Result<RoomTerminalInputResult, DaemonError> {
        if input.is_empty() || input.len() > MAX_INPUT_BYTES {
            return Err(refused(format!(
                "terminal input must be 1 to {MAX_INPUT_BYTES} bytes"
            )));
        }
        let owner = self.find(&scope.into(), terminal_id)?;
        let submits = enters(input);
        // Read the shell's latest prompt report before deciding who can type.
        self.pump_terminal(&owner, false);
        let admission = (submits > 0).then(|| self.inner.managed.admission());
        let mut state = owner.lock_open()?;
        let TerminalState {
            pty,
            terminal,
            interactive_echo_until,
            ..
        } = &mut *state;
        let Some(run_id) = terminal.run_id.clone() else {
            return Err(ended_error(terminal));
        };
        let now = Instant::now();
        let at_prompt = terminal.at_prompt(pty, now);
        let driver = terminal.driver.observe(at_prompt);
        if let RoomTerminalDriver::Busy { driven_by } = &driver {
            if *actor != TerminalActor::User && actor != driven_by {
                return Ok(RoomTerminalInputResult {
                    accepted: false,
                    refusal: Some(format!("busy (driven by {driven_by})")),
                    driver,
                });
            }
        }
        if let (true, Some(Err(error))) = (at_prompt, &admission) {
            return Err(refuse_fenced(error));
        }
        // Queue input without holding the terminal until the child reads it.
        // A lone interrupt must still reach the program behind a blocked paste.
        let interrupted = match input {
            [key] => pty.signal_key_behind_blocked_input(&run_id, *key)?,
            _ => None,
        };
        let submitted_lines = if at_prompt && interrupted.is_none() {
            submits
        } else {
            0
        };
        match interrupted {
            Some(dropped) => {
                terminal.dropped_input_bytes += dropped as u64;
                if dropped > 0 {
                    terminal.driver.discard_submissions(!at_prompt);
                }
            }
            None => {
                for _ in 0..submitted_lines {
                    crate::runtime::process_resources::submit_line_for_key(
                        &run_id,
                        *actor != TerminalActor::User,
                    );
                }
                pty.input_writer(&run_id)?.enqueue_input(input)?;
            }
        }
        if *actor == TerminalActor::User {
            terminal.mark_user_interacted();
            *interactive_echo_until = Some(Instant::now() + INTERACTIVE_ECHO_WINDOW);
        }
        terminal
            .driver
            .record_write(actor, submitted_lines, input, now);
        if submitted_lines > 0 || terminal.driver.has_submission() {
            owner.mark_busy();
        }
        let driver = terminal.driver.observe(at_prompt);
        drop(state);
        if *actor == TerminalActor::User {
            owner.interactive_wake.notify_waiters();
        }
        self.pump_soon(&owner);
        self.report_work();
        Ok(RoomTerminalInputResult {
            accepted: true,
            driver,
            refusal: None,
        })
    }

    pub fn resize(
        &self,
        scope: impl Into<TerminalScope>,
        terminal_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<RoomTerminalSummary, DaemonError> {
        validate_size(cols, rows)?;
        let owner = self.find(&scope.into(), terminal_id)?;
        let mut state = owner.lock_open()?;
        let TerminalState { pty, terminal, .. } = &mut *state;
        let Some(run_id) = terminal.run_id.clone() else {
            return Err(ended_error(terminal));
        };
        pty.resize(&run_id, cols, rows)?;
        terminal.resize(cols, rows);
        let driver = terminal.current_driver(pty);
        let summary = terminal.summary(driver);
        drop(state);
        self.pump_soon(&owner);
        Ok(summary)
    }

    /// Output after `after_offset`, waiting up to `wait` (at most `MAX_WAIT`, so the
    /// answer always arrives inside the gateway's and the CLI's transport deadline).
    pub async fn read_output(
        &self,
        scope: impl Into<TerminalScope>,
        terminal_id: &str,
        after_offset: u64,
        wait: Duration,
    ) -> Result<RoomTerminalOutput, DaemonError> {
        let owner = self.find(&scope.into(), terminal_id)?;
        let deadline = Instant::now() + output_wait(wait);
        // Replays and full pages stay immediate. `gathering`: when the first bytes were seen,
        // and how many bytes the last look found.
        let mut gathering: Option<(Instant, usize)> = None;
        loop {
            let changed = owner.output_changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let interactive = owner.interactive_wake.notified();
            tokio::pin!(interactive);
            interactive.as_mut().enable();
            let mut gather = false;
            {
                let mut state = owner.lock_open()?;
                let TerminalState {
                    pty,
                    terminal,
                    end_answered,
                    interactive_echo_until,
                    ..
                } = &mut *state;
                let page = terminal.log.read(after_offset, MAX_OUTPUT_PAGE_BYTES);
                let now = Instant::now();
                let interactive_echo = interactive_echo_until.is_some_and(|until| now < until);
                let finished = !terminal.is_running() || now >= deadline;
                let writing = !interactive_echo
                    && gathering.is_none_or(|(since, seen)| {
                        page.bytes.len() > seen && since.elapsed() < GATHER_LIMIT
                    });
                if !wait.is_zero()
                    && !page.bytes.is_empty()
                    && writing
                    && !page.gap
                    && !finished
                    && page.bytes.len() < MAX_OUTPUT_PAGE_BYTES
                {
                    let since = gathering.map_or_else(Instant::now, |(since, _)| since);
                    gathering = Some((since, page.bytes.len()));
                    gather = true;
                } else if !page.bytes.is_empty() || page.gap || finished {
                    let driver = terminal.current_driver(pty);
                    let output = RoomTerminalOutput {
                        terminal: terminal.summary(driver),
                        data_base64: base64::engine::general_purpose::STANDARD.encode(&page.bytes),
                        next_offset: page.next_offset,
                        gap: page.gap,
                    };
                    // The answer that first carries the command's end with its last byte does
                    // not remove the one-command terminal: when that answer is lost, the
                    // reader's retry from the same offset gets the same bytes and exit code. A
                    // read that starts at the last byte after that is the reader asking past
                    // the end it was told, so the terminal goes with this answer.
                    let ends_here = !page.gap
                        && !terminal.is_running()
                        && terminal.is_one_command()
                        && page.next_offset >= terminal.log.end_offset();
                    let read_past_the_end =
                        ends_here && *end_answered && after_offset >= terminal.log.end_offset();
                    *end_answered |= ends_here;
                    drop(state);
                    if read_past_the_end {
                        self.remove_ended(&owner);
                    }
                    return Ok(output);
                }
            }
            if gather {
                let _ = tokio::time::timeout(
                    GATHER_FRAME.min(deadline.saturating_duration_since(Instant::now())),
                    interactive,
                )
                .await;
                continue;
            }
            let _ = tokio::time::timeout_at(deadline.into(), changed).await;
        }
    }

    /// Once the user has used a tab, only the user can close it.
    pub fn close(
        &self,
        scope: impl Into<TerminalScope>,
        terminal_id: &str,
        actor: &TerminalActor,
    ) -> Result<(), DaemonError> {
        let owner = self.find(&scope.into(), terminal_id)?;
        {
            let mut state = owner.lock_open()?;
            if *actor != TerminalActor::User && state.terminal.record.user_interacted {
                return Err(refused(format!(
                    "terminal `{terminal_id}` has been used by the user, so only the user can close it"
                )));
            }
            // Reserve removal while ownership and the user-interaction bit
            // are stable; no registry operation waits on a terminal lock.
            state.removed = true;
            let mut registry = self.lock();
            registry.terminals.remove(terminal_id);
            if self.inner.recovery_pending.load(Ordering::Acquire) {
                registry
                    .closed_during_recovery
                    .insert(terminal_id.to_owned());
            }
        }
        self.finish_removal(&owner, terminal_id, true)
    }

    /// Take a removed terminal's record out of the store. `end_released_jobs`: an explicit close
    /// also ends what its commands left running; the kernel's own tidying of an ended terminal
    /// does not (the jobs stay with their owner and end with their Room, agent or the kernel).
    fn finish_removal(
        &self,
        owner: &Arc<TerminalOwner>,
        terminal_id: &str,
        end_released_jobs: bool,
    ) -> Result<(), DaemonError> {
        let _ = self.stop_owner_with(owner, true, end_released_jobs);
        self.settle_outside_jobs(&mut owner.lock().terminal)?;
        self.inner.store.remove(terminal_id)?;
        self.report_work();
        Ok(())
    }

    /// Remove an ended terminal the kernel itself tidies (`kernel_cleanup_after`). Nothing
    /// happens to a terminal that is not ended.
    fn remove_ended(&self, owner: &Arc<TerminalOwner>) {
        let terminal_id = {
            let mut state = owner.lock();
            if state.removed || state.terminal.is_running() || state.terminal.record.ended.is_none()
            {
                return;
            }
            state.removed = true;
            state.terminal.record.terminal_id.clone()
        };
        {
            let mut registry = self.lock();
            if registry
                .terminals
                .get(&terminal_id)
                .is_some_and(|held| Arc::ptr_eq(held, owner))
            {
                registry.terminals.remove(&terminal_id);
                if self.inner.recovery_pending.load(Ordering::Acquire) {
                    registry.closed_during_recovery.insert(terminal_id.clone());
                }
            }
        }
        if let Err(error) = self.finish_removal(owner, &terminal_id, false) {
            crate::logging::error_with_fields(
                "room_terminal.remove",
                "ended terminal could not be removed",
                serde_json::json!({"terminal_id": terminal_id, "error": error.to_string()}),
            );
        }
    }

    pub fn now_ms(&self) -> u64 {
        #[cfg(any(test, feature = "test-support"))]
        {
            unix_epoch_ms()
                + self
                    .inner
                    .clock_skew_ms
                    .load(std::sync::atomic::Ordering::SeqCst)
        }
        #[cfg(not(any(test, feature = "test-support")))]
        unix_epoch_ms()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn advance_clock_for_test(&self, by: Duration) {
        self.inner.clock_skew_ms.fetch_add(
            u64::try_from(by.as_millis()).unwrap(),
            std::sync::atomic::Ordering::SeqCst,
        );
    }

    /// Remove every ended terminal whose retention is over. Returns how many went.
    pub fn expire_ended(&self) -> usize {
        if self.lock().shutdown {
            return 0;
        }
        let now = self.now_ms();
        let due: Vec<_> = self
            .owners()
            .into_iter()
            .filter(|owner| {
                let mut guard = owner.lock();
                let state = &mut *guard;
                let terminal = &mut state.terminal;
                if state.removed || terminal.is_running() || terminal.record.ended.is_none() {
                    return false;
                }
                // An ended record with no end time (never written so) starts its clock now.
                let ended_at = *terminal.record.ended_at_ms.get_or_insert(now);
                let Some(retention) = terminal.kernel_cleanup_after() else {
                    return false;
                };
                now.saturating_sub(ended_at) >= u64::try_from(retention.as_millis()).unwrap()
            })
            .collect();
        for owner in &due {
            self.remove_ended(owner);
        }
        due.len()
    }

    /// Look for ended terminals that are due while the kernel runs, without a client asking.
    fn start_ended_sweep(&self) {
        let Some(runtime) = self
            .inner
            .pump_runtime
            .get()
            .cloned()
            .or_else(|| tokio::runtime::Handle::try_current().ok())
        else {
            return;
        };
        if self.inner.ended_sweep.set(()).is_err() {
            return;
        }
        let service = Arc::downgrade(&self.inner);
        runtime.spawn(async move {
            loop {
                tokio::time::sleep(ENDED_SWEEP_INTERVAL).await;
                let Some(inner) = service.upgrade() else {
                    break;
                };
                // Removing ends processes and writes the store: off the timer workers.
                let _ = tokio::task::spawn_blocking(move || {
                    RoomTerminalService { inner }.expire_ended()
                })
                .await;
            }
        });
    }

    /// The Room ended: detach its registry entries before stopping their work.
    pub fn end_scope(&self, scope: impl Into<TerminalScope>) {
        let scope = scope.into();
        let removed = {
            let _creation = self
                .inner
                .lifecycle
                .lock()
                .expect("terminal lifecycle poisoned");
            let mut state = self.lock();
            let recovery_pending = self.inner.recovery_pending.load(Ordering::Acquire);
            if recovery_pending {
                state.ended_scopes_during_recovery.insert(scope.clone());
            }
            let ids: Vec<_> = state
                .terminals
                .iter()
                .filter(|(_, owner)| owner.scope == scope)
                .map(|(id, _)| id.clone())
                .collect();
            ids.into_iter()
                .map(|id| {
                    let owner = state
                        .terminals
                        .remove(&id)
                        .expect("selected terminal exists");
                    if recovery_pending {
                        state.closed_during_recovery.insert(id.clone());
                    }
                    (id, owner)
                })
                .collect::<Vec<_>>()
        };
        for (id, owner) in removed {
            let _ = self.stop_owner(&owner, true);
            if let Err(error) = self.settle_outside_jobs(&mut owner.lock().terminal) {
                crate::logging::error_with_fields(
                    "room_terminal.events",
                    "ended terminal completion could not be committed",
                    serde_json::json!({"error": error.to_string()}),
                );
            }
            if let Err(error) = self.inner.store.remove(&id) {
                crate::logging::error_with_fields(
                    "room_terminal.remove",
                    "ended terminal record could not be removed",
                    serde_json::json!({"error": error.to_string()}),
                );
            }
        }
        self.report_work();
    }

    /// Ask to be told when the terminal finishes a program, prints a text or
    /// waits for input. `after_offset` is the last output offset the owner
    /// read: a condition that already held after it fires at once. The event
    /// goes to the `CompletionEvents` sink.
    pub fn watch(
        &self,
        scope: impl Into<TerminalScope>,
        terminal_id: &str,
        watch_owner: WatchOwner,
        watches: Vec<RoomTerminalWatch>,
        after_offset: Option<u64>,
    ) -> Result<(), DaemonError> {
        if watches.is_empty() {
            return Err(refused(
                "a notification needs at least one condition".to_string(),
            ));
        }
        let owner = self.find(&scope.into(), terminal_id)?;
        let immediate = {
            let mut state = owner.lock_open()?;
            let TerminalState { pty, terminal, .. } = &mut *state;
            if !terminal.is_running() {
                return Err(ended_error(terminal));
            }
            let now = Instant::now();
            let program_running = !terminal.at_prompt(pty, now);
            let mut immediate = None;
            for watch in watches {
                if let Some(kind) = terminal.arm_watch(
                    watch_owner.clone(),
                    watch,
                    after_offset,
                    now,
                    program_running,
                ) {
                    terminal.watches.disarm(&watch_owner.wake_id);
                    immediate = Some(event(
                        terminal,
                        watch_owner.clone(),
                        kind,
                        terminal.screen.visible_text(),
                    ));
                    break;
                }
            }
            immediate
        };
        if let Some(event) = immediate {
            self.inner.events.deliver(event);
        } else {
            owner.pump_wake.notify_one();
        }
        Ok(())
    }

    /// The person cancelled a wake: interrupt the command it watches, as its driver's Ctrl-C, only
    /// while that command holds the terminal: a program runs that the wake's agent drives, and it
    /// is the line the agent typed before arming the wake or a later one. Another actor's command
    /// and a prompt someone types at are left alone. Returns whether a command was interrupted.
    pub fn interrupt_watched_command(
        &self,
        scope: impl Into<TerminalScope>,
        terminal_id: &str,
        wake_id: &str,
    ) -> Result<bool, DaemonError> {
        let owner = self.find(&scope.into(), terminal_id)?;
        self.pump_terminal(&owner, false);
        let mut state = owner.lock_open()?;
        let TerminalState { pty, terminal, .. } = &mut *state;
        let Some(run_id) = terminal.run_id.clone() else {
            return Ok(false);
        };
        let Some((watcher, line)) = terminal.watches.watched_command(wake_id) else {
            return Ok(false);
        };
        let agent = TerminalActor::Agent(watcher.agent_id.clone());
        let now = Instant::now();
        let its_command = !terminal.at_prompt(pty, now)
            && terminal.driver.observe(false)
                == (RoomTerminalDriver::Busy {
                    driven_by: agent.clone(),
                })
            && line.is_none_or(|line| terminal.commands_started >= line);
        if !its_command {
            return Ok(false);
        }
        match pty.signal_key_behind_blocked_input(&run_id, b'\x03')? {
            Some(dropped) => {
                terminal.dropped_input_bytes += dropped as u64;
                if dropped > 0 {
                    terminal.driver.discard_submissions(true);
                }
            }
            None => pty.input_writer(&run_id)?.enqueue_input(b"\x03")?,
        }
        terminal.driver.record_write(&agent, 0, b"\x03", now);
        drop(state);
        self.pump_soon(&owner);
        self.report_work();
        Ok(true)
    }

    /// The wake was cancelled: forget its watches.
    pub fn cancel_watch(&self, scope: impl Into<TerminalScope>, terminal_id: &str, wake_id: &str) {
        if let Ok(owner) = self.find(&scope.into(), terminal_id) {
            owner.lock().terminal.watches.disarm(wake_id);
        }
    }

    /// Block until one of `watches` holds, up to `timeout` (never more than
    /// `MAX_WAIT`). On timeout the program is still running and nothing is
    /// lost: arm a notification next. No lock is held while waiting.
    pub async fn wait(
        &self,
        scope: impl Into<TerminalScope>,
        terminal_id: &str,
        agent_id: &str,
        watches: Vec<RoomTerminalWatch>,
        after_offset: Option<u64>,
        timeout: Duration,
    ) -> Result<RoomTerminalWaitResult, DaemonError> {
        if watches.is_empty() {
            return Err(refused("wait needs at least one condition".to_string()));
        }
        let owner = self.find(&scope.into(), terminal_id)?;
        let (wake_id, receiver) = {
            let mut state = owner.lock_open()?;
            let TerminalState {
                pty,
                terminal,
                waiters,
                next_wait,
                ..
            } = &mut *state;
            if !terminal.is_running() {
                return Ok(ended_wait_result(terminal, pty));
            }
            *next_wait += 1;
            let owner = WatchOwner {
                wake_id: format!("wait:{terminal_id}:{next_wait}"),
                agent_id: agent_id.to_string(),
            };
            let now = Instant::now();
            let program_running = !terminal.at_prompt(pty, now);
            for watch in watches {
                if let Some(kind) =
                    terminal.arm_watch(owner.clone(), watch, after_offset, now, program_running)
                {
                    terminal.watches.disarm(&owner.wake_id);
                    return Ok(wait_result(terminal, pty, Some(kind)));
                }
            }
            let (sender, receiver) = oneshot::channel();
            waiters.insert(owner.wake_id.clone(), sender);
            (owner.wake_id, receiver)
        };
        owner.pump_wake.notify_one();
        let fired = tokio::time::timeout(timeout.min(MAX_WAIT), receiver).await;
        let mut state = owner.lock_open()?;
        let TerminalState {
            pty,
            terminal,
            waiters,
            ..
        } = &mut *state;
        waiters.remove(&wake_id);
        if let Ok(Err(_)) = fired {
            return Err(refused(format!(
                "terminal `{terminal_id}` was closed while waiting"
            )));
        }
        match fired {
            Ok(Ok(event)) => Ok(wait_result(terminal, pty, Some(event.kind))),
            Ok(Err(_)) => unreachable!("closed waits return above"),
            Err(_) => {
                terminal.watches.disarm(&wake_id);
                Ok(wait_result(terminal, pty, None))
            }
        }
    }

    /// Let a managed kernel see terminal commands as work: they hold its stop
    /// back and are refused once a stop is reserved.
    pub fn link_managed_kernel(
        &self,
        gate: Arc<ManagedKernelQuiescenceGate>,
        work_changed: std::sync::Weak<dyn Fn() + Send + Sync>,
    ) {
        self.inner.managed.link(gate, work_changed);
    }

    /// Whether any terminal runs work: a program holds its foreground, the
    /// shell reports a command in flight, a line was just submitted, or a
    /// background job still runs in the shell's session.
    pub fn has_running_work(&self) -> bool {
        let owners = self.owners();
        owners.iter().any(|owner| owner.has_running_work())
    }

    /// Report the answer now instead of at the next pump tick: a background
    /// job ends without any kernel event, so a reader of the managed activity
    /// would otherwise see a change nothing recorded yet.
    pub fn report_work(&self) {
        self.inner.managed.report(|| self.has_running_work());
    }

    /// The process id of a running terminal's shell and the program it runs (a path), if it has one.
    pub fn shell_process(
        &self,
        scope: impl Into<TerminalScope>,
        terminal_id: &str,
    ) -> Option<(u32, String)> {
        let owner = self.find(&scope.into(), terminal_id).ok()?;
        let state = owner.lock_open().ok()?;
        let pid = state
            .terminal
            .shell_pid
            .and_then(|pid| u32::try_from(pid).ok())?;
        Some((pid, state.terminal.record.program.clone()))
    }

    fn find(
        &self,
        scope: &TerminalScope,
        terminal_id: &str,
    ) -> Result<Arc<TerminalOwner>, DaemonError> {
        self.lock()
            .terminals
            .get(terminal_id)
            .filter(|owner| owner.scope == *scope)
            .cloned()
            .ok_or_else(|| {
                refused(format!(
                    "{} has no terminal `{terminal_id}`",
                    scope.describe()
                ))
            })
    }

    fn owners(&self) -> Vec<Arc<TerminalOwner>> {
        self.lock().terminals.values().cloned().collect()
    }

    fn owners_for_scope(&self, scope: &TerminalScope) -> Vec<Arc<TerminalOwner>> {
        self.lock()
            .terminals
            .values()
            .filter(|owner| owner.scope == *scope)
            .cloned()
            .collect()
    }

    fn login_shell(&self) -> Result<String, DaemonError> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(shell) = self.inner.shell_for_test.lock().unwrap().clone() {
            return Ok(shell);
        }
        login_shell()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn use_shell_for_test(&self, shell: &str) {
        *self.inner.shell_for_test.lock().unwrap() = Some(shell.to_string());
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn wait_for_settled_shell_for_test(&self, id: &str) {
        let owner = self.terminal_for_test(id);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let notified = owner.output_changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let (ready, sweep) = {
                let state = owner.lock();
                let terminal = &state.terminal;
                let prompt_ready =
                    terminal.mark_tracking || terminal.first_prompt_deadline.is_none();
                // Wait for bash's PS1 bytes after the first prompt finish mark to drain
                // and for pump_terminal itself to observe a quiet idle tick, so a late
                // prompt burst cannot call owner.mark_busy() right after we return.
                let quiet = terminal.last_output_at.elapsed() >= PUMP_INTERVAL;
                let idle = prompt_ready
                    && quiet
                    && !owner.is_cached_busy()
                    && !terminal.is_busy(&state.pty)
                    && !terminal.driver.has_submission();
                (idle, terminal.session_sweep)
            };
            if ready && !sweep.is_some_and(|sweep| sweep.has_jobs()) {
                self.report_work();
                return;
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(!remaining.is_zero(), "shell never reached its first prompt");
            let wait = remaining.min(Duration::from_millis(50));
            let _ = tokio::time::timeout(wait, notified).await;
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn terminal_for_test(&self, id: &str) -> Arc<TerminalOwner> {
        self.lock().terminals[id].clone()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn pause_writer_for_test(
        &self,
        entered: std::sync::mpsc::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    ) -> super::store::PendingWrite {
        self.inner.store.pause_writer(entered, release)
    }

    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.inner
            .state
            .lock()
            .expect("room terminal state poisoned")
    }
}

fn event(
    terminal: &Terminal,
    owner: WatchOwner,
    kind: RoomTerminalEventKind,
    screen_text: String,
) -> RoomTerminalEvent {
    RoomTerminalEvent {
        terminal_id: terminal.record.terminal_id.clone(),
        scope: terminal.record.scope.clone(),
        wake_id: owner.wake_id,
        armed_by: owner.agent_id,
        kind,
        screen_text,
    }
}

fn wait_result(
    terminal: &mut Terminal,
    pty: &PtyManager,
    fired: Option<RoomTerminalEventKind>,
) -> RoomTerminalWaitResult {
    let driver = terminal.current_driver(pty);
    RoomTerminalWaitResult {
        fired,
        screen_text: terminal.screen.visible_text(),
        output_offset: terminal.log.end_offset(),
        terminal: terminal.summary(driver),
    }
}

/// A terminal that already ended answers a wait with how it ended.
fn ended_wait_result(terminal: &mut Terminal, pty: &PtyManager) -> RoomTerminalWaitResult {
    let (exit_code, signal) = match &terminal.record.ended {
        Some(RoomTerminalOutcome::ProgramExited { exit_code, signal }) => {
            (*exit_code, signal.clone())
        }
        _ => (None, None),
    };
    wait_result(
        terminal,
        pty,
        Some(match &terminal.record.ended {
            Some(RoomTerminalOutcome::MemoryLimit { limit_bytes }) => {
                RoomTerminalEventKind::MemoryLimit {
                    limit_bytes: *limit_bytes,
                }
            }
            Some(RoomTerminalOutcome::OutsideEnd) => RoomTerminalEventKind::OutsideEnd,
            _ => RoomTerminalEventKind::Finished { exit_code, signal },
        }),
    )
}

/// How many Enters `input` presses at a shell's prompt. The shell reports
/// each one, a line that runs or an empty one, so the text may have been typed
/// earlier or recalled from history. A paste in brackets is one line however
/// many line breaks it holds.
pub fn enters(input: &[u8]) -> usize {
    const PASTE_START: &[u8] = b"\x1b[200~";
    const PASTE_END: &[u8] = b"\x1b[201~";
    let mut count = 0;
    let mut pasting = false;
    let mut index = 0;
    while index < input.len() {
        let rest = &input[index..];
        if !pasting && rest.starts_with(PASTE_START) {
            pasting = true;
            index += PASTE_START.len();
        } else if pasting && rest.starts_with(PASTE_END) {
            pasting = false;
            index += PASTE_END.len();
        } else {
            match input[index] {
                b'\r' if !pasting => {
                    count += 1;
                    // A CRLF is one line break.
                    if input.get(index + 1) == Some(&b'\n') {
                        index += 1;
                    }
                }
                b'\n' if !pasting => count += 1,
                _ => {}
            }
            index += 1;
        }
    }
    count
}

fn validate_size(cols: u16, rows: u16) -> Result<(), DaemonError> {
    if (1..=500).contains(&cols) && (1..=200).contains(&rows) {
        Ok(())
    } else {
        Err(refused(
            "terminal size must be 1-500 columns by 1-200 rows".to_string(),
        ))
    }
}

fn next_title(in_scope: &[&Arc<TerminalOwner>]) -> String {
    (1..)
        .map(|number| format!("Terminal {number}"))
        .find(|title| in_scope.iter().all(|terminal| terminal.title != *title))
        .expect("an unused title exists")
}

fn random_terminal_id() -> String {
    let mut bytes = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut bytes);
    let suffix: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("term-{suffix}")
}

fn ended_error(terminal: &Terminal) -> DaemonError {
    let description = terminal
        .record
        .ended
        .as_ref()
        .map(RoomTerminalOutcome::description)
        .unwrap_or_else(|| "ended".to_string());
    refused(format!(
        "terminal `{}` has {description}; open a new terminal",
        terminal.record.terminal_id
    ))
}

/// The terminal service's own sentence about what it will not do. It names only the
/// terminal id the caller sent, so a grant holder reads it as written (`is_public_code`).
pub fn refused(message: String) -> DaemonError {
    DaemonError::MachineRequest {
        code: REFUSED_CODE.into(),
        message,
    }
}

/// The managed kernel is about to stop: say why a command cannot start.
fn refuse_fenced(error: &DaemonError) -> DaemonError {
    refused(format!(
        "this kernel is stopping, so it starts no commands: {error}"
    ))
}
