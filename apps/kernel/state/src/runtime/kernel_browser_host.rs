// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MD-2: kernel authority for Chromium running directly on the host.
use super::browser_controller_process::{
    BrowserCancellation, BrowserControllerProcessBackend, BrowserControllerProcessStdioBackend,
    RetireLane, ShutdownHandle,
};
pub use super::kernel_browser_actors::KernelBrowserDocumentBinding;
use super::kernel_browser_actors::{
    filter_tabs, HandoffTabReservation, KernelBrowserActors, TabOwnerFilter, DESKTOP_VIEWER_LEASE,
};
use crate::session::{
    EnvironmentActionTerminal, EnvironmentActor, EnvironmentActorKind, TakeoverOutcome,
};
#[cfg(unix)]
pub use presence::LoadedHandover;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// Row 1392: strict wall-clock budget for stopping browser hosts during kernel restart / shutdown.
pub const KERNEL_BROWSER_SHUTDOWN_BUDGET: Duration = Duration::from_secs(4);
/// Bounded grace period to drain in-flight App presence gates before forcing browser teardown.
pub const KERNEL_BROWSER_GATE_DRAIN_CAP: Duration = Duration::from_millis(500);

#[derive(Clone)]
pub struct KernelBrowserHost {
    pub inner: Arc<Mutex<HostState>>,
    pub root: PathBuf,
    pub app_storage_root: PathBuf,
    /// Counts ownership changes, taken under the actor lock, so the browser host can order their input retirements.
    pub authority_epoch: Arc<AtomicU64>,
    pub web_bot_auth_revision: Arc<AtomicU64>,
    /// The owner's `browser.h264`: what the next controller starts with.
    pub h264: Arc<AtomicBool>,
    pub terminal_leases: terminal_lease::TerminalLeases,
    pub person_inputs: Arc<person_input::PersonInputs>,
}
/// Stop an idle kernel browser (node controller + Chromium) after this long with 0 open tabs
/// and no active browser/desktop viewer.
pub const IDLE_BROWSER_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Default, Debug)]
pub struct AudioTabAudience {
    pub local_watchers: usize,
    pub remote_watchers: usize,
    pub applied_speaker: Option<bool>,
    pub syncing: bool,
}

#[derive(Default)]
pub struct HostState {
    pub browsers: BTreeMap<String, Arc<Mutex<BrowserControllerProcessStdioBackend>>>,
    pub retire_lanes: BTreeMap<String, RetireLane>,
    pub shutdown_handles: BTreeMap<String, ShutdownHandle>,
    pub stopped: bool,
    /// Row 61: profile purges in progress. No controller is admitted until they finish.
    pub purges: usize,
    /// Users whose browser a `stop` ended: only an explicit start brings it back.
    pub stopped_by_request: BTreeSet<String>,
    pub mutation_lanes: BTreeMap<String, Arc<Mutex<()>>>,
    pub display_gates: BTreeMap<String, Arc<super::kernel_browser_display_gate::DisplayGate>>,
    #[cfg(any(test, feature = "test-support"))]
    pub after_controller_check: Option<Arc<dyn Fn() + Send + Sync>>,
    #[cfg(any(test, feature = "test-support"))]
    pub purge_paused: Option<Arc<dyn Fn() + Send + Sync>>,
    pub presence: BTreeMap<(String, String), presence::AgentPresence>,
    /// Row 1547: durable per-account Browser profile ownership for the machine owner.
    pub account_owner: account_owner::BrowserAccountOwner,
    pub actors: BTreeMap<String, Arc<Mutex<KernelBrowserActors>>>,
    pub loaded: BTreeSet<(String, String, KernelBrowserCapability)>,
    pub download_sessions: BTreeMap<String, BTreeSet<String>>,
    /// Last non-passive activity per user browser, used to reap idle 0-tab controllers.
    pub last_activity: BTreeMap<String, std::time::Instant>,
    /// Active browser/mirror display subscriptions per user: subscription_id -> (actor_id, expiry).
    pub display_subscriptions: BTreeMap<String, BTreeMap<String, (String, std::time::Instant)>>,
    /// Row 2272: local vs remote `browser_audio` audience per `(user, tab_id, generation)`.
    pub audio_audience: BTreeMap<(String, String, u64), AudioTabAudience>,
    pub idle_reap_in_flight: bool,
}
impl HostState {
    pub fn touch_activity(&mut self, user: &str, now: std::time::Instant) {
        self.last_activity.insert(user.into(), now);
    }

    pub fn record_display_subscription(
        &mut self,
        user: &str,
        subscription_id: &str,
        actor_id: &str,
        now: std::time::Instant,
    ) {
        let subscriptions = self.display_subscriptions.entry(user.into()).or_default();
        subscriptions.retain(|_, (_, expiry)| *expiry > now);
        subscriptions.insert(
            subscription_id.into(),
            (actor_id.into(), now + DESKTOP_VIEWER_LEASE),
        );
    }

    pub fn renew_display_subscription(
        &mut self,
        user: &str,
        subscription_id: &str,
        now: std::time::Instant,
    ) {
        if let Some(subscriptions) = self.display_subscriptions.get_mut(user) {
            if let Some((_, expiry)) = subscriptions.get_mut(subscription_id) {
                *expiry = now + DESKTOP_VIEWER_LEASE;
            }
        }
    }

    pub fn touch_active_display_leases(
        &mut self,
        user: &str,
        subscriptions: &[String],
        now: std::time::Instant,
    ) {
        self.touch_activity(user, now);
        let entry = self.display_subscriptions.entry(user.into()).or_default();
        for subscription_id in subscriptions {
            match entry.get_mut(subscription_id) {
                Some((_, expiry)) => *expiry = now + DESKTOP_VIEWER_LEASE,
                None => {
                    entry.insert(
                        subscription_id.clone(),
                        (String::new(), now + DESKTOP_VIEWER_LEASE),
                    );
                }
            }
        }
    }

    pub fn remove_display_subscription(&mut self, user: &str, subscription_id: &str) {
        if let Some(subscriptions) = self.display_subscriptions.get_mut(user) {
            subscriptions.remove(subscription_id);
            if subscriptions.is_empty() {
                self.display_subscriptions.remove(user);
            }
        }
    }

    pub fn has_active_display_subscription(&mut self, user: &str, now: std::time::Instant) -> bool {
        let Some(subscriptions) = self.display_subscriptions.get_mut(user) else {
            return false;
        };
        subscriptions.retain(|_, (_, expiry)| *expiry > now);
        if subscriptions.is_empty() {
            self.display_subscriptions.remove(user);
            false
        } else {
            true
        }
    }

    pub fn clear_idle_tracking(&mut self, user: &str) {
        self.last_activity.remove(user);
        self.display_subscriptions.remove(user);
    }

    pub fn check_open(&self) -> Result<(), String> {
        if self.stopped {
            return Err("MD integration: browser host is shut down".into());
        }
        if self.purges > 0 {
            return Err(
                "Row 61: the browser profile is being removed; retry the browser operation".into(),
            );
        }
        Ok(())
    }
}
pub use chariox_kernel_base::boundary_types::KernelBrowserCapability;

/// Internal admission bound to one user, agent and retained grant epoch.
#[derive(Clone)]
pub struct KernelBrowserAdmission {
    pub user: String,
    pub agent: Option<String>,
    pub agent_label: Option<String>,
    pub(crate) browser_prompt_id: Option<String>,
    pub epoch: Arc<BrowserCancellation>,
    pub cancellation: Arc<BrowserCancellation>,
    pub terminal_lifetime: Option<crate::runtime::command::TerminalLifetime>,
    pub capability: KernelBrowserCapability,
    pub handoff_reserved: Option<Arc<dyn Fn() -> HandoffTabReservation + Send + Sync>>,
}

pub use chariox_kernel_base::boundary_types::AgentRunFence;

impl KernelBrowserAdmission {
    pub fn agent_id(&self) -> Option<&str> {
        self.agent.as_deref()
    }

    pub fn is_agent(&self) -> bool {
        self.agent.is_some()
    }
    /// Focus epochs have no authority callback. While holding the actor model,
    /// check only atomic revocation: callbacks may acquire the host lock, whose
    /// retirement path takes host then model. Full authority is checked outside.
    pub fn revoked_in_actor_lock(&self) -> bool {
        self.epoch.requested()
            || self
                .terminal_lifetime
                .as_ref()
                .is_some_and(|lifetime| !lifetime.is_live())
    }

    /// The agent's alias names its Tabs' group and its pointer; without one, "(no-name)".
    pub fn with_agent_label(mut self, alias: Option<&str>) -> Self {
        self.agent_label = alias.map(Into::into);
        self
    }

    pub fn with_authority(mut self, authority: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        // MP-11 A07: an added task/grant fence must retain the existing
        // terminal-lifetime fence used during physical CDP dispatch.
        let previous = self.cancellation.clone();
        self.cancellation = Arc::new(BrowserCancellation::for_authority(
            self.epoch.clone(),
            move || !previous.requested() && authority(),
        ));
        self
    }

    pub fn with_handoff_reserved(
        mut self,
        reserved: impl Fn() -> HandoffTabReservation + Send + Sync + 'static,
    ) -> Self {
        self.handoff_reserved = Some(Arc::new(reserved));
        self
    }
}

impl KernelBrowserHost {
    #[cfg(any(test, feature = "test-support"))]
    pub fn new(root: PathBuf) -> Self {
        Self::for_database(root.clone(), &root.join("kernel.db"), true).expect("test database path")
    }
    pub fn for_database(
        root: PathBuf,
        database: &std::path::Path,
        h264: bool,
    ) -> std::io::Result<Self> {
        let app_storage_root = chariox_app_runtime::worker_process::wasm::storage::root(database)
            .map_err(std::io::Error::other)?;
        let root = root.join("kernel-browser");
        Ok(Self {
            inner: Arc::new(Mutex::new(HostState {
                loaded: presence::read_loaded(&root),
                account_owner: account_owner::read_account_owner(&root),
                ..HostState::default()
            })),
            root,
            app_storage_root,
            authority_epoch: Arc::default(),
            web_bot_auth_revision: Arc::default(),
            h264: Arc::new(AtomicBool::new(h264)),
            terminal_leases: Arc::default(),
            person_inputs: Arc::default(),
        })
    }
    // MD-DISPLAY-04: queued credits wait asynchronously, away from the
    // controller mutex. Input can enter between captures rather than behind
    // an entire WAN window of blocking capture/encode/pacing operations.
    pub fn display_gate(&self, user: &str) -> Arc<super::kernel_browser_display_gate::DisplayGate> {
        let mut state = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        state
            .display_gates
            .entry(user.into())
            .or_insert_with(|| Arc::new(super::kernel_browser_display_gate::DisplayGate::default()))
            .clone()
    }
    pub fn cleanup_session_downloads(&self, session: &str) -> Result<(), String> {
        let backends: Vec<_> = {
            let state = self
                .inner
                .lock()
                .map_err(|_| "browser host lock poisoned")?;
            state
                .download_sessions
                .get(session)
                .into_iter()
                .flatten()
                .filter_map(|user| {
                    state
                        .browsers
                        .get(user)
                        .cloned()
                        .map(|backend| (user.clone(), backend))
                })
                .collect()
        };
        for (user, backend) in backends {
            let mut backend = backend
                .lock()
                .map_err(|_| "browser backend lock poisoned")?;
            if !backend.host_is_live()? {
                // The controller retires its stopped predecessor's artifacts without launching Chrome.
                backend.start()?;
                self.inner
                    .lock()
                    .map_err(|_| "browser host lock poisoned")?
                    .touch_activity(&user, std::time::Instant::now());
            }
            backend
                .host_request_classified(
                    "host.downloads.cleanup",
                    serde_json::json!({"session_id": session}),
                )
                .map_err(|error| error.to_string())?;
        }
        self.inner
            .lock()
            .map_err(|_| "browser host lock poisoned")?
            .download_sessions
            .remove(session);
        Ok(())
    }

    pub fn profile_root_with_owner(
        &self,
        user: &str,
        owner: &account_owner::BrowserAccountOwner,
    ) -> PathBuf {
        let effective = account_owner::profile_user_key(user, owner);
        self.root.join(Self::profile_key(&effective))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn profile_root(&self, user: &str) -> PathBuf {
        let state = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        self.profile_root_with_owner(user, &state.account_owner)
    }
    pub fn update_web_bot_auth_policy(
        &self,
        projects: &[String],
        reset: bool,
    ) -> Result<(), String> {
        let revision = self.web_bot_auth_revision.fetch_add(1, Ordering::SeqCst) + 1;
        let browsers = self
            .inner
            .lock()
            .map_err(|_| "browser host lock poisoned")?
            .browsers
            .values()
            .cloned()
            .collect::<Vec<_>>();
        for browser in browsers {
            let mut backend = browser
                .lock()
                .map_err(|_| "browser operation lock poisoned")?;
            if backend.health()?.state
                == super::browser_controller_process::BrowserControllerProcessState::Ready
            {
                backend.host_request(
                    "host.web_bot_auth_policy",
                    serde_json::json!({"projects": projects, "reset": reset, "revision": revision}),
                )?;
            }
        }
        Ok(())
    }
    /// Running controllers end the streams of the other setting; a controller that starts later reads it at start.
    pub fn update_h264(&self, h264: bool) -> Result<(), String> {
        self.h264.store(h264, Ordering::SeqCst);
        let browsers = self
            .inner
            .lock()
            .map_err(|_| "browser host lock poisoned")?
            .browsers
            .values()
            .cloned()
            .collect::<Vec<_>>();
        // One browser that fails must not leave the others on the old setting.
        let mut result = Ok(());
        for browser in browsers {
            result = result.and(Self::tell_h264(&browser, h264));
        }
        result
    }
    pub fn tell_h264(
        browser: &Mutex<BrowserControllerProcessStdioBackend>,
        h264: bool,
    ) -> Result<(), String> {
        let mut backend = browser
            .lock()
            .map_err(|_| "browser operation lock poisoned")?;
        if backend.host_is_live()? {
            backend.host_request("host.video_codecs", serde_json::json!({"h264": h264}))?;
        }
        Ok(())
    }
    pub fn web_bot_auth_revision(&self) -> u64 {
        self.web_bot_auth_revision.load(Ordering::SeqCst)
    }
    pub fn profile_key(user: &str) -> String {
        format!("{:x}", Sha256::digest(user.as_bytes()))
    }
    pub fn profile_keys(&self) -> Result<Vec<String>, String> {
        let entries = match std::fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err("MD-5: cannot enumerate browser profiles".into()),
        };
        let mut keys = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|_| "MD-5: cannot enumerate browser profiles")?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.len() == 64 && name.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                keys.push(name);
            }
        }
        Ok(keys)
    }
    /// L3: the direct frame channel of the user's running controller (never starts one).
    pub fn direct_frames(
        &self,
        user: &str,
    ) -> Option<Arc<super::browser_controller_process::DirectFrames>> {
        let backend = self.inner.lock().ok()?.browsers.get(user)?.clone();
        let backend = backend.lock().ok()?;
        backend.direct_frames()
    }

    pub fn update_protection_if_running(&self, user: &str, policy: Value) -> Result<(), String> {
        let backend = self
            .inner
            .lock()
            .map_err(|_| "MD-2: browser host lock poisoned")?
            .browsers
            .get(user)
            .cloned();
        if let Some(backend) = backend {
            let mut backend = backend.lock().map_err(|_| "MD-2: browser lock poisoned")?;
            if backend.host_is_live()? {
                backend
                    .protect_host(policy)
                    .map_err(|_| "MD-5: display audience update failed")?;
            }
        }
        Ok(())
    }

    /// Answers every viewer request that waits for its page to change; the viewer then asks again.
    pub fn end_viewer_waits(&self, profile_key: &str) -> Result<(), String> {
        let backend = self
            .inner
            .lock()
            .map_err(|_| "MD-2: browser host lock poisoned")?
            .browsers
            .iter()
            .find(|(user, _)| Self::profile_key(user) == profile_key)
            .map(|(_, backend)| backend.clone());
        if let Some(backend) = backend {
            let mut backend = backend.lock().map_err(|_| "MD-2: browser lock poisoned")?;
            if backend.host_is_live()? {
                backend.host_request("host.end_waits", serde_json::json!({}))?;
            }
        }
        Ok(())
    }
    pub fn backend(
        &self,
        user: &str,
    ) -> Result<Arc<Mutex<BrowserControllerProcessStdioBackend>>, String> {
        {
            let state = self
                .inner
                .lock()
                .map_err(|_| "MD-2: browser host lock poisoned")?;
            state.check_open()?;
            if let Some(existing) = state.browsers.get(user) {
                return Ok(existing.clone());
            }
            if state.browsers.len() >= 16 {
                return Err("MD-2: browser user limit reached".into());
            }
        }
        // Materialize assets and resolve Node without holding self.inner across subprocess probing.
        let script = match std::env::var_os("CHARIOX_KERNEL_BROWSER_SCRIPT") {
            Some(script) => PathBuf::from(script),
            None => super::kernel_browser_assets::materialize(&self.root)?,
        };
        let node = super::browser_controller_process::resolve_browser_controller_node()?;

        let mut state = self
            .inner
            .lock()
            .map_err(|_| "MD-2: browser host lock poisoned")?;
        state.check_open()?;
        if !state.browsers.contains_key(user) {
            if state.browsers.len() >= 16 {
                return Err("MD-2: browser user limit reached".into());
            }
            let backend = BrowserControllerProcessStdioBackend::new(
                node,
                vec![
                    script.display().to_string(),
                    "stdio".into(),
                    self.profile_root_with_owner(user, &state.account_owner)
                        .display()
                        .to_string(),
                    self.app_storage_root.display().to_string(),
                ],
                Duration::from_secs(20),
            )
            .for_host()
            .with_h264(self.h264.clone());
            state
                .retire_lanes
                .insert(user.into(), backend.retire_lane());
            state
                .shutdown_handles
                .insert(user.into(), backend.shutdown_handle());
            state
                .browsers
                .insert(user.into(), Arc::new(Mutex::new(backend)));
        }
        Ok(state.browsers.get(user).unwrap().clone())
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn install_fixture_backend(
        &self,
        user: &str,
        script: &std::path::Path,
        root: &std::path::Path,
    ) {
        self.install_fixture_backend_with_timeout(user, script, root, Duration::from_secs(2));
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn install_fixture_backend_with_timeout(
        &self,
        user: &str,
        script: &std::path::Path,
        root: &std::path::Path,
        timeout: Duration,
    ) {
        let backend = BrowserControllerProcessStdioBackend::new(
            "/bin/sh",
            vec![script.display().to_string(), root.display().to_string()],
            timeout,
        )
        .for_host()
        .with_h264(self.h264.clone());
        let mut state = self.inner.lock().unwrap();
        state
            .retire_lanes
            .insert(user.into(), backend.retire_lane());
        state
            .shutdown_handles
            .insert(user.into(), backend.shutdown_handle());
        state
            .browsers
            .insert(user.into(), Arc::new(Mutex::new(backend)));
    }
    pub fn require_running(&self) -> Result<(), String> {
        self.inner
            .lock()
            .map_err(|_| "MD-2: browser host lock poisoned")?
            .check_open()
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn protected_request(
        &self,
        user: &str,
        agent: Option<&str>,
        method: &str,
        params: Value,
        policy: Value,
    ) -> Result<Value, String> {
        let admission = agent.map(|agent| self.admit(user, agent)).transpose()?;
        self.protected_request_admitted(user, admission.as_ref(), method, params, policy)
            .map_err(|error| error.to_string())
    }
    pub fn admit_terminal(
        &self,
        user: &str,
        lifetime: crate::runtime::command::TerminalLifetime,
    ) -> KernelBrowserAdmission {
        let epoch = Arc::new(BrowserCancellation::default());
        KernelBrowserAdmission {
            user: user.into(),
            agent: None,
            agent_label: None,
            browser_prompt_id: None,
            epoch: epoch.clone(),
            capability: KernelBrowserCapability::Browser,
            terminal_lifetime: Some(lifetime.clone()),
            cancellation: Arc::new(BrowserCancellation::for_authority(epoch, move || {
                lifetime.is_live()
            })),
            handoff_reserved: None,
        }
    }

    pub fn protected_request_admitted(
        &self,
        user: &str,
        admission: Option<&KernelBrowserAdmission>,
        method: &str,
        params: Value,
        policy: Value,
    ) -> Result<Value, crate::error::HostFailure> {
        if method == "host.computer" {
            return self.computer_request(user, admission, params, policy);
        }
        if admission.is_some_and(|admission| admission.user != user) {
            return Err("MD-3: browser admission belongs to another user".into());
        }
        self.check_admission(admission)?;
        let browser = self.backend(user)?;
        let input = method == "host.browser" && params["op"] == "input";
        let agent_tab = (input && admission.is_some_and(|a| a.agent.is_some()))
            .then(|| params["tab_id"].as_str().map(str::to_owned))
            .flatten();
        let _person_input = if input
            && !person_input::hovers(&params["input"])
            && admission.is_none_or(|a| a.agent.is_none())
        {
            params["tab_id"]
                .as_str()
                .map(|tab| self.person_inputs.begin(user, tab))
        } else {
            None
        };
        // MP-08/MP-10/MP-11: mutations keep their existing serial admission,
        // but never hold the shared controller lock during input/CDP waits.
        // Takeover/cancellation use the actor model and remain independent.
        // A dialog answer releases a page action that may still own this lane.
        // Admit it independently of page input, retaining scope and takeover checks.
        let mutation = method == "host.secret"
            || (method == "host.browser"
                && matches!(
                    params["op"].as_str(),
                    Some(
                        "open"
                            | "close"
                            | "navigate"
                            | "resize"
                            | "mute"
                            | "input"
                            | "stop"
                            | "restart"
                            | "sign_out_site"
                    )
                ));
        let mutation_lane = if mutation {
            Some(
                self.inner
                    .lock()
                    .map_err(|_| "MD-2: browser host lock poisoned")?
                    .mutation_lanes
                    .entry(user.into())
                    .or_default()
                    .clone(),
            )
        } else {
            None
        };
        let op_label = params["op"]
            .as_str()
            .filter(|op| op.len() <= 32 && op.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
            .unwrap_or("other")
            .to_string();
        let requested = std::time::Instant::now();
        let queued = std::time::Instant::now();
        // The host's idle wait must not own this lane or an actor reservation:
        // otherwise the newer person keys it is waiting for cannot reach it.
        let _mutation_guard = loop {
            if let Some(tab) = agent_tab.as_deref() {
                self.person_inputs
                    .wait(user, tab, || self.check_admission(admission))?;
            }
            let guard = mutation_lane
                .as_ref()
                .map(|lane| lane.lock())
                .transpose()
                .map_err(|_| "MD-3: browser mutation lane poisoned")?;
            if let Some(tab) = agent_tab.as_deref() {
                if !self.person_inputs.quiet(user, tab)? {
                    drop(guard);
                    continue;
                }
            }
            break guard;
        };
        if input {
            crate::transport::kernel_browser_display::timing("input_mutation_queue", queued);
        }
        crate::transport::kernel_browser_display::slow("rust_mutation_queue", &op_label, queued);
        let queued = std::time::Instant::now();
        let mut backend = browser
            .lock()
            .map_err(|_| "MD-2: browser operation lock poisoned")?;
        if input {
            crate::transport::kernel_browser_display::timing("input_backend_queue", queued);
        }
        crate::transport::kernel_browser_display::slow("rust_backend_queue", &op_label, queued);
        self.require_running()?;
        self.check_admission(admission)?;
        if let Some(revision) = params["_web_bot_auth"]["policy_revision"].as_u64() {
            if revision != self.web_bot_auth_revision() {
                return Err("Web Bot Auth policy changed; retry the browser operation".into());
            }
        }
        self.scope_browser_request(admission, &params)?;
        if method == "host.browser"
            && matches!(params["op"].as_str(), Some("open" | "navigate" | "input"))
        {
            if let Some(session) = params["_download_session"].as_str() {
                self.inner
                    .lock()
                    .map_err(|_| "browser host lock poisoned")?
                    .download_sessions
                    .entry(session.into())
                    .or_default()
                    .insert(user.into());
            }
        }
        let mut params = params;
        // Row 548: a restart is a stop (the controller process, its Chrome and X server end; every running action is cancelled)
        // that nothing keeps down: the request goes on as the `start` it ends with, which restores the Tabs.
        let restart = method == "host.browser" && params["op"] == "restart";
        if method == "host.browser" && (params["op"] == "stop" || restart) {
            let model = self.actor_model(user)?;
            let (id, cancellation) = {
                let mut ledger = model.lock().map_err(|_| "MD-3: actor lock poisoned")?;
                if admission.is_some_and(|admission| admission.revoked_in_actor_lock()) {
                    return Err("MP-11: browser authority revoked".into());
                }
                ledger.begin(browser_actor(admission, &params), &params)?
            };
            let action = BrowserActorAction {
                model,
                id,
                cancellation,
                finished: false,
            };
            self.check_admission(admission)?;
            // A revoke can retire the grant while the all-tab actor action is being admitted.
            self.scope_browser_request(admission, &params)?;
            let result = backend.stop();
            action.finish(if result.is_ok() {
                EnvironmentActionTerminal::Completed
            } else {
                EnvironmentActionTerminal::Failed
            });
            result.map_err(crate::error::HostFailure::Other)?;
            self.check_admission(admission)?;
            if restart {
                let mut state = self
                    .inner
                    .lock()
                    .map_err(|_| "MD-2: browser host lock poisoned")?;
                state.stopped_by_request.remove(user);
                state.clear_idle_tracking(user);
                params["op"] = "start".into();
            } else {
                let mut state = self
                    .inner
                    .lock()
                    .map_err(|_| "MD-2: browser host lock poisoned")?;
                state.stopped_by_request.insert(user.into());
                state.clear_idle_tracking(user);
                return Ok(serde_json::json!({ "state": "stopped", "tabs": [] }));
            }
        }
        let mut implicit_start = false;
        if params["_host_generation"].is_u64() {
            if !backend
                .host_is_live()
                .map_err(crate::error::HostFailure::Other)?
            {
                return Err("MD-APP: App host is no longer live".into());
            }
        } else if !backend
            .host_is_live()
            .map_err(crate::error::HostFailure::Other)?
        {
            // Row 745: inspecting or signing out sites never launches a stopped browser.
            if method == "host.browser" && params["op"] == "signed_in_sites" {
                return Ok(serde_json::json!({ "state": "stopped", "sites": [] }));
            }
            if method == "host.browser" && params["op"] == "sign_out_site" {
                return Ok(serde_json::json!({
                    "state": "stopped",
                    "site": params["site"].as_str().unwrap_or(""),
                    "cleared_cookies": 0,
                    "sites": [],
                }));
            }
            // MP-11: state/observation reads cannot start or recover a controller for a
            // person's display, and nothing restarts a browser a `stop` ended. An agent that
            // holds the grant may read from a controller that is simply not running: that read
            // starts it once, as its own `start` would (Room owner rule: agents always reach the
            // Room's browser). Startup uses the same grant without holding its lock over I/O.
            let read = method == "host.browser"
                && matches!(
                    params["op"].as_str(),
                    Some(
                        "state"
                            | "snapshot"
                            | "popup_region"
                            | "screenshot"
                            | "save"
                            | "wait"
                            | "rest"
                            | "unsubscribe"
                            | "display_subscribe"
                            | "display_attach"
                            | "display_film"
                            | "note_selection"
                            | "pointer_cursor"
                            | "mirror_subscribe"
                            | "mirror_next"
                            | "mirror_close"
                            | "audio_subscribe"
                            | "audio_set_speaker"
                            | "audio_next"
                            | "audio_unsubscribe"
                    )
                );
            let stopped_on_request = self
                .inner
                .lock()
                .map_err(|_| "MD-2: browser host lock poisoned")?
                .stopped_by_request
                .contains(user);
            // Row 2311: a viewer and a person card's watcher bring back a browser that ended by itself or
            // with the kernel, never one a `stop` ended, so the refusal says which of the two it is. The
            // watcher asks to start "unless stopped".
            let recovery_start = params["op"] == "start" && params["unless_stopped"] == true;
            if stopped_on_request && (read || recovery_start) {
                return Err("MP-11: browser_unavailable: the browser was stopped on request; explicitly start/open the browser".into());
            }
            let agent_read = read
                && admission.is_some_and(|admission| admission.agent.is_some())
                && matches!(
                    params["op"].as_str(),
                    Some("state" | "snapshot" | "screenshot")
                );
            if read && !agent_read {
                return Err("MP-11: browser_unavailable: user browser controller is stopped or unavailable; explicitly start/open the browser".into());
            }
            implicit_start = agent_read;
            self.check_admission(admission)?;
            backend.start().map_err(crate::error::HostFailure::Other)?;
            self.check_admission(admission)?;
            let mut state = self
                .inner
                .lock()
                .map_err(|_| "MD-2: browser host lock poisoned")?;
            state.stopped_by_request.remove(user);
            state.touch_activity(user, std::time::Instant::now());
        }
        // Host-side intent only: the controller never sees it.
        if let Some(request) = params.as_object_mut() {
            request.remove("unless_stopped");
            request.remove("_agent_turn");
        }
        if input {
            params["_person_idle_checked"] = agent_tab.is_some().into();
        }
        if let Some(admission) = admission.filter(|admission| admission.agent.is_some()) {
            let agent = admission.agent.as_deref().unwrap();
            params["_agent_input"] = true.into();
            params["observed_by"] = format!("agent:{agent}").into();
            let mut state = self
                .inner
                .lock()
                .map_err(|_| "MD-3: browser host lock poisoned")?;
            // Registration and dispatch hold the backend lock, so retirement
            // cannot overtake the request. Prompt IDs never leave the kernel.
            let presence = state
                .presence
                .entry((user.into(), agent.into()))
                .or_insert_with(presence::AgentPresence::new);
            params["_subscription_owner"] = presence.scope.clone().into();
            if let Some(id) = &admission.browser_prompt_id {
                let scope = presence
                    .browser_turns
                    .entry(id.clone())
                    .or_insert_with(|| format!("turn-{:032x}", rand::random::<u128>()));
                params["_agent_turn"] = scope.clone().into();
            }
        }
        self.check_admission(admission)?;
        backend.protect_host(policy)?;
        self.check_admission(admission)?;
        if implicit_start {
            backend.host_request_classified(
                "host.browser",
                serde_json::json!({"op":"start","focused_agent":true,"observed_by":params["observed_by"]}),
            )?;
            self.check_admission(admission)?;
        }
        let model = self.actor_model(user)?;
        // MP-08/MP-11: display requests on a desktop video subscription renew
        // its viewer lease; an unsubscribe ends it (ownership then retires).
        if method == "host.browser" {
            let subscription = params["display_subscription_id"]
                .as_str()
                .or_else(|| params["subscription_id"].as_str());
            let now = std::time::Instant::now();
            if let Some(subscription) = subscription {
                let mut model = model.lock().map_err(|_| "MD-3: actor lock poisoned")?;
                match params["op"].as_str() {
                    Some("unsubscribe") => model.end_desktop_viewer(subscription, now),
                    Some("screenshot" | "display_attach") => {
                        model.renew_desktop_viewer(subscription, now)
                    }
                    _ => {}
                }
                drop(model);
                let mut state = self
                    .inner
                    .lock()
                    .map_err(|_| "MD-2: browser host lock poisoned")?;
                match params["op"].as_str() {
                    Some("unsubscribe" | "mirror_close") => {
                        state.remove_display_subscription(user, subscription);
                    }
                    Some(
                        "screenshot" | "display_attach" | "mirror_next" | "display_park"
                        | "display_film" | "display_suspend",
                    ) => {
                        state.renew_display_subscription(user, subscription, now);
                        state.touch_activity(user, now);
                    }
                    _ => {}
                }
            } else if !matches!(
                params["op"].as_str(),
                Some("state" | "signed_in_sites" | "unsubscribe" | "mirror_close" | "stop")
            ) {
                self.inner
                    .lock()
                    .map_err(|_| "MD-2: browser host lock poisoned")?
                    .touch_activity(user, now);
            }
        } else {
            self.inner
                .lock()
                .map_err(|_| "MD-2: browser host lock poisoned")?
                .touch_activity(user, std::time::Instant::now());
        }
        let mut native_chrome_input = false;
        if method == "host.browser" && params["op"] == "input" && params["binding_id"].is_string() {
            // MP-11: resolve the owner-issued crop before the SAME actor ledger.
            // Chrome's owner arbiter observes the active page; no client Tab
            // claim can attribute band input to another actor's document.
            let mut query = params.clone();
            query["op"] = "display_input_target".into();
            let target = backend.host_request_cancellable(
                "host.browser",
                query,
                admission.map(|a| a.cancellation.clone()),
            )?;
            for key in ["tab_id", "document_id"] {
                if target[key]
                    .as_str()
                    .is_none_or(|s| s.is_empty() || s.len() > 256)
                {
                    return Err("MP-11: invalid region input target".into());
                }
                params[key] = target[key].clone();
            }
            if let Some(document) = target["region_document_id"].as_str() {
                if document.is_empty() || document.len() > 256 {
                    return Err("MP-11: invalid region input epoch".into());
                }
                params["region_document_id"] = document.into();
                native_chrome_input = true;
            }
            self.check_admission(admission)?;
        }
        // Protocol 560: a window display names no Tab; seeding the ledger would read one page's document.
        if method == "host.browser"
            && matches!(
                params["op"].as_str(),
                Some("mirror_subscribe" | "display_subscribe")
            )
            && params["target"]["kind"] != "browser_window"
        {
            // MP-08: attach may be the first post-recovery request. Seed the same
            // tab ledger before takeover, without registering another actor.
            let state = backend.host_request_classified("host.browser", target_state(&params))?;
            model
                .lock()
                .map_err(|_| "MD-3: actor lock poisoned")?
                .reconcile(&state)?;
            self.check_admission(admission)?;
        }
        let mutation = method == "host.secret"
            || (method == "host.browser"
                && matches!(
                    params["op"].as_str(),
                    Some("open" | "close" | "navigate" | "resize" | "mute" | "input")
                ));
        if method == "host.browser"
            && matches!(params["op"].as_str(), Some("dialog" | "cancel_download"))
        {
            let mut ledger = model.lock().map_err(|_| "MD-3: actor lock poisoned")?;
            if admission.is_some_and(|admission| admission.revoked_in_actor_lock()) {
                return Err("MP-11: browser authority revoked".into());
            }
            if admission.is_some_and(|admission| admission.agent.is_some()) {
                let actor_id = browser_actor(admission, &params).actor_id;
                ledger.check_dialog_takeover(
                    Some(&actor_id),
                    params["tab_id"]
                        .as_str()
                        .ok_or("MD-3: browser dialog tab required")?,
                )?;
            }
        }
        let mut reused_tab = None;
        let action = if mutation {
            // Reconcile the SAME supervised browser before ledger admission. Takeover
            // uses only the model lock, so it can cancel while CDP holds the backend.
            let skip_preflight = method == "host.browser" && {
                let mut ledger = model.lock().map_err(|_| "MD-3: actor lock poisoned")?;
                (params["op"] == "input" && ledger.input_is_current(&params))
                    || (params["op"] == "open"
                        && params["tab_id"].is_null()
                        && ledger.has_live_tabs()
                        // Row 755: an agent `open` that may reuse its own Tab picks that Tab from the
                        // model, so the model is refreshed first: a Tab the person closed in Chrome
                        // (or a browser restarted outside the kernel) is never navigated.
                        && !(admission.is_some_and(|admission| admission.is_agent())
                            && params["new_tab"].as_bool() != Some(true)
                            && ledger
                                .reusable_agent_tab(&browser_actor(admission, &params).actor_id)
                                .is_some()))
            };
            if !skip_preflight {
                let state = backend.host_request_cancellable(
                    "host.browser",
                    match params["op"].as_str() {
                        Some("open") => serde_json::json!({"op":"start"}),
                        Some("navigate" | "resize" | "mute") => target_state(&params),
                        Some("input") if params["tab_id"].is_string() => target_state(&params),
                        _ => serde_json::json!({"op":"state"}),
                    },
                    admission.map(|a| a.cancellation.clone()),
                )?;
                model
                    .lock()
                    .map_err(|_| "MD-3: actor lock poisoned")?
                    .reconcile(&state)?;
            }
            let actor = browser_actor(admission, &params);
            let new_tab = if method == "host.browser" && params["op"] == "open" {
                params
                    .as_object_mut()
                    .and_then(|object| object.remove("new_tab"))
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false)
            } else {
                false
            };
            let fresh_handoff_reserved = if method == "host.browser"
                && params["op"] == "open"
                && admission.is_some_and(|admission| admission.is_agent())
                && !new_tab
            {
                admission
                    .and_then(|admission| admission.handoff_reserved.as_ref())
                    .map(|reserved| reserved())
            } else {
                None
            };
            let (id, cancellation) = {
                // Disconnect/focus retirement takes the same model lock. Either
                // it removes a registered actor or this check prevents late registration.
                let mut ledger = model.lock().map_err(|_| "MD-3: actor lock poisoned")?;
                if admission.is_some_and(|admission| admission.revoked_in_actor_lock()) {
                    return Err("MP-11: browser authority revoked".into());
                }
                if let Some(reserved) = fresh_handoff_reserved {
                    ledger.set_handoff_reserved(reserved);
                }
                // Row 755: stay in one tab for a task. When an agent calls `open` without
                // `new_tab: true` and already owns a live non-taken-over tab, navigate that tab
                // instead of spawning another.
                if method == "host.browser"
                    && params["op"] == "open"
                    && admission.is_some_and(|admission| admission.is_agent())
                    && !new_tab
                {
                    if let Some((tab_id, generation)) = ledger.reusable_agent_tab(&actor.actor_id) {
                        params["op"] = "navigate".into();
                        params["tab_id"] = tab_id.clone().into();
                        params["generation"] = generation.into();
                        reused_tab = Some(tab_id);
                    }
                }
                // Row 1373: an Assistant navigating a person-scope tab brings it to front too,
                // without pulling another Room's background tab into the person's view.
                if method == "host.browser"
                    && params["_person_tab"] == true
                    && params["op"] == "navigate"
                    && params["_bring_to_front"] != true
                    && params["tab_id"]
                        .as_str()
                        .is_some_and(|tab| ledger.tab_owner_room(tab).is_none())
                {
                    params["_bring_to_front"] = true.into();
                }
                if native_chrome_input {
                    ledger.refresh_chrome_input_document(&mut params)?;
                }
                ledger.begin(actor, &params)?
            };
            Some(BrowserActorAction {
                model: model.clone(),
                id,
                cancellation,
                finished: false,
            })
        } else {
            None
        };
        let cancellation = match (&action, admission) {
            (Some(action), Some(admission)) => {
                let authority = admission.cancellation.clone();
                let reused_fence = reused_tab.clone().zip(admission.handoff_reserved.clone());
                Some(Arc::new(BrowserCancellation::for_authority(
                    action.cancellation.clone(),
                    move || {
                        !authority.requested()
                            && reused_fence
                                .as_ref()
                                .is_none_or(|(tab, reserved)| !reserved().blocks(tab))
                    },
                )))
            }
            (Some(action), None) => Some(action.cancellation.clone()),
            (None, Some(admission)) => Some(admission.cancellation.clone()),
            (None, None) => None,
        };
        // MP-11: focused and retained input share grant/run cancellation.
        // Vault requests also carry their live focus authority from admission.
        // MP-08/MP-11: controller creation evidence names this kernel-admitted
        // action. Never accept a caller's action identity at the private seam.
        params["_action_id"] = action
            .as_ref()
            .map(|action| Value::String(action.id.clone()))
            .unwrap_or(Value::Null);
        // MP-08/MP-11: the controller groups agent Tabs in the native tab strip from
        // the kernel's opener ledger (private seam, never a caller field).
        if method == "host.browser" {
            params["_tab_groups"] = model
                .lock()
                .map_err(|_| "MD-3: actor lock poisoned")?
                .agent_tab_groups();
        }
        let request_params = params.clone();
        let display = method == "host.browser"
            && params["op"] == "screenshot"
            && params["display_subscription_id"].is_string();
        // An agent's save waits on the page session's fetch: other Tabs' input, state reads and stop proceed meanwhile.
        let save = method == "host.browser" && params["op"] == "save";
        // MP-08/MP-10: an idle App drain waits for page enqueue. Keep its
        // existing admission/cancellation, but release the controller mutex
        // while waiting so input, observations and App replies can proceed.
        // MP-08/MP-10/MP-11: a read-only state poll waits for the page's reconcile; input
        // must not queue behind it. The ledger ignores observations older than its newest.
        let state = method == "host.browser" && params["op"] == "state";
        // MP-08/MP-10: an implicit/zero-wait credit can still wait for a
        // reset snapshot or CDP. It must leave the same input lane free.
        let mirror_credit = method == "host.browser"
            && matches!(
                params["op"].as_str(),
                Some(
                    "mirror_next"
                        | "audio_subscribe"
                        | "audio_set_speaker"
                        | "audio_next"
                        | "audio_unsubscribe"
                )
            );
        // MP-08/MP-10/MP-11: native admission may wait for its first frame.
        // Keep the same response/cancellation identity while input resolves
        // its live target through this controller. Lease/policy checks remain
        // before dispatch and after readiness, as for other observations.
        let display_subscribe = method == "host.browser" && params["op"] == "display_subscribe";
        // r55: a selection note or the cursor under the pointer on a busy page waits for its renderer;
        // neither may hold the controller lock meanwhile. Row 1363: a film's request waits for its first picture.
        let note = method == "host.browser"
            && matches!(
                params["op"].as_str(),
                Some("note_selection" | "pointer_cursor" | "popup_region" | "display_film")
            );
        // Dropping a display stream releases its compositor on the controller, which can take seconds
        // (the Browser view does it right after a navigation paints): input must not queue behind it.
        let display_release = method == "host.browser" && params["op"] == "unsubscribe";
        let mut result = if method == "browser.app.agent" {
            // The page action may enqueue a `browser.app.calls` request while
            // running. Start its CDP request under the backend lock, then let
            // the UserAppViews pump drain and answer that call before waiting.
            let pending = backend.begin_app_view_request(method, params)?;
            drop(backend);
            pending.wait().map_err(crate::error::HostFailure::Other)
        } else if display
            || mirror_credit
            || display_subscribe
            || note
            || display_release
            || save
            || method == "browser.app.calls"
            || state
            || (method == "host.browser" && params["op"] == "input")
            // MP-08/MP-10: a navigation waits for the page's load; mirror credits and
            // state reads keep flowing meanwhile (mutations stay serial on the lane).
            || (method == "host.browser"
                && matches!(params["op"].as_str(), Some("navigate" | "resize" | "dialog")))
        {
            let signal = cancellation
                .clone()
                .unwrap_or_else(|| Arc::new(BrowserCancellation::default()));
            let pending = backend.begin_cancellable_mutation(method, &params, &signal)?;
            drop(backend);
            pending
                .wait(&signal)
                .map_err(crate::error::HostFailure::Other)
                .and_then(|response| response.into_host_result(method))
        } else {
            backend.host_request_cancellable(method, params, cancellation.clone())
        };
        crate::transport::kernel_browser_display::slow("rust_request", &op_label, requested);
        // An explicit `start` is the retry a failed start asks for; the controller launch above
        // does not see it when the controller stayed alive.
        if let Some(action) = action {
            let terminal = if cancellation
                .as_ref()
                .is_some_and(|cancel| cancel.requested())
            {
                EnvironmentActionTerminal::Cancelled
            } else if result.is_ok() {
                EnvironmentActionTerminal::Completed
            } else {
                EnvironmentActionTerminal::Failed
            };
            action.finish(terminal);
        }
        self.check_admission(admission)?;
        #[cfg(any(test, feature = "test-support"))]
        {
            let hook = self.inner.lock().unwrap().after_controller_check.take();
            if let Some(hook) = hook {
                hook();
            }
        }
        // Reconcile authority with full controller state before applying a
        // retained agent's projection; scoped inventory cannot remove another
        // actor's tabs or input ownership from the shared ledger.
        // Creation evidence belongs to the private controller seam. Never expose
        // it in the serialized client result. It extends a grant only to the agent whose
        // admitted input opened the Tab (below), never to the agent that happens to read it.
        let tab_creation_actions = result
            .as_mut()
            .ok()
            .and_then(|state| state.as_object_mut())
            .and_then(|state| {
                state.remove("_tab_openers");
                state.remove("_tab_creation_actions")
            })
            .unwrap_or(Value::Null);
        if let Ok(state) = &mut result {
            let mut ledger = model.lock().map_err(|_| "MD-3: actor lock poisoned")?;
            ledger.reconcile_inventory(state, &tab_creation_actions)?;
            if method == "host.browser" && request_params["op"] == "dialog" {
                if let Some(tab) = request_params["tab_id"].as_str() {
                    ledger.dialog_answered(&browser_actor(admission, &request_params), tab);
                }
            }
            // The observation order is controller-internal; replies keep their shape
            // (a Notes selection's own `observation` result passes through).
            if let Some(state) = state.as_object_mut() {
                state.remove("_observation");
            }
        }
        let mut recorded_subscription: Option<(Option<String>, String, String)> = None;
        if let Ok(payload) = &mut result {
            let mut ledger = model.lock().map_err(|_| "MD-3: actor lock poisoned")?;
            if admission.is_some_and(|a| a.revoked_in_actor_lock()) {
                return Err("MP-11: browser authority revoked".into());
            }
            // MP-08/MP-10/MP-11: update the existing desktop owner lease only
            // after protected host admission succeeds; Browser streams have
            // no desktop owner lease. Never retire ownership between IDs.
            if method == "host.browser" {
                if let (Some(actor), Some(old)) = (
                    request_params["observed_by"].as_str(),
                    request_params["subscription_id"].as_str(),
                ) {
                    let now = std::time::Instant::now();
                    if request_params["op"] == "display_suspend" {
                        ledger.suspend_desktop_viewer(actor, old, now)?;
                    } else if request_params["op"] == "display_resume"
                        && payload["source"]["kind"] == "desktop"
                    {
                        let new = payload["subscription_id"]
                            .as_str()
                            .ok_or("MP-11: invalid resumed desktop binding")?;
                        ledger.resume_desktop_viewer(actor, old, new, now)?;
                    }
                }
            }
            if request_params["op"] == "open" {
                if let Some(tab) = payload["tab_id"].as_str() {
                    let owner_room = if request_params["_person_tab"] == true {
                        None
                    } else {
                        request_params["_download_session"].as_str()
                    };
                    ledger.opened_tab_in_room(
                        browser_actor(admission, &request_params),
                        tab,
                        owner_room,
                    );
                }
            }
            if let Some(tab_id) = &reused_tab {
                if request_params["_person_tab"] == true {
                    ledger.opened_tab_in_room(
                        browser_actor(admission, &request_params),
                        tab_id,
                        None,
                    );
                }
                if let Some(object) = payload.as_object_mut() {
                    object.insert("tab_id".into(), tab_id.clone().into());
                }
            }
            ledger.project_tabs(payload);
            let owner_filter = TabOwnerFilter::from_param(&request_params["_owner_scope"]);
            filter_tabs(payload, &owner_filter);
            // The same lock hold as the projection: the digest and the `taken_over` marks are one snapshot.
            if request_params["state_wait"] == true {
                payload["_control"] = ledger.person_control().into();
            }
            if method == "host.browser"
                && matches!(
                    request_params["op"].as_str(),
                    Some("mirror_subscribe" | "display_subscribe" | "display_resume")
                )
            {
                let viewer = browser_actor(admission, &request_params);
                if matches!(
                    request_params["op"].as_str(),
                    Some("mirror_subscribe" | "display_subscribe")
                ) && request_params["target"]["kind"] != "browser_window"
                {
                    ledger.viewer_shows_tab(&viewer.actor_id);
                }
                if let Some(subscription_id) = payload["subscription_id"].as_str() {
                    let replaced = (request_params["op"] == "display_resume")
                        .then(|| {
                            request_params["subscription_id"]
                                .as_str()
                                .or_else(|| request_params["display_subscription_id"].as_str())
                                .map(str::to_owned)
                        })
                        .flatten();
                    recorded_subscription =
                        Some((replaced, subscription_id.to_owned(), viewer.actor_id));
                }
            }
        }
        if let Some((replaced, subscription_id, actor_id)) = recorded_subscription {
            let now = std::time::Instant::now();
            let mut state = self
                .inner
                .lock()
                .map_err(|_| "MD-2: browser host lock poisoned")?;
            if let Some(old) = replaced {
                state.remove_display_subscription(user, &old);
            }
            state.record_display_subscription(user, &subscription_id, &actor_id, now);
            state.touch_activity(user, now);
        }
        self.check_admission(admission)?;
        result
    }
    /// The Tabs this owner's open hand-off cards ask them to act in; their agents' native groups say so.
    pub fn set_attention(&self, user: &str, tabs: BTreeSet<String>) {
        if let Ok(model) = self.actor_model(user) {
            if let Ok(mut model) = model.lock() {
                model.set_attention(tabs);
            }
        }
    }
    /// Row 952: tabs held by an agent's open browser-region or hand-off card stay reserved for that agent.
    pub fn set_card_holders(&self, user: &str, holders: BTreeMap<String, EnvironmentActor>) {
        if let Ok(model) = self.actor_model(user) {
            if let Ok(mut model) = model.lock() {
                model.set_card_holders(holders);
            }
        }
    }
    /// Row 952: release active tab holds for any agent whose turn has ended so another agent can join the tab.
    /// Copies candidate agent IDs under the actor lock, queries turn liveness after releasing the lock
    /// (KERNEL_LOCK_DISCIPLINE), then reacquires only to drop idle holds.
    pub fn release_idle_agents(&self, user: &str, is_active: impl Fn(&str) -> bool) {
        let Ok(model) = self.actor_model(user) else {
            return;
        };
        let candidates = {
            let Ok(model) = model.lock() else {
                return;
            };
            model.held_idle_candidate_agent_ids()
        };
        if candidates.is_empty() {
            return;
        }
        let idle: BTreeSet<String> = candidates
            .into_iter()
            .filter(|agent_id| !is_active(agent_id))
            .collect();
        if idle.is_empty() {
            return;
        }
        let locked = model.lock();
        if let Ok(mut guard) = locked {
            guard.release_idle_agent_ids(&idle);
        }
    }
    /// MP-11 A07: Tabs reserved by pending or in-flight claimed owner hand-offs.
    pub fn set_handoff_reserved(&self, user: &str, reserved: HandoffTabReservation) {
        if let Ok(model) = self.actor_model(user) {
            if let Ok(mut model) = model.lock() {
                model.set_handoff_reserved(reserved);
            }
        }
    }
    pub fn actor_model(&self, user: &str) -> Result<Arc<Mutex<KernelBrowserActors>>, String> {
        // Same order as `lease_terminal`: a viewer that connected before the model existed is
        // registered here, so a takeover can move to it when the viewer that took it leaves.
        let leases = self
            .terminal_leases
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut state = self
            .inner
            .lock()
            .map_err(|_| "MD-3: actor registry lock poisoned")?;
        if !state.actors.contains_key(user) && state.actors.len() >= 16 {
            return Err("MD-3: browser user limit reached".into());
        }
        let opener_path = self
            .profile_root_with_owner(user, &state.account_owner)
            .join("chariox-tab-openers.json");
        Ok(state
            .actors
            .entry(user.into())
            .or_insert_with(|| {
                let mut model = KernelBrowserActors::default();
                // Row 548: a hot reload or restart rebuilds this model; the agents' Tabs stay theirs.
                model.persist_tab_openers(opener_path);
                for (_, viewer) in leases.keys().filter(|(leased, _)| leased == user) {
                    model.viewer_connected(EnvironmentActor::new(
                        viewer,
                        EnvironmentActorKind::Human,
                        "Human",
                    ));
                }
                Arc::new(Mutex::new(model))
            })
            .clone())
    }
    /// Who holds which Tabs of `user`'s person by takeover, as the digest a state read carries.
    /// Row 1379: whether the person's Browser was stopped on request (not lost, reaped or never started).
    pub fn stopped_on_request(&self, user: &str) -> bool {
        self.inner
            .lock()
            .is_ok_and(|state| state.stopped_by_request.contains(user))
    }
    pub fn person_control(&self, user: &str) -> Result<String, String> {
        let model = self.actor_model(user)?;
        let model = model.lock().map_err(|_| "MD-3: actor lock poisoned")?;
        Ok(model.person_control())
    }
    /// Protocol 556: park, outside the protection barrier, until a Browser state read could differ from
    /// the one taken at `after` (the host's signal count). `None`: no browser is running, nothing to wait for.
    pub fn state_signal(
        &self,
        user: &str,
        after: Option<u64>,
        wait_ms: u64,
    ) -> Result<Option<u64>, String> {
        let browser = self.backend(user)?;
        let params = serde_json::json!({"op":"state_signal","after":after,"wait_ms":wait_ms});
        let signal = Arc::new(BrowserCancellation::default());
        let pending = {
            let mut backend = browser
                .lock()
                .map_err(|_| "MD-2: browser operation lock poisoned")?;
            if !backend.host_is_live()? {
                return Ok(None);
            }
            backend.begin_cancellable_mutation("host.browser", &params, &signal)?
        };
        let reply = pending.wait(&signal).and_then(|response| {
            response
                .into_host_result("host.browser")
                .map_err(|error| error.to_string())
        })?;
        Ok(reply["signal"].as_u64())
    }
    /// Row 1347 / Row 2272: subscribe a remote viewer to a tab's Opus audio stream without implicitly
    /// starting a stopped browser. `speaker` controls whether the host machine also plays the tab
    /// on its own loudspeakers (true only when a same-computer viewer watches the same tab).
    pub fn audio_subscribe(
        &self,
        user: &str,
        tab_id: &str,
        generation: u64,
        speaker: bool,
    ) -> Result<Value, String> {
        let browser = self.backend(user)?;
        let params = serde_json::json!({
            "op": "audio_subscribe",
            "tab_id": tab_id,
            "generation": generation,
            "speaker": speaker,
        });
        let signal = Arc::new(BrowserCancellation::default());
        let pending = {
            let mut backend = browser
                .lock()
                .map_err(|_| "MD-2: browser operation lock poisoned")?;
            if !backend.host_is_live()? {
                return Err(
                    "MP-11: browser_unavailable: user browser controller is stopped or unavailable"
                        .into(),
                );
            }
            backend.begin_cancellable_mutation("host.browser", &params, &signal)?
        };
        pending.wait(&signal).and_then(|response| {
            response
                .into_host_result("host.browser")
                .map_err(|error| error.to_string())
        })
    }
    /// Row 2272: toggle host loudspeaker playback for an active remote audio capture without
    /// interrupting the remote Opus stream.
    pub fn audio_set_speaker(
        &self,
        user: &str,
        tab_id: &str,
        generation: u64,
        speaker: bool,
    ) -> Result<(), String> {
        let browser = self.backend(user)?;
        let params = serde_json::json!({
            "op": "audio_set_speaker",
            "tab_id": tab_id,
            "generation": generation,
            "speaker": speaker,
        });
        let signal = Arc::new(BrowserCancellation::default());
        let pending = {
            let mut backend = browser
                .lock()
                .map_err(|_| "MD-2: browser operation lock poisoned")?;
            if !backend.host_is_live()? {
                return Ok(());
            }
            backend.begin_cancellable_mutation("host.browser", &params, &signal)?
        };
        pending.wait(&signal).and_then(|response| {
            response
                .into_host_result("host.browser")
                .map(|_| ())
                .map_err(|error| error.to_string())
        })
    }
    /// Row 2272: record a same-computer `browser_audio` watcher; returns true if an active remote
    /// capture now needs its host speaker state synced.
    pub fn register_local_audio_watcher(&self, user: &str, tab_id: &str, generation: u64) -> bool {
        let Ok(mut state) = self.inner.lock() else {
            return false;
        };
        let entry = state
            .audio_audience
            .entry((user.to_owned(), tab_id.to_owned(), generation))
            .or_default();
        entry.local_watchers = entry.local_watchers.saturating_add(1);
        if entry.remote_watchers > 0
            && entry.applied_speaker.is_some()
            && entry.applied_speaker != Some(true)
            && !entry.syncing
        {
            entry.syncing = true;
            return true;
        }
        false
    }
    /// Row 2272: remove a same-computer `browser_audio` watcher; returns true if an active remote
    /// capture now needs its host speaker state synced.
    pub fn unregister_local_audio_watcher(
        &self,
        user: &str,
        tab_id: &str,
        generation: u64,
    ) -> bool {
        let Ok(mut state) = self.inner.lock() else {
            return false;
        };
        let key = (user.to_owned(), tab_id.to_owned(), generation);
        let Some(entry) = state.audio_audience.get_mut(&key) else {
            return false;
        };
        entry.local_watchers = entry.local_watchers.saturating_sub(1);
        if entry.local_watchers == 0 && entry.remote_watchers == 0 {
            state.audio_audience.remove(&key);
            return false;
        }
        let desired = entry.local_watchers > 0;
        if entry.remote_watchers > 0
            && entry.applied_speaker.is_some()
            && entry.applied_speaker != Some(desired)
            && !entry.syncing
        {
            entry.syncing = true;
            return true;
        }
        false
    }
    /// Row 2272: reserve a remote `browser_audio` watcher slot before `audio_subscribe` and return
    /// whether host speakers should play initially (true only when a same-computer viewer is open).
    pub fn begin_remote_audio_watcher(&self, user: &str, tab_id: &str, generation: u64) -> bool {
        let Ok(mut state) = self.inner.lock() else {
            return false;
        };
        let entry = state
            .audio_audience
            .entry((user.to_owned(), tab_id.to_owned(), generation))
            .or_default();
        entry.remote_watchers = entry.remote_watchers.saturating_add(1);
        entry.local_watchers > 0
    }
    /// Row 2272: record the host speaker state applied by `audio_subscribe`; returns true if a local
    /// viewer joined or left while `audio_subscribe` was in flight and a sync is now needed.
    pub fn finish_remote_audio_subscribe(
        &self,
        user: &str,
        tab_id: &str,
        generation: u64,
        initial_speaker: bool,
    ) -> bool {
        let Ok(mut state) = self.inner.lock() else {
            return false;
        };
        let key = (user.to_owned(), tab_id.to_owned(), generation);
        let Some(entry) = state.audio_audience.get_mut(&key) else {
            return false;
        };
        if entry.applied_speaker.is_none() {
            entry.applied_speaker = Some(initial_speaker);
        }
        let desired = entry.local_watchers > 0;
        if entry.remote_watchers > 0 && entry.applied_speaker != Some(desired) && !entry.syncing {
            entry.syncing = true;
            return true;
        }
        false
    }
    /// Row 2272: release a remote `browser_audio` watcher slot.
    pub fn unregister_remote_audio_watcher(&self, user: &str, tab_id: &str, generation: u64) {
        let Ok(mut state) = self.inner.lock() else {
            return;
        };
        let key = (user.to_owned(), tab_id.to_owned(), generation);
        let Some(entry) = state.audio_audience.get_mut(&key) else {
            return;
        };
        entry.remote_watchers = entry.remote_watchers.saturating_sub(1);
        if entry.remote_watchers == 0 {
            entry.applied_speaker = None;
            if entry.local_watchers == 0 && !entry.syncing {
                state.audio_audience.remove(&key);
            }
        }
    }
    /// Row 2272: cancel a reserved speaker sync when no async runtime is available to run it.
    pub fn cancel_audio_speaker_sync(&self, user: &str, tab_id: &str, generation: u64) {
        let Ok(mut state) = self.inner.lock() else {
            return;
        };
        let key = (user.to_owned(), tab_id.to_owned(), generation);
        if let Some(entry) = state.audio_audience.get_mut(&key) {
            entry.syncing = false;
            if entry.local_watchers == 0 && entry.remote_watchers == 0 {
                state.audio_audience.remove(&key);
            }
        }
    }
    /// Row 2272: serialize host speaker toggles for `(user, tab_id, generation)` until the browser
    /// host matches the current local-viewer presence (or no remote watchers remain).
    pub fn sync_audio_speaker(&self, user: &str, tab_id: &str, generation: u64) {
        struct SyncGuard<'a> {
            host: &'a KernelBrowserHost,
            key: (String, String, u64),
        }
        impl Drop for SyncGuard<'_> {
            fn drop(&mut self) {
                if let Ok(mut state) = self.host.inner.lock() {
                    if let Some(entry) = state.audio_audience.get_mut(&self.key) {
                        entry.syncing = false;
                        if entry.local_watchers == 0 && entry.remote_watchers == 0 {
                            state.audio_audience.remove(&self.key);
                        }
                    }
                }
            }
        }
        let key = (user.to_owned(), tab_id.to_owned(), generation);
        let _guard = SyncGuard {
            host: self,
            key: key.clone(),
        };
        loop {
            let desired = {
                let Ok(state) = self.inner.lock() else {
                    return;
                };
                let Some(entry) = state.audio_audience.get(&key) else {
                    return;
                };
                if entry.remote_watchers == 0 {
                    return;
                }
                let desired = entry.local_watchers > 0;
                if entry.applied_speaker == Some(desired) {
                    return;
                }
                desired
            };
            if self
                .audio_set_speaker(user, tab_id, generation, desired)
                .is_err()
            {
                return;
            }
            let Ok(mut state) = self.inner.lock() else {
                return;
            };
            let Some(entry) = state.audio_audience.get_mut(&key) else {
                return;
            };
            if entry.remote_watchers == 0 {
                entry.applied_speaker = None;
                return;
            }
            entry.applied_speaker = Some(desired);
        }
    }
    /// Row 1347: wait for the next batch of encoded Opus audio frames for `subscription_id` without holding
    /// the controller mutex or Vault protection barrier.
    pub fn audio_next(
        &self,
        user: &str,
        subscription_id: &str,
        wait_ms: u32,
        cancellation: &Arc<BrowserCancellation>,
    ) -> Result<Option<Value>, String> {
        let browser = self.backend(user)?;
        let params = serde_json::json!({
            "op": "audio_next",
            "subscription_id": subscription_id,
            "wait_ms": wait_ms,
        });
        let pending = {
            let mut backend = browser
                .lock()
                .map_err(|_| "MD-2: browser operation lock poisoned")?;
            if !backend.host_is_live()? {
                return Ok(None);
            }
            backend.begin_cancellable_mutation("host.browser", &params, cancellation)?
        };
        let reply = pending.wait(cancellation).and_then(|response| {
            response
                .into_host_result("host.browser")
                .map_err(|error| error.to_string())
        })?;
        Ok(Some(reply))
    }
    /// Row 1347: release a remote viewer's audio subscription on the browser host.
    pub fn audio_unsubscribe(&self, user: &str, subscription_id: &str) -> Result<(), String> {
        let browser = self.backend(user)?;
        let params = serde_json::json!({
            "op": "audio_unsubscribe",
            "subscription_id": subscription_id,
        });
        let signal = Arc::new(BrowserCancellation::default());
        let pending = {
            let mut backend = browser
                .lock()
                .map_err(|_| "MD-2: browser operation lock poisoned")?;
            if !backend.host_is_live()? {
                return Ok(());
            }
            backend.begin_cancellable_mutation("host.browser", &params, &signal)?
        };
        let _ = pending.wait(&signal);
        Ok(())
    }
    /// Row 1363: the screen locks. Takes every film off it; returns once they are gone.
    pub fn films_hide(&self, user: &str) -> Result<(), String> {
        let browser = self.backend(user)?;
        let signal = Arc::new(BrowserCancellation::default());
        let pending = {
            let mut backend = browser
                .lock()
                .map_err(|_| "MD-2: browser operation lock poisoned")?;
            if !backend.host_is_live()? {
                return Ok(());
            }
            let params = serde_json::json!({"op": "films_hide"});
            backend.begin_cancellable_mutation("host.browser", &params, &signal)?
        };
        pending
            .wait(&signal)?
            .into_host_result("host.browser")
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    /// Row 1764: one request about the sound of an App. `None`: no browser runs; the caller starts it the ordinary way.
    /// A sound that runs keeps a browser without Tabs from being stopped as idle.
    pub fn sound(&self, user: &str, params: &Value) -> Result<Option<Value>, String> {
        let browser = self.backend(user)?;
        let signal = Arc::new(BrowserCancellation::default());
        let pending = {
            let mut backend = browser
                .lock()
                .map_err(|_| "MD-2: browser operation lock poisoned")?;
            if !backend.host_is_live()? {
                return Ok(None);
            }
            backend.begin_cancellable_mutation("host.sound", params, &signal)?
        };
        let told = pending.wait(&signal).and_then(|response| {
            response
                .into_host_result("host.sound")
                .map_err(|error| error.to_string())
        })?;
        if matches!(
            told["state"].as_str(),
            Some("starting" | "playing" | "waiting")
        ) {
            self.inner
                .lock()
                .map_err(|_| "MD-2: browser host lock poisoned")?
                .touch_activity(user, std::time::Instant::now());
        }
        Ok(Some(told))
    }
    pub fn downloads_wait(&self, user: &str, params: &Value) -> Result<Option<Value>, String> {
        let browser = self.backend(user)?;
        let signal = Arc::new(BrowserCancellation::default());
        let method = "host.downloads.wait";
        let pending = {
            let mut backend = browser
                .lock()
                .map_err(|_| "browser operation lock poisoned")?;
            if !backend.host_is_live()? {
                return Ok(None);
            }
            backend.begin_cancellable_mutation(method, params, &signal)?
        };
        pending
            .wait(&signal)?
            .into_host_result(method)
            .map(Some)
            .map_err(|error| error.to_string())
    }

    /// A person holding one Tab of `user`'s browser.
    #[cfg(any(test, feature = "test-support"))]
    pub fn seed_person_takeover_for_test(&self, user: &str, actor: &str) {
        let model = self.actor_model(user).unwrap();
        model
            .lock()
            .unwrap()
            .reconcile(&serde_json::json!({"generation":1,"tabs":[{"tab_id":"host-tab-a","document_id":"d"}]}))
            .unwrap();
        self.request_takeover(
            user,
            EnvironmentActor::new(actor, EnvironmentActorKind::Human, "Human"),
            "host-tab-a",
            1,
        )
        .unwrap();
    }
    /// The idle sweep as it runs `idle` after the person's last input.
    #[cfg(any(test, feature = "test-support"))]
    pub fn reclaim_idle_takeovers_after_for_test(&self, idle: std::time::Duration) -> bool {
        self.reclaim_idle_takeovers_at(std::time::Instant::now() + idle)
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn request_takeover(
        &self,
        user: &str,
        actor: EnvironmentActor,
        tab: &str,
        generation: u64,
    ) -> Result<TakeoverOutcome, String> {
        self.request_takeover_admitted(user, actor, tab, generation, None)
    }
    pub fn request_takeover_admitted(
        &self,
        user: &str,
        actor: EnvironmentActor,
        tab: &str,
        generation: u64,
        admission: Option<&KernelBrowserAdmission>,
    ) -> Result<TakeoverOutcome, String> {
        self.check_admission(admission)?;
        let model = self.actor_model(user)?;
        let mut model = model.lock().map_err(|_| "MD-3: actor lock poisoned")?;
        if admission.is_some_and(|admission| admission.revoked_in_actor_lock()) {
            return Err("MP-11: browser authority revoked".into());
        }
        let actor_id = actor.actor_id.clone();
        let outcome = model.takeover(actor, tab, generation)?;
        let epoch = self.authority_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        drop(model);
        // A viewer input parked in the browser host lost its kernel action when it was parked: the previous owner's
        // waiting input ends with its authority. The takeover is not reported before the host has dropped it.
        let backend = self
            .inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .browsers
            .get(user)
            .cloned();
        if let Some(backend) = backend {
            if let Ok(mut backend) = backend.lock() {
                // An unreachable host has no parked input left to retire.
                let _ = backend.host_request(
                    "host.browser.retire_input",
                    serde_json::json!({"tab_id": tab, "except": actor_id, "epoch": epoch}),
                );
            }
        }
        Ok(outcome)
    }
    pub fn release_input(
        &self,
        user: &str,
        actor_id: &str,
        tab: &str,
        generation: u64,
    ) -> Result<(), String> {
        self.actor_model(user)?
            .lock()
            .map_err(|_| "MD-3: actor lock poisoned")?
            .release(actor_id, tab, generation)
    }
    pub fn actor_snapshot(&self, user: &str) -> Result<Value, String> {
        let model = self.actor_model(user)?;
        let mut model = model.lock().map_err(|_| "MD-3: actor lock poisoned")?;
        model.retire_lapsed_desktop_viewers(std::time::Instant::now());
        model.reclaim_idle_takeovers(std::time::Instant::now());
        Ok(model.snapshot())
    }

    /// What a card bound to `host_tab` meets now, from the user's actor model.
    pub fn card_tab_state(&self, user: &str, host_tab: &str) -> Result<Value, String> {
        let model = self.actor_model(user)?;
        let model = model.lock().map_err(|_| "MD-3: actor lock poisoned")?;
        Ok(model.card_tab_state(host_tab))
    }

    /// Ends every Tab takeover whose person went quiet, whichever viewer is open. True when one ended.
    pub fn reclaim_idle_takeovers(&self) -> bool {
        self.reclaim_idle_takeovers_at(std::time::Instant::now())
    }
    /// Non-blocking maintenance trigger: schedules an off-reactor idle browser reap only when
    /// at least one live user browser has exceeded `IDLE_BROWSER_TIMEOUT` with 0 open tabs, no
    /// desktop surface, and no active viewers.
    /// Refreshes activity and display-subscription expiry for an active L3 direct-frame stream or
    /// its lease handover so idle reaping never loops or stops a live viewed browser.
    pub fn touch_display_subscription(&self, user: &str, subscription_id: &str) {
        let mut state = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        state.touch_active_display_leases(
            user,
            &[subscription_id.to_string()],
            std::time::Instant::now(),
        );
    }

    pub fn schedule_idle_browser_reap(&self) {
        let now = std::time::Instant::now();
        let candidates = {
            let mut state = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if state.stopped || state.purges > 0 || state.idle_reap_in_flight {
                return;
            }
            let users = state.browsers.keys().cloned().collect::<Vec<_>>();
            let mut list = Vec::new();
            for user in users {
                let idle_enough = state
                    .last_activity
                    .get(&user)
                    .is_some_and(|at| now.saturating_duration_since(*at) >= IDLE_BROWSER_TIMEOUT);
                if idle_enough && !state.has_active_display_subscription(&user, now) {
                    let model = state.actors.get(&user).cloned();
                    list.push((user, model));
                }
            }
            list
        };
        if candidates.is_empty() {
            return;
        }
        // Check emptiness non-blockingly outside `self.inner` so idle browsers with open tabs or
        // an active Computer desktop never spawn a blocking task on every maintenance pass.
        let has_empty_candidate = candidates.iter().any(|(_, model)| match model {
            Some(model) => model
                .try_lock()
                .map(|mut ledger| ledger.is_idle_empty(now))
                .unwrap_or(false),
            None => true,
        });
        if !has_empty_candidate {
            return;
        }
        {
            let mut state = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if state.stopped || state.purges > 0 || state.idle_reap_in_flight {
                return;
            }
            state.idle_reap_in_flight = true;
        }
        let host = self.clone();
        drop(tokio::task::spawn_blocking(move || {
            struct ResetGuard(pub KernelBrowserHost);
            impl Drop for ResetGuard {
                fn drop(&mut self) {
                    self.0
                        .inner
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .idle_reap_in_flight = false;
                }
            }
            let _guard = ResetGuard(host.clone());
            host.reap_idle_browsers_at(std::time::Instant::now(), IDLE_BROWSER_TIMEOUT);
        }));
    }

    pub fn reap_idle_browsers_at(&self, now: std::time::Instant, idle_timeout: Duration) -> usize {
        let candidates = {
            let mut state = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if state.stopped || state.purges > 0 {
                return 0;
            }
            let users = state.browsers.keys().cloned().collect::<Vec<_>>();
            let mut list = Vec::new();
            for user in users {
                let idle_enough = state
                    .last_activity
                    .get(&user)
                    .is_some_and(|at| now.saturating_duration_since(*at) >= idle_timeout);
                if !idle_enough || state.has_active_display_subscription(&user, now) {
                    continue;
                }
                let Some(backend) = state.browsers.get(&user).cloned() else {
                    continue;
                };
                let lane = state
                    .mutation_lanes
                    .entry(user.clone())
                    .or_default()
                    .clone();
                let model = state.actors.get(&user).cloned();
                list.push((user, backend, lane, model));
            }
            list
        };
        let mut reaped = 0;
        for (user, backend, lane, model) in candidates {
            let Ok(_lane_guard) = lane.try_lock() else {
                continue;
            };
            let Ok(mut backend_guard) = backend.try_lock() else {
                continue;
            };
            if !matches!(backend_guard.host_is_live(), Ok(true)) {
                self.inner
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .clear_idle_tracking(&user);
                continue;
            }
            if let Some(active_leases) = backend_guard
                .direct_frames()
                .map(|frames| frames.active_lease_subscriptions())
                .filter(|leases| !leases.is_empty())
            {
                self.inner
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .touch_active_display_leases(&user, &active_leases, now);
                continue;
            }
            if let Some(model) = &model {
                let is_empty = model
                    .lock()
                    .map(|mut ledger| ledger.is_idle_empty(now))
                    .unwrap_or(false);
                if !is_empty {
                    continue;
                }
            }
            let still_idle = {
                let mut state = self.inner.lock().unwrap_or_else(|error| error.into_inner());
                !state.stopped
                    && state.purges == 0
                    && state
                        .last_activity
                        .get(&user)
                        .is_some_and(|at| now.saturating_duration_since(*at) >= idle_timeout)
                    && !state.has_active_display_subscription(&user, now)
            };
            if !still_idle {
                continue;
            }
            if backend_guard.stop().is_ok() {
                self.inner
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .clear_idle_tracking(&user);
                crate::logging::info_with_fields(
                    "daemon.kernel_browser",
                    "stopped idle kernel browser with no open tabs",
                    serde_json::json!({ "idle_timeout_secs": idle_timeout.as_secs() }),
                );
                reaped += 1;
            }
        }
        reaped
    }
    pub fn reclaim_idle_takeovers_at(&self, now: std::time::Instant) -> bool {
        let models = self
            .inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .actors
            .values()
            .cloned()
            .collect::<Vec<_>>();
        models.iter().fold(false, |ended, model| {
            let released = model
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .reclaim_idle_takeovers(now);
            ended | released
        })
    }

    pub fn disconnect_terminal(&self, user: &str, actor: &str) {
        let model = {
            let mut state = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if let Some(subscriptions) = state.display_subscriptions.get_mut(user) {
                subscriptions.retain(|_, (owner, _)| owner != actor);
                if subscriptions.is_empty() {
                    state.display_subscriptions.remove(user);
                }
            }
            state.actors.get(user).cloned()
        };
        if let Some(model) = model {
            model
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .disconnect(actor);
        }
        // Retire only this terminal's persistent native input/targets. Cleanup
        // is serialized behind any cancelled request and never starts a desktop.
        let (backend, lane) = {
            let state = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            (
                state.browsers.get(user).cloned(),
                state.retire_lanes.get(user).cloned(),
            )
        };
        let actor = actor.to_string();
        let observer = actor.clone();
        if let Some(backend) = backend {
            let retire = move |backend: &mut BrowserControllerProcessStdioBackend| {
                let _ = backend.host_request(
                    "host.computer.retire",
                    serde_json::json!({"observer":actor}),
                );
            };
            // Parked input must not outlive the terminal behind any operation in flight, whether or not the backend lock
            // is free: the controller can hold a barrier while its Rust lock is released.
            if let Some(lane) = lane {
                lane.retire_observer(&observer);
            }
            // Disconnect must not wait on a busy backend: retire now when it is free, else right behind the request in flight.
            let busy = match backend.try_lock() {
                Ok(mut backend) => {
                    retire(&mut backend);
                    false
                }
                Err(std::sync::TryLockError::Poisoned(error)) => {
                    retire(&mut error.into_inner());
                    false
                }
                Err(std::sync::TryLockError::WouldBlock) => true,
            };
            if busy {
                std::thread::spawn(move || {
                    if let Ok(mut backend) = backend.lock() {
                        retire(&mut backend);
                    }
                });
            }
        }
    }

    pub fn shutdown(&self) -> Result<(), String> {
        self.shutdown_with_budget(KERNEL_BROWSER_SHUTDOWN_BUDGET)
    }

    /// Row 1392: strictly bounded browser host shutdown. Drains in-flight presence gates and stops
    /// each browser controller within `budget`; if a lock or graceful `"shutdown"` hangs (for
    /// example on a saturated/wedged controller), force-kills the owned controller process group
    /// out-of-band, logs clearly, and returns `Ok(())` so kernel restart / hot reload continues.
    pub fn shutdown_with_budget(&self, budget: Duration) -> Result<(), String> {
        let deadline = Instant::now() + budget;
        let mut gates = Vec::new();
        let (browsers, mut shutdown_handles) = {
            let mut state = self
                .inner
                .lock()
                .map_err(|_| "MD-2: browser host lock poisoned")?;
            state.stopped = true;
            for presence in std::mem::take(&mut state.presence).into_values() {
                presence.fence.request_cancel();
                gates.push(presence.gate);
            }
            state.loaded.clear();
            state.retire_lanes.clear();
            (
                std::mem::take(&mut state.browsers),
                std::mem::take(&mut state.shutdown_handles),
            )
        };
        // An App call between its last check and its submission finishes before the host goes down,
        // bounded so a stuck App call can never deadlock kernel restart.
        let gate_deadline = Instant::now() + budget.min(KERNEL_BROWSER_GATE_DRAIN_CAP);
        for gate in gates {
            loop {
                match gate.try_lock() {
                    Ok(guard) => {
                        drop(guard);
                        break;
                    }
                    Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                        drop(poisoned.into_inner());
                        break;
                    }
                    Err(std::sync::TryLockError::WouldBlock) => {
                        if Instant::now() >= gate_deadline {
                            crate::logging::warn_with_fields(
                                "kernel_browser.shutdown",
                                "timed out waiting for in-flight browser App presence gate during shutdown; continuing teardown",
                                serde_json::json!({ "budget_ms": budget.as_millis() as u64 }),
                            );
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
            }
        }
        for (user, browser) in browsers {
            let handle = shutdown_handles.remove(&user);
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                crate::logging::warn_with_fields(
                    "kernel_browser.shutdown",
                    "kernel browser host shutdown budget exhausted; force-killing browser controller and continuing restart",
                    serde_json::json!({ "budget_ms": budget.as_millis() as u64 }),
                );
                if let Some(handle) = &handle {
                    handle.force_kill();
                }
                continue;
            }
            let (tx, rx) = mpsc::sync_channel(1);
            let spawn = std::thread::Builder::new()
                .name("chariox-browser-host-shutdown".into())
                .spawn(move || {
                    let result = browser
                        .lock()
                        .map_err(|_| "MD-2: browser operation lock poisoned".to_string())
                        .and_then(|mut backend| {
                            let remaining = deadline.saturating_duration_since(Instant::now());
                            backend.stop_within(remaining)
                        });
                    let _ = tx.send(result);
                });
            if let Err(error) = spawn {
                crate::logging::warn_with_fields(
                    "kernel_browser.shutdown",
                    "failed to spawn bounded browser host shutdown worker; force-killing browser controller",
                    serde_json::json!({ "error": error.to_string() }),
                );
                if let Some(handle) = &handle {
                    handle.force_kill();
                }
                continue;
            }
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    crate::logging::warn_with_fields(
                        "kernel_browser.shutdown",
                        "browser host stop returned an error during shutdown; force-killing any live controller and continuing restart",
                        serde_json::json!({ "error": error }),
                    );
                    if let Some(handle) = &handle {
                        handle.force_kill();
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    crate::logging::warn_with_fields(
                        "kernel_browser.shutdown",
                        "kernel browser host shutdown timed out; force-killing browser controller and continuing restart",
                        serde_json::json!({ "timeout_ms": budget.as_millis() as u64 }),
                    );
                    if let Some(handle) = &handle {
                        handle.force_kill();
                    }
                    // Give the worker thread a brief window to notice the broken pipes and unwind cleanly.
                    let _ = rx.recv_timeout(Duration::from_millis(200));
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    crate::logging::warn_with_fields(
                        "kernel_browser.shutdown",
                        "browser host shutdown worker exited unexpectedly; force-killing browser controller and continuing restart",
                        serde_json::json!({}),
                    );
                    if let Some(handle) = &handle {
                        handle.force_kill();
                    }
                }
            }
        }
        Ok(())
    }
}
/// MP-08/MP-10: kernel-only preflight that reads the request's own Tab live (the typed
/// client `State` has no `tab_id`); an all-tab reconcile waits for every busy page.
pub fn target_state(params: &Value) -> Value {
    serde_json::json!({"op":"state","tab_id":params["tab_id"],"generation":params["generation"]})
}
pub fn browser_actor(
    admission: Option<&KernelBrowserAdmission>,
    params: &Value,
) -> EnvironmentActor {
    if let Some(agent) = admission.and_then(|admission| admission.agent.as_deref()) {
        EnvironmentActor::new(
            format!("agent:{agent}"),
            EnvironmentActorKind::Agent,
            admission
                .and_then(|a| a.agent_label.as_deref())
                .unwrap_or("(no-name)"),
        )
    } else {
        EnvironmentActor::new(
            params["observed_by"].as_str().unwrap_or("kernel-adapter"),
            EnvironmentActorKind::Human,
            "Human",
        )
    }
}
pub struct BrowserActorAction {
    pub model: Arc<Mutex<KernelBrowserActors>>,
    pub id: String,
    pub cancellation: Arc<BrowserCancellation>,
    pub finished: bool,
}
impl BrowserActorAction {
    pub fn finish(mut self, terminal: EnvironmentActionTerminal) {
        self.model
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .finish(&self.id, terminal);
        self.finished = true;
    }
}
impl Drop for BrowserActorAction {
    fn drop(&mut self) {
        if !self.finished {
            self.cancellation.request_cancel();
            self.model
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .finish(&self.id, EnvironmentActionTerminal::Cancelled);
        }
    }
}
#[cfg(test)]
pub mod tests {
    use super::*;

    #[test]
    fn web_bot_auth_policy_change_rejects_material_prepared_before_a_browser_started() {
        let root = std::env::temp_dir().join(format!("wba-policy-{:032x}", rand::random::<u128>()));
        let host = KernelBrowserHost::new(root.clone());
        let revision = host.web_bot_auth_revision();
        host.update_web_bot_auth_policy(&[], false).unwrap();
        for material in [
            serde_json::json!({"policy_revision": revision}),
            serde_json::json!({"policy_revision": revision, "disabled": true}),
        ] {
            let error = host
                .protected_request(
                    "owner",
                    None,
                    "host.browser",
                    serde_json::json!({"op": "open", "url": "https://example.com",
                        "_web_bot_auth": material}),
                    Value::Null,
                )
                .unwrap_err();
            assert!(error.to_string().contains("Web Bot Auth policy changed"));
        }
        drop(host);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A hot reload keeps the user-domain tools a running agent listed.
    #[cfg(unix)]
    #[test]
    fn a_hot_reload_keeps_the_user_domain_tools_an_agent_loaded() {
        use KernelBrowserCapability::{Browser, Computer};
        let old = KernelBrowserHost::new(PathBuf::from("/unused/hot-reload-loaded-old"));
        old.load_for("owner", "agent", Computer);
        old.load_for("owner", "agent", Browser);
        let handover = serde_json::to_value(old.hand_over_loaded()).unwrap();

        let new = KernelBrowserHost::new(PathBuf::from("/unused/hot-reload-loaded-new"));
        new.adopt_loaded(serde_json::from_value(handover).unwrap());
        for capability in [Computer, Browser] {
            assert!(new.is_loaded_for("owner", "agent", capability));
            assert!(!new.is_loaded_for("owner", "other", capability));
        }
    }

    /// Row 664: a cold restart (a new host over the same root, no handover) keeps the tools an
    /// agent listed; an ended run's listing does not come back.
    #[test]
    fn row664_a_cold_restart_keeps_the_user_domain_tools_an_agent_loaded() {
        use KernelBrowserCapability::{Browser, Computer};
        let root = tempfile::tempdir().unwrap();
        let before = KernelBrowserHost::new(root.path().to_path_buf());
        before.load_for("owner", "agent", Browser);
        before.load_for("owner", "ended", Computer);
        before.revoke_agent("ended");
        drop(before);

        let after = KernelBrowserHost::new(root.path().to_path_buf());
        assert!(after.is_loaded_for("owner", "agent", Browser));
        assert!(!after.is_loaded_for("owner", "agent", Computer));
        assert!(!after.is_loaded_for("owner", "ended", Computer));
        after.revoke_agent("agent");
        let later = KernelBrowserHost::new(root.path().to_path_buf());
        assert!(!later.is_loaded("owner", "agent"));
    }

    /// Review 6010087630 P2: ending a run waits for an App call that passed its last check
    /// and is about to submit; nothing submits after the run has ended.
    #[test]
    fn ending_a_run_waits_for_an_app_call_between_its_last_check_and_its_submission() {
        use std::sync::atomic::{AtomicBool, AtomicUsize};
        use std::sync::mpsc::channel;
        let host = KernelBrowserHost::new(PathBuf::from("/unused/run-gate"));
        let fence = host.run_fence("owner", "agent");
        let submitted = Arc::new(AtomicUsize::new(0));
        let (entered_tx, entered_rx) = channel();
        let (release_tx, release_rx) = channel::<()>();
        let committing = {
            let (fence, submitted) = (fence.clone(), submitted.clone());
            std::thread::spawn(move || {
                fence.commit(|| {
                    // The final check passed; the submission has not happened yet.
                    entered_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    submitted.fetch_add(1, Ordering::SeqCst)
                })
            })
        };
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let ended = Arc::new(AtomicBool::new(false));
        let revoking = {
            let (host, ended) = (host.clone(), ended.clone());
            std::thread::spawn(move || {
                host.revoke_agent("agent");
                ended.store(true, Ordering::SeqCst);
            })
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !fence.cancelled() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(fence.cancelled(), "cancellation is requested at once");
        std::thread::sleep(Duration::from_millis(150));
        assert!(
            !ended.load(Ordering::SeqCst),
            "the run must not end while a call sits between its last check and its submission"
        );
        release_tx.send(()).unwrap();
        assert!(committing.join().unwrap().is_ok());
        revoking.join().unwrap();
        assert!(ended.load(Ordering::SeqCst));
        assert_eq!(submitted.load(Ordering::SeqCst), 1);
        assert!(fence
            .commit(|| submitted.fetch_add(1, Ordering::SeqCst))
            .is_err());
        assert_eq!(
            submitted.load(Ordering::SeqCst),
            1,
            "no submission after the run ended"
        );
    }

    // Row 548: after a hot reload (a new host over the same profile) the agent's Tab is still the agent's.
    #[test]
    fn row548_a_new_host_names_the_agents_tabs_the_agents() {
        let root = tempfile::tempdir().unwrap();
        let user = "user-548";
        let inventory =
            serde_json::json!({"generation":1,"tabs":[{"tab_id":"host-1","document_id":"a"}]});
        let first = KernelBrowserHost::new(root.path().to_path_buf());
        std::fs::create_dir_all(first.profile_root(user)).unwrap();
        {
            let model = first.actor_model(user).unwrap();
            let mut model = model.lock().unwrap();
            model.reconcile(&inventory).unwrap();
            model.opened_tab(
                EnvironmentActor::new("agent:a", EnvironmentActorKind::Agent, "a"),
                "host-1",
            );
        }
        let second = KernelBrowserHost::new(root.path().to_path_buf());
        let model = second.actor_model(user).unwrap();
        let mut model = model.lock().unwrap();
        let mut state = inventory.clone();
        model.reconcile(&state).unwrap();
        model.project_tabs(&mut state);
        assert_eq!(state["tabs"][0]["opened_by"]["actor_id"], "agent:a");
    }

    #[test]
    fn mp08_mp10_mp11_a07_owner_handoff_keeps_authenticated_actor_after_takeover() {
        let mut model = KernelBrowserActors::default();
        model.reconcile(&serde_json::json!({"generation":1,"tabs":[{"tab_id":"host-tab-a","document_id":"doc-a"}]})).unwrap();
        let actor = "terminal:owner-scoped-view";
        model
            .takeover(
                EnvironmentActor::new(actor, EnvironmentActorKind::Human, "Human"),
                "host-tab-a",
                1,
            )
            .unwrap();
        let target = crate::session::HandoffTarget {
            tab_id: "host-tab-a".into(),
            generation: 1,
            document_id: "doc-a".into(),
            node_ref: "backend:5".into(),
            origin: "https://www.hetzner.com".into(),
            path: "/firewalls".into(),
            label: "Save".into(),
        };
        let params = crate::runtime::state::KernelRuntimeState::handoff_input_params(
            &target,
            actor,
            crate::session::HandoffKind::Click,
            crate::runtime::browser_controller_action::BrowserLocatorAction::Click,
            "https://www.hetzner.com/firewalls",
        );
        assert!(
            model.begin(browser_actor(None, &params), &params).is_ok(),
            "MP-08/MP-10/MP-11 A07: a scoped owner action uses the authenticated takeover actor, never the shared kernel-adapter identity"
        );
    }

    #[test]
    fn mp08_mp10_mp11_a07_owner_handoff_preserves_inflight_terminal_lifetime_authority() {
        let host = KernelBrowserHost::new(PathBuf::from("/unused/owner-handoff-lifetime"));
        let lifetime = crate::runtime::command::TerminalLifetime::default();
        let admission = host
            .admit_terminal("owner", lifetime.clone())
            .with_authority(|| true);
        assert!(!admission.cancellation.requested());
        lifetime.cancel();
        assert!(
            admission.cancellation.requested(),
            "physical dispatch must see terminal disconnect through the added hand-off fence"
        );
    }

    #[test]
    fn revoking_an_agent_cancels_its_admission_and_drops_its_tool_listing() {
        let host = KernelBrowserHost::new(PathBuf::from("/unused/mdaccess"));
        host.load_for(
            "owner",
            "waiting-agent",
            crate::runtime::kernel_browser_host::KernelBrowserCapability::Browser,
        );
        let admission = host.admit("owner", "waiting-agent").unwrap();
        assert!(host.is_loaded("owner", "waiting-agent"));
        assert!(host.check_admission(Some(&admission)).is_ok());
        host.revoke_agent("waiting-agent");
        assert!(host.check_admission(Some(&admission)).is_err());
    }
    #[test]
    fn retained_host_cannot_restart_after_shutdown() {
        let host = KernelBrowserHost::new(PathBuf::from("/tmp/mdint-stopped-host"));
        let retained = host.clone();
        host.shutdown().unwrap();
        assert!(retained
            .protected_request(
                "alice",
                None,
                "host.browser",
                serde_json::json!({"op":"start"}),
                Value::Null
            )
            .is_err());
    }
    #[test]
    fn profile_selection_is_private_stable_and_user_separated() {
        let host = KernelBrowserHost::new(PathBuf::from("/tmp/md2-state"));
        assert_eq!(
            host.profile_root("user/../../a"),
            host.profile_root("user/../../a")
        );
        assert_ne!(host.profile_root("a"), host.profile_root("b"));
        assert_eq!(
            host.profile_root("user/../../a").parent(),
            Some(host.root.as_path())
        );
    }
    #[test]
    fn an_old_admission_stays_cancelled_after_the_agent_runs_again() {
        let host = KernelBrowserHost::new(PathBuf::from("/unused/md3-focus-epoch"));
        host.load_for(
            "a",
            "agent1",
            crate::runtime::kernel_browser_host::KernelBrowserCapability::Browser,
        );
        let old = host.admit("a", "agent1").unwrap();
        host.revoke_agent("agent1");
        host.load_for(
            "a",
            "agent1",
            crate::runtime::kernel_browser_host::KernelBrowserCapability::Browser,
        );
        assert!(host.check_admission(Some(&old)).is_err());
        assert!(host
            .protected_request_admitted(
                "a",
                Some(&old),
                "host.browser",
                serde_json::json!({"op":"stop"}),
                Value::Null
            )
            .is_err());
        assert!(host.inner.lock().unwrap().browsers.is_empty());
        let current = host.admit("a", "agent1").unwrap();
        assert!(host.check_admission(Some(&current)).is_ok());
        host.revoke_agent("agent1");
        assert!(host.check_admission(Some(&current)).is_err());
    }
    #[test]
    fn an_admission_needs_no_grant_and_survives_other_agents_ending() {
        let host = KernelBrowserHost::new(PathBuf::from("/unused/md3-focus-users"));
        let admission = host.admit("a", "agent1").unwrap();
        host.revoke_agent("agent2");
        assert!(host.check_admission(Some(&admission)).is_ok());
    }
    #[test]
    fn revocation_requests_cancellation_and_is_scoped_to_the_agent() {
        let host = KernelBrowserHost::new(PathBuf::from("/unused/md3-cancellation"));
        host.load_for(
            "a",
            "agent1",
            crate::runtime::kernel_browser_host::KernelBrowserCapability::Browser,
        );
        host.load_for(
            "b",
            "agent2",
            crate::runtime::kernel_browser_host::KernelBrowserCapability::Browser,
        );
        let first = host.admit("a", "agent1").unwrap();
        let second = host.admit("b", "agent2").unwrap();
        host.revoke_agent("agent1");
        assert!(first.cancellation.requested());
        assert!(!second.cancellation.requested());
        assert!(host.check_admission(Some(&second)).is_ok());
        host.revoke_agent("agent2");
        assert!(second.cancellation.requested());
    }
    #[test]
    fn authority_revocation_cancels() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let host = KernelBrowserHost::new(PathBuf::from("/unused/md3-authority"));
        host.load_for(
            "a",
            "agent1",
            crate::runtime::kernel_browser_host::KernelBrowserCapability::Browser,
        );
        let valid = Arc::new(AtomicBool::new(true));
        let check = valid.clone();
        let admission = host
            .admit("a", "agent1")
            .unwrap()
            .with_authority(move || check.load(Ordering::Acquire));
        assert!(host.check_admission(Some(&admission)).is_ok());
        valid.store(false, Ordering::Release);
        assert!(admission.cancellation.requested());
        assert!(host.check_admission(Some(&admission)).is_err());
    }
}

#[cfg(test)]
pub mod actor_tests;
#[cfg(test)]
pub mod dialog_tests;
#[cfg(test)]
pub mod h264_tests;
#[cfg(test)]
pub mod restart_tests;

pub mod account_owner;
pub mod person_input;
pub mod presence;
pub mod profile_cleanup;
pub mod terminal_lease;
pub use terminal_lease::TerminalLease;
#[cfg(test)]
pub mod tabs_tests;

#[cfg(test)]
pub mod computer_tests;

pub mod computer;
