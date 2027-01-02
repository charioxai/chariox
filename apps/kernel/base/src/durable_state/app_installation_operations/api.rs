//! Blocking calls retain their admission on the owning kernel task.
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
        let (response, receiver) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::AppInstallationOperation(Box::new(
                AppInstallationOperationRequest { command, response },
            )))
            .map_err(|_| InstallOperationError::Storage)?;
        crate::durable_state::await_writer_response(receiver)
            .map_err(|_| InstallOperationError::CommitUnknown)?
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
    /// Read the verified review of the generation this update replaced, even
    /// if a later update has already committed before notice delivery.
    pub fn previous_app_install_review(
        &self,
        owner: &str,
        token: &StageToken,
    ) -> Result<Option<serde_json::Value>> {
        use rusqlite::OptionalExtension;
        let connection = self
            .lock_connection("durable_state.previous_app_install_review")
            .map_err(|_| InstallOperationError::Storage)?;
        let generation =
            i64::try_from(token.base_generation).map_err(|_| InstallOperationError::Storage)?;
        let review: Option<String> = connection
            .query_row(
                "SELECT review_json FROM app_installation_operations
                 WHERE owner_id=?1 AND installation_id=?2 AND generation=?3
                 AND phase='committed' AND review_json IS NOT NULL LIMIT 1",
                rusqlite::params![owner, token.installation_id, generation],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| InstallOperationError::Storage)?;
        review
            .map(|json| serde_json::from_str(&json).map_err(|_| InstallOperationError::Storage))
            .transpose()
    }

    /// Metadata withdrawal is immediate; physical cleanup still waits for the
    /// owning worker/domain lease to be reaped by the lifecycle service.
    pub fn cancel_first_app_install(
        &self,
        owner: &str,
        request_id: &str,
        budget: AppOperationBudget,
    ) -> Result<InstallOperation> {
        match self.first_install(Command::Cancel {
            owner: owner.into(),
            request_id: request_id.into(),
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
