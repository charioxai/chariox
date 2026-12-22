//! The person's contacts: one record per contact, the same on every machine the person owns. Any two copies of a
//! record merge without a conflict and in any order (`record.rs`), and contacts of one person that were made apart
//! are shown as one (`joined.rs`). Contact data is the person's: `Debug` here tells ids and counts only.

mod bridge;
mod details;
mod joined;
mod record;
mod shown;

pub(crate) use bridge::{
    changes_from_book, changes_to_book, BookStep, CardNow, Cards, ManyCardsGone,
};
pub(crate) use details::{ContactHandle, Details, Item};
pub(crate) use joined::{people, People, Person};
pub(crate) use record::ContactRecord;
pub(crate) use shown::ShownContacts;

#[cfg(all(test, target_os = "linux"))]
mod bridge_tests;
#[cfg(test)]
mod shown_tests;
#[cfg(test)]
mod tests;
