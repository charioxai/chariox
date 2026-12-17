//! The pipe supervisor for a local job. Only this task reads the job's pipes, so it can
//! stop between reads and leave both the unread pipes and the bytes already buffered.
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::process::ExitStatusExt as _;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt as _;
use tokio::net::unix::pipe::Receiver;
use tokio::sync::{mpsc, oneshot, watch};

use super::output_end;
use super::process::{self, Process};
use super::{
    buffer::PIPE_READ_BYTES, CancelReason, ExecOutcome, ExecPhase, ExecStream, LaunchIntent,
    Record, RoomExecService,
};
use crate::runtime::owned_process_signals::ProcessWitness;
use crate::runtime::process_resources::{
    LaunchPermit, OomKill, PreparedDomain, ProcessDomain, Run, SessionProcessOwner,
};

pub(super) type TransferRequest = oneshot::Sender<DetachedProcess>;

#[derive(Debug, Serialize, Deserialize)]
struct ChildHandover {
    witness: ProcessWitness,
    domain: String,
    cgroup: Option<std::path::PathBuf>,
    memory_stop: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct StreamsHandover {
    child: ChildState,
    pub(super) stdout: Option<i32>,
    pub(super) stderr: Option<i32>,
}

#[derive(Debug, Serialize, Deserialize)]
enum ChildState {
    Running(ChildHandover),
    Ended(ChildExit),
}

#[derive(Debug, Serialize, Deserialize)]
struct ChildExit {
    outcome: ExecOutcome,
    oom: Option<OomKill>,
}

impl ChildExit {
    fn notice(self, record: &Record) -> ExecOutcome {
        process::name_the_kill(record, self.outcome, self.oom)
    }
}

pub(super) struct DetachedProcess {
    pub(super) handover: StreamsHandover,
    pub(super) pipes: Vec<OwnedFd>,
    pub(super) guard: ProcessGuard,
}

pub(super) struct ProcessGuard {
    // On a failed exec these guards still end the old child and its resource domain.
    _child: Option<JobChild>,
    _permit: Option<LaunchPermit>,
}

impl StreamsHandover {
    pub(super) fn pid(&self) -> Option<u32> {
        match &self.child {
            ChildState::Running(child) => Some(child.witness.pid()),
            ChildState::Ended(_) => None,
        }
    }

    pub(super) fn discard(self, intent: &LaunchIntent) {
        if let ChildState::Running(child) = self.child {
            let pid = child.witness.pid();
            // Whatever the job started, in any session, ends with its run.
            if let Ok(run) = PreparedDomain::adopted(&child.domain, child.cgroup.as_deref())
                .and_then(|domain| domain.run())
            {
                run.started(pid);
                if !run.end() {
                    // The leader stays unreaped until the end is over.
                    run.finish_end_later(&intent.session_id, intent.process_owner())
                        .give(pid, Box::new(move || !matches!(try_reap(pid), Ok(None))));
                    return;
                }
            }
            let _ = try_reap(pid);
        }
    }
}

enum JobChild {
    Started(Process),
    Adopted(AdoptedChild),
}

struct AdoptedChild {
    pid: u32,
    /// The job's run, for a leader that exited during the reload: what it
    /// left in its run still ends with it.
    run: Option<Run>,
    domain: Option<ProcessDomain>,
    unit: String,
    memory_stop: Option<u64>,
    reaped: bool,
    /// The job's session and owner: a run left pending ends with their Stop.
    owner: (String, SessionProcessOwner),
}

impl AdoptedChild {
    fn end_processes(&self) -> bool {
        match (&self.domain, &self.run) {
            (Some(domain), _) => domain.end_processes(),
            (None, Some(run)) => run.end(),
            (None, None) => true,
        }
    }

    fn may_reap(&self) -> bool {
        match (&self.domain, &self.run) {
            (Some(domain), _) => domain.may_reap(),
            (None, Some(run)) => run.may_reap(),
            (None, None) => true,
        }
    }

    /// Reaps the leader once it has exited; whether it is reaped (or can no
    /// longer be).
    fn reap(&mut self) -> bool {
        self.reaped = self.reaped || !matches!(try_reap(self.pid), Ok(None));
        self.reaped
    }

    /// As `Process::settle`. A leader that exited during a reload has no
    /// watch: its run stays registered for Stop, a reload or the deadline.
    fn settle(mut self) {
        if !self.may_reap() {
            let handover = match (self.domain.as_mut(), &self.run) {
                (Some(domain), _) => domain.finish_end_later(),
                (None, Some(run)) => {
                    Some(run.finish_end_later(&self.owner.0, self.owner.1.clone()))
                }
                (None, None) => None,
            };
            if let Some(handover) = handover {
                let leader = self.pid;
                handover.give(leader, Box::new(move || self.reap()));
                return;
            }
        }
        self.reap();
    }
}

impl Drop for AdoptedChild {
    fn drop(&mut self) {
        self.end_processes();
        if !self.reaped {
            let _ = try_reap(self.pid);
        }
    }
}

impl JobChild {
    fn pid(&self) -> u32 {
        match self {
            Self::Started(process) => process.child.id().expect("the job child is still owned"),
            Self::Adopted(process) => process.pid,
        }
    }

    fn domain(&self) -> Option<&ProcessDomain> {
        match self {
            Self::Started(process) => Some(&process.domain),
            Self::Adopted(process) => process.domain.as_ref(),
        }
    }

    fn memory_stop(&self) -> Option<u64> {
        let remembered = match self {
            Self::Started(_) => None,
            Self::Adopted(process) => process.memory_stop,
        };
        self.domain()
            .and_then(ProcessDomain::memory_limit_bytes)
            .or(remembered)
    }

    fn hand_over(&mut self, permit: Option<&LaunchPermit>) -> ChildHandover {
        let domain = match self {
            Self::Started(_) => permit.expect("a launched job retains its admission").id(),
            Self::Adopted(process) => &process.unit,
        }
        .to_owned();
        let cgroup = self.domain().and_then(ProcessDomain::cgroup_path);
        let memory_stop = self.memory_stop();
        ChildHandover {
            witness: ProcessWitness::launched(self.pid()),
            domain,
            cgroup,
            memory_stop,
        }
    }

    fn adopt(handover: ChildHandover, record: &Record) -> io::Result<Self> {
        let pid = handover.witness.pid();
        let prepared = PreparedDomain::adopted(&handover.domain, handover.cgroup.as_deref())?;
        let mut process = AdoptedChild {
            pid,
            run: None,
            domain: None,
            unit: handover.domain,
            memory_stop: handover.memory_stop,
            reaped: false,
            owner: (
                record.intent.session_id.clone(),
                record.intent.process_owner(),
            ),
        };
        if process::exited_pid(pid)? {
            // It exited during the reload but is still this program's
            // unreaped child, so on macOS its PID still names the run's group:
            // what it left there ends with the job.
            process.run = prepared.run().ok();
            if let Some(run) = &process.run {
                run.started(pid);
            }
        } else {
            let domain = prepared.start(pid)?;
            domain.bind_key(&process.unit);
            domain.list_as(&record.intent.session_id, record.intent.process_owner());
            process.domain = Some(domain);
        }
        Ok(Self::Adopted(process))
    }

    /// After the job's result: the leader is reaped once its run's record
    /// allows, or the run's watch finishes the end (`Process::settle`).
    fn settle(self) {
        match self {
            Self::Started(process) => process.settle(),
            Self::Adopted(process) => process.settle(),
        }
    }

    async fn end(&mut self, inspection: Option<io::Error>) -> ChildExit {
        // Whatever the job started, in any session, ends with its run.
        let run = match self {
            Self::Started(process) => process.domain.run(),
            Self::Adopted(process) => process
                .domain
                .as_ref()
                .and_then(ProcessDomain::run)
                .or_else(|| process.run.clone()),
        };
        let cleanup =
            match tokio::task::spawn_blocking(move || run.as_ref().is_none_or(Run::end)).await {
                Ok(true) => Ok(()),
                Ok(false) => Err(io::Error::other("the job's processes have not exited")),
                Err(failure) => Err(io::Error::other(format!(
                    "job cleanup task failed: {failure}"
                ))),
            };
        let status = match self {
            Self::Started(process) => {
                if cleanup.is_err() {
                    let _ = process.child.start_kill();
                }
                process.exit_status().await
            }
            Self::Adopted(process) => observed_exit(process.pid).await,
        };
        let outcome = if let Some(error) = inspection.or_else(|| cleanup.err()) {
            ExecOutcome::Failed {
                message: format!("command cleanup failed: {error}"),
            }
        } else if let Some(limit_bytes) = self.memory_stop() {
            ExecOutcome::MemoryLimit { limit_bytes }
        } else {
            process::exit_outcome(status)
        };
        ChildExit {
            outcome,
            oom: self.domain().and_then(ProcessDomain::oom_kill),
        }
    }
}

fn try_reap(pid: u32) -> io::Result<Option<std::process::ExitStatus>> {
    if pid <= 1 || pid > i32::MAX as u32 {
        return Err(io::Error::other("invalid owned job PID"));
    }
    let mut status = 0;
    // The successful exec keeps this process the child's parent. Only this supervisor reaps it.
    match unsafe { libc::waitpid(pid as i32, &mut status, libc::WNOHANG) } {
        -1 => Err(io::Error::last_os_error()),
        0 => Ok(None),
        _ => Ok(Some(std::process::ExitStatus::from_raw(status))),
    }
}

/// The adopted leader's exit status, read without reaping it
/// (`JobChild::settle` reaps).
async fn observed_exit(pid: u32) -> io::Result<std::process::ExitStatus> {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(status) = process::observed_exit(pid)? {
                return Ok(status);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the job child did not exit"))?
}

struct Supervisor {
    child: Option<JobChild>,
    permit: Option<LaunchPermit>,
    writer: Option<tokio::task::JoinHandle<()>>,
    stdout: Option<Receiver>,
    stderr: Option<Receiver>,
    outcome: Option<ChildExit>,
    /// The group the job's leader led; none for a job that ended before a reload.
    run_group: Option<u32>,
    /// Whether the pipes were read to their end after the job's run ended.
    output_settled: bool,
    /// The pipes still open after the job's run ended, read on until their
    /// grace has passed (`output_end`).
    stdout_end: Option<output_end::Ending>,
    stderr_end: Option<output_end::Ending>,
}

pub(super) fn start(
    mut process: Process,
    input: mpsc::Receiver<Option<Vec<u8>>>,
    cancel: watch::Receiver<Option<CancelReason>>,
    service: RoomExecService,
    record: Arc<Record>,
    permit: LaunchPermit,
    requests: mpsc::Receiver<TransferRequest>,
) {
    let stdout = process
        .child
        .stdout
        .take()
        .expect("piped stdout")
        .into_owned_fd()
        .and_then(Receiver::from_owned_fd);
    let stderr = process
        .child
        .stderr
        .take()
        .expect("piped stderr")
        .into_owned_fd()
        .and_then(Receiver::from_owned_fd);
    let (Ok(stdout), Ok(stderr)) = (stdout, stderr) else {
        service.finish(
            &record,
            ExecOutcome::Failed {
                message: "cannot supervise job output pipes".into(),
            },
        );
        return;
    };
    let stdin = process.child.stdin.take().expect("piped stdin");
    let writer = process::start_input(stdin, input, cancel.clone());
    // The leader started a session of its own, so its PID names its group.
    let run_group = process.child.id();
    let supervisor = Supervisor {
        child: Some(JobChild::Started(process)),
        permit: Some(permit),
        writer: Some(writer),
        stdout: Some(stdout),
        stderr: Some(stderr),
        outcome: None,
        run_group,
        output_settled: false,
        stdout_end: None,
        stderr_end: None,
    };
    tokio::spawn(supervisor.run(service, record, cancel, requests));
}

pub(super) fn resume(
    handover: StreamsHandover,
    stdout: Option<OwnedFd>,
    stderr: Option<OwnedFd>,
    service: RoomExecService,
    record: Arc<Record>,
    requests: mpsc::Receiver<TransferRequest>,
) -> io::Result<()> {
    let run_group = handover.pid();
    let (child, outcome) = match handover.child {
        ChildState::Running(child) => (Some(JobChild::adopt(child, &record)?), None),
        ChildState::Ended(outcome) => (None, Some(outcome)),
    };
    let stdout = stdout.map(Receiver::from_owned_fd).transpose()?;
    let stderr = stderr.map(Receiver::from_owned_fd).transpose()?;
    let cancel = record.cancel.subscribe();
    let supervisor = Supervisor {
        child,
        permit: None,
        writer: None,
        stdout,
        stderr,
        outcome,
        run_group,
        output_settled: false,
        stdout_end: None,
        stderr_end: None,
    };
    tokio::spawn(supervisor.run(service, record, cancel, requests));
    Ok(())
}

enum Step {
    Transfer(TransferRequest),
    Cancel,
    Inspect,
    OutputEnded,
    Stdout(io::Result<usize>),
    Stderr(io::Result<usize>),
}

impl Supervisor {
    async fn run(
        mut self,
        service: RoomExecService,
        record: Arc<Record>,
        mut cancel: watch::Receiver<Option<CancelReason>>,
        mut requests: mpsc::Receiver<TransferRequest>,
    ) {
        let mut tick = tokio::time::interval(Duration::from_millis(25));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut sampled = std::time::Instant::now();
        let mut stdout = vec![0u8; PIPE_READ_BYTES];
        let mut stderr = vec![0u8; PIPE_READ_BYTES];
        let outcome = loop {
            if self.child.is_none() && !self.output_settled {
                self.output_settled = true;
                record.phase.transition(ExecPhase::OutputDrain);
                if let Err(error) = self.begin_output_end(&record) {
                    break ExecOutcome::Failed {
                        message: format!("job output pipe failed: {error}"),
                    };
                }
            }
            if self.child.is_none() && self.stdout.is_none() && self.stderr.is_none() {
                break self
                    .outcome
                    .take()
                    .expect("ended job has an outcome")
                    .notice(&record);
            }
            let until = [&self.stdout_end, &self.stderr_end]
                .into_iter()
                .flatten()
                .map(|ending| ending.until)
                .min();
            let step = tokio::select! {
                biased;
                Some(request) = requests.recv() => Step::Transfer(request),
                _ = process::cancelled(&mut cancel) => Step::Cancel,
                _ = tick.tick(), if self.child.is_some() => Step::Inspect,
                _ = tokio::time::sleep_until(until.unwrap_or_else(tokio::time::Instant::now)), if until.is_some() => Step::OutputEnded,
                next = read(&mut self.stdout, &mut self.stderr, &mut stdout, &mut stderr) => next,
            };
            match step {
                Step::Transfer(request) => {
                    match self.detach().await {
                        Ok(transfer) => {
                            // If the reader went away, dropping the transfer still ends its child.
                            let _ = request.send(transfer);
                            return;
                        }
                        Err(error) => {
                            self.end_child(&record, None).await;
                            break ExecOutcome::Failed {
                                message: format!("cannot retain the job's pipes: {error}"),
                            };
                        }
                    }
                }
                Step::Cancel => {
                    self.end_child(&record, None).await;
                    break self
                        .outcome
                        .take()
                        .expect("canceled job has an outcome")
                        .notice(&record);
                }
                Step::Inspect => {
                    let child = self.child.as_mut().expect("inspects only running jobs");
                    let inspection = process::exited_pid(child.pid());
                    if !matches!(inspection, Ok(false)) {
                        self.end_child(&record, inspection.err()).await;
                    } else if sampled.elapsed() >= Duration::from_millis(250) {
                        if let Some(mut permit) = self.permit.take() {
                            let observed = tokio::task::spawn_blocking(move || {
                                permit.observe();
                                permit
                            })
                            .await;
                            match observed {
                                Ok(permit) => self.permit = Some(permit),
                                Err(error) => {
                                    self.end_child(&record, None).await;
                                    break ExecOutcome::Failed {
                                        message: format!("resource sampling failed: {error}"),
                                    };
                                }
                            }
                        }
                        sampled = std::time::Instant::now();
                    }
                }
                Step::OutputEnded => {
                    if let Err(error) = self.end_output(&record) {
                        break ExecOutcome::Failed {
                            message: format!("job output pipe failed: {error}"),
                        };
                    }
                }
                Step::Stdout(Ok(0)) => {
                    self.stdout = None;
                    self.stdout_end = None;
                }
                Step::Stderr(Ok(0)) => {
                    self.stderr = None;
                    self.stderr_end = None;
                }
                Step::Stdout(Ok(length)) => push(&record, ExecStream::Stdout, &stdout[..length]),
                Step::Stderr(Ok(length)) => push(&record, ExecStream::Stderr, &stderr[..length]),
                Step::Stdout(Err(error)) | Step::Stderr(Err(error)) => {
                    self.end_child(&record, None).await;
                    break ExecOutcome::Failed {
                        message: format!("job output pipe failed: {error}"),
                    };
                }
            }
        };
        service.finish(&record, outcome);
    }

    async fn detach(&mut self) -> io::Result<DetachedProcess> {
        if let Some(mut writer) = self.writer.take() {
            match tokio::time::timeout(Duration::from_secs(1), &mut writer).await {
                Ok(result) => result.map_err(io::Error::other)?,
                Err(_) => {
                    writer.abort();
                    return Err(io::Error::other(
                        "job input did not settle before the reload",
                    ));
                }
            }
        }
        let mut pipes = Vec::new();
        let mut retain = |pipe: Option<Receiver>| -> io::Result<Option<i32>> {
            Ok(pipe
                .map(Receiver::into_nonblocking_fd)
                .transpose()?
                .map(|fd| {
                    let raw = fd.as_raw_fd();
                    pipes.push(fd);
                    raw
                }))
        };
        let stdout = retain(self.stdout.take())?;
        let stderr = retain(self.stderr.take())?;
        let child = match &mut self.child {
            Some(child) => ChildState::Running(child.hand_over(self.permit.as_ref())),
            None => ChildState::Ended(self.outcome.take().expect("ended job has an outcome")),
        };
        Ok(DetachedProcess {
            handover: StreamsHandover {
                child,
                stdout,
                stderr,
            },
            pipes,
            guard: ProcessGuard {
                _child: self.child.take(),
                _permit: self.permit.take(),
            },
        })
    }

    /// The job's run has ended: what it left in its pipes is read, and a
    /// pipe without EOF yet is read on until its grace has passed
    /// (`output_end`), while the supervisor still serves a cancellation or a
    /// reload.
    fn begin_output_end(&mut self, record: &Record) -> io::Result<()> {
        for (pipe, ending, stream) in [
            (&mut self.stdout, &mut self.stdout_end, ExecStream::Stdout),
            (&mut self.stderr, &mut self.stderr_end, ExecStream::Stderr),
        ] {
            let Some(receiver) = pipe.as_ref() else {
                continue;
            };
            match output_end::begin(receiver, record, stream, self.run_group)? {
                Some(begun) => *ending = Some(begun),
                None => *pipe = None,
            }
        }
        Ok(())
    }

    /// The grace has passed: the pipes end here, and whoever still held one
    /// is named.
    fn end_output(&mut self, record: &Record) -> io::Result<()> {
        let mut ends = Vec::new();
        for (pipe, ending, stream) in [
            (&mut self.stdout, &mut self.stdout_end, ExecStream::Stdout),
            (&mut self.stderr, &mut self.stderr_end, ExecStream::Stderr),
        ] {
            if let (Some(receiver), Some(ending)) = (pipe.take(), ending.take()) {
                ends.push(ending.finish(&receiver, record, stream)?);
            }
        }
        output_end::report(record, &ends);
        Ok(())
    }

    async fn end_child(&mut self, record: &Record, inspection: Option<io::Error>) {
        if let Some(child) = &mut self.child {
            record.phase.transition(ExecPhase::Cleanup);
            self.outcome = Some(child.end(inspection).await);
            if let Some(writer) = self.writer.take() {
                writer.abort();
            }
            let child = self.child.take();
            let permit = self.permit.take();
            let _ = tokio::task::spawn_blocking(move || {
                if let Some(child) = child {
                    child.settle();
                }
                drop(permit);
            })
            .await;
        }
    }
}

async fn read(
    stdout: &mut Option<Receiver>,
    stderr: &mut Option<Receiver>,
    out: &mut [u8],
    err: &mut [u8],
) -> Step {
    tokio::select! {
        result = async { stdout.as_mut().unwrap().read(out).await }, if stdout.is_some() => Step::Stdout(result),
        result = async { stderr.as_mut().unwrap().read(err).await }, if stderr.is_some() => Step::Stderr(result),
        else => std::future::pending().await,
    }
}

fn push(record: &Record, stream: ExecStream, bytes: &[u8]) {
    record
        .output
        .lock()
        .expect("exec output poisoned")
        .push(stream, bytes);
    record.changed.notify_waiters();
}
