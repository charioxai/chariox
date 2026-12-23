mod cloud;
mod context_plan;
pub mod grant_redemption;
mod kernel_cgroup;
mod provider_path;
mod release;
mod runtime_identity;
mod state;
mod supervisor;

use std::thread;
use std::time::Duration;

use chrono::{DateTime, Utc};
use rand::Rng;

use crate::config::{
    load_managed_cloud_relay_profile, load_or_create_managed_runtime_identity,
    persist_managed_cloud_relay_profile, DaemonConfig, ManagedRuntimeIdentity,
    PersistedCloudRelayProfile,
};
use crate::error::DaemonError;

use cloud::{
    BootstrapCloudClient, ConfirmRequest, ExchangeRequest, HttpBootstrapCloudClient,
    ManagedCloudRelayProfile,
};
pub use context_plan::ManagedKernelContextPlan;
use release::{verify_release, verify_release_evidence, VerifiedRelease};
use runtime_identity::{capture_runtime_identity_report, ManagedKernelRuntimeIdentityReport};
pub(crate) use state::ManagedKernelPurpose;
use state::{
    default_managed_bootstrap_receipt_path, remove_envelope, trusted_builder_public_key_path,
    valid_identifier, valid_secret, BootstrapConfig, BootstrapReceipt, BootstrapReceiptStatus,
    ManagedBootstrapEnvelope, ManagedBootstrapGrantBinding,
};

const MIN_PREPARE_RETRY_DELAY: Duration = Duration::from_secs(1);
const MAX_PREPARE_RETRY_DELAY: Duration = Duration::from_secs(60);
pub(crate) const MANAGED_REPOSITORY_ROOT_ENV: &str = "CHARIOX_MANAGED_REPOSITORY_ROOT";
pub(crate) const MANAGED_PROVIDER_TOPOLOGY_ENV: &str = "CHARIOX_MANAGED_PROVIDER_TOPOLOGY";
pub(crate) const MANAGED_KERNEL_PURPOSE_ENV: &str = "CHARIOX_MANAGED_KERNEL_PURPOSE";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConfirmedManagedMachineIdentity {
    pub(crate) environment_id: String,
    pub(crate) machine_id: String,
    pub(crate) kernel_id: String,
}

/// Reads a confirmed managed-bootstrap receipt without modifying anything on disk.
/// Returns `Ok(None)` when the receipt is missing or not yet confirmed (e.g. a personal machine).
pub(crate) fn read_confirmed_managed_machine_identity(
    receipt_path: Option<&std::path::Path>,
) -> Result<Option<ConfirmedManagedMachineIdentity>, DaemonError> {
    let path = receipt_path
        .map(std::path::PathBuf::from)
        .unwrap_or_else(default_managed_bootstrap_receipt_path);
    let Some(receipt) = BootstrapReceipt::read(&path)? else {
        return Ok(None);
    };
    if receipt.status != BootstrapReceiptStatus::Confirmed {
        return Ok(None);
    }
    Ok(Some(ConfirmedManagedMachineIdentity {
        environment_id: receipt.environment_id,
        machine_id: receipt.machine_id,
        kernel_id: receipt.kernel_id,
    }))
}

/// Row 804-v: offload worker machines (`purpose = offload_job`) carry no owner logins and start
/// with an empty, unlocked process-memory Vault by default. Grounded in BOTH the supervisor's
/// purpose marker AND the exact confirmed managed startup receipt check shared with
/// `confirmed_managed_kernel_registration_from_env`, so a direct local launch inheriting
/// `CHARIOX_MANAGED_KERNEL_PURPOSE=offload_job` (even with a co-resident receipt path but no
/// managed `CHARIOX_HOME`) never silently drops its encrypted Vault.
pub(crate) fn offload_worker_vault_default_enabled() -> bool {
    if std::env::var(MANAGED_KERNEL_PURPOSE_ENV)
        .ok()
        .as_deref()
        .map(str::trim)
        != Some(ManagedKernelPurpose::OffloadJob.as_str())
    {
        return false;
    }
    matches!(
        confirmed_managed_bootstrap_receipt_with_fallback(default_managed_bootstrap_receipt_path()),
        Ok(Some(receipt)) if receipt.machine_purpose() == ManagedKernelPurpose::OffloadJob
    )
}
pub(crate) const PATH1_SHARED_HOST_SELECTOR_ENVS: &[&str] = &[
    "CHARIOX_CAPABILITY_ISOLATION_ROOT",
    "CHARIOX_MANAGED_PROVIDER_ISOLATION",
    "CHARIOX_MANAGED_PROVIDER_ISOLATION_ACTIVE",
    "CHARIOX_MANAGED_PROVIDER_BWRAP",
    "CHARIOX_MANAGED_SLICE_SERVICE_ROOT",
    "CHARIOX_MANAGED_SLICE_PUBLICATION_ROOT",
];
/// Parent values are always discarded. The supervisor restores only the
/// derived slice root and its broker-owned kernel lease after this scrub.
pub(crate) const PATH1_KERNEL_SLICE_BROKER_ENVS: &[&str] = &[
    "CHARIOX_SLICE_ROOT",
    "CHARIOX_SLICE_DOCKER_BROKER_SOCKET",
    "CHARIOX_SLICE_DOCKER_BROKER_FD",
    "CHARIOX_SLICE_DOCKER_BROKER_REQUIRED",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ManagedProviderTopology {
    Path1,
    SharedHost,
}

impl ManagedProviderTopology {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Path1 => "path1",
            Self::SharedHost => "shared_host",
        }
    }
}

pub(crate) fn managed_provider_topology() -> Result<ManagedProviderTopology, DaemonError> {
    match std::env::var(MANAGED_PROVIDER_TOPOLOGY_ENV).as_deref() {
        Ok("path1") => Ok(ManagedProviderTopology::Path1),
        Ok("shared_host") => Ok(ManagedProviderTopology::SharedHost),
        Ok(_) => Err(DaemonError::LocalTransport {
            operation: "select managed bootstrap topology",
            message: format!("{MANAGED_PROVIDER_TOPOLOGY_ENV} must be path1 or shared_host"),
        }),
        Err(_) => Err(DaemonError::LocalTransport {
            operation: "select managed bootstrap topology",
            message: format!(
                "{MANAGED_PROVIDER_TOPOLOGY_ENV} must be explicitly set to path1 or shared_host"
            ),
        }),
    }
}

pub(crate) fn managed_repository_root_from_env() -> Result<std::path::PathBuf, DaemonError> {
    let value = match std::env::var(MANAGED_REPOSITORY_ROOT_ENV) {
        Ok(value) => value,
        Err(std::env::VarError::NotPresent) => state::DEFAULT_MANAGED_REPOSITORY_ROOT.to_string(),
        Err(std::env::VarError::NotUnicode(_)) => {
            return Err(bootstrap_error(
                "managed repository root environment is not Unicode",
            ))
        }
    };
    let normalized = state::normalize_managed_repository_root(&value)?;
    if normalized != value {
        return Err(bootstrap_error(
            "managed repository root environment must be normalized",
        ));
    }
    Ok(std::path::PathBuf::from(normalized))
}

/// Re-apply the bootstrap's fixed managed roots after resolving path aliases.
pub(crate) fn canonical_managed_repository_root_is_protected(root: &std::path::Path) -> bool {
    root.to_str()
        .map(state::overlaps_protected_managed_root)
        .unwrap_or(true)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConfirmedManagedKernelRegistration {
    pub environment_id: String,
    pub machine_id: String,
    pub kernel_id: String,
    pub context_plan: Option<ManagedKernelContextPlan>,
}

// Only the Linux resource telemetry reports it.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ManagedReleaseEvidence {
    pub(crate) runtime_release_digest: String,
    pub(crate) source_commit: String,
    pub(crate) source_tree: String,
    pub(crate) target: String,
    pub(crate) active_release_path: String,
    pub(crate) manifest_signature_verified: bool,
    pub(crate) manifest_digest_verified: bool,
    pub(crate) kernel_artifact_verified: bool,
    pub(crate) bootstrap_receipt_verified: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RuntimeIdentityObservationAcknowledgement {
    pub(crate) environment_id: String,
    pub(crate) generation: u64,
    pub(crate) observed_at: String,
}

#[derive(Debug)]
struct PreparedManagedKernel {
    release: VerifiedRelease,
    confirmation: Option<PendingConfirmation>,
}

#[derive(Debug)]
struct PendingConfirmation {
    envelope: ManagedBootstrapEnvelope,
    receipt: BootstrapReceipt,
    profile: PersistedCloudRelayProfile,
}

pub fn run_from_env() -> Result<(), DaemonError> {
    let topology = managed_provider_topology()?;
    supervisor::initialize_managed_docker_broker();
    let cloud = HttpBootstrapCloudClient::default();
    let mut retry_delay = MIN_PREPARE_RETRY_DELAY;
    loop {
        let prepared = BootstrapConfig::from_env().and_then(|config| {
            prepare_managed_kernel(&config, &cloud, Utc::now()).map(|prepared| (config, prepared))
        });
        match prepared {
            Ok((config, prepared)) => {
                supervisor::supervise_kernel(
                    &config,
                    &prepared.release,
                    prepared.confirmation,
                    &cloud,
                    topology,
                )?;
            }
            Err(error) => {
                crate::logging::warn_with_fields(
                    "managed_bootstrap.prepare_failed",
                    "managed kernel bootstrap preparation failed; supervisor will retry",
                    serde_json::json!({
                        "error": error.to_string(),
                        "retry_delay_ms": retry_delay.as_millis(),
                    }),
                );
            }
        }
        thread::sleep(jittered(retry_delay));
        retry_delay = retry_delay.saturating_mul(2).min(MAX_PREPARE_RETRY_DELAY);
    }
}

pub(crate) fn confirmed_managed_kernel_registration_from_env(
) -> Result<Option<ConfirmedManagedKernelRegistration>, DaemonError> {
    confirmed_managed_kernel_registration_with_receipt_fallback(
        default_managed_bootstrap_receipt_path(),
    )
}

fn confirmed_managed_bootstrap_receipt_with_fallback(
    default_receipt_path: std::path::PathBuf,
) -> Result<Option<BootstrapReceipt>, DaemonError> {
    // MP-08: a co-resident managed receipt must not select an ordinary kernel.
    // Explicit managed configuration retains the fail-closed bootstrap checks.
    if std::env::var_os(MANAGED_PROVIDER_TOPOLOGY_ENV).is_none()
        && std::env::var_os("CHARIOX_MANAGED_BOOTSTRAP_RECEIPT").is_none()
    {
        return Ok(None);
    }
    let Some(_) = std::env::var_os("CHARIOX_HOME")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
    else {
        return Ok(None);
    };
    let receipt_path = std::env::var_os("CHARIOX_MANAGED_BOOTSTRAP_RECEIPT")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or(default_receipt_path);
    if !receipt_path.exists() {
        return Ok(None);
    }
    let config = BootstrapConfig::from_env()?;
    let Some(receipt) = BootstrapReceipt::read(&config.receipt_path)? else {
        return Ok(None);
    };
    if receipt.status != BootstrapReceiptStatus::Confirmed {
        return Ok(None);
    }
    Ok(Some(receipt))
}

fn confirmed_managed_kernel_registration_with_receipt_fallback(
    default_receipt_path: std::path::PathBuf,
) -> Result<Option<ConfirmedManagedKernelRegistration>, DaemonError> {
    Ok(
        confirmed_managed_bootstrap_receipt_with_fallback(default_receipt_path)?.map(|receipt| {
            ConfirmedManagedKernelRegistration {
                environment_id: receipt.environment_id,
                machine_id: receipt.machine_id,
                kernel_id: receipt.kernel_id,
                context_plan: receipt.context_plan,
            }
        }),
    )
}

// Only the Linux resource telemetry reports it.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn authoritative_managed_release_evidence_from_env(
) -> Result<Option<ManagedReleaseEvidence>, DaemonError> {
    let Some(chariox_home) = std::env::var_os("CHARIOX_HOME")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
    else {
        return Ok(None);
    };
    let receipt_path = std::env::var_os("CHARIOX_MANAGED_BOOTSTRAP_RECEIPT")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| chariox_home.join("managed").join("bootstrap-receipt.json"));
    if !receipt_path.exists() {
        return Ok(None);
    }
    let config = BootstrapConfig::from_env()?;
    let receipt = match BootstrapReceipt::read(&config.receipt_path)? {
        Some(receipt) => receipt,
        None => {
            return Err(bootstrap_error(
                "managed bootstrap receipt disappeared during release verification",
            ));
        }
    };
    if receipt.status != BootstrapReceiptStatus::Confirmed {
        return Err(bootstrap_error(
            "managed resource telemetry requires a confirmed bootstrap receipt",
        ));
    }
    let verified = verify_release_evidence(
        &config.manifest_path,
        &config.signature_path,
        &config.public_key_path,
        &receipt.runtime_release_digest,
        &config.kernel_binary,
        trusted_builder_public_key_path()?.as_deref(),
    )?;
    if verified.digest != receipt.runtime_release_digest {
        return Err(bootstrap_error(
            "verified release digest does not match the bootstrap receipt",
        ));
    }
    Ok(Some(ManagedReleaseEvidence {
        runtime_release_digest: verified.digest,
        source_commit: verified.source_commit,
        source_tree: verified.source_tree,
        target: verified.target,
        active_release_path: verified.active_release_path.display().to_string(),
        manifest_signature_verified: verified.manifest_signature_verified,
        manifest_digest_verified: verified.manifest_digest_verified,
        kernel_artifact_verified: verified.kernel_artifact_verified,
        bootstrap_receipt_verified: true,
    }))
}

fn prepare_managed_kernel(
    config: &BootstrapConfig,
    cloud: &impl BootstrapCloudClient,
    now: DateTime<Utc>,
) -> Result<PreparedManagedKernel, DaemonError> {
    let receipt = BootstrapReceipt::read(&config.receipt_path)?;
    let envelope = if config.envelope_path.exists() {
        Some(ManagedBootstrapEnvelope::read(&config.envelope_path)?)
    } else {
        None
    };
    prepare_managed_kernel_with_documents(config, cloud, now, receipt, envelope)
}

fn prepare_managed_kernel_with_documents(
    config: &BootstrapConfig,
    cloud: &impl BootstrapCloudClient,
    now: DateTime<Utc>,
    receipt: Option<BootstrapReceipt>,
    envelope: Option<ManagedBootstrapEnvelope>,
) -> Result<PreparedManagedKernel, DaemonError> {
    let expected_digest = receipt
        .as_ref()
        .map(|value| value.runtime_release_digest.as_str())
        .or_else(|| {
            envelope
                .as_ref()
                .map(|value| value.runtime_release_digest.as_str())
        })
        .ok_or_else(|| {
            bootstrap_error("managed bootstrap envelope and receipt are both missing")
        })?;
    let release = verify_release(
        &config.manifest_path,
        &config.signature_path,
        &config.public_key_path,
        expected_digest,
        &config.kernel_binary,
    )?;
    let identity =
        load_or_create_managed_runtime_identity(&config.kernel_host, config.kernel_port)?;
    let confirmation = match (receipt, envelope) {
        (Some(receipt), envelope) => {
            if let Some(value) = envelope.as_ref() {
                validate_envelope_receipt_compatibility(value, &receipt)?;
            }
            resume_registration(config, envelope.as_ref(), receipt, &identity, &release)?
        }
        (None, Some(envelope)) => {
            begin_registration(config, cloud, now, &envelope, &identity, &release)?
        }
        (None, None) => {
            return Err(bootstrap_error(
                "managed bootstrap envelope and receipt are both missing",
            ))
        }
    };
    Ok(PreparedManagedKernel {
        release,
        confirmation,
    })
}

#[cfg(test)]
fn prepare_managed_kernel_with_documents_for_test(
    config: &BootstrapConfig,
    cloud: &impl BootstrapCloudClient,
    now: DateTime<Utc>,
    receipt: BootstrapReceipt,
    envelope: ManagedBootstrapEnvelope,
) -> Result<PreparedManagedKernel, DaemonError> {
    prepare_managed_kernel_with_documents(config, cloud, now, Some(receipt), Some(envelope))
}

fn validate_envelope_receipt_compatibility(
    envelope: &ManagedBootstrapEnvelope,
    receipt: &BootstrapReceipt,
) -> Result<(), DaemonError> {
    let envelope_repository_root = envelope.managed_repository_root()?;
    let receipt_repository_root = receipt.managed_repository_root()?;
    let envelope_purpose = envelope.machine_purpose()?;
    // The envelope names the provisioned release. A confirmed machine may since
    // have been updated in place; its installed release is verified against the
    // receipt instead.
    if envelope.environment_id != receipt.environment_id
        || envelope.is_redeemed() && receipt.status != BootstrapReceiptStatus::Confirmed
        || receipt.status == BootstrapReceiptStatus::Exchanged
            && envelope.runtime_release_digest != receipt.runtime_release_digest
        || envelope_repository_root != receipt_repository_root
        || envelope_purpose != receipt.machine_purpose()
    {
        return Err(bootstrap_error(
            "managed bootstrap envelope conflicts with its receipt",
        ));
    }
    Ok(())
}

fn begin_registration(
    config: &BootstrapConfig,
    cloud: &impl BootstrapCloudClient,
    now: DateTime<Utc>,
    envelope: &ManagedBootstrapEnvelope,
    identity: &ManagedRuntimeIdentity,
    _release: &VerifiedRelease,
) -> Result<Option<PendingConfirmation>, DaemonError> {
    if envelope.is_redeemed() {
        return Err(bootstrap_error(
            "managed bootstrap grant was already redeemed and cannot start a registration",
        ));
    }
    if envelope.expires_at()? <= now {
        return Err(bootstrap_error(
            "managed bootstrap token expired before exchange",
        ));
    }
    persist_or_validate_grant_binding(config, envelope, identity)?;
    let exchanged = cloud.exchange(
        &normalized_api_url(&envelope.control_plane_url),
        &ExchangeRequest {
            token: envelope.token.clone(),
            environment_id: envelope.environment_id.clone(),
            machine_id: identity.machine_id.clone(),
            kernel_id: identity.kernel_id.clone(),
            relay_public_key: identity.relay_public_key.clone(),
            runtime_release_digest: envelope.runtime_release_digest.clone(),
        },
    )?;
    let generation = validate_exchange_response(envelope, identity, &exchanged)?;
    let managed_repository_root = envelope.managed_repository_root()?;
    let machine_purpose = envelope.machine_purpose()?;
    let profile = persisted_profile(exchanged.cloud_relay);
    persist_managed_cloud_relay_profile(profile.clone())?;
    let receipt = BootstrapReceipt {
        schema_version: envelope.schema_version,
        status: BootstrapReceiptStatus::Exchanged,
        environment_id: envelope.environment_id.clone(),
        machine_id: identity.machine_id.clone(),
        kernel_id: identity.kernel_id.clone(),
        generation,
        relay_public_key: identity.relay_public_key.clone(),
        runtime_release_digest: envelope.runtime_release_digest.clone(),
        managed_repository_root: matches!(envelope.schema_version, 2..=4)
            .then_some(managed_repository_root),
        confirmed_at: None,
        context_plan: Some(exchanged.context_plan),
        purpose: (machine_purpose != ManagedKernelPurpose::UserMachine).then_some(machine_purpose),
    };
    receipt.persist(&config.receipt_path)?;
    // The pending sidecar was durably written before exchange. Persist the
    // exchanged receipt before completing it, so a crash here resumes from
    // that receipt instead of treating a completed binding as permission to
    // exchange the envelope again.
    bind_grant_to_receipt(config, envelope, &receipt)?;
    Ok(Some(PendingConfirmation {
        envelope: envelope.clone(),
        receipt,
        profile,
    }))
}

fn resume_registration(
    config: &BootstrapConfig,
    envelope: Option<&ManagedBootstrapEnvelope>,
    receipt: BootstrapReceipt,
    identity: &ManagedRuntimeIdentity,
    _release: &VerifiedRelease,
) -> Result<Option<PendingConfirmation>, DaemonError> {
    validate_receipt_identity(&receipt, identity)?;
    let profile = load_managed_cloud_relay_profile()
        .ok_or_else(|| bootstrap_error("managed Cloud profile is missing after exchange"))?;
    validate_profile(&profile, &receipt)?;
    match receipt.status {
        BootstrapReceiptStatus::Confirmed => {
            if let Some(envelope) = envelope {
                if envelope.schema_version >= 3 {
                    match ManagedBootstrapGrantBinding::read_for_receipt(&config.receipt_path)? {
                        Some(_) => {
                            validate_receipt_envelope_grant_binding(config, envelope, &receipt)?;
                            remove_bound_envelope(config, envelope)?;
                        }
                        None => {
                            return Err(bootstrap_error(
                                "managed bootstrap receipt and envelope have no durable grant binding; their relationship is ambiguous",
                            ));
                        }
                    }
                }
                // Legacy shared-host envelopes are also left untouched after a
                // Cloud ACK if the process stopped before envelope removal.
            }
            Ok(None)
        }
        BootstrapReceiptStatus::Exchanged => {
            let envelope = envelope.ok_or_else(|| {
                bootstrap_error("managed bootstrap envelope is required to resume confirmation")
            })?;
            validate_receipt_envelope_grant_binding(config, envelope, &receipt)?;
            Ok(Some(PendingConfirmation {
                envelope: envelope.clone(),
                receipt,
                profile,
            }))
        }
    }
}

impl PendingConfirmation {
    fn confirm(
        &self,
        config: &BootstrapConfig,
        cloud: &impl BootstrapCloudClient,
        now: DateTime<Utc>,
    ) -> Result<(), DaemonError> {
        confirm_registration(
            config,
            cloud,
            now,
            &self.envelope,
            self.receipt.clone(),
            &self.profile,
        )
    }
}

fn confirm_registration(
    config: &BootstrapConfig,
    cloud: &impl BootstrapCloudClient,
    now: DateTime<Utc>,
    envelope: &ManagedBootstrapEnvelope,
    mut receipt: BootstrapReceipt,
    profile: &PersistedCloudRelayProfile,
) -> Result<(), DaemonError> {
    validate_receipt_envelope_grant_binding(config, envelope, &receipt)?;
    let confirmed = cloud.confirm(
        &normalized_api_url(&envelope.control_plane_url),
        &ConfirmRequest {
            token: envelope.token.clone(),
            environment_id: receipt.environment_id.clone(),
            machine_id: receipt.machine_id.clone(),
            machine_credential: profile
                .machine_credential
                .clone()
                .ok_or_else(|| bootstrap_error("managed machine credential is missing"))?,
            confirmation_evidence: envelope.confirmation_evidence.clone(),
        },
    )?;
    if !confirmed.confirmed || confirmed.observed_state != "awaiting_context" {
        return Err(bootstrap_error(
            "Cloud did not confirm the managed kernel bootstrap",
        ));
    }
    let confirmed_repository_root = state::managed_repository_root_for_schema(
        receipt.schema_version,
        confirmed.managed_repository_root.as_deref(),
    )?;
    if confirmed_repository_root != receipt.managed_repository_root()? {
        return Err(bootstrap_error(
            "Cloud confirmed a different managed repository root",
        ));
    }
    receipt.status = BootstrapReceiptStatus::Confirmed;
    receipt.confirmed_at = Some(now.to_rfc3339());
    receipt.persist(&config.receipt_path)?;
    remove_bound_envelope(config, envelope)
}

#[allow(
    clippy::too_many_arguments,
    reason = "Preserve the existing report_kernel_runtime_identity operation signature and explicit context arguments"
)]
fn report_kernel_runtime_identity(
    config: &BootstrapConfig,
    cloud: &impl BootstrapCloudClient,
    api_url: &str,
    environment_id: &str,
    machine_id: &str,
    kernel_id: &str,
    generation: u64,
    profile: &PersistedCloudRelayProfile,
    release: &VerifiedRelease,
    observed_at: DateTime<Utc>,
) -> Result<ManagedKernelRuntimeIdentityReport, DaemonError> {
    if profile.machine_id.as_deref() != Some(machine_id) {
        return Err(bootstrap_error(
            "runtime identity report machine identity does not match the current Cloud profile",
        ));
    }
    let machine_credential = profile
        .machine_credential
        .as_deref()
        .ok_or_else(|| bootstrap_error("managed machine credential is missing"))?;
    let verified = verify_release_evidence(
        &config.manifest_path,
        &config.signature_path,
        &config.public_key_path,
        &release.digest,
        &config.kernel_binary,
        trusted_builder_public_key_path()?.as_deref(),
    )?;
    let report = capture_runtime_identity_report(
        environment_id,
        machine_id,
        kernel_id,
        generation,
        machine_credential,
        &verified,
        observed_at,
    )?;
    let response = cloud.report_runtime_identity(&normalized_api_url(api_url), &report)?;
    if !response.accepted
        || response.environment_id != report.environment_id
        || response.generation != report.generation
        || response.observed_at != report.observed_at
    {
        return Err(bootstrap_error(
            "Cloud did not accept the kernel runtime identity",
        ));
    }
    Ok(report)
}

pub(crate) fn observe_kernel_runtime_identity(
    daemon_config: &DaemonConfig,
    registration: &ConfirmedManagedKernelRegistration,
    expected_environment_id: &str,
    expected_generation: u64,
    observed_at: DateTime<Utc>,
) -> Result<RuntimeIdentityObservationAcknowledgement, DaemonError> {
    let config = BootstrapConfig::from_env()?;
    let receipt = match BootstrapReceipt::read(&config.receipt_path)? {
        Some(receipt) => receipt,
        None => {
            return Err(bootstrap_error(
                "runtime identity observation requires a bootstrap receipt",
            ));
        }
    };
    if receipt.status != BootstrapReceiptStatus::Confirmed {
        return Err(bootstrap_error(
            "runtime identity observation requires a confirmed bootstrap receipt",
        ));
    }
    let profile = validate_runtime_identity_observation_binding(
        daemon_config,
        registration,
        &receipt,
        expected_environment_id,
        expected_generation,
    )?;
    let release = verify_release(
        &config.manifest_path,
        &config.signature_path,
        &config.public_key_path,
        &receipt.runtime_release_digest,
        &config.kernel_binary,
    )?;
    let report = report_kernel_runtime_identity(
        &config,
        &HttpBootstrapCloudClient::default(),
        &profile.api_url,
        &receipt.environment_id,
        &receipt.machine_id,
        &receipt.kernel_id,
        receipt.generation,
        profile,
        &release,
        observed_at,
    )?;
    Ok(RuntimeIdentityObservationAcknowledgement {
        environment_id: report.environment_id,
        generation: report.generation,
        observed_at: report.observed_at,
    })
}

fn validate_runtime_identity_observation_binding<'a>(
    daemon_config: &'a DaemonConfig,
    registration: &ConfirmedManagedKernelRegistration,
    receipt: &BootstrapReceipt,
    expected_environment_id: &str,
    expected_generation: u64,
) -> Result<&'a PersistedCloudRelayProfile, DaemonError> {
    if expected_environment_id != receipt.environment_id
        || expected_generation != receipt.generation
    {
        return Err(bootstrap_error(
            "runtime identity observation does not match the current environment generation",
        ));
    }
    if registration.environment_id != receipt.environment_id
        || registration.machine_id != receipt.machine_id
        || registration.kernel_id != receipt.kernel_id
        || daemon_config.daemon_id != receipt.kernel_id
        || daemon_config.host_machine_id != receipt.machine_id
        || daemon_config.relay_public_key != receipt.relay_public_key
    {
        return Err(bootstrap_error(
            "runtime identity observation does not match the running kernel identity",
        ));
    }
    let profile = daemon_config
        .cloud_relay
        .as_ref()
        .ok_or_else(|| bootstrap_error("managed Cloud profile is missing"))?;
    validate_profile(profile, receipt)?;
    Ok(profile)
}

fn validate_exchange_response(
    envelope: &ManagedBootstrapEnvelope,
    identity: &ManagedRuntimeIdentity,
    response: &cloud::ExchangeResponse,
) -> Result<u64, DaemonError> {
    let generation = match response.generation {
        Some(generation) => generation,
        None if envelope.schema_version < 3 => 1,
        None => {
            return Err(bootstrap_error(
                "Path-1 exchange response is missing the Cloud generation",
            ))
        }
    };
    let response_repository_root = state::managed_repository_root_for_schema(
        envelope.schema_version,
        response.managed_repository_root.as_deref(),
    )?;
    if response.environment_id != envelope.environment_id
        || response.kernel_id != identity.kernel_id
        || !(1..=i32::MAX as u64).contains(&generation)
        || response.runtime_release_digest != envelope.runtime_release_digest
        || response.cloud_relay.machine_id != identity.machine_id
        || normalized_api_url(&response.cloud_relay.api_url)
            != normalized_api_url(&envelope.control_plane_url)
        || !valid_identifier(&response.cloud_relay.account_id)
        || !valid_identifier(&response.cloud_relay.user_id)
        || !valid_identifier(&response.cloud_relay.account_slug)
        || !valid_identifier(&response.cloud_relay.realm_id)
        || !valid_identifier(&response.cloud_relay.issuer_id)
        || response.cloud_relay.email.trim().is_empty()
        || response.cloud_relay.email.len() > 320
        || !valid_managed_relay_url(&response.cloud_relay.relay_url)
        || !valid_secret(&response.cloud_relay.machine_credential, "mcred_")
        || response.context_plan.validate().is_err()
        || response_repository_root != envelope.managed_repository_root()?
        || response
            .context_plan
            .source_binding()
            .is_some_and(|source| source.relay_realm_id != response.cloud_relay.realm_id)
    {
        return Err(bootstrap_error(
            "Cloud bootstrap response does not match the local identity",
        ));
    }
    Ok(generation)
}

fn validate_receipt_identity(
    receipt: &BootstrapReceipt,
    identity: &ManagedRuntimeIdentity,
) -> Result<(), DaemonError> {
    if receipt.machine_id != identity.machine_id
        || receipt.kernel_id != identity.kernel_id
        || receipt.relay_public_key != identity.relay_public_key
    {
        return Err(bootstrap_error(
            "managed bootstrap receipt does not match the local identity",
        ));
    }
    Ok(())
}

fn persist_or_validate_grant_binding(
    config: &BootstrapConfig,
    envelope: &ManagedBootstrapEnvelope,
    identity: &ManagedRuntimeIdentity,
) -> Result<(), DaemonError> {
    if envelope.schema_version < 3 {
        return Ok(());
    }
    let expected = ManagedBootstrapGrantBinding::pending_exchange(
        envelope,
        &identity.machine_id,
        &identity.kernel_id,
        &identity.relay_public_key,
    );
    match ManagedBootstrapGrantBinding::read_for_receipt(&config.receipt_path)? {
        Some(existing)
            if existing.grant_binding_digest == expected.grant_binding_digest
                && existing.exchange_identity_digest == expected.exchange_identity_digest
                && existing.generation.is_none()
                && existing.receipt_binding_digest.is_none() =>
        {
            Ok(())
        }
        Some(existing)
            if existing.grant_binding_digest == expected.grant_binding_digest
                && existing.exchange_identity_digest == expected.exchange_identity_digest =>
        {
            Err(bootstrap_error(
                "completed managed bootstrap grant binding has no matching durable receipt",
            ))
        }
        Some(_) => Err(bootstrap_error(
            "managed bootstrap grant binding conflicts with the present envelope",
        )),
        None => expected.persist_for_receipt(&config.receipt_path),
    }
}

fn bind_grant_to_receipt(
    config: &BootstrapConfig,
    envelope: &ManagedBootstrapEnvelope,
    receipt: &BootstrapReceipt,
) -> Result<(), DaemonError> {
    if envelope.schema_version < 3 {
        return Ok(());
    }
    let expected = ManagedBootstrapGrantBinding::for_receipt(envelope, receipt);
    match ManagedBootstrapGrantBinding::read_for_receipt(&config.receipt_path)? {
        Some(existing)
            if existing.grant_binding_digest == expected.grant_binding_digest
                && existing.exchange_identity_digest == expected.exchange_identity_digest
                && (existing.generation.is_none() && existing.receipt_binding_digest.is_none()
                    || existing.generation == expected.generation
                        && existing.receipt_binding_digest == expected.receipt_binding_digest) =>
        {
            expected.persist_for_receipt(&config.receipt_path)
        }
        Some(_) => Err(bootstrap_error(
            "managed bootstrap grant binding conflicts with its exchanged receipt",
        )),
        None => Err(bootstrap_error(
            "managed bootstrap grant binding is missing before receipt persistence",
        )),
    }
}

fn validate_receipt_envelope_grant_binding(
    config: &BootstrapConfig,
    envelope: &ManagedBootstrapEnvelope,
    receipt: &BootstrapReceipt,
) -> Result<(), DaemonError> {
    if envelope.schema_version < 3 {
        return Ok(());
    }
    let expected = ManagedBootstrapGrantBinding::for_receipt(envelope, receipt);
    match ManagedBootstrapGrantBinding::read_for_receipt(&config.receipt_path)? {
        Some(binding) if binding == expected => Ok(()),
        Some(binding)
            if receipt.status == BootstrapReceiptStatus::Exchanged
                && binding.grant_binding_digest == expected.grant_binding_digest
                && binding.exchange_identity_digest == expected.exchange_identity_digest
                && binding.generation.is_none()
                && binding.receipt_binding_digest.is_none() =>
        {
            // Exchange receipt persistence precedes sidecar completion. If
            // restart lands in that interval, the exact pending envelope
            // digest and durable receipt are enough to complete the binding
            // without another Cloud exchange.
            expected.persist_for_receipt(&config.receipt_path)
        }
        Some(_) => Err(bootstrap_error(
            "managed bootstrap grant binding does not match its present envelope",
        )),
        None => Err(bootstrap_error(
            "managed bootstrap receipt and envelope have no durable grant binding; their relationship is ambiguous",
        )),
    }
}

fn remove_bound_envelope(
    config: &BootstrapConfig,
    expected: &ManagedBootstrapEnvelope,
) -> Result<(), DaemonError> {
    if config.envelope_path == std::path::Path::new(state::PROTECTED_MANAGED_BOOTSTRAP_PATH) {
        return Ok(());
    }
    if !config.envelope_path.exists() {
        return Ok(());
    }
    let current = ManagedBootstrapEnvelope::read(&config.envelope_path)?;
    if current.grant_binding_digest() != expected.grant_binding_digest() {
        return Err(bootstrap_error(
            "managed bootstrap envelope changed before its grant was removed",
        ));
    }
    remove_envelope(&config.envelope_path)
}

fn validate_profile(
    profile: &PersistedCloudRelayProfile,
    receipt: &BootstrapReceipt,
) -> Result<(), DaemonError> {
    if profile.machine_id.as_deref() != Some(receipt.machine_id.as_str())
        || profile
            .machine_credential
            .as_deref()
            .is_none_or(|value| !valid_secret(value, "mcred_"))
        || !valid_managed_relay_url(&profile.relay_url)
        || receipt
            .context_plan
            .as_ref()
            .and_then(ManagedKernelContextPlan::source_binding)
            .is_some_and(|source| source.relay_realm_id != profile.realm_id)
    {
        return Err(bootstrap_error(
            "managed Cloud profile does not match its receipt",
        ));
    }
    Ok(())
}

fn persisted_profile(profile: ManagedCloudRelayProfile) -> PersistedCloudRelayProfile {
    PersistedCloudRelayProfile {
        kernel_id: None,
        kernel_credential: None,
        kernel_public_key_thumbprint: None,
        api_url: profile.api_url,
        email: profile.email,
        account_id: profile.account_id,
        user_id: profile.user_id,
        account_slug: profile.account_slug,
        realm_id: profile.realm_id,
        relay_url: profile.relay_url,
        issuer_id: profile.issuer_id,
        client_id: None,
        client_alias: None,
        machine_id: Some(profile.machine_id),
        machine_credential: Some(profile.machine_credential),
        cloud_session_token: None,
        cloud_session_expires_at_ms: None,
        kernel_unlinked: false,
        kernel_removal_pending: false,
        token_expires_at_ms: None,
        direct_lease_public_key: None,
    }
}

fn normalized_api_url(value: &str) -> String {
    value.trim().trim_end_matches('/').to_string()
}

fn valid_managed_relay_url(value: &str) -> bool {
    url::Url::parse(value).ok().is_some_and(|url| {
        let safe_components = url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none();
        safe_components
            && ((url.scheme() == "wss" && url.host_str().is_some())
                || (url.scheme() == "ws"
                    && url
                        .host_str()
                        .is_some_and(|host| matches!(host, "127.0.0.1" | "localhost" | "::1"))))
    })
}

fn bootstrap_error(message: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "bootstrap managed kernel",
        message: message.to_string(),
    }
}

fn jittered(delay: Duration) -> Duration {
    let millis = delay.as_millis().min(u64::MAX as u128) as u64;
    let minimum = millis.saturating_mul(4) / 5;
    let maximum = millis.saturating_mul(6) / 5;
    Duration::from_millis(rand::thread_rng().gen_range(minimum..=maximum.max(minimum)))
}

#[cfg(test)]
mod tests;
