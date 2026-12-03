//! First installs and local updates reuse the exact process/peer owner, limits
//! and publisher used by restart. This module cannot enroll keys or
//! manufacture capability consent.
use super::*;

impl AppLifecycleService {
    /// Internal post-approval entry. The writer still resolves the existing
    /// approved staged decision; this call's arguments confer no authority.
    pub(crate) fn start_first_blocking(
        &self,
        owner: &str,
        request_id: &str,
        runtime: Handle,
    ) -> Result<StartDisposition> {
        let operation = self.0.store.first_app_install_status(owner, request_id)?;
        match operation.phase {
            InstallPhase::Preparing => Err(LifecycleError::Busy),
            InstallPhase::Committed => {
                self.start(owner, &operation.token.installation_id, true, runtime)
            }
            InstallPhase::AwaitingApproval | InstallPhase::Starting => {
                if operation.token.base_generation > 0 {
                    match self.0.publisher.check_update_prequiescence(
                        owner,
                        &operation.token.installation_id,
                        request_id,
                        operation.token.generation,
                    ) {
                        Ok(true) => {}
                        Ok(false) => return Err(LifecycleError::Busy),
                        Err(()) => return Err(LifecycleError::Storage),
                    }
                }
                let result = self.start_kind(
                    owner,
                    &operation.token.installation_id,
                    StartKind::First {
                        request_id: request_id.into(),
                        replace: operation.token.base_generation > 0,
                    },
                    runtime,
                );
                if result == Err(LifecycleError::Notification) {
                    // A failed old-worker preparation refuses this precommit
                    // operation. Nothing has fenced or snapshotted App data.
                    if let Err(error) = self.0.store.fail_app_install(
                        owner,
                        request_id,
                        "app_lifecycle_notification",
                        AppOperationBudget::from_supervisor(|| false),
                    ) {
                        if error == InstallOperationError::CommitUnknown {
                            let _ = self.0.store.fence_writer();
                            self.0.publisher.fence_handoff_storage_error(
                                owner,
                                &operation.token.installation_id,
                                request_id,
                                "install_notification_fail_commit_unknown",
                            );
                        }
                        return Err(error.into());
                    }
                }
                result
            }
            InstallPhase::Cancelled | InstallPhase::Failed => Err(LifecycleError::Authority),
        }
    }
}

pub(super) fn activate(
    context: &owner::Context,
    admission: Arc<ApprovedFirstInstall>,
    preparation: OwnedSemaphorePermit,
    operation: OwnedSemaphorePermit,
) -> Result<(start::Started, ActiveStartAdmission)> {
    let _preparation = preparation;
    let _operation = operation;
    context.control.enter(Step::Prepare);
    let prepare = context.budget();
    let registered = start::register(
        context,
        admission.binding(),
        admission.trust(),
        &prepare,
        || {
            context
                .store
                .verify_first_app_install(admission.clone(), prepare.fork(|| false))
                .map_err(Into::into)
        },
    )?;
    let mut healthy = registered
        .registered
        .check_local_health_blocking()
        .map_err(|_| LifecycleError::Health)?;
    // Compiling, spawning and readiness have their own bounds. A first compile
    // of a large App can outlast the whole budget, which must still cover the
    // commit that follows a healthy worker.
    context.control.enter(Step::Commit);
    let commit = context.budget();
    commit.check()?;
    let report = healthy.take_health().map_err(|_| LifecycleError::Health)?;
    #[cfg(test)]
    if context
        .fixture
        .as_ref()
        .is_some_and(|fixture| fixture.fail_commit_unknown)
    {
        return Err(LifecycleError::CommitUnknown);
    }
    let committed =
        context
            .store
            .commit_first_app_install(admission, report, commit.fork(|| false))?;
    let request_id = match &context.kind {
        StartKind::First { request_id, .. } => Some(request_id.as_str()),
        StartKind::Active { .. } => None,
    };
    context.publisher.finalize_handoff_commit(
        &context.owner,
        &context.installation,
        committed.active.binding().token().generation,
        request_id,
    );
    #[cfg(test)]
    if context
        .fixture
        .as_ref()
        .is_some_and(|fixture| fixture.stop_after_commit)
    {
        // Dropping `healthy` reaps the new worker unactivated, as a stop would.
        return Err(LifecycleError::Stopped);
    }
    let (owner, handle) = healthy
        .activate_blocking(committed.activation)
        .map_err(|_| LifecycleError::Registration)?;
    Ok((
        start::Started {
            owner,
            handle,
            events: registered.events,
            #[cfg(test)]
            fixture_release: registered.fixture_release,
        },
        committed.active,
    ))
}
