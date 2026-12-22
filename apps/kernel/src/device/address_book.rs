//! The phone's own address book as the contact exchange uses it: all cards at once, and one step at a time.
use super::contacts::{is_contact_not_found, refused, Contacts, EVERY_CONTACT, NO_FLAGS};
use super::{Bus, DeviceServices};
use crate::durable_state::person_contacts::{BookCard, ContactChange};
use crate::error::DaemonError;
use crate::person_contacts::{BookStep, CardNow};

impl DeviceServices {
    /// Every card as the address book holds it now.
    pub(crate) async fn address_book_cards(&self) -> Result<Vec<CardNow>, DaemonError> {
        let bus = self
            .request_bus(Bus::Session, self.environment.waits.call)
            .await?;
        let book = Contacts::new(&bus, None).open().await?;
        let cards = book.get_contact_list(EVERY_CONTACT).await.map_err(refused);
        let _ = book.close().await;
        Ok(cards?
            .into_iter()
            .filter_map(|card| {
                let uid = crate::person_contacts::vcard::Card::parse(&card).id()?;
                Some(CardNow { uid, card })
            })
            .collect())
    }

    /// Takes the steps in their order and hands on after each what is now agreed. A step whose card the phone's apps
    /// changed meanwhile is left out; the next exchange reads that change first. Between that look and the write
    /// there is a moment in which a change by a phone's app would be written over: the address book has no way to
    /// refuse a write to a card that moved on.
    pub(crate) async fn address_book_steps(
        &self,
        steps: Vec<BookStep>,
        mut agreed: impl FnMut(ContactChange) -> Result<(), DaemonError> + Send,
    ) -> Result<(), DaemonError> {
        if steps.is_empty() {
            return Ok(());
        }
        let bus = self
            .request_bus(Bus::Session, self.environment.waits.call)
            .await?;
        let book = Contacts::new(&bus, None).open().await?;
        let result = async {
            for step in steps {
                let is_still = |uid: String, before: String| {
                    let book = &book;
                    async move {
                        match book.get_contact(&uid).await {
                            Ok(card) => Ok(card == before),
                            Err(error) if is_contact_not_found(&error) => Ok(false),
                            Err(error) => Err(refused(error)),
                        }
                    }
                };
                // Agreed is the card as written here and not as read afterwards, so a change made right after it is
                // seen as a change.
                match step {
                    BookStep::Add {
                        contact_id,
                        card,
                        photo,
                    } => {
                        let uids = book
                            .create_contacts(&[card.as_str()], NO_FLAGS)
                            .await
                            .map_err(refused)?;
                        // Without a uid the next exchange finds the card by the contact's id in it.
                        if let Some(uid) = uids.into_iter().next() {
                            agreed(ContactChange::AgreeOnCard(BookCard {
                                uid,
                                contact_id,
                                card,
                                photo,
                            }))?;
                        }
                    }
                    BookStep::Change {
                        uid,
                        contact_id,
                        before,
                        card,
                        photo,
                    } => {
                        if is_still(uid.clone(), before).await? {
                            book.modify_contacts(&[card.as_str()], NO_FLAGS)
                                .await
                                .map_err(refused)?;
                            agreed(ContactChange::AgreeOnCard(BookCard {
                                uid,
                                contact_id,
                                card,
                                photo,
                            }))?;
                        }
                    }
                    BookStep::Remove { uid, before } => {
                        if is_still(uid.clone(), before).await? {
                            book.remove_contacts(&[uid.as_str()], NO_FLAGS)
                                .await
                                .map_err(refused)?;
                            agreed(ContactChange::ForgetCard { uid })?;
                        }
                    }
                }
            }
            Ok(())
        }
        .await;
        let _ = book.close().await;
        result
    }
}
