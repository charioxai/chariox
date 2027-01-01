// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

#[cfg(any(test, feature = "test-support"))]
use super::browser_controller_action::BrowserDialogAction;
use super::browser_controller_action::{
    validate_browser_action_timeout, BrowserControllerActionResult, BrowserControllerDialogResult,
    BrowserLocatorAction,
};
use super::browser_controller_compatibility::{
    normalize_browser_navigation_url, BrowserCompatibilityWait,
    BrowserControllerCompatibilityWaitResult, BrowserControllerNavigationResult,
};
use super::browser_controller_event::{BrowserControllerEventBatch, MAX_BROWSER_EVENT_POLL_LIMIT};
use super::browser_controller_file_transfer::{
    BrowserControllerDownloadCancellationResult, BrowserControllerDownloadsResult,
    BrowserControllerUploadResult, BrowserDownloadCancellation, BrowserUploadFiles,
};
use super::browser_controller_history::BrowserControllerHistoryResult;
use super::browser_controller_permission::{
    BrowserControllerPermissionResult, BrowserPermissionName, BrowserPermissionSetting,
};
use super::browser_controller_snapshot::BrowserControllerStructuredSnapshot;
use super::browser_controller_tab::BrowserControllerTabResult;
use crate::session::CanonicalViewport;

pub mod cancellation;
pub mod retire_lane;
pub use retire_lane::RetireLane;
pub mod room_computer;
pub use cancellation::CancellationSignal as BrowserCancellation;
pub mod configuration_cancellation;
pub mod controller_log;
pub mod display_frames;
pub mod display_packets;
pub use chariox_kernel_display::RASTER_SLOT_NAMES;
pub use display_frames::{DirectFrames, Next as DirectFrame};
/// MD-2: the environment a browser host and its workers get from the kernel: OS display settings, never provider or
/// control secrets (and no library path).
const BROWSER_HOST_ENVIRONMENT: [&str; 28] = [
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "LANG",
    "LC_ALL",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "XDG_RUNTIME_DIR",
    "PULSE_SERVER",
    "DBUS_SESSION_BUS_ADDRESS",
    "TMPDIR",
    "CHARIOX_KERNEL_BROWSER_EXECUTABLE",
    "CHARIOX_KERNEL_BROWSER_HEADLESS",
    "CHARIOX_KERNEL_BROWSER_HOME_URL",
    "CHARIOX_BROWSER_DISPLAY_PYTHON",
    "CHARIOX_BROWSER_DISPLAY_TIMING",
    "CHARIOX_BROWSER_DISPLAY_GEOMETRY",
    "CHARIOX_BROWSER_DISPLAY_SOFTWARE",
    "LIBVA_DRIVER_NAME",
    "LIBVA_DRIVERS_PATH",
    "CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER",
    "CHARIOX_BROWSER_DISPLAY_OPENH264_ADAPTER",
    "CHARIOX_BROWSER_DISPLAY_OPENH264",
    "CHARIOX_BROWSER_DISPLAY_CODEC_DIR",
    "CHARIOX_BROWSER_DISPLAY_LIBYUV",
    "CHARIOX_BROWSER_DISPLAY_STRIPE_WORKERS",
];
pub mod lifecycle_cancellation;
pub mod native_codec;
pub mod owned_process_group;
pub mod pending_action;
pub mod pending_mutation;
pub mod pending_responses;
pub mod reconciliation;
pub mod request_wire;
pub mod unlocked_request;
use self::pending_mutation::BrowserTabMutationLanes;
pub use configuration_cancellation::BrowserConfiguration;
#[cfg(test)]
mod action_concurrency_tests;
#[cfg(test)]
mod host_cancellation_tests;
#[cfg(test)]
mod import_cancellation_tests;
#[cfg(test)]
mod tab_mutation_concurrency_tests;
#[cfg(test)]
mod upload_cancellation_tests;

const DEFAULT_CONTROLLER_COMMAND_TIMEOUT_MS: u64 = 10_000;
/// Row 1392: bounded graceful stop budget for a browser controller child during shutdown or restart.
pub const BROWSER_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);
const CONTROLLER_SCRIPT_ENV: &str = "CHARIOX_BROWSER_CONTROLLER_SCRIPT";
const CONTROLLER_NODE_ENV: &str = "CHARIOX_BROWSER_CONTROLLER_NODE";
const CONTROLLER_COMMAND_TIMEOUT_ENV: &str = "CHARIOX_BROWSER_CONTROLLER_COMMAND_TIMEOUT_MS";
pub const CONTROLLER_RESTARTED_BEFORE_OPERATION: &str =
    "browser controller restarted before the operation; reconcile and retry with fresh references";

pub use chariox_kernel_base::runtime::browser_controller_wire::{
    BrowserControllerBrowserSnapshot, BrowserControllerProcessSnapshot,
    BrowserControllerProcessState, BrowserControllerReconciliation,
    BrowserControllerResourceInventory, BrowserControllerTabSnapshot, BrowserControllerViewport,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserControllerProcessHealth {
    pub state: BrowserControllerProcessState,
    pub process_id: Option<u32>,
    pub diagnostic_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserCookieImportOutcome {
    Applied(Vec<crate::transport::room_browser_controller::BrowserImportDomainResult>),
    RolledBack,
}

pub trait BrowserControllerProcessBackend {
    fn health(&mut self) -> Result<BrowserControllerProcessHealth, String>;
    fn start(&mut self) -> Result<BrowserControllerProcessHealth, String>;
    fn stop(&mut self) -> Result<(), String>;
    fn stop_within(&mut self, _budget: Duration) -> Result<(), String> {
        self.stop()
    }
    fn reconcile_browser(
        &mut self,
        _viewport: &CanonicalViewport,
        _browser_bar_visible: bool,
    ) -> Result<BrowserControllerBrowserSnapshot, String> {
        Err("browser controller backend does not support browser reconciliation".to_string())
    }

    #[cfg(any(test, feature = "test-support"))]
    fn perform_browser_action(
        &mut self,
        _target_id: &str,
        _document_id: &str,
        _node_ref: &str,
        _action: &BrowserLocatorAction,
        _timeout_ms: u64,
    ) -> Result<BrowserControllerActionResult, String> {
        Err("browser controller backend does not support locator actions".to_string())
    }

    #[cfg(any(test, feature = "test-support"))]
    fn handle_browser_dialog(
        &mut self,
        _target_id: &str,
        _document_id: &str,
        _action: &BrowserDialogAction,
    ) -> Result<BrowserControllerDialogResult, String> {
        Err("browser controller backend does not support dialogs".to_string())
    }
    fn configure_browser_downloads(
        &mut self,
        _target_id: &str,
        _document_id: &str,
    ) -> Result<BrowserControllerDownloadsResult, String> {
        Err("browser controller backend does not support downloads".to_string())
    }
    fn cancel_browser_download(
        &mut self,
        _cancellation: &BrowserDownloadCancellation,
    ) -> Result<BrowserControllerDownloadCancellationResult, String> {
        Err("browser controller backend does not support download cancellation".to_string())
    }
    fn set_browser_permission(
        &mut self,
        _target_id: &str,
        _document_id: &str,
        _permission: BrowserPermissionName,
        _setting: BrowserPermissionSetting,
    ) -> Result<BrowserControllerPermissionResult, String> {
        Err("browser controller backend does not support permissions".to_string())
    }
    fn browser_artifact(
        &mut self,
        _request: &super::browser_artifact::BrowserArtifactRequest,
    ) -> Result<super::browser_artifact::BrowserArtifactCapture, String> {
        Err("browser controller backend does not support Browser artifacts".into())
    }
    fn poll_browser_events(
        &mut self,
        _browser_generation: u64,
        _cursor: u64,
        _limit: u16,
    ) -> Result<BrowserControllerEventBatch, String> {
        Err("browser controller backend does not support event polling".to_string())
    }
    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing import_browser_cookies operation signature and explicit context arguments"
    )]
    fn import_browser_cookies(
        &mut self,
        _binding: &crate::transport::room_browser_controller::RoomBrowserImportBinding,
        _browser_generation: u64,
        _target_id: &str,
        _document_id: &str,
        _source_store_id: &str,
        _domains: &[String],
        _partition_sites: &[String],
        _overwrite: bool,
        _payload: &crate::runtime::browser_import_payload::BrowserImportPayload,
    ) -> Result<BrowserCookieImportOutcome, String> {
        Err("browser controller backend does not support cookie import".to_string())
    }
    fn recover_browser_cookie_import(
        &mut self,
        _binding: &crate::transport::room_browser_controller::RoomBrowserImportBinding,
        _target_id: &str,
    ) -> Result<(), String> {
        Err("browser controller backend does not support cookie recovery".to_string())
    }
}

fn map_browser_controller_node_resolution(
    result: Result<
        chariox_app_runtime::worker_process::node::SupportedNodeResolution,
        chariox_app_runtime::release_store::aot_cache::AotError,
    >,
    has_node_bin: bool,
) -> Result<PathBuf, String> {
    use chariox_app_runtime::release_store::aot_cache::AotError;
    use chariox_app_runtime::worker_process::node::SupportedNodeResolution;

    match result {
        Ok(SupportedNodeResolution::Verified(path)) => Ok(path),
        Ok(SupportedNodeResolution::UnverifiedTransient { path, error }) => {
            tracing::warn!(
                candidate = %path.display(),
                error = ?error,
                "Node.js version probe did not finish in time; starting browser controller with trusted candidate and re-checking on next start"
            );
            Ok(path)
        }
        Err(AotError::Incompatible) if has_node_bin => Err(
            "MD-2: configured CHARIOX_NODE_BIN must be Node.js 22 or newer for the browser controller; update CHARIOX_NODE_BIN and retry".into(),
        ),
        Err(AotError::Incompatible | AotError::Runtime) if has_node_bin => Err(
            "MD-2: configured CHARIOX_NODE_BIN is missing, untrusted, or not a native executable for the browser controller; verify CHARIOX_NODE_BIN and retry".into(),
        ),
        Err(AotError::Incompatible | AotError::Runtime) => Err(
            "MD-2: could not locate a trusted Node.js executable (22 or newer) for the browser controller; install Node.js 22 or newer or set CHARIOX_NODE_BIN".into(),
        ),
        Err(error) => Err(format!(
            "MD-2: could not check Node.js for the browser controller ({error}); retry starting the browser"
        )),
    }
}

pub fn resolve_browser_controller_node() -> Result<PathBuf, String> {
    if let Some(explicit) = std::env::var_os(CONTROLLER_NODE_ENV).filter(|value| !value.is_empty())
    {
        return Ok(PathBuf::from(explicit));
    }
    let has_node_bin = std::env::var_os("CHARIOX_NODE_BIN")
        .as_deref()
        .is_some_and(|value| !value.is_empty());
    map_browser_controller_node_resolution(
        chariox_app_runtime::worker_process::node::NodeRuntime::resolve_supported_node_for_kernel_with_transient(),
        has_node_bin,
    )
}

struct LiveProcessKill {
    child: Arc<Mutex<Child>>,
    owned_group: owned_process_group::OwnedProcessGroup,
    pending_responses: pending_responses::PendingResponses<BrowserControllerRpcResponse>,
}

/// Out-of-band kill handle for a live browser controller process so kernel shutdown can
/// terminate a wedged or lock-bound controller without deadlocking on its operation or stdin lock.
#[derive(Clone, Default)]
pub struct ShutdownHandle(Arc<Mutex<Option<LiveProcessKill>>>);

impl ShutdownHandle {
    fn attach(
        &self,
        child: &Arc<Mutex<Child>>,
        owned_group: owned_process_group::OwnedProcessGroup,
        pending_responses: &pending_responses::PendingResponses<BrowserControllerRpcResponse>,
    ) {
        *self.0.lock().unwrap_or_else(|error| error.into_inner()) = Some(LiveProcessKill {
            child: Arc::clone(child),
            owned_group,
            pending_responses: pending_responses.clone(),
        });
    }

    fn clear(&self) {
        *self.0.lock().unwrap_or_else(|error| error.into_inner()) = None;
    }

    pub fn force_kill(&self) -> bool {
        let live = self
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        let Some(mut live) = live else {
            return false;
        };
        live.pending_responses
            .fail_all("browser controller killed during shutdown");
        // Signal the verified owned process group BEFORE locking `live.child`: if
        // `terminate_child` holds `child.lock()` while it waits, SIGKILL wakes it
        // immediately instead of letting `force_kill()` block until that wait expires.
        live.owned_group.signal();
        let mut child = live.child.lock().unwrap_or_else(|error| error.into_inner());
        let _ = child.kill();
        let _ = live.owned_group.reap(&mut child);
        true
    }
}

pub struct BrowserControllerProcessStdioBackend {
    command: PathBuf,
    command_error: Option<String>,
    resolve_node_on_spawn: bool,
    args: Vec<String>,
    timeout: Duration,
    process: Option<BrowserControllerChild>,
    next_request_id: u64,
    host: bool,
    /// Whether browser video may use H.264: read at each controller start.
    h264: Arc<AtomicBool>,
    action_cancellation: Option<Arc<cancellation::CancellationSignal>>,
    retire_lane: RetireLane,
    shutdown_handle: ShutdownHandle,
    protected_values: BTreeMap<String, Vec<zeroize::Zeroizing<String>>>,
    /// Row 61: a controller whose profile was purged never starts again; the host admits a new one.
    retired: bool,
}

impl BrowserControllerProcessStdioBackend {
    pub fn new(command: impl Into<PathBuf>, args: Vec<String>, timeout: Duration) -> Self {
        Self {
            command: command.into(),
            command_error: None,
            resolve_node_on_spawn: false,
            args,
            timeout,
            process: None,
            next_request_id: 1,
            host: false,
            h264: Arc::new(AtomicBool::new(true)),
            action_cancellation: None,
            retire_lane: RetireLane::default(),
            shutdown_handle: ShutdownHandle::default(),
            protected_values: BTreeMap::new(),
            retired: false,
        }
    }

    /// Row 61: stop the controller for good. An operation that took this controller before its
    /// profile was purged cannot bring it back on that profile.
    pub fn retire(&mut self) -> Result<(), String> {
        self.retired = true;
        BrowserControllerProcessBackend::stop(self)
    }

    pub fn retire_lane(&self) -> RetireLane {
        self.retire_lane.clone()
    }

    pub fn shutdown_handle(&self) -> ShutdownHandle {
        self.shutdown_handle.clone()
    }

    pub fn for_host(mut self) -> Self {
        self.host = true;
        self
    }

    pub fn with_h264(mut self, h264: Arc<AtomicBool>) -> Self {
        self.h264 = h264;
        self
    }

    fn from_script(script_path: impl Into<PathBuf>, timeout: Duration) -> Self {
        let args = vec![
            script_path.into().display().to_string(),
            "stdio".to_string(),
        ];
        let mut backend = match resolve_browser_controller_node() {
            Ok(command) => Self::new(command, args, timeout),
            Err(error) => {
                let mut backend = Self::new(PathBuf::from("node"), args, timeout);
                backend.command_error = Some(error);
                backend
            }
        };
        backend.resolve_node_on_spawn = true;
        backend
    }

    fn spawn(&mut self) -> Result<(), String> {
        if self.resolve_node_on_spawn {
            match resolve_browser_controller_node() {
                Ok(command) => {
                    self.command = command;
                    self.command_error = None;
                }
                Err(error) => {
                    self.command_error = Some(error.clone());
                    return Err(error);
                }
            }
        } else if let Some(error) = &self.command_error {
            return Err(error.clone());
        }
        let mut command = crate::process_spawn::command(&self.command);
        command
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if self.host {
            // Row 2071: Chrome's helpers leave their parents at once; the session proves them ours all the same.
            owned_process_group::lead_session(&mut command);
        } else {
            #[cfg(unix)]
            std::os::unix::process::CommandExt::process_group(&mut command, 0);
        }
        if self.host {
            // MD-2: browser descendants receive OS display settings, never provider/control secrets.
            command.env_clear();
            for key in BROWSER_HOST_ENVIRONMENT {
                if let Some(value) = std::env::var_os(key) {
                    command.env(key, value);
                }
            }
            command.envs(super::kernel_browser_features::host_environment());
            let h264 = self.h264.load(Ordering::SeqCst);
            command.env("CHARIOX_BROWSER_H264", if h264 { "1" } else { "0" });
        }
        #[cfg(all(feature = "native-display", target_os = "linux"))]
        {
            // Production uses this exact kernel ELF. Test harnesses provide the
            // separately built production ELF because libtest owns their entry.
            let executable = if chariox_kernel_base::is_test_harness() {
                std::env::var_os("CHARIOX_BROWSER_DISPLAY_NATIVE_WORKER").map(PathBuf::from)
            } else {
                std::env::current_exe().ok()
            };
            if let Some(executable) = executable {
                command.env("CHARIOX_BROWSER_DISPLAY_NATIVE_WORKER", executable);
            }
        }
        // MP-08/MP-10/MP-11: a kernel-created descriptor root, never an ambient path.
        let display_packets = if cfg!(unix) {
            Some(Arc::new(display_packets::DisplayPackets::create()?))
        } else {
            None
        };
        if let Some(packets) = &display_packets {
            command.env("CHARIOX_BROWSER_DISPLAY_PACKET_ROOT", packets.root());
        }
        command.env(
            "CHARIOX_BROWSER_DISPLAY_CODEC_ROOT",
            crate::config::default_state_dir().join("browser/display-codecs"),
        );
        // L3: native workers this controller spawns hand whole frames straight to the pump.
        let (direct_frames, frame_channel_unavailable) = open_frame_channel(
            display_packets.as_ref(),
            display_frames::DirectFrames::listen,
        );
        if let Some(frames) = &direct_frames {
            command.env("CHARIOX_BROWSER_DISPLAY_FRAMES", frames.path());
        }
        let mut child = command.spawn().map_err(|error| {
            format!(
                "failed to spawn browser controller `{}`: {error}",
                self.command.display()
            )
        })?;
        if let Some(frames) = &direct_frames {
            frames.bind_controller(child.id());
        }
        let mut owned_group = if self.host {
            owned_process_group::OwnedProcessGroup::of_session(child.id())
        } else {
            owned_process_group::OwnedProcessGroup::new(child.id())
        };
        let stdin = child.stdin.take().ok_or_else(|| {
            kill_owned_child(&mut child, &mut owned_group);
            "browser controller did not expose stdin".to_string()
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            kill_owned_child(&mut child, &mut owned_group);
            "browser controller did not expose stdout".to_string()
        })?;
        let stderr = child.stderr.take().ok_or_else(|| {
            kill_owned_child(&mut child, &mut owned_group);
            "browser controller did not expose stderr".to_string()
        })?;
        let (responses_tx, responses) = mpsc::channel();
        let pending_responses = pending_responses::PendingResponses::default();
        let reader_pending_responses = pending_responses.clone();
        let reader_ownership = self.host.then(|| owned_group.witness());
        if let Err(error) = std::thread::Builder::new()
            .name("chariox-browser-controller-reader".to_string())
            .spawn(move || {
                read_controller_responses(
                    stdout,
                    responses_tx,
                    reader_pending_responses,
                    reader_ownership,
                    display_packets,
                )
            })
        {
            kill_owned_child(&mut child, &mut owned_group);
            return Err(format!(
                "failed to start browser controller response reader: {error}"
            ));
        }
        let _ = std::thread::Builder::new()
            .name("chariox-browser-controller-stderr".to_string())
            .spawn(move || controller_log::forward(stderr));
        let child = Arc::new(Mutex::new(child));
        self.shutdown_handle
            .attach(&child, owned_group.witness(), &pending_responses);
        let stdin = Arc::new(Mutex::new(stdin));
        self.retire_lane.attach(&stdin);
        self.process = Some(BrowserControllerChild {
            owned_group,
            child,
            stdin,
            responses,
            pending_responses,
            host_policy: None,
            direct_frames,
            frame_channel_unavailable,
        });
        Ok(())
    }

    fn request(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<BrowserControllerRpcResponse, String> {
        // Locator actions have their own bounded actionability deadline inside
        // the controller. The stdio deadline starts outside that operation, so
        // add the declared action budget instead of timing the transport out
        // while the controller is still performing or cleaning up the action.
        let timeout = if method == "browser.action" {
            self.timeout.saturating_add(Duration::from_millis(
                params
                    .get("timeout_ms")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0),
            ))
        } else if method == "browser.reconcile" {
            // Physical display verification includes bounded streamer readback
            // and rollback. Do not kill its controller during that cleanup.
            self.timeout.max(Duration::from_secs(45))
        } else {
            self.timeout
        };
        self.request_serializable(method, &params, timeout)
    }

    // MD-2: bounded host adapter RPC; public callers never choose the method.
    pub fn host_request(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let lifecycle = self.host
            && method == "host.browser"
            && matches!(
                params.get("op").and_then(serde_json::Value::as_str),
                Some("start" | "open" | "state" | "display_subscribe")
            );
        let result = self.request(method, params)?.into_result(method);
        if lifecycle {
            if let Some(process) = self.process.as_mut() {
                process.owned_group.refresh();
            }
        }
        result
    }

    pub fn host_request_classified(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, crate::error::HostFailure> {
        let response = self
            .request(method, params)
            .map_err(crate::error::HostFailure::Other)?;
        if self.host && !response.ok {
            if let Some(reason) = response
                .error
                .as_ref()
                .and_then(|error| crate::error::UserDomainRefusalReason::from_code(&error.code))
            {
                return Err(crate::error::HostFailure::Refused(reason));
            }
        }
        response
            .into_result(method)
            .map_err(crate::error::HostFailure::Other)
    }

    // MP-08/MP-10/MP-11: per-credit liveness never joins the controller's
    // barrier lane. Startup still validates health; requests validate replies.
    /// L3: the running controller's direct frame channel (native display leases).
    pub fn direct_frames(&self) -> Option<Arc<DirectFrames>> {
        self.process.as_ref()?.direct_frames.clone()
    }

    pub fn host_is_live(&mut self) -> Result<bool, String> {
        self.take_exited_process()?;
        Ok(self.process.is_some())
    }

    // Cache only successfully applied policy on this exact supervised child.
    // A changed policy remains an RPC barrier; respawn cannot inherit the cache.
    pub fn protect_host(
        &mut self,
        policy: serde_json::Value,
    ) -> Result<(), crate::error::HostFailure> {
        self.take_exited_process()
            .map_err(crate::error::HostFailure::Other)?;
        if self
            .process
            .as_ref()
            .is_some_and(|p| p.host_policy.as_ref() == Some(&policy))
        {
            return Ok(());
        }
        self.host_request_classified("host.protect", policy.clone())?;
        if let Some(process) = self.process.as_mut() {
            process.host_policy = Some(policy);
        }
        Ok(())
    }

    // MD-DISPLAY-04: host RPCs validate their own outcome. The host health RPC
    // reports only this same supervisor PID, so don't repeat it per frame.
    // Keep exact owned-child exit detection and cold/recovery health admission.
    #[cfg(any(test, feature = "test-support"))]
    pub fn ensure_host_started(&mut self) -> Result<bool, String> {
        if !self.host {
            return Err("host controller required".into());
        }
        self.take_exited_process()?;
        if self.process.is_none() {
            self.start()?;
            return Ok(true);
        }
        Ok(false)
    }
    pub fn host_request_cancellable(
        &mut self,
        method: &str,
        params: serde_json::Value,
        signal: Option<Arc<BrowserCancellation>>,
    ) -> Result<serde_json::Value, crate::error::HostFailure> {
        let previous = std::mem::replace(&mut self.action_cancellation, signal);
        let result = self.host_request_classified(method, params);
        self.action_cancellation = previous;
        result
    }

    /// Row 1392: bounded controller stop. Attempts a graceful `"shutdown"` RPC within a slice of
    /// `budget`, then force-kills the controller and its verified owned process group on timeout,
    /// rejection (`ok: false`), or stdin contention.
    pub fn stop_within(&mut self, budget: Duration) -> Result<(), String> {
        if self.process.is_none() {
            self.shutdown_handle.clear();
            return Ok(());
        }
        let deadline = Instant::now() + budget;
        let stdin_free = self
            .process
            .as_ref()
            .is_some_and(|process| process.stdin.try_lock().is_ok());
        let rpc_budget = if budget.is_zero() || !stdin_free {
            Duration::ZERO
        } else {
            (budget / 2).max(Duration::from_millis(50)).min(budget)
        };
        let shutdown_requested = if !rpc_budget.is_zero() {
            matches!(
                self.request_serializable("shutdown", &serde_json::json!({}), rpc_budget),
                Ok(response) if response.ok
            )
        } else {
            false
        };
        if let Some(mut process) = self.process.take() {
            process.pending_responses.fail_all_on_exit();
            let wait_left = deadline.saturating_duration_since(Instant::now());
            if shutdown_requested && !wait_left.is_zero() {
                terminate_child(
                    &mut process
                        .child
                        .lock()
                        .unwrap_or_else(|error| error.into_inner()),
                    &mut process.owned_group,
                    wait_left,
                );
            } else {
                if !shutdown_requested {
                    crate::logging::warn_with_fields(
                        "browser_controller.shutdown",
                        "browser controller graceful shutdown did not complete in time; force-killing process group",
                        serde_json::json!({
                            "budget_ms": budget.as_millis() as u64,
                            "stdin_contended": !stdin_free,
                        }),
                    );
                }
                kill_owned_child(
                    &mut process
                        .child
                        .lock()
                        .unwrap_or_else(|error| error.into_inner()),
                    &mut process.owned_group,
                );
            }
        }
        self.shutdown_handle.clear();
        Ok(())
    }

    fn request_serializable<P: Serialize>(
        &mut self,
        method: &str,
        params: &P,
        timeout: Duration,
    ) -> Result<BrowserControllerRpcResponse, String> {
        let cancellation = matches!(
            method,
            "host.computer"
                | "host.computer.reset"
                | "host.browser"
                | "host.secret"
                | "browser.action"
                | "browser.upload"
                | "browser.downloads.configure"
                | "browser.permission"
                | "browser.tab"
                | "browser.navigate"
                | "browser.history"
                | "browser.dialog"
                | "browser.cookies.import"
        )
        .then(|| self.action_cancellation.clone())
        .flatten();
        if cancellation
            .as_ref()
            .is_some_and(|signal| signal.requested())
        {
            cancellation.as_ref().unwrap().confirm_stop();
            return Err("browser action cancelled before dispatch".into());
        }
        let request_id = self.next_request_id;
        self.next_request_id = self.next_request_id.saturating_add(1);
        let process = self
            .process
            .as_mut()
            .ok_or_else(|| "browser controller is not running".to_string())?;
        let ownership_at = Instant::now();
        if !self.host {
            process.owned_group.refresh();
        }
        crate::transport::kernel_browser_display::timing("process_identity_refresh", ownership_at);
        let mut stdin = process
            .stdin
            .lock()
            .map_err(|_| "controller stdin lock poisoned")?;
        request_wire::write_line(
            &mut *stdin,
            &BrowserControllerRpcRequest {
                id: request_id,
                method,
                params,
                protected_values: self
                    .protected_values
                    .values()
                    .flatten()
                    .map(|value| value.as_str())
                    .collect(),
            },
        )
        .map_err(|error| format!("failed to encode browser controller request: {error}"))?;
        drop(stdin);
        let started = Instant::now();
        let mut cancellation_sent = false;
        let mut cancellation_request_id = None;
        let mut cancellation_acknowledged = false;
        let mut terminal_response = None;
        loop {
            if !cancellation_sent
                && cancellation
                    .as_ref()
                    .is_some_and(|signal| signal.requested())
            {
                let cancel_id = self.next_request_id;
                self.next_request_id = self.next_request_id.saturating_add(1);
                let mut stdin = process
                    .stdin
                    .lock()
                    .map_err(|_| "controller stdin lock poisoned")?;
                request_wire::write_line(
                    &mut *stdin,
                    &serde_json::json!({
                        "id":cancel_id,"method":"browser.cancel","params":{"request_id":request_id}
                    }),
                )
                .map_err(|error| error.to_string())?;
                cancellation_sent = true;
                cancellation_request_id = Some(cancel_id);
            }
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                if let Some(signal) = cancellation.as_ref().filter(|signal| signal.requested()) {
                    // A timeout is not proof that physical input stopped. Kill
                    // and reap the only process capable of sending more input
                    // before confirming cancellation to the home kernel.
                    kill_owned_child(
                        &mut process
                            .child
                            .lock()
                            .unwrap_or_else(|error| error.into_inner()),
                        &mut process.owned_group,
                    );
                    signal.confirm_fence();
                    return Ok(BrowserControllerRpcResponse {
                        id: Some(request_id),
                        ok: false,
                        result: None,
                        error: Some(BrowserControllerRpcError {
                            code: "browser_action_cancelled".to_string(),
                            message: "browser controller was fenced after cancellation timed out"
                                .to_string(),
                        }),
                    });
                }
                if matches!(method, "health" | "browser.reconcile") {
                    // Row 2413: a timed-out barrier RPC leaves the controller wedged
                    // behind `activeBarrier = true`. Kill and clear the child so the
                    // next start/retry gets a clean controller instead of timing out too.
                    self.shutdown_handle.clear();
                    if let Some(mut wedged) = self.process.take() {
                        wedged
                            .pending_responses
                            .fail_all(&format!("browser controller `{method}` timed out"));
                        kill_owned_child(
                            &mut wedged
                                .child
                                .lock()
                                .unwrap_or_else(|error| error.into_inner()),
                            &mut wedged.owned_group,
                        );
                    }
                }
                return Err(format!(
                    "browser controller `{method}` timed out after {}ms",
                    timeout.as_millis()
                ));
            }
            let poll = if cancellation.is_some() {
                remaining.min(Duration::from_millis(20))
            } else {
                remaining
            };
            let response = match process.responses.recv_timeout(poll) {
                Ok(response) => response?,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(format!("browser controller exited during `{method}`"))
                }
            };
            let ownership_at = Instant::now();
            if !self.host {
                process.owned_group.refresh();
            }
            crate::transport::kernel_browser_display::timing(
                "process_identity_refresh",
                ownership_at,
            );
            if response.id == cancellation_request_id {
                cancellation_acknowledged = true;
                let accepted = response.ok
                    && response
                        .result
                        .as_ref()
                        .and_then(|value| value.get("accepted"))
                        .and_then(serde_json::Value::as_bool)
                        == Some(true);
                if let Some(signal) = &cancellation {
                    if accepted {
                        signal.confirm_stop();
                    } else {
                        signal.reject_after_stop();
                    }
                }
                if let Some(response) = terminal_response.take() {
                    return Ok(response);
                }
                continue;
            }
            if response.id == Some(request_id) {
                if !response.ok
                    && response
                        .error
                        .as_ref()
                        .is_some_and(|error| error.code == "browser_action_cancelled")
                {
                    if let Some(signal) = &cancellation {
                        signal.confirm_stop();
                    }
                }
                if cancellation_sent {
                    if cancellation_acknowledged {
                        return Ok(response);
                    }
                    terminal_response = Some(response);
                    continue;
                }
                return Ok(response);
            }
        }
    }

    fn health_request(&mut self) -> Result<BrowserControllerProcessHealth, String> {
        let process_id = self
            .process
            .as_ref()
            .map(|process| {
                process
                    .child
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .id()
            })
            .ok_or_else(|| "browser controller is not running".to_string())?;
        let response = self.request("health", serde_json::json!({}))?;
        let health = response.into_result::<BrowserControllerCommandHealth>("health")?;
        let health = with_native_display_diagnostic(
            health.into_health("health")?,
            native_codec::native_codec_unavailable(),
            self.process
                .as_ref()
                .is_some_and(|process| process.frame_channel_unavailable.is_some()),
        );
        if health.process_id != Some(process_id) {
            return Err(format!(
                "browser controller health reported process {:?}, expected {process_id}",
                health.process_id
            ));
        }
        Ok(health)
    }

    fn begin_snapshot_read(
        &mut self,
        target_id: &str,
        document_id: &str,
    ) -> Result<pending_responses::PendingResponse<BrowserControllerRpcResponse>, String> {
        self.begin_observation_request(
            "browser.snapshot",
            serde_json::json!({
                "target_id": target_id, "document_id": document_id,
            }),
        )
    }

    fn take_exited_process(&mut self) -> Result<Option<u32>, String> {
        let Some(process) = self.process.as_mut() else {
            return Ok(None);
        };
        let mut child = process
            .child
            .lock()
            .map_err(|_| "controller child lock poisoned")?;
        let process_id = child.id();
        if process.owned_group.exited() {
            // MD-2: signal before the reap, while the group's number is still ours.
            if self.host {
                process.owned_group.signal();
            }
            let status = process
                .owned_group
                .reap(&mut child)
                .map_err(|error| format!("failed to inspect browser controller: {error}"))?;
            drop(child);
            // A controller killed by a signal (the OOM killer) writes no error line of its own.
            crate::logging::warn_with_fields(
                "daemon.browser_controller",
                "browser controller exited on its own",
                serde_json::json!({
                    "process_id": process_id,
                    "code": status.code(),
                    "signal": std::os::unix::process::ExitStatusExt::signal(&status),
                }),
            );
            self.process.take();
            self.shutdown_handle.clear();
            return Ok(Some(process_id));
        }
        Ok(None)
    }
}

#[derive(Serialize)]
struct BrowserControllerRpcRequest<'a, P> {
    id: u64,
    method: &'a str,
    params: &'a P,
    protected_values: Vec<&'a str>,
}

/// How a controller error names its code in the error text, which reaches
/// the home kernel unchanged through the relay; a caller that classifies
/// controller errors (a Room start's retry) matches this marker.
pub fn controller_error_marker(code: &str) -> String {
    format!("failed with {code}:")
}

/// Relay error code of a controller that answered `ok: false`: the worker
/// reached the controller and the controller refused, so there is no transport
/// fault to retry and no lost answer to recover.
pub use chariox_kernel_base::boundary_constants::BROWSER_CONTROLLER_FAILED_CODE;

/// Controller failures of a browser that is still starting; the same call
/// succeeds once it is up.
pub const TRANSIENT_CONTROLLER_CODES: [&str; 5] = [
    "browser_cdp_timeout",
    "browser_debugger_unavailable",
    "browser_cdp_disconnected",
    "browser_cdp_socket_error",
    "viewport_apply_failed",
];

/// Reads back the code of a controller failure from the text
/// `BrowserControllerRpcResponse::into_result` wrote; `None` for any other
/// failure, which stays a transport fault.
pub fn controller_failure_code(message: &str) -> Option<&str> {
    let rest = message
        .strip_prefix("browser controller `")?
        .split_once("` failed with ")?
        .1;
    rest.split_once(':').map(|(code, _)| code)
}

/// Whether the controller failure `message` is one the caller may repeat.
pub fn controller_failure_is_transient(message: &str) -> bool {
    controller_failure_code(message).is_some_and(|code| TRANSIENT_CONTROLLER_CODES.contains(&code))
}

impl BrowserControllerRpcResponse {
    pub fn into_host_result(
        self,
        method: &str,
    ) -> Result<serde_json::Value, crate::error::HostFailure> {
        if !self.ok {
            if let Some(reason) = self
                .error
                .as_ref()
                .and_then(|error| crate::error::UserDomainRefusalReason::from_code(&error.code))
            {
                return Err(crate::error::HostFailure::Refused(reason));
            }
        }
        self.into_result(method)
            .map_err(crate::error::HostFailure::Other)
    }
    pub fn into_result<T: DeserializeOwned>(self, method: &str) -> Result<T, String> {
        if !self.ok {
            let error = self.error.unwrap_or(BrowserControllerRpcError {
                code: "controller_error".to_string(),
                message: "browser controller returned an unspecified error".to_string(),
            });
            return Err(format!(
                "browser controller `{method}` {} {}",
                controller_error_marker(&error.code),
                error.message
            ));
        }
        let result = self
            .result
            .ok_or_else(|| format!("browser controller `{method}` omitted its result"))?;
        serde_json::from_value(result).map_err(|error| {
            format!("browser controller `{method}` returned invalid result: {error}")
        })
    }
}

impl BrowserControllerCommandHealth {
    fn into_health(self, method: &str) -> Result<BrowserControllerProcessHealth, String> {
        let state = match self.state.as_str() {
            "stopped" => BrowserControllerProcessState::Stopped,
            "starting" => BrowserControllerProcessState::Starting,
            "ready" => BrowserControllerProcessState::Ready,
            "unhealthy" => BrowserControllerProcessState::Unhealthy,
            "failed" => BrowserControllerProcessState::Failed,
            state => {
                return Err(format!(
                    "browser controller `{method}` returned unknown state `{state}`"
                ));
            }
        };
        Ok(BrowserControllerProcessHealth {
            state,
            process_id: self.process_id,
            diagnostic_code: self.diagnostic_code,
        })
    }
}

impl BrowserControllerProcessBackend for BrowserControllerProcessStdioBackend {
    fn health(&mut self) -> Result<BrowserControllerProcessHealth, String> {
        if let Some(process_id) = self.take_exited_process()? {
            return Ok(BrowserControllerProcessHealth {
                state: BrowserControllerProcessState::Unhealthy,
                process_id: Some(process_id),
                diagnostic_code: Some("process_exited".to_string()),
            });
        }
        if self.process.is_none() {
            return Ok(BrowserControllerProcessHealth {
                state: BrowserControllerProcessState::Stopped,
                process_id: None,
                diagnostic_code: None,
            });
        }
        self.health_request()
    }

    fn start(&mut self) -> Result<BrowserControllerProcessHealth, String> {
        if self.retired {
            return Err(
                "Row 61: this browser was removed with its profile; retry the browser operation"
                    .into(),
            );
        }
        if self.process.is_some() {
            self.stop()?;
        }
        self.spawn()?;
        match self.health_request() {
            Ok(health) => Ok(health),
            Err(error) => {
                self.shutdown_handle.clear();
                if let Some(mut process) = self.process.take() {
                    kill_owned_child(
                        &mut process
                            .child
                            .lock()
                            .unwrap_or_else(|error| error.into_inner()),
                        &mut process.owned_group,
                    );
                }
                Err(error)
            }
        }
    }

    fn stop(&mut self) -> Result<(), String> {
        BrowserControllerProcessStdioBackend::stop_within(
            self,
            self.timeout.min(BROWSER_SHUTDOWN_TIMEOUT),
        )
    }

    fn stop_within(&mut self, budget: Duration) -> Result<(), String> {
        BrowserControllerProcessStdioBackend::stop_within(self, budget)
    }

    fn reconcile_browser(
        &mut self,
        viewport: &CanonicalViewport,
        browser_bar_visible: bool,
    ) -> Result<BrowserControllerBrowserSnapshot, String> {
        let response = self.request(
            "browser.reconcile",
            browser_reconcile_params(viewport, browser_bar_visible),
        )?;
        let snapshot =
            response.into_result::<BrowserControllerBrowserSnapshot>("browser.reconcile")?;
        snapshot.validate(viewport)?;
        Ok(snapshot)
    }

    #[cfg(any(test, feature = "test-support"))]
    fn perform_browser_action(
        &mut self,
        target_id: &str,
        document_id: &str,
        node_ref: &str,
        action: &BrowserLocatorAction,
        timeout_ms: u64,
    ) -> Result<BrowserControllerActionResult, String> {
        action.validate()?;
        validate_browser_action_timeout(timeout_ms)?;
        let response = self.request(
            "browser.action",
            serde_json::json!({
                "target_id": target_id,
                "document_id": document_id,
                "node_ref": node_ref,
                "action": action.controller_value(),
                "timeout_ms": timeout_ms,
            }),
        )?;
        let result = response.into_result::<BrowserControllerActionResult>("browser.action")?;
        result.validate(target_id, document_id, action.kind())?;
        Ok(result)
    }

    #[cfg(any(test, feature = "test-support"))]
    fn handle_browser_dialog(
        &mut self,
        target_id: &str,
        document_id: &str,
        action: &BrowserDialogAction,
    ) -> Result<BrowserControllerDialogResult, String> {
        action.validate()?;
        let response = self.request(
            "browser.dialog",
            serde_json::json!({
                "target_id": target_id,
                "document_id": document_id,
                "action": action.kind(),
                "prompt_text": action.prompt_text(),
            }),
        )?;
        let result = response.into_result::<BrowserControllerDialogResult>("browser.dialog")?;
        result.validate(target_id, document_id, action)?;
        Ok(result)
    }

    fn configure_browser_downloads(
        &mut self,
        target_id: &str,
        document_id: &str,
    ) -> Result<BrowserControllerDownloadsResult, String> {
        let response = self.request(
            "browser.downloads.configure",
            serde_json::json!({
                "target_id": target_id,
                "document_id": document_id,
            }),
        )?;
        let result = response
            .into_result::<BrowserControllerDownloadsResult>("browser.downloads.configure")?;
        result.validate(target_id, document_id)?;
        Ok(result)
    }

    fn cancel_browser_download(
        &mut self,
        cancellation: &BrowserDownloadCancellation,
    ) -> Result<BrowserControllerDownloadCancellationResult, String> {
        let response = self.request(
            "browser.downloads.cancel",
            serde_json::to_value(cancellation).map_err(|error| error.to_string())?,
        )?;
        let result = response.into_result::<BrowserControllerDownloadCancellationResult>(
            "browser.downloads.cancel",
        )?;
        result.validate(cancellation)?;
        Ok(result)
    }

    fn set_browser_permission(
        &mut self,
        target_id: &str,
        document_id: &str,
        permission: BrowserPermissionName,
        setting: BrowserPermissionSetting,
    ) -> Result<BrowserControllerPermissionResult, String> {
        let response = self.request(
            "browser.permission",
            serde_json::json!({
                "target_id": target_id,
                "document_id": document_id,
                "permission": permission.as_str(),
                "setting": setting.as_str(),
            }),
        )?;
        let result =
            response.into_result::<BrowserControllerPermissionResult>("browser.permission")?;
        result.validate(target_id, document_id, permission, setting)?;
        Ok(result)
    }

    fn browser_artifact(
        &mut self,
        request: &super::browser_artifact::BrowserArtifactRequest,
    ) -> Result<super::browser_artifact::BrowserArtifactCapture, String> {
        let result = self
            .request_serializable("browser.artifact", request, self.timeout)?
            .into_result::<super::browser_artifact::BrowserArtifactCapture>("browser.artifact")?;
        result.validate(request)?;
        Ok(result)
    }

    fn poll_browser_events(
        &mut self,
        browser_generation: u64,
        cursor: u64,
        limit: u16,
    ) -> Result<BrowserControllerEventBatch, String> {
        if browser_generation == 0 {
            return Err("browser event generation must be positive".to_string());
        }
        if limit == 0 || limit > MAX_BROWSER_EVENT_POLL_LIMIT {
            return Err(format!(
                "browser event limit must be between 1 and {MAX_BROWSER_EVENT_POLL_LIMIT}"
            ));
        }
        let response = self.request(
            "browser.events.poll",
            serde_json::json!({
                "browser_generation": browser_generation,
                "cursor": cursor,
                "limit": limit,
            }),
        )?;
        let result = response.into_result::<BrowserControllerEventBatch>("browser.events.poll")?;
        result.validate(browser_generation, cursor, limit)?;
        Ok(result)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing import_browser_cookies operation signature and explicit context arguments"
    )]
    fn import_browser_cookies(
        &mut self,
        binding: &crate::transport::room_browser_controller::RoomBrowserImportBinding,
        browser_generation: u64,
        target_id: &str,
        document_id: &str,
        source_store_id: &str,
        domains: &[String],
        partition_sites: &[String],
        overwrite: bool,
        payload: &crate::runtime::browser_import_payload::BrowserImportPayload,
    ) -> Result<BrowserCookieImportOutcome, String> {
        #[derive(Serialize)]
        struct Params<'a> {
            binding: &'a crate::transport::room_browser_controller::RoomBrowserImportBinding,
            browser_generation: u64,
            target_id: &'a str,
            document_id: &'a str,
            source_store_id: &'a str,
            domains: &'a [String],
            partition_sites: &'a [String],
            overwrite: bool,
            payload_json: &'a str,
        }
        let params = Params {
            binding,
            browser_generation,
            target_id,
            document_id,
            source_store_id,
            domains,
            partition_sites,
            overwrite,
            payload_json: payload.as_str(),
        };
        let response =
            self.request_serializable("browser.cookies.import", &params, self.timeout)?;
        let result = response.into_result::<BrowserCookieImportResult>("browser.cookies.import")?;
        match result.status.as_str() {
            "applied" if validate_domain_results(&result.results, domains) => {
                Ok(BrowserCookieImportOutcome::Applied(result.results))
            }
            "rolled_back" if result.results.is_empty() => {
                Ok(BrowserCookieImportOutcome::RolledBack)
            }
            _ => Err("browser cookie import returned an invalid outcome".to_string()),
        }
    }

    fn recover_browser_cookie_import(
        &mut self,
        binding: &crate::transport::room_browser_controller::RoomBrowserImportBinding,
        target_id: &str,
    ) -> Result<(), String> {
        let response = self.request(
            "browser.cookies.recover",
            serde_json::json!({
                "binding": binding, "target_id": target_id,
            }),
        )?;
        let result =
            response.into_result::<BrowserCookieRecoveryResult>("browser.cookies.recover")?;
        if result.status == "verified" {
            Ok(())
        } else {
            Err("browser cookie recovery returned an invalid outcome".into())
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BrowserCookieImportResult {
    status: String,
    results: Vec<crate::transport::room_browser_controller::BrowserImportDomainResult>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BrowserCookieRecoveryResult {
    status: String,
}

fn validate_domain_results(
    results: &[crate::transport::room_browser_controller::BrowserImportDomainResult],
    domains: &[String],
) -> bool {
    results.len() == domains.len()
        && results.iter().zip(domains).all(|(result, domain)| {
            result.domain == *domain && result.cookie_count <= 512 && match result.status {
                crate::transport::room_browser_controller::BrowserImportDomainStatus::Imported => {
                    result.cookie_count > 0
                }
                crate::transport::room_browser_controller::BrowserImportDomainStatus::NoCookies => {
                    result.cookie_count == 0
                }
            }
        })
        && results
            .iter()
            .map(|result| usize::from(result.cookie_count))
            .sum::<usize>()
            <= 512
}

impl Drop for BrowserControllerProcessStdioBackend {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

struct BrowserControllerChild {
    owned_group: owned_process_group::OwnedProcessGroup,
    child: Arc<Mutex<Child>>,
    stdin: Arc<Mutex<ChildStdin>>,
    responses: mpsc::Receiver<Result<BrowserControllerRpcResponse, String>>,
    pending_responses: pending_responses::PendingResponses<BrowserControllerRpcResponse>,
    host_policy: Option<serde_json::Value>,
    direct_frames: Option<Arc<display_frames::DirectFrames>>,
    /// The kernel tried to open the native frame channel and could not (reason is in the log).
    frame_channel_unavailable: Option<FrameChannelUnavailable>,
}

/// Health diagnostic while the controller runs without the native frame channel.
pub const FRAME_CHANNEL_UNAVAILABLE: &str = "native_frame_channel_unavailable";
/// Row 497: health diagnostic while the controller's native video codec cannot load on this host: every region and
/// page video is refused, so the Room Browser shows once-a-second stills.
pub const NATIVE_CODEC_UNAVAILABLE: &str = "native_codec_unavailable";

/// The controller diagnostics a Room's BrowserController component carries while the controller is Ready.
pub fn is_native_display_diagnostic(code: &str) -> bool {
    code == FRAME_CHANNEL_UNAVAILABLE || code == NATIVE_CODEC_UNAVAILABLE
}

/// L3: native workers hand whole frames straight to the pump through this channel. Without it
/// (no Linux peer credentials, no usable socket directory, bind error) Node publishes every
/// frame, slower: the second value tells the controller health, the log says why.
fn open_frame_channel(
    packets: Option<&Arc<display_packets::DisplayPackets>>,
    listen: impl FnOnce(
        Arc<display_packets::DisplayPackets>,
    ) -> Result<Arc<display_frames::DirectFrames>, String>,
) -> (
    Option<Arc<display_frames::DirectFrames>>,
    Option<FrameChannelUnavailable>,
) {
    let Some(packets) = packets else {
        return (None, None);
    };
    match listen(packets.clone()) {
        Ok(frames) => {
            crate::logging::info_with_fields(
                "daemon.browser_controller",
                "native frame channel ready",
                serde_json::json!({ "path_bytes": frames.path().as_os_str().len() }),
            );
            (Some(frames), None)
        }
        Err(error) => {
            crate::logging::warn_with_fields(
                "daemon.browser_controller",
                "native frame channel unavailable; Node publishes every frame, so video is slower",
                serde_json::json!({ "error": error }),
            );
            (None, Some(FrameChannelUnavailable::new()))
        }
    }
}

/// Controllers running right now without the native frame channel (daemon health carries it).
static FRAME_CHANNELS_UNAVAILABLE: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

pub fn frame_channels_unavailable() -> usize {
    FRAME_CHANNELS_UNAVAILABLE.load(Ordering::SeqCst)
}

/// Held by a controller's child process for as long as it runs without the channel.
struct FrameChannelUnavailable;

impl FrameChannelUnavailable {
    fn new() -> Self {
        FRAME_CHANNELS_UNAVAILABLE.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for FrameChannelUnavailable {
    fn drop(&mut self) {
        FRAME_CHANNELS_UNAVAILABLE.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A ready controller without its native codec (no video at all) or without the native frame channel (slower video)
/// reports why, the codec first; a diagnostic the controller itself raised is never replaced.
fn with_native_display_diagnostic(
    mut health: BrowserControllerProcessHealth,
    codec_unavailable: bool,
    channel_unavailable: bool,
) -> BrowserControllerProcessHealth {
    if health.diagnostic_code.is_none() {
        if codec_unavailable {
            health.diagnostic_code = Some(NATIVE_CODEC_UNAVAILABLE.to_string());
        } else if channel_unavailable {
            health.diagnostic_code = Some(FRAME_CHANNEL_UNAVAILABLE.to_string());
        }
    }
    health
}

/// A Ready controller's cached state with the kernel's current codec verdict: the unchanged-viewport reconcile sends no
/// health request, and the background probe may have found the codec missing since the last one. The codec still comes
/// before the frame channel, and a diagnostic the controller itself raised is never replaced.
fn with_current_native_codec_verdict(
    mut process: BrowserControllerProcessSnapshot,
) -> BrowserControllerProcessSnapshot {
    if native_codec::native_codec_unavailable()
        && matches!(
            process.diagnostic_code.as_deref(),
            None | Some(FRAME_CHANNEL_UNAVAILABLE)
        )
    {
        process.diagnostic_code = Some(NATIVE_CODEC_UNAVAILABLE.to_string());
    }
    process
}

#[derive(Deserialize)]
struct BrowserControllerCommandHealth {
    state: String,
    process_id: Option<u32>,
    diagnostic_code: Option<String>,
}

#[derive(Deserialize)]
pub struct BrowserControllerRpcResponse {
    id: Option<u64>,
    ok: bool,
    result: Option<serde_json::Value>,
    error: Option<BrowserControllerRpcError>,
}

// BrowserControllerBrowserSnapshot::validate and BrowserControllerResourceInventory::validate
// live with the snapshot wire types in chariox_kernel_base::runtime::browser_controller_wire.

#[derive(Deserialize)]
struct BrowserControllerRpcError {
    code: String,
    message: String,
}

fn read_controller_responses(
    stdout: ChildStdout,
    responses: mpsc::Sender<Result<BrowserControllerRpcResponse, String>>,
    pending_responses: pending_responses::PendingResponses<BrowserControllerRpcResponse>,
    mut ownership: Option<owned_process_group::OwnedProcessGroup>,
    display_packets: Option<Arc<display_packets::DisplayPackets>>,
) {
    for line in BufReader::new(stdout).lines() {
        let response = line
            .map_err(|error| format!("failed to read browser controller response: {error}"))
            .and_then(|line| {
                serde_json::from_str::<BrowserControllerRpcResponse>(&line)
                    .map_err(|error| format!("browser controller returned invalid JSON: {error}"))
                    .and_then(|mut response| {
                        if let Some(result) = &mut response.result {
                            if let Some(packets) = &display_packets {
                                packets.hydrate(result)?;
                            } else if result.pointer("/display_frame/native_packet").is_some() {
                                return Err("MP-11: native packet without kernel ownership".into());
                            }
                        }
                        Ok(response)
                    })
            });
        let response = match response {
            Ok(response) => {
                // Cold capture/encoder replacement returns an independent frame.
                // Record lifecycle identities before publishing it; deltas never
                // scan here.
                if response.result.as_ref().is_some_and(|v| {
                    v.pointer("/display_frame/key")
                        .and_then(serde_json::Value::as_bool)
                        == Some(true)
                        || v.pointer("/display_frame/sequence")
                            .and_then(serde_json::Value::as_u64)
                            == Some(1)
                }) {
                    if let Some(group) = ownership.as_mut() {
                        let at = Instant::now();
                        group.refresh();
                        crate::transport::kernel_browser_display::timing(
                            "frame_identity_refresh",
                            at,
                        );
                    }
                }
                if let Some(id) = response.id {
                    match pending_responses.route(id, response) {
                        Some(response) => Ok(response),
                        None => continue,
                    }
                } else {
                    Ok(response)
                }
            }
            Err(error) => {
                pending_responses.fail_all(&error);
                Err(error)
            }
        };
        if responses.send(response).is_err() {
            break;
        }
    }
    pending_responses.fail_all_on_exit();
}

fn terminate_child(
    child: &mut Child,
    group: &mut owned_process_group::OwnedProcessGroup,
    timeout: Duration,
) {
    // Not reaped here: that would give up the proof for whatever outlives the controller.
    group.wait_exited(timeout);
    // MD-4: even a successful shutdown can leave recorded browser descendants.
    kill_owned_child(child, group);
}

fn kill_owned_child(child: &mut Child, group: &mut owned_process_group::OwnedProcessGroup) {
    if child.id() <= 1 || child.id() > i32::MAX as u32 {
        return;
    }
    // MD-4: preserve start identities recorded before the controller exited.
    group.signal();
    let _ = child.kill();
    let _ = group.reap(child);
}

/// `browser.reconcile` parameters for both the barrier and observation paths.
fn browser_reconcile_params(
    viewport: &CanonicalViewport,
    browser_bar_visible: bool,
) -> serde_json::Value {
    serde_json::json!({
        "viewport": {
            "css_width": viewport.css_width,
            "css_height": viewport.css_height,
            "device_scale_factor": viewport.device_scale_factor,
            "desktop_pixel_width": viewport.desktop_pixel_width,
            "desktop_pixel_height": viewport.desktop_pixel_height,
        },
        "browser_bar_visible": browser_bar_visible,
        // App pages lay out left of the trusted conversation panel.
        "app_panel_css_width": viewport.app_panel_css_width(),
    })
}

pub struct BrowserControllerProcessSupervisor<B> {
    backend: B,
    snapshot: BrowserControllerProcessSnapshot,
    recovery_pending: bool,
    reconciled_viewport: Option<CanonicalViewport>,
    /// Window mode of the last barrier reconcile. Toggling the browser bar
    /// changes every window, so it cannot take the observation path.
    reconciled_browser_bar_visible: bool,
}

type StdioOwnership = BrowserControllerProcessOwnership<BrowserControllerProcessStdioBackend>;

pub struct BrowserControllerProcessOwnership<B> {
    supervisor: BrowserControllerProcessSupervisor<B>,
    // One backend addresses one physical browser/profile. Stopping the
    // controller does not reset that profile or make it safe for another Room.
    owner_session_id: Option<String>,
    leased: bool,
}

impl<B: BrowserControllerProcessBackend> BrowserControllerProcessOwnership<B> {
    pub fn new(backend: B) -> Self {
        Self {
            supervisor: BrowserControllerProcessSupervisor::new(backend),
            owner_session_id: None,
            leased: false,
        }
    }

    pub fn acquire(
        &mut self,
        session_id: &str,
    ) -> Result<BrowserControllerProcessSnapshot, String> {
        if session_id.trim().is_empty() {
            return Err("browser controller requires a Room identity".to_string());
        }
        if let Some(owner) = &self.owner_session_id {
            if owner != session_id {
                return Err("browser controller is bound to another Room".to_string());
            }
        } else {
            // Reserve before startup: a failed health check can still leave a
            // browser/profile behind, so it must not permit reassignment.
            self.owner_session_id = Some(session_id.to_string());
        }
        let snapshot = self.supervisor.ensure_started()?.clone();
        self.leased = true;
        Ok(snapshot)
    }

    pub fn release(
        &mut self,
        session_id: &str,
    ) -> Result<BrowserControllerProcessSnapshot, String> {
        if self.owner_session_id.as_deref() == Some(session_id) {
            self.supervisor.stop()?;
            self.leased = false;
        }
        Ok(self.supervisor.snapshot().clone())
    }

    pub fn reconcile_browser(
        &mut self,
        session_id: &str,
        viewport: &CanonicalViewport,
        browser_bar_visible: bool,
    ) -> Result<BrowserControllerReconciliation, String> {
        self.require_lease(session_id)?;
        self.supervisor
            .reconcile_browser(viewport, browser_bar_visible)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn perform_browser_action(
        &mut self,
        session_id: &str,
        target_id: &str,
        document_id: &str,
        node_ref: &str,
        action: &BrowserLocatorAction,
        timeout_ms: u64,
    ) -> Result<BrowserControllerActionResult, String> {
        self.require_lease(session_id)?;
        self.supervisor
            .perform_browser_action(target_id, document_id, node_ref, action, timeout_ms)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn handle_browser_dialog(
        &mut self,
        session_id: &str,
        target_id: &str,
        document_id: &str,
        action: &BrowserDialogAction,
    ) -> Result<BrowserControllerDialogResult, String> {
        self.require_lease(session_id)?;
        self.supervisor
            .handle_browser_dialog(target_id, document_id, action)
    }

    pub fn configure_browser_downloads(
        &mut self,
        session_id: &str,
        target_id: &str,
        document_id: &str,
    ) -> Result<BrowserControllerDownloadsResult, String> {
        self.require_lease(session_id)?;
        self.supervisor
            .configure_browser_downloads(target_id, document_id)
    }

    pub fn cancel_browser_download(
        &mut self,
        session_id: &str,
        cancellation: &BrowserDownloadCancellation,
    ) -> Result<BrowserControllerDownloadCancellationResult, String> {
        self.require_lease(session_id)?;
        self.supervisor.cancel_browser_download(cancellation)
    }

    pub fn set_browser_permission(
        &mut self,
        session_id: &str,
        target_id: &str,
        document_id: &str,
        permission: BrowserPermissionName,
        setting: BrowserPermissionSetting,
    ) -> Result<BrowserControllerPermissionResult, String> {
        self.require_lease(session_id)?;
        self.supervisor
            .set_browser_permission(target_id, document_id, permission, setting)
    }

    pub fn browser_artifact(
        &mut self,
        session_id: &str,
        request: &super::browser_artifact::BrowserArtifactRequest,
    ) -> Result<super::browser_artifact::BrowserArtifactCapture, String> {
        self.require_lease(session_id)?;
        self.supervisor.browser_artifact(request)
    }

    pub fn poll_browser_events(
        &mut self,
        session_id: &str,
        browser_generation: u64,
        cursor: u64,
        limit: u16,
    ) -> Result<BrowserControllerEventBatch, String> {
        self.require_lease(session_id)?;
        self.supervisor
            .poll_browser_events(browser_generation, cursor, limit)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing import_browser_cookies operation signature and explicit context arguments"
    )]
    pub fn import_browser_cookies(
        &mut self,
        session_id: &str,
        binding: &crate::transport::room_browser_controller::RoomBrowserImportBinding,
        browser_generation: u64,
        target_id: &str,
        document_id: &str,
        source_store_id: &str,
        domains: &[String],
        partition_sites: &[String],
        overwrite: bool,
        payload: &crate::runtime::browser_import_payload::BrowserImportPayload,
    ) -> Result<BrowserCookieImportOutcome, String> {
        self.require_lease(session_id)?;
        self.supervisor.import_browser_cookies(
            binding,
            browser_generation,
            target_id,
            document_id,
            source_store_id,
            domains,
            partition_sites,
            overwrite,
            payload,
        )
    }

    pub fn recover_browser_cookie_import(
        &mut self,
        session_id: &str,
        binding: &crate::transport::room_browser_controller::RoomBrowserImportBinding,
        target_id: &str,
    ) -> Result<(), String> {
        self.require_lease(session_id)?;
        self.supervisor
            .recover_browser_cookie_import(binding, target_id)
    }

    fn require_lease(&self, session_id: &str) -> Result<(), String> {
        if !self.leased || self.owner_session_id.as_deref() != Some(session_id) {
            return Err(format!(
                "browser controller is not leased by Room {session_id}"
            ));
        }
        Ok(())
    }

    pub fn shutdown_within(
        &mut self,
        budget: Duration,
    ) -> Result<BrowserControllerProcessSnapshot, String> {
        let snapshot = self.supervisor.stop_within(budget)?.clone();
        self.leased = false;
        Ok(snapshot)
    }
}

#[derive(Clone, Default)]
pub struct BrowserControllerProcessStore {
    ownership: Option<Arc<Mutex<StdioOwnership>>>,
    shutdown_handle: Option<ShutdownHandle>,
    executions: cancellation::BrowserActionExecutions,
    tab_mutation_barrier: Arc<RwLock<()>>,
    tab_mutation_lanes: BrowserTabMutationLanes,
    authorizer: Option<Arc<dyn Fn() -> Result<(), String> + Send + Sync>>,
    #[cfg(any(test, feature = "test-support"))]
    lock_wait_probe: Option<Arc<tokio::sync::Notify>>,
}

impl BrowserControllerProcessStore {
    pub fn with_authorizer(
        &self,
        authorizer: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
    ) -> Self {
        let mut store = self.clone();
        store.authorizer = Some(authorizer);
        store
    }

    pub fn authorize(&self) -> Result<(), String> {
        if let Some(authorizer) = &self.authorizer {
            authorizer()?;
        }
        Ok(())
    }

    pub fn protect_observation_values(
        &self,
        room: &str,
        values: Vec<zeroize::Zeroizing<String>>,
    ) -> Result<(), String> {
        if let Some(ownership) = &self.ownership {
            #[cfg(any(test, feature = "test-support"))]
            if let Some(probe) = &self.lock_wait_probe {
                probe.notify_one();
            }
            let mut ownership = ownership
                .lock()
                .map_err(|_| "controller supervisor lock poisoned")?;
            self.authorize()?;
            ownership
                .supervisor
                .backend
                .protected_values
                .insert(room.into(), values);
        }
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn observe_supervisor_lock_wait_for_test(&mut self, probe: Arc<tokio::sync::Notify>) {
        self.lock_wait_probe = Some(probe);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn new(command: impl Into<PathBuf>, args: Vec<String>, timeout: Duration) -> Self {
        let backend = BrowserControllerProcessStdioBackend::new(command, args, timeout);
        let shutdown_handle = backend.shutdown_handle();
        Self {
            ownership: Some(Arc::new(Mutex::new(
                BrowserControllerProcessOwnership::new(backend),
            ))),
            shutdown_handle: Some(shutdown_handle),
            ..Self::default()
        }
    }

    pub fn from_script(script_path: impl Into<PathBuf>, timeout: Duration) -> Self {
        let backend = BrowserControllerProcessStdioBackend::from_script(script_path, timeout);
        let shutdown_handle = backend.shutdown_handle();
        Self {
            ownership: Some(Arc::new(Mutex::new(
                BrowserControllerProcessOwnership::new(backend),
            ))),
            shutdown_handle: Some(shutdown_handle),
            ..Self::default()
        }
    }

    pub fn from_environment() -> Self {
        let Some(script_path) =
            std::env::var_os(CONTROLLER_SCRIPT_ENV).filter(|path| !path.is_empty())
        else {
            return Self::default();
        };
        let timeout_ms = std::env::var(CONTROLLER_COMMAND_TIMEOUT_ENV)
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|value| *value > 0)
            .unwrap_or(DEFAULT_CONTROLLER_COMMAND_TIMEOUT_MS);
        Self::from_script(
            PathBuf::from(script_path),
            Duration::from_millis(timeout_ms),
        )
    }

    pub fn is_enabled(&self) -> bool {
        self.ownership.is_some()
    }

    pub fn acquire(
        &self,
        session_id: &str,
    ) -> Result<Option<BrowserControllerProcessSnapshot>, String> {
        if let Some(snapshot) = self.acquire_busy_lease(session_id)? {
            return Ok(Some(snapshot));
        }
        let _barrier = self.lock_global_tab_mutation_barrier()?;
        let Some(ownership) = &self.ownership else {
            return Ok(None);
        };
        #[cfg(any(test, feature = "test-support"))]
        if let Some(probe) = &self.lock_wait_probe {
            probe.notify_one();
        }
        let mut ownership = ownership
            .lock()
            .map_err(|_| "browser controller supervisor lock poisoned".to_string())?;
        self.authorize()?;
        ownership.acquire(session_id).map(Some)
    }

    pub fn release(
        &self,
        session_id: &str,
    ) -> Result<Option<BrowserControllerProcessSnapshot>, String> {
        let _barrier = self.lock_global_tab_mutation_barrier()?;
        let Some(ownership) = &self.ownership else {
            return Ok(None);
        };
        #[cfg(any(test, feature = "test-support"))]
        if let Some(probe) = &self.lock_wait_probe {
            probe.notify_one();
        }
        let mut ownership = ownership
            .lock()
            .map_err(|_| "browser controller supervisor lock poisoned".to_string())?;
        self.authorize()?;
        let snapshot = ownership.release(session_id)?;
        ownership
            .supervisor
            .backend
            .protected_values
            .remove(session_id);
        Ok(Some(snapshot))
    }

    pub fn reconcile_browser(
        &self,
        session_id: &str,
        viewport: &CanonicalViewport,
        browser_bar_visible: bool,
    ) -> Result<Option<BrowserControllerReconciliation>, String> {
        self.reconcile_browser_observation(session_id, viewport, browser_bar_visible)
    }

    pub fn observe_popup_region(
        &self,
        session_id: &str,
        target_id: &str,
        document_id: &str,
        request: &crate::transport::room_browser_controller::RoomPopupRegionCommand,
        state_path: &std::path::Path,
    ) -> Result<serde_json::Value, String> {
        self.popup_region_request(
            session_id,
            "browser.popup_region",
            serde_json::json!({
                "target_id": target_id, "document_id": document_id, "request": request,
            }),
            state_path,
        )
    }

    pub fn release_popup_region(
        &self,
        session_id: &str,
        card_id: &str,
        tab_id: &str,
        state_path: &std::path::Path,
    ) -> Result<serde_json::Value, String> {
        self.popup_region_request(
            session_id,
            "browser.popup_region.release",
            serde_json::json!({
                "request": {"card_id":card_id,"tab_id":tab_id},
            }),
            state_path,
        )
    }

    fn popup_region_request(
        &self,
        session_id: &str,
        method: &str,
        mut params: serde_json::Value,
        state_path: &std::path::Path,
    ) -> Result<serde_json::Value, String> {
        let ownership = self
            .ownership
            .as_ref()
            .ok_or("Room browser controller is not owned")?;
        let (pending, timeout) = {
            let mut ownership = ownership
                .lock()
                .map_err(|_| "browser controller supervisor lock poisoned")?;
            self.authorize()?;
            ownership.require_lease(session_id)?;
            ownership.supervisor.prepare_unlocked_request()?;
            params["session_id"] = serde_json::json!(session_id);
            params["state_path"] = serde_json::json!(state_path);
            let backend = &mut ownership.supervisor.backend;
            let pending = backend.begin_observation_request(method, params)?;
            (pending, backend.timeout)
        };
        pending.wait(timeout)?.into_result(method)
    }

    pub fn capture_page_display(
        &self,
        session_id: &str,
        target_id: &str,
        document_id: &str,
        viewport: &CanonicalViewport,
    ) -> Result<crate::transport::room_browser_controller::BrowserPageDisplay, String> {
        let ownership = self
            .ownership
            .as_ref()
            .ok_or("Room browser controller is not owned")?;
        let (pending, timeout) = {
            let mut ownership = ownership
                .lock()
                .map_err(|_| "browser controller supervisor lock poisoned")?;
            self.authorize()?;
            ownership.require_lease(session_id)?;
            ownership.supervisor.prepare_unlocked_request()?;
            let backend = &mut ownership.supervisor.backend;
            let pending = backend.begin_observation_request(
                "browser.page_display",
                serde_json::json!({
                    "target_id":target_id,"document_id":document_id,"viewport":viewport,
                }),
            )?;
            (pending, backend.timeout)
        };
        pending.wait(timeout)?.into_result("browser.page_display")
    }

    /// MD-N2 / MP-08: observations use the existing unlocked CDP response path.
    pub fn note_observation(
        &self,
        session_id: &str,
        target_id: &str,
        document_id: &str,
    ) -> Result<Option<crate::runtime::notes::observation::BrowserNoteObservation>, String> {
        let Some(ownership) = &self.ownership else {
            return Ok(None);
        };
        let (pending, timeout) = {
            let mut ownership = ownership
                .lock()
                .map_err(|_| "MD-N2: controller lock unavailable")?;
            ownership.require_lease(session_id)?;
            let supervisor = &mut ownership.supervisor;
            supervisor.prepare_unlocked_request()?;
            (
                supervisor.backend.begin_observation_request(
                    "browser.notes.observe",
                    serde_json::json!({"target_id":target_id,"document_id":document_id}),
                )?,
                supervisor.backend.timeout,
            )
        };
        let observation: crate::runtime::notes::observation::BrowserNoteObservation = pending
            .wait(timeout)?
            .into_result("browser.notes.observe")?;
        observation.validate(Some(target_id), Some(document_id))?;
        Ok(Some(observation))
    }

    pub fn capture_browser_snapshot(
        &self,
        session_id: &str,
        target_id: &str,
        document_id: &str,
    ) -> Result<Option<BrowserControllerStructuredSnapshot>, String> {
        let Some(ownership) = &self.ownership else {
            return Ok(None);
        };
        let (pending, timeout) = {
            #[cfg(any(test, feature = "test-support"))]
            if let Some(probe) = &self.lock_wait_probe {
                probe.notify_one();
            }
            let mut ownership = ownership
                .lock()
                .map_err(|_| "browser controller supervisor lock poisoned".to_string())?;
            self.authorize()?;
            ownership.require_lease(session_id)?;
            let supervisor = &mut ownership.supervisor;
            supervisor.prepare_unlocked_request()?;
            let pending = supervisor
                .backend
                .begin_snapshot_read(target_id, document_id)?;
            (pending, supervisor.backend.timeout)
        };
        // Keep the Room lease check and stdin dispatch atomic, but never hold
        // ownership while waiting for a snapshot response.
        let snapshot = pending
            .wait(timeout)?
            .into_result::<BrowserControllerStructuredSnapshot>("browser.snapshot")?;
        snapshot.validate(target_id, document_id)?;
        Ok(Some(snapshot))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn perform_browser_action(
        &self,
        session_id: &str,
        target_id: &str,
        document_id: &str,
        node_ref: &str,
        action: &BrowserLocatorAction,
        timeout_ms: u64,
    ) -> Result<Option<BrowserControllerActionResult>, String> {
        let Some(ownership) = &self.ownership else {
            return Ok(None);
        };
        #[cfg(any(test, feature = "test-support"))]
        if let Some(probe) = &self.lock_wait_probe {
            probe.notify_one();
        }
        let mut ownership = ownership
            .lock()
            .map_err(|_| "browser controller supervisor lock poisoned".to_string())?;
        self.authorize()?;
        ownership
            .perform_browser_action(
                session_id,
                target_id,
                document_id,
                node_ref,
                action,
                timeout_ms,
            )
            .map(Some)
    }

    pub fn wait_for_browser(
        &self,
        session_id: &str,
        target_id: &str,
        document_id: &str,
        wait: &BrowserCompatibilityWait,
        timeout_ms: u64,
    ) -> Result<Option<BrowserControllerCompatibilityWaitResult>, String> {
        self.wait_for_browser_observation(session_id, target_id, document_id, wait, timeout_ms)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn handle_browser_dialog(
        &self,
        session_id: &str,
        target_id: &str,
        document_id: &str,
        action: &BrowserDialogAction,
    ) -> Result<Option<BrowserControllerDialogResult>, String> {
        let Some(ownership) = &self.ownership else {
            return Ok(None);
        };
        #[cfg(any(test, feature = "test-support"))]
        if let Some(probe) = &self.lock_wait_probe {
            probe.notify_one();
        }
        let mut ownership = ownership
            .lock()
            .map_err(|_| "browser controller supervisor lock poisoned".to_string())?;
        self.authorize()?;
        ownership
            .handle_browser_dialog(session_id, target_id, document_id, action)
            .map(Some)
    }

    pub fn cancel_browser_download(
        &self,
        session_id: &str,
        cancellation: &BrowserDownloadCancellation,
    ) -> Result<Option<BrowserControllerDownloadCancellationResult>, String> {
        let Some(ownership) = &self.ownership else {
            return Ok(None);
        };
        #[cfg(any(test, feature = "test-support"))]
        if let Some(probe) = &self.lock_wait_probe {
            probe.notify_one();
        }
        let mut ownership = ownership
            .lock()
            .map_err(|_| "browser controller supervisor lock poisoned".to_string())?;
        self.authorize()?;
        ownership
            .cancel_browser_download(session_id, cancellation)
            .map(Some)
    }

    pub fn browser_artifact(
        &self,
        session_id: &str,
        request: &super::browser_artifact::BrowserArtifactRequest,
    ) -> Result<Option<super::browser_artifact::BrowserArtifactCapture>, String> {
        let Some(ownership) = &self.ownership else {
            return Ok(None);
        };
        let mut ownership = ownership
            .lock()
            .map_err(|_| "browser controller supervisor lock poisoned".to_string())?;
        ownership.browser_artifact(session_id, request).map(Some)
    }

    pub fn poll_browser_events(
        &self,
        session_id: &str,
        browser_generation: u64,
        cursor: u64,
        limit: u16,
    ) -> Result<Option<BrowserControllerEventBatch>, String> {
        let Some(ownership) = &self.ownership else {
            return Ok(None);
        };
        #[cfg(any(test, feature = "test-support"))]
        if let Some(probe) = &self.lock_wait_probe {
            probe.notify_one();
        }
        let mut ownership = ownership
            .lock()
            .map_err(|_| "browser controller supervisor lock poisoned".to_string())?;
        self.authorize()?;
        ownership
            .poll_browser_events(session_id, browser_generation, cursor, limit)
            .map(Some)
    }

    pub fn recover_browser_cookie_import(
        &self,
        session_id: &str,
        binding: &crate::transport::room_browser_controller::RoomBrowserImportBinding,
        target_id: &str,
    ) -> Result<Option<()>, String> {
        let _barrier = self.lock_global_tab_mutation_barrier()?;
        let Some(ownership) = &self.ownership else {
            return Ok(None);
        };
        #[cfg(any(test, feature = "test-support"))]
        if let Some(probe) = &self.lock_wait_probe {
            probe.notify_one();
        }
        let mut ownership = ownership
            .lock()
            .map_err(|_| "browser controller supervisor lock poisoned".to_string())?;
        self.authorize()?;
        ownership
            .recover_browser_cookie_import(session_id, binding, target_id)
            .map(Some)
    }

    pub fn shutdown(&self) -> Result<Option<BrowserControllerProcessSnapshot>, String> {
        self.shutdown_with_budget(BROWSER_SHUTDOWN_TIMEOUT)
    }

    /// Row 1392: bounded controller-store shutdown. If the global barrier, supervisor lock, or
    /// graceful stop hangs past `budget`, force-kills the live controller via its out-of-band
    /// `ShutdownHandle` so daemon shutdown and hot reload always continue.
    pub fn shutdown_with_budget(
        &self,
        budget: Duration,
    ) -> Result<Option<BrowserControllerProcessSnapshot>, String> {
        let Some(ownership) = &self.ownership else {
            return Ok(None);
        };
        self.authorize()?;
        #[cfg(any(test, feature = "test-support"))]
        if let Some(probe) = &self.lock_wait_probe {
            probe.notify_one();
        }
        let deadline = Instant::now() + budget;
        let store = self.clone();
        let ownership = Arc::clone(ownership);
        let (tx, rx) = mpsc::sync_channel(1);
        let spawn = std::thread::Builder::new()
            .name("chariox-browser-controller-shutdown".into())
            .spawn(move || {
                let result = (|| {
                    let _barrier = store.lock_global_tab_mutation_barrier()?;
                    let mut ownership = ownership
                        .lock()
                        .map_err(|_| "browser controller supervisor lock poisoned".to_string())?;
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    ownership.shutdown_within(remaining).map(Some)
                })();
                let _ = tx.send(result);
            });
        if let Err(error) = spawn {
            crate::logging::warn_with_fields(
                "browser_controller.shutdown",
                "failed to spawn bounded browser controller shutdown worker; force-killing process group",
                serde_json::json!({ "error": error.to_string() }),
            );
            if let Some(handle) = &self.shutdown_handle {
                handle.force_kill();
            }
            return Ok(Some(BrowserControllerProcessSnapshot {
                state: BrowserControllerProcessState::Stopped,
                process_id: None,
                diagnostic_code: None,
                runtime_generation: 0,
                restart_count: 0,
            }));
        }
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                crate::logging::warn_with_fields(
                    "browser_controller.shutdown",
                    "browser controller shutdown timed out; force-killing controller and continuing restart",
                    serde_json::json!({ "timeout_ms": budget.as_millis() as u64 }),
                );
                if let Some(handle) = &self.shutdown_handle {
                    handle.force_kill();
                }
                if let Ok(Ok(snapshot)) = rx.recv_timeout(Duration::from_millis(200)) {
                    return Ok(snapshot);
                }
                Ok(Some(BrowserControllerProcessSnapshot {
                    state: BrowserControllerProcessState::Stopped,
                    process_id: None,
                    diagnostic_code: None,
                    runtime_generation: 0,
                    restart_count: 0,
                }))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if let Some(handle) = &self.shutdown_handle {
                    handle.force_kill();
                }
                Err("browser controller shutdown worker exited unexpectedly".into())
            }
        }
    }

    pub fn snapshot(&self) -> Result<Option<BrowserControllerProcessSnapshot>, String> {
        let Some(ownership) = &self.ownership else {
            return Ok(None);
        };
        let ownership = ownership
            .lock()
            .map_err(|_| "browser controller supervisor lock poisoned".to_string())?;
        self.authorize()?;
        Ok(Some(ownership.supervisor.snapshot().clone()))
    }
}

impl<B: BrowserControllerProcessBackend> BrowserControllerProcessSupervisor<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            snapshot: BrowserControllerProcessSnapshot {
                state: BrowserControllerProcessState::Stopped,
                process_id: None,
                diagnostic_code: None,
                runtime_generation: 1,
                restart_count: 0,
            },
            recovery_pending: false,
            reconciled_viewport: None,
            reconciled_browser_bar_visible: false,
        }
    }

    pub fn snapshot(&self) -> &BrowserControllerProcessSnapshot {
        &self.snapshot
    }

    pub fn ensure_started(&mut self) -> Result<&BrowserControllerProcessSnapshot, String> {
        let health = self.backend.health();
        match health {
            Ok(health) if health.state == BrowserControllerProcessState::Ready => {
                self.apply_health(health);
                return Ok(&self.snapshot);
            }
            Ok(health)
                if matches!(
                    health.state,
                    BrowserControllerProcessState::Unhealthy
                        | BrowserControllerProcessState::Failed
                ) =>
            {
                self.apply_health(health);
                self.restart()?;
                return Ok(&self.snapshot);
            }
            Ok(health)
                if health.state == BrowserControllerProcessState::Stopped
                    && self.snapshot.state != BrowserControllerProcessState::Stopped =>
            {
                self.apply_health(health);
                self.restart()?;
                return Ok(&self.snapshot);
            }
            Err(_) => {
                self.restart()?;
                return Ok(&self.snapshot);
            }
            Ok(health) => self.apply_health(health),
        }

        self.start()?;
        Ok(&self.snapshot)
    }

    pub fn stop(&mut self) -> Result<&BrowserControllerProcessSnapshot, String> {
        if self.snapshot.state == BrowserControllerProcessState::Stopped {
            return Ok(&self.snapshot);
        }
        self.backend.stop()?;
        self.reconciled_viewport = None;
        self.snapshot.state = BrowserControllerProcessState::Stopped;
        self.snapshot.process_id = None;
        self.snapshot.diagnostic_code = None;
        Ok(&self.snapshot)
    }

    pub fn stop_within(
        &mut self,
        budget: Duration,
    ) -> Result<&BrowserControllerProcessSnapshot, String> {
        if self.snapshot.state == BrowserControllerProcessState::Stopped {
            return Ok(&self.snapshot);
        }
        self.backend.stop_within(budget)?;
        self.reconciled_viewport = None;
        self.snapshot.state = BrowserControllerProcessState::Stopped;
        self.snapshot.process_id = None;
        self.snapshot.diagnostic_code = None;
        Ok(&self.snapshot)
    }

    fn reconcile_browser(
        &mut self,
        viewport: &CanonicalViewport,
        browser_bar_visible: bool,
    ) -> Result<BrowserControllerReconciliation, String> {
        let process = self.ensure_started()?.clone();
        let browser = self
            .backend
            .reconcile_browser(viewport, browser_bar_visible)?;
        self.recovery_pending = false;
        self.reconciled_viewport = Some(viewport.clone());
        self.reconciled_browser_bar_visible = browser_bar_visible;
        Ok(BrowserControllerReconciliation { process, browser })
    }

    #[cfg(any(test, feature = "test-support"))]
    fn perform_browser_action(
        &mut self,
        target_id: &str,
        document_id: &str,
        node_ref: &str,
        action: &BrowserLocatorAction,
        timeout_ms: u64,
    ) -> Result<BrowserControllerActionResult, String> {
        self.ensure_started_without_transparent_restart()?;
        self.backend
            .perform_browser_action(target_id, document_id, node_ref, action, timeout_ms)
    }

    #[cfg(any(test, feature = "test-support"))]
    fn handle_browser_dialog(
        &mut self,
        target_id: &str,
        document_id: &str,
        action: &BrowserDialogAction,
    ) -> Result<BrowserControllerDialogResult, String> {
        self.ensure_started_without_transparent_restart()?;
        self.backend
            .handle_browser_dialog(target_id, document_id, action)
    }

    fn configure_browser_downloads(
        &mut self,
        target_id: &str,
        document_id: &str,
    ) -> Result<BrowserControllerDownloadsResult, String> {
        self.ensure_started_without_transparent_restart()?;
        self.backend
            .configure_browser_downloads(target_id, document_id)
    }

    fn cancel_browser_download(
        &mut self,
        cancellation: &BrowserDownloadCancellation,
    ) -> Result<BrowserControllerDownloadCancellationResult, String> {
        self.ensure_started_without_transparent_restart()?;
        self.backend.cancel_browser_download(cancellation)
    }

    fn set_browser_permission(
        &mut self,
        target_id: &str,
        document_id: &str,
        permission: BrowserPermissionName,
        setting: BrowserPermissionSetting,
    ) -> Result<BrowserControllerPermissionResult, String> {
        self.ensure_started_without_transparent_restart()?;
        self.backend
            .set_browser_permission(target_id, document_id, permission, setting)
    }

    fn browser_artifact(
        &mut self,
        request: &super::browser_artifact::BrowserArtifactRequest,
    ) -> Result<super::browser_artifact::BrowserArtifactCapture, String> {
        self.ensure_started_without_transparent_restart()?;
        self.backend.browser_artifact(request)
    }

    fn poll_browser_events(
        &mut self,
        browser_generation: u64,
        cursor: u64,
        limit: u16,
    ) -> Result<BrowserControllerEventBatch, String> {
        self.ensure_started_without_transparent_restart()?;
        self.backend
            .poll_browser_events(browser_generation, cursor, limit)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing import_browser_cookies operation signature and explicit context arguments"
    )]
    fn import_browser_cookies(
        &mut self,
        binding: &crate::transport::room_browser_controller::RoomBrowserImportBinding,
        browser_generation: u64,
        target_id: &str,
        document_id: &str,
        source_store_id: &str,
        domains: &[String],
        partition_sites: &[String],
        overwrite: bool,
        payload: &crate::runtime::browser_import_payload::BrowserImportPayload,
    ) -> Result<BrowserCookieImportOutcome, String> {
        self.ensure_started_without_transparent_restart()?;
        self.backend.import_browser_cookies(
            binding,
            browser_generation,
            target_id,
            document_id,
            source_store_id,
            domains,
            partition_sites,
            overwrite,
            payload,
        )
    }

    fn recover_browser_cookie_import(
        &mut self,
        binding: &crate::transport::room_browser_controller::RoomBrowserImportBinding,
        target_id: &str,
    ) -> Result<(), String> {
        self.ensure_started_without_transparent_restart()?;
        self.backend
            .recover_browser_cookie_import(binding, target_id)
    }

    fn ensure_started_without_transparent_restart(&mut self) -> Result<(), String> {
        if self.recovery_pending {
            return Err(CONTROLLER_RESTARTED_BEFORE_OPERATION.to_string());
        }
        let generation = self.snapshot.runtime_generation;
        self.ensure_started()?;
        if self.snapshot.runtime_generation != generation || self.recovery_pending {
            return Err(CONTROLLER_RESTARTED_BEFORE_OPERATION.to_string());
        }
        Ok(())
    }

    fn start(&mut self) -> Result<(), String> {
        self.snapshot.state = BrowserControllerProcessState::Starting;
        match self.backend.start() {
            Ok(health) if health.state == BrowserControllerProcessState::Ready => {
                self.apply_health(health);
                Ok(())
            }
            Ok(health) => {
                let state = health.state;
                self.apply_health(health);
                self.snapshot.state = BrowserControllerProcessState::Failed;
                Err(format!(
                    "browser controller startup ended in {state:?} instead of Ready"
                ))
            }
            Err(error) => {
                self.snapshot.state = BrowserControllerProcessState::Failed;
                self.snapshot.process_id = None;
                self.snapshot.diagnostic_code = Some("start_failed".to_string());
                Err(error)
            }
        }
    }

    fn restart(&mut self) -> Result<(), String> {
        self.backend.stop()?;
        self.snapshot.runtime_generation = self.snapshot.runtime_generation.saturating_add(1);
        self.snapshot.restart_count = self.snapshot.restart_count.saturating_add(1);
        self.recovery_pending = true;
        self.reconciled_viewport = None;
        self.snapshot.process_id = None;
        self.start()
    }

    fn apply_health(&mut self, health: BrowserControllerProcessHealth) {
        self.snapshot.state = health.state;
        self.snapshot.process_id = health.process_id;
        self.snapshot.diagnostic_code = health.diagnostic_code;
    }

    #[cfg(test)]
    fn backend(&self) -> &B {
        &self.backend
    }
}

#[cfg(test)]
mod tests {
    use super::{
        display_packets, frame_channels_unavailable, open_frame_channel,
        with_native_display_diagnostic,
    };
    use std::sync::Arc;

    // The startup decision for any host: a refused channel is reported (non-Linux hosts get the
    // same path through `DirectFrames::listen`'s own refusal), a missing packet root is not.
    #[test]
    fn a_refused_frame_channel_is_reported_and_none_is_expected_without_packets() {
        let packets = Arc::new(display_packets::DisplayPackets::create().unwrap());
        let (frames, unavailable) = open_frame_channel(Some(&packets), |_| {
            Err("MP-11: native frame channel needs Linux peer credentials".into())
        });
        assert!(frames.is_none() && unavailable.is_some());
        assert_eq!(frame_channels_unavailable(), 1);
        drop(unavailable);
        assert_eq!(
            frame_channels_unavailable(),
            0,
            "the count ends with the controller"
        );
        let (frames, unavailable) = open_frame_channel(None, |_| unreachable!());
        assert!(frames.is_none() && unavailable.is_none());
    }

    #[test]
    fn a_controller_without_the_frame_channel_reports_it_in_health() {
        let ready = |code: Option<&str>| BrowserControllerProcessHealth {
            state: BrowserControllerProcessState::Ready,
            process_id: Some(7),
            diagnostic_code: code.map(str::to_owned),
        };
        assert_eq!(
            with_native_display_diagnostic(ready(None), false, true)
                .diagnostic_code
                .as_deref(),
            Some("native_frame_channel_unavailable")
        );
        assert_eq!(
            with_native_display_diagnostic(ready(None), false, false).diagnostic_code,
            None
        );
        assert_eq!(
            with_native_display_diagnostic(ready(Some("own")), true, true)
                .diagnostic_code
                .as_deref(),
            Some("own")
        );
    }

    #[test]
    fn a_controller_without_its_native_codec_reports_it_before_the_frame_channel() {
        let ready = || BrowserControllerProcessHealth {
            state: BrowserControllerProcessState::Ready,
            process_id: Some(7),
            diagnostic_code: None,
        };
        assert_eq!(
            with_native_display_diagnostic(ready(), true, true)
                .diagnostic_code
                .as_deref(),
            Some("native_codec_unavailable")
        );
        assert_eq!(
            with_native_display_diagnostic(ready(), true, false)
                .diagnostic_code
                .as_deref(),
            Some("native_codec_unavailable")
        );
    }

    // MP-08/MP-10/MP-11: safe host causes must survive the Rust RPC boundary.
    #[test]
    fn browser_host_specific_reason_survives_rpc_reply() {
        for reason in [
            "browser_cdp_timeout Page.captureScreenshot",
            "mirror_subscription_retired",
        ] {
            let message = format!("MD-2: browser operation failed: Error {reason}");
            let response: super::BrowserControllerRpcResponse = serde_json::from_value(serde_json::json!({
                "id": 1, "ok": false, "error": {"code": "kernel_browser_failed", "message": message}
            })).unwrap();
            let error = response
                .into_result::<serde_json::Value>("host.browser")
                .unwrap_err();
            assert!(error.contains(&message));
            assert!(error.contains("failed with kernel_browser_failed:"));
        }
    }
    // MP-08/MP-10/MP-11: controller seeds live only as long as their Room lease.
    #[test]
    fn releasing_room_drops_its_scrub_values_without_dropping_other_rooms() {
        let store = super::BrowserControllerProcessStore::new(
            "true",
            vec![],
            std::time::Duration::from_secs(1),
        );
        store
            .protect_observation_values(
                "deleted",
                vec![zeroize::Zeroizing::new("synthetic-deleted".into())],
            )
            .unwrap();
        store
            .protect_observation_values(
                "retained",
                vec![zeroize::Zeroizing::new("synthetic-retained".into())],
            )
            .unwrap();
        store.release("deleted").unwrap();
        let ownership = store.ownership.as_ref().unwrap().lock().unwrap();
        assert!(!ownership
            .supervisor
            .backend
            .protected_values
            .contains_key("deleted"));
        assert_eq!(
            ownership.supervisor.backend.protected_values["retained"].len(),
            1
        );
    }

    use std::collections::VecDeque;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use super::{
        BrowserControllerBrowserSnapshot, BrowserControllerProcessBackend,
        BrowserControllerProcessHealth, BrowserControllerProcessState,
        BrowserControllerProcessStdioBackend, BrowserControllerProcessStore,
        BrowserControllerProcessSupervisor, CONTROLLER_RESTARTED_BEFORE_OPERATION,
    };
    use crate::runtime::browser_controller_action::{BrowserDialogAction, BrowserLocatorAction};
    use crate::session::CanonicalViewport;

    const HEALTHY_TEST_CONTROLLER_TIMEOUT: Duration = Duration::from_secs(5);

    #[derive(Default)]
    struct FakeBackend {
        health: VecDeque<Result<BrowserControllerProcessHealth, String>>,
        starts: VecDeque<Result<BrowserControllerProcessHealth, String>>,
        start_count: usize,
        stop_count: usize,
    }

    impl BrowserControllerProcessBackend for FakeBackend {
        fn health(&mut self) -> Result<BrowserControllerProcessHealth, String> {
            self.health
                .pop_front()
                .expect("test must provide a health result")
        }

        fn start(&mut self) -> Result<BrowserControllerProcessHealth, String> {
            self.start_count += 1;
            self.starts
                .pop_front()
                .expect("test must provide a start result")
        }

        fn stop(&mut self) -> Result<(), String> {
            self.stop_count += 1;
            Ok(())
        }
    }

    fn health(
        state: BrowserControllerProcessState,
        process_id: Option<u32>,
    ) -> BrowserControllerProcessHealth {
        BrowserControllerProcessHealth {
            state,
            process_id,
            diagnostic_code: None,
        }
    }

    #[test]
    fn ensure_started_launches_a_stopped_controller() {
        let mut backend = FakeBackend::default();
        backend
            .health
            .push_back(Ok(health(BrowserControllerProcessState::Stopped, None)));
        backend
            .starts
            .push_back(Ok(health(BrowserControllerProcessState::Ready, Some(41))));
        let mut supervisor = BrowserControllerProcessSupervisor::new(backend);

        let snapshot = supervisor.ensure_started().expect("controller starts");

        assert_eq!(snapshot.state, BrowserControllerProcessState::Ready);
        assert_eq!(snapshot.process_id, Some(41));
        assert_eq!(snapshot.runtime_generation, 1);
        assert_eq!(snapshot.restart_count, 0);
        assert_eq!(supervisor.backend().start_count, 1);
        assert_eq!(supervisor.backend().stop_count, 0);
    }

    #[test]
    fn ensure_started_reuses_a_healthy_controller() {
        let mut backend = FakeBackend::default();
        backend
            .health
            .push_back(Ok(health(BrowserControllerProcessState::Ready, Some(42))));
        let mut supervisor = BrowserControllerProcessSupervisor::new(backend);

        let snapshot = supervisor.ensure_started().expect("controller is reused");

        assert_eq!(snapshot.process_id, Some(42));
        assert_eq!(snapshot.runtime_generation, 1);
        assert_eq!(supervisor.backend().start_count, 0);
        assert_eq!(supervisor.backend().stop_count, 0);
    }

    #[test]
    fn ensure_started_restarts_an_unhealthy_controller() {
        let mut backend = FakeBackend::default();
        backend.health.push_back(Ok(BrowserControllerProcessHealth {
            state: BrowserControllerProcessState::Unhealthy,
            process_id: Some(43),
            diagnostic_code: Some("health_timeout".to_string()),
        }));
        backend
            .starts
            .push_back(Ok(health(BrowserControllerProcessState::Ready, Some(44))));
        let mut supervisor = BrowserControllerProcessSupervisor::new(backend);

        let snapshot = supervisor.ensure_started().expect("controller restarts");

        assert_eq!(snapshot.process_id, Some(44));
        assert_eq!(snapshot.runtime_generation, 2);
        assert_eq!(snapshot.restart_count, 1);
        assert_eq!(supervisor.backend().start_count, 1);
        assert_eq!(supervisor.backend().stop_count, 1);
    }

    #[test]
    fn mutation_does_not_run_after_an_implicit_controller_restart() {
        let mut backend = FakeBackend::default();
        backend.health.push_back(Ok(BrowserControllerProcessHealth {
            state: BrowserControllerProcessState::Unhealthy,
            process_id: Some(43),
            diagnostic_code: Some("health_timeout".to_string()),
        }));
        backend
            .starts
            .push_back(Ok(health(BrowserControllerProcessState::Ready, Some(44))));
        let mut supervisor = BrowserControllerProcessSupervisor::new(backend);

        let error = supervisor
            .perform_browser_action(
                "target-a",
                "loader-a",
                "backend:103",
                &BrowserLocatorAction::Click,
                1_000,
            )
            .expect_err("mutation must wait for recovery reconciliation");

        assert_eq!(
            error,
            "browser controller restarted before the operation; reconcile and retry with fresh references"
        );
        assert_eq!(supervisor.snapshot().runtime_generation, 2);
        assert_eq!(supervisor.snapshot().restart_count, 1);

        let repeated_error = supervisor
            .perform_browser_action(
                "target-a",
                "loader-a",
                "backend:103",
                &BrowserLocatorAction::Click,
                1_000,
            )
            .expect_err("the restarted controller stays fenced until reconciliation");

        assert_eq!(repeated_error, error);
        assert_eq!(supervisor.backend().start_count, 1);
        assert_eq!(supervisor.backend().stop_count, 1);
    }

    #[test]
    fn mutation_does_not_run_when_a_ready_controller_disappears() {
        let mut backend = FakeBackend::default();
        backend
            .health
            .push_back(Ok(health(BrowserControllerProcessState::Stopped, None)));
        backend
            .starts
            .push_back(Ok(health(BrowserControllerProcessState::Ready, Some(43))));
        backend
            .health
            .push_back(Ok(health(BrowserControllerProcessState::Stopped, None)));
        backend
            .starts
            .push_back(Ok(health(BrowserControllerProcessState::Ready, Some(44))));
        let mut supervisor = BrowserControllerProcessSupervisor::new(backend);
        supervisor.ensure_started().expect("controller starts");

        let error = supervisor
            .perform_browser_action(
                "target-a",
                "loader-a",
                "backend:103",
                &BrowserLocatorAction::Click,
                1_000,
            )
            .expect_err("a disappeared ready controller requires reconciliation");

        assert_eq!(error, CONTROLLER_RESTARTED_BEFORE_OPERATION);
        assert_eq!(supervisor.snapshot().runtime_generation, 2);
        assert_eq!(supervisor.snapshot().restart_count, 1);
        assert_eq!(supervisor.backend().start_count, 2);
        assert_eq!(supervisor.backend().stop_count, 1);
    }

    #[test]
    fn failed_start_is_reported_without_claiming_ready() {
        let mut backend = FakeBackend::default();
        backend
            .health
            .push_back(Ok(health(BrowserControllerProcessState::Stopped, None)));
        backend
            .starts
            .push_back(Err("controller did not become healthy".to_string()));
        let mut supervisor = BrowserControllerProcessSupervisor::new(backend);

        let error = supervisor.ensure_started().expect_err("startup must fail");

        assert_eq!(error, "controller did not become healthy");
        assert_eq!(
            supervisor.snapshot().state,
            BrowserControllerProcessState::Failed
        );
        assert_eq!(supervisor.snapshot().runtime_generation, 1);
    }

    #[test]
    fn stop_is_idempotent_and_does_not_advance_generation() {
        let mut backend = FakeBackend::default();
        backend
            .health
            .push_back(Ok(health(BrowserControllerProcessState::Ready, Some(45))));
        let mut supervisor = BrowserControllerProcessSupervisor::new(backend);
        supervisor.ensure_started().expect("controller is running");

        supervisor.stop().expect("first stop succeeds");
        supervisor.stop().expect("second stop succeeds");

        assert_eq!(
            supervisor.snapshot().state,
            BrowserControllerProcessState::Stopped
        );
        assert_eq!(supervisor.snapshot().runtime_generation, 1);
        assert_eq!(supervisor.backend().stop_count, 1);
    }

    #[test]
    fn physical_browser_binding_survives_release_and_shutdown() {
        let tool = TestTool::new(responsive_controller_script());
        let store = BrowserControllerProcessStore::new(
            tool.path(),
            Vec::new(),
            HEALTHY_TEST_CONTROLLER_TIMEOUT,
        );
        assert!(store.acquire(" ").is_err());
        let first = store.acquire("room-1").unwrap().unwrap();
        assert_eq!(
            store.acquire("room-1").unwrap().unwrap().process_id,
            first.process_id
        );
        assert!(store.acquire("room-2").is_err());
        assert_eq!(
            store.release("room-2").unwrap().unwrap().process_id,
            first.process_id
        );
        assert_eq!(
            store.release("room-1").unwrap().unwrap().state,
            BrowserControllerProcessState::Stopped
        );
        assert!(store.acquire("room-2").is_err());
        store.acquire("room-1").expect("owner restarts");
        store.shutdown().expect("controller shuts down");
        assert!(store.acquire("room-2").is_err());
        store
            .acquire("room-1")
            .expect("shutdown retains owner binding");
        store.shutdown().expect("clean up controller");
    }

    #[test]
    fn concurrent_rooms_admit_only_one_physical_browser_owner() {
        let tool = TestTool::new(responsive_controller_script());
        let store = BrowserControllerProcessStore::new(
            tool.path(),
            Vec::new(),
            HEALTHY_TEST_CONTROLLER_TIMEOUT,
        );
        let barrier = std::sync::Barrier::new(2);
        let (first, second) = std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                barrier.wait();
                store.acquire("room-1")
            });
            let second = scope.spawn(|| {
                barrier.wait();
                store.acquire("room-2")
            });
            (first.join().unwrap(), second.join().unwrap())
        });
        assert_ne!(
            first.is_ok(),
            second.is_ok(),
            "exactly one Room must be admitted"
        );
        let (owner, rejected, snapshot) = match (first, second) {
            (Ok(Some(snapshot)), Err(_)) => ("room-1", "room-2", snapshot),
            (Err(_), Ok(Some(snapshot))) => ("room-2", "room-1", snapshot),
            results => panic!("unexpected admission results: {results:?}"),
        };
        store
            .release(rejected)
            .expect("rejected Room release is harmless");
        assert_eq!(
            store.acquire(owner).unwrap().unwrap().process_id,
            snapshot.process_id
        );
        store.shutdown().expect("clean up controller");
    }

    #[test]
    fn failed_controller_start_keeps_the_physical_browser_owner() {
        let tool = TestTool::new("#!/bin/sh\nexit 1\n");
        let store = BrowserControllerProcessStore::new(
            tool.path(),
            Vec::new(),
            HEALTHY_TEST_CONTROLLER_TIMEOUT,
        );
        assert!(store.acquire("room-1").is_err());
        assert_eq!(
            store.acquire("room-2").unwrap_err(),
            "browser controller is bound to another Room"
        );
        assert_eq!(
            store.release("room-1").unwrap().unwrap().state,
            BrowserControllerProcessState::Stopped
        );
        assert_eq!(
            store.acquire("room-2").unwrap_err(),
            "browser controller is bound to another Room"
        );
        store.shutdown().expect("clean up failed controller");
    }

    pub struct TestTool {
        pub root: PathBuf,
        path: PathBuf,
    }

    impl TestTool {
        pub fn new(script: &str) -> Self {
            static SEQUENCE: AtomicU64 = AtomicU64::new(0);
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock")
                .as_nanos();
            let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "chariox-browser-controller-process-{}-{nonce}-{sequence}",
                std::process::id()
            ));
            fs::create_dir_all(&root).expect("create test tool root");
            let source = root.join("controller-tool.source");
            fs::write(&source, script).expect("write test tool source");
            // Install the executable from a child process: a writable fd held
            // by this multi-threaded test process could leak into another
            // test's fork and make exec fail with ETXTBSY.
            let path = root.join("controller-tool.sh");
            let installed = crate::process_spawn::command("install")
                .args(["-m", "700"])
                .arg(&source)
                .arg(&path)
                .status()
                .expect("run install for test tool");
            assert!(installed.success(), "install test tool: {installed}");
            Self { root, path }
        }

        pub fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TestTool {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn responsive_controller_script() -> &'static str {
        "#!/bin/sh\nset -eu\nwhile IFS= read -r request; do\n  id=${request#*:}\n  id=${id%%,*}\n  case \"$request\" in\n    *'\"method\":\"health\"'*) printf '{\"id\":%s,\"ok\":true,\"result\":{\"state\":\"ready\",\"process_id\":%s,\"diagnostic_code\":null}}\\n' \"$id\" \"$$\" ;;\n    *'\"method\":\"shutdown\"'*) printf '{\"id\":%s,\"ok\":true,\"result\":{\"state\":\"stopped\",\"process_id\":null,\"diagnostic_code\":null}}\\n' \"$id\"; exit 0 ;;\n  esac\ndone\n"
    }

    #[test]
    fn stdio_backend_starts_reports_health_and_stops() {
        let tool = TestTool::new(responsive_controller_script());
        let mut backend = BrowserControllerProcessStdioBackend::new(
            tool.path(),
            Vec::new(),
            HEALTHY_TEST_CONTROLLER_TIMEOUT,
        );

        assert_eq!(
            backend.health().expect("stopped health").state,
            BrowserControllerProcessState::Stopped
        );
        let started = backend.start().expect("controller starts");
        let health = backend.health().expect("health response parses");

        assert_eq!(started.state, BrowserControllerProcessState::Ready);
        assert_eq!(health.state, BrowserControllerProcessState::Ready);
        assert_eq!(health.process_id, started.process_id);
        assert_eq!(health.diagnostic_code, None);
        backend.stop().expect("controller stops");
        assert_eq!(
            backend.health().expect("stopped health").state,
            BrowserControllerProcessState::Stopped
        );
    }

    #[test]
    fn stdio_backend_skips_a_stale_response_before_the_matching_reply() {
        let tool = TestTool::new(
            "#!/bin/sh\nset -eu\nwhile IFS= read -r request; do\n  id=${request#*:}\n  id=${id%%,*}\n  case \"$request\" in\n    *'\"method\":\"health\"'*) printf '{\"id\":0,\"ok\":true,\"result\":{\"state\":\"ready\",\"process_id\":%s,\"diagnostic_code\":null}}\\n' \"$$\"; printf '{\"id\":%s,\"ok\":true,\"result\":{\"state\":\"ready\",\"process_id\":%s,\"diagnostic_code\":null}}\\n' \"$id\" \"$$\" ;;\n    *'\"method\":\"shutdown\"'*) printf '{\"id\":%s,\"ok\":true,\"result\":{\"state\":\"stopped\",\"process_id\":null,\"diagnostic_code\":null}}\\n' \"$id\"; exit 0 ;;\n  esac\ndone\n",
        );
        let mut backend = BrowserControllerProcessStdioBackend::new(
            tool.path(),
            Vec::new(),
            HEALTHY_TEST_CONTROLLER_TIMEOUT,
        );

        let started = backend
            .start()
            .expect("a stale response should not mask the matching health reply");

        assert_eq!(started.state, BrowserControllerProcessState::Ready);
        backend.stop().expect("controller stops");
    }

    #[test]
    fn room_lease_reconciles_browser_tabs_and_canonical_viewport_over_stdio() {
        let tool = TestTool::new(
            "#!/bin/sh\nset -eu\nwhile IFS= read -r request; do\n  id=${request#*:}\n  id=${id%%,*}\n  case \"$request\" in\n    *'\"method\":\"health\"'*) printf '{\"id\":%s,\"ok\":true,\"result\":{\"state\":\"ready\",\"process_id\":%s,\"diagnostic_code\":null}}\\n' \"$id\" \"$$\" ;;\n    *'\"method\":\"browser.reconcile\"'*) printf '{\"id\":%s,\"ok\":true,\"result\":{\"browser_generation\":1,\"tabs\":[{\"target_id\":\"target-a\",\"document_id\":\"loader-a\",\"url\":\"https://a.test\",\"title\":\"A\"}],\"focused_target_id\":\"target-a\",\"resource_inventory\":{\"browser_ids\":[\"browser-pid-41\"],\"profile_ids\":[\"profile-sha256-41\"]},\"viewport\":{\"css_width\":1280,\"css_height\":720,\"device_scale_factor\":1,\"desktop_pixel_width\":1280,\"desktop_pixel_height\":720}}}\\n' \"$id\" ;;\n    *'\"method\":\"shutdown\"'*) printf '{\"id\":%s,\"ok\":true,\"result\":{\"state\":\"stopped\",\"process_id\":null,\"diagnostic_code\":null}}\\n' \"$id\"; exit 0 ;;\n  esac\ndone\n",
        );
        let store = BrowserControllerProcessStore::new(
            tool.path(),
            Vec::new(),
            HEALTHY_TEST_CONTROLLER_TIMEOUT,
        );
        let viewport = CanonicalViewport::new(1280, 720, 1, 1280, 720).unwrap();

        assert!(store.reconcile_browser("room-1", &viewport, false).is_err());
        store.acquire("room-1").expect("Room acquires controller");
        let reconciliation = store
            .reconcile_browser("room-1", &viewport, false)
            .expect("browser reconciles")
            .expect("controller is enabled");

        assert_eq!(
            reconciliation.process.state,
            BrowserControllerProcessState::Ready
        );
        assert_eq!(reconciliation.browser.browser_generation, 1);
        assert_eq!(reconciliation.browser.tabs[0].target_id, "target-a");
        assert_eq!(
            reconciliation.browser.focused_target_id.as_deref(),
            Some("target-a")
        );
        store.release("room-1").expect("Room releases controller");
    }

    #[test]
    fn worker_resource_inventory_rejects_zero_duplicate_and_multiple_observations() {
        let viewport = CanonicalViewport::new(1280, 720, 1, 1280, 720).unwrap();
        for (browser_ids, profile_ids) in [
            (vec![], vec!["profile-sha256-41"]),
            (
                vec!["browser-pid-41", "browser-pid-41"],
                vec!["profile-sha256-41", "profile-sha256-41"],
            ),
            (
                vec!["browser-pid-41", "browser-pid-42"],
                vec!["profile-sha256-41", "profile-sha256-42"],
            ),
        ] {
            let snapshot: BrowserControllerBrowserSnapshot =
                serde_json::from_value(serde_json::json!({
                    "browser_generation": 1,
                    "event_cursor": 1,
                    "tabs": [],
                    "focused_target_id": null,
                    "resource_inventory": {
                        "browser_ids": browser_ids,
                        "profile_ids": profile_ids,
                    },
                    "viewport": {
                        "css_width": 1280,
                        "css_height": 720,
                        "device_scale_factor": 1,
                        "desktop_pixel_width": 1280,
                        "desktop_pixel_height": 720,
                    },
                }))
                .expect("resource inventory response shape parses");
            assert!(snapshot.validate(&viewport).is_err());
        }
    }

    #[test]
    fn room_snapshot_reads_overlap_and_match_out_of_order_responses() {
        // Neither snapshot can finish until the controller receives both.
        // Reply in reverse order to catch a shared response receiver as well
        // as an ownership lock held across the first RPC.
        let tool = TestTool::new(
            r#"#!/bin/sh
set -eu
first_id=
snapshot() {
  printf '{"id":%s,"ok":true,"result":{"browser_generation":1,"target_id":"%s","document_id":"loader-a","snapshot_revision":1,"accessibility_nodes":[],"dom_nodes":[]}}\n' "$1" "$2"
}
while IFS= read -r request; do
  id=${request#*:}
  id=${id%%,*}
  case "$request" in
    *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
    *'"method":"browser.snapshot"'*)
      if [ -z "$first_id" ]; then
        first_id=$id
        touch "$1"
      else
        snapshot "$id" target-second
        snapshot "$first_id" target-first
      fi ;;
    *'"method":"shutdown"'*) printf '{"id":%s,"ok":true,"result":{}}\n' "$id"; exit 0 ;;
  esac
done
"#,
        );
        let started = tool.root.join("first-snapshot-started");
        let store = BrowserControllerProcessStore::new(
            tool.path(),
            vec![started.display().to_string()],
            Duration::from_secs(3),
        );
        store.acquire("room-1").expect("acquire controller");
        let first_store = store.clone();
        let first = std::thread::spawn(move || {
            first_store.capture_browser_snapshot("room-1", "target-first", "loader-a")
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !started.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(started.exists(), "first snapshot must reach the controller");
        let second_store = store.clone();
        let second = std::thread::spawn(move || {
            second_store.capture_browser_snapshot("room-1", "target-second", "loader-a")
        });
        let first = first.join().expect("first reader joins");
        let second = second.join().expect("second reader joins");
        store.release("room-1").expect("release controller");
        assert_eq!(
            first
                .expect("first snapshot must overlap")
                .unwrap()
                .target_id,
            "target-first"
        );
        assert_eq!(
            second
                .expect("second response must match")
                .unwrap()
                .target_id,
            "target-second"
        );
    }

    #[test]
    fn room_lease_captures_a_document_bound_structured_snapshot_over_stdio() {
        let tool = TestTool::new(
            "#!/bin/sh\nset -eu\nwhile IFS= read -r request; do\n  id=${request#*:}\n  id=${id%%,*}\n  case \"$request\" in\n    *'\"method\":\"health\"'*) printf '{\"id\":%s,\"ok\":true,\"result\":{\"state\":\"ready\",\"process_id\":%s,\"diagnostic_code\":null}}\\n' \"$id\" \"$$\" ;;\n    *'\"method\":\"browser.snapshot\"'*) printf '{\"id\":%s,\"ok\":true,\"result\":{\"browser_generation\":1,\"target_id\":\"target-a\",\"document_id\":\"loader-a\",\"snapshot_revision\":1,\"accessibility_nodes\":[{\"node_ref\":\"backend:103\",\"parent_ref\":null,\"child_refs\":[],\"role\":\"button\",\"name\":\"Save\",\"description\":\"\",\"value\":\"\",\"ignored\":false,\"disabled\":false,\"focused\":true}],\"dom_documents\":[{\"document_index\":0,\"url\":\"https://a.test\",\"owner_node_ref\":null}],\"dom_nodes\":[{\"node_ref\":\"backend:103\",\"parent_ref\":\"backend:102\",\"document_index\":0,\"node_type\":1,\"node_name\":\"BUTTON\",\"text\":\"\",\"attributes\":{\"id\":\"save\"},\"bounds\":{\"x\":10,\"y\":20,\"width\":100,\"height\":30}}]}}\\n' \"$id\" ;;\n    *'\"method\":\"shutdown\"'*) printf '{\"id\":%s,\"ok\":true,\"result\":{\"state\":\"stopped\",\"process_id\":null,\"diagnostic_code\":null}}\\n' \"$id\"; exit 0 ;;\n  esac\ndone\n",
        );
        let store = BrowserControllerProcessStore::new(
            tool.path(),
            Vec::new(),
            HEALTHY_TEST_CONTROLLER_TIMEOUT,
        );
        store.acquire("room-1").expect("Room acquires controller");

        let snapshot = store
            .capture_browser_snapshot("room-1", "target-a", "loader-a")
            .expect("structured snapshot succeeds")
            .expect("controller is enabled");

        assert_eq!(snapshot.browser_generation, 1);
        assert_eq!(snapshot.snapshot_revision, 1);
        assert_eq!(snapshot.accessibility_nodes[0].node_ref, "backend:103");
        assert_eq!(snapshot.dom_documents[0].document_index, 0);
        assert_eq!(snapshot.dom_nodes[0].attributes["id"], "save");
        store.release("room-1").expect("Room releases controller");
    }

    #[test]
    fn room_lease_performs_a_bounded_locator_action_over_stdio() {
        let tool = TestTool::new(
            "#!/bin/sh\nset -eu\nwhile IFS= read -r request; do\n  id=${request#*:}\n  id=${id%%,*}\n  case \"$request\" in\n    *'\"method\":\"health\"'*) printf '{\"id\":%s,\"ok\":true,\"result\":{\"state\":\"ready\",\"process_id\":%s,\"diagnostic_code\":null}}\\n' \"$id\" \"$$\" ;;\n    *'\"method\":\"browser.action\"'*) printf '{\"id\":%s,\"ok\":true,\"result\":{\"browser_generation\":1,\"target_id\":\"target-a\",\"document_id\":\"loader-a\",\"action_kind\":\"click\",\"dialog_opened\":true,\"attempts\":2,\"elapsed_ms\":50}}\\n' \"$id\" ;;\n    *'\"method\":\"browser.dialog\"'*) printf '{\"id\":%s,\"ok\":true,\"result\":{\"browser_generation\":1,\"target_id\":\"target-a\",\"document_id\":\"loader-a\",\"action\":\"dismiss\"}}\\n' \"$id\" ;;\n    *'\"method\":\"shutdown\"'*) printf '{\"id\":%s,\"ok\":true,\"result\":{\"state\":\"stopped\",\"process_id\":null,\"diagnostic_code\":null}}\\n' \"$id\"; exit 0 ;;\n  esac\ndone\n",
        );
        let store = BrowserControllerProcessStore::new(
            tool.path(),
            Vec::new(),
            HEALTHY_TEST_CONTROLLER_TIMEOUT,
        );
        store.acquire("room-1").expect("Room acquires controller");

        let result = store
            .perform_browser_action(
                "room-1",
                "target-a",
                "loader-a",
                "backend:103",
                &BrowserLocatorAction::Click,
                500,
            )
            .expect("locator action succeeds")
            .expect("controller is enabled");

        assert_eq!(result.action_kind, "click");
        assert!(result.dialog_opened);
        assert_eq!(result.attempts, 2);
        assert_eq!(result.elapsed_ms, 50);
        let dialog = store
            .handle_browser_dialog(
                "room-1",
                "target-a",
                "loader-a",
                &BrowserDialogAction::Dismiss,
            )
            .expect("dialog action succeeds")
            .expect("controller is enabled");
        assert_eq!(dialog.action, "dismiss");
        store.release("room-1").expect("Room releases controller");
    }

    #[test]
    fn stdio_supervisor_restarts_a_crashed_controller_with_a_new_process() {
        let tool = TestTool::new(responsive_controller_script());
        let backend = BrowserControllerProcessStdioBackend::new(
            tool.path(),
            Vec::new(),
            HEALTHY_TEST_CONTROLLER_TIMEOUT,
        );
        let mut supervisor = BrowserControllerProcessSupervisor::new(backend);
        let first = supervisor
            .ensure_started()
            .expect("first controller starts")
            .clone();
        let first_process_id = first.process_id.expect("first process id");

        assert!(first_process_id > 1 && first_process_id <= i32::MAX as u32);
        let kill_result = unsafe { libc::kill(first_process_id as i32, libc::SIGKILL) };
        assert_eq!(kill_result, 0, "test controller should be killable");
        let restarted = supervisor
            .ensure_started()
            .expect("crashed controller restarts")
            .clone();

        assert_eq!(restarted.state, BrowserControllerProcessState::Ready);
        assert_ne!(restarted.process_id, Some(first_process_id));
        assert_eq!(restarted.runtime_generation, 2);
        assert_eq!(restarted.restart_count, 1);
        supervisor.stop().expect("restarted controller stops");
    }

    #[test]
    fn a_controller_that_dies_on_its_own_logs_its_exit_code_or_signal() {
        let logs = crate::logging::capture::start();
        let exit_after_health = "#!/bin/sh\nIFS= read -r request\nid=${request#*:}\nid=${id%%,*}\nprintf '{\"id\":%s,\"ok\":true,\"result\":{\"state\":\"ready\",\"process_id\":%s,\"diagnostic_code\":null}}\\n' \"$id\" \"$$\"\nIFS= read -r request\nexit 3\n";
        for (script, kill, expected) in [
            (exit_after_health, false, ["\"code\":3", "\"signal\":null"]),
            (
                responsive_controller_script(),
                true,
                ["\"code\":null", "\"signal\":9"],
            ),
        ] {
            let tool = TestTool::new(script);
            let mut backend = BrowserControllerProcessStdioBackend::new(
                tool.path(),
                Vec::new(),
                HEALTHY_TEST_CONTROLLER_TIMEOUT,
            );
            let process_id = backend
                .start()
                .expect("controller starts")
                .process_id
                .expect("process id");
            if kill {
                assert_eq!(unsafe { libc::kill(process_id as i32, libc::SIGKILL) }, 0);
            }
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while backend.health().map(|health| health.state)
                != Ok(BrowserControllerProcessState::Unhealthy)
            {
                assert!(std::time::Instant::now() < deadline, "the exit is seen");
                std::thread::sleep(Duration::from_millis(20));
            }
            let exited = logs
                .records()
                .into_iter()
                .find(|record| {
                    record.contains("browser controller exited on its own")
                        && record.contains(&format!("\"process_id\":{process_id}"))
                })
                .expect("the exit is logged");
            assert!(
                expected.iter().all(|field| exited.contains(field)),
                "{exited}"
            );
        }
    }

    #[test]
    fn stdio_backend_reports_early_exit_without_claiming_ready() {
        // MP-08/MP-10: exit after consuming health so the fixture exercises
        // response EOF, rather than racing the request write with a broken pipe.
        let tool = TestTool::new("#!/bin/sh\nIFS= read -r request\nexit 9\n");
        let mut backend = BrowserControllerProcessStdioBackend::new(
            tool.path(),
            Vec::new(),
            HEALTHY_TEST_CONTROLLER_TIMEOUT,
        );

        let error = backend.start().expect_err("early exit must fail");

        assert!(
            error.contains("exited during `health`"),
            "unexpected early-exit diagnostic: {error}"
        );
    }

    #[test]
    fn stdio_backend_rejects_a_process_identity_mismatch_and_reaps_the_child() {
        let tool = TestTool::new(
            "#!/bin/sh\nset -eu\nIFS= read -r request\nid=${request#*:}\nid=${id%%,*}\nprintf '{\"id\":%s,\"ok\":true,\"result\":{\"state\":\"ready\",\"process_id\":1,\"diagnostic_code\":null}}\\n' \"$id\"\nexec sleep 30\n",
        );
        let mut backend = BrowserControllerProcessStdioBackend::new(
            tool.path(),
            Vec::new(),
            HEALTHY_TEST_CONTROLLER_TIMEOUT,
        );

        let error = backend.start().expect_err("foreign process id must fail");

        assert!(error.contains("expected"));
        assert_eq!(
            backend
                .health()
                .expect("mismatched controller was reaped")
                .state,
            BrowserControllerProcessState::Stopped
        );
    }

    #[test]
    fn stdio_backend_kills_a_controller_that_does_not_answer_health() {
        let tool = TestTool::new("#!/bin/sh\nexec sleep 30\n");
        let mut backend = BrowserControllerProcessStdioBackend::new(
            tool.path(),
            Vec::new(),
            Duration::from_millis(25),
        );

        let started = std::time::Instant::now();
        let error = backend.start().expect_err("health request must time out");

        assert!(error.contains("timed out"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(
            backend
                .health()
                .expect("timed out process was reaped")
                .state,
            BrowserControllerProcessState::Stopped
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn md4_stop_retains_descendant_ownership_after_controller_exit() {
        fn alive(pid: u32) -> bool {
            fs::read_to_string(format!("/proc/{pid}/stat"))
                .ok()
                .is_some_and(|s| {
                    // A killed process goes Z (zombie), then X (dead) when its
                    // parent reaps it; both are gone, so liveness cannot flicker.
                    s.rsplit_once(')')
                        .is_some_and(|(_, tail)| !tail.trim_start().starts_with(['Z', 'X']))
                })
        }
        for crash in [true, false] {
            let tool = TestTool::new(
                r#"#!/bin/sh
set -eu
sleep 30 &
printf '%s' "$!" > "$0.survivor"
while IFS= read -r request; do
id=${request#*:}; id=${id%%,*}
case "$request" in
*'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s}}\n' "$id" "$$" ;;
*'"method":"shutdown"'*) printf '{"id":%s,"ok":true,"result":{}}\n' "$id"; exit 0 ;;
esac
done
"#,
            );
            let mut backend = BrowserControllerProcessStdioBackend::new(
                tool.path(),
                Vec::new(),
                Duration::from_millis(250),
            );
            backend.start().unwrap();
            let survivor: u32 = fs::read_to_string(tool.path().with_extension("sh.survivor"))
                .unwrap()
                .parse()
                .unwrap();
            assert!(survivor > 1 && alive(survivor));
            // Retain an independent ownership witness only to clean up a RED run.
            let process = backend.process.as_mut().unwrap();
            process.owned_group.refresh();
            let mut cleanup = super::owned_process_group::OwnedProcessGroup::new(
                process.child.lock().unwrap().id(),
            );
            if crash {
                let mut child = process.child.lock().unwrap();
                assert!(child.id() > 1);
                child.kill().unwrap();
                child.wait().unwrap();
            }
            backend.stop().unwrap(); // No health()/take_exited_process() before Stop.
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while alive(survivor) && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            let leaked = alive(survivor);
            cleanup.signal();
            assert!(!leaked, "MD-4: Stop/shutdown must reap the recorded Chrome survivor (controller crash={crash})");
            backend.start().unwrap();
            backend.stop().unwrap();
        }
    }

    #[test]
    fn stdio_backend_bounds_shutdown_and_kills_the_process_group() {
        let tool = TestTool::new(
            "#!/bin/sh\nset -eu\nIFS= read -r request\nid=${request#*:}\nid=${id%%,*}\nprintf '{\"id\":%s,\"ok\":true,\"result\":{\"state\":\"ready\",\"process_id\":%s,\"diagnostic_code\":null}}\\n' \"$id\" \"$$\"\nIFS= read -r request\nsleep 30 &\nwait\n",
        );
        let mut backend = BrowserControllerProcessStdioBackend::new(
            tool.path(),
            Vec::new(),
            Duration::from_secs(2),
        );
        backend.start().expect("controller starts");

        let started = std::time::Instant::now();
        backend.stop().expect("bounded forced stop succeeds");

        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(
            backend.health().expect("forced process was reaped").state,
            BrowserControllerProcessState::Stopped
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn mp10_host_encoder_environment_crosses_the_real_spawn_boundary() {
        // MP-08/MP-10/MP-11: isolate environment changes in a test subprocess.
        if std::env::var("CHARIOX_TEST_DISPLAY_ENV_CHILD").as_deref() != Ok("1") {
            let name = format!(
                "{}::mp10_host_encoder_environment_crosses_the_real_spawn_boundary",
                module_path!().split_once("::").unwrap().1
            );
            let status = crate::process_spawn::command(std::env::current_exe().unwrap())
                .args(["--exact", &name, "--nocapture"])
                .env("CHARIOX_TEST_DISPLAY_ENV_CHILD", "1")
                .env("CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER", "libopenh264")
                .env(
                    "CHARIOX_BROWSER_DISPLAY_OPENH264_ADAPTER",
                    "/fixture/openh264.so",
                )
                .env(
                    "CHARIOX_BROWSER_DISPLAY_OPENH264",
                    "/fixture/libopenh264.so.8",
                )
                .env("CHARIOX_BROWSER_DISPLAY_LIBYUV", "/fixture/libyuv.so")
                .env("CHARIOX_TEST_CONTROL_SECRET", "synthetic")
                .status()
                .unwrap();
            assert!(
                status.success(),
                "MP-10: host discarded explicit encoder/converter configuration"
            );
            return;
        }
        let tool = TestTool::new(
            r#"#!/bin/sh
set -eu
while IFS= read -r request; do
 id=${request#*:}; id=${id%%,*}
 case "$request" in
 *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s}}\n' "$id" "$$" ;;
 *'"method":"host.browser"'*) printf '{"id":%s,"ok":true,"result":{"encoder":"%s","adapter":"%s","converter":"%s","native_encoder":"%s","control_secret_present":%s}}\n' "$id" "${CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER-}" "${CHARIOX_BROWSER_DISPLAY_OPENH264_ADAPTER-}" "${CHARIOX_BROWSER_DISPLAY_LIBYUV-}" "${CHARIOX_BROWSER_DISPLAY_OPENH264-}" "${CHARIOX_TEST_CONTROL_SECRET+true}" | sed 's/:}/:false}/' ;;
 *'"method":"shutdown"'*) printf '{"id":%s,"ok":true,"result":{}}\n' "$id"; exit 0 ;;
 esac
done
"#,
        );
        let mut backend = BrowserControllerProcessStdioBackend::new(
            tool.path(),
            Vec::new(),
            Duration::from_secs(2),
        )
        .for_host();
        backend.start().unwrap();
        let result = backend.host_request("host.browser", serde_json::json!({"op":"probe"}));
        backend.stop().unwrap();
        assert_eq!(
            result.unwrap(),
            serde_json::json!({
                "encoder":"libopenh264", "adapter":"/fixture/openh264.so",
                "converter":"/fixture/libyuv.so", "native_encoder":"/fixture/libopenh264.so.8", "control_secret_present":false
            })
        );
    }

    #[cfg(unix)]
    fn compile_native_node_stub(dir: &std::path::Path, name: &str, c_source: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let src = dir.join(format!("{name}.c"));
        let bin = dir.join(name);
        std::fs::write(&src, c_source).unwrap();
        let compiler = std::env::var_os("CC").unwrap_or_else(|| std::ffi::OsString::from("cc"));
        let status = std::process::Command::new(compiler)
            .args(["-O0", "-o"])
            .arg(&bin)
            .arg(&src)
            .status()
            .expect("cc must be available to compile native test stub");
        let _ = std::fs::remove_file(&src);
        assert!(status.success(), "cc failed compiling test stub {name}");
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    #[cfg(unix)]
    #[test]
    fn row1127_resolve_browser_controller_node_uses_chariox_node_bin_without_path_and_fails_closed()
    {
        use super::{resolve_browser_controller_node, CONTROLLER_NODE_ENV};
        use std::os::unix::fs::PermissionsExt;
        crate::test_support::isolated_env_test!();

        let dir = crate::test_support::TestTempDir::new("chariox-r1127-node");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let trusted_node = compile_native_node_stub(
            dir.path(),
            "node",
            "#include <stdio.h>\nint main(void){puts(\"v22.0.0\");return 0;}\n",
        );
        let canonical = std::fs::canonicalize(&trusted_node).unwrap();

        // 1. Strip PATH so bare `node` cannot be found; CHARIOX_NODE_BIN must be used directly.
        std::env::remove_var(CONTROLLER_NODE_ENV);
        std::env::set_var("PATH", "");
        std::env::set_var("CHARIOX_NODE_BIN", &trusted_node);
        assert_eq!(resolve_browser_controller_node().unwrap(), canonical);
        let backend = BrowserControllerProcessStdioBackend::from_script(
            dir.path().join("controller.mjs"),
            Duration::from_secs(2),
        );
        assert_eq!(backend.command, canonical);
        assert!(backend.command_error.is_none());

        // 2. Untrusted world-writable CHARIOX_NODE_BIN must fail closed (no PATH fallback).
        let untrusted = dir.path().join("untrusted-node");
        std::fs::write(&untrusted, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&untrusted, std::fs::Permissions::from_mode(0o777)).unwrap();
        std::env::set_var("CHARIOX_NODE_BIN", &untrusted);
        let err = resolve_browser_controller_node().unwrap_err();
        assert!(
            err.contains("CHARIOX_NODE_BIN"),
            "expected CHARIOX_NODE_BIN error, got: {err}"
        );
        let mut failing = BrowserControllerProcessStdioBackend::from_script(
            dir.path().join("controller.mjs"),
            Duration::from_secs(2),
        );
        let spawn_err = failing.spawn().unwrap_err();
        assert!(
            spawn_err.contains("CHARIOX_NODE_BIN"),
            "spawn must fail closed with CHARIOX_NODE_BIN error, got: {spawn_err}"
        );

        // 3. Explicit CHARIOX_BROWSER_CONTROLLER_NODE still takes precedence for test fixtures.
        std::env::set_var(CONTROLLER_NODE_ENV, "/bin/sh");
        assert_eq!(
            resolve_browser_controller_node().unwrap(),
            PathBuf::from("/bin/sh")
        );
    }

    #[cfg(unix)]
    #[test]
    fn row3110_resolve_browser_controller_node_skips_node_20_in_front_of_node_24() {
        use super::{resolve_browser_controller_node, CONTROLLER_NODE_ENV};
        use std::os::unix::fs::PermissionsExt;
        crate::test_support::isolated_env_test!();

        let dir = crate::test_support::TestTempDir::new("chariox-r3110-browser-node");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let script_dir = dir.path().join("bin-script");
        let node20_dir = dir.path().join("bin20");
        let node24_dir = dir.path().join("bin24");
        let home_dir = dir.path().join("home");
        std::fs::create_dir(&script_dir).unwrap();
        std::fs::create_dir(&node20_dir).unwrap();
        std::fs::create_dir(&node24_dir).unwrap();
        std::fs::create_dir(&home_dir).unwrap();
        std::fs::set_permissions(&script_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&node20_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&node24_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&home_dir, std::fs::Permissions::from_mode(0o700)).unwrap();

        let script_node = script_dir.join("node");
        std::fs::write(&script_node, "#!/bin/sh\necho v22.22.1\n").unwrap();
        std::fs::set_permissions(&script_node, std::fs::Permissions::from_mode(0o755)).unwrap();

        let node20 = compile_native_node_stub(
            &node20_dir,
            "node",
            "#include <stdio.h>\nint main(void){puts(\"v20.20.2\");return 0;}\n",
        );
        let node24 = compile_native_node_stub(
            &node24_dir,
            "node",
            "#include <stdio.h>\nint main(void){puts(\"v24.20.0\");return 0;}\n",
        );
        let canonical24 = std::fs::canonicalize(&node24).unwrap();

        std::env::remove_var(CONTROLLER_NODE_ENV);
        std::env::remove_var("CHARIOX_NODE_BIN");
        std::env::set_var("HOME", &home_dir);
        std::env::set_var(
            "PATH",
            std::env::join_paths([&script_dir, &node20_dir, &node24_dir]).unwrap(),
        );
        assert_eq!(
            resolve_browser_controller_node().unwrap(),
            canonical24,
            "browser controller must skip wrapper script and Node 20 and select Node 24"
        );

        // Explicit CHARIOX_NODE_BIN pointing to a wrapper script must fail closed (no fallback).
        std::env::set_var("CHARIOX_NODE_BIN", &script_node);
        let script_err = resolve_browser_controller_node().unwrap_err();
        assert!(
            script_err.contains("CHARIOX_NODE_BIN") && script_err.contains("native executable"),
            "expected CHARIOX_NODE_BIN native executable error, got: {script_err}"
        );

        // Explicit CHARIOX_NODE_BIN pointing to Node 20 must fail closed (never accepted, no fallback).
        std::env::set_var("CHARIOX_NODE_BIN", &node20);
        let explicit_err = resolve_browser_controller_node().unwrap_err();
        assert!(
            explicit_err.contains("CHARIOX_NODE_BIN") && explicit_err.contains("22"),
            "expected CHARIOX_NODE_BIN >= 22 error, got: {explicit_err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn row3110_browser_controller_handles_slow_node_probe_and_recovers_without_restart() {
        use super::{
            BrowserControllerProcessBackend, BrowserControllerProcessStdioBackend,
            CONTROLLER_NODE_ENV,
        };
        use std::os::unix::fs::PermissionsExt;
        crate::test_support::isolated_env_test!();

        let dir = crate::test_support::TestTempDir::new("chariox-r3110-browser-slow-node");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let node20_dir = dir.path().join("bin20");
        let slow_dir = dir.path().join("bin-slow");
        let home_dir = dir.path().join("home");
        for sub in [&node20_dir, &slow_dir, &home_dir] {
            std::fs::create_dir(sub).unwrap();
            std::fs::set_permissions(sub, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::set_permissions(&home_dir, std::fs::Permissions::from_mode(0o700)).unwrap();

        let sleep_marker = dir.path().join("sleep-version");
        let version_log = dir.path().join("version-answered.log");
        let marker_c = sleep_marker
            .to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        let log_c = version_log
            .to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"");

        compile_native_node_stub(
            &node20_dir,
            "node",
            "#include <stdio.h>\nint main(void){puts(\"v20.20.2\");return 0;}\n",
        );
        // Real native stand-in: while `sleep-version` exists, `--version` sleeps past the 5s
        // probe limit; once removed, `--version` logs and answers v24.20.0. When invoked as the
        // controller (`<script> stdio`), it stays alive reading stdin until stopped.
        let slow_node = compile_native_node_stub(
            &slow_dir,
            "node",
            &format!(
                concat!(
                    "#include <stdio.h>\n",
                    "#include <string.h>\n",
                    "#include <unistd.h>\n",
                    "int main(int argc, char **argv) {{\n",
                    "  if (argc >= 2 && strcmp(argv[1], \"--version\") == 0) {{\n",
                    "    if (access(\"{marker}\", F_OK) == 0) {{ sleep(30); return 0; }}\n",
                    "    FILE *f = fopen(\"{log}\", \"a\");\n",
                    "    if (f) {{ fputs(\"v\\n\", f); fclose(f); }}\n",
                    "    puts(\"v24.20.0\");\n",
                    "    return 0;\n",
                    "  }}\n",
                    "  char buf[64];\n",
                    "  while (read(0, buf, sizeof(buf)) > 0) {{}}\n",
                    "  return 0;\n",
                    "}}\n"
                ),
                marker = marker_c,
                log = log_c
            ),
        );
        let canonical_slow = std::fs::canonicalize(&slow_node).unwrap();
        let script = dir.path().join("controller.mjs");
        std::fs::write(&script, "// stub\n").unwrap();

        std::fs::write(&sleep_marker, "1").unwrap();
        std::env::remove_var(CONTROLLER_NODE_ENV);
        std::env::set_var("HOME", &home_dir);

        // 1. With CHARIOX_NODE_BIN set to the sleeping stand-in: must NOT claim missing/untrusted/install,
        //    and must start using the trusted candidate as main did.
        std::env::set_var("CHARIOX_NODE_BIN", &slow_node);
        std::env::set_var("PATH", "");
        let mut backend =
            BrowserControllerProcessStdioBackend::from_script(&script, Duration::from_secs(2));
        assert!(
            backend.command_error.is_none(),
            "slow CHARIOX_NODE_BIN probe must not lock backend into a missing/untrusted error: {:?}",
            backend.command_error
        );
        assert_eq!(backend.command, canonical_slow);

        // 2. Without CHARIOX_NODE_BIN, with Node 20 ahead of the sleeping stand-in on PATH:
        //    must skip Node 20 and never ask the user to install Node.js.
        let path_20_then_slow = std::env::join_paths([&node20_dir, &slow_dir]).unwrap();
        let empty_parent = dir.path().join("empty-parent");
        std::fs::create_dir(&empty_parent).unwrap();
        assert_eq!(
            super::map_browser_controller_node_resolution(
                chariox_app_runtime::worker_process::node::NodeRuntime::resolve_supported_node_with_transient_in(
                    &empty_parent,
                    None,
                    Some(path_20_then_slow.as_os_str()),
                ),
                false,
            )
            .expect("slow PATH Node probe must not fail with install Node.js"),
            canonical_slow
        );
        std::env::remove_var("CHARIOX_NODE_BIN");
        std::env::set_var("PATH", &path_20_then_slow);
        let path_backend =
            BrowserControllerProcessStdioBackend::from_script(&script, Duration::from_secs(2));
        assert!(
            path_backend.command_error.is_none(),
            "slow PATH Node probe must not lock backend into an install error: {:?}",
            path_backend.command_error
        );
        let canonical20 = std::fs::canonicalize(node20_dir.join("node")).unwrap();
        assert_ne!(
            path_backend.command, canonical20,
            "browser controller must never select Node 20"
        );

        // 3. Remove the sleep marker so the stand-in now answers v24.20.0 quickly; the next start
        //    on the SAME backend (no Chariox restart) re-probes `--version`, caches it, and spawns.
        std::env::set_var("CHARIOX_NODE_BIN", &slow_node);
        std::fs::remove_file(&sleep_marker).unwrap();
        backend
            .spawn()
            .expect("same backend must re-probe and spawn cleanly once Node answers");
        BrowserControllerProcessBackend::stop(&mut backend).unwrap();
        let answered_once = std::fs::read_to_string(&version_log).unwrap_or_default();
        assert_eq!(
            answered_once.lines().count(),
            1,
            "unverified slow candidate must be re-probed on the next browser start"
        );

        // 4. Subsequent start reuses the now-cached verified Node 24 without re-probing.
        backend
            .spawn()
            .expect("subsequent start must reuse cached verified Node 24");
        BrowserControllerProcessBackend::stop(&mut backend).unwrap();
        let answered_twice = std::fs::read_to_string(&version_log).unwrap_or_default();
        assert_eq!(
            answered_twice.lines().count(),
            1,
            "verified Node 24 must be served from cache on subsequent browser starts"
        );

        // 5. Even if from_script initially saw a missing CHARIOX_NODE_BIN, once the binary is
        //    available the SAME backend starts without restarting Chariox.
        let delayed_node = dir.path().join("delayed-node");
        std::env::set_var("CHARIOX_NODE_BIN", &delayed_node);
        let mut recovering =
            BrowserControllerProcessStdioBackend::from_script(&script, Duration::from_secs(2));
        assert!(recovering.spawn().is_err());
        std::fs::copy(&slow_node, &delayed_node).unwrap();
        std::fs::set_permissions(&delayed_node, std::fs::Permissions::from_mode(0o755)).unwrap();
        recovering
            .spawn()
            .expect("same backend must recover and start once CHARIOX_NODE_BIN is available without kernel restart");
        BrowserControllerProcessBackend::stop(&mut recovering).unwrap();
    }
}
