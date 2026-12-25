// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Preinstalled built-in v2 App bootstrapper (e.g. `com.chariox.mail`).
//!
//! Built-in Apps are standard signed `chariox.app.v2` packages shipped outside
//! the kernel binary and installed through the normal publisher-trust,
//! `ReleaseStore`, and `AppLifecycleService` activation pipeline. Targets only
//! ever hold public verification pins (`*.publisher.json`), never signing keys.
use crate::durable_state::app_publishers::AppPublisherMutation;
use crate::durable_state::apps::AppRegistryMutation;
use crate::durable_state::DurableKernelStateStore;
use crate::local::{
    AppPackageUploadSummary, AppRequestErrorCode, BeginAppPackageUploadRequest, LocalDaemonRequest,
    LocalDaemonResponse, PutAppPackageUploadChunkRequest, LOCAL_DAEMON_PROTOCOL_VERSION,
};
use crate::runtime::app_control::AppControlService;
use crate::runtime::app_operation_budget::AppOperationBudget;
use crate::runtime::app_package_preparation::{PreparationError, PreparationSource};
use crate::runtime::command::KernelCommand;
use base64::Engine;
use chariox_app_package::{AssetAccess, TrustedPublisher, VerificationPolicy, VerifiedApp};
use chariox_app_runtime::installation::{CapabilityApproval, CapabilityDecision};
use chariox_app_runtime::publisher_trust::TrustDecision;
use chariox_app_runtime::worker_process::node::NodeUnavailable;
use ed25519_dalek::VerifyingKey;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
const BUILTIN_BUSY_MAX_ATTEMPTS: usize = 20;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
const BUILTIN_BUSY_BACKOFF: Duration = Duration::from_millis(50);
/// Node.js unpacked by hand often belongs to another user, and the App runtime refuses it; a
/// package manager installs it for the whole machine.
const NODE_MISSING: &str = "this machine has no Node.js that Chariox can use. Install Node.js 22 \
    or newer with this machine's package manager, then restart Chariox.";
/// Longer than the lifecycle service gives a first start; only a store that lost its outcome
/// never answers.
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
const FIRST_START_WAIT: Duration = Duration::from_secs(600);

/// Retries transient `Busy` responses from `AppPackageUploadControl` (for example
/// while initial boot maintenance holds the upload store lock) instead of skipping
/// built-in App bootstrap on that boot.
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
async fn execute_builtin_upload_step(
    control: &AppControlService,
    command: &KernelCommand,
    request: &LocalDaemonRequest,
    step_name: &str,
) -> Result<AppPackageUploadSummary, String> {
    for attempt in 0..BUILTIN_BUSY_MAX_ATTEMPTS {
        let response = control
            .execute(command, request)
            .await
            .ok_or_else(|| format!("{step_name} unsupported"))?;
        match response {
            LocalDaemonResponse::AppPackageUploadStatus { upload } => return Ok(upload),
            LocalDaemonResponse::AppRequestFailed {
                code: AppRequestErrorCode::Busy,
            } if attempt + 1 < BUILTIN_BUSY_MAX_ATTEMPTS => {
                tokio::time::sleep(BUILTIN_BUSY_BACKOFF).await;
            }
            other => return Err(format!("{step_name} failed: {other:?}")),
        }
    }
    Err(format!("{step_name} failed: Busy"))
}

/// System Apps shipped by Chariox that cannot be uninstalled by clients or agents.
pub(crate) const SYSTEM_APP_IDS: &[&str] = &[
    "com.chariox.mail",
    "com.chariox.calendar",
    "com.chariox.contacts",
    "com.chariox.phone",
    "com.chariox.camera",
    "com.chariox.files",
    "com.chariox.music",
];

/// Returns true when `app_id` is a Chariox system App that cannot be uninstalled.
pub(crate) fn is_system_app_id(app_id: &str) -> bool {
    SYSTEM_APP_IDS.contains(&app_id)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BuiltinPublisherPin {
    publisher_id: String,
    key_id: String,
    public_key_base64: String,
}

/// Resolves the directory containing built-in signed `.chariox-app` packages.
pub(crate) fn builtin_apps_dir() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("CHARIOX_BUILTIN_APPS_DIR") {
        let path = PathBuf::from(explicit.trim());
        if path.is_dir() {
            return Some(path);
        }
    }
    #[cfg(not(test))]
    {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                for candidate in [dir.join("builtin-apps"), dir.join("../share/chariox/apps")] {
                    if candidate.is_dir() {
                        return Some(candidate);
                    }
                }
            }
        }
        let system_dir = PathBuf::from("/usr/local/share/chariox/apps");
        if system_dir.is_dir() {
            return Some(system_dir);
        }
    }
    None
}

/// The Chariox publisher keys: the public pins shipped beside the built-in Apps, as part of the
/// same release as the kernel. A package signed by one of them is a trusted App
/// (`ClientAppViewTier::Trusted`); an owner-enrolled key never is, whatever it calls itself.
pub(crate) fn chariox_publisher_keys() -> Vec<TrustedPublisher> {
    builtin_apps_dir()
        .map(|dir| publisher_pins_in(&dir))
        .unwrap_or_default()
}

/// Whether one of those keys signed it: the name alone says nothing.
pub(crate) fn signed_by_chariox(signer: &TrustedPublisher) -> bool {
    signed_by(&chariox_publisher_keys(), signer)
}

/// Whether the key a package verified against is one of `keys`. The publisher a manifest names
/// proves nothing; the key does.
pub(crate) fn signed_by(keys: &[TrustedPublisher], signer: &TrustedPublisher) -> bool {
    keys.iter().any(|key| {
        key.public_key == signer.public_key
            && key.publisher_id == signer.publisher_id
            && key.key_id == signer.key_id
    })
}

/// Whether a package names one of this release's Chariox publishers as its own. Only a claim: it
/// picks the words of a refusal and never grants anything.
pub(crate) fn names_chariox(publisher_id: &str) -> bool {
    chariox_publisher_keys()
        .iter()
        .any(|key| key.publisher_id == publisher_id)
}

/// The agent rights this package really has. Prompting the person's agents is reserved for Apps
/// Chariox distributes, so a package signed by any other key has none, whatever it declares.
pub(crate) fn agent_rights(package: &impl VerifiedApp) -> Vec<AssetAccess> {
    let declared = &package.manifest().capabilities.agents;
    if declared.is_empty() || !signed_by(&chariox_publisher_keys(), package.signer()) {
        return Vec::new();
    }
    declared.clone()
}

fn publisher_pins_in(dir: &Path) -> Vec<TrustedPublisher> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut pins: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".publisher.json"))
        })
        .collect();
    pins.sort();
    pins.iter()
        .filter_map(|path| match read_publisher_pin(path) {
            Ok(publisher) => Some(publisher),
            Err(error) => {
                crate::logging::warn_with_fields(
                    "app.builtin",
                    "Ignoring an unreadable Chariox publisher pin",
                    serde_json::json!({ "pin": path.display().to_string(), "error": error }),
                );
                None
            }
        })
        .collect()
}

fn read_publisher_pin(pin_path: &Path) -> Result<TrustedPublisher, String> {
    let pin_bytes = std::fs::read(pin_path)
        .map_err(|error| format!("missing publisher pin {}: {error}", pin_path.display()))?;
    let pin: BuiltinPublisherPin =
        serde_json::from_slice(&pin_bytes).map_err(|error| format!("invalid pin JSON: {error}"))?;
    let raw_key = base64::engine::general_purpose::STANDARD
        .decode(pin.public_key_base64.trim().as_bytes())
        .map_err(|error| format!("invalid public key base64: {error}"))?;
    let key_bytes: [u8; 32] = raw_key
        .try_into()
        .map_err(|_| "public key must be 32 Ed25519 bytes".to_owned())?;
    let public_key = VerifyingKey::from_bytes(&key_bytes)
        .map_err(|error| format!("invalid Ed25519 verifying key: {error}"))?;
    if public_key.is_weak() {
        return Err("weak Ed25519 verifying key".to_owned());
    }
    Ok(TrustedPublisher {
        publisher_id: pin.publisher_id,
        key_id: pin.key_id,
        public_key,
    })
}

/// Ensures every valid signed built-in App in `builtin_apps_dir()` is enrolled
/// and installed for `owner`. Idempotent: skips any App already active at the
/// matching `package_digest`.
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) async fn ensure_builtin_apps_installed(
    store: DurableKernelStateStore,
    control: AppControlService,
    owner: String,
    runtime: tokio::runtime::Handle,
) {
    if let Some(dir) = builtin_apps_dir() {
        install_builtin_apps_in(&dir, store, control, owner, runtime).await;
    }
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
async fn install_builtin_apps_in(
    dir: &Path,
    store: DurableKernelStateStore,
    control: AppControlService,
    owner: String,
    runtime: tokio::runtime::Handle,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut archives: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|s| s.to_str()) == Some("chariox-app"))
        .collect();
    archives.sort();
    let configured_node = std::env::var("CHARIOX_NODE_BIN").unwrap_or_default();
    let mut missing = Vec::new();
    let mut starting = Vec::new();
    for archive_path in archives {
        match install_one_builtin_app(&store, &control, &owner, &archive_path, &runtime).await {
            Ok(started) => starting.extend(started),
            Err(failure) => {
                crate::logging::warn_with_fields(
                    "app.builtin",
                    "Skipping built-in App bootstrap",
                    serde_json::json!({
                        "owner": owner,
                        "archive": archive_path.display().to_string(),
                        "error": failure.error,
                    }),
                );
                missing.extend(failure.missing.map(|name| {
                    let reason = failure
                        .no_node
                        .map_or(BuiltinMissingReason::Other, BuiltinMissingReason::Node);
                    (name, reason)
                }));
            }
        }
    }
    let notice = |missing: &[_]| missing_builtin_apps_notice(missing, &configured_node);
    control.set_builtin_apps_missing(&owner, notice(&missing));
    // An accepted start can still fail: the App then has no copy that works.
    for FirstStart { name, request_id } in starting {
        if let Some(error) = first_start_failure(&store, &owner, &request_id).await {
            crate::logging::warn_with_fields(
                "app.builtin",
                "Built-in App did not start",
                serde_json::json!({ "owner": owner, "app": name, "error": error }),
            );
            missing.push((name, BuiltinMissingReason::from_start_failure(&error)));
            control.set_builtin_apps_missing(&owner, notice(&missing));
        }
    }
}

/// A first start the lifecycle service accepted; its outcome comes later.
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
struct FirstStart {
    name: String,
    request_id: String,
}

/// Waits for the outcome of an accepted first start. `None` when the App is there, or when its
/// owner cancelled it.
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
async fn first_start_failure(
    store: &DurableKernelStateStore,
    owner: &str,
    request_id: &str,
) -> Option<String> {
    use crate::durable_state::app_installation_operations::InstallPhase;
    let outcome = async {
        loop {
            let (store, owner, request_id) =
                (store.clone(), owner.to_owned(), request_id.to_owned());
            let status = tokio::task::spawn_blocking(move || {
                store.first_app_install_status(&owner, &request_id)
            })
            .await;
            match status {
                Ok(Ok(operation)) => match operation.phase {
                    InstallPhase::Failed => {
                        return Some(operation.failure.unwrap_or_default());
                    }
                    InstallPhase::Committed | InstallPhase::Cancelled => return None,
                    _ => {}
                },
                Ok(Err(_)) => {}
                Err(_) => return None,
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    };
    tokio::time::timeout(FIRST_START_WAIT, outcome)
        .await
        .ok()
        .flatten()
}

/// Why one built-in App was skipped at this start.
struct BuiltinFailure {
    error: String,
    /// The App needs Node.js, and why the App runtime has none.
    no_node: Option<NodeUnavailable>,
    /// The App's name when the person now has no copy of it at all; a failed update keeps the
    /// installed version.
    missing: Option<String>,
}

impl From<String> for BuiltinFailure {
    fn from(error: String) -> Self {
        Self {
            error,
            no_node: None,
            missing: None,
        }
    }
}

/// Typed reason why a built-in App could not be added at start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BuiltinMissingReason {
    Node(NodeUnavailable),
    WorkerStartFailed,
    ContainmentUnavailable,
    DiskFull,
    TimedOut,
    DidNotFinishStarting,
    Other,
}

impl BuiltinMissingReason {
    #[cfg(any(
        test,
        target_os = "macos",
        all(target_os = "linux", target_env = "gnu")
    ))]
    fn from_start_failure(code: &str) -> Self {
        match code {
            "app_lifecycle_preparation"
            | "app_wasm_runtime"
            | "app_aot_incompatible"
            | "app_aot_integrity" => Self::WorkerStartFailed,
            "app_wasm_containment" => Self::ContainmentUnavailable,
            "app_lifecycle_disk_space" | "app_aot_disk_space" => Self::DiskFull,
            "app_lifecycle_registration_deadline" | "app_lifecycle_deadline" => Self::TimedOut,
            c if c.starts_with("app_lifecycle_deadline_") => Self::TimedOut,
            "app_lifecycle_health"
            | "app_lifecycle_registration"
            | "app_lifecycle_startup"
            | "app_lifecycle_worker_exit" => Self::DidNotFinishStarting,
            _ => Self::Other,
        }
    }
}

/// What the person and agents read about built-in Apps that are not there: which ones, why, and
/// what to do. `None` when nothing is missing.
fn missing_builtin_apps_notice(
    missing: &[(String, BuiltinMissingReason)],
    configured_node: &str,
) -> Option<String> {
    let sentence = |expected: BuiltinMissingReason, reason: &str| {
        let names: Vec<&str> = missing
            .iter()
            .filter(|(_, reason)| *reason == expected)
            .map(|(name, _)| name.as_str())
            .collect();
        let (last, rest) = names.split_last()?;
        let names = if rest.is_empty() {
            (*last).to_owned()
        } else {
            format!("{} and {last}", rest.join(", "))
        };
        Some(format!("{names} could not be added: {reason}"))
    };
    let sentences: Vec<String> = [
        sentence(
            BuiltinMissingReason::Node(NodeUnavailable::NotFound),
            NODE_MISSING,
        ),
        // Installing another Node.js changes nothing here: only the named one is tried.
        sentence(
            BuiltinMissingReason::Node(NodeUnavailable::Configured),
            &format!(
                "Chariox is set to use the Node.js at {configured_node}, which is gone or not \
                 accepted. Install Node.js 22 or newer with this machine's package manager, then \
                 reinstall Chariox."
            ),
        ),
        sentence(
            BuiltinMissingReason::Node(NodeUnavailable::Worker),
            "the App runtime on this machine isn't installed correctly. Reinstall Chariox.",
        ),
        sentence(
            BuiltinMissingReason::WorkerStartFailed,
            "the App worker on this machine could not start. Reinstall Chariox so its App worker \
             matches this machine, then restart Chariox.",
        ),
        sentence(
            BuiltinMissingReason::ContainmentUnavailable,
            "this machine cannot isolate App workers as required. Check the machine's sandbox \
             setup, then restart Chariox.",
        ),
        sentence(
            BuiltinMissingReason::DiskFull,
            "there is not enough free disk space on this machine. Free up space, then restart \
             Chariox.",
        ),
        sentence(
            BuiltinMissingReason::TimedOut,
            "starting it took too long on this machine. Restart Chariox to try again.",
        ),
        sentence(
            BuiltinMissingReason::DidNotFinishStarting,
            "it started but did not become ready. Restart Chariox to try again, or reinstall \
             Chariox if it keeps failing.",
        ),
        sentence(
            BuiltinMissingReason::Other,
            "something went wrong on this machine. Restart Chariox to try again.",
        ),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!sentences.is_empty()).then(|| sentences.join(" "))
}

#[derive(Debug, PartialEq, Eq)]
enum BuiltinState {
    NotInstalled,
    UninstalledByOwner,
    UpToDate,
    NeedsUpgrade {
        installation_id: String,
        expected_generation: u64,
    },
}

fn classify_builtin_state(
    store: &DurableKernelStateStore,
    owner: &str,
    app_id: &str,
    package_digest: &str,
) -> Result<BuiltinState, String> {
    let mut cursor: Option<String> = None;
    let mut saw_uninstalled = false;
    loop {
        let page = store
            .list_app_installations(owner, cursor.as_deref(), 100)
            .map_err(|error| format!("list_app_installations failed: {error:?}"))?;
        for inst in page.installations {
            if inst.app_id != app_id {
                continue;
            }
            if let Some(active) = inst.active {
                if active.release.package_digest == package_digest {
                    return Ok(BuiltinState::UpToDate);
                }
                return Ok(BuiltinState::NeedsUpgrade {
                    installation_id: inst.installation_id,
                    expected_generation: inst.generation,
                });
            }
            if inst.retained.is_some() || inst.generation > 0 {
                // An explicit owner uninstall always advances `generation` past 0 (and
                // `ForgetData` clears `retained_json` without resetting `generation`).
                // A failed first install leaves `generation == 0 && active == None &&
                // retained == None` and is still retried on next boot.
                saw_uninstalled = true;
            }
        }
        match page.next_cursor {
            Some(next) if cursor.as_deref() != Some(next.as_str()) => cursor = Some(next),
            _ => {
                return Ok(if saw_uninstalled {
                    BuiltinState::UninstalledByOwner
                } else {
                    BuiltinState::NotInstalled
                });
            }
        }
    }
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
async fn install_one_builtin_app(
    store: &DurableKernelStateStore,
    control: &AppControlService,
    owner: &str,
    archive_path: &Path,
    runtime: &tokio::runtime::Handle,
) -> Result<Option<FirstStart>, BuiltinFailure> {
    let publisher = read_publisher_pin(&archive_path.with_extension("publisher.json"))?;

    let bytes =
        std::fs::read(archive_path).map_err(|error| format!("failed to read archive: {error}"))?;
    let verified = chariox_app_package::verify_app(
        &bytes,
        &VerificationPolicy::new(LOCAL_DAEMON_PROTOCOL_VERSION, vec![publisher.clone()]),
    )
    .map_err(|error| format!("built-in App verification failed: {error}"))?;
    let app_id = verified.manifest().app_id.clone();
    let package_digest = verified.package_digest().to_owned();
    let archive_sha256 = format!("sha256:{:x}", Sha256::digest(&bytes));

    // Inspect existing installations for `(owner, app_id)` using registry max
    // page size 100:
    // - No row (or failed first install with generation == 0): perform first install.
    // - Existing row with `active == None` and `retained.is_some() || generation > 0`:
    //   owner explicitly uninstalled it (with or without `delete_data`); never silently
    //   reinstall on reboot.
    // - Existing row with matching `package_digest`: already up to date.
    // - Existing row with older/different `package_digest`: stage & activate
    //   an in-place upgrade targeting `(installation_id, expected_generation)`.
    let check_store = store.clone();
    let check_owner = owner.to_owned();
    let check_app_id = app_id.clone();
    let check_digest = package_digest.clone();
    let builtin_state = tokio::task::spawn_blocking(move || {
        classify_builtin_state(&check_store, &check_owner, &check_app_id, &check_digest)
    })
    .await
    .map_err(|_| "builtin check task panicked".to_owned())??;
    let update_target = match builtin_state {
        BuiltinState::UpToDate | BuiltinState::UninstalledByOwner => return Ok(None),
        BuiltinState::NotInstalled => None,
        BuiltinState::NeedsUpgrade {
            installation_id,
            expected_generation,
        } => Some(
            crate::durable_state::app_installation_operations::UpdateTarget {
                installation_id,
                expected_generation,
            },
        ),
    };

    let missing = update_target.is_none().then(|| {
        let manifest = verified.release_manifest();
        manifest
            .wasm()
            .and_then(|manifest| manifest.display_name.clone())
            .unwrap_or_else(|| app_id.clone())
    });
    let not_added = |failure: BuiltinFailure| BuiltinFailure {
        missing: missing.clone(),
        ..failure
    };

    // Enroll built-in publisher trust for this owner if not yet enrolled.
    let enroll_store = store.clone();
    let enroll_owner = owner.to_owned();
    let enroll_publisher = publisher.clone();
    let now_ms = crate::session::unix_epoch_ms();
    let _ = tokio::task::spawn_blocking(move || {
        if enroll_store
            .trusted_app_publisher(
                &enroll_owner,
                &enroll_publisher.publisher_id,
                &enroll_publisher.key_id,
            )
            .is_ok()
        {
            return;
        }
        for rev in 0..=8u64 {
            if enroll_store
                .mutate_app_publisher_with_budget(
                    &enroll_owner,
                    AppPublisherMutation::Enroll {
                        publisher: enroll_publisher.clone(),
                        expected_revision: rev,
                        decision: TrustDecision {
                            decision_id: format!("builtin-pin-{}", publisher.key_id),
                            authority_ref:
                                crate::durable_state::app_publishers::BUILTIN_PIN_AUTHORITY.into(),
                        },
                        now_ms,
                    },
                    AppOperationBudget::from_supervisor(|| false),
                )
                .is_ok()
            {
                break;
            }
        }
    })
    .await;

    let request_id = format!(
        "builtin-{}-{:08x}",
        app_id.replace('.', "-"),
        rand::random::<u32>()
    );
    let operation = stage_builtin_archive(
        store,
        control,
        owner,
        &request_id,
        &bytes,
        archive_sha256,
        update_target,
    )
    .await
    .map_err(not_added)?;

    // Approve built-in install and start via lifecycle service.
    let approve_store = store.clone();
    let approve_owner = owner.to_owned();
    let token = operation.token.clone();
    tokio::task::spawn_blocking(move || {
        approve_store
            .mutate_app_installation(
                &approve_owner,
                AppRegistryMutation::Decide {
                    token,
                    decision: CapabilityDecision::Approved {
                        approval: CapabilityApproval {
                            decision_id: format!("builtin-approve-{app_id}"),
                            authority_ref: "kernel_builtin_install".into(),
                        },
                    },
                    now_ms: crate::session::unix_epoch_ms(),
                },
            )
            .map_err(|error| format!("builtin approval failed: {error:?}"))
    })
    .await
    .map_err(|_| "builtin approve task panicked".to_owned())
    .and_then(|decided| decided)
    .map_err(|error| not_added(error.into()))?;

    let lifecycle = control.lifecycle().clone();
    let start_owner = owner.to_owned();
    let start_req_id = request_id.clone();
    let start_rt = runtime.clone();
    tokio::task::spawn_blocking(move || {
        lifecycle
            .start_first_blocking(&start_owner, &start_req_id, start_rt)
            .map_err(|error| format!("builtin start_first_blocking failed: {error}"))
    })
    .await
    .map_err(|_| "builtin start task panicked".to_owned())
    .and_then(|started| started)
    .map_err(|error| not_added(error.into()))?;

    Ok(missing.map(|name| FirstStart { name, request_id }))
}

/// Uploads, verifies, and stages one built-in App archive, then immediately
/// releases the upload slot (on both success and failure) so finalized or
/// abandoned built-in uploads do not exhaust `max_uploads_per_owner` (8) across
/// restarts within the 30-minute upload TTL.
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
async fn stage_builtin_archive(
    store: &DurableKernelStateStore,
    control: &AppControlService,
    owner: &str,
    request_id: &str,
    bytes: &[u8],
    archive_sha256: String,
    update_target: Option<crate::durable_state::app_installation_operations::UpdateTarget>,
) -> Result<crate::durable_state::app_installation_operations::InstallOperation, BuiltinFailure> {
    let begin_req = LocalDaemonRequest::BeginAppPackageUpload(BeginAppPackageUploadRequest {
        request_id: request_id.to_owned(),
        expected_size: bytes.len() as u64,
        sha256: archive_sha256,
    });
    let mut begin_cmd = KernelCommand::from_local_request("builtin-upload", None, None, &begin_req);
    begin_cmd.caller.user_id = Some(owner.to_owned());
    let upload =
        execute_builtin_upload_step(control, &begin_cmd, &begin_req, "upload begin").await?;
    let cleanup_handle = upload.handle.clone();
    let staged = async {
        const CHUNK_SIZE: usize = 512 * 1024;
        let mut offset = 0u64;
        for chunk in bytes.chunks(CHUNK_SIZE) {
            let chunk_sha = format!("sha256:{:x}", Sha256::digest(chunk));
            let put_req =
                LocalDaemonRequest::PutAppPackageUploadChunk(PutAppPackageUploadChunkRequest {
                    handle: upload.handle.clone(),
                    offset,
                    data_base64: base64::engine::general_purpose::STANDARD.encode(chunk),
                    chunk_sha256: chunk_sha,
                });
            let mut put_cmd =
                KernelCommand::from_local_request("builtin-chunk", None, None, &put_req);
            put_cmd.caller.user_id = Some(owner.to_owned());
            execute_builtin_upload_step(control, &put_cmd, &put_req, "upload chunk").await?;
            offset += chunk.len() as u64;
        }

        let upload_handle = upload.handle.clone();
        let mut permit = None;
        for attempt in 0..BUILTIN_BUSY_MAX_ATTEMPTS {
            if let Ok(acquired) = control.try_admit() {
                permit = Some(acquired);
                break;
            }
            if attempt + 1 < BUILTIN_BUSY_MAX_ATTEMPTS {
                tokio::time::sleep(BUILTIN_BUSY_BACKOFF).await;
            }
        }
        let permit = permit.ok_or_else(|| "app control busy during builtin install".to_owned())?;
        let prepared = control
            .preparation()
            .prepare(
                owner.to_owned(),
                upload.handle,
                permit,
                PreparationSource::Publisher,
            )
            .await
            .map_err(|error| BuiltinFailure {
                no_node: match error {
                    PreparationError::NodeRuntimeUnavailable(reason) => Some(reason),
                    _ => None,
                },
                ..format!("builtin prepare failed: {error:?}").into()
            })?;

        let install_store = store.clone();
        let install_owner = owner.to_owned();
        let install_req_id = request_id.to_owned();
        tokio::task::spawn_blocking(move || {
            let candidate = prepared
                .candidate(&install_owner)
                .map_err(|error| format!("candidate failed: {error:?}"))?
                .clone();
            let budget = || AppOperationBudget::from_supervisor(|| false);
            if let Some(target) = update_target {
                let digest = candidate.release_metadata().package_digest.clone();
                install_store
                    .reserve_app_install(
                        &install_owner,
                        &install_req_id,
                        crate::durable_state::app_installation_operations::InstallInput {
                            source: Default::default(),
                            expected_upload_digest: None,
                            session_id: "builtin".into(),
                            upload_handle,
                            update: Some(target),
                            deployment: None,
                        },
                        &digest,
                        budget(),
                    )
                    .map_err(|error| format!("reserve_app_install upgrade failed: {error:?}"))?;
                install_store
                    .complete_app_install_preparation(
                        &install_owner,
                        &install_req_id,
                        candidate,
                        budget(),
                    )
                    .map_err(|error| format!("complete_app_install_preparation failed: {error:?}"))
            } else {
                install_store
                    .begin_first_app_install(&install_owner, &install_req_id, candidate, budget())
                    .map_err(|error| format!("begin_first_app_install failed: {error:?}"))
            }
        })
        .await
        .map_err(|_| "builtin install task panicked".to_owned())?
        .map_err(BuiltinFailure::from)
    }
    .await;
    let preparation = control.preparation().clone();
    let release_owner = owner.to_owned();
    let _ = tokio::task::spawn_blocking(move || {
        preparation.release_upload(&release_owner, &cleanup_handle)
    })
    .await;
    staged
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::durable_state::apps::AppRegistryOutcome;
    use chariox_app_runtime::installation::ReleaseMetadata;

    fn sample_release(digest: &str) -> ReleaseMetadata {
        ReleaseMetadata {
            app_id: "com.chariox.mail".into(),
            version: "0.1.0".into(),
            publisher_id: "chariox-builtin".into(),
            package_digest: digest.into(),
            schema_version: 1,
            capabilities_digest: format!("sha256:{}", "1".repeat(64)),
            catalog_digest: format!("sha256:{}", "2".repeat(64)),
            view_digest: format!("sha256:{}", "3".repeat(64)),
            display_name: Some("Mail".into()),
            links: Default::default(),
            window_mode: Default::default(),
            icon: None,
            has_view: true,
        }
    }

    #[test]
    fn chariox_publisher_keys_are_the_valid_pins_beside_the_builtin_apps() {
        let root = crate::test_support::TestTempDir::new("builtin-publisher-pins");
        let key = |byte: u8| ed25519_dalek::SigningKey::from_bytes(&[byte; 32]).verifying_key();
        let pin = |key_id: &str, public_key: &[u8]| {
            serde_json::json!({
                "publisher_id": "com.chariox",
                "key_id": key_id,
                "public_key_base64": base64::engine::general_purpose::STANDARD.encode(public_key),
            })
            .to_string()
        };
        let mut small_order = [0_u8; 32];
        small_order[0] = 1;
        for (name, body) in [
            (
                "com.chariox.mail.publisher.json",
                pin("builtin-1", key(41).as_bytes()),
            ),
            (
                "com.chariox.notes.publisher.json",
                pin("builtin-2", key(42).as_bytes()),
            ),
            ("com.chariox.mail.chariox-app", "not a pin".to_owned()),
            ("broken.publisher.json", "{".to_owned()),
            ("weak.publisher.json", pin("builtin-weak", &small_order)),
        ] {
            std::fs::write(root.path().join(name), body).unwrap();
        }

        let keys = publisher_pins_in(root.path());
        assert_eq!(
            keys.iter()
                .map(|key| (key.key_id.as_str(), key.public_key))
                .collect::<Vec<_>>(),
            vec![("builtin-1", key(41)), ("builtin-2", key(42))]
        );
        assert!(publisher_pins_in(&root.path().join("missing")).is_empty());
    }

    #[test]
    fn owner_uninstall_with_forget_data_stays_uninstalled_while_failed_first_install_retries() {
        let root = crate::test_support::TestTempDir::new("builtin-uninstall-tombstone");
        let store = DurableKernelStateStore::open_owned(root.path().join("kernel.sqlite"))
            .expect("open durable store");
        let owner = "owner-1";
        let digest = format!("sha256:{}", "a".repeat(64));
        let digest = digest.as_str();

        // 1. Failed first install (staged + aborted before commit, generation == 0) must retry.
        let staged = store
            .mutate_app_installation(
                owner,
                AppRegistryMutation::CreateAndStage {
                    installation_id: "inst-failed".into(),
                    release: sample_release(digest),
                    now_ms: 100,
                },
            )
            .expect("stage first install");
        let token = match staged {
            AppRegistryOutcome::Update(record) => record.token,
            other => panic!("expected update record, got {other:?}"),
        };
        store
            .mutate_app_installation(
                owner,
                AppRegistryMutation::Abort {
                    token,
                    reason: "simulated first-boot failure".into(),
                    now_ms: 101,
                },
            )
            .expect("abort failed first install");
        assert_eq!(
            classify_builtin_state(&store, owner, "com.chariox.mail", digest).unwrap(),
            BuiltinState::NotInstalled
        );

        // 2. Successful install -> UpToDate.
        let staged2 = store
            .mutate_app_installation(
                owner,
                AppRegistryMutation::CreateAndStage {
                    installation_id: "inst-active".into(),
                    release: sample_release(digest),
                    now_ms: 200,
                },
            )
            .expect("stage second install");
        let token2 = match staged2 {
            AppRegistryOutcome::Update(record) => record.token,
            other => panic!("expected update record, got {other:?}"),
        };
        store
            .mutate_app_installation(
                owner,
                AppRegistryMutation::Decide {
                    token: token2.clone(),
                    decision: CapabilityDecision::Approved {
                        approval: CapabilityApproval {
                            decision_id: "dec-1".into(),
                            authority_ref: "builtin".into(),
                        },
                    },
                    now_ms: 201,
                },
            )
            .expect("approve");
        store
            .mutate_app_installation(
                owner,
                AppRegistryMutation::Quiesce {
                    token: token2.clone(),
                    now_ms: 202,
                },
            )
            .expect("quiesce");
        store
            .mutate_app_installation(
                owner,
                AppRegistryMutation::MarkPrepared {
                    token: token2.clone(),
                    now_ms: 203,
                },
            )
            .expect("prepare");
        let committed = store
            .mutate_app_installation(
                owner,
                AppRegistryMutation::Commit {
                    token: token2,
                    now_ms: 204,
                },
            )
            .expect("commit");
        let active_gen = match committed {
            AppRegistryOutcome::Active(active) => active.generation,
            other => panic!("expected active generation, got {other:?}"),
        };
        assert_eq!(
            classify_builtin_state(&store, owner, "com.chariox.mail", digest).unwrap(),
            BuiltinState::UpToDate
        );

        // 3. Owner uninstall (keeping data) -> UninstalledByOwner.
        let uninstalled = store
            .mutate_app_installation(
                owner,
                AppRegistryMutation::Uninstall {
                    installation_id: "inst-active".into(),
                    expected_generation: active_gen,
                    now_ms: 300,
                },
            )
            .expect("uninstall");
        let uninstalled_gen = match uninstalled {
            AppRegistryOutcome::Installation(inst) => inst.generation,
            other => panic!("expected installation, got {other:?}"),
        };
        assert_eq!(
            classify_builtin_state(&store, owner, "com.chariox.mail", digest).unwrap(),
            BuiltinState::UninstalledByOwner
        );

        // 4. Owner deletes data (ForgetData clears retained_json = NULL while keeping generation > 0)
        // -> MUST STILL be UninstalledByOwner so Mail never comes back on reboot!
        let forgotten = store
            .mutate_app_installation(
                owner,
                AppRegistryMutation::ForgetData {
                    installation_id: "inst-active".into(),
                    expected_generation: uninstalled_gen,
                },
            )
            .expect("forget data");
        match forgotten {
            AppRegistryOutcome::Installation(inst) => {
                assert!(inst.active.is_none());
                assert!(inst.retained.is_none());
                assert!(inst.generation > 0);
            }
            other => panic!("expected installation, got {other:?}"),
        }
        assert_eq!(
            classify_builtin_state(&store, owner, "com.chariox.mail", digest).unwrap(),
            BuiltinState::UninstalledByOwner
        );
    }

    #[test]
    fn row1152_builtin_upgrade_from_0_1_0_to_derived_version_commits_gen_2() {
        let root = crate::test_support::TestTempDir::new("builtin-upgrade-derived-version");
        let store = DurableKernelStateStore::open_owned(root.path().join("kernel.sqlite"))
            .expect("open durable store");
        let owner = "owner-1";
        let digest_v1 = format!("sha256:{}", "a".repeat(64));
        let digest_v2 = format!("sha256:{}", "b".repeat(64));

        // 1. Install initial 0.1.0 built-in release (generation 1).
        let staged1 = store
            .mutate_app_installation(
                owner,
                AppRegistryMutation::CreateAndStage {
                    installation_id: "inst-mail".into(),
                    release: sample_release(&digest_v1),
                    now_ms: 100,
                },
            )
            .expect("stage v1");
        let token1 = match staged1 {
            AppRegistryOutcome::Update(record) => record.token,
            other => panic!("expected update record, got {other:?}"),
        };
        for mutation in [
            AppRegistryMutation::Decide {
                token: token1.clone(),
                decision: CapabilityDecision::Approved {
                    approval: CapabilityApproval {
                        decision_id: "dec-v1".into(),
                        authority_ref: "kernel_builtin_install".into(),
                    },
                },
                now_ms: 101,
            },
            AppRegistryMutation::Quiesce {
                token: token1.clone(),
                now_ms: 102,
            },
            AppRegistryMutation::MarkPrepared {
                token: token1.clone(),
                now_ms: 103,
            },
            AppRegistryMutation::Commit {
                token: token1,
                now_ms: 104,
            },
        ] {
            store
                .mutate_app_installation(owner, mutation)
                .expect("commit v1 step");
        }

        // 2. Newer built-in digest classifies as NeedsUpgrade targeting generation 1.
        assert_eq!(
            classify_builtin_state(&store, owner, "com.chariox.mail", &digest_v2).unwrap(),
            BuiltinState::NeedsUpgrade {
                installation_id: "inst-mail".into(),
                expected_generation: 1,
            }
        );

        // 3. Upgrade using content-derived SemVer version commits generation 2 cleanly.
        let mut release_v2 = sample_release(&digest_v2);
        release_v2.version = "0.1.0+b.123456789abc".into();
        let staged2 = store
            .mutate_app_installation(
                owner,
                AppRegistryMutation::Stage {
                    installation_id: "inst-mail".into(),
                    expected_generation: 1,
                    release: release_v2,
                    now_ms: 200,
                },
            )
            .expect("stage v2 derived version");
        let token2 = match staged2 {
            AppRegistryOutcome::Update(record) => record.token,
            other => panic!("expected update record, got {other:?}"),
        };
        assert_eq!(token2.generation, 2);
        for mutation in [
            AppRegistryMutation::Decide {
                token: token2.clone(),
                decision: CapabilityDecision::Approved {
                    approval: CapabilityApproval {
                        decision_id: "dec-v2".into(),
                        authority_ref: "kernel_builtin_install".into(),
                    },
                },
                now_ms: 201,
            },
            AppRegistryMutation::Quiesce {
                token: token2.clone(),
                now_ms: 202,
            },
            AppRegistryMutation::MarkPrepared {
                token: token2.clone(),
                now_ms: 203,
            },
            AppRegistryMutation::Commit {
                token: token2,
                now_ms: 204,
            },
        ] {
            store
                .mutate_app_installation(owner, mutation)
                .expect("commit v2 step");
        }
        assert_eq!(
            classify_builtin_state(&store, owner, "com.chariox.mail", &digest_v2).unwrap(),
            BuiltinState::UpToDate
        );
    }

    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    #[tokio::test]
    async fn row1152_builtin_upload_step_retries_transient_busy_then_succeeds() {
        let root = crate::test_support::TestTempDir::new("builtin-upload-busy-retry");
        let store = DurableKernelStateStore::open_owned(root.path().join("kernel.sqlite"))
            .expect("open durable store");
        let control = AppControlService::new(store);
        // Saturate all 8 admission permits so the first upload attempt receives `Busy`.
        let mut held = Vec::new();
        while let Ok(permit) = control.try_admit() {
            held.push(permit);
        }
        assert!(!held.is_empty(), "expected admission permits to saturate");
        let releaser = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(75)).await;
            drop(held);
        });

        let payload = b"builtin-archive-bytes";
        let req = LocalDaemonRequest::BeginAppPackageUpload(BeginAppPackageUploadRequest {
            request_id: "builtin-busy-test".into(),
            expected_size: payload.len() as u64,
            sha256: format!("sha256:{:x}", Sha256::digest(payload)),
        });
        let mut cmd = KernelCommand::from_local_request("builtin-upload", None, None, &req);
        cmd.caller.user_id = Some("local".into());
        let upload = execute_builtin_upload_step(&control, &cmd, &req, "upload begin")
            .await
            .expect("upload begin should succeed after transient Busy clears");
        assert_eq!(upload.expected_size, payload.len() as u64);
        releaser.await.expect("releaser joined");
    }

    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    #[tokio::test]
    async fn builtin_staging_releases_upload_slots_across_repeated_upgrades_and_failures() {
        let root = crate::test_support::TestTempDir::new("builtin-upload-release");
        let store = DurableKernelStateStore::open_owned(root.path().join("kernel.sqlite"))
            .expect("open durable store");
        let control = AppControlService::new(store.clone());
        let owner = "owner-builtin-slots";
        let (bytes, publisher) = crate::durable_state::app_state::fixture_event_package();
        let archive_sha256 = format!("sha256:{:x}", Sha256::digest(&bytes));
        store
            .mutate_app_publisher(
                owner,
                AppPublisherMutation::Enroll {
                    publisher,
                    expected_revision: 0,
                    decision: TrustDecision {
                        decision_id: "builtin-test-pin".into(),
                        authority_ref: "kernel_test".into(),
                    },
                    now_ms: 1,
                },
            )
            .expect("enroll publisher");

        // Stage 5 real built-in installs and then open all 8 per-owner upload slots
        // (`UploadLimits::default().max_uploads_per_owner == 8`) simultaneously. If even
        // one built-in upload leaked its active slot, the 8th simultaneous upload fails
        // with `LimitExceeded`.
        for cycle in 0..5u64 {
            let operation = stage_builtin_archive(
                &store,
                &control,
                owner,
                &format!("builtin-cycle-{cycle}"),
                &bytes,
                archive_sha256.clone(),
                None,
            )
            .await
            .unwrap_or_else(|error| panic!("cycle {cycle} should succeed: {}", error.error));
            store
                .mutate_app_installation(
                    owner,
                    AppRegistryMutation::Abort {
                        token: operation.token,
                        reason: "test-cycle-reset".into(),
                        now_ms: 100 + cycle * 10,
                    },
                )
                .expect("abort staged cycle so next cycle can stage again");
        }

        async fn assert_all_eight_slots_free(
            control: &AppControlService,
            owner: &str,
            size: u64,
            archive_sha256: &str,
            tag: &str,
        ) {
            let mut handles = Vec::with_capacity(8);
            for slot in 0..8u64 {
                let req = LocalDaemonRequest::BeginAppPackageUpload(BeginAppPackageUploadRequest {
                    request_id: format!("probe-{tag}-{slot}"),
                    expected_size: size,
                    sha256: archive_sha256.to_owned(),
                });
                let mut cmd = KernelCommand::from_local_request("probe-upload", None, None, &req);
                cmd.caller.user_id = Some(owner.to_owned());
                match control.execute(&cmd, &req).await {
                    Some(LocalDaemonResponse::AppPackageUploadStatus { upload }) => {
                        handles.push(upload.handle);
                    }
                    other => panic!(
                        "slot {slot} after {tag} must be free (leaked built-in upload?): {other:?}"
                    ),
                }
            }
            for handle in handles {
                let abort_req = LocalDaemonRequest::AbortAppPackageUpload(
                    crate::local::AppPackageUploadRequest { handle },
                );
                let mut cmd =
                    KernelCommand::from_local_request("probe-abort", None, None, &abort_req);
                cmd.caller.user_id = Some(owner.to_owned());
                let _ = control.execute(&cmd, &abort_req).await;
            }
        }
        assert_all_eight_slots_free(
            &control,
            owner,
            bytes.len() as u64,
            &archive_sha256,
            "staged",
        )
        .await;

        // Failed prepare attempts must also release their upload slot rather than stranding it.
        let bad_bytes = b"not-a-valid-chariox-app-archive";
        let bad_sha = format!("sha256:{:x}", Sha256::digest(bad_bytes));
        for fail_cycle in 0..10u64 {
            let err = stage_builtin_archive(
                &store,
                &control,
                owner,
                &format!("builtin-bad-{fail_cycle}"),
                bad_bytes,
                bad_sha.clone(),
                None,
            )
            .await
            .expect_err("corrupt archive must fail prepare")
            .error;
            assert!(
                err.contains("builtin prepare failed"),
                "fail cycle {fail_cycle} hit wrong error (upload slot leaked?): {err}"
            );
        }
        assert_all_eight_slots_free(
            &control,
            owner,
            bytes.len() as u64,
            &archive_sha256,
            "failed-prepare",
        )
        .await;
    }

    #[test]
    fn row_1867_missing_built_in_apps_are_named_with_the_reason() {
        let notice = |missing: &[_]| missing_builtin_apps_notice(missing, "/opt/node/bin/node");
        assert_eq!(notice(&[]), None);
        assert_eq!(
            notice(&[
                ("Camera".into(), BuiltinMissingReason::Other),
                (
                    "Mail".into(),
                    BuiltinMissingReason::Node(NodeUnavailable::NotFound)
                )
            ])
            .unwrap(),
            "Mail could not be added: this machine has no Node.js that Chariox can use. Install \
             Node.js 22 or newer with this machine's package manager, then restart Chariox. Camera \
             could not be added: something went wrong on this machine. Restart Chariox to try again."
        );
        // Another Node.js would not help: only the configured one is tried.
        assert_eq!(
            notice(&[(
                "Mail".into(),
                BuiltinMissingReason::Node(NodeUnavailable::Configured)
            )])
            .unwrap(),
            "Mail could not be added: Chariox is set to use the Node.js at /opt/node/bin/node, \
             which is gone or not accepted. Install Node.js 22 or newer with this machine's \
             package manager, then reinstall Chariox."
        );
        assert_eq!(
            notice(&[
                (
                    "Calendar".into(),
                    BuiltinMissingReason::from_start_failure("app_lifecycle_preparation")
                ),
                (
                    "Camera".into(),
                    BuiltinMissingReason::from_start_failure("app_wasm_runtime")
                ),
                (
                    "Mail".into(),
                    BuiltinMissingReason::from_start_failure("app_aot_incompatible")
                ),
            ])
            .unwrap(),
            "Calendar, Camera and Mail could not be added: the App worker on this machine could \
             not start. Reinstall Chariox so its App worker matches this machine, then restart \
             Chariox."
        );
        assert_eq!(
            notice(&[(
                "Mail".into(),
                BuiltinMissingReason::from_start_failure("app_wasm_containment")
            )])
            .unwrap(),
            "Mail could not be added: this machine cannot isolate App workers as required. Check \
             the machine's sandbox setup, then restart Chariox."
        );
        assert_eq!(
            notice(&[(
                "Mail".into(),
                BuiltinMissingReason::from_start_failure("app_lifecycle_disk_space")
            )])
            .unwrap(),
            "Mail could not be added: there is not enough free disk space on this machine. Free \
             up space, then restart Chariox."
        );
        assert_eq!(
            notice(&[(
                "Mail".into(),
                BuiltinMissingReason::from_start_failure("app_lifecycle_deadline_prepare")
            )])
            .unwrap(),
            "Mail could not be added: starting it took too long on this machine. Restart Chariox \
             to try again."
        );
        assert_eq!(
            notice(&[(
                "Mail".into(),
                BuiltinMissingReason::from_start_failure("app_lifecycle_health")
            )])
            .unwrap(),
            "Mail could not be added: it started but did not become ready. Restart Chariox to try \
             again, or reinstall Chariox if it keeps failing."
        );
    }

    /// Row 1867: the machine takes the start of a built-in App, and the start then fails, here
    /// because this test machine has no App runtime.
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    #[tokio::test]
    async fn row_1867_a_built_in_app_whose_accepted_start_fails_is_missing_too() {
        let root = crate::test_support::TestTempDir::new("builtin-start-fails");
        let apps = root.path().join("apps");
        std::fs::create_dir(&apps).unwrap();
        let (bytes, publisher) = crate::durable_state::app_state::fixture_event_package();
        let archive = apps.join("example.chariox-app");
        std::fs::write(&archive, bytes).unwrap();
        let pin = serde_json::json!({
            "publisher_id": publisher.publisher_id,
            "key_id": publisher.key_id,
            "public_key_base64": base64::engine::general_purpose::STANDARD
                .encode(publisher.public_key.as_bytes()),
        });
        std::fs::write(archive.with_extension("publisher.json"), pin.to_string()).unwrap();
        let store = DurableKernelStateStore::open_owned(root.path().join("kernel.sqlite")).unwrap();
        let control = AppControlService::new(store.clone());
        let handle = tokio::runtime::Handle::current();
        let started = install_one_builtin_app(&store, &control, "alice", &archive, &handle)
            .await
            .map_err(|failure| failure.error)
            .expect("the start is accepted")
            .expect("a first install starts the App");
        assert!(
            first_start_failure(&store, "alice", &started.request_id)
                .await
                .is_some(),
            "the accepted start fails without an App runtime"
        );

        install_builtin_apps_in(&apps, store, control.clone(), "alice".into(), handle).await;
        assert_eq!(
            control.builtin_apps_missing("alice").as_deref(),
            Some(
                format!(
                    "{} could not be added: the App worker on this machine could not start. \
                     Reinstall Chariox so its App worker matches this machine, then restart \
                     Chariox.",
                    started.name
                )
                .as_str()
            )
        );
    }

    /// Row 1867: this test machine has no App runtime beside the kernel. The person's list of
    /// Apps says so, to its owner only.
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    #[tokio::test]
    async fn row_1867_the_list_of_apps_says_which_built_in_apps_are_missing_without_node() {
        let root = crate::test_support::TestTempDir::new("builtin-missing");
        let apps = root.path().join("apps");
        std::fs::create_dir(&apps).unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[27; 32]);
        for (id, name) in [("calendar", "Calendar"), ("mail", "Mail")] {
            let manifest = serde_json::from_value(serde_json::json!({
                "schema": "chariox.app.v2",
                "appId": format!("com.example.{id}"),
                "displayName": name,
                "version": "1.0.0",
                "publisher": { "id": "com.example", "keyId": "developer-1", "name": "Developer" },
                "appContractVersion": 3,
                "resourcePolicy": "chariox.app.resources.v1",
                "brokerContract": "1.0.0",
                "requiredFeatures": ["node-v8"],
                "runtime": { "engine": "node", "entry": "runtime/index.mjs" },
                "build": { "language": "javascript", "toolchain": "node-lts@24", "sdkVersion": "0.1.0" },
                "ui": { "entry": "ui/index.html" },
                "capabilities": {}
            }))
            .unwrap();
            let files = std::collections::BTreeMap::from([
                (
                    "runtime/index.mjs".into(),
                    b"export const handlers = { register() {} };\nexport default handlers;\n"
                        .to_vec(),
                ),
                ("ui/index.html".into(), b"<!doctype html>".to_vec()),
            ]);
            let limits = chariox_app_package::Limits::default();
            let archive = apps.join(format!("com.example.{id}.chariox-app"));
            let bytes =
                chariox_app_package::v2::pack(&manifest, &files, &key, &[], &limits).unwrap();
            std::fs::write(&archive, bytes).unwrap();
            let pin = serde_json::json!({
                "publisher_id": "com.example",
                "key_id": "developer-1",
                "public_key_base64": base64::engine::general_purpose::STANDARD
                    .encode(key.verifying_key().as_bytes()),
            });
            std::fs::write(archive.with_extension("publisher.json"), pin.to_string()).unwrap();
        }
        let store = DurableKernelStateStore::open_owned(root.path().join("kernel.sqlite")).unwrap();
        let control = AppControlService::new(store.clone());
        install_builtin_apps_in(
            &apps,
            store,
            control.clone(),
            "alice".into(),
            tokio::runtime::Handle::current(),
        )
        .await;

        let notice = async |owner: &str| {
            let request = LocalDaemonRequest::ListAppInstallations(
                crate::local::ListAppInstallationsRequest {
                    session_id: None,
                    after: None,
                    limit: None,
                },
            );
            let mut command = KernelCommand::from_local_request("apps", None, None, &request);
            command.caller.user_id = Some(owner.to_owned());
            match control.execute(&command, &request).await {
                Some(LocalDaemonResponse::AppInstallationsListed {
                    builtin_apps_missing,
                    ..
                }) => builtin_apps_missing,
                other => panic!("unexpected answer {other:?}"),
            }
        };
        assert_eq!(
            notice("alice").await.as_deref(),
            Some(
                "Calendar and Mail could not be added: the App runtime on this machine isn't \
                 installed correctly. Reinstall Chariox."
            )
        );
        assert_eq!(notice("bob").await, None);
    }

    /// Row 2379: three starts whose built-in App worker cannot start leave one entry per App
    /// (never duplicates) with a plain-words reason and next step in the list; a fourth good
    /// start activates each App in that same entry with zero unfinished entries left over.
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    #[tokio::test]
    async fn row_2379_failed_builtin_install_retries_in_its_own_entry_and_good_start_leaves_one_app(
    ) {
        let root = crate::test_support::TestTempDir::new("builtin-retry-own-entry");
        let apps = root.path().join("apps");
        std::fs::create_dir(&apps).unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[39; 32]);
        for id in ["calendar", "mail"] {
            let manifest: chariox_app_package::Manifest =
                serde_json::from_value(serde_json::json!({
                    "schema": "chariox.app.v1",
                    "appId": format!("com.example.{id}"),
                    "version": "1.0.0",
                    "publisher": { "id": "com.example", "keyId": "developer-1", "name": "Developer" },
                    "sdkVersion": chariox_app_package::SUPPORTED_SDK_VERSION,
                    "appContractVersion": 1,
                    "minKernelProtocol": crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                    "resourcePolicy": "chariox.app.resources.v1",
                    "runtime": { "engine": "node", "entry": "runtime/main.js" },
                    "ui": { "entry": "ui/index.html" },
                    "events": "schemas/events.json",
                    "capabilities": {}
                }))
                .unwrap();
            let events = serde_json::to_vec(&serde_json::json!({
                "events": [{
                    "name": "changed",
                    "direction": "outgoing",
                    "schemaVersion": 1,
                    "payloadSchema": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["text"],
                        "properties": { "text": { "type": "string" } }
                    }
                }]
            }))
            .unwrap();
            let files = std::collections::BTreeMap::from([
                (
                    "runtime/main.js".into(),
                    b"export default function register() {}".to_vec(),
                ),
                ("ui/index.html".into(), b"<!doctype html>".to_vec()),
                ("schemas/events.json".into(), events),
            ]);
            let limits = chariox_app_package::Limits::default();
            let archive = apps.join(format!("com.example.{id}.chariox-app"));
            let bytes = chariox_app_package::pack(&manifest, &files, &key, &limits).unwrap();
            std::fs::write(&archive, bytes).unwrap();
            let pin = serde_json::json!({
                "publisher_id": "com.example",
                "key_id": "developer-1",
                "public_key_base64": base64::engine::general_purpose::STANDARD
                    .encode(key.verifying_key().as_bytes()),
            });
            std::fs::write(archive.with_extension("publisher.json"), pin.to_string()).unwrap();
        }
        let db_path = root.path().join("kernel.sqlite");

        let open_store = || {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                match DurableKernelStateStore::open_owned(db_path.clone()) {
                    Ok(store) => return store,
                    Err(crate::error::DaemonError::LocalTransport {
                        operation: "durable_state.acquire_owner",
                        ..
                    }) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("reopen durable store: {error}"),
                }
            }
        };
        let list_apps = |control: AppControlService| async move {
            let request = LocalDaemonRequest::ListAppInstallations(
                crate::local::ListAppInstallationsRequest {
                    session_id: None,
                    after: None,
                    limit: None,
                },
            );
            let mut command = KernelCommand::from_local_request("apps", None, None, &request);
            command.caller.user_id = Some("alice".to_owned());
            match control.execute(&command, &request).await {
                Some(LocalDaemonResponse::AppInstallationsListed {
                    installations,
                    builtin_apps_missing,
                    ..
                }) => (installations, builtin_apps_missing),
                other => panic!("unexpected ListAppInstallations reply: {other:?}"),
            }
        };

        let mut first_ids: Option<std::collections::BTreeMap<String, String>> = None;
        for boot in 1..=3u8 {
            let store = open_store();
            let control = AppControlService::new(store.clone());
            // Without an App worker binary, staging succeeds and first-install startup fails
            // with `app_lifecycle_preparation`.
            install_builtin_apps_in(
                &apps,
                store.clone(),
                control.clone(),
                "alice".into(),
                tokio::runtime::Handle::current(),
            )
            .await;

            let (installations, missing) = list_apps(control.clone()).await;
            assert_eq!(
                installations.len(),
                2,
                "boot {boot}: each failing start must reuse the single entry per App, got: {installations:?}"
            );
            let ids: std::collections::BTreeMap<String, String> = installations
                .iter()
                .map(|app| (app.app_id.clone(), app.installation_id.clone()))
                .collect();
            assert_eq!(
                ids.keys().map(String::as_str).collect::<Vec<_>>(),
                vec!["com.example.calendar", "com.example.mail"]
            );
            for app in &installations {
                assert!(
                    app.active_release.is_none(),
                    "boot {boot}: failed start must not activate {}",
                    app.app_id
                );
                assert_eq!(app.generation, "0");
            }
            if let Some(expected) = &first_ids {
                assert_eq!(
                    &ids, expected,
                    "boot {boot}: retry must stay in the exact same installation entries"
                );
            } else {
                first_ids = Some(ids);
            }
            let notice =
                missing.expect("boot {boot}: missing built-in Apps notice must be present");
            assert!(
                notice.contains("com.example.calendar and com.example.mail")
                    && notice.contains("App worker")
                    && notice.contains("Reinstall Chariox")
                    && notice.contains("restart Chariox"),
                "boot {boot}: notice must explain why the install did not finish and what to do next, got: {notice}"
            );

            let lifecycle = control.lifecycle().clone();
            tokio::task::spawn_blocking(move || lifecycle.shutdown_blocking())
                .await
                .unwrap()
                .unwrap();
            drop(control);
            drop(store);
        }

        // Fourth start: working App worker activates both Apps in their existing entries.
        let store = open_store();
        let control = AppControlService::new(store.clone());
        let _observations = control.lifecycle().fixture_inbox_workers_with_mode(
            chariox_app_runtime::worker_process::test_fixture::Mode::Health,
        );
        install_builtin_apps_in(
            &apps,
            store.clone(),
            control.clone(),
            "alice".into(),
            tokio::runtime::Handle::current(),
        )
        .await;
        let (installations, missing) = list_apps(control.clone()).await;
        assert_eq!(
            installations.len(),
            2,
            "good start must leave exactly one installed App each and zero unfinished leftovers: {installations:?}"
        );
        let ids: std::collections::BTreeMap<String, String> = installations
            .iter()
            .map(|app| (app.app_id.clone(), app.installation_id.clone()))
            .collect();
        assert_eq!(
            Some(&ids),
            first_ids.as_ref(),
            "good start must activate the exact existing installation entries"
        );
        for app in &installations {
            let active = app
                .active_release
                .as_ref()
                .expect("good start must leave an active release");
            assert_eq!(active.version, "1.0.0");
        }
        assert_eq!(missing, None, "good start clears the missing notice");

        let lifecycle = control.lifecycle().clone();
        tokio::task::spawn_blocking(move || lifecycle.shutdown_blocking())
            .await
            .unwrap()
            .unwrap();
    }
}
