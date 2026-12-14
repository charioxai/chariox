//! Protocol 1025 (C0, agents act on the UI): the UI surfaces of the person's clients. A surface is one shell tab,
//! bound to its own `ui_surface` relay subscription; it lives exactly as long as that subscription. Agent calls go
//! through one queue per surface and are pushed on that subscription only. A call ends once: answered, given up
//! (deadline, the agent's Stop) or gone with its surface; a call that ended is never sent again.

mod changes;
mod target;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use chariox_app_package::v2::{check_registration, UiActionDeclaration, UiActionMismatch};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, watch};

use crate::local::{
    AnswerUiActionRequest, RegisterUiSurfaceRequest, UiActionAgent, UiActionRoomScope,
    UiSurfaceKind, UpdateUiStateRequest,
};
use crate::transport::kernel_protocol::KernelEvent;

pub(crate) use changes::MAX_WAIT_MS as CHANGES_MAX_WAIT_MS;
pub(crate) use target::{UiAudience, UiTarget};

pub(crate) const UI_SURFACE_SUBSCRIPTION_SCOPE: &str = "ui_surface";
pub(crate) const UI_SURFACE_SENTINEL_ID: &str = "__ui_surface__";
/// As for App views: the client's handler gets this long from the push.
pub(crate) const CALL_DEADLINE: Duration = Duration::from_secs(20);
/// The reserved actions every surface answers: show the agent's pointer, ring a control.
pub(crate) const POINT: &str = "ui.point";
pub(crate) const HIGHLIGHT: &str = "ui.highlight";
const STATE_LIMIT: usize = 64 * 1024;
const ANSWER_LIMIT: usize = 256 * 1024;
const NAME_LIMIT: usize = 200;
/// Attachments whose last person submitter is remembered for origin.
const ORIGIN_LIMIT: usize = 4096;
/// The screen reports its state about 150 ms after an action; a window check waits this long for that report.
const SETTLE_WAIT: Duration = Duration::from_secs(5);
const SETTLE_POLL: Duration = Duration::from_millis(50);

/// How a call relates to what the screen shows, so an action on a window is checked against the screen's state
/// after every earlier call has changed it (rows 883/908: an agent acts only on its own Room).
pub(crate) enum ViewScope<'a> {
    /// Shows the agent's pointer or a ring; changes nothing the screen shows.
    Keeps,
    /// May change what the screen shows: a later window check waits for a state report sent after
    /// this call is answered. Optionally carries a Room scope for resource-targeted calls.
    Moves(Option<UiActionRoomScope>),
    /// Acts on a window: `check` sees the state the screen reported after every earlier moving
    /// call finished, runs in this call's queue turn just before it is pushed, and returns the
    /// Room scope pushed to the screen for run-time re-check.
    Window(&'a (dyn Fn(&Value) -> Result<UiActionRoomScope, UiSurfaceError> + Sync)),
}

/// The shell actions agents may run, compiled in. Clients register a subset; the kernel refuses any other.
pub(crate) fn catalogue() -> &'static [UiActionDeclaration] {
    static CATALOGUE: OnceLock<Vec<UiActionDeclaration>> = OnceLock::new();
    CATALOGUE.get_or_init(|| {
        serde_json::from_str(include_str!("shell-ui-actions.json"))
            .expect("shell-ui-actions.json is a list of UiActionDeclaration")
    })
}

/// A refusal with the code the client or the agent sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UiSurfaceError {
    pub(crate) code: String,
    pub(crate) message: String,
}

pub(crate) fn refusal(code: &str, message: impl Into<String>) -> UiSurfaceError {
    UiSurfaceError {
        code: code.into(),
        message: message.into(),
    }
}

fn gone() -> UiSurfaceError {
    refusal(
        "UI_CLIENT_GONE",
        "the screen closed, reloaded or registered again before it answered; the action did not run and will not run later",
    )
}

fn unsettled(action: &str) -> UiSurfaceError {
    refusal(
        "screen_unsettled",
        format!("{action:?} was not sent: the screen has not reported what it shows since the last action; read chariox.ui_state, then retry"),
    )
}

fn cancelled() -> UiSurfaceError {
    refusal("CANCELLED", "the agent was stopped; the call was withdrawn")
}

/// A person's client: its authenticated identity, and the person (user id) it is signed in as. Agents see and drive
/// only the clients of the person their turn acts for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UiClient {
    pub(crate) id: String,
    pub(crate) person: String,
}

#[derive(Clone, Default)]
pub(crate) struct UiSurfaces {
    inner: Arc<Mutex<Registry>>,
}

#[derive(Default)]
struct Registry {
    next_generation: u64,
    /// By relay subscription id.
    streams: BTreeMap<String, Stream>,
    calls: BTreeMap<String, PendingCall>,
    origins: BTreeMap<String, UiClient>,
    origin_order: VecDeque<String>,
}

struct Stream {
    generation: u64,
    /// The person client that opened the subscription, and the key it signed it with: only they may use it.
    owner: UiClient,
    key: String,
    push: mpsc::UnboundedSender<KernelEvent>,
    surface: Option<Surface>,
}

struct Surface {
    id: String,
    client: UiClient,
    name: String,
    kind: UiSurfaceKind,
    registrations: Vec<UiActionDeclaration>,
    state: Value,
    revision: u64,
    /// Call id of a `ViewScope::Moves` call currently running on the screen. Any state report
    /// arriving while this is set came from before that call finished and must not clear
    /// `view_moved`.
    moving_call: Option<String>,
    /// An agent's `ViewScope::Moves` call may have changed what the screen shows since `state`:
    /// true until a post-answer state report with a higher revision arrives.
    view_moved: bool,
    focused_at_ms: u64,
    queue: Arc<tokio::sync::Mutex<()>>,
    changes: changes::ChangeLog,
    /// Wakes `chariox.ui_changes` waits on each change; dropped with the surface, which ends them.
    changed: watch::Sender<()>,
}

/// One call as `push_when_settled` pushes it; `input` and `settle` are taken once it is pushed.
struct PushCall<'a> {
    surface_id: &'a str,
    call_id: &'a str,
    agent: &'a UiActionAgent,
    action: &'a str,
    until: tokio::time::Instant,
    scope: &'a ViewScope<'a>,
    input: &'a mut Option<Value>,
    settle: &'a mut Option<oneshot::Sender<Settled>>,
}

struct PendingCall {
    surface_id: String,
    settle: oneshot::Sender<Settled>,
}

enum Settled {
    Answered(AnswerUiActionRequest),
    Gone,
}

/// The open `ui_surface` subscription. Dropping it (unsubscribe, relay disconnect, task end) ends its surface.
pub(crate) struct UiSurfaceStream {
    surfaces: UiSurfaces,
    subscription_id: String,
    generation: u64,
    pub(crate) events: mpsc::UnboundedReceiver<KernelEvent>,
}

impl Drop for UiSurfaceStream {
    fn drop(&mut self) {
        let mut registry = self.surfaces.lock();
        if registry
            .streams
            .get(&self.subscription_id)
            .is_some_and(|stream| stream.generation == self.generation)
        {
            if let Some(stream) = registry.streams.remove(&self.subscription_id) {
                registry.end_surface(stream.surface);
            }
        }
    }
}

impl Registry {
    /// Every call still waiting on the surface ends `UI_CLIENT_GONE`.
    fn end_surface(&mut self, surface: Option<Surface>) {
        let Some(surface) = surface else { return };
        let ids: Vec<String> = self
            .calls
            .iter()
            .filter(|(_, call)| call.surface_id == surface.id)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            if let Some(call) = self.calls.remove(&id) {
                let _ = call.settle.send(Settled::Gone);
            }
        }
    }

    fn surface(&self, surface_id: &str) -> Option<(&Stream, &Surface)> {
        self.streams.values().find_map(|stream| {
            stream
                .surface
                .as_ref()
                .filter(|surface| surface.id == surface_id)
                .map(|surface| (stream, surface))
        })
    }

    fn surface_mut(&mut self, surface_id: &str) -> Option<&mut Surface> {
        self.streams
            .values_mut()
            .filter_map(|stream| stream.surface.as_mut())
            .find(|surface| surface.id == surface_id)
    }

    fn live(&self) -> impl Iterator<Item = &Surface> {
        self.streams
            .values()
            .filter_map(|stream| stream.surface.as_ref())
    }
}

fn not_yours() -> UiSurfaceError {
    refusal(
        "ui_surface_not_yours",
        "this ui_surface subscription, surface or call belongs to another client",
    )
}

fn unknown_surface() -> UiSurfaceError {
    refusal(
        "unknown_ui_surface",
        "this surface is gone (its ui_surface subscription ended or it was replaced); register again",
    )
}

/// A state object the kernel keeps: an object, at most 64 KiB.
fn checked_state(state: &Value) -> Result<u64, UiSurfaceError> {
    if !state.is_object() {
        return Err(refusal("invalid_ui_surface", "state must be a JSON object"));
    }
    let size = serde_json::to_vec(state).map_or(usize::MAX, |bytes| bytes.len());
    if size > STATE_LIMIT {
        return Err(refusal(
            "ui_state_too_large",
            format!("the state is {size} bytes; at most {STATE_LIMIT}"),
        ));
    }
    Ok(state
        .get("focused_at_ms")
        .and_then(Value::as_u64)
        .unwrap_or(0))
}

fn checked_registrations(registrations: &[UiActionDeclaration]) -> Result<(), UiActionMismatch> {
    for (index, registration) in registrations.iter().enumerate() {
        if registrations[..index]
            .iter()
            .any(|seen| seen.name == registration.name)
        {
            return Err(UiActionMismatch::Duplicate {
                action: registration.name.clone(),
            });
        }
        check_registration(catalogue(), registration)?;
    }
    Ok(())
}

impl UiSurfaces {
    fn lock(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Opens the stream of one `ui_surface` subscription. A subscribe again with the same id replaces it, and the
    /// surface on the old one ends.
    /// `owner` is the subscriber's person client and `key` the public key it signed the subscription with; another
    /// subscriber cannot take over the id.
    pub(crate) fn open_stream(
        &self,
        subscription_id: &str,
        owner: &UiClient,
        key: &str,
    ) -> Result<UiSurfaceStream, UiSurfaceError> {
        let (push, events) = mpsc::unbounded_channel();
        let mut registry = self.lock();
        if registry
            .streams
            .get(subscription_id)
            .is_some_and(|stream| stream.owner != *owner || stream.key != key)
        {
            return Err(not_yours());
        }
        registry.next_generation += 1;
        let generation = registry.next_generation;
        let previous = registry.streams.insert(
            subscription_id.to_owned(),
            Stream {
                generation,
                owner: owner.clone(),
                key: key.to_owned(),
                push,
                surface: None,
            },
        );
        if let Some(previous) = previous {
            registry.end_surface(previous.surface);
        }
        Ok(UiSurfaceStream {
            surfaces: self.clone(),
            subscription_id: subscription_id.to_owned(),
            generation,
            events,
        })
    }

    /// Registers the surface of `client` on its subscription, replacing the one there before.
    pub(crate) fn register(
        &self,
        client: &UiClient,
        request: RegisterUiSurfaceRequest,
    ) -> Result<String, UiSurfaceError> {
        let name = request.name.trim();
        if client.id.is_empty()
            || client.person.is_empty()
            || name.is_empty()
            || name.chars().count() > NAME_LIMIT
        {
            return Err(refusal(
                "invalid_ui_surface",
                format!("a surface needs an authenticated client and a name of 1 to {NAME_LIMIT} characters"),
            ));
        }
        let focused_at_ms = checked_state(&request.state)?;
        checked_registrations(&request.registrations)
            .map_err(|mismatch| refusal("ui_action_mismatch", mismatch.to_string()))?;
        let id = format!("uis-{:032x}", rand::random::<u128>());
        let mut registry = self.lock();
        let Some(stream) = registry.streams.get_mut(&request.subscription_request_id) else {
            return Err(refusal(
                "ui_surface_subscription_required",
                "open a ui_surface subscription on this kernel link, then register with its relay subscription id",
            ));
        };
        if stream.owner != *client {
            return Err(not_yours());
        }
        let previous = stream.surface.replace(Surface {
            id: id.clone(),
            client: client.clone(),
            name: name.to_owned(),
            kind: request.kind,
            registrations: request.registrations,
            state: request.state,
            revision: 0,
            moving_call: None,
            view_moved: false,
            focused_at_ms,
            queue: Arc::default(),
            changes: changes::ChangeLog::default(),
            changed: watch::Sender::new(()),
        });
        registry.end_surface(previous);
        Ok(id)
    }

    /// Keeps the newer state; answers the revision the kernel now holds.
    pub(crate) fn update_state(
        &self,
        client: &UiClient,
        request: UpdateUiStateRequest,
    ) -> Result<u64, UiSurfaceError> {
        let focused_at_ms = checked_state(&request.state)?;
        let mut registry = self.lock();
        let surface = registry
            .surface_mut(&request.surface_id)
            .ok_or_else(unknown_surface)?;
        if surface.client != *client {
            return Err(not_yours());
        }
        if request.revision > surface.revision {
            if surface
                .changes
                .record(request.revision, &surface.state, &request.state)
            {
                surface.changed.send_replace(());
            }
            surface.revision = request.revision;
            if surface.moving_call.is_none() {
                surface.view_moved = false;
            }
            surface.state = request.state;
            surface.focused_at_ms = focused_at_ms;
        }
        Ok(surface.revision)
    }

    pub(crate) fn unregister(
        &self,
        client: &UiClient,
        surface_id: &str,
    ) -> Result<(), UiSurfaceError> {
        let mut registry = self.lock();
        let (_, surface) = registry.surface(surface_id).ok_or_else(unknown_surface)?;
        if surface.client != *client {
            return Err(not_yours());
        }
        let surface = registry
            .streams
            .values_mut()
            .find(|stream| stream.surface.as_ref().is_some_and(|s| s.id == surface_id))
            .and_then(|stream| stream.surface.take())
            .ok_or_else(unknown_surface)?;
        registry.end_surface(Some(surface));
        Ok(())
    }

    pub(crate) fn answer(
        &self,
        client: &UiClient,
        answer: AnswerUiActionRequest,
    ) -> Result<(), UiSurfaceError> {
        let size = serde_json::to_vec(&answer).map_or(usize::MAX, |bytes| bytes.len());
        if size > ANSWER_LIMIT {
            return Err(refusal(
                "ui_answer_too_large",
                format!("the answer is {size} bytes; at most {ANSWER_LIMIT}"),
            ));
        }
        let mut registry = self.lock();
        let surface_id = registry
            .calls
            .get(&answer.call_id)
            .map(|call| call.surface_id.clone())
            .ok_or_else(|| {
                refusal(
                    "unknown_ui_call",
                    "this call already ended (deadline, the agent's Stop, or answered); do not run it",
                )
            })?;
        if registry
            .surface(&surface_id)
            .is_none_or(|(_, surface)| surface.client != *client)
        {
            return Err(not_yours());
        }
        if let Some(surface) = registry.surface_mut(&surface_id) {
            if surface.moving_call.as_deref() == Some(&answer.call_id) {
                surface.moving_call = None;
            }
        }
        if let Some(call) = registry.calls.remove(&answer.call_id) {
            let _ = call.settle.send(Settled::Answered(answer));
        }
        Ok(())
    }

    /// A person's connection submitted a prompt on this attachment: its turns originate from that client.
    pub(crate) fn note_origin(&self, attachment_id: &str, client: &UiClient) {
        let mut registry = self.lock();
        if registry
            .origins
            .insert(attachment_id.to_owned(), client.clone())
            .is_none()
        {
            registry.origin_order.push_back(attachment_id.to_owned());
            if registry.origin_order.len() > ORIGIN_LIMIT {
                if let Some(oldest) = registry.origin_order.pop_front() {
                    registry.origins.remove(&oldest);
                }
            }
        }
    }

    pub(crate) fn origin_client(&self, attachment_id: &str) -> Option<UiClient> {
        self.lock().origins.get(attachment_id).cloned()
    }

    pub(crate) fn state(&self, surface_id: &str) -> Result<Value, UiSurfaceError> {
        let registry = self.lock();
        let (_, surface) = registry.surface(surface_id).ok_or_else(gone)?;
        Ok(json!({
            "client": surface.client.id,
            "name": surface.name,
            "kind": surface.kind,
            "revision": surface.revision,
            "state": surface.state,
        }))
    }

    /// The surface's reported state, or `None` while an agent's call may have changed what it shows since.
    pub(crate) fn settled_state(&self, surface_id: &str) -> Result<Option<Value>, UiSurfaceError> {
        let registry = self.lock();
        let (_, surface) = registry.surface(surface_id).ok_or_else(gone)?;
        Ok((!surface.view_moved).then(|| surface.state.clone()))
    }

    pub(crate) fn registrations(
        &self,
        surface_id: &str,
    ) -> Result<Vec<UiActionDeclaration>, UiSurfaceError> {
        let registry = self.lock();
        let (_, surface) = registry.surface(surface_id).ok_or_else(gone)?;
        Ok(surface.registrations.clone())
    }

    /// Under one lock: checks a window call against the screen's settled state and pushes the call. `false` while an
    /// earlier call may have changed what the screen shows and the screen has not reported since; nothing is pushed.
    fn push_when_settled(&self, call: PushCall<'_>) -> Result<bool, UiSurfaceError> {
        let mut registry = self.lock();
        let (stream, surface) = registry.surface(call.surface_id).ok_or_else(gone)?;
        let room = match call.scope {
            ViewScope::Window(check) => {
                if surface.view_moved {
                    return Ok(false);
                }
                Some(check(&surface.state)?)
            }
            ViewScope::Moves(room) => room.clone(),
            ViewScope::Keeps => None,
        };
        let (Some(input), Some(settle)) = (call.input.take(), call.settle.take()) else {
            return Err(gone());
        };
        let pushed = stream.push.send(KernelEvent::UiActionRequested {
            surface_id: call.surface_id.to_owned(),
            call_id: call.call_id.to_owned(),
            agent: call.agent.clone(),
            action: call.action.to_owned(),
            input,
            deadline_ms: u64::try_from(
                call.until
                    .saturating_duration_since(tokio::time::Instant::now())
                    .as_millis(),
            )
            .unwrap_or(u64::MAX),
            room,
        });
        if pushed.is_err() {
            return Err(gone());
        }
        registry.calls.insert(
            call.call_id.to_owned(),
            PendingCall {
                surface_id: call.surface_id.to_owned(),
                settle,
            },
        );
        if matches!(call.scope, ViewScope::Moves(_)) {
            if let Some(surface) = registry.surface_mut(call.surface_id) {
                surface.moving_call = Some(call.call_id.to_owned());
                surface.view_moved = true;
            }
        }
        Ok(true)
    }

    /// One call on one surface: waits its turn in the surface's queue, is pushed on the surface's subscription and
    /// ends answered, at `deadline` (counted from the call, queue wait included), when `stopped` resolves
    /// (`CANCELLED`) or when the surface goes (`UI_CLIENT_GONE`). Dropping the future withdraws the call as `CANCELLED`.
    pub(crate) async fn call(
        &self,
        surface_id: &str,
        agent: UiActionAgent,
        action: &str,
        input: Value,
        deadline: Duration,
        scope: ViewScope<'_>,
        stopped: impl Future<Output = ()>,
    ) -> Result<Value, UiSurfaceError> {
        tokio::pin!(stopped);
        let until = tokio::time::Instant::now() + deadline;
        let queue = {
            let registry = self.lock();
            let (_, surface) = registry.surface(surface_id).ok_or_else(gone)?;
            Arc::clone(&surface.queue)
        };
        let not_sent = || {
            refusal(
                "deadline",
                format!(
                    "the screen was busy with earlier calls for {} s; {action:?} was not sent and did not run",
                    deadline.as_secs()
                ),
            )
        };
        let _turn = tokio::select! {
            turn = queue.lock_owned() => turn,
            () = &mut stopped => return Err(cancelled()),
            () = tokio::time::sleep_until(until) => return Err(not_sent()),
        };
        // The turn may have come with the Stop or the deadline in the same poll: look again before anything is sent.
        if futures_util::FutureExt::now_or_never(stopped.as_mut()).is_some() {
            return Err(cancelled());
        }
        if tokio::time::Instant::now() >= until {
            return Err(not_sent());
        }
        let call_id = format!("uic-{:032x}", rand::random::<u128>());
        let (settle, settled) = oneshot::channel();
        let mut settle = Some(settle);
        let mut input = Some(input);
        let settle_until = until.min(tokio::time::Instant::now() + SETTLE_WAIT);
        loop {
            let pushed = self.push_when_settled(PushCall {
                surface_id,
                call_id: &call_id,
                agent: &agent,
                action,
                until,
                scope: &scope,
                input: &mut input,
                settle: &mut settle,
            })?;
            if pushed {
                break;
            }
            if tokio::time::Instant::now() >= settle_until {
                // Never clear `view_moved` on timeout: if the report was late or lost, retrying
                // must not fall back to the stale pre-move state.
                return Err(unsettled(action));
            }
            tokio::select! {
                () = tokio::time::sleep(SETTLE_POLL) => {}
                () = &mut stopped => return Err(cancelled()),
            }
        }
        let mut withdrawal = Withdrawal {
            surfaces: self,
            call_id,
            code: "CANCELLED",
        };
        // Biased: an answer that arrives with the deadline or the Stop wins, so a call that ran is never reported as
        // not run (the agent would retry it).
        tokio::select! {
            biased;
            settled = settled => {
                withdrawal.code = "";
                match settled {
                    Ok(Settled::Answered(answer)) if answer.ok => Ok(answer.value.unwrap_or(Value::Null)),
                    Ok(Settled::Answered(answer)) => Err(refusal(
                        answer.code.as_deref().unwrap_or("ui_action_failed"),
                        answer.message.unwrap_or_default(),
                    )),
                    Ok(Settled::Gone) | Err(_) => Err(gone()),
                }
            }
            () = tokio::time::sleep_until(until) => {
                withdrawal.code = "deadline";
                Err(refusal("deadline", format!(
                    "the screen did not answer {action:?} within {} s; it may have run: read chariox.ui_state before retrying",
                    deadline.as_secs()
                )))
            }
            () = &mut stopped => Err(cancelled()),
        }
    }
}

/// Withdraws a call that did not settle and tells its surface, once, with `code`.
struct Withdrawal<'a> {
    surfaces: &'a UiSurfaces,
    call_id: String,
    code: &'static str,
}

impl Drop for Withdrawal<'_> {
    fn drop(&mut self) {
        if self.code.is_empty() {
            return;
        }
        let mut registry = self.surfaces.lock();
        let Some(call) = registry.calls.remove(&self.call_id) else {
            return;
        };
        if let Some(surface) = registry.surface_mut(&call.surface_id) {
            if surface.moving_call.as_deref() == Some(&self.call_id) {
                surface.moving_call = None;
            }
        }
        if let Some((stream, _)) = registry.surface(&call.surface_id) {
            let _ = stream.push.send(KernelEvent::UiActionCancelled {
                surface_id: call.surface_id.clone(),
                call_id: self.call_id.clone(),
                code: self.code.to_owned(),
            });
        }
    }
}

/// The client a person's connection is: its authenticated identity and the person it is signed in as. Agents,
/// workflows, other kernels and connections without a person are none.
pub(crate) fn person_client(caller: &crate::runtime::command::KernelCaller) -> Option<UiClient> {
    let id = caller
        .client_id
        .clone()
        .unwrap_or_else(|| caller.caller_id.clone());
    let person = caller.user_id.clone()?;
    (caller.is_terminal_caller() && !id.is_empty() && !person.is_empty())
        .then_some(UiClient { id, person })
}

impl UiSurfaces {
    /// Records the origin of the prompts a person's connection submitted, once the kernel accepted them: a refused
    /// submission never changes an attachment's origin. Only a relay client can hold a UI surface, so a prompt from
    /// any other connection (the local TUI or CLI) gives its turn no origin, and the turn uses the only open screen.
    pub(crate) fn note_prompt_origin(
        &self,
        command: &crate::runtime::command::KernelCommand,
        request: &crate::local::LocalDaemonRequest,
        response: &crate::local::LocalDaemonResponse,
    ) {
        use crate::local::{LocalDaemonRequest, LocalDaemonResponse};
        if command.source != crate::runtime::command::KernelCommandSource::RelayClient {
            return;
        }
        let Some(client) = person_client(&command.caller) else {
            return;
        };
        match (request, response) {
            (
                LocalDaemonRequest::SubmitPrompt(prompt),
                LocalDaemonResponse::PromptSubmitted { .. },
            ) => {
                self.note_origin(&prompt.attachment_id, &client);
            }
            (
                LocalDaemonRequest::SubmitPrompts(batch),
                LocalDaemonResponse::PromptsSubmitted { results, .. },
            ) => {
                for result in results {
                    let attachment_id = batch
                        .prompts
                        .get(result.index)
                        .and_then(|item| item.attachment_id.as_deref())
                        .unwrap_or(&batch.attachment_id);
                    self.note_origin(attachment_id, &client);
                }
            }
            _ => {}
        }
    }
}
