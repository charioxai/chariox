//! Queue admission reuses SessionService's selector and the existing writer.
//! The claim is a bounded marker, not a held coordinator mutex: provisioning and
//! provider preparation run after the short transition/session guards release.
use super::*;
use crate::durable_state::workflow_dispatch_intents::WorkflowDispatchIntent;
use crate::session::{WorkflowQueueRun, WorkflowRunStatus};

#[derive(Clone, Default)]
pub(super) struct WorkflowEntryClaims(Arc<std::sync::Mutex<BTreeSet<(String, String)>>>);
pub(super) struct WorkflowEntryClaim {
    claims: WorkflowEntryClaims,
    key: (String, String),
}
impl WorkflowEntryClaims {
    pub(super) fn try_claim(&self, session: &str, run: &str) -> Option<WorkflowEntryClaim> {
        let mut claims = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = (session.to_owned(), run.to_owned());
        if claims.len() >= 64 || !claims.insert(key.clone()) {
            return None;
        }
        Some(WorkflowEntryClaim {
            claims: self.clone(),
            key,
        })
    }
}
impl Drop for WorkflowEntryClaim {
    fn drop(&mut self) {
        self.claims
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.key);
    }
}

impl KernelRuntimeOwnedState {
    /// Expire only an unsubmitted entry. Submitted prompts belong to normal
    /// prompt recovery, even if their original notification deadline has passed.
    pub(super) fn workflow_expire_pending_entry(
        &self,
        session: &str,
        run: &str,
    ) -> Result<bool, DaemonError> {
        let expired = self
            .durable_state_store
            .with_workflow_runtime_transition_lock(|| {
                let Some(intent) = self.workflow_entry_intent(session, run)? else {
                    return Ok(None);
                };
                if intent.submitted
                    || !intent
                        .queued_prompt
                        .notification_expired_at(crate::session::unix_epoch_ms())
                {
                    return Ok(None);
                }
                let mut sessions = self.session_store.write();
                let before = sessions.get_session(session)?;
                if sessions
                    .resolve_workflow_run_ref(session, run)?
                    .status()
                    .is_terminal()
                {
                    return Ok(Some(None));
                }
                sessions.cancel_workflow_run(session, run)?;
                let after = sessions.get_session(session)?;
                if let Err(error) = self
                    .durable_state_store
                    .persist_workflow_runtime_transition(&after, "notification_ready_entry_expired")
                {
                    sessions.restore_session(before);
                    return Err(error);
                }
                Ok(Some(Some((after, intent.node_id))))
            })?;
        let Some(committed) = expired else {
            return Ok(false);
        };
        // Run prompt-queue cleanup and projection mirroring after releasing
        // workflow_runtime_transition_lock to preserve lock ordering with
        // managed_activity_mutation_lock.
        if let Some((after, node_id)) = committed {
            let removed = self
                .prompt_state_owner
                .remove_queued_prompts_by_workflow_run(&after, run);
            if !removed.is_empty() {
                self.release_unsent_agent_events(session, &removed);
                let mut agent_ids = removed
                    .iter()
                    .map(|prompt| prompt.target_agent_id().to_string())
                    .collect::<Vec<_>>();
                agent_ids.sort();
                agent_ids.dedup();
                for agent_id in agent_ids {
                    let _ = self.mirror_prompt_owner_agent_state(session, &agent_id);
                }
            }
            self.release_workflow_node_workspace_claim(session, run, &node_id);
            self.record_notice(
                session,
                None,
                self.attachment_store.list_session_attachment_ids(session),
                format!("Notification for workflow run `{run}` expired before entry submission."),
            );
        }
        Ok(true)
    }

    /// Workspace release retries use the identical claimed entry path. None
    /// means this is a downstream node (or legacy run) without an entry intent.
    pub(super) fn workflow_retry_durable_entry(
        &self,
        session: &str,
        run_id: &str,
        node_id: &str,
    ) -> Result<Option<WorkflowPromptDispatches>, DaemonError> {
        let Some(intent) = self.workflow_entry_intent(session, run_id)? else {
            return Ok(None);
        };
        if intent.node_id != node_id {
            return Ok(None);
        }
        if self.workflow_expire_pending_entry(session, run_id)? {
            return Ok(Some(WorkflowPromptDispatches::default()));
        }
        if intent.submitted {
            return Ok(Some(WorkflowPromptDispatches::default()));
        }
        let Some(_claim) = self.workflow_entry_claims.try_claim(session, run_id) else {
            return Ok(Some(WorkflowPromptDispatches::default()));
        };
        let (run, workflow, endpoint) = {
            let sessions = self.session_store.read();
            let run = sessions.resolve_workflow_run_ref(session, run_id)?;
            if run.status().is_terminal() || run.status() == WorkflowRunStatus::Paused {
                return Ok(Some(WorkflowPromptDispatches::default()));
            }
            let workflow = sessions.resolve_workflow_ref(session, run.workflow_id())?;
            let endpoint = sessions.resolve_workflow_endpoint_ref(
                session,
                run.workflow_id(),
                run.endpoint_id(),
            )?;
            (run, workflow, endpoint)
        };
        let mut dispatches = WorkflowPromptDispatches::default();
        let (_, admitted) = self.workflow_schedule_queued_prompt_run(
            session,
            intent.queued_prompt,
            run,
            workflow,
            endpoint,
            &mut dispatches,
        )?;
        dispatches.extend(admitted);
        Ok(Some(dispatches))
    }

    pub(super) fn workflow_pending_entry(
        &self,
        session: &str,
    ) -> Result<Option<WorkflowDispatchIntent>, DaemonError> {
        self.durable_state_store.require_writer_healthy()?;
        self.durable_state_store
            .pending_workflow_dispatch_intent(&self.config_projection.snapshot().daemon_id, session)
    }

    pub(super) fn workflow_entry_intent(
        &self,
        session: &str,
        run: &str,
    ) -> Result<Option<WorkflowDispatchIntent>, DaemonError> {
        self.durable_state_store.require_writer_healthy()?;
        self.durable_state_store.workflow_dispatch_intent(
            &self.config_projection.snapshot().daemon_id,
            session,
            run,
        )
    }

    /// Recover the exact Ready run before selecting any new queue item. A crash
    /// cannot make a Delivered App receipt hide an unsubmitted workflow entry.
    pub(super) fn workflow_recover_pending_entry(
        &self,
        session: &str,
    ) -> Result<Option<WorkflowQueueRun>, DaemonError> {
        let Some(intent) = self.workflow_pending_entry(session)? else {
            return Ok(None);
        };
        // Asked before the deadline: an entry that ended here and expired since
        // still has its end to save.
        let ended = self
            .session_store
            .read()
            .resolve_workflow_run_ref(session, &intent.run_id)?
            .status()
            .is_terminal();
        if ended {
            // The run ended here, but the store refused that save. Save it now.
            self.persist_workflow_runtime_session(session, "workflow_entry_ended")?;
            return Ok(None);
        }
        if self.workflow_expire_pending_entry(session, &intent.run_id)? {
            return Ok(None);
        }
        let sessions = self.session_store.read();
        let run = sessions.resolve_workflow_run_ref(session, &intent.run_id)?;
        if run.status() == WorkflowRunStatus::Paused || run.status().is_terminal() {
            return Ok(None);
        }
        let node = run
            .node_runs()
            .iter()
            .find(|node| node.id() == intent.node_id)
            .ok_or_else(entry_conflict)?;
        if node.id() != intent.node_id
            || node.agent_id() != intent.agent_id
            || run.queue_item_id() != Some(intent.queued_prompt.id())
            || run.workflow_id() != intent.queued_prompt.workflow_id()
            || run.endpoint_id() != intent.queued_prompt.endpoint_id()
        {
            return Err(entry_conflict());
        }
        let workflow = sessions.resolve_workflow_ref(session, run.workflow_id())?;
        let endpoint = sessions.resolve_workflow_endpoint_ref(
            session,
            run.workflow_id(),
            run.endpoint_id(),
        )?;
        Ok(Some((intent.queued_prompt, run, workflow, endpoint)))
    }

    /// Blocking queue admission. Only the short existing transition
    /// mutex and SessionService guard span the durable queue/run transaction.
    pub(super) fn workflow_dequeue_durably(
        &self,
        session: &str,
    ) -> Result<Option<WorkflowQueueRun>, DaemonError> {
        self.durable_state_store.require_writer_healthy()?;
        let activity_mutation = self.begin_managed_activity_mutation();
        let admitted = self
            .durable_state_store
            .with_workflow_runtime_transition_lock(|| {
                let mut sessions = self.session_store.write();
                let before = sessions.get_session(session)?;
                if before.workflow_queued_prompts().is_empty() {
                    return Ok(None);
                }
                // Existing manual/watchdog callers may have just enqueued in memory.
                // Make their accepted queue durable before preparing the CAS snapshot.
                self.durable_state_store
                    .persist_workflow_runtime_transition(&before, "workflow_queue_admitted")?;
                let prepared = Arc::new(sessions.prepare_durable_workflow_queue_run(session)?);
                // Only held or disabled work remains: nothing to start and no
                // state change, so no queue-start commit (or event) is written.
                if prepared.next().is_none() && prepared.after() == prepared.before() {
                    return Ok(None);
                }
                self.durable_state_store
                    .commit_workflow_queue_start(prepared.clone())
                    .map_err(|error| match &error {
                        crate::durable_state::workflow_queue_start::WorkflowQueueStartError::Database(
                            db_error,
                        ) if crate::durable_state::storage_full::is_storage_full(db_error) => {
                            crate::durable_state::storage_full::storage_full_error(
                                "workflow durable queue start",
                                &db_error.to_string(),
                                crate::durable_state::storage_full::volume_label(Some(
                                    self.durable_state_store.path(),
                                )),
                            )
                        }
                        _ => DaemonError::LocalTransport {
                            operation: "workflow durable queue start",
                            message: error.to_string(),
                        },
                    })?;
                sessions.restore_session(prepared.after().clone());
                Ok(prepared.next().cloned())
            })?;
        if admitted.is_some() {
            activity_mutation.record();
            // Publication follows durable admission and activity capture.
            self.session_snapshot(session)?;
        }
        Ok(admitted)
    }

    /// A save of an entry's end or wait failed. The kernel stops saving only when
    /// that save may have been kept all the same. A refused one kept nothing: the
    /// entry stays as it was stored, and the next pass over the Room saves it again.
    pub(super) fn workflow_entry_not_saved(&self, session: &str, run: &str, error: &DaemonError) {
        if crate::durable_state::durable_write_outcome_unknown(error) {
            let _ = self.durable_state_store.fence_writer();
            return;
        }
        crate::logging::warn_with_fields(
            "daemon.workflow_queue",
            "a workflow run's end or wait was not saved; the next pass saves it again",
            serde_json::json!({"session_id": session, "workflow_run_id": run, "error": error.to_string()}),
        );
    }

    /// Before admission the exact Ready intent remains retryable. Once the
    /// prompt-state event commits, existing prompt recovery owns it; a later
    /// scheduling failure requires a fenced restart, never a second entry. Not so
    /// when the Room ended meanwhile: the store settled the run with the Room, so
    /// the outcome is known and nothing is left to recover.
    pub(super) fn workflow_preserve_entry_after_failure(&self, session: &str, run: &str) -> bool {
        match self.workflow_entry_intent(session, run) {
            Ok(Some(intent)) => {
                if intent.submitted && !self.workflow_run_ended_with_its_room(session, run) {
                    let _ = self.durable_state_store.fence_writer();
                } else {
                    self.release_workflow_node_workspace_claim(session, run, &intent.node_id);
                }
                true
            }
            Ok(None) => false,
            Err(_) => {
                if !self.workflow_run_ended_with_its_room(session, run) {
                    let _ = self.durable_state_store.fence_writer();
                }
                true
            }
        }
    }

    /// The store decides, not memory: the end is stored before the Room leaves
    /// memory. A store that cannot answer leaves the outcome unknown.
    fn workflow_run_ended_with_its_room(&self, session: &str, run: &str) -> bool {
        self.durable_state_store
            .run_ended_with_its_room(&self.config_projection.snapshot().daemon_id, session, run)
            .unwrap_or(false)
    }
}
fn entry_conflict() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "recover durable workflow entry",
        message: "workflow entry no longer matches its durable run".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn claims_are_bounded_shared_and_released_without_holding_mutex() {
        let claims = WorkflowEntryClaims::default();
        let same = claims.clone();
        let held: Vec<_> = (0..64)
            .map(|n| claims.try_claim("session", &n.to_string()).unwrap())
            .collect();
        assert!(same.try_claim("session", "0").is_none());
        assert!(same.try_claim("other", "overflow").is_none());
        drop(held);
        assert!(same.try_claim("session", "0").is_some());
    }
}
