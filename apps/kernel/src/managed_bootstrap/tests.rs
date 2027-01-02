use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use base64::Engine;
use chrono::{TimeZone, Utc};
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};

use super::cloud::{
    BootstrapCloudClient, ConfirmRequest, ConfirmResponse, ExchangeRequest, ExchangeResponse,
    ManagedCloudRelayProfile, RuntimeIdentityReportResponse,
};
use super::prepare_managed_kernel;
use super::release::verify_release;
use super::runtime_identity::ManagedKernelRuntimeIdentityReport;
use super::state::{
    BootstrapConfig, BootstrapReceipt, BootstrapReceiptStatus, ManagedBootstrapEnvelope,
    ManagedBootstrapGrantBinding,
};
use super::supervisor::run_kernel_once;
use super::{
    offload_worker_vault_default_enabled, validate_envelope_receipt_compatibility,
    validate_runtime_identity_observation_binding, ConfirmedManagedKernelRegistration,
    ManagedKernelContextPlan, ManagedKernelPurpose, ManagedProviderTopology,
    MANAGED_KERNEL_PURPOSE_ENV, MANAGED_PROVIDER_TOPOLOGY_ENV,
};
use crate::config::{DaemonConfig, ManagedRuntimeIdentity, PersistedCloudRelayProfile};
use crate::error::DaemonError;

mod blank_enrollment;
mod disposable_worker;
mod lease_worker;

#[test]
fn ordinary_explicit_state_ignores_host_global_managed_receipt() {
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new("ordinary-global-receipt");
    let _restore = EnvironmentRestoreGuard::capture([
        "HOME",
        "CHARIOX_HOME",
        "CHARIOX_MANAGED_BOOTSTRAP_RECEIPT",
        MANAGED_PROVIDER_TOPOLOGY_ENV,
    ]);
    std::env::set_var("HOME", &fixture.config.process_home);
    std::env::set_var("CHARIOX_HOME", &fixture.config.chariox_home);
    std::env::remove_var("CHARIOX_MANAGED_BOOTSTRAP_RECEIPT");
    std::env::remove_var(MANAGED_PROVIDER_TOPOLOGY_ENV);
    let fallback = fixture.root.join("host-global-receipt.json");
    fs::write(&fallback, "not this ordinary kernel's receipt").unwrap();
    let registration =
        super::confirmed_managed_kernel_registration_with_receipt_fallback(fallback.clone());
    assert!(
        matches!(registration, Ok(None)),
        "ordinary startup must ignore a co-resident managed receipt"
    );
    assert_eq!(
        fs::read_to_string(&fallback).unwrap(),
        "not this ordinary kernel's receipt"
    );

    std::env::set_var("CHARIOX_MANAGED_BOOTSTRAP_RECEIPT", &fallback);
    assert!(
        super::confirmed_managed_kernel_registration_with_receipt_fallback(fallback.clone())
            .is_err(),
        "explicit managed registration must still fail closed without a topology"
    );
    std::env::remove_var("CHARIOX_MANAGED_BOOTSTRAP_RECEIPT");
    std::env::set_var(MANAGED_PROVIDER_TOPOLOGY_ENV, "invalid");
    assert!(
        super::confirmed_managed_kernel_registration_with_receipt_fallback(fallback).is_err(),
        "a configured invalid topology must still fail closed"
    );
}

#[test]
fn runtime_identity_observation_binding_requires_exact_confirmed_generation_and_current_identity() {
    let receipt = BootstrapReceipt {
        schema_version: 3,
        status: BootstrapReceiptStatus::Confirmed,
        environment_id: "environment-1".to_string(),
        machine_id: "machine-1".to_string(),
        kernel_id: "kernel-1".to_string(),
        generation: 4,
        relay_public_key: "relay-public-key".to_string(),
        runtime_release_digest: format!("sha256:{}", "a".repeat(64)),
        managed_repository_root: Some("/srv/path1 managed workspaces".to_string()),
        confirmed_at: Some("2026-09-22T00:00:00Z".to_string()),
        context_plan: None,
        purpose: None,
    };
    let registration = ConfirmedManagedKernelRegistration {
        environment_id: receipt.environment_id.clone(),
        machine_id: receipt.machine_id.clone(),
        kernel_id: receipt.kernel_id.clone(),
        context_plan: None,
    };
    let mut config = DaemonConfig::for_tests();
    config.daemon_id = receipt.kernel_id.clone();
    config.host_machine_id = receipt.machine_id.clone();
    config.relay_public_key = receipt.relay_public_key.clone();
    config.cloud_relay = Some(PersistedCloudRelayProfile {
        kernel_id: None,
        kernel_credential: None,
        kernel_public_key_thumbprint: None,
        api_url: "https://cloud.example.test".to_string(),
        user_id: "owner-1".to_string(),
        machine_id: Some(receipt.machine_id.clone()),
        machine_credential: Some(format!("mcred_{}", "b".repeat(40))),
        relay_url: "wss://relay.example.test".to_string(),
        ..PersistedCloudRelayProfile::default()
    });

    validate_runtime_identity_observation_binding(
        &config,
        &registration,
        &receipt,
        "environment-1",
        4,
    )
    .expect("exact current managed generation");
    assert!(validate_runtime_identity_observation_binding(
        &config,
        &registration,
        &receipt,
        "environment-2",
        4,
    )
    .is_err());
    assert!(validate_runtime_identity_observation_binding(
        &config,
        &registration,
        &receipt,
        "environment-1",
        3,
    )
    .is_err());

    let mut stale_registration = registration;
    stale_registration.kernel_id = "kernel-old".to_string();
    assert!(validate_runtime_identity_observation_binding(
        &config,
        &stale_registration,
        &receipt,
        "environment-1",
        4,
    )
    .is_err());
}

#[test]
fn legacy_initial_bootstrap_receipt_defaults_to_generation_one() {
    let receipt: BootstrapReceipt = serde_json::from_value(serde_json::json!({
        "schemaVersion": 1,
        "status": "confirmed",
        "environmentId": "environment-1",
        "machineId": "machine-1",
        "kernelId": "kernel-1",
        "relayPublicKey": "relay-public-key",
        "runtimeReleaseDigest": format!("sha256:{}", "a".repeat(64)),
        "confirmedAt": "2026-09-22T00:00:00Z"
    }))
    .expect("legacy receipt shape");
    assert_eq!(receipt.generation, 1);
}

struct FakeCloud {
    exchange_response: ExchangeResponse,
    exchange_calls: Mutex<Vec<ExchangeRequest>>,
    confirm_calls: Mutex<Vec<ConfirmRequest>>,
    fail_next_confirm: Mutex<bool>,
    confirm_after_child_marker: Mutex<Option<PathBuf>>,
}

impl FakeCloud {
    fn new(response: ExchangeResponse) -> Self {
        Self {
            exchange_response: response,
            exchange_calls: Mutex::new(Vec::new()),
            confirm_calls: Mutex::new(Vec::new()),
            fail_next_confirm: Mutex::new(false),
            confirm_after_child_marker: Mutex::new(None),
        }
    }
}

impl BootstrapCloudClient for FakeCloud {
    fn exchange(
        &self,
        _api_url: &str,
        request: &ExchangeRequest,
    ) -> Result<ExchangeResponse, DaemonError> {
        self.exchange_calls
            .lock()
            .expect("exchange calls")
            .push(request.clone());
        let mut response = self.exchange_response.clone();
        response.environment_id = request.environment_id.clone();
        response.kernel_id = request.kernel_id.clone();
        response.runtime_release_digest = request.runtime_release_digest.clone();
        response.cloud_relay.machine_id = request.machine_id.clone();
        Ok(response)
    }

    fn confirm(
        &self,
        _api_url: &str,
        request: &ConfirmRequest,
    ) -> Result<ConfirmResponse, DaemonError> {
        self.confirm_calls
            .lock()
            .expect("confirm calls")
            .push(request.clone());
        if let Some(marker) = self
            .confirm_after_child_marker
            .lock()
            .expect("confirmation marker")
            .as_ref()
        {
            for _ in 0..50 {
                if marker.exists() {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            if !marker.exists() {
                return Err(DaemonError::LocalTransport {
                    operation: "test managed bootstrap confirm",
                    message: "kernel child has not started".to_string(),
                });
            }
        }
        let mut fail = self.fail_next_confirm.lock().expect("fail next confirm");
        if *fail {
            *fail = false;
            return Err(DaemonError::LocalTransport {
                operation: "test managed bootstrap confirm",
                message: "transient confirmation failure".to_string(),
            });
        }
        Ok(ConfirmResponse {
            confirmed: true,
            observed_state: "awaiting_context".to_string(),
            managed_repository_root: self.exchange_response.managed_repository_root.clone(),
        })
    }

    fn report_runtime_identity(
        &self,
        _api_url: &str,
        request: &ManagedKernelRuntimeIdentityReport,
    ) -> Result<RuntimeIdentityReportResponse, DaemonError> {
        Ok(RuntimeIdentityReportResponse {
            accepted: true,
            environment_id: request.environment_id.clone(),
            generation: request.generation,
            observed_at: request.observed_at.clone(),
        })
    }
}

#[cfg(unix)]
#[test]
fn bootstrap_verifies_release_persists_identity_and_profile_then_resumes_without_token() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new("complete");
    let previous_home = std::env::var_os("CHARIOX_HOME");
    std::env::set_var("CHARIOX_HOME", &fixture.config.chariox_home);
    let cloud = FakeCloud::new(fixture.exchange_response());

    let mut prepared = prepare_managed_kernel(&fixture.config, &cloud, fixture.now)
        .expect("managed registration should exchange");
    assert_eq!(prepared.release.digest, fixture.release_digest);
    assert_eq!(prepared.release.kernel_binary, fixture.config.kernel_binary);
    assert!(fixture.config.envelope_path.exists());
    let receipt = BootstrapReceipt::read(&fixture.config.receipt_path)
        .expect("read receipt")
        .expect("receipt exists");
    assert_eq!(receipt.status, BootstrapReceiptStatus::Exchanged);
    assert_eq!(receipt.generation, 1);
    assert_eq!(
        receipt
            .context_plan
            .as_ref()
            .map(ManagedKernelContextPlan::context_id),
        Some("managed_ctx_bootstrap")
    );
    assert_eq!(
        cloud.exchange_calls.lock().expect("exchange calls").len(),
        1
    );
    assert!(cloud
        .confirm_calls
        .lock()
        .expect("confirm calls")
        .is_empty());
    *cloud
        .confirm_after_child_marker
        .lock()
        .expect("confirmation marker") = Some(fixture.kernel_started_marker.clone());
    let previous_topology = std::env::var_os(MANAGED_PROVIDER_TOPOLOGY_ENV);
    std::env::set_var(MANAGED_PROVIDER_TOPOLOGY_ENV, "shared_host");

    run_kernel_once(
        &fixture.config,
        &prepared.release,
        &mut prepared.confirmation,
        &cloud,
        ManagedProviderTopology::SharedHost,
    )
    .expect("kernel child should start before relay-ready confirmation");
    assert!(prepared.confirmation.is_none());
    assert_eq!(
        fs::read_to_string(&fixture.kernel_started_marker).expect("kernel launch record"),
        "exchanged\nconfirmed\n",
        "the relay-presence child must be replaced by a kernel that loads the confirmed receipt"
    );
    assert!(!fixture.config.envelope_path.exists());
    assert_eq!(
        BootstrapReceipt::read(&fixture.config.receipt_path)
            .expect("read confirmed receipt")
            .expect("confirmed receipt")
            .status,
        BootstrapReceiptStatus::Confirmed
    );
    assert_eq!(cloud.confirm_calls.lock().expect("confirm calls").len(), 1);

    let daemon_config = fs::read_to_string(
        fixture
            .config
            .chariox_home
            .join("daemon")
            .join("config.json"),
    )
    .expect("managed daemon config");
    assert!(daemon_config.contains("mcred_"));
    assert!(!daemon_config.contains(&fixture.token));
    let receipt_bytes = fs::read_to_string(&fixture.config.receipt_path).expect("receipt bytes");
    assert!(!receipt_bytes.contains(&fixture.token));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(
                fixture
                    .config
                    .chariox_home
                    .join("daemon")
                    .join("config.json")
            )
            .expect("daemon config metadata")
            .permissions()
            .mode()
                & 0o777,
            0o600
        );
    }

    let resumed = prepare_managed_kernel(&fixture.config, &cloud, fixture.now)
        .expect("confirmed registration should resume offline");
    assert!(resumed.confirmation.is_none());
    assert_eq!(
        cloud.exchange_calls.lock().expect("exchange calls").len(),
        1
    );
    assert_eq!(cloud.confirm_calls.lock().expect("confirm calls").len(), 1);

    restore_env(MANAGED_PROVIDER_TOPOLOGY_ENV, previous_topology);
    restore_env("CHARIOX_HOME", previous_home);
}

#[test]
fn schema_two_bootstrap_persists_the_exact_managed_repository_root() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new("schema-two-repository-root");
    let previous_home = std::env::var_os("CHARIOX_HOME");
    std::env::set_var("CHARIOX_HOME", &fixture.config.chariox_home);
    fs::write(
        &fixture.config.envelope_path,
        serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 2,
            "controlPlaneUrl": "https://cloud.example.test",
            "environmentId": "managed-env-1",
            "token": fixture.token,
            "expiresAt": (fixture.now + chrono::Duration::minutes(1)).to_rfc3339(),
            "runtimeReleaseDigest": fixture.release_digest,
            "managedRepositoryRoot": "/srv/managed workspaces",
        }))
        .unwrap(),
    )
    .unwrap();
    let mut response = fixture.exchange_response();
    response.generation = Some(1);
    response.managed_repository_root = Some("/srv/managed workspaces".to_string());
    let cloud = FakeCloud::new(response);

    let mut prepared = prepare_managed_kernel(&fixture.config, &cloud, fixture.now)
        .expect("schema two bootstrap should exchange");
    assert!(prepared.confirmation.is_some());
    let receipt = BootstrapReceipt::read(&fixture.config.receipt_path)
        .unwrap()
        .unwrap();
    assert_eq!(receipt.schema_version, 2);
    assert_eq!(receipt.generation, 1);
    assert_eq!(
        receipt.managed_repository_root().unwrap(),
        "/srv/managed workspaces"
    );
    prepared
        .confirmation
        .take()
        .expect("confirmation remains pending")
        .confirm(&fixture.config, &cloud, fixture.now)
        .expect("schema two confirmation preserves the repository root");
    assert_eq!(cloud.confirm_calls.lock().expect("confirm calls").len(), 1);
    assert_eq!(
        BootstrapReceipt::read(&fixture.config.receipt_path)
            .unwrap()
            .unwrap()
            .managed_repository_root()
            .unwrap(),
        "/srv/managed workspaces"
    );

    match previous_home {
        Some(value) => std::env::set_var("CHARIOX_HOME", value),
        None => std::env::remove_var("CHARIOX_HOME"),
    }
}

#[test]
fn schema_three_exchange_receipt_and_confirmation_preserve_the_exact_repository_root() {
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new("schema-three-repository-root");
    let previous_home = std::env::var_os("CHARIOX_HOME");
    std::env::set_var("CHARIOX_HOME", &fixture.config.chariox_home);
    let repository_root = "/srv/path1 managed workspaces";
    let envelope = ManagedBootstrapEnvelope {
        schema_version: 3,
        control_plane_url: "https://cloud.example.test".to_string(),
        environment_id: "managed-env-1".to_string(),
        token: fixture.token.clone(),
        redeemed_grant_binding_digest: None,
        expires_at: (fixture.now + chrono::Duration::minutes(1)).to_rfc3339(),
        runtime_release_digest: fixture.release_digest.clone(),
        managed_repository_root: Some(repository_root.to_string()),
        confirmation_evidence: None,
        authority_data: None,
    };
    let identity = ManagedRuntimeIdentity {
        machine_id: "machine-1".to_string(),
        kernel_id: "kernel-1".to_string(),
        relay_public_key: "relay-public-key".to_string(),
    };
    let mut config = fixture.config.clone();
    config.envelope_path = PathBuf::from(super::state::PROTECTED_MANAGED_BOOTSTRAP_PATH);
    let mut response = fixture.exchange_response();
    response.generation = Some(1);
    response.managed_repository_root = Some(repository_root.to_string());
    let cloud = FakeCloud::new(response);
    let release = verify_release(
        &fixture.config.manifest_path,
        &fixture.config.signature_path,
        &fixture.config.public_key_path,
        &fixture.release_digest,
        &fixture.config.kernel_binary,
    )
    .expect("fixture release is verified");

    let pending =
        super::begin_registration(&config, &cloud, fixture.now, &envelope, &identity, &release)
            .expect("schema three exchange succeeds")
            .expect("exchange requires confirmation");
    let receipt = BootstrapReceipt::read(&fixture.config.receipt_path)
        .expect("read exchanged receipt")
        .expect("receipt is persisted");
    assert_eq!(receipt.schema_version, 3);
    assert_eq!(receipt.generation, 1);
    assert_eq!(receipt.managed_repository_root().unwrap(), repository_root);
    assert_eq!(
        cloud.exchange_calls.lock().expect("exchange calls").len(),
        1
    );

    pending
        .confirm(&config, &cloud, fixture.now)
        .expect("schema three confirmation preserves the repository root");
    let confirmed = BootstrapReceipt::read(&fixture.config.receipt_path)
        .expect("read confirmed receipt")
        .expect("confirmed receipt remains persisted");
    assert_eq!(confirmed.status, BootstrapReceiptStatus::Confirmed);
    assert_eq!(
        confirmed.managed_repository_root().unwrap(),
        repository_root
    );
    assert_eq!(cloud.confirm_calls.lock().expect("confirm calls").len(), 1);
    assert_eq!(
        cloud.confirm_calls.lock().expect("confirm calls")[0]
            .confirmation_evidence
            .as_ref(),
        None,
        "generation one does not claim reimage evidence"
    );

    restore_env("CHARIOX_HOME", previous_home);
}

#[test]
fn schema_three_generation_two_exchange_rejects_a_stale_repository_root() {
    let fixture = Fixture::new("schema-three-stale-repository-root");
    let root = "/srv/path1 managed workspaces";
    let envelope = path1_test_envelope(&fixture.release_digest, root);
    let identity = path1_test_identity();
    let mut response = fixture.exchange_response();
    response.environment_id = envelope.environment_id.clone();
    response.kernel_id = identity.kernel_id.clone();
    response.generation = Some(2);
    response.runtime_release_digest = envelope.runtime_release_digest.clone();
    response.managed_repository_root = Some("/srv/old managed workspaces".to_string());
    response.cloud_relay.machine_id = identity.machine_id.clone();

    assert!(super::validate_exchange_response(&envelope, &identity, &response).is_err());
}

#[test]
fn path1_exchange_requires_cloud_generation_while_legacy_envelopes_keep_generation_one_fallback() {
    let fixture = Fixture::new("path1-exchange-explicit-generation");
    let identity = path1_test_identity();
    let mut envelope =
        path1_test_envelope(&fixture.release_digest, "/srv/path1 managed workspaces");
    let mut response = fixture.exchange_response();
    response.environment_id = envelope.environment_id.clone();
    response.kernel_id = identity.kernel_id.clone();
    response.runtime_release_digest = envelope.runtime_release_digest.clone();
    response.managed_repository_root = envelope.managed_repository_root.clone();
    response.cloud_relay.machine_id = identity.machine_id.clone();
    response.generation = None;

    assert!(
        super::validate_exchange_response(&envelope, &identity, &response).is_err(),
        "Path-1 must not bind a grant to an invented generation-one default"
    );

    envelope.schema_version = 2;
    assert_eq!(
        super::validate_exchange_response(&envelope, &identity, &response)
            .expect("legacy schema two exchange retains generation-one compatibility"),
        1
    );
}

#[test]
fn exchanged_receipt_completes_pending_binding_after_restart_without_reexchange() {
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new("path1-pending-binding-resume");
    let _restore = EnvironmentRestoreGuard::capture(["HOME", "CHARIOX_HOME"]);
    std::env::set_var("HOME", &fixture.config.process_home);
    std::env::set_var("CHARIOX_HOME", &fixture.config.chariox_home);
    crate::config::persist_managed_cloud_relay_profile(path1_test_profile())
        .expect("persist Cloud profile for restart");
    let mut config = fixture.config.clone();
    config.envelope_path = PathBuf::from(super::state::PROTECTED_MANAGED_BOOTSTRAP_PATH);
    let envelope = path1_test_envelope(&fixture.release_digest, "/srv/path1 managed workspaces");
    let identity = path1_test_identity();
    super::persist_or_validate_grant_binding(&config, &envelope, &identity)
        .expect("persist pending binding before exchange");
    let receipt = path1_test_receipt(
        &fixture.release_digest,
        1,
        BootstrapReceiptStatus::Exchanged,
    );
    receipt
        .persist(&config.receipt_path)
        .expect("persist exchange receipt before completing binding");
    let release = verify_release(
        &config.manifest_path,
        &config.signature_path,
        &config.public_key_path,
        &fixture.release_digest,
        &config.kernel_binary,
    )
    .expect("fixture release signature verifies");

    let resumed = super::resume_registration(
        &config,
        Some(&envelope),
        receipt.clone(),
        &identity,
        &release,
    )
    .expect("resume uses persisted exchange receipt");
    assert!(resumed.is_some());
    let binding = ManagedBootstrapGrantBinding::read_for_receipt(&config.receipt_path)
        .expect("read completed binding")
        .expect("resume completed the pending binding");
    assert_eq!(
        binding,
        ManagedBootstrapGrantBinding::for_receipt(&envelope, &receipt)
    );

    fs::remove_file(&config.receipt_path).expect("simulate missing receipt");
    assert!(super::persist_or_validate_grant_binding(&config, &envelope, &identity).is_err());
}

#[cfg(unix)]
#[test]
fn path1_confirmed_generation_two_recovers_after_ack_with_cleared_freshness() {
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new("path1-confirmed-generation-two-post-ack-recovery");
    let _restore = EnvironmentRestoreGuard::capture(["HOME", "CHARIOX_HOME"]);
    std::env::set_var("HOME", &fixture.config.process_home);
    std::env::set_var("CHARIOX_HOME", &fixture.config.chariox_home);
    crate::config::persist_managed_cloud_relay_profile(path1_test_profile())
        .expect("persist Cloud profile for restore path");
    let mut config = fixture.config.clone();
    config.envelope_path = PathBuf::from(super::state::PROTECTED_MANAGED_BOOTSTRAP_PATH);
    let envelope = path1_test_envelope(&fixture.release_digest, "/srv/path1 managed workspaces");
    let receipt = path1_test_receipt(
        &fixture.release_digest,
        2,
        BootstrapReceiptStatus::Confirmed,
    );
    receipt
        .persist(&config.receipt_path)
        .expect("persist Cloud-confirmed generation-two receipt");
    persist_path1_grant_binding(&config, &envelope, &receipt);
    let identity = path1_test_identity();
    let release = verify_release(
        &config.manifest_path,
        &config.signature_path,
        &config.public_key_path,
        &fixture.release_digest,
        &config.kernel_binary,
    )
    .expect("fixture release signature verifies");

    let cloud = FakeCloud::new(path1_test_cloud_response(
        &fixture.release_digest,
        "/srv/path1 managed workspaces",
    ));
    super::validate_envelope_receipt_compatibility(&envelope, &receipt)
        .expect("confirmed receipt may have cleared rebuild action after Cloud ACK");
    let resumed =
        super::resume_registration(&config, Some(&envelope), receipt, &identity, &release)
            .expect("bound confirmed generation-two receipt restores without reconfirming");
    assert!(resumed.is_none());
    let binding = ManagedBootstrapGrantBinding::read_for_receipt(&config.receipt_path)
        .expect("read durable grant binding")
        .expect("post-ACK grant binding survives reboot");
    assert_eq!(binding.generation, Some(2));
    assert!(
        !serde_json::to_string(&binding)
            .expect("serialize grant binding")
            .contains(&envelope.token),
        "the sidecar must never persist the bearer token"
    );
    assert!(cloud
        .exchange_calls
        .lock()
        .expect("exchange calls")
        .is_empty());
    assert!(cloud
        .confirm_calls
        .lock()
        .expect("confirm calls")
        .is_empty());
}

#[cfg(unix)]
#[test]
fn path1_grant_binding_survives_an_in_place_release_update() {
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new("path1-grant-binding-release-update");
    let config = fixture.config.clone();
    let envelope = path1_test_envelope(&fixture.release_digest, "/srv/path1 managed workspaces");
    let receipt = path1_test_receipt(
        &fixture.release_digest,
        2,
        BootstrapReceiptStatus::Confirmed,
    );
    // The upgrader installs the target receipt before the new supervisor first
    // reads the binding made at the provisioned release.
    persist_path1_grant_binding(&config, &envelope, &receipt);
    let mut updated = receipt.clone();
    updated.runtime_release_digest = format!("sha256:{}", "e".repeat(64));
    let mut other_generation = updated.clone();
    other_generation.generation = 3;
    assert!(
        super::validate_receipt_envelope_grant_binding(&config, &envelope, &other_generation)
            .is_err(),
        "the binding still binds the receipt's identity"
    );
    super::validate_envelope_receipt_compatibility(&envelope, &updated)
        .expect("a confirmed machine may run a release other than the provisioned one");
    super::validate_receipt_envelope_grant_binding(&config, &envelope, &updated)
        .expect("the binding is accepted under the updated receipt");
    assert_eq!(
        ManagedBootstrapGrantBinding::read_for_receipt(&config.receipt_path)
            .expect("read binding")
            .expect("binding exists"),
        ManagedBootstrapGrantBinding::for_receipt(&envelope, &updated),
        "the binding is rebound to the updated receipt"
    );
    super::validate_receipt_envelope_grant_binding(&config, &envelope, &receipt)
        .expect("a later release change keeps the grant binding");

    let mut exchanged = updated.clone();
    exchanged.status = BootstrapReceiptStatus::Exchanged;
    exchanged.confirmed_at = None;
    assert!(
        super::validate_envelope_receipt_compatibility(&envelope, &exchanged).is_err(),
        "before confirmation the receipt must still name the provisioned release"
    );
}

#[cfg(unix)]
#[test]
fn path1_grant_binding_rejects_distinct_token_and_claim_substitution() {
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new("path1-grant-binding-substitution");
    let config = fixture.config.clone();
    let original = path1_test_envelope(&fixture.release_digest, "/srv/path1 managed workspaces");
    let receipt = path1_test_receipt(
        &fixture.release_digest,
        2,
        BootstrapReceiptStatus::Confirmed,
    );
    persist_path1_grant_binding(&config, &original, &receipt);

    let mut distinct_token = original.clone();
    distinct_token.token = format!("mkboot_{}", "y".repeat(43));
    let mut changed_root = original.clone();
    changed_root.managed_repository_root = Some("/srv/other managed workspaces".to_string());
    let mut changed_volume_serial = original.clone();
    changed_volume_serial.confirmation_evidence = Some(serde_json::json!({"serial":"54321"}));
    let mut changed_volume_size = original.clone();
    changed_volume_size.confirmation_evidence = Some(serde_json::json!({"size":30}));
    let mut changed_release = original.clone();
    changed_release.runtime_release_digest = format!("sha256:{}", "d".repeat(64));
    let mut changed_generation = receipt.clone();
    changed_generation.generation = 1;
    let mut changed_machine = receipt.clone();
    changed_machine.machine_id = "different-machine".to_string();
    let mut changed_kernel = receipt.clone();
    changed_kernel.kernel_id = "different-kernel".to_string();
    let mut changed_relay_key = receipt.clone();
    changed_relay_key.relay_public_key = "different-relay-public-key".to_string();

    for (label, envelope, receipt) in [
        (
            "different token with identical claims",
            distinct_token,
            receipt.clone(),
        ),
        ("repository root", changed_root, receipt.clone()),
        ("data-volume serial", changed_volume_serial, receipt.clone()),
        ("data-volume size", changed_volume_size, receipt.clone()),
        ("release digest", changed_release, receipt.clone()),
        ("generation", original.clone(), changed_generation),
        ("runtime identity", original.clone(), changed_machine),
        ("kernel identity", original.clone(), changed_kernel),
        ("relay public key", original.clone(), changed_relay_key),
    ] {
        assert!(
            super::validate_receipt_envelope_grant_binding(&config, &envelope, &receipt).is_err(),
            "grant binding must reject substituted {label}"
        );
    }
}

#[cfg(unix)]
#[test]
fn confirmed_path1_receipt_does_not_delete_a_same_claims_different_token_envelope() {
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new("path1-confirmed-different-token-preserves-envelope");
    let _restore = EnvironmentRestoreGuard::capture(["HOME", "CHARIOX_HOME"]);
    std::env::set_var("HOME", &fixture.config.process_home);
    std::env::set_var("CHARIOX_HOME", &fixture.config.chariox_home);
    crate::config::persist_managed_cloud_relay_profile(path1_test_profile())
        .expect("persist Cloud profile for restore path");
    let mut config = fixture.config.clone();
    config.envelope_path = fixture.root.join("managed-bootstrap.json");
    let original = path1_test_envelope(&fixture.release_digest, "/srv/path1 managed workspaces");
    let original_bytes = serde_json::to_vec(&serde_json::json!({
        "schemaVersion": original.schema_version,
        "controlPlaneUrl": &original.control_plane_url,
        "environmentId": &original.environment_id,
        "token": &original.token,
        "expiresAt": &original.expires_at,
        "runtimeReleaseDigest": &original.runtime_release_digest,
        "managedRepositoryRoot": &original.managed_repository_root,
    }))
    .expect("serialize original envelope");
    fs::write(&config.envelope_path, original_bytes).expect("persist envelope fixture");
    let receipt = path1_test_receipt(
        &fixture.release_digest,
        2,
        BootstrapReceiptStatus::Confirmed,
    );
    receipt
        .persist(&config.receipt_path)
        .expect("persist confirmed receipt");
    persist_path1_grant_binding(&config, &original, &receipt);
    let mut substituted = original.clone();
    substituted.token = format!("mkboot_{}", "z".repeat(43));
    let identity = path1_test_identity();
    let release = verify_release(
        &config.manifest_path,
        &config.signature_path,
        &config.public_key_path,
        &fixture.release_digest,
        &config.kernel_binary,
    )
    .expect("fixture release signature verifies");

    assert!(
        super::resume_registration(&config, Some(&substituted), receipt, &identity, &release,)
            .is_err()
    );
    assert!(config.envelope_path.exists());
    let retained: ManagedBootstrapEnvelope =
        serde_json::from_slice(&fs::read(&config.envelope_path).expect("read retained envelope"))
            .expect("decode retained envelope");
    assert_eq!(
        retained.grant_binding_digest(),
        original.grant_binding_digest(),
        "the rejected substituted token must not replace or remove the original envelope"
    );
}

/// Root blanks the bearer token once the control plane confirmed the enrollment (MP-08/MP-11).
fn redeemed_envelope_json(original: &ManagedBootstrapEnvelope) -> serde_json::Value {
    serde_json::json!({
        "schemaVersion": original.schema_version,
        "controlPlaneUrl": &original.control_plane_url,
        "environmentId": &original.environment_id,
        "token": "",
        "redeemedGrantBindingDigest": original.grant_binding_digest(),
        "expiresAt": &original.expires_at,
        "runtimeReleaseDigest": &original.runtime_release_digest,
        "managedRepositoryRoot": &original.managed_repository_root,
    })
}

#[cfg(unix)]
#[test]
fn confirmed_machine_restores_with_a_redeemed_bootstrap_grant() {
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new("path1-redeemed-grant-restores");
    let _restore = EnvironmentRestoreGuard::capture(["HOME", "CHARIOX_HOME"]);
    std::env::set_var("HOME", &fixture.config.process_home);
    std::env::set_var("CHARIOX_HOME", &fixture.config.chariox_home);
    crate::config::persist_managed_cloud_relay_profile(path1_test_profile())
        .expect("persist Cloud profile for restore path");
    let mut config = fixture.config.clone();
    config.envelope_path = PathBuf::from(super::state::PROTECTED_MANAGED_BOOTSTRAP_PATH);
    let original = path1_test_envelope(&fixture.release_digest, "/srv/path1 managed workspaces");
    let redeemed: ManagedBootstrapEnvelope =
        serde_json::from_value(redeemed_envelope_json(&original))
            .expect("decode redeemed envelope");
    redeemed
        .validate(true)
        .expect("a redeemed protected envelope is valid");
    assert!(redeemed.token.is_empty());
    assert_eq!(
        redeemed.grant_binding_digest(),
        original.grant_binding_digest(),
        "blanking the token must not change the grant binding"
    );
    let receipt = path1_test_receipt(
        &fixture.release_digest,
        2,
        BootstrapReceiptStatus::Confirmed,
    );
    persist_path1_grant_binding(&config, &original, &receipt);
    let identity = path1_test_identity();
    let release = verify_release(
        &config.manifest_path,
        &config.signature_path,
        &config.public_key_path,
        &fixture.release_digest,
        &config.kernel_binary,
    )
    .expect("fixture release signature verifies");

    super::validate_envelope_receipt_compatibility(&redeemed, &receipt)
        .expect("a confirmed receipt accepts the redeemed envelope");
    let resumed = super::resume_registration(
        &config,
        Some(&redeemed),
        receipt.clone(),
        &identity,
        &release,
    )
    .expect("a confirmed machine restarts with the redeemed envelope");
    assert!(resumed.is_none());

    let mut exchanged = receipt;
    exchanged.status = BootstrapReceiptStatus::Exchanged;
    exchanged.confirmed_at = None;
    assert!(
        super::validate_envelope_receipt_compatibility(&redeemed, &exchanged).is_err(),
        "a redeemed grant cannot finish an exchange that Cloud has not confirmed"
    );
    let cloud = FakeCloud::new(path1_test_cloud_response(
        &fixture.release_digest,
        "/srv/path1 managed workspaces",
    ));
    assert!(super::prepare_managed_kernel_with_documents_for_test(
        &config,
        &cloud,
        fixture.now,
        exchanged,
        redeemed.clone(),
    )
    .is_err());
    assert!(
        super::begin_registration(&config, &cloud, fixture.now, &redeemed, &identity, &release)
            .is_err(),
        "a redeemed grant cannot start a registration"
    );
    assert!(cloud
        .exchange_calls
        .lock()
        .expect("exchange calls")
        .is_empty());
}

#[cfg(unix)]
#[test]
fn root_blanks_the_token_only_of_the_grant_bound_to_the_confirmed_receipt() {
    use super::grant_redemption::{redeem_if_confirmed, Redemption};
    use std::os::unix::fs::PermissionsExt;
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new("path1-root-blanks-redeemed-grant");
    let config = fixture.config.clone();
    let envelope_path = fixture.root.join("managed-bootstrap.json");
    let original = path1_test_envelope(&fixture.release_digest, "/srv/path1 managed workspaces");
    let write_envelope = |value: serde_json::Value| {
        fs::write(
            &envelope_path,
            serde_json::to_vec(&value).expect("encode envelope"),
        )
        .expect("write envelope");
        fs::set_permissions(&envelope_path, fs::Permissions::from_mode(0o640))
            .expect("envelope mode");
    };
    let grant_json = serde_json::json!({
        "schemaVersion": original.schema_version,
        "controlPlaneUrl": &original.control_plane_url,
        "environmentId": &original.environment_id,
        "token": &original.token,
        "expiresAt": &original.expires_at,
        "runtimeReleaseDigest": &original.runtime_release_digest,
        "managedRepositoryRoot": &original.managed_repository_root,
    });
    write_envelope(grant_json.clone());
    let exchanged = path1_test_receipt(
        &fixture.release_digest,
        1,
        BootstrapReceiptStatus::Exchanged,
    );
    let confirmed = path1_test_receipt(
        &fixture.release_digest,
        1,
        BootstrapReceiptStatus::Confirmed,
    );
    let unchanged = || {
        fs::read(&envelope_path).expect("read envelope")
            == serde_json::to_vec(&grant_json).expect("encode")
    };

    assert_eq!(
        redeem_if_confirmed(&envelope_path, &config.receipt_path).expect("no receipt yet"),
        Redemption::Pending
    );
    exchanged
        .persist(&config.receipt_path)
        .expect("persist exchanged receipt");
    persist_path1_grant_binding(&config, &original, &exchanged);
    assert_eq!(
        redeem_if_confirmed(&envelope_path, &config.receipt_path).expect("exchanged receipt"),
        Redemption::Pending,
        "an exchange Cloud has not confirmed still needs the token"
    );
    assert!(unchanged());

    confirmed
        .persist(&config.receipt_path)
        .expect("persist confirmed receipt");
    let mut other_grant = confirmed.clone();
    other_grant.generation = 2;
    persist_path1_grant_binding(&config, &original, &other_grant);
    assert_eq!(
        redeem_if_confirmed(&envelope_path, &config.receipt_path).expect("mismatched binding"),
        Redemption::Pending,
        "a grant that is not bound to the confirmed receipt is kept"
    );
    assert!(unchanged());

    persist_path1_grant_binding(&config, &original, &confirmed);
    assert_eq!(
        redeem_if_confirmed(&envelope_path, &config.receipt_path).expect("bound grant"),
        Redemption::Redeemed
    );
    let bytes = fs::read(&envelope_path).expect("read blanked envelope");
    assert!(
        !String::from_utf8_lossy(&bytes).contains(&original.token),
        "the bearer token must be gone from the file"
    );
    assert_eq!(
        fs::metadata(&envelope_path)
            .expect("mode")
            .permissions()
            .mode()
            & 0o7777,
        0o640,
        "the supervisor keeps read access"
    );
    let blanked: ManagedBootstrapEnvelope =
        serde_json::from_slice(&bytes).expect("decode blanked envelope");
    blanked.validate(true).expect("blanked envelope is valid");
    assert!(blanked.token.is_empty());
    assert_eq!(
        blanked.confirmation_evidence,
        original.confirmation_evidence
    );
    super::validate_receipt_envelope_grant_binding(&config, &blanked, &confirmed)
        .expect("the binding survives the blanking");
    assert_eq!(
        redeem_if_confirmed(&envelope_path, &config.receipt_path).expect("second run"),
        Redemption::Redeemed
    );
}

#[test]
fn schema_two_bootstrap_rejects_a_cloud_repository_root_mismatch() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new("schema-two-repository-root-mismatch");
    let previous_home = std::env::var_os("CHARIOX_HOME");
    std::env::set_var("CHARIOX_HOME", &fixture.config.chariox_home);
    fs::write(
        &fixture.config.envelope_path,
        serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 2,
            "controlPlaneUrl": "https://cloud.example.test",
            "environmentId": "managed-env-1",
            "token": fixture.token,
            "expiresAt": (fixture.now + chrono::Duration::minutes(1)).to_rfc3339(),
            "runtimeReleaseDigest": fixture.release_digest,
            "managedRepositoryRoot": "/srv/expected",
        }))
        .unwrap(),
    )
    .unwrap();
    let mut response = fixture.exchange_response();
    response.managed_repository_root = Some("/srv/different".to_string());
    let cloud = FakeCloud::new(response);

    assert!(prepare_managed_kernel(&fixture.config, &cloud, fixture.now).is_err());

    match previous_home {
        Some(value) => std::env::set_var("CHARIOX_HOME", value),
        None => std::env::remove_var("CHARIOX_HOME"),
    }
}

#[test]
fn exchanged_registration_can_confirm_after_the_one_time_token_expires() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new("late-confirm");
    let previous_home = std::env::var_os("CHARIOX_HOME");
    std::env::set_var("CHARIOX_HOME", &fixture.config.chariox_home);
    let cloud = FakeCloud::new(fixture.exchange_response());
    *cloud.fail_next_confirm.lock().expect("fail confirm") = true;

    let prepared = prepare_managed_kernel(&fixture.config, &cloud, fixture.now)
        .expect("exchange should complete before confirmation");
    let pending = prepared
        .confirmation
        .expect("confirmation should remain pending");
    assert!(pending
        .confirm(&fixture.config, &cloud, fixture.now)
        .is_err());
    assert!(fixture.config.envelope_path.exists());
    assert_eq!(
        BootstrapReceipt::read(&fixture.config.receipt_path)
            .expect("read exchanged receipt")
            .expect("exchanged receipt")
            .status,
        BootstrapReceiptStatus::Exchanged
    );

    let after_expiry = fixture.now + chrono::Duration::minutes(10);
    pending
        .confirm(&fixture.config, &cloud, after_expiry)
        .expect("bound exchange should confirm after expiry");
    assert!(!fixture.config.envelope_path.exists());
    assert_eq!(
        cloud.exchange_calls.lock().expect("exchange calls").len(),
        1
    );
    assert_eq!(cloud.confirm_calls.lock().expect("confirm calls").len(), 2);

    restore_env("CHARIOX_HOME", previous_home);
}

#[test]
fn bootstrap_rejects_a_tampered_kernel_before_contacting_cloud() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new("tampered");
    let previous_home = std::env::var_os("CHARIOX_HOME");
    std::env::set_var("CHARIOX_HOME", &fixture.config.chariox_home);
    fs::write(&fixture.config.kernel_binary, b"tampered kernel").expect("tamper kernel");
    let cloud = FakeCloud::new(fixture.exchange_response());

    let error = prepare_managed_kernel(&fixture.config, &cloud, fixture.now)
        .expect_err("tampered release must fail");
    assert!(error.to_string().contains("kernel artifact digest"));
    assert!(cloud
        .exchange_calls
        .lock()
        .expect("exchange calls")
        .is_empty());
    assert!(cloud
        .confirm_calls
        .lock()
        .expect("confirm calls")
        .is_empty());

    restore_env("CHARIOX_HOME", previous_home);
}

#[test]
fn release_verifier_accepts_v2_identity_and_legacy_v1() {
    let fixture = Fixture::new("release-schema-compatibility");

    verify_release(
        &fixture.config.manifest_path,
        &fixture.config.signature_path,
        &fixture.config.public_key_path,
        &fixture.release_digest,
        &fixture.config.kernel_binary,
    )
    .expect("schema v2 release should verify");

    let legacy_digest = fixture.write_signed_manifest(serde_json::json!({
        "schemaVersion": 1,
        "artifacts": [fixture.kernel_artifact()],
    }));
    verify_release(
        &fixture.config.manifest_path,
        &fixture.config.signature_path,
        &fixture.config.public_key_path,
        &legacy_digest,
        &fixture.config.kernel_binary,
    )
    .expect("legacy schema v1 release should remain restart-compatible");
}

#[test]
fn release_verifier_rejects_retired_update_policy_metadata() {
    let fixture = Fixture::new("retired-update-policy");
    let digest = fixture.write_signed_manifest(serde_json::json!({
        "schemaVersion": 3, "managedUpdateEvidenceVersion": 1,
        "sourceCommit": "a".repeat(40), "sourceTree": "b".repeat(40),
        "artifacts": [fixture.kernel_artifact()],
    }));
    assert!(verify_release(
        &fixture.config.manifest_path,
        &fixture.config.signature_path,
        &fixture.config.public_key_path,
        &digest,
        &fixture.config.kernel_binary
    )
    .is_err());
}

#[test]
fn release_verifier_pins_installer_owned_release_symlinks() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new("release-installer-symlinks");
    let install_root = fixture.root.join("installed");
    let chariox_root = install_root.join("usr/lib/chariox");
    let kernel_facade = install_root.join("usr/local/bin/chariox-kernel");
    let manifest_facade = chariox_root.join("release-manifest.json");
    let signature_facade = chariox_root.join("release-manifest.sig");
    let public_key_facade = chariox_root.join("release-public-key");
    let kernel_bytes = fs::read(&fixture.config.kernel_binary).expect("read kernel fixture");
    let kernel_sha256 = format!("sha256:{:x}", Sha256::digest(&kernel_bytes));
    let release_digest = fixture.write_signed_manifest(serde_json::json!({
        "schemaVersion": 2,
        "sourceCommit": "a".repeat(40),
        "sourceTree": "b".repeat(40),
        "artifacts": [{
            "name": "chariox-kernel",
            "path": kernel_facade,
            "sha256": kernel_sha256,
        }],
    }));
    let release_name = release_digest
        .strip_prefix("sha256:")
        .expect("release digest prefix");
    let versioned = chariox_root.join("releases").join(release_name);
    let versioned_chariox = versioned.join("usr/lib/chariox");
    let versioned_kernel = versioned.join("usr/local/bin/chariox-kernel");
    fs::create_dir_all(&versioned_chariox).expect("create versioned release metadata");
    fs::create_dir_all(versioned_kernel.parent().expect("kernel parent"))
        .expect("create versioned release binary directory");
    fs::create_dir_all(kernel_facade.parent().expect("kernel facade parent"))
        .expect("create kernel facade directory");

    for (source, destination) in [
        (
            &fixture.config.manifest_path,
            versioned_chariox.join("release-manifest.json"),
        ),
        (
            &fixture.config.signature_path,
            versioned_chariox.join("release-manifest.sig"),
        ),
        (
            &fixture.config.public_key_path,
            versioned_chariox.join("release-public-key"),
        ),
        (&fixture.config.kernel_binary, versioned_kernel.clone()),
    ] {
        fs::rename(source, destination).expect("move file into versioned release");
    }
    symlink(
        format!("releases/{release_name}"),
        chariox_root.join("current"),
    )
    .expect("link current release");
    symlink(
        "current/usr/lib/chariox/release-manifest.json",
        &manifest_facade,
    )
    .expect("link release manifest");
    symlink(
        "current/usr/lib/chariox/release-manifest.sig",
        &signature_facade,
    )
    .expect("link release signature");
    symlink(
        "current/usr/lib/chariox/release-public-key",
        &public_key_facade,
    )
    .expect("link release public key");
    symlink(
        "../../../usr/lib/chariox/current/usr/local/bin/chariox-kernel",
        &kernel_facade,
    )
    .expect("link kernel binary");

    let verified = verify_release(
        &manifest_facade,
        &signature_facade,
        &public_key_facade,
        &release_digest,
        &kernel_facade,
    )
    .expect("installer-owned release symlinks should verify");
    assert_eq!(
        verified.kernel_binary,
        fs::canonicalize(&versioned_kernel).expect("canonical versioned kernel")
    );

    let external = fixture
        .root
        .join("external")
        .join("releases")
        .join(release_name);
    fs::create_dir_all(external.join("usr/lib/chariox"))
        .expect("create external metadata directory");
    fs::create_dir_all(external.join("usr/local/bin")).expect("create external binary directory");
    for relative in [
        "usr/lib/chariox/release-manifest.json",
        "usr/lib/chariox/release-manifest.sig",
        "usr/lib/chariox/release-public-key",
        "usr/local/bin/chariox-kernel",
    ] {
        fs::copy(versioned.join(relative), external.join(relative))
            .expect("copy external release file");
    }
    let next_current = chariox_root.join("current.external");
    symlink(&external, &next_current).expect("link external release");
    fs::rename(&next_current, chariox_root.join("current")).expect("pivot to external release");
    let external_error = verify_release(
        &manifest_facade,
        &signature_facade,
        &public_key_facade,
        &release_digest,
        &kernel_facade,
    )
    .expect_err("release paths outside the pinned versioned root must fail");
    assert!(external_error
        .to_string()
        .contains("outside the pinned release"));

    let second = chariox_root.join("releases").join("0".repeat(64));
    fs::create_dir_all(second.join("usr/local/bin")).expect("create second release");
    fs::write(
        second.join("usr/local/bin/chariox-kernel"),
        b"different kernel\n",
    )
    .expect("write second release kernel");
    let next_current = chariox_root.join("current.second");
    symlink(&second, &next_current).expect("link second release");
    fs::rename(&next_current, chariox_root.join("current")).expect("pivot current release");
    assert_eq!(
        fs::read(&verified.kernel_binary).expect("read pinned kernel"),
        kernel_bytes
    );
    assert_eq!(
        fs::read(&kernel_facade).expect("read pivoted kernel facade"),
        b"different kernel\n"
    );
}

#[test]
fn release_verifier_rejects_missing_or_invalid_v2_source_identity() {
    let fixture = Fixture::new("release-v2-identity");
    let invalid_manifests = [
        serde_json::json!({
            "schemaVersion": 2,
            "sourceTree": "b".repeat(40),
            "artifacts": [fixture.kernel_artifact()],
        }),
        serde_json::json!({
            "schemaVersion": 2,
            "sourceCommit": "a".repeat(40),
            "artifacts": [fixture.kernel_artifact()],
        }),
        serde_json::json!({
            "schemaVersion": 2,
            "sourceCommit": "A".repeat(40),
            "sourceTree": "b".repeat(40),
            "artifacts": [fixture.kernel_artifact()],
        }),
        serde_json::json!({
            "schemaVersion": 2,
            "sourceCommit": "a".repeat(40),
            "sourceTree": "g".repeat(40),
            "artifacts": [fixture.kernel_artifact()],
        }),
    ];

    for manifest in invalid_manifests {
        let digest = fixture.write_signed_manifest(manifest);
        let error = verify_release(
            &fixture.config.manifest_path,
            &fixture.config.signature_path,
            &fixture.config.public_key_path,
            &digest,
            &fixture.config.kernel_binary,
        )
        .expect_err("invalid schema v2 source identity must fail");
        assert!(error.to_string().contains("source identity is invalid"));
    }
}

#[test]
fn release_verifier_checks_digest_and_signature_before_manifest_identity() {
    let fixture = Fixture::new("release-signature-digest");

    let digest_error = verify_release(
        &fixture.config.manifest_path,
        &fixture.config.signature_path,
        &fixture.config.public_key_path,
        &format!("sha256:{}", "0".repeat(64)),
        &fixture.config.kernel_binary,
    )
    .expect_err("wrong managed release digest must fail");
    assert!(digest_error
        .to_string()
        .contains("digest does not match the managed environment"));

    fs::write(
        &fixture.config.signature_path,
        base64::engine::general_purpose::STANDARD.encode([0_u8; 64]),
    )
    .expect("replace release signature");
    let signature_error = verify_release(
        &fixture.config.manifest_path,
        &fixture.config.signature_path,
        &fixture.config.public_key_path,
        &fixture.release_digest,
        &fixture.config.kernel_binary,
    )
    .expect_err("invalid release signature must fail");
    assert!(signature_error
        .to_string()
        .contains("release manifest signature is invalid"));
}

#[test]
fn bootstrap_rejects_a_context_source_in_another_relay_realm() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new("context-realm-mismatch");
    let previous_home = std::env::var_os("CHARIOX_HOME");
    std::env::set_var("CHARIOX_HOME", &fixture.config.chariox_home);
    let mut response = fixture.exchange_response();
    response.context_plan = ManagedKernelContextPlan::source_project_for_tests(
        "managed_ctx_bootstrap",
        "realm-2",
        "source-kernel",
        &"a".repeat(64),
        "project-chariox",
    );
    let cloud = FakeCloud::new(response);

    let error = prepare_managed_kernel(&fixture.config, &cloud, fixture.now)
        .expect_err("a target outside the source realm must fail bootstrap");
    assert!(error
        .to_string()
        .contains("does not match the local identity"));
    assert!(!fixture.config.receipt_path.exists());

    restore_env("CHARIOX_HOME", previous_home);
}

#[test]
fn legacy_confirmed_receipt_remains_readable_without_context_authorization() {
    let fixture = Fixture::new("legacy-receipt");
    fs::create_dir_all(
        fixture
            .config
            .receipt_path
            .parent()
            .expect("receipt parent"),
    )
    .expect("create receipt parent");
    fs::write(
        &fixture.config.receipt_path,
        serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 1,
            "status": "confirmed",
            "environmentId": "managed-env-legacy",
            "machineId": "managed-machine-legacy",
            "kernelId": "managed-kernel-legacy",
            "relayPublicKey": "legacy-relay-public-key",
            "runtimeReleaseDigest": fixture.release_digest,
            "confirmedAt": fixture.now.to_rfc3339(),
        }))
        .expect("encode legacy receipt"),
    )
    .expect("write legacy receipt");

    let receipt = BootstrapReceipt::read(&fixture.config.receipt_path)
        .expect("read legacy receipt")
        .expect("legacy receipt exists");
    assert_eq!(receipt.status, BootstrapReceiptStatus::Confirmed);
    assert!(receipt.context_plan.is_none());
}

pub struct Fixture {
    root: crate::test_support::TestTempDir,
    pub config: BootstrapConfig,
    now: chrono::DateTime<Utc>,
    pub release_digest: String,
    token: String,
    kernel_started_marker: PathBuf,
}

impl Fixture {
    pub fn new(label: &str) -> Self {
        let owner = crate::test_support::TestTempDir::new(&format!("managed-bootstrap-{label}"));
        let root = owner.to_path_buf();
        let process_home = root.join("home");
        let chariox_home = process_home.join(".chariox");
        fs::create_dir_all(&process_home).expect("create process HOME");
        let kernel_binary = root.join("bin").join("chariox-kernel");
        fs::create_dir_all(kernel_binary.parent().expect("kernel parent"))
            .expect("create kernel parent");
        let kernel_fixture = b"#!/bin/sh\nreceipt=\"$CHARIOX_HOME/managed/bootstrap-receipt.json\"\nmarker=\"${CHARIOX_KERNEL_STARTED_MARKER:-$CHARIOX_HOME/managed/kernel-started}\"\nif grep -Eq '\"status\"[[:space:]]*:[[:space:]]*\"confirmed\"' \"$receipt\"; then\n  state=confirmed\nelif grep -Eq '\"status\"[[:space:]]*:[[:space:]]*\"exchanged\"' \"$receipt\"; then\n  state=exchanged\nelse\n  state=invalid\nfi\nprintf '%s\\n' \"$state\" >> \"$marker\"\ntest -s \"$CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE\"\nrm -f -- \"$CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE\"\nsleep 1\n";
        fs::write(&kernel_binary, kernel_fixture).expect("write kernel fixture");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&kernel_binary, fs::Permissions::from_mode(0o755))
                .expect("make kernel fixture executable");
        }
        let kernel_digest = format!("sha256:{:x}", Sha256::digest(kernel_fixture));
        let manifest = serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 2,
            "sourceCommit": "a".repeat(40),
            "sourceTree": "b".repeat(40),
            "artifacts": [{
                "name": "chariox-kernel",
                "path": kernel_binary.display().to_string(),
                "sha256": kernel_digest,
            }],
        }))
        .expect("encode release manifest");
        let release_digest = format!("sha256:{:x}", Sha256::digest(&manifest));
        let signing_key = SigningKey::from_bytes(&[7_u8; 32]);
        let signature = signing_key.sign(&manifest);
        let manifest_path = root.join("release-manifest.json");
        let signature_path = root.join("release-manifest.sig");
        let public_key_path = root.join("release-public-key");
        fs::write(&manifest_path, manifest).expect("write manifest");
        fs::write(
            &signature_path,
            base64::engine::general_purpose::STANDARD.encode(signature.to_bytes()),
        )
        .expect("write signature");
        fs::write(
            &public_key_path,
            base64::engine::general_purpose::STANDARD
                .encode(signing_key.verifying_key().to_bytes()),
        )
        .expect("write public key");
        let now = Utc.with_ymd_and_hms(2026, 8, 20, 14, 0, 0).unwrap();
        let token = format!("mkboot_{}", "a".repeat(43));
        let envelope_path = root.join("managed-bootstrap.json");
        fs::write(
            &envelope_path,
            serde_json::to_vec(&serde_json::json!({
                "schemaVersion": 1,
                "controlPlaneUrl": "https://cloud.example.test",
                "environmentId": "managed-env-1",
                "token": token,
                "expiresAt": (now + chrono::Duration::minutes(1)).to_rfc3339(),
                "runtimeReleaseDigest": release_digest,
            }))
            .expect("encode envelope"),
        )
        .expect("write envelope");
        Self {
            config: BootstrapConfig {
                process_home,
                chariox_home: chariox_home.clone(),
                envelope_path,
                receipt_path: chariox_home.join("managed").join("bootstrap-receipt.json"),
                manifest_path,
                signature_path,
                public_key_path,
                kernel_binary,
                kernel_host: "127.0.0.1".to_string(),
                kernel_port: 43118,
            },
            root: owner,
            now,
            release_digest,
            token,
            kernel_started_marker: chariox_home.join("managed").join("kernel-started"),
        }
    }

    fn exchange_response(&self) -> ExchangeResponse {
        ExchangeResponse {
            environment_id: String::new(),
            kernel_id: String::new(),
            generation: Some(1),
            runtime_release_digest: String::new(),
            managed_repository_root: None,
            context_plan: ManagedKernelContextPlan::empty_for_tests("managed_ctx_bootstrap"),
            cloud_relay: ManagedCloudRelayProfile {
                api_url: "https://cloud.example.test".to_string(),
                email: "owner@example.test".to_string(),
                account_id: "account-1".to_string(),
                user_id: "owner-1".to_string(),
                account_slug: "account-one".to_string(),
                realm_id: "realm-1".to_string(),
                relay_url: "wss://relay.example.test".to_string(),
                issuer_id: "issuer-1".to_string(),
                machine_id: String::new(),
                machine_credential: format!("mcred_{}", "b".repeat(43)),
            },
        }
    }

    fn kernel_artifact(&self) -> serde_json::Value {
        serde_json::json!({
            "name": "chariox-kernel",
            "path": self.config.kernel_binary.display().to_string(),
            "sha256": format!(
                "sha256:{:x}",
                Sha256::digest(fs::read(&self.config.kernel_binary).expect("read kernel fixture"))
            ),
        })
    }

    fn write_signed_manifest(&self, manifest: serde_json::Value) -> String {
        let manifest = serde_json::to_vec(&manifest).expect("encode release manifest");
        let signing_key = SigningKey::from_bytes(&[7_u8; 32]);
        let signature = signing_key.sign(&manifest);
        fs::write(&self.config.manifest_path, &manifest).expect("write release manifest");
        fs::write(
            &self.config.signature_path,
            base64::engine::general_purpose::STANDARD.encode(signature.to_bytes()),
        )
        .expect("write release signature");
        format!("sha256:{:x}", Sha256::digest(&manifest))
    }
}

fn restore_env(name: &str, value: Option<std::ffi::OsString>) {
    match value {
        Some(value) => std::env::set_var(name, value),
        None => std::env::remove_var(name),
    }
}

/// Restores the captured environment variables when dropped. A failed assertion
/// unwinds through the drop too, so a failing test cannot leave a managed HOME,
/// CHARIOX_HOME or bootstrap receipt behind for every later test in the process.
#[cfg(unix)]
struct EnvironmentRestoreGuard {
    previous: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

#[cfg(unix)]
impl EnvironmentRestoreGuard {
    fn capture(names: impl IntoIterator<Item = &'static str>) -> Self {
        Self {
            previous: names
                .into_iter()
                .map(|name| (name, std::env::var_os(name)))
                .collect(),
        }
    }
}

#[cfg(unix)]
impl Drop for EnvironmentRestoreGuard {
    fn drop(&mut self) {
        for (name, value) in self.previous.drain(..) {
            restore_env(name, value);
        }
    }
}

#[cfg(unix)]
struct AttestedReleaseFixture {
    root: crate::test_support::TestTempDir,
    config: BootstrapConfig,
    release_digest: String,
    release_root: PathBuf,
    attestation_path: PathBuf,
    attestation_signature_path: PathBuf,
    receipt_path: PathBuf,
}

fn path1_test_envelope(
    runtime_release_digest: &str,
    managed_repository_root: &str,
) -> ManagedBootstrapEnvelope {
    ManagedBootstrapEnvelope {
        schema_version: 3,
        control_plane_url: "https://cloud.example.test".to_string(),
        environment_id: "managed-env-1".to_string(),
        token: format!("mkboot_{}", "x".repeat(43)),
        redeemed_grant_binding_digest: None,
        expires_at: "2026-09-27T00:00:00Z".to_string(),
        runtime_release_digest: runtime_release_digest.to_string(),
        managed_repository_root: Some(managed_repository_root.to_string()),
        authority_data: None,
        confirmation_evidence: None,
    }
}

fn persist_path1_grant_binding(
    config: &BootstrapConfig,
    envelope: &ManagedBootstrapEnvelope,
    receipt: &BootstrapReceipt,
) {
    ManagedBootstrapGrantBinding::for_receipt(envelope, receipt)
        .persist_for_receipt(&config.receipt_path)
        .expect("persist exact Path-1 grant binding");
}

fn path1_test_receipt(
    runtime_release_digest: &str,
    generation: u64,
    status: BootstrapReceiptStatus,
) -> BootstrapReceipt {
    BootstrapReceipt {
        schema_version: 3,
        status,
        environment_id: "managed-env-1".to_string(),
        machine_id: "managed-machine-1".to_string(),
        kernel_id: "managed-kernel-1".to_string(),
        generation,
        relay_public_key: "relay-public-key".to_string(),
        runtime_release_digest: runtime_release_digest.to_string(),
        managed_repository_root: Some("/srv/path1 managed workspaces".to_string()),
        confirmed_at: (status == BootstrapReceiptStatus::Confirmed)
            .then_some("2026-09-27T00:00:00Z".to_string()),
        context_plan: None,
        purpose: None,
    }
}

fn path1_test_identity() -> ManagedRuntimeIdentity {
    ManagedRuntimeIdentity {
        machine_id: "managed-machine-1".to_string(),
        kernel_id: "managed-kernel-1".to_string(),
        relay_public_key: "relay-public-key".to_string(),
    }
}

fn path1_test_profile() -> PersistedCloudRelayProfile {
    PersistedCloudRelayProfile {
        kernel_id: None,
        kernel_credential: None,
        kernel_public_key_thumbprint: None,
        api_url: "https://cloud.example.test".to_string(),
        user_id: "owner-1".to_string(),
        machine_id: Some("managed-machine-1".to_string()),
        machine_credential: Some(format!("mcred_{}", "b".repeat(43))),
        relay_url: "wss://relay.example.test".to_string(),
        ..PersistedCloudRelayProfile::default()
    }
}

fn path1_test_cloud_response(
    runtime_release_digest: &str,
    managed_repository_root: &str,
) -> ExchangeResponse {
    ExchangeResponse {
        environment_id: "managed-env-1".to_string(),
        kernel_id: "managed-kernel-1".to_string(),
        generation: Some(2),
        runtime_release_digest: runtime_release_digest.to_string(),
        managed_repository_root: Some(managed_repository_root.to_string()),
        context_plan: ManagedKernelContextPlan::empty_for_tests("managed_ctx_bootstrap"),
        cloud_relay: ManagedCloudRelayProfile {
            api_url: "https://cloud.example.test".to_string(),
            email: "owner@example.test".to_string(),
            account_id: "account-1".to_string(),
            user_id: "owner-1".to_string(),
            account_slug: "account-one".to_string(),
            realm_id: "realm-1".to_string(),
            relay_url: "wss://relay.example.test".to_string(),
            issuer_id: "issuer-1".to_string(),
            machine_id: "managed-machine-1".to_string(),
            machine_credential: format!("mcred_{}", "b".repeat(43)),
        },
    }
}

#[cfg(unix)]
impl AttestedReleaseFixture {
    fn new(
        label: &str,
        attestation_source_commit: &str,
        attestation_source_tree: &str,
        target: &str,
    ) -> Self {
        Self::with_apps(
            label,
            attestation_source_commit,
            attestation_source_tree,
            target,
            None,
        )
    }

    fn with_apps(
        label: &str,
        attestation_source_commit: &str,
        attestation_source_tree: &str,
        target: &str,
        app_case: Option<&str>,
    ) -> Self {
        Self::with_extras(
            label,
            attestation_source_commit,
            attestation_source_tree,
            target,
            app_case,
            None,
        )
    }

    fn with_codecs(
        label: &str,
        attestation_source_commit: &str,
        attestation_source_tree: &str,
        target: &str,
        codec_case: &str,
    ) -> Self {
        Self::with_extras(
            label,
            attestation_source_commit,
            attestation_source_tree,
            target,
            None,
            Some(codec_case),
        )
    }

    fn with_extras(
        label: &str,
        attestation_source_commit: &str,
        attestation_source_tree: &str,
        target: &str,
        app_case: Option<&str>,
        codec_case: Option<&str>,
    ) -> Self {
        Self::with_builtin_apps(
            label,
            attestation_source_commit,
            attestation_source_tree,
            target,
            app_case,
            codec_case,
            "tree",
        )
    }

    fn with_builtin_apps(
        label: &str,
        attestation_source_commit: &str,
        attestation_source_tree: &str,
        target: &str,
        app_case: Option<&str>,
        codec_case: Option<&str>,
        builtin_apps_case: &str,
    ) -> Self {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let owner = crate::test_support::TestTempDir::new(&format!("release-evidence-{label}"));
        let root = owner.to_path_buf();
        let install_root = root.join("installed");
        let chariox_root = install_root.join("usr/lib/chariox");
        let kernel_facade = install_root.join("usr/local/bin/chariox-kernel");
        let kernel_bytes = b"#!/bin/sh\nverified-kernel\n";
        let kernel_digest = format!("sha256:{:x}", Sha256::digest(kernel_bytes));
        let supervisor_bytes = b"#!/bin/sh\nverified-bootstrap\n";
        let supervisor_digest = format!("sha256:{:x}", Sha256::digest(supervisor_bytes));
        let source_commit = "a".repeat(40);
        let source_tree = "b".repeat(40);
        let app_package = b"verified App package";
        let app_worker = b"verified App worker";
        let codec_entries: [(&str, &[u8]); 8] = [
            ("libavcodec.so.61", b"verified libavcodec"),
            ("libavutil.so.59", b"verified libavutil"),
            ("libva.so.2", b"verified libva"),
            ("libva-drm.so.2", b"verified libva-drm"),
            ("libdrm.so.2", b"verified libdrm"),
            (
                "COPYING.LGPLv2.1",
                b"GNU LESSER GENERAL PUBLIC LICENSE Version 2.1",
            ),
            (
                "COPYING.VAAPI-MIT",
                b"Permission is hereby granted, free of charge",
            ),
            ("FFMPEG-NOTICE.txt", b"FFmpeg 7.1.6 notice"),
        ];
        let builtin_app_ids: &[&str] = match builtin_apps_case {
            "boot-without-calendar" => &["mail"],
            "boot-without-mail" => &["calendar"],
            "boot-with-camera" => &["calendar", "camera", "mail"],
            case if case.starts_with("boot-") => &["calendar", "mail"],
            _ => &["mail"],
        };
        let builtin_app_pin: &[u8] = b"{\"publisher_id\":\"com.chariox\",\"key_id\":\"k1\",\"public_key_base64\":\"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\"}\n";
        let builtin_app_files = builtin_app_ids
            .iter()
            .flat_map(|id| {
                [
                    (
                        format!("com.chariox.{id}.chariox-app"),
                        format!("signed-{id}-archive\n").into_bytes(),
                    ),
                    (
                        format!("com.chariox.{id}.publisher.json"),
                        builtin_app_pin.to_vec(),
                    ),
                ]
            })
            .collect::<Vec<_>>();
        let builtin_apps_digest = {
            let mut hash = Sha256::new();
            hash.update(format!("directory:1:.:{}:", 0o755_u32));
            for (name, bytes) in &builtin_app_files {
                hash.update(format!(
                    "file:{}:{}:{}:{}:",
                    name.len(),
                    name,
                    0o644_u32,
                    bytes.len()
                ));
                hash.update(bytes);
            }
            format!("sha256:{:x}", hash.finalize())
        };
        let app_node_worker = b"verified Node App worker";
        // With the seven files below a full release: 128 files with the longest names.
        let filler = (0..if builtin_apps_case == "full" { 121 } else { 0 })
            .map(|index| format!("{index:x<128}"))
            .collect::<Vec<_>>();
        let filler_digest = format!("sha256:{:x}", Sha256::digest(b"filler"));
        let mut attestation = serde_json::json!({
            "schemaVersion": 1,
            "sourceCommit": attestation_source_commit,
            "sourceTree": attestation_source_tree,
            "target": target,
            "artifacts": [
                { "name": "chariox-kernel", "sha256": kernel_digest },
                { "name": "chariox-managed-bootstrap", "sha256": supervisor_digest },
                { "name": "chariox-relay", "sha256": format!("sha256:{}", "d".repeat(64)) },
            ],
        });
        if let Some(case) = app_case {
            let artifacts = attestation["artifacts"]
                .as_array_mut()
                .expect("artifact list");
            for (name, bytes) in [
                ("chariox-app-package", app_package.as_slice()),
                ("chariox-app-wasm-worker", app_worker.as_slice()),
                ("chariox-app-node-worker", app_node_worker.as_slice()),
            ] {
                artifacts.push(serde_json::json!({"name": name, "sha256": format!("sha256:{:x}", Sha256::digest(bytes))}));
            }
            match case {
                "partial" => {
                    artifacts.pop();
                }
                "wrong-name" => artifacts[4]["name"] = serde_json::json!("unknown-worker"),
                "wrong-digest" => {
                    artifacts[4]["sha256"] = serde_json::json!(format!("sha256:{}", "c".repeat(64)))
                }
                _ => {}
            }
        }
        if let Some(case) = codec_case {
            let artifacts = attestation["artifacts"]
                .as_array_mut()
                .expect("artifact list");
            for (name, bytes) in codec_entries {
                artifacts.push(serde_json::json!({"name": name, "sha256": format!("sha256:{:x}", Sha256::digest(bytes))}));
            }
            match case {
                "partial-attestation" => {
                    artifacts.pop();
                }
                "wrong-digest" => {
                    artifacts[3]["sha256"] = serde_json::json!(format!("sha256:{}", "e".repeat(64)))
                }
                _ => {}
            }
        }
        if builtin_apps_case != "missing-attestation" && builtin_apps_case != "absent" {
            let digest = if builtin_apps_case == "wrong-attestation-digest" {
                format!("sha256:{}", "f".repeat(64))
            } else {
                builtin_apps_digest.clone()
            };
            attestation["artifacts"]
                .as_array_mut()
                .expect("artifact list")
                .push(serde_json::json!({
                    "name": "chariox-builtin-apps",
                    "sha256": digest,
                }));
        }
        for name in &filler {
            attestation["artifacts"]
                .as_array_mut()
                .expect("artifact list")
                .push(serde_json::json!({"name": name, "sha256": filler_digest}));
        }
        let attestation = serde_json::to_vec(&attestation).expect("encode build attestation");
        let builder_key = SigningKey::from_bytes(&[8_u8; 32]);
        let attestation_signature = builder_key.sign(&attestation);
        let mut manifest = serde_json::json!({
            "schemaVersion": 2,
            "sourceCommit": source_commit,
            "sourceTree": source_tree,
            "artifacts": [
                {
                    "name": "chariox-kernel",
                    "path": kernel_facade.display().to_string(),
                    "sha256": kernel_digest,
                },
                {
                    "name": "chariox-managed-bootstrap",
                    "path": "/usr/local/bin/chariox-managed-bootstrap",
                    "sha256": supervisor_digest,
                },
                {
                    "name": "chariox-managed-bootstrap.service",
                    "path": "/etc/systemd/system/chariox-managed-bootstrap.service",
                    "sha256": format!("sha256:{:x}", Sha256::digest(b"[Service]")),
                },
                {
                    "name": "chariox-build-attestation",
                    "path": "/usr/lib/chariox/build-attestation.json",
                    "sha256": format!("sha256:{:x}", Sha256::digest(&attestation)),
                },
                {
                    "name": "chariox-build-attestation-signature",
                    "path": "/usr/lib/chariox/build-attestation.sig",
                    "sha256": format!(
                        "sha256:{:x}",
                        Sha256::digest(
                            base64::engine::general_purpose::STANDARD
                                .encode(attestation_signature.to_bytes())
                                .as_bytes()
                        )
                    ),
                },
                {
                    "name": "chariox-builder-public-key",
                    "path": "/usr/lib/chariox/builder-public-key",
                    "sha256": format!(
                        "sha256:{:x}",
                        Sha256::digest(
                            base64::engine::general_purpose::STANDARD
                                .encode(builder_key.verifying_key().to_bytes())
                                .as_bytes()
                        )
                    ),
                },
            ],
        });
        if app_case.is_some() {
            let artifacts = manifest["artifacts"]
                .as_array_mut()
                .expect("manifest artifact list");
            for (name, bytes) in [
                ("chariox-app-package", app_package.as_slice()),
                ("chariox-app-wasm-worker", app_worker.as_slice()),
                ("chariox-app-node-worker", app_node_worker.as_slice()),
            ] {
                if app_case == Some("missing-manifest") && name == "chariox-app-wasm-worker" {
                    continue;
                }
                artifacts.push(
                    serde_json::json!({"name": name, "path": format!("/usr/local/bin/{name}"),
                    "sha256": format!("sha256:{:x}", Sha256::digest(bytes))}),
                );
            }
        }
        if let Some(case) = codec_case {
            let artifacts = manifest["artifacts"]
                .as_array_mut()
                .expect("manifest artifact list");
            for (name, bytes) in codec_entries {
                if case == "incomplete-libs" && name != "libavcodec.so.61" {
                    continue;
                }
                if case == "missing-notice" && name == "FFMPEG-NOTICE.txt" {
                    continue;
                }
                let installed_path = if case == "wrong-path" && name == "libavcodec.so.61" {
                    format!("/usr/local/bin/{name}")
                } else {
                    format!("/usr/local/lib/chariox/display-codecs/{name}")
                };
                artifacts.push(serde_json::json!({
                    "name": name,
                    "path": installed_path,
                    "sha256": format!("sha256:{:x}", Sha256::digest(bytes)),
                }));
            }
        }
        match builtin_apps_case {
            "absent" => {}
            case if case.starts_with("boot-") => {
                let artifacts = manifest["artifacts"]
                    .as_array_mut()
                    .expect("manifest artifact list");
                for (name, bytes) in &builtin_app_files {
                    if case == "boot-without-calendar-pin"
                        && name == "com.chariox.calendar.publisher.json"
                    {
                        continue;
                    }
                    artifacts.push(serde_json::json!({
                        "name": name,
                        "path": format!("/usr/local/share/chariox/apps/{name}"),
                        "sha256": format!("sha256:{:x}", Sha256::digest(bytes)),
                    }));
                }
            }
            _ => {
                let installed_path = if builtin_apps_case == "wrong-path" {
                    "/usr/local/bin/chariox-builtin-apps"
                } else {
                    "/usr/local/share/chariox/apps"
                };
                manifest["artifacts"]
                    .as_array_mut()
                    .expect("manifest artifact list")
                    .push(serde_json::json!({
                        "name": "chariox-builtin-apps",
                        "path": installed_path,
                        "sha256": builtin_apps_digest,
                    }));
            }
        }
        for name in &filler {
            manifest["artifacts"]
                .as_array_mut()
                .expect("manifest artifact list")
                .push(serde_json::json!({
                    "name": name,
                    "path": format!("/usr/local/share/chariox/fill/{name}"),
                    "sha256": filler_digest,
                }));
        }
        if builtin_apps_case == "full" {
            assert_eq!(manifest["artifacts"].as_array().unwrap().len(), 128);
            assert!(attestation.len() > 16 * 1024);
        }
        let manifest = serde_json::to_vec(&manifest).expect("encode release manifest");
        let release_digest = format!("sha256:{:x}", Sha256::digest(&manifest));
        let release_name = release_digest
            .strip_prefix("sha256:")
            .expect("release digest prefix");
        let release_root = chariox_root.join("releases").join(release_name);
        let release_chariox_root = release_root.join("usr/lib/chariox");
        let release_kernel = release_root.join("usr/local/bin/chariox-kernel");
        let release_supervisor = release_root.join("usr/local/bin/chariox-managed-bootstrap");
        fs::create_dir_all(&release_chariox_root).expect("create release metadata directory");
        fs::create_dir_all(release_kernel.parent().expect("release kernel parent"))
            .expect("create release kernel directory");
        fs::create_dir_all(kernel_facade.parent().expect("kernel facade parent"))
            .expect("create kernel facade directory");
        fs::write(&release_kernel, kernel_bytes).expect("write kernel artifact");
        fs::write(&release_supervisor, supervisor_bytes).expect("write supervisor artifact");
        if app_case.is_some() {
            fs::write(
                release_root.join("usr/local/bin/chariox-app-package"),
                app_package,
            )
            .expect("write App package");
            fs::write(
                release_root.join("usr/local/bin/chariox-app-wasm-worker"),
                app_worker,
            )
            .expect("write App worker");
            fs::write(
                release_root.join("usr/local/bin/chariox-app-node-worker"),
                app_node_worker,
            )
            .expect("write Node App worker");
        }
        if codec_case.is_some() {
            let codec_dir = release_root.join("usr/local/lib/chariox/display-codecs");
            fs::create_dir_all(&codec_dir).expect("create release codec directory");
            for (name, bytes) in codec_entries {
                fs::write(codec_dir.join(name), bytes).expect("write release codec artifact");
            }
            if codec_case == Some("wrong-path") {
                fs::write(
                    release_root.join("usr/local/bin/libavcodec.so.61"),
                    codec_entries[0].1,
                )
                .expect("write misplaced codec artifact");
            }
        }
        for name in &filler {
            let folder = release_root.join("usr/local/share/chariox/fill");
            fs::create_dir_all(&folder).expect("create filler directory");
            fs::write(folder.join(name), b"filler").expect("write filler file");
        }
        if builtin_apps_case != "absent" {
            let apps_dir = release_root.join("usr/local/share/chariox/apps");
            fs::create_dir_all(&apps_dir).expect("create release built-in apps dir");
            fs::set_permissions(&apps_dir, fs::Permissions::from_mode(0o755))
                .expect("chmod built-in apps dir");
            for (name, bytes) in &builtin_app_files {
                let path = apps_dir.join(name);
                fs::write(&path, bytes).expect("write release built-in app file");
                fs::set_permissions(&path, fs::Permissions::from_mode(0o644))
                    .expect("chmod built-in app file");
            }
            if builtin_apps_case == "stray-file" {
                let path = apps_dir.join("._com.chariox.mail.chariox-app");
                fs::write(&path, b"appledouble\n").expect("write stray file");
                fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
            }
            if builtin_apps_case == "nested-dir" {
                fs::create_dir_all(apps_dir.join("nested")).expect("create nested dir");
            }
        }
        fs::write(
            release_chariox_root.join("build-attestation.json"),
            &attestation,
        )
        .expect("write build attestation");
        fs::write(
            release_chariox_root.join("build-attestation.sig"),
            base64::engine::general_purpose::STANDARD.encode(attestation_signature.to_bytes()),
        )
        .expect("write build attestation signature");
        fs::write(
            release_chariox_root.join("builder-public-key"),
            base64::engine::general_purpose::STANDARD
                .encode(builder_key.verifying_key().to_bytes()),
        )
        .expect("write builder public key");
        let release_signing_key = SigningKey::from_bytes(&[7_u8; 32]);
        let release_signature = release_signing_key.sign(&manifest);
        fs::write(
            release_chariox_root.join("release-manifest.json"),
            &manifest,
        )
        .expect("write release manifest");
        fs::write(
            release_chariox_root.join("release-manifest.sig"),
            base64::engine::general_purpose::STANDARD.encode(release_signature.to_bytes()),
        )
        .expect("write release signature");
        fs::write(
            release_chariox_root.join("release-public-key"),
            base64::engine::general_purpose::STANDARD
                .encode(release_signing_key.verifying_key().to_bytes()),
        )
        .expect("write release public key");
        symlink(
            format!("releases/{release_name}"),
            chariox_root.join("current"),
        )
        .expect("link current release");
        for (target, facade) in [
            (
                "current/usr/lib/chariox/release-manifest.json",
                chariox_root.join("release-manifest.json"),
            ),
            (
                "current/usr/lib/chariox/release-manifest.sig",
                chariox_root.join("release-manifest.sig"),
            ),
            (
                "current/usr/lib/chariox/release-public-key",
                chariox_root.join("release-public-key"),
            ),
        ] {
            symlink(target, facade).expect("link release facade");
        }
        symlink(
            "../../../usr/lib/chariox/current/usr/local/bin/chariox-kernel",
            &kernel_facade,
        )
        .expect("link kernel facade");

        let process_home = root.join("home");
        let chariox_home = process_home.join(".chariox");
        let receipt_path = chariox_home.join("managed/bootstrap-receipt.json");
        fs::create_dir_all(receipt_path.parent().expect("receipt parent"))
            .expect("create receipt parent");
        fs::write(
            &receipt_path,
            serde_json::to_vec(&serde_json::json!({
                "schemaVersion": 1,
                "status": "confirmed",
                "environmentId": "managed-env-1",
                "machineId": "managed-machine-1",
                "kernelId": "managed-kernel-1",
                "relayPublicKey": "relay-public-key",
                "runtimeReleaseDigest": release_digest,
                "confirmedAt": "2026-09-20T00:00:00Z",
            }))
            .expect("encode bootstrap receipt"),
        )
        .expect("write bootstrap receipt");

        Self {
            config: BootstrapConfig {
                process_home,
                chariox_home,
                envelope_path: root.join("managed-bootstrap.json"),
                receipt_path: receipt_path.clone(),
                manifest_path: chariox_root.join("release-manifest.json"),
                signature_path: chariox_root.join("release-manifest.sig"),
                public_key_path: chariox_root.join("release-public-key"),
                kernel_binary: kernel_facade,
                kernel_host: "127.0.0.1".to_string(),
                kernel_port: 43118,
            },
            root: owner,
            release_digest,
            release_root,
            attestation_path: release_chariox_root.join("build-attestation.json"),
            attestation_signature_path: release_chariox_root.join("build-attestation.sig"),
            receipt_path,
        }
    }
}

/// Point the release-evidence lookup at `fixture`. Release evidence requires an
/// explicit provider topology; shared_host verifies against the release's own
/// signing key, so tests that need Path 1 builder trust override it afterwards.
#[cfg(unix)]
fn set_release_evidence_env(fixture: &AttestedReleaseFixture) {
    std::env::set_var(MANAGED_PROVIDER_TOPOLOGY_ENV, "shared_host");
    std::env::set_var("HOME", &fixture.config.process_home);
    std::env::set_var("CHARIOX_HOME", &fixture.config.chariox_home);
    std::env::set_var(
        "CHARIOX_MANAGED_BOOTSTRAP_RECEIPT",
        &fixture.config.receipt_path,
    );
    std::env::set_var(
        "CHARIOX_MANAGED_RELEASE_MANIFEST",
        &fixture.config.manifest_path,
    );
    std::env::set_var(
        "CHARIOX_MANAGED_RELEASE_SIGNATURE",
        &fixture.config.signature_path,
    );
    std::env::set_var(
        "CHARIOX_MANAGED_RELEASE_PUBLIC_KEY",
        &fixture.config.public_key_path,
    );
    std::env::set_var(
        "CHARIOX_MANAGED_KERNEL_BINARY",
        &fixture.config.kernel_binary,
    );
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const RELEASE_EVIDENCE_ENV_NAMES: [&str; 8] = [
    "HOME",
    "CHARIOX_HOME",
    "CHARIOX_MANAGED_BOOTSTRAP_RECEIPT",
    "CHARIOX_MANAGED_RELEASE_MANIFEST",
    "CHARIOX_MANAGED_RELEASE_SIGNATURE",
    "CHARIOX_MANAGED_RELEASE_PUBLIC_KEY",
    "CHARIOX_MANAGED_KERNEL_BINARY",
    MANAGED_PROVIDER_TOPOLOGY_ENV,
];

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn managed_release_evidence_is_kernel_verified_from_active_release_and_receipt() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let fixture = AttestedReleaseFixture::new(
        "valid",
        &"a".repeat(40),
        &"b".repeat(40),
        "x86_64-unknown-linux-gnu",
    );
    let _restore = EnvironmentRestoreGuard::capture(RELEASE_EVIDENCE_ENV_NAMES);
    set_release_evidence_env(&fixture);

    std::env::remove_var(MANAGED_PROVIDER_TOPOLOGY_ENV);
    let missing_topology = super::authoritative_managed_release_evidence_from_env()
        .expect_err("release evidence must reject an unspecified provider topology");
    assert!(missing_topology
        .to_string()
        .contains("must be explicitly set to path1 or shared_host"));
    std::env::set_var(MANAGED_PROVIDER_TOPOLOGY_ENV, "shared_host");

    let evidence = super::authoritative_managed_release_evidence_from_env()
        .expect("valid managed release evidence should verify")
        .expect("confirmed managed receipt should produce release evidence");
    assert_eq!(evidence.runtime_release_digest, fixture.release_digest);
    assert_eq!(evidence.source_commit, "a".repeat(40));
    assert_eq!(evidence.source_tree, "b".repeat(40));
    assert_eq!(evidence.target, "x86_64-unknown-linux-gnu");
    assert_eq!(
        evidence.active_release_path,
        fixture.release_root.display().to_string()
    );
    assert!(evidence.manifest_signature_verified);
    assert!(evidence.manifest_digest_verified);
    assert!(evidence.kernel_artifact_verified);
    assert!(evidence.bootstrap_receipt_verified);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn path1_release_evidence_requires_the_external_builder_key() {
    crate::test_support::isolated_env_test!();
    use std::os::unix::fs::symlink;

    let _env = crate::env_lock::lock();
    let fixture = AttestedReleaseFixture::new(
        "external-builder-key",
        &"a".repeat(40),
        &"b".repeat(40),
        "x86_64-unknown-linux-gnu",
    );
    let _restore = EnvironmentRestoreGuard::capture(
        RELEASE_EVIDENCE_ENV_NAMES
            .into_iter()
            .chain([super::state::TRUSTED_BUILDER_PUBLIC_KEY_ENV]),
    );
    set_release_evidence_env(&fixture);
    std::env::set_var(MANAGED_PROVIDER_TOPOLOGY_ENV, "path1");
    std::env::remove_var(super::state::TRUSTED_BUILDER_PUBLIC_KEY_ENV);
    assert!(super::authoritative_managed_release_evidence_from_env().is_err());

    let packaged_key = fixture
        .release_root
        .join("usr/lib/chariox/builder-public-key");
    let external_key = fixture.root.join("etc/chariox/trusted-builder-public-key");
    fs::create_dir_all(external_key.parent().expect("external key parent"))
        .expect("create external key directory");
    fs::copy(&packaged_key, &external_key).expect("persist external key");
    std::env::set_var(super::state::TRUSTED_BUILDER_PUBLIC_KEY_ENV, &external_key);
    super::authoritative_managed_release_evidence_from_env()
        .expect("matching external builder key")
        .expect("confirmed release evidence");

    let other_key = SigningKey::from_bytes(&[9_u8; 32]);
    fs::write(
        &external_key,
        base64::engine::general_purpose::STANDARD.encode(other_key.verifying_key().to_bytes()),
    )
    .expect("replace external key");
    let mismatch = super::authoritative_managed_release_evidence_from_env()
        .expect_err("mismatched builder trust must fail");
    assert!(mismatch.to_string().contains("does not match"));

    fs::remove_file(&external_key).expect("remove test key");
    symlink(&packaged_key, &external_key).expect("link external key to package");
    assert!(super::authoritative_managed_release_evidence_from_env().is_err());
    std::env::set_var(super::state::TRUSTED_BUILDER_PUBLIC_KEY_ENV, &packaged_key);
    let image_key = super::authoritative_managed_release_evidence_from_env()
        .expect_err("key inside release image must fail");
    assert!(image_key
        .to_string()
        .contains("outside the managed release image"));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn managed_release_evidence_fails_closed_for_attestation_target_source_signature_artifact_receipt_and_layout_mismatch(
) {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    for (label, source_commit, source_tree, target, expected) in [
        (
            "source-mismatch",
            "c",
            "b",
            "x86_64-unknown-linux-gnu",
            "source identity or target",
        ),
        (
            "tree-mismatch",
            "a",
            "c",
            "x86_64-unknown-linux-gnu",
            "source identity or target",
        ),
        (
            "target-mismatch",
            "a",
            "b",
            "aarch64-unknown-linux-gnu",
            "source identity or target",
        ),
    ] {
        let source = format!("{source_commit}{source_commit}").repeat(20);
        let tree = format!("{source_tree}{source_tree}").repeat(20);
        let fixture = AttestedReleaseFixture::new(label, &source, &tree, target);
        let _restore = EnvironmentRestoreGuard::capture(RELEASE_EVIDENCE_ENV_NAMES);
        set_release_evidence_env(&fixture);
        let error = super::authoritative_managed_release_evidence_from_env()
            .expect_err("attestation identity mismatch must fail closed");
        assert!(error.to_string().contains(expected));
    }

    let receipt_fixture = AttestedReleaseFixture::new(
        "receipt-mismatch",
        &"a".repeat(40),
        &"b".repeat(40),
        "x86_64-unknown-linux-gnu",
    );
    let _restore = EnvironmentRestoreGuard::capture(RELEASE_EVIDENCE_ENV_NAMES);
    set_release_evidence_env(&receipt_fixture);
    fs::write(
        &receipt_fixture.receipt_path,
        serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 1,
            "status": "confirmed",
            "environmentId": "managed-env-1",
            "machineId": "managed-machine-1",
            "kernelId": "managed-kernel-1",
            "relayPublicKey": "relay-public-key",
            "runtimeReleaseDigest": format!("sha256:{}", "0".repeat(64)),
            "confirmedAt": "2026-09-20T00:00:00Z",
        }))
        .expect("encode stale receipt"),
    )
    .expect("write stale receipt");
    let receipt_error = super::authoritative_managed_release_evidence_from_env()
        .expect_err("receipt digest mismatch must fail closed");
    assert!(
        receipt_error.to_string().contains("release path")
            || receipt_error.to_string().contains("digest")
    );

    let fixture = AttestedReleaseFixture::new(
        "tamper",
        &"a".repeat(40),
        &"b".repeat(40),
        "x86_64-unknown-linux-gnu",
    );
    let _restore = EnvironmentRestoreGuard::capture(RELEASE_EVIDENCE_ENV_NAMES);
    set_release_evidence_env(&fixture);
    fs::write(&fixture.attestation_signature_path, "invalid")
        .expect("tamper attestation signature");
    let signature_error = super::authoritative_managed_release_evidence_from_env()
        .expect_err("attestation signature mismatch must fail closed");
    assert!(signature_error.to_string().contains("artifact digest"));
    fs::write(&fixture.attestation_path, "tampered").expect("tamper attestation");
    let artifact_error = super::authoritative_managed_release_evidence_from_env()
        .expect_err("pinned attestation mismatch must fail closed");
    assert!(artifact_error.to_string().contains("artifact digest"));

    let legacy = Fixture::new("unversioned-evidence");
    let layout_error = super::release::verify_release_evidence(
        &legacy.config.manifest_path,
        &legacy.config.signature_path,
        &legacy.config.public_key_path,
        &legacy.release_digest,
        &legacy.config.kernel_binary,
        None,
    )
    .expect_err("unversioned release layout must not produce authoritative evidence");
    assert!(layout_error.to_string().contains("active versioned layout"));
}

#[test]
fn local_disk_exchange_confirm_and_restore_bind_the_protected_grant() {
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new("local-disk-root");
    let previous_home = std::env::var_os("CHARIOX_HOME");
    std::env::set_var("CHARIOX_HOME", &fixture.config.chariox_home);
    let repository_root = "/srv/path1 managed workspaces";
    let envelope = ManagedBootstrapEnvelope {
        schema_version: 4,
        control_plane_url: "https://cloud.example.test".to_string(),
        environment_id: "managed-env-1".to_string(),
        token: fixture.token.clone(),
        redeemed_grant_binding_digest: None,
        expires_at: (fixture.now + chrono::Duration::minutes(1)).to_rfc3339(),
        runtime_release_digest: fixture.release_digest.clone(),
        managed_repository_root: Some(repository_root.to_string()),
        confirmation_evidence: None,
        authority_data: None,
    };
    envelope
        .validate(true)
        .expect("local disk envelope is protected and has no volume binding");
    assert!(
        envelope.validate(false).is_err(),
        "local disk bootstrap must be protected"
    );
    let mut wrong_volume = envelope.clone();
    wrong_volume.confirmation_evidence = Some(serde_json::json!({"proof":"substituted"}));
    wrong_volume
        .validate(true)
        .expect("the authority owns evidence interpretation");
    assert_ne!(
        wrong_volume.grant_binding_digest(),
        envelope.grant_binding_digest(),
        "a substituted proof changes the bound grant"
    );
    let identity = ManagedRuntimeIdentity {
        machine_id: "machine-1".to_string(),
        kernel_id: "kernel-1".to_string(),
        relay_public_key: "relay-public-key".to_string(),
    };
    let mut config = fixture.config.clone();
    config.envelope_path = PathBuf::from(super::state::PROTECTED_MANAGED_BOOTSTRAP_PATH);
    let mut response = fixture.exchange_response();
    response.generation = Some(1);
    response.managed_repository_root = Some(repository_root.to_string());
    let cloud = FakeCloud::new(response);
    let release = verify_release(
        &fixture.config.manifest_path,
        &fixture.config.signature_path,
        &fixture.config.public_key_path,
        &fixture.release_digest,
        &fixture.config.kernel_binary,
    )
    .expect("fixture release is verified");

    let pending =
        super::begin_registration(&config, &cloud, fixture.now, &envelope, &identity, &release)
            .expect("local disk exchange succeeds")
            .expect("exchange requires confirmation");
    let receipt = BootstrapReceipt::read(&fixture.config.receipt_path)
        .expect("read exchanged receipt")
        .expect("receipt is persisted");
    assert_eq!(receipt.schema_version, 4);
    assert_eq!(receipt.generation, 1);
    assert_eq!(receipt.managed_repository_root().unwrap(), repository_root);
    assert_eq!(
        cloud.exchange_calls.lock().expect("exchange calls").len(),
        1
    );

    pending
        .confirm(&config, &cloud, fixture.now)
        .expect("local disk confirmation preserves the repository root");
    let confirmed = BootstrapReceipt::read(&fixture.config.receipt_path)
        .expect("read confirmed receipt")
        .expect("confirmed receipt remains persisted");
    assert_eq!(confirmed.status, BootstrapReceiptStatus::Confirmed);
    assert_eq!(
        confirmed.managed_repository_root().unwrap(),
        repository_root
    );
    assert_eq!(cloud.confirm_calls.lock().expect("confirm calls").len(), 1);
    assert_eq!(
        cloud.confirm_calls.lock().expect("confirm calls")[0]
            .confirmation_evidence
            .as_ref(),
        None,
        "generation one does not claim reimage evidence"
    );

    let restored =
        super::resume_registration(&config, Some(&envelope), confirmed, &identity, &release)
            .expect("confirmed local disk registration restores");
    assert!(restored.is_none());
    assert_eq!(
        cloud.exchange_calls.lock().unwrap().len(),
        1,
        "restart must not exchange again"
    );
    assert_eq!(
        cloud.confirm_calls.lock().unwrap().len(),
        1,
        "restart must not confirm again"
    );
    restore_env("CHARIOX_HOME", previous_home);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn managed_release_evidence_accepts_current_app_attestation() {
    for case in [
        "valid",
        "partial",
        "wrong-name",
        "wrong-digest",
        "missing-manifest",
        "tampered-app",
    ] {
        let fixture = AttestedReleaseFixture::with_apps(
            case,
            &"a".repeat(40),
            &"b".repeat(40),
            "x86_64-unknown-linux-gnu",
            Some(case),
        );
        let trusted_builder = fixture.root.join("trusted-builder-public-key");
        fs::copy(
            fixture
                .release_root
                .join("usr/lib/chariox/builder-public-key"),
            &trusted_builder,
        )
        .expect("install independent builder pin");
        if case == "tampered-app" {
            fs::write(
                fixture
                    .release_root
                    .join("usr/local/bin/chariox-app-package"),
                "tampered",
            )
            .expect("tamper App package");
        }
        let result = super::release::verify_release_evidence(
            &fixture.config.manifest_path,
            &fixture.config.signature_path,
            &fixture.config.public_key_path,
            &fixture.release_digest,
            &fixture.config.kernel_binary,
            Some(&trusted_builder),
        );
        if case == "valid" {
            assert!(
                result.is_ok(),
                "current five-artifact release must verify: {result:?}"
            );
        } else {
            assert!(result.is_err(), "invalid App attestation must fail: {case}");
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn managed_release_evidence_verifies_display_codec_attestation() {
    for (case, expected_error) in [
        ("valid", None),
        (
            "incomplete-libs",
            Some("\"libavutil.so.59\" is not in the signed release"),
        ),
        (
            "missing-notice",
            Some("\"FFMPEG-NOTICE.txt\" is not in the signed release"),
        ),
        (
            "wrong-path",
            Some("/usr/local/bin/libavcodec.so.61 is outside the folders of Chariox"),
        ),
        (
            "wrong-digest",
            Some("\"libavcodec.so.61\" has another sha256"),
        ),
        (
            "tampered-codec",
            Some("libavcodec.so.61 artifact digest does not match"),
        ),
        (
            "partial-attestation",
            Some("\"FFMPEG-NOTICE.txt\" is missing in it"),
        ),
    ] {
        let fixture = AttestedReleaseFixture::with_codecs(
            case,
            &"a".repeat(40),
            &"b".repeat(40),
            "x86_64-unknown-linux-gnu",
            case,
        );
        let trusted_builder = fixture.root.join("trusted-builder-public-key");
        fs::copy(
            fixture
                .release_root
                .join("usr/lib/chariox/builder-public-key"),
            &trusted_builder,
        )
        .expect("install independent builder pin");
        if case == "tampered-codec" {
            fs::write(
                fixture
                    .release_root
                    .join("usr/local/lib/chariox/display-codecs/libavcodec.so.61"),
                "tampered",
            )
            .expect("tamper bundled codec library");
        }
        let result = super::release::verify_release_evidence(
            &fixture.config.manifest_path,
            &fixture.config.signature_path,
            &fixture.config.public_key_path,
            &fixture.release_digest,
            &fixture.config.kernel_binary,
            Some(&trusted_builder),
        );
        if let Some(fragment) = expected_error {
            let error = result.expect_err(&format!("invalid codec attestation must fail: {case}"));
            assert!(
                error.to_string().contains(fragment),
                "case {case}: expected '{fragment}' in '{error}'"
            );
        } else {
            assert!(
                result.is_ok(),
                "complete display codec and LGPL notice release must verify: {result:?}"
            );
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn managed_release_evidence_takes_the_signed_builtin_apps_and_refuses_unsigned_or_tampered() {
    for (case, expected_error) in [
        ("tree", None),
        ("full", None),
        ("boot-release", None),
        // The packagers decide which Apps a release has; the machine takes what is signed.
        ("absent", None),
        ("boot-without-calendar", None),
        ("boot-without-mail", None),
        ("boot-with-camera", None),
        (
            "boot-without-calendar-pin",
            Some("\"com.chariox.calendar.publisher.json\" is not in the signed release"),
        ),
        (
            "boot-tampered-calendar",
            Some("com.chariox.calendar.chariox-app"),
        ),
        (
            "missing-attestation",
            Some("\"chariox-builtin-apps\" is missing in it"),
        ),
        ("wrong-attestation-digest", Some("chariox-builtin-apps")),
        ("wrong-path", Some("chariox-builtin-apps")),
        ("stray-file", Some("unsupported file")),
        ("nested-dir", Some("flat")),
        ("tampered-mail", Some("chariox-builtin-apps")),
    ] {
        let fixture = AttestedReleaseFixture::with_builtin_apps(
            case,
            &"a".repeat(40),
            &"b".repeat(40),
            "x86_64-unknown-linux-gnu",
            None,
            None,
            if case == "tampered-mail" {
                "tree"
            } else {
                case
            },
        );
        let trusted_builder = fixture.root.join("trusted-builder-public-key");
        fs::copy(
            fixture
                .release_root
                .join("usr/lib/chariox/builder-public-key"),
            &trusted_builder,
        )
        .expect("install independent builder pin");
        if let "tampered-mail" | "boot-tampered-calendar" = case {
            use std::os::unix::fs::PermissionsExt;
            let id = case.rsplit('-').next().unwrap();
            let archive = fixture.release_root.join(format!(
                "usr/local/share/chariox/apps/com.chariox.{id}.chariox-app"
            ));
            fs::write(&archive, b"tampered-archive\n").expect("tamper built-in App");
            fs::set_permissions(&archive, fs::Permissions::from_mode(0o644)).unwrap();
        }
        let result = super::release::verify_release_evidence(
            &fixture.config.manifest_path,
            &fixture.config.signature_path,
            &fixture.config.public_key_path,
            &fixture.release_digest,
            &fixture.config.kernel_binary,
            Some(&trusted_builder),
        );
        if let Some(fragment) = expected_error {
            let error = result.expect_err(&format!("invalid built-in Apps case must fail: {case}"));
            assert!(
                error.to_string().contains(fragment),
                "case {case}: expected '{fragment}' in '{error}'"
            );
        } else {
            assert!(
                result.is_ok(),
                "valid built-in Apps case '{case}' must verify: {result:?}"
            );
        }
    }
}

#[test]
fn bootstrap_forwards_authority_evidence_without_interpreting_its_policy() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new("opaque-authority-evidence");
    let _restore = EnvironmentRestoreGuard::capture(["CHARIOX_HOME"]);
    std::env::set_var("CHARIOX_HOME", &fixture.config.chariox_home);
    let evidence =
        serde_json::json!({"authority": "example", "proof": {"device": 42}, "version": 7});
    let mut envelope: serde_json::Value =
        serde_json::from_slice(&fs::read(&fixture.config.envelope_path).unwrap()).unwrap();
    envelope["authorityData"] = serde_json::json!({"opaque": [1, 2, 3]});
    envelope["confirmationEvidence"] = evidence.clone();
    fs::write(
        &fixture.config.envelope_path,
        serde_json::to_vec(&envelope).unwrap(),
    )
    .unwrap();
    let cloud = FakeCloud::new(fixture.exchange_response());
    let prepared = prepare_managed_kernel(&fixture.config, &cloud, fixture.now).unwrap();
    prepared
        .confirmation
        .unwrap()
        .confirm(&fixture.config, &cloud, fixture.now)
        .unwrap();
    assert_eq!(
        cloud.confirm_calls.lock().unwrap()[0]
            .confirmation_evidence
            .as_ref(),
        Some(&evidence)
    );
}

#[test]
fn offload_job_purpose_persists_into_receipt_and_rejects_mismatches_or_invalid_values() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new("offload-job-purpose");
    let _restore = EnvironmentRestoreGuard::capture(["CHARIOX_HOME"]);
    std::env::set_var("CHARIOX_HOME", &fixture.config.chariox_home);

    let mut envelope: serde_json::Value =
        serde_json::from_slice(&fs::read(&fixture.config.envelope_path).unwrap()).unwrap();
    envelope["authorityData"] = serde_json::json!({"purpose": "bogus_purpose"});
    fs::write(
        &fixture.config.envelope_path,
        serde_json::to_vec(&envelope).unwrap(),
    )
    .unwrap();
    let invalid = ManagedBootstrapEnvelope::read(&fixture.config.envelope_path)
        .expect_err("unknown authorityData.purpose must fail closed");
    assert!(invalid.to_string().contains("purpose is invalid"));

    envelope["authorityData"] = serde_json::json!({"purpose": "offload_job"});
    fs::write(
        &fixture.config.envelope_path,
        serde_json::to_vec(&envelope).unwrap(),
    )
    .unwrap();
    let mut user_envelope = ManagedBootstrapEnvelope::read(&fixture.config.envelope_path).unwrap();
    let cloud = FakeCloud::new(fixture.exchange_response());
    let prepared = prepare_managed_kernel(&fixture.config, &cloud, fixture.now).unwrap();
    prepared
        .confirmation
        .unwrap()
        .confirm(&fixture.config, &cloud, fixture.now)
        .unwrap();

    let receipt = BootstrapReceipt::read(&fixture.config.receipt_path)
        .unwrap()
        .expect("confirmed receipt must exist");
    assert_eq!(receipt.purpose, Some(ManagedKernelPurpose::OffloadJob));
    assert_eq!(receipt.machine_purpose(), ManagedKernelPurpose::OffloadJob);

    user_envelope.authority_data = None;
    assert!(
        validate_envelope_receipt_compatibility(&user_envelope, &receipt).is_err(),
        "envelope and receipt purpose mismatch must fail closed"
    );
}

#[test]
fn offload_worker_defaults_to_empty_unlocked_process_memory_vault_while_user_machine_stays_encrypted(
) {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let fixture = Fixture::new("offload-vault-default");
    let _restore = EnvironmentRestoreGuard::capture([
        "HOME",
        "CHARIOX_HOME",
        MANAGED_PROVIDER_TOPOLOGY_ENV,
        MANAGED_KERNEL_PURPOSE_ENV,
        "CHARIOX_MANAGED_BOOTSTRAP_RECEIPT",
        "CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT",
        "CHARIOX_SLICE_MACHINE_ID",
    ]);
    std::env::set_var("HOME", &fixture.config.process_home);
    std::env::set_var("CHARIOX_HOME", &fixture.config.chariox_home);
    std::env::set_var(MANAGED_PROVIDER_TOPOLOGY_ENV, "shared_host");
    std::env::remove_var(MANAGED_KERNEL_PURPOSE_ENV);
    std::env::remove_var("CHARIOX_MANAGED_BOOTSTRAP_RECEIPT");
    std::env::remove_var("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT");
    std::env::remove_var("CHARIOX_SLICE_MACHINE_ID");

    let user_receipt_path = fixture.root.join("user-receipt.json");
    let offload_receipt_path = fixture.root.join("offload-receipt.json");
    let write_receipt = |path: &std::path::Path, purpose: Option<ManagedKernelPurpose>| {
        BootstrapReceipt {
            schema_version: 3,
            status: BootstrapReceiptStatus::Confirmed,
            environment_id: "managed-env-vault".to_string(),
            machine_id: "managed-machine-vault".to_string(),
            kernel_id: "managed-kernel-vault".to_string(),
            generation: 1,
            relay_public_key: "managed-public-key".to_string(),
            runtime_release_digest: format!("sha256:{}", "a".repeat(64)),
            managed_repository_root: Some("/home/chariox".to_string()),
            confirmed_at: Some("2026-09-20T20:00:00Z".to_string()),
            context_plan: None,
            purpose,
        }
        .persist(path)
        .unwrap();
    };
    write_receipt(&user_receipt_path, None);
    write_receipt(
        &offload_receipt_path,
        Some(ManagedKernelPurpose::OffloadJob),
    );

    assert!(!offload_worker_vault_default_enabled());
    let user_vault = crate::config::UserCredentialVaultConfig::default();
    assert_eq!(
        user_vault.backend,
        crate::config::CredentialVaultBackend::CharioxEncrypted,
        "regular and rented user_machine kernels must keep CharioxEncrypted by default"
    );

    // Explicit user_machine purpose marker keeps CharioxEncrypted.
    std::env::set_var(MANAGED_KERNEL_PURPOSE_ENV, "user_machine");
    std::env::set_var("CHARIOX_MANAGED_BOOTSTRAP_RECEIPT", &offload_receipt_path);
    assert!(
        !offload_worker_vault_default_enabled(),
        "user_machine purpose marker must keep CharioxEncrypted"
    );
    assert_eq!(
        crate::config::UserCredentialVaultConfig::default().backend,
        crate::config::CredentialVaultBackend::CharioxEncrypted
    );

    // Direct / local launch with an inherited CHARIOX_MANAGED_KERNEL_PURPOSE=offload_job but NO
    // confirmed managed bootstrap receipt must keep CharioxEncrypted and reject ProcessMemory.
    std::env::set_var(MANAGED_KERNEL_PURPOSE_ENV, "offload_job");
    std::env::remove_var("CHARIOX_MANAGED_BOOTSTRAP_RECEIPT");
    assert!(
        !offload_worker_vault_default_enabled(),
        "direct local launch with inherited env var must not enable volatile ProcessMemory Vault"
    );
    assert_eq!(
        crate::config::UserCredentialVaultConfig::default().backend,
        crate::config::CredentialVaultBackend::CharioxEncrypted
    );

    // Direct local launch inheriting BOTH CHARIOX_MANAGED_KERNEL_PURPOSE=offload_job AND a
    // co-resident offload receipt path, but with CHARIOX_HOME unset, must stay CharioxEncrypted.
    std::env::set_var("CHARIOX_MANAGED_BOOTSTRAP_RECEIPT", &offload_receipt_path);
    std::env::remove_var("CHARIOX_HOME");
    assert!(
        !offload_worker_vault_default_enabled(),
        "direct launch with both purpose and receipt inherited but no managed CHARIOX_HOME must stay encrypted"
    );
    assert_eq!(
        crate::config::UserCredentialVaultConfig::default().backend,
        crate::config::CredentialVaultBackend::CharioxEncrypted
    );
    std::env::set_var("CHARIOX_HOME", &fixture.config.chariox_home);

    // Managed user_machine confirmed receipt must stay CharioxEncrypted even if env is forced.
    std::env::set_var("CHARIOX_MANAGED_BOOTSTRAP_RECEIPT", &user_receipt_path);
    assert!(
        !offload_worker_vault_default_enabled(),
        "user_machine receipt must stay encrypted even if CHARIOX_MANAGED_KERNEL_PURPOSE is set"
    );
    assert_eq!(
        crate::config::UserCredentialVaultConfig::default().backend,
        crate::config::CredentialVaultBackend::CharioxEncrypted
    );

    // Supervised offload_job confirmed receipt + managed home + env enables empty, unlocked ProcessMemory Vault.
    std::env::set_var("CHARIOX_MANAGED_BOOTSTRAP_RECEIPT", &offload_receipt_path);
    assert!(offload_worker_vault_default_enabled());
    let offload_vault = crate::config::UserCredentialVaultConfig::default();
    assert_eq!(
        offload_vault.backend,
        crate::config::CredentialVaultBackend::ProcessMemory,
        "offload_job workers must default to volatile ProcessMemory Vault"
    );
    let secrets =
        crate::secret::RuntimeSecretService::with_vault_config(Vec::new(), &offload_vault)
            .expect("offload_job must allow ProcessMemory Vault without CHARIOX_SLICE_MACHINE_ID");
    assert!(
        secrets.list_handles().is_empty(),
        "offload worker Vault starts empty"
    );
    let status = crate::secret::process_memory_vault_status(&offload_vault.path);
    assert!(status.unlocked, "offload worker Vault starts unlocked");
    assert!(
        !status.awaiting_passphrase,
        "offload worker Vault must not wait for a passphrase"
    );
    assert!(
        status.path.as_os_str().is_empty(),
        "in-memory offload worker Vault reports no on-disk file path so clients hide Lock"
    );

    // LockCredentialVault must explicitly refuse on ProcessMemory rather than reporting locked
    // while leaving in-memory values usable.
    let mut daemon_config = crate::config::DaemonConfig::for_tests();
    daemon_config.user_config.credential_vault = offload_vault;
    let projection = crate::runtime::projection::DaemonConfigProjectionStore::new(daemon_config);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let lock_err = rt
        .block_on(
            crate::runtime::user_config_executor::execute_lock_credential_vault_request(
                &projection,
                crate::local::LockCredentialVaultRequest,
            ),
        )
        .expect_err("locking an in-memory offload worker Vault must return an explicit refusal");
    assert!(
        matches!(
            lock_err,
            DaemonError::VaultUnlock {
                code: "vault_lock_unsupported",
                retryable: false,
                ..
            }
        ),
        "unexpected lock error: {lock_err:?}"
    );
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn packaged_boot_release_passes_managed_bootstrap_evidence_verification() {
    use std::os::unix::fs::symlink;
    use std::path::Path;
    use std::process::Command;

    let temp = crate::test_support::TestTempDir::new("boot-release-evidence-parity");
    let root = temp.path();
    let inputs = root.join("inputs");
    let source = root.join("source");
    let packaged_dir = root.join("packaged");
    fs::create_dir_all(&inputs).unwrap();
    fs::create_dir_all(&source).unwrap();

    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("repo root");
    let elf_fixture = repo_root.join("scripts/lib/linux-elf-fixture.mjs");
    let elf_gen = Command::new("node")
        .args([
            "--input-type=module",
            "-e",
            "import { writeFileSync } from 'node:fs'; import { join } from 'node:path'; import { pathToFileURL } from 'node:url'; const { createMinimalLinuxElfFixture } = await import(pathToFileURL(process.argv[1]).href); const dir = process.argv[2]; for (const name of ['chariox-kernel','chariox-managed-bootstrap','chariox-relay','chariox-app-package','chariox-app-wasm-worker','chariox-app-node-worker']) writeFileSync(join(dir, name), createMinimalLinuxElfFixture('linux-x64', 'executable', name)); for (const name of ['libavcodec.so.61','libavutil.so.59','libva.so.2','libva-drm.so.2','libdrm.so.2']) writeFileSync(join(dir, name), createMinimalLinuxElfFixture('linux-x64', 'codec', name));",
            elf_fixture.to_str().unwrap(),
            inputs.to_str().unwrap(),
        ])
        .status()
        .expect("generate synthetic Linux ELF64 fixtures");
    assert!(
        elf_gen.success(),
        "synthetic Linux ELF64 fixture generation failed"
    );

    for (name, content) in [
        ("COPYING.LGPLv2.1", "LGPL 2.1\n"),
        ("COPYING.VAAPI-MIT", "MIT\n"),
        ("FFMPEG-NOTICE.txt", "FFmpeg notice\n"),
        ("agent-trigger-main.mjs", "export {};\n"),
        ("enrollment-observer.mjs", "export {}\n"),
        (
            "chariox-managed-bootstrap.service",
            "[Service]\nExecStart=/usr/local/bin/chariox-managed-bootstrap\n",
        ),
    ] {
        fs::write(inputs.join(name), content).unwrap();
    }

    fs::write(source.join("README"), "boot release source\n").unwrap();
    // The release carries the licence texts of its source.
    for name in ["LICENSE", "THIRD_PARTY_LICENSES.md"] {
        fs::write(source.join(name), "licence text\n").unwrap();
    }
    for args in [
        &["init", "-q"][..],
        &["add", "."][..],
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "boot source",
        ][..],
    ] {
        let status = Command::new("git")
            .arg("-C")
            .arg(&source)
            .args(args)
            .status()
            .expect("run git");
        assert!(status.success(), "git {:?} failed", args);
    }

    // Generate a real Ed25519 PKCS#8 PEM key for scripts/package-runtime-release.mjs.
    let key_pem = inputs.join("signing-key.pem");
    let keygen = Command::new("node")
        .args([
            "-e",
            "const { generateKeyPairSync } = require('node:crypto'); const fs = require('node:fs'); const { privateKey } = generateKeyPairSync('ed25519'); fs.writeFileSync(process.argv[1], privateKey.export({ type: 'pkcs8', format: 'pem' }), { mode: 0o600 });",
            key_pem.to_str().unwrap(),
        ])
        .status()
        .expect("generate Ed25519 signing key");
    assert!(keygen.success(), "node Ed25519 keygen failed");

    let builtin_apps_input = root.join("builtin-apps-input");
    fs::create_dir_all(&builtin_apps_input).unwrap();
    for id in ["calendar", "mail"] {
        fs::write(
            builtin_apps_input.join(format!("com.chariox.{id}.chariox-app")),
            format!("signed-{id}-archive\n"),
        )
        .unwrap();
        fs::write(
            builtin_apps_input.join(format!("com.chariox.{id}.publisher.json")),
            "{\"publisher_id\":\"com.chariox\",\"key_id\":\"k1\",\"public_key_base64\":\"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\"}\n",
    )
    .unwrap();
    }
    fs::write(inputs.join("workflow-publication-main.mjs"), "export {};\n").unwrap();

    let packager = repo_root.join("scripts/package-runtime-release.mjs");
    let missing_builtin = Command::new("node")
        .arg(&packager)
        .args([
            "--kernel",
            inputs.join("chariox-kernel").to_str().unwrap(),
            "--bootstrap",
            inputs.join("chariox-managed-bootstrap").to_str().unwrap(),
            "--enrollment-observer",
            inputs.join("enrollment-observer.mjs").to_str().unwrap(),
            "--bootstrap-unit",
            inputs
                .join("chariox-managed-bootstrap.service")
                .to_str()
                .unwrap(),
            "--app-package",
            inputs.join("chariox-app-package").to_str().unwrap(),
            "--worker",
            inputs.join("chariox-app-wasm-worker").to_str().unwrap(),
            "--node-worker",
            inputs.join("chariox-app-node-worker").to_str().unwrap(),
            "--relay",
            inputs.join("chariox-relay").to_str().unwrap(),
            "--avcodec",
            inputs.join("libavcodec.so.61").to_str().unwrap(),
            "--avutil",
            inputs.join("libavutil.so.59").to_str().unwrap(),
            "--ffmpeg-license",
            inputs.join("COPYING.LGPLv2.1").to_str().unwrap(),
            "--ffmpeg-notice",
            inputs.join("FFMPEG-NOTICE.txt").to_str().unwrap(),
            "--signing-key",
            key_pem.to_str().unwrap(),
            "--source",
            source.to_str().unwrap(),
            "--output",
            root.join("packaged-missing-apps").to_str().unwrap(),
        ])
        .output()
        .expect("run package-runtime-release.mjs without builtin-apps-dir");
    assert!(
        !missing_builtin.status.success(),
        "package-runtime-release.mjs must refuse when --builtin-apps-dir is omitted"
    );

    let output = Command::new("node")
        .arg(&packager)
        .args([
            "--kernel",
            inputs.join("chariox-kernel").to_str().unwrap(),
            "--bootstrap",
            inputs.join("chariox-managed-bootstrap").to_str().unwrap(),
            "--enrollment-observer",
            inputs.join("enrollment-observer.mjs").to_str().unwrap(),
            "--bootstrap-unit",
            inputs
                .join("chariox-managed-bootstrap.service")
                .to_str()
                .unwrap(),
            "--app-package",
            inputs.join("chariox-app-package").to_str().unwrap(),
            "--worker",
            inputs.join("chariox-app-wasm-worker").to_str().unwrap(),
            "--node-worker",
            inputs.join("chariox-app-node-worker").to_str().unwrap(),
            "--relay",
            inputs.join("chariox-relay").to_str().unwrap(),
            "--avcodec",
            inputs.join("libavcodec.so.61").to_str().unwrap(),
            "--avutil",
            inputs.join("libavutil.so.59").to_str().unwrap(),
            "--libva",
            inputs.join("libva.so.2").to_str().unwrap(),
            "--libva-drm",
            inputs.join("libva-drm.so.2").to_str().unwrap(),
            "--libdrm",
            inputs.join("libdrm.so.2").to_str().unwrap(),
            "--ffmpeg-license",
            inputs.join("COPYING.LGPLv2.1").to_str().unwrap(),
            "--vaapi-license",
            inputs.join("COPYING.VAAPI-MIT").to_str().unwrap(),
            "--ffmpeg-notice",
            inputs.join("FFMPEG-NOTICE.txt").to_str().unwrap(),
            "--workflow-publication-gateway",
            inputs
                .join("workflow-publication-main.mjs")
                .to_str()
                .unwrap(),
            "--agent-trigger-gateway",
            inputs.join("agent-trigger-main.mjs").to_str().unwrap(),
            "--builtin-apps-dir",
            builtin_apps_input.to_str().unwrap(),
            "--signing-key",
            key_pem.to_str().unwrap(),
            "--source",
            source.to_str().unwrap(),
            "--output",
            packaged_dir.to_str().unwrap(),
        ])
        .output()
        .expect("run package-runtime-release.mjs");
    assert!(
        output.status.success(),
        "package-runtime-release.mjs failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let summary: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("parse packager output");
    let digest = summary["digest"].as_str().expect("digest");
    let release_name = digest.strip_prefix("sha256:").expect("sha256 prefix");

    // Materialize the exact boot-release.mjs versioned layout inside `image/`.
    let image = root.join("image");
    let chariox_root = image.join("usr/lib/chariox");
    let release_root = chariox_root.join("releases").join(release_name);
    let manifest_bytes = fs::read(packaged_dir.join("release-manifest.json")).unwrap();
    let manifest_sig = fs::read(packaged_dir.join("release-manifest.sig")).unwrap();
    let manifest_json: serde_json::Value = serde_json::from_slice(&manifest_bytes).unwrap();
    for artifact in manifest_json["artifacts"].as_array().unwrap() {
        let name = artifact["name"].as_str().unwrap();
        let rel_path = artifact["path"]
            .as_str()
            .unwrap()
            .strip_prefix('/')
            .unwrap();
        let dest = release_root.join(rel_path);
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::copy(packaged_dir.join("artifacts").join(name), &dest).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = if rel_path.starts_with("usr/local/bin/") {
                0o755
            } else {
                0o644
            };
            fs::set_permissions(&dest, fs::Permissions::from_mode(mode)).unwrap();
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            release_root.join("usr/local/share/chariox/apps"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }
    let release_meta = release_root.join("usr/lib/chariox");
    fs::create_dir_all(&release_meta).unwrap();
    fs::write(release_meta.join("release-manifest.json"), &manifest_bytes).unwrap();
    fs::write(release_meta.join("release-manifest.sig"), &manifest_sig).unwrap();
    let builder_pub = fs::read(packaged_dir.join("artifacts/chariox-builder-public-key")).unwrap();
    fs::write(release_meta.join("release-public-key"), &builder_pub).unwrap();

    // Outside-image trusted builder public key pin.
    let trusted_builder_key = root.join("trusted-builder-public-key");
    fs::write(&trusted_builder_key, &builder_pub).unwrap();

    symlink(
        format!("releases/{release_name}"),
        chariox_root.join("current"),
    )
    .unwrap();
    for (target, facade) in [
        (
            "current/usr/lib/chariox/release-manifest.json",
            chariox_root.join("release-manifest.json"),
        ),
        (
            "current/usr/lib/chariox/release-manifest.sig",
            chariox_root.join("release-manifest.sig"),
        ),
        (
            "current/usr/lib/chariox/release-public-key",
            chariox_root.join("release-public-key"),
        ),
    ] {
        symlink(target, facade).unwrap();
    }
    let kernel_facade = image.join("usr/local/bin/chariox-kernel");
    fs::create_dir_all(kernel_facade.parent().unwrap()).unwrap();
    symlink(
        "../../../usr/lib/chariox/current/usr/local/bin/chariox-kernel",
        &kernel_facade,
    )
    .unwrap();

    let verified = super::release::verify_release_evidence_with_kernel_manifest_path(
        &chariox_root.join("release-manifest.json"),
        &chariox_root.join("release-manifest.sig"),
        &chariox_root.join("release-public-key"),
        digest,
        &kernel_facade,
        Path::new("/usr/local/bin/chariox-kernel"),
        Some(&trusted_builder_key),
    )
    .expect("package-runtime-release.mjs output must pass managed_bootstrap verification");
    assert_eq!(verified.digest, digest);
    assert_eq!(
        verified.source_commit,
        summary["sourceCommit"].as_str().unwrap()
    );
    assert_eq!(
        verified.source_tree,
        summary["sourceTree"].as_str().unwrap()
    );
    assert!(verified.manifest_signature_verified);
    assert!(verified.manifest_digest_verified);
    assert!(verified.kernel_artifact_verified);

    // Tampering with agent-trigger-main.mjs inside the release must fail closed.
    let gateway_path =
        release_root.join("usr/local/share/chariox/agent-trigger-gateway/agent-trigger-main.mjs");
    let original_gateway = fs::read(&gateway_path).unwrap();
    fs::write(&gateway_path, "tampered gateway\n").unwrap();
    let tampered_gateway = super::release::verify_release_evidence_with_kernel_manifest_path(
        &chariox_root.join("release-manifest.json"),
        &chariox_root.join("release-manifest.sig"),
        &chariox_root.join("release-public-key"),
        digest,
        &kernel_facade,
        Path::new("/usr/local/bin/chariox-kernel"),
        Some(&trusted_builder_key),
    );
    assert!(
        tampered_gateway.is_err(),
        "tampered agent-trigger-main.mjs must be rejected by managed_bootstrap verification"
    );
    fs::write(&gateway_path, &original_gateway).unwrap();

    // Tampering with chariox-app-node-worker inside the release must fail closed.
    fs::write(
        release_root.join("usr/local/bin/chariox-app-node-worker"),
        "tampered node worker\n",
    )
    .unwrap();
    let tampered = super::release::verify_release_evidence_with_kernel_manifest_path(
        &chariox_root.join("release-manifest.json"),
        &chariox_root.join("release-manifest.sig"),
        &chariox_root.join("release-public-key"),
        digest,
        &kernel_facade,
        Path::new("/usr/local/bin/chariox-kernel"),
        Some(&trusted_builder_key),
    );
    assert!(
        tampered.is_err(),
        "tampered chariox-app-node-worker must be rejected by managed_bootstrap verification"
    );
}
