// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Durable ownership before slow preparation and exact human decision fencing.
#[cfg(test)]
mod tests;
use super::{store::*, *};
use chariox_app_runtime::{
    installation::{
        activation::ApprovalRequirement, CapabilityDecision, InstallationError,
        InstallationRegistry, VerifiedStageError,
    },
    publisher_trust::PublisherTrustRegistry,
};
use rusqlite::{params, OptionalExtension, TransactionBehavior};

pub struct InstallApprovalChallenge {
    owner: String,
    request_id: String,
    interaction_id: String,
    binding: StageTrustBinding,
    trust: TrustedPublisherSnapshot,
    capabilities_digest: String,
    review: serde_json::Value,
    reinstall: bool,
    /// The deployment a copy installation serves, named in its prompt.
    #[cfg(any(test, feature = "test-support"))]
    deployment_id: Option<String>,
}
impl InstallApprovalChallenge {
    #[cfg(any(test, feature = "test-support"))]
    pub fn deployment_id(&self) -> Option<&str> {
        self.deployment_id.as_deref()
    }
    pub fn installation_id(&self) -> &str {
        &self.binding.token().installation_id
    }
    /// A local update of an installed App rather than a first install.
    pub fn is_update(&self) -> bool {
        self.binding.token().base_generation > 0
    }
    /// An update of an uninstalled installation into its kept data.
    pub fn is_reinstall(&self) -> bool {
        self.reinstall
    }
    pub fn interaction_id(&self) -> &str {
        &self.interaction_id
    }
    /// The operation a client reads for the outcome after the owner approves.
    pub fn request_id(&self) -> &str {
        &self.request_id
    }
    pub fn review(&self) -> &serde_json::Value {
        &self.review
    }
    /// The rights an update adds, one plain line each; empty for a first install or a reinstall.
    pub fn new_rights(&self) -> Vec<String> {
        new_rights_of(&self.review)
    }
}
/// The review field with the lines of [`InstallApprovalChallenge::new_rights`].
const NEW_RIGHTS: &str = "newRights";
pub fn new_rights_of(review: &serde_json::Value) -> Vec<String> {
    review[NEW_RIGHTS]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|line| line.as_str().map(str::to_owned))
        .collect()
}
/// An update the owner is asked about because it adds rights and nobody who may say yes to them
/// began it: the kernel itself, or an agent in a turn a guest wrote in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppUpdateQuestion {
    pub installation_id: String,
    pub request_id: String,
    pub app_id: String,
    pub version: String,
    pub package_digest: String,
    /// Still waiting for the answer; otherwise the owner said "Not now".
    pub open: bool,
    /// The question's interaction while it is open.
    pub interaction_id: Option<String>,
    pub new_rights: Vec<String>,
}
#[allow(
    clippy::large_enum_variant,
    reason = "Preserve the existing InstallReviewDisposition typed actor payload layout"
)]
pub enum InstallReviewDisposition {
    Prompt(InstallApprovalChallenge),
    Approved,
    Terminal,
}
#[allow(
    clippy::large_enum_variant,
    reason = "Preserve the existing PublicCommand typed actor payload layout"
)]
pub enum PublicCommand {
    Reserve {
        owner: String,
        request_id: String,
        input: InstallInput,
        digest: String,
        budget: AppOperationBudget,
    },
    Prepared {
        owner: String,
        request_id: String,
        candidate: VerifiedInstallCandidate,
        budget: AppOperationBudget,
    },
    Arm {
        owner: String,
        request_id: String,
        interaction_id: String,
        budget: AppOperationBudget,
    },
    Decide {
        challenge: Arc<InstallApprovalChallenge>,
        accepted: bool,
        budget: AppOperationBudget,
    },
    Fail {
        owner: String,
        request_id: String,
        code: String,
        budget: AppOperationBudget,
    },
}
impl DurableKernelStateStore {
    pub fn replay_public_app_install(
        &self,
        owner: &str,
        request_id: &str,
        budget: AppOperationBudget,
    ) -> Result<InstallOperation> {
        let prior = self.first_app_install_status(owner, request_id)?;
        self.replay_first_app_install(owner, request_id, &prior.package_digest, budget)
    }

    pub fn reserve_app_install(
        &self,
        owner: &str,
        request_id: &str,
        input: InstallInput,
        digest: &str,
        budget: AppOperationBudget,
    ) -> Result<InstallOperation> {
        self.public_install(PublicCommand::Reserve {
            owner: owner.into(),
            request_id: request_id.into(),
            input,
            digest: digest.into(),
            budget,
        })
    }
    pub fn complete_app_install_preparation(
        &self,
        owner: &str,
        request_id: &str,
        candidate: VerifiedInstallCandidate,
        budget: AppOperationBudget,
    ) -> Result<InstallOperation> {
        self.public_install(PublicCommand::Prepared {
            owner: owner.into(),
            request_id: request_id.into(),
            candidate,
            budget,
        })
    }
    pub fn arm_app_install_review(
        &self,
        owner: &str,
        request_id: &str,
        interaction_id: &str,
        budget: AppOperationBudget,
    ) -> Result<InstallReviewDisposition> {
        match self.first_install(Command::Public(PublicCommand::Arm {
            owner: owner.into(),
            request_id: request_id.into(),
            interaction_id: interaction_id.into(),
            budget,
        }))? {
            Reply::Review(value) => Ok(value),
            _ => Err(InstallOperationError::Storage),
        }
    }
    /// Caller consumes the authenticated generic interaction result. The approval itself never expires; the
    /// budget bounds only this decision, from the moment the owner answered, and carries its cancellation.
    pub fn decide_app_install(
        &self,
        challenge: Arc<InstallApprovalChallenge>,
        accepted: bool,
        budget: AppOperationBudget,
    ) -> Result<InstallOperation> {
        self.public_install(PublicCommand::Decide {
            challenge,
            accepted,
            budget,
        })
    }
    pub fn fail_app_install(
        &self,
        owner: &str,
        request_id: &str,
        code: &str,
        budget: AppOperationBudget,
    ) -> Result<InstallOperation> {
        self.public_install(PublicCommand::Fail {
            owner: owner.into(),
            request_id: request_id.into(),
            code: code.into(),
            budget,
        })
    }
    fn public_install(&self, command: PublicCommand) -> Result<InstallOperation> {
        match self.first_install(Command::Public(command))? {
            Reply::Operation(value) => Ok(value),
            _ => Err(InstallOperationError::Storage),
        }
    }
    pub fn pending_public_app_installs(
        &self,
        after: Option<(&str, &str)>,
    ) -> Result<Vec<(String, String)>> {
        let connection = self
            .lock_connection("durable_state.pending_app_installs")
            .map_err(|_| InstallOperationError::Storage)?;
        let mut statement = sql(connection.prepare(
            "SELECT owner_id,request_id FROM app_installation_operations
            WHERE session_id IS NOT NULL AND phase IN ('preparing','approval','starting')
            AND (?1 IS NULL OR (owner_id,request_id)>(?1,?2)) ORDER BY owner_id,request_id LIMIT 8",
        ))?;
        let rows = sql(statement
            .query_map(params![after.map(|v| v.0), after.map(|v| v.1)], |r| {
                Ok((r.get(0)?, r.get(1)?))
            }))?;
        sql(rows.collect())
    }

    /// The owner's installations with an install or update that has begun and not ended, from the
    /// moment it is reserved: the installation itself shows it only once the release is staged.
    pub fn installations_with_unfinished_operations(
        &self,
        owner: &str,
    ) -> Result<std::collections::BTreeSet<String>> {
        let connection = self
            .lock_connection("durable_state.installations_with_unfinished_operations")
            .map_err(|_| InstallOperationError::Storage)?;
        let mut statement = sql(connection.prepare(
            "SELECT installation_id FROM app_installation_operations
             WHERE owner_id=?1 AND phase IN ('preparing','approval','starting')",
        ))?;
        let rows = sql(statement.query_map([owner], |r| r.get(0)))?;
        sql(rows.collect())
    }

    /// The owner's questions about updates that add rights: the open ones, and those
    /// answered "Not now", oldest first. A question withdrawn for a newer version is neither.
    pub fn app_update_questions(&self, owner: &str) -> Result<Vec<AppUpdateQuestion>> {
        let connection = self
            .lock_connection("durable_state.app_update_questions")
            .map_err(|_| InstallOperationError::Storage)?;
        let mut statement = sql(connection.prepare(
            "SELECT installation_id,request_id,package_digest,interaction_id,review_json
             FROM app_installation_operations
             WHERE owner_id=?1 AND review_json IS NOT NULL
             AND ((phase='approval' AND interaction_id IS NOT NULL) OR (phase='cancelled' AND failure IS NULL))
             AND json_extract(input_json,'$.asks_owner')=1 AND json_extract(input_json,'$.update') IS NOT NULL
             ORDER BY created_ms,request_id",
        ))?;
        let rows = sql(statement.query_map([owner], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
            ))
        }))?;
        sql(rows.collect::<rusqlite::Result<Vec<_>>>())?
            .into_iter()
            .map(
                |(installation_id, request_id, package_digest, interaction_id, review)| {
                    let review: serde_json::Value = serde_json::from_str(&review)
                        .map_err(|_| InstallOperationError::Storage)?;
                    let text = |key: &str| review[key].as_str().unwrap_or_default().to_owned();
                    Ok(AppUpdateQuestion {
                        installation_id,
                        request_id,
                        app_id: text("appId"),
                        version: text("version"),
                        package_digest,
                        open: interaction_id.is_some(),
                        interaction_id,
                        new_rights: new_rights_of(&review),
                    })
                },
            )
            .collect()
    }

    /// Acquisition origin of the latest committed install/update operation for
    /// `installation_id`, when recorded. Built-in bootstrap operations resolve
    /// to `Library` so Store auto-updates cover Store and built-in Release Apps
    /// while leaving file-installed (`LocalFile`) and dev Apps alone.
    pub fn latest_committed_app_install_source(
        &self,
        owner: &str,
        installation_id: &str,
    ) -> Option<chariox_app_runtime::installation::channel::AcquisitionSource> {
        let connection = self
            .lock_connection("durable_state.latest_committed_app_install_source")
            .ok()?;
        let row: Option<(String, Option<String>)> = connection
            .query_row(
                "SELECT request_id, input_json FROM app_installation_operations
                 WHERE owner_id = ?1 AND installation_id = ?2 AND phase = 'committed'
                 ORDER BY generation DESC, updated_ms DESC
                 LIMIT 1",
                params![owner, installation_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()?;
        let (request_id, recorded_input) = row?;
        match recorded_input {
            Some(json) => {
                let input = serde_json::from_str::<InstallInput>(&json).ok()?;
                // Internal built-in upgrade path sets session_id = "builtin" (never reachable
                // through caller-supplied BeginAppInstall/BeginAppUpdate, which require a real
                // session membership). Never override an ordinary LocalFile record by request_id.
                if input.session_id == "builtin" && request_id.starts_with("builtin-") {
                    return Some(
                        chariox_app_runtime::installation::channel::AcquisitionSource::Library,
                    );
                }
                Some(input.source)
            }
            None => {
                // Genuine built-in bootstrap (`begin_first_app_install`) stores no input_json.
                if request_id.starts_with("builtin-") {
                    Some(chariox_app_runtime::installation::channel::AcquisitionSource::Library)
                } else {
                    None
                }
            }
        }
    }
}
/// The capabilities digest of the installation's active release.
fn active_capabilities(
    tx: &rusqlite::Transaction<'_>,
    installation: &str,
) -> Result<Option<String>> {
    let active: Option<String> = sql(tx.query_row(
        "SELECT active_json FROM app_installations WHERE installation_id=?1",
        [installation],
        |r| r.get(0),
    ))?;
    active
        .map(|json| {
            serde_json::from_str::<chariox_app_runtime::installation::ActiveGeneration>(&json)
                .map(|active| active.release.capabilities_digest)
                .map_err(|_| InstallOperationError::Storage)
        })
        .transpose()
}
/// An update targets the owner's installation at its current generation, with
/// no other unfinished install or update operation. The installation is active,
/// or uninstalled with its data kept: then the update is a reinstall.
fn require_updatable(
    tx: &rusqlite::Transaction<'_>,
    owner: &str,
    target: &UpdateTarget,
) -> Result<()> {
    identity(&target.installation_id)?;
    let row: Option<(String, i64, bool, bool)> = sql(tx
        .query_row(
            "SELECT owner_id,generation,pending_generation IS NOT NULL,
                active_json IS NOT NULL OR retained_json IS NOT NULL
             FROM app_installations WHERE installation_id=?1",
            [&target.installation_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional())?;
    let Some((installed_by, generation, pending, has_data)) = row else {
        return Err(InstallOperationError::NotFound);
    };
    if installed_by != owner {
        return Err(InstallOperationError::NotFound);
    }
    let unfinished: bool = sql(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM app_installation_operations WHERE installation_id=?1
         AND phase IN ('preparing','approval','starting'))",
        [&target.installation_id],
        |r| r.get(0),
    ))?;
    if !has_data || pending || unfinished || generation != target.expected_generation as i64 {
        return Err(InstallOperationError::Conflict);
    }
    Ok(())
}
/// A plain install of an App whose uninstalled installation kept its data is
/// that installation's reinstall: one installation per App and owner. Returns
/// whether the operation now targets the kept installation.
fn reattach_kept_installation(
    tx: &rusqlite::Transaction<'_>,
    owner: &str,
    request_id: &str,
    release: &chariox_app_runtime::installation::ReleaseMetadata,
) -> Result<bool> {
    let kept: Option<(String, i64, String)> = sql(tx
        .query_row(
            "SELECT installation_id,generation,json_extract(retained_json,'$.release.publisher_id')
             FROM app_installations
             WHERE owner_id=?1 AND app_id=?2 AND channel='release'
               AND active_json IS NULL AND retained_json IS NOT NULL
               AND pending_generation IS NULL",
            params![owner, release.app_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional())?;
    let Some((installation, generation, publisher)) = kept else {
        return Ok(false);
    };
    if publisher != release.publisher_id {
        return Err(InstallOperationError::PublisherConflict);
    }
    sql(tx.execute(
        "UPDATE app_installation_operations SET installation_id=?1,base_generation=?2,generation=0
         WHERE owner_id=?3 AND request_id=?4",
        params![installation, generation, owner, request_id],
    ))?;
    Ok(true)
}
fn commit(
    tx: rusqlite::Transaction<'_>,
    budget: &AppOperationBudget,
    operation: InstallOperation,
) -> Result<Reply> {
    limit(budget)?;
    tx.commit().map_err(commit_failed)?;
    Ok(Reply::Operation(operation))
}
pub fn apply(connection: &mut Connection, command: PublicCommand) -> Result<Reply> {
    match command {
        PublicCommand::Reserve {
            owner,
            request_id,
            input,
            digest,
            budget,
        } => {
            identity(&owner)?;
            identity(&request_id)?;
            let roomless_library = input.session_id.is_empty()
                && input.source
                    == chariox_app_runtime::installation::channel::AcquisitionSource::Library;
            if !roomless_library {
                identity(&input.session_id)?;
            }
            let source_valid = match &input.deployment {
                // A deployment copy installs a stored release; it updates
                // only an installation of its own deployment (below).
                Some(deployment) => {
                    identity(&deployment.consent)?;
                    identity(&deployment.deployment_id)?;
                    input.upload_handle.is_empty()
                }
                None => {
                    input.upload_handle.len() == 71 && input.upload_handle.starts_with("upload_")
                }
            };
            let dev = input.source
                == chariox_app_runtime::installation::channel::AcquisitionSource::DevPush;
            if dev != input.expected_upload_digest.is_some()
                || (dev && input.expected_upload_digest.as_deref() != Some(&digest))
            {
                return Err(InstallOperationError::Invalid);
            }
            if !source_valid
                || digest.len() != 71
                || !digest.strip_prefix("sha256:").is_some_and(|v| {
                    v.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                })
            {
                return Err(InstallOperationError::Invalid);
            }
            limit(&budget)?;
            let tx = sql(connection.transaction_with_behavior(TransactionBehavior::Immediate))?;
            if let Some(old) = load(&tx, &owner, &request_id)? {
                if old
                    .input
                    .as_ref()
                    .and_then(|input| input.expected_upload_digest.as_deref())
                    .unwrap_or(&old.package_digest)
                    != digest
                    || old.input.as_ref() != Some(&input)
                {
                    return Err(InstallOperationError::Conflict);
                }
                sql(tx.execute("UPDATE app_installation_operations SET updated_ms=?1 WHERE owner_id=?2 AND request_id=?3",params![now()?,owner,request_id]))?;
                return commit(tx, &budget, old);
            }
            admit(&tx, &owner, input.asks_owner && input.update.is_some())?;
            let (id, base, generation) = match &input.update {
                None => (format!("app_{:032x}", rand::random::<u128>()), 0, 1),
                Some(target) => {
                    require_updatable(&tx, &owner, target)?;
                    let (channel,room): (String,Option<String>) = sql(tx.query_row("SELECT channel,dev_room_id FROM app_installations WHERE installation_id=?1 AND owner_id=?2",params![target.installation_id,owner], |r| Ok((r.get(0)?,r.get(1)?))))?;
                    let dev = input.source
                        == chariox_app_runtime::installation::channel::AcquisitionSource::DevPush;
                    if dev != (channel == "dev")
                        || (dev && room.as_deref() != Some(&input.session_id))
                    {
                        return Err(InstallOperationError::Conflict);
                    }
                    if let Some(deployment) = &input.deployment {
                        super::deployment_consent::require_copy_of(
                            &tx,
                            &owner,
                            &target.installation_id,
                            &deployment.deployment_id,
                        )?;
                    }
                    (
                        target.installation_id.clone(),
                        target.expected_generation,
                        0,
                    )
                }
            };
            let time = now()?;
            let deployment = input.deployment.as_ref();
            sql(tx.execute("INSERT INTO app_installation_operations(owner_id,request_id,installation_id,package_digest,phase,session_id,upload_handle,created_ms,updated_ms,base_generation,generation,deployment_consent,deployment_id)
                VALUES(?1,?2,?3,?4,'preparing',?5,?6,?7,?7,?8,?9,?10,?11)", params![owner,request_id,id,digest,input.session_id,input.upload_handle,time,base as i64,generation,deployment.map(|d| &d.consent),deployment.map(|d| &d.deployment_id)]))?;
            let input_json =
                serde_json::to_string(&input).map_err(|_| InstallOperationError::Storage)?;
            sql(tx.execute("UPDATE app_installation_operations SET input_json=?1 WHERE owner_id=?2 AND request_id=?3",params![input_json,owner,request_id]))?;
            let value = load(&tx, &owner, &request_id)?.ok_or(InstallOperationError::Storage)?;
            commit(tx, &budget, value)
        }
        PublicCommand::Prepared {
            owner,
            request_id,
            candidate,
            budget,
        } => {
            limit(&budget)?;
            let review = serde_json::to_string(candidate.review_metadata())
                .map_err(|_| InstallOperationError::Storage)?;
            if review.len() > 128 * 1024 {
                return Err(InstallOperationError::Limit);
            }
            let tx = sql(connection.transaction_with_behavior(TransactionBehavior::Immediate))?;
            let mut current =
                load(&tx, &owner, &request_id)?.ok_or(InstallOperationError::NotFound)?;
            let input = current
                .input
                .as_ref()
                .ok_or(InstallOperationError::Storage)?;
            let dev = input.source
                == chariox_app_runtime::installation::channel::AcquisitionSource::DevPush;
            if current.phase == InstallPhase::Preparing
                && !dev
                && input.update.is_none()
                && input.deployment.is_none()
                && reattach_kept_installation(
                    &tx,
                    &owner,
                    &request_id,
                    candidate.release_metadata(),
                )?
            {
                current = load(&tx, &owner, &request_id)?.ok_or(InstallOperationError::NotFound)?;
            }
            let input = current
                .input
                .as_ref()
                .ok_or(InstallOperationError::Storage)?;
            use chariox_app_runtime::installation::{
                activation::check_source,
                channel::{AcquisitionSource, InstallationChannel},
            };
            let signer = candidate.signer_principal();
            check_source(
                input.source,
                if dev {
                    InstallationChannel::Dev
                } else {
                    InstallationChannel::Release
                },
                &signer,
            )
            .map_err(|_| InstallOperationError::Conflict)?;
            if input.source == AcquisitionSource::Register {
                super::registration::check_in(
                    &tx,
                    &owner,
                    candidate.release_metadata(),
                    &signer,
                    current.token.base_generation == 0,
                )?;
            }
            if !dev && current.package_digest != candidate.release_metadata().package_digest {
                return Err(InstallOperationError::Conflict);
            }
            if current.phase != InstallPhase::Preparing {
                return commit(tx, &budget, current);
            }
            let time = now()?;
            let installation = &current.token.installation_id;
            let staged = match current.token.base_generation {
                0 if dev => candidate.stage_dev_first_in(
                    &tx,
                    &owner,
                    installation,
                    &input.session_id,
                    time as u64,
                ),
                0 => candidate.stage_first_in(&tx, &owner, installation, time as u64),
                expected_generation => {
                    // A reinstall inherits no automations or routes.
                    crate::durable_state::apps::forget_uninstalled(&tx, &owner, installation)
                        .map_err(|_| InstallOperationError::Storage)?;
                    candidate.stage_update_in(
                        &tx,
                        &owner,
                        installation,
                        expected_generation,
                        time as u64,
                    )
                }
            }
            .map_err(|error| match error {
                VerifiedStageError::Installation(InstallationError::Invalid(
                    "data schema downgrade",
                )) => InstallOperationError::SchemaDowngrade,
                VerifiedStageError::Installation(InstallationError::Invalid(
                    "immutable release version",
                )) => InstallOperationError::ImmutableVersion,
                _ => InstallOperationError::Stale,
            })?;
            if let Some(deployment) = current
                .input
                .as_ref()
                .and_then(|input| input.deployment.as_ref())
            {
                super::deployment_consent::tag_installation(
                    &tx,
                    &owner,
                    installation,
                    &deployment.deployment_id,
                )?;
            }
            sql(tx.execute("UPDATE app_installation_operations SET phase='approval',review_json=?1,updated_ms=?2,generation=?3,package_digest=?6 WHERE owner_id=?4 AND request_id=?5",params![review,time,staged.token.generation as i64,owner,request_id,candidate.release_metadata().package_digest]))?;
            let result = load(&tx, &owner, &request_id)?.ok_or(InstallOperationError::Storage)?;
            commit(tx, &budget, result)
        }
        PublicCommand::Arm {
            owner,
            request_id,
            interaction_id,
            budget,
        } => {
            identity(&interaction_id)?;
            limit(&budget)?;
            let current =
                load(connection, &owner, &request_id)?.ok_or(InstallOperationError::NotFound)?;
            if !matches!(
                current.phase,
                InstallPhase::AwaitingApproval | InstallPhase::Starting
            ) {
                return Ok(Reply::Review(InstallReviewDisposition::Terminal));
            }
            let binding = InstallationRegistry::new(connection)
                .staged_trust(&owner, &current.token)
                .map_err(|_| InstallOperationError::Stale)?;
            let trust = PublisherTrustRegistry::new(connection)
                .trusted_publisher(&owner, binding.publisher_id(), binding.key_id())
                .map_err(|_| InstallOperationError::Stale)?;
            let tx = sql(connection.transaction_with_behavior(TransactionBehavior::Immediate))?;
            let same = load(&tx, &owner, &request_id)?.ok_or(InstallOperationError::NotFound)?;
            if same != current {
                return Err(InstallOperationError::Conflict);
            }
            let update = binding
                .review_in(&tx, &owner, &trust)
                .map_err(|_| InstallOperationError::Stale)?;
            if matches!(update.decision, CapabilityDecision::Approved { .. }) {
                limit(&budget)?;
                tx.commit().map_err(commit_failed)?;
                return Ok(Reply::Review(InstallReviewDisposition::Approved));
            }
            if update.decision != CapabilityDecision::Pending {
                return Err(InstallOperationError::Conflict);
            }
            // Row 2571: when the owner's own agent asks for an install in a turn the
            // person started, the request is the consent: no approval box. Record who
            // asked and in which turn on the staged approval receipt.
            if let Some(consent) = current
                .input
                .as_ref()
                .and_then(|input| input.owner_turn_consent.as_ref())
            {
                keep_owners_yes(&tx, &owner, &current)?;
                binding
                    .decide_in(
                        &tx,
                        &owner,
                        &trust,
                        CapabilityDecision::Approved {
                            approval: CapabilityApproval {
                                decision_id: request_id.clone(),
                                authority_ref: owner_turn_authority_ref(consent),
                            },
                        },
                        now()? as u64,
                    )
                    .map_err(|_| InstallOperationError::Stale)?;
                limit(&budget)?;
                tx.commit().map_err(commit_failed)?;
                return Ok(Reply::Review(InstallReviewDisposition::Approved));
            }
            // Protocol 367: a deployment copy's install of exactly a release
            // the owner consented to for this deployment, with capabilities
            // the owner approved interactively before, needs no new decision.
            // Anything else asks the owner as usual.
            if let Some(deployment) = current
                .input
                .as_ref()
                .and_then(|input| input.deployment.as_ref())
            {
                if super::deployment_consent::approves(
                    &tx,
                    &owner,
                    &deployment.consent,
                    &deployment.deployment_id,
                    &update.release,
                    binding.public_key_fingerprint(),
                )? {
                    binding
                        .decide_in(
                            &tx,
                            &owner,
                            &trust,
                            CapabilityDecision::Approved {
                                approval: CapabilityApproval {
                                    decision_id: request_id.clone(),
                                    authority_ref: format!(
                                        "kernel_deployment_consent:{}",
                                        deployment.consent
                                    ),
                                },
                            },
                            now()? as u64,
                        )
                        .map_err(|_| InstallOperationError::Stale)?;
                    limit(&budget)?;
                    tx.commit().map_err(commit_failed)?;
                    return Ok(Reply::Review(InstallReviewDisposition::Approved));
                }
            }
            // Row 2425: pressing Get in the Store (or an agent calling
            // chariox.store.install) is already consent for a signed Store App
            // whose capabilities are shown on its Store page, so install
            // directly without a second approval prompt. Deployment copies keep
            // Protocol 367's consent rules above. What nobody who may say yes has
            // pressed (`asks_owner`) is decided by the one approval rule below.
            if current.input.as_ref().is_some_and(|input| {
                input.source
                    == chariox_app_runtime::installation::channel::AcquisitionSource::Library
                    && input.deployment.is_none()
                    && !input.asks_owner
            }) {
                keep_owners_yes(&tx, &owner, &current)?;
                binding
                    .decide_in(
                        &tx,
                        &owner,
                        &trust,
                        CapabilityDecision::Approved {
                            approval: CapabilityApproval {
                                decision_id: request_id.clone(),
                                authority_ref: "kernel_store_install".into(),
                            },
                        },
                        now()? as u64,
                    )
                    .map_err(|_| InstallOperationError::Stale)?;
                limit(&budget)?;
                tx.commit().map_err(commit_failed)?;
                return Ok(Reply::Review(InstallReviewDisposition::Approved));
            }
            // Consent covers capabilities: a local update of the same App,
            // publisher and exactly the approved capabilities needs no new
            // decision. Any capability change asks the owner again, and so does
            // a reinstall, which has no active release.
            let active = match current.token.base_generation {
                0 => None,
                _ => active_capabilities(&tx, &current.token.installation_id)?,
            };
            let reinstall = current.token.base_generation > 0 && active.is_none();
            let same_digest =
                active.as_deref() == Some(update.release.capabilities_digest.as_str());
            let mut requirement = None;
            // Only a release without a record of its rights is compared by its digest.
            let mut unchanged = false;
            if current.token.base_generation > 0 && active.is_some() {
                requirement = super::authority::requirement_in(&tx, &current.token)?;
                if requirement.is_none() {
                    unchanged = same_digest;
                    requirement = super::authority::unrecorded_requirement_in(&tx, &current.token)?;
                }
            }
            let new_rights = added_lines(requirement.as_ref());
            let normalized_reuse = requirement == Some(ApprovalRequirement::Reuse);
            let said_yes = !normalized_reuse
                && !unchanged
                && owner_said_yes(&tx, &owner, &current, &new_rights)?;
            if normalized_reuse || unchanged || said_yes {
                binding
                    .decide_in(
                        &tx,
                        &owner,
                        &trust,
                        CapabilityDecision::Approved {
                            approval: CapabilityApproval {
                                // The authority names the policy; the request id
                                // (<= 128 bytes) identifies this decision.
                                decision_id: request_id.clone(),
                                authority_ref: if normalized_reuse {
                                    "kernel_approved_authority"
                                } else if said_yes {
                                    "kernel_operation_human"
                                } else {
                                    "kernel_unchanged_capabilities"
                                }
                                .into(),
                            },
                        },
                        now()? as u64,
                    )
                    .map_err(|_| InstallOperationError::Stale)?;
                limit(&budget)?;
                tx.commit().map_err(commit_failed)?;
                return Ok(Reply::Review(InstallReviewDisposition::Approved));
            }
            let mut review = current.review.ok_or(InstallOperationError::Storage)?;
            if review.get("capabilitiesDigest").and_then(|v| v.as_str())
                != Some(update.release.capabilities_digest.as_str())
            {
                return Err(InstallOperationError::Storage);
            }
            #[cfg(any(test, feature = "test-support"))]
            let deployment_id: Option<String> = sql(tx
                .query_row(
                    "SELECT deployment_id FROM app_installation_deployments WHERE owner_id=?1 AND installation_id=?2",
                    params![owner, current.token.installation_id],
                    |row| row.get(0),
                )
                .optional())?;
            // An update's question names what is new, in the words its owner reads. They are kept with
            // the review, so the same question returns after a restart and a "Not now" stays explained.
            if !new_rights.is_empty() {
                review[NEW_RIGHTS] = new_rights.into();
            }
            let review_json =
                serde_json::to_string(&review).map_err(|_| InstallOperationError::Storage)?;
            sql(tx.execute("UPDATE app_installation_operations SET interaction_id=?1,updated_ms=?2,review_json=?5 WHERE owner_id=?3 AND request_id=?4",params![interaction_id,now()?,owner,request_id,review_json]))?;
            limit(&budget)?;
            tx.commit().map_err(commit_failed)?;
            Ok(Reply::Review(InstallReviewDisposition::Prompt(
                InstallApprovalChallenge {
                    owner,
                    request_id,
                    interaction_id,
                    binding,
                    trust,
                    capabilities_digest: update.release.capabilities_digest,
                    review,
                    reinstall,
                    #[cfg(any(test, feature = "test-support"))]
                    deployment_id,
                },
            )))
        }
        PublicCommand::Decide {
            challenge,
            accepted,
            budget,
        } => {
            limit(&budget)?;
            let tx = sql(connection.transaction_with_behavior(TransactionBehavior::Immediate))?;
            let current = load(&tx, &challenge.owner, &challenge.request_id)?
                .ok_or(InstallOperationError::NotFound)?;
            if current.phase != InstallPhase::AwaitingApproval
                || current.interaction_id.as_deref() != Some(challenge.interaction_id.as_str())
            {
                return Err(InstallOperationError::Conflict);
            }
            let record = challenge
                .binding
                .review_in(&tx, &challenge.owner, &challenge.trust)
                .map_err(|_| InstallOperationError::Stale)?;
            if record.release.capabilities_digest != challenge.capabilities_digest {
                return Err(InstallOperationError::Conflict);
            }
            let decision = if accepted {
                CapabilityDecision::Approved {
                    approval: CapabilityApproval {
                        decision_id: challenge.interaction_id.clone(),
                        authority_ref: "kernel_operation_human".into(),
                    },
                }
            } else {
                CapabilityDecision::Declined {
                    decision_id: challenge.interaction_id.clone(),
                    authority_ref: "kernel_operation_human".into(),
                }
            };
            challenge
                .binding
                .decide_in(
                    &tx,
                    &challenge.owner,
                    &challenge.trust,
                    decision,
                    now()? as u64,
                )
                .map_err(|_| InstallOperationError::Stale)?;
            sql(tx.execute("UPDATE app_installation_operations SET phase=?1,interaction_id=NULL,cleanup_pending=?2,updated_ms=?3 WHERE owner_id=?4 AND request_id=?5",
                params![if accepted {"approval"} else {"cancelled"},!accepted,now()?,challenge.owner,challenge.request_id]))?;
            if accepted {
                mark_owners_yes(&tx, &challenge.owner, &challenge.request_id, None)?;
            } else {
                take_back_owners_yes(&tx, &challenge.owner, &current)?;
            }
            let result = load(&tx, &challenge.owner, &challenge.request_id)?
                .ok_or(InstallOperationError::Storage)?;
            commit(tx, &budget, result)
        }
        PublicCommand::Fail {
            owner,
            request_id,
            code,
            budget,
        } => {
            identity(&code)?;
            if code.len() > 96 || !code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                return Err(InstallOperationError::Invalid);
            }
            limit(&budget)?;
            let tx = sql(connection.transaction_with_behavior(TransactionBehavior::Immediate))?;
            let current = load(&tx, &owner, &request_id)?.ok_or(InstallOperationError::NotFound)?;
            if matches!(
                current.phase,
                InstallPhase::Committed | InstallPhase::Cancelled | InstallPhase::Failed
            ) {
                return commit(tx, &budget, current);
            }
            if current.phase != InstallPhase::Preparing {
                let binding = StageTrustBinding::staged_in(&tx, &owner, &current.token)
                    .map_err(|_| InstallOperationError::Stale)?;
                binding
                    .abort_in(&tx, &owner, &code, now()? as u64)
                    .map_err(|_| InstallOperationError::Conflict)?;
            }
            sql(tx.execute("UPDATE app_installation_operations SET phase='failed',failure=?1,interaction_id=NULL,cleanup_pending=1,updated_ms=?2 WHERE owner_id=?3 AND request_id=?4",params![code,now()?,owner,request_id]))?;
            let result = load(&tx, &owner, &request_id)?.ok_or(InstallOperationError::Storage)?;
            commit(tx, &budget, result)
        }
    }
}

/// The new rights of an update, one plain line each, as its question names them.
fn added_lines(requirement: Option<&ApprovalRequirement>) -> Vec<String> {
    match requirement {
        Some(ApprovalRequirement::Prompt { added }) => {
            chariox_app_runtime::installation::new_rights::lines(added)
        }
        _ => Vec::new(),
    }
}

/// Keeps the owner's yes with the update it was given to. Should its installation fail, the kernel
/// tries exactly this package with exactly these rights again without asking a second time.
fn mark_owners_yes(
    tx: &rusqlite::Transaction<'_>,
    owner: &str,
    request_id: &str,
    new_rights: Option<&[String]>,
) -> Result<()> {
    if let Some(lines) = new_rights {
        let lines = serde_json::to_string(lines).map_err(|_| InstallOperationError::Storage)?;
        sql(tx.execute("UPDATE app_installation_operations SET review_json=json_set(review_json,'$.newRights',json(?1)) WHERE owner_id=?2 AND request_id=?3 AND review_json IS NOT NULL",params![lines,owner,request_id]))?;
    }
    sql(tx.execute("UPDATE app_installation_operations SET review_json=json_set(review_json,'$.ownerSaidYes',1) WHERE owner_id=?1 AND request_id=?2 AND review_json IS NOT NULL",params![owner,request_id]))?;
    Ok(())
}

/// The owner stopped this update or answered "Not now": what they said to an earlier try of the same package is taken
/// back with it.
pub fn take_back_owners_yes(
    tx: &rusqlite::Transaction<'_>,
    owner: &str,
    current: &InstallOperation,
) -> Result<()> {
    sql(tx.execute("UPDATE app_installation_operations SET review_json=json_remove(review_json,'$.ownerSaidYes') WHERE owner_id=?1 AND installation_id=?2 AND package_digest=?3 AND phase<>'committed' AND review_json IS NOT NULL",params![owner,current.token.installation_id,current.package_digest]))?;
    Ok(())
}

/// The owner, or their agent for them, pressed Update where the release's rights are shown.
fn keep_owners_yes(
    tx: &rusqlite::Transaction<'_>,
    owner: &str,
    current: &InstallOperation,
) -> Result<()> {
    if current.token.base_generation == 0
        || active_capabilities(tx, &current.token.installation_id)?.is_none()
    {
        return Ok(());
    }
    // The press counts either way: a release whose rights cannot be compared only is not remembered.
    let requirement = match super::authority::requirement_in(tx, &current.token) {
        Ok(None) => super::authority::unrecorded_requirement_in(tx, &current.token),
        known => known,
    }
    .unwrap_or_default();
    let lines = added_lines(requirement.as_ref());
    if lines.is_empty() {
        return Ok(());
    }
    mark_owners_yes(tx, owner, &current.request_id, Some(&lines))
}

/// Whether the owner said yes to exactly this package with exactly these new rights before, and its
/// installation then failed. A later "Not now" or another set of new rights is not covered.
fn owner_said_yes(
    tx: &rusqlite::Transaction<'_>,
    owner: &str,
    current: &InstallOperation,
    new_rights: &[String],
) -> Result<bool> {
    if new_rights.is_empty() {
        return Ok(false);
    }
    let review: Option<String> = sql(tx
        .query_row(
            "SELECT review_json FROM app_installation_operations
             WHERE owner_id=?1 AND installation_id=?2 AND package_digest=?3 AND request_id<>?4
             AND (phase='failed' OR (phase='cancelled' AND failure IS NOT NULL))
             AND json_extract(review_json,'$.ownerSaidYes')=1
             ORDER BY updated_ms DESC,request_id LIMIT 1",
            params![
                owner,
                current.token.installation_id,
                current.package_digest,
                current.request_id
            ],
            |row| row.get(0),
        )
        .optional())?;
    let Some(review) = review else {
        return Ok(false);
    };
    let review: serde_json::Value =
        serde_json::from_str(&review).map_err(|_| InstallOperationError::Storage)?;
    Ok(new_rights_of(&review) == new_rights)
}

fn sanitize_authority_part(value: &str, max_bytes: usize) -> String {
    let mut out = String::new();
    for ch in value.chars() {
        if ch.is_control() || ch == ':' {
            continue;
        }
        if out.len() + ch.len_utf8() > max_bytes {
            break;
        }
        out.push(ch);
    }
    if out.is_empty() {
        "unknown".into()
    } else {
        out
    }
}

/// Bounded (<= 128 bytes) capability approval authority reference recording which owner
/// agent asked for the install and in which person-started turn (Row 2571).
pub(crate) fn owner_turn_authority_ref(consent: &OwnerTurnConsent) -> String {
    format!(
        "owner_agent_turn:{}:{}",
        sanitize_authority_part(&consent.agent_id, 48),
        sanitize_authority_part(&consent.turn_id, 56),
    )
}
