//! One kernel notification router. Local delivery uses durable inbox admission;
//! Both local and authenticated E2EE peer delivery feed the App receipt store.
use super::{KernelRuntimeOwnedState, KernelRuntimeState};
use crate::durable_state::{
    notification_target::WorkflowNotificationTarget,
    workflow_notifications::{
        self as store, naming,
        remote_install::Generation,
        subscription_settings::{self, Hold},
        NotificationOperation, NotificationOutcome, PreparedNotification, SourceAdmission,
    },
};
use crate::{error::DaemonError, local::*, session::SessionService};
use std::collections::BTreeSet;

pub enum NotificationRoute {
    Local,
    Peer,
}
pub fn route(home_kernel: &str, target_kernel: &str) -> NotificationRoute {
    if home_kernel == target_kernel {
        NotificationRoute::Local
    } else {
        NotificationRoute::Peer
    }
}
pub fn source_available(sessions: &SessionService, source: &WorkflowNotificationSource) -> bool {
    let in_live_room = || {
        sessions.get_session(&source.session_id).is_ok_and(|s| {
            s.owner_user_id() == source.owner_user_id
                && s.host_daemon_id() == source.kernel_id
                && s.status() != crate::session::SessionStatus::Ended
        })
    };
    match source.kind {
        // An App's event source belongs to the owner's installation, not to a Room: listing
        // keeps it enabled exactly while the installation and the route exist. A watcher's
        // source is enabled exactly while the watcher exists. The device source belongs to the
        // machine and stays once its services were seen.
        crate::local::NotificationSourceKind::AppEvent
        | crate::local::NotificationSourceKind::Watcher
        | crate::local::NotificationSourceKind::Device
        | crate::local::NotificationSourceKind::KernelPresence
        | crate::local::NotificationSourceKind::PersonCards => true,
        crate::local::NotificationSourceKind::OwnerAction => in_live_room(),
        crate::local::NotificationSourceKind::WorkflowRun => {
            in_live_room()
                && sessions
                    .resolve_workflow_ref(&source.session_id, &source.workflow_id)
                    .is_ok()
        }
        crate::local::NotificationSourceKind::WorkflowExit => {
            in_live_room()
                && sessions
                    .resolve_workflow_ref(&source.session_id, &source.workflow_id)
                    .is_ok_and(|workflow| {
                        workflow
                            .node(&source.exit_node_id)
                            .is_some_and(|node| node.can_complete_workflow_run())
                    })
        }
    }
}
fn room_title_of(sessions: &SessionService, session_id: &str) -> Option<String> {
    sessions.get_session(session_id).ok().and_then(|session| {
        session
            .alias()
            .map(str::trim)
            .filter(|title| !title.is_empty() && *title != session_id)
            .map(str::to_owned)
            .or_else(|| {
                std::path::Path::new(session.workspace_id())
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(str::trim)
                    .filter(|title| !title.is_empty() && *title != session_id)
                    .map(str::to_owned)
            })
    })
}

pub fn is_live_room_source(sessions: &SessionService, source: &WorkflowNotificationSource) -> bool {
    match source.kind {
        NotificationSourceKind::WorkflowExit
        | NotificationSourceKind::WorkflowRun
        | NotificationSourceKind::OwnerAction => sessions
            .get_session(&source.session_id)
            .is_ok_and(|session| session.status() != crate::session::SessionStatus::Ended),
        NotificationSourceKind::AppEvent
        | NotificationSourceKind::Watcher
        | NotificationSourceKind::Device
        | NotificationSourceKind::KernelPresence
        | NotificationSourceKind::PersonCards => true,
    }
}

pub fn is_machine_source_kind(kind: NotificationSourceKind) -> bool {
    matches!(
        kind,
        NotificationSourceKind::Device
            | NotificationSourceKind::PersonCards
            | NotificationSourceKind::KernelPresence
    )
}

fn source_group_rank(kind: NotificationSourceKind) -> u8 {
    match kind {
        NotificationSourceKind::AppEvent => 0,
        NotificationSourceKind::WorkflowExit
        | NotificationSourceKind::WorkflowRun
        | NotificationSourceKind::Watcher
        | NotificationSourceKind::OwnerAction => 1,
        NotificationSourceKind::Device
        | NotificationSourceKind::PersonCards
        | NotificationSourceKind::KernelPresence => 2,
    }
}

fn machine_kind_rank(kind: NotificationSourceKind) -> u8 {
    match kind {
        NotificationSourceKind::Device => 0,
        NotificationSourceKind::PersonCards => 1,
        NotificationSourceKind::KernelPresence => 2,
        _ => 3,
    }
}

/// Canonical picker and agent ordering: Apps, Workflows, Machines; online before offline;
/// within Machines, home first then named machines alphabetically, with Device / Cards / Presence order.
pub fn sort_source_summaries(home_kernel: &str, sources: &mut [WorkflowNotificationSourceSummary]) {
    let mut machine_online = std::collections::BTreeMap::<String, bool>::new();
    for source in sources.iter() {
        if is_machine_source_kind(source.kind) {
            let entry = machine_online
                .entry(source.kernel_id.clone())
                .or_insert(false);
            if source.available {
                *entry = true;
            }
        }
    }
    sources.sort_by(|a, b| {
        let ga = source_group_rank(a.kind);
        let gb = source_group_rank(b.kind);
        if ga != gb {
            return ga.cmp(&gb);
        }
        if ga == 2 {
            let a_online = machine_online
                .get(&a.kernel_id)
                .copied()
                .unwrap_or(a.available);
            let b_online = machine_online
                .get(&b.kernel_id)
                .copied()
                .unwrap_or(b.available);
            let a_home = a.kernel_id == home_kernel;
            let b_home = b.kernel_id == home_kernel;
            let a_name = a.machine_name.as_deref().map(str::to_lowercase);
            let b_name = b.machine_name.as_deref().map(str::to_lowercase);
            return (!a_online)
                .cmp(&(!b_online))
                .then_with(|| (!a_home).cmp(&(!b_home)))
                .then_with(|| a_name.is_none().cmp(&b_name.is_none()))
                .then_with(|| a_name.cmp(&b_name))
                .then_with(|| a.kernel_id.cmp(&b.kernel_id))
                .then_with(|| machine_kind_rank(a.kind).cmp(&machine_kind_rank(b.kind)))
                .then_with(|| {
                    a.display_name
                        .to_lowercase()
                        .cmp(&b.display_name.to_lowercase())
                })
                .then_with(|| a.source_id.cmp(&b.source_id));
        }
        (!a.available)
            .cmp(&(!b.available))
            .then_with(|| {
                a.display_name
                    .to_lowercase()
                    .cmp(&b.display_name.to_lowercase())
            })
            .then_with(|| {
                a.room_title
                    .as_deref()
                    .map(str::to_lowercase)
                    .cmp(&b.room_title.as_deref().map(str::to_lowercase))
            })
            .then_with(|| {
                a.machine_name
                    .as_deref()
                    .map(str::to_lowercase)
                    .cmp(&b.machine_name.as_deref().map(str::to_lowercase))
            })
            .then_with(|| a.source_id.cmp(&b.source_id))
    });
}

/// Summaries name each source from its workflow's current definition: the
/// alias, followed by the exit's ordinal when more than one exit of the
/// workflow notifies.
pub fn summaries(
    sessions: &SessionService,
    sources: &[WorkflowNotificationSource],
) -> Vec<WorkflowNotificationSourceSummary> {
    sources
        .iter()
        .filter(|source| source.enabled)
        .map(|source| {
            if matches!(
                source.kind,
                NotificationSourceKind::AppEvent
                    | NotificationSourceKind::Watcher
                    | NotificationSourceKind::Device
                    | NotificationSourceKind::KernelPresence
                    | NotificationSourceKind::PersonCards
            ) {
                return WorkflowNotificationSourceSummary {
                    kind: source.kind,
                    source_id: source.source_id.clone(),
                    kernel_id: source.kernel_id.clone(),
                    session_id: source.session_id.clone(),
                    workflow_id: source.workflow_id.clone(),
                    exit_node_id: source.exit_node_id.clone(),
                    exit_ordinal: 0,
                    name: source.name.clone(),
                    display_name: source.display_name.clone(),
                    available: source.available,
                    options: source.options.clone(),
                    machine_name: None,
                    room_title: None,
                    icon: None,
                };
            }
            let notifying = sources
                .iter()
                .filter(|other| {
                    other.enabled
                        && other.kind != NotificationSourceKind::WorkflowRun
                        && other.kernel_id == source.kernel_id
                        && other.session_id == source.session_id
                        && other.workflow_id == source.workflow_id
                })
                .count();
            let workflow = sessions
                .resolve_workflow_ref(&source.session_id, &source.workflow_id)
                .ok();
            let (name, ordinal) = match &workflow {
                Some(workflow) => (
                    naming::workflow_name(workflow),
                    naming::exit_ordinal(workflow, &source.exit_node_id).unwrap_or(0),
                ),
                None => (source.name.clone(), 0),
            };
            WorkflowNotificationSourceSummary {
                kind: source.kind,
                source_id: source.source_id.clone(),
                kernel_id: source.kernel_id.clone(),
                session_id: source.session_id.clone(),
                workflow_id: source.workflow_id.clone(),
                exit_node_id: source.exit_node_id.clone(),
                exit_ordinal: ordinal,
                display_name: if source.kind == NotificationSourceKind::WorkflowRun {
                    naming::run_display_name(&name)
                } else {
                    naming::display_name(&name, ordinal, notifying)
                },
                name,
                available: source.available,
                options: source.options.clone(),
                machine_name: None,
                room_title: room_title_of(sessions, &source.session_id),
                icon: None,
            }
        })
        .collect()
}
impl KernelRuntimeState {
    #[cfg(any(test, feature = "test-support"))]
    pub fn execute_workflow_notification_request(
        &self,
        request: LocalDaemonRequest,
        owner: &str,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        self.execute_workflow_notification_request_installing(request, owner)
            .map(|(response, _)| response)
    }

    /// Also answers the generation of the remote install an attach left to do.
    pub fn execute_workflow_notification_request_installing(
        &self,
        request: LocalDaemonRequest,
        owner: &str,
    ) -> Result<(LocalDaemonResponse, Option<Generation>), DaemonError> {
        let installing = std::cell::Cell::new(None);
        let response =
            self.execute_workflow_notification_request_into(request, owner, &installing)?;
        Ok((response, installing.get()))
    }

    pub fn execute_workflow_notification_request_into(
        &self,
        request: LocalDaemonRequest,
        owner: &str,
        installing: &std::cell::Cell<Option<Generation>>,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        if let LocalDaemonRequest::ListWorkflowNotifications(list) = &request {
            let session = self.owned.session_store.get_session(&list.session_id)?;
            if !self.is_room_member(&session, owner) {
                return Err(store::error("notification room access denied"));
            }
            self.owned
                .ensure_owner_action_notification_source(&session)?;
        }
        if !self.is_room_member_listing(&request, owner) {
            self.ensure_notification_profile_owner(owner)?;
        }
        let shared_access = self.notification_grant().is_some();
        let home = self.owned.config_projection.snapshot().daemon_id;
        self.owned
            .durable_state_store
            .with_workflow_runtime_transition_lock(|| {
                let sessions = self.owned.session_store.read();
                match request {
                    LocalDaemonRequest::RegisterWorkflowNotificationSource(request) => {
                        let session = sessions.get_session(&request.session_id)?;
                        if !self.acts_for_room_owner(&session, owner) {
                            return Err(store::error("source not available"));
                        }
                        // The room's notifications stay under the identity the room keeps for its
                        // owner, `local` in a room made before enrollment.
                        let owner = &self.room_member_user_id_in(session.owner_user_id(), owner);
                        let workflow =
                            sessions.resolve_workflow_ref(session.id(), &request.workflow_ref)?;
                        let exit_node_id =
                            naming::resolve_exit(&workflow, &request.exit_node_id)
                                .ok_or_else(|| store::error("workflow has no such exit"))?;
                        let source = WorkflowNotificationSource {
                            kind: crate::local::NotificationSourceKind::WorkflowExit,
                            source_id: format!("wf_source_{:032x}", rand::random::<u128>()),
                            owner_user_id: owner.into(),
                            kernel_id: session.host_daemon_id().into(),
                            session_id: session.id().into(),
                            workflow_id: workflow.id().into(),
                            exit_node_id,
                            enabled: request.enabled,
                            available: true,
                            name: naming::workflow_name(&workflow),
                            exit_ordinal: 0,
                            display_name: String::new(),
                            options: Vec::new(),
                        };
                        match self.owned.durable_state_store.notify(
                            NotificationOperation::Register(SourceAdmission {
                                source,
                                workflow_json: serde_json::to_string(&workflow)
                                    .map_err(|_| store::error("source encoding"))?,
                            }),
                        )? {
                            NotificationOutcome::Source(source) => {
                                // Registering one exit renames its siblings, so name it from the
                                // enabled set as listings do.
                                let (all, _, _) = self
                                    .owned
                                    .durable_state_store
                                    .notification_inventory(owner)?;
                                let source = summaries(&sessions, &all)
                                    .into_iter()
                                    .find(|summary| summary.source_id == source.source_id)
                                    .map_or(source.clone(), |summary| WorkflowNotificationSource {
                                        exit_ordinal: summary.exit_ordinal,
                                        display_name: summary.display_name,
                                        ..source
                                    });
                                Ok(LocalDaemonResponse::WorkflowNotificationSourceRegistered {
                                    source,
                                })
                            }
                            _ => Err(store::error("unexpected notification response")),
                        }
                    }
                    LocalDaemonRequest::AttachWorkflowNotification(request) => {
                        let session = sessions.get_session(&request.session_id)?;
                        let room_owner =
                            self.room_member_user_id_in(session.owner_user_id(), owner);
                        let source = self.attachable_source(
                            &sessions,
                            &room_owner,
                            &request.source_id,
                            shared_access,
                        )?;
                        if shared_access && source.kernel_id != home {
                            return Err(store::error(
                                "shared access cannot attach remote workflow notifications",
                            ));
                        }
                        if !self.acts_for_room_owner(&session, owner) {
                            return Err(store::error("notification target not owner"));
                        }
                        let owner = room_owner.as_str();
                        let target = WorkflowNotificationTarget::resolve(
                            &sessions,
                            owner,
                            session.id(),
                            &request.publication_ref,
                            None,
                        )
                        .map_err(|e| store::error(e.to_string()))?;
                        let publication = sessions.resolve_workflow_publication_ref(
                            session.id(),
                            &request.publication_ref,
                        )?;
                        // An exit never notifies an entry point of its own workflow. Longer
                        // cycles are stopped by the occurrence's ancestry at delivery.
                        if source.kernel_id == session.host_daemon_id()
                            && source.session_id == session.id()
                            && source.workflow_id == publication.workflow_id()
                        {
                            return Err(store::error("workflow notification cycle"));
                        }
                        let t = target.target();
                        let subscription = WorkflowNotificationSubscription {
                            subscription_id: format!(
                                "wf_subscription_{:032x}",
                                rand::random::<u128>()
                            ),
                            source_id: source.source_id.clone(),
                            owner_user_id: owner.into(),
                            created_by_user_id: owner.into(),
                            target_kernel_id: session.host_daemon_id().into(),
                            target_kind: WorkflowNotificationTargetKind::WorkflowEndpoint,
                            session_id: session.id().into(),
                            workflow_id: publication.workflow_id().into(),
                            publication_id: t.publication_id.clone(),
                            endpoint_id: t.endpoint_id.clone(),
                            queue_id: t.queue_id.clone(),
                            source_available: true,
                            source_kernel_id: source.kernel_id.clone(),
                            agent_id: None,
                            trigger_id: None,
                        };
                        let mut operation = if source.kernel_id == session.host_daemon_id() {
                            NotificationOperation::Attach {
                                subscription,
                                target,
                            }
                        } else {
                            NotificationOperation::AttachToRemoteSource { subscription }
                        };
                        if let Some(grant) = self.notification_grant() {
                            operation = NotificationOperation::Granted {
                                grant,
                                attach: Box::new(operation),
                            };
                        }
                        match self.owned.durable_state_store.notify(operation)? {
                            NotificationOutcome::Subscription(subscription) => {
                                Ok(LocalDaemonResponse::WorkflowNotificationAttached {
                                    subscription,
                                })
                            }
                            NotificationOutcome::RemoteInstalling {
                                subscription,
                                generation,
                            } => {
                                installing.set(Some(generation));
                                Ok(LocalDaemonResponse::WorkflowNotificationAttached {
                                    subscription,
                                })
                            }
                            _ => Err(store::error("unexpected notification response")),
                        }
                    }
                    LocalDaemonRequest::ListWorkflowNotifications(request) => {
                        let session = sessions.get_session(&request.session_id)?;
                        // Members and room agents list this room's notifications, nothing of the
                        // owner's other rooms or kernels.
                        let room_member = !self.acts_for_room_owner(&session, owner)
                            || self.room_provider_origin.is_some();
                        let inventory_owner = session.owner_user_id().to_owned();
                        let (mut sources, mut subscriptions, mut diagnostics) = self
                            .owned
                            .durable_state_store
                            .notification_inventory(&inventory_owner)?;
                        if shared_access || room_member {
                            sources.retain(|s| {
                                s.kernel_id == home
                                    && (!room_member || s.session_id == request.session_id)
                            });
                            subscriptions.retain(|s| s.source_kernel_id == home);
                            diagnostics
                                .retain(|d| sources.iter().any(|s| s.source_id == d.source_id));
                        }
                        for source in &mut sources {
                            source.available = source_available(&sessions, source);
                        }
                        let cached = if shared_access || room_member {
                            vec![]
                        } else {
                            self.owned
                                .durable_state_store
                                .notification_cached_sources(owner)?
                                .into_iter()
                                .filter(|s| s.kernel_id != home)
                                .collect()
                        };
                        for sub in &mut subscriptions {
                            sub.source_available = sources
                                .iter()
                                .any(|s| s.source_id == sub.source_id && s.available && s.enabled)
                                || cached
                                    .iter()
                                    .any(|s| s.source_id == sub.source_id && s.available);
                        }
                        let listeners = subscriptions
                            .iter()
                            .filter(|subscription| {
                                (!(shared_access || room_member)
                                    || (subscription.target_kernel_id == home
                                        && subscription.session_id == request.session_id))
                                    && sources.iter().any(|source| {
                                        source.enabled
                                            && source.kernel_id == home
                                            && source.session_id == request.session_id
                                            && source.source_id == subscription.source_id
                                    })
                            })
                            .cloned()
                            .collect();
                        subscriptions.retain(|s| {
                            s.session_id == request.session_id && s.target_kernel_id == home
                        });
                        let subscribed_source_ids: BTreeSet<&str> = subscriptions
                            .iter()
                            .map(|subscription| subscription.source_id.as_str())
                            .collect();
                        let listed_sources: Vec<_> = sources
                            .into_iter()
                            .filter(|s| {
                                is_live_room_source(&sessions, s)
                                    || subscribed_source_ids.contains(s.source_id.as_str())
                            })
                            .collect();
                        let mut sources = summaries(&sessions, &listed_sources);
                        sources.extend(cached);
                        self.enrich_source_summaries(&inventory_owner, &mut sources);
                        if shared_access || room_member {
                            for source in &mut sources {
                                if source.session_id != request.session_id {
                                    source.room_title = None;
                                }
                            }
                        }
                        sort_source_summaries(&home, &mut sources);
                        Ok(LocalDaemonResponse::WorkflowNotifications {
                            sources,
                            subscriptions,
                            listeners,
                            diagnostics,
                        })
                    }
                    _ => Err(store::error("unsupported notification request")),
                }
            })
    }

    /// Human-readable machine display names keyed by `kernel_id`, including this kernel's own
    /// name and never returning a raw `kernel_id`.
    pub fn notification_machine_names(&self) -> std::collections::BTreeMap<String, String> {
        let mut names = self
            .owned
            .notification_inventory_projection
            .kernel_display_names();
        let config = self.owned.config_projection.snapshot();
        if let Some(name) = config
            .machine_name()
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty() && name != &config.daemon_id)
        {
            names.entry(config.daemon_id).or_insert(name);
        }
        names
    }

    /// Attaches fresh human-readable machine names (preserving cached names for offline peers)
    /// and signed App icons for local `AppEvent` sources.
    pub fn enrich_source_summaries(
        &self,
        owner: &str,
        sources: &mut [WorkflowNotificationSourceSummary],
    ) {
        let names = self.notification_machine_names();
        let home = self.owned.config_projection.snapshot().daemon_id;
        let mut app_icons = std::collections::BTreeMap::<String, Option<String>>::new();
        for source in sources {
            if let Some(name) = names.get(&source.kernel_id) {
                source.machine_name = Some(name.clone());
            } else if source
                .machine_name
                .as_deref()
                .is_some_and(|name| name.trim().is_empty() || name == source.kernel_id)
            {
                source.machine_name = None;
            }
            if source.kind == NotificationSourceKind::AppEvent
                && source.kernel_id == home
                && source.icon.is_none()
            {
                let icon = app_icons
                    .entry(source.session_id.clone())
                    .or_insert_with(|| {
                        self.owned
                            .durable_state_store
                            .get_app_installation(owner, &source.session_id)
                            .ok()
                            .and_then(|installed| {
                                installed
                                    .data_release()
                                    .and_then(|data| data.release.icon.clone())
                            })
                            .filter(|url| url.starts_with("data:") && url.len() <= 65_536)
                    })
                    .clone();
                source.icon = icon;
            }
        }
    }

    /// A room member or room agent listing the room's notifications; the owner's profile does not apply.
    pub fn is_room_member_listing(&self, request: &LocalDaemonRequest, caller: &str) -> bool {
        matches!(request, LocalDaemonRequest::ListWorkflowNotifications(list)
            if self.owned.session_store.get_session(&list.session_id)
                .is_ok_and(|session| !self.acts_for_room_owner(&session, caller)))
    }

    /// An enabled source of this kernel, or an available one of another kernel's cached picker.
    pub fn attachable_source(
        &self,
        sessions: &SessionService,
        owner: &str,
        source_id: &str,
        shared_access: bool,
    ) -> Result<WorkflowNotificationSource, DaemonError> {
        let (sources, _, _) = self
            .owned
            .durable_state_store
            .notification_inventory(owner)?;
        sources
            .into_iter()
            .find(|s| s.source_id == source_id && s.enabled && source_available(sessions, s))
            .or_else(|| {
                if shared_access {
                    return None;
                }
                self.owned
                    .durable_state_store
                    .notification_cached_sources(owner)
                    .ok()?
                    .into_iter()
                    .find(|s| s.source_id == source_id && s.available)
                    .map(|s| WorkflowNotificationSource {
                        kind: s.kind,
                        source_id: s.source_id,
                        owner_user_id: owner.into(),
                        kernel_id: s.kernel_id,
                        session_id: s.session_id,
                        workflow_id: s.workflow_id,
                        exit_node_id: s.exit_node_id,
                        enabled: true,
                        available: true,
                        name: s.name,
                        exit_ordinal: s.exit_ordinal,
                        display_name: s.display_name,
                        options: s.options,
                    })
            })
            .ok_or_else(|| store::error("source not available"))
    }
}
impl KernelRuntimeOwnedState {
    /// A notification step that writes a line of a subscription's trace: the person's Inbox
    /// revision moves with it, so an open trace reads the line without polling.
    pub fn notify_traced(
        &self,
        operation: NotificationOperation,
    ) -> Result<NotificationOutcome, DaemonError> {
        let outcome = self.durable_state_store.notify(operation)?;
        self.person_inbox_changes.record_change();
        Ok(outcome)
    }

    /// Where an accepted occurrence's prompt would be queued: true when its subscription is
    /// paused, so the occurrence stays for resume or expiry.
    pub fn notification_held(
        &self,
        subscription_id: &str,
        occurrence_id: &str,
        title: String,
    ) -> Result<bool, DaemonError> {
        let outcome = self
            .durable_state_store
            .notify(NotificationOperation::Hold {
                subscription_id: subscription_id.into(),
                occurrence_id: occurrence_id.into(),
                title,
                now: crate::session::unix_epoch_ms(),
            })?;
        match outcome {
            NotificationOutcome::Hold(Hold::Queue) => Ok(false),
            NotificationOutcome::Hold(Hold::Held { traced }) => {
                if traced {
                    self.person_inbox_changes.record_change();
                }
                Ok(true)
            }
            _ => Err(store::error("unexpected notification hold")),
        }
    }

    /// A local source's occurrence for a local agent is accepted as a remote one is on delivery.
    pub fn accept_local_agent_notification(
        &self,
        sub: &WorkflowNotificationSubscription,
        env: &WorkflowNotificationEnvelope,
    ) {
        let _ = self
            .durable_state_store
            .with_workflow_runtime_transition_lock(|| {
                let sessions = self.session_store.read();
                let (sources, _, _) = self
                    .durable_state_store
                    .notification_inventory(&sub.owner_user_id)?;
                if !sessions
                    .get_session(&sub.session_id)
                    .is_ok_and(|session| self.agent_notification_target_live(&session, sub))
                    || !sources
                        .iter()
                        .any(|s| s.source_id == env.source_id && source_available(&sessions, s))
                {
                    return Ok(());
                }
                self.notify_traced(NotificationOperation::Accept {
                    subscription: sub.clone(),
                    envelope: env.clone(),
                })?;
                drop(sessions);
                self.durable_state_store
                    .notify(NotificationOperation::Acknowledge {
                        subscription_id: sub.subscription_id.clone(),
                        occurrence_id: env.occurrence_id.clone(),
                    })?;
                Ok(())
            });
    }

    /// The existing bounded notification/App pass retains blocking ownership.
    /// No network, App worker, AEDS or registry dependency is involved.
    pub fn route_workflow_notifications(&self) -> (BTreeSet<String>, bool) {
        let mut queued_sessions = BTreeSet::new();
        // The person's cards that changed since the last pass become occurrences first.
        if let Err(error) = self.tell_person_cards() {
            crate::logging::warn_with_fields(
                "daemon.person_cards",
                "a card change did not reach the person's cards source; it is tried again",
                serde_json::json!({
                    "error": crate::transport::kernel_protocol::map_kernel_error(&error).code,
                }),
            );
        }
        // The sweep reads the outside event clock, which a debug build lets a drill move forward.
        let Ok(now) = crate::durable_state::agent_lifecycle::outside::outside_now_ms() else {
            return (queued_sessions, false);
        };
        if self
            .durable_state_store
            .notify(NotificationOperation::Sweep { now })
            .is_err()
        {
            return (queued_sessions, false);
        }
        if !self.publication_activation.is_active() {
            return (queued_sessions, false);
        }
        // Expire already queued work through the ordinary durable session path;
        // dispatch admission also checks the deadline, including between ticks.
        let _ = self
            .durable_state_store
            .with_workflow_runtime_transition_lock(|| {
                let mut sessions = self.session_store.write();
                for mut session in sessions.list_sessions() {
                    if session.expire_workflow_notification_prompts(now) {
                        self.durable_state_store
                            .persist_workflow_runtime_transition(
                                &session,
                                "workflow_notification_expired",
                            )?;
                        sessions.restore_session(session);
                    }
                }
                Ok(())
            });
        let home = self.config_projection.snapshot().daemon_id;
        for accepted in [false, true] {
            let Ok(candidates) = self
                .durable_state_store
                .notification_candidates(accepted, now, 8)
            else {
                continue;
            };
            for (sub, env) in candidates {
                // An agent's accepted occurrences belong to the async agent step.
                if accepted && sub.target_kind == WorkflowNotificationTargetKind::Agent {
                    continue;
                }
                // Rotate failed/busy targets before attempting, so they never block
                // another subscription and retry never mutates its original deadline.
                let _ = self
                    .durable_state_store
                    .notify(NotificationOperation::Retry {
                        subscription_id: sub.subscription_id.clone(),
                        source_id: env.source_id.clone(),
                        occurrence_id: env.occurrence_id.clone(),
                        accepted,
                        at: now.saturating_add(1000),
                    });
                if !matches!(
                    route(&home, &sub.target_kernel_id),
                    NotificationRoute::Local
                ) {
                    continue;
                }
                if sub.target_kind == WorkflowNotificationTargetKind::Agent {
                    self.accept_local_agent_notification(&sub, &env);
                    continue;
                }
                if sub.target_kind == WorkflowNotificationTargetKind::OutsideAgent {
                    self.deliver_outside_agent_notification(&sub, &env, accepted);
                    continue;
                }
                let operation = self
                    .durable_state_store
                    .with_workflow_runtime_transition_lock(|| {
                        self.with_live_notification_grant(&sub, |require_grant| {
                            let mut sessions = self.session_store.write();
                            let (sources, _, _) = self
                                .durable_state_store
                                .notification_inventory(&sub.owner_user_id)?;
                            // Deletion/transfer leave pending rows alone; they naturally expire.
                            if !accepted
                                && !sources.iter().any(|s| {
                                    s.source_id == env.source_id && source_available(&sessions, s)
                                })
                            {
                                return Ok(false);
                            }
                            let target = WorkflowNotificationTarget::resolve(
                                &sessions,
                                &sub.owner_user_id,
                                &sub.session_id,
                                &sub.publication_id,
                                Some(&sub.queue_id),
                            )
                            .map_err(|e| store::error(e.to_string()))?;
                            if sessions.get_session(&sub.session_id)?.owner_user_id()
                                != sub.owner_user_id
                                || target.target().endpoint_id != sub.endpoint_id
                            {
                                return Err(store::error("notification target changed"));
                            }
                            if accepted {
                                if self.notification_held(
                                    &sub.subscription_id,
                                    &env.occurrence_id,
                                    subscription_settings::title_of(&env),
                                )? {
                                    return Ok(false);
                                }
                                let prepared = PreparedNotification::prepare(
                                    &mut sessions,
                                    sub.clone(),
                                    env.clone(),
                                )?;
                                let after = prepared.after.clone();
                                require_grant()?;
                                self.notify_traced(NotificationOperation::Queue(Box::new(
                                    prepared,
                                )))?;
                                sessions.restore_session(after);
                                Ok(true)
                            } else {
                                require_grant()?;
                                match self.notify_traced(NotificationOperation::Accept {
                                    subscription: sub.clone(),
                                    envelope: env.clone(),
                                })? {
                                    NotificationOutcome::Ack(_) => {
                                        // Local acceptance shares the source receipt: Accepted
                                        // already promoted it. Terminal ACKs must retire any
                                        // remaining retryable source work, just like peer ACKs.
                                        self.durable_state_store.notify(
                                            NotificationOperation::Acknowledge {
                                                subscription_id: sub.subscription_id.clone(),
                                                occurrence_id: env.occurrence_id.clone(),
                                            },
                                        )?;
                                        Ok(false)
                                    }
                                    _ => Err(store::error("unexpected notification ACK")),
                                }
                            }
                        })
                    });
                if matches!(operation, Ok(true)) {
                    queued_sessions.insert(sub.session_id.clone());
                    let _ = self.session_snapshot(&sub.session_id);
                }
            }
        }
        // Includes delayed retries to keep the existing timer's one-second floor.
        let more = self
            .durable_state_store
            .notification_has_pending()
            .unwrap_or(false);
        (queued_sessions, more)
    }
}
