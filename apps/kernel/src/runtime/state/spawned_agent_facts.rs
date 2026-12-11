//! What a spawn answer states about a new agent beyond its record: read here once, so the
//! local answer and the room-command answer cannot disagree.
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use super::*;
use crate::local::{GetAgentDeadlineRequest, LocalDaemonResponse};

const MAX_RECORDED_WORKTREE_BASES: usize = 256;

#[derive(Clone, Debug, Default)]
pub(crate) struct SpawnedWorktreeBase {
    pub(crate) base_ref: Option<String>,
    pub(crate) base_commit: Option<String>,
}

/// Bounded in-memory record of the base ref and commit used when a local spawn created a new
/// git worktree, so repeated `spawned_agent_facts` reads report the exact base without mutating
/// persistent agent records or wire shapes.
#[derive(Clone, Default)]
pub(crate) struct SpawnedWorktreeBases {
    entries: Arc<Mutex<VecDeque<(String, SpawnedWorktreeBase)>>>,
}

impl SpawnedWorktreeBases {
    pub(crate) fn record(&self, agent_id: &str, base: SpawnedWorktreeBase) {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|(id, _)| id != agent_id);
        if guard.len() >= MAX_RECORDED_WORKTREE_BASES {
            guard.pop_front();
        }
        guard.push_back((agent_id.to_string(), base));
    }

    pub(crate) fn get(&self, agent_id: &str) -> Option<SpawnedWorktreeBase> {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .iter()
            .rev()
            .find(|(id, _)| id == agent_id)
            .map(|(_, base)| base.clone())
    }
}

pub(crate) struct SpawnedAgentFacts {
    /// The folder the agent works in: a remote agent's is its worker's, which only its binding
    /// names (None until it does); a local agent's is its own, else its room's.
    pub(crate) worktree: Option<String>,
    /// None when HEAD is detached, the folder is no git worktree, or it lies on a worker.
    pub(crate) branch: Option<String>,
    /// The base ref a newly created worktree branched from; none otherwise.
    pub(crate) base_ref: Option<String>,
    /// The commit checked out in the agent's folder; none when not a git worktree or on a worker.
    pub(crate) base_commit: Option<String>,
    pub(crate) deadline_ms: Option<u64>,
}

impl KernelRuntimeState {
    pub(super) fn record_spawned_worktree_base(
        &self,
        agent_id: &str,
        checkout: Option<&crate::git_worktree_placement::PreparedWorktree>,
    ) {
        let Some(checkout) = checkout else {
            return;
        };
        self.spawned_worktree_bases.record(
            agent_id,
            SpawnedWorktreeBase {
                base_ref: checkout.base_ref.clone(),
                base_commit: checkout.base_commit.clone(),
            },
        );
    }

    pub(crate) async fn spawned_agent_facts(
        &self,
        agent: &crate::agent::AgentInstance,
    ) -> Result<SpawnedAgentFacts, DaemonError> {
        let deadline_ms = match self.get_agent_deadline(GetAgentDeadlineRequest {
            session_id: agent.session_id().to_string(),
            agent_id: agent.id().to_string(),
        })? {
            LocalDaemonResponse::AgentDeadline { deadline } => {
                deadline.map(|deadline| deadline.deadline_ms)
            }
            _ => None,
        };
        let (worktree, branch, base_ref, base_commit) = match agent.remote_execution() {
            Some(binding) => (binding.worker_worktree_id.clone(), None, None, None),
            None => {
                let room = self.session_snapshot(agent.session_id()).await?;
                let worktree = agent.worktree_id().unwrap_or_else(|| room.worktree_id());
                let recorded = self.spawned_worktree_bases.get(agent.id());
                let base_ref = recorded.as_ref().and_then(|base| base.base_ref.clone());
                let base_commit = recorded
                    .and_then(|base| base.base_commit)
                    .or_else(|| crate::git_worktree_placement::checked_out_commit(worktree));
                (
                    Some(worktree.to_string()),
                    crate::git_worktree_placement::checked_out_branch(worktree),
                    base_ref,
                    base_commit,
                )
            }
        };
        Ok(SpawnedAgentFacts {
            worktree,
            branch,
            base_ref,
            base_commit,
            deadline_ms,
        })
    }
}
