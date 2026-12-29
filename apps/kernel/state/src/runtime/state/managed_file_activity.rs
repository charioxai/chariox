// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

/// A blocking file task retains this guard even if its requesting future is
/// cancelled. A stop must wait until the actual disk operation has finished.
pub struct ManagedFileOperation {
    pub runtime: KernelRuntimeState,
}

impl KernelRuntimeState {
    pub fn begin_file_operation(&self) -> Result<ManagedFileOperation, DaemonError> {
        let admission = self
            .owned
            .managed_kernel_quiescence
            .as_ref()
            .map(|gate| gate.admission_guard())
            .transpose()?;
        let mutation = self.owned.begin_managed_activity_mutation();
        self.owned
            .active_file_operations
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        drop(admission);
        mutation.record();
        self.owned.runtime_projection_changes.record_change();
        Ok(ManagedFileOperation {
            runtime: self.clone(),
        })
    }
}

impl ManagedFileOperation {
    /// Record the result before the disk guard drops, so there is no idle gap
    /// between chunks. An interrupted upload can be resumed, but must not keep
    /// a managed machine awake indefinitely if its sender disappears.
    pub fn record_upload(&self, id: uuid::Uuid, complete: bool) {
        let state = &self.runtime.owned;
        if !state.managed_activity_transitions.is_enabled() {
            return;
        }
        let mut uploads = state.pending_uploads.lock().expect("pending uploads");
        if complete {
            uploads.remove(&id);
        } else {
            let timeout = state.config_projection.snapshot().relay_request_timeout_ms;
            uploads.insert(
                id,
                tokio::time::Instant::now() + std::time::Duration::from_millis(timeout),
            );
        }
    }
}

impl KernelRuntimeOwnedState {
    pub fn has_pending_upload(&self) -> bool {
        let mut uploads = self.pending_uploads.lock().expect("pending uploads");
        let now = tokio::time::Instant::now();
        uploads.retain(|_, deadline| *deadline > now);
        !uploads.is_empty()
    }
}

impl Drop for ManagedFileOperation {
    fn drop(&mut self) {
        let mutation = self.runtime.owned.begin_managed_activity_mutation();
        self.runtime
            .owned
            .active_file_operations
            .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        mutation.record();
        self.runtime
            .owned
            .runtime_projection_changes
            .record_change();
    }
}
