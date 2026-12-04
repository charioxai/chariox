use std::sync::Mutex;

use crate::appearance::Preview;
use crate::durable_state::person_doc::{AgentChange, PersonDocAgentView, PersonDocMerged};
use crate::error::DaemonError;
use crate::person_doc::Entry;

use super::{KernelRuntimeState, RuntimeChangeSignal};

/// This kernel's live side of its person document copy, beside the durable entries.
#[derive(Default)]
pub(crate) struct PersonDocLive {
    /// Moves with every stored entry and every preview shown or ended: the `person_doc` resource watches wake on it.
    changes: RuntimeChangeSignal,
    /// The appearance an agent shows on this kernel's open clients for a while (`chariox.appearance_preview`). Never
    /// written to the document, and gone with the kernel.
    preview: Mutex<Option<Preview>>,
    /// Agents' appearance writes, one at a time: each reads the copy, stamps its entries past every stamp it read and
    /// stores them, so two never take the same stamp.
    agent_writes: tokio::sync::Mutex<()>,
}

impl KernelRuntimeState {
    /// Every writer of this kernel's person document merges here, so each
    /// stored entry wakes the `person_doc` kernel resource watches.
    pub(crate) fn merge_person_doc(
        &self,
        after: u64,
        entries: Vec<Entry>,
        agent_change: Option<AgentChange>,
    ) -> Result<PersonDocMerged, DaemonError> {
        let merged = self
            .durable_state_store()
            .merge_person_doc(after, entries, agent_change)?;
        if merged.stored > 0 {
            self.owned.person_doc.changes.record_change();
        }
        Ok(merged)
    }

    pub(crate) fn person_doc_agent_view(
        &self,
        agent_id: &str,
    ) -> Result<PersonDocAgentView, DaemonError> {
        self.durable_state_store().person_doc_agent_view(agent_id)
    }

    /// Held while an agent's appearance tool reads the copy and writes its entries.
    pub(crate) async fn person_doc_agent_write(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.owned.person_doc.agent_writes.lock().await
    }

    /// The preview shown now, if one is; an ended one is dropped here.
    pub(crate) fn person_doc_preview(&self) -> Option<Preview> {
        let mut preview = self
            .owned
            .person_doc
            .preview
            .lock()
            .expect("person doc preview");
        if preview
            .as_ref()
            .is_some_and(|shown| shown.ends_at_ms <= crate::session::unix_epoch_ms())
        {
            *preview = None;
        }
        preview.clone()
    }

    /// Shows `preview` on this kernel's open clients in place of any other; its watches read it at once, and again
    /// when it ends.
    pub(crate) fn show_person_doc_preview(&self, preview: Preview) {
        *self
            .owned
            .person_doc
            .preview
            .lock()
            .expect("person doc preview") = Some(preview);
        self.owned.person_doc.changes.record_change();
    }

    pub(crate) fn person_doc_change_sequence(&self) -> u64 {
        self.owned.person_doc.changes.sequence()
    }

    pub(crate) async fn wait_for_person_doc_change_after(&self, sequence: u64) {
        self.owned
            .person_doc
            .changes
            .wait_for_change_after(sequence)
            .await;
    }
}
