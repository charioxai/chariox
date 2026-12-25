//! The exchange between this machine's contacts and the phone's own address book. The address book is taken over when
//! the person says so; from then on each side gets the other's changes, one exchange at a time. The person can put the
//! address book back, and it then stays by itself.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use crate::device::Followed;
use crate::durable_state::person_contacts::{BookCard, BookExchange, ContactChange};
use crate::error::DaemonError;
use crate::local::{ContactBookState, ContactDetails, PersonContact};
use crate::person_contacts::{
    book_copy, card_with_details, changes_from_book, changes_to_book, details_on_card,
    known_from_before, sha256_of, vcard, BookCards, BookStep, CardNow, CardsGone, ContactRecord,
    Details, ManyCardsGone,
};
use crate::person_doc::Stamp;

use super::person_contacts::{book_missing_error, BookMissing, CARD_ID_PREFIX};
use super::KernelRuntimeState;

/// Where a contact write goes on this machine right now.
pub(crate) enum ContactWriteTarget {
    /// This phone has its own address book and has not taken it over: write directly to the phone's
    /// address book so nothing enters Chariox's store or syncs to other machines. Holds the cards read
    /// during the check so callers do not issue a second full D-Bus read.
    PhoneAddressBook(Vec<CardNow>),
    /// Either the address book is taken over, or this machine has no phone address book (laptop/server):
    /// write to Chariox's own contact store.
    CharioxStore,
}

/// What a vCard import into the phone's address book did, so it can be undone without touching SQLite.
#[derive(Default)]
pub(crate) struct BookImportUndo {
    added: Vec<(String, String)>,
    changed: Vec<(String, String, String)>,
}

/// How long something that failed waits for its next try, when nothing changes before.
const RETRY: Duration = Duration::from_secs(60);
/// A machine without an address book may get one while it runs.
const LOOK_AGAIN: Duration = Duration::from_secs(10 * 60);
/// So often the way back begins anew when a card changed under it.
const WAY_BACK_TRIES: usize = 5;
/// Changes come in bursts, as from an import; one exchange takes them all.
const BURST: Duration = Duration::from_millis(300);

#[derive(Default)]
pub(crate) struct AddressBookLive {
    /// One exchange, take-over or way back at a time.
    running: tokio::sync::Mutex<()>,
    /// Read by whoever asks how it stands, also while one runs.
    now: Mutex<Now>,
    /// Wakes the exchange when the person took the address book over.
    began: tokio::sync::Notify,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Now {
    #[default]
    Idle,
    TakingOver,
    /// The last take-over changed nothing.
    TakeOverFailed,
    NoAddressBook,
    /// Nothing goes on until the person says what it means.
    ManyGone(ManyCardsGone),
}

impl KernelRuntimeState {
    pub(crate) fn address_book_state(&self) -> Result<ContactBookState, DaemonError> {
        let count = |count: usize| u32::try_from(count).unwrap_or(u32::MAX);
        let exchange = self.durable_state_store().person_contacts_exchange()?;
        Ok(match (exchange, self.address_book_now()) {
            (_, Now::TakingOver) => ContactBookState::TakingOver,
            (Some(BookExchange { ended: true, .. }), _) => ContactBookState::PutBack,
            (Some(exchange), Now::ManyGone(gone)) => ContactBookState::ManyGone {
                since_ms: exchange.since_ms,
                known: count(gone.known),
                gone: count(gone.gone),
            },
            (Some(exchange), _) => ContactBookState::TakenOver {
                since_ms: exchange.since_ms,
            },
            (None, Now::TakeOverFailed) => ContactBookState::TakeOverFailed,
            (None, Now::NoAddressBook) => ContactBookState::NoAddressBook,
            (None, _) => ContactBookState::NotTakenOver,
        })
    }

    /// Whether the contacts here follow the address book. While they do not, a name may be known only there.
    pub(crate) fn address_book_is_followed(&self) -> bool {
        matches!(
            self.durable_state_store().person_contacts_exchange(),
            Ok(Some(BookExchange { ended: false, .. }))
        )
    }

    /// Single rule deciding where contact writes go:
    /// while the phone's address book is not taken over (or was put back), IT is the store on this phone;
    /// after a takeover (or on machines without a phone address book), Chariox's store is.
    /// Never falls back silently to Chariox's store when the phone's address book cannot be reached.
    pub(crate) async fn contact_write_target(&self) -> Result<ContactWriteTarget, DaemonError> {
        if self.address_book_is_followed() {
            return Ok(ContactWriteTarget::CharioxStore);
        }
        match self.owned.device.address_book_cards().await {
            Ok(cards) => Ok(ContactWriteTarget::PhoneAddressBook(cards)),
            Err(error) if address_book_is_absent(&error) => Ok(ContactWriteTarget::CharioxStore),
            Err(error) if no_session_yet(&error) => {
                if self.owned.device.address_book_comes_with_a_session() {
                    Err(book_missing_refusal(BookMissing::NotLoadedYet))
                } else {
                    Ok(ContactWriteTarget::CharioxStore)
                }
            }
            Err(_) => Err(book_missing_refusal(BookMissing::Unreadable)),
        }
    }

    /// Reads the phone's address book cards for a direct write or import, refusing with one plain sentence if unreachable.
    async fn book_cards_for_write(&self) -> Result<Vec<CardNow>, DaemonError> {
        self.owned
            .device
            .address_book_cards()
            .await
            .map_err(|error| self.map_book_write_error(error))
    }

    /// Creates one card directly in the phone's address book. Writes nothing to Chariox's store.
    pub(crate) async fn create_book_card(
        &self,
        details: &Details,
    ) -> Result<PersonContact, DaemonError> {
        let _running = self.owned.address_book.running.lock().await;
        if self.address_book_is_followed() {
            return Err(book_card_changed());
        }
        let photo = details
            .photo
            .as_deref()
            .and_then(|sha256| self.contact_photo(sha256));
        let card = card_with_details(None, details, photo.as_deref());
        let mut created_uid: Option<String> = None;
        self.owned
            .device
            .address_book_steps(
                vec![BookStep::Add {
                    contact_id: String::new(),
                    card: card.clone(),
                    photo: None,
                }],
                |change| {
                    if let ContactChange::AgreeOnCard(BookCard { uid, .. }) = change {
                        created_uid = Some(uid);
                    }
                    Ok(())
                },
            )
            .await
            .map_err(|error| self.map_book_write_error(error))?;
        let uid = created_uid.ok_or_else(|| book_missing_refusal(BookMissing::Unreadable))?;
        self.record_book_write();
        Ok(PersonContact {
            id: format!("{CARD_ID_PREFIX}{uid}"),
            details: ContactDetails::from(&details_on_card(&card)),
        })
    }

    /// Updates one card directly in the phone's address book, preserving any existing photo, unknown vCard fields,
    /// and (when `was` is provided) concurrent edits made while the editor was open.
    /// Writes nothing to Chariox's store.
    pub(crate) async fn update_book_card(
        &self,
        uid: &str,
        was: Option<Details>,
        now: &Details,
    ) -> Result<PersonContact, DaemonError> {
        let _running = self.owned.address_book.running.lock().await;
        if self.address_book_is_followed() {
            return Err(book_card_not_found());
        }
        let cards = self.book_cards_for_write().await?;
        let current = cards
            .into_iter()
            .find(|card| card.uid == uid)
            .ok_or_else(book_card_not_found)?;
        let merged = match was {
            Some(was) => {
                let current_details = details_on_card(&current.card);
                let mut record = ContactRecord::new(
                    uid.to_owned(),
                    &current_details,
                    &Stamp {
                        ms: 1,
                        n: 0,
                        r: "0".repeat(16),
                    },
                );
                record.write(
                    &was,
                    now,
                    &Stamp {
                        ms: 2,
                        n: 0,
                        r: "1".repeat(16),
                    },
                );
                record.details()
            }
            None => now.clone(),
        };
        let photo = merged
            .photo
            .as_deref()
            .and_then(|sha256| self.contact_photo(sha256));
        let updated = card_with_details(Some(&current.card), &merged, photo.as_deref());
        let left_out = self
            .owned
            .device
            .address_book_steps(
                vec![BookStep::Change {
                    uid: uid.to_owned(),
                    contact_id: String::new(),
                    before: current.card,
                    card: updated.clone(),
                    photo: None,
                }],
                |_| Ok(()),
            )
            .await
            .map_err(|error| self.map_book_write_error(error))?;
        if left_out > 0 {
            return Err(book_card_changed());
        }
        self.record_book_write();
        Ok(PersonContact {
            id: format!("{CARD_ID_PREFIX}{uid}"),
            details: ContactDetails::from(&details_on_card(&updated)),
        })
    }

    /// Deletes one card directly from the phone's address book. Writes nothing to Chariox's store.
    pub(crate) async fn delete_book_card(&self, uid: &str) -> Result<(), DaemonError> {
        let _running = self.owned.address_book.running.lock().await;
        if self.address_book_is_followed() {
            return Err(book_card_not_found());
        }
        let cards = self.book_cards_for_write().await?;
        let current = cards
            .into_iter()
            .find(|card| card.uid == uid)
            .ok_or_else(book_card_not_found)?;
        let left_out = self
            .owned
            .device
            .address_book_steps(
                vec![BookStep::Remove {
                    uid: uid.to_owned(),
                    before: current.card,
                }],
                |_| Ok(()),
            )
            .await
            .map_err(|error| self.map_book_write_error(error))?;
        if left_out > 0 {
            return Err(book_card_changed());
        }
        self.record_book_write();
        Ok(())
    }

    /// Applies planned vCard import changes directly to the phone's address book. Writes nothing to Chariox's store.
    pub(crate) async fn apply_book_import(
        &self,
        cards: &[CardNow],
        changes: Vec<ContactChange>,
        photos: &HashMap<String, Vec<u8>>,
    ) -> Result<BookImportUndo, DaemonError> {
        let _running = self.owned.address_book.running.lock().await;
        if self.address_book_is_followed() {
            return Err(book_card_changed());
        }
        let by_uid: HashMap<&str, &str> = cards
            .iter()
            .map(|card| (card.uid.as_str(), card.card.as_str()))
            .collect();
        let mut steps = Vec::new();
        let mut before_by_uid: HashMap<String, String> = HashMap::new();
        for change in changes {
            match change {
                ContactChange::Create { details, .. } => {
                    let photo = details
                        .photo
                        .as_deref()
                        .and_then(|sha| photos.get(sha))
                        .map(Vec::as_slice);
                    let card = card_with_details(None, &details, photo);
                    steps.push(BookStep::Add {
                        contact_id: String::new(),
                        card,
                        photo: None,
                    });
                }
                ContactChange::Write { id, now, .. } => {
                    let Some(uid) = id.strip_prefix(CARD_ID_PREFIX) else {
                        continue;
                    };
                    let Some(&before) = by_uid.get(uid) else {
                        continue;
                    };
                    // Never overwrite an existing EDS card's photo during an import merge.
                    let photo = (!vcard::Card::parse(before).has_photo_line())
                        .then(|| {
                            now.photo
                                .as_deref()
                                .and_then(|sha| photos.get(sha))
                                .map(Vec::as_slice)
                        })
                        .flatten();
                    let card = card_with_details(Some(before), &now, photo);
                    before_by_uid.insert(uid.to_owned(), before.to_owned());
                    steps.push(BookStep::Change {
                        uid: uid.to_owned(),
                        contact_id: String::new(),
                        before: before.to_owned(),
                        card,
                        photo: None,
                    });
                }
                _ => {}
            }
        }
        let mut added_uids = Vec::new();
        let mut changed_before: Vec<(String, String)> = Vec::new();
        self.owned
            .device
            .address_book_steps(steps, |change| {
                if let ContactChange::AgreeOnCard(BookCard { uid, .. }) = change {
                    if let Some(before) = before_by_uid.remove(&uid) {
                        changed_before.push((uid, before));
                    } else {
                        added_uids.push(uid);
                    }
                }
                Ok(())
            })
            .await
            .map_err(|error| self.map_book_write_error(error))?;
        let mut undo = BookImportUndo::default();
        if !added_uids.is_empty() || !changed_before.is_empty() {
            // Read back the stored cards (with EDS-assigned UID/REV) so undo's `is_same_card` check matches.
            let stored: HashMap<String, String> = self
                .book_cards_for_write()
                .await?
                .into_iter()
                .map(|card| (card.uid, card.card))
                .collect();
            for uid in added_uids {
                if let Some(card) = stored.get(&uid) {
                    undo.added.push((uid, card.clone()));
                }
            }
            for (uid, before) in changed_before {
                if let Some(after) = stored.get(&uid) {
                    undo.changed.push((uid, before, after.clone()));
                }
            }
            self.record_book_write();
        }
        Ok(undo)
    }

    /// Undoes a previous vCard import into the phone's address book. Writes nothing to Chariox's store.
    pub(super) async fn undo_book_import(
        &self,
        undo: &BookImportUndo,
    ) -> Result<(usize, usize, usize), DaemonError> {
        let _running = self.owned.address_book.running.lock().await;
        if self.address_book_is_followed() {
            return Err(book_card_changed());
        }
        let mut steps = Vec::with_capacity(undo.added.len() + undo.changed.len());
        for (uid, card) in &undo.added {
            steps.push(BookStep::Remove {
                uid: uid.clone(),
                before: card.clone(),
            });
        }
        for (uid, before, after) in &undo.changed {
            steps.push(BookStep::Change {
                uid: uid.clone(),
                contact_id: String::new(),
                before: after.clone(),
                card: before.clone(),
                photo: None,
            });
        }
        let mut removed = 0usize;
        let mut restored = 0usize;
        let kept = self
            .owned
            .device
            .address_book_steps(steps, |change| {
                match change {
                    ContactChange::ForgetCard { .. } => removed += 1,
                    ContactChange::AgreeOnCard(_) => restored += 1,
                    _ => {}
                }
                Ok(())
            })
            .await
            .map_err(|error| self.map_book_write_error(error))?;
        if removed > 0 || restored > 0 {
            self.record_book_write();
        }
        Ok((removed, restored, kept))
    }

    fn map_book_write_error(&self, error: DaemonError) -> DaemonError {
        if no_session_yet(&error) && self.owned.device.address_book_comes_with_a_session() {
            return book_missing_refusal(BookMissing::NotLoadedYet);
        }
        if address_book_is_absent(&error) {
            return book_card_not_found();
        }
        book_missing_refusal(BookMissing::Unreadable)
    }

    fn address_book_now(&self) -> Now {
        *self
            .owned
            .address_book
            .now
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Says how it stands; those who watch the contacts read it again.
    fn set_address_book_now(&self, now: Now) {
        let before = std::mem::replace(
            &mut *self
                .owned
                .address_book
                .now
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
            now,
        );
        if before != now {
            self.person_contacts_moved();
        }
    }

    /// The person's wish to take the address book over, also after it was put back.
    pub(crate) async fn take_address_book_over(&self) -> Result<(), DaemonError> {
        self.take_over().await?;
        self.owned.address_book.began.notify_one();
        Ok(())
    }

    /// A private copy of the whole address book, then every card as a contact, all stored together or nothing.
    /// Nothing is written into the address book.
    async fn take_over(&self) -> Result<(), DaemonError> {
        let _running = self.owned.address_book.running.lock().await;
        let exchange = self.durable_state_store().person_contacts_exchange()?;
        if exchange.is_some_and(|exchange| !exchange.ended) {
            return Ok(());
        }
        self.set_address_book_now(Now::TakingOver);
        let taken = self.copy_and_take_in().await;
        self.set_address_book_now(match &taken {
            Ok(()) => Now::Idle,
            Err(error) if address_book_is_absent(error) || no_session_yet(error) => {
                Now::NoAddressBook
            }
            Err(_) => Now::TakeOverFailed,
        });
        taken
    }

    async fn copy_and_take_in(&self) -> Result<(), DaemonError> {
        let cards = self.owned.device.address_book_cards().await?;
        let since_ms = crate::session::unix_epoch_ms();
        let copy = self.keep_copy(&format!("before-{since_ms}"), &cards)?;
        let begin = ContactChange::BeginExchange(BookExchange {
            copy: copy.to_string_lossy().into_owned(),
            since_ms,
            ended: false,
        });
        let cards = self.keep_photos(cards).await?;
        self.take_in(&cards, CardsGone::AskWhenMany, Some(begin))
            .map(|_| ())
    }

    /// The way back: the address book as it was before the take-over, and no exchange any more. How it was until now
    /// is kept in a second copy, and the contacts here stay.
    pub(crate) async fn put_address_book_back(&self) -> Result<(), DaemonError> {
        let _running = self.owned.address_book.running.lock().await;
        let exchange = self
            .durable_state_store()
            .person_contacts_exchange()?
            .filter(|exchange| !exchange.ended)
            .ok_or_else(|| {
                refusal(
                    "contacts_book_not_taken_over",
                    "The phone's address book is by itself already, so there is nothing to put back.",
                )
            })?;
        let copy = book_copy::read(Path::new(&exchange.copy)).map_err(copy_error)?;
        let mut now = self.owned.device.address_book_cards().await?;
        self.keep_copy(&format!("until-{}", crate::session::unix_epoch_ms()), &now)?;
        // Said again after a stop, this goes on where it was: what is back already needs no step. A card that a
        // phone's app changes meanwhile is looked at again.
        for tries_left in (0..WAY_BACK_TRIES).rev() {
            let steps = book_copy::steps_back(&copy, &now);
            let left_out = self
                .owned
                .device
                .address_book_steps(steps, |_| Ok(()))
                .await?;
            if left_out == 0 {
                break;
            }
            if tries_left == 0 {
                return Err(refusal(
                    "contacts_unavailable",
                    "The phone's address book kept changing while it was put back. Try again in a moment.",
                ));
            }
            now = self.owned.device.address_book_cards().await?;
        }
        self.change_contact_records(|records| {
            let agreed = self.durable_state_store().person_contacts_book_cards()?;
            let links = book_copy::links_back(&copy, &agreed, records);
            Ok(vec![ContactChange::EndExchange(links)])
        })?;
        self.set_address_book_now(Now::Idle);
        self.person_contacts_moved();
        Ok(())
    }

    /// The person's answer when many cards were gone: they were deleted on purpose, or the address book lost them and
    /// gets them again.
    pub(crate) async fn answer_cards_gone(&self, deleted: bool) -> Result<(), DaemonError> {
        let _running = self.owned.address_book.running.lock().await;
        if !matches!(self.address_book_now(), Now::ManyGone(_)) {
            return Ok(());
        }
        self.exchange(if deleted {
            CardsGone::Delete
        } else {
            CardsGone::AddAgain
        })
        .await
        .map(|_| ())
    }

    /// Runs until shutdown.
    pub(crate) async fn run_address_book_exchange(
        self,
        mut shutdown: tokio::sync::watch::Receiver<bool>,
    ) {
        loop {
            let again = match self.durable_state_store().person_contacts_exchange() {
                Ok(Some(exchange)) if !exchange.ended => {
                    if self.follow_address_book(&mut shutdown).await {
                        return;
                    }
                    continue;
                }
                // The person put it back.
                Ok(Some(_)) => None,
                Ok(None) => self.look_for_address_book().await,
                Err(error) => {
                    warn("the contact store cannot be read", &error);
                    Some(RETRY)
                }
            };
            tokio::select! {
                _ = shutdown.wait_for(|stopped| *stopped) => return,
                () = self.owned.address_book.began.notified() => {}
                () = after(again) => {}
            }
        }
    }

    /// Says whether there is an address book to take over. Answers when to look again.
    async fn look_for_address_book(&self) -> Option<Duration> {
        let _running = self.owned.address_book.running.lock().await;
        let failed = self.address_book_now() == Now::TakeOverFailed;
        let (now, again) = match self.owned.device.address_book_cards().await {
            Err(error) if address_book_is_absent(&error) => (Now::NoAddressBook, Some(LOOK_AGAIN)),
            Err(error) if no_session_yet(&error) => (Now::NoAddressBook, Some(RETRY)),
            _ if failed => (Now::TakeOverFailed, None),
            _ => (Now::Idle, None),
        };
        self.set_address_book_now(now);
        again
    }

    /// Exchanges whenever either side changed. Answers whether the machine shuts down; otherwise the person put the
    /// address book back.
    async fn follow_address_book(&self, shutdown: &mut tokio::sync::watch::Receiver<bool>) -> bool {
        // Before the first exchange, so no change falls in between.
        let mut book = self.owned.device.follow(Followed::AddressBook);
        loop {
            let contacts = self.person_contacts_change_sequence();
            let running = self.owned.address_book.running.lock().await;
            if !self.address_book_is_followed() {
                return false;
            }
            let mut again = None;
            if !matches!(self.address_book_now(), Now::ManyGone(_)) {
                match self.exchange(CardsGone::AskWhenMany).await {
                    Ok(0) => {}
                    // The address book tells of the change that was in the way, unless that was lost.
                    Ok(_) => again = Some(RETRY),
                    Err(error) => {
                        warn(
                            "the exchange with the phone's address book failed; it is tried again",
                            &error,
                        );
                        again = Some(RETRY);
                    }
                }
            }
            drop(running);
            tokio::select! {
                _ = shutdown.wait_for(|stopped| *stopped) => return true,
                () = book.changed() => {}
                () = self.wait_for_person_contacts_change_after(contacts) => {}
                () = after(again) => {}
            }
            tokio::time::sleep(BURST).await;
        }
    }

    /// The address book's changes in, then the store's out. Answers how many of those wait for the next exchange.
    async fn exchange(&self, when_gone: CardsGone) -> Result<usize, DaemonError> {
        let book = self.owned.device.address_book_cards().await?;
        let book = self.keep_photos(book).await?;
        if let Err(gone) = self.take_in(&book, when_gone, None)? {
            self.set_address_book_now(Now::ManyGone(gone));
            return Ok(0);
        }
        self.set_address_book_now(Now::Idle);
        let agreed = self.durable_state_store().person_contacts_book_cards()?;
        let steps = self.with_contact_records(|records| {
            changes_to_book(
                &BookCards(&|sha256| self.contact_photo(sha256)),
                &agreed,
                records,
            )
        })?;
        self.owned
            .device
            .address_book_steps(steps, |change| {
                self.durable_state_store()
                    .change_person_contacts(vec![change], crate::session::unix_epoch_ms())
                    .map(|_| ())
            })
            .await
    }

    /// Stores what the address book changed, together with the `begin` of a take-over; nothing when many cards are
    /// gone.
    fn take_in(
        &self,
        book: &[CardNow],
        when_gone: CardsGone,
        begin: Option<ContactChange>,
    ) -> Result<Result<(), ManyCardsGone>, DaemonError> {
        let mut result = Ok(());
        self.change_contact_records(|records| {
            let mut agreed = self.durable_state_store().person_contacts_book_cards()?;
            let new_id = || uuid::Uuid::new_v4().to_string();
            let mut changes = Vec::new();
            if let Some(begin) = begin {
                let (hold, forget) = known_from_before(agreed, book, records);
                agreed = hold;
                changes.push(begin);
                changes.extend(forget);
            }
            match changes_from_book(
                &BookCards(&|sha256| self.contact_photo(sha256)),
                book,
                &agreed,
                records,
                when_gone,
                new_id,
            ) {
                Ok(from_book) => changes.extend(from_book),
                Err(gone) => {
                    result = Err(gone);
                    changes.clear();
                }
            }
            Ok(changes)
        })?;
        Ok(result)
    }

    /// Keeps the photos of the cards that changed, before a contact names them.
    async fn keep_photos(&self, book: Vec<CardNow>) -> Result<Vec<CardNow>, DaemonError> {
        let state = self.clone();
        let kept = tokio::task::spawn_blocking(move || {
            let agreed = state.durable_state_store().person_contacts_book_cards()?;
            let known: std::collections::BTreeMap<&str, &str> = agreed
                .iter()
                .map(|card| (card.uid.as_str(), card.card.as_str()))
                .collect();
            let assets = state.person_assets();
            for card in &book {
                let before = known.get(card.uid.as_str());
                if before.is_some_and(|before| vcard::is_same_card(before, &card.card)) {
                    continue;
                }
                let Some(photo) = vcard::Card::parse(&card.card).photo_bytes() else {
                    continue;
                };
                match assets.store_validated_batch(&[(sha256_of(&photo), photo)]) {
                    // The contact comes without this photo, and the card keeps it.
                    Err(error) if code(&error) == crate::person_assets::FULL => {
                        warn("there is no room for a contact's photo", &error);
                    }
                    kept => kept?,
                }
            }
            Ok(book)
        });
        kept.await.map_err(|_| {
            refusal(
                "contacts_photos_failed",
                "The photos of the phone's address book could not be kept. It is tried again.",
            )
        })?
    }

    /// A photo as a card can hold it.
    pub(crate) fn contact_photo(&self, sha256: &str) -> Option<Vec<u8>> {
        let assets = self.person_assets();
        let size = assets.read(sha256, 0).ok()?.size;
        (size <= vcard::MAX_PHOTO_BYTES as u64)
            .then(|| assets.read_all(sha256).ok())
            .flatten()
            .filter(|photo| vcard::is_photo(photo))
    }

    fn keep_copy(&self, name: &str, cards: &[CardNow]) -> Result<PathBuf, DaemonError> {
        let directory = self
            .owned
            .config_projection
            .snapshot()
            .person_asset_root()
            .with_file_name("address-book-copies");
        book_copy::keep(&directory, name, cards).map_err(copy_error)
    }
}

async fn after(wait: Option<Duration>) {
    match wait {
        Some(wait) => tokio::time::sleep(wait).await,
        None => std::future::pending().await,
    }
}

pub(super) fn address_book_is_absent(error: &DaemonError) -> bool {
    code(error) == "contacts_absent"
}

/// A server never has a desktop session, and a phone's may start after this.
pub(super) fn no_session_yet(error: &DaemonError) -> bool {
    code(error) == "device_bus_unavailable"
}

fn code(error: &DaemonError) -> String {
    crate::transport::kernel_protocol::map_kernel_error(error).code
}

fn warn(message: &str, error: &DaemonError) {
    crate::logging::warn_with_fields(
        "person_contacts.address_book",
        message,
        serde_json::json!({ "code": code(error) }),
    );
}

fn copy_error(error: std::io::Error) -> DaemonError {
    crate::logging::warn_with_fields(
        "person_contacts.address_book",
        "the copy of the phone's address book failed",
        serde_json::json!({ "error": error.kind().to_string() }),
    );
    refusal(
        "contacts_book_copy_failed",
        "The copy of the phone's address book could not be written or read. Nothing was changed. Check that the disk has space and try again.",
    )
}

fn book_missing_refusal(missing: BookMissing) -> DaemonError {
    let (code, message) = book_missing_error(missing);
    refusal(code, message)
}

fn book_card_not_found() -> DaemonError {
    refusal(
        "contacts_not_found",
        "There is no contact with that id. Read the list again and use an id it shows.",
    )
}

fn book_card_changed() -> DaemonError {
    refusal(
        "contacts_changed",
        "That contact changed in the phone's address book while you edited it. Open it again and try once more.",
    )
}

fn refusal(code: &str, message: &str) -> DaemonError {
    DaemonError::MachineRequest {
        code: code.to_owned(),
        message: message.to_owned(),
    }
}
