// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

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
    AnswerUiActionRequest, RegisterUiSurfaceRequest, UiActionAgent, UiSurfaceKind,
    UpdateUiStateRequest,
};
use crate::transport::kernel_protocol::KernelEvent;

pub use changes::MAX_WAIT_MS as CHANGES_MAX_WAIT_MS;
pub use target::{UiAudience, UiTarget};

pub const UI_SURFACE_SUBSCRIPTION_SCOPE: &str = "ui_surface";
pub const UI_SURFACE_SENTINEL_ID: &str = "__ui_surface__";
/// As for App views: the client's handler gets this long from the push.
pub const CALL_DEADLINE: Duration = Duration::from_secs(20);
/// How long a surface and its open calls survive a dropped link so a link switch can resume them.
pub const DETACH_GRACE: Duration = Duration::from_secs(3);
/// The reserved actions every surface answers: show the agent's pointer, ring a control.
pub const POINT: &str = "ui.point";
pub const HIGHLIGHT: &str = "ui.highlight";
const STATE_LIMIT: usize = 64 * 1024;
const ANSWER_LIMIT: usize = 256 * 1024;
const NAME_LIMIT: usize = 200;
/// Attachments whose last person submitter is remembered for origin.
const ORIGIN_LIMIT: usize = 4096;
/// Turns of the Assistant whose Browser outcome is remembered; the oldest go first.
const BROWSER_SHOWN_LIMIT: usize = 256;
/// Clients whose last `RegisterUiSurface` was refused; bounded so long-lived kernels stay small.
const REFUSED_CLIENT_LIMIT: usize = 512;

/// Rule of 12-22 (row #456): only payments, accepting external agents/approvals, and
/// unlocking/reading the Vault stay person-only (plus raw prompt input and embedded App views,
/// which have their own agent tools). Cloud account sign-in/out, deleting a Room, and removing a
/// machine are open to agents.
pub const PERSON_ONLY_UI_ACTION_PREFIXES: &[&str] = &[
    "prompt.",
    "vault.unlock",
    "vault.reveal",
    "vault.copy",
    "vault.fill",
    "passkey.",
    "payment.",
    // A click counts as the person's own order: the machine is paid for without the owner's card. An agent asks with
    // chariox.machines.acquire or a job, where that card or the owner's no-ask limits decide.
    "machine.acquire",
    "card.",
    "app_view.",
];

pub fn is_person_only_ui_action(name: &str) -> bool {
    if name == "prompt.hide" {
        return false;
    }
    PERSON_ONLY_UI_ACTION_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// The shell actions agents may run, compiled in. Clients register a subset; the kernel refuses any other.
pub fn catalogue() -> &'static [UiActionDeclaration] {
    static CATALOGUE: OnceLock<Vec<UiActionDeclaration>> = OnceLock::new();
    CATALOGUE.get_or_init(|| {
        serde_json::from_str(include_str!("shell-ui-actions.json"))
            .expect("shell-ui-actions.json is a list of UiActionDeclaration")
    })
}

/// A refusal with the code the client or the agent sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiSurfaceError {
    pub code: String,
    pub message: String,
}

pub fn refusal(code: &str, message: impl Into<String>) -> UiSurfaceError {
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

fn cancelled() -> UiSurfaceError {
    refusal("CANCELLED", "the agent was stopped; the call was withdrawn")
}

/// A person's client: its authenticated identity, and the person (user id) it is signed in as. Agents see and drive
/// only the clients of the person their turn acts for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct UiClient {
    pub id: String,
    pub person: String,
}

#[derive(Clone)]
pub struct UiSurfaces {
    inner: Arc<Mutex<Registry>>,
    detach_grace: Duration,
    /// Bumped whenever a surface registers or resumes so deferred unlock reveals wake at once.
    registered: watch::Sender<u64>,
}

impl Default for UiSurfaces {
    fn default() -> Self {
        let (registered, _) = watch::channel(0);
        Self {
            inner: Arc::default(),
            detach_grace: DETACH_GRACE,
            registered,
        }
    }
}

#[derive(Default)]
struct Registry {
    next_generation: u64,
    /// By relay subscription id.
    streams: BTreeMap<String, Stream>,
    /// Surfaces whose link dropped; held for `detach_grace` so a link switch can resume them.
    detached: BTreeMap<String, DetachedSurface>,
    calls: BTreeMap<String, PendingCall>,
    origins: BTreeMap<String, UiClient>,
    origin_order: VecDeque<String>,
    /// Whether the Assistant's first page of a turn brought the Browser on screen, by prompt id.
    browser_shown: BTreeMap<String, bool>,
    browser_shown_order: VecDeque<String>,
    /// Last `RegisterUiSurface` refusal remembered per client so reopened streams or prompts from a
    /// still-open older page keep reporting the mismatch instead of `UI_CLIENT_NOT_OPEN`.
    refused_clients: BTreeMap<UiClient, RememberedMismatch>,
    refused_client_order: VecDeque<UiClient>,
}

struct DetachedSurface {
    generation: u64,
    surface: Surface,
    reattached: watch::Sender<ReattachState>,
    timer: Option<tokio::task::JoinHandle<()>>,
    /// Cancellations (`call_id`, `code`) that fired while the link was away, delivered when the surface resumes.
    pending_cancels: Vec<(String, String)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReattachState {
    Waiting,
    Attached,
    Ended,
}

// Screen metadata can explain a refusal. It never decides whether to accept a
// registration or an action. Equal protocols do not order different catalogues.
#[derive(Clone, Copy, PartialEq, Eq)]
enum VersionAdvice {
    ReloadPage,
    UpdateMachine,
    Unknown,
}

impl VersionAdvice {
    fn from_state(state: Option<&Value>) -> Self {
        let Some(page) = state
            .and_then(|state| state.get("page_protocol"))
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0)
        else {
            return Self::Unknown;
        };
        match page.cmp(&crate::local::LOCAL_DAEMON_PROTOCOL_VERSION) {
            std::cmp::Ordering::Less => Self::ReloadPage,
            std::cmp::Ordering::Greater => Self::UpdateMachine,
            std::cmp::Ordering::Equal => Self::Unknown,
        }
    }

    fn reason(self) -> &'static str {
        match self {
            Self::ReloadPage => "This screen uses an older web version. Ask the person to reload the page so agents can open Apps.",
            Self::UpdateMachine => "This machine is older than the page. Update this machine so agents can open Apps.",
            Self::Unknown => "The page and this machine are on different versions. Their actions do not match.",
        }
    }

    fn action(self) -> Option<&'static str> {
        match self {
            Self::ReloadPage => Some("reload_page"),
            Self::UpdateMachine => Some("update_machine"),
            Self::Unknown => None,
        }
    }
}

#[derive(Clone)]
struct RegistrationMismatch {
    advice: VersionAdvice,
    name: Option<String>,
    kind: Option<UiSurfaceKind>,
    decode_failed: bool,
    reason: String,
}

struct RememberedMismatch {
    mismatch: RegistrationMismatch,
    /// True once the refused client submits a prompt while it has no open `ui_surface` stream,
    /// proving the older page is still open.
    prompted_without_stream: bool,
}

struct Stream {
    generation: u64,
    /// The person client that opened the subscription, and the key it signed it with: only they may use it.
    owner: UiClient,
    key: String,
    push: mpsc::UnboundedSender<KernelEvent>,
    surface: Option<Surface>,
    /// Set when `RegisterUiSurface` on this open stream could not be decoded or its actions mismatched.
    mismatch: Option<RegistrationMismatch>,
}

struct Surface {
    id: String,
    client: UiClient,
    name: String,
    kind: UiSurfaceKind,
    registrations: Vec<UiActionDeclaration>,
    state: Value,
    revision: u64,
    focused_at_ms: u64,
    queue: Arc<tokio::sync::Mutex<()>>,
    changes: changes::ChangeLog,
    /// Wakes `chariox.ui_changes` waits on each change; dropped with the surface, which ends them.
    changed: watch::Sender<()>,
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
pub struct UiSurfaceStream {
    surfaces: UiSurfaces,
    subscription_id: String,
    generation: u64,
    pub events: mpsc::UnboundedReceiver<KernelEvent>,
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
                if stream.mismatch.is_some() {
                    if let Some(remembered) = registry.refused_clients.get_mut(&stream.owner) {
                        remembered.prompted_without_stream = false;
                    }
                }
                if let Some(surface) = stream.surface {
                    let grace = self.surfaces.detach_grace;
                    if grace.is_zero() {
                        registry.end_surface(Some(surface));
                    } else if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        registry.next_generation += 1;
                        let detach_generation = registry.next_generation;
                        let surface_id = surface.id.clone();
                        let (reattached, _) = watch::channel(ReattachState::Waiting);
                        let surfaces = self.surfaces.clone();
                        let expiring_id = surface_id.clone();
                        let timer = handle.spawn(async move {
                            tokio::time::sleep(grace).await;
                            surfaces.expire_detached(&expiring_id, detach_generation);
                        });
                        if let Some(previous) = registry.detached.insert(
                            surface_id,
                            DetachedSurface {
                                generation: detach_generation,
                                surface,
                                reattached,
                                timer: Some(timer),
                                pending_cancels: Vec::new(),
                            },
                        ) {
                            if let Some(old_timer) = previous.timer {
                                old_timer.abort();
                            }
                            let _ = previous.reattached.send(ReattachState::Ended);
                            registry.end_surface(Some(previous.surface));
                        }
                    } else {
                        registry.end_surface(Some(surface));
                    }
                }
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

    pub fn surface_any(&self, surface_id: &str) -> Option<&Surface> {
        self.surface(surface_id)
            .map(|(_, surface)| surface)
            .or_else(|| self.detached.get(surface_id).map(|entry| &entry.surface))
    }

    fn surface_any_mut(&mut self, surface_id: &str) -> Option<&mut Surface> {
        if let Some(surface) = self
            .streams
            .values_mut()
            .filter_map(|stream| stream.surface.as_mut())
            .find(|surface| surface.id == surface_id)
        {
            return Some(surface);
        }
        self.detached
            .get_mut(surface_id)
            .map(|entry| &mut entry.surface)
    }

    fn live(&self) -> impl Iterator<Item = &Surface> {
        self.streams
            .values()
            .filter_map(|stream| stream.surface.as_ref())
            .chain(self.detached.values().map(|entry| &entry.surface))
    }

    fn remember_mismatch(&mut self, client: &UiClient, mismatch: RegistrationMismatch) {
        let inserted = self
            .refused_clients
            .insert(
                client.clone(),
                RememberedMismatch {
                    mismatch,
                    prompted_without_stream: false,
                },
            )
            .is_none();
        if inserted {
            self.refused_client_order.push_back(client.clone());
            while self.refused_client_order.len() > REFUSED_CLIENT_LIMIT {
                if let Some(oldest) = self.refused_client_order.pop_front() {
                    self.refused_clients.remove(&oldest);
                }
            }
        }
    }

    fn clear_mismatch(&mut self, client: &UiClient) {
        if self.refused_clients.remove(client).is_some() {
            self.refused_client_order.retain(|seen| seen != client);
        }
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
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_detach_grace(detach_grace: Duration) -> Self {
        let (registered, _) = watch::channel(0);
        Self {
            inner: Arc::default(),
            detach_grace,
            registered,
        }
    }

    /// Wakes whenever any UI surface registers or resumes (for example right after phone unlock).
    pub fn subscribe_registered(&self) -> watch::Receiver<u64> {
        self.registered.subscribe()
    }

    /// Whether any live UI surface of `kind` is currently registered.
    pub fn has_live_surface_of_kind(&self, kind: UiSurfaceKind) -> bool {
        self.lock().live().any(|surface| surface.kind == kind)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Explicit client unsubscribe ends the stream's surface immediately without waiting for the detach grace.
    pub fn end_subscription(&self, subscription_id: &str) {
        let mut registry = self.lock();
        if let Some(stream) = registry.streams.remove(subscription_id) {
            if stream.mismatch.is_some() {
                if let Some(remembered) = registry.refused_clients.get_mut(&stream.owner) {
                    remembered.prompted_without_stream = false;
                }
            }
            registry.end_surface(stream.surface);
        }
    }

    fn expire_detached(&self, surface_id: &str, generation: u64) {
        let mut registry = self.lock();
        if registry
            .detached
            .get(surface_id)
            .is_some_and(|entry| entry.generation == generation)
        {
            if let Some(entry) = registry.detached.remove(surface_id) {
                let _ = entry.reattached.send(ReattachState::Ended);
                registry.end_surface(Some(entry.surface));
            }
        }
    }

    /// Opens the stream of one `ui_surface` subscription. A subscribe again with the same id replaces it, and the
    /// surface on the old one ends.
    /// `owner` is the subscriber's person client and `key` the public key it signed the subscription with; another
    /// subscriber cannot take over the id.
    pub fn open_stream(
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
        let previous = registry.streams.remove(subscription_id);
        if let Some(previous) = previous {
            registry.end_surface(previous.surface);
        }
        let has_live_surface = registry.live().any(|surface| surface.client == *owner);
        let restored_mismatch = if has_live_surface {
            None
        } else {
            registry.refused_clients.get_mut(owner).map(|remembered| {
                remembered.prompted_without_stream = false;
                remembered.mismatch.clone()
            })
        };
        registry.next_generation += 1;
        let generation = registry.next_generation;
        registry.streams.insert(
            subscription_id.to_owned(),
            Stream {
                generation,
                owner: owner.clone(),
                key: key.to_owned(),
                push,
                surface: None,
                mismatch: restored_mismatch,
            },
        );
        Ok(UiSurfaceStream {
            surfaces: self.clone(),
            subscription_id: subscription_id.to_owned(),
            generation,
            events,
        })
    }

    /// Registers the surface of `client` on its subscription, replacing the one there before.
    pub fn register(
        &self,
        client: &UiClient,
        mut request: RegisterUiSurfaceRequest,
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
        if let Err(mismatch) = checked_registrations(&request.registrations) {
            let reason = mismatch.to_string();
            let advice = VersionAdvice::from_state(Some(&request.state));
            let record = RegistrationMismatch {
                name: Some(name.to_owned()),
                kind: Some(request.kind),
                decode_failed: false,
                advice,
                reason: reason.clone(),
            };
            let mut registry = self.lock();
            if let Some(stream) = registry
                .streams
                .get_mut(&request.subscription_request_id)
                .filter(|stream| stream.owner == *client)
            {
                stream.mismatch = Some(record.clone());
            }
            registry.remember_mismatch(client, record);
            return Err(refusal(
                "ui_action_mismatch",
                format!("{} ({reason})", advice.reason()),
            ));
        }
        // Keep the registration hint out of the state agents read and watch.
        if let Some(state) = request.state.as_object_mut() {
            state.remove("page_protocol");
        }
        let id = format!("uis-{:032x}", rand::random::<u128>());
        let mut registry = self.lock();
        let Some(stream_owner) = registry
            .streams
            .get(&request.subscription_request_id)
            .map(|stream| stream.owner.clone())
        else {
            return Err(refusal(
                "ui_surface_subscription_required",
                "open a ui_surface subscription on this kernel link, then register with its relay subscription id",
            ));
        };
        if stream_owner != *client {
            return Err(not_yours());
        }
        if let Some(resume_id) = request.resume_surface_id.as_deref() {
            type Resumed = (
                Surface,
                Option<watch::Sender<ReattachState>>,
                Vec<(String, String)>,
            );
            let mut resumed: Option<Resumed> = None;
            if let Some(entry) = registry.detached.get(resume_id) {
                if entry.surface.client != *client {
                    return Err(not_yours());
                }
                if let Some(entry) = registry.detached.remove(resume_id) {
                    if let Some(timer) = entry.timer {
                        timer.abort();
                    }
                    resumed = Some((entry.surface, Some(entry.reattached), entry.pending_cancels));
                }
            } else if let Some(other_sub_id) = registry.streams.iter().find_map(|(sub_id, s)| {
                s.surface
                    .as_ref()
                    .filter(|surface| surface.id == resume_id)
                    .map(|_| sub_id.clone())
            }) {
                let owner_matches = registry
                    .streams
                    .get(&other_sub_id)
                    .and_then(|s| s.surface.as_ref())
                    .is_some_and(|surface| surface.client == *client);
                if !owner_matches {
                    return Err(not_yours());
                }
                if let Some(surface) = registry
                    .streams
                    .get_mut(&other_sub_id)
                    .and_then(|s| s.surface.take())
                {
                    resumed = Some((surface, None, Vec::new()));
                }
            }
            if let Some((mut surface, reattached, pending_cancels)) = resumed {
                surface.name = name.to_owned();
                surface.kind = request.kind;
                surface.registrations = request.registrations;
                surface.focused_at_ms = focused_at_ms;
                let next_rev = surface.revision + 1;
                if surface.state != request.state {
                    if surface
                        .changes
                        .record(next_rev, &surface.state, &request.state)
                    {
                        surface.changed.send_replace(());
                    }
                    surface.state = request.state;
                }
                surface.revision = next_rev;
                let resumed_id = surface.id.clone();
                let stream = registry
                    .streams
                    .get_mut(&request.subscription_request_id)
                    .expect("validated stream");
                stream.mismatch = None;
                let previous = stream.surface.replace(surface);
                for (call_id, code) in pending_cancels {
                    let _ = stream.push.send(KernelEvent::UiActionCancelled {
                        surface_id: resumed_id.clone(),
                        call_id,
                        code,
                    });
                }
                if previous.as_ref().is_some_and(|old| old.id != resumed_id) {
                    registry.end_surface(previous);
                }
                registry.clear_mismatch(client);
                if let Some(notify) = reattached {
                    let _ = notify.send(ReattachState::Attached);
                }
                drop(registry);
                self.registered
                    .send_modify(|seq| *seq = seq.wrapping_add(1));
                return Ok(resumed_id);
            }
        }
        let stream = registry
            .streams
            .get_mut(&request.subscription_request_id)
            .expect("validated stream");
        stream.mismatch = None;
        let previous = stream.surface.replace(Surface {
            id: id.clone(),
            client: client.clone(),
            name: name.to_owned(),
            kind: request.kind,
            registrations: request.registrations,
            state: request.state,
            revision: 0,
            focused_at_ms,
            queue: Arc::default(),
            changes: changes::ChangeLog::default(),
            changed: watch::Sender::new(()),
        });
        registry.end_surface(previous);
        registry.clear_mismatch(client);
        drop(registry);
        self.registered
            .send_modify(|seq| *seq = seq.wrapping_add(1));
        Ok(id)
    }

    /// Records a `RegisterUiSurface` refusal (e.g. decode error from an older page) on the client's open stream.
    pub fn note_registration_refusal(
        &self,
        subscription_id: Option<&str>,
        client: &UiClient,
        name: Option<String>,
        kind: Option<UiSurfaceKind>,
        reason: String,
        state: Option<&Value>,
    ) {
        let advice = VersionAdvice::from_state(state);
        let record = RegistrationMismatch {
            decode_failed: true,
            advice,
            name,
            kind,
            reason,
        };
        let mut registry = self.lock();
        let mut attached = false;
        if let Some(sub_id) = subscription_id {
            if let Some(stream) = registry
                .streams
                .get_mut(sub_id)
                .filter(|stream| stream.owner == *client && stream.surface.is_none())
            {
                stream.mismatch = Some(record.clone());
                attached = true;
            }
        }
        if !attached {
            for stream in registry.streams.values_mut() {
                if stream.owner == *client && stream.surface.is_none() {
                    stream.mismatch = Some(record.clone());
                }
            }
        }
        registry.remember_mismatch(client, record);
    }

    /// Keeps the newer state; answers the revision the kernel now holds.
    pub fn update_state(
        &self,
        client: &UiClient,
        request: UpdateUiStateRequest,
    ) -> Result<u64, UiSurfaceError> {
        let focused_at_ms = checked_state(&request.state)?;
        let mut registry = self.lock();
        let surface = registry
            .surface_any_mut(&request.surface_id)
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
            surface.state = request.state;
            surface.focused_at_ms = focused_at_ms;
        }
        Ok(surface.revision)
    }

    pub fn unregister(&self, client: &UiClient, surface_id: &str) -> Result<(), UiSurfaceError> {
        let mut registry = self.lock();
        let surface = registry
            .surface_any(surface_id)
            .ok_or_else(unknown_surface)?;
        if surface.client != *client {
            return Err(not_yours());
        }
        let removed = if let Some(entry) = registry.detached.remove(surface_id) {
            if let Some(timer) = entry.timer {
                timer.abort();
            }
            let _ = entry.reattached.send(ReattachState::Ended);
            Some(entry.surface)
        } else {
            registry
                .streams
                .values_mut()
                .find(|stream| stream.surface.as_ref().is_some_and(|s| s.id == surface_id))
                .and_then(|stream| stream.surface.take())
        };
        let surface = removed.ok_or_else(unknown_surface)?;
        registry.end_surface(Some(surface));
        Ok(())
    }

    pub fn answer(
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
            .surface_any(&surface_id)
            .is_none_or(|surface| surface.client != *client)
        {
            return Err(not_yours());
        }
        if let Some(call) = registry.calls.remove(&answer.call_id) {
            let _ = call.settle.send(Settled::Answered(answer));
        }
        Ok(())
    }

    /// A person's connection submitted a prompt on this attachment: its turns originate from that client.
    pub fn note_origin(&self, attachment_id: &str, client: &UiClient) {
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
        let has_open_surface_or_mismatch = registry.live().any(|surface| surface.client == *client)
            || registry
                .streams
                .values()
                .any(|stream| stream.owner == *client && stream.mismatch.is_some());
        if !has_open_surface_or_mismatch {
            if let Some(remembered) = registry.refused_clients.get_mut(client) {
                remembered.prompted_without_stream = true;
            }
        }
    }

    pub fn origin_client(&self, attachment_id: &str) -> Option<UiClient> {
        self.lock().origins.get(attachment_id).cloned()
    }

    /// What the Assistant's first Browser page of this turn did to the screen, if it has opened one.
    pub fn browser_shown_in(&self, prompt_id: &str) -> Option<bool> {
        self.lock().browser_shown.get(prompt_id).copied()
    }

    /// The Assistant's first Browser page of this turn showed the Browser on screen (`shown`), or could not.
    pub fn note_browser_shown(&self, prompt_id: &str, shown: bool) {
        let mut registry = self.lock();
        if registry
            .browser_shown
            .insert(prompt_id.to_owned(), shown)
            .is_none()
        {
            registry.browser_shown_order.push_back(prompt_id.to_owned());
            if registry.browser_shown_order.len() > BROWSER_SHOWN_LIMIT {
                if let Some(oldest) = registry.browser_shown_order.pop_front() {
                    registry.browser_shown.remove(&oldest);
                }
            }
        }
    }

    pub fn state(&self, surface_id: &str) -> Result<Value, UiSurfaceError> {
        let registry = self.lock();
        let surface = registry.surface_any(surface_id).ok_or_else(gone)?;
        Ok(json!({
            "client": surface.client.id,
            "name": surface.name,
            "kind": surface.kind,
            "revision": surface.revision,
            "state": surface.state,
        }))
    }

    pub fn registrations(
        &self,
        surface_id: &str,
    ) -> Result<Vec<UiActionDeclaration>, UiSurfaceError> {
        let registry = self.lock();
        let surface = registry.surface_any(surface_id).ok_or_else(gone)?;
        Ok(surface.registrations.clone())
    }

    /// One call on one surface: waits its turn in the surface's queue, is pushed on the surface's subscription and
    /// ends answered, at `deadline` (counted from the call, queue wait included), when `stopped` resolves
    /// (`CANCELLED`) or when the surface goes (`UI_CLIENT_GONE`). Dropping the future withdraws the call as `CANCELLED`.
    pub async fn call(
        &self,
        surface_id: &str,
        agent: UiActionAgent,
        action: &str,
        input: Value,
        deadline: Duration,
        stopped: impl Future<Output = ()>,
    ) -> Result<Value, UiSurfaceError> {
        tokio::pin!(stopped);
        let until = tokio::time::Instant::now() + deadline;
        let queue = {
            let registry = self.lock();
            let surface = registry.surface_any(surface_id).ok_or_else(gone)?;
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
        loop {
            if futures_util::FutureExt::now_or_never(stopped.as_mut()).is_some() {
                return Err(cancelled());
            }
            if tokio::time::Instant::now() >= until {
                return Err(not_sent());
            }
            let wait_reattach = {
                let mut registry = self.lock();
                if let Some((stream, _)) = registry.surface(surface_id) {
                    let pushed = stream.push.send(KernelEvent::UiActionRequested {
                        surface_id: surface_id.to_owned(),
                        call_id: call_id.clone(),
                        agent: agent.clone(),
                        action: action.to_owned(),
                        input: input.clone(),
                        deadline_ms: u64::try_from(
                            until
                                .saturating_duration_since(tokio::time::Instant::now())
                                .as_millis(),
                        )
                        .unwrap_or(u64::MAX),
                    });
                    if pushed.is_ok() {
                        registry.calls.insert(
                            call_id.clone(),
                            PendingCall {
                                surface_id: surface_id.to_owned(),
                                settle: settle.take().expect("call pushed once"),
                            },
                        );
                        break;
                    }
                    // The stream receiver dropped right before UiSurfaceStream::drop acquired the lock.
                    None
                } else if let Some(detached) = registry.detached.get(surface_id) {
                    Some(detached.reattached.subscribe())
                } else {
                    return Err(gone());
                }
            };
            match wait_reattach {
                Some(mut rx) => {
                    if *rx.borrow() == ReattachState::Ended {
                        return Err(gone());
                    }
                    if *rx.borrow() == ReattachState::Attached {
                        continue;
                    }
                    tokio::select! {
                        changed = rx.changed() => {
                            if changed.is_err() || *rx.borrow() == ReattachState::Ended {
                                return Err(gone());
                            }
                        }
                        () = &mut stopped => return Err(cancelled()),
                        () = tokio::time::sleep_until(until) => return Err(not_sent()),
                    }
                }
                None => {
                    tokio::select! {
                        () = tokio::time::sleep(Duration::from_millis(5)) => {}
                        () = &mut stopped => return Err(cancelled()),
                        () = tokio::time::sleep_until(until) => return Err(not_sent()),
                    }
                }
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
        if let Some((stream, _)) = registry.surface(&call.surface_id) {
            let _ = stream.push.send(KernelEvent::UiActionCancelled {
                surface_id: call.surface_id.clone(),
                call_id: self.call_id.clone(),
                code: self.code.to_owned(),
            });
        } else if let Some(detached) = registry.detached.get_mut(&call.surface_id) {
            detached
                .pending_cancels
                .push((self.call_id.clone(), self.code.to_owned()));
        }
    }
}

/// The client a person's connection is: its authenticated identity and the person it is signed in as. Agents,
/// workflows, other kernels and connections without a person are none.
pub fn person_client(caller: &crate::runtime::command::KernelCaller) -> Option<UiClient> {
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
    pub fn note_prompt_origin(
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
