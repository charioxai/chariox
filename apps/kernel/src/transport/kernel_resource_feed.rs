// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! The kernel resource feed (docs/PROTOCOL.md §4.1.1): a client names the
//! resources it shows and the revision it holds; the kernel answers each with
//! `unchanged` or a `snapshot`, then sends a snapshot for every later change,
//! so no client polls the kernel for them.
//!
//! A watch is read with the request it replaces, as the subscription's caller,
//! so it is authorised like that request and carries the same public
//! projection. Revisions are content hashes of that projection, so they
//! survive a kernel restart.
#[path = "kernel_app_sound_feed.rs"]
mod app_sound;
#[path = "kernel_browser_audio_feed.rs"]
mod browser_audio;
#[path = "kernel_call_audio_feed.rs"]
mod call_audio;
#[path = "kernel_file_feed.rs"]
mod files;
#[path = "kernel_voice_conversation_feed.rs"]
mod voice_conversation;

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use crate::device::{Followed, PanelWatch};
use crate::error::DaemonError;
use crate::local::{
    DeviceArea, DeviceCommand, DeviceRequest, GetCredentialVaultStatusRequest,
    GetMachineRoomResourcesRequest, GetPaneFeedRequest, GetPersonInboxRequest,
    KernelResourceRefusal, KernelResourceWatch, ListAppInstallationsRequest,
    ListCredentialsRequest, ListFolderSyncsRequest, ListProviderAccountProfilesRequest,
    LocalDaemonRequest, MessagesCommand, MessagesRequest, SyncPersonDocRequest,
};
use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
use crate::runtime::router::CommandRouter;
use crate::transport::kernel_protocol::{map_kernel_error, KernelEvent, KernelResourceChange};

pub(crate) use chariox_kernel_base::boundary_constants::KERNEL_RESOURCES_SUBSCRIPTION_SCOPE;
pub(crate) const KERNEL_RESOURCES_SENTINEL_ID: &str = "__kernel_resources__";
/// Changes with no dedicated signal, such as a one-time Vault unlock being
/// consumed, reach clients within this interval.
const UNSIGNALLED_CHANGE_INTERVAL: Duration = Duration::from_secs(10);
/// A Vault lease is read again this long after it ends, so the lock is pushed.
const LEASE_END_GRACE: Duration = Duration::from_millis(50);
const APP_INSTALLATION_PAGE: u32 = 100;
const WATCH_INBOX_CAPACITY: usize = 8;
/// A burst of session changes (a card raised while its turn streams) is read once.
const PERSON_INBOX_SETTLE: Duration = Duration::from_millis(100);

/// Command types that change a feed resource; reads among them change nothing.
const CHANGING_COMMANDS: [&str; 16] = [
    "credential",
    "vault.",
    "provider_account.",
    "provider.login.",
    "provider.logout",
    "app.install",
    "app.update",
    "app.uninstall",
    "app.agent_rule.",
    // A Room archived, restored or deleted, alone or with its Project.
    "session.end",
    "session.restore",
    "session.delete",
    "project.archive",
    "project.restore",
    "project.delete",
    "machine_file.folder_sync.",
];
const READ_COMMAND_SUFFIXES: [&str; 7] = [
    ".list",
    ".get",
    ".status",
    ".copy_offers",
    "_list",
    "_get",
    "_status",
];

/// Whether a request of this command type may change what a feed shows.
/// Changes no request makes reach clients on the unsignalled interval.
pub(crate) fn may_change_resources(command_type: &str) -> bool {
    CHANGING_COMMANDS
        .iter()
        .any(|prefix| command_type.starts_with(prefix))
        && !READ_COMMAND_SUFFIXES
            .iter()
            .any(|suffix| command_type.ends_with(suffix))
}

pub(crate) use chariox_kernel_base::boundary_stores::KernelResourceChanges;

/// A new watch set for one subscription, read as `caller`, the sender of
/// `WatchKernelResources`; `reply` receives the watches the kernel refused.
pub(crate) struct WatchUpdate {
    pub(crate) watches: Vec<KernelResourceWatch>,
    pub(crate) caller: KernelCaller,
    pub(crate) same_computer: bool,
    pub(crate) reply: oneshot::Sender<Vec<KernelResourceRefusal>>,
}

pub(crate) type KernelResourceWatchSender = mpsc::Sender<WatchUpdate>;

pub(crate) fn watch_inbox() -> (KernelResourceWatchSender, mpsc::Receiver<WatchUpdate>) {
    mpsc::channel(WATCH_INBOX_CAPACITY)
}

/// Hands a watch set to the subscription's feed and waits for its refusals.
#[cfg(test)]
pub(crate) async fn submit_watch_set(
    inbox: &KernelResourceWatchSender,
    watches: Vec<KernelResourceWatch>,
    caller: KernelCaller,
) -> Result<Vec<KernelResourceRefusal>, DaemonError> {
    submit_watch_set_with_locality(inbox, watches, caller, false).await
}

/// Hands a watch set to the subscription's feed and waits for its refusals.
pub(crate) async fn submit_watch_set_with_locality(
    inbox: &KernelResourceWatchSender,
    watches: Vec<KernelResourceWatch>,
    caller: KernelCaller,
    same_computer: bool,
) -> Result<Vec<KernelResourceRefusal>, DaemonError> {
    let (reply, refused) = oneshot::channel();
    let ended = || DaemonError::MachineRequest {
        code: "kernel_resources_subscription_ended".into(),
        message: "the kernel_resources subscription ended; subscribe again, then watch".into(),
    };
    inbox
        .send(WatchUpdate {
            watches,
            caller,
            same_computer,
            reply,
        })
        .await
        .map_err(|_| ended())?;
    refused.await.map_err(|_| ended())
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum FeedResource {
    VaultStatus,
    VaultEntries,
    ProviderAccounts,
    ProviderAccountCopies,
    ProviderAccountRemovals,
    ArchivedRooms,
    AppInstallations {
        session_id: Option<String>,
    },
    OwnerView,
    /// Changes with the Rooms' pending interactions, which no request signals.
    PersonInbox,
    /// The owner's person document: the kernel's sequence, so a client syncs when it moves,
    /// and the appearance preview an agent shows on this kernel's open clients.
    PersonDoc,
    /// The person's contacts: the store's sequence and how it stands with the phone's address book.
    PersonContacts,
    MachineRoomResources {
        session_id: String,
    },
    /// Row 1029: the phone's modem and open calls; changes with every call change.
    Calls,
    /// One agent pane; changes with its Room and with the Inbox, which no request signals.
    PaneFeed {
        session_id: String,
        agent_id: String,
    },
    /// Which device areas this machine has; changes when one of their services starts or stops.
    DeviceAreas,
    /// What the settings panel of one device area shows; changes when the device services'
    /// follower of that area says so, and is read at no other time.
    DeviceArea {
        area: DeviceArea,
    },
    /// Cellular SMS status and unread count; pushed whenever messages state changes (zero polling).
    Messages,
    /// Whether agents may send texts from this machine (`chariox:texts`); pushed on rule changes.
    AgentTexts,
    /// Generic synced folders on this machine and their live status/conflicts.
    FolderSyncs,
}

impl FeedResource {
    fn parse(resource: &str, params: &Value) -> Result<Self, (&'static str, String)> {
        let Some(params) = params.as_object() else {
            return Err(("invalid_params", "params must be an object".into()));
        };
        let allow_only =
            |names: &[&str]| match params.keys().find(|key| !names.contains(&key.as_str())) {
                Some(key) => Err((
                    "invalid_params",
                    format!("`{resource}` takes no param `{key}`"),
                )),
                None => Ok(()),
            };
        match resource {
            "vault_status" => allow_only(&[]).map(|()| Self::VaultStatus),
            "vault_entries" => allow_only(&[]).map(|()| Self::VaultEntries),
            "provider_accounts" => allow_only(&[]).map(|()| Self::ProviderAccounts),
            "owner_view" => allow_only(&[]).map(|()| Self::OwnerView),
            "provider_account_copies" => allow_only(&[]).map(|()| Self::ProviderAccountCopies),
            "provider_account_removals" => allow_only(&[]).map(|()| Self::ProviderAccountRemovals),
            "archived_rooms" => allow_only(&[]).map(|()| Self::ArchivedRooms),

            "device_areas" => allow_only(&[]).map(|()| Self::DeviceAreas),
            "messages" => allow_only(&[]).map(|()| Self::Messages),
            "agent_texts" => allow_only(&[]).map(|()| Self::AgentTexts),
            "device_area" => {
                allow_only(&["area"])?;
                let area = params
                    .get("area")
                    .and_then(|area| serde_json::from_value(area.clone()).ok())
                    .ok_or((
                        "invalid_params",
                        "`area` must be one of network, bluetooth, modem, sound, display, power and lock".into(),
                    ))?;
                Ok(Self::DeviceArea { area })
            }
            "person_inbox" => allow_only(&[]).map(|()| Self::PersonInbox),
            "person_doc" => allow_only(&[]).map(|()| Self::PersonDoc),
            "person_contacts" => allow_only(&[]).map(|()| Self::PersonContacts),
            "calls" => allow_only(&[]).map(|()| Self::Calls),
            "folder_syncs" => allow_only(&[]).map(|()| Self::FolderSyncs),
            "machine_room_resources" => {
                allow_only(&["session_id"])?;
                let session_id = params
                    .get("session_id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .ok_or(("invalid_params", "`session_id` must name a Room".into()))?;
                Ok(Self::MachineRoomResources {
                    session_id: session_id.into(),
                })
            }
            "pane_feed" => {
                allow_only(&["session_id", "agent_id"])?;
                let text = |name: &str| match params.get(name) {
                    Some(Value::String(value)) if !value.is_empty() => Ok(value.clone()),
                    _ => Err((
                        "invalid_params",
                        format!("`pane_feed` needs the string `{name}`"),
                    )),
                };
                Ok(Self::PaneFeed {
                    session_id: text("session_id")?,
                    agent_id: text("agent_id")?,
                })
            }
            "app_installations" => {
                allow_only(&["session_id"])?;
                let session_id = match params.get("session_id") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(id)) => Some(id.clone()),
                    Some(_) => {
                        return Err(("invalid_params", "`session_id` must be a string".into()))
                    }
                };
                Ok(Self::AppInstallations { session_id })
            }
            _ => Err((
                "unknown_resource",
                format!("this kernel has no resource `{resource}`"),
            )),
        }
    }

    /// What the device services follow for this resource; `None` for a resource of another kind.
    fn followed(&self) -> Option<Followed> {
        match self {
            Self::DeviceAreas => Some(Followed::Areas),
            Self::DeviceArea { area } => Some(Followed::Area(*area)),
            _ => None,
        }
    }
}

struct Watched {
    resource: String,
    params: Value,
    revision: String,
    /// When the Vault lease this projection shows ends.
    lease_ends_at_ms: Option<u64>,
    /// Lease expiry timestamp already refreshed so an already-expired lease
    /// that stays unchanged never spins at `LEASE_END_GRACE`.
    lease_refreshed_at_ms: Option<u64>,
    /// True when `VaultStatus` currently reports unlocked (including one-time unlocks without expiry).
    vault_unlocked: bool,
    retry: bool,
    /// The code and message of a late modem's refusal, for a page that sends its watches again
    /// meanwhile: asking the modem once more would only make the page wait.
    waits: Option<(String, String)>,
    /// The newest reading met a modem that did not answer; `messages_changes` tells its answer.
    unanswered: bool,
}

#[derive(Default)]
struct TranscriptCursor {
    last_seq: u64,
    partial: Option<crate::local::CallTranscriptLine>,
}

struct Feed {
    router: Arc<CommandRouter>,
    source: KernelCommandSource,
    caller: Option<KernelCaller>,
    same_computer: bool,
    watched: BTreeMap<FeedResource, Watched>,
    /// The device resources among the watched ones, each followed for as long as it is watched.
    following: BTreeMap<FeedResource, PanelWatch>,
    reads: u64,
    transcript_sequences: Option<BTreeMap<String, TranscriptCursor>>,
}

/// Waits until the follower of one of `following` says its area changed, and names it.
async fn device_changed(following: &mut BTreeMap<FeedResource, PanelWatch>) -> FeedResource {
    let waits = following.iter_mut().map(|(resource, watch)| {
        Box::pin(async move {
            watch.changed().await;
            resource.clone()
        })
    });
    futures_util::future::select_all(waits).await.0
}

impl Feed {
    fn locked_message(&self) -> &'static str {
        self.router
            .runtime_state()
            .device_services()
            .locked_message()
    }

    fn is_locked_screen(&self) -> bool {
        self.caller.as_ref().is_some_and(|caller| {
            self.router
                .is_device_screen_locked(caller, self.same_computer)
        })
    }

    fn mobile_unanswered(&self) -> bool {
        self.watched
            .get(&FeedResource::DeviceArea {
                area: DeviceArea::Modem,
            })
            .is_some_and(|watched| watched.unanswered)
    }

    fn is_watching_lock(&self) -> bool {
        self.watched.contains_key(&FeedResource::DeviceArea {
            area: DeviceArea::Lock,
        })
    }

    fn allowed_while_locked(resource: &FeedResource) -> bool {
        matches!(
            resource,
            FeedResource::DeviceAreas
                | FeedResource::DeviceArea {
                    area: DeviceArea::Lock
                        | DeviceArea::Power
                        | DeviceArea::Modem
                        | DeviceArea::Airplane
                        | DeviceArea::Notifications
                        | DeviceArea::Network
                }
                | FeedResource::Calls
                | FeedResource::PersonInbox
                | FeedResource::Messages
        )
    }

    fn evict_locked_resources(&mut self) {
        self.watched
            .retain(|resource, _| Self::allowed_while_locked(resource));
        self.following
            .retain(|resource, _| Self::allowed_while_locked(resource));
    }

    async fn replace(
        &mut self,
        watches: Vec<KernelResourceWatch>,
        caller: KernelCaller,
        same_computer: bool,
    ) -> (Vec<KernelResourceRefusal>, Vec<KernelEvent>) {
        self.caller = Some(caller);
        self.same_computer = same_computer;
        let locked_screen = self.is_locked_screen();
        let mut previous = std::mem::take(&mut self.watched);
        let mut followed = std::mem::take(&mut self.following);
        let mut refused = Vec::new();
        let mut events = Vec::new();
        for watch in watches {
            let resource = match FeedResource::parse(&watch.resource, &watch.params) {
                Ok(resource) => resource,
                Err((code, message)) => {
                    refused.push(refusal(watch, code.into(), message));
                    continue;
                }
            };
            if self.watched.contains_key(&resource) {
                continue;
            }
            // Followed before it is read, and the follower says once when it has its signals:
            // no change falls between the reading and the following.
            if let Some(area) = resource.followed() {
                let following = followed
                    .remove(&resource)
                    .unwrap_or_else(|| self.router.runtime_state().device_services().follow(area));
                self.following.insert(resource.clone(), following);
            }
            let allowed_while_locked = Self::allowed_while_locked(&resource);
            if !locked_screen || allowed_while_locked {
                if let Some(kept) = previous.remove(&resource) {
                    if let Some((code, message)) = kept.waits.clone() {
                        refused.push(refusal(watch, code, message));
                        self.watched.insert(resource, kept);
                        continue;
                    }
                    if watch.known_revision.as_deref() == Some(kept.revision.as_str()) {
                        self.watched.insert(resource, kept);
                        continue;
                    }
                }
            }
            match self.read_revised(&resource, &mut events).await {
                Ok((data, revision)) => {
                    let body = if watch.known_revision.as_deref() == Some(revision.as_str()) {
                        KernelResourceChange::Unchanged {}
                    } else {
                        KernelResourceChange::Snapshot { data: data.clone() }
                    };
                    events.push(KernelEvent::KernelResourceChanged {
                        resource: watch.resource.clone(),
                        params: watch.params.clone(),
                        revision: revision.clone(),
                        body,
                    });
                    self.watched.insert(
                        resource,
                        Watched {
                            resource: watch.resource,
                            params: watch.params,
                            revision,
                            lease_ends_at_ms: lease_end(&data),
                            lease_refreshed_at_ms: None,
                            vault_unlocked: vault_unlocked(&data),
                            retry: false,
                            waits: None,
                            unanswered: false,
                        },
                    );
                }
                Err(error) => {
                    let kept = kept_when_refused(&resource, &error);
                    let unanswered = modem_was_silent(&error);
                    let error = crate::runtime::kernel_access::Refusal::exact(&error)
                        .map(crate::runtime::kernel_access::Refusal::transport_error)
                        .unwrap_or_else(|| map_kernel_error(&error));
                    if kept {
                        // The page hears of the modem once it is there, without asking again.
                        self.watched.insert(
                            resource,
                            Watched {
                                resource: watch.resource.clone(),
                                params: watch.params.clone(),
                                revision: String::new(),
                                lease_ends_at_ms: None,
                                lease_refreshed_at_ms: None,
                                vault_unlocked: false,
                                retry: false,
                                waits: Some((error.code.clone(), error.message.clone())),
                                unanswered,
                            },
                        );
                    } else {
                        self.following.remove(&resource);
                    }
                    refused.push(refusal(watch, error.code, error.message));
                }
            }
        }
        if !self.watched.contains_key(&FeedResource::Calls) {
            self.transcript_sequences = None;
        }
        (refused, events)
    }

    // Resources with dedicated change signals can sleep between events. Keep
    // polling projections with external writers, temporary access or failed reads.
    fn needs_poll(resource: &FeedResource, watched: &Watched) -> bool {
        watched.retry
            || match resource {
                FeedResource::VaultStatus => watched.vault_unlocked,
                FeedResource::MachineRoomResources { .. }
                | FeedResource::VaultEntries
                | FeedResource::ProviderAccountCopies
                | FeedResource::FolderSyncs
                | FeedResource::AppInstallations { .. }
                | FeedResource::ArchivedRooms => true,
                FeedResource::PersonDoc
                | FeedResource::PersonContacts
                | FeedResource::PersonInbox
                | FeedResource::PaneFeed { .. }
                | FeedResource::OwnerView
                | FeedResource::Calls
                | FeedResource::Messages
                | FeedResource::AgentTexts
                | FeedResource::ProviderAccounts
                | FeedResource::ProviderAccountRemovals
                | FeedResource::DeviceArea { .. }
                | FeedResource::DeviceAreas => false,
            }
    }

    fn timed_resources(&mut self, now_ms: u64, poll: bool) -> Vec<FeedResource> {
        let mut due = self.take_expired_lease_resources(now_ms);
        if poll {
            due.extend(
                self.watched
                    .iter()
                    .filter(|(r, w)| Self::needs_poll(r, w))
                    .map(|(r, _)| r.clone()),
            );
            due.sort();
            due.dedup();
        }
        due
    }

    fn watches_provider_accounts(&self) -> bool {
        self.watched.contains_key(&FeedResource::ProviderAccounts)
            || self
                .watched
                .contains_key(&FeedResource::ProviderAccountCopies)
            || self
                .watched
                .contains_key(&FeedResource::ProviderAccountRemovals)
    }

    /// A snapshot of every watched resource whose projection changed. The device resources are
    /// left out: their followers say each change, so they are never read to find one.
    async fn refresh(&mut self) -> Vec<KernelEvent> {
        let resources = self
            .watched
            .keys()
            .filter(|resource| {
                resource.followed().is_none() && !matches!(resource, FeedResource::Messages)
            })
            .cloned()
            .collect::<Vec<_>>();
        self.refresh_resources(resources).await
    }

    /// The watched resources that follow the Rooms and the Inbox, which no request signals.
    /// While the device is locked, `device_area(lock)` also follows Inbox changes so redacted
    /// lock-screen cards arrive and clear without unlocking private feeds.
    fn session_followers(&self) -> Vec<FeedResource> {
        let locked = self.router.runtime_state().device_services().is_locked();
        self.watched
            .keys()
            .filter(|resource| {
                matches!(
                    resource,
                    FeedResource::PersonInbox | FeedResource::PaneFeed { .. }
                ) || (locked
                    && matches!(
                        resource,
                        FeedResource::DeviceArea {
                            area: DeviceArea::Lock
                        }
                    ))
            })
            .cloned()
            .collect()
    }

    async fn refresh_resources(&mut self, resources: Vec<FeedResource>) -> Vec<KernelEvent> {
        let mut events = Vec::new();
        for resource in resources {
            let (data, revision) = match self.read_revised(&resource, &mut events).await {
                Ok(read) => read,
                Err(error) => {
                    let kept = kept_when_refused(&resource, &error);
                    if let Some(watched) = self.watched.get_mut(&resource) {
                        watched.retry = !kept;
                        watched.unanswered = modem_was_silent(&error);
                    }
                    if kept {
                        continue;
                    }
                    crate::logging::warn_with_fields(
                        "daemon.kernel_resource_feed",
                        "watched resource read failed",
                        serde_json::json!({ "resource": format!("{resource:?}"), "error": error.to_string() }),
                    );
                    continue;
                }
            };
            let Some(watched) = self.watched.get_mut(&resource) else {
                continue;
            };
            let new_lease = lease_end(&data);
            if watched.lease_ends_at_ms != new_lease {
                watched.lease_ends_at_ms = new_lease;
                watched.lease_refreshed_at_ms = None;
            }
            watched.retry = false;
            watched.waits = None;
            watched.unanswered = false;
            watched.vault_unlocked = vault_unlocked(&data);
            if watched.revision == revision {
                continue;
            }
            watched.revision = revision.clone();
            events.push(KernelEvent::KernelResourceChanged {
                resource: watched.resource.clone(),
                params: watched.params.clone(),
                revision,
                body: KernelResourceChange::Snapshot { data },
            });
        }
        events
    }

    fn next_lease_end(&self) -> Option<Instant> {
        self.next_lease_end_at(crate::session::unix_epoch_ms(), Instant::now())
    }

    fn next_lease_end_at(&self, now_ms: u64, now_instant: Instant) -> Option<Instant> {
        let ends_at_ms = self
            .watched
            .values()
            .filter_map(|watched| {
                let ends_at_ms = watched.lease_ends_at_ms?;
                (watched.lease_refreshed_at_ms != Some(ends_at_ms)).then_some(ends_at_ms)
            })
            .min()?;
        let left = ends_at_ms.saturating_sub(now_ms);
        Some(now_instant + Duration::from_millis(left) + LEASE_END_GRACE)
    }

    fn take_expired_lease_resources(&mut self, now_ms: u64) -> Vec<FeedResource> {
        let mut expired = Vec::new();
        for (resource, watched) in &mut self.watched {
            if let Some(ends_at_ms) = watched.lease_ends_at_ms {
                if ends_at_ms <= now_ms && watched.lease_refreshed_at_ms != Some(ends_at_ms) {
                    watched.lease_refreshed_at_ms = Some(ends_at_ms);
                    expired.push(resource.clone());
                }
            }
        }
        expired
    }

    /// The resource's data and its revision. The Inbox's revision also moves with every recorded
    /// change the cards do not show, such as a subscription moved, paused or removed, so every
    /// client reads its Subscriptions again; the mark is taken before the read, so a change during
    /// the read wakes the feed once more.
    async fn read_revised(
        &mut self,
        resource: &FeedResource,
        events: &mut Vec<KernelEvent>,
    ) -> Result<(Value, String), DaemonError> {
        let mark = matches!(resource, FeedResource::PersonInbox)
            .then(|| self.router.person_inbox_change_sequence());
        let data = self.read_unless_silent(resource, events).await?;
        let revision = match mark {
            Some(mark) => revision_of(&serde_json::json!([data, mark])),
            None => revision_of(&data),
        };
        Ok((data, revision))
    }

    /// A modem's program that does not answer holds a question open for 20 seconds and more, and
    /// everything else on the page waits for this loop. So once anybody met that silence nothing
    /// here asks again: the messages watcher does, outside the loop, and says when it is over.
    async fn read_unless_silent(
        &mut self,
        resource: &FeedResource,
        events: &mut Vec<KernelEvent>,
    ) -> Result<Value, DaemonError> {
        let (request, silence) = match resource {
            FeedResource::Messages => (
                LocalDaemonRequest::Messages(MessagesRequest {
                    command: MessagesCommand::Status,
                }),
                crate::messages::modem_silence(),
            ),
            FeedResource::DeviceArea {
                area: DeviceArea::Modem,
            } => (
                LocalDaemonRequest::Device(DeviceRequest {
                    command: DeviceCommand::status_of(DeviceArea::Modem),
                }),
                crate::device::modem_silence(),
            ),
            _ => return self.read(resource, events).await,
        };
        let service = self.router.runtime_state().messages_service();
        if service.modem_is_asked_again() {
            self.authorize_locked_feed_read(&request)?;
            return Err(silence);
        }
        let read = self.read(resource, events).await;
        if read.as_ref().is_err_and(modem_was_silent) {
            service.modem_did_not_answer();
        }
        read
    }

    async fn read(
        &mut self,
        resource: &FeedResource,
        events: &mut Vec<KernelEvent>,
    ) -> Result<Value, DaemonError> {
        match resource {
            FeedResource::VaultStatus => {
                self.read_request(LocalDaemonRequest::GetCredentialVaultStatus(
                    GetCredentialVaultStatusRequest,
                ))
                .await
            }
            FeedResource::VaultEntries => {
                self.read_request(LocalDaemonRequest::ListCredentials(ListCredentialsRequest))
                    .await
            }
            FeedResource::FolderSyncs => {
                self.read_request(LocalDaemonRequest::ListFolderSyncs(
                    ListFolderSyncsRequest {},
                ))
                .await
            }
            FeedResource::ProviderAccounts => {
                let mut accounts = self
                    .read_request(LocalDaemonRequest::ListProviderAccountProfiles(
                        ListProviderAccountProfilesRequest { provider: None },
                    ))
                    .await?;
                if let Some(accounts) = accounts.as_object_mut() {
                    accounts.remove("copies");
                    accounts.remove("pending_removals");
                }
                without_validation_times(&mut accounts);
                Ok(accounts)
            }
            FeedResource::ProviderAccountCopies => {
                let mut accounts = self
                    .read_request(LocalDaemonRequest::ListProviderAccountProfiles(
                        ListProviderAccountProfilesRequest { provider: None },
                    ))
                    .await?;
                Ok(accounts
                    .get_mut("copies")
                    .map(Value::take)
                    .unwrap_or_else(|| serde_json::json!([])))
            }
            FeedResource::ProviderAccountRemovals => {
                let mut accounts = self
                    .read_request(LocalDaemonRequest::ListProviderAccountProfiles(
                        ListProviderAccountProfilesRequest { provider: None },
                    ))
                    .await?;
                Ok(accounts
                    .get_mut("pending_removals")
                    .map(Value::take)
                    .unwrap_or_else(|| serde_json::json!([])))
            }
            FeedResource::ArchivedRooms => {
                let mut listed = self
                    .read_request(LocalDaemonRequest::ListArchivedSessions(
                        crate::local::ListArchivedSessionsRequest,
                    ))
                    .await?;
                let rooms = listed
                    .get_mut("sessions")
                    .map(Value::take)
                    .unwrap_or_else(|| serde_json::json!([]));
                Ok(serde_json::json!({ "rooms": rooms }))
            }
            FeedResource::AppInstallations { session_id } => {
                self.read_app_installations(session_id.clone()).await
            }
            FeedResource::OwnerView => {
                self.read_request(LocalDaemonRequest::OwnerView(
                    crate::local::OwnerViewRequest::Status {},
                ))
                .await
            }
            FeedResource::PersonInbox => {
                if self.is_locked_screen() {
                    let caller = self.authorize_locked_feed_read(
                        &LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest),
                    )?;
                    let response = crate::runtime::person_inbox::locked_call_inbox_response(
                        &self.router.runtime_state(),
                        &caller,
                    )?;
                    Self::project(&response)
                } else {
                    self.read_request(LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest))
                        .await
                }
            }
            FeedResource::PersonDoc => {
                // Nothing is after the greatest sequence: a read that brings and returns no entry.
                let synced = self
                    .read_request(LocalDaemonRequest::SyncPersonDoc(SyncPersonDocRequest {
                        after: u64::MAX,
                        entries: Vec::new(),
                    }))
                    .await?;
                // Read after the owner check the sync made: nobody else sees a preview.
                Ok(serde_json::json!({
                    "sequence": synced["sequence"],
                    "preview": self.router.person_doc_preview(),
                }))
            }
            FeedResource::PersonContacts => {
                // The request makes the owner check; what it answers stays here.
                self.read_request(first_contact_request()).await?;
                self.router.runtime_state().person_contacts_resource()
            }
            FeedResource::Calls => {
                let locked = self.is_locked_screen();
                let response = self
                    .dispatch(LocalDaemonRequest::Call(crate::local::CallRequest {
                        command: crate::local::CallCommand::Status,
                    }))
                    .await?;
                if locked {
                    self.transcript_sequences = None;
                    return Self::project(&response);
                }
                let data = Self::project(&response)?;
                if let crate::local::LocalDaemonResponse::Call {
                    result: crate::local::CallResult::Status { status },
                } = response
                {
                    self.transcript_events(status.open_calls, events);
                }
                Ok(data)
            }
            FeedResource::MachineRoomResources { session_id } => {
                self.read_request(LocalDaemonRequest::GetMachineRoomResources(
                    GetMachineRoomResourcesRequest {
                        session_id: session_id.clone(),
                    },
                ))
                .await
            }
            FeedResource::PaneFeed {
                session_id,
                agent_id,
            } => {
                self.read_request(LocalDaemonRequest::GetPaneFeed(GetPaneFeedRequest {
                    session_id: session_id.clone(),
                    agent_id: agent_id.clone(),
                }))
                .await
            }
            FeedResource::DeviceAreas => self.read_device(DeviceCommand::Areas).await,
            FeedResource::DeviceArea { area } => {
                let status = DeviceCommand::status_of(*area);
                if *area == DeviceArea::Network && self.is_locked_screen() {
                    let req = LocalDaemonRequest::Device(DeviceRequest {
                        command: status.clone(),
                    });
                    let _ = self.authorize_locked_feed_read(&req)?;
                    let mut result = self.router.runtime_state().device_request(status).await?;
                    if let crate::local::DeviceResult::Wifi { wifi } = &mut result {
                        wifi.networks.retain(|net| net.connected);
                        for net in &mut wifi.networks {
                            net.ssid.clear();
                        }
                    }
                    Self::project(&crate::local::LocalDaemonResponse::Device { result })
                } else {
                    self.read_device(status).await
                }
            }
            FeedResource::Messages => {
                if self.is_locked_screen() {
                    let req = LocalDaemonRequest::Messages(MessagesRequest {
                        command: MessagesCommand::Status,
                    });
                    let caller = self.authorize_locked_feed_read(&req)?;
                    let owner = crate::runtime::command::caller_user_id(&caller);
                    let service = self.router.runtime_state().messages_service();
                    let status = service.status(&owner).await?;
                    let scrubbed = crate::local::MessagesStatus {
                        sms_capable: status.sms_capable,
                        modem_name: None,
                        unread_count: status.unread_count,
                        threads_revision: status.threads_revision,
                        rules: crate::local::MessagesRules::default(),
                    };
                    Self::project(&crate::local::LocalDaemonResponse::Messages {
                        result: crate::local::MessagesResult::Status { status: scrubbed },
                    })
                } else {
                    self.read_request(LocalDaemonRequest::Messages(MessagesRequest {
                        command: MessagesCommand::Status,
                    }))
                    .await
                }
            }
            FeedResource::AgentTexts => {
                self.read_request(LocalDaemonRequest::ListAppAgentRules(
                    crate::local::AppWorkerRequest {
                        installation_id: crate::runtime::state::agent_texts::AGENT_TEXTS_ID.into(),
                    },
                ))
                .await
            }
        }
    }

    async fn read_device(&mut self, command: DeviceCommand) -> Result<Value, DaemonError> {
        self.read_request(LocalDaemonRequest::Device(DeviceRequest { command }))
            .await
    }

    /// Every page, so the snapshot is the whole list.
    async fn read_app_installations(
        &mut self,
        session_id: Option<String>,
    ) -> Result<Value, DaemonError> {
        let mut installations = Vec::new();
        let mut builtin_apps_missing = Value::Null;
        let mut after = None;
        loop {
            let page = self
                .read_request(LocalDaemonRequest::ListAppInstallations(
                    ListAppInstallationsRequest {
                        session_id: session_id.clone(),
                        after,
                        limit: Some(APP_INSTALLATION_PAGE),
                    },
                ))
                .await;
            let mut page = match page {
                Ok(page) => page,
                // A Room collaborator owns no Apps on this kernel, and the owner's cannot be opened by anyone
                // else: the list outside a Room is empty for them, not a refusal a client must treat as a failure.
                Err(DaemonError::OwnershipAccessDenied { .. }) if session_id.is_none() => {
                    return Ok(serde_json::json!({ "installations": [] }));
                }
                Err(error) => return Err(error),
            };
            if let Some(Value::Array(rows)) = page.get_mut("installations").map(Value::take) {
                installations.extend(rows);
            }
            if let Some(notice) = page.get_mut("builtin_apps_missing") {
                builtin_apps_missing = notice.take();
            }
            match page.get("next_cursor").and_then(Value::as_str) {
                Some(cursor) => after = Some(cursor.to_owned()),
                None => break,
            }
        }
        Ok(serde_json::json!({
            "installations": installations,
            "builtin_apps_missing": builtin_apps_missing
        }))
    }

    /// The first snapshot supplies history. Later reads can include several lines from one wake.
    /// Keep a cursor only for calls still open in this owner's authorised snapshot.
    fn transcript_events(
        &mut self,
        calls: Vec<crate::local::OpenCall>,
        events: &mut Vec<KernelEvent>,
    ) {
        use crate::local::CallTranscriptSpeaker::{Agent, Caller};
        let mut current = BTreeMap::new();
        for open in calls {
            let id = open.call.call_id;
            let live_partial = open.lines.iter().find(|line| !line.is_final).cloned();
            let mut last_seq = open.lines.last().map_or(0, |line| line.seq);
            if let Some(previous) = &self.transcript_sequences {
                let cursor = previous.get(&id);
                let seen = cursor.map_or(0, |cursor| cursor.last_seq);
                last_seq = last_seq.max(seen);
                let partial = cursor.and_then(|cursor| cursor.partial.as_ref());
                let mut partial_present = false;
                for line in open.lines {
                    if partial.is_some_and(|old| old.seq == line.seq) {
                        partial_present = true;
                    }
                    let revised = partial.is_some_and(|old| old.seq == line.seq && old != &line);
                    if (line.seq > seen || revised) && matches!(line.speaker, Caller | Agent) {
                        events.push(KernelEvent::CallTranscript {
                            call_id: id.clone(),
                            line,
                        });
                    }
                }
                if let Some(old) =
                    partial.filter(|old| !partial_present && matches!(old.speaker, Caller | Agent))
                {
                    events.push(KernelEvent::CallTranscript {
                        call_id: id.clone(),
                        line: crate::local::CallTranscriptLine {
                            seq: old.seq,
                            at_ms: crate::session::unix_epoch_ms(),
                            speaker: old.speaker,
                            text: String::new(),
                            is_final: true,
                        },
                    });
                }
            }
            current.insert(
                id,
                TranscriptCursor {
                    last_seq,
                    partial: live_partial,
                },
            );
        }
        self.transcript_sequences = Some(current);
    }

    fn authorize_locked_feed_read(
        &mut self,
        request: &LocalDaemonRequest,
    ) -> Result<KernelCaller, DaemonError> {
        let caller = self
            .caller
            .clone()
            .ok_or_else(|| DaemonError::MachineRequest {
                code: "kernel_resources_unwatched".into(),
                message: "send WatchKernelResources before reading".into(),
            })?;
        self.reads += 1;
        let mut command = KernelCommand::from_local_request_with_caller(
            format!(
                "kernel-resources-locked-{}-{}",
                crate::session::unix_epoch_ms(),
                self.reads
            ),
            self.source.clone(),
            caller.clone(),
            None,
            None,
            request,
        );
        command.same_computer = self.same_computer;
        self.router
            .authorize_relay_collaborator_request(&command, request)?;
        Ok(caller)
    }

    async fn read_request(&mut self, request: LocalDaemonRequest) -> Result<Value, DaemonError> {
        Self::project(&self.dispatch(request).await?)
    }

    async fn dispatch(
        &mut self,
        request: LocalDaemonRequest,
    ) -> Result<crate::local::LocalDaemonResponse, DaemonError> {
        let caller = self
            .caller
            .clone()
            .ok_or_else(|| DaemonError::MachineRequest {
                code: "kernel_resources_unwatched".into(),
                message: "send WatchKernelResources before reading".into(),
            })?;
        self.reads += 1;
        let mut command = KernelCommand::from_local_request_with_caller(
            format!(
                "kernel-resources-{}-{}",
                crate::session::unix_epoch_ms(),
                self.reads
            ),
            self.source.clone(),
            caller,
            None,
            None,
            &request,
        );
        command.same_computer = self.same_computer;
        self.router
            .authorize_relay_collaborator_request(&command, &request)?;
        self.router
            .dispatch_resource_feed_read(command, request)
            .await
    }

    fn project(response: &crate::local::LocalDaemonResponse) -> Result<Value, DaemonError> {
        let mut value =
            serde_json::to_value(response).map_err(|error| DaemonError::LocalTransport {
                operation: "serialize kernel resource",
                message: error.to_string(),
            })?;
        crate::local::redact_client_response_value(&mut value);
        // A response is `{ "<Variant>": { fields } }`; the projection is its fields.
        Ok(match value {
            Value::Object(mut variant) if variant.len() == 1 => variant
                .values_mut()
                .next()
                .map(Value::take)
                .unwrap_or(Value::Null),
            other => other,
        })
    }
}

/// A phone's modem that is late refuses a read, but the watch stays: its follower says when there is
/// something to read. The feed itself does not ask again, because everything else waits for it.
fn kept_when_refused(resource: &FeedResource, error: &DaemonError) -> bool {
    match resource {
        // ModemManager answers and has no modem now.
        FeedResource::DeviceArea {
            area: DeviceArea::Modem,
        } => {
            modem_was_silent(error)
                || matches!(
                    error,
                    DaemonError::MachineRequest { code, .. }
                    | DaemonError::RelayTransport { code, .. }
                        if code == "mobile_absent"
                )
        }
        FeedResource::Messages => modem_was_silent(error),
        _ => false,
    }
}

fn modem_was_silent(error: &DaemonError) -> bool {
    crate::messages::modem_was_silent(error) || crate::device::modem_was_silent(error)
}

fn refusal(watch: KernelResourceWatch, code: String, message: String) -> KernelResourceRefusal {
    KernelResourceRefusal {
        resource: watch.resource,
        params: watch.params,
        code,
        message,
    }
}

/// When the kernel last checked an account is drawn by no client, and every check moves it (each kernel start runs one): left in the
/// projection, a client's remembered accounts would never be answered `unchanged` after a restart.
fn without_validation_times(accounts: &mut Value) {
    if let Some(Value::Array(profiles)) = accounts.get_mut("profiles") {
        for profile in profiles.iter_mut().filter_map(Value::as_object_mut) {
            profile.remove("last_validated_at_ms");
        }
    }
}

fn revision_of(data: &Value) -> String {
    let digest = Sha256::digest(serde_json::to_vec(data).unwrap_or_default());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn vault_unlocked(data: &Value) -> bool {
    data.get("status")
        .and_then(|status| status.get("unlocked"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// When the data stops being true by itself: the Vault locks again, or an appearance preview ends.
fn lease_end(data: &Value) -> Option<u64> {
    if let Some(ends_at_ms) = data
        .get("preview")
        .and_then(|preview| preview.get("ends_at_ms"))
    {
        return ends_at_ms.as_u64();
    }
    let status = data.get("status")?;
    if status.get("unlocked")?.as_bool()? {
        status.get("expires_at_ms")?.as_u64()
    } else {
        None
    }
}

/// Serves one `kernel_resources` subscription until its inbox closes or
/// `emit` reports the subscriber gone.
pub(crate) async fn run_kernel_resource_feed<E, F>(
    router: Arc<CommandRouter>,
    source: KernelCommandSource,
    mut updates: mpsc::Receiver<WatchUpdate>,
    heartbeat_interval: Duration,
    mut emit: E,
) where
    E: FnMut(KernelEvent) -> F,
    F: Future<Output = bool>,
{
    let (file_events, mut file_changes) = mpsc::channel(1);
    let mut file_watch = None;
    let (call_audio_events, mut call_audio_frames) = mpsc::channel(32);
    let mut call_audio_watch: Option<call_audio::CallAudioFeed> = None;
    let mut voice_conversation_watch: Option<(
        voice_conversation::VoiceConversationFeed,
        mpsc::Receiver<KernelEvent>,
    )> = None;
    let (browser_audio_events, mut browser_audio_frames) = mpsc::channel(32);
    let mut browser_audio_watch: Option<browser_audio::BrowserAudioFeed> = None;
    let (app_sound_events, mut app_sound_frames) = mpsc::channel(32);
    let mut app_sound_watch: Option<app_sound::AppSoundFeed> = None;
    let mut owner_view_guard = None;
    let mut changes = router.kernel_resource_changes().subscribe();
    changes.borrow_and_update();
    let sessions = Arc::clone(&router);
    let mut sessions_seen = sessions.session_projection_change_sequence();
    let owner_view_runtime = sessions.runtime_state();
    let owner_view = owner_view_runtime.owner_view_changes();
    let mut owner_view_seen = owner_view.sequence();
    let messages_changes = owner_view_runtime.messages_changes();
    let mut messages_seen = messages_changes.sequence();
    let mut lock_changes = owner_view_runtime
        .device_services()
        .subscribe_lock_changes();
    lock_changes.borrow_and_update();
    let mut inbox_seen = sessions.person_inbox_change_sequence();
    let mut person_doc_seen = sessions.person_doc_change_sequence();
    let call_runtime = sessions.runtime_state();
    let mut calls_seen = call_runtime.calls().changes().sequence();
    let mut sound_seen = call_runtime.sound_revision();
    let mut contacts_seen = call_runtime.person_contacts_change_sequence();
    let provider_accounts = call_runtime.provider_account_profile_registry().clone();
    let mut provider_accounts_seen = provider_accounts.auth_revision();
    let mut feed = Feed {
        router,
        source,
        caller: None,
        same_computer: false,
        watched: BTreeMap::new(),
        following: BTreeMap::new(),
        reads: 0,
        transcript_sequences: None,
    };
    let mut next_heartbeat = Instant::now();
    let mut next_unsignalled: Option<Instant> = None;
    loop {
        if !feed.watched.iter().any(|(r, w)| Feed::needs_poll(r, w)) {
            next_unsignalled = None;
        } else if next_unsignalled.is_none() {
            next_unsignalled = Some(Instant::now() + UNSIGNALLED_CHANGE_INTERVAL);
        }
        let lease_end = feed.next_lease_end();
        let owner_view_reconfirm = feed
            .watched
            .contains_key(&FeedResource::OwnerView)
            .then(|| {
                owner_view_runtime
                    .next_owner_view_reconfirm_deadline()
                    .map(Instant::from_std)
            })
            .flatten();
        let wake = [
            Some(next_heartbeat),
            next_unsignalled,
            lease_end,
            owner_view_reconfirm,
        ]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(next_heartbeat);
        let events = tokio::select! {
            update = updates.recv() => {
                let Some(update) = update else { return };
                let (files, rest): (Vec<_>, Vec<_>) = update.watches.into_iter().partition(|watch| watch.resource == "file_changes");
                let (call_audio_watches, rest): (Vec<_>, Vec<_>) = rest.into_iter().partition(|watch| watch.resource == "call_audio");
                let (voice_conversation_watches, rest): (Vec<_>, Vec<_>) = rest.into_iter().partition(|watch| watch.resource == crate::local::VOICE_CONVERSATION_RESOURCE);
                let (browser_audio_watches, rest): (Vec<_>, Vec<_>) = rest.into_iter().partition(|watch| watch.resource == "browser_audio");
                let (app_sound_watches, resources): (Vec<_>, Vec<_>) = rest.into_iter().partition(|watch| watch.resource == app_sound::RESOURCE);
                file_watch = None;
                let (mut refused, mut events) = feed
                    .replace(resources, update.caller.clone(), update.same_computer)
                    .await;
                if feed.watched.contains_key(&FeedResource::OwnerView) {
                    if owner_view_guard.is_none() {
                        owner_view_guard = owner_view_runtime.register_owner_view_feed();
                    }
                } else {
                    owner_view_guard = None;
                }
                if files.len() > 1 {
                    refused.extend(files.into_iter().map(|watch| refusal(watch, "file_watch_limit".into(), "send one file_changes watch set per client".into())));
                } else if let Some(watch) = files.into_iter().next() {
                    if feed.router.is_device_screen_locked(&update.caller, update.same_computer) {
                        refused.push(refusal(
                            watch,
                            "device_locked".into(),
                            feed.locked_message().into(),
                        ));
                    } else {
                        match files::start(Arc::clone(&feed.router), feed.source.clone(), update.caller.clone(), &watch, file_events.clone()).await {
                            Ok((running, initial)) => { file_watch = Some(running); events.push(initial); },
                            Err(message) => refused.push(refusal(watch, "file_watch_refused".into(), message)),
                        }
                    }
                }
                if call_audio_watches.len() > 1 {
                    call_audio_watch = None;
                    refused.extend(call_audio_watches.into_iter().map(|watch| refusal(watch, "call_audio_watch_limit".into(), "watch one call_audio stream per client".into())));
                } else if feed.router.is_device_screen_locked(&update.caller, update.same_computer) {
                    call_audio_watch = None;
                    refused.extend(call_audio_watches.into_iter().map(|watch| refusal(watch, "device_locked".into(), feed.locked_message().into())));
                } else if let Some(watch) = call_audio_watches.into_iter().next() {
                    let keep_existing = call_audio_watch
                        .as_ref()
                        .is_some_and(|existing| existing.matches_authorized(&feed.router, &update.caller, &watch));
                    if !keep_existing {
                        call_audio_watch = None;
                        match call_audio::start(Arc::clone(&feed.router), update.caller.clone(), &watch, call_audio_events.clone()).await {
                            Ok((running, initial)) => { call_audio_watch = Some(running); events.push(initial); },
                            Err(message) => refused.push(refusal(watch, "call_audio_watch_refused".into(), message)),
                        }
                    }
                } else {
                    call_audio_watch = None;
                }
                if feed.router.is_device_screen_locked(&update.caller, update.same_computer) {
                    voice_conversation_watch = None;
                    refused.extend(voice_conversation_watches.into_iter().map(|watch| refusal(watch, "device_locked".into(), feed.locked_message().into())));
                } else if voice_conversation_watches.len() > 1 {
                    voice_conversation_watch = None;
                    refused.extend(voice_conversation_watches.into_iter().map(|watch| refusal(watch, "voice_conversation_watch_limit".into(), "watch one voice conversation per client".into())));
                } else if let Some(watch) = voice_conversation_watches.into_iter().next() {
                    let keep_existing = voice_conversation_watch
                        .as_ref()
                        .is_some_and(|(existing, _)| existing.matches(&update.caller, &watch));
                    if !keep_existing {
                        voice_conversation_watch = None;
                        let (voice_events_tx, voice_frames_rx) = mpsc::channel(64);
                        match voice_conversation::start(&feed.router, &update.caller, &watch, voice_events_tx) {
                            Ok((running, initial)) => { voice_conversation_watch = Some((running, voice_frames_rx)); events.push(initial); },
                            Err(message) => refused.push(refusal(watch, "voice_conversation_watch_refused".into(), message)),
                        }
                    }
                } else {
                    voice_conversation_watch = None;
                }
                if browser_audio_watches.len() > 1 {
                    browser_audio_watch = None;
                    refused.extend(browser_audio_watches.into_iter().map(|watch| refusal(watch, "browser_audio_watch_limit".into(), "watch one browser_audio stream per client".into())));
                } else if feed.router.is_device_screen_locked(&update.caller, update.same_computer) {
                    browser_audio_watch = None;
                    refused.extend(browser_audio_watches.into_iter().map(|watch| refusal(watch, "device_locked".into(), feed.locked_message().into())));
                } else if let Some(watch) = browser_audio_watches.into_iter().next() {
                    let keep_existing = browser_audio_watch
                        .as_ref()
                        .is_some_and(|existing| existing.matches_authorized(&feed.router, &update.caller, update.same_computer, &watch));
                    if !keep_existing {
                        browser_audio_watch = None;
                        match browser_audio::start(Arc::clone(&feed.router), update.caller.clone(), update.same_computer, &watch, browser_audio_events.clone()).await {
                            Ok((running, initial)) => { browser_audio_watch = Some(running); events.push(initial); },
                            Err(message) => refused.push(refusal(watch, "browser_audio_watch_refused".into(), message)),
                        }
                    }
                } else {
                    browser_audio_watch = None;
                }
                if feed.router.is_device_screen_locked(&update.caller, update.same_computer) {
                    app_sound_watch = None;
                    refused.extend(app_sound_watches.into_iter().map(|watch| refusal(watch, "device_locked".into(), feed.locked_message().into())));
                } else if app_sound_watches.len() > 1 {
                    app_sound_watch = None;
                    refused.extend(app_sound_watches.into_iter().map(|watch| refusal(watch, "app_sound_watch_limit".into(), "watch app_sound once per client".into())));
                } else if let Some(watch) = app_sound_watches.into_iter().next() {
                    let keep_existing = app_sound_watch
                        .as_ref()
                        .is_some_and(|existing| existing.matches_authorized(&feed.router, &update.caller, update.same_computer, &watch));
                    if !keep_existing {
                        app_sound_watch = None;
                        match app_sound::start(Arc::clone(&feed.router), &update.caller, update.same_computer, &watch, app_sound_events.clone()) {
                            Ok((running, initial)) => { app_sound_watch = Some(running); events.push(initial); },
                            Err(message) => refused.push(refusal(watch, "app_sound_watch_refused".into(), message)),
                        }
                    }
                } else {
                    app_sound_watch = None;
                }
                let _ = update.reply.send(refused);
                events
            }
            Some(event) = file_changes.recv(), if file_watch.is_some() => {
                if feed.caller.as_ref().is_some_and(|caller| {
                    feed.router
                        .is_device_screen_locked(caller, feed.same_computer)
                }) {
                    file_watch = None;
                    Vec::new()
                } else {
                    vec![event]
                }
            }
            frame = async {
                match voice_conversation_watch.as_mut() {
                    Some((_, frames)) => frames.recv().await,
                    None => std::future::pending().await,
                }
            }, if voice_conversation_watch.is_some() => {
                match frame {
                    Some(event) if !feed.is_locked_screen() => vec![event],
                    _ => {
                        voice_conversation_watch = None;
                        Vec::new()
                    }
                }
            }
            Some(event) = call_audio_frames.recv(), if call_audio_watch.is_some() => {
                if feed.caller.as_ref().is_some_and(|caller| {
                    feed.router
                        .is_device_screen_locked(caller, feed.same_computer)
                }) {
                    call_audio_watch = None;
                    Vec::new()
                } else {
                    vec![event]
                }
            }
            Some(event) = browser_audio_frames.recv(), if browser_audio_watch.is_some() => {
                if feed.caller.as_ref().is_some_and(|caller| {
                    feed.router
                        .is_device_screen_locked(caller, feed.same_computer)
                }) {
                    browser_audio_watch = None;
                    Vec::new()
                } else {
                    vec![event]
                }
            }
            // A screen elsewhere has no lock of this machine; its own one gets no frames.
            Some(event) = app_sound_frames.recv(), if app_sound_watch.is_some() => vec![event],
            () = sessions.wait_for_session_projection_change_after(sessions_seen), if !feed.session_followers().is_empty() || (feed.is_locked_screen() && feed.is_watching_lock()) => {
                tokio::time::sleep(PERSON_INBOX_SETTLE).await;
                sessions_seen = sessions.session_projection_change_sequence();
                let mut to_refresh = feed.session_followers();
                if feed.is_locked_screen() && feed.is_watching_lock() {
                    to_refresh.push(FeedResource::DeviceArea { area: DeviceArea::Lock });
                }
                feed.refresh_resources(to_refresh).await
            }
            () = sessions.wait_for_person_inbox_change_after(inbox_seen), if !feed.session_followers().is_empty() || (feed.is_locked_screen() && feed.is_watching_lock()) => {
                inbox_seen = sessions.person_inbox_change_sequence();
                let mut to_refresh = feed.session_followers();
                if feed.is_locked_screen() && feed.is_watching_lock() {
                    to_refresh.push(FeedResource::DeviceArea { area: DeviceArea::Lock });
                }
                feed.refresh_resources(to_refresh).await
            }
            () = sessions.wait_for_person_doc_change_after(person_doc_seen), if feed.watched.contains_key(&FeedResource::PersonDoc) => {
                person_doc_seen = sessions.person_doc_change_sequence();
                feed.refresh_resources(vec![FeedResource::PersonDoc]).await
            }
            () = call_runtime.wait_for_person_contacts_change_after(contacts_seen), if feed.watched.contains_key(&FeedResource::PersonContacts) => {
                contacts_seen = call_runtime.person_contacts_change_sequence();
                feed.refresh_resources(vec![FeedResource::PersonContacts]).await
            }
            () = call_runtime.calls().changes().wait_for_change_after(calls_seen), if feed.watched.contains_key(&FeedResource::Calls) || (feed.is_locked_screen() && feed.is_watching_lock()) => {
                calls_seen = call_runtime.calls().changes().sequence();
                let mut to_refresh = Vec::new();
                if feed.watched.contains_key(&FeedResource::Calls) {
                    to_refresh.push(FeedResource::Calls);
                }
                if feed.is_locked_screen() && feed.is_watching_lock() {
                    to_refresh.push(FeedResource::DeviceArea { area: DeviceArea::Lock });
                }
                feed.refresh_resources(to_refresh).await
            }
            () = call_runtime.lock_screen_sound_changes(sound_seen), if feed.is_locked_screen() && feed.is_watching_lock() => {
                sound_seen = call_runtime.sound_revision();
                feed.refresh_resources(vec![FeedResource::DeviceArea { area: DeviceArea::Lock }]).await
            }
            () = owner_view.wait_for_change_after(owner_view_seen), if feed.watched.contains_key(&FeedResource::OwnerView) => {
                owner_view_seen = owner_view.sequence();
                feed.refresh_resources(vec![FeedResource::OwnerView]).await
            }
            () = messages_changes.wait_for_change_after(messages_seen), if feed.watched.contains_key(&FeedResource::Messages) || feed.mobile_unanswered() || (feed.is_locked_screen() && feed.is_watching_lock()) => {
                messages_seen = messages_changes.sequence();
                let mut to_refresh = Vec::new();
                if feed.mobile_unanswered() {
                    to_refresh.push(FeedResource::DeviceArea { area: DeviceArea::Modem });
                }
                if feed.watched.contains_key(&FeedResource::Messages) {
                    to_refresh.push(FeedResource::Messages);
                }
                if feed.is_locked_screen() && feed.is_watching_lock() {
                    to_refresh.push(FeedResource::DeviceArea { area: DeviceArea::Lock });
                }
                feed.refresh_resources(to_refresh).await
            }
            changed = lock_changes.changed() => {
                if changed.is_err() {
                    return;
                }
                if feed.is_locked_screen() {
                    file_watch = None;
                    call_audio_watch = None;
                    browser_audio_watch = None;
                    voice_conversation_watch = None;
                    feed.evict_locked_resources();
                }
                let all: Vec<_> = feed.watched.keys().cloned().collect();
                feed.refresh_resources(all).await
            }
            () = provider_accounts.wait_for_auth_change_after(provider_accounts_seen), if feed.watches_provider_accounts() => {
                provider_accounts_seen = provider_accounts.auth_revision();
                let to_refresh: Vec<_> = feed
                    .watched
                    .keys()
                    .filter(|resource| {
                        matches!(
                            resource,
                            FeedResource::ProviderAccounts
                                | FeedResource::ProviderAccountCopies
                                | FeedResource::ProviderAccountRemovals
                        )
                    })
                    .cloned()
                    .collect();
                feed.refresh_resources(to_refresh).await
            }
            resource = device_changed(&mut feed.following), if !feed.following.is_empty() => {
                feed.refresh_resources(vec![resource]).await
            }
            changed = changes.changed() => {
                if changed.is_err() {
                    return;
                }
                if (file_watch.is_some()
                    || call_audio_watch.is_some()
                    || browser_audio_watch.is_some()
                    || voice_conversation_watch.is_some())
                    && feed.is_locked_screen()
                {
                    file_watch = None;
                    call_audio_watch = None;
                    browser_audio_watch = None;
                    voice_conversation_watch = None;
                }
                feed.refresh().await
            }
            () = tokio::time::sleep_until(wake) => {
                let now = Instant::now();
                let now_ms = crate::session::unix_epoch_ms();
                let mut events = Vec::new();
                if owner_view_reconfirm.is_some_and(|end| now >= end) {
                    let _ = owner_view_runtime.expire_unconfirmed_owner_view_tab();
                }
                if now >= next_heartbeat {
                    next_heartbeat = now + heartbeat_interval;
                    events.push(KernelEvent::Heartbeat {
                        session_id: KERNEL_RESOURCES_SENTINEL_ID.to_string(),
                    });
                }
                let poll = next_unsignalled.is_some_and(|due| now >= due);
                if poll {
                    next_unsignalled = Some(now + UNSIGNALLED_CHANGE_INTERVAL);
                }
                if poll || lease_end.is_some_and(|end| now >= end) {
                    let due = feed.timed_resources(now_ms, poll);
                    events.extend(feed.refresh_resources(due).await);
                }
                events
            }
        };
        for event in events {
            if !emit(event).await {
                return;
            }
        }
    }
}

fn first_contact_request() -> LocalDaemonRequest {
    LocalDaemonRequest::PersonContacts(crate::local::PersonContactsRequest {
        command: crate::local::PersonContactsCommand::BookStatus,
    })
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
#[path = "kernel_resource_feed_tests.rs"]
mod tests;
