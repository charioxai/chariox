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
