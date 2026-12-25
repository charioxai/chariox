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
    /// Spelled letter rows (`"R I I K K A"`, `"R double I double K A"`) come first when present;
    /// otherwise exact / word-prefix matches come first, falling back to sound and spelling
    /// similarity (double letters, accents, phonetic spellings) ranked best-first.
    pub(crate) fn matching<'a>(&'a self, query: &str) -> Vec<&'a Person> {
        let text = query.trim().to_lowercase();
        let is_number = text.chars().any(|character| character.is_ascii_digit())
            && text
                .chars()
                .all(|character| character.is_ascii_digit() || " -()./+".contains(character));
        let digits = digits(&text);
        let other = crate::calls::other_name(&text);
        let query_words: Vec<String> = text
            .split(|ch: char| !ch.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_owned)
            .collect();
        let holds_whole_words = |value: &str| {
            let v_words: Vec<String> = value
                .to_lowercase()
                .split(|ch: char| !ch.is_alphanumeric())
                .filter(|w| !w.is_empty())
                .map(str::to_owned)
                .collect();
            !query_words.is_empty()
                && query_words
                    .iter()
                    .all(|qw| v_words.iter().any(|vw| vw == qw))
        };
        let mut whole_exact: Vec<&'a Person> = Vec::new();
        let mut prefix_only: Vec<&'a Person> = Vec::new();
        for person in &self.people {
            let details = &person.details;
            let holds_prefix = |value: &str| super::name_match::matches_word_prefixes(value, &text);
            let holds_substr = |value: &str| value.to_lowercase().contains(&text);
            let is_whole = text.is_empty()
                || holds_whole_words(&details.name)
                || details
                    .organization
                    .as_deref()
                    .is_some_and(holds_whole_words)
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
                    Item::Email(email) => {
                        holds_whole_words(&email.address)
                            || (text.contains('@') && holds_substr(&email.address))
                    }
                    Item::Alias(alias) => {
                        holds_whole_words(alias)
                            || (!other.is_empty()
                                && crate::calls::other_names_in(alias).any(|name| name == other))
                    }
                    Item::Handle(handle) => {
                        holds_whole_words(&handle.value)
                            || (text.contains('@') && holds_substr(&handle.value))
                    }
                    Item::CardLine(_) | Item::NotSameAs(_) | Item::JoinedId(_) => false,
                });
            if is_whole {
                whole_exact.push(person);
                continue;
            }
            let is_prefix = holds_prefix(&details.name)
                || details.organization.as_deref().is_some_and(holds_prefix)
                || details.items.iter().any(|item| match item {
                    Item::Alias(alias) => holds_prefix(alias),
                    Item::Email(email) => holds_prefix(&email.address),
                    Item::Handle(handle) => holds_prefix(&handle.value),
                    _ => false,
                });
            if is_prefix {
                prefix_only.push(person);
            }
        }
        // Exact full-query match comes first so contacts with initials ("J. R. R. Tolkien",
        // "A. B. C. Plumbing", "a.b.c@foo.com") are never hijacked by spelled-row parsing.
        // Append prefix-only matches behind exact hits so "Ben" still surfaces "Benjamin".
        if text.is_empty() || is_number {
            return whole_exact;
        }
        if !whole_exact.is_empty() {
            // Row 2484: when a spoken partial name matched literally (not an email address and
            // not a full first+last name uniquely fitting one person), also surface contacts whose
            // name truly sounds the same (strict `sound_word` equality) so mail/contacts ask one
            // short question instead of acting on the wrong sibling (e.g. "Klara" -> Clara/Klara).
            let exact_full_name_matches = if query_words.len() >= 2 && !text.contains('@') {
                whole_exact
                    .iter()
                    .filter(|person| {
                        super::name_match::folded_words(&person.details.name) == query_words
                    })
                    .count()
            } else {
                0
            };
            if !text.contains('@') && exact_full_name_matches != 1 {
                for person in &self.people {
                    if super::name_match::person_matches_same_sound(person, &query_words, true)
                        && !whole_exact
                            .iter()
                            .any(|existing| existing.ids == person.ids)
                    {
                        whole_exact.push(person);
                    }
                }
            }
            for person in prefix_only {
                if !whole_exact
                    .iter()
                    .any(|existing| existing.ids == person.ids)
                {
                    whole_exact.push(person);
                }
            }
            return whole_exact;
        }
        if let Some(spelled) = super::name_match::extract_spelled_query(query) {
            if !spelled.unfinished {
                let spelled_exact: Vec<&'a Person> = self
                    .people
                    .iter()
                    .filter(|person| super::name_match::person_spelled_exact(person, &spelled))
                    .collect();
                if !spelled_exact.is_empty() {
                    return spelled_exact;
                }
            }
            let scored: Vec<_> = self
                .people
                .iter()
                .filter_map(|person| {
                    let matched = super::name_match::person_spelled_near(person, &spelled)?;
                    Some((matched, person.details.name.to_lowercase(), person))
                })
                .collect();
            let mut spelled_near = super::name_match::keep_best_tier(scored, 10);
            // Any contact whose name begins with the heard letter prefix (e.g. `rii` -> `Riikka`)
            // is kept alongside near matches so a cut-off or partial spelling never narrows to the wrong person.
            if let Some(prefix) = super::name_match::spelled_prefix_stem(&spelled) {
                for person in &self.people {
                    if super::name_match::person_word_starts_with(person, &prefix)
                        && !spelled_near
                            .iter()
                            .any(|existing| existing.ids == person.ids)
                    {
                        spelled_near.push(person);
                    }
                }
            }
            if !spelled_near.is_empty() {
                return spelled_near;
            }
        }
        let near = self.near_matching(&text);
        if prefix_only.is_empty() {
            return near;
        }
        if near.is_empty() {
            return prefix_only;
        }
        // Sound-key / near matches come first so a prefix-only contact (e.g. `mica` -> `Micaela`)
        // never hides a phonetic match (`Riikka`), while keeping prefix hits visible for disambiguation.
        let mut combined = near;
        for person in prefix_only {
            if !combined.iter().any(|existing| existing.ids == person.ids) {
                combined.push(person);
            }
        }
        combined
    }

    /// Sound and spelling fallback when an exact search finds nobody, ranked best-first.
    pub(crate) fn near_matching<'a>(&'a self, query: &str) -> Vec<&'a Person> {
        let raw_words = super::name_match::folded_words(query);
        let other = crate::calls::other_name(query);
        let other_words = if other.is_empty() {
            Vec::new()
        } else {
            super::name_match::folded_words(&other)
        };
        if raw_words.is_empty() && other_words.is_empty() {
            return Vec::new();
        }
        let scored: Vec<_> = self
            .people
            .iter()
            .filter_map(|person| {
                let m_raw = if raw_words.is_empty() {
                    None
                } else {
                    super::name_match::person_near_match(person, &raw_words)
                };
                let m_other = if other_words.is_empty() || other_words == raw_words {
                    None
                } else {
                    super::name_match::person_near_match(person, &other_words)
                };
                let matched = match (m_raw, m_other) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                }?;
                Some((matched, person.details.name.to_lowercase(), person))
            })
            .collect();
        super::name_match::keep_best_tier(scored, 10)
    }
}

fn digits(number: &str) -> String {
    number.chars().filter(char::is_ascii_digit).collect()
}
