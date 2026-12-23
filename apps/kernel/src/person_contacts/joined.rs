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

/// The people a copy's contacts are.
#[derive(Debug)]
pub(crate) struct People {
    pub(crate) people: Vec<Person>,
    /// Two people, by the ids they are known by, who may be one. Nothing joins them but the person.
    pub(crate) maybe_one: BTreeSet<(String, String)>,
}

/// The people these contacts are; every copy with the same contacts answers the same. Two contacts are one person
/// when they share a number or an address and have the same name. One without a name joins the only name it shares a
/// number or an address with. What is in doubt stays apart and is named in `maybe_one`.
pub(crate) fn people<'a>(records: impl IntoIterator<Item = &'a ContactRecord>) -> People {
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
    let told_apart = told_apart(&contacts);
    let mut pairs = sharing(&contacts);
    pairs.retain(|pair| !told_apart.contains(pair));
    for &(one, other) in &pairs {
        if contacts[one].name == contacts[other].name {
            groups.join(one, other);
        }
    }
    let mut in_doubt = Vec::new();
    let mut named_neighbours = BTreeMap::<usize, BTreeSet<usize>>::new();
    for &(one, other) in &pairs {
        if is_part_of(&contacts[one].name, &contacts[other].name) {
            in_doubt.push((one, other));
        }
        for (unnamed, named) in [(one, other), (other, one)] {
            if contacts[unnamed].name.is_empty() && !contacts[named].name.is_empty() {
                let unnamed = groups.first(unnamed);
                let named = groups.first(named);
                named_neighbours.entry(unnamed).or_default().insert(named);
            }
        }
    }
    for (unnamed, named) in named_neighbours {
        match (named.first(), named.len()) {
            (Some(named), 1) => groups.join(unnamed, *named),
            _ => in_doubt.extend(named.into_iter().map(|named| (unnamed, named))),
        }
    }
    let mut first_of_name = BTreeMap::<&str, usize>::new();
    for (index, contact) in contacts.iter().enumerate() {
        if !contact.name.is_empty() {
            let first = *first_of_name.entry(&contact.name).or_insert(index);
            in_doubt.push((first, index));
        }
    }
    let maybe_one = in_doubt
        .into_iter()
        .filter(|&(one, other)| !told_apart.contains(&(one.min(other), one.max(other))))
        .map(|(one, other)| (groups.first(one), groups.first(other)))
        .filter(|(one, other)| one != other)
        .map(|(one, other)| {
            let id = |index: usize| contacts[index].record.id().to_owned();
            (id(one.min(other)), id(one.max(other)))
        })
        .collect();

    let mut members = BTreeMap::<usize, Vec<&Contact>>::new();
    for (index, contact) in contacts.iter().enumerate() {
        members
            .entry(groups.first(index))
            .or_default()
            .push(contact);
    }
    let mut people: Vec<Person> = members.into_values().map(|members| one(&members)).collect();
    keep_latest_own_card(&mut people, &contacts);
    People { people, maybe_one }
}

/// Whether one name is the other with something left out or cut short, as `anna` and `a. example` are of
/// `anna example`.
fn is_part_of(one: &str, other: &str) -> bool {
    let words = |name: &str| -> Vec<String> {
        name.split_whitespace()
            .map(|word| word.trim_end_matches('.').to_owned())
            .filter(|word| !word.is_empty())
            .collect()
    };
    let (one, other) = (words(one), words(other));
    let is_in = |short: &[String], long: &[String]| {
        !short.is_empty()
            && short
                .iter()
                .all(|word| long.iter().any(|whole| whole.starts_with(word.as_str())))
    };
    is_in(&one, &other) || is_in(&other, &one)
}

struct Contact<'a> {
    record: &'a ContactRecord,
    details: Details,
    /// The name as names are compared.
    name: String,
}

/// The pairs the person said are two people.
fn told_apart(contacts: &[Contact]) -> BTreeSet<(usize, usize)> {
    let mut by_id: BTreeMap<&str, usize> = contacts
        .iter()
        .enumerate()
        .map(|(index, contact)| (contact.record.id(), index))
        .collect();
    // Who is not the same as a contact is not the same as the one it became part of.
    for (index, contact) in contacts.iter().enumerate() {
        for item in &contact.details.items {
            if let Item::JoinedId(id) = item {
                by_id.entry(id).or_insert(index);
            }
        }
    }
    let mut pairs = BTreeSet::new();
    for (index, contact) in contacts.iter().enumerate() {
        for item in &contact.details.items {
            if let Item::NotSameAs(id) = item {
                if let Some(&other) = by_id.get(id.as_str()) {
                    pairs.insert((index.min(other), index.max(other)));
                }
            }
        }
    }
    pairs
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
pub(super) fn ending(item: &Item) -> Option<String> {
    match item {
        Item::Phone(phone) => {
            let digits: String = phone.number.chars().filter(char::is_ascii_digit).collect();
            let digits = digits.trim_start_matches('0');
            let start = digits.len().checked_sub(TELLING_DIGITS)?;
            Some(digits[start..].to_owned())
        }
        Item::Email(_) => Some(item.key()),
        Item::Alias(_)
        | Item::Handle(_)
        | Item::CardLine(_)
        | Item::NotSameAs(_)
        | Item::JoinedId(_) => None,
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
pub(super) fn add(items: &mut Vec<Item>, item: &Item) {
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
