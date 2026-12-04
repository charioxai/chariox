//! Shell callers use OS ancestry, never process-group/session membership.
use super::*;
use crate::runtime::kernel_access::process::{ancestry, ProcessIdentity};

impl KernelRuntimeState {
    pub(crate) fn sudo_for_peer(
        &self,
        peer: &ProcessIdentity,
    ) -> Result<KernelSudoTurn, DaemonError> {
        let chain = ancestry(peer).map_err(|_| error("provider process identity changed"))?;
        self.sudo_for_chain(&chain)
    }

    /// Row 405: a process the owner's agent runs (its provider's OS descendants) acts as
    /// that agent, with the owner's authority and no /sudo window.
    pub(crate) fn reach_for_peer(
        &self,
        peer: &ProcessIdentity,
    ) -> Result<super::super::reach::ReachCaller, DaemonError> {
        let chain = ancestry(peer).map_err(|_| error("provider process identity changed"))?;
        let (_, run_id) = self.tracked_provider_run(&chain)?;
        self.reach_caller_for_run(&run_id)
    }

    /// Whether the reach identity `id` still serves a connection from `peer`.
    pub(crate) fn reach_peer_live(&self, id: &str, peer: &ProcessIdentity) -> bool {
        !peer.gone() && self.reach_for_peer(peer).is_ok_and(|reach| reach.id == id)
    }

    /// The run of the nearest tracked provider process of `chain`, and where that process sits in
    /// the chain. The nearest launched provider is the boundary; shared servers fail closed.
    fn tracked_provider_run(
        &self,
        chain: &[ProcessIdentity],
    ) -> Result<(usize, String), DaemonError> {
        let mut roots = self
            .owned
            .provider_process_tracking
            .read()
            .processes
            .values()
            .filter(|process| process.endpoint_mode == crate::provider::AgentEndpointMode::Managed)
            .flat_map(|process| {
                // The endpoint root is fixed at runtime initialization, never
                // inferred from a requesting descendant during an elevated turn.
                [
                    process.identity.clone(),
                    process
                        .endpoint_identity
                        .clone()
                        // A root only counts when it is also in the verified chain.
                        .filter(|identity| !identity.gone()),
                ]
                .into_iter()
                .flatten()
                .map(|identity| (identity, process.owner_provider_run_ids.clone()))
            })
            .collect::<Vec<_>>();
        // A background process the agent covered stays in its run's tree after its parent
        // exits; it was in that tree, verified by ancestry, when it was covered. It counts by
        // birth identity in the verified chain, so it keeps counting after it execs.
        roots.extend(
            self.owned
                .provider_process_tracking
                .read()
                .agent_covered
                .iter()
                .flat_map(|(run_id, processes)| {
                    processes
                        .iter()
                        .map(|process| (process.clone(), vec![run_id.clone()]))
                })
                .collect::<Vec<_>>(),
        );
        // Claude's stream-JSON child is owned by the provider actor, including
        // when its runtime state is leased for prompt I/O or restarted.
        roots.extend(
            self.owned
                .provider_store
                .read()
                .launched_process_identities()
                .into_iter()
                .map(|(run_id, identity)| (identity, vec![run_id])),
        );
        let (root_index, owners) = chain
            .iter()
            .enumerate()
            .find_map(|(index, identity)| {
                roots
                    .iter()
                    // Wrapper exec preserves the OS start identity, unlike PID reuse.
                    .find(|(launched, _)| launched.same_process(identity))
                    .map(|(_, owners)| (index, owners))
            })
            .ok_or_else(|| error("peer is outside a tracked provider process tree"))?;
        let [run_id] = owners.as_slice() else {
            return Err(error("sudo requires one dedicated provider process"));
        };
        Ok((root_index, run_id.clone()))
    }

    /// Row 776: the owner's agent keeps a background process it started under its own access
    /// once the shell that started it exits. The process must be in the agent's provider tree
    /// now, verified by ancestry as every reach is, so the cover adds no authority: it only keeps
    /// what the agent already reaches from lapsing when the linking parent goes.
    pub(crate) fn cover_agent_process(
        &self,
        run_id: &str,
        request: &crate::local::CoverKernelAccessProcessRequest,
    ) -> Result<crate::local::CoveredProcess, DaemonError> {
        use crate::runtime::kernel_access::Refusal;
        let (target, _) =
            crate::runtime::kernel_access::process::inspect(request.pid).map_err(|error| {
                match error.kind() {
                    std::io::ErrorKind::PermissionDenied => Refusal::CoverOutside,
                    std::io::ErrorKind::NotFound => Refusal::CoverGone,
                    _ => Refusal::Unconfirmed,
                }
                .error()
            })?;
        if request.start.is_some_and(|start| start != target.start) {
            return Err(Refusal::CoverIdentityChanged.error());
        }
        let chain = ancestry(&target).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                Refusal::CoverGone
            } else {
                Refusal::Unconfirmed
            }
            .error()
        })?;
        if !self
            .tracked_provider_run(&chain)
            .is_ok_and(|(_, owner)| owner == run_id)
        {
            return Err(Refusal::CoverOutside.error());
        }
        // The run's covers that exited are checked with the tracking lock released: every
        // kernel access lookup waits on it.
        let covers = self
            .owned
            .provider_process_tracking
            .read()
            .agent_covered
            .get(run_id)
            .cloned()
            .unwrap_or_default();
        let exited: Vec<_> = covers.into_iter().filter(ProcessIdentity::exited).collect();
        let mut tracking = self.owned.provider_process_tracking.write();
        // A stopping kernel copies the covers for a hot reload under this lock once it has set the
        // flag: a cover either lands before that copy or is refused for a retry against the next
        // kernel, never acknowledged and then lost.
        if self
            .owned
            .kernel_stopping
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(Refusal::Unconfirmed.error());
        }
        let covered = tracking
            .agent_covered
            .entry(run_id.to_string())
            .or_default();
        covered.retain(|process| !exited.contains(process));
        if !covered.iter().any(|process| process.same_process(&target)) {
            if covered.len() >= super::super::kernel_access::cover::MAX_COVERED {
                return Err(Refusal::CoverLimit.error());
            }
            covered.push(target.clone());
        }
        drop(tracking);
        // A run's teardown ends the run before it drops the run's covers. A cover verified before
        // the teardown and stored after that drop finds the run ended here and takes back what it
        // stored, so no ended run's covers stay in later lookups.
        if self.reach_caller_for_run(run_id).is_err() {
            self.owned
                .provider_process_tracking
                .write()
                .agent_covered
                .remove(run_id);
            return Err(Refusal::Ended.error());
        }
        Ok(super::super::kernel_access::cover::covered_process(&target))
    }

    /// A grant can bind only to the dedicated root identified in this peer's verified chain:
    /// the agent's provider process, or the own process of a job the agent's run started.
    pub(in crate::runtime::state) fn access_agent_of_chain<'a>(
        &self,
        chain: &'a [ProcessIdentity],
    ) -> Option<(&'a ProcessIdentity, crate::agent::AgentInstance)> {
        let (index, run_id) = self
            .tracked_provider_run(chain)
            .ok()
            .or_else(|| self.job_run_of_chain(chain))?;
        self.live_run_agent(&run_id)
            .map(|agent| (&chain[index], agent))
    }

    /// The agent a run speaks for, while it is that agent's current run and running.
    fn live_run_agent(&self, run_id: &str) -> Option<crate::agent::AgentInstance> {
        let run = self.owned.provider_store.get_run(run_id).ok()?;
        let agent = self
            .owned
            .agent_store
            .get_agent(run.agent_instance_id()?)
            .ok()?;
        let current = self
            .owned
            .provider_store
            .get_run_for_agent(run.session_id(), agent.id())
            .is_some_and(|current| current.id() == run_id);
        (current && run.state() == crate::provider::ProviderRunState::Running && !agent.archived())
            .then_some(agent)
    }

    /// Whether `holder` is the own process of a running job that no longer speaks for an agent
    /// run: the run that started it ended, or no agent run started it. Such a job outlives
    /// the run its access came from, so a grant it holds serves it no longer.
    pub(in crate::runtime::state) fn job_outlived_its_run(&self, holder: &ProcessIdentity) -> bool {
        self.owned
            .room_execs
            .running_job_rooted_at(holder)
            .is_some_and(|job| {
                job.agent_run_id
                    .as_deref()
                    .and_then(|run_id| self.live_run_agent(run_id))
                    .is_none()
            })
    }

    /// The run that started the job `chain` runs in, and where the job's own process sits in
    /// the chain. The kernel starts a job as its own child, outside the provider's process
    /// tree, so only the kernel's record of the job ties the job to the run.
    fn job_run_of_chain(&self, chain: &[ProcessIdentity]) -> Option<(usize, String)> {
        let kernel = std::process::id();
        let index = chain.windows(2).position(|pair| pair[1].pid == kernel)?;
        let job = self.owned.room_execs.running_job_rooted_at(&chain[index])?;
        Some((index, job.agent_run_id?))
    }

    fn sudo_for_chain(&self, chain: &[ProcessIdentity]) -> Result<KernelSudoTurn, DaemonError> {
        let (root_index, run_id) = self.tracked_provider_run(chain)?;
        let turn = self.sudo_for_provider_run(&run_id)?;
        let session = self.owned.session_store.get_session(&turn.session_id)?;
        let born_after_cutoff = self
            .owned
            .prompt_state_owner
            .sudo_bound_process_cutoff(
                &session,
                &turn.agent_id,
                &turn.entry_id,
                turn.prompt_id.as_deref().unwrap_or_default(),
            )
            .is_some_and(|cutoff| {
                chain[..root_index].iter().all(|identity| {
                    crate::runtime::kernel_access::process::born_after(identity, cutoff)
                })
            });
        born_after_cutoff
            .then_some(turn)
            .ok_or_else(|| error("this provider turn has no sudo authority"))
    }

    /// Whether the sudo window `id` still serves a connection from `peer`. A peer the
    /// OS can't read just now defers only the process check: the window and its turn
    /// are still judged, and only a confirmed answer closes it.
    pub(crate) fn sudo_peer_live(&self, id: &str, peer: &ProcessIdentity) -> bool {
        if peer.gone() {
            return false;
        }
        match ancestry(peer) {
            Ok(chain) => self
                .sudo_for_chain(&chain)
                .is_ok_and(|turn| turn.entry_id == id),
            Err(error) => {
                error.kind() != std::io::ErrorKind::NotFound && self.sudo_window_bound(id).is_ok()
            }
        }
    }
}
