//! The contacts as they are read: kept in memory and made anew after a change, so a caller's name, a list or a search
//! waits neither for the store nor for the phone's address book.
use super::details::Item;
use super::joined::{ending, people, People, Person};
use super::record::ContactRecord;
use crate::device::same_phone_number;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(crate) struct ShownContacts {
    /// By name; those without a name come last.
    people: Vec<Person>,
    maybe_one: BTreeSet<(String, String)>,
    /// Where in `people` a number is, by the digits every way of writing it ends with.
    by_number: BTreeMap<String, Vec<usize>>,
    by_id: BTreeMap<String, usize>,
    /// The store's sequence this was made from.
    pub(crate) sequence: u64,
}

impl std::fmt::Debug for ShownContacts {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ShownContacts")
            .field("people", &self.people.len())
            .field("sequence", &self.sequence)
            .finish_non_exhaustive()
    }
}

impl ShownContacts {
    pub(crate) fn new<'a>(
        records: impl IntoIterator<Item = &'a ContactRecord>,
        sequence: u64,
    ) -> Self {
        let People {
            mut people,
            maybe_one,
        } = people(records);
        people.sort_by_cached_key(|person| {
            let name = person.details.name.to_lowercase();
            (name.is_empty(), name, person.ids[0].clone())
        });
        let mut by_number = BTreeMap::<String, Vec<usize>>::new();
        let mut by_id = BTreeMap::new();
        for (index, person) in people.iter().enumerate() {
            for item in &person.details.items {
                if let (Item::Phone(_), Some(ending)) = (item, ending(item)) {
                    let known = by_number.entry(ending).or_default();
                    if known.last() != Some(&index) {
                        known.push(index);
                    }
                }
            }
            by_id.extend(person.ids.iter().map(|id| (id.clone(), index)));
        }
        // A contact that is there itself is found first.
        for (index, person) in people.iter().enumerate() {
            for item in &person.details.items {
                if let Item::JoinedId(id) = item {
                    by_id.entry(id.clone()).or_insert(index);
                }
            }
        }
        Self {
            people,
            maybe_one,
            by_number,
            by_id,
            sequence,
        }
    }

    pub(crate) fn people(&self) -> &[Person] {
        &self.people
    }

    /// Two people, by the ids they are known by, who may be one: offered to the person, never joined here.
    pub(crate) fn maybe_one(&self) -> impl Iterator<Item = (&Person, &Person)> {
        self.maybe_one
            .iter()
            .filter_map(|(one, other)| Some((self.with_id(one)?, self.with_id(other)?)))
    }

    /// The person this contact is shown as, also by the id of a contact that was joined with another.
    pub(crate) fn with_id(&self, id: &str) -> Option<&Person> {
        self.by_id.get(id).map(|index| &self.people[*index])
    }

    /// The name for a number: of several people who share it every name, so none is taken for another.
    pub(crate) fn name_of_number(&self, number: &str) -> Option<String> {
        let names: Vec<&str> = self
            .with_number(number)
            .into_iter()
            .map(|person| person.details.name.trim())
            .filter(|name| !name.is_empty())
            .collect();
        (!names.is_empty()).then(|| names.join(" / "))
    }

    /// Everyone who has this number, by name. More than one when people share it.
    pub(crate) fn with_number(&self, number: &str) -> Vec<&Person> {
        if digits(number).is_empty() {
            return Vec::new();
        }
        let has_number = |person: &&Person| {
            person.details.items.iter().any(
                |item| matches!(item, Item::Phone(phone) if same_phone_number(&phone.number, number)),
            )
        };
        let asked = Item::Phone(crate::local::ContactPhone {
            number: number.to_owned(),
            label: None,
        });
        match ending(&asked) {
            Some(ending) => self
                .by_number
                .get(&ending)
                .into_iter()
                .flatten()
                .map(|index| &self.people[*index])
                .filter(has_number)
                .collect(),
            // A short number, such as a service's.
            None => self.people.iter().filter(has_number).collect(),
        }
    }

    /// Everyone who has this address, by name.
    pub(crate) fn with_email(&self, address: &str) -> Vec<&Person> {
        let address = address.trim();
        let has_address = |item: &Item| matches!(item, Item::Email(email) if email.address.trim().eq_ignore_ascii_case(address));
        self.people
            .iter()
            .filter(|person| person.details.items.iter().any(has_address))
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn of_test_contacts(contacts: Vec<(&str, crate::local::ContactDetails)>) -> Self {
        let records: Vec<ContactRecord> = contacts
            .into_iter()
            .map(|(id, details)| {
                let stamp = crate::person_doc::Stamp {
                    ms: 1,
                    n: 0,
                    r: "0".repeat(16),
                };
                ContactRecord::new(id.to_owned(), &details.into(), &stamp)
            })
            .collect();
        Self::new(&records, 1)
    }

    /// The people a search finds, by name; everyone for an empty one.
    pub(crate) fn matching<'a>(&'a self, query: &str) -> Vec<&'a Person> {
        let text = query.trim().to_lowercase();
        let is_number = text.chars().any(|character| character.is_ascii_digit())
            && text
                .chars()
                .all(|character| character.is_ascii_digit() || " -()./+".contains(character));
        let digits = digits(&text);
        let other = crate::calls::other_name(&text);
        self.people
            .iter()
            .filter(|person| {
                let details = &person.details;
                let holds = |value: &str| value.to_lowercase().contains(&text);
                text.is_empty()
                    || holds(&details.name)
                    || details.organization.as_deref().is_some_and(holds)
                    || (!other.is_empty()
                        && details.note.as_deref().is_some_and(|note| {
                            crate::calls::other_names_in(note).any(|name| name == other)
                        }))
                    || details.items.iter().any(|item| match item {
                        Item::Phone(phone) => {
                            is_number
                                && (same_phone_number(&phone.number, &text)
                                    || self::digits(&phone.number).contains(&digits))
                        }
                        Item::Email(email) => holds(&email.address),
                        Item::Alias(alias) => {
                            holds(alias)
                                || (!other.is_empty()
                                    && crate::calls::other_names_in(alias)
                                        .any(|name| name == other))
                        }
                        Item::Handle(handle) => holds(&handle.value),
                        Item::CardLine(_) | Item::NotSameAs(_) | Item::JoinedId(_) => false,
                    })
            })
            .collect()
    }
}

fn digits(number: &str) -> String {
    number.chars().filter(char::is_ascii_digit).collect()
}
