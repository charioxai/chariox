//! This machine's contacts while it runs: read from memory, written through the store.
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, RwLock};

use crate::durable_state::person_contacts::ContactChange;
use crate::error::DaemonError;
use crate::person_contacts::{ContactRecord, ShownContacts};

use super::{KernelRuntimeState, RuntimeChangeSignal};

#[derive(Default)]
pub(crate) struct PersonContactsLive {
    /// `None` until something first asks. Held while a change is stored, so memory follows the store's order.
    held: Mutex<Option<Held>>,
    /// What the last stored change left, for readers: they never wait while another is stored.
    shown: RwLock<Option<Arc<ShownContacts>>>,
    /// Moves with every stored change: the `person_contacts` resource watches wake on it.
    changes: RuntimeChangeSignal,
    #[cfg(test)]
    test_contacts: Mutex<Option<TestContacts>>,
}

#[cfg(test)]
type TestContacts = tokio::sync::watch::Receiver<Option<Arc<ShownContacts>>>;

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
        let shown = self
            .owned
            .person_contacts
            .shown
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        match shown {
            Some(shown) => Ok(shown),
            None => self.with_person_contacts(|held| Ok(Arc::clone(&held.shown))),
        }
    }

    /// The contacts for a caller's or a sender's name; `None` when they cannot be read.
    pub(super) async fn contacts_for_names(&self) -> Option<Arc<ShownContacts>> {
        #[cfg(test)]
        {
            let held = self
                .owned
                .person_contacts
                .test_contacts
                .lock()
                .unwrap()
                .clone();
            if let Some(mut held) = held {
                return held.wait_for(Option::is_some).await.ok()?.clone();
            }
        }
        // Only the first read of all goes to the disk.
        let state = self.clone();
        tokio::task::spawn_blocking(move || state.person_contacts().ok())
            .await
            .ok()
            .flatten()
    }

    #[cfg(test)]
    pub(crate) fn set_test_contacts(&self, contacts: ShownContacts) {
        self.hold_test_contacts()
            .send_replace(Some(Arc::new(contacts)));
    }

    /// The contacts answer once the returned sender gives them.
    #[cfg(test)]
    pub(crate) fn hold_test_contacts(
        &self,
    ) -> tokio::sync::watch::Sender<Option<Arc<ShownContacts>>> {
        let (sender, contacts) = tokio::sync::watch::channel(None);
        *self.owned.person_contacts.test_contacts.lock().unwrap() = Some(contacts);
        sender
    }

    /// Stores the changes `make` finds in the contacts as they are now; nothing else is stored in between.
    pub(crate) fn change_person_contacts(
        &self,
        make: impl FnOnce(&ShownContacts) -> Result<Vec<ContactChange>, DaemonError>,
    ) -> Result<Arc<ShownContacts>, DaemonError> {
        self.change_held_contacts(|held| make(&held.shown))
    }

    /// As `change_person_contacts`, from the contacts' records.
    pub(super) fn change_contact_records(
        &self,
        make: impl FnOnce(&BTreeMap<String, ContactRecord>) -> Result<Vec<ContactChange>, DaemonError>,
    ) -> Result<(), DaemonError> {
        self.change_held_contacts(|held| make(&held.records))
            .map(|_| ())
    }

    pub(super) fn with_contact_records<T>(
        &self,
        read: impl FnOnce(&BTreeMap<String, ContactRecord>) -> T,
    ) -> Result<T, DaemonError> {
        self.with_person_contacts(|held| Ok(read(&held.records)))
    }

    fn change_held_contacts(
        &self,
        make: impl FnOnce(&Held) -> Result<Vec<ContactChange>, DaemonError>,
    ) -> Result<Arc<ShownContacts>, DaemonError> {
        let (shown, changed) = self.with_person_contacts(|held| {
            let changes = make(held)?;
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
        let held = held.as_mut().expect("filled above");
        let result = run(held);
        *self
            .owned
            .person_contacts
            .shown
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Arc::clone(&held.shown));
        result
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
