//! The person's contacts: one record per contact, the same on every machine the person owns. Any two copies of a
//! record merge without a conflict and in any order (`record.rs`), and contacts of one person that were made apart
//! are shown as one (`joined.rs`). Contact data is the person's: `Debug` here tells ids and counts only.

mod book_cards;
pub(crate) mod book_copy;
mod bridge;
mod details;
pub(crate) mod import;
mod joined;
pub(crate) mod name_match;
mod record;
mod shown;
pub(crate) mod vcard;
#[cfg(test)]
mod vcard_tests;

pub(crate) use book_cards::{card_with_details, details_on_card, sha256_of, BookCards};
pub(crate) use bridge::{
    changes_from_book, changes_to_book, known_from_before, BookStep, CardNow, Cards, CardsGone,
    ManyCardsGone,
};
pub(crate) use details::{Details, Item};
pub(crate) use joined::Person;
#[cfg(test)]
pub(crate) use joined::{people, People};
pub(crate) use record::ContactRecord;
pub(crate) use shown::ShownContacts;

#[cfg(test)]
mod bridge_tests;
#[cfg(test)]
mod import_tests;
#[cfg(test)]
mod shown_tests;
#[cfg(test)]
mod tests;
