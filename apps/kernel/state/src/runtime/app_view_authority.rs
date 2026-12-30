//! MP-08/MP-11: a view call retains the agent's installation and AppView grants.
use crate::{
    agent::{AgentInstance, AgentService, AgentServiceStore},
    extension::ExtensionKind,
    local::AppViewChannelError,
    runtime::kernel_browser_host::AgentRunFence,
};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

type AgentGrantCheck = Arc<dyn Fn(&AgentService) -> bool + Send + Sync>;
type LiveAuthorityGuard = Arc<dyn Fn() -> bool + Send + Sync>;
#[derive(Clone)]
pub struct AppViewAuthority {
    agent: Option<(AgentServiceStore, AgentGrantCheck)>,
    browser: Option<AgentRunFence>,
    installation: Option<(Arc<AtomicU64>, u64)>,
    live_guard: Option<LiveAuthorityGuard>,
}
impl AppViewAuthority {
    pub fn new(
        agents: AgentServiceStore,
        agent: Option<&AgentInstance>,
        installation: &str,
        browser: Option<AgentRunFence>,
        installation_epoch: Option<Arc<AtomicU64>>,
    ) -> Self {
        let retained_epoch = installation_epoch.map(|epoch| {
            let revision = epoch.load(Ordering::Acquire);
            (epoch, revision)
        });
        let agent = agent.map(|agent| {
            let admitted = agent
                .extension_grants()
                .iter()
                .find(|grant| grant.kind == ExtensionKind::App && grant.name == installation)
                .cloned();
            let (id, session, owner, installation) = (
                agent.id().to_owned(),
                agent.session_id().to_owned(),
                agent.owner_user_id().to_owned(),
                installation.to_owned(),
            );
            let check: AgentGrantCheck = Arc::new(move |agents| {
                agents.get_agent(&id).is_ok_and(|current| {
                    current.session_id() == session
                        && current.owner_user_id() == owner
                        && current.has_extension_grant(ExtensionKind::App, &installation)
                        && admitted
                            .as_ref()
                            .is_some_and(|grant| current.extension_grants().contains(grant))
                })
            });
            (agents, check)
        });
        Self {
            agent,
            browser,
            installation: retained_epoch,
            live_guard: None,
        }
    }

    /// Attaches a dynamic eligibility check evaluated outside `agent_store.read()` (used for
    /// headless Assistant App views without an explicit grant so a live phone call or Room
    /// share cancels waiting view calls immediately without introducing lock-order inversion).
    pub fn with_live_guard(mut self, guard: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        self.live_guard = Some(Arc::new(guard));
        self
    }

    pub fn check(&self) -> Result<(), AppViewChannelError> {
        self.commit(|| Ok(()))
    }
    /// Both authority locks remain held through the enqueue/reply commit. The
    /// durable queue budget reads only the retained atomic epoch and deadline.
    pub fn commit<T>(
        &self,
        call: impl FnOnce() -> Result<T, AppViewChannelError>,
    ) -> Result<T, AppViewChannelError> {
        if self.is_cancelled() {
            return Err(not_granted());
        }
        self.with_agent(|| match &self.browser {
            Some(grant) => grant.commit(call).map_err(|_| not_granted())?,
            None => call(),
        })
    }
    /// Installation authority spans the writer wait. Browser authority commits
    /// inside the retained operation budget at its actual enqueue boundary.
    pub fn enqueue<T>(
        &self,
        call: impl FnOnce() -> Result<T, AppViewChannelError>,
    ) -> Result<T, AppViewChannelError> {
        if self.is_cancelled() {
            return Err(not_granted());
        }
        self.with_agent(call)
    }
    fn with_agent<T>(
        &self,
        call: impl FnOnce() -> Result<T, AppViewChannelError>,
    ) -> Result<T, AppViewChannelError> {
        if self.is_cancelled() {
            return Err(not_granted());
        }
        let agents = self.agent.as_ref().map(|(store, _)| store.read());
        if self.is_epoch_or_browser_cancelled() {
            return Err(not_granted());
        }
        if let (Some(agents), Some((_, check))) = (&agents, &self.agent) {
            if !check(agents) {
                return Err(not_granted());
            }
        }
        call()
    }

    fn is_epoch_or_browser_cancelled(&self) -> bool {
        self.installation
            .as_ref()
            .is_some_and(|(epoch, revision)| epoch.load(Ordering::Acquire) != *revision)
            || self.browser.as_ref().is_some_and(|grant| grant.cancelled())
    }

    /// Lock-free installation and browser epochs (plus any live guard) cancel waits permanently.
    pub fn is_cancelled(&self) -> bool {
        self.is_epoch_or_browser_cancelled()
            || self
                .live_guard
                .as_ref()
                .is_some_and(|still_allowed| !still_allowed())
    }
    pub async fn cancelled(&self) {
        while !self.is_cancelled() {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }
}
pub fn not_granted() -> AppViewChannelError {
    AppViewChannelError {
        code: "AGENT_APP_NOT_GRANTED".into(),
        message: "This agent has no grant for this App; the owner can grant it the App".into(),
    }
}
