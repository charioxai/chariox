//! Blocking calls retain their admission on the owning kernel task.
use super::public_ops::PublicCommand;
use super::*;

impl DurableKernelStateStore {
    /// Replay acknowledgment goes through the writer barrier, not a potentially
    /// visible query snapshot of a concurrent uncertain COMMIT.
    pub fn replay_first_app_install(
        &self,
        owner: &str,
        request_id: &str,
        digest: &str,
        budget: AppOperationBudget,
    ) -> Result<InstallOperation> {
        match self.first_install(Command::Replay {
            owner: owner.into(),
            request_id: request_id.into(),
            digest: digest.into(),
            budget,
        })? {
            Reply::Operation(value) => Ok(value),
            _ => Err(InstallOperationError::Storage),
        }
    }
    pub fn first_install(&self, command: Command) -> Result<Reply> {
        let notifies_installations = matches!(
            &command,
            Command::Commit { .. }
                | Command::Cancel { .. }
                | Command::Finish { .. }
                | Command::Public(
                    PublicCommand::Fail { .. }
                        | PublicCommand::Decide {
                            accepted: false,
                            ..
                        }
                )
        );
        let (response, receiver) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::AppInstallationOperation(Box::new(
                AppInstallationOperationRequest { command, response },
            )))
            .map_err(|_| InstallOperationError::Storage)?;
        let reply = crate::durable_state::await_writer_response(receiver)
            .map_err(|_| InstallOperationError::CommitUnknown)??;
        if notifies_installations {
            self.kernel_resource_changes.notify();
        }
        Ok(reply)
    }
    pub fn begin_first_app_install(
        &self,
        owner: &str,
        request_id: &str,
        candidate: VerifiedInstallCandidate,
        budget: AppOperationBudget,
    ) -> Result<InstallOperation> {
        match self.first_install(Command::Begin {
            owner: owner.into(),
            request_id: request_id.into(),
            candidate,
            budget,
        })? {
            Reply::Operation(value) => Ok(value),
            _ => Err(InstallOperationError::Storage),
        }
    }
    pub fn claim_first_app_install(
        &self,
        owner: &str,
        request_id: &str,
        attempt: &str,
        budget: AppOperationBudget,
    ) -> Result<ApprovedFirstInstall> {
        match self.first_install(Command::Claim {
            owner: owner.into(),
            request_id: request_id.into(),
            attempt: attempt.into(),
            budget,
        })? {
            Reply::Approved(value) => Ok(value),
            _ => Err(InstallOperationError::Storage),
        }
    }
    pub fn verify_first_app_install(
        &self,
        admission: Arc<ApprovedFirstInstall>,
        budget: AppOperationBudget,
    ) -> Result<()> {
        self.first_install(Command::Verify { admission, budget })?;
        Ok(())
    }
    pub fn commit_first_app_install(
        &self,
        admission: Arc<ApprovedFirstInstall>,
        health: FirstInstallHealth,
        budget: AppOperationBudget,
    ) -> Result<FirstInstallCommitted> {
        match self.first_install(Command::Commit {
            admission,
            health,
            budget,
            #[cfg(any(test, feature = "test-support"))]
            fault: None,
        })? {
            Reply::Committed(value) => Ok(value),
            _ => Err(InstallOperationError::Storage),
        }
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture_commit_first_app_install(
        &self,
        admission: Arc<ApprovedFirstInstall>,
        health: FirstInstallHealth,
        budget: AppOperationBudget,
        fault: CommitTestFault,
    ) -> Result<FirstInstallCommitted> {
        match self.first_install(Command::Commit {
            admission,
            health,
            budget,
            fault: Some(fault),
        })? {
            Reply::Committed(value) => Ok(value),
            _ => Err(InstallOperationError::Storage),
        }
    }
    /// Retained lifecycle owner calls after native reap/broker drain. Cancellation
    /// cannot turn a committed receipt into an aborted generation or delete data.
    pub fn finish_first_app_install(
        &self,
        admission: Arc<ApprovedFirstInstall>,
        cancelled: bool,
        failure: &str,
        budget: AppOperationBudget,
    ) -> Result<()> {
        self.first_install(Command::Finish {
            admission,
            cancelled,
            failure: failure.into(),
            budget,
        })?;
        Ok(())
    }
    /// The latest attempt of an owner's install requests named `<prefix><attempt>`.
    pub fn latest_app_install_attempt(&self, owner: &str, prefix: &str) -> Result<Option<u32>> {
        let connection = self
            .lock_connection("durable_state.latest_app_install_attempt")
            .map_err(|_| InstallOperationError::Storage)?;
        store::latest_attempt(&connection, owner, prefix)
    }
    pub fn first_app_install_status(
        &self,
        owner: &str,
        request_id: &str,
    ) -> Result<InstallOperation> {
        let connection = self
            .lock_connection("durable_state.first_app_install_status")
            .map_err(|_| InstallOperationError::Storage)?;
        store::load(&connection, owner, request_id)?.ok_or(InstallOperationError::NotFound)
    }
    /// Metadata withdrawal is immediate; physical cleanup still waits for the
    /// owning worker/domain lease to be reaped by the lifecycle service.
    pub fn cancel_first_app_install(
        &self,
        owner: &str,
        request_id: &str,
        budget: AppOperationBudget,
    ) -> Result<InstallOperation> {
        self.cancel_app_install(owner, request_id, false, budget)
    }
    /// A person or an agent stopped this install: a yes given to it before goes with it, and the
    /// kernel does not try the same update again without asking.
    pub fn cancel_app_install_as_asked(
        &self,
        owner: &str,
        request_id: &str,
        budget: AppOperationBudget,
    ) -> Result<InstallOperation> {
        self.cancel_app_install(owner, request_id, true, budget)
    }
    fn cancel_app_install(
        &self,
        owner: &str,
        request_id: &str,
        as_asked: bool,
        budget: AppOperationBudget,
    ) -> Result<InstallOperation> {
        match self.first_install(Command::Cancel {
            owner: owner.into(),
            request_id: request_id.into(),
            as_asked,
            budget,
        })? {
            Reply::Operation(value) => Ok(value),
            _ => Err(InstallOperationError::Storage),
        }
    }
    pub fn first_app_install_recovery_candidates(
        &self,
        after: Option<(&str, &str)>,
    ) -> Result<Vec<(String, String)>> {
        let connection = self
            .lock_connection("durable_state.first_app_install_recovery")
            .map_err(|_| InstallOperationError::Storage)?;
        store::candidates(&connection, after)
    }
}
