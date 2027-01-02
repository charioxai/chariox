//! Each bounded native lifecycle thread owns its process, single SDK peer and
//! every preparation lease until actual reaping and broker completion.
use super::*;
use chariox_app_runtime::worker_process::WorkerExit;

pub struct Context {
    pub http_limits: Arc<crate::runtime::app_http::HttpLimits>,
    pub event_config: super::EventConfig,
    pub routing_host: crate::runtime::app_event_routing_broker::RoutingHostSlot,
    pub store: DurableKernelStateStore,
    pub folder_grants: crate::runtime::app_folder_grants::AppFolderGrantsControl,
    pub publisher: AppWorkerPublisher,
    pub admission: Arc<Semaphore>,
    pub preparation: Arc<Semaphore>,
    pub owner: String,
    pub installation: String,
    pub attempt: String,
    pub control: Arc<Control>,
    pub runtime: Handle,
    pub kind: StartKind,
    #[cfg(any(test, feature = "test-support"))]
    pub fixture: Option<start::FixturePlatform>,
    #[cfg(any(test, feature = "test-support"))]
    pub node_runtime: Option<(std::path::PathBuf, std::path::PathBuf)>,
    #[cfg(any(test, feature = "test-support"))]
    pub start_checkpoint: Option<StartObserver>,
    #[cfg(any(test, feature = "test-support"))]
    pub claim_checkpoint: Option<Arc<dyn Fn() + Send + Sync>>,
}
impl Context {
    /// The budget for the kernel-side steps of this start. Tests that cannot
    /// wait the real limit shorten it through the fixture platform.
    pub fn budget(&self) -> AppOperationBudget {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(limit) = self.fixture.as_ref().and_then(|fixture| fixture.budget) {
            let control = self.control.clone();
            return AppOperationBudget::within(limit, move || control.stopped());
        }
        self.control.budget()
    }

    fn deadline_failure(&self) -> String {
        let step = self.control.step();
        crate::logging::warn_with_fields(
            "app.worker",
            "App start ran out of its budget",
            serde_json::json!({
                "installation_id": self.installation,
                "step": step.code(),
                "budget_ms": crate::runtime::app_operation_budget::SUPERVISOR_LIMIT.as_millis(),
            }),
        );
        LifecycleError::Deadline.failure_code(step)
    }
}
enum Admitted {
    Restart(ActiveStartAdmission),
    First {
        pending: Arc<ApprovedFirstInstall>,
        active: Option<ActiveStartAdmission>,
    },
}
impl Admitted {
    fn active(&self) -> Option<&ActiveStartAdmission> {
        match self {
            Self::Restart(value) => Some(value),
            Self::First { active, .. } => active.as_ref(),
        }
    }
}
struct Completion(Arc<Control>);
impl Drop for Completion {
    fn drop(&mut self) {
        self.0.retiring.store(true, Ordering::Release);
        #[cfg(any(test, feature = "test-support"))]
        if let Some(checkpoint) = self.0.completion_checkpoint.lock().unwrap().clone() {
            checkpoint();
        }
        self.0.complete();
    }
}
/// An accepted start waits its turn for one of `slots` instead of refusing
/// Busy. A stop or kernel shutdown wakes and ends the wait.
pub fn queue(control: &Control, slots: &Arc<Semaphore>) -> Result<OwnedSemaphorePermit> {
    loop {
        if control.stopped() {
            return Err(LifecycleError::Stopped);
        }
        match slots.clone().try_acquire_owned() {
            Ok(permit) => return Ok(permit),
            Err(tokio::sync::TryAcquireError::Closed) => return Err(LifecycleError::Supervisor),
            Err(tokio::sync::TryAcquireError::NoPermits) => control.wait(Duration::from_millis(20)),
        }
    }
}
pub fn run(context: Context) {
    let _completion = Completion(context.control.clone());
    // The claim is a writer operation: it holds a shared App slot through the
    // claim and, if it fails, through the terminal receipt and deferred stop writes.
    let operation = queue(&context.control, &context.admission);
    let claim_budget = context.budget();
    #[cfg(any(test, feature = "test-support"))]
    let claim_budget = match &context.claim_checkpoint {
        Some(observe) => claim_budget.fixture_observe_checks(observe.clone()),
        None => claim_budget,
    };
    let mut first_authority_withdrawn = false;
    #[cfg(any(test, feature = "test-support"))]
    if let Some(checkpoint) = &context.start_checkpoint {
        checkpoint(StartCheckpoint::BeforeClaim);
    }
    let claim = match &context.kind {
        _ if operation.is_err() => Err(LifecycleError::Stopped),
        StartKind::Active { recovery } => context
            .store
            .claim_active_app_start(
                &context.owner,
                &context.installation,
                &context.attempt,
                *recovery,
                claim_budget,
            )
            .map(Admitted::Restart)
            .map_err(LifecycleError::from),
        StartKind::First { request_id, .. } => context
            .store
            .claim_first_app_install(&context.owner, request_id, &context.attempt, claim_budget)
            .map(|value| Admitted::First {
                pending: Arc::new(value),
                active: None,
            })
            .map_err(|error| {
                first_authority_withdrawn = error == InstallOperationError::Stale;
                LifecycleError::from(error)
            }),
    };
    let mut admission = match claim {
        Ok(value) => value,
        Err(LifecycleError::CommitUnknown) => {
            let _ = context.store.fence_writer();
            if let StartKind::First { request_id, .. } = &context.kind {
                context.publisher.fence_handoff_storage_error(
                    &context.owner,
                    &context.installation,
                    request_id,
                    "install_claim_commit_unknown",
                );
            }
            return;
        }
        Err(error) => {
            if let StartKind::First { request_id, .. } = &context.kind {
                let receipt = match error {
                    LifecycleError::Deadline => Some(context.store.fail_app_install(
                        &context.owner,
                        request_id,
                        &context.deadline_failure(),
                        AppOperationBudget::from_supervisor(|| false),
                    )),
                    // A revoked signer or changed stage needs fresh verification and approval.
                    _ if first_authority_withdrawn => Some(context.store.cancel_first_app_install(
                        &context.owner,
                        request_id,
                        AppOperationBudget::from_supervisor(|| false),
                    )),
                    _ => None,
                };
                match receipt {
                    Some(Err(InstallOperationError::CommitUnknown)) => {
                        let _ = context.store.fence_writer();
                        context.publisher.fence_handoff_storage_error(
                            &context.owner,
                            &context.installation,
                            request_id,
                            "install_claim_receipt_commit_unknown",
                        );
                        return;
                    }
                    Some(Err(error)) => crate::logging::warn_with_fields(
                        "app.worker",
                        "Could not record the App install outcome after claim failed",
                        serde_json::json!({
                            "installation_id": context.installation,
                            "error": error.to_string(),
                        }),
                    ),
                    _ => {}
                }
            }
            // Release the handoff barrier owned by this request on confirmed
            // precommit exit even if no App writer slot is currently free.
            if let StartKind::First {
                request_id,
                replace: true,
                ..
            } = &context.kind
            {
                context.publisher.abort_handoff_precommit(
                    &context.owner,
                    &context.installation,
                    request_id,
                    "install_claim_failed",
                );
            }
            // The claim failed or was cancelled; no ActiveStartAdmission or
            // native process exists yet. A start stopped while queued for its
            // claim holds no App slot: it writes only if one is free now, and
            // never waits for one. Otherwise its entry keeps the pending stop,
            // which maintenance or shutdown persists under its own slot.
            let _slot = match operation {
                Ok(permit) => permit,
                Err(_) => match context.admission.clone().try_acquire_owned() {
                    Ok(permit) => permit,
                    Err(_) => return,
                },
            };
            let _ = manual_stop::persist(
                &context.store,
                &context.owner,
                &context.installation,
                &context.control,
                AppOperationBudget::from_supervisor(|| false),
            );
            return;
        }
    };
    drop(operation);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        serve(&context, &mut admission)
    }));
    // A failed row can be visible before this thread publishes completion.
    // Starts must join this owner instead of treating its entry as live.
    context.control.retiring.store(true, Ordering::Release);
    let uncertain = matches!(&outcome, Ok(Err(LifecycleError::CommitUnknown)));
    if uncertain {
        // Native owner/peer already dropped and reaped during error unwinding.
        // Fence the writer and wake held Opens with a typed storage error while
        // keeping generation admission fenced until restart recovery.
        let _ = context.store.fence_writer();
        if let StartKind::First { request_id, .. } = &context.kind {
            context.publisher.fence_handoff_storage_error(
                &context.owner,
                &context.installation,
                request_id,
                "install_commit_unknown",
            );
        }
        return;
    }
    let (phase, failure) = match outcome {
        Ok(Ok((exit, stopped_before_exit)))
            if is_planned_stop_exit(&exit, stopped_before_exit, context.control.stopped()) =>
        {
            (
                WorkerPhase::Stopped,
                exit.failure
                    .filter(|failure| {
                        *failure != chariox_app_runtime::worker_process::WorkerError::Cancelled
                    })
                    .map(|failure| failure.to_string()),
            )
        }
        Ok(Ok((exit, _))) => (
            WorkerPhase::Failed,
            Some(
                exit.failure
                    .filter(|failure| {
                        *failure != chariox_app_runtime::worker_process::WorkerError::Cancelled
                    })
                    .map(|failure| failure.to_string())
                    .unwrap_or_else(|| "app_worker_exited".into()),
            ),
        ),
        Ok(Err(_)) if context.control.stopped() => (WorkerPhase::Stopped, None),
        Ok(Err(LifecycleError::Deadline)) => {
            (WorkerPhase::Failed, Some(context.deadline_failure()))
        }
        Ok(Err(error)) => (WorkerPhase::Failed, Some(error.to_string())),
        Err(_) => (WorkerPhase::Failed, Some("app_lifecycle_supervisor".into())),
    };
    // Cleanup records must still be writable after the stop flag/revocation;
    // exact attempt CAS prevents a late old owner overwriting a replacement.
    if let Some(active) = admission.active() {
        let manual_requested = context.control.manual.load(Ordering::Acquire);
        let recorded = context.store.record_app_worker(
            active,
            phase,
            !manual_requested,
            failure.as_deref(),
            AppOperationBudget::from_supervisor(|| false),
        );
        if recorded.is_ok() && manual_requested {
            context.control.confirm_manual_stop();
        }
    } else if let Admitted::First { pending, .. } = admission {
        let result = context.store.finish_first_app_install(
            pending,
            context.control.stopped(),
            failure.as_deref().unwrap_or("app_install_cancelled"),
            AppOperationBudget::from_supervisor(|| false),
        );
        if matches!(result, Err(InstallOperationError::CommitUnknown)) {
            let _ = context.store.fence_writer();
            if let StartKind::First { request_id, .. } = &context.kind {
                context.publisher.fence_handoff_storage_error(
                    &context.owner,
                    &context.installation,
                    request_id,
                    "install_finish_commit_unknown",
                );
            }
        } else if let StartKind::First {
            request_id,
            replace: true,
            ..
        } = &context.kind
        {
            context.publisher.abort_handoff_precommit(
                &context.owner,
                &context.installation,
                request_id,
                failure.as_deref().unwrap_or("install_precommit_failed"),
            );
        }
    } else if let StartKind::First {
        request_id,
        replace: true,
        ..
    } = &context.kind
    {
        context.publisher.abort_handoff_precommit(
            &context.owner,
            &context.installation,
            request_id,
            failure.as_deref().unwrap_or("install_precommit_failed"),
        );
    }
}
fn is_planned_stop_exit(exit: &WorkerExit, stopped_before_exit: bool, stopped_now: bool) -> bool {
    if !stopped_now {
        return false;
    }
    if matches!(
        exit.failure,
        Some(
            chariox_app_runtime::worker_process::WorkerError::MemoryLimit
                | chariox_app_runtime::worker_process::WorkerError::ThreadLimit
                | chariox_app_runtime::worker_process::WorkerError::CpuLimit
                | chariox_app_runtime::worker_process::WorkerError::LogLimit
        )
    ) {
        return false;
    }
    if stopped_before_exit {
        return true;
    }
    if exit.code.is_some_and(|code| code != 0) {
        return false;
    }
    if exit
        .signal
        .is_some_and(|signal| !matches!(signal, libc::SIGTERM | libc::SIGINT | libc::SIGKILL))
    {
        return false;
    }
    // The worker closed its channel before this owner was marked stopped. Only
    // a clean exit or a service stop signal racing kernel shutdown counts as a
    // planned stop; an unsolicited crash such as SIGKILL stays Failed.
    exit.code == Some(0)
        || exit
            .signal
            .is_some_and(|signal| matches!(signal, libc::SIGTERM | libc::SIGINT))
}

fn serve(context: &Context, admission: &mut Admitted) -> Result<(WorkerExit, bool)> {
    // Claimed (the row shows Starting); one App prepares at a time. A stop
    // while queued records Stopped like a stop during preparation.
    let preparation = queue(&context.control, &context.preparation)?;
    let operation = queue(&context.control, &context.admission)?;
    let started = match admission {
        Admitted::Restart(active) => start::activate(context, active, preparation, operation)?,
        Admitted::First { pending, active } => {
            let (started, committed) =
                first_install::activate(context, pending.clone(), preparation, operation)?;
            *active = Some(committed);
            started
        }
    };
    let admission = admission.active().ok_or(LifecycleError::Authority)?;
    let owner = started.owner;
    context.control.retain_drain(owner.drain_handle());
    let handle = started.handle;
    let catalog = handle
        .lease(&context.owner)
        .map_err(|_| LifecycleError::Authority)?
        .catalog()
        .clone();
    let mut events = started.events;
    #[cfg(any(test, feature = "test-support"))]
    let _fixture_release = started.fixture_release;
    let (work, callback_settled) =
        notifications::serve(context, admission, &owner, handle, &mut events, catalog);
    if context.control.stopped()
        && !context.control.idle.load(Ordering::Acquire)
        && callback_settled
        && !owner.is_closed()
    {
        let _ = owner.drain_blocking();
    }
    let exit = owner
        .finish_blocking()
        .map_err(|_| LifecycleError::Supervisor)?;
    let outcome = work?;
    let stopped_before_exit = matches!(outcome, notifications::ServeOutcome::Stopped);
    Ok((exit, stopped_before_exit))
}

#[cfg(test)]
mod tests {
    use super::is_planned_stop_exit;
    use chariox_app_runtime::worker_process::{WorkerError, WorkerExit};

    fn exit(code: Option<i32>, signal: Option<i32>, failure: Option<WorkerError>) -> WorkerExit {
        WorkerExit {
            code,
            signal,
            failure,
            stdout_tail: Vec::new(),
            stderr_tail: Vec::new(),
        }
    }

    #[test]
    fn row_3148_is_planned_stop_exit_distinguishes_planned_nonzero_from_crash_and_limits() {
        // Planned stop where the worker exits non-zero (e.g. EPIPE/ECONNRESET on fd3 write)
        // must stay Stopped, never Failed.
        assert!(is_planned_stop_exit(&exit(Some(1), None, None), true, true));
        assert!(is_planned_stop_exit(
            &exit(Some(1), None, Some(WorkerError::Cancelled)),
            true,
            true
        ));
        // Resource limits stay Failed even during a planned stop.
        for limit in [
            WorkerError::MemoryLimit,
            WorkerError::ThreadLimit,
            WorkerError::CpuLimit,
            WorkerError::LogLimit,
        ] {
            assert!(
                !is_planned_stop_exit(&exit(Some(1), None, Some(limit)), true, true),
                "resource limit {limit:?} must stay Failed during planned stop"
            );
        }
        // Real crash just before a planned stop (stopped_before_exit == false) stays Failed.
        assert!(!is_planned_stop_exit(
            &exit(Some(1), None, None),
            false,
            true
        ));
        assert!(!is_planned_stop_exit(
            &exit(None, Some(libc::SIGKILL), None),
            false,
            true
        ));
        // Clean exit or service stop signal racing kernel shutdown counts as Stopped.
        assert!(is_planned_stop_exit(
            &exit(Some(0), None, None),
            false,
            true
        ));
        assert!(is_planned_stop_exit(
            &exit(None, Some(libc::SIGTERM), None),
            false,
            true
        ));
        // Any exit when nothing is stopping stays Failed.
        assert!(!is_planned_stop_exit(
            &exit(Some(0), None, None),
            false,
            false
        ));
    }
}
