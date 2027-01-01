//! Only acknowledged Move backings survive a worker restart. They restore idle,
//! without a provider run, under the original lease expiry and caller identity.
use super::*;
use crate::agent::AgentInstance;
use crate::agent_move::{error as move_error, MoveBacking};

impl DaemonApp {
    pub fn create_agent_move_lease(
        &mut self,
        identity: &crate::agent_move::AgentMoveIdentity,
        metaagent: bool,
        caller: Option<LeaseCallerBinding>,
    ) -> Result<crate::execution_lease::ExecutionLease, DaemonError> {
        let mut target = self
            .agent_moves
            .target(&identity.operation_id)
            .ok_or_else(|| move_error("Prepare this Move target before acquiring its lease"))?;
        if target.capture.identity != *identity
            || target.retired
            || identity.target_kernel_id != self.config.daemon_id
        {
            return Err(move_error(
                "This Move target was cancelled or its generation changed; start a new Move",
            ));
        }
        if let Some(lease) = target
            .execution_lease_id
            .as_deref()
            .and_then(|id| self.execution_leases.get(id))
            .cloned()
        {
            if let Some(caller) = caller {
                RemoteLeaseRuntime::new(self)
                    .authorize_execution_lease_caller(&lease.id, &caller)?;
            }
            return Ok(lease);
        }
        if target.active {
            return Err(move_error("This Move already committed; recover its current execution binding instead of recreating an old lease"));
        }
        let mut runtime = RemoteLeaseRuntime::new(self);
        let lease = if let Some(caller) = caller {
            runtime.create_bound_execution_lease(
                &identity.home_kernel_id,
                &identity.home_session_id,
                &identity.home_agent_id,
                metaagent,
                &identity.owner_user_id,
                caller,
            )?
        } else {
            runtime.create_execution_lease(
                &identity.home_kernel_id,
                &identity.home_session_id,
                &identity.home_agent_id,
                metaagent,
                &identity.owner_user_id,
            )?
        };
        target.execution_lease_id = Some(lease.id.clone());
        if let Err(error) = self.agent_moves.save_target(target) {
            RemoteLeaseRuntime::new(self).destroy_execution_lease(&lease.id)?;
            return Err(error);
        }
        Ok(lease)
    }

    pub fn abort_agent_move_target(
        &mut self,
        identity: &crate::agent_move::AgentMoveIdentity,
    ) -> Result<(), DaemonError> {
        let Some(mut target) = self.agent_moves.target(&identity.operation_id) else {
            return Ok(());
        };
        if target.capture.identity != *identity {
            return Err(move_error("Move target generation changed"));
        }
        if target.active {
            return Err(move_error(
                "The target already activated this Move; finish the operation before returning",
            ));
        }
        // Tombstone this generation before retiring its lease. Delayed
        // creates stay refused even after a newer generation starts.
        target.retired = true;
        let lease_id = target.execution_lease_id.clone();
        self.agent_moves.save_target(target)?;
        if let Some(id) = lease_id.filter(|id| self.execution_leases.contains_key(id)) {
            RemoteLeaseRuntime::new(self).destroy_execution_lease(&id)?;
        }
        Ok(())
    }

    pub fn retain_agent_move_backing(
        &self,
        operation: &str,
        leased_agent_id: &str,
    ) -> Result<(), DaemonError> {
        let mut target = self
            .agent_moves
            .target(operation)
            .ok_or_else(|| move_error("Move target journal is missing"))?;
        let leased_agent = self
            .leased_agents
            .get(leased_agent_id)
            .cloned()
            .ok_or_else(|| move_error("Move backing agent is missing"))?;
        let lease = self
            .execution_leases
            .get(&leased_agent.lease_id)
            .cloned()
            .ok_or_else(|| move_error("Move backing lease is missing"))?;
        let session = self
            .sessions
            .get_session(&leased_agent.backing_session_id)?;
        let agent = self.agents.get_agent(&leased_agent.backing_agent_id)?;
        let attachment = self
            .attachments
            .get_attachment(&leased_agent.backing_attachment_id)?;
        if !target.ready
            || target.retired
            || target.backing_agent_id.as_deref() != Some(agent.id())
            || lease.home_kernel_id != target.capture.identity.home_kernel_id
            || lease.home_session_id != target.capture.identity.home_session_id
            || lease.home_agent_id != target.capture.identity.home_agent_id
            || lease.owner_user_id != agent.owner_user_id()
            || session.owner_user_id() != agent.owner_user_id()
            || attachment.owner_user_id() != agent.owner_user_id()
        {
            return Err(move_error(
                "Move backing does not match its readiness and ownership receipt",
            ));
        }
        target.backing = Some(MoveBacking {
            lease: lease.clone(),
            leased_agent,
            session,
            agent,
            attachment_owner_user_id: attachment.owner_user_id().into(),
            attachment,
            execution_caller: self.execution_lease_callers.get(&lease.id).cloned(),
            agent_caller: self.leased_agent_callers.get(leased_agent_id).cloned(),
        });
        self.agent_moves.save_target(target)
    }

    pub fn restore_agent_move_backings(&mut self) -> Result<(), DaemonError> {
        for target in self.agent_moves.targets() {
            if target.retired {
                continue;
            }
            self.restore_agent_move_target_state(target, true)?;
        }
        Ok(())
    }

    /// Reconciles a missing or expired worker lease record against a durable,
    /// committed Move backing whose retained workspace still exists on disk.
    /// Restores only the read-only hidden backing Room/Project/Agent state so
    /// Return-to-local can capture history and files without resurrecting an
    /// execution lease for new remote prompts or terminals.
    pub fn reconcile_move_source_backing(
        &mut self,
        identity: &crate::agent_move::AgentMoveIdentity,
        context: &crate::transport::relay_peer::RemoteSkillSyncContext,
        caller: Option<&LeaseCallerBinding>,
    ) -> Result<Option<crate::app::remote_lease::LeasedProjectEnvironmentSetupTarget>, DaemonError>
    {
        if context.home_kernel_id != identity.home_kernel_id
            || context.home_session_id != identity.home_session_id
            || context.home_agent_id != identity.home_agent_id
        {
            return Err(move_error("Move source does not match the home lease"));
        }
        let candidate = self.agent_moves.targets().into_iter().find(|target| {
            if !target.ready || !target.active || (target.retired && !target.lease_expired) {
                return false;
            }
            if target.capture.identity.target_kernel_id != self.config.daemon_id {
                return false;
            }
            let Some(backing) = target.backing.as_ref() else {
                return false;
            };
            backing.leased_agent.id == context.leased_agent_id
                && backing.lease.home_kernel_id == identity.home_kernel_id
                && backing.lease.home_session_id == identity.home_session_id
                && backing.lease.home_agent_id == identity.home_agent_id
                && backing.lease.owner_user_id == identity.owner_user_id
                && backing.lease.worker_kernel_id == self.config.daemon_id
                && backing.lease.machine_id == self.config.host_machine_id
        });
        let Some(target) = candidate else {
            return Ok(None);
        };
        let Some(backing) = target.backing.as_ref() else {
            return Ok(None);
        };
        if let Some(caller) = caller {
            if backing.agent_caller.as_ref() != Some(caller) {
                return Err(DaemonError::LeaseCallerUnauthorized {
                    resource_id: context.leased_agent_id.clone(),
                });
            }
        }
        let retained_workspace = backing
            .agent
            .worktree_id()
            .unwrap_or_else(|| backing.session.worktree_id());
        if !std::path::Path::new(retained_workspace).is_dir() {
            return Err(move_error(format!(
                "Worker kernel `{}` on machine `{}` has durable Move backing for leased agent `{}`, but its retained workspace directory `{}` is missing or unmounted. Restore or remount `{}` on machine `{}` before retrying Return; this agent's home binding and conversation history were left intact.",
                self.config.daemon_id,
                self.config.host_machine_id,
                context.leased_agent_id,
                retained_workspace,
                retained_workspace,
                self.config.host_machine_id,
            )));
        }
        self.restore_agent_move_target_state(target, false)
    }

    fn restore_agent_move_target_state(
        &mut self,
        target: crate::agent_move::MoveTarget,
        restore_leases: bool,
    ) -> Result<Option<crate::app::remote_lease::LeasedProjectEnvironmentSetupTarget>, DaemonError>
    {
        if let Some(mut project) = target.project.clone() {
            if let Some(event) = self
                .durable_state
                .load_subject_events_by_kind(project.id(), "project.updated", 1)?
                .into_iter()
                .last()
            {
                if let Some(value) = event.payload.get("project") {
                    let current: crate::session::RuntimeProject =
                        serde_json::from_value(value.clone())
                            .map_err(|_| move_error("Moved Project state is invalid"))?;
                    if current.id() != project.id()
                        || current.owner_user_id() != project.owner_user_id()
                    {
                        return Err(move_error("Moved Project ownership changed"));
                    }
                    project = current;
                }
            }
            self.sessions.restore_projects(vec![project]);
        }
        let Some(backing) = target.backing else {
            return Ok(None);
        };
        let identity = &target.capture.identity;
        if identity.target_kernel_id != self.config.daemon_id
            || target.backing_session_id.as_deref() != Some(backing.session.id())
            || target.backing_agent_id.as_deref() != Some(backing.agent.id())
            || backing.lease.worker_kernel_id != self.config.daemon_id
            || backing.lease.machine_id != self.config.host_machine_id
            || backing.lease.home_kernel_id != identity.home_kernel_id
            || backing.lease.home_session_id != identity.home_session_id
            || backing.lease.home_agent_id != identity.home_agent_id
            || backing.lease.owner_user_id != backing.session.owner_user_id()
            || backing.agent.owner_user_id() != backing.session.owner_user_id()
            || backing.attachment_owner_user_id != backing.session.owner_user_id()
            || !backing.session.is_hidden()
        {
            return Err(move_error("Durable Move backing identity is invalid; repair kernel state before admitting work"));
        }
        // Native acceptance/profile records are not session.updated checkpoints;
        // read their last state even when a later Room snapshot skipped this
        // deliberately hidden execution Room.
        let mut agent = backing.agent;
        let mut latest = None;
        for kind in ["agent.runtime_profile_updated", "agent.updated"] {
            if let Some(event) = self
                .durable_state
                .load_subject_events_by_kind(agent.id(), kind, 1)?
                .into_iter()
                .last()
            {
                if latest.as_ref().is_none_or(
                    |previous: &crate::durable_state::DurableStateEvent| {
                        event.sequence > previous.sequence
                    },
                ) {
                    latest = Some(event);
                }
            }
        }
        if let Some(event) = latest {
            if let Some(value) = event.payload.get("agent") {
                let restored: AgentInstance = serde_json::from_value(value.clone())
                    .map_err(|_| move_error("Moved native identity record is invalid"))?;
                if restored.id() != agent.id()
                    || restored.session_id() != backing.session.id()
                    || restored.owner_user_id() != backing.session.owner_user_id()
                {
                    return Err(move_error("Moved native identity record changed ownership"));
                }
                agent = restored;
            }
        }
        if backing.lease.works_for_a_guest {
            agent.set_works_for_a_guest(true);
        }
        agent.set_state(crate::agent::AgentState::Idle);
        agent.set_processing(false);
        let backing_agent_id = agent.id().to_string();
        let workspace_id = agent
            .workspace_id()
            .unwrap_or_else(|| backing.session.workspace_id())
            .to_string();
        let session = self.sessions.restore_ephemeral_session(backing.session)?;
        let backing_session_id = session.id().to_string();
        self.prompt_state_owner.restore_session_state(&session);
        self.agents.restore_agent(agent);
        if self
            .attachments
            .get_attachment(backing.attachment.id())
            .is_err()
        {
            let attachment = crate::attachment::RuntimeAttachment::new(
                backing.attachment.id(),
                session.id(),
                backing.attachment.client_id(),
                backing.attachment.capability_level(),
                &backing.attachment_owner_user_id,
            );
            self.attachments
                .restore_attachment(&mut self.sessions.write(), attachment)?;
        }
        let resolved = crate::app::remote_lease::LeasedProjectEnvironmentSetupTarget {
            owner_user_id: backing.lease.owner_user_id.clone(),
            home_session_id: backing.lease.home_session_id.clone(),
            home_agent_id: backing.lease.home_agent_id.clone(),
            backing_session_id,
            backing_agent_id,
            workspace_id,
        };
        if restore_leases {
            if let Some(caller) = backing.execution_caller {
                self.execution_lease_callers
                    .insert(backing.lease.id.clone(), caller);
            }
            if let Some(caller) = backing.agent_caller {
                self.leased_agent_callers
                    .insert(backing.leased_agent.id.clone(), caller);
            }
            self.execution_leases
                .insert(backing.lease.id.clone(), backing.lease);
            self.leased_agents
                .insert(backing.leased_agent.id.clone(), backing.leased_agent);
        }
        Ok(Some(resolved))
    }

    pub fn cleanup_reconciled_move_source_backing(
        &mut self,
        backing_session_id: &str,
        backing_agent_id: &str,
    ) {
        let still_leased = self
            .leased_agents
            .values()
            .any(|agent| agent.backing_session_id == backing_session_id);
        if still_leased || !self.sessions.is_ephemeral_session(backing_session_id) {
            return;
        }
        let attachment_ids = self
            .sessions
            .get_session(backing_session_id)
            .map(|session| session.attachment_ids().iter().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        {
            let mut sessions = self.sessions.write();
            for attachment_id in attachment_ids {
                let _ = self.attachments.detach(&mut sessions, &attachment_id);
            }
            let _ = self.agents.destroy_agent(backing_agent_id, &mut sessions);
        }
        let _ = self.sessions.end_session(backing_session_id);
        let _ = self.sessions.delete_session(backing_session_id);
    }
}
