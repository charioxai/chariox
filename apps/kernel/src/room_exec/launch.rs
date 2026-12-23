//! A queued command owns its original pipes and reader lease without a PID.
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, watch};

use super::placement::Placed;
use super::{
    process, remote, CancelReason, CommandExit, ExecOutcome, ExecPhase, ExecState, Record,
    RoomExecService,
};

pub(super) const SPAWN_PENDING: u8 = 0;
pub(super) const SPAWN_STARTED: u8 = 1;
pub(super) const SPAWN_ABORTED: u8 = 2;

pub(super) enum SpawnRace<T> {
    Finished(Result<T, tokio::task::JoinError>),
    AbortedBeforeSpawn(u64),
}

/// Race a blocking spawn task against the exec deadline using `spawn_gate`.
///
/// The blocking task atomically transitions `spawn_gate` from `SPAWN_PENDING`
/// to `SPAWN_STARTED` immediately before invoking `Command::spawn`. If the
/// deadline fires first and transitions `SPAWN_PENDING -> SPAWN_ABORTED`, no
/// child process can ever start and `AbortedBeforeSpawn` is returned at once.
/// If `spawn_gate` is already `SPAWN_STARTED` (including when both the deadline
/// and a completed spawn are simultaneously ready), this waits for the blocking
/// spawn result so the live child is supervised, stopped, and reaped normally.
pub(super) async fn resolve_spawn_race<T: Send + 'static>(
    mut spawn: tokio::task::JoinHandle<T>,
    deadline: Option<tokio::time::Instant>,
    timeout_ms: Option<u64>,
    spawn_gate: &AtomicU8,
) -> SpawnRace<T> {
    tokio::select! {
        spawned = &mut spawn => SpawnRace::Finished(spawned),
        timeout_ms = sleep_until_deadline(deadline, timeout_ms) => {
            if spawn_gate
                .compare_exchange(
                    SPAWN_PENDING,
                    SPAWN_ABORTED,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok()
            {
                // Drop off the runtime thread so any pre-spawn handles do not
                // block a Tokio worker.
                tokio::task::spawn_blocking(move || drop(spawn));
                SpawnRace::AbortedBeforeSpawn(timeout_ms)
            } else {
                // Spawn already passed the pre-spawn gate (or finished). Never
                // report NotStarted for a child that may already be alive.
                SpawnRace::Finished(spawn.await)
            }
        }
    }
}

async fn sleep_until_deadline(
    deadline: Option<tokio::time::Instant>,
    timeout_ms: Option<u64>,
) -> u64 {
    match deadline.zip(timeout_ms) {
        Some((deadline, timeout_ms)) => {
            tokio::time::sleep_until(deadline).await;
            timeout_ms
        }
        None => std::future::pending().await,
    }
}

/// What can change a held launch's course while it waits.
pub(super) struct Signals {
    pub(super) cancel: watch::Receiver<Option<CancelReason>>,
    pub(super) forced: watch::Receiver<bool>,
    pub(super) placed: watch::Receiver<Option<Arc<Placed>>>,
    #[cfg(unix)]
    pub(super) transfers: Option<mpsc::Receiver<super::job_process::TransferRequest>>,
}

pub(super) fn start(
    record: Arc<Record>,
    input: mpsc::Receiver<Option<Vec<u8>>>,
    signals: Signals,
    service: RoomExecService,
    authority: Option<crate::runtime::state::KernelRuntimeState>,
) {
    let Signals {
        mut cancel,
        mut forced,
        mut placed,
        #[cfg(unix)]
        transfers,
    } = signals;
    tokio::spawn(async move {
        loop {
            if cancel.borrow().is_some() {
                service.finish(
                    &record,
                    ExecOutcome::Failed {
                        message: "command canceled before start".into(),
                    },
                );
                return;
            }
            if let Some(outcome) = record.expired_before_start() {
                service.finish(&record, outcome);
                return;
            }
            let intent = &record.intent;
            if let Some(authority) = &authority {
                if let Err(failure) = authority.authorize_queued_exec(intent) {
                    service.finish(
                        &record,
                        ExecOutcome::Failed {
                            message: failure.to_string(),
                        },
                    );
                    return;
                }
            }
            let elsewhere = placed.borrow().clone();
            if let Some(placed) = elsewhere {
                remote::run(record, input, cancel, service, placed).await;
                return;
            }
            let admission = service.inner.admission.clone();
            let exec_id = intent.exec_id.clone();
            let command = intent.command.clone();
            let cwd = intent.cwd.clone();
            let force = *forced.borrow_and_update();
            let minimum_memory = record.minimum_memory;
            let reserve_record = record.clone();
            let mut reserve = tokio::task::spawn_blocking(move || {
                let result =
                    admission.reserve_with_memory(&exec_id, &command, &cwd, force, minimum_memory);
                if reserve_record.is_finished() {
                    drop(result);
                    admission.forget(&exec_id);
                    return None;
                }
                Some(result)
            });
            let permit = tokio::select! {
                biased;
                _ = process::cancelled(&mut cancel) => {
                    service.finish(
                        &record,
                        ExecOutcome::Failed {
                            message: "command canceled before start".into(),
                        },
                    );
                    return;
                }
                timeout_ms = sleep_until_deadline(record.deadline(), record.intent.timeout_ms) => {
                    service.finish(
                        &record,
                        ExecOutcome::TimedOut {
                            timeout_ms,
                            exit: CommandExit::NotStarted,
                            phase: Some(record.phase.current()),
                        },
                    );
                    return;
                }
                reserved = &mut reserve => match reserved {
                    Ok(Some(permit)) => permit,
                    Ok(None) => return,
                    Err(failure) => {
                        service.finish(
                            &record,
                            ExecOutcome::Failed {
                                message: format!("admission check failed: {failure}"),
                            },
                        );
                        return;
                    }
                },
            };
            match permit {
                Ok(permit) => {
                    {
                        let mut state = record.state.lock().expect("exec state poisoned");
                        if cancel.borrow().is_some() {
                            drop(state);
                            drop(permit);
                            service.finish(
                                &record,
                                ExecOutcome::Failed {
                                    message: "command canceled before start".into(),
                                },
                            );
                            return;
                        }
                        if placed.borrow().is_some() {
                            // Placed while the permit was granted: it runs elsewhere.
                            continue;
                        }
                        *state = ExecState::Starting;
                    }
                    record.phase.transition(ExecPhase::Spawning);
                    let launch = record.clone();
                    let spawn_gate = Arc::new(AtomicU8::new(SPAWN_PENDING));
                    let spawn_gate_bg = Arc::clone(&spawn_gate);
                    let spawn = tokio::task::spawn_blocking(move || {
                        if launch.is_finished()
                            || launch.expired_before_start().is_some()
                            || spawn_gate_bg.load(Ordering::Acquire) == SPAWN_ABORTED
                        {
                            return Ok(None);
                        }
                        if let Some(authority) = &authority {
                            authority.authorize_queued_exec(&launch.intent)?;
                        }
                        if launch.cancel.borrow().is_some() {
                            return Err(super::error(
                                "exec_canceled",
                                "command canceled before start",
                            ));
                        }
                        // A job reaches its kernel like the agent that started it.
                        let kernel_access = authority
                            .as_ref()
                            .filter(|_| launch.job)
                            .map(|state| state.job_kernel_access(&launch.intent))
                            .unwrap_or_default();
                        let environment = if launch.job {
                            None
                        } else {
                            authority
                                .as_ref()
                                .filter(|_| launch.intent.session_id != super::KERNEL_SCOPE)
                                .map(|state| {
                                    state.project_environment_for_shell(&launch.intent.session_id)
                                })
                                .transpose()?
                        };
                        if launch.is_finished()
                            || launch.expired_before_start().is_some()
                            || spawn_gate_bg.load(Ordering::Acquire) == SPAWN_ABORTED
                        {
                            return Ok(None);
                        }
                        let stdin_file = launch
                            .stdin_file
                            .as_ref()
                            .map(|path| {
                                let mut options = std::fs::OpenOptions::new();
                                options.read(true);
                                // The checked pathname may change while admission waits.
                                // Never block on a replacement FIFO before validating its FD.
                                #[cfg(unix)]
                                {
                                    use std::os::unix::fs::OpenOptionsExt;
                                    options.custom_flags(libc::O_NONBLOCK);
                                }
                                let file = options.open(path).map_err(|failure| {
                                    super::error(
                                        "exec_stdin_unreadable",
                                        format!(
                                            "stdin file `{}` cannot be read: {failure}",
                                            path.display()
                                        ),
                                    )
                                })?;
                                if !file
                                    .metadata()
                                    .map_err(|failure| {
                                        super::error("exec_stdin_unreadable", failure.to_string())
                                    })?
                                    .is_file()
                                {
                                    return Err(super::error(
                                        "exec_stdin_unreadable",
                                        "stdin must name a regular file",
                                    ));
                                }
                                Ok(file)
                            })
                            .transpose()?;
                        if launch.is_finished() || launch.expired_before_start().is_some() {
                            return Ok(None);
                        }
                        // Commit to spawning only if the deadline has not already
                        // aborted this launch. Once SPAWN_STARTED is published,
                        // resolve_spawn_race will await this result and supervise
                        // the child instead of publishing NotStarted.
                        if spawn_gate_bg
                            .compare_exchange(
                                SPAWN_PENDING,
                                SPAWN_STARTED,
                                Ordering::AcqRel,
                                Ordering::Acquire,
                            )
                            .is_err()
                        {
                            return Ok(None);
                        }
                        let intent = &launch.intent;
                        if launch.job {
                            process::spawn_job(
                                &intent.cwd,
                                &launch.launch_command,
                                &permit,
                                intent,
                                kernel_access,
                                launch.stdin_null,
                            )
                        } else {
                            process::spawn_command(
                                &intent.cwd,
                                &launch.launch_command,
                                &permit,
                                intent,
                                environment.as_ref(),
                            )
                        }
                        .map(|mut child| {
                            child.stdin_file = stdin_file;
                            Some((child, permit))
                        })
                    });
                    let spawned = match resolve_spawn_race(
                        spawn,
                        record.deadline(),
                        record.intent.timeout_ms,
                        &spawn_gate,
                    )
                    .await
                    {
                        SpawnRace::AbortedBeforeSpawn(timeout_ms) => {
                            service.finish(
                                &record,
                                ExecOutcome::TimedOut {
                                    timeout_ms,
                                    exit: CommandExit::NotStarted,
                                    phase: Some(record.phase.current()),
                                },
                            );
                            return;
                        }
                        SpawnRace::Finished(spawned) => spawned,
                    };
                    match spawned {
                        Ok(Ok(Some((child, permit)))) => {
                            if record.job {
                                record.hold_root(child.child.id());
                            }
                            *record.state.lock().expect("exec state poisoned") = ExecState::Running;
                            record.phase.transition(ExecPhase::Running);
                            record.changed.notify_waiters();
                            #[cfg(unix)]
                            if let Some(transfers) = transfers {
                                super::job_process::start(
                                    child, input, cancel, service, record, permit, transfers,
                                );
                                return;
                            }
                            process::run(child, record, input, cancel, service, permit);
                        }
                        Ok(Ok(None)) => {
                            service.finish(
                                &record,
                                record
                                    .expired_before_start()
                                    .expect("launch deadline elapsed"),
                            );
                        }
                        failure => {
                            let message = match failure {
                                Ok(Err(error)) => error.to_string(),
                                Err(error) => error.to_string(),
                                _ => unreachable!(),
                            };
                            service.finish(&record, ExecOutcome::Failed { message });
                        }
                    }
                    return;
                }
                Err(wait) => {
                    let mut state = record.state.lock().expect("exec state poisoned");
                    if placed.borrow().is_some() {
                        continue;
                    }
                    *state = ExecState::Queued { wait };
                    drop(state);
                    record.changed.notify_waiters();
                }
            }
            tokio::select! {
                _ = cancel.changed() => {},
                _ = forced.changed() => {},
                _ = placed.changed() => {},
                _ = sleep_until_deadline(record.deadline(), record.intent.timeout_ms) => {},
                _ = tokio::time::sleep(Duration::from_millis(250)) => {},
            }
        }
    });
}
