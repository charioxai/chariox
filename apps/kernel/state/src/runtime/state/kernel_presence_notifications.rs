// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 682: this kernel's presence source on the ordinary notification router. It belongs to the
//! kernel's owner, not to a Room: the kernels this one sees are the owner's, so nobody else has it.
use super::*;
use crate::durable_state::workflow_notifications::NotificationOperation;
use crate::runtime::kernel_presence::{KernelPresenceSeen, MAX_PENDING};

/// The source's place in the rows a Room's sources are keyed by.
pub const KERNEL_PRESENCE: &str = "kernel_presence";

/// The presence source of `owner` on kernel `kernel_id`.
pub fn kernel_presence_source(
    kernel_id: &str,
    owner: &str,
) -> crate::local::WorkflowNotificationSource {
    use sha2::{Digest, Sha256};
    crate::local::WorkflowNotificationSource {
        kind: crate::local::NotificationSourceKind::KernelPresence,
        source_id: format!(
            "kernel_presence_{:x}",
            Sha256::digest(serde_json::to_vec(&(kernel_id, owner)).expect("identities serialize"))
        ),
        owner_user_id: owner.into(),
        kernel_id: kernel_id.into(),
        session_id: KERNEL_PRESENCE.into(),
        workflow_id: KERNEL_PRESENCE.into(),
        exit_node_id: "event".into(),
        enabled: true,
        available: true,
        name: KERNEL_PRESENCE.into(),
        display_name: "Kernel presence".into(),
        exit_ordinal: 0,
        options: Vec::new(),
    }
}

/// The presence source tells what this kernel sees, to followers attached to this kernel: another
/// kernel neither lists nor follows it, it has its own.
pub fn local_only(source: &crate::local::WorkflowNotificationSource) -> bool {
    source.kind == crate::local::NotificationSourceKind::KernelPresence
}

impl KernelRuntimeOwnedState {
    /// Registers the presence source of `owner` unless `stored` holds it, so it can be followed
    /// before the first change. Anyone but this kernel's owner gets none.
    pub fn ensure_kernel_presence_notification_source(
        &self,
        owner: &str,
        stored: &[crate::local::WorkflowNotificationSource],
    ) -> Result<(), DaemonError> {
        let home = self.config_projection.snapshot().daemon_id;
        if !self.config_projection.is_kernel_owner(&home, owner) {
            return Ok(());
        }
        self.register_notification_source_if_changed(stored, kernel_presence_source(&home, owner))
    }

    /// The presence sources registered on this kernel, one for each identity its owner has here,
    /// each with the number of subscriptions that follow it. A source nobody listed yet is not
    /// registered and has no follower.
    pub fn kernel_presence_sources(
        &self,
    ) -> Result<Vec<(crate::local::WorkflowNotificationSource, usize)>, DaemonError> {
        let home = self.config_projection.snapshot().daemon_id;
        let enrolled = self.config_projection.local_owner_user_id();
        let mut owners = vec![crate::session::DEFAULT_LOCAL_USER_ID.to_owned()];
        if enrolled != owners[0] {
            owners.push(enrolled);
        }
        let mut registered = Vec::new();
        for owner in owners {
            let (stored, subscriptions, _) =
                self.durable_state_store.notification_inventory(&owner)?;
            for source in stored.into_iter().filter(|source| {
                source.kind == crate::local::NotificationSourceKind::KernelPresence
                    && source.kernel_id == home
                    && source.enabled
            }) {
                let followers = subscriptions
                    .iter()
                    .filter(|subscription| {
                        subscription.source_id == source.source_id
                            && subscription.source_kernel_id == home
                    })
                    .count();
                registered.push((source, followers));
            }
        }
        Ok(registered)
    }

    /// Compares one thing this kernel saw with what its presence source last told. Each change
    /// becomes one occurrence on each followed presence source of this kernel, written together
    /// with what is told from now on: after a write that failed, or a kernel that stopped before
    /// it, the same change is found again against what was told. A source nobody follows gets no
    /// occurrence; what is told is kept current all the same (one row, written only when it
    /// changes), so a follow that begins later starts from the present.
    pub fn record_kernel_presence(&self, seen: &KernelPresenceSeen) -> Result<(), DaemonError> {
        self.record_kernel_presence_with_fence(seen, None)
    }

    fn record_kernel_presence_with_fence(
        &self,
        seen: &KernelPresenceSeen,
        fence: Option<(u64, std::sync::Arc<std::sync::atomic::AtomicU64>)>,
    ) -> Result<(), DaemonError> {
        let source_ids = self
            .kernel_presence_sources()?
            .into_iter()
            .filter(|(_, followers)| *followers > 0)
            .map(|(source, _)| source.source_id)
            .collect();
        self.durable_state_store
            .notify(NotificationOperation::RecordKernelPresence {
                kernel_id: self.config_projection.snapshot().daemon_id,
                owner: self.config_projection.local_owner_user_id(),
                seen: seen.clone(),
                source_ids,
                fence,
            })?;
        Ok(())
    }

    /// Whether somebody follows a presence source of this kernel.
    pub fn kernel_presence_followed(&self) -> Result<bool, DaemonError> {
        Ok(self
            .kernel_presence_sources()?
            .iter()
            .any(|(_, followers)| *followers > 0))
    }

    /// Whether a kernel presence notice still stands in the Inbox of this kernel's owner: it is
    /// kept current until it clears, so the list it is cleared by stays fresh meanwhile.
    pub fn kernel_presence_notice_open(&self) -> Result<bool, DaemonError> {
        let owner = crate::account_profile::provider_account_authority_owner_user_id(
            &self.config_projection.snapshot(),
            &self.config_projection.local_owner_user_id(),
        );
        Ok(self
            .durable_state_store
            .person_inbox_state(&owner, crate::session::unix_epoch_ms())?
            .notices
            .iter()
            .any(crate::durable_state::StoredNotice::is_kernel_presence))
    }

    /// The changes about the other kernels come from refreshes of the machine list, and the list
    /// is refreshed only while somebody wants it: this kernel follows it exactly while its
    /// presence source has a follower or one of its notices stands in the owner's Inbox. Called
    /// where a follow starts or ends, and after every pass of the follower, which is where the
    /// notices are raised and cleared, so a follow that ended any other way is noticed too.
    /// No lock is held while the followers are read (up to two inventories, several queries).
    /// A call that changed the watch reads again and settles it again until what it read after
    /// its change agrees with the watch: of two calls that cross (a follow that starts while
    /// another ends), the last read decides, so the watch never stays dropped while somebody
    /// follows.
    pub fn sync_kernel_presence_watch(&self) {
        loop {
            let wanted = match self
                .kernel_presence_followed()
                .and_then(|followed| Ok(followed || self.kernel_presence_notice_open()?))
            {
                Ok(wanted) => wanted,
                Err(error) => {
                    tracing::warn!(%error, "kernel presence followers not read; the machine list watch is kept as it is");
                    return;
                }
            };
            let mut watch = self
                .kernel_presence_watch
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match (wanted, watch.is_some()) {
                (true, false) => *watch = Some(self.notification_inventory_projection.watch()),
                (false, true) => *watch = None,
                _ => return,
            }
        }
    }
}

/// Following ends when this is dropped.
pub struct KernelPresenceFollower(pub tokio::task::JoinHandle<()>);

impl Drop for KernelPresenceFollower {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl KernelRuntimeState {
    /// Turns what this kernel sees into records on its presence source for as long as the
    /// returned follower lives: its own relay link, as `relay_connection` tells it, and whatever
    /// is reported into the projection's presence feed (the lists of the other kernels, a wedge
    /// of this one).
    pub fn follow_kernel_presence(
        &self,
        mut relay_connection: tokio::sync::watch::Receiver<bool>,
    ) -> KernelPresenceFollower {
        let runtime = self.clone();
        KernelPresenceFollower(tokio::spawn(async move {
            let feed = runtime
                .owned
                .notification_inventory_projection
                .kernel_presence_feed();
            let generation_counter = feed.generation_counter();
            let mut feed_generation = feed.generation();
            // A process that just started is not degraded: a kernel that was told degraded and
            // then started again has recovered.
            let started_at_ms = crate::session::unix_epoch_ms();
            let mut seen = vec![(
                feed_generation,
                KernelPresenceSeen::Degraded {
                    degraded: false,
                    since_ms: started_at_ms,
                    at_ms: started_at_ms,
                },
            )];
            // The link as it was last compared. A link that was never up in this process lost
            // nothing: before its first connection a kernel that just started is not told to
            // have lost its link.
            let mut link = None;
            let mut awaiting_disconnect_after_retire = false;
            loop {
                let connected = *relay_connection.borrow_and_update();
                let current_generation = feed.generation();
                if current_generation != feed_generation {
                    feed_generation = current_generation;
                    // Row 2078: a Cloud directory was retired; drop any pre-retirement machine
                    // presence and treat the intentional sign-out disconnect as a fresh link state.
                    seen.retain(|(entry_gen, item)| {
                        *entry_gen == current_generation
                            || matches!(item, KernelPresenceSeen::Degraded { .. })
                    });
                    link = None;
                    awaiting_disconnect_after_retire = connected
                        && runtime
                            .owned
                            .config_projection
                            .snapshot()
                            .relay_url
                            .is_none();
                }
                if awaiting_disconnect_after_retire
                    && (!connected
                        || runtime
                            .owned
                            .config_projection
                            .snapshot()
                            .relay_url
                            .is_some())
                {
                    awaiting_disconnect_after_retire = false;
                }
                // A kernel that stops or reloads drops its link on the way out (the stop is
                // marked before the connector is told to close): that is no loss to tell.
                let stopping = !connected && crate::shutdown::in_progress();
                if !awaiting_disconnect_after_retire
                    && link != Some(connected)
                    && (connected || link.is_some())
                    && !stopping
                {
                    link = Some(connected);
                    seen.push((
                        current_generation,
                        KernelPresenceSeen::RelayLink {
                            connected,
                            at_ms: crate::session::unix_epoch_ms(),
                        },
                    ));
                }
                seen.extend(feed.take_tagged());
                // In order. What could not be recorded stays, ahead of what comes next, and is
                // recorded at the next change: nothing that was seen is lost to a failed write.
                let recorded = seen
                    .iter()
                    .take_while(|(entry_gen, next)| {
                        match runtime.owned.record_kernel_presence_with_fence(
                            next,
                            Some((*entry_gen, generation_counter.clone())),
                        ) {
                            Ok(()) => true,
                            Err(error) => {
                                tracing::warn!(%error, ?next, "kernel presence not recorded yet");
                                false
                            }
                        }
                    })
                    .count();
                seen.drain(..recorded);
                // The person's Inbox shows what is told now: a notice is raised while somebody
                // follows the source, and one raised is kept current until it clears. The watch
                // is settled right after, with the notices as they are now.
                if recorded > 0 {
                    let kernel_id = runtime.owned.config_projection.snapshot().daemon_id;
                    let updated = runtime
                        .owned
                        .kernel_presence_followed()
                        .and_then(|followed| {
                            runtime.reconcile_kernel_presence_notices(&kernel_id, followed)
                        });
                    if let Err(error) = updated {
                        tracing::warn!(%error, "kernel presence notices not updated yet");
                    }
                }
                seen.drain(..seen.len().saturating_sub(MAX_PENDING));
                runtime.owned.sync_kernel_presence_watch();
                tokio::select! {
                    changed = relay_connection.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    }
                    () = feed.reported() => {}
                }
            }
        }))
    }
}
