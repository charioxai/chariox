use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use crate::appearance::Preview;
use crate::durable_state::person_doc::{AgentChange, PersonDocAgentView, PersonDocMerged};
use crate::error::DaemonError;
use crate::person_assets::PersonAssetStore;
use crate::person_doc::Entry;

use super::{KernelRuntimeState, RuntimeChangeSignal};

/// How often the kernel sweeps the person's files; a sweep runs at start too.
const ASSET_SWEEP_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

/// This kernel's live side of its person document copy, beside the durable entries.
pub(crate) struct PersonDocLive {
    /// The files the document's asset references name.
    assets: Arc<PersonAssetStore>,
    /// Moves with every stored entry and every preview shown or ended: the `person_doc` resource watches wake on it.
    changes: RuntimeChangeSignal,
    /// The appearance an agent shows on this kernel's open clients for a while (`chariox.appearance_preview`). Never
    /// written to the document, and gone with the kernel.
    preview: Mutex<Option<Preview>>,
    /// Agents' appearance writes, one at a time: each reads the copy, stamps its entries past every stamp it read and
    /// stores them, so two never take the same stamp.
    agent_writes: tokio::sync::Mutex<()>,
}

impl PersonDocLive {
    pub(crate) fn new(assets: PersonAssetStore) -> Self {
        Self {
            assets: Arc::new(assets),
            changes: RuntimeChangeSignal::default(),
            preview: Mutex::new(None),
            agent_writes: tokio::sync::Mutex::new(()),
        }
    }
}

impl KernelRuntimeState {
    pub(crate) fn person_assets(&self) -> Arc<PersonAssetStore> {
        Arc::clone(&self.owned.person_doc.assets)
    }

    /// The asset sweep at `now`: keeps every file a live entry or a contact refers to and
    /// deletes the ones none has referred to for 30 days. Answers the deleted hashes.
    pub(crate) fn sweep_person_assets(&self, now: SystemTime) -> Result<Vec<String>, DaemonError> {
        let mut referenced = self.durable_state_store().person_doc_referenced_assets()?;
        referenced.extend(self.with_contact_records(|records| {
            records
                .values()
                .filter(|record| !record.is_deleted())
                .filter_map(|record| record.details().photo)
                .collect::<Vec<_>>()
        })?);
        self.owned.person_doc.assets.sweep(&referenced, now)
    }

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

    /// Sweeps the person's files at start and every `ASSET_SWEEP_INTERVAL` until shutdown.
    pub(crate) async fn run_person_asset_sweeper(
        self,
        mut shutdown: tokio::sync::watch::Receiver<bool>,
    ) {
        let mut tick = tokio::time::interval(ASSET_SWEEP_INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = shutdown.wait_for(|stopped| *stopped) => return,
                _ = tick.tick() => {}
            }
            let state = self.clone();
            let swept =
                tokio::task::spawn_blocking(move || state.sweep_person_assets(SystemTime::now()))
                    .await;
            match swept {
                Ok(Ok(deleted)) if deleted.is_empty() => {}
                Ok(Ok(deleted)) => crate::logging::info_with_fields(
                    "person_assets.sweep",
                    "deleted the person's files no live entry referred to for 30 days",
                    serde_json::json!({ "deleted": deleted }),
                ),
                Ok(Err(error)) => crate::logging::warn_with_fields(
                    "person_assets.sweep",
                    "the person's file sweep failed; it runs again at the next interval",
                    serde_json::json!({ "error": error.to_string() }),
                ),
                Err(error) => crate::logging::warn_with_fields(
                    "person_assets.sweep",
                    "the person's file sweep task failed; it runs again at the next interval",
                    serde_json::json!({ "error": error.to_string() }),
                ),
            }
        }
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
