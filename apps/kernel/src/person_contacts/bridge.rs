//! What this machine's own address book and the contact store owe each other. The address book stays the phone
//! apps' own and complete; each card in it is one contact here. Both directions compare with the card both last
//! agreed on, so either side's change is known as its change, and doing a step again after a stop does nothing more.
//!
//! First the address book's changes come in (`changes_from_book`), then what the store has more goes out
//! (`changes_to_book`).
use super::record::keyed;
use super::{ContactRecord, Details, Item};
use crate::durable_state::person_contacts::{BookCard, ContactChange};
use std::collections::{BTreeMap, BTreeSet};

/// This many cards gone at once, and at least a quarter of all, is an address book that was emptied, replaced or
/// not read whole, and not a person deleting contacts.
const MANY_GONE: usize = 10;

/// How a card reads and is written; the address book's format stays with the address book.
pub(crate) trait Cards {
    fn details(&self, card: &str) -> Details;
    /// `card`, or a new one, holding `details`; what else the card says stays as it is.
    fn with_details(&self, card: Option<&str>, details: &Details, contact_id: &str) -> String;
    /// The contact a card was made for here, when it says so.
    fn contact_id(&self, card: &str) -> Option<String>;
}

/// A card as the address book holds it now.
pub(crate) struct CardNow {
    pub(crate) uid: String,
    pub(crate) card: String,
}

/// Why nothing was taken over from the address book.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ManyCardsGone {
    pub(crate) known: usize,
    pub(crate) gone: usize,
}

/// The address book's changes since the last agreement, as changes to the store. `new_id` names a contact that is
/// new here.
pub(crate) fn changes_from_book(
    cards: &impl Cards,
    book: &[CardNow],
    agreed: &[BookCard],
    records: &[ContactRecord],
    mut new_id: impl FnMut() -> String,
) -> Result<Vec<ContactChange>, ManyCardsGone> {
    let present: BTreeSet<&str> = book.iter().map(|card| card.uid.as_str()).collect();
    let gone: Vec<&BookCard> = agreed
        .iter()
        .filter(|card| !present.contains(card.uid.as_str()))
        .collect();
    if gone.len() >= MANY_GONE && gone.len() * 4 >= agreed.len() {
        return Err(ManyCardsGone {
            known: agreed.len(),
            gone: gone.len(),
        });
    }
    let by_uid: BTreeMap<&str, &BookCard> = agreed
        .iter()
        .map(|card| (card.uid.as_str(), card))
        .collect();
    let mut linked: BTreeSet<&str> = agreed.iter().map(|card| card.contact_id.as_str()).collect();
    let stored: BTreeMap<&str, &ContactRecord> =
        records.iter().map(|record| (record.id(), record)).collect();

    let mut changes = Vec::new();
    for now in book {
        let contact_id = match by_uid.get(now.uid.as_str()) {
            Some(before) if before.card == now.card => continue,
            Some(before) => {
                changes.push(ContactChange::Write {
                    id: before.contact_id.clone(),
                    was: cards.details(&before.card),
                    now: cards.details(&now.card),
                });
                before.contact_id.clone()
            }
            // Written from here, and stopped before that was noted: the contact is there already.
            None => match cards
                .contact_id(&now.card)
                .and_then(|id| stored.get_key_value(id.as_str()))
                .filter(|(id, _)| !linked.contains(*id))
            {
                Some((id, record)) => {
                    linked.insert(id);
                    // As it was written from here, so only what the phone's apps changed since then counts.
                    let written = cards.with_details(None, &record.details(), id);
                    changes.push(ContactChange::Write {
                        id: (*id).to_owned(),
                        was: cards.details(&written),
                        now: cards.details(&now.card),
                    });
                    (*id).to_owned()
                }
                None => {
                    let id = new_id();
                    changes.push(ContactChange::Create {
                        id: id.clone(),
                        details: cards.details(&now.card),
                    });
                    id
                }
            },
        };
        changes.push(ContactChange::AgreeOnCard(BookCard {
            uid: now.uid.clone(),
            contact_id,
            card: now.card.clone(),
        }));
    }
    for card in gone {
        // Whoever deleted the card had not seen a change that was still to go there: the contact stays, and its
        // card is added again.
        let had_seen_all = stored.get(card.contact_id.as_str()).is_some_and(|record| {
            on_a_card(&record.details()) == on_a_card(&cards.details(&card.card))
        });
        if had_seen_all {
            changes.push(ContactChange::Delete {
                id: card.contact_id.clone(),
            });
        }
        changes.push(ContactChange::ForgetCard {
            uid: card.uid.clone(),
        });
    }
    Ok(changes)
}

/// One step in the address book, then what both agreed on after it.
#[derive(PartialEq, Eq)]
pub(crate) enum BookStep {
    Add {
        contact_id: String,
        card: String,
    },
    /// Only while the address book still holds `before`: a card the phone's apps changed meanwhile is read first.
    Change {
        uid: String,
        contact_id: String,
        before: String,
        card: String,
    },
    Remove {
        uid: String,
        before: String,
    },
}

/// What the address book must still take in to hold the store's contacts. Called after the address book's own
/// changes were stored.
pub(crate) fn changes_to_book(
    cards: &impl Cards,
    agreed: &[BookCard],
    records: &[ContactRecord],
) -> Vec<BookStep> {
    let by_contact: BTreeMap<&str, &BookCard> = agreed
        .iter()
        .map(|card| (card.contact_id.as_str(), card))
        .collect();
    records
        .iter()
        .filter_map(|record| {
            let held = by_contact.get(record.id());
            match (held, record.is_deleted()) {
                (None, true) => None,
                (Some(held), true) => Some(BookStep::Remove {
                    uid: held.uid.clone(),
                    before: held.card.clone(),
                }),
                (None, false) => Some(BookStep::Add {
                    contact_id: record.id().to_owned(),
                    card: cards.with_details(None, &record.details(), record.id()),
                }),
                (Some(held), false) => {
                    let details = record.details();
                    // A card that says the same is left alone, however it says it.
                    (on_a_card(&details) != on_a_card(&cards.details(&held.card))).then(|| {
                        BookStep::Change {
                            uid: held.uid.clone(),
                            contact_id: record.id().to_owned(),
                            before: held.card.clone(),
                            card: cards.with_details(Some(&held.card), &details, record.id()),
                        }
                    })
                }
            }
        })
        .collect()
}

/// What of a contact a card can say, in a card's order. A card may say a number twice, under two labels; a contact
/// has it once.
fn on_a_card(details: &Details) -> Details {
    let mut items: Vec<Item> = keyed(&details.items)
        .into_iter()
        .map(|(_, item)| item.clone())
        .filter(|item| !matches!(item, Item::Handle(_) | Item::NotSameAs(_)))
        .collect();
    items.sort_by_key(|item| match item {
        Item::Phone(_) => 0,
        Item::Email(_) => 1,
        Item::Alias(_) => 2,
        Item::CardLine(_) | Item::Handle(_) | Item::NotSameAs(_) => 3,
    });
    Details {
        photo: None,
        items,
        ..details.clone()
    }
}
