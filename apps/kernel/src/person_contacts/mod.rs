//! The person's contacts: one record per contact, the same on every machine the person owns. Any two copies of a
//! record merge without a conflict and in any order (`record.rs`), and contacts of one person that were made apart
//! are shown as one (`joined.rs`). Contact data is the person's: `Debug` here tells ids and counts only.

mod details;
mod joined;
mod record;

pub(crate) use details::{ContactHandle, Details, Item};
pub(crate) use joined::{people, People, Person};
pub(crate) use record::ContactRecord;

#[cfg(test)]
mod tests;
