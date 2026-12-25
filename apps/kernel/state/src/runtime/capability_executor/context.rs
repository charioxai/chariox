//! Runtime context lookup for capability execution.

use std::path::PathBuf;

use crate::app::attachment_artifact_root;
use crate::error::DaemonError;
use crate::runtime::state::KernelRuntimeState;

#[derive(Clone)]
pub struct CapabilityContext {
    state: KernelRuntimeState,
    pub session_id: String,
    pub attachment_id: String,
    pub workspace_id: String,
    pub worktree_root: PathBuf,
    pub workspace_coordinator: crate::runtime::workspace_coordinator::WorkspaceCoordinator,
    pub operational_history_store: crate::history::OperationalHistoryStore,
    pub operational_artifact_root: PathBuf,
    pub operational_artifact_index_path: PathBuf,
    pub history_archive_enabled: bool,
}

impl CapabilityContext {
    pub fn authorize(&self) -> Result<(), DaemonError> {
        self.state.authorize_current_external_command()
    }

    pub fn artifact_root(&self, category: &str) -> PathBuf {
        attachment_artifact_root(&self.session_id, &self.attachment_id, category)
    }
}

#[derive(Clone)]
pub struct CapabilityRuntimeStore {
    state: KernelRuntimeState,
}

impl CapabilityRuntimeStore {
    pub fn new(state: KernelRuntimeState) -> Self {
        Self { state }
    }

    pub fn capture_guard(&self) -> Result<tokio::sync::OwnedRwLockReadGuard<()>, DaemonError> {
        self.state.computer_screen_capture_guard()
    }

    pub async fn context(
        &self,
        session_id: &str,
        attachment_id: &str,
        capability: &'static str,
    ) -> Result<CapabilityContext, DaemonError> {
        self.state.authorize_current_external_command()?;
        let snapshot = self
            .state
            .capability_context(session_id, attachment_id, capability)
            .await?;
        Ok(CapabilityContext {
            state: self.state.clone(),
            session_id: session_id.to_string(),
            attachment_id: attachment_id.to_string(),
            workspace_id: snapshot.workspace_id,
            worktree_root: snapshot.worktree_root,
            workspace_coordinator: snapshot.workspace_coordinator,
            operational_history_store: snapshot.operational_history_store,
            operational_artifact_root: snapshot.operational_artifact_root,
            operational_artifact_index_path: snapshot.operational_artifact_index_path,
            history_archive_enabled: snapshot.history_archive_enabled,
        })
    }
}
