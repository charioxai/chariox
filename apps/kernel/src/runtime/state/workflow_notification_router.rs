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

pub(super) enum NotificationRoute {
    Local,
    Peer,
}
fn route(home_kernel: &str, target_kernel: &str) -> NotificationRoute {
    if home_kernel == target_kernel {
        NotificationRoute::Local
    } else {
        NotificationRoute::Peer
    }
}
pub(super) fn source_available(
    sessions: &SessionService,
    source: &WorkflowNotificationSource,
) -> bool {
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
/// Summaries name each source from its workflow's current definition: the
/// alias, followed by the exit's ordinal when more than one exit of the
/// workflow notifies.
pub(super) fn summaries(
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
            }
        })
        .collect()
}
impl KernelRuntimeState {
    #[cfg(test)]
    pub(crate) fn execute_workflow_notification_request(
        &self,
        request: LocalDaemonRequest,
        owner: &str,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        self.execute_workflow_notification_request_installing(request, owner)
            .map(|(response, _)| response)
    }

    /// Also answers the generation of the remote install an attach left to do.
    pub(super) fn execute_workflow_notification_request_installing(
        &self,
        request: LocalDaemonRequest,
        owner: &str,
    ) -> Result<(LocalDaemonResponse, Option<Generation>), DaemonError> {
        let installing = std::cell::Cell::new(None);
        let response =
            self.execute_workflow_notification_request_into(request, owner, &installing)?;
        Ok((response, installing.get()))
    }

    fn execute_workflow_notification_request_into(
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
                        let mut sources = summaries(&sessions, &sources);
                        sources.extend(cached);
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

    /// A room member or room agent listing the room's notifications; the owner's profile does not apply.
    pub(super) fn is_room_member_listing(
        &self,
        request: &LocalDaemonRequest,
        caller: &str,
    ) -> bool {
        matches!(request, LocalDaemonRequest::ListWorkflowNotifications(list)
            if self.owned.session_store.get_session(&list.session_id)
                .is_ok_and(|session| !self.acts_for_room_owner(&session, caller)))
    }

    /// An enabled source of this kernel, or an available one of another kernel's cached picker.
    pub(super) fn attachable_source(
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
    pub(super) fn notify_traced(
        &self,
        operation: NotificationOperation,
    ) -> Result<NotificationOutcome, DaemonError> {
        let outcome = self.durable_state_store.notify(operation)?;
        self.person_inbox_changes.record_change();
        Ok(outcome)
    }

    /// Where an accepted occurrence's prompt would be queued: true when its subscription is
    /// paused, so the occurrence stays for resume or expiry.
    pub(super) fn notification_held(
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
    pub(super) fn accept_local_agent_notification(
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
    pub(super) fn route_workflow_notifications(&self) -> (BTreeSet<String>, bool) {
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

#[cfg(test)]
mod outside_agent_admission_tests;
#[cfg(test)]
mod outside_agent_app_event_tests;
#[cfg(test)]
mod outside_agent_follow_tests;
#[cfg(test)]
mod outside_agent_kernel_presence_tests;
#[cfg(test)]
mod outside_agent_listing_tests;
#[cfg(test)]
mod outside_agent_person_cards_tests;
#[cfg(test)]
mod outside_agent_tests;
#[cfg(test)]
mod outside_follow_tests;
#[cfg(test)]
mod tests {
    use super::*;
    use crate::durable_state::workflow_notifications::tests::{cleanup, Fixture};
    use crate::{app::DaemonApp, config::DaemonConfig, runtime::router::CommandRouter};
    use std::sync::Arc;
    use tokio::sync::Mutex;
    pub(super) fn router(f: &mut Fixture) -> CommandRouter {
        let app = DaemonApp::bootstrap(router_config(f)).unwrap();
        router_on(f, app)
    }

    /// The fixture's kernel started again on the state the dropped one left.
    pub(super) async fn restarted_router(f: &mut Fixture) -> CommandRouter {
        // The fixture lets go of the dropped kernel's store, so the new kernel can own it.
        f.store =
            crate::durable_state::DurableKernelStateStore::open_owned(f.root.join("kernel.sqlite"))
                .unwrap();
        let app = crate::test_support::bootstrap_after_test_owner_exit(router_config(f)).await;
        router_on(f, app)
    }

    fn router_config(f: &Fixture) -> DaemonConfig {
        // Bootstrap only local kernel services with every mutable root owned by this fixture.
        let mut config = DaemonConfig::for_tests();
        config.user_config.state.path = Some(f.root.join("runtime/state.db").display().to_string());
        config.user_config_path = f.root.join("runtime/config.toml");
        config = config.with_session_history_root(f.root.join("history"));
        config.user_config.history.operational.path =
            Some(f.root.join("runtime/operational.db").display().to_string());
        config.user_config.artifacts.operational.root =
            Some(f.root.join("artifacts").display().to_string());
        config.user_config.artifacts.operational.index_path =
            Some(f.root.join("artifacts/index.db").display().to_string());
        config
    }

    fn router_on(f: &mut Fixture, app: DaemonApp) -> CommandRouter {
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
        let runtime = router.runtime_state();
        f.store = runtime.owned.durable_state_store.clone();
        for session in f.sessions.list_sessions() {
            for agent in session.agents() {
                runtime.owned.agent_store.restore_agent(agent.clone());
            }
            runtime
                .owned
                .session_store
                .write()
                .restore_session(session.clone());
            f.store
                .persist_workflow_runtime_transition(&session, "notification router fixture")
                .unwrap();
        }
        router
    }
    fn runtime(f: &mut Fixture) -> KernelRuntimeState {
        router(f).runtime_state()
    }
    #[test]
    fn r6_source_listeners_include_a_consumer_in_another_room() {
        let mut f = Fixture::new();
        let (producer, _, _) = f.workflow("producer");
        let producer_room = f.session.clone();
        let mut consumer = f
            .sessions
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace",
                "worktree",
            ))
            .unwrap();
        consumer.set_agents(vec![crate::agent::AgentInstance::new(
            "agent",
            "consumer-agent",
            consumer.id(),
            None,
            "dev-stub",
            None,
            None,
            None,
            crate::agent::GridPosition::new(0, 0, 1, 1),
        )]);
        let consumer_room = consumer.id().to_owned();
        f.sessions.restore_session(consumer);
        f.session = consumer_room.clone();
        let (_, _, publication) = f.workflow("consumer");
        f.session = producer_room.clone();
        let runtime = runtime(&mut f);
        let LocalDaemonResponse::WorkflowNotificationSourceRegistered { source } = runtime
            .execute_workflow_notification_request(
                LocalDaemonRequest::RegisterWorkflowNotificationSource(
                    RegisterWorkflowNotificationSourceRequest {
                        session_id: producer_room.clone(),
                        workflow_ref: producer,
                        exit_node_id: "exit-1".into(),
                        enabled: true,
                    },
                ),
                "local",
            )
            .unwrap()
        else {
            panic!()
        };
        runtime
            .execute_workflow_notification_request(
                LocalDaemonRequest::AttachWorkflowNotification(AttachWorkflowNotificationRequest {
                    session_id: consumer_room.clone(),
                    source_id: source.source_id.clone(),
                    publication_ref: publication,
                }),
                "local",
            )
            .unwrap();
        let list = |room: &str| {
            serde_json::to_value(
                runtime
                    .execute_workflow_notification_request(
                        LocalDaemonRequest::ListWorkflowNotifications(
                            ListWorkflowNotificationsRequest {
                                session_id: room.into(),
                            },
                        ),
                        "local",
                    )
                    .unwrap(),
            )
            .unwrap()
        };
        let producer_inventory = list(&producer_room);
        assert_eq!(
            producer_inventory["WorkflowNotifications"]["subscriptions"]
                .as_array()
                .unwrap()
                .len(),
            0,
            "target bindings stay target scoped"
        );
        let listeners = producer_inventory["WorkflowNotifications"]["listeners"]
            .as_array()
            .expect("source-side inventory is distinct from target-room subscriptions");
        assert_eq!(listeners.len(), 1);
        assert_eq!(listeners[0]["source_id"], source.source_id);
        assert_eq!(listeners[0]["session_id"], consumer_room);
        let target = list(&consumer_room);
        assert_eq!(
            target["WorkflowNotifications"]["subscriptions"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            target["WorkflowNotifications"]["listeners"]
                .as_array()
                .unwrap()
                .len(),
            0,
            "the consumer cannot claim another Room's listeners"
        );
        let mut source_room = runtime
            .owned
            .session_store
            .get_session(&producer_room)
            .unwrap();
        source_room.add_member(
            "guest",
            Some("local".into()),
            crate::session::CollaborationLevel::Full,
        );
        runtime
            .owned
            .session_store
            .write()
            .restore_session(source_room);
        let guest = serde_json::to_value(
            runtime
                .execute_workflow_notification_request(
                    LocalDaemonRequest::ListWorkflowNotifications(
                        ListWorkflowNotificationsRequest {
                            session_id: producer_room.clone(),
                        },
                    ),
                    "guest",
                )
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            guest["WorkflowNotifications"]["listeners"]
                .as_array()
                .unwrap()
                .len(),
            0,
            "a source-Room guest must not learn about the owner's other Rooms or kernels"
        );
        cleanup(f);
    }

    #[test]
    fn same_kernel_router_queues_ordinary_prompt_and_missing_source_is_visible() {
        let mut f = Fixture::new();
        let (a, _, _) = f.workflow("a");
        let (b, _, bp) = f.workflow("b");
        let runtime = runtime(&mut f);
        let register = LocalDaemonRequest::RegisterWorkflowNotificationSource(
            RegisterWorkflowNotificationSourceRequest {
                session_id: f.session.clone(),
                workflow_ref: a.clone(),
                enabled: true,
                exit_node_id: "exit-1".into(),
            },
        );
        assert!(runtime
            .execute_workflow_notification_request(register.clone(), "another-user")
            .is_err());
        let LocalDaemonResponse::WorkflowNotificationSourceRegistered { source } = runtime
            .execute_workflow_notification_request(register, "local")
            .unwrap()
        else {
            panic!()
        };
        let attach =
            LocalDaemonRequest::AttachWorkflowNotification(AttachWorkflowNotificationRequest {
                session_id: f.session.clone(),
                source_id: source.source_id,
                publication_ref: bp,
            });
        assert!(runtime
            .execute_workflow_notification_request(attach.clone(), "another-user")
            .is_err());
        runtime
            .execute_workflow_notification_request(attach, "local")
            .unwrap();
        f.complete(
            &a,
            "finished",
            None,
            crate::session::WorkflowRunStatus::Completed,
            "kernel output",
        );
        runtime
            .owned
            .session_store
            .write()
            .restore_session(f.sessions.get_session(&f.session).unwrap());
        let (sessions, _) = runtime.owned.route_workflow_notifications();
        assert!(sessions.contains(&f.session));
        let session = runtime
            .owned
            .session_store
            .read()
            .get_session(&f.session)
            .unwrap();
        assert_eq!(session.workflow_queued_prompts().len(), 1);
        let queued = session.workflow_queued_prompts().front().unwrap();
        assert_eq!(queued.workflow_id(), b);
        assert!(queued.prompt().unwrap().contains("kernel output"));
        assert_eq!(
            queued.source(),
            crate::session::WorkflowQueuedPromptSource::Event
        );
        assert!(matches!(route("one", "two"), NotificationRoute::Peer));
        // Simulate restart at the queue-commit boundary: only durable hot state
        // is used for the next pump, without a source receipt to re-admit.
        let hot = f
            .store
            .load_workflow_hot_states(session.host_daemon_id())
            .unwrap();
        let (_, state) = hot.into_iter().find(|(id, _)| id == &f.session).unwrap();
        assert_eq!(state.workflow_queued_prompts.len(), 1);
        let recovered = runtime
            .owned
            .durable_state_store
            .pending_workflow_dispatch_sessions(session.host_daemon_id(), None, 8)
            .unwrap();
        assert!(
            recovered.contains(&f.session),
            "MP-08 / MP-10: committed receipt must recover its queue handoff"
        );
        // The actual bounded App pump must discover the persisted queue after
        // the source adapter's one-pass dispatch set has disappeared.
        let _blocker = runtime
            .owned
            .workspace_coordinator
            .acquire_worktree_write_claim(
                session.workspace_id(),
                session.worktree_id(),
                &f.session,
                None,
                "notification_handoff_restart",
            )
            .unwrap();
        runtime.fixture_app_event_pass();
        let recovered_session = runtime.owned.session_store.get_session(&f.session).unwrap();
        assert!(recovered_session
            .workflow_runs()
            .iter()
            .any(|run| run.workflow_id() == b));
        let mut transferred = runtime
            .owned
            .session_store
            .read()
            .get_session(&f.session)
            .unwrap();
        transferred.set_owner_user_id("another-user");
        runtime
            .owned
            .session_store
            .write()
            .restore_session(transferred);
        let stored_source = runtime
            .owned
            .durable_state_store
            .notification_inventory("local")
            .unwrap()
            .0
            .remove(0);
        assert!(!source_available(
            &runtime.owned.session_store.read(),
            &stored_source
        ));
        let mut session = runtime
            .owned
            .session_store
            .read()
            .get_session(&f.session)
            .unwrap();
        session.set_owner_user_id("local");
        session.remove_workflow(&a);
        runtime
            .owned
            .session_store
            .write()
            .restore_session(session.clone());
        f.store
            .persist_workflow_runtime_transition(&session, "source deleted")
            .unwrap();
        let LocalDaemonResponse::WorkflowNotifications {
            sources,
            subscriptions,
            ..
        } = runtime
            .execute_workflow_notification_request(
                LocalDaemonRequest::ListWorkflowNotifications(ListWorkflowNotificationsRequest {
                    session_id: f.session.clone(),
                }),
                "local",
            )
            .unwrap()
        else {
            panic!()
        };
        assert!(
            !sources
                .iter()
                .find(|source| source.kind == crate::local::NotificationSourceKind::WorkflowExit)
                .unwrap()
                .available
        );
        assert!(!subscriptions[0].source_available);
        drop(runtime);
        cleanup(f);
    }
    // MP-08 / MP-10 / MP-11 (review 914 P1): an attachment made under an external
    // access grant ends with that grant; the owner's own attachments survive.
    #[tokio::test]
    async fn external_grant_notification_subscription_ends_with_its_grant() {
        for end in ["revoke", "expiry", "process_exit", "restart"] {
            let mut f = Fixture::new();
            let (a, _, _) = f.workflow("source");
            let (_, _, granted) = f.workflow("granted-target");
            let (owner_target, _, owned) = f.workflow("owner-target");
            let mut kernel = runtime(&mut f);
            let LocalDaemonResponse::WorkflowNotificationSourceRegistered { source } = kernel
                .execute_workflow_notification_request(
                    LocalDaemonRequest::RegisterWorkflowNotificationSource(
                        RegisterWorkflowNotificationSourceRequest {
                            session_id: f.session.clone(),
                            workflow_ref: a.clone(),
                            enabled: true,
                            exit_node_id: "exit-1".into(),
                        },
                    ),
                    "local",
                )
                .unwrap()
            else {
                panic!()
            };
            let attach = |publication_ref: &str| {
                LocalDaemonRequest::AttachWorkflowNotification(AttachWorkflowNotificationRequest {
                    session_id: f.session.clone(),
                    source_id: source.source_id.clone(),
                    publication_ref: publication_ref.into(),
                })
            };
            let grant = kernel.insert_access_grant_for_test(&f.session);
            let external = attach(&granted);
            kernel
                .with_external_command_authority(Some((grant.as_str(), &external)))
                .execute_workflow_notification_command(external.clone(), "local")
                .await
                .unwrap();
            kernel
                .execute_workflow_notification_command(attach(&owned), "local")
                .await
                .unwrap();
            f.complete(
                &a,
                "after-grant-end",
                None,
                crate::session::WorkflowRunStatus::Completed,
                "kernel output",
            );
            kernel
                .owned
                .session_store
                .write()
                .restore_session(f.sessions.get_session(&f.session).unwrap());
            match end {
                "revoke" => {
                    kernel
                        .revoke_kernel_access(Some("local"), Some(&grant), "owner")
                        .unwrap();
                }
                "restart" => {
                    drop(kernel);
                    f.store = crate::durable_state::DurableKernelStateStore::open_owned(
                        f.root.join("kernel.sqlite"),
                    )
                    .unwrap();
                    kernel = runtime(&mut f);
                }
                // Not yet swept: delivery itself must re-check the grant.
                _ => {
                    let mut access = kernel.owned.kernel_access.lock().unwrap();
                    let live = access.grants.get_mut(&grant).unwrap();
                    if end == "expiry" {
                        live.clock.as_mut().unwrap().deadline =
                            std::time::Instant::now() - std::time::Duration::from_millis(1);
                    } else {
                        live.holder.start = live.holder.start.wrapping_add(1);
                    }
                }
            }
            kernel.owned.route_workflow_notifications();
            let session = kernel.owned.session_store.get_session(&f.session).unwrap();
            let queued = session
                .workflow_queued_prompts()
                .iter()
                .map(|q| q.workflow_id().to_owned())
                .collect::<Vec<_>>();
            assert_eq!(
                queued,
                vec![owner_target.clone()],
                "{end}: grant-bound delivery"
            );
            kernel.sweep_kernel_access();
            let (_, subscriptions, _) = kernel
                .owned
                .durable_state_store
                .notification_inventory("local")
                .unwrap();
            assert_eq!(
                subscriptions
                    .iter()
                    .map(|s| s.workflow_id.clone())
                    .collect::<Vec<_>>(),
                vec![owner_target.clone()],
                "{end}: only the owner's subscription remains active"
            );
            drop(kernel);
            cleanup(f);
        }
    }
    // MP-08 / MP-10 / MP-11 (review 914 @c8bf9ce1e P2): an accepted candidate
    // selected before its grant is revoked must not reach the target queue.
    // Review 5956768683 P2: a workflow endpoint's occurrence held by a pause after acceptance
    // reads as delivered again once resume queues it, and the open trace sees the line move.
    #[tokio::test]
    async fn a_workflow_occurrence_held_by_a_pause_reads_as_delivered_after_resume() {
        let mut f = Fixture::new();
        let (a, _, _) = f.workflow("source");
        let (b, _, bp) = f.workflow("target");
        let kernel = runtime(&mut f);
        let LocalDaemonResponse::WorkflowNotificationSourceRegistered { source } = kernel
            .execute_workflow_notification_request(
                LocalDaemonRequest::RegisterWorkflowNotificationSource(
                    RegisterWorkflowNotificationSourceRequest {
                        session_id: f.session.clone(),
                        workflow_ref: a.clone(),
                        enabled: true,
                        exit_node_id: "exit-1".into(),
                    },
                ),
                "local",
            )
            .unwrap()
        else {
            panic!()
        };
        kernel
            .execute_workflow_notification_request(
                LocalDaemonRequest::AttachWorkflowNotification(AttachWorkflowNotificationRequest {
                    session_id: f.session.clone(),
                    source_id: source.source_id,
                    publication_ref: bp,
                }),
                "local",
            )
            .unwrap();
        f.complete(
            &a,
            "finished",
            None,
            crate::session::WorkflowRunStatus::Completed,
            "kernel output",
        );
        kernel
            .owned
            .session_store
            .write()
            .restore_session(f.sessions.get_session(&f.session).unwrap());
        // Accepted for the workflow endpoint, not yet queued as its prompt.
        let store = kernel.owned.durable_state_store.clone();
        let now = crate::session::unix_epoch_ms();
        let [(subscription, envelope)]: [_; 1] = store
            .notification_candidates(false, now, 8)
            .unwrap()
            .try_into()
            .unwrap();
        let id = subscription.subscription_id.clone();
        store
            .notify(NotificationOperation::Accept {
                subscription,
                envelope,
            })
            .unwrap();
        let pause = |paused| {
            kernel.update_notification_subscription(
                UpdateNotificationSubscriptionRequest {
                    subscription_id: id.clone(),
                    change: NotificationSubscriptionChange::Paused { paused },
                },
                "local",
            )
        };
        let outcome = || {
            let LocalDaemonResponse::NotificationTrace { lines, .. } =
                kernel.read_notification_trace(&id, "local").unwrap()
            else {
                panic!()
            };
            lines[0].outcome
        };
        let queued = || {
            kernel
                .owned
                .session_store
                .get_session(&f.session)
                .unwrap()
                .workflow_queued_prompts()
                .len()
        };
        pause(true).await.unwrap();
        kernel.owned.route_workflow_notifications();
        assert_eq!((queued(), outcome()), (0, NotificationTraceOutcome::Paused));
        // Retried while paused: still held.
        tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
        kernel.owned.route_workflow_notifications();
        assert_eq!((queued(), outcome()), (0, NotificationTraceOutcome::Paused));

        pause(false).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
        let inbox = kernel.person_inbox_change_sequence();
        kernel.owned.route_workflow_notifications();
        let session = kernel.owned.session_store.get_session(&f.session).unwrap();
        assert_eq!(
            session
                .workflow_queued_prompts()
                .iter()
                .map(|prompt| prompt.workflow_id())
                .collect::<Vec<_>>(),
            vec![b.as_str()],
            "resume queues the held occurrence"
        );
        assert_eq!(outcome(), NotificationTraceOutcome::Delivered);
        assert!(
            kernel.person_inbox_change_sequence() > inbox,
            "an open trace reads the delivered line without polling"
        );
        drop(kernel);
        cleanup(f);
    }
    #[tokio::test]
    async fn revoked_grant_fences_an_already_selected_accepted_notification() {
        let mut f = Fixture::new();
        let (a, _, _) = f.workflow("source");
        let (_, _, granted) = f.workflow("granted-target");
        let kernel = runtime(&mut f);
        let LocalDaemonResponse::WorkflowNotificationSourceRegistered { source } = kernel
            .execute_workflow_notification_request(
                LocalDaemonRequest::RegisterWorkflowNotificationSource(
                    RegisterWorkflowNotificationSourceRequest {
                        session_id: f.session.clone(),
                        workflow_ref: a.clone(),
                        enabled: true,
                        exit_node_id: "exit-1".into(),
                    },
                ),
                "local",
            )
            .unwrap()
        else {
            panic!()
        };
        let external =
            LocalDaemonRequest::AttachWorkflowNotification(AttachWorkflowNotificationRequest {
                session_id: f.session.clone(),
                source_id: source.source_id.clone(),
                publication_ref: granted,
            });
        let grant = kernel.insert_access_grant_for_test(&f.session);
        kernel
            .with_external_command_authority(Some((grant.as_str(), &external)))
            .execute_workflow_notification_command(external.clone(), "local")
            .await
            .unwrap();
        f.complete(
            &a,
            "selected-before-revoke",
            None,
            crate::session::WorkflowRunStatus::Completed,
            "kernel output",
        );
        let store = kernel.owned.durable_state_store.clone();
        let now = crate::session::unix_epoch_ms();
        for (subscription, envelope) in store.notification_candidates(false, now, 8).unwrap() {
            store
                .notify(NotificationOperation::Accept {
                    subscription,
                    envelope,
                })
                .unwrap();
        }
        let [(sub, env)]: [_; 1] = store
            .notification_candidates(true, now, 8)
            .unwrap()
            .try_into()
            .unwrap();
        let prepared = {
            let mut sessions = kernel.owned.session_store.write();
            PreparedNotification::prepare(&mut sessions, sub.clone(), env).unwrap()
        };
        kernel
            .revoke_kernel_access(Some("local"), Some(&grant), "owner")
            .unwrap();
        let live = kernel.owned.notification_grant_live(&sub);
        let queued = store
            .notify(NotificationOperation::Queue(Box::new(prepared)))
            .is_ok();
        assert_eq!(
            (live, queued),
            (false, false),
            "retired authority must reject even an already prepared queue write"
        );
        let db = rusqlite::Connection::open(f.root.join("runtime/state.db")).unwrap();
        let receipt: (String, Option<String>) = db
            .query_row(
                "SELECT state,queued_prompt_id FROM app_outbox WHERE automation_id=?1",
                [&sub.subscription_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(receipt, ("accepted".into(), None));
        drop(db);
        drop(kernel);
        cleanup(f);
    }
    #[tokio::test]
    async fn a02_security_g11_retained_workflow_run_without_live_registration_is_reconciled() {
        use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};
        for status in [
            crate::session::WorkflowRunStatus::Completed,
            crate::session::WorkflowRunStatus::Failed,
            crate::session::WorkflowRunStatus::Stopped,
        ] {
            let mut f = Fixture::new();
            let (workflow, _, _) = f.workflow("g11");
            let runtime = runtime(&mut f);
            let mut config = runtime.owned.config_projection.snapshot();
            config.room_agent_tools = true;
            runtime.owned.config_projection.update(config);
            let now = crate::session::unix_epoch_ms();
            f.store
                .agent_lifecycle(Operation::Begin {
                    owner: "local".into(),
                    room: f.session.clone(),
                    agent: "agent".into(),
                    prompt: "g11-retained".into(),
                    run: Some("fixture-provider".into()),
                    now,
                })
                .unwrap();
            f.store
                .agent_lifecycle(Operation::RegisterObligation {
                    owner: "local".into(),
                    room: f.session.clone(),
                    agent: "agent".into(),
                    prompt: "g11-retained".into(),
                    run: Some("fixture-provider".into()),
                    id: "g11-workflow".into(),
                    kind: "workflow_run".into(),
                    resource: Some("completed-run".into()),
                    now,
                })
                .unwrap();
            f.store
                .agent_lifecycle(Operation::DispatchReceipt {
                    id: "g11-workflow".into(),
                    accepted: true,
                    resource: Some("completed-run".into()),
                })
                .unwrap();
            // Retained pre-fix workflow_run rows had no live completion registration.
            for reg in f.store.agent_registrations("g11-retained").unwrap() {
                f.store
                    .agent_lifecycle(Operation::Unsubscribe {
                        task: "g11-retained".into(),
                        prompt: "g11-retained".into(),
                        registration: reg.id,
                    })
                    .unwrap();
            }
            f.store
                .agent_lifecycle(Operation::Block {
                    task: "g11-retained".into(),
                    prompt: "g11-retained".into(),
                    reason: "reconcile missing workflow completion".into(),
                })
                .unwrap();
            f.complete(&workflow, "completed-run", None, status, "fixture output");
            runtime
                .owned
                .session_store
                .write()
                .restore_session(f.sessions.get_session(&f.session).unwrap());
            runtime.sweep_agent_lifecycle().await.unwrap();
            let task = f
                .store
                .agent_tasks(Some(&f.session), Some("agent"))
                .unwrap()
                .into_iter()
                .find(|t| t.task_id == "g11-retained")
                .unwrap();
            assert_ne!(task.obligations[0].status,"open","MP-08 / MP-10 / MP-11 G11: terminal actual workflow_run obligation must be reconciled");
            assert_eq!(
                task.state,
                ExecutionState::Blocked,
                "explicit owner block remains authoritative"
            );
            drop(runtime);
            cleanup(f);
        }
    }
    /// A01-S01: an agent starts a run while its workflow is busy, so the run is
    /// admitted as a queued prompt and the obligation names the queue item. The
    /// sweep keeps it open while queued and settles it from the promoted run.
    #[tokio::test]
    async fn a01_workflow_run_obligation_follows_its_queued_prompt() {
        use crate::durable_state::agent_lifecycle::Operation;
        let mut f = Fixture::new();
        let (workflow, endpoint, _) = f.workflow("a01-queued");
        let queued = f
            .sessions
            .enqueue_workflow_prompt(
                &f.session,
                &workflow,
                &endpoint,
                Some("build and review".into()),
                None,
                crate::session::WorkflowQueuedPromptSource::Manual,
                None,
            )
            .unwrap()
            .id()
            .to_string();
        f.persist();
        let runtime = runtime(&mut f);
        let mut config = runtime.owned.config_projection.snapshot();
        config.room_agent_tools = true;
        runtime.owned.config_projection.update(config);
        let now = crate::session::unix_epoch_ms();
        f.store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: f.session.clone(),
                agent: "agent".into(),
                prompt: "a01-starter".into(),
                run: Some("fixture-provider".into()),
                now,
            })
            .unwrap();
        f.store
            .agent_lifecycle(Operation::RegisterObligation {
                owner: "local".into(),
                room: f.session.clone(),
                agent: "agent".into(),
                prompt: "a01-starter".into(),
                run: Some("fixture-provider".into()),
                id: "a01-workflow".into(),
                kind: "workflow_run".into(),
                resource: Some("workflow".into()),
                now,
            })
            .unwrap();
        f.store
            .agent_lifecycle(Operation::DispatchReceipt {
                id: "a01-workflow".into(),
                accepted: true,
                resource: Some(queued.clone()),
            })
            .unwrap();
        let obligation = |f: &Fixture| {
            f.store
                .agent_tasks(Some(&f.session), Some("agent"))
                .unwrap()
                .into_iter()
                .find(|t| t.task_id == "a01-starter")
                .unwrap()
                .obligations[0]
                .status
                .clone()
        };
        runtime.sweep_agent_lifecycle().await.unwrap();
        assert_eq!(obligation(&f), "open", "a queued run is not a failed run");

        let mut session = f.sessions.get_session(&f.session).unwrap();
        session.remove_queued_workflow_prompt(&queued).unwrap();
        f.sessions.restore_session(session);
        f.complete(
            &workflow,
            "promoted-run",
            Some(&queued),
            crate::session::WorkflowRunStatus::Completed,
            "built and reviewed",
        );
        runtime
            .owned
            .session_store
            .write()
            .restore_session(f.sessions.get_session(&f.session).unwrap());
        runtime.sweep_agent_lifecycle().await.unwrap();
        let status = obligation(&f);
        assert!(
            !matches!(status.as_str(), "open" | "failed"),
            "the promoted run's success settles the obligation: {status}"
        );
        drop(runtime);
        cleanup(f);
    }
    #[test]
    fn a02_security_g11_workflow_child_binds_only_the_invoking_task() {
        use crate::durable_state::agent_lifecycle::Operation;
        let mut f = Fixture::new();
        let runtime = runtime(&mut f);
        let mut config = runtime.owned.config_projection.snapshot();
        config.room_agent_tools = true;
        runtime.owned.config_projection.update(config);
        for (parent, workflow_run) in [("parent", "invoked-run"), ("peer", "other-run")] {
            f.store
                .agent_lifecycle(Operation::Begin {
                    owner: "local".into(),
                    room: f.session.clone(),
                    agent: parent.into(),
                    prompt: parent.into(),
                    run: Some("parent-provider".into()),
                    now: 1,
                })
                .unwrap();
            for (kind, resource) in [("delegate", "agent"), ("workflow_run", workflow_run)] {
                let id = format!("{parent}-{kind}");
                f.store
                    .agent_lifecycle(Operation::RegisterObligation {
                        owner: "local".into(),
                        room: f.session.clone(),
                        agent: parent.into(),
                        prompt: parent.into(),
                        run: Some("parent-provider".into()),
                        id: id.clone(),
                        kind: kind.into(),
                        resource: Some(resource.into()),
                        now: 1,
                    })
                    .unwrap();
                f.store
                    .agent_lifecycle(Operation::DispatchReceipt {
                        id,
                        accepted: true,
                        resource: Some(resource.into()),
                    })
                    .unwrap();
            }
        }
        let old = crate::session::PromptQueueItem::new(
            "old-child",
            "user-attachment",
            "agent",
            "unrelated peer review",
            crate::session::PromptStatus::Running,
        );
        runtime
            .owned
            .settle_agent_task(&f.session, "agent", &old, "fixture-provider", false)
            .unwrap();
        assert!(
            f.store
                .agent_tasks(Some(&f.session), Some("parent"))
                .unwrap()[0]
                .obligations[0]
                .completion_task_id
                .is_none(),
            "unrelated first child task cannot bind a delegation"
        );
        let prompt = crate::session::PromptQueueItem::new(
            "workflow-child",
            "workflow-attachment",
            "agent",
            "invoked workflow review",
            crate::session::PromptStatus::Running,
        )
        .with_workflow_context("invoked-run", "node");
        runtime
            .owned
            .settle_agent_task(&f.session, "agent", &prompt, "fixture-provider", false)
            .unwrap();
        let parent = f
            .store
            .agent_tasks(Some(&f.session), Some("parent"))
            .unwrap()
            .remove(0);
        assert_eq!(parent.obligations[0].completion_task_id.as_deref(),Some("workflow-child"),"MP-08 / MP-10 / MP-11 G11: accepted workflow invocation must bind its exact child task");
        let peer = f
            .store
            .agent_tasks(Some(&f.session), Some("peer"))
            .unwrap()
            .remove(0);
        assert!(
            peer.obligations[0].completion_task_id.is_none(),
            "another parent invocation cannot consume this child result"
        );
        drop(runtime);
        cleanup(f);
    }
}
