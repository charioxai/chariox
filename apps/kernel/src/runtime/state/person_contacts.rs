//! This machine's contacts while it runs: read from memory, written through the store.
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use crate::durable_state::person_contacts::ContactChange;
use crate::error::DaemonError;
use crate::person_contacts::{ContactRecord, ShownContacts};

use super::{KernelRuntimeState, RuntimeChangeSignal};

#[derive(Default)]
pub(crate) struct PersonContactsLive {
    /// `None` until something first asks. Held while a change is stored, so memory follows the store's order.
    held: Mutex<Option<Held>>,
    /// Moves with every stored change: the `person_contacts` resource watches wake on it.
    changes: RuntimeChangeSignal,
}

struct Held {
    records: BTreeMap<String, ContactRecord>,
    shown: Arc<ShownContacts>,
}

impl Held {
    fn new(records: BTreeMap<String, ContactRecord>, sequence: u64) -> Self {
        let shown = Arc::new(ShownContacts::new(records.values(), sequence));
        Self { records, shown }
    }
}

impl KernelRuntimeState {
    /// The contacts as they are now. Reads the store the first time only.
    pub(crate) fn person_contacts(&self) -> Result<Arc<ShownContacts>, DaemonError> {
        self.with_person_contacts(|held| Ok(Arc::clone(&held.shown)))
    }

    /// Stores the changes `make` finds in the contacts as they are now; nothing else is stored in between.
    pub(crate) fn change_person_contacts(
        &self,
        make: impl FnOnce(&ShownContacts) -> Result<Vec<ContactChange>, DaemonError>,
    ) -> Result<Arc<ShownContacts>, DaemonError> {
        let (shown, changed) = self.with_person_contacts(|held| {
            let changes = make(&held.shown)?;
            let changed = self
                .durable_state_store()
                .change_person_contacts(changes, crate::session::unix_epoch_ms())?;
            let any = !changed.is_empty();
            if any {
                let sequence = held.shown.sequence + changed.len() as u64;
                let mut records = std::mem::take(&mut held.records);
                records.extend(
                    changed
                        .into_iter()
                        .map(|record| (record.id().to_owned(), record)),
                );
                *held = Held::new(records, sequence);
            }
            Ok((Arc::clone(&held.shown), any))
        })?;
        if changed {
            self.owned.person_contacts.changes.record_change();
        }
        Ok(shown)
    }

    fn with_person_contacts<T>(
        &self,
        run: impl FnOnce(&mut Held) -> Result<T, DaemonError>,
    ) -> Result<T, DaemonError> {
        let mut held = self
            .owned
            .person_contacts
            .held
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if held.is_none() {
            let stored = self.durable_state_store().person_contacts()?;
            let records = stored
                .records
                .into_iter()
                .map(|record| (record.id().to_owned(), record))
                .collect();
            *held = Some(Held::new(records, stored.sequence));
        }
        run(held.as_mut().expect("filled above"))
    }

    pub(crate) fn person_contacts_change_sequence(&self) -> u64 {
        self.owned.person_contacts.changes.sequence()
    }

    pub(crate) async fn wait_for_person_contacts_change_after(&self, sequence: u64) {
        self.owned
            .person_contacts
            .changes
            .wait_for_change_after(sequence)
            .await;
    }
}
