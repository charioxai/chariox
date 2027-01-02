//! Kernel-owned lifecycle control for local workflow publication runtimes.

use super::workflow_publication_owned_state::ExportAppPlan;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::{TcpListener, TcpStream};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use base64::Engine as _;
use rand::RngCore;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream as TokioTcpStream;
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use tokio::time::{sleep, Duration, Instant};

use crate::error::DaemonError;
use crate::local::{
    BindWorkflowPublicationDeploymentRequest, ControlWorkflowPublicationRuntimeRequest,
    LocalDaemonResponse, RegisterWorkflowPublicationEndpointRequest,
    WorkflowPublicationRuntimeAction,
};
use crate::runtime::projection::DaemonConfigProjectionStore;
use crate::session::WorkflowPublicationDefinition;
use crate::transport::relay_ports::RelayPeerClientPort;

use super::KernelRuntimeState;

pub const DEFAULT_PUBLICATION_RUNTIME_HOST: &str = "127.0.0.1";
pub const DEFAULT_PUBLICATION_RUNTIME_PORT: u16 = 3000;
/// How many ports above the default a start without a requested port may take.
pub const PUBLICATION_RUNTIME_PORT_SEARCH: u16 = 99;
pub const PUBLICATION_RUNTIME_RECOVERY_BASE_DELAY_MS: u64 = 1_000;
pub const PUBLICATION_RUNTIME_RECOVERY_MAX_DELAY_MS: u64 = 60_000;
/// A recovered runtime that stays up this long clears its backoff.
pub const PUBLICATION_RUNTIME_RECOVERY_STABLE_MS: u64 = 60_000;
// A source checkout may need to build the TypeScript gateway before it can
// listen. Keep the readiness deadline long enough for that one-time build;
// subsequent launches remain effectively immediate.
pub const PUBLICATION_RUNTIME_START_TIMEOUT: Duration = Duration::from_secs(60);
pub const PUBLICATION_RUNTIME_START_POLL: Duration = Duration::from_millis(50);
pub const PUBLICATION_GATEWAY_PARENT_PIPE_ENV: &str = "CHARIOX_PUBLICATION_EXIT_ON_STDIN_CLOSE";
/// P1.20: the runtime keys of App-bound deployment copies.
pub const DEPLOYMENT_COPY_KEY_PREFIX: &str = "deployment:";
pub const PACKAGE_DIGEST_MISMATCH: &str =
    "publication package digest no longer matches the bound deployment";

#[derive(Clone, Default)]
pub struct WorkflowPublicationRuntimeProcessStore {
    pub inner: Arc<Mutex<BTreeMap<String, WorkflowPublicationRuntimeProcess>>>,
    pub launching: Arc<Mutex<BTreeSet<String>>>,
    /// A free port is found by probing, so two launches probing at once would
    /// pick the same one. A launch without a requested port holds this from
    /// its probe until its gateway listens.
    pub port_search: Arc<Mutex<()>>,
    pub recoveries: Arc<Mutex<BTreeMap<String, WorkflowPublicationRuntimeRecovery>>>,
}

pub struct WorkflowPublicationRuntimeProcess {
    pub child: Option<Child>,
    pub process_id: Option<u32>,
    pub process_identity: Option<String>,
    pub host: String,
    pub port: u16,
    pub local_url: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkflowPublicationRuntimeRecovery {
    pub failures: u32,
    pub next_attempt_at_ms: u64,
    /// A package digest mismatch cannot heal by retrying: recovery waits until
    /// the deployment is rebound to a different package digest.
    pub parked_for_digest: Option<String>,
    /// When recovery last launched the runtime.
    pub launched_at_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkflowPublicationDeploymentBinding {
    pub setup_id: String,
    pub operation_key: String,
    pub deployment_id: String,
    pub environment_id: String,
    pub release_id: String,
    pub package_digest: String,
    pub desired_revision: u64,
    pub caller_claims_public_key_pem: String,
}

#[derive(Default)]
pub struct PublicationRuntimeLaunchContext {
    pub cloud_deployment_id: Option<String>,
    pub expected_package_digest: Option<String>,
    pub binding: Option<WorkflowPublicationDeploymentBinding>,
}

pub async fn execute_control_workflow_publication_runtime_request(
    runtime_state: &KernelRuntimeState,
    request: ControlWorkflowPublicationRuntimeRequest,
    caller_user_id: &str,
) -> Result<LocalDaemonResponse, DaemonError> {
    let publication = runtime_state
        .owned
        .session_store
        .read()
        .resolve_workflow_publication_ref(&request.session_id, &request.publication_ref)?;
    if !runtime_state.acts_for_owner(
        &request.session_id,
        caller_user_id,
        publication.created_by_user_id(),
    ) {
        return Err(super::KernelRuntimeOwnedState::deny_owner(
            caller_user_id,
            publication.created_by_user_id(),
            format!("workflow publication `{}`", request.publication_ref),
            "control workflow publication runtime",
        ));
    }
    let publication_id = publication.id().to_string();
    let process_key = publication_runtime_process_key(&request.session_id, &publication_id);
    match request.action {
        WorkflowPublicationRuntimeAction::Inspect => {
            inspect_publication_runtime(runtime_state, publication, process_key).await
        }
        WorkflowPublicationRuntimeAction::Stop => {
            stop_publication_runtime(runtime_state, &process_key).await?;
            let copied = publication_deployment_binding(&publication)
                .filter(|_| publication.apps().is_some());
            let publication = mark_publication_runtime_status(
                runtime_state,
                &request.session_id,
                &publication_id,
                "stopped",
                Some(None),
                Some(stopped_publication_runtime_metadata(&publication, true)),
            )?;
            // The stop is durable first: a restart never serves it again.
            persist_publication_deployment(runtime_state, &request.session_id)?;
            // A stopped App-bound deployment keeps no copy; the owner's
            // routes it had taken over resume. The stop stands if removal
            // fails for now: the runtime reconcile removes the copy of a
            // stopped source.
            if let Some(binding) = copied {
                if let Err(error) = remove_deployment_app_copy(
                    runtime_state,
                    publication.created_by_user_id(),
                    &binding.deployment_id,
                )
                .await
                {
                    crate::logging::warn_with_fields(
                        "daemon.publication_runtime",
                        "a stopped deployment's copy will be removed by the reconcile",
                        serde_json::json!({
                            "deployment_id": binding.deployment_id,
                            "error": error.to_string(),
                        }),
                    );
                }
            }
            Ok(LocalDaemonResponse::WorkflowPublicationRuntimeControlled {
                publication,
                action: WorkflowPublicationRuntimeAction::Stop,
                status: "stopped".to_string(),
                local_url: None,
                open_url: None,
                viewer_url: None,
                process_id: None,
                message: Some("publication runtime stopped".to_string()),
            })
        }
        WorkflowPublicationRuntimeAction::Start | WorkflowPublicationRuntimeAction::Restart => {
            // Refuse a conflicting request before stopping a working gateway.
            if let Some(port) = request
                .port
                .filter(|_| publication_has_ingress(&publication))
            {
                check_requested_port(port, &other_publication_ports(runtime_state, &publication))?;
            }
            if request.action == WorkflowPublicationRuntimeAction::Restart {
                stop_publication_runtime(runtime_state, &process_key).await?;
            }
            let publication =
                persist_start_intent(runtime_state, &request.session_id, publication)?;
            start_publication_runtime(
                runtime_state,
                request,
                publication,
                process_key,
                PublicationRuntimeLaunchContext::default(),
            )
            .await
        }
    }
}

pub async fn execute_bind_workflow_publication_deployment_request(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    relay_peer_client: &dyn RelayPeerClientPort,
    request: BindWorkflowPublicationDeploymentRequest,
    caller_user_id: &str,
) -> Result<LocalDaemonResponse, DaemonError> {
    let binding = validated_deployment_binding(&request)?;
    let publication = runtime_state
        .owned
        .session_store
        .read()
        .resolve_workflow_publication_ref(&request.session_id, &request.publication_ref)?;
    if !runtime_state.acts_for_owner(
        &request.session_id,
        caller_user_id,
        publication.created_by_user_id(),
    ) {
        return Err(super::KernelRuntimeOwnedState::deny_owner(
            caller_user_id,
            publication.created_by_user_id(),
            format!("workflow publication `{}`", request.publication_ref),
            "bind workflow publication deployment",
        ));
    }
    if !publication.enabled() {
        return Err(publication_runtime_error(
            "bind workflow publication deployment",
            "disabled workflow publications cannot be deployed",
        ));
    }
    let publication_id = publication.id().to_string();
    let process_key = publication_runtime_process_key(&request.session_id, &publication_id);
    let existing_binding = publication_deployment_binding(&publication);
    if let Some(existing) = existing_binding.as_ref() {
        if existing.operation_key == binding.operation_key {
            if existing != &binding {
                return Err(publication_runtime_error(
                    "bind workflow publication deployment",
                    "deployment bind operation key is already associated with different deployment facts",
                ));
            }
            if let Some(running) = runtime_state
                .owned
                .workflow_publication_runtimes
                .running(&process_key)
                .await?
            {
                persist_publication_deployment(runtime_state, &request.session_id)?;
                return Ok(bound_publication_response(
                    publication,
                    binding,
                    running.local_url,
                    running.process_id,
                    true,
                ));
            }
        }
    }

    // Verify the release before stopping the one that runs (a rollback after
    // the source changed is refused): a refused bind leaves it serving.
    let digests = bound_release_package_digests(
        runtime_state,
        &request.session_id,
        &publication,
        &binding.package_digest,
        None,
    )
    .map_err(|error| match error {
        DaemonError::LocalTransport { message, .. } => {
            publication_runtime_error("bind workflow publication deployment", message)
        }
        other => other,
    })?;
    if let Err(message) = validate_bound_release(&publication, &binding.package_digest, &digests) {
        return Err(publication_runtime_error(
            "bind workflow publication deployment",
            message,
        ));
    }
    // A deploy is an explicit start: it clears an earlier stop.
    let publication = persist_start_intent(runtime_state, &request.session_id, publication)?;
    if runtime_state
        .owned
        .workflow_publication_runtimes
        .running(&process_key)
        .await?
        .is_some()
    {
        stop_publication_runtime(runtime_state, &process_key).await?;
    }
    let port = if !publication_has_ingress(&publication) {
        None
    } else {
        Some(reserve_ephemeral_publication_runtime_port()?)
    };
    let launch = start_publication_runtime(
        runtime_state,
        ControlWorkflowPublicationRuntimeRequest {
            session_id: request.session_id.clone(),
            publication_ref: publication_id.clone(),
            action: WorkflowPublicationRuntimeAction::Start,
            host: Some(DEFAULT_PUBLICATION_RUNTIME_HOST.to_string()),
            port,
            kernel_url: None,
        },
        publication,
        process_key,
        PublicationRuntimeLaunchContext {
            cloud_deployment_id: Some(binding.deployment_id.clone()),
            expected_package_digest: Some(binding.package_digest.clone()),
            binding: Some(binding.clone()),
        },
    )
    .await?;
    let LocalDaemonResponse::WorkflowPublicationRuntimeControlled {
        publication,
        local_url,
        process_id,
        ..
    } = launch
    else {
        return Err(publication_runtime_error(
            "bind workflow publication deployment",
            "publication runtime launch returned an unexpected response",
        ));
    };
    let Some(local_url) = local_url else {
        return Ok(bound_publication_response(
            publication,
            binding,
            None,
            process_id,
            false,
        ));
    };
    let registered = super::workflow_publication_endpoint_runtime::execute_register_workflow_publication_endpoint_request(
        runtime_state,
        config_projection,
        relay_peer_client,
        RegisterWorkflowPublicationEndpointRequest {
            session_id: request.session_id,
            publication_ref: publication_id,
            local_url: local_url.clone(),
            runtime_session_id: Some(publication_runtime_session_id(&publication).to_string()),
            ttl_ms: None,
        },
        caller_user_id,
    )
    .await?;
    let LocalDaemonResponse::WorkflowPublicationEndpointRegistered { publication, .. } = registered
    else {
        return Err(publication_runtime_error(
            "bind workflow publication deployment",
            "publication endpoint registration returned an unexpected response",
        ));
    };
    persist_publication_deployment(runtime_state, publication.session_id())?;
    Ok(bound_publication_response(
        publication,
        binding,
        Some(local_url),
        process_id,
        false,
    ))
}

pub async fn reconcile_bound_workflow_publication_runtimes(runtime_state: &KernelRuntimeState) {
    stop_disabled_publication_runtimes(runtime_state).await;
    let candidates = runtime_state
        .owned
        .session_store
        .read()
        .durable_session_refs()
        .flat_map(|session| {
            session
                .workflow_publications()
                .iter()
                .filter(|publication| !is_deployment_copy(publication))
                .filter_map(|publication| {
                    publication_runtime_recovery_binding(publication)
                        .map(|binding| (publication.clone(), binding))
                })
        })
        .collect::<Vec<_>>();
    remove_orphaned_deployment_copies(runtime_state).await;
    let now_ms = crate::session::unix_epoch_ms();
    for (publication, binding) in candidates {
        let process_key =
            publication_runtime_process_key(publication.session_id(), publication.id());
        match runtime_state
            .owned
            .workflow_publication_runtimes
            .running(&process_key)
            .await
        {
            Ok(Some(_)) => {
                runtime_state
                    .owned
                    .workflow_publication_runtimes
                    .record_recovery_running(&process_key, now_ms)
                    .await;
                continue;
            }
            Ok(None) => {}
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.publication_runtime",
                    "failed to inspect bound publication runtime",
                    serde_json::json!({
                        "session_id": publication.session_id(),
                        "publication_id": publication.id(),
                        "deployment_id": binding.deployment_id,
                        "error": error.to_string(),
                    }),
                );
                continue;
            }
        }
        if !runtime_state
            .owned
            .workflow_publication_runtimes
            .recovery_due(&process_key, now_ms, &binding.package_digest)
            .await
            || runtime_state
                .owned
                .workflow_publication_runtimes
                .launching(&process_key)
                .await
        {
            continue;
        }
        // An App-bound deployment's copy may wait for App installs, which this
        // pump drives: recover it beside the pump.
        if publication.apps().is_some() {
            let state = runtime_state.clone();
            tokio::spawn(async move {
                recover_bound_publication_runtime(&state, publication, binding, process_key, now_ms)
                    .await
            });
            continue;
        }
        recover_bound_publication_runtime(runtime_state, publication, binding, process_key, now_ms)
            .await;
    }
    reconcile_local_workflow_publication_runtimes(runtime_state, now_ms).await;
}

pub fn local_publication_wants_running(publication: &WorkflowPublicationDefinition) -> bool {
    if !publication.enabled()
        || is_deployment_copy(publication)
        || publication_deployment_binding(publication).is_some()
        || stop_intended(publication)
    {
        return false;
    }
    let Some(deployment) = publication.deployment() else {
        return false;
    };
    if deployment
        .get("desired_state")
        .and_then(serde_json::Value::as_str)
        == Some("running")
    {
        return true;
    }
    deployment.get("kind").and_then(serde_json::Value::as_str) == Some("local_runtime")
        && matches!(
            deployment.get("status").and_then(serde_json::Value::as_str),
            Some("running" | "starting" | "ready")
        )
}

// The saved port belongs to the publication. Its current process may be
// listening elsewhere while another program occupies that port.
fn saved_publication_port(publication: &WorkflowPublicationDefinition) -> Option<u16> {
    publication
        .deployment()?
        .get("port")?
        .as_u64()
        .and_then(|value| u16::try_from(value).ok())
        .filter(|port| *port != 0)
}

fn last_gateway_port(publication: &WorkflowPublicationDefinition) -> Option<u16> {
    deployment_listener_port(publication.deployment()?)
}

fn deployment_listener_port(deployment: &serde_json::Value) -> Option<u16> {
    let url = deployment.get("local_url")?.as_str()?;
    url::Url::parse(url).ok()?.port_or_known_default()
}

fn listened_on_saved_port(publication: &WorkflowPublicationDefinition, port: u16) -> bool {
    last_gateway_port(publication) == Some(port)
        || publication
            .deployment()
            .and_then(|d| d.get("confirmed_port"))
            .and_then(serde_json::Value::as_u64)
            == Some(u64::from(port))
}

// Replacing local_url with a temporary listener must not change who wins
// a duplicate claim, even if recovery stops before the next Room starts.
fn preserve_port_claim(
    publication: &WorkflowPublicationDefinition,
    deployment: &mut serde_json::Value,
) {
    let Some(port) = saved_publication_port(publication) else {
        return;
    };
    if deployment.get("port").and_then(serde_json::Value::as_u64) == Some(u64::from(port))
        && deployment_listener_port(deployment) != Some(port)
        && listened_on_saved_port(publication, port)
    {
        deployment["confirmed_port"] = serde_json::json!(port);
    }
}

// Two older records can claim one address. Prefer its last listener, then
// the oldest publication, independently of the order Rooms are restored.
fn port_claim_order(
    publication: &WorkflowPublicationDefinition,
    port: u16,
) -> (bool, u64, &str, &str) {
    (
        !listened_on_saved_port(publication, port),
        publication.created_at_ms(),
        publication.session_id(),
        publication.id(),
    )
}

fn other_publication_ports(
    state: &KernelRuntimeState,
    current: &WorkflowPublicationDefinition,
) -> BTreeSet<u16> {
    let saved = saved_publication_port(current);
    let mut reserved = BTreeSet::new();
    // Stopped gateways still own their addresses. A deployment copy runs
    // through its source and has no independent claim.
    let sessions = state.owned.session_store.read();
    for other in sessions
        .durable_session_refs()
        .flat_map(|session| session.workflow_publications())
    {
        if is_deployment_copy(other)
            || (other.id() == current.id() && other.session_id() == current.session_id())
        {
            continue;
        }
        if let Some(port) = saved_publication_port(other).filter(|port| {
            Some(*port) != saved
                || port_claim_order(other, *port) < port_claim_order(current, *port)
        }) {
            reserved.insert(port);
        }
        // Reserve temporary addresses too, without giving a second claim
        // on the saved port. Binding still checks for a live listener.
        reserved.extend(last_gateway_port(other).filter(|port| Some(*port) != saved));
    }
    reserved
}

fn check_requested_port(port: u16, reserved: &BTreeSet<u16>) -> Result<(), DaemonError> {
    if reserved.contains(&port) {
        return Err(publication_runtime_error(
            "start workflow publication runtime",
            "That port belongs to another published workflow. Choose a different port.",
        ));
    }
    Ok(())
}

pub fn saved_local_publication_endpoint(
    publication: &WorkflowPublicationDefinition,
) -> (String, Option<u16>, Option<u32>, Option<String>) {
    let deployment = publication.deployment();
    let host = deployment
        .and_then(|value| value.get("host"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(DEFAULT_PUBLICATION_RUNTIME_HOST)
        .to_string();
    let port = saved_publication_port(publication);
    let process_id = deployment
        .and_then(|value| value.get("process_id"))
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| u32::try_from(value).ok());
    let process_identity = deployment
        .and_then(|value| value.get("process_identity"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    (host, port, process_id, process_identity)
}

#[cfg(target_os = "linux")]
pub fn publication_process_identity(pid: u32) -> Option<String> {
    let start = chariox_kernel_base::runtime::owned_process_signals::linux_start(pid).ok()??;
    let boot = chariox_kernel_base::provider::process_owner::boot_id()?;
    let namespace = fs::read_link(format!("/proc/{pid}/ns/pid")).ok()?;
    Some(format!("{pid}:{start}:{boot}:{}", namespace.to_str()?))
}

#[cfg(target_os = "macos")]
pub fn publication_process_identity(pid: u32) -> Option<String> {
    let start = chariox_kernel_base::runtime::containment::process(pid)
        .ok()?
        .start;
    let boot = chariox_kernel_base::provider::process_owner::boot_id()?;
    Some(format!("{pid}:{start}:{boot}:host"))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn publication_process_identity(_pid: u32) -> Option<String> {
    None
}

pub fn verified_adopted_process(
    process_id: Option<u32>,
    process_identity: Option<&str>,
) -> Option<u32> {
    let pid = process_id?;
    let expected = process_identity
        .map(str::trim)
        .filter(|value| !value.is_empty())?;
    let current = publication_process_identity(pid)?;
    (current == expected).then_some(pid)
}

#[allow(clippy::too_many_arguments)]
async fn try_adopt_surviving_publication_runtime(
    runtime_state: &KernelRuntimeState,
    publication: &WorkflowPublicationDefinition,
    process_key: &str,
    host: &str,
    port: u16,
    saved_pid: Option<u32>,
    saved_identity: Option<String>,
    now_ms: u64,
) -> bool {
    let Some(verified_pid) = verified_adopted_process(saved_pid, saved_identity.as_deref()) else {
        return false;
    };
    let Ok(Ok(snapshot)) = tokio::time::timeout(
        Duration::from_millis(500),
        publication_runtime_status_snapshot(host, port),
    )
    .await
    else {
        return false;
    };
    let expected_session = publication_runtime_session_id(publication);
    let matches_publication = snapshot
        .get("publication_id")
        .and_then(serde_json::Value::as_str)
        == Some(publication.id())
        && snapshot
            .get("runtime_session_id")
            .and_then(serde_json::Value::as_str)
            == Some(expected_session)
        && snapshot
            .get("runtime")
            .and_then(|runtime| runtime.get("reachable"))
            .and_then(serde_json::Value::as_bool)
            == Some(true);
    if !matches_publication {
        return false;
    }
    let process_id = Some(verified_pid);
    let local_url = publication_local_url(host, port);
    let kernel_url = publication_runtime_kernel_url(runtime_state, None);
    let mut deployment = publication_runtime_deployment_metadata(
        "running",
        host,
        saved_publication_port(publication)
            .filter(|saved| !other_publication_ports(runtime_state, publication).contains(saved))
            .unwrap_or(port),
        Some(local_url.as_str()),
        &kernel_url,
        process_id,
        saved_identity.as_deref(),
        None,
    );
    preserve_port_claim(publication, &mut deployment);
    runtime_state
        .owned
        .workflow_publication_runtimes
        .insert(
            process_key.to_string(),
            WorkflowPublicationRuntimeProcess {
                child: None,
                process_id,
                process_identity: saved_identity,
                host: host.to_string(),
                port,
                local_url: Some(local_url.clone()),
            },
        )
        .await;
    if let Err(error) = mark_publication_runtime_status(
        runtime_state,
        publication.session_id(),
        publication.id(),
        "running",
        Some(Some(local_url)),
        Some(deployment),
    ) {
        crate::logging::warn_with_fields(
            "daemon.publication_runtime",
            "failed to mark adopted publication runtime running",
            serde_json::json!({
                "session_id": publication.session_id(),
                "publication_id": publication.id(),
                "error": error.to_string(),
            }),
        );
    }
    let _ = persist_publication_deployment(runtime_state, publication.session_id());
    runtime_state
        .owned
        .workflow_publication_runtimes
        .record_recovery_running(process_key, now_ms)
        .await;
    true
}

async fn reconcile_local_workflow_publication_runtimes(
    runtime_state: &KernelRuntimeState,
    now_ms: u64,
) {
    let candidates = runtime_state
        .owned
        .session_store
        .read()
        .durable_session_refs()
        .flat_map(|session| {
            session
                .workflow_publications()
                .iter()
                .filter(|publication| local_publication_wants_running(publication))
                .cloned()
        })
        .collect::<Vec<_>>();
    for publication in candidates {
        let process_key =
            publication_runtime_process_key(publication.session_id(), publication.id());
        match runtime_state
            .owned
            .workflow_publication_runtimes
            .running(&process_key)
            .await
        {
            Ok(Some(_)) => {
                runtime_state
                    .owned
                    .workflow_publication_runtimes
                    .record_recovery_running(&process_key, now_ms)
                    .await;
                continue;
            }
            Ok(None) => {}
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.publication_runtime",
                    "failed to inspect local publication runtime",
                    serde_json::json!({
                        "session_id": publication.session_id(),
                        "publication_id": publication.id(),
                        "error": error.to_string(),
                    }),
                );
                continue;
            }
        }
        if !runtime_state
            .owned
            .workflow_publication_runtimes
            .recovery_due(&process_key, now_ms, "")
            .await
            || runtime_state
                .owned
                .workflow_publication_runtimes
                .launching(&process_key)
                .await
        {
            continue;
        }
        let (saved_host, saved_port, saved_pid, saved_identity) =
            saved_local_publication_endpoint(&publication);
        if publication_has_ingress(&publication) {
            if let Some(port) = last_gateway_port(&publication).or(saved_port) {
                if try_adopt_surviving_publication_runtime(
                    runtime_state,
                    &publication,
                    &process_key,
                    &saved_host,
                    port,
                    saved_pid,
                    saved_identity,
                    now_ms,
                )
                .await
                {
                    continue;
                }
            }
        }
        let result = start_publication_runtime(
            runtime_state,
            ControlWorkflowPublicationRuntimeRequest {
                session_id: publication.session_id().to_string(),
                publication_ref: publication.id().to_string(),
                action: WorkflowPublicationRuntimeAction::Start,
                host: Some(saved_host),
                port: None,
                kernel_url: None,
            },
            publication.clone(),
            process_key.clone(),
            PublicationRuntimeLaunchContext::default(),
        )
        .await;
        let finished_ms = crate::session::unix_epoch_ms();
        match result {
            Ok(_) => {
                runtime_state
                    .owned
                    .workflow_publication_runtimes
                    .record_recovery_launch(&process_key, finished_ms)
                    .await;
            }
            Err(error) => {
                runtime_state
                    .owned
                    .workflow_publication_runtimes
                    .record_recovery_failure(&process_key, finished_ms)
                    .await;
                crate::logging::warn_with_fields(
                    "daemon.publication_runtime",
                    "failed to recover local publication runtime",
                    serde_json::json!({
                        "session_id": publication.session_id(),
                        "publication_id": publication.id(),
                        "error": error.to_string(),
                    }),
                );
            }
        }
    }
}

pub async fn recover_bound_publication_runtime(
    runtime_state: &KernelRuntimeState,
    publication: WorkflowPublicationDefinition,
    binding: WorkflowPublicationDeploymentBinding,
    process_key: String,
    now_ms: u64,
) {
    let port = if !publication_has_ingress(&publication) {
        None
    } else {
        match reserve_ephemeral_publication_runtime_port() {
            Ok(port) => Some(port),
            Err(error) => {
                runtime_state
                    .owned
                    .workflow_publication_runtimes
                    .record_recovery_failure(&process_key, now_ms)
                    .await;
                crate::logging::warn_with_fields(
                    "daemon.publication_runtime",
                    "failed to reserve bound publication runtime port",
                    serde_json::json!({
                        "session_id": publication.session_id(),
                        "publication_id": publication.id(),
                        "deployment_id": binding.deployment_id,
                        "error": error.to_string(),
                    }),
                );
                return;
            }
        }
    };
    let result = start_publication_runtime(
        runtime_state,
        ControlWorkflowPublicationRuntimeRequest {
            session_id: publication.session_id().to_string(),
            publication_ref: publication.id().to_string(),
            action: WorkflowPublicationRuntimeAction::Start,
            host: Some(DEFAULT_PUBLICATION_RUNTIME_HOST.to_string()),
            port,
            kernel_url: None,
        },
        publication.clone(),
        process_key.clone(),
        PublicationRuntimeLaunchContext {
            cloud_deployment_id: Some(binding.deployment_id.clone()),
            expected_package_digest: Some(binding.package_digest.clone()),
            binding: Some(binding.clone()),
        },
    )
    .await;
    // An App-bound start can take seconds: the backoff counts from its end.
    let finished_ms = crate::session::unix_epoch_ms();
    match result {
        Ok(_) => {
            // A gateway can report started and still exit during startup: the
            // launch keeps its backoff until the runtime has stayed up.
            runtime_state
                .owned
                .workflow_publication_runtimes
                .record_recovery_launch(&process_key, finished_ms)
                .await;
            crate::logging::info_with_fields(
                "daemon.publication_runtime",
                "recovered bound publication runtime",
                serde_json::json!({
                    "session_id": publication.session_id(),
                    "publication_id": publication.id(),
                    "deployment_id": binding.deployment_id,
                }),
            );
        }
        Err(error) if is_package_digest_mismatch(&error) => {
            runtime_state
                .owned
                .workflow_publication_runtimes
                .park_recovery(&process_key, &binding.package_digest)
                .await;
            crate::logging::warn_with_fields(
                "daemon.publication_runtime",
                "bound publication runtime waits for its deployment to be rebound",
                serde_json::json!({
                    "session_id": publication.session_id(),
                    "publication_id": publication.id(),
                    "deployment_id": binding.deployment_id,
                    "error": error.to_string(),
                }),
            );
        }
        Err(error) => {
            runtime_state
                .owned
                .workflow_publication_runtimes
                .record_recovery_failure(&process_key, finished_ms)
                .await;
            crate::logging::warn_with_fields(
                "daemon.publication_runtime",
                "failed to recover bound publication runtime",
                serde_json::json!({
                    "session_id": publication.session_id(),
                    "publication_id": publication.id(),
                    "deployment_id": binding.deployment_id,
                    "error": error.to_string(),
                }),
            );
        }
    }
}

/// A disabled publication (for example, one whose workflow was deleted) must
/// not keep its gateway serving requests the kernel will refuse.
pub async fn stop_disabled_publication_runtimes(runtime_state: &KernelRuntimeState) {
    let disabled = runtime_state
        .owned
        .session_store
        .read()
        .durable_session_refs()
        .flat_map(|session| {
            session
                .workflow_publications()
                .iter()
                .filter(|publication| !publication.enabled())
                .cloned()
        })
        .collect::<Vec<_>>();
    for publication in disabled {
        let process_key =
            publication_runtime_process_key(publication.session_id(), publication.id());
        match runtime_state
            .owned
            .workflow_publication_runtimes
            .running(&process_key)
            .await
        {
            Ok(Some(_)) => {}
            Ok(None) => continue,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.publication_runtime",
                    "failed to inspect disabled publication runtime",
                    serde_json::json!({
                        "session_id": publication.session_id(),
                        "publication_id": publication.id(),
                        "error": error.to_string(),
                    }),
                );
                continue;
            }
        }
        let result = stop_publication_runtime(runtime_state, &process_key)
            .await
            .and_then(|()| {
                mark_publication_runtime_status(
                    runtime_state,
                    publication.session_id(),
                    publication.id(),
                    "stopped",
                    Some(None),
                    Some(stopped_publication_runtime_metadata(&publication, false)),
                )
            });
        if let Err(error) = result {
            crate::logging::warn_with_fields(
                "daemon.publication_runtime",
                "failed to stop disabled publication runtime",
                serde_json::json!({
                    "session_id": publication.session_id(),
                    "publication_id": publication.id(),
                    "error": error.to_string(),
                }),
            );
        }
    }
}

pub async fn inspect_publication_runtime(
    runtime_state: &KernelRuntimeState,
    publication: WorkflowPublicationDefinition,
    process_key: String,
) -> Result<LocalDaemonResponse, DaemonError> {
    let running = runtime_state
        .owned
        .workflow_publication_runtimes
        .running(&process_key)
        .await?;
    let local_url = running
        .as_ref()
        .and_then(|process| process.local_url.clone());
    let process_id = running.as_ref().and_then(|process| process.process_id);
    let runtime_snapshot = if let Some(process) = running.as_ref() {
        publication_runtime_status_snapshot(&process.host, process.port)
            .await
            .ok()
    } else {
        None
    };
    let mut publication = if let Some(process) = running.as_ref() {
        mark_publication_runtime_status(
            runtime_state,
            publication.session_id(),
            publication.id(),
            "running",
            Some(local_url.clone()),
            Some(running_publication_runtime_metadata(
                &publication,
                process,
                false,
            )),
        )?
    } else if publication.status() == Some("error") || publication.runtime_last_error().is_some() {
        publication
    } else {
        mark_publication_runtime_status(
            runtime_state,
            publication.session_id(),
            publication.id(),
            "stopped",
            Some(None),
            Some(stopped_publication_runtime_metadata(&publication, false)),
        )?
    };
    if let Some(snapshot) = runtime_snapshot {
        let latest_run = snapshot
            .get("latest_run")
            .filter(|value| !value.is_null())
            .cloned();
        let recent_runs = snapshot
            .get("recent_runs")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default();
        let latest_output = snapshot
            .get("latest_output")
            .filter(|value| !value.is_null())
            .cloned();
        publication = runtime_state
            .owned
            .session_store
            .write()
            .set_workflow_publication_runtime_run_observability(
                publication.session_id(),
                publication.id(),
                latest_run,
                recent_runs,
                latest_output,
            )?;
    }
    let status = publication.status().unwrap_or("stopped").to_string();
    let open_url = running.as_ref().and_then(|_| {
        publication
            .open_url()
            .map(str::to_string)
            .or(local_url.clone())
    });
    let viewer_url = running.as_ref().and_then(|_| {
        publication
            .viewer_url()
            .map(str::to_string)
            .or_else(|| open_url.clone())
            .or(local_url.clone())
    });
    let message = if running.is_some() {
        "publication runtime is running"
    } else {
        "publication runtime process is not running"
    };
    Ok(LocalDaemonResponse::WorkflowPublicationRuntimeControlled {
        publication,
        action: WorkflowPublicationRuntimeAction::Inspect,
        status,
        local_url,
        open_url,
        viewer_url,
        process_id,
        message: Some(message.to_string()),
    })
}

pub async fn publication_runtime_status_snapshot(
    host: &str,
    port: u16,
) -> Result<serde_json::Value, String> {
    let mut stream = TokioTcpStream::connect((host, port))
        .await
        .map_err(|error| format!("failed to connect to publication status endpoint: {error}"))?;
    let request = format!(
        "GET /.well-known/chariox/publication/status HTTP/1.1\r\nHost: {host}:{port}\r\nAccept: application/json\r\nConnection: close\r\n\r\n",
    );
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|error| format!("failed to request publication status: {error}"))?;
    let mut response = Vec::new();
    stream
        .take(4 * 1024 * 1024)
        .read_to_end(&mut response)
        .await
        .map_err(|error| format!("failed to read publication status: {error}"))?;
    let separator = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| "publication status response omitted HTTP headers".to_string())?;
    let headers = String::from_utf8_lossy(&response[..separator]);
    if !headers
        .lines()
        .next()
        .is_some_and(|line| line.contains(" 200 "))
    {
        return Err(format!("publication status endpoint returned {headers}"));
    }
    serde_json::from_slice(&response[separator + 4..])
        .map_err(|error| format!("publication status endpoint returned invalid JSON: {error}"))
}

pub async fn start_publication_runtime(
    runtime_state: &KernelRuntimeState,
    request: ControlWorkflowPublicationRuntimeRequest,
    publication: WorkflowPublicationDefinition,
    process_key: String,
    launch_context: PublicationRuntimeLaunchContext,
) -> Result<LocalDaemonResponse, DaemonError> {
    let launch_context = publication_runtime_launch_context(&publication, launch_context);
    if !runtime_state
        .owned
        .workflow_publication_runtimes
        .claim_launch(&process_key)
        .await
    {
        return Err(publication_runtime_error(
            "start workflow publication runtime",
            "publication runtime launch is already in progress",
        ));
    }
    let result = start_publication_runtime_claimed(
        runtime_state,
        request,
        publication,
        process_key.clone(),
        launch_context,
    )
    .await;
    runtime_state
        .owned
        .workflow_publication_runtimes
        .release_launch(&process_key)
        .await;
    result
}

pub async fn start_publication_runtime_claimed(
    runtime_state: &KernelRuntimeState,
    request: ControlWorkflowPublicationRuntimeRequest,
    publication: WorkflowPublicationDefinition,
    process_key: String,
    launch_context: PublicationRuntimeLaunchContext,
) -> Result<LocalDaemonResponse, DaemonError> {
    let host = request
        .host
        .as_deref()
        .and_then(|value| {
            let trimmed = value.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        })
        .unwrap_or(DEFAULT_PUBLICATION_RUNTIME_HOST)
        .to_string();
    let no_ingress = !publication_has_ingress(&publication);
    if let Some(existing) = runtime_state
        .owned
        .workflow_publication_runtimes
        .running(&process_key)
        .await?
    {
        let refreshed = mark_publication_runtime_status(
            runtime_state,
            &request.session_id,
            publication.id(),
            "running",
            None,
            Some(running_publication_runtime_metadata(
                &publication,
                &existing,
                true,
            )),
        )?;
        let open_url = refreshed.open_url().map(str::to_string);
        let viewer_url = refreshed.viewer_url().map(str::to_string);
        return Ok(LocalDaemonResponse::WorkflowPublicationRuntimeControlled {
            publication: refreshed,
            action: WorkflowPublicationRuntimeAction::Start,
            status: "running".to_string(),
            local_url: existing.local_url,
            open_url,
            viewer_url,
            process_id: existing.process_id,
            message: Some("publication runtime is already running".to_string()),
        });
    }

    let _port_search = match (request.port, no_ingress) {
        (None, false) => Some(
            runtime_state
                .owned
                .workflow_publication_runtimes
                .hold_port_search()
                .await,
        ),
        _ => None,
    };
    let reserved = if no_ingress {
        BTreeSet::new()
    } else {
        other_publication_ports(runtime_state, &publication)
    };
    let preferred = saved_publication_port(&publication)
        .filter(|_| !no_ingress && launch_context.binding.is_none());
    let port = match publication_runtime_port_with_preferred(
        &host,
        request.port,
        preferred,
        no_ingress,
        &reserved,
    ) {
        Ok(port) => port,
        Err(error) => {
            let message = publication_runtime_error_message(&error);
            let _ = mark_publication_runtime_error(
                runtime_state,
                &request.session_id,
                publication.id(),
                &message,
            );
            return Err(error);
        }
    };
    let kernel_url = publication_runtime_kernel_url(runtime_state, request.kernel_url.as_deref());
    let package_kernel_url = publication_runtime_package_kernel_url(
        &kernel_url,
        launch_context.expected_package_digest.as_deref(),
    );
    if let Err(error) = validate_publication_runtime_bind_address(&host, port, no_ingress) {
        let message = publication_runtime_error_message(&error);
        let _ = mark_publication_runtime_error(
            runtime_state,
            &request.session_id,
            publication.id(),
            &message,
        );
        return Err(error);
    }
    if let Some(expected) = launch_context.expected_package_digest.as_deref() {
        let digests = match bound_release_package_digests(
            runtime_state,
            &request.session_id,
            &publication,
            expected,
            package_kernel_url,
        ) {
            Ok(digests) => digests,
            Err(error) => {
                let message = publication_runtime_error_message(&error);
                let _ = mark_publication_runtime_error(
                    runtime_state,
                    &request.session_id,
                    publication.id(),
                    &message,
                );
                return Err(error);
            }
        };
        if let Err(message) = validate_bound_release(&publication, expected, &digests) {
            let _ = mark_publication_runtime_error(
                runtime_state,
                &request.session_id,
                publication.id(),
                &message,
            );
            return Err(publication_runtime_error(
                "start workflow publication runtime",
                message,
            ));
        }
    }
    // P1.20: a bound App-bound publication runs as its deployment's copy.
    let copy_session_id = match launch_context.binding.as_ref() {
        Some(binding) if publication.apps().is_some() => {
            match deployment_app_copy(runtime_state, &publication, binding).await {
                Ok(session_id) => session_id,
                Err(error) => {
                    let message = publication_runtime_error_message(&error);
                    let _ = mark_publication_runtime_error(
                        runtime_state,
                        &request.session_id,
                        publication.id(),
                        &message,
                    );
                    return Err(error);
                }
            }
        }
        _ => None,
    };
    let local_url = if no_ingress {
        None
    } else {
        Some(publication_local_url(&host, port))
    };
    let gateway_entry = match resolve_workflow_publication_gateway_entry() {
        Ok(path) => path,
        Err(error) => {
            let message = publication_runtime_error_message(&error);
            let _ = mark_publication_runtime_error(
                runtime_state,
                &request.session_id,
                publication.id(),
                &message,
            );
            return Err(error);
        }
    };
    let node_bin = match super::agent_trigger_gateway::resolve_local_gateway_node(
        "start workflow publication runtime",
        "workflow trigger server",
    )
    .await
    {
        Ok(path) => path,
        Err(error) => {
            let message = publication_runtime_error_message(&error);
            let _ = mark_publication_runtime_error(
                runtime_state,
                &request.session_id,
                publication.id(),
                &message,
            );
            return Err(error);
        }
    };
    let mut command = crate::process_spawn::async_command(node_bin);
    command
        .arg(&gateway_entry)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .env("HOST", &host)
        .env("PORT", port.to_string())
        .env(
            "CHARIOX_PUBLICATION_SESSION_ID",
            copy_session_id.as_deref().unwrap_or(&request.session_id),
        )
        .env("CHARIOX_PUBLICATION_ID", publication.id())
        .env("CHARIOX_KERNEL_URL", &kernel_url);
    exit_gateway_with_kernel(&mut command);
    if let Some(deployment_id) = launch_context.cloud_deployment_id.as_deref() {
        command.env("CHARIOX_PUBLICATION_CLOUD_DEPLOYMENT_ID", deployment_id);
    }
    let caller_claims_config = launch_context
        .binding
        .as_ref()
        .map(write_publication_caller_claims_config)
        .transpose()?;
    if let Some(path) = caller_claims_config.as_ref() {
        command.env("CHARIOX_PUBLICATION_CALLER_CLAIMS_CONFIG_FILE", path);
    }
    let auth_token_file =
        chariox_kernel_base::boundary_helpers::configured_kernel_local_auth_token()
            .map(|token| {
                write_one_shot_private_file(
                    "chariox-workflow-publication-auth",
                    ".token",
                    token.as_bytes(),
                )
            })
            .transpose()
            .map_err(|error| {
                if let Some(path) = caller_claims_config.as_ref() {
                    let _ = fs::remove_file(path);
                }
                tracing::warn!(error = %error, "failed to write one-shot workflow publication auth token");
                let message = "The trigger could not start on this machine.".to_string();
                let _ = mark_publication_runtime_error(
                    runtime_state,
                    &request.session_id,
                    publication.id(),
                    &message,
                );
                publication_runtime_error("start workflow publication runtime", message)
            })?;
    if let Some(path) = auth_token_file.as_ref() {
        command.env(
            chariox_kernel_base::boundary_constants::KERNEL_LOCAL_AUTH_TOKEN_FILE_ENV,
            path,
        );
    }
    let mut child = command.spawn().map_err(|error| {
        if let Some(path) = caller_claims_config.as_ref() {
            let _ = fs::remove_file(path);
        }
        if let Some(path) = auth_token_file.as_ref() {
            let _ = fs::remove_file(path);
        }
        tracing::warn!(
            entry = %gateway_entry.display(),
            error = %error,
            "failed to spawn workflow publication gateway"
        );
        let message = "The trigger could not start on this machine.".to_string();
        let _ = mark_publication_runtime_error(
            runtime_state,
            &request.session_id,
            publication.id(),
            &message,
        );
        DaemonError::LocalTransport {
            operation: "start workflow publication runtime",
            message,
        }
    })?;
    let process_id = child.id();
    if let Err(detail) = wait_for_publication_runtime_start(
        &mut child,
        &host,
        port,
        no_ingress,
        caller_claims_config.as_deref(),
        auth_token_file.as_deref(),
    )
    .await
    {
        if let Some(path) = caller_claims_config.as_ref() {
            let _ = fs::remove_file(path);
        }
        if let Some(path) = auth_token_file.as_ref() {
            let _ = fs::remove_file(path);
        }
        tracing::warn!(
            session_id = %request.session_id,
            publication_id = %publication.id(),
            detail = %detail,
            "workflow publication gateway failed to become ready"
        );
        let message = plain_publication_start_failure(&detail, port);
        let _ = mark_publication_runtime_error(
            runtime_state,
            &request.session_id,
            publication.id(),
            &message,
        );
        return Err(DaemonError::LocalTransport {
            operation: "start workflow publication runtime",
            message,
        });
    }
    if let Some(path) = caller_claims_config.as_ref() {
        let _ = fs::remove_file(path);
    }
    if let Some(path) = auth_token_file.as_ref() {
        let _ = fs::remove_file(path);
    }
    let process_identity = process_id.and_then(publication_process_identity);
    register_launched_runtime(
        runtime_state,
        &request.session_id,
        publication.id(),
        process_key,
        WorkflowPublicationRuntimeProcess {
            child: Some(child),
            process_id,
            process_identity: process_identity.clone(),
            host: host.clone(),
            port,
            local_url: local_url.clone(),
        },
    )
    .await?;
    let runtime_status =
        launched_publication_runtime_status(no_ingress, launch_context.binding.is_some());
    let mut deployment = publication_runtime_deployment_metadata(
        runtime_status,
        &host,
        // An external listener only displaces us temporarily. Losing a
        // duplicate claim gives us a new permanent address instead.
        request
            .port
            .or(preferred.filter(|saved| !reserved.contains(saved)))
            .filter(|_| !no_ingress)
            .unwrap_or(port),
        local_url.as_deref(),
        &kernel_url,
        process_id,
        process_identity.as_deref(),
        launch_context.binding.as_ref(),
    );
    preserve_port_claim(&publication, &mut deployment);
    if let Some(copy_session_id) = copy_session_id.as_deref() {
        deployment["app_copy_session_id"] = serde_json::json!(copy_session_id);
        // The gateway registers the copy's endpoint: the same binding gives it
        // the deployment's stable tunnel.
        mark_publication_runtime_status(
            runtime_state,
            copy_session_id,
            publication.id(),
            runtime_status,
            Some(local_url.clone()),
            Some(deployment.clone()),
        )?;
    }
    let publication = mark_publication_runtime_status(
        runtime_state,
        &request.session_id,
        publication.id(),
        runtime_status,
        Some(local_url.clone()),
        Some(deployment),
    )?;
    // Persist the running deployment so both bound and local publications
    // recover automatically after a kernel restart.
    persist_publication_deployment(runtime_state, &request.session_id)?;
    Ok(LocalDaemonResponse::WorkflowPublicationRuntimeControlled {
        publication,
        action: request.action,
        status: runtime_status.to_string(),
        local_url: local_url.clone(),
        open_url: local_url.clone(),
        viewer_url: local_url,
        process_id,
        message: Some(launched_publication_runtime_message(no_ingress).to_string()),
    })
}

pub fn write_publication_caller_claims_config(
    binding: &WorkflowPublicationDeploymentBinding,
) -> Result<PathBuf, DaemonError> {
    let payload = serde_json::to_vec(&serde_json::json!({
        "schema_version": 1,
        "deployment_id": binding.deployment_id,
        "environment_id": binding.environment_id,
        "public_key_pem": binding.caller_claims_public_key_pem,
    }))
    .map_err(|error| {
        publication_runtime_error(
            "start workflow publication runtime",
            format!("failed to serialize caller claims config: {error}"),
        )
    })?;
    write_one_shot_private_file("chariox-publication-caller-claims", ".json", &payload).map_err(
        |error| {
            publication_runtime_error(
                "start workflow publication runtime",
                format!("failed to write caller claims config: {error}"),
            )
        },
    )
}

/// A new owner-only file in the temp directory that a gateway reads once and
/// removes, so its secret never reaches a command line or an environment value.
pub fn write_one_shot_private_file(
    prefix: &str,
    extension: &str,
    payload: &[u8],
) -> std::io::Result<PathBuf> {
    for _ in 0..8 {
        let mut suffix = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut suffix);
        let path = std::env::temp_dir().join(format!(
            "{prefix}-{}{extension}",
            suffix
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>(),
        ));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        match options.open(&path) {
            Ok(mut file) => {
                if let Err(error) = file.write_all(payload).and_then(|_| file.sync_all()) {
                    let _ = fs::remove_file(&path);
                    return Err(error);
                }
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "no unused file name",
    ))
}

pub fn validate_caller_claims_public_key(value: &str) -> Result<(), DaemonError> {
    let lines = value.lines().collect::<Vec<_>>();
    let decoded = lines.get(1).and_then(|encoded| {
        base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .ok()
            .filter(|der| {
                der.len() == 44
                    && der[..12]
                        == [
                            0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
                        ]
                    && base64::engine::general_purpose::STANDARD.encode(der) == *encoded
            })
    });
    let valid = !value.contains(['\r', '\0'])
        && value.ends_with('\n')
        && lines.len() == 3
        && lines[0] == "-----BEGIN PUBLIC KEY-----"
        && decoded.is_some()
        && lines[2] == "-----END PUBLIC KEY-----";
    if valid {
        return Ok(());
    }
    Err(publication_runtime_error(
        "bind workflow publication deployment",
        "deployment bind caller_claims_public_key_pem must be a canonical Ed25519 SPKI public key",
    ))
}

pub fn validated_deployment_binding(
    request: &BindWorkflowPublicationDeploymentRequest,
) -> Result<WorkflowPublicationDeploymentBinding, DaemonError> {
    for (label, value) in [
        ("setup_id", request.setup_id.as_str()),
        ("operation_key", request.operation_key.as_str()),
        ("deployment_id", request.deployment_id.as_str()),
        ("environment_id", request.environment_id.as_str()),
        ("release_id", request.release_id.as_str()),
    ] {
        if value.trim().is_empty() || value.len() > 200 || value.contains(['\r', '\n', '\0']) {
            return Err(publication_runtime_error(
                "bind workflow publication deployment",
                format!("deployment bind {label} is invalid"),
            ));
        }
    }
    let expected_operation_key = format!("deployment-setup:{}:runtime", request.setup_id);
    if request.operation_key != expected_operation_key {
        return Err(publication_runtime_error(
            "bind workflow publication deployment",
            format!("deployment bind operation_key must be {expected_operation_key}"),
        ));
    }
    let digest = request
        .package_digest
        .strip_prefix("sha256:")
        .filter(|value| {
            value.len() == 64
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        });
    if digest.is_none() {
        return Err(publication_runtime_error(
            "bind workflow publication deployment",
            "deployment bind package_digest must be a lowercase sha256 digest",
        ));
    }
    validate_caller_claims_public_key(&request.caller_claims_public_key_pem)?;
    Ok(WorkflowPublicationDeploymentBinding {
        setup_id: request.setup_id.clone(),
        operation_key: request.operation_key.clone(),
        deployment_id: request.deployment_id.clone(),
        environment_id: request.environment_id.clone(),
        release_id: request.release_id.clone(),
        package_digest: request.package_digest.clone(),
        desired_revision: request.desired_revision,
        caller_claims_public_key_pem: request.caller_claims_public_key_pem.clone(),
    })
}

pub fn publication_deployment_binding(
    publication: &WorkflowPublicationDefinition,
) -> Option<WorkflowPublicationDeploymentBinding> {
    let binding = publication.deployment()?.get("binding")?;
    Some(WorkflowPublicationDeploymentBinding {
        setup_id: binding.get("setup_id")?.as_str()?.to_string(),
        operation_key: binding.get("operation_key")?.as_str()?.to_string(),
        deployment_id: binding.get("deployment_id")?.as_str()?.to_string(),
        environment_id: binding.get("environment_id")?.as_str()?.to_string(),
        release_id: binding.get("release_id")?.as_str()?.to_string(),
        package_digest: binding.get("package_digest")?.as_str()?.to_string(),
        desired_revision: binding.get("desired_revision")?.as_u64()?,
        caller_claims_public_key_pem: binding
            .get("caller_claims_public_key_pem")?
            .as_str()?
            .to_string(),
    })
}

pub fn publication_runtime_recovery_binding(
    publication: &WorkflowPublicationDefinition,
) -> Option<WorkflowPublicationDeploymentBinding> {
    if !publication.enabled() || stop_intended(publication) {
        return None;
    }
    publication_deployment_binding(publication)
}

pub fn publication_runtime_launch_context(
    publication: &WorkflowPublicationDefinition,
    mut launch_context: PublicationRuntimeLaunchContext,
) -> PublicationRuntimeLaunchContext {
    if launch_context.binding.is_some() {
        return launch_context;
    }
    let Some(binding) = publication_deployment_binding(publication) else {
        return launch_context;
    };
    if launch_context.cloud_deployment_id.is_none() {
        launch_context.cloud_deployment_id = Some(binding.deployment_id.clone());
    }
    if launch_context.expected_package_digest.is_none() {
        launch_context.expected_package_digest = Some(binding.package_digest.clone());
    }
    launch_context.binding = Some(binding);
    launch_context
}

#[allow(clippy::too_many_arguments)]
pub fn publication_runtime_deployment_metadata(
    status: &str,
    host: &str,
    port: u16,
    local_url: Option<&str>,
    kernel_url: &str,
    process_id: Option<u32>,
    process_identity: Option<&str>,
    binding: Option<&WorkflowPublicationDeploymentBinding>,
) -> serde_json::Value {
    let mut deployment = serde_json::json!({
        "kind": "local_runtime",
        "desired_state": "running",
        "status": status,
        "host": host,
        "port": port,
        "local_url": local_url,
        "kernel_url": kernel_url,
        "process_id": process_id,
        "process_identity": process_identity,
        "package_root": serde_json::Value::Null,
    });
    if let Some(binding) = binding {
        deployment["binding"] = serde_json::json!({
            "setup_id": binding.setup_id,
            "operation_key": binding.operation_key,
            "deployment_id": binding.deployment_id,
            "environment_id": binding.environment_id,
            "release_id": binding.release_id,
            "package_digest": binding.package_digest,
            "desired_revision": binding.desired_revision,
            "caller_claims_public_key_pem": binding.caller_claims_public_key_pem,
            "bound_at_ms": crate::session::unix_epoch_ms(),
        });
    }
    deployment
}

pub fn bound_publication_response(
    publication: WorkflowPublicationDefinition,
    binding: WorkflowPublicationDeploymentBinding,
    local_url: Option<String>,
    process_id: Option<u32>,
    replayed: bool,
) -> LocalDaemonResponse {
    let tunnel_url = publication
        .deployment()
        .filter(|deployment| {
            deployment.get("kind").and_then(serde_json::Value::as_str) == Some("tunnel")
        })
        .and_then(|_| publication.open_url())
        .map(str::to_string);
    let state = if local_url.is_none() || tunnel_url.is_some() {
        "running"
    } else {
        "waiting_for_relay"
    };
    LocalDaemonResponse::WorkflowPublicationDeploymentBound {
        runtime_session_id: Some(publication.session_id().to_string()),
        publication: Box::new(publication),
        operation_key: binding.operation_key,
        deployment_id: binding.deployment_id,
        release_id: binding.release_id,
        package_digest: binding.package_digest,
        desired_revision: binding.desired_revision,
        state: state.to_string(),
        local_url,
        tunnel_url,
        process_id,
        replayed,
    }
}

pub fn reserve_ephemeral_publication_runtime_port() -> Result<u16, DaemonError> {
    let listener = TcpListener::bind((DEFAULT_PUBLICATION_RUNTIME_HOST, 0)).map_err(|error| {
        publication_runtime_error(
            "bind workflow publication deployment",
            format!("failed to reserve an ephemeral publication runtime port: {error}"),
        )
    })?;
    listener
        .local_addr()
        .map(|address| address.port())
        .map_err(|error| {
            publication_runtime_error(
                "bind workflow publication deployment",
                format!("failed to inspect the reserved publication runtime port: {error}"),
            )
        })
}

/// The gateway's stdin is a pipe whose write end the kernel holds in the
/// gateway's `Child` (kept in the runtime store). When the kernel dies for any
/// reason, including SIGKILL, the OS closes it and the gateway exits, so no
/// gateway outlives its kernel. The env tells the gateway its stdin is this
/// pipe; a gateway run by hand keeps its terminal stdin semantics.
pub fn exit_gateway_with_kernel(command: &mut Command) {
    command
        .stdin(Stdio::piped())
        .env(PUBLICATION_GATEWAY_PARENT_PIPE_ENV, "1");
}

pub fn publication_runtime_error(
    operation: &'static str,
    message: impl Into<String>,
) -> DaemonError {
    DaemonError::LocalTransport {
        operation,
        message: message.into(),
    }
}

pub async fn wait_for_publication_runtime_start(
    child: &mut Child,
    host: &str,
    port: u16,
    no_ingress: bool,
    caller_claims_config: Option<&Path>,
    auth_token_file: Option<&Path>,
) -> Result<(), String> {
    let deadline = Instant::now() + PUBLICATION_RUNTIME_START_TIMEOUT;
    loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|error| format!("failed to inspect launched publication gateway: {error}"))?
        {
            let stderr = publication_runtime_stderr(child).await;
            return Err(format!(
                "publication gateway exited before becoming ready with status {status}{}",
                stderr_suffix(&stderr),
            ));
        }
        // The child consumes one-shot startup files (local kernel auth token and, for Cloud
        // deployments, caller-claims config) before becoming ready; the kernel must never delete
        // them before the child has read and unlinked them.
        let auth_consumed = auth_token_file.is_none_or(|path| !path.exists());
        let ready = if no_ingress {
            caller_claims_config.is_none_or(|path| !path.exists()) && auth_consumed
        } else {
            TcpStream::connect((host, port)).is_ok() && auth_consumed
        };
        if ready {
            return Ok(());
        }
        if Instant::now() >= deadline {
            let _ = child.kill().await;
            let stderr = publication_runtime_stderr(child).await;
            let waited_for = if no_ingress {
                "read its startup credentials and config".to_string()
            } else {
                format!("listen on {host}:{port}")
            };
            return Err(format!(
                "publication gateway did not {waited_for} within {}s{}",
                PUBLICATION_RUNTIME_START_TIMEOUT.as_secs(),
                stderr_suffix(&stderr),
            ));
        }
        sleep(PUBLICATION_RUNTIME_START_POLL).await;
    }
}

pub async fn publication_runtime_stderr(child: &mut Child) -> String {
    let Some(mut stderr) = child.stderr.take() else {
        return String::new();
    };
    let mut output = String::new();
    let _ = stderr.read_to_string(&mut output).await;
    output.trim().to_string()
}

pub fn stderr_suffix(stderr: &str) -> String {
    if stderr.is_empty() {
        String::new()
    } else {
        format!(": {stderr}")
    }
}

pub async fn stop_publication_runtime(
    runtime_state: &KernelRuntimeState,
    process_key: &str,
) -> Result<(), DaemonError> {
    let Some(process) = runtime_state
        .owned
        .workflow_publication_runtimes
        .remove(process_key)
        .await
    else {
        return Ok(());
    };
    if let Some(mut child) = process.child {
        if child
            .try_wait()
            .map_err(|error| {
                let message = format!("failed to inspect publication gateway: {error}");
                DaemonError::LocalTransport {
                    operation: "stop workflow publication runtime",
                    message,
                }
            })?
            .is_none()
        {
            child.kill().await.map_err(|error| {
                let message = format!("failed to stop publication gateway: {error}");
                DaemonError::LocalTransport {
                    operation: "stop workflow publication runtime",
                    message,
                }
            })?;
        }
    } else if let (Some(pid), Some(identity)) =
        (process.process_id, process.process_identity.as_deref())
    {
        stop_adopted_publication_pid(pid, identity).await;
    } else if let Some(pid) = process.process_id {
        tracing::warn!(
            pid,
            "refusing to stop adopted workflow publication gateway without verified kernel-persisted process identity"
        );
    }
    Ok(())
}

#[cfg(unix)]
pub async fn stop_adopted_publication_pid(pid: u32, expected_identity: &str) {
    let Some(verified) = verified_adopted_process(Some(pid), Some(expected_identity)) else {
        tracing::warn!(
            pid,
            "refusing to signal adopted workflow publication gateway whose process identity does not match"
        );
        return;
    };
    let Some(target) = crate::runtime::process_health::signal_pid(verified) else {
        tracing::warn!(
            pid = verified,
            "refusing to signal invalid adopted workflow publication gateway pid"
        );
        return;
    };
    // SAFETY: `target` is the exact verified PID of an adopted publication gateway (> 1)
    // whose process identity was just confirmed to match the kernel-persisted marker.
    let _ = unsafe { libc::kill(target, libc::SIGTERM) };
    let deadline = Instant::now() + Duration::from_secs(2);
    while verified_adopted_process(Some(verified), Some(expected_identity)).is_some()
        && Instant::now() < deadline
    {
        sleep(Duration::from_millis(25)).await;
    }
    if verified_adopted_process(Some(verified), Some(expected_identity)).is_some() {
        // SAFETY: exact adopted gateway PID still matches its persisted identity after SIGTERM grace.
        let _ = unsafe { libc::kill(target, libc::SIGKILL) };
    }
}

#[cfg(not(unix))]
pub async fn stop_adopted_publication_pid(_pid: u32, _expected_identity: &str) {}

/// A deployment's binding (or its removal) survives a kernel restart, so
/// recovery serves the deployment again.
/// An App-bound deployment's copy session carries the same binding and is
/// persisted with it.
pub fn persist_publication_deployment(
    runtime_state: &KernelRuntimeState,
    session_id: &str,
) -> Result<(), DaemonError> {
    let session = runtime_state
        .owned
        .persist_workflow_runtime_session(session_id, "workflow_publication_deployment")?;
    let copies = session
        .workflow_publications()
        .iter()
        .filter_map(|publication| {
            publication
                .deployment()?
                .get("app_copy_session_id")?
                .as_str()
                .map(str::to_owned)
        })
        .collect::<std::collections::BTreeSet<_>>();
    for copy in copies {
        if runtime_state
            .owned
            .session_store
            .read()
            .get_session(&copy)
            .is_ok()
        {
            runtime_state
                .owned
                .persist_workflow_runtime_session(&copy, "workflow_publication_deployment")?;
        }
    }
    Ok(())
}

pub fn mark_publication_runtime_status(
    runtime_state: &KernelRuntimeState,
    session_id: &str,
    publication_ref: &str,
    status: &str,
    open_url: Option<Option<String>>,
    deployment: Option<serde_json::Value>,
) -> Result<WorkflowPublicationDefinition, DaemonError> {
    let updated = runtime_state
        .owned
        .session_store
        .write()
        .mark_workflow_publication_runtime_status(
            session_id,
            publication_ref,
            status,
            open_url,
            deployment,
        )?;
    let _ = runtime_state.owned.session_snapshot(session_id);
    Ok(updated)
}

pub fn running_publication_runtime_metadata(
    publication: &WorkflowPublicationDefinition,
    process: &RunningPublicationRuntime,
    force_running_intent: bool,
) -> serde_json::Value {
    let desired_state = if force_running_intent || !stop_intended(publication) {
        "running"
    } else {
        "stopped"
    };
    let process_identity = process.process_identity.clone().or_else(|| {
        publication
            .deployment()
            .and_then(|deployment| deployment.get("process_identity"))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    });
    let mut metadata = publication_runtime_metadata_preserving_binding(
        publication,
        serde_json::json!({
            "kind": "local_runtime",
            "status": "running",
            "desired_state": desired_state,
            "host": process.host,
            "port": process.port,
            "local_url": process.local_url,
            "process_id": process.process_id,
            "package_root": serde_json::Value::Null,
        }),
    );
    if let Some(identity) = process_identity {
        metadata["process_identity"] = serde_json::json!(identity);
    }
    metadata
}

pub fn publication_runtime_metadata_preserving_binding(
    publication: &WorkflowPublicationDefinition,
    mut metadata: serde_json::Value,
) -> serde_json::Value {
    // Stop, inspect and start intent all replace the deployment object.
    // Preserve the address, but never carry a stopped process's identity.
    if publication_deployment_binding(publication).is_none() {
        if let Some(port) = saved_publication_port(publication) {
            metadata["port"] = serde_json::json!(port);
            preserve_port_claim(publication, &mut metadata);
            if metadata.get("host").is_none() {
                if let Some(host) = publication.deployment().and_then(|d| d.get("host")) {
                    metadata["host"] = host.clone();
                }
            }
        }
    }
    for key in ["binding", "app_copy_session_id"] {
        let Some(value) = publication
            .deployment()
            .and_then(|deployment| deployment.get(key))
            .cloned()
        else {
            continue;
        };
        if let Some(object) = metadata.as_object_mut() {
            object.insert(key.to_string(), value);
        }
    }
    metadata
}

/// The session a publication's runtime serves: its deployment's copy, if any.
pub fn publication_runtime_session_id(publication: &WorkflowPublicationDefinition) -> &str {
    publication
        .deployment()
        .and_then(|deployment| deployment.get("app_copy_session_id"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or(publication.session_id())
}

/// P1.20: the publication of an App-bound deployment's copy; its runtime is
/// served, bound and recovered through the source publication.
pub fn is_deployment_copy(publication: &WorkflowPublicationDefinition) -> bool {
    publication
        .runtime_materialization()
        .is_some_and(|materialization| materialization.key.starts_with(DEPLOYMENT_COPY_KEY_PREFIX))
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub async fn deployment_app_copy(
    runtime_state: &KernelRuntimeState,
    publication: &WorkflowPublicationDefinition,
    binding: &WorkflowPublicationDeploymentBinding,
) -> Result<Option<String>, DaemonError> {
    // `None`: the bound release uses no App, so it runs from the source.
    Ok(runtime_state
        .ensure_deployment_app_copy(
            publication,
            &binding.deployment_id,
            &binding.release_id,
            &binding.package_digest,
        )
        .await?
        .map(|copy| copy.session_id))
}

#[cfg(not(any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))))]
pub async fn deployment_app_copy(
    _runtime_state: &KernelRuntimeState,
    _publication: &WorkflowPublicationDefinition,
    _binding: &WorkflowPublicationDeploymentBinding,
) -> Result<Option<String>, DaemonError> {
    Err(publication_runtime_error(
        "start workflow publication runtime",
        "Apps are not supported on this platform",
    ))
}

/// Copies of App-bound deployments whose source is gone or no longer bound to
/// them are removed; not while an App-bound bind or recovery may be creating
/// one.
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub async fn remove_orphaned_deployment_copies(runtime_state: &KernelRuntimeState) {
    let sources = runtime_state
        .owned
        .session_store
        .read()
        .durable_session_refs()
        .flat_map(|session| session.workflow_publications())
        .filter(|publication| publication.apps().is_some() && !is_deployment_copy(publication))
        .cloned()
        .collect::<Vec<_>>();
    let mut live = std::collections::BTreeMap::new();
    let mut retired = Vec::new();
    for publication in sources {
        let process_key =
            publication_runtime_process_key(publication.session_id(), publication.id());
        if runtime_state
            .owned
            .workflow_publication_runtimes
            .launching(&process_key)
            .await
        {
            return;
        }
        let stopped = stop_intended(&publication);
        if publication.enabled() && !stopped {
            live.insert(
                (
                    publication.created_by_user_id().to_owned(),
                    publication.id().to_owned(),
                ),
                publication_deployment_binding(&publication).map(|binding| binding.deployment_id),
            );
        } else {
            retired.push((publication, process_key));
        }
    }
    // A retired source stops serving its copy before the copy goes.
    for (publication, process_key) in retired {
        if let Err(error) =
            stop_retired_publication_runtime(runtime_state, &publication, &process_key).await
        {
            crate::logging::warn_with_fields(
                "daemon.publication_runtime",
                "failed to stop a retired App-bound publication runtime",
                serde_json::json!({
                    "session_id": publication.session_id(),
                    "publication_id": publication.id(),
                    "error": error.to_string(),
                }),
            );
        }
    }
    // A runtime whose source session was deleted serves nothing.
    for process_key in runtime_state
        .owned
        .workflow_publication_runtimes
        .keys()
        .await
    {
        let Some((session_id, _)) = process_key.split_once(':') else {
            continue;
        };
        if runtime_state
            .owned
            .session_store
            .read()
            .get_session(session_id)
            .is_err()
        {
            if let Err(error) = stop_publication_runtime(runtime_state, &process_key).await {
                crate::logging::warn_with_fields(
                    "daemon.publication_runtime",
                    "failed to stop the runtime of a deleted session",
                    serde_json::json!({
                        "session_id": session_id,
                        "error": error.to_string(),
                    }),
                );
            }
        }
    }
    runtime_state.remove_orphaned_deployment_copies(&live).await;
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub async fn stop_retired_publication_runtime(
    runtime_state: &KernelRuntimeState,
    publication: &WorkflowPublicationDefinition,
    process_key: &str,
) -> Result<(), DaemonError> {
    if runtime_state
        .owned
        .workflow_publication_runtimes
        .running(process_key)
        .await?
        .is_some()
    {
        stop_publication_runtime(runtime_state, process_key).await?;
    } else if publication.deployment().is_none()
        || (publication.status() == Some("stopped")
            && publication
                .deployment()
                .and_then(|deployment| deployment.get("app_copy_session_id"))
                .is_none())
    {
        return Ok(());
    }
    mark_publication_runtime_status(
        runtime_state,
        publication.session_id(),
        publication.id(),
        "stopped",
        Some(None),
        Some(stopped_publication_runtime_metadata(publication, false)),
    )?;
    persist_publication_deployment(runtime_state, publication.session_id())
}

#[cfg(not(any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))))]
pub async fn remove_orphaned_deployment_copies(_runtime_state: &KernelRuntimeState) {}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub async fn remove_deployment_app_copy(
    runtime_state: &KernelRuntimeState,
    owner: &str,
    deployment_id: &str,
) -> Result<(), DaemonError> {
    runtime_state
        .remove_deployment_app_copy(owner, deployment_id)
        .await
}

#[cfg(not(any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))))]
pub async fn remove_deployment_app_copy(
    _runtime_state: &KernelRuntimeState,
    _owner: &str,
    _deployment_id: &str,
) -> Result<(), DaemonError> {
    Ok(())
}

/// A user start or a deploy makes its intent durable first, as a stop does:
/// a start that waits for App approvals must not leave the source looking
/// stopped (the reconcile would remove the copies it installed), and a stop
/// that lands after this still wins when the launch registers.
/// Registers a launched gateway, unless a stop landed while it was starting:
/// that stop wins. It could not reach an unregistered process, and writing
/// the running state now would drop the persisted stop (recovery would then
/// serve it again).
pub async fn register_launched_runtime(
    runtime_state: &KernelRuntimeState,
    session_id: &str,
    publication_id: &str,
    process_key: String,
    mut process: WorkflowPublicationRuntimeProcess,
) -> Result<(), DaemonError> {
    let stopped_meanwhile = runtime_state
        .owned
        .session_store
        .read()
        .resolve_workflow_publication_ref(session_id, publication_id)
        .map(|current| stop_intended(&current))
        .unwrap_or(false);
    if stopped_meanwhile {
        if let Some(mut child) = process.child.take() {
            let _ = child.kill().await;
        } else if let (Some(pid), Some(identity)) =
            (process.process_id, process.process_identity.as_deref())
        {
            stop_adopted_publication_pid(pid, identity).await;
        } else if let Some(pid) = process.process_id {
            tracing::warn!(
                pid,
                "refusing to stop adopted workflow publication gateway without verified kernel-persisted process identity"
            );
        }
        return Err(publication_runtime_error(
            "start workflow publication runtime",
            "the publication was stopped while its runtime was starting",
        ));
    }
    runtime_state
        .owned
        .workflow_publication_runtimes
        .insert(process_key, process)
        .await;
    Ok(())
}

pub fn persist_start_intent(
    runtime_state: &KernelRuntimeState,
    session_id: &str,
    publication: WorkflowPublicationDefinition,
) -> Result<WorkflowPublicationDefinition, DaemonError> {
    if !stop_intended(&publication) {
        return Ok(publication);
    }
    let publication = mark_publication_runtime_status(
        runtime_state,
        session_id,
        publication.id(),
        "stopped",
        None,
        Some(publication_runtime_metadata_preserving_binding(
            &publication,
            serde_json::json!({ "kind": "local_runtime", "status": "stopped" }),
        )),
    )?;
    persist_publication_deployment(runtime_state, session_id)?;
    Ok(publication)
}

/// Whether the owner stopped the publication's deployment and has not
/// started it again.
pub fn stop_intended(publication: &WorkflowPublicationDefinition) -> bool {
    publication
        .deployment()
        .and_then(|deployment| deployment.get("desired_state"))
        .and_then(serde_json::Value::as_str)
        == Some("stopped")
}

pub fn stopped_publication_runtime_metadata(
    publication: &WorkflowPublicationDefinition,
    explicitly_stopped: bool,
) -> serde_json::Value {
    let preserve_stopped_intent = explicitly_stopped || stop_intended(publication);
    let mut metadata = publication_runtime_metadata_preserving_binding(
        publication,
        serde_json::json!({
            "kind": "local_runtime",
            "status": "stopped",
        }),
    );
    if preserve_stopped_intent {
        metadata["desired_state"] = serde_json::json!("stopped");
    }
    if let Some(object) = metadata.as_object_mut() {
        object.remove("app_copy_session_id");
    }
    metadata
}

fn publication_runtime_error_message(error: &DaemonError) -> String {
    match error {
        DaemonError::LocalTransport { message, .. } => message.clone(),
        other => other.to_string(),
    }
}

pub fn mark_publication_runtime_error(
    runtime_state: &KernelRuntimeState,
    session_id: &str,
    publication_ref: &str,
    message: &str,
) -> Result<WorkflowPublicationDefinition, DaemonError> {
    let updated = runtime_state
        .owned
        .session_store
        .write()
        .mark_workflow_publication_runtime_error(session_id, publication_ref, message)?;
    let _ = runtime_state.owned.session_snapshot(session_id);
    Ok(updated)
}

pub fn publication_runtime_kernel_url(
    runtime_state: &KernelRuntimeState,
    requested_kernel_url: Option<&str>,
) -> String {
    requested_kernel_url
        .and_then(|value| {
            let trimmed = value.trim();
            (!trimmed.is_empty()).then_some(trimmed.to_string())
        })
        .unwrap_or_else(|| {
            // Local auth credentials bind to the canonical loopback origin without `/kernel`.
            runtime_state
                .owned
                .config_projection
                .snapshot()
                .agent_cli_endpoint()
        })
}

/// A bound release's re-exported package digest and inputs digest.
pub struct BoundReleaseDigests {
    pub package: String,
    pub inputs: String,
}

/// Protocol 377: a bound release's package, re-exported with that release's
/// own App plan and never the owner's current App set, for its digest check.
pub fn bound_release_package_digests(
    runtime_state: &KernelRuntimeState,
    session_id: &str,
    publication: &WorkflowPublicationDefinition,
    expected: &str,
    kernel_url: Option<String>,
) -> Result<BoundReleaseDigests, DaemonError> {
    let release_apps = publication.release_app_plan(expected).cloned();
    let without_apps = publication.release_without_apps(expected);
    if publication.apps().is_some() && release_apps.is_none() && !without_apps {
        return Err(publication_runtime_error(
            "start workflow publication runtime",
            format!(
                "release package {expected} has no App plan recorded on this kernel; export the release again"
            ),
        ));
    }
    match runtime_state.owned.workflow_export_publication_package(
        crate::local::ExportWorkflowPublicationPackageRequest {
            session_id: session_id.to_string(),
            publication_ref: publication.id().to_string(),
            kernel_url,
            agent_app: None,
            agent_app_assets_dir: None,
        },
        match (&release_apps, without_apps) {
            (_, true) => ExportAppPlan::NoApps,
            (Some(plan), false) => ExportAppPlan::Plan(plan),
            (None, false) => ExportAppPlan::Latest,
        },
    )? {
        LocalDaemonResponse::WorkflowPublicationPackageExported {
            package_digest,
            package_files,
            ..
        } => Ok(BoundReleaseDigests {
            package: package_digest,
            inputs:
                super::workflow_publication_owned_state::workflow_publication_release_inputs_digest(
                    &package_files,
                )?,
        }),
        _ => Err(DaemonError::LocalTransport {
            operation: "start workflow publication runtime",
            message: "publication package export returned an unexpected response".to_string(),
        }),
    }
}

#[cfg(any(test, feature = "test-support"))]
impl KernelRuntimeState {
    /// Whether a bind or recovery of `expected` verifies: the error is the
    /// mismatch it reports.
    pub fn fixture_verify_bound_release(
        &self,
        session_id: &str,
        publication_id: &str,
        expected: &str,
    ) -> Result<Result<(), String>, DaemonError> {
        let publication = self
            .owned
            .session_store
            .read()
            .resolve_workflow_publication_ref(session_id, publication_id)?;
        let digests =
            bound_release_package_digests(self, session_id, &publication, expected, None)?;
        Ok(validate_bound_release(&publication, expected, &digests))
    }

    /// A launched gateway for this publication: a long-running child.
    pub async fn fixture_run_publication_runtime(&self, session_id: &str, publication_id: &str) {
        let child = crate::process_spawn::async_command("sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .expect("runtime child");
        let process_id = child.id();
        self.owned
            .workflow_publication_runtimes
            .insert(
                publication_runtime_process_key(session_id, publication_id),
                WorkflowPublicationRuntimeProcess {
                    child: Some(child),
                    process_id,
                    process_identity: process_id.and_then(publication_process_identity),
                    host: DEFAULT_PUBLICATION_RUNTIME_HOST.to_string(),
                    port: 0,
                    local_url: None,
                },
            )
            .await;
    }

    pub async fn fixture_publication_runtime_running(
        &self,
        session_id: &str,
        publication_id: &str,
    ) -> bool {
        self.owned
            .workflow_publication_runtimes
            .running(&publication_runtime_process_key(session_id, publication_id))
            .await
            .ok()
            .flatten()
            .is_some()
    }
}

pub fn publication_runtime_package_kernel_url(
    kernel_url: &str,
    expected_package_digest: Option<&str>,
) -> Option<String> {
    expected_package_digest
        .is_none()
        .then(|| kernel_url.to_string())
}

/// Protocol 378: a release with a recorded inputs digest verifies by its
/// workflow-owned files, so a kernel upgrade that changes the package's
/// templates keeps it bound; an older release needs its whole package digest.
pub fn validate_bound_release(
    publication: &WorkflowPublicationDefinition,
    expected: &str,
    actual: &BoundReleaseDigests,
) -> Result<(), String> {
    match publication.release_inputs_digest(expected) {
        Some(recorded) if recorded == actual.inputs => Ok(()),
        Some(recorded) => Err(format!(
            "publication package digest no longer matches the bound deployment: release {expected}'s workflow inputs were {recorded}, now {}; rebind the deployment before restarting",
            actual.inputs
        )),
        None => validate_bound_publication_package_digest(expected, &actual.package),
    }
}

pub fn validate_bound_publication_package_digest(
    expected: &str,
    actual: &str,
) -> Result<(), String> {
    if actual == expected {
        return Ok(());
    }
    Err(format!(
        "{PACKAGE_DIGEST_MISMATCH}: expected {expected}, got {actual}; rebind the deployment before restarting"
    ))
}

pub fn is_package_digest_mismatch(error: &DaemonError) -> bool {
    matches!(
        error,
        DaemonError::LocalTransport { message, .. } if message.starts_with(PACKAGE_DIGEST_MISMATCH)
    )
}

const WORKFLOW_PUBLICATION_GATEWAY_ENTRY_ENV: &str = "CHARIOX_WORKFLOW_PUBLICATION_GATEWAY_ENTRY";
const WORKFLOW_PUBLICATION_GATEWAY_RELATIVE: &str =
    "share/chariox/agent-trigger-gateway/workflow-publication-main.mjs";
const SYSTEM_WORKFLOW_PUBLICATION_GATEWAY_ENTRY: &str =
    "/usr/local/share/chariox/agent-trigger-gateway/workflow-publication-main.mjs";

pub fn resolve_workflow_publication_gateway_entry_from(
    explicit: Option<PathBuf>,
    exe: Option<&Path>,
    is_test_harness: bool,
) -> Result<PathBuf, DaemonError> {
    let missing = || {
        publication_runtime_error(
            "start workflow publication runtime",
            "This machine's Chariox is incomplete. Update it.",
        )
    };
    if let Some(path) = explicit {
        if path.is_file() {
            return Ok(path.canonicalize().unwrap_or(path));
        }
        tracing::warn!(
            path = %path.display(),
            "explicit workflow publication gateway entry does not exist"
        );
        return Err(missing());
    }
    if let Some(dir) = exe.and_then(Path::parent) {
        for candidate in [
            dir.join("..").join(WORKFLOW_PUBLICATION_GATEWAY_RELATIVE),
            dir.join("agent-trigger-gateway/workflow-publication-main.mjs"),
        ] {
            if candidate.is_file() {
                return Ok(candidate.canonicalize().unwrap_or(candidate));
            }
        }
        if !is_test_harness {
            if matches!(
                dir.file_name().and_then(|name| name.to_str()),
                Some("debug" | "release")
            ) {
                if let Some(repo_root) = dir.parent().and_then(Path::parent) {
                    for candidate in [
                        repo_root.join(
                            "apps/server/dist/agent-trigger-gateway/workflow-publication-main.mjs",
                        ),
                        repo_root.join("apps/server/dist/index.js"),
                    ] {
                        if candidate.is_file() {
                            return Ok(candidate.canonicalize().unwrap_or(candidate));
                        }
                    }
                }
            }
            let system_entry = Path::new(SYSTEM_WORKFLOW_PUBLICATION_GATEWAY_ENTRY);
            if system_entry.is_file() {
                return Ok(system_entry.to_path_buf());
            }
        }
    }
    Err(missing())
}

pub fn resolve_workflow_publication_gateway_entry() -> Result<PathBuf, DaemonError> {
    let explicit = std::env::var_os(WORKFLOW_PUBLICATION_GATEWAY_ENTRY_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let exe = std::env::current_exe().ok();
    resolve_workflow_publication_gateway_entry_from(
        explicit,
        exe.as_deref(),
        chariox_kernel_base::is_test_harness(),
    )
}

pub fn plain_publication_start_failure(detail: &str, _port: u16) -> String {
    let lower = detail.to_ascii_lowercase();
    if lower.contains("eaddrinuse") || lower.contains("address already in use") {
        "That port is already in use on this machine.".to_string()
    } else if lower.contains("did not listen") || lower.contains("did not read") {
        "The trigger did not start in time.".to_string()
    } else {
        "The trigger could not start on this machine.".to_string()
    }
}

pub fn publication_runtime_process_key(session_id: &str, publication_id: &str) -> String {
    format!("{session_id}:{publication_id}")
}

pub fn publication_local_url(host: &str, port: u16) -> String {
    format!("http://{host}:{port}/")
}

/// Schedule-only and App-event triggers take no requests: their gateway gets
/// no port or local URL, and its runtime is running once launched.
pub fn publication_has_ingress(publication: &WorkflowPublicationDefinition) -> bool {
    !matches!(
        publication.kind(),
        crate::session::WORKFLOW_PUBLICATION_KIND_SCHEDULE_ONLY
            | crate::session::WORKFLOW_PUBLICATION_KIND_EVENT_BASED
    )
}

// A requested port is used as given (and refused when busy). Without one, each trigger takes the
// first free port from the default, so a second HTTP trigger never collides with the first.
pub fn publication_runtime_port(
    host: &str,
    requested_port: Option<u16>,
    no_ingress: bool,
) -> Result<u16, DaemonError> {
    if no_ingress {
        return Ok(0);
    }
    match requested_port {
        Some(port) => Ok(port),
        None => first_free_runtime_port(host, DEFAULT_PUBLICATION_RUNTIME_PORT),
    }
}

fn publication_runtime_port_with_preferred(
    host: &str,
    requested_port: Option<u16>,
    preferred_port: Option<u16>,
    no_ingress: bool,
    reserved: &BTreeSet<u16>,
) -> Result<u16, DaemonError> {
    if no_ingress {
        return Ok(0);
    }
    if let Some(port) = requested_port {
        check_requested_port(port, reserved)?;
        return Ok(port);
    }
    let available = |port| !reserved.contains(&port) && TcpListener::bind((host, port)).is_ok();
    if let Some(preferred) = preferred_port {
        if available(preferred) {
            return Ok(preferred);
        }
        if let Ok(port) = first_free_runtime_port_in(
            host,
            preferred.saturating_add(1),
            PUBLICATION_RUNTIME_PORT_SEARCH,
            &available,
        ) {
            return Ok(port);
        }
    }
    first_free_runtime_port_in(
        host,
        DEFAULT_PUBLICATION_RUNTIME_PORT,
        PUBLICATION_RUNTIME_PORT_SEARCH,
        &available,
    )
}

pub fn first_free_runtime_port(host: &str, first: u16) -> Result<u16, DaemonError> {
    first_free_runtime_port_in(host, first, PUBLICATION_RUNTIME_PORT_SEARCH, &|port| {
        TcpListener::bind((host, port)).is_ok()
    })
}

pub fn first_free_runtime_port_in(
    _host: &str,
    first: u16,
    span: u16,
    is_free: &dyn Fn(u16) -> bool,
) -> Result<u16, DaemonError> {
    (first..=first.saturating_add(span))
        .find(|port| *port != 0 && is_free(*port))
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "start workflow publication runtime",
            message: "No free port on this machine.".to_string(),
        })
}

pub fn validate_publication_runtime_bind_address(
    host: &str,
    port: u16,
    no_ingress: bool,
) -> Result<(), DaemonError> {
    if no_ingress {
        return Ok(());
    }
    if port == 0 {
        return Err(DaemonError::LocalTransport {
            operation: "start workflow publication runtime",
            message: "That port is not valid on this machine.".to_string(),
        });
    }
    TcpListener::bind((host, port))
        .map(drop)
        .map_err(|_| DaemonError::LocalTransport {
            operation: "start workflow publication runtime",
            message: "That port is already in use on this machine.".to_string(),
        })
}

pub fn launched_publication_runtime_status(no_ingress: bool, is_bound: bool) -> &'static str {
    if no_ingress || !is_bound {
        "running"
    } else {
        "starting"
    }
}

pub fn launched_publication_runtime_message(no_ingress: bool) -> &'static str {
    if no_ingress {
        "publication runtime running; its trigger takes no requests, so no ingress endpoint is exposed"
    } else {
        "publication runtime starting; endpoint registration will publish a relay display URL when available"
    }
}

#[derive(Clone)]
pub struct RunningPublicationRuntime {
    pub process_id: Option<u32>,
    pub process_identity: Option<String>,
    pub host: String,
    pub port: u16,
    pub local_url: Option<String>,
}

impl WorkflowPublicationRuntimeRecovery {
    pub fn back_off(&mut self, now_ms: u64) {
        self.failures = self.failures.saturating_add(1);
        let exponent = self.failures.saturating_sub(1).min(6);
        let delay = PUBLICATION_RUNTIME_RECOVERY_BASE_DELAY_MS
            .saturating_mul(1_u64 << exponent)
            .min(PUBLICATION_RUNTIME_RECOVERY_MAX_DELAY_MS);
        self.next_attempt_at_ms = now_ms.saturating_add(delay);
    }
}

impl WorkflowPublicationRuntimeProcessStore {
    pub async fn claim_launch(&self, key: &str) -> bool {
        self.launching.lock().await.insert(key.to_string())
    }

    pub async fn hold_port_search(&self) -> tokio::sync::OwnedMutexGuard<()> {
        Arc::clone(&self.port_search).lock_owned().await
    }

    pub async fn launching(&self, key: &str) -> bool {
        self.launching.lock().await.contains(key)
    }

    pub async fn release_launch(&self, key: &str) {
        self.launching.lock().await.remove(key);
    }

    pub async fn recovery_due(&self, key: &str, now_ms: u64, package_digest: &str) -> bool {
        self.recoveries
            .lock()
            .await
            .get(key)
            .is_none_or(|recovery| match &recovery.parked_for_digest {
                Some(parked) => parked != package_digest,
                None => recovery.next_attempt_at_ms <= now_ms,
            })
    }

    pub async fn park_recovery(&self, key: &str, package_digest: &str) {
        let mut guard = self.recoveries.lock().await;
        let recovery = guard.entry(key.to_string()).or_default();
        recovery.parked_for_digest = Some(package_digest.to_string());
    }

    /// A running runtime clears its backoff, unless recovery launched it
    /// less than `PUBLICATION_RUNTIME_RECOVERY_STABLE_MS` ago.
    pub async fn record_recovery_running(&self, key: &str, now_ms: u64) {
        let mut guard = self.recoveries.lock().await;
        let settling = guard
            .get(key)
            .and_then(|recovery| recovery.launched_at_ms)
            .is_some_and(|launched| {
                now_ms < launched.saturating_add(PUBLICATION_RUNTIME_RECOVERY_STABLE_MS)
            });
        if !settling {
            guard.remove(key);
        }
    }

    /// A recovery launch counts as an attempt: if the runtime exits soon
    /// after, the next launch waits out a growing delay.
    pub async fn record_recovery_launch(&self, key: &str, now_ms: u64) {
        let mut guard = self.recoveries.lock().await;
        let recovery = guard.entry(key.to_string()).or_default();
        recovery.back_off(now_ms);
        recovery.launched_at_ms = Some(now_ms);
    }

    pub async fn record_recovery_failure(&self, key: &str, now_ms: u64) {
        let mut guard = self.recoveries.lock().await;
        let recovery = guard.entry(key.to_string()).or_default();
        recovery.back_off(now_ms);
        recovery.parked_for_digest = None;
    }

    pub async fn running(
        &self,
        key: &str,
    ) -> Result<Option<RunningPublicationRuntime>, DaemonError> {
        let adopted_probe = {
            let mut guard = self.inner.lock().await;
            let Some(process) = guard.get_mut(key) else {
                return Ok(None);
            };
            if let Some(child) = process.child.as_mut() {
                let exited = child
                    .try_wait()
                    .map_err(|error| DaemonError::LocalTransport {
                        operation: "inspect workflow publication runtime",
                        message: format!("failed to inspect publication gateway: {error}"),
                    })?
                    .is_some();
                if exited {
                    guard.remove(key);
                    return Ok(None);
                }
                return Ok(Some(RunningPublicationRuntime {
                    process_id: process.process_id,
                    process_identity: process.process_identity.clone(),
                    host: process.host.clone(),
                    port: process.port,
                    local_url: process.local_url.clone(),
                }));
            }
            (
                process.process_id,
                process.process_identity.clone(),
                process.host.clone(),
                process.port,
                process.local_url.clone(),
            )
        };
        let (process_id, process_identity, host, port, local_url) = adopted_probe;
        let alive =
            adopted_runtime_alive(process_id, process_identity.as_deref(), &host, port).await;
        if !alive {
            let mut guard = self.inner.lock().await;
            let same_entry = guard.get(key).is_some_and(|entry| {
                entry.child.is_none()
                    && entry.process_id == process_id
                    && entry.process_identity == process_identity
                    && entry.port == port
            });
            if same_entry {
                guard.remove(key);
            }
            return Ok(None);
        }
        Ok(Some(RunningPublicationRuntime {
            process_id,
            process_identity,
            host,
            port,
            local_url,
        }))
    }

    pub async fn insert(&self, key: String, process: WorkflowPublicationRuntimeProcess) {
        self.inner.lock().await.insert(key, process);
    }

    pub async fn remove(&self, key: &str) -> Option<WorkflowPublicationRuntimeProcess> {
        self.inner.lock().await.remove(key)
    }

    pub async fn keys(&self) -> Vec<String> {
        self.inner.lock().await.keys().cloned().collect()
    }
}

#[cfg(any(test, feature = "test-support"))]
impl KernelRuntimeState {
    /// Registers a gateway that has just launched (a long-running child) as
    /// the publication's runtime; returns the outcome and the child's pid.
    pub async fn fixture_register_launched_runtime(
        &self,
        session_id: &str,
        publication_id: &str,
    ) -> (Result<(), DaemonError>, u32) {
        let child = crate::process_spawn::async_command("sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .expect("launched gateway");
        let process_id = child.id().expect("pid");
        let outcome = register_launched_runtime(
            self,
            session_id,
            publication_id,
            publication_runtime_process_key(session_id, publication_id),
            WorkflowPublicationRuntimeProcess {
                child: Some(child),
                process_id: Some(process_id),
                process_identity: publication_process_identity(process_id),
                host: DEFAULT_PUBLICATION_RUNTIME_HOST.to_string(),
                port: 0,
                local_url: None,
            },
        )
        .await;
        (outcome, process_id)
    }
}

async fn adopted_runtime_alive(
    process_id: Option<u32>,
    process_identity: Option<&str>,
    host: &str,
    port: u16,
) -> bool {
    if verified_adopted_process(process_id, process_identity).is_none() {
        return false;
    }
    if port == 0 {
        return true;
    }
    tokio::time::timeout(
        Duration::from_millis(500),
        tokio::net::TcpStream::connect((host, port)),
    )
    .await
    .is_ok_and(|result| result.is_ok())
}
