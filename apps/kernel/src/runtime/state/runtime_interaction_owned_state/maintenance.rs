//! Reuse the kernel pump to expire decisions and remove abandoned responders.
//! No timer task or caller lifetime can retain an approval slot indefinitely.
use super::*;

impl KernelRuntimeOwnedState {
    pub(in crate::runtime::state) fn sweep_kernel_operation_interactions(&self, shutdown: bool) {
        if let Err(error) = self.sweep_stale_task_owner_interactions() {
            tracing::warn!(%error, "task owner decision withdrawal failed; interaction admission will retry");
        }
        {
            let Ok(_mutation) = self.pending_interactions.mutation.lock() else {
                return;
            };
            self.pending_interactions.prune_abandoned_kernel_owners();
            self.reclaim_kernel_decisions_locked(shutdown);
        }
        self.remove_orphaned_kernel_operation_interactions(shutdown);
    }

    /// Reclaim expired or abandoned kernel decisions before checking whether a card is still open.
    pub(in crate::runtime::state) fn reclaim_expired_kernel_decisions(&self) {
        let Ok(_mutation) = self.pending_interactions.mutation.lock() else {
            return;
        };
        self.pending_interactions.prune_abandoned_kernel_owners();
        self.reclaim_kernel_decisions_locked(false);
    }

    /// Run under the decision mutation lock before counting slots or rejecting a request.
    pub(super) fn reclaim_kernel_decisions_locked(&self, shutdown: bool) {
        let now = std::time::Instant::now();
        for (id, pending) in self.pending_kernel_decisions() {
            // The agent sweep re-arms handoffs from their safe metadata after restart.
            if shutdown && super::super::is_handoff_interaction_id(&id) {
                continue;
            }
            #[cfg(unix)]
            if shutdown && pending.waiting_tool_call.is_some() && crate::hot_reload::handing_over()
            {
                continue;
            }
            let backing_card = self.kernel_operation_card(&id, &pending, &|session_id| {
                self.session_store.get_session(session_id).ok()
            });
            let result = if backing_card.is_none() || !self.agent_interaction_is_live(&pending) {
                self.withdraw_agent_interaction_locked(&id, &pending)
            } else if shutdown || !pending.decision_still_waits(now) {
                self.settle_runtime_interaction_locked(
                    &pending.session_id,
                    &id,
                    Some(&pending),
                    Settlement::TimedOut,
                )
            } else {
                continue;
            };
            if let Err(error) = result {
                tracing::warn!(%error, "kernel decision withdrawal will be retried");
            }
        }
    }

    /// A kernel-operation decision or vault prompt persisted in a session
    /// outlives its responder when the kernel stops without its shutdown sweep.
    /// Nothing can answer it after a restart (an answer is "not pending"), yet
    /// every terminal keeps showing it and a decision's subject would block a
    /// retry, so it is dropped from the session. Hidden sessions are scanned
    /// too: decisions can be registered in them.
    fn remove_orphaned_kernel_operation_interactions(&self, shutdown: bool) {
        if !self.orphan_sweep_due(shutdown) {
            return;
        }
        let Ok(_mutation) = self.pending_interactions.mutation.lock() else {
            return;
        };
        let orphans = {
            let pending = self.pending_interactions.write();
            self.session_store
                .list_non_ended_sessions_including_hidden()
                .iter()
                .flat_map(|session| {
                    session
                        .active_interactions()
                        .iter()
                        .filter(|interaction| {
                            waits_in_memory(interaction)
                                && !pending.get(interaction.id()).is_some_and(|value| {
                                    value.session_id == session.id()
                                        && value.belongs_to(&self.session_store)
                                })
                        })
                        .map(|interaction| (session.id().to_owned(), interaction.id().to_owned()))
                        .collect::<Vec<_>>()
                })
                .take(32)
                .collect::<Vec<_>>()
        };
        for (session_id, interaction_id) in orphans {
            let activity_mutation = self.begin_managed_activity_mutation();
            let mut sessions = self.session_store.write();
            let Ok(session) = sessions.get_session(&session_id) else {
                continue;
            };
            let mut session = session.clone();
            let Some(interaction) = session.remove_active_interaction(&interaction_id) else {
                continue;
            };
            if self
                .publish_outside_interaction(
                    &session_id,
                    &interaction,
                    InteractionPhase::cancelled(),
                )
                .is_err()
            {
                crate::logging::error_with_fields(
                    "kernel.events",
                    "orphaned interaction withdrawal will be retried",
                    serde_json::json!({}),
                );
                continue;
            }
            sessions.restore_session(session);
            drop(sessions);
            activity_mutation.record();
            let _ = self.session_snapshot(&session_id);
            self.terminal_stream
                .notify_terminal_projection_change(&session_id);
            self.person_inbox_changes.record_change();
        }
    }

    /// At most one scan every 30 s per session store; the first is immediate.
    fn orphan_sweep_due(&self, shutdown: bool) -> bool {
        const INTERVAL_MS: u64 = 30_000;
        let now = crate::session::unix_epoch_ms();
        let identity = self.session_store.weak_identity();
        let Ok(mut sweeps) = self.pending_interactions.orphan_sweeps.lock() else {
            return false;
        };
        sweeps.retain(|(store, _)| store.strong_count() > 0);
        match sweeps
            .iter_mut()
            .find(|(store, _)| std::sync::Weak::ptr_eq(store, &identity))
        {
            Some((_, last)) if !shutdown && now.saturating_sub(*last) < INTERVAL_MS => false,
            Some((_, last)) => {
                *last = now;
                true
            }
            None => {
                sweeps.push((identity, now));
                true
            }
        }
    }
}

/// Answered only through a responder held by this kernel process: kernel
/// operation decisions and every vault prompt (`vault-unlock-…`,
/// `vault-manage-…`, `vault-passphrase-…`). Hand-offs are reconciled from their
/// durable records and handed-over waiting cards keep their live wait across
/// `SIGUSR2`, so neither is an orphan.
fn waits_in_memory(interaction: &crate::session::RuntimeInteraction) -> bool {
    if super::super::is_handoff_interaction_id(interaction.id()) {
        return false;
    }
    #[cfg(unix)]
    if crate::hot_reload::is_handed_over_interaction(interaction.id()) {
        return false;
    }
    interaction.kernel_operation_id().is_some() || interaction.id().starts_with("vault-")
}
