//! The exchange between this machine's contacts and the phone's own address book. The address book is taken over when
//! the person says so; from then on each side gets the other's changes, one exchange at a time. The person can put the
//! address book back, and it then stays by itself.
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use crate::device::Followed;
use crate::durable_state::person_contacts::{BookExchange, ContactChange};
use crate::error::DaemonError;
use crate::local::ContactBookState;
use crate::person_contacts::{
    book_copy, changes_from_book, changes_to_book, known_from_before, sha256_of, vcard, BookCards,
    CardNow, CardsGone, ManyCardsGone,
};

use super::KernelRuntimeState;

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
    pub(super) fn address_book_is_followed(&self) -> bool {
        matches!(
            self.durable_state_store().person_contacts_exchange(),
            Ok(Some(BookExchange { ended: false, .. }))
        )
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

fn refusal(code: &str, message: &str) -> DaemonError {
    DaemonError::MachineRequest {
        code: code.to_owned(),
        message: message.to_owned(),
    }
}
