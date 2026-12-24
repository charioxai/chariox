//! What this machine's own address book and the contact store owe each other. The address book stays the phone
//! apps' own and complete; each card in it is one contact here. Both directions compare with the card both last
//! agreed on, so either side's change is known as its change, and doing a step again after a stop does nothing more.
//!
//! First the address book's changes come in (`changes_from_book`), then what the store has more goes out
//! (`changes_to_book`).
use super::record::keyed;
use super::vcard::is_same_card;
use super::{ContactRecord, Details, Item};
use crate::durable_state::person_contacts::{BookCard, ContactChange};
use std::collections::{BTreeMap, BTreeSet};

/// This many cards gone at once, and at least a quarter of all, is an address book that was emptied, replaced or
/// not read whole, and not a person deleting contacts.
const MANY_GONE: usize = 10;

/// How a card reads and is written; the address book's format stays with the address book.
pub(crate) trait Cards {
    /// Without the photo, which takes reading a file.
    fn details(&self, card: &str) -> Details;
    /// The sha256 of the card's photo. For a photo that cannot be read here it is `before`, the one agreed on, so
    /// no contact loses its photo over that.
    fn photo(&self, card: &str, before: Option<&str>) -> Option<String>;
    /// `card`, or a new one, holding `details`; what else the card says stays as it is. The photo is written only
    /// `with_photo`, and a photo that is not on this machine is left out.
    fn with_details(
        &self,
        card: Option<&str>,
        details: &Details,
        contact_id: &str,
        with_photo: bool,
    ) -> String;
    /// The contact a card was made for here, when it says so.
    fn contact_id(&self, card: &str) -> Option<String>;
}

/// A card as the address book holds it now.
pub(crate) struct CardNow {
    pub(crate) uid: String,
    pub(crate) card: String,
}

/// Why nothing was taken over from the address book.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ManyCardsGone {
    pub(crate) known: usize,
    pub(crate) gone: usize,
}

/// What cards mean that are gone from the address book.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CardsGone {
    /// Deleted contacts, or for many at once a question to the person.
    AskWhenMany,
    /// The person said they were deleted.
    Delete,
    /// The person said the address book lost them: it gets them again.
    AddAgain,
}

/// At a take-over: the cards known from an earlier one that still hold, and the forgetting of the others. A card that
/// went, or whose contact was deleted, while the address book was by itself says nothing about the other side.
pub(crate) fn known_from_before(
    known: Vec<BookCard>,
    book: &[CardNow],
    records: &BTreeMap<String, ContactRecord>,
) -> (Vec<BookCard>, Vec<ContactChange>) {
    let present: BTreeSet<&str> = book.iter().map(|card| card.uid.as_str()).collect();
    let (hold, gone): (Vec<_>, Vec<_>) = known.into_iter().partition(|card| {
        present.contains(card.uid.as_str())
            && records
                .get(&card.contact_id)
                .is_some_and(|record| !record.is_deleted())
    });
    let forget = gone
        .into_iter()
        .map(|card| ContactChange::ForgetCard { uid: card.uid })
        .collect();
    (hold, forget)
}

/// The address book's changes since the last agreement, as changes to the store. `new_id` names a contact that is
/// new here.
pub(crate) fn changes_from_book(
    cards: &impl Cards,
    book: &[CardNow],
    agreed: &[BookCard],
    records: &BTreeMap<String, ContactRecord>,
    when_gone: CardsGone,
    mut new_id: impl FnMut() -> String,
) -> Result<Vec<ContactChange>, ManyCardsGone> {
    let present: BTreeSet<&str> = book.iter().map(|card| card.uid.as_str()).collect();
    let gone: Vec<&BookCard> = agreed
        .iter()
        .filter(|card| !present.contains(card.uid.as_str()))
        .collect();
    let many = gone.len() >= MANY_GONE && gone.len() * 4 >= agreed.len();
    if many && when_gone == CardsGone::AskWhenMany {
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
    let mut same_here = SameHere::new(
        book.iter()
            .any(|card| !by_uid.contains_key(card.uid.as_str())),
        records,
        &linked,
    );

    let mut changes = Vec::new();
    for now in book {
        let before = by_uid.get(now.uid.as_str());
        if before.is_some_and(|before| is_same_card(&before.card, &now.card)) {
            continue;
        }
        let mut details = cards.details(&now.card);
        // Written from here, and stopped before that was noted: the contact is there already. A card of a contact
        // that was deleted here came back by the person's doing, so it is a contact of its own.
        let written_here = || {
            let (id, record) = records.get_key_value(&cards.contact_id(&now.card)?)?;
            (!linked.contains(id.as_str()) && !record.is_deleted()).then_some((id, record))
        };
        let photo;
        let contact_id = if let Some(before) = before {
            details.photo = cards.photo(&now.card, before.photo.as_deref());
            photo = details.photo.clone();
            changes.push(ContactChange::Write {
                id: before.contact_id.clone(),
                was: Details {
                    photo: before.photo.clone(),
                    ..cards.details(&before.card)
                },
                now: details,
            });
            before.contact_id.clone()
        } else if let Some((id, record)) = written_here() {
            linked.insert(id);
            // As it was written from here, so only what the phone's apps changed since then counts.
            let written = cards.with_details(None, &record.details(), id, true);
            let was = Details {
                photo: cards.photo(&written, None),
                ..cards.details(&written)
            };
            details.photo = cards.photo(&now.card, was.photo.as_deref());
            photo = details.photo.clone();
            changes.push(ContactChange::Write {
                id: id.clone(),
                was,
                now: details,
            });
            id.clone()
        } else if let Some(id) = same_here.take(&details) {
            // Taken over before, or arrived from another machine: the same contact, not a second one.
            linked.insert(id);
            photo = cards.photo(&now.card, None);
            if records[id].details().photo.is_none() && photo.is_some() {
                changes.push(ContactChange::Write {
                    id: id.to_owned(),
                    was: Details::default(),
                    now: Details {
                        photo: photo.clone(),
                        ..Details::default()
                    },
                });
            }
            id.to_owned()
        } else {
            let id = new_id();
            details.photo = cards.photo(&now.card, None);
            photo = details.photo.clone();
            changes.push(ContactChange::Create {
                id: id.clone(),
                details,
            });
            id
        };
        changes.push(ContactChange::AgreeOnCard(BookCard {
            uid: now.uid.clone(),
            contact_id,
            card: now.card.clone(),
            photo,
        }));
    }
    for card in gone {
        // Whoever deleted the card had not seen a change that was still to go there: the contact stays, and its
        // card is added again.
        let had_seen_all = records
            .get(&card.contact_id)
            .is_some_and(|record| card_to_write(cards, record, card).is_none());
        if had_seen_all && when_gone != CardsGone::AddAgain {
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

/// The card as it must read to say what the contact says; `None` when it says so already, however it says it.
fn card_to_write(cards: &impl Cards, record: &ContactRecord, held: &BookCard) -> Option<String> {
    let details = record.details();
    let with_photo = details.photo != held.photo;
    if !with_photo && on_a_card(&details) == on_a_card(&cards.details(&held.card)) {
        return None;
    }
    let card = cards.with_details(Some(&held.card), &details, record.id(), with_photo);
    // The same still when all that differs is a photo that cannot be written.
    (card != held.card.trim_end()).then_some(card)
}

/// One step in the address book, then what both agreed on after it: the card and its photo.
#[derive(PartialEq, Eq)]
pub(crate) enum BookStep {
    Add {
        contact_id: String,
        card: String,
        photo: Option<String>,
    },
    /// Only while the address book still holds `before`: a card the phone's apps changed meanwhile is read first.
    Change {
        uid: String,
        contact_id: String,
        before: String,
        card: String,
        photo: Option<String>,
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
    records: &BTreeMap<String, ContactRecord>,
) -> Vec<BookStep> {
    let by_contact: BTreeMap<&str, &BookCard> = agreed
        .iter()
        .map(|card| (card.contact_id.as_str(), card))
        .collect();
    records
        .values()
        .filter_map(|record| {
            let held = by_contact.get(record.id());
            match (held, record.is_deleted()) {
                (None, true) => None,
                (Some(held), true) => Some(BookStep::Remove {
                    uid: held.uid.clone(),
                    before: held.card.clone(),
                }),
                (None, false) => {
                    let card = cards.with_details(None, &record.details(), record.id(), true);
                    Some(BookStep::Add {
                        contact_id: record.id().to_owned(),
                        photo: cards.photo(&card, None),
                        card,
                    })
                }
                (Some(held), false) => {
                    let card = card_to_write(cards, record, held)?;
                    Some(BookStep::Change {
                        uid: held.uid.clone(),
                        contact_id: record.id().to_owned(),
                        before: held.card.clone(),
                        photo: cards.photo(&card, held.photo.as_deref()),
                        card,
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
        .filter(|item| {
            !matches!(
                item,
                Item::Handle(_) | Item::NotSameAs(_) | Item::JoinedId(_)
            )
        })
        .collect();
    items.sort_by_key(|item| match item {
        Item::Phone(_) => 0,
        Item::Email(_) => 1,
        Item::Alias(_) => 2,
        Item::CardLine(_) | Item::Handle(_) | Item::NotSameAs(_) | Item::JoinedId(_) => 3,
    });
    Details {
        photo: None,
        items,
        ..details.clone()
    }
}

/// The contacts here that no card belongs to yet, to find the one that says exactly what a card says.
struct SameHere<'a>(BTreeMap<String, Vec<(&'a str, Details)>>);

impl<'a> SameHere<'a> {
    fn new(
        needed: bool,
        records: &'a BTreeMap<String, ContactRecord>,
        linked: &BTreeSet<&str>,
    ) -> Self {
        let mut by_text = BTreeMap::<String, Vec<(&str, Details)>>::new();
        for (id, record) in records.iter().filter(|_| needed) {
            if !record.is_deleted() && !linked.contains(id.as_str()) {
                let details = on_a_card(&record.details());
                by_text
                    .entry(details.name.clone())
                    .or_default()
                    .push((id, details));
            }
        }
        Self(by_text)
    }

    /// Each contact is found once: two equal cards are two contacts.
    fn take(&mut self, card: &Details) -> Option<&'a str> {
        let card = on_a_card(card);
        let named = self.0.get_mut(&card.name)?;
        let found = named.iter().position(|(_, details)| *details == card)?;
        Some(named.swap_remove(found).0)
    }
}
