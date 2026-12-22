//! The exchange between this machine's contacts and the phone's own address book. It runs only after the person took
//! the address book over, one exchange at a time, whenever either side changed.
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::device::Followed;
use crate::durable_state::person_contacts::{BookExchange, ContactChange};
use crate::error::DaemonError;
use crate::local::DeviceArea;
use crate::person_contacts::{
    book_copy, changes_from_book, changes_to_book, BookCards, CardsGone, ManyCardsGone,
};

use super::KernelRuntimeState;

/// How long an exchange that failed waits for its next try, when nothing changes before.
const RETRY: Duration = Duration::from_secs(60);
/// Changes come in bursts, as from an import; one exchange takes them all.
const BURST: Duration = Duration::from_millis(300);

#[derive(Default)]
pub(crate) struct AddressBookLive {
    /// One exchange, take-over or way back at a time. Holds why the last exchange stopped, if it did.
    running: tokio::sync::Mutex<Option<ManyCardsGone>>,
    /// Wakes the exchange when a take-over began.
    began: tokio::sync::Notify,
}

/// What the person is told of the address book.
pub(crate) struct AddressBookState {
    pub(crate) exchange: Option<BookExchange>,
    /// Many cards are gone from the address book; nothing goes on until the person says what that means.
    pub(crate) gone: Option<ManyCardsGone>,
}

impl KernelRuntimeState {
    pub(crate) async fn address_book_state(&self) -> Result<AddressBookState, DaemonError> {
        let gone = *self.owned.address_book.running.lock().await;
        Ok(AddressBookState {
            exchange: self.durable_state_store().person_contacts_exchange()?,
            gone,
        })
    }

    /// The first take-over: a private copy of the whole address book, then every card as a contact. Nothing is
    /// written into the address book for a card it already has.
    pub(crate) async fn take_address_book_over(&self) -> Result<(), DaemonError> {
        let mut stopped = self.owned.address_book.running.lock().await;
        if self
            .durable_state_store()
            .person_contacts_exchange()?
            .is_some()
        {
            return Ok(());
        }
        let cards = self.owned.device.address_book_cards().await?;
        let now_ms = crate::session::unix_epoch_ms();
        let copy = book_copy::keep(
            &self.address_book_copies(),
            &format!("before-{now_ms}"),
            &cards,
        )
        .map_err(copy_error)?;
        self.durable_state_store().change_person_contacts(
            vec![ContactChange::BeginExchange(BookExchange {
                copy: copy.to_string_lossy().into_owned(),
                since_ms: now_ms,
            })],
            now_ms,
        )?;
        *stopped = None;
        *stopped = self
            .exchange_with_address_book(CardsGone::AskWhenMany)
            .await?;
        self.owned.address_book.began.notify_one();
        Ok(())
    }

    /// The way back: the address book as it was before the take-over, and no exchange any more. How it was until now
    /// is kept in a second copy, and the contacts here stay.
    pub(crate) async fn put_address_book_back(&self) -> Result<(), DaemonError> {
        let mut stopped = self.owned.address_book.running.lock().await;
        let Some(exchange) = self.durable_state_store().person_contacts_exchange()? else {
            return Err(refusal(
                "contacts_book_not_taken_over",
                "The phone's address book was not taken over, so there is nothing to put back.",
            ));
        };
        let copy = book_copy::read(Path::new(&exchange.copy)).map_err(copy_error)?;
        let now = self.owned.device.address_book_cards().await?;
        let now_ms = crate::session::unix_epoch_ms();
        book_copy::keep(
            &self.address_book_copies(),
            &format!("until-{now_ms}"),
            &now,
        )
        .map_err(copy_error)?;
        // Said again after a stop, this goes on where it was: what is back already needs no step.
        self.owned
            .device
            .address_book_steps(book_copy::steps_back(&copy, &now), |_| Ok(()))
            .await?;
        self.durable_state_store()
            .change_person_contacts(vec![ContactChange::EndExchange], now_ms)?;
        *stopped = None;
        Ok(())
    }

    /// The person's answer when many cards were gone: they were deleted on purpose, or the address book lost them and
    /// gets them again.
    pub(crate) async fn answer_cards_gone(&self, deleted: bool) -> Result<(), DaemonError> {
        let mut stopped = self.owned.address_book.running.lock().await;
        if stopped.is_none() {
            return Ok(());
        }
        *stopped = None;
        self.exchange_with_address_book(if deleted {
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
            let taken_over = matches!(
                self.durable_state_store().person_contacts_exchange(),
                Ok(Some(_))
            );
            if !taken_over {
                tokio::select! {
                    _ = shutdown.wait_for(|stopped| *stopped) => return,
                    () = self.owned.address_book.began.notified() => continue,
                }
            }
            // Followed only while it is taken over, and before the exchange, so no change falls in between.
            let mut book = self
                .owned
                .device
                .follow(Followed::Area(DeviceArea::Contacts));
            loop {
                let contacts = self.person_contacts_change_sequence();
                let mut stopped = self.owned.address_book.running.lock().await;
                if !matches!(
                    self.durable_state_store().person_contacts_exchange(),
                    Ok(Some(_))
                ) {
                    break;
                }
                let mut again = Duration::MAX;
                if stopped.is_none() {
                    match self
                        .exchange_with_address_book(CardsGone::AskWhenMany)
                        .await
                    {
                        Ok(gone) => *stopped = gone,
                        Err(error) => {
                            again = RETRY;
                            crate::logging::warn_with_fields(
                                "person_contacts.address_book",
                                "the exchange with the phone's address book failed; it is tried again",
                                serde_json::json!({ "code": crate::transport::kernel_protocol::map_kernel_error(&error).code }),
                            );
                        }
                    }
                }
                drop(stopped);
                tokio::select! {
                    _ = shutdown.wait_for(|stopped| *stopped) => return,
                    () = book.changed() => {}
                    () = self.wait_for_person_contacts_change_after(contacts) => {}
                    () = self.owned.address_book.began.notified() => {}
                    () = tokio::time::sleep(again.min(Duration::from_secs(60 * 60 * 24))) => {}
                }
                tokio::time::sleep(BURST).await;
            }
        }
    }

    /// The address book's changes in, then the store's out. Answers why it stopped before doing anything, if it did.
    async fn exchange_with_address_book(
        &self,
        when_gone: CardsGone,
    ) -> Result<Option<ManyCardsGone>, DaemonError> {
        let book = self.owned.device.address_book_cards().await?;
        let mut stopped = None;
        self.change_contact_records(|records| {
            let agreed = self.durable_state_store().person_contacts_book_cards()?;
            let new_id = || uuid::Uuid::new_v4().to_string();
            Ok(
                changes_from_book(&BookCards, &book, &agreed, records, when_gone, new_id)
                    .unwrap_or_else(|gone| {
                        stopped = Some(gone);
                        Vec::new()
                    }),
            )
        })?;
        if stopped.is_some() {
            return Ok(stopped);
        }
        let agreed = self.durable_state_store().person_contacts_book_cards()?;
        let steps =
            self.with_contact_records(|records| changes_to_book(&BookCards, &agreed, records))?;
        self.owned
            .device
            .address_book_steps(steps, |change| {
                self.durable_state_store()
                    .change_person_contacts(vec![change], crate::session::unix_epoch_ms())
                    .map(|_| ())
            })
            .await?;
        Ok(None)
    }

    fn address_book_copies(&self) -> PathBuf {
        self.owned
            .config_projection
            .snapshot()
            .person_asset_root()
            .with_file_name("address-book-copies")
    }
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
