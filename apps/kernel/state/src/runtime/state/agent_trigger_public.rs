//! Row 2091: what a stranger gets at an agent's public address. Such a caller has no account and no
//! paired key; Cloud's ticket only names the address and the browser's own key. This is the one
//! place that answers them: a fixed list of the visitor page's requests, for that one address,
//! always as a visitor and never as a program. Everything else is refused before it reaches the
//! code that serves the owner's clients.
use super::agent_trigger_http::http_error;
use super::KernelRuntimeState;
use crate::error::DaemonError;
use crate::local::{
    AgentTriggerInvocation, LocalDaemonRequest, LocalDaemonResponse,
    ReadAgentTriggerTranscriptRequest,
};
use std::collections::{HashMap, VecDeque};

const SUBJECT: &str = "agent-trigger";

/// Requests strangers may send to one address in 24 hours: they spend the owner's account.
pub const DAY_REQUESTS: u64 = 200;
pub const DAY_MS: u64 = 24 * 60 * 60 * 1000;
/// One browser sends three messages at once and then one in ten seconds. A stranger can make
/// another key, so the address has a limit of its own, too.
const BROWSER_MESSAGES: Allowance = Allowance::new(3, 10_000);
const ADDRESS_MESSAGES: Allowance = Allowance::new(20, 2_000);
/// Reads cost no turn, but they cost this machine work.
const BROWSER_READS: Allowance = Allowance::new(60, 500);
const ADDRESS_READS: Allowance = Allowance::new(600, 50);
/// Browsers remembered per address; the one that asked longest ago is forgotten first.
pub const BROWSERS: usize = 1_000;

/// The one address a visitor's ticket is for, as Cloud signed it into the ticket's subject.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicAddress {
    session_id: String,
    trigger_id: String,
}

impl PublicAddress {
    pub fn from_ticket_subject(subject: &str) -> Option<Self> {
        let mut parts = subject.split(':');
        let (kind, session_id, trigger_id) = (parts.next()?, parts.next()?, parts.next()?);
        (kind == SUBJECT && !session_id.is_empty() && !trigger_id.is_empty())
            .then_some(())
            .filter(|()| parts.next().is_none())
            .map(|()| Self {
                session_id: session_id.into(),
                trigger_id: trigger_id.into(),
            })
    }

    fn is(&self, session_id: &str, trigger_id: &str) -> bool {
        self.session_id == session_id && self.trigger_id == trigger_id
    }

    /// Whether the visitor's page sends such a request for this address. The list is closed: a
    /// request that is not on it is refused, also one that a later version adds.
    pub fn takes(&self, request: &LocalDaemonRequest) -> bool {
        match request {
            LocalDaemonRequest::OpenAgentTriggerVisitor(r) => self.is(&r.session_id, &r.trigger_id),
            LocalDaemonRequest::ReadAgentTriggerTranscript(r) => {
                self.is(&r.session_id, &r.trigger_id)
            }
            LocalDaemonRequest::ReadAgentTriggerReply(r) => self.is(&r.session_id, &r.trigger_id),
            LocalDaemonRequest::ReadAgentTriggerPicture(r) => self.is(&r.session_id, &r.trigger_id),
            // Without `visitor` it would be a program's request and reach the owner's own agent.
            // The page has a message box: no body, no headers, one text.
            LocalDaemonRequest::InvokeAgentTrigger(r) => {
                self.is(&r.session_id, &r.trigger_id)
                    && r.visitor.is_some()
                    && r.http.is_none()
                    && r.input.as_object().is_some_and(|input| {
                        input.len() == 1
                            && input
                                .get("prompt")
                                .and_then(serde_json::Value::as_str)
                                .is_some_and(|text| !text.trim().is_empty())
                    })
            }
            // It names no trigger; whose request it is, is checked when it is served.
            LocalDaemonRequest::ResendTriggerDelivery(r) => {
                r.session_id == self.session_id && r.visitor.is_some()
            }
            _ => false,
        }
    }
}

/// A number of requests at once, and one more after each `refill_ms`.
#[derive(Clone, Copy)]
struct Allowance {
    burst: u64,
    refill_ms: u64,
}

impl Allowance {
    const fn new(burst: u64, refill_ms: u64) -> Self {
        Self { burst, refill_ms }
    }

    fn window_ms(self) -> u64 {
        self.burst * self.refill_ms
    }
}

/// When the allowance is whole again; `burst` requests fit in the time before that.
#[derive(Debug, Default, Clone, Copy)]
struct Used {
    whole_at_ms: u64,
}

impl Used {
    fn fits(self, allowance: Allowance, now_ms: u64) -> bool {
        self.whole_at_ms.max(now_ms) + allowance.refill_ms <= now_ms + allowance.window_ms()
    }

    fn take(&mut self, allowance: Allowance, now_ms: u64) {
        self.whole_at_ms = self.whole_at_ms.max(now_ms) + allowance.refill_ms;
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct Visits {
    messages: Used,
    reads: Used,
}

impl Visits {
    fn of(&mut self, message: bool) -> &mut Used {
        if message {
            &mut self.messages
        } else {
            &mut self.reads
        }
    }
}

#[derive(Debug, Default)]
struct AddressVisits {
    all: Visits,
    browsers: HashMap<String, Visits>,
    /// Oldest first.
    order: VecDeque<String>,
}

/// What strangers asked of each address lately. Kept in memory: a restart gives everybody a new
/// allowance, the day's limit stays.
#[derive(Debug, Default)]
pub struct PublicVisits(HashMap<(String, String), AddressVisits>);

impl PublicVisits {
    /// Counts the request when both the browser and the address still have room for it. A refused
    /// request counts for nobody, so one browser cannot use up the address for the others.
    pub fn admit(
        &mut self,
        address: &PublicAddress,
        browser: &str,
        message: bool,
        now_ms: u64,
    ) -> bool {
        let (per_browser, per_address) = if message {
            (BROWSER_MESSAGES, ADDRESS_MESSAGES)
        } else {
            (BROWSER_READS, ADDRESS_READS)
        };
        let visits = self
            .0
            .entry((address.session_id.clone(), address.trigger_id.clone()))
            .or_default();
        let mut own = visits.browsers.get(browser).copied().unwrap_or_default();
        if !own.of(message).fits(per_browser, now_ms)
            || !visits.all.of(message).fits(per_address, now_ms)
        {
            return false;
        }
        own.of(message).take(per_browser, now_ms);
        visits.all.of(message).take(per_address, now_ms);
        visits.order.retain(|known| known != browser);
        visits.order.push_back(browser.to_string());
        visits.browsers.insert(browser.to_string(), own);
        if visits.order.len() > BROWSERS {
            if let Some(oldest) = visits.order.pop_front() {
                visits.browsers.remove(&oldest);
            }
        }
        true
    }

    pub fn tracked_browsers_len(&self, address: &PublicAddress) -> Option<(usize, usize)> {
        self.0
            .get(&(address.session_id.clone(), address.trigger_id.clone()))
            .map(|known| (known.browsers.len(), known.order.len()))
    }
}

/// The same words for an address that was never there, was deleted, or is not open: a stranger
/// learns nothing about the owner's Rooms.
fn not_open() -> DaemonError {
    http_error("this address is not open")
}

impl KernelRuntimeState {
    /// Answers one request of a stranger's page. `browser` is the key its ticket is bound to;
    /// `serve` runs an admitted request on the kernel's ordinary path for the agent's owner.
    pub async fn answer_public_visitor<S, F>(
        &self,
        address: &PublicAddress,
        browser: &str,
        request: LocalDaemonRequest,
        serve: S,
    ) -> Result<LocalDaemonResponse, DaemonError>
    where
        S: Fn(LocalDaemonRequest, String) -> F,
        F: std::future::Future<Output = Result<LocalDaemonResponse, DaemonError>>,
    {
        if !address.takes(&request) {
            return Err(http_error("a visitor's page sends no such request"));
        }
        let (_, trigger) = self
            .owned
            .http_trigger(&address.session_id, &address.trigger_id)
            .map_err(|_| not_open())?;
        if !trigger.open_to_everybody() {
            return Err(not_open());
        }
        let owner = self
            .owned
            .agent_store
            .get_agent(trigger.agent_id())
            .map_err(|_| not_open())?
            .owner_user_id()
            .to_string();
        let message = matches!(
            request,
            LocalDaemonRequest::InvokeAgentTrigger(_)
                | LocalDaemonRequest::ResendTriggerDelivery(_)
        );
        let now_ms = crate::session::unix_epoch_ms();
        let refused = |invocation| Ok(LocalDaemonResponse::AgentTriggerInvoked { invocation });
        if !self
            .owned
            .public_visits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .admit(address, browser, message, now_ms)
        {
            return if message {
                refused(AgentTriggerInvocation::Busy)
            } else {
                Err(http_error("too many requests; try again in a moment"))
            };
        }
        if message
            && self.owned.durable_state_store.page_requests_since(
                &address.session_id,
                &address.trigger_id,
                now_ms.saturating_sub(DAY_MS),
            )? >= DAY_REQUESTS
        {
            return refused(AgentTriggerInvocation::LimitReached);
        }
        let LocalDaemonRequest::ResendTriggerDelivery(resend) = &request else {
            return serve(request, owner).await.and_then(for_a_stranger);
        };
        // A Room can have two open addresses; this ticket is for one of them.
        let here = self
            .owned
            .session_store
            .get_session(&address.session_id)?
            .trigger_deliveries()
            .iter()
            .any(|delivery| {
                delivery.prompt_id() == resend.prompt_id
                    && delivery.trigger_id() == address.trigger_id
            });
        if !here {
            return Err(http_error("this visitor sent no such request"));
        }
        // The owner's client is answered with the whole Room; a stranger with their own page.
        let page =
            LocalDaemonRequest::ReadAgentTriggerTranscript(ReadAgentTriggerTranscriptRequest {
                session_id: address.session_id.clone(),
                trigger_id: address.trigger_id.clone(),
                visitor: resend.visitor.clone(),
                before: None,
            });
        serve(request, owner.clone()).await?;
        serve(page, owner).await.and_then(for_a_stranger)
    }
}

/// The answers a visitor's page reads. Any other, a Room among them, stays here.
pub fn for_a_stranger(response: LocalDaemonResponse) -> Result<LocalDaemonResponse, DaemonError> {
    match response {
        LocalDaemonResponse::AgentTriggerVisitorOpened { .. }
        | LocalDaemonResponse::AgentTriggerReplyRead { .. }
        | LocalDaemonResponse::AgentTriggerInvoked { .. } => Ok(response),
        LocalDaemonResponse::AgentTriggerTranscript { mut page } => {
            // A public visitor must never receive the owner's local HTTP address key.
            page.ingress_id.clear();
            Ok(LocalDaemonResponse::AgentTriggerTranscript { page })
        }
        LocalDaemonResponse::WorkspaceFileContent { mut content } => {
            // Do not expose the owner's local workspace/worktree paths to a public visitor.
            content.workspace_id.clear();
            content.worktree_id.clear();
            Ok(LocalDaemonResponse::WorkspaceFileContent { content })
        }
        _ => Err(http_error("this request has no answer for a visitor")),
    }
}
