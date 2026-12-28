// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! This machine's contacts while it runs: read from memory, written through the store.
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use crate::durable_state::person_contacts::ContactChange;
use crate::error::DaemonError;
use crate::person_contacts::import::ImportUndo;
use crate::person_contacts::{details_on_card, CardNow, ContactRecord, Person, ShownContacts};
use crate::person_doc::Stamp;

use super::address_book::{address_book_is_absent, no_session_yet};
use super::{KernelRuntimeOwnedState, KernelRuntimeState, RuntimeChangeSignal};

/// Bounding the async contacts lookup on an assistant prompt turn so a slow address book never stalls prompt dispatch.
const ASSISTANT_OWNER_NAME_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(150);

const OWNER_PROFILE_TAG_OPEN: &str = "<chariox-owner-profile>";

/// This many imports can be undone.
const IMPORTS_TO_UNDO: usize = 8;

#[derive(Default)]
pub struct PersonContactsLive {
    /// `None` until something first asks. Held while a change is stored, so memory follows the store's order.
    held: Mutex<Option<Held>>,
    /// What the last stored change left, for readers: they never wait while another is stored.
    shown: RwLock<Option<Arc<ShownContacts>>>,
    /// Moves with every stored change: the `person_contacts` resource watches wake on it.
    changes: RuntimeChangeSignal,
    /// Moves when photos of contacts that are here already came from another machine: a window asks for those again.
    photos: AtomicU64,
    /// Moves when a write goes directly to the phone's address book (not Chariox's store), so local windows refresh
    /// without advancing the durable store sequence that peer sync watches.
    book_writes: AtomicU64,
    /// The latest imports, for an undo. In memory only.
    imports: Mutex<VecDeque<(String, SavedImportUndo)>>,
    #[cfg(any(test, feature = "test-support"))]
    test_contacts: Mutex<Option<TestContacts>>,
}

#[cfg(any(test, feature = "test-support"))]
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

impl KernelRuntimeOwnedState {
    pub fn owner_profile_display_name(&self) -> Option<String> {
        let config = self.config_projection.snapshot();
        config.cloud_relay.as_ref().and_then(|profile| {
            crate::calls::context::sanitize_owner_display_name(&profile.account_slug)
        })
    }

    pub fn my_card_owner_display_name(contacts: &ShownContacts) -> Option<String> {
        contacts
            .people()
            .iter()
            .find(|person| person.details.is_me)
            .and_then(|person| {
                crate::calls::context::sanitize_owner_display_name(&person.details.name)
            })
    }

    fn person_contacts_cached_or_loaded(&self) -> Result<Arc<ShownContacts>, DaemonError> {
        let shown = self
            .person_contacts
            .shown
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(shown) = shown {
            return Ok(shown);
        }
        let mut held = self
            .person_contacts
            .held
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if held.is_none() {
            let store = &self.durable_state_store;
            store.change_person_contacts(Vec::new(), crate::session::unix_epoch_ms())?;
            let stored = store.person_contacts()?;
            let records = stored
                .records
                .into_iter()
                .map(|record| (record.id().to_owned(), record))
                .collect();
            *held = Some(Held::new(records, stored.sequence));
        }
        let shown = Arc::clone(&held.as_ref().expect("filled above").shown);
        *self
            .person_contacts
            .shown
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Arc::clone(&shown));
        Ok(shown)
    }

    /// Resolves the owner's display name from local Contacts My Card, falling back to the
    /// configured Chariox account profile slug. Never returns emails, handles, or internal IDs.
    pub fn owner_display_name_cached(&self) -> Option<String> {
        self.person_contacts_cached_or_loaded()
            .ok()
            .and_then(|contacts| Self::my_card_owner_display_name(&contacts))
            .or_else(|| self.owner_profile_display_name())
    }

    pub fn assistant_owner_profile_note(owner_name: &str) -> String {
        format!("{OWNER_PROFILE_TAG_OPEN}The owner's name is {owner_name}.</chariox-owner-profile>")
    }

    /// Supplies the owner's profile name to an Assistant turn so emails written in the owner's
    /// name can be signed automatically without asking.
    pub fn with_assistant_owner_profile_context(
        &self,
        agent_id: &str,
        prompt_origin: crate::session::PromptOrigin,
        hidden_system_context: String,
        resolved_owner_name: Option<String>,
    ) -> String {
        if prompt_origin == crate::session::PromptOrigin::CompletionCheck
            || hidden_system_context.contains(OWNER_PROFILE_TAG_OPEN)
        {
            return hidden_system_context;
        }
        let is_assistant = self
            .agent_store
            .get_agent(agent_id)
            .is_ok_and(|agent| self.is_assistant_agent(&agent));
        if !is_assistant {
            return hidden_system_context;
        }
        let Some(owner_name) = resolved_owner_name.or_else(|| self.owner_display_name_cached())
        else {
            return hidden_system_context;
        };
        super::prompt::join_hidden_context(
            &hidden_system_context,
            &Self::assistant_owner_profile_note(&owner_name),
        )
    }
}

impl KernelRuntimeState {
    /// Resolves the owner's display name for an Assistant prompt turn, checking the phone's
    /// address book (bounded) when local Contacts My Card is not yet cached.
    pub async fn resolve_assistant_owner_display_name(&self) -> Option<String> {
        if let Some(name) = self.owned.owner_display_name_cached() {
            return Some(name);
        }
        let from_contacts =
            tokio::time::timeout(ASSISTANT_OWNER_NAME_TIMEOUT, self.contacts_for_names())
                .await
                .ok()
                .flatten()
                .and_then(|contacts| {
                    KernelRuntimeOwnedState::my_card_owner_display_name(&contacts)
                });
        from_contacts.or_else(|| self.owned.owner_profile_display_name())
    }

    /// The contacts as they are now. Reads the store the first time only.
    pub fn person_contacts(&self) -> Result<Arc<ShownContacts>, DaemonError> {
        self.owned.person_contacts_cached_or_loaded()
    }

    pub fn is_owner_of_this_machine(&self, user_id: &str) -> bool {
        let config = self.owned.config_projection.snapshot();
        self.owned
            .config_projection
            .is_kernel_owner(&config.daemon_id, user_id)
    }

    /// The contacts for a caller's or a sender's name; `None` when they cannot be read.
    pub async fn contacts_for_names(&self) -> Option<Arc<ShownContacts>> {
        let names = self.names_now().await?;
        // Without contacts either, nobody can say that the number is unknown.
        let nothing_read =
            names.missing == Some(BookMissing::Unreadable) && names.contacts.people().is_empty();
        (!nothing_read).then_some(names.contacts)
    }

    /// The contacts as far as they can be read now, and whether the phone's address book is still missing in them.
    /// `None` when not even the contacts here can be read.
    pub async fn names_now(&self) -> Option<NamesNow> {
        #[cfg(any(test, feature = "test-support"))]
        {
            let held = self
                .owned
                .person_contacts
                .test_contacts
                .lock()
                .unwrap()
                .clone();
            if let Some(mut held) = held {
                let contacts = held.wait_for(Option::is_some).await.ok()?.clone()?;
                return Some(NamesNow::all(contacts));
            }
        }
        // Only the first read of all goes to the disk.
        let state = self.clone();
        let stored = tokio::task::spawn_blocking(move || {
            if state.address_book_is_followed() {
                state.person_contacts().map(NamesFrom::Contacts)
            } else {
                state
                    .with_contact_records(|records| records.values().cloned().collect())
                    .map(NamesFrom::ContactsAndBook)
            }
        })
        .await
        .ok()?
        .ok()?;
        let mut records = match stored {
            NamesFrom::Contacts(shown) => return Some(NamesNow::all(shown)),
            NamesFrom::ContactsAndBook(records) => records,
        };
        // Not taken over yet, or put back: a name may be known only to the phone's address book.
        let missing = match self.owned.device.address_book_cards().await {
            Ok(cards) => {
                records.extend(records_of_cards(&cards));
                None
            }
            // There is none, so the contacts here are all there are.
            Err(error) if address_book_is_absent(&error) => None,
            Err(error) if no_session_yet(&error) => self
                .owned
                .device
                .address_book_comes_with_a_session()
                .then_some(BookMissing::NotLoadedYet),
            Err(_) => Some(BookMissing::Unreadable),
        };
        Some(NamesNow {
            contacts: Arc::new(ShownContacts::new(&records, 0)),
            missing,
        })
    }

    #[cfg(all(
        any(test, feature = "test-support"),
        target_os = "linux",
        not(chariox_device_unsupported)
    ))]
    pub fn set_test_contacts(&self, contacts: ShownContacts) {
        self.hold_test_contacts()
            .send_replace(Some(Arc::new(contacts)));
    }

    /// The contacts answer once the returned sender gives them.
    #[cfg(all(
        any(test, feature = "test-support"),
        target_os = "linux",
        not(chariox_device_unsupported)
    ))]
    pub fn hold_test_contacts(&self) -> tokio::sync::watch::Sender<Option<Arc<ShownContacts>>> {
        let (sender, contacts) = tokio::sync::watch::channel(None);
        *self.owned.person_contacts.test_contacts.lock().unwrap() = Some(contacts);
        sender
    }

    /// Stores the changes `make` finds in the contacts as they are now; nothing else is stored in between.
    pub fn change_person_contacts(
        &self,
        make: impl FnOnce(&ShownContacts) -> Result<Vec<ContactChange>, DaemonError>,
    ) -> Result<Arc<ShownContacts>, DaemonError> {
        self.change_held_contacts(|held| make(&held.shown))
            .map(|(shown, _)| shown)
    }

    /// As `change_person_contacts`, from the contacts' records. Answers how many of them changed.
    pub fn change_contact_records(
        &self,
        make: impl FnOnce(&BTreeMap<String, ContactRecord>) -> Result<Vec<ContactChange>, DaemonError>,
    ) -> Result<u64, DaemonError> {
        self.change_held_contacts(|held| make(&held.records))
            .map(|(_, changed)| changed)
    }

    pub fn with_contact_records<T>(
        &self,
        read: impl FnOnce(&BTreeMap<String, ContactRecord>) -> T,
    ) -> Result<T, DaemonError> {
        self.with_person_contacts(|held| Ok(read(&held.records)))
    }

    fn change_held_contacts(
        &self,
        make: impl FnOnce(&Held) -> Result<Vec<ContactChange>, DaemonError>,
    ) -> Result<(Arc<ShownContacts>, u64), DaemonError> {
        let (shown, changed) = self.with_person_contacts(|held| {
            let changes = make(held)?;
            let changed = self
                .durable_state_store()
                .change_person_contacts(changes, crate::session::unix_epoch_ms())?;
            let count = changed.len() as u64;
            if count > 0 {
                let sequence = held.shown.sequence + count;
                let mut records = std::mem::take(&mut held.records);
                records.extend(
                    changed
                        .into_iter()
                        .map(|record| (record.id().to_owned(), record)),
                );
                *held = Held::new(records, sequence);
            }
            Ok((Arc::clone(&held.shown), count))
        })?;
        if changed > 0 {
            self.person_contacts_moved();
        }
        Ok((shown, changed))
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
            let store = self.durable_state_store();
            // Also without a change the details of contacts deleted long ago go, at the latest with the next start.
            store.change_person_contacts(Vec::new(), crate::session::unix_epoch_ms())?;
            let stored = store.person_contacts()?;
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

    /// Answers the id an undo names the import by.
    pub fn remember_contact_import(&self, undo: SavedImportUndo) -> String {
        let id = format!("imp-{}", uuid::Uuid::new_v4());
        let mut imports = self.contact_imports();
        imports.push_back((id.clone(), undo));
        if imports.len() > IMPORTS_TO_UNDO {
            imports.pop_front();
        }
        id
    }

    /// How many contacts were removed, restored and kept because they were changed since; `None` for an import that
    /// is not known any more.
    pub async fn undo_contact_import(
        &self,
        id: &str,
    ) -> Result<Option<(usize, usize, usize)>, DaemonError> {
        let saved = {
            let mut imports = self.contact_imports();
            let Some(index) = imports.iter().position(|(known, _)| known == id) else {
                return Ok(None);
            };
            imports.remove(index).map(|(_, undo)| undo)
        };
        let Some(saved) = saved else {
            return Ok(None);
        };
        let result = match &saved {
            SavedImportUndo::Chariox(undo) => {
                let mut done = (0, 0, 0);
                self.change_contact_records(|records| {
                    let plan = undo.plan(records);
                    done = (plan.removed, plan.restored, plan.kept);
                    Ok(plan.changes)
                })
                .map(|_| done)
            }
            SavedImportUndo::PhoneBook(undo) => self.undo_book_import(undo).await,
        };
        match result {
            Ok(done) => Ok(Some(done)),
            Err(error) => {
                self.contact_imports().push_back((id.to_owned(), saved));
                Err(error)
            }
        }
    }

    fn contact_imports(&self) -> std::sync::MutexGuard<'_, VecDeque<(String, SavedImportUndo)>> {
        self.owned
            .person_contacts
            .imports
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Notes a direct write to the phone's address book so local Contacts windows refresh without touching SQLite.
    pub(super) fn record_book_write(&self) {
        self.owned
            .person_contacts
            .book_writes
            .fetch_add(1, Ordering::SeqCst);
        self.person_contacts_moved();
    }

    /// Wakes those who watch the contacts, also when only the state of the phone's address book moved.
    pub fn person_contacts_moved(&self) {
        self.owned.person_contacts.changes.record_change();
    }

    /// Photos of contacts came from another machine.
    pub fn contact_photos_came(&self) {
        self.owned
            .person_contacts
            .photos
            .fetch_add(1, Ordering::SeqCst);
        self.person_contacts_moved();
    }

    /// What the `person_contacts` resource says: that something moved, and nothing of a contact.
    pub fn person_contacts_resource(&self) -> Result<serde_json::Value, DaemonError> {
        let sequence = self.person_contacts()?.sequence.saturating_add(
            self.owned
                .person_contacts
                .book_writes
                .load(Ordering::SeqCst),
        );
        Ok(serde_json::json!({
            "sequence": sequence,
            "photos": self.owned.person_contacts.photos.load(Ordering::SeqCst),
            "book": self.address_book_state()?,
        }))
    }

    pub fn person_contacts_change_sequence(&self) -> u64 {
        self.owned.person_contacts.changes.sequence()
    }

    pub async fn wait_for_person_contacts_change_after(&self, sequence: u64) {
        self.owned
            .person_contacts
            .changes
            .wait_for_change_after(sequence)
            .await;
    }
}

/// The contacts for names at one moment.
pub struct NamesNow {
    pub contacts: Arc<ShownContacts>,
    /// Why somebody who is only in the phone's address book is not among them; `None` when nobody is left out.
    pub missing: Option<BookMissing>,
}

impl NamesNow {
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_missing(contacts: Arc<ShownContacts>, missing: Option<BookMissing>) -> Self {
        Self { contacts, missing }
    }

    fn all(contacts: Arc<ShownContacts>) -> Self {
        Self {
            contacts,
            missing: None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BookMissing {
    /// Right after a start: it comes with the desktop session.
    NotLoadedYet,
    /// It did not answer.
    Unreadable,
}

/// Machine error code and plain-language message when the phone's address book could not be read or reached.
pub fn book_missing_error(missing: BookMissing) -> (&'static str, &'static str) {
    match missing {
        BookMissing::NotLoadedYet => (
            "contacts_book_not_loaded",
            "The phone's address book is not loaded yet. Wait a moment and try again.",
        ),
        BookMissing::Unreadable => (
            "contacts_book_unreadable",
            "The phone's address book could not be reached right now. Wait a moment and try again.",
        ),
    }
}

pub enum SavedImportUndo {
    Chariox(ImportUndo),
    PhoneBook(super::address_book::BookImportUndo),
}

pub const CARD_ID_PREFIX: &str = "card-";

/// The id a person is shown by: when a contact exists in both Chariox and the phone's address book,
/// keep the stored Chariox id so edits and deletes still refer to the stored contact.
pub fn primary_contact_id(person: &Person) -> &str {
    person
        .ids
        .iter()
        .find(|id| !id.starts_with(CARD_ID_PREFIX))
        .unwrap_or(&person.ids[0])
}

enum NamesFrom {
    Contacts(Arc<ShownContacts>),
    ContactsAndBook(Vec<ContactRecord>),
}

/// The address book's cards as contacts for one reading; nothing of them is stored.
pub fn records_of_cards(cards: &[CardNow]) -> impl Iterator<Item = ContactRecord> + '_ {
    cards.iter().map(|card| {
        let stamp = Stamp {
            ms: 0,
            n: 0,
            r: "0".repeat(16),
        };
        ContactRecord::new(
            format!("{CARD_ID_PREFIX}{}", card.uid),
            &details_on_card(&card.card),
            &stamp,
        )
    })
}

/// The address book's cards as contacts for import planning, carrying each card's existing photo
/// fingerprint so imports keep existing photos and stay idempotent on repeat imports.
pub fn records_of_cards_with_photos(cards: &[CardNow]) -> Vec<ContactRecord> {
    cards
        .iter()
        .map(|card| {
            let stamp = Stamp {
                ms: 0,
                n: 0,
                r: "0".repeat(16),
            };
            let mut details = details_on_card(&card.card);
            let parsed = crate::person_contacts::vcard::Card::parse(&card.card);
            if let Some(bytes) = parsed.photo_bytes() {
                details.photo = Some(crate::person_contacts::sha256_of(&bytes));
            } else if parsed.has_photo_line() {
                // Keep presence even if a photo is unreadable or oversized so import never overwrites it.
                details.photo = Some(format!("book-photo-{}", card.uid));
            }
            ContactRecord::new(format!("{CARD_ID_PREFIX}{}", card.uid), &details, &stamp)
        })
        .collect()
}
