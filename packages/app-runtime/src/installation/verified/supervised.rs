//! Transaction composition for supervised installs and local updates. The
//! kernel owns approvals and actual worker health; these functions never
//! attest either. Every transition is fenced by `current_update`: the stage's
//! base is the installation's current generation and it is still pending.
use super::*;
use crate::installation::{
    clear_pending, save_update, CapabilityApproval, CapabilityDecision, UpdatePhase,
};

impl VerifiedInstallCandidate {
    /// Initial stage and caller's operation receipt MUST commit together. No
    /// installation remains if the surrounding transaction is rolled back.
    pub fn stage_first_in(
        &self,
        tx: &Transaction<'_>,
        owner: &str,
        installation: &str,
        now_ms: u64,
    ) -> Result<UpdateRecord> {
        if self.release.publisher_id == chariox_app_package::v2::DEV_PUBLISHER_ID {
            return Err(VerifiedStageError::SignerMismatch);
        }
        self.trust.require_current(tx, owner)?;
        create_installation(tx, installation, &self.release.app_id, owner)?;
        self.stage_supervised_in(tx, owner, installation, 0, now_ms)
    }

    /// Retries a first release install inside the owner's unfinished
    /// `generation == 0` installation entry instead of creating a duplicate row.
    pub fn stage_retry_first_in(
        &self,
        tx: &Transaction<'_>,
        owner: &str,
        installation: &str,
        now_ms: u64,
    ) -> Result<UpdateRecord> {
        if self.release.publisher_id == chariox_app_package::v2::DEV_PUBLISHER_ID {
            return Err(VerifiedStageError::SignerMismatch);
        }
        self.trust.require_current(tx, owner)?;
        let current = load_installation(tx, installation)?;
        if current.owner_id != owner {
            return Err(InstallationError::NotFound.into());
        }
        if current.channel != crate::installation::channel::InstallationChannel::Release
            || current.app_id != self.release.app_id
            || current.generation != 0
            || current.active.is_some()
            || current.retained.is_some()
            || current.pending_generation.is_some()
        {
            return Err(InstallationError::Conflict.into());
        }
        self.stage_supervised_in(tx, owner, installation, 0, now_ms)
    }

    /// First dev generation shares staging, migrations and commit with release installs.
    pub fn stage_dev_first_in(
        &self,
        tx: &Transaction<'_>,
        owner: &str,
        installation: &str,
        room: &str,
        now_ms: u64,
    ) -> Result<UpdateRecord> {
        identifier(room)?;
        if self.release.publisher_id != chariox_app_package::v2::DEV_PUBLISHER_ID {
            return Err(VerifiedStageError::SignerMismatch);
        }
        self.trust.require_current(tx, owner)?;
        let exists: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM app_installations WHERE owner_id=?1 AND app_id=?2 AND channel='dev' AND dev_room_id=?3 AND (active_json IS NOT NULL OR retained_json IS NOT NULL OR pending_generation IS NOT NULL))", params![owner,self.release.app_id,room], |r| r.get(0))?;
        if exists {
            return Err(InstallationError::Conflict.into());
        }
        create_installation(tx, installation, &self.release.app_id, owner)?;
        tx.execute(
            "UPDATE app_installations SET channel='dev', dev_room_id=?1 WHERE installation_id=?2",
            params![room, installation],
        )?;
        self.stage_supervised_in(tx, owner, installation, 0, now_ms)
    }

    /// A local replacement of the owner's active installation, or a reinstall
    /// of an uninstalled one whose data was kept. A release with a newer data
    /// schema migrates the data during the update (its package declares every
    /// step from 0); data is never migrated down.
    pub fn stage_update_in(
        &self,
        tx: &Transaction<'_>,
        owner: &str,
        installation: &str,
        expected_generation: u64,
        now_ms: u64,
    ) -> Result<UpdateRecord> {
        self.trust.require_current(tx, owner)?;
        let current = load_installation(tx, installation)?;
        if (current.channel == crate::installation::channel::InstallationChannel::Dev)
            != (self.release.publisher_id == chariox_app_package::v2::DEV_PUBLISHER_ID)
        {
            return Err(VerifiedStageError::SignerMismatch);
        }
        if current.owner_id != owner {
            return Err(InstallationError::NotFound.into());
        }
        let data = current.data_release().ok_or(InstallationError::Inactive)?;
        if current.channel == crate::installation::channel::InstallationChannel::Release
            && self.release.version == data.release.version
        {
            crate::installation::channel::check_immutable_version(
                &self.release.app_id,
                &self.release.version,
                Some(&data.release.package_digest),
                &self.release.package_digest,
            )
            .map_err(|_| InstallationError::Invalid("immutable release version"))?;
        }
        if self.release.schema_version < data.release.schema_version {
            return Err(InstallationError::Invalid("data schema downgrade").into());
        }
        self.stage_supervised_in(tx, owner, installation, expected_generation, now_ms)
    }

    fn stage_supervised_in(
        &self,
        tx: &Transaction<'_>,
        owner: &str,
        installation: &str,
        expected_generation: u64,
        now_ms: u64,
    ) -> Result<UpdateRecord> {
        immutable_version(tx, owner, &self.release)?;
        let record = stage_release(
            tx,
            installation,
            expected_generation,
            self.release.clone(),
            now_ms,
        )?;
        save_binding(tx, owner, &record, &self.trust)?;
        tx.execute("INSERT INTO app_installation_authority(installation_id,generation,authority_json) VALUES(?1,?2,?3)",
            params![installation, sql_generation(record.token.generation)?, serde_json::to_string(&self.authority).map_err(|_| VerifiedStageError::Metadata)?])?;
        tx.execute(
            "INSERT INTO app_installation_supervised_stages(installation_id,generation)
             VALUES(?1,?2)",
            params![installation, sql_generation(record.token.generation)?],
        )?;
        Ok(record)
    }
}

impl StageTrustBinding {
    /// An immutable snapshot, not admission. Every mutation must repeat the
    /// signer/current-stage check inside its committing writer transaction.
    pub fn staged_in(tx: &Transaction<'_>, owner: &str, token: &StageToken) -> Result<Self> {
        load_binding(tx, owner, token)
    }

    fn require_supervised(&self, tx: &Transaction<'_>) -> Result<()> {
        let supervised: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM app_installation_supervised_stages
             WHERE installation_id=?1 AND generation=?2)",
            params![
                self.token.installation_id,
                sql_generation(self.token.generation)?
            ],
            |row| row.get(0),
        )?;
        if !supervised {
            return Err(InstallationError::InvalidTransition.into());
        }
        Ok(())
    }

    pub fn review_in(
        &self,
        tx: &Transaction<'_>,
        owner: &str,
        trust: &TrustedPublisherSnapshot,
    ) -> Result<UpdateRecord> {
        self.require_supervised(tx)?;
        self.require_current(tx, owner, trust)?;
        current_update(tx, &self.token).map_err(Into::into)
    }
    /// Trusted kernel decision, fenced inside its original committing transaction.
    pub fn decide_in(
        &self,
        tx: &Transaction<'_>,
        owner: &str,
        trust: &TrustedPublisherSnapshot,
        decision: CapabilityDecision,
        now_ms: u64,
    ) -> Result<UpdateRecord> {
        self.review_in(tx, owner, trust)?;
        crate::installation::decide_generation(tx, &self.token, decision, now_ms)
            .map_err(Into::into)
    }

    /// Reads the existing approval; no caller can supply an approval boolean.
    /// The caller passes an enrollment snapshot, which is rechecked in this tx.
    pub fn require_approved_in(
        &self,
        tx: &Transaction<'_>,
        owner: &str,
        trust: &TrustedPublisherSnapshot,
    ) -> Result<CapabilityApproval> {
        let record = self.review_in(tx, owner, trust)?;
        if !matches!(record.phase, UpdatePhase::Staged | UpdatePhase::Quiescing) {
            return Err(InstallationError::InvalidTransition.into());
        }
        match record.decision {
            CapabilityDecision::Approved { approval } => Ok(approval),
            _ => Err(InstallationError::ApprovalRequired.into()),
        }
    }

    /// Fences admission to the installation (for an update, the old
    /// generation too); the caller stops its worker. Health has not run yet.
    pub fn quiesce_in(
        &self,
        tx: &Transaction<'_>,
        owner: &str,
        trust: &TrustedPublisherSnapshot,
        now_ms: u64,
    ) -> Result<CapabilityApproval> {
        let approval = self.require_approved_in(tx, owner, trust)?;
        let mut record = current_update(tx, &self.token)?;
        // Admission pauses in this transaction, so the snapshot is consistent.
        let data = load_installation(tx, &self.token.installation_id)?
            .data_release()
            .map(|data| data.release.schema_version);
        if let Some(from) = data.filter(|from| *from != record.release.schema_version) {
            crate::managed_state::migration::begin_in(
                tx,
                &self.token.installation_id,
                self.token.generation,
                from,
                record.release.schema_version,
            )?;
        }
        record.phase = UpdatePhase::Quiescing;
        record.updated_at_ms = now_ms;
        tx.execute(
            "UPDATE app_installations SET admission_paused=1 WHERE installation_id=?1",
            [&self.token.installation_id],
        )?;
        save_update(tx, &record)?;
        Ok(approval)
    }

    /// The kernel must hold the exact supervised worker's local health proof.
    /// This joins preparation, signer/approval fencing and activation into the
    /// SAME transaction as the kernel's durable operation/worker-health record.
    pub fn commit_in(
        &self,
        tx: &Transaction<'_>,
        owner: &str,
        trust: &TrustedPublisherSnapshot,
        approval: &CapabilityApproval,
        now_ms: u64,
    ) -> Result<ActiveGeneration> {
        if self.require_approved_in(tx, owner, trust)? != *approval {
            return Err(InstallationError::ApprovalRequired.into());
        }
        let mut record = current_update(tx, &self.token)?;
        if record.phase != UpdatePhase::Quiescing {
            return Err(InstallationError::InvalidTransition.into());
        }
        record.phase = UpdatePhase::Prepared;
        record.updated_at_ms = now_ms;
        save_update(tx, &record)?;
        immutable_version(tx, owner, &record.release)?;
        if record.release.publisher_id != chariox_app_package::v2::DEV_PUBLISHER_ID {
            tx.execute("INSERT INTO app_release_versions(owner_id,publisher_id,app_id,version,package_digest) VALUES(?1,?2,?3,?4,?5) ON CONFLICT DO NOTHING", params![owner,record.release.publisher_id,record.release.app_id,record.release.version,record.release.package_digest])?;
        }
        commit_generation(tx, &self.token, now_ms).map_err(Into::into)
    }

    /// Cancels only a still-pending generation; an update's base generation
    /// stays active and admission reopens. A committed generation is never
    /// silently rolled back, even when the worker failed before publish.
    pub fn abort_in(
        &self,
        tx: &Transaction<'_>,
        owner: &str,
        reason: &str,
        now_ms: u64,
    ) -> Result<()> {
        if reason.is_empty()
            || reason.len() > 96
            || !reason
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(InstallationError::InvalidTransition.into());
        }
        self.require_supervised(tx)?;
        self.require_binding(tx, owner)?;
        let stored = load_update(tx, &self.token.installation_id, self.token.generation)?;
        if stored.token == self.token && stored.phase == UpdatePhase::Aborted {
            let installation = load_installation(tx, &self.token.installation_id)?;
            if installation.pending_generation != Some(self.token.generation) {
                // A capability decline or an uninstall already aborted this
                // stage. Preserve that reason while the operation receipt is
                // terminalized in this surrounding transaction.
                return Ok(());
            }
        }
        let mut record = current_update(tx, &self.token)?;
        record.phase = UpdatePhase::Aborted;
        record.abort_reason = Some(reason.into());
        record.updated_at_ms = now_ms;
        clear_pending(tx, &self.token)?;
        save_update(tx, &record)?;
        Ok(())
    }
}

fn immutable_version(tx: &Transaction<'_>, owner: &str, release: &ReleaseMetadata) -> Result<()> {
    if release.publisher_id == chariox_app_package::v2::DEV_PUBLISHER_ID {
        return Ok(());
    }
    let known: Option<String> = tx.query_row("SELECT package_digest FROM app_release_versions WHERE owner_id=?1 AND publisher_id=?2 AND app_id=?3 AND version=?4", params![owner,release.publisher_id,release.app_id,release.version], |r| r.get(0)).optional()?;
    crate::installation::channel::check_immutable_version(
        &release.app_id,
        &release.version,
        known.as_deref(),
        &release.package_digest,
    )
    .map_err(|_| InstallationError::Invalid("immutable release version"))?;
    Ok(())
}
