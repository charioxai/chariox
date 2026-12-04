use crate::durable_state::person_doc::PersonDocMerged;
use crate::error::DaemonError;
use crate::person_doc::Entry;

use super::KernelRuntimeState;

impl KernelRuntimeState {
    /// Every writer of this kernel's person document merges here, so each
    /// stored entry wakes the `person_doc` kernel resource watches.
    pub(crate) fn merge_person_doc(
        &self,
        after: u64,
        entries: Vec<Entry>,
    ) -> Result<PersonDocMerged, DaemonError> {
        let merged = self
            .durable_state_store()
            .merge_person_doc(after, entries)?;
        if merged.stored > 0 {
            self.owned.person_doc_changes.record_change();
        }
        Ok(merged)
    }

    pub(crate) fn person_doc_change_sequence(&self) -> u64 {
        self.owned.person_doc_changes.sequence()
    }

    pub(crate) async fn wait_for_person_doc_change_after(&self, sequence: u64) {
        self.owned
            .person_doc_changes
            .wait_for_change_after(sequence)
            .await;
    }
}
