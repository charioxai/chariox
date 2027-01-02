//! MP-08 / MP-09 / MP-10 / MP-11 VAUDIT S2: a kernel command run to completion
//! for a Vault tool. It launches exactly like a watched process (managed
//! isolation, its own session, the agent's resource domain, settled at kernel
//! shutdown) but its raw output goes back to the kernel caller only, which
//! decides what the model may see.
use super::*;
use std::io::{Read, Write};
use zeroize::Zeroizing;

/// Raw output kept per stream; a Vault tool never needs more.
const OUTPUT_LIMIT: usize = 1 << 20;
/// Termination asks for SIGTERM, then SIGKILL after 3 s; settlement then has this long.
const SETTLE_LIMIT: Duration = Duration::from_secs(30);
/// Bounded attempts when an external cleaner removes the fresh empty process
/// cgroup before `/bin/sh` opens `cgroup.procs` (never reached `exec "$@"`).
#[cfg(target_os = "linux")]
const MAX_CGROUP_SETUP_ATTEMPTS: usize = 4;

#[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
pub mod before_spawn_hook {
    use std::path::Path;
    use std::sync::Mutex;

    type Hook = Box<dyn FnMut(Option<&Path>) + Send>;
    static HOOK: Mutex<Option<Hook>> = Mutex::new(None);

    pub struct Guard;

    impl Drop for Guard {
        fn drop(&mut self) {
            *HOOK.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    pub fn install(hook: impl FnMut(Option<&Path>) + Send + 'static) -> Guard {
        *HOOK.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(hook));
        Guard
    }

    pub fn run(cgroup: Option<&Path>) {
        if let Some(hook) = HOOK.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            hook(cgroup);
        }
    }
}

/// How the kernel starts the command. A privileged run is the one launch that
/// is not inside the agent's sandbox: it starts `sudo` as the kernel's own user,
/// which the sandbox's no-new-privileges flag would stop.
pub enum KernelLaunch {
    Isolated,
    Privileged { sudo: PathBuf },
}

pub struct KernelCommand {
    pub launch: KernelLaunch,
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    /// Added to the launch after isolation, so values never become arguments.
    pub env: Vec<(String, Zeroizing<String>)>,
    pub stdin: Option<Zeroizing<String>>,
    pub timeout: Duration,
}

#[derive(Debug, PartialEq, Eq)]
pub enum KernelCommandExit {
    Exited(i32),
    /// The command outlived its timeout and was stopped.
    TimedOut,
    /// Physical settlement could not be confirmed.
    Lost,
}

pub struct KernelCommandOutput {
    pub exit: KernelCommandExit,
    pub stdout: Zeroizing<Vec<u8>>,
    pub stderr: Zeroizing<Vec<u8>>,
    pub truncated: bool,
}

type Captured = Arc<std::sync::Mutex<(Zeroizing<Vec<u8>>, bool)>>;

fn collect(mut stream: impl Read + Send + 'static) -> (Captured, std::thread::JoinHandle<()>) {
    let captured: Captured = Arc::default();
    let sink = captured.clone();
    let reader = std::thread::spawn(move || {
        let mut chunk = Zeroizing::new([0u8; 8192]);
        while let Ok(read) = stream.read(chunk.as_mut()) {
            if read == 0 {
                break;
            }
            let Ok(mut sink) = sink.lock() else { break };
            let room = OUTPUT_LIMIT.saturating_sub(sink.0.len());
            sink.0.extend_from_slice(&chunk[..read.min(room)]);
            sink.1 |= read > room;
        }
    });
    (captured, reader)
}

fn taken(captured: &Captured) -> (Zeroizing<Vec<u8>>, bool) {
    captured.lock().map_or_else(
        |_| (Zeroizing::new(Vec::new()), true),
        |mut c| (std::mem::take(&mut c.0), c.1),
    )
}

impl KernelRuntimeState {
    /// Blocking: call from a blocking task. The caller has already checked
    /// the run and its authority; this owns launch, timeout and settlement.
    pub fn run_kernel_command(
        &self,
        context: Option<&super::super::vault_use::VaultAgentContext>,
        request: KernelCommand,
    ) -> Result<KernelCommandOutput, DaemonError> {
        let privileged = matches!(request.launch, KernelLaunch::Privileged { .. });
        let recheck = || {
            context.map_or(Ok(()), |c| {
                if privileged {
                    self.recheck_privileged_command_context(c)
                } else {
                    self.recheck_vault_command_context(c)
                }
            })
        };
        recheck()?;
        let failed = |e: &dyn std::fmt::Display| {
            crate::runtime::kernel_access::error(format!("command launch failed: {e}"))
        };
        let deadline = Instant::now() + request.timeout;
        #[cfg(target_os = "linux")]
        let max_attempts = match &request.launch {
            KernelLaunch::Isolated => MAX_CGROUP_SETUP_ATTEMPTS,
            KernelLaunch::Privileged { .. } => 1,
        };
        #[cfg(not(target_os = "linux"))]
        let max_attempts = 1usize;

        for attempt in 1..=max_attempts {
            // Only a Linux cgroup setup is retried; elsewhere there is one attempt.
            #[cfg(not(target_os = "linux"))]
            let _ = attempt;
            recheck()?;
            let id = format!("vault-command-{:016x}", rand::random::<u64>());
            let (mut command, resources, run) = match &request.launch {
                KernelLaunch::Isolated => {
                    let run = &context
                        .ok_or_else(|| failed(&"an isolated command needs an agent"))?
                        .run;
                    let resources = crate::runtime::process_resources::PreparedDomain::new(
                        run.agent_instance_id().unwrap_or(run.id()),
                    )
                    .map_err(|e| failed(&e))?;
                    let command = command(
                        &id,
                        &request.argv,
                        &request.cwd,
                        run.pty_env(),
                        run.pty_env_remove(),
                        &resources,
                    )
                    .map_err(|e| failed(&e))?;
                    let run = resources.run().map_err(|e| failed(&e))?;
                    (command, Some(resources), run)
                }
                KernelLaunch::Privileged { sudo } => (
                    super::privileged_command(&id, sudo, &request.argv, &request.cwd),
                    None,
                    crate::runtime::process_resources::Run::new("privileged-command")
                        .map_err(|e| failed(&e))?,
                ),
            };
            for (name, value) in &request.env {
                command.env(name, value.as_str());
            }
            if request.stdin.is_some() {
                command.stdin(Stdio::piped());
            }
            #[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
            let cgroup_path = resources.as_ref().and_then(|r| r.cgroup_path());
            #[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
            before_spawn_hook::run(cgroup_path.as_deref());
            #[cfg(target_os = "linux")]
            let vanished_before_spawn = matches!(request.launch, KernelLaunch::Isolated)
                && resources
                    .as_ref()
                    .and_then(|r| r.run().ok().map(|run| run.path().to_path_buf()))
                    .is_some_and(|path| !path.is_dir());
            #[cfg(target_os = "linux")]
            if vanished_before_spawn {
                crate::logging::warn_with_fields(
                    "agent_process_watch.resources",
                    "isolated command cgroup vanished before admission",
                    serde_json::json!({
                        "attempt": attempt,
                        "max_attempts": max_attempts,
                    }),
                );
                if attempt < max_attempts && Instant::now() < deadline {
                    continue;
                }
                return Ok(KernelCommandOutput {
                    exit: KernelCommandExit::Exited(
                        crate::runtime::process_resources::RESOURCE_GROUP_UNAVAILABLE_EXIT,
                    ),
                    truncated: false,
                    stdout: Zeroizing::new(Vec::new()),
                    stderr: Zeroizing::new(
                        format!(
                            "{}\n",
                            crate::runtime::process_resources::RESOURCE_GROUP_UNAVAILABLE_NOTICE
                        )
                        .into_bytes(),
                    ),
                });
            }
            let mut child = match spawn_owned_session(command, &run) {
                Ok(child) => child,
                Err(error) => {
                    #[cfg(target_os = "linux")]
                    if matches!(request.launch, KernelLaunch::Isolated) && !run.path().is_dir() {
                        crate::logging::warn_with_fields(
                            "agent_process_watch.resources",
                            "isolated command cgroup vanished during spawn admission",
                            serde_json::json!({
                                "attempt": attempt,
                                "max_attempts": max_attempts,
                                "error": error.to_string(),
                            }),
                        );
                        if attempt < max_attempts && Instant::now() < deadline {
                            continue;
                        }
                        return Ok(KernelCommandOutput {
                            exit: KernelCommandExit::Exited(
                                crate::runtime::process_resources::RESOURCE_GROUP_UNAVAILABLE_EXIT,
                            ),
                            truncated: false,
                            stdout: Zeroizing::new(Vec::new()),
                            stderr: Zeroizing::new(
                                format!(
                                    "{}\n",
                                    crate::runtime::process_resources::RESOURCE_GROUP_UNAVAILABLE_NOTICE
                                )
                                .into_bytes(),
                            ),
                        });
                    }
                    return Err(failed(&error));
                }
            };
            if let (Some(mut pipe), Some(input)) = (child.stdin.take(), request.stdin.clone()) {
                // A command that never reads stdin must not stall the kernel.
                std::thread::spawn(move || {
                    let _ = pipe.write_all(input.as_bytes());
                });
            }
            let streams = [
                child.stdout.take().map(collect),
                child.stderr.take().map(collect),
            ];
            let pid = child.id();
            let owned: Owned = Arc::new(std::sync::Mutex::new(
                OwnedChild::new(child, &id)
                    .map_err(|e| failed(&e))?
                    .holding(run),
            ));
            if let Some(Ok(domain)) = resources.map(|resources| resources.start(pid)) {
                domain.bind_key(&id);
                if let Some((run, agent)) =
                    context.and_then(|c| Some((&c.run, c.run.agent_instance_id()?)))
                {
                    domain.list_as(
                        run.session_id(),
                        crate::runtime::process_resources::SessionProcessOwner::Agent(agent.into()),
                    );
                }
                if let Ok(mut child) = owned.lock() {
                    child.resources = Some(domain);
                }
            }
            let processes = &self.owned.agent_wakes.processes;
            if let Ok(mut live) = processes.live.lock() {
                live.insert(id.clone(), owned.clone());
            }
            let mut stopped_at = None;
            let mut cancelled = None;
            let exit = loop {
                let now = Instant::now();
                if stopped_at.is_none() {
                    cancelled = recheck().err();
                    if cancelled.is_some() || now >= deadline || processes.stopping() {
                        stopped_at = Some(now);
                        processes.terminate(&id);
                    }
                }
                match owned.lock().map(|mut c| c.poll()) {
                    Ok(Ok(Some(status))) if stopped_at.is_none() => {
                        break KernelCommandExit::Exited(
                            status
                                .code()
                                .or_else(|| status.signal().map(|s| 128 + s))
                                .unwrap_or(-1),
                        )
                    }
                    Ok(Ok(Some(_))) => break KernelCommandExit::TimedOut,
                    Ok(Ok(None)) => {}
                    _ if owned.lock().map_or(true, |c| c.lost) => break KernelCommandExit::Lost,
                    _ => {}
                }
                if stopped_at.is_some_and(|stopped| Instant::now() >= stopped + SETTLE_LIMIT) {
                    break KernelCommandExit::Lost;
                }
                std::thread::sleep(Duration::from_millis(50));
            };
            if exit != KernelCommandExit::Lost {
                if let Ok(mut live) = processes.live.lock() {
                    live.remove(&id);
                }
            }
            // A detached grandchild may keep a pipe open; take what arrived.
            let drained = Instant::now() + Duration::from_secs(1);
            for (_, reader) in streams.iter().flatten() {
                while !reader.is_finished() && Instant::now() < drained {
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            let [stdout, stderr] = streams.map(|stream| {
                stream.map_or_else(|| (Zeroizing::new(Vec::new()), false), |(c, _)| taken(&c))
            });
            if let Some(error) = cancelled {
                return Err(error);
            }
            return Ok(KernelCommandOutput {
                exit,
                truncated: stdout.1 || stderr.1,
                stdout: stdout.0,
                stderr: stderr.0,
            });
        }
        unreachable!("loop returns on the final attempt")
    }
}

/// Re-check step agent rights and workflow status every 100 ms using zero-clone session reads
/// while child exit / timeout / shutdown continue to be polled every 50 ms.
const RIGHTS_RECHECK_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Debug, PartialEq, Eq)]
pub enum IsolatedCommandExit {
    Exited(i32),
    /// The command outlived its timeout and was stopped.
    TimedOut,
    /// Kernel shutdown terminated the command; caller must leave durable state for restart.
    Shutdown,
    /// Process termination could not be confirmed.
    Lost,
}

pub struct IsolatedCommandOutput {
    pub exit: IsolatedCommandExit,
    pub stdout: Zeroizing<Vec<u8>>,
    pub stderr: Zeroizing<Vec<u8>>,
    pub truncated: bool,
}

impl KernelRuntimeOwnedState {
    /// Blocking: runs an explicit `argv` (never a shell) inside the step agent's managed isolation
    /// and resource domain with an owned process session so timeout, cancellation, or kernel
    /// shutdown terminates the entire child process tree.
    #[allow(clippy::too_many_arguments)]
    pub fn run_isolated_agent_command(
        &self,
        id_prefix: &str,
        session_id: &str,
        agent_id: &str,
        pty_env: &BTreeMap<String, String>,
        pty_env_remove: &[String],
        argv: &[String],
        cwd: &Path,
        timeout: Duration,
        recheck: &(dyn Fn() -> Result<(), DaemonError> + Sync),
    ) -> Result<IsolatedCommandOutput, DaemonError> {
        recheck()?;
        let failed = |e: &dyn std::fmt::Display| {
            crate::runtime::kernel_access::error(format!("command launch failed: {e}"))
        };
        let deadline = Instant::now() + timeout;
        #[cfg(target_os = "linux")]
        let max_attempts = MAX_CGROUP_SETUP_ATTEMPTS;
        #[cfg(not(target_os = "linux"))]
        let max_attempts = 1usize;

        for attempt in 1..=max_attempts {
            #[cfg(not(target_os = "linux"))]
            let _ = attempt;
            recheck()?;
            let id = format!("{id_prefix}-{:016x}", rand::random::<u64>());
            let resources = crate::runtime::process_resources::PreparedDomain::new(agent_id)
                .map_err(|e| failed(&e))?;
            let command = command(&id, argv, cwd, pty_env, pty_env_remove, &resources)
                .map_err(|e| failed(&e))?;
            let run = resources.run().map_err(|e| failed(&e))?;
            #[cfg(target_os = "linux")]
            if !run.path().is_dir() {
                if attempt < max_attempts && Instant::now() < deadline {
                    continue;
                }
                return Ok(IsolatedCommandOutput {
                    exit: IsolatedCommandExit::Exited(
                        crate::runtime::process_resources::RESOURCE_GROUP_UNAVAILABLE_EXIT,
                    ),
                    truncated: false,
                    stdout: Zeroizing::new(Vec::new()),
                    stderr: Zeroizing::new(
                        format!(
                            "{}\n",
                            crate::runtime::process_resources::RESOURCE_GROUP_UNAVAILABLE_NOTICE
                        )
                        .into_bytes(),
                    ),
                });
            }
            let mut child = match spawn_owned_session(command, &run) {
                Ok(child) => child,
                Err(error) => {
                    #[cfg(target_os = "linux")]
                    if !run.path().is_dir() && attempt < max_attempts && Instant::now() < deadline {
                        continue;
                    }
                    return Err(failed(&error));
                }
            };
            let streams = [
                child.stdout.take().map(collect),
                child.stderr.take().map(collect),
            ];
            let pid = child.id();
            let owned: Owned = Arc::new(std::sync::Mutex::new(
                OwnedChild::new(child, &id)
                    .map_err(|e| failed(&e))?
                    .holding(run),
            ));
            if let Ok(domain) = resources.start(pid) {
                domain.bind_key(&id);
                domain.list_as(
                    session_id,
                    crate::runtime::process_resources::SessionProcessOwner::Agent(agent_id.into()),
                );
                if let Ok(mut child) = owned.lock() {
                    child.resources = Some(domain);
                }
            }
            let processes = &self.agent_wakes.processes;
            if let Ok(mut live) = processes.live.lock() {
                live.insert(id.clone(), owned.clone());
            }
            let mut stopped_at = None;
            let mut stopped_by_shutdown = false;
            let mut cancelled = None;
            let mut last_recheck = Instant::now();
            let exit = loop {
                let now = Instant::now();
                if stopped_at.is_none() {
                    if processes.stopping() {
                        stopped_by_shutdown = true;
                        stopped_at = Some(now);
                        processes.terminate(&id);
                    } else if now >= deadline {
                        stopped_at = Some(now);
                        processes.terminate(&id);
                    } else if now.duration_since(last_recheck) >= RIGHTS_RECHECK_INTERVAL {
                        last_recheck = now;
                        cancelled = recheck().err();
                        if cancelled.is_some() {
                            stopped_at = Some(now);
                            processes.terminate(&id);
                        }
                    }
                }
                match owned.lock().map(|mut c| c.poll()) {
                    Ok(Ok(Some(status))) if stopped_at.is_none() => {
                        if processes.stopping() {
                            break IsolatedCommandExit::Shutdown;
                        }
                        if let Err(err) = recheck() {
                            cancelled = Some(err);
                            break IsolatedCommandExit::TimedOut;
                        }
                        break IsolatedCommandExit::Exited(
                            status
                                .code()
                                .or_else(|| status.signal().map(|s| 128 + s))
                                .unwrap_or(-1),
                        );
                    }
                    Ok(Ok(Some(_))) if stopped_by_shutdown => break IsolatedCommandExit::Shutdown,
                    Ok(Ok(Some(_))) => break IsolatedCommandExit::TimedOut,
                    Ok(Ok(None)) => {}
                    _ if owned.lock().map_or(true, |c| c.lost) => break IsolatedCommandExit::Lost,
                    _ => {}
                }
                if stopped_at.is_some_and(|stopped| Instant::now() >= stopped + SETTLE_LIMIT) {
                    break IsolatedCommandExit::Lost;
                }
                std::thread::sleep(Duration::from_millis(50));
            };
            if exit != IsolatedCommandExit::Lost {
                if let Ok(mut live) = processes.live.lock() {
                    live.remove(&id);
                }
            }
            let drained = Instant::now() + Duration::from_secs(1);
            for (_, reader) in streams.iter().flatten() {
                while !reader.is_finished() && Instant::now() < drained {
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            let [stdout, stderr] = streams.map(|stream| {
                stream.map_or_else(|| (Zeroizing::new(Vec::new()), false), |(c, _)| taken(&c))
            });
            if exit == IsolatedCommandExit::Shutdown {
                return Ok(IsolatedCommandOutput {
                    exit,
                    truncated: false,
                    stdout: Zeroizing::new(Vec::new()),
                    stderr: Zeroizing::new(Vec::new()),
                });
            }
            if let Some(error) = cancelled {
                return Err(error);
            }
            return Ok(IsolatedCommandOutput {
                exit,
                truncated: stdout.1 || stderr.1,
                stdout: stdout.0,
                stderr: stderr.0,
            });
        }
        unreachable!("loop returns on the final attempt")
    }
}
