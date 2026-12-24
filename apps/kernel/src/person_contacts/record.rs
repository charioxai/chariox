use super::details::{Details, Item};
use crate::person_doc::Stamp;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// The newest write of each copy, by the copy's replica id: which writes a record, or a delete, has seen.
type Seen = BTreeMap<String, Stamp>;

/// One contact with what a merge needs to know of its history. Two copies of a record merge to the same record in
/// any order and however often:
/// - of two writes to one field the later one stays;
/// - numbers, addresses and the like are joined, and one is taken out only by a writer that had seen it;
/// - a delete takes the contact away only if it had seen every write to it. The contact's details stay in the
///   record for a while, so a write it had not seen brings the whole contact back. Later the record is the least
///   there is (`forget_details`): the copy that holds such a write holds the whole contact too.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ContactRecord {
    id: String,
    name: Field<String>,
    organization: Field<Option<String>>,
    note: Field<Option<String>>,
    photo: Field<Option<String>>,
    favorite: Field<bool>,
    is_me: Field<bool>,
    /// By the item's key and the write that put it there. Copies that wrote one item apart leave it here twice until
    /// a later write replaces both; the later one is shown.
    #[serde(with = "item_list")]
    items: BTreeMap<(String, Stamp), PlacedItem>,
    written: Seen,
    deleted: Seen,
}

impl std::fmt::Debug for ContactRecord {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ContactRecord")
            .field("id", &self.id)
            .field("items", &self.items.len())
            .field("deleted", &self.is_deleted())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PlacedItem {
    item: Item,
    /// Where the item comes among the contact's items.
    place: u32,
}

/// One value and the write that set it; `None` before the first.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Field<T> {
    value: T,
    stamp: Option<Stamp>,
}

impl<T: Clone + PartialEq> Field<T> {
    fn write(&mut self, was: &T, now: &T, stamp: &Stamp) -> bool {
        if was == now || self.value == *now {
            return false;
        }
        self.value = now.clone();
        self.stamp = Some(stamp.clone());
        true
    }

    fn merge(&mut self, other: &Self) {
        if other.stamp > self.stamp {
            *self = other.clone();
        }
    }
}

impl ContactRecord {
    fn empty(id: String) -> Self {
        Self {
            id,
            name: Field::default(),
            organization: Field::default(),
            note: Field::default(),
            photo: Field::default(),
            favorite: Field::default(),
            is_me: Field::default(),
            items: BTreeMap::new(),
            written: Seen::new(),
            deleted: Seen::new(),
        }
    }

    pub(crate) fn new(id: String, details: &Details, stamp: &Stamp) -> Self {
        let mut record = Self::empty(id);
        record.write(&Details::default(), details, stamp);
        record.written.insert(stamp.r.clone(), stamp.clone());
        record
    }

    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn is_deleted(&self) -> bool {
        self.written
            .iter()
            .all(|(replica, stamp)| self.deleted.get(replica) >= Some(stamp))
    }

    /// The latest write this record has seen.
    pub(crate) fn latest(&self) -> Option<&Stamp> {
        self.written.values().max()
    }

    pub(crate) fn me_since(&self) -> Option<&Stamp> {
        self.is_me.stamp.as_ref().filter(|_| self.is_me.value)
    }

    pub(crate) fn details(&self) -> Details {
        // The map is sorted, so of one key the latest write comes last and stays.
        let latest: BTreeMap<&str, (&Stamp, &PlacedItem)> = self
            .items
            .iter()
            .map(|((key, stamp), placed)| (key.as_str(), (stamp, placed)))
            .collect();
        let mut items: Vec<(u32, &Stamp, &Item)> = latest
            .into_values()
            .map(|(stamp, placed)| (placed.place, stamp, &placed.item))
            .collect();
        items.sort_by(|left, right| (left.0, left.1).cmp(&(right.0, right.1)));
        Details {
            name: self.name.value.clone(),
            organization: self.organization.value.clone(),
            note: self.note.value.clone(),
            photo: self.photo.value.clone(),
            favorite: self.favorite.value,
            is_me: self.is_me.value,
            items: items.into_iter().map(|(_, _, item)| item.clone()).collect(),
        }
    }

    /// Writes what a writer changed: `was` is the contact as the writer saw it, `now` as the writer wants it. What
    /// is equal in both is left as it is here, so a change that arrived in between stays. `stamp` is later than
    /// every stamp this copy has seen. Answers whether anything changed.
    pub(crate) fn write(&mut self, was: &Details, now: &Details, stamp: &Stamp) -> bool {
        let changed = [
            self.name.write(&was.name, &now.name, stamp),
            self.organization
                .write(&was.organization, &now.organization, stamp),
            self.note.write(&was.note, &now.note, stamp),
            self.photo.write(&was.photo, &now.photo, stamp),
            self.favorite.write(&was.favorite, &now.favorite, stamp),
            self.is_me.write(&was.is_me, &now.is_me, stamp),
            self.write_items(&was.items, &now.items, stamp),
        ]
        .contains(&true);
        if changed {
            self.written.insert(stamp.r.clone(), stamp.clone());
        }
        changed
    }

    fn write_items(&mut self, was: &[Item], now: &[Item], stamp: &Stamp) -> bool {
        let was = keyed(was);
        let now = keyed(now);
        let mut changed = false;
        for (_, gone) in was
            .iter()
            .filter(|(key, _)| !now.iter().any(|(kept, _)| kept == key))
        {
            // With a number goes the same one without its country code, which was not shown beside it.
            let before = self.items.len();
            self.items.retain(|(key, _), held| {
                !gone.shows_for(&held.item) || now.iter().any(|(kept, _)| kept == key)
            });
            changed |= self.items.len() != before;
        }
        let shown: BTreeMap<String, PlacedItem> = self
            .items
            .iter()
            .map(|((key, _), placed)| (key.clone(), placed.clone()))
            .collect();
        let reordered = is_reordered(&was, &now);
        let end = shown
            .values()
            .map(|placed| placed.place + 1)
            .max()
            .unwrap_or(0);
        let mut next = if reordered { 0 } else { end };
        for (key, item) in now {
            let held = shown.get(&key);
            let before = was.iter().find(|(known, _)| *known == key);
            // An item another copy took out stays out unless this writer changed it.
            if held.is_none() && before.is_some_and(|(_, before)| *before == item) {
                continue;
            }
            let item_changed = before.is_none_or(|(_, before)| *before != item);
            let place = match held {
                Some(held) if !reordered || held.place >= next => held.place,
                _ => next,
            };
            next = next.max(place + 1);
            let written = PlacedItem {
                item: match held {
                    Some(held) if !item_changed => held.item.clone(),
                    _ => item.clone(),
                },
                place,
            };
            if held == Some(&written) {
                continue;
            }
            self.items.retain(|(known, _), _| *known != key);
            self.items.insert((key, stamp.clone()), written);
            changed = true;
        }
        changed
    }

    /// Deletes the contact as this copy knows it. Answers whether it was there.
    pub(crate) fn delete(&mut self) -> bool {
        let was_there = !self.is_deleted();
        let written = self.written.clone();
        join_seen(&mut self.deleted, &written);
        was_there
    }

    /// Leaves of a deleted contact only what the delete had seen. Without writes of its own the record takes in all
    /// of any other copy, and stays deleted unless that copy holds a write the delete had not seen. Answers whether
    /// there was anything to forget.
    pub(crate) fn forget_details(&mut self) -> bool {
        if !self.is_deleted() || self.written.is_empty() {
            return false;
        }
        *self = Self {
            deleted: std::mem::take(&mut self.deleted),
            ..Self::empty(std::mem::take(&mut self.id))
        };
        true
    }

    /// Takes in another copy of the same contact. Answers whether this copy changed.
    pub(crate) fn merge(&mut self, other: &Self) -> bool {
        debug_assert_eq!(self.id, other.id);
        let before = self.clone();
        self.name.merge(&other.name);
        self.organization.merge(&other.organization);
        self.note.merge(&other.note);
        self.photo.merge(&other.photo);
        self.favorite.merge(&other.favorite);
        self.is_me.merge(&other.is_me);
        // An item only one side holds is new to the other, or was taken out there: then that side had seen it.
        let has_seen =
            |seen: &Seen, stamp: &Stamp| seen.get(&stamp.r).is_some_and(|last| last >= stamp);
        self.items.retain(|written, _| {
            other.items.contains_key(written) || !has_seen(&other.written, &written.1)
        });
        for (written, placed) in &other.items {
            if !has_seen(&before.written, &written.1) {
                self.items.insert(written.clone(), placed.clone());
            }
        }
        join_seen(&mut self.written, &other.written);
        join_seen(&mut self.deleted, &other.deleted);
        *self != before
    }
}

/// The items as a list: an item says its own key, so the key is not written.
mod item_list {
    use super::{BTreeMap, PlacedItem, Stamp};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub(super) fn serialize<S: Serializer>(
        items: &BTreeMap<(String, Stamp), PlacedItem>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        items
            .iter()
            .map(|((_, stamp), placed)| (stamp, placed))
            .collect::<Vec<_>>()
            .serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<(String, Stamp), PlacedItem>, D::Error> {
        let items = Vec::<(Stamp, PlacedItem)>::deserialize(deserializer)?;
        Ok(items
            .into_iter()
            .map(|(stamp, placed)| ((placed.item.key(), stamp), placed))
            .collect())
    }
}

fn join_seen(seen: &mut Seen, other: &Seen) {
    for (replica, stamp) in other {
        let last = seen.entry(replica.clone()).or_insert_with(|| stamp.clone());
        if *last < *stamp {
            *last = stamp.clone();
        }
    }
}

/// The items by key; of two with one key the first counts.
pub(super) fn keyed(items: &[Item]) -> Vec<(String, &Item)> {
    let mut known = BTreeSet::new();
    items
        .iter()
        .map(|item| (item.key(), item))
        .filter(|(key, _)| known.insert(key.clone()))
        .collect()
}

/// Whether the writer changed the order, or put a new item before one that was there.
fn is_reordered(was: &[(String, &Item)], now: &[(String, &Item)]) -> bool {
    let position = |key: &str| was.iter().position(|(known, _)| known == key);
    let mut last = Some(0);
    for (key, _) in now {
        let at = position(key);
        match (last, at) {
            (Some(before), Some(at)) if at >= before => last = Some(at),
            (_, Some(_)) => return true,
            (_, None) => last = None,
        }
    }
    false
}
