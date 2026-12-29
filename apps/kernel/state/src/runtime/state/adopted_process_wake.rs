// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Commands the kernel did not start but tracks as an agent's wait (rows 554 and 868):
//!
//! - the agent hands the kernel the PID of a command it started in its own shell
//!   (`chariox.events.process` with `pid`);
//! - the agent's turn ends with a command its tools started still running: one it left behind
//!   (`nohup cmd &`), or one still below its provider (a background task of the provider's shell
//!   tool). The provider's own long-lived processes (MCP and language servers, Codex's code-mode
//!   host) are never adopted.
//!
//! Each becomes a wake: the agent shows as waiting on it, and its end wakes the agent with its
//! exit code when the kernel can read it (Linux reads a zombie's status; once its parent has
//! reaped it, the code is gone). A command is the process it was when adopted while its PID still
//! has the start time the kernel read then (a reused PID is another process). A provider that
//! wakes the agent for its own background tasks (Claude) gets the first word: the kernel's wake
//! for such a command waits a grace period and is settled unseen when the provider woke the agent
//! itself. The person's cancel stops the command and everything below it.
use super::wake_driver::{Cancel, Liveness, Recovery, WakeDriver, WakeOccurrence, WakeSink};
use super::*;
use crate::durable_state::agent_lifecycle::{AgentWake, WakeEnd};
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};

pub mod identity;

pub const KIND: &str = "adopted_process";
/// How often a live command is looked at where no exit notice exists.
const POLL: std::time::Duration = std::time::Duration::from_secs(1);
const COMMIT_RETRY_AFTER: std::time::Duration = std::time::Duration::from_millis(500);
/// How long a provider that reports its own background tasks has to start the agent's turn
/// after one ended, before the kernel wakes the agent instead.
const PROVIDER_WAKE_GRACE: std::time::Duration = std::time::Duration::from_secs(20);
/// Between asking a stopped command to end and ending it.
const STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(3);
/// Commands adopted at one turn end; a runaway fork loop never becomes a wake each.
pub const MAX_ADOPTED: usize = 8;
const COMMAND_CHARS: usize = 160;

/// How the kernel came to track the command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Adoption {
    /// The agent handed the kernel its PID.
    HandedOver,
    /// The turn ended with it detached from the provider and nothing watching it.
    LeftRunning,
    /// The turn ended with it still running below the provider's shell tool.
    BelowProvider,
}

/// What an adopted wake watches, kept in the wake's `detail`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AdoptedDetail {
    pub pid: u32,
    /// The process's start time (`identity::Stat::start_ticks`): with the PID, its identity.
    pub start_ticks: u64,
    pub command: String,
    pub adoption: Adoption,
    /// The provider wakes the agent itself when this command ends.
    pub provider_wakes: bool,
}

impl AdoptedDetail {
    // An exited command is still the same command until its parent reaps it.
    pub(super) fn same_process(&self) -> bool {
        identity::stat(self.pid).is_some_and(|stat| stat.start_ticks == self.start_ticks)
    }
}

/// A command the agent's tools started that the kernel can track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Background {
    pub pid: u32,
    pub start_ticks: u64,
    pub command: String,
    pub adoption: Adoption,
    pub provider_wakes: bool,
}

impl Background {
    pub fn detail(&self) -> AdoptedDetail {
        AdoptedDetail {
            pid: self.pid,
            start_ticks: self.start_ticks,
            command: self.command.clone(),
            adoption: self.adoption,
            provider_wakes: self.provider_wakes,
        }
    }
}

fn command_line(pid: u32) -> String {
    let line =
        crate::secret_redaction::redact_secrets(&identity::arguments(pid).join(" ")).into_owned();
    match line.char_indices().nth(COMMAND_CHARS) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None if line.is_empty() => format!("process {pid}"),
        None => line,
    }
}

fn is_shell_or_sandbox(program: &str) -> bool {
    matches!(
        program.trim_start_matches('-'),
        "sh" | "bash" | "zsh" | "dash" | "fish" | "ksh" | "sandbox-exec"
    )
}

/// The provider's shell tool runs each command in a process of its own; everything else a
/// provider keeps below it is its own infrastructure (MCP and language servers, Codex's code-mode
/// host, the provider program itself). `arguments` are the process's; `leads_session` says it
/// leads its own session; `leads_own_group` says it leads a process group distinct from its
/// provider's.
fn runs_a_tool_command(
    provider: &str,
    arguments: &[String],
    leads_session: bool,
    leads_own_group: bool,
    explicit_handover: bool,
) -> bool {
    let program = arguments
        .first()
        .and_then(|program| program.rsplit('/').next())
        .unwrap_or_default();
    match provider {
        // Claude's Bash tool sources its shell snapshot in every command shell.
        "claude" => arguments
            .iter()
            .any(|a| a.contains("/shell-snapshots/snapshot-")),
        // Codex starts each command in a session of its own (PTY unified_exec) or in a process
        // group of its own (non-PTY exec_command); its servers do not. At automatic turn-end
        // scanning, non-session process groups require a shell/sandbox-exec program name.
        "codex" => {
            !program.starts_with("codex")
                && (leads_session
                    || (leads_own_group && (explicit_handover || is_shell_or_sandbox(program))))
        }
        "opencode" => leads_session && program != "opencode",
        _ => false,
    }
}

/// OpenCode 2 runs its shell commands below a daemon of its own, which it starts with the first
/// one and keeps: the daemon is no command, each process directly below it is one.
fn runs_the_commands(provider: &str, pid: u32) -> bool {
    provider == "opencode"
        && matches!(
            identity::arguments(pid).as_slice(),
            [program, mode, ..] if program.rsplit('/').next() == Some("opencode-pty") && mode == "daemon"
        )
}

/// Whether `provider` starts the agent's turn itself when a background command of its shell tool
/// ends (Claude's task notifications).
fn provider_wakes_for_its_commands(provider: &str) -> bool {
    provider == "claude"
}

fn provider_process_groups(
    provider_pids: &BTreeSet<u32>,
    stats: Option<&HashMap<u32, identity::Stat>>,
) -> BTreeSet<u32> {
    let mut groups = provider_pids.clone();
    for &pid in provider_pids {
        let stat = stats
            .and_then(|map| map.get(&pid).copied())
            .or_else(|| identity::stat(pid));
        if let Some(stat) = stat {
            groups.insert(stat.group);
        }
    }
    groups
}

/// What `pid` below the provider stands for: the highest process between it and the provider
/// that runs a tool command, or `None` when it is the provider's own. Below a daemon that runs the
/// provider's commands it is the one the daemon started.
fn tool_unit(
    provider: &str,
    chain: &[u32],
    stats: &HashMap<u32, identity::Stat>,
    provider_groups: &BTreeSet<u32>,
    explicit_handover: bool,
) -> Option<u32> {
    if let Some(daemon) = chain
        .iter()
        .rposition(|pid| runs_the_commands(provider, *pid))
    {
        return daemon.checked_sub(1).map(|command| chain[command]);
    }
    chain.iter().rev().copied().find(|pid| {
        stats.get(pid).is_some_and(|stat| {
            runs_a_tool_command(
                provider,
                &identity::arguments(*pid),
                stat.session == *pid,
                stat.group == *pid && !provider_groups.contains(pid),
                explicit_handover,
            )
        })
    })
}

/// How the command `unit` reads to the person: a Claude command shell is named by what it runs.
fn unit_command(provider: &str, unit: &u32, parents: &HashMap<u32, u32>) -> String {
    if provider == "claude" {
        if let Some(child) = parents
            .iter()
            .filter(|(_, parent)| *parent == unit)
            .map(|(child, _)| *child)
            .min()
        {
            return command_line(child);
        }
    }
    command_line(*unit)
}

/// Matches `pid`'s kernel-instance owner marker against `owner`.
/// When the current kernel has a marker (`Some`), `pid` must carry that exact marker.
/// When no kernel home marker exists (`None`), `pid` must not carry another kernel's marker.
fn owner_matches(pid: u32, owner: Option<&str>) -> bool {
    match owner {
        Some(owner) => {
            identity::environment_has(pid, crate::provider::process_owner::OWNER_ENV, Some(owner))
        }
        None => !identity::environment_has(pid, crate::provider::process_owner::OWNER_ENV, None),
    }
}

/// True when `pid`'s readable environment explicitly marks it as belonging to another run or
/// another kernel instance. A stripped or unreadable environment is not foreign.
fn has_foreign_marker(pid: u32, run: &str, owner: Option<&str>) -> bool {
    let Some(environ) = identity::environment_bytes(pid) else {
        return false;
    };
    if identity::environment_bytes_value(&environ, "CHARIOX_PROVIDER_RUN_ID")
        .is_some_and(|found| found != run.as_bytes())
    {
        return true;
    }
    match owner {
        Some(owner) => {
            identity::environment_bytes_value(&environ, crate::provider::process_owner::OWNER_ENV)
                .is_some_and(|found| found != owner.as_bytes())
        }
        None => {
            identity::environment_bytes_value(&environ, crate::provider::process_owner::OWNER_ENV)
                .is_some()
        }
    }
}

/// The processes of provider run `run` that its turn left running and nothing watches.
///
/// Every process the provider starts carries the run's marker and its kernel's, or runs directly
/// below this run's tracked provider process (e.g. when a shell policy or macOS Seatbelt hides the
/// child's environment). One that lost its parent below the provider (`nohup cmd &`) was left
/// behind. One still below the provider is adopted when it runs a command of the provider's shell
/// tool, never when it is the provider's own infrastructure; its highest such process stands for
/// it. `skip` are PIDs a wake covers.
pub fn left_running(
    run: &str,
    owner: Option<&str>,
    provider: &str,
    provider_pids: &BTreeSet<u32>,
    skip: &BTreeSet<u32>,
) -> Vec<Background> {
    let own = std::process::id();
    let parents = identity::parents();
    let stats: HashMap<u32, identity::Stat> = parents
        .keys()
        .filter_map(|pid| Some((*pid, identity::stat(*pid)?)))
        .collect();
    let provider_groups = provider_process_groups(provider_pids, Some(&stats));
    let mut roots = provider_pids.clone();
    roots.insert(own);
    let mut units = BTreeSet::new();
    let mut found = Vec::new();
    for pid in parents.keys().copied() {
        if roots.contains(&pid) || skip.contains(&pid) {
            continue;
        }
        if identity::environment_has(pid, super::agent_process_group::WAKE_MARKER_ENV, None) {
            continue;
        }
        let chain = identity::chain_below(pid, &roots, &parents);
        let below_provider = chain
            .as_ref()
            .and_then(|c| c.last())
            .is_some_and(|top| parents.get(top).is_some_and(|p| provider_pids.contains(p)));
        // Provider run ids repeat from kernel to kernel: the run's marker counts with its kernel's.
        // A live process directly below this run's tracked provider process is also ours unless its
        // readable environment explicitly belongs to another run or kernel.
        let env_ours = identity::environment_has(pid, "CHARIOX_PROVIDER_RUN_ID", Some(run))
            && owner_matches(pid, owner);
        if !env_ours && !(below_provider && !has_foreign_marker(pid, run, owner)) {
            continue;
        }
        let Some(stat) = stats.get(&pid) else {
            continue;
        };
        match chain {
            Some(chain) => {
                // The kernel's own child that carries the run's marker is the provider (or its
                // confinement wrapper): what is below it is the provider's, the child itself is not
                // a command. A chain that ends at a tracked provider process is below it whole.
                let Some(top) = chain.last() else {
                    continue;
                };
                let below = if parents.get(top).is_some_and(|p| provider_pids.contains(p)) {
                    &chain[..]
                } else {
                    &chain[..chain.len() - 1]
                };
                if below.is_empty() {
                    continue;
                }
                let unit = tool_unit(provider, below, &stats, &provider_groups, false)
                    .and_then(|unit| Some((unit, stats.get(&unit)?.start_ticks)));
                if let Some((unit, start_ticks)) = unit {
                    if !skip.contains(&unit) && units.insert(unit) {
                        found.push(Background {
                            pid: unit,
                            start_ticks,
                            command: unit_command(provider, &unit, &parents),
                            adoption: Adoption::BelowProvider,
                            provider_wakes: provider_wakes_for_its_commands(provider),
                        });
                    }
                }
            }
            None if runs_the_commands(provider, pid) => {}
            None => found.push(Background {
                pid,
                start_ticks: stat.start_ticks,
                command: command_line(pid),
                adoption: Adoption::LeftRunning,
                provider_wakes: false,
            }),
        }
    }
    // One command is one wait: what runs below another candidate, or below or above a command a
    // wake already covers, ends with it (and the person's cancel stops its whole tree), so it is
    // not a wait of its own (live finding, drill 12-02: `sh -c 'sleep 300'` and its `sleep`).
    let ancestors = |pid: u32| {
        let mut up = Vec::new();
        let mut current = pid;
        while let Some(parent) = parents.get(&current).copied().filter(|p| *p > 1) {
            if up.len() >= 64 {
                break;
            }
            up.push(parent);
            current = parent;
        }
        up
    };
    let candidates: BTreeSet<u32> = found.iter().map(|background| background.pid).collect();
    let covered_lines: Vec<Vec<u32>> = skip.iter().map(|pid| ancestors(*pid)).collect();
    found.retain(|background| {
        !ancestors(background.pid)
            .iter()
            .any(|up| candidates.contains(up) || skip.contains(up))
            && !covered_lines
                .iter()
                .any(|line| line.contains(&background.pid))
    });
    found.sort_by_key(|background| (background.start_ticks, background.pid));
    found
}

/// Checks a PID the agent handed over: it must be a running process of the agent's own run
/// (Linux and macOS: it carries the run's and the kernel's markers; other OSes: it is below the
/// provider), born after the provider started, and neither the provider nor its own
/// infrastructure. The error says what the agent can do instead.
pub fn handed_over(
    pid: u32,
    run: &str,
    owner: Option<&str>,
    provider: &str,
    provider_pids: &BTreeSet<u32>,
) -> Result<Background, String> {
    let yours =
        "hand over the PID of a command you started in your own shell (`echo $!` after `cmd &`)";
    if pid <= 1 || pid == std::process::id() || provider_pids.contains(&pid) {
        return Err(format!("PID {pid} is not a command of yours; {yours}"));
    }
    let Some(stat) = identity::stat(pid).filter(|stat| !stat.ended) else {
        return Err(format!(
            "PID {pid} is not running; if your command already ended, read its output"
        ));
    };
    let parents = identity::parents();
    let below = identity::chain_below(pid, provider_pids, &parents);
    let env_ours = identity::environment_has(pid, "CHARIOX_PROVIDER_RUN_ID", Some(run))
        && owner_matches(pid, owner);
    let tree_ours = below.is_some() && !has_foreign_marker(pid, run, owner);
    let ours = if cfg!(any(target_os = "linux", target_os = "macos")) {
        env_ours || tree_ours
    } else {
        below.is_some()
    };
    if !ours {
        return Err(format!(
            "PID {pid} was not started by your tools (it is outside your process tree); {yours}"
        ));
    }
    let provider_start = provider_pids
        .iter()
        .filter_map(|pid| identity::stat(*pid))
        .map(|stat| stat.start_ticks)
        .min();
    if provider_start.is_some_and(|start| stat.start_ticks < start) {
        return Err(format!(
            "PID {pid} started before your provider did, so it is another process that reuses the PID; {yours}"
        ));
    }
    let own_process = || {
        format!(
            "PID {pid} is your provider's own process (a server it keeps), not a command; {yours}"
        )
    };
    if runs_the_commands(provider, pid) {
        return Err(own_process());
    }
    if let Some(chain) = below.as_ref() {
        let stats: HashMap<u32, identity::Stat> = chain
            .iter()
            .filter_map(|pid| Some((*pid, identity::stat(*pid)?)))
            .collect();
        let provider_groups = provider_process_groups(provider_pids, None);
        if cfg!(any(target_os = "linux", target_os = "macos"))
            && tool_unit(provider, chain, &stats, &provider_groups, true).is_none()
        {
            return Err(own_process());
        }
    }
    Ok(Background {
        pid,
        start_ticks: stat.start_ticks,
        command: command_line(pid),
        adoption: Adoption::HandedOver,
        provider_wakes: false,
    })
}

/// Waits until the command ends or `stop` is set; its exit code when the kernel could read it.
/// `None` from a stopped look.
async fn ended(detail: &AdoptedDetail, stop: &AtomicBool) -> Option<Option<i32>> {
    #[cfg(target_os = "linux")]
    let notice = exit_notice(detail.pid);
    #[cfg(target_os = "macos")]
    let notice = macos_exit_notice(detail.pid, detail.start_ticks);
    loop {
        if stop.load(Ordering::Acquire) {
            return None;
        }
        let current =
            identity::stat(detail.pid).filter(|stat| stat.start_ticks == detail.start_ticks);
        if current.is_none_or(|stat| stat.ended) {
            #[cfg(target_os = "macos")]
            if let Some(MacosExitEvent::Exited(Some(code))) =
                notice.as_ref().map(read_macos_exit_event)
            {
                return Some(Some(code));
            }
            return Some(
                current
                    .and_then(|stat| stat.status)
                    .map(identity::decode_status),
            );
        }
        #[cfg(target_os = "linux")]
        if let Some(notice) = notice.as_ref() {
            // Readable the moment the process exits, while its zombie still holds the status.
            if let Ok(Ok(mut ready)) = tokio::time::timeout(POLL, notice.readable()).await {
                ready.retain_ready();
                if stop.load(Ordering::Acquire) {
                    return None;
                }
                return Some(identity::exit_code(detail.pid, detail.start_ticks));
            }
            continue;
        }
        #[cfg(target_os = "macos")]
        if let Some(notice) = notice.as_ref() {
            // Readable the moment the process exits, carrying NOTE_EXITSTATUS even if reaped.
            if let Ok(Ok(mut ready)) = tokio::time::timeout(POLL, notice.readable()).await {
                if stop.load(Ordering::Acquire) {
                    return None;
                }
                match read_macos_exit_event(notice) {
                    MacosExitEvent::Exited(Some(code)) => return Some(Some(code)),
                    MacosExitEvent::Exited(None) => {
                        return Some(identity::exit_code(detail.pid, detail.start_ticks));
                    }
                    MacosExitEvent::Spurious => {
                        // Spurious readiness on a live process must clear readiness and keep waiting.
                        ready.clear_ready();
                    }
                }
            }
            continue;
        }
        tokio::time::sleep(POLL).await;
    }
}

/// Result of polling a macOS `EVFILT_PROC` kqueue descriptor.
#[cfg(target_os = "macos")]
enum MacosExitEvent {
    /// Kernel delivered `NOTE_EXIT`, with decoded `NOTE_EXITSTATUS` when present.
    Exited(Option<i32>),
    /// No event was queued (spurious readiness); caller must clear readiness and keep waiting.
    Spurious,
}

/// A kqueue descriptor armed for `EVFILT_PROC` (`NOTE_EXIT | NOTE_EXITSTATUS`) on `pid`, verified
/// against `start_ticks` after registration so a reused PID is never watched.
#[cfg(target_os = "macos")]
fn macos_exit_notice(
    pid: u32,
    start_ticks: u64,
) -> Option<tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>> {
    use std::os::fd::{AsRawFd, FromRawFd};
    if pid <= 1 {
        return None;
    }
    // SAFETY: kqueue takes no arguments and returns a new fd or -1.
    let raw = unsafe { libc::kqueue() };
    if raw < 0 {
        return None;
    }
    // SAFETY: `raw` is a valid newly opened descriptor owned from here on.
    let fd = unsafe { std::os::fd::OwnedFd::from_raw_fd(raw) };
    // SAFETY: setting FD_CLOEXEC on an owned descriptor prevents child inheritance.
    let _ = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
    let change = libc::kevent {
        ident: pid as usize,
        filter: libc::EVFILT_PROC,
        flags: libc::EV_ADD | libc::EV_ENABLE | libc::EV_ONESHOT,
        fflags: libc::NOTE_EXIT | libc::NOTE_EXITSTATUS,
        data: 0,
        udata: std::ptr::null_mut(),
    };
    let timeout = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    let registered = loop {
        // SAFETY: `fd` is an open kqueue, `change` and `timeout` are valid pointers for 1 event.
        let rc = unsafe {
            libc::kevent(
                fd.as_raw_fd(),
                &change,
                1,
                std::ptr::null_mut(),
                0,
                &timeout,
            )
        };
        if rc < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        break rc;
    };
    if registered < 0 {
        return None;
    }
    // Confirm the PID did not roll over to another process after arming kqueue. If `stat` is now
    // `None`, the target was reaped after `kevent` armed on it and the kqueue holds its queued
    // `NOTE_EXITSTATUS`, so keep the descriptor.
    if identity::stat(pid).is_some_and(|stat| stat.start_ticks != start_ticks) {
        return None;
    }
    tokio::io::unix::AsyncFd::with_interest(fd, tokio::io::Interest::READABLE).ok()
}

/// Drains one ready `NOTE_EXIT` event from `notice` (retrying `EINTR`) and decodes its
/// `NOTE_EXITSTATUS`, distinguishing an actual exit from spurious readiness (`count == 0`).
#[cfg(target_os = "macos")]
fn read_macos_exit_event(
    notice: &tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>,
) -> MacosExitEvent {
    use std::os::fd::AsRawFd;
    // SAFETY: kevent is plain data zero-initialized before the kernel fills it.
    let mut event: libc::kevent = unsafe { std::mem::zeroed() };
    let timeout = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    loop {
        // SAFETY: `notice` owns an open kqueue fd, `event` and `timeout` are valid for 1 slot.
        let count = unsafe {
            libc::kevent(
                notice.as_raw_fd(),
                std::ptr::null(),
                0,
                &mut event,
                1,
                &timeout,
            )
        };
        if count < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        if count > 0 {
            let code = ((event.fflags & libc::NOTE_EXITSTATUS) != 0)
                .then(|| identity::decode_status(event.data as i32));
            return MacosExitEvent::Exited(code);
        }
        return MacosExitEvent::Spurious;
    }
}

/// A pidfd that becomes readable when `pid` exits.
#[cfg(target_os = "linux")]
fn exit_notice(pid: u32) -> Option<tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>> {
    use std::os::fd::FromRawFd;
    // SAFETY: pidfd_open with a positive pid and no flags.
    let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0) };
    if raw < 0 {
        return None;
    }
    // SAFETY: the kernel returned a new descriptor owned from here on.
    let fd = unsafe { std::os::fd::OwnedFd::from_raw_fd(raw as libc::c_int) };
    tokio::io::unix::AsyncFd::with_interest(fd, tokio::io::Interest::READABLE).ok()
}

pub struct AdoptedProcessDriver {
    sink: WakeSink,
    /// The wakes being looked at, each with the flag that ends the look.
    watching: std::sync::Mutex<HashMap<String, Arc<AtomicBool>>>,
}

impl AdoptedProcessDriver {
    pub fn detail(wake: &AgentWake) -> Result<AdoptedDetail, DaemonError> {
        serde_json::from_value(wake.detail.clone()).map_err(|_| {
            crate::durable_state::agent_lifecycle::error(
                "adopted process wake detail is unreadable",
            )
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<AtomicBool>>> {
        self.watching.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Counts the wake among the ones being looked at; the flag ends the look.
    fn list(&self, wake: &AgentWake) -> Option<Arc<AtomicBool>> {
        let mut watching = self.lock();
        let std::collections::hash_map::Entry::Vacant(slot) = watching.entry(wake.id.clone())
        else {
            return None;
        };
        let stop = Arc::new(AtomicBool::new(false));
        slot.insert(stop.clone());
        Some(stop)
    }

    /// Looks at the command of a listed wake until it ends.
    fn watch(
        &self,
        runtime: &tokio::runtime::Handle,
        wake: &AgentWake,
        detail: AdoptedDetail,
        stop: Arc<AtomicBool>,
        observed_exit: Option<i32>,
    ) {
        let sink = self.sink.clone();
        let id = wake.id.clone();
        runtime.spawn(async move {
            let exit_code = match observed_exit {
                Some(code) => Some(code),
                None => match ended(&detail, &stop).await {
                    Some(code) => code,
                    None => return,
                },
            };
            if detail.provider_wakes {
                // The provider reports its own task's end: its turn settles this wake unseen.
                let deadline = tokio::time::Instant::now() + PROVIDER_WAKE_GRACE;
                while tokio::time::Instant::now() < deadline {
                    if stop.load(Ordering::Acquire) {
                        return;
                    }
                    tokio::time::sleep(POLL).await;
                }
            }
            let note = exit_code.is_none().then_some(
                "result unknown: Chariox did not start this command and could not read its exit code; read the output it wrote before you count it as done",
            );
            let occurrence = WakeOccurrence {
                occurrence_id: format!("{id}-ended"),
                wake_id: id,
                kind: "background_command_ended".into(),
                payload: serde_json::json!({
                    "pid": detail.pid,
                    "command": detail.command,
                    "exit_code": exit_code,
                    "note": note,
                }),
                summary: Some(match exit_code {
                    Some(code) => format!("`{}` exited with {code}", detail.command),
                    None => format!("`{}` ended, result unknown", detail.command),
                }),
                end: Some(match exit_code {
                    Some(0) => WakeEnd::Succeeded,
                    Some(_) => WakeEnd::Failed,
                    None => WakeEnd::Unknown,
                }),
            };
            // The command is gone: this occurrence is the only copy of its end.
            while !stop.load(Ordering::Acquire) && sink.awaits_occurrence(&occurrence.wake_id) {
                if sink.occurred(occurrence.clone()).is_ok() {
                    return;
                }
                tokio::time::sleep(COMMIT_RETRY_AFTER).await;
            }
        });
    }

    /// The person's cancel: stops looking, then asks the command and everything below it to
    /// end, and ends what is left after a grace period. False when it had already ended.
    pub fn stop_command(&self, wake: &AgentWake) -> bool {
        let _ = self.cancel(wake);
        let Ok(detail) = Self::detail(wake) else {
            return false;
        };
        let members = identity::tree_of(detail.pid, detail.start_ticks);
        if members.is_empty() {
            return false;
        }
        for &(pid, start_ticks) in &members {
            identity::signal(pid, start_ticks, libc::SIGTERM);
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                tokio::time::sleep(STOP_GRACE).await;
                // The command may have ended on TERM and left a child that ignores it re-parented
                // away from it: the KILL goes to every process the TERM went to, by its identity,
                // and to what is below each of them now.
                for (pid, start_ticks) in identity::still_of(&members) {
                    identity::signal(pid, start_ticks, libc::SIGKILL);
                }
            });
        }
        true
    }
}

impl WakeDriver for AdoptedProcessDriver {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn arm(&self, wake: &AgentWake) -> Result<(), DaemonError> {
        let detail = Self::detail(wake)?;
        if !identity::running(detail.pid, detail.start_ticks) {
            return Err(crate::durable_state::agent_lifecycle::error(
                "the command ended before it was adopted",
            ));
        }
        let runtime = tokio::runtime::Handle::try_current().map_err(|_| {
            crate::durable_state::agent_lifecycle::error(
                "no runtime is there to look at the command",
            )
        })?;
        // Row 2019: the dead-man check may come right after the wake is confirmed, and takes a
        // running wake that is not listed for a lost one.
        let Some(stop) = self.list(wake) else {
            // Recovery may have claimed this command before arming finished.
            return self.sink.verified(&wake.id);
        };
        if let Err(error) = self.sink.verified(&wake.id) {
            self.lock().remove(&wake.id);
            return Err(error);
        }
        self.watch(&runtime, wake, detail, stop, None);
        Ok(())
    }

    fn cancel(&self, wake: &AgentWake) -> Result<Cancel, DaemonError> {
        if let Some(stop) = self.lock().remove(&wake.id) {
            stop.store(true, Ordering::Release);
        }
        Ok(Cancel::Done)
    }

    /// The kernel's own restart does not end an agent's detached command: a command still the same
    /// process is watched again; one that is gone ended while nobody looked, maybe after finishing
    /// its work (a deploy or a migration), so it is not reported as work to start again.
    fn recover(&self, wake: &AgentWake) -> Recovery {
        let detail = match Self::detail(wake) {
            Ok(detail) => detail,
            Err(error) => return Recovery::Lost(format!("its identity is gone: {error}")),
        };
        if self.lock().contains_key(&wake.id) {
            return Recovery::Reattached;
        }
        let current =
            identity::stat(detail.pid).filter(|stat| stat.start_ticks == detail.start_ticks);
        // Read a retained status in the same lookup that proved identity.
        // Once the parent reaps the command a later read cannot recover it.
        let observed_exit = match current {
            Some(stat) if !stat.ended => None,
            Some(stat) if stat.status.is_some() && wake.state != "cancelling" =>
                stat.status.map(identity::decode_status),
            // Give the provider its normal grace even if it already reaped
            // its command. ended() also checks start time before reading status.
            _ if detail.provider_wakes && wake.state == "running" => None,
            _ => return Recovery::EndedUnwatched(format!(
                "the command '{}' (PID {}) ended while the kernel was not watching and its exit is unknown",
                wake.label, detail.pid)),
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return Recovery::Unsupervised("no runtime was there to look at the command".into());
        };
        if let Some(stop) = self.list(wake) {
            // A cancellation can settle this wake between the sweep's read
            // and the claim. It must not leave a new look behind.
            if !self.sink.awaits_occurrence(&wake.id) {
                let _ = self.cancel(wake);
                return Recovery::Reattached;
            }
            self.watch(&runtime, wake, detail, stop, observed_exit);
        }
        Recovery::Reattached
    }

    fn liveness(&self, wake: &AgentWake) -> Liveness {
        // A command that is gone is reported by its watcher on the next look.
        if self.lock().contains_key(&wake.id) {
            Liveness::Live
        } else {
            Liveness::Lost("this kernel no longer looks at the command".into())
        }
    }
}

impl KernelRuntimeState {
    /// Makes an agent's still-running background commands a wake source.
    pub fn register_adopted_process_wake_driver(&mut self) {
        let driver = Arc::new(AdoptedProcessDriver {
            sink: self.wake_sink(KIND),
            watching: Default::default(),
        });
        let shared: Arc<dyn WakeDriver> = driver.clone();
        self.owned
            .agent_wakes
            .drivers
            .register_weak(Arc::downgrade(&shared));
        self.adopted_process_wake_driver = Some(driver);
    }
}

impl KernelRuntimeState {
    /// `chariox.events.process` with `pid`: the agent hands over a command it started in its own
    /// shell. The kernel checks it is the agent's (see `handed_over`), shows the agent as waiting
    /// on `label`, and wakes it when the command ends. A command already tracked is that wake.
    pub fn adopt_handed_over_process(
        &self,
        task: &crate::durable_state::agent_lifecycle::AgentTaskExecution,
        run: &crate::provider::RuntimeProviderRun,
        pid: u32,
        label: String,
    ) -> Result<serde_json::Value, DaemonError> {
        let store = &self.owned.durable_state_store;
        let live = |wake: &&AgentWake| matches!(wake.state.as_str(), "starting" | "running");
        let wakes = store.agent_wakes(Some(&task.room_id), Some(&task.agent_id))?;
        if let Some(wake) = wakes.iter().filter(live).find(|wake| {
            wake.pid == Some(pid)
                && (wake.kind != KIND
                    || AdoptedProcessDriver::detail(wake)
                        .is_ok_and(|detail| detail.pid == pid && detail.same_process()))
        }) {
            return Ok(
                serde_json::json!({"wake_id":wake.id,"registration_id":wake.registration_id,"pid":pid,"already_watching":true}),
            );
        }
        let background = handed_over(
            pid,
            run.id(),
            crate::provider::process_owner::current_marker().as_deref(),
            run.provider(),
            &self.owned.provider_pids_of_run(run.id()),
        )
        .map_err(crate::durable_state::agent_lifecycle::error)?;
        let mut wake = super::tool_dispatch::agent_wakes::new_wake(
            task,
            KIND,
            label,
            crate::session::unix_epoch_ms(),
        );
        wake.state = "starting".into();
        wake.pid = Some(pid);
        wake.detail = serde_json::to_value(background.detail())
            .map_err(|_| crate::durable_state::agent_lifecycle::error("adopted wake detail"))?;
        self.arm_wake_source(task, &wake)?;
        self.refresh_wake_projection(&task.room_id);
        Ok(
            serde_json::json!({"wake_id":wake.id,"registration_id":wake.registration_id,"pid":pid,"command":background.command}),
        )
    }
}
