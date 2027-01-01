// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Restart-time package verification and physical worker preparation. All paths
//! derive from kernel/installer state; no client may choose a native program.
use super::*;
use crate::durable_state::app_active_release::{ActiveRelease, ActiveReleaseError};
use crate::runtime::app_worker::{ActivatedApp, AppWorkerOwner, RegisteredAppWorker};
use chariox_app_package::{VerifiedApp, VerifiedAppPackage};
use chariox_app_runtime::{
    installation::StageTrustBinding,
    publisher_trust::TrustedPublisherSnapshot,
    release_store::{ReleaseStore, VerifiedReleaseLease},
    worker_peer::{ControlEvent, PeerLimits},
    worker_process::{WorkerLimits, WorkerProcess},
};

#[cfg(any(test, feature = "test-support"))]
#[derive(Clone)]
pub struct FixturePlatform {
    pub native: Arc<chariox_app_runtime::worker_process::test_fixture::Fixture>,
    pub fail_health: bool,
    pub lifecycle: Option<chariox_app_runtime::worker_process::test_fixture::Mode>,
    pub fail_migration: bool,
    /// Stands in for a first compile of a large App, which has its own bound.
    pub prepare_delay: Duration,
    /// Shortens the budget of the kernel-side steps.
    pub budget: Option<Duration>,
    /// The kernel stops right after an update commits, before activation.
    pub stop_after_commit: bool,
    /// Simulates an indeterminate durable commit (`CommitUnknown`) during first-install activation.
    pub fail_commit_unknown: bool,
    pub observations:
        Arc<Mutex<Vec<chariox_app_runtime::worker_process::test_fixture::Observation>>>,
}

pub struct Started {
    pub owner: AppWorkerOwner,
    pub handle: ActivatedApp,
    pub events: tokio::sync::mpsc::Receiver<ControlEvent>,
    #[cfg(any(test, feature = "test-support"))]
    pub fixture_release: Option<VerifiedReleaseLease>,
}
pub struct RegisteredStart {
    pub registered: RegisteredAppWorker,
    pub events: tokio::sync::mpsc::Receiver<ControlEvent>,
    pub has_user_folder: bool,
    #[cfg(any(test, feature = "test-support"))]
    pub fixture_release: Option<VerifiedReleaseLease>,
}
struct PreparedProcess {
    process: WorkerProcess,
    #[cfg(any(test, feature = "test-support"))]
    fixture_release: Option<VerifiedReleaseLease>,
}
pub fn activate(
    context: &owner::Context,
    admission: &ActiveStartAdmission,
    preparation: OwnedSemaphorePermit,
    operation: OwnedSemaphorePermit,
) -> Result<Started> {
    let _preparation = preparation;
    let _operation = operation;
    context.control.enter(Step::Prepare);
    let budget = context.budget();
    let started = register(
        context,
        admission.binding(),
        admission.trust(),
        &budget,
        || {
            context
                .store
                .verify_app_start(admission, budget.fork(|| false))
                .map_err(Into::into)
        },
    )?;
    let mut registered = started.registered;
    let actual_ready_budget = registered
        .take_activation_budget()
        .map_err(|_| LifecycleError::Registration)?;
    let cancellation = context.control.clone();
    context.control.enter(Step::Commit);
    let proof = context
        .store
        .confirm_app_activation(
            admission.owner(),
            registered.catalog().clone(),
            actual_ready_budget.fork(move || cancellation.stopped()),
        )
        .map_err(|_| LifecycleError::Authority)?;
    let (owner, handle) = registered
        .activate_blocking(proof)
        .map_err(|_| LifecycleError::Registration)?;
    Ok(Started {
        owner,
        handle,
        events: started.events,
        #[cfg(any(test, feature = "test-support"))]
        fixture_release: started.fixture_release,
    })
}
pub fn register(
    context: &owner::Context,
    binding: &StageTrustBinding,
    trust: &TrustedPublisherSnapshot,
    budget: &AppOperationBudget,
    mut check: impl FnMut() -> Result<()>,
) -> Result<RegisteredStart> {
    check()?;
    let installation = &binding.token().installation_id;
    let active =
        ActiveRelease::load(context.store.path(), binding.clone(), trust.clone()).map_err(
            preparation_failed(installation, binding.token().generation, "active_release"),
        )?;
    budget.check()?;
    let verified = active.verify().map_err(|error| match error {
        ActiveReleaseError::IncompatibleContract => LifecycleError::IncompatibleContract,
        ActiveReleaseError::NeedsNewerChariox => LifecycleError::NeedsNewerChariox,
        other => {
            preparation_failed(installation, binding.token().generation, "verify_release")(other)
        }
    })?;
    let events = active
        .event_catalog(&verified)
        .map_err(|error| match error {
            ActiveReleaseError::Untrusted => LifecycleError::Authority,
            error => {
                preparation_failed(installation, binding.token().generation, "event_catalog")(error)
            }
        })?;
    let release = ReleaseStore::open_or_create(context.store.path())
        .and_then(|releases| releases.lease_verified(&verified, active.bytes()))
        .map_err(preparation_failed(
            installation,
            binding.token().generation,
            "release_lease",
        ))?;
    check()?;
    // A staged worker whose update opened a migration runs its steps first,
    // always from the snapshot: a run a kernel stop interrupted may have
    // written at the new schema without recording its step.
    let mut migrate_from = context
        .store
        .app_migration_from(installation, binding.token().generation)
        .map_err(preparation_failed(
            installation,
            binding.token().generation,
            "migration_state",
        ))?;
    if migrate_from.is_some() {
        let crate::durable_state::app_state::AppStateOutcome::Rewound(from) = context
            .store
            .execute_app_state(
                binding.owner_id(),
                events.clone(),
                crate::durable_state::app_state::AppStateOperation::MigrationRewind,
                budget.fork(|| false),
            )
            .map_err(preparation_failed(
                installation,
                binding.token().generation,
                "migration_rewind",
            ))?
        else {
            return Err(preparation_failed(
                installation,
                binding.token().generation,
                "migration_rewind",
            )("unexpected_outcome"));
        };
        migrate_from = from;
    }
    let prepared = spawn(context, binding, &verified, release, migrate_from)?;
    let process = prepared.process;
    *context
        .control
        .restore_data
        .lock()
        .map_err(|_| LifecycleError::Supervisor)? = Some(
        process
            .private_data()
            .map_err(|_| LifecycleError::Preparation)?,
    );
    if context.control.stopped() {
        return Err(LifecycleError::Stopped);
    }
    let delegate = crate::runtime::app_backend_broker::broker_with_tcp(
        context.store.clone(),
        binding.owner_id().into(),
        events.clone(),
        context.admission.clone(),
        &process,
        &verified,
        crate::runtime::app_http::HttpContext {
            limits: context.http_limits.clone(),
            runtime: context.runtime.clone(),
            vault: std::sync::Arc::new(crate::runtime::app_http::KernelAccountVault(
                context.event_config.clone(),
            )),
        },
        crate::runtime::app_tcp::TcpContext {
            runtime: context.runtime.clone(),
            vault: std::sync::Arc::new(crate::runtime::app_tcp::KernelTcpAccountVault(
                context.event_config.clone(),
            )),
        },
        context.event_config.clone(),
        context.routing_host.clone(),
        context.folder_grants.clone(),
    )
    .map_err(preparation_failed(
        installation,
        binding.token().generation,
        "backend_broker",
    ))?;
    let has_user_folder = verified
        .manifest()
        .capabilities
        .external_files
        .contains(&chariox_app_package::ExternalFileAccess::UserFolder);
    let started = if migrate_from.is_some() {
        AppWorkerOwner::start_migrating_blocking(
            process,
            &verified,
            events,
            delegate,
            PeerLimits::default(),
            context.runtime.clone(),
        )
    } else {
        AppWorkerOwner::start_blocking(
            process,
            &verified,
            events,
            delegate,
            PeerLimits::default(),
            context.runtime.clone(),
        )
    };
    let (starting, controls) = started.map_err(|_| LifecycleError::Registration)?;
    let registration = Duration::from_secs(15)
        + migrate_from.map_or(Duration::ZERO, |_| {
            Duration::from_millis(chariox_app_runtime::worker_process::MIGRATION_TIMEOUT_MS)
        });
    let registered = starting
        .await_registered_blocking(registration)
        .map_err(registration_failure)?;
    if context.control.stopped() {
        return Err(LifecycleError::Stopped);
    }
    Ok(RegisteredStart {
        registered,
        events: controls,
        has_user_folder,
        #[cfg(any(test, feature = "test-support"))]
        fixture_release: prepared.fixture_release,
    })
}

fn spawn(
    context: &owner::Context,
    binding: &StageTrustBinding,
    verified: &VerifiedAppPackage<'_>,
    release: VerifiedReleaseLease,
    migrate_from: Option<u32>,
) -> Result<PreparedProcess> {
    if let VerifiedAppPackage::Wasm(package) = verified {
        let committed = context
            .store
            .get_app_installation(binding.owner_id(), &binding.token().installation_id)
            .map_err(|_| LifecycleError::Preparation)?
            .data_release()
            .map(|release| release.generation);
        crate::runtime::app_snapshot_restore::require_recovery_generation(
            &context.store,
            binding.owner_id(),
            &binding.token().installation_id,
            binding.token().generation,
        )
        .map_err(|_| LifecycleError::Preparation)?;
        let prepared = match &package.manifest().runtime {
            chariox_app_package::v2::RuntimeV2::Wasm { .. } => {
                let runtime =
                    chariox_app_runtime::worker_process::wasm::WasmRuntime::beside_kernel()
                        .map_err(|error| {
                            log_start_refusal(
                                &package.manifest().app_id,
                                &package.manifest().version,
                                &binding.token().installation_id,
                                binding.token().generation,
                                "wasm_runtime",
                                &format!("{error:?}"),
                            );
                            LifecycleError::Wasm(
                                chariox_app_runtime::worker_process::wasm::aot_error_code(&error),
                            )
                        })?;
                chariox_app_runtime::worker_process::PreparedWorker::prepare_wasm_update(
                    runtime,
                    release,
                    binding,
                    context.store.path(),
                    migrate_from,
                    committed,
                )
                .map_err(|error| {
                    log_start_refusal(
                        &package.manifest().app_id,
                        &package.manifest().version,
                        &binding.token().installation_id,
                        binding.token().generation,
                        "wasm_prepare",
                        &format!("{error:?}"),
                    );
                    wasm_preparation_error(error)
                })?
            }
            chariox_app_package::v2::RuntimeV2::Node { .. } => {
                let configured: Option<&(std::path::PathBuf, std::path::PathBuf)> = None;
                #[cfg(any(test, feature = "test-support"))]
                let configured = configured.or(context.node_runtime.as_ref());
                let runtime = {
                    match configured {
                        Some((worker, node)) => {
                            chariox_app_runtime::worker_process::node::NodeRuntime::open(
                                worker, node,
                            )
                        }
                        None => {
                            chariox_app_runtime::worker_process::node::NodeRuntime::beside_kernel()
                        }
                    }
                }
                .map_err(|error| {
                    log_start_refusal(
                        &package.manifest().app_id,
                        &package.manifest().version,
                        &binding.token().installation_id,
                        binding.token().generation,
                        "node_runtime",
                        &format!("{error:?}"),
                    );
                    LifecycleError::Wasm(node_runtime_failure(
                        &error,
                        configured.map(|(worker, _)| worker.as_path()),
                    ))
                })?;
                chariox_app_runtime::worker_process::PreparedWorker::prepare_node_update(
                    runtime,
                    release,
                    binding,
                    context.store.path(),
                    migrate_from,
                    committed,
                    chariox_app_runtime::worker_process::WORKER_MEMORY_LIMIT_BYTES,
                )
                .map_err(|error| {
                    log_start_refusal(
                        &package.manifest().app_id,
                        &package.manifest().version,
                        &binding.token().installation_id,
                        binding.token().generation,
                        "node_prepare",
                        &format!("{error:?}"),
                    );
                    wasm_preparation_error(error)
                })?
            }
        };
        if context.control.stopped() {
            return Err(LifecycleError::Stopped);
        }
        let (prepared, recovered) = prepared
            .visit_private_data(|data| {
                crate::runtime::app_snapshot_restore::recover(
                    &context.store,
                    binding.owner_id(),
                    data,
                )
            })
            .map_err(|_| LifecycleError::Preparation)?;
        recovered.map_err(|_| LifecycleError::Preparation)?;
        let process = WorkerProcess::spawn_blocking(prepared, WorkerLimits::default()).map_err(
            wasm_spawn_error(&binding.token().installation_id, binding.token().generation),
        )?;
        return Ok(PreparedProcess {
            process,
            #[cfg(any(test, feature = "test-support"))]
            fixture_release: None,
        });
    }
    #[cfg(any(test, feature = "test-support"))]
    if let Some(fixture) = &context.fixture {
        use chariox_app_runtime::worker_process::test_fixture::Mode;
        let mode = fixture.lifecycle.unwrap_or_else(|| match context.kind {
            StartKind::First { .. } if migrate_from.is_some() && fixture.fail_migration => {
                Mode::BadMigration
            }
            StartKind::First { .. } if migrate_from.is_some() => Mode::Migrate,
            StartKind::First { .. } if fixture.fail_health => Mode::BadHealth,
            StartKind::First { .. } => Mode::Health,
            StartKind::Active { .. } => Mode::Ready,
        });
        std::thread::sleep(fixture.prepare_delay);
        let (process, observation) = fixture
            .native
            .spawn_for_generation_blocking(
                mode,
                match verified {
                    VerifiedAppPackage::Node(package) => package,
                    _ => return Err(LifecycleError::Preparation),
                },
                &binding.token().installation_id,
                binding.token().generation,
            )
            .map_err(|_| LifecycleError::Preparation)?;
        fixture
            .observations
            .lock()
            .map_err(|_| LifecycleError::Supervisor)?
            .push(observation);
        // Fixture bytes are fixed libc, never package code. Keep the verified
        // release lease separately through this test owner's actual reap/drain.
        return Ok(PreparedProcess {
            process,
            fixture_release: Some(release),
        });
    }
    // Old persisted releases are not executable; reinstall a contract-3 App.
    log_start_refusal(
        verified.manifest().app_id,
        verified.manifest().version,
        &binding.token().installation_id,
        binding.token().generation,
        "legacy_release",
        "persisted_release_requires_contract_3",
    );
    Err(LifecycleError::IncompatibleContract)
}

/// The same reasons an installation is refused with: a runner that is missing or does not
/// run is Chariox's to repair, a missing or refused Node.js this machine's.
fn node_runtime_failure(
    error: &chariox_app_runtime::release_store::aot_cache::AotError,
    configured_worker: Option<&std::path::Path>,
) -> &'static str {
    use chariox_app_runtime::{
        release_store::aot_cache::AotError,
        worker_process::{node::NodeRuntime, wasm::aot_error_code},
    };
    match error {
        AotError::Runtime | AotError::BrokenRuntime(_) | AotError::Incompatible => {
            match configured_worker {
                Some(worker) => NodeRuntime::why_unavailable(error, worker, true),
                None => NodeRuntime::why_unavailable_beside_kernel(error),
            }
            .code()
        }
        other => aot_error_code(other),
    }
}

fn log_start_refusal(
    app_id: &str,
    version: &str,
    installation_id: &str,
    generation: u64,
    step: &'static str,
    reason: &str,
) {
    crate::logging::warn_with_fields(
        "app.worker",
        "App worker start refused",
        serde_json::json!({
            "app_id": app_id,
            "version": version,
            "installation_id": installation_id,
            "generation": generation,
            "step": step,
            "reason": reason,
        }),
    );
}

fn preparation_failed<'a, E: std::fmt::Debug>(
    installation: &'a str,
    generation: u64,
    step: &'static str,
) -> impl FnOnce(E) -> LifecycleError + 'a {
    move |error| {
        crate::logging::warn_with_fields(
            "app.worker",
            "App worker preparation failed",
            serde_json::json!({
                "installation_id": installation,
                "generation": generation,
                "step": step,
                "code": format!("{error:?}"),
            }),
        );
        LifecycleError::Preparation
    }
}

/// A worker that cannot enter OS containment is a typed refusal the user can
/// act on; every other spawn failure stays a logged preparation failure.
fn wasm_spawn_error(
    installation: &str,
    generation: u64,
) -> impl FnOnce(chariox_app_runtime::worker_process::WorkerError) -> LifecycleError + '_ {
    use chariox_app_runtime::worker_process::WorkerError;
    move |error| match error {
        WorkerError::Containment => LifecycleError::Wasm("app_wasm_containment"),
        error => preparation_failed(installation, generation, "wasm_spawn")(error),
    }
}

fn registration_failure(error: crate::runtime::app_worker::AppWorkerError) -> LifecycleError {
    use crate::runtime::app_worker::AppWorkerError;
    match error {
        AppWorkerError::Cancelled => LifecycleError::RegistrationCancelled,
        AppWorkerError::Deadline => LifecycleError::RegistrationDeadline,
        AppWorkerError::Migration(failure) => LifecycleError::Migration(failure),
        _ => LifecycleError::Registration,
    }
}

fn wasm_preparation_error(
    error: chariox_app_runtime::worker_process::WorkerError,
) -> LifecycleError {
    use chariox_app_runtime::worker_process::WorkerError;
    match error {
        WorkerError::Storage("app_aot_busy") => LifecycleError::Busy,
        WorkerError::Storage(code) => LifecycleError::Wasm(code),
        _ => LifecycleError::Preparation,
    }
}

#[cfg(test)]
mod registration_failure_tests {
    use super::*;
    use crate::runtime::app_worker::AppWorkerError;

    /// Row 2978: a runner that is there but breaks at once is Chariox's fault on this
    /// machine; a Node.js that is missing or refused is not.
    #[test]
    fn a_broken_runner_and_a_missing_node_are_told_apart() {
        use chariox_app_runtime::release_store::aot_cache::AotError;
        use std::os::unix::fs::PermissionsExt;
        let scratch = crate::test_temp_dir::TestTempDir::new("node-runtime-failure");
        let bin = scratch.path().canonicalize().unwrap().join("bin");
        std::fs::create_dir(&bin).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        let worker = bin.join("chariox-app-node-worker");
        let missing = || super::node_runtime_failure(&AotError::Runtime, Some(&worker));
        assert_eq!(missing(), "app_wasm_runtime");
        std::fs::write(&worker, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o555)).unwrap();
        assert_eq!(
            super::node_runtime_failure(&AotError::BrokenRuntime("exit 1".into()), Some(&worker)),
            "app_wasm_runtime"
        );
        // The worker is in place, so what was refused is the Node.js.
        assert_eq!(missing(), "app_install_node_configured_unusable");
        assert_eq!(
            super::node_runtime_failure(&AotError::Busy, Some(&worker)),
            "app_aot_busy"
        );
        // No time to answer is no reason to reinstall anything.
        let slow = AotError::Interrupted("no answer in time".into());
        assert_eq!(
            super::node_runtime_failure(&slow, Some(&worker)),
            "app_aot_busy"
        );
        for configured in [false, true] {
            assert_eq!(
                chariox_app_runtime::worker_process::node::NodeRuntime::why_unavailable(
                    &slow, &worker, configured
                )
                .code(),
                "app_aot_busy"
            );
        }
    }

    #[test]
    fn an_uncontained_worker_is_a_typed_refusal() {
        use chariox_app_runtime::worker_process::WorkerError;
        assert_eq!(
            wasm_spawn_error("installed", 1)(WorkerError::Containment).to_string(),
            "app_wasm_containment"
        );
        assert_eq!(
            wasm_spawn_error("installed", 1)(WorkerError::EarlyExit).to_string(),
            "app_lifecycle_preparation"
        );
    }

    #[test]
    fn cancelled_readiness_retains_its_cause() {
        assert_eq!(
            registration_failure(AppWorkerError::Cancelled).to_string(),
            "app_lifecycle_registration_cancelled"
        );
    }

    #[test]
    fn expired_readiness_retains_its_deadline_cause() {
        assert_eq!(
            registration_failure(AppWorkerError::Deadline).to_string(),
            "app_lifecycle_registration_deadline"
        );
        assert_eq!(
            registration_failure(AppWorkerError::Unavailable).to_string(),
            "app_lifecycle_registration"
        );
        assert_eq!(
            registration_failure(AppWorkerError::Migration(
                crate::runtime::app_worker::MigrationFailure::from_worker("NOTES_V2_BAD_ROW")
            ))
            .to_string(),
            "app_update_migration_failed_NOTES_V2_BAD_ROW"
        );
        // Untrusted worker text never reaches a stored failure.
        for code in ["", "lower", "HAS SPACE", "A\nB", &"X".repeat(49)] {
            assert_eq!(
                crate::runtime::app_worker::MigrationFailure::from_worker(code).to_string(),
                "app_update_migration_failed"
            );
        }
        assert_eq!(
            registration_failure(AppWorkerError::Invalid).to_string(),
            "app_lifecycle_registration"
        );
    }
}
