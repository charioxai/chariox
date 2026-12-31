// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! An owner's agents use the owner's kernel browser, Computer and Apps with no
//! grant, focus, lifetime or delegation. The host only remembers, per agent,
//! the fence that cancels its in-flight calls when its run ends, and the
//! subscription scope the controller retires with it. Browser tabs use shorter
//! scopes because the same run can serve successive turns.
use super::*;

/// What the host keeps for one running agent of an owner.
pub struct AgentPresence {
    pub fence: Arc<BrowserCancellation>,
    /// Held by an App call from its last check through its submission; ending the run waits for it.
    pub gate: Arc<Mutex<()>>,
    pub scope: String,
    pub(super) browser_turns: BTreeMap<String, String>,
}

impl AgentPresence {
    pub(super) fn new() -> Self {
        Self {
            fence: Arc::new(BrowserCancellation::default()),
            gate: Arc::default(),
            browser_turns: BTreeMap::new(),
            scope: format!("agent-{:032x}", rand::random::<u128>()),
        }
    }
}

impl KernelBrowserHost {
    /// The agent lists the browser or Computer tools. This only changes the
    /// catalog; calls are never refused for not having loaded.
    pub fn load_for(&self, user: &str, agent: &str, capability: KernelBrowserCapability) {
        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if state.loaded.insert((user.into(), agent.into(), capability)) {
            self.write_loaded(&state.loaded);
        }
        drop(state);
        crate::runtime::state::notify_mcp_catalog_changed();
    }
    /// Row 664: the listing is kept beside the browser state, so a cold restart lists the
    /// same tools for an agent whose conversation resumes. Without it the resumed agent was
    /// told its browser tools were gone and stopped its browser task.
    fn write_loaded(&self, loaded: &BTreeSet<(String, String, KernelBrowserCapability)>) {
        let path = self.root.join(LOADED_FILE);
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(&self.root)?;
            let temporary = path.with_extension("json.tmp");
            std::fs::write(&temporary, serde_json::to_vec(loaded)?)?;
            std::fs::rename(&temporary, &path)
        };
        if let Err(error) = write() {
            crate::logging::warn_with_fields(
                "kernel_browser",
                "the agents' browser tool listing could not be kept for a restart",
                serde_json::json!({ "error": error.to_string() }),
            );
        }
    }
    pub fn is_loaded_for(
        &self,
        user: &str,
        agent: &str,
        capability: KernelBrowserCapability,
    ) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .loaded
            .contains(&(user.into(), agent.into(), capability))
    }
    pub fn is_loaded(&self, user: &str, agent: &str) -> bool {
        self.is_loaded_for(user, agent, KernelBrowserCapability::Browser)
    }
    /// Fails only when the browser host is shut down.
    pub fn admit(&self, user: &str, agent: &str) -> Result<KernelBrowserAdmission, String> {
        self.admit_for(user, agent, KernelBrowserCapability::Browser)
    }
    pub fn admit_for(
        &self,
        user: &str,
        agent: &str,
        capability: KernelBrowserCapability,
    ) -> Result<KernelBrowserAdmission, String> {
        let mut state = self
            .inner
            .lock()
            .map_err(|_| "MD-3: browser host lock poisoned")?;
        let presence = state
            .presence
            .entry((user.into(), agent.into()))
            .or_insert_with(AgentPresence::new);
        let fence = presence.fence.clone();
        Ok(KernelBrowserAdmission {
            user: user.into(),
            agent: Some(agent.into()),
            agent_label: None,
            browser_prompt_id: None,
            capability,
            epoch: fence.clone(),
            cancellation: fence,
            terminal_lifetime: None,
            handoff_reserved: None,
        })
    }
    /// The fence the next call of this agent runs under.
    pub fn run_fence(&self, user: &str, agent: &str) -> AgentRunFence {
        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let presence = state
            .presence
            .entry((user.into(), agent.into()))
            .or_insert_with(AgentPresence::new);
        AgentRunFence {
            cancellation: presence.fence.clone(),
            gate: presence.gate.clone(),
        }
    }
    /// An agent names a Tab or starts, stops or opens; it never names a stream, which only the
    /// person's viewer owns.
    pub fn scope_browser_request(
        &self,
        admission: Option<&KernelBrowserAdmission>,
        params: &Value,
    ) -> Result<(), String> {
        if admission.is_none_or(|admission| admission.agent.is_none()) {
            return Ok(());
        }
        if params["subscription_id"].is_string() {
            return Err("MP-11: foreign browser subscription".into());
        }
        if !params["tab_id"].is_string()
            && !matches!(
                params["op"].as_str(),
                Some("state" | "start" | "stop" | "restart" | "open")
            )
        {
            return Err("MP-11: a browser request must name a tab".into());
        }
        Ok(())
    }
    pub fn subscription_scope(state: &mut HostState, user: &str, agent: &str) -> String {
        state
            .presence
            .entry((user.into(), agent.into()))
            .or_insert_with(AgentPresence::new)
            .scope
            .clone()
    }
    /// The agent's run ended (agent removed, session ended, run replaced):
    /// cancel its in-flight calls, retire its subscriptions and its listing.
    pub fn revoke_agent(&self, agent: &str) {
        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let keys: Vec<_> = state
            .presence
            .keys()
            .filter(|(_, id)| id == agent)
            .cloned()
            .collect();
        let mut retired = Vec::new();
        let mut gates = Vec::new();
        for key in keys {
            if let Some(presence) = state.presence.remove(&key) {
                presence.fence.request_cancel();
                gates.push(presence.gate);
                let mut scopes = vec![presence.scope];
                scopes.extend(presence.browser_turns.into_values());
                retired.push((state.browsers.get(&key.0).cloned(), scopes));
            }
        }
        let listed = state.loaded.len();
        state.loaded.retain(|(_, id, _)| id != agent);
        if state.loaded.len() != listed {
            self.write_loaded(&state.loaded);
        }
        let models: Vec<_> = state.actors.values().cloned().collect();
        drop(state);
        // Cancellation is already requested, so no further submission starts. An App call that
        // passed its last check holds its gate until it has submitted: wait for it here, so the
        // run has ended only when nothing of it can still enter an App worker.
        for gate in gates {
            drop(gate.lock().unwrap_or_else(|e| e.into_inner()));
        }
        // Take the actor models after releasing the host lock: authority callbacks hold a
        // model while they read the host.
        for model in models {
            model
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .disconnect(&format!("agent:{agent}"));
        }
        for (backend, scopes) in retired {
            Self::retire_scopes(backend, scopes);
        }
        crate::runtime::state::notify_mcp_catalog_changed();
    }
    /// Never query prompt state under the host lock. A new turn can start while
    /// checking, so retire only scopes from the original snapshot.
    pub fn release_ended_browser_turns(
        &self,
        user: &str,
        agent: &str,
        current: impl FnOnce() -> Result<Option<String>, crate::error::DaemonError>,
    ) {
        let key = (user.to_owned(), agent.to_owned());
        let candidates = {
            let state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(presence) = state.presence.get(&key) else {
                return;
            };
            if presence.browser_turns.is_empty() {
                return;
            }
            presence.browser_turns.clone()
        };
        let Ok(current) = current() else { return };
        if candidates.keys().all(|id| Some(id) == current.as_ref()) {
            return;
        }
        let mut retired = Vec::new();
        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(presence) = state.presence.get_mut(&key) else {
            return;
        };
        for (id, scope) in candidates {
            if current.as_ref() != Some(&id) && presence.browser_turns.get(&id) == Some(&scope) {
                presence.browser_turns.remove(&id);
                retired.push(scope);
            }
        }
        let backend = state.browsers.get(user).cloned();
        drop(state);
        Self::retire_scopes(backend, retired);
    }
    /// Agents of every owner that currently hold a presence.
    pub fn running_agents(&self) -> Vec<(String, String)> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .presence
            .keys()
            .cloned()
            .collect()
    }
    /// What a hot reload hands over: the tools each agent listed.
    #[cfg(unix)]
    pub fn hand_over_loaded(&self) -> LoadedHandover {
        LoadedHandover(
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .loaded
                .iter()
                .cloned()
                .collect(),
        )
    }
    #[cfg(unix)]
    pub fn adopt_loaded(&self, handover: LoadedHandover) {
        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        state.loaded.extend(handover.0);
        self.write_loaded(&state.loaded);
        drop(state);
        crate::runtime::state::notify_mcp_catalog_changed();
    }
    pub fn retire_scopes(
        backend: Option<Arc<Mutex<BrowserControllerProcessStdioBackend>>>,
        scopes: Vec<String>,
    ) {
        if scopes.is_empty() {
            return;
        }
        if let Some(backend) = backend {
            std::thread::spawn(move || {
                if let Ok(mut backend) = backend.lock() {
                    // Internal cleanup never starts/restarts a browser or observes pixels.
                    let _ = backend.host_request(
                        "host.revoke_subscriptions",
                        serde_json::json!({"subscription_owners":scopes}),
                    );
                }
            });
        }
    }
    /// A cancelled run fence fails the call it admitted.
    pub fn check_admission(
        &self,
        admission: Option<&KernelBrowserAdmission>,
    ) -> Result<(), String> {
        match admission {
            Some(admission) if admission.cancellation.requested() => {
                Err("The browser call was cancelled because the agent's run ended".into())
            }
            _ => Ok(()),
        }
    }
}

const LOADED_FILE: &str = "loaded-tools.json";

/// The tools each agent listed before the kernel stopped; an unreadable file lists none.
pub fn read_loaded(root: &std::path::Path) -> BTreeSet<(String, String, KernelBrowserCapability)> {
    std::fs::read(root.join(LOADED_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

#[cfg(unix)]
pub use chariox_kernel_base::boundary_types::LoadedHandover;
