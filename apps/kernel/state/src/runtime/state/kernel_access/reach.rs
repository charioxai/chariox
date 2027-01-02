// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Reach: the kernel owner's agents act with the owner's authority on the owner's rooms and
//! kernels (row 405). The identity is the agent's own live provider run, never a token the
//! agent holds. Payments and secrets go through the person; those requests are refused to
//! agents on every path.
use super::super::outside_events::is_outside_event_request;
use super::super::sudo::sudo_request_forbidden;
use super::policy::restricted_request;
use super::*;

/// A reach caller's id: this prefix plus its provider run id (or `job:<exec_id>` for
/// a locally opened owner Room background job).
pub use chariox_kernel_base::boundary_constants::REACH_PREFIX;
pub const JOB_REACH_PREFIX: &str = "job:";

/// The kernel owner's own gateway grant, for what a person asks their kernel to do on
/// another kernel without an access grant: this prefix plus the owner's user id.
pub const OWNER_GRANT_PREFIX: &str = "owner:";

#[derive(Clone, Debug)]
pub struct ReachCaller {
    pub id: String,
    pub run_id: String,
    pub agent_id: String,
    pub owner_user_id: String,
    /// What the target's audit and paired-clients list call the agent.
    pub harness: String,
}

impl ReachCaller {
    /// The gateway origin this agent forwards under.
    pub fn origin(&self) -> crate::runtime::kernel_gateway::Origin {
        crate::runtime::kernel_gateway::Origin {
            grant_id: self.id.clone(),
            harness: self.harness.clone(),
            background_work: None,
        }
    }
}

/// What a request needs from a reach caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReachNeed {
    /// The owner's authority: an owner's agent does this readily, with no card, passkey or
    /// /sudo, on any of the owner's kernels (row 405).
    Owner,
    /// Owner-only: no agent gets it, with or without /sudo.
    HumanOnly,
    /// Excluded for agents even inside a /sudo window.
    Excluded,
}

/// An owner's agent has the owner's authority on every kernel of the owner. Only payments and
/// secrets go through the person; everything else is the default.
pub fn reach_need(request: &LocalDaemonRequest) -> ReachNeed {
    if restricted_request(request) {
        return ReachNeed::HumanOnly;
    }
    // Following other agents and answering the routine decision of another room are part of
    // driving it; the person's own cards stay theirs (`answers_a_person_only_card`).
    // Row 484: initiating provider sign-in (or feeding an API-key login a Vault entry by opaque
    // handle) never hands a secret to the model; interactive sign-in stays with the person and
    // Vault fills mask the login screen. Raw stdin and credential import variants stay excluded.
    if is_outside_event_request(request)
        || matches!(
            request,
            LocalDaemonRequest::RespondToInteraction(_)
                | LocalDaemonRequest::StartProviderLogin(_)
                | LocalDaemonRequest::StartSliceProviderLogin(_)
                | LocalDaemonRequest::SendProviderLoginVaultEntry(_)
                | LocalDaemonRequest::ExportDebugBundle(_)
        )
    {
        return ReachNeed::Owner;
    }
    if matches!(request, LocalDaemonRequest::ImportSliceProviderAuth(_)) {
        return ReachNeed::Owner;
    }
    if sudo_request_forbidden(request) {
        return ReachNeed::Excluded;
    }
    ReachNeed::Owner
}

impl KernelRuntimeState {
    /// The live caller of a `reach:<run>` or `reach:job:<exec>` id, for the gateway and
    /// the control plane.
    pub fn reach_for_id(&self, id: &str) -> Option<ReachCaller> {
        let rest = id.strip_prefix(REACH_PREFIX)?;
        if let Some(exec_id) = rest.strip_prefix(JOB_REACH_PREFIX) {
            return self.reach_caller_for_owner_job(exec_id).ok();
        }
        self.reach_for_run(rest, true).ok()
    }

    /// The live reach caller of a locally opened owner Room background job (`exec_id`),
    /// or why it cannot act through the gateway. Placed jobs and non-owner jobs stay
    /// confined to their own Room.
    pub fn reach_caller_for_owner_job(&self, exec_id: &str) -> Result<ReachCaller, DaemonError> {
        let revocation_key = format!("{JOB_REACH_PREFIX}{exec_id}");
        if self
            .owned
            .kernel_access
            .lock()
            .expect("access state poisoned")
            .revoked_reach_runs
            .contains(&revocation_key)
        {
            return Err(reach_error(
                "reach revoked: the owner ended this job's gateway access",
            ));
        }
        let job = self
            .running_job(exec_id)
            .ok_or_else(|| reach_error("this job has ended"))?;
        if !job.owner_gateway_reach || !self.is_gateway_owner(&job.owner_user_id) {
            return Err(reach_error(
                "This agent CLI credential is scoped to its own Room.",
            ));
        }
        let agent_id = self
            .job_room_agent(&job.session_id)
            .ok_or_else(|| reach_error("this job's room is unavailable"))?;
        let room = self
            .owned
            .session_store
            .get_session(&job.session_id)
            .ok()
            .map(|session| session.alias().unwrap_or_else(|| session.id()).to_owned())
            .unwrap_or_else(|| job.session_id.clone());
        Ok(ReachCaller {
            id: format!("{REACH_PREFIX}{revocation_key}"),
            run_id: revocation_key,
            agent_id,
            owner_user_id: job.owner_user_id,
            harness: format!("{room}/job (Chariox job)"),
        })
    }

    /// The live reach caller of `run_id`, or why the run cannot act for the owner.
    pub fn reach_caller_for_run(&self, run_id: &str) -> Result<ReachCaller, DaemonError> {
        self.reach_for_run(run_id, true)
    }

    fn reach_for_run(&self, run_id: &str, live: bool) -> Result<ReachCaller, DaemonError> {
        if self
            .owned
            .kernel_access
            .lock()
            .expect("access state poisoned")
            .revoked_reach_runs
            .contains(run_id)
        {
            return Err(reach_error(
                "reach revoked: the owner ended this run's gateway access",
            ));
        }
        // A leased agent's run lives on its worker; at home it is the agent's current worker run.
        // A call that another account's worker forwards never resolves to the owner's authority:
        // that worker could forge it (review of the L15 squash, P1).
        if let Some(agent) = self.leased_agent_for_projected_run(run_id) {
            if self.relay_peer_authority.is_some() && !self.forwarded_peer_is_owners_kernel() {
                return Err(reach_error(
                    "only the owner's own workers act with the owner's authority",
                ));
            }
            return self.reach_caller(run_id, &agent);
        }
        let (run, unclaimed) = match self.owned.provider_store.get_run(run_id) {
            Ok(run) => (run, false),
            Err(_) => {
                #[cfg(unix)]
                if let Some(run) = crate::hot_reload::unclaimed_run(run_id) {
                    (run, true)
                } else {
                    return Err(reach_error("this provider run has ended"));
                }
                #[cfg(not(unix))]
                return Err(reach_error("this provider run has ended"));
            }
        };
        let agent_id = run
            .agent_instance_id()
            .ok_or_else(|| reach_error("this provider run has no agent"))?;
        let current = run.state() == crate::provider::ProviderRunState::Running
            && match self
                .owned
                .provider_store
                .get_run_for_agent(run.session_id(), agent_id)
            {
                Some(current) => current.id() == run_id,
                None => unclaimed,
            };
        if live && !current {
            return Err(reach_error("this provider run has ended"));
        }
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        if agent.remote_execution().is_some() {
            return Err(reach_error(
                "only agents of this kernel's owner reach other rooms and kernels",
            ));
        }
        self.reach_caller(run_id, &agent)
    }

    fn reach_caller(
        &self,
        run_id: &str,
        agent: &crate::agent::AgentInstance,
    ) -> Result<ReachCaller, DaemonError> {
        let agent_id = agent.id();
        let owner = agent.owner_user_id();
        let daemon_id = self.owned.config_projection.snapshot().daemon_id;
        if agent.archived()
            || !self
                .owned
                .config_projection
                .is_kernel_owner(&daemon_id, owner)
        {
            return Err(reach_error(
                "only agents of this kernel's owner reach other rooms and kernels",
            ));
        }
        Ok(ReachCaller {
            id: format!("{REACH_PREFIX}{run_id}"),
            run_id: run_id.to_owned(),
            agent_id: agent_id.to_owned(),
            owner_user_id: owner.to_owned(),
            harness: self
                .agent_harness_name(agent.session_id(), agent_id)
                .ok_or_else(|| reach_error("this agent's room is unavailable"))?,
        })
    }

    /// A gateway revoke ends existing reach identities, not the agents' work in their rooms.
    /// Runs belong to this kernel process; a later provider run has a new identity.
    pub fn revoke_reach_access(&self, owner: Option<&str>, id: Option<&str>) -> usize {
        let runs = self.owned.provider_store.list_runs();
        let mut active: std::collections::HashSet<_> = runs
            .iter()
            .filter(|run| run.state() != crate::provider::ProviderRunState::Ended)
            .map(|run| run.id().to_owned())
            .collect();
        let job_ids = self.owned.room_execs.running_owner_reach_job_ids();
        for exec_id in &job_ids {
            active.insert(format!("{JOB_REACH_PREFIX}{exec_id}"));
        }
        let mut callers: Vec<_> = runs
            .iter()
            .filter(|run| active.contains(run.id()))
            .filter_map(|run| self.reach_for_run(run.id(), false).ok())
            .filter(|caller| {
                id.is_none_or(|id| id == caller.id)
                    && owner.is_none_or(|owner| self.access_owned_by(owner, &caller.owner_user_id))
            })
            .collect();
        for exec_id in &job_ids {
            if let Ok(caller) = self.reach_caller_for_owner_job(exec_id) {
                if id.is_none_or(|id| id == caller.id)
                    && owner.is_none_or(|owner| self.access_owned_by(owner, &caller.owner_user_id))
                {
                    callers.push(caller);
                }
            }
        }
        let mut access = self
            .owned
            .kernel_access
            .lock()
            .expect("access state poisoned");
        access.revoked_reach_runs.retain(|run| active.contains(run));
        let mut removed_jobs = Vec::new();
        let mut count = 0;
        for caller in callers {
            if let Some(jobs) = access.reach_covered_jobs.remove(&caller.run_id) {
                access.remember_ended_jobs(&jobs, Refusal::EndedRevoked);
                removed_jobs.extend(jobs);
            }
            count += usize::from(access.revoked_reach_runs.insert(caller.run_id));
        }
        if count > 0 {
            access.grant_ended.notify_waiters();
        }
        drop(access);
        super::job_cover::remove_job_files(&removed_jobs);
        count
    }

    /// Handed to the next program of a hot reload, whose adopted runs keep their ids.
    pub fn hand_over_reach_revocations(&self) {
        let revoked = self
            .owned
            .kernel_access
            .lock()
            .expect("access state poisoned")
            .revoked_reach_runs
            .clone();
        crate::hot_reload::hand_over_revoked_reach_runs(revoked);
    }

    /// The Room session `agent_id` belongs to, if still present.
    /// Whether the reach caller `grant_id` is one of the owner's assistants, by this kernel's own
    /// record: what a forwarded request's `OnBehalfOf.assistant` vouches for (row 1176).
    pub fn reach_is_assistant(&self, grant_id: &str) -> bool {
        self.owner_assistant(grant_id).is_some()
    }

    pub(crate) fn owner_assistant(
        &self,
        id: &str,
    ) -> Option<(ReachCaller, crate::agent::AgentInstance)> {
        let reach = self.reach_for_id(id)?;
        let agent = self.owned.agent_store.get_agent(&reach.agent_id).ok()?;
        self.is_assistant_for_owner(&agent)
            .then_some((reach, agent))
    }

    pub(crate) fn is_owner_assistant_agent(&self, agent: &crate::agent::AgentInstance) -> bool {
        !agent.is_sub_agent()
            && self
                .owned
                .session_store
                .get_session(agent.session_id())
                .is_ok_and(|session| {
                    session.assistant().is_some()
                        && self.acts_for_kernel_owner(session.owner_user_id())
                })
    }

    pub(crate) fn is_assistant_for_owner(&self, agent: &crate::agent::AgentInstance) -> bool {
        self.is_owner_assistant_agent(agent)
            && self
                .owned
                .session_store
                .get_session(agent.session_id())
                .is_ok_and(|session| !self.sends_for_a_guest(&session, agent))
    }

    /// Makes `command` act as the owner's agent `reach`, whichever way the agent sent it: its
    /// `chariox_kernel_request` tool, or the `chariox` CLI in its shell (over the Unix socket or
    /// with its run's CLI credential). One caller, so one rule judges them all: the reach refusal
    /// list (checked before), then Room admission for the agent's own spawns, agent changes and
    /// workflows. An assistant's commands are the person's own, and so is what an agent does beyond
    /// its Room in the owner's place (row 2823).
    pub fn act_as_owner_agent(
        &self,
        reach: &ReachCaller,
        command: &mut crate::runtime::command::KernelCommand,
        request: &LocalDaemonRequest,
    ) {
        if matches!(
            request,
            LocalDaemonRequest::StartProviderLogin(_)
                | LocalDaemonRequest::SendProviderLoginVaultEntry(_)
        ) {
            command.session_id = self.reach_agent_session_id(&reach.agent_id);
            command.agent_id = Some(reach.agent_id.clone());
        }
        let background_work = command.caller.background_work.take();
        command.caller = crate::runtime::command::KernelCaller::for_source(
            &crate::runtime::command::KernelCommandSource::LocalIpc,
        )
        .with_connection_class(crate::local::KernelConnectionClass::KernelAgent);
        command.provider_run_id = Some(reach.run_id.clone());
        command.caller.caller_id = reach.id.clone();
        command.caller.background_work = background_work;
        command.caller.user_id = Some(reach.owner_user_id.clone());
        // MP-08/MP-10/MP-11: an agent's spawns and workflows stay its own (spawn parent,
        // child_finished, the workflow's controlling agent). An assistant acts as the person
        // (row 1162): its commands carry no agent of their own, as the owner's client's do not.
        // Neither does so on a guest's words.
        let assistant = || {
            self.owned
                .agent_store
                .get_agent(&reach.agent_id)
                .is_ok_and(|agent| self.owned.is_assistant_agent(&agent))
        };
        let own_work = command.command_type.starts_with("agent.")
            || matches!(request, LocalDaemonRequest::SpawnAgents(_))
            || crate::runtime::workflow_actor::is_workflow_command(request);
        let for_the_owner = || {
            !self.is_work_for_a_guest(command.caller.background_work.as_deref())
                && self.reach_acts_in_the_owners_place(&reach.id)
                && (assistant() || self.reaches_beyond_its_room(&reach.agent_id, request))
        };
        if own_work && !for_the_owner() {
            command.caller.caller_kind = crate::runtime::command::KernelCallerKind::Metaagent;
            command.caller.metaagent_id = Some(reach.agent_id.clone());
        }
    }

    pub fn reach_agent_session_id(&self, agent_id: &str) -> Option<String> {
        self.owned
            .agent_store
            .get_agent(agent_id)
            .ok()
            .map(|agent| agent.session_id().to_owned())
    }

    /// `<room>/<agent> (Chariox agent)`: how another kernel's audit and paired
    /// clients name an agent of this kernel.
    pub fn agent_harness_name(&self, session_id: &str, agent_id: &str) -> Option<String> {
        let session = self.owned.session_store.get_session(session_id).ok()?;
        let agent = self.owned.agent_store.get_agent(agent_id).ok()?;
        let room = session.alias().unwrap_or_else(|| session.id());
        let name = agent.alias().unwrap_or_else(|| agent.agent_ref());
        Some(format!("{room}/{name} (Chariox agent)"))
    }

    /// What the person calls the agent behind `caller`: "Room/agent" for one of theirs, as its own
    /// machine names it when it acts from another one, else the program that was let in.
    pub fn agent_named(&self, caller: &crate::runtime::command::KernelCaller) -> Option<String> {
        let name = if let Some(reach) = self.reach_for_id(&caller.caller_id) {
            reach.harness
        } else if let Some(grant) = self.access_grant_summary(&caller.caller_id) {
            grant.holder_harness?
        } else if caller.connection_class
            == Some(crate::local::KernelConnectionClass::ExternalAgent)
        {
            caller.caller_id.clone()
        } else {
            let agent = self
                .owned
                .agent_store
                .get_agent(caller.metaagent_id.as_deref()?)
                .ok()?;
            self.agent_harness_name(agent.session_id(), agent.id())?
        };
        let name = name.trim_end_matches(" (Chariox agent)").trim();
        (!name.is_empty()).then(|| name.to_owned())
    }

    /// Who owns an event inbox: the access grant or the live reach caller that subscribed.
    pub fn event_source_owner(&self, id: &str) -> Option<String> {
        if id.starts_with(REACH_PREFIX) {
            return Some(self.reach_for_id(id)?.owner_user_id);
        }
        Some(self.access_grant_summary(id)?.owner_user_id)
    }

    /// Whether the grant or reach run an inbox belongs to still lives; an ended one ends its subscription.
    pub fn event_source_alive(&self, id: &str) -> bool {
        self.event_source_owner(id).is_some()
    }

    /// Ends the subscriptions of reach runs that are gone, so a finished agent leaves no inbox filling up.
    pub fn end_dead_reach_subscriptions(&self) -> Result<(), DaemonError> {
        use crate::durable_state::agent_lifecycle::outside::Mutation;
        let store = self.outside_store();
        for part in store.outside_parts()? {
            if part.home
                && part.ended.is_none()
                && part.id.starts_with(REACH_PREFIX)
                && !self.event_source_alive(&part.id)
            {
                store.outside_mutate(Mutation::Unsubscribe {
                    id: part.id,
                    targets: Vec::new(),
                    all: true,
                    reason: "run_ended".into(),
                })?;
            }
        }
        Ok(())
    }
}

fn reach_error(message: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "agent reach",
        message: message.into(),
    }
}

#[cfg(test)]
mod kernel_restart_tests {
    use super::*;

    // Row 551: parity with the owner. A restart needs neither a /sudo window nor a card for an agent that may reach the kernel.
    #[test]
    fn a_restart_of_a_kernel_needs_no_sudo_window() {
        let request = LocalDaemonRequest::RestartKernel(crate::local::RestartKernelRequest {});
        assert_eq!(reach_need(&request), ReachNeed::Owner);
    }
}
