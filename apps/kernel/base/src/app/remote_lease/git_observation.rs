// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use std::path::PathBuf;

use crate::error::DaemonError;
use crate::execution_lease::LeasedAgent;
use crate::transport::relay_peer::{RemoteGitObservation, RemoteGitTurnContext};

use super::RemoteLeaseRuntime;

impl<'a> RemoteLeaseRuntime<'a> {
    pub fn observe_leased_git_before(
        &mut self,
        leased_agent: &LeasedAgent,
        provider_run_id: &str,
        git_context: RemoteGitTurnContext,
    ) {
        let Some(lease) = self
            .app
            .execution_leases
            .get(&leased_agent.lease_id)
            .cloned()
        else {
            return;
        };
        let Ok(provider_run) = self.app.providers.get_run(provider_run_id) else {
            return;
        };
        let worktree_path = provider_run.working_directory().cloned().or_else(|| {
            self.app
                .sessions
                .get_session(&leased_agent.backing_session_id)
                .ok()
                .map(|session| PathBuf::from(session.worktree_id()))
        });
        let Some(worktree_path) = worktree_path else {
            return;
        };
        let workspace_live_sync_tracked = git_context
            .workspace_live_sync_mode
            .is_some_and(|mode| mode == crate::config::WorkspaceLiveSyncMode::Tracked)
            || provider_run.tracks_workspace_live_sync();
        let context = crate::git_observer::GitTurnContext {
            session_id: git_context.home_session_id,
            agent_id: git_context.home_agent_id,
            provider: leased_agent.provider.clone(),
            model: leased_agent
                .model
                .clone()
                .unwrap_or_else(|| "default".to_string()),
            provider_run_id: provider_run_id.to_string(),
            provider_session_id: provider_run.provider_session_id().map(str::to_string),
            prompt_id: git_context.home_prompt_id,
            turn_id: git_context.home_turn_id,
            source_attachment_id: git_context.source_attachment_id,
            prompt_origin: git_context.prompt_origin,
            external_provider: git_context.external_provider,
            external_provider_session_id: git_context.external_provider_session_id,
            external_provider_turn_id: git_context.external_provider_turn_id,
            started_at_ms: None,
            worktree_path,
            workspace_live_sync_tracked,
            machine_id: Some(lease.machine_id),
            prompt_summary: git_context.prompt_summary,
        };
        if let Some(snapshot) = crate::git_observer::capture_turn_snapshot(context) {
            self.app
                .remote_git_turn_snapshots
                .replace_for_provider_run(snapshot);
        }
    }

    /// Takes what is known from before the turn. Git itself runs in `LeasedGitAfter::observe`,
    /// without the app lock: it can hang for as long as the worktree's disk or monitor does.
    pub fn begin_leased_git_after(
        &mut self,
        leased_agent_id: &str,
        provider_run_id: &str,
    ) -> Result<Option<LeasedGitAfter>, DaemonError> {
        if !self.app.leased_agents.contains_key(leased_agent_id) {
            return Err(DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            });
        }
        let snapshots = self.app.remote_git_turn_snapshots.clone();
        Ok(snapshots
            .take_for_provider_run_to_observe(provider_run_id)
            .map(|(before, candidates, ended)| LeasedGitAfter {
                before,
                candidates,
                ended,
                snapshots,
            }))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn observe_leased_git_after(
        &mut self,
        leased_agent_id: &str,
        provider_run_id: &str,
    ) -> Result<LeasedGitChanges, DaemonError> {
        Ok(self
            .begin_leased_git_after(leased_agent_id, provider_run_id)?
            .map(LeasedGitAfter::observe)
            .unwrap_or_default())
    }
}

pub type LeasedGitChanges = (
    Vec<RemoteGitObservation>,
    Option<crate::git_observer::WorkspaceLiveSyncChange>,
);

/// A leased turn whose changes are still to be looked up. A turn without a change goes back to the
/// snapshots under its own message. Without the app lock the next turn can start in the same
/// worktree meanwhile; its first picture is then where this turn ended.
pub struct LeasedGitAfter {
    before: crate::git_observer::GitTurnSnapshot,
    candidates: crate::git_observer::GitAttributionCandidates,
    ended: std::sync::Arc<crate::git_observer::EndedTurn>,
    snapshots: crate::git_observer::GitTurnSnapshotStore,
}

impl LeasedGitAfter {
    pub fn observe(self) -> LeasedGitChanges {
        let Self {
            before,
            candidates,
            ended,
            snapshots,
        } = self;
        let tracked = before.workspace_live_sync_tracked;
        let provider_run_id = before.provider_run_id.clone();
        let after_context = crate::git_observer::GitTurnContext {
            session_id: before.session_id.clone(),
            agent_id: before.agent_id.clone(),
            provider: before.provider.clone(),
            model: before.model.clone(),
            provider_run_id: before.provider_run_id.clone(),
            provider_session_id: before.provider_session_id.clone(),
            prompt_id: before.prompt_id.clone(),
            turn_id: before.turn_id.clone(),
            source_attachment_id: before.source_attachment_id.clone(),
            prompt_origin: before.prompt_origin,
            external_provider: before.external_provider.clone(),
            external_provider_session_id: before.external_provider_session_id.clone(),
            external_provider_turn_id: before.external_provider_turn_id.clone(),
            started_at_ms: before.started_at_ms,
            worktree_path: PathBuf::from(before.worktree_path.clone()),
            workspace_live_sync_tracked: before.workspace_live_sync_tracked,
            machine_id: before.machine_id.clone(),
            prompt_summary: before.prompt_summary.clone(),
        };
        let retry_delays_ms: &[u64] = if before.workspace_live_sync_tracked {
            &[50, 150, 300, 500]
        } else {
            &[]
        };
        let mut attempts = 0usize;
        let (after, tracked_change) = loop {
            let after = if ended.next_turn().is_none() {
                crate::git_observer::capture_turn_snapshot(after_context.clone())
            } else {
                None
            };
            let change = after.as_ref().filter(|_| tracked).and_then(|after| {
                crate::git_observer::tracked_workspace_live_sync_change_after_turn(&before, after)
            });
            // Asked last: with no next turn by now, everything above was read before one started.
            if let Some(next_turn) = ended.next_turn() {
                let change = tracked.then(|| {
                    crate::git_observer::tracked_workspace_live_sync_change_until_next_turn(
                        &before, next_turn,
                    )
                });
                break (next_turn.clone(), change.flatten());
            }
            let last = attempts >= retry_delays_ms.len();
            match after {
                Some(after) if last || !tracked || change.is_some() => break (after, change),
                None if last => {
                    if tracked {
                        snapshots.put_back_if_no_next_turn(before, &ended);
                    }
                    return (Vec::new(), None);
                }
                _ => {}
            }
            std::thread::sleep(std::time::Duration::from_millis(retry_delays_ms[attempts]));
            attempts += 1;
        };
        if let Some(change) = tracked_change.as_ref() {
            crate::logging::info_with_fields(
                "daemon.workspace_live_sync",
                "recorded remote tracked workspace live sync turn change",
                serde_json::json!({
                    "provider_run_id": provider_run_id,
                    "changed_path_count": change.changed_paths.len(),
                    "retry_attempts": attempts,
                }),
            );
        } else if before.workspace_live_sync_tracked {
            crate::logging::info_with_fields(
                "daemon.workspace_live_sync",
                "remote tracked workspace live sync turn had no changed paths",
                serde_json::json!({
                    "provider_run_id": provider_run_id,
                    "retry_attempts": attempts,
                    "before_status_fingerprint": before.status_fingerprint.as_str(),
                    "after_status_fingerprint": after.status_fingerprint.as_str(),
                }),
            );
            snapshots.put_back_if_no_next_turn(before, &ended);
            return (Vec::new(), None);
        }
        (
            crate::git_observer::observations_after_turn(before, after, candidates),
            tracked_change,
        )
    }
}
