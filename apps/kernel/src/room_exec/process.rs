use std::io;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Child;
use tokio::sync::{mpsc, watch};

use super::buffer::PIPE_READ_BYTES;
use super::output_end::{self, Settled};
use super::{
    error, CancelReason, CommandExit, ExecOutcome, ExecPhase, ExecStream, PhaseTracker, Record,
    RoomExecService,
};
use crate::error::DaemonError;

/// Strict upper bound on post-kill `exit_status()` polling so a stuck child
/// (for example in uninterruptible D-state) never spins forever.
const POST_KILL_EXIT_WAIT: Duration = Duration::from_secs(5);

#[cfg(test)]
mod tests;

pub(super) struct Process {
    pub(super) stdin_file: Option<std::fs::File>,
    pub(super) child: Child,
    pub(super) domain: crate::runtime::process_resources::ProcessDomain,
}

impl Drop for Process {
    fn drop(&mut self) {
        // Whatever the command started, in any session, ends with its run.
        self.domain.end_processes();
    }
}

impl Process {
    /// The leader's exit status, read without reaping it: the run's record
    /// decides when it is reaped (`settle`). Strictly bounded so a stuck child
    /// cannot spin cleanup forever.
    pub(super) async fn exit_status(&mut self) -> io::Result<std::process::ExitStatus> {
        drop(self.child.stdin.take());
        let pid = self
            .child
            .id()
            .ok_or_else(|| io::Error::other("invalid owned child PID"))?;
        tokio::time::timeout(POST_KILL_EXIT_WAIT, async {
            loop {
                if let Some(status) = observed_exit(pid)? {
                    return Ok(status);
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "command child did not exit within cleanup bound (phase: cleanup)",
            )
        })?
    }

    /// After the command's result: the leader is reaped here once its run's
    /// record allows. An end not over yet stays registered with the unreaped
    /// leader, which keeps the session's witness until the end is over
    /// (`ProcessDomain::finish_end_later`).
    pub(super) fn settle(mut self) {
        if self.domain.may_reap() {
            let _ = self.child.try_wait();
            return;
        }
        let (Some(handover), Some(leader)) = (self.domain.finish_end_later(), self.child.id())
        else {
            return;
        };
        handover.give(
            leader,
            Box::new(move || !matches!(self.child.try_wait(), Ok(None))),
        );
    }
}

#[cfg(test)]
pub(super) fn spawn(
    cwd: &Path,
    argv: &[String],
    permit: &crate::runtime::process_resources::LaunchPermit,
    intent: &super::LaunchIntent,
) -> Result<Process, DaemonError> {
    spawn_command(cwd, argv, permit, intent, None)
}

pub(super) fn spawn_command(
    cwd: &Path,
    argv: &[String],
    permit: &crate::runtime::process_resources::LaunchPermit,
    intent: &super::LaunchIntent,
    environment: Option<&crate::provider::ProviderCredentialEnvironment>,
) -> Result<Process, DaemonError> {
    spawn_with_environment(cwd, argv, permit, intent, None, environment, false)
}

pub(super) fn spawn_job(
    cwd: &Path,
    argv: &[String],
    permit: &crate::runtime::process_resources::LaunchPermit,
    intent: &super::LaunchIntent,
    kernel_access: std::collections::BTreeMap<String, String>,
    stdin_null: bool,
) -> Result<Process, DaemonError> {
    // TMPDIR is the agent's own folder, never the kernel's (see the launch).
    let mut environment: std::collections::BTreeMap<_, _> = [
        "PATH",
        "HOME",
        "USER",
        "LOGNAME",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "TZ",
        "RUSTUP_HOME",
        "CARGO_HOME",
    ]
    .into_iter()
    .filter_map(|key| {
        std::env::var(key)
            .ok()
            .map(|value| (key.to_string(), value))
    })
    .collect();
    environment.extend(kernel_access);
    // The isolation binds the agent's access socket in and names it, as for the agent.
    let local_access_socket = environment
        .remove(super::LOCAL_ACCESS_SOCKET_ENV)
        .map(std::path::PathBuf::from);
    let launch = crate::provider::managed_isolated_job_launch(
        argv[0].clone(),
        argv[1..].to_vec(),
        environment,
        cwd.to_path_buf(),
        local_access_socket,
        &intent.session_id,
        intent.acting_agent.as_deref(),
    )?;
    let mut command = vec![launch
        .pty_program
        .ok_or_else(|| error("exec_spawn_failed", "Job isolation has no executable"))?];
    command.extend(launch.pty_args);
    spawn_with_environment(
        launch.working_directory.as_deref().unwrap_or(cwd),
        &command,
        permit,
        intent,
        Some(&launch.pty_env),
        None,
        stdin_null,
    )
}

fn spawn_with_environment(
    cwd: &Path,
    argv: &[String],
    permit: &crate::runtime::process_resources::LaunchPermit,
    intent: &super::LaunchIntent,
    environment: Option<&std::collections::BTreeMap<String, String>>,
    project_environment: Option<&crate::provider::ProviderCredentialEnvironment>,
    stdin_null: bool,
) -> Result<Process, DaemonError> {
    let prepared = permit.prepare().map_err(|failure| {
        error(
            "exec_spawn_failed",
            format!("cannot prepare command resource domain: {failure}"),
        )
    })?;
    let run = prepared.run().map_err(|failure| {
        error(
            "exec_spawn_failed",
            format!("cannot prepare command resource domain: {failure}"),
        )
    })?;
    let (program, args) = prepared.command(argv[0].clone(), argv[1..].to_vec());
    let mut command = crate::process_spawn::async_command(program);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(if stdin_null {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    match environment {
        // A job's environment is its isolated launch's: the isolation already removed the
        // kernel's control names, and names the agent's own `chariox` and access socket.
        Some(environment) => {
            command.env_clear().envs(environment);
        }
        None => {
            for name in crate::provider::managed_provider_control_env_remove() {
                command.env_remove(name);
            }
        }
    }
    for name in crate::room_terminal::KERNEL_SECRET_ENVIRONMENT {
        command.env_remove(name);
    }
    if let Some(project_environment) = project_environment {
        command.envs(project_environment.iter());
    }
    #[cfg(unix)]
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    // Before exec: whatever the command starts, in any session, is in its run.
    #[cfg(unix)]
    run.join_async(&mut command);
    let mut child = command.spawn().map_err(|failure| {
        error(
            "exec_spawn_failed",
            format!("cannot start command: {failure}; check the program and working directory"),
        )
    })?;
    run.started(child.id().expect("owned child"));
    let domain = match prepared.start(child.id().expect("owned child")) {
        Ok(domain) => domain,
        Err(failure) => {
            // Its run ends with `prepared`.
            let _ = child.start_kill();
            return Err(error(
                "exec_spawn_failed",
                format!("cannot watch command resources: {failure}"),
            ));
        }
    };
    domain.bind_key(permit.id());
    if intent.session_id != super::KERNEL_SCOPE {
        domain.list_as(&intent.session_id, intent.process_owner());
    }
    Ok(Process {
        stdin_file: None,
        child,
        domain,
    })
}

pub(super) async fn cancelled(cancel: &mut watch::Receiver<Option<CancelReason>>) -> CancelReason {
    if let Some(reason) = *cancel.borrow() {
        return reason;
    }
    let _ = cancel.changed().await;
    (*cancel.borrow()).unwrap_or(CancelReason::Canceled)
}

enum OutputEnd {
    Settled(Settled),
    Canceled(CancelReason),
}

/// Reads one output pipe until EOF, or, once `ended` says the run has ended,
/// until its ending's grace has passed (`output_end`). `run_group` is the
/// group the leader led.
async fn output(
    mut pipe: impl AsyncRead + Unpin + output_end::Pipe,
    record: Arc<Record>,
    stream: ExecStream,
    mut cancel: watch::Receiver<Option<CancelReason>>,
    mut ended: watch::Receiver<bool>,
    run_group: u32,
) -> io::Result<OutputEnd> {
    let mut bytes = vec![0; PIPE_READ_BYTES];
    let mut ending: Option<output_end::Ending> = None;
    let mut settling = true;
    loop {
        let until = ending.as_ref().map(|ending| ending.until);
        let length = tokio::select! {
            biased;
            _ = ended.wait_for(|ended| *ended), if settling => None,
            _ = tokio::time::sleep_until(until.unwrap_or_else(tokio::time::Instant::now)), if until.is_some() => {
                let ending = ending.take().expect("an ending to wait for");
                return Ok(OutputEnd::Settled(ending.finish(&pipe, &record, stream)?));
            }
            read = pipe.read(&mut bytes) => Some(read),
            reason = cancelled(&mut cancel) => return Ok(OutputEnd::Canceled(reason)),
        };
        let Some(length) = length else {
            // A canceled or expired run ended by that: its output stops there.
            if let Some(reason) = *cancel.borrow() {
                return Ok(OutputEnd::Canceled(reason));
            }
            settling = false;
            match output_end::begin(&pipe, &record, stream, Some(run_group))? {
                Some(begun) => ending = Some(begun),
                None => return Ok(OutputEnd::Settled(Settled::Eof)),
            }
            continue;
        };
        let length = match length {
            Ok(length) => length,
            Err(failure) => {
                record.cancel.send_replace(Some(CancelReason::Canceled));
                return Err(failure);
            }
        };
        if length == 0 {
            return Ok(OutputEnd::Settled(Settled::Eof));
        }
        record
            .output
            .lock()
            .expect("exec output poisoned")
            .push(stream, &bytes[..length]);
        record.changed.notify_waiters();
    }
}

/// A command that ended by a signal, or failed after the memory controller
/// killed one of its processes, says so in its own output: the reader of its
/// outcome otherwise sees only an exit code. An OOM kill is the typed
/// memory-limit outcome, since the exit code of a tool that lost a child says
/// nothing of why.
pub(super) fn name_the_kill(
    record: &Record,
    outcome: ExecOutcome,
    oom: Option<crate::runtime::process_resources::OomKill>,
) -> ExecOutcome {
    let failed = match &outcome {
        ExecOutcome::Signaled { .. } => true,
        ExecOutcome::Exited { code } => *code != 0,
        ExecOutcome::MemoryLimit { .. }
        | ExecOutcome::Failed { .. }
        | ExecOutcome::TimedOut { .. } => return outcome,
    };
    let (line, outcome) = match (oom, &outcome) {
        (Some(kill), _) if failed => (
            kill.notice(),
            ExecOutcome::MemoryLimit {
                limit_bytes: kill.bytes,
            },
        ),
        (None, ExecOutcome::Signaled { signal }) => (
            crate::runtime::process_resources::signal_notice(*signal),
            outcome,
        ),
        _ => return outcome,
    };
    record
        .output
        .lock()
        .expect("exec output poisoned")
        .push(ExecStream::Stderr, format!("\n{line}\n").as_bytes());
    outcome
}

/// A command that exited while processes it started were still running says so in its own
/// output: they end with it, which is otherwise silent (a `&` server, a `nohup` worker).
pub(super) fn name_what_was_left_running(record: &Record, left_running: usize) {
    if left_running == 0 {
        return;
    }
    let ended = if left_running == 1 {
        "1 process it started still running; it was".to_string()
    } else {
        format!("{left_running} processes it started still running; they were")
    };
    // A job's own output only says what happened; a plain command also says how to keep work running.
    let keep = if record.job {
        ""
    } else {
        " To keep work running after the command, start it as a job: chariox exec --detach, or chariox.jobs.run from an agent."
    };
    let line = format!(
        "chariox: the command exited and left {ended} ended with it. Everything a command starts ends when the command does.{keep}"
    );
    record
        .output
        .lock()
        .expect("exec output poisoned")
        .push(ExecStream::Stderr, format!("\n{line}\n").as_bytes());
}

pub(super) fn run(
    mut process: Process,
    record: Arc<Record>,
    input: mpsc::Receiver<Option<Vec<u8>>>,
    mut cancel: watch::Receiver<Option<CancelReason>>,
    service: RoomExecService,
    permit: crate::runtime::process_resources::LaunchPermit,
) {
    let mut permit = Some(permit);
    let stdin = process.child.stdin.take();
    let stdout = process.child.stdout.take().expect("piped stdout");
    let stderr = process.child.stderr.take().expect("piped stderr");
    // The leader started a session of its own, so its PID names its group.
    let run_group = process.child.id().expect("owned child");
    let (end_run, ended) = watch::channel(false);
    let out = tokio::spawn(output(
        stdout,
        record.clone(),
        ExecStream::Stdout,
        cancel.clone(),
        ended.clone(),
        run_group,
    ));
    let err = tokio::spawn(output(
        stderr,
        record.clone(),
        ExecStream::Stderr,
        cancel.clone(),
        ended,
        run_group,
    ));
    let (writer, file_input_result) = match (stdin, process.stdin_file.take()) {
        (Some(mut stdin), Some(file)) => {
            let (sent, result) = tokio::sync::oneshot::channel();
            let mut stop = cancel.clone();
            let writer = tokio::spawn(async move {
                let mut file = tokio::fs::File::from_std(file);
                let result = tokio::select! {
                    result = tokio::io::copy(&mut file, &mut stdin) => result.map(|_| ()),
                    _ = cancelled(&mut stop) => Ok(()),
                };
                // Publish a read failure before dropping the pipe and allowing EOF to look successful.
                let result = result.or_else(|failure| {
                    if failure.kind() == io::ErrorKind::BrokenPipe {
                        Ok(())
                    } else {
                        Err(failure)
                    }
                });
                let _ = sent.send(result);
            });
            (Some(writer), Some(result))
        }
        (Some(stdin), None) => (Some(start_input(stdin, input, cancel.clone())), None),
        (None, _) => (None, None),
    };
    tokio::spawn(async move {
        let deadline = record.deadline().zip(record.intent.timeout_ms);
        let (outcome, left_running) = supervise(
            &mut process,
            &mut cancel,
            &mut permit,
            deadline,
            &record.phase,
        )
        .await;
        // The run's processes are gone or killed and its leader has exited:
        // its output ends at EOF or after the grace (`output_end`).
        record.phase.transition(ExecPhase::OutputDrain);
        end_run.send_replace(true);
        if let Some(writer) = writer {
            writer.abort();
            let _ = writer.await;
        }
        let (out, err) = tokio::join!(out, err);
        let file_input_failure = file_input_result
            .and_then(|mut result| result.try_recv().ok())
            .and_then(Result::err);
        let outcome = match (file_input_failure, out, err) {
            (Some(failure), _, _) => ExecOutcome::Failed {
                message: format!("stdin file could not be read: {failure}"),
            },
            (None, Ok(Ok(OutputEnd::Settled(out))), Ok(Ok(OutputEnd::Settled(err)))) => {
                output_end::report(&record, &[out, err]);
                outcome
            }
            (None, Ok(Err(failure)), _) | (None, _, Ok(Err(failure))) => ExecOutcome::Failed {
                message: format!("command output pipe failed: {failure}; the stream is incomplete"),
            },
            (None, Err(failure), _) | (None, _, Err(failure)) => ExecOutcome::Failed {
                message: format!("command output task failed: {failure}; the stream is incomplete"),
            },
            (None, Ok(Ok(OutputEnd::Canceled(reason))), _)
            | (None, _, Ok(Ok(OutputEnd::Canceled(reason)))) => ExecOutcome::Failed {
                message: format!(
                    "command {} before its output ended; the stream is incomplete",
                    match reason {
                        CancelReason::Canceled => "canceled",
                        CancelReason::Expired => "expired",
                    }
                ),
            },
        };
        let outcome = match process.domain.memory_limit_bytes() {
            Some(limit_bytes) => ExecOutcome::MemoryLimit { limit_bytes },
            None => name_the_kill(&record, outcome, process.domain.oom_kill()),
        };
        name_what_was_left_running(&record, left_running);
        // Only the exited process and settled pipes publish the final
        // outcome. Settle the leader outside the async executor: a watch that
        // stops joins its thread.
        record.phase.transition(ExecPhase::Cleanup);
        let _ = tokio::task::spawn_blocking(move || {
            process.settle();
            drop(permit);
        })
        .await;
        service.finish(&record, outcome);
    });
}

pub(super) fn start_input(
    mut stdin: tokio::process::ChildStdin,
    mut input: mpsc::Receiver<Option<Vec<u8>>>,
    mut cancel: watch::Receiver<Option<CancelReason>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        tokio::select! {
            _ = cancelled(&mut cancel) => {},
            _ = async {
                while let Some(Some(bytes)) = input.recv().await {
                    if stdin.write_all(&bytes).await.is_err() { break; }
                }
            } => {},
        }
    })
}

async fn supervise(
    process: &mut Process,
    cancel: &mut watch::Receiver<Option<CancelReason>>,
    permit: &mut Option<crate::runtime::process_resources::LaunchPermit>,
    deadline: Option<(tokio::time::Instant, u64)>,
    phase: &PhaseTracker,
) -> (ExecOutcome, usize) {
    // Observe exit without reaping first: the root's birth still witnesses its
    // complete private session when descendants must be cleaned up.
    let leader = process.child.id();
    let mut exited_by_itself = false;
    let mut sampled = std::time::Instant::now();
    let mut observing: Option<
        tokio::task::JoinHandle<crate::runtime::process_resources::LaunchPermit>,
    > = None;
    let deadline = async {
        match deadline {
            Some((deadline, timeout_ms)) => {
                tokio::time::sleep_until(deadline).await;
                timeout_ms
            }
            None => std::future::pending().await,
        }
    };
    tokio::pin!(deadline);
    let mut timed_out = None;
    let failure = loop {
        if observing.is_none() && sampled.elapsed() >= Duration::from_millis(250) {
            // Sampling takes the process-resources registry lock, which worker
            // cleanup can hold: keep it off the runtime thread and race it with
            // the deadline inside select! so blocking-pool stalls never delay timeout.
            let Some(mut held) = permit.take() else {
                break Some("the launch permit was lost".to_string());
            };
            observing = Some(tokio::task::spawn_blocking(move || {
                held.observe();
                held
            }));
        }
        tokio::select! {
            _ = cancelled(cancel) => break None,
            limit = &mut deadline => {
                match exited(&process.child) {
                    Ok(true) => {}
                    Ok(false) => timed_out = Some(limit),
                    Err(failure) => break Some(failure.to_string()),
                }
                break None;
            },
            observed = async { observing.as_mut().expect("guarded").await }, if observing.is_some() => {
                observing = None;
                match observed {
                    Ok(held) => *permit = Some(held),
                    Err(failure) => break Some(format!("resource sampling failed: {failure}")),
                }
                sampled = std::time::Instant::now();
            }
            _ = tokio::time::sleep(Duration::from_millis(25)) => {},
        }
        match exited(&process.child) {
            Ok(true) => {
                exited_by_itself = true;
                break None;
            }
            Ok(false) => {}
            Err(failure) => break Some(failure.to_string()),
        }
    };
    // What the command left running when it exited by itself: the reader is told it ended.
    let left_running = match (exited_by_itself, leader) {
        (true, Some(leader)) => process.domain.others_alive(leader),
        _ => 0,
    };
    drop(observing);
    phase.transition(ExecPhase::Cleanup);
    // Whatever the command started, in any session, ends with its run.
    // Run::end polls up to 1 s with blocking sleeps, so keep it off the Tokio worker.
    let run = process.domain.run();
    let cleanup = match tokio::task::spawn_blocking(move || {
        run.as_ref()
            .is_none_or(crate::runtime::process_resources::Run::end)
    })
    .await
    {
        Ok(true) => Ok(()),
        Ok(false) => Err(io::Error::other("the command's processes have not exited")),
        Err(failure) => Err(io::Error::other(format!(
            "command cleanup task failed: {failure}"
        ))),
    };
    if cleanup.is_err() {
        // The handle still owns the unreaped child even when group inspection
        // fails; cancel its root rather than wait forever for a live command.
        let _ = process.child.start_kill();
    }
    let status = process.exit_status().await;
    if let Some(message) = failure.or_else(|| cleanup.err().map(|error| error.to_string())) {
        return (
            ExecOutcome::Failed {
                message: format!("command cleanup failed: {message}"),
            },
            left_running,
        );
    }
    let outcome = match (timed_out, exit_outcome(status)) {
        (Some(timeout_ms), ExecOutcome::Exited { code }) => ExecOutcome::TimedOut {
            timeout_ms,
            exit: CommandExit::Exited { code },
            phase: Some(ExecPhase::Running),
        },
        (Some(timeout_ms), ExecOutcome::Signaled { signal }) => ExecOutcome::TimedOut {
            timeout_ms,
            exit: CommandExit::Signaled { signal },
            phase: Some(ExecPhase::Running),
        },
        (_, outcome) => outcome,
    };
    (outcome, left_running)
}

pub(super) fn exit_outcome(status: io::Result<std::process::ExitStatus>) -> ExecOutcome {
    match status {
        Ok(status) => {
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                if let Some(signal) = status.signal() {
                    return ExecOutcome::Signaled { signal };
                }
            }
            status.code().map_or_else(
                || ExecOutcome::Failed {
                    message: "command exited without a status".to_string(),
                },
                |code| ExecOutcome::Exited { code },
            )
        }
        Err(failure) => ExecOutcome::Failed {
            message: format!("cannot reap command: {failure}"),
        },
    }
}

#[cfg(unix)]
fn exited(child: &Child) -> io::Result<bool> {
    let pid = child
        .id()
        .ok_or_else(|| io::Error::other("invalid owned child PID"))?;
    exited_pid(pid)
}

#[cfg(unix)]
pub(super) fn exited_pid(pid: u32) -> io::Result<bool> {
    observed_exit(pid).map(|status| status.is_some())
}

/// The owned child's exit status once it has exited, read without reaping
/// it (WNOWAIT).
#[cfg(unix)]
pub(super) fn observed_exit(pid: u32) -> io::Result<Option<std::process::ExitStatus>> {
    use std::os::unix::process::ExitStatusExt;
    if pid <= 1 || pid > i32::MAX as u32 {
        return Err(io::Error::other("invalid owned child PID"));
    }
    let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
    if unsafe {
        libc::waitid(
            libc::P_PID,
            pid,
            info.as_mut_ptr(),
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    } < 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: waitid filled it in, or left it zeroed (si_pid 0) when the
    // child has not exited.
    let info = unsafe { info.assume_init() };
    if unsafe { info.si_pid() } == 0 {
        return Ok(None);
    }
    let status = unsafe { info.si_status() };
    // The wait status a reap would report.
    let raw = match info.si_code {
        libc::CLD_EXITED => (status & 0xff) << 8,
        libc::CLD_DUMPED => status | 0x80,
        _ => status,
    };
    Ok(Some(std::process::ExitStatus::from_raw(raw)))
}

#[cfg(not(unix))]
fn exited(_child: &Child) -> io::Result<bool> {
    Err(io::Error::other(
        "Room exec requires Unix process ownership",
    ))
}
