// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Notification peer adapter: existing discovery, owner-bound E2EE transport,
//! bounded picker refresh. No directory, scheduler, or credential ownership.
use super::workflow_notification_router::{source_available, summaries};
use super::*;
use crate::durable_state::{
    notification_target::WorkflowNotificationTarget,
    workflow_notifications::{self as store, NotificationOperation, NotificationOutcome},
};
use crate::local::*;
pub const VERSION: u32 = crate::transport::relay_peer::PEER_AGENT_PROTOCOL_VERSION;
pub const TIMEOUT: Duration = Duration::from_secs(3);

impl KernelRuntimeState {
    pub fn ensure_notification_profile_owner(&self, owner: &str) -> Result<(), DaemonError> {
        if self
            .owned
            .config_projection
            .snapshot()
            .cloud_relay
            .as_ref()
            .is_some_and(|profile| profile.user_id != owner)
        {
            return Err(store::error(
                "workflow notifications require the authenticated profile owner",
            ));
        }
        Ok(())
    }

    pub fn ensure_notification_home_role(&self) -> Result<(), DaemonError> {
        let config = self.owned.config_projection.snapshot();
        if config.kernel_runtime_role != crate::config::KernelRuntimeRole::General
            || config.daemon_id.starts_with("slice:")
        {
            return Err(store::error(
                "workflow notification peers require a home kernel",
            ));
        }
        Ok(())
    }

    /// Environment requests also run on a leased worker and on its selected home, so only a
    /// slice, which has no Cloud profile, is outside the same-owner channel.
    pub fn ensure_environment_peer_kernel(&self) -> Result<(), DaemonError> {
        if self
            .owned
            .config_projection
            .snapshot()
            .daemon_id
            .starts_with("slice:")
        {
            return Err(store::error(
                "Environment requests between kernels need a home kernel or a worker",
            ));
        }
        Ok(())
    }

    pub fn same_owner_peer_user_id(
        &self,
        identity: &chariox_relay::protocol::RelayCallerIdentity,
    ) -> Option<String> {
        self.ensure_notification_home_role().ok()?;
        self.authenticated_owner_of(identity)
    }

    /// The owner of an Environment request, home or leased worker. A worker additionally pins its
    /// selected home, which the peer admission checks before this runs.
    pub fn environment_peer_user_id(
        &self,
        identity: &chariox_relay::protocol::RelayCallerIdentity,
    ) -> Option<String> {
        self.ensure_environment_peer_kernel().ok()?;
        self.authenticated_owner_of(identity)
    }

    pub fn authenticated_owner_of(
        &self,
        identity: &chariox_relay::protocol::RelayCallerIdentity,
    ) -> Option<String> {
        if identity.subject.starts_with("slice:") {
            return None;
        }
        let config = self.owned.config_projection.snapshot();
        // A private relay asserts its own identities, never the Cloud owner.
        let profile = crate::runtime::cloud_relay_control::active_cloud_profile(&config)?;
        if identity.realm_id != profile.realm_id
            || identity.user_id.as_deref() != Some(profile.user_id.as_str())
        {
            return None;
        }
        Some(profile.user_id.clone())
    }

    pub async fn notification_peer(
        &self,
        owner: &str,
        kernel: &str,
        request: RelayPeerRequest,
    ) -> Result<RelayPeerResponse, DaemonError> {
        self.ensure_notification_home_role()?;
        self.send_same_owner_peer_request(owner, kernel, request, TIMEOUT)
            .await
    }

    /// One request to another kernel of the same authenticated owner, end-to-end encrypted.
    pub async fn send_same_owner_peer_request(
        &self,
        owner: &str,
        kernel: &str,
        request: RelayPeerRequest,
        timeout: Duration,
    ) -> Result<RelayPeerResponse, DaemonError> {
        self.ensure_environment_peer_kernel()?;
        let config = self.owned.config_projection.snapshot();
        if config
            .cloud_relay
            .as_ref()
            .is_some_and(|profile| profile.user_id != owner)
        {
            return Err(store::error("notification transport profile owner changed"));
        }
        let target = ClientTarget {
            daemon_id: Some(kernel.into()),
            daemon_alias: None,
        };
        // The existing inventory pins a live target key; connected transport
        // retains sender/response correlation and encryption key verification.
        let (_, kernels) = self.owned.notification_inventory_projection.snapshot();
        if let Some(peer) = kernels.iter().find(|p| p.kernel_id == kernel) {
            return self
                .owned
                .relay_peer_client
                .send_peer_request_to_known_kernel(
                    crate::transport::relay_ports::PeerRelayRoute::PrimaryOnly,
                    &config,
                    target,
                    &peer.public_key,
                    request,
                    crate::transport::relay_ports::PeerRequestTimeout::Fixed(timeout),
                )
                .await;
        }
        // Existing peer discovery handles reconnect and targets not in the picker.
        self.owned
            .relay_peer_client
            .send_peer_request(
                crate::transport::relay_ports::PeerRelayRoute::PrimaryOnly,
                &config,
                target,
                request,
                crate::transport::relay_ports::PeerRequestTimeout::Fixed(timeout),
                None,
            )
            .await
    }

    /// The owner's own agent picks from the owner's sources of every kernel, as the owner's list
    /// shows them. The cache follows the Cloud inventory, which does not change when a kernel
    /// makes a source, so ask the peers of the current inventory now. A kernel without peers
    /// (a slice) or a room of another owner than the signed-in profile has nothing to refresh.
    /// Connected, an inventory older than two heartbeats is renewed first, as the machine list
    /// is: a kernel that started or was enrolled since knows no other kernel until something
    /// renews it, so an outside agent there would never find another machine's sources (row 1223).
    pub async fn refresh_peer_notification_sources(&self, owner: &str) -> Result<(), DaemonError> {
        if self.ensure_notification_home_role().is_err()
            || self.ensure_notification_profile_owner(owner).is_err()
        {
            return Ok(());
        }
        self.renew_stale_inventory().await;
        self.refresh_notification_sources_from_inventory(owner, true)
            .await
    }

    /// The ids of the owner's other kernels that the relay lists live; none for a slice or a leased worker.
    pub async fn other_home_kernels(&self) -> Vec<String> {
        if self.ensure_notification_home_role().is_err() {
            return Vec::new();
        }
        // Never trust a cached empty peer list: another machine of the same owner may have
        // restarted and reconnected within the inventory freshness window.
        if self.cached_other_home_kernels().is_empty() {
            if self.owned.relay_peer_client.is_connected().await {
                self.renew_inventory_now().await;
            }
        } else {
            self.renew_stale_inventory().await;
        }
        self.cached_other_home_kernels()
    }

    fn cached_other_home_kernels(&self) -> Vec<String> {
        let home = self.owned.config_projection.snapshot().daemon_id;
        let (_, kernels) = self.owned.notification_inventory_projection.snapshot();
        kernels
            .into_iter()
            .map(|kernel| kernel.kernel_id)
            .filter(|kernel| *kernel != home && !kernel.starts_with("slice:"))
            .collect()
    }

    pub async fn renew_stale_inventory(&self) {
        let stale_after_ms = self
            .owned
            .config_projection
            .snapshot()
            .relay_heartbeat_ms
            .saturating_mul(2)
            .max(1_000);
        let stale = !self
            .owned
            .notification_inventory_projection
            .is_fresh(crate::session::unix_epoch_ms(), stale_after_ms);
        // As the machine list: only a connected kernel has a list to renew from.
        if stale && self.owned.relay_peer_client.is_connected().await {
            self.renew_inventory_now().await;
        }
    }

    async fn renew_inventory_now(&self) {
        // A renewal slower than the budget goes on; the peers of the last list are asked.
        let _ = tokio::time::timeout(
            TIMEOUT,
            self.owned
                .relay_peer_client
                .refresh_remote_inventory_projection(
                    self.owned.config_projection.clone(),
                    self.owned.notification_inventory_projection.clone(),
                ),
        )
        .await;
    }

    pub async fn refresh_notification_sources(&self, owner: &str) -> Result<(), DaemonError> {
        self.ensure_notification_home_role()?;
        self.ensure_notification_profile_owner(owner)?;
        let projection = self.owned.notification_inventory_projection.clone();
        // Refresh uses the same Cloud inventory credential as the Room list.
        // No workflow data is sent to Cloud. A picker failure retains cache offline.
        let refresh = self
            .owned
            .relay_peer_client
            .refresh_remote_inventory_projection(
                self.owned.config_projection.clone(),
                projection.clone(),
            );
        let fresh = matches!(tokio::time::timeout(TIMEOUT, refresh).await, Ok(Ok(())));
        self.refresh_notification_sources_from_inventory(owner, fresh)
            .await
    }
    pub async fn refresh_notification_sources_from_inventory(
        &self,
        owner: &str,
        fresh: bool,
    ) -> Result<(), DaemonError> {
        self.ensure_notification_home_role()?;
        self.ensure_notification_profile_owner(owner)?;
        let (_, kernels) = self.owned.notification_inventory_projection.snapshot();
        let home = self.owned.config_projection.snapshot().daemon_id;
        let mut cache = self
            .owned
            .durable_state_store
            .notification_cached_sources(owner)?;
        let mut touched: BTreeSet<String> = cache.iter().map(|s| s.kernel_id.clone()).collect();
        for item in &mut cache {
            item.available = false;
        }
        // At most four outstanding requests, a bounded 128-kernel picker.
        let deadline = tokio::time::Instant::now() + TIMEOUT;
        if fresh {
            for peers in kernels
                .iter()
                .filter(|k| k.kernel_id != home)
                .take(128)
                .collect::<Vec<_>>()
                .chunks(4)
            {
                if tokio::time::Instant::now() >= deadline {
                    break;
                }
                let mut set = tokio::task::JoinSet::new();
                for peer in peers {
                    let runtime = self.clone();
                    let kernel = peer.kernel_id.clone();
                    let owner = owner.to_owned();
                    set.spawn(async move {
                        let response = tokio::time::timeout_at(
                            deadline,
                            runtime.notification_peer(
                                &owner,
                                &kernel,
                                RelayPeerRequest::ListWorkflowNotificationSources {
                                    protocol_version: VERSION,
                                },
                            ),
                        )
                        .await
                        .ok()
                        .and_then(Result::ok);
                        (kernel, response)
                    });
                }
                while let Some(Ok((kernel, response))) = set.join_next().await {
                    if let Some(RelayPeerResponse::WorkflowNotificationSources {
                        protocol_version: VERSION,
                        sources,
                    }) = response
                    {
                        let Some(sources) = accepted_source_list(&kernel, sources) else {
                            continue;
                        };
                        touched.insert(kernel.clone());
                        cache.retain(|s| s.kernel_id != kernel);
                        cache.extend(sources);
                    }
                }
            }
        }
        let mut groups = BTreeMap::<String, Vec<WorkflowNotificationSourceSummary>>::new();
        for source in cache {
            groups
                .entry(source.kernel_id.clone())
                .or_default()
                .push(source);
        }
        for kernel in touched {
            groups.entry(kernel).or_default();
        }
        self.ensure_notification_profile_owner(owner)?;
        for (kernel, sources) in groups {
            self.owned
                .durable_state_store
                .notify(NotificationOperation::Cache {
                    owner: owner.into(),
                    kernel,
                    sources,
                })?;
        }
        self.sync_agent_notification_trigger_availability()
    }

    pub async fn execute_workflow_notification_command(
        &self,
        request: LocalDaemonRequest,
        owner: &str,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let room_member_listing = self.is_room_member_listing(&request, owner);
        if !room_member_listing {
            self.ensure_notification_profile_owner(owner)?;
        }
        if self.notification_grant().is_none()
            && !room_member_listing
            && matches!(&request, LocalDaemonRequest::ListWorkflowNotifications(_))
        {
            self.refresh_notification_sources(owner).await?;
        }
        if let LocalDaemonRequest::DetachWorkflowNotification(request) = &request {
            let (_, subs, _) = self
                .owned
                .durable_state_store
                .notification_inventory(&self.room_member_user_id(&request.session_id, owner))?;
            let sub = subs
                .into_iter()
                .find(|s| {
                    s.subscription_id == request.subscription_id
                        && s.session_id == request.session_id
                        && s.target_kernel_id == self.owned.config_projection.snapshot().daemon_id
                })
                .ok_or_else(|| store::error("notification not attached"))?;
            if self.notification_grant().is_some()
                && sub.source_kernel_id != self.owned.config_projection.snapshot().daemon_id
            {
                return Err(store::error(
                    "shared access cannot detach remote workflow notifications",
                ));
            }
            // An agent listens through its trigger, which the room's pane shows: detaching the
            // subscription removes the trigger, so no trigger is left that no longer fires.
            let trigger = (sub.target_kind == WorkflowNotificationTargetKind::Agent)
                .then_some(sub.trigger_id.as_deref())
                .flatten()
                .filter(|trigger_id| {
                    self.owned
                        .session_store
                        .get_session(&sub.session_id)
                        .is_ok_and(|session| {
                            session
                                .agent_triggers()
                                .iter()
                                .any(|trigger| trigger.id() == *trigger_id)
                        })
                });
            if let Some(trigger_id) = trigger {
                self.delete_agent_trigger(
                    crate::local::DeleteAgentTriggerRequest {
                        session_id: sub.session_id.clone(),
                        trigger_id: trigger_id.into(),
                    },
                    owner,
                )
                .await?;
            } else {
                self.detach_notification_subscription(&sub).await?;
            }
            return Ok(LocalDaemonResponse::WorkflowNotificationDetached {
                subscription_id: sub.subscription_id,
            });
        }
        let (result, installing) =
            self.execute_workflow_notification_request_installing(request, owner)?;
        if let LocalDaemonResponse::WorkflowNotificationAttached { subscription } = result {
            if let Some(generation) = installing {
                if !self.install_on_source(&subscription, generation).await? {
                    let mut sources = self
                        .owned
                        .durable_state_store
                        .notification_cached_sources(owner)?;
                    sources.retain(|s| s.kernel_id == subscription.source_kernel_id);
                    for source in &mut sources {
                        if source.source_id == subscription.source_id {
                            source.available = false;
                        }
                    }
                    self.owned
                        .durable_state_store
                        .notify(NotificationOperation::Cache {
                            owner: owner.into(),
                            kernel: subscription.source_kernel_id.clone(),
                            sources,
                        })?;
                    return Err(store::error(
                        "source not available; refresh sources and retry attach",
                    ));
                }
            }
            return self
                .attached_within_grant(subscription)
                .map(
                    |subscription| LocalDaemonResponse::WorkflowNotificationAttached {
                        subscription,
                    },
                );
        }
        Ok(result)
    }

    /// Called only after the relay adapter verifies an unexpired, sender-key-bound
    /// kernel or relay-projected machine identity. Ownership is never taken from the request body.
    pub fn receive_workflow_notification_peer(
        &self,
        kernel: &str,
        owner: &str,
        request: RelayPeerRequest,
    ) -> Result<RelayPeerResponse, DaemonError> {
        self.ensure_notification_home_role()?;
        if matches!(
            request,
            RelayPeerRequest::ListWorkflowNotificationSources {
                protocol_version: VERSION
            }
        ) {
            self.owned.ensure_owner_action_notification_sources(owner)?;
            // The person's cards are followed from the owner's other kernels before the first card.
            let (stored, _, _) = self
                .owned
                .durable_state_store
                .notification_inventory(owner)?;
            self.owned
                .ensure_person_cards_notification_source(owner, &stored)?;
        }
        // Another kernel dropping the subscription of its responsible agent is that agent
        // going away: the workflow's person answers again once the drop is applied.
        let dropped_responsible = match &request {
            RelayPeerRequest::UnsubscribeWorkflowNotifications {
                subscription_id, ..
            } if subscription_id.starts_with(
                super::workflow_responsible_state::RESPONSIBLE_SUBSCRIPTION_PREFIX,
            ) =>
            {
                self.owned
                    .durable_state_store
                    .notification_inventory(owner)?
                    .1
                    .into_iter()
                    .find(|s| &s.subscription_id == subscription_id && s.target_kernel_id == kernel)
            }
            _ => None,
        };
        let response = self
            .owned
            .durable_state_store
            .with_workflow_runtime_transition_lock(|| {
                let sessions = self.owned.session_store.read();
                let home = self.owned.config_projection.snapshot().daemon_id;
                match request {
                    RelayPeerRequest::ListWorkflowNotificationSources {
                        protocol_version: VERSION,
                    } => {
                        let (sources, _, _) = self
                            .owned
                            .durable_state_store
                            .notification_inventory(owner)?;
                        let mut sources = summaries(
                            &sessions,
                            &sources
                                .into_iter()
                                .filter(|s| {
                                    s.enabled
                                        && source_available(&sessions, s)
                                        && !super::kernel_presence_notifications::local_only(s)
                                })
                                .collect::<Vec<_>>(),
                        );
                        self.enrich_source_summaries(owner, &mut sources);
                        Ok(RelayPeerResponse::WorkflowNotificationSources {
                            protocol_version: VERSION,
                            sources,
                        })
                    }
                    RelayPeerRequest::SubscribeWorkflowNotifications {
                        protocol_version: VERSION,
                        source_id,
                        target_ref,
                        generation,
                    } => {
                        let (sources, _, _) = self
                            .owned
                            .durable_state_store
                            .notification_inventory(owner)?;
                        let source = sources
                            .into_iter()
                            .find(|s| {
                                s.source_id == source_id
                                    && s.enabled
                                    && source_available(&sessions, s)
                                    && !super::kernel_presence_notifications::local_only(s)
                            })
                            .ok_or_else(|| store::error("source not available"))?;
                        if target_ref.owner_user_id != owner
                            || target_ref.target_kernel_id != kernel
                            || target_ref.source_kernel_id != home
                            || target_ref.source_id != source.source_id
                        {
                            return Err(store::error("notification owner mismatch"));
                        }
                        match self.owned.durable_state_store.notify(
                            NotificationOperation::SourceAttach {
                                subscription: target_ref,
                                generation,
                            },
                        )? {
                            NotificationOutcome::Subscription(subscription) => {
                                Ok(RelayPeerResponse::WorkflowNotificationSubscribed {
                                    subscription,
                                })
                            }
                            NotificationOutcome::Superseded { generation } => Ok(
                                RelayPeerResponse::WorkflowNotificationSuperseded { generation },
                            ),
                            _ => Err(store::error("notification subscription failed")),
                        }
                    }
                    RelayPeerRequest::UnsubscribeWorkflowNotifications {
                        protocol_version: VERSION,
                        subscription_id,
                        generation,
                    } => match self.owned.durable_state_store.notify(
                        NotificationOperation::SourceDetach {
                            subscription_id,
                            owner: owner.into(),
                            kernel: kernel.into(),
                            generation,
                        },
                    )? {
                        NotificationOutcome::Superseded { generation } => {
                            Ok(RelayPeerResponse::WorkflowNotificationSuperseded { generation })
                        }
                        _ => Ok(RelayPeerResponse::WorkflowNotificationUnsubscribed),
                    },
                    RelayPeerRequest::DeliverWorkflowNotification {
                        protocol_version: VERSION,
                        subscription_id,
                        envelope,
                    } => {
                        let (_, subs, _) = self
                            .owned
                            .durable_state_store
                            .notification_inventory(owner)?;
                        let sub = subs
                            .into_iter()
                            .find(|s| {
                                s.subscription_id == subscription_id
                                    && s.source_id == envelope.source_id
                                    && s.source_kernel_id == kernel
                                    && s.target_kernel_id == home
                            })
                            .filter(|s| self.owned.notification_grant_live(s))
                            .ok_or_else(|| store::error("notification not attached"))?;
                        if sub.target_kind == WorkflowNotificationTargetKind::OutsideAgent {
                            let (_, kernels) =
                                self.owned.notification_inventory_projection.snapshot();
                            let machine = kernels
                                .iter()
                                .find(|peer| peer.kernel_id == kernel)
                                .map_or_else(|| kernel.to_owned(), |peer| peer.machine_id.clone());
                            return self.owned.with_live_notification_grant(&sub, |_| {
                                match self.owned.notify_traced(
                                    NotificationOperation::DeliverPeerToGrantInbox {
                                        subscription: sub.clone(),
                                        envelope,
                                        machine,
                                    },
                                )? {
                                    NotificationOutcome::Ack(ack) => {
                                        Ok(RelayPeerResponse::WorkflowNotificationAccepted { ack })
                                    }
                                    _ => Err(store::error("notification admission failed")),
                                }
                            });
                        }
                        if sub.target_kind == WorkflowNotificationTargetKind::Agent {
                            if !sessions.get_session(&sub.session_id).is_ok_and(|session| {
                                self.owned.agent_notification_target_live(&session, &sub)
                            }) {
                                return Err(store::error("notification target changed"));
                            }
                        } else {
                            let target = WorkflowNotificationTarget::resolve(
                                &sessions,
                                owner,
                                &sub.session_id,
                                &sub.publication_id,
                                Some(&sub.queue_id),
                            )
                            .map_err(|e| store::error(e.to_string()))?;
                            if sessions.get_session(&sub.session_id)?.owner_user_id() != owner
                                || target.target().endpoint_id != sub.endpoint_id
                            {
                                return Err(store::error("notification target changed"));
                            }
                        }
                        let outcome = self.owned.notify_traced(NotificationOperation::Accept {
                            subscription: sub,
                            envelope,
                        })?;
                        drop(sessions);
                        match outcome {
                            NotificationOutcome::Ack(ack) => {
                                Ok(RelayPeerResponse::WorkflowNotificationAccepted { ack })
                            }
                            _ => Err(store::error("notification admission failed")),
                        }
                    }
                    _ => Err(store::error(format!(
                        "workflow notification requires peer protocol {VERSION}"
                    ))),
                }
            })?;
        if let (Some(subscription), RelayPeerResponse::WorkflowNotificationUnsubscribed) =
            (dropped_responsible, &response)
        {
            let runtime = self.clone();
            tokio::spawn(async move {
                runtime
                    .fall_back_for_dropped_responsible_subscription(&subscription)
                    .await;
            });
        }
        Ok(response)
    }

    /// Runs within the existing App pump reservation, never a second timer.
    pub async fn route_remote_workflow_notifications(&self) {
        if !self.owned.publication_activation.is_active()
            || self
                .owned
                .durable_state_store
                .require_writer_healthy()
                .is_err()
        {
            return;
        }
        let now = crate::session::unix_epoch_ms();
        self.reconcile_remote_notification_installs(now).await;
        self.fall_back_for_gone_kernels().await;
        self.schedule_notification_source_probes(now);
        let home = self.owned.config_projection.snapshot().daemon_id;
        let Ok(candidates) = self
            .owned
            .durable_state_store
            .notification_candidates(false, now, 8)
        else {
            return;
        };
        let mut deliveries = tokio::task::JoinSet::new();
        for (sub, envelope) in candidates {
            if sub.target_kernel_id == home {
                continue;
            }
            // Rotate before any check, as the local router does, so rows whose
            // source is gone can never starve live deliveries of this window.
            let _ = self
                .owned
                .durable_state_store
                .notify(NotificationOperation::Retry {
                    subscription_id: sub.subscription_id.clone(),
                    source_id: sub.source_id.clone(),
                    occurrence_id: envelope.occurrence_id.clone(),
                    accepted: false,
                    at: now.saturating_add(5000),
                });
            // Deletion/transfer do not rewrite pending delivery records. They expire.
            let valid = {
                let sessions = self.owned.session_store.read();
                self.owned
                    .durable_state_store
                    .notification_inventory(&sub.owner_user_id)
                    .is_ok_and(|(sources, _, _)| {
                        sources.iter().any(|s| {
                            s.source_id == envelope.source_id
                                && s.enabled
                                && source_available(&sessions, s)
                        })
                    })
            };
            if !valid {
                continue;
            }
            let runtime = self.clone();
            deliveries.spawn(async move {
                if let Ok(RelayPeerResponse::WorkflowNotificationAccepted { .. }) = runtime
                    .notification_peer(
                        &sub.owner_user_id,
                        &sub.target_kernel_id,
                        RelayPeerRequest::DeliverWorkflowNotification {
                            protocol_version: VERSION,
                            subscription_id: sub.subscription_id.clone(),
                            envelope: envelope.clone(),
                        },
                    )
                    .await
                {
                    let _ = runtime.owned.durable_state_store.notify(
                        NotificationOperation::Acknowledge {
                            subscription_id: sub.subscription_id,
                            occurrence_id: envelope.occurrence_id,
                        },
                    );
                }
            });
        }
        while deliveries.join_next().await.is_some() {}
    }
}

/// The sources a kernel answered with, marked available, unless the list is oversized or
/// names another kernel.
pub fn accepted_source_list(
    kernel: &str,
    mut sources: Vec<WorkflowNotificationSourceSummary>,
) -> Option<Vec<WorkflowNotificationSourceSummary>> {
    if store::cap_user_sources(&mut sources, |s| s.kind)
        || sources.iter().any(|s| {
            s.kernel_id != kernel
                || s.name.len() > 512
                || s.display_name.len() > 520
                || s.machine_name.as_ref().is_some_and(|n| n.len() > 256)
                || s.room_title.as_ref().is_some_and(|t| t.len() > 256)
                || s.icon
                    .as_ref()
                    .is_some_and(|i| i.len() > 65_536 || !i.starts_with("data:"))
        })
    {
        return None;
    }
    Some(
        sources
            .into_iter()
            .map(|mut s| {
                s.available = true;
                s
            })
            .collect(),
    )
}
