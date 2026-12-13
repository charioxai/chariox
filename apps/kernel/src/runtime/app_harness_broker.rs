//! Kernel broker for `capabilities.harnesses` (`harness.start_run`,
//! `harness.send_prompt`, `harness.poll_events`, `harness.cancel_run`).
//!
//! Enforces manifest-declared harness scope (`app_data` vs `approved_folders`),
//! provider allowlist, active installation/generation/signed-release checks,
//! official provider CLI resolution, OS containment through `HarnessSupervisor`,
//! and deterministic teardown on cancel, folder-grant revocation, worker drain,
//! generation swap, or uninstall. Never exposes raw host paths or credentials
//! to App workers.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use chariox_app_package::{
    ExternalFileAccess, HarnessAccess, HarnessScope as ManifestScope, VerifiedApp,
};
use chariox_app_runtime::{
    folder_grants::FolderAccessMode,
    harnesses::{HarnessError, HarnessRunOutput, HarnessRunRequest, HarnessScope as RuntimeScope},
    wire::RemoteError,
    worker_peer::BrokerRequest,
    worker_process::PrivateData,
};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::Semaphore;

use crate::durable_state::DurableKernelStateStore;

const MAX_ACTIVE_RUNS: usize = 4;
const MAX_RETAINED_RUNS: usize = 64;
const MAX_PROMPT_BYTES: usize = 256 * 1024;
const MAX_MODEL_BYTES: usize = 128;
const MAX_GRANT_ID_BYTES: usize = 128;
const MAX_CAPTURED_OUTPUT_BYTES: usize = 1024 * 1024;
const MAX_EVENT_CHUNK_BYTES: usize = 128 * 1024;
const MAX_EVENTS_PER_POLL: usize = 4;
/// Reserve headroom for the outer `broker.result` FD3 frame envelope
/// (request ID, JSON-RPC wrapper keys, and framing metadata).
const BROKER_FRAME_ENVELOPE_RESERVE_BYTES: usize = 64 * 1024;
const MAX_POLL_RESPONSE_BYTES: usize =
    chariox_app_runtime::wire::MAX_FRAME_BYTES - BROKER_FRAME_ENVELOPE_RESERVE_BYTES;
/// Bound any single serialized event well below `MAX_POLL_RESPONSE_BYTES` so
/// every page can always make forward progress even under worst-case 6x JSON
/// escaping (`\u0000`..`\u001f`).
const MAX_SINGLE_EVENT_JSON_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BrokerRunLifecycle {
    Ready,
    Launching,
    Running,
    Completed,
    Failed,
    Cancelled,
    Revoked,
}

impl BrokerRunLifecycle {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Launching => "launching",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Revoked => "revoked",
        }
    }

    fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::Revoked
        )
    }
}

struct BrokerRunInner {
    run_id: String,
    provider: String,
    scope: RuntimeScope,
    grant_id: Option<String>,
    requires_write: bool,
    model: Option<String>,
    state: BrokerRunLifecycle,
    cancel_requested: bool,
    supervisor_run_id: Option<String>,
    events: Vec<Value>,
    exit_code: Option<i32>,
    signal: Option<i32>,
    terminated_by_revocation: bool,
    workspace_synced: bool,
    created_seq: u64,
}

impl BrokerRunInner {
    fn push_event(&mut self, mut event: serde_json::Map<String, Value>) {
        let seq = self.events.len() as u64;
        event.insert("seq".into(), json!(seq));
        self.events.push(Value::Object(event));
    }

    fn build_output_event(seq: u64, stream: &str, text: &str) -> serde_json::Map<String, Value> {
        let mut ev = serde_json::Map::new();
        ev.insert("seq".into(), json!(seq));
        ev.insert("type".into(), json!("output"));
        ev.insert("stream".into(), json!(stream));
        ev.insert("text".into(), json!(text));
        ev
    }

    fn push_output_chunks(&mut self, stream: &str, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let capped = if bytes.len() > MAX_CAPTURED_OUTPUT_BYTES {
            &bytes[..MAX_CAPTURED_OUTPUT_BYTES]
        } else {
            bytes
        };
        let text = String::from_utf8_lossy(capped);
        let mut start = 0;
        while start < text.len() {
            let mut end = (start + MAX_EVENT_CHUNK_BYTES).min(text.len());
            while end > start && !text.is_char_boundary(end) {
                end -= 1;
            }
            if end == start {
                break;
            }
            let seq = self.events.len() as u64;
            let mut ev = Self::build_output_event(seq, stream, &text[start..end]);
            while serde_json::to_vec(&ev).map_or(usize::MAX, |v| v.len())
                > MAX_SINGLE_EVENT_JSON_BYTES
            {
                let next_len = (end - start) / 2;
                if next_len == 0 {
                    break;
                }
                let mut candidate = start + next_len;
                while candidate > start && !text.is_char_boundary(candidate) {
                    candidate -= 1;
                }
                if candidate == start {
                    candidate = start + text[start..].chars().next().map_or(0, char::len_utf8);
                    ev = Self::build_output_event(seq, stream, &text[start..candidate]);
                    end = candidate;
                    break;
                }
                end = candidate;
                ev = Self::build_output_event(seq, stream, &text[start..end]);
            }
            self.events.push(Value::Object(ev));
            start = end;
        }
    }

    fn record_output(&mut self, output: &HarnessRunOutput, cancelled: bool) {
        if self.state.is_terminal() {
            return;
        }
        self.push_output_chunks("stdout", &output.stdout);
        self.push_output_chunks("stderr", &output.stderr);
        self.exit_code = output.exit_code;
        self.signal = output.signal;
        self.terminated_by_revocation = output.terminated_by_revocation;
        self.workspace_synced = output.workspace_synced;
        self.state = if output.terminated_by_revocation {
            BrokerRunLifecycle::Revoked
        } else if output.workspace_synced && output.exit_code == Some(0) && output.signal.is_none()
        {
            BrokerRunLifecycle::Completed
        } else if cancelled || self.cancel_requested {
            BrokerRunLifecycle::Cancelled
        } else if output.exit_code == Some(0) && output.signal.is_none() {
            BrokerRunLifecycle::Completed
        } else {
            BrokerRunLifecycle::Failed
        };
        let mut ev = serde_json::Map::new();
        ev.insert("type".into(), json!(self.state.as_str()));
        ev.insert("exitCode".into(), json!(self.exit_code));
        ev.insert("signal".into(), json!(self.signal));
        ev.insert(
            "terminatedByRevocation".into(),
            json!(self.terminated_by_revocation),
        );
        ev.insert("workspaceSynced".into(), json!(self.workspace_synced));
        self.push_event(ev);
    }

    fn record_revoked(&mut self) {
        if self.state.is_terminal() {
            return;
        }
        self.state = BrokerRunLifecycle::Revoked;
        self.terminated_by_revocation = true;
        self.workspace_synced = false;
        let mut ev = serde_json::Map::new();
        ev.insert("type".into(), json!("revoked"));
        ev.insert("exitCode".into(), json!(self.exit_code));
        ev.insert("signal".into(), json!(self.signal));
        ev.insert("terminatedByRevocation".into(), json!(true));
        ev.insert("workspaceSynced".into(), json!(false));
        self.push_event(ev);
    }

    fn record_cancelled_before_launch(&mut self) {
        if self.state.is_terminal() {
            return;
        }
        self.state = BrokerRunLifecycle::Cancelled;
        self.terminated_by_revocation = false;
        self.workspace_synced = false;
        let mut ev = serde_json::Map::new();
        ev.insert("type".into(), json!("cancelled"));
        ev.insert("exitCode".into(), json!(null));
        ev.insert("signal".into(), json!(null));
        ev.insert("terminatedByRevocation".into(), json!(false));
        ev.insert("workspaceSynced".into(), json!(false));
        self.push_event(ev);
    }

    fn record_error(&mut self, err: &RemoteError) {
        if self.state.is_terminal() {
            return;
        }
        self.state = BrokerRunLifecycle::Failed;
        let mut ev = serde_json::Map::new();
        ev.insert("type".into(), json!("failed"));
        ev.insert("exitCode".into(), json!(self.exit_code));
        ev.insert("signal".into(), json!(self.signal));
        ev.insert(
            "terminatedByRevocation".into(),
            json!(self.terminated_by_revocation),
        );
        ev.insert("workspaceSynced".into(), json!(self.workspace_synced));
        ev.insert("errorCode".into(), json!(err.code));
        ev.insert("errorMessage".into(), json!(err.message));
        self.push_event(ev);
    }
}

struct RunsRegistry {
    seq: u64,
    by_id: HashMap<String, Arc<Mutex<BrokerRunInner>>>,
}

#[derive(Clone)]
pub(crate) struct AppHarnessBroker {
    store: DurableKernelStateStore,
    folder_grants: super::app_folder_grants::AppFolderGrantsControl,
    owner: String,
    installation_id: String,
    generation: u64,
    admission: Arc<Semaphore>,
    private_data: PrivateData,
    declared: Option<HarnessAccess>,
    runs: Arc<Mutex<RunsRegistry>>,
    draining: Arc<AtomicBool>,
}

impl AppHarnessBroker {
    #[allow(
        clippy::too_many_arguments,
        reason = "Matches sibling App broker constructors with explicit kernel context arguments"
    )]
    pub(crate) fn new(
        store: DurableKernelStateStore,
        folder_grants: super::app_folder_grants::AppFolderGrantsControl,
        owner: String,
        installation_id: String,
        generation: u64,
        admission: Arc<Semaphore>,
        private_data: PrivateData,
        package: &impl VerifiedApp,
    ) -> Self {
        Self {
            store,
            folder_grants,
            owner,
            installation_id,
            generation,
            admission,
            private_data,
            declared: package.manifest().capabilities.harnesses.clone(),
            runs: Arc::new(Mutex::new(RunsRegistry {
                seq: 0,
                by_id: HashMap::new(),
            })),
            draining: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(crate) fn begin_draining(&self) {
        self.draining.store(true, Ordering::SeqCst);
    }

    pub(crate) async fn drain(&self) {
        self.begin_draining();
        let active_handles: Vec<(Arc<Mutex<BrokerRunInner>>, Option<String>)> = {
            let Ok(registry) = self.runs.lock() else {
                return;
            };
            registry
                .by_id
                .values()
                .filter_map(|run| {
                    let mut inner = run.lock().ok()?;
                    if inner.state.is_terminal() {
                        return None;
                    }
                    if inner.supervisor_run_id.is_none() {
                        if inner.state == BrokerRunLifecycle::Ready {
                            inner.record_cancelled_before_launch();
                            return None;
                        }
                        inner.cancel_requested = true;
                        return None;
                    }
                    inner.cancel_requested = true;
                    Some((Arc::clone(run), inner.supervisor_run_id.clone()))
                })
                .collect()
        };
        if active_handles.is_empty() {
            return;
        }
        let Ok(supervisor) = self.folder_grants.harness_supervisor() else {
            return;
        };
        let _ = tokio::task::spawn_blocking(move || {
            for (run, supervisor_run_id) in active_handles {
                if let Some(sid) = supervisor_run_id {
                    match supervisor.cancel_run(&sid) {
                        Ok(out) => {
                            if let Ok(mut inner) = run.lock() {
                                inner.record_output(&out, true);
                            }
                        }
                        Err(HarnessError::GrantRevoked) => {
                            if let Ok(mut inner) = run.lock() {
                                inner.record_revoked();
                            }
                        }
                        Err(_) => {}
                    }
                }
            }
        })
        .await;
    }

    pub(crate) async fn dispatch(&self, request: BrokerRequest) -> Result<Value, RemoteError> {
        if self.declared.is_none() {
            return Err(RemoteError {
                code: "CAPABILITY_REQUIRED".into(),
                message: "The App does not declare capabilities.harnesses".into(),
                retryable: Some(false),
            });
        }
        let permit = self
            .admission
            .clone()
            .try_acquire_owned()
            .map_err(|_| RemoteError {
                code: "APP_BUSY".into(),
                message: "App operation limit reached".into(),
                retryable: Some(true),
            })?;
        let service = self.clone();
        let handle = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            match request.method.as_str() {
                "harness.start_run" => service.start_run(request.params, &handle),
                "harness.send_prompt" => service.send_prompt(request.params, &handle),
                "harness.poll_events" => service.poll_events(request.params),
                "harness.cancel_run" => service.cancel_run(request.params),
                _ => Err(RemoteError {
                    code: "METHOD_UNAVAILABLE".into(),
                    message: "Unknown harness broker method".into(),
                    retryable: Some(false),
                }),
            }
        })
        .await
        .map_err(|_| RemoteError {
            code: "STORAGE_UNAVAILABLE".into(),
            message: "Harness broker worker unavailable".into(),
            retryable: Some(true),
        })?
    }

    fn verify_active_harness_capability(
        &self,
        provider: &str,
    ) -> Result<RuntimeScope, RemoteError> {
        let Some(declared) = &self.declared else {
            return Err(RemoteError {
                code: "CAPABILITY_REQUIRED".into(),
                message: "The App does not declare capabilities.harnesses".into(),
                retryable: Some(false),
            });
        };
        if !declared.providers.iter().any(|p| p == provider) {
            return Err(RemoteError {
                code: "CAPABILITY_REQUIRED".into(),
                message: "Requested provider is not declared in capabilities.harnesses.providers"
                    .into(),
                retryable: Some(false),
            });
        }
        let installation = self
            .store
            .get_app_installation(&self.owner, &self.installation_id)
            .map_err(|err| match err {
                crate::durable_state::apps::AppRegistryError::Registry(
                    chariox_app_runtime::installation::InstallationError::NotFound,
                ) => RemoteError {
                    code: "NOT_FOUND".into(),
                    message: "App installation is no longer active".into(),
                    retryable: Some(false),
                },
                _ => RemoteError {
                    code: "STORAGE_UNAVAILABLE".into(),
                    message: "App installation storage unavailable".into(),
                    retryable: Some(true),
                },
            })?;
        if installation.active.is_none() || installation.generation != self.generation {
            return Err(RemoteError {
                code: "NOT_FOUND".into(),
                message: "App installation generation is no longer active".into(),
                retryable: Some(false),
            });
        }
        let caps = self
            .store
            .active_app_connection_capabilities(&self.owner, &self.installation_id)
            .map_err(|err| match err {
                crate::durable_state::app_active_release::ActiveReleaseError::NotActive => {
                    RemoteError {
                        code: "NOT_FOUND".into(),
                        message: "App release is no longer active".into(),
                        retryable: Some(false),
                    }
                }
                crate::durable_state::app_active_release::ActiveReleaseError::Untrusted
                | crate::durable_state::app_active_release::ActiveReleaseError::Invalid => {
                    RemoteError {
                        code: "CAPABILITY_REQUIRED".into(),
                        message: "App release capability verification failed".into(),
                        retryable: Some(false),
                    }
                }
                crate::durable_state::app_active_release::ActiveReleaseError::Unavailable
                | crate::durable_state::app_active_release::ActiveReleaseError::Storage => {
                    RemoteError {
                        code: "STORAGE_UNAVAILABLE".into(),
                        message: "App release store unavailable".into(),
                        retryable: Some(true),
                    }
                }
            })?;
        let Some(active_harness) = caps.harnesses else {
            return Err(RemoteError {
                code: "CAPABILITY_REQUIRED".into(),
                message: "Active App release does not declare capabilities.harnesses".into(),
                retryable: Some(false),
            });
        };
        if active_harness.scope != declared.scope
            || !active_harness.providers.iter().any(|p| p == provider)
        {
            return Err(RemoteError {
                code: "CAPABILITY_REQUIRED".into(),
                message: "Requested provider or scope is not authorized by active release".into(),
                retryable: Some(false),
            });
        }
        match active_harness.scope {
            ManifestScope::AppData => Ok(RuntimeScope::AppData),
            ManifestScope::ApprovedFolders => {
                if !caps
                    .external_files
                    .contains(&ExternalFileAccess::UserFolder)
                {
                    return Err(RemoteError {
                        code: "CAPABILITY_REQUIRED".into(),
                        message: "approved_folders harnesses require externalFiles user_folder"
                            .into(),
                        retryable: Some(false),
                    });
                }
                Ok(RuntimeScope::ApprovedFolders)
            }
        }
    }

    fn start_run(
        &self,
        params: Value,
        rt_handle: &tokio::runtime::Handle,
    ) -> Result<Value, RemoteError> {
        if self.draining.load(Ordering::SeqCst) {
            return Err(RemoteError {
                code: "APP_STOPPING".into(),
                message: "App worker is stopping; new harness runs cannot start".into(),
                retryable: Some(false),
            });
        }
        let req: StartRunParams = serde_json::from_value(params)
            .map_err(|_| invalid_arg("Invalid harness.start_run parameters"))?;
        validate_provider_name(&req.provider)?;
        if let Some(model) = req.model.as_deref() {
            validate_model_name(model)?;
        }
        if let Some(prompt) = req.prompt.as_deref() {
            validate_prompt(prompt)?;
        }
        let scope = self.verify_active_harness_capability(&req.provider)?;

        // Validate scope + grant rules before allocating any run slot.
        let grant_id = match scope {
            RuntimeScope::AppData => {
                if req.grant_id.is_some() {
                    return Err(RemoteError {
                        code: "FORBIDDEN_SCOPE".into(),
                        message: "app_data harness scope cannot accept a folder grantId".into(),
                        retryable: Some(false),
                    });
                }
                None
            }
            RuntimeScope::ApprovedFolders => {
                let gid = req.grant_id.ok_or_else(|| RemoteError {
                    code: "GRANT_NOT_FOUND".into(),
                    message: "approved_folders harness scope requires a folder grantId".into(),
                    retryable: Some(false),
                })?;
                validate_grant_id(&gid)?;
                let folder_store = self
                    .folder_grants
                    .folder_store()
                    .map_err(control_err_to_remote)?;
                let record = folder_store
                    .require_active(&self.owner, &self.installation_id, &gid)
                    .map_err(|e| harness_err_to_remote(HarnessError::FolderGrant(e)))?;
                if req.requires_write && record.access_mode != FolderAccessMode::ReadWrite {
                    return Err(RemoteError {
                        code: "READ_ONLY_GRANT".into(),
                        message: "Folder grant is read-only".into(),
                        retryable: Some(false),
                    });
                }
                Some(gid)
            }
        };

        // Ensure the official provider CLI is supported and resolvable before creating a run.
        let _ = resolve_provider_executable(&req.provider)?;

        // Enforce active-run concurrency cap and evict oldest terminal runs if needed.
        let run_id = generate_broker_run_id();
        let run_arc = {
            let mut registry = self.runs.lock().map_err(|_| storage_err())?;
            let active_count = registry
                .by_id
                .values()
                .filter(|r| r.lock().map(|g| !g.state.is_terminal()).unwrap_or(false))
                .count();
            if active_count >= MAX_ACTIVE_RUNS {
                return Err(RemoteError {
                    code: "LIMIT_EXCEEDED".into(),
                    message: format!("At most {MAX_ACTIVE_RUNS} active harness runs are allowed"),
                    retryable: Some(true),
                });
            }
            if registry.by_id.len() >= MAX_RETAINED_RUNS {
                let oldest_terminal = registry
                    .by_id
                    .iter()
                    .filter_map(|(id, r)| {
                        let g = r.lock().ok()?;
                        g.state.is_terminal().then_some((g.created_seq, id.clone()))
                    })
                    .min_by_key(|(seq, _)| *seq)
                    .map(|(_, id)| id);
                if let Some(evict_id) = oldest_terminal {
                    registry.by_id.remove(&evict_id);
                }
            }
            registry.seq = registry.seq.saturating_add(1);
            let created_seq = registry.seq;
            let initial_state = if req.prompt.is_some() {
                BrokerRunLifecycle::Launching
            } else {
                BrokerRunLifecycle::Ready
            };
            let run = Arc::new(Mutex::new(BrokerRunInner {
                run_id: run_id.clone(),
                provider: req.provider.clone(),
                scope,
                grant_id: grant_id.clone(),
                requires_write: req.requires_write,
                model: req.model.clone(),
                state: initial_state,
                cancel_requested: false,
                supervisor_run_id: None,
                events: Vec::new(),
                exit_code: None,
                signal: None,
                terminated_by_revocation: false,
                workspace_synced: false,
                created_seq,
            }));
            registry.by_id.insert(run_id.clone(), Arc::clone(&run));
            run
        };

        if let Some(prompt) = req.prompt {
            if let Err(err) = self.launch_run_process(&run_arc, &prompt, rt_handle) {
                if let Ok(mut registry) = self.runs.lock() {
                    registry.by_id.remove(&run_id);
                }
                return Err(err);
            }
            return Ok(json!({
                "runId": run_id,
                "provider": req.provider,
                "scope": scope_wire_str(scope),
                "grantId": grant_id,
                "state": "running",
            }));
        }

        Ok(json!({
            "runId": run_id,
            "provider": req.provider,
            "scope": scope_wire_str(scope),
            "grantId": grant_id,
            "state": "ready",
        }))
    }

    fn send_prompt(
        &self,
        params: Value,
        rt_handle: &tokio::runtime::Handle,
    ) -> Result<Value, RemoteError> {
        if self.draining.load(Ordering::SeqCst) {
            return Err(RemoteError {
                code: "APP_STOPPING".into(),
                message: "App worker is stopping; harness prompt cannot start".into(),
                retryable: Some(false),
            });
        }
        let req: SendPromptParams = serde_json::from_value(params)
            .map_err(|_| invalid_arg("Invalid harness.send_prompt parameters"))?;
        validate_prompt(&req.prompt)?;
        let run_arc = {
            let registry = self.runs.lock().map_err(|_| storage_err())?;
            registry
                .by_id
                .get(&req.run_id)
                .cloned()
                .ok_or_else(|| RemoteError {
                    code: "RUN_NOT_FOUND".into(),
                    message: "Harness run does not exist".into(),
                    retryable: Some(false),
                })?
        };
        let (provider, scope, grant_id) = {
            let mut inner = run_arc.lock().map_err(|_| storage_err())?;
            if inner.state != BrokerRunLifecycle::Ready {
                return Err(RemoteError {
                    code: "CONFLICT".into(),
                    message: "Harness run has already been started or ended".into(),
                    retryable: Some(false),
                });
            }
            inner.state = BrokerRunLifecycle::Launching;
            (inner.provider.clone(), inner.scope, inner.grant_id.clone())
        };

        if let Err(err) = self.verify_active_harness_capability(&provider) {
            if let Ok(mut inner) = run_arc.lock() {
                if inner.state == BrokerRunLifecycle::Launching {
                    inner.state = BrokerRunLifecycle::Ready;
                }
            }
            return Err(err);
        }

        if let Err(err) = self.launch_run_process(&run_arc, &req.prompt, rt_handle) {
            if let Ok(mut inner) = run_arc.lock() {
                if !inner.state.is_terminal() {
                    if err.code == "GRANT_REVOKED" {
                        inner.record_revoked();
                    } else if err.code == "CANCELLED" {
                        inner.record_cancelled_before_launch();
                    } else {
                        inner.record_error(&err);
                    }
                }
            }
            return Err(err);
        }

        Ok(json!({
            "runId": req.run_id,
            "provider": provider,
            "scope": scope_wire_str(scope),
            "grantId": grant_id,
            "state": "running",
        }))
    }

    fn launch_run_process(
        &self,
        run_arc: &Arc<Mutex<BrokerRunInner>>,
        prompt: &str,
        rt_handle: &tokio::runtime::Handle,
    ) -> Result<(), RemoteError> {
        let (run_id, provider, scope, grant_id, requires_write, model) = {
            let inner = run_arc.lock().map_err(|_| storage_err())?;
            (
                inner.run_id.clone(),
                inner.provider.clone(),
                inner.scope,
                inner.grant_id.clone(),
                inner.requires_write,
                inner.model.clone(),
            )
        };
        let (program, args) =
            build_provider_invocation(&provider, prompt, requires_write, model.as_deref())?;
        let app_data_dir = match scope {
            RuntimeScope::AppData => Some(
                self.private_data
                    .harness_data_dir()
                    .map_err(|_| storage_err())?,
            ),
            RuntimeScope::ApprovedFolders => None,
        };
        let supervisor = self
            .folder_grants
            .harness_supervisor()
            .map_err(control_err_to_remote)?;
        let handle = supervisor
            .launch(HarnessRunRequest {
                owner_id: self.owner.clone(),
                installation_id: self.installation_id.clone(),
                scope,
                grant_id: grant_id.clone(),
                requires_write,
                app_data_dir,
                program,
                args,
                env: vec![
                    (
                        "PATH".into(),
                        "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin".into(),
                    ),
                    ("NO_COLOR".into(), "1".into()),
                    ("CI".into(), "1".into()),
                ],
            })
            .map_err(harness_err_to_remote)?;

        let supervisor_run_id = handle.run_id.clone();
        let cancelled_during_launch = {
            let mut inner = run_arc.lock().map_err(|_| storage_err())?;
            if self.draining.load(Ordering::SeqCst) || inner.cancel_requested {
                true
            } else {
                inner.supervisor_run_id = Some(supervisor_run_id.clone());
                inner.state = BrokerRunLifecycle::Running;
                let mut started_ev = serde_json::Map::new();
                started_ev.insert("type".into(), json!("started"));
                started_ev.insert("runId".into(), json!(run_id));
                started_ev.insert("provider".into(), json!(provider));
                started_ev.insert("scope".into(), json!(scope_wire_str(scope)));
                started_ev.insert("grantId".into(), json!(grant_id));
                inner.push_event(started_ev);
                false
            }
        };
        if cancelled_during_launch || self.draining.load(Ordering::SeqCst) {
            match supervisor.cancel_run(&supervisor_run_id) {
                Ok(out) => {
                    if let Ok(mut inner) = run_arc.lock() {
                        inner.record_output(&out, true);
                    }
                }
                Err(HarnessError::GrantRevoked) => {
                    if let Ok(mut inner) = run_arc.lock() {
                        inner.record_revoked();
                    }
                }
                Err(_) => {
                    if let Ok(mut inner) = run_arc.lock() {
                        inner.record_cancelled_before_launch();
                    }
                }
            }
            if self.draining.load(Ordering::SeqCst) {
                return Err(RemoteError {
                    code: "APP_STOPPING".into(),
                    message: "App worker is stopping; harness run was cancelled".into(),
                    retryable: Some(false),
                });
            }
            return Err(RemoteError {
                code: "CANCELLED".into(),
                message: "Harness run was cancelled during launch".into(),
                retryable: Some(false),
            });
        }

        let waiter_run = Arc::clone(run_arc);
        let waiter_owner = self.owner.clone();
        let waiter_inst = self.installation_id.clone();
        let waiter_grant = grant_id;
        rt_handle.spawn_blocking(move || {
            match supervisor.wait_run(&supervisor_run_id) {
                Ok(output) => {
                    if let Ok(mut inner) = waiter_run.lock() {
                        inner.record_output(&output, false);
                    }
                }
                Err(HarnessError::GrantRevoked) => {
                    if let Ok(mut inner) = waiter_run.lock() {
                        inner.record_revoked();
                    }
                }
                Err(HarnessError::RunNotFound) => {
                    // May have been reaped by concurrent cancel_run or revoke_grant.
                    if let Ok(mut inner) = waiter_run.lock() {
                        if !inner.state.is_terminal() {
                            let revoked = waiter_grant.as_deref().is_some_and(|gid| {
                                matches!(
                                    supervisor.grants().require_active(
                                        &waiter_owner,
                                        &waiter_inst,
                                        gid
                                    ),
                                    Err(chariox_app_runtime::folder_grants::FolderGrantError::GrantRevoked)
                                )
                            });
                            if revoked {
                                inner.record_revoked();
                            } else {
                                let err = harness_err_to_remote(HarnessError::RunNotFound);
                                inner.record_error(&err);
                            }
                        }
                    }
                }
                Err(err) => {
                    let remote = harness_err_to_remote(err);
                    if let Ok(mut inner) = waiter_run.lock() {
                        inner.record_error(&remote);
                    }
                }
            }
        });
        Ok(())
    }

    fn poll_events(&self, params: Value) -> Result<Value, RemoteError> {
        let req: PollEventsParams = serde_json::from_value(params)
            .map_err(|_| invalid_arg("Invalid harness.poll_events parameters"))?;
        let run_arc = {
            let registry = self.runs.lock().map_err(|_| storage_err())?;
            registry
                .by_id
                .get(&req.run_id)
                .cloned()
                .ok_or_else(|| RemoteError {
                    code: "RUN_NOT_FOUND".into(),
                    message: "Harness run does not exist".into(),
                    retryable: Some(false),
                })?
        };
        let inner = run_arc.lock().map_err(|_| storage_err())?;
        let total = inner.events.len();
        let start = (req.cursor as usize).min(total);
        let build_response = |page_events: &[Value], next_cursor: usize| {
            let done = inner.state.is_terminal() && next_cursor == total;
            json!({
                "runId": inner.run_id,
                "state": inner.state.as_str(),
                "events": page_events,
                "nextCursor": next_cursor as u64,
                "done": done,
            })
        };
        let mut running_bytes = serde_json::to_vec(&build_response(&[], total))
            .map_or(usize::MAX, |v| v.len())
            .saturating_add(16);
        let mut events: Vec<Value> = Vec::new();
        let mut end = start;
        for ev in &inner.events[start..] {
            if events.len() >= MAX_EVENTS_PER_POLL {
                break;
            }
            let ev_bytes = serde_json::to_vec(ev).map_or(usize::MAX, |v| v.len());
            let next_bytes = running_bytes.saturating_add(ev_bytes).saturating_add(1);
            if next_bytes > MAX_POLL_RESPONSE_BYTES {
                if events.is_empty() {
                    return Err(RemoteError {
                        code: "QUOTA_EXCEEDED".into(),
                        message: "Harness event exceeds broker frame size limit".into(),
                        retryable: Some(false),
                    });
                }
                break;
            }
            events.push(ev.clone());
            running_bytes = next_bytes;
            end += 1;
        }
        let mut response = build_response(&events, end);
        while serde_json::to_vec(&response).map_or(usize::MAX, |v| v.len())
            > MAX_POLL_RESPONSE_BYTES
        {
            if events.len() <= 1 {
                return Err(RemoteError {
                    code: "QUOTA_EXCEEDED".into(),
                    message: "Harness poll response exceeds broker frame size limit".into(),
                    retryable: Some(false),
                });
            }
            events.pop();
            end -= 1;
            response = build_response(&events, end);
        }
        Ok(response)
    }

    fn cancel_run(&self, params: Value) -> Result<Value, RemoteError> {
        let req: CancelRunParams = serde_json::from_value(params)
            .map_err(|_| invalid_arg("Invalid harness.cancel_run parameters"))?;
        let run_arc = {
            let registry = self.runs.lock().map_err(|_| storage_err())?;
            registry
                .by_id
                .get(&req.run_id)
                .cloned()
                .ok_or_else(|| RemoteError {
                    code: "RUN_NOT_FOUND".into(),
                    message: "Harness run does not exist".into(),
                    retryable: Some(false),
                })?
        };

        let supervisor_run_id = {
            let mut inner = run_arc.lock().map_err(|_| storage_err())?;
            if inner.state == BrokerRunLifecycle::Ready {
                inner.record_cancelled_before_launch();
                return Ok(json!({
                    "runId": inner.run_id,
                    "state": inner.state.as_str(),
                    "exitCode": inner.exit_code,
                    "signal": inner.signal,
                    "terminatedByRevocation": false,
                    "workspaceSynced": false,
                }));
            }
            if inner.state.is_terminal() {
                return Ok(json!({
                    "runId": inner.run_id,
                    "state": inner.state.as_str(),
                    "exitCode": inner.exit_code,
                    "signal": inner.signal,
                    "terminatedByRevocation": inner.terminated_by_revocation,
                    "workspaceSynced": inner.workspace_synced,
                }));
            }
            if inner.state == BrokerRunLifecycle::Launching && inner.supervisor_run_id.is_none() {
                inner.cancel_requested = true;
                return Ok(json!({
                    "runId": inner.run_id,
                    "state": "cancelling",
                    "exitCode": inner.exit_code,
                    "signal": inner.signal,
                    "terminatedByRevocation": false,
                    "workspaceSynced": false,
                }));
            }
            inner.cancel_requested = true;
            inner.supervisor_run_id.clone()
        };

        if let Some(sid) = supervisor_run_id {
            let supervisor = self
                .folder_grants
                .harness_supervisor()
                .map_err(control_err_to_remote)?;
            match supervisor.cancel_run(&sid) {
                Ok(out) => {
                    let mut inner = run_arc.lock().map_err(|_| storage_err())?;
                    inner.record_output(&out, true);
                }
                Err(HarnessError::GrantRevoked) => {
                    let mut inner = run_arc.lock().map_err(|_| storage_err())?;
                    inner.record_revoked();
                }
                Err(HarnessError::RunNotFound) => {
                    // Already reaped by waiter or revocation; return terminal state below.
                }
                Err(err) => return Err(harness_err_to_remote(err)),
            }
        }

        let inner = run_arc.lock().map_err(|_| storage_err())?;
        Ok(json!({
            "runId": inner.run_id,
            "state": inner.state.as_str(),
            "exitCode": inner.exit_code,
            "signal": inner.signal,
            "terminatedByRevocation": inner.terminated_by_revocation,
            "workspaceSynced": inner.workspace_synced,
        }))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct StartRunParams {
    provider: String,
    #[serde(default)]
    grant_id: Option<String>,
    #[serde(default)]
    requires_write: bool,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    prompt: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SendPromptParams {
    run_id: String,
    prompt: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PollEventsParams {
    run_id: String,
    #[serde(default)]
    cursor: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CancelRunParams {
    run_id: String,
}

fn scope_wire_str(scope: RuntimeScope) -> &'static str {
    match scope {
        RuntimeScope::AppData => "app_data",
        RuntimeScope::ApprovedFolders => "approved_folders",
    }
}

fn resolve_provider_executable(provider: &str) -> Result<PathBuf, RemoteError> {
    let adapter = crate::provider::ProviderRegistry::new()
        .resolve(provider)
        .ok_or_else(|| RemoteError {
            code: "PROVIDER_UNAVAILABLE".into(),
            message: "Requested provider does not support brokered App harnesses".into(),
            retryable: Some(false),
        })?;
    let path = adapter
        .resolve_app_harness_executable()
        .map_err(|_| RemoteError {
            code: "PROVIDER_UNAVAILABLE".into(),
            message: format!(
                "Official provider CLI for '{provider}' is not installed on this kernel"
            ),
            retryable: Some(false),
        })?
        .ok_or_else(|| RemoteError {
            code: "PROVIDER_UNAVAILABLE".into(),
            message: "Requested provider does not support brokered App harnesses".into(),
            retryable: Some(false),
        })?;
    if !path.is_absolute() {
        return Err(RemoteError {
            code: "PROVIDER_UNAVAILABLE".into(),
            message: format!("Official provider CLI for '{provider}' could not be resolved"),
            retryable: Some(false),
        });
    }
    Ok(path)
}

fn build_provider_invocation(
    provider: &str,
    prompt: &str,
    requires_write: bool,
    model: Option<&str>,
) -> Result<(PathBuf, Vec<String>), RemoteError> {
    let adapter = crate::provider::ProviderRegistry::new()
        .resolve(provider)
        .ok_or_else(|| RemoteError {
            code: "PROVIDER_UNAVAILABLE".into(),
            message: "Requested provider does not support brokered App harnesses".into(),
            retryable: Some(false),
        })?;
    let program = resolve_provider_executable(provider)?;
    let args = adapter
        .app_harness_invocation_args(prompt, requires_write, model)
        .ok_or_else(|| RemoteError {
            code: "PROVIDER_UNAVAILABLE".into(),
            message: "Requested provider does not support brokered App harnesses".into(),
            retryable: Some(false),
        })?;
    Ok((program, args))
}

fn validate_provider_name(provider: &str) -> Result<(), RemoteError> {
    if provider.is_empty()
        || provider.len() > 64
        || !provider.as_bytes()[0].is_ascii_lowercase()
        || !provider
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(invalid_arg("Invalid provider name"));
    }
    Ok(())
}

fn validate_model_name(model: &str) -> Result<(), RemoteError> {
    if model.is_empty()
        || model.len() > MAX_MODEL_BYTES
        || model.starts_with('-')
        || !model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'/' | b'-'))
    {
        return Err(invalid_arg("Invalid model name"));
    }
    Ok(())
}

fn validate_grant_id(grant_id: &str) -> Result<(), RemoteError> {
    if grant_id.is_empty()
        || grant_id.len() > MAX_GRANT_ID_BYTES
        || grant_id.chars().any(char::is_control)
        || grant_id.contains(['/', '\\'])
    {
        return Err(invalid_arg("Invalid folder grantId"));
    }
    Ok(())
}

fn validate_prompt(prompt: &str) -> Result<(), RemoteError> {
    if prompt.is_empty() || prompt.len() > MAX_PROMPT_BYTES || prompt.contains('\0') {
        return Err(invalid_arg(
            "Prompt must be non-empty, contain no NUL bytes, and fit within 256 KiB",
        ));
    }
    Ok(())
}

fn generate_broker_run_id() -> String {
    format!("hrn_{:024x}", rand::random::<u128>() & ((1u128 << 96) - 1))
}

fn invalid_arg(message: &str) -> RemoteError {
    RemoteError {
        code: "INVALID_ARGUMENT".into(),
        message: message.into(),
        retryable: Some(false),
    }
}

fn storage_err() -> RemoteError {
    RemoteError {
        code: "STORAGE_UNAVAILABLE".into(),
        message: "Harness broker storage unavailable".into(),
        retryable: Some(true),
    }
}

fn control_err_to_remote(code: crate::local::AppRequestErrorCode) -> RemoteError {
    match code {
        crate::local::AppRequestErrorCode::InvalidRequest => invalid_arg("Invalid harness request"),
        crate::local::AppRequestErrorCode::LimitExceeded => RemoteError {
            code: "LIMIT_EXCEEDED".into(),
            message: "Harness limit reached".into(),
            retryable: Some(true),
        },
        crate::local::AppRequestErrorCode::NotFound => RemoteError {
            code: "NOT_FOUND".into(),
            message: "Harness resource not found".into(),
            retryable: Some(false),
        },
        crate::local::AppRequestErrorCode::Conflict => RemoteError {
            code: "CONFLICT".into(),
            message: "Harness state conflict".into(),
            retryable: Some(false),
        },
        crate::local::AppRequestErrorCode::Busy => RemoteError {
            code: "APP_BUSY".into(),
            message: "App operation limit reached".into(),
            retryable: Some(true),
        },
        _ => storage_err(),
    }
}

/// Maps `HarnessError` to a path-safe `RemoteError` without ever exposing raw host paths.
fn harness_err_to_remote(err: HarnessError) -> RemoteError {
    let code = err.code().to_string();
    let (message, retryable) = match err {
        HarnessError::ForbiddenScope(_) => (
            "app_data harness scope cannot accept a folder grantId".to_string(),
            false,
        ),
        HarnessError::GrantNotFound => ("Folder grant does not exist".to_string(), false),
        HarnessError::GrantRevoked => ("Folder grant has been revoked".to_string(), false),
        HarnessError::GrantIdentityMismatch => (
            "Granted folder moved, disappeared, or was replaced; request folder access again"
                .to_string(),
            false,
        ),
        HarnessError::ReadOnlyGrant => (
            "Folder grant is read-only; request read-write access for write runs".to_string(),
            false,
        ),
        HarnessError::SyncBackConflict {
            conflicted_paths, ..
        } => (
            format!(
                "Concurrent host edits detected on {} path(s); changes were preserved for recovery",
                conflicted_paths.len()
            ),
            false,
        ),
        HarnessError::SyncBackPartialFailure { .. } => (
            "Partial workspace sync failure after earlier changes published".to_string(),
            false,
        ),
        HarnessError::MacosContainmentUnavailable(_) => (
            "OS harness containment (Seatbelt) is unavailable on this kernel".to_string(),
            false,
        ),
        HarnessError::LinuxContainmentUnavailable(_) => (
            "OS harness containment (Landlock) is unavailable on this kernel".to_string(),
            false,
        ),
        HarnessError::RunNotFound => ("Harness run does not exist".to_string(), false),
        HarnessError::InvalidRequest(_) => ("Invalid harness run request".to_string(), false),
        HarnessError::FolderGrant(folder_err) => {
            let msg = match folder_err {
                chariox_app_runtime::folder_grants::FolderGrantError::GrantNotFound => {
                    "Folder grant does not exist"
                }
                chariox_app_runtime::folder_grants::FolderGrantError::GrantRevoked => {
                    "Folder grant has been revoked"
                }
                chariox_app_runtime::folder_grants::FolderGrantError::GrantIdentityMismatch => {
                    "Granted folder moved, disappeared, or was replaced"
                }
                chariox_app_runtime::folder_grants::FolderGrantError::ReadOnlyGrant => {
                    "Folder grant is read-only"
                }
                chariox_app_runtime::folder_grants::FolderGrantError::QuotaExceeded(_) => {
                    "Folder grant quota exceeded"
                }
                _ => "Folder grant operation failed",
            };
            (msg.to_string(), false)
        }
        HarnessError::Io(_) => ("Harness process I/O failure".to_string(), false),
    };
    RemoteError {
        code,
        message,
        retryable: Some(retryable),
    }
}
