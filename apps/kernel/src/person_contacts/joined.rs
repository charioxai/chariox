use super::details::{has_country_code, Details, Item};
use super::record::ContactRecord;
use std::collections::{BTreeMap, BTreeSet};

/// The digits two numbers must at least have to say that two contacts are one person: `112` says nothing.
const TELLING_DIGITS: usize = 5;

/// One person as shown: one contact, or several that were made apart and are the same person.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Person {
    /// The contacts shown as this person, sorted. The first is the id the person is known by.
    pub(crate) ids: Vec<String>,
    pub(crate) details: Details,
}

impl std::fmt::Debug for Person {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Person")
            .field("ids", &self.ids)
            .finish_non_exhaustive()
    }
}

/// The people these contacts are; every copy with the same contacts answers the same. Two contacts are one person
/// when they share a number or an address and have the same name. One without a name joins the only name it shares a
/// number or an address with; when that could be two people, it stays by itself.
pub(crate) fn people<'a>(records: impl IntoIterator<Item = &'a ContactRecord>) -> Vec<Person> {
    let mut contacts: Vec<Contact> = records
        .into_iter()
        .filter(|record| !record.is_deleted())
        .map(|record| {
            let details = record.details();
            Contact {
                name: details.name.trim().to_lowercase(),
                record,
                details,
            }
        })
        .collect();
    contacts.sort_by(|left, right| left.record.id().cmp(right.record.id()));

    let mut groups = Groups::new(contacts.len());
    let pairs = sharing(&contacts);
    for &(one, other) in &pairs {
        if contacts[one].name == contacts[other].name {
            groups.join(one, other);
        }
    }
    let mut named_neighbours = BTreeMap::<usize, BTreeSet<usize>>::new();
    for &(one, other) in &pairs {
        for (unnamed, named) in [(one, other), (other, one)] {
            if contacts[unnamed].name.is_empty() && !contacts[named].name.is_empty() {
                let unnamed = groups.first(unnamed);
                let named = groups.first(named);
                named_neighbours.entry(unnamed).or_default().insert(named);
            }
        }
    }
    for (unnamed, named) in named_neighbours {
        if let (Some(named), 1) = (named.first(), named.len()) {
            groups.join(unnamed, *named);
        }
    }

    let mut members = BTreeMap::<usize, Vec<&Contact>>::new();
    for (index, contact) in contacts.iter().enumerate() {
        members
            .entry(groups.first(index))
            .or_default()
            .push(contact);
    }
    let mut people: Vec<Person> = members.into_values().map(|members| one(&members)).collect();
    keep_latest_own_card(&mut people, &contacts);
    people
}

struct Contact<'a> {
    record: &'a ContactRecord,
    details: Details,
    /// The name as names are compared.
    name: String,
}

/// The pairs of contacts that share a number or an address.
fn sharing(contacts: &[Contact]) -> BTreeSet<(usize, usize)> {
    let mut by_ending = BTreeMap::<String, Vec<(usize, &Item)>>::new();
    let mut pairs = BTreeSet::new();
    for (index, contact) in contacts.iter().enumerate() {
        for item in &contact.details.items {
            let Some(ending) = ending(item) else { continue };
            let known = by_ending.entry(ending).or_default();
            pairs.extend(
                known
                    .iter()
                    .filter(|(other, held)| *other != index && held.same_as(item))
                    .map(|(other, _)| (*other, index)),
            );
            known.push((index, item));
        }
    }
    pairs
}

/// What two items that reach the same person have in common however they are written.
fn ending(item: &Item) -> Option<String> {
    match item {
        Item::Phone(phone) => {
            let digits: String = phone.number.chars().filter(char::is_ascii_digit).collect();
            let digits = digits.trim_start_matches('0');
            let start = digits.len().checked_sub(TELLING_DIGITS)?;
            Some(digits[start..].to_owned())
        }
        Item::Email(_) => Some(item.key()),
        Item::Alias(_) | Item::Handle(_) | Item::CardLine(_) => None,
    }
}

/// Several contacts of one person as one: everything they hold, and of two different values the later contact's.
fn one(members: &[&Contact]) -> Person {
    let mut latest_first = members.to_vec();
    latest_first.sort_by(|left, right| right.record.latest().cmp(&left.record.latest()));
    let mut details = Details::default();
    let mut notes: Vec<&str> = Vec::new();
    for contact in latest_first {
        let more = &contact.details;
        if details.name.is_empty() {
            details.name.clone_from(&more.name);
        }
        details.organization = details.organization.or_else(|| more.organization.clone());
        details.photo = details.photo.or_else(|| more.photo.clone());
        details.favorite |= more.favorite;
        details.is_me |= more.is_me;
        if let Some(note) = more.note.as_deref().filter(|note| !notes.contains(note)) {
            notes.push(note);
        }
        for item in &more.items {
            add(&mut details.items, item);
        }
    }
    details.note = (!notes.is_empty()).then(|| notes.join("\n"));
    Person {
        ids: members
            .iter()
            .map(|contact| contact.record.id().to_owned())
            .collect(),
        details,
    }
}

/// Adds an item that is not there yet. Of one number written in two ways the one with its country code is kept.
fn add(items: &mut Vec<Item>, item: &Item) {
    let Some(held) = items.iter_mut().find(|held| held.same_as(item)) else {
        items.push(item.clone());
        return;
    };
    if let (Item::Phone(held), Item::Phone(phone)) = (held, item) {
        if has_country_code(&phone.number) && !has_country_code(&held.number) {
            held.number.clone_from(&phone.number);
        }
    }
}

/// Two machines may each have named an own card; the later choice is the one.
fn keep_latest_own_card(people: &mut [Person], contacts: &[Contact]) {
    let latest = contacts
        .iter()
        .filter_map(|contact| Some((contact.record.me_since()?, contact.record.id())))
        .max();
    for person in people {
        person.details.is_me = latest.is_some_and(|(_, id)| person.ids.iter().any(|own| own == id));
    }
}

/// Which contacts belong together, each group known by its first contact.
struct Groups(Vec<usize>);

impl Groups {
    fn new(count: usize) -> Self {
        Self((0..count).collect())
    }

    fn first(&mut self, index: usize) -> usize {
        let mut first = index;
        while self.0[first] != first {
            self.0[first] = self.0[self.0[first]];
            first = self.0[first];
        }
        first
    }

    fn join(&mut self, one: usize, other: usize) {
        let (one, other) = (self.first(one), self.first(other));
        self.0[one.max(other)] = one.min(other);
    }
}
