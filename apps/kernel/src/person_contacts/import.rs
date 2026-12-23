//! A vCard file read into the contacts, and taken out again. A card joins a contact only when both are one person for
//! sure; every other card becomes a contact of its own, and the person is asked about the pairs in doubt as always.
//! The same file read again changes nothing.
use super::joined::{add, ending};
use super::vcard::{split_vcards, Card, Fields};
use super::{details_on_card, sha256_of, ContactRecord, Details, Item, Person};
use crate::durable_state::person_contacts::ContactChange;
use crate::local::{ContactEmail, ContactPhone};
use std::collections::{BTreeMap, BTreeSet};

/// A card of the file with something on it.
pub(crate) struct ImportedCard {
    pub(crate) details: Details,
    pub(crate) photo: Option<Vec<u8>>,
}

/// The cards of a file, and how many held no name, number or address.
pub(crate) fn read(text: &str) -> (Vec<ImportedCard>, usize) {
    let mut skipped = 0;
    let cards = split_vcards(text)
        .into_iter()
        .filter_map(|card| {
            let card = Card::parse(&card);
            let fields = plain(card.fields());
            if fields.name.is_empty() && fields.phones.is_empty() && fields.emails.is_empty() {
                skipped += 1;
                return None;
            }
            let photo = card.photo_on_card();
            let mut details = details_on_card(&card.to_imported_vcard3(&fields).to_text());
            details.photo = photo.as_deref().map(sha256_of);
            // A card may say a number twice, under two labels.
            for item in std::mem::take(&mut details.items) {
                add(&mut details.items, &item);
            }
            Some(ImportedCard { details, photo })
        })
        .collect();
    (cards, skipped)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CardBecomes {
    /// A contact of its own.
    New,
    /// Something more on a contact that is there.
    More,
    /// Nothing: the contacts say all of it.
    Nothing,
}

pub(crate) struct PlannedCard {
    pub(crate) becomes: CardBecomes,
    /// The contact that is here already.
    pub(crate) id: Option<String>,
    /// The name of the contact it goes to, as it was before.
    pub(crate) name: Option<String>,
}

pub(crate) struct ImportPlan {
    /// One for each card, in the file's order.
    pub(crate) cards: Vec<PlannedCard>,
    pub(crate) changes: Vec<ContactChange>,
    pub(crate) undo: ImportUndo,
}

/// What an import did, to take it back.
#[derive(Default)]
pub(crate) struct ImportUndo {
    created: Vec<(String, Details)>,
    /// Each contact as it was before and after.
    changed: Vec<(String, Details, Details)>,
}

/// A contact while the file is read: one that was there, or one a card made.
struct Place {
    id: String,
    before: Option<Details>,
    now: Details,
    /// A card said all of it already, so an equal card is another contact.
    taken: bool,
}

pub(crate) fn plan(
    people: &[Person],
    cards: &[ImportedCard],
    mut new_id: impl FnMut() -> String,
) -> ImportPlan {
    let mut places = Places::default();
    for person in people {
        places.push(Place {
            id: person.ids[0].clone(),
            before: Some(person.details.clone()),
            now: person.details.clone(),
            taken: false,
        });
    }
    let mut own_card_known = people.iter().any(|person| person.details.is_me);
    let planned = cards
        .iter()
        .map(|card| {
            let mut details = card.details.clone();
            // The person's own card stays the one it is.
            details.is_me &= !own_card_known;
            own_card_known |= details.is_me;
            let Some(index) = places.of(&details) else {
                places.push(Place {
                    id: new_id(),
                    before: None,
                    now: details,
                    taken: true,
                });
                return PlannedCard {
                    becomes: CardBecomes::New,
                    id: None,
                    name: None,
                };
            };
            let place = &mut places.all[index];
            place.taken = true;
            let with_card = with_more(&place.now, &details);
            let becomes = if with_card == place.now {
                CardBecomes::Nothing
            } else {
                CardBecomes::More
            };
            let planned = PlannedCard {
                becomes,
                id: place.before.is_some().then(|| place.id.clone()),
                name: Some(place.now.name.clone()).filter(|name| !name.is_empty()),
            };
            places.set(index, with_card);
            planned
        })
        .collect();

    let mut changes = Vec::new();
    let mut undo = ImportUndo::default();
    for place in places.all {
        match place.before {
            None => {
                undo.created.push((place.id.clone(), place.now.clone()));
                changes.push(ContactChange::Create {
                    id: place.id,
                    details: place.now,
                });
            }
            Some(before) if before != place.now => {
                undo.changed
                    .push((place.id.clone(), before.clone(), place.now.clone()));
                changes.push(ContactChange::Write {
                    id: place.id,
                    was: before,
                    now: place.now,
                });
            }
            Some(_) => {}
        }
    }
    ImportPlan {
        cards: planned,
        changes,
        undo,
    }
}

#[derive(Default)]
struct Places {
    all: Vec<Place>,
    /// Who has a number or an address, by what every way of writing it ends with.
    by_ending: BTreeMap<String, BTreeSet<usize>>,
    by_name: BTreeMap<String, BTreeSet<usize>>,
}

impl Places {
    fn push(&mut self, place: Place) {
        self.all.push(place);
        self.find_by(self.all.len() - 1);
    }

    fn set(&mut self, index: usize, now: Details) {
        self.all[index].now = now;
        self.find_by(index);
    }

    fn find_by(&mut self, index: usize) {
        let now = &self.all[index].now;
        self.by_name
            .entry(compared(&now.name))
            .or_default()
            .insert(index);
        for ending in now.items.iter().filter_map(ending) {
            self.by_ending.entry(ending).or_default().insert(index);
        }
    }

    /// The contact this card is for sure: the same name and a shared number or address, or one of the two without a
    /// name and nobody else with that number. Without a number to tell by, only a contact that says all of it.
    fn of(&self, card: &Details) -> Option<usize> {
        let name = compared(&card.name);
        let says_all = |index: &usize| {
            let now = &self.all[*index].now;
            with_more(now, card) == *now
        };
        let sharing: BTreeSet<usize> = card
            .items
            .iter()
            .filter_map(|item| Some((item, self.by_ending.get(&ending(item)?)?)))
            .flat_map(|(item, known)| {
                known.iter().copied().filter(move |index| {
                    let items = &self.all[*index].now.items;
                    items.iter().any(|held| held.same_as(item))
                })
            })
            .collect();
        let named: Vec<usize> = sharing
            .iter()
            .copied()
            .filter(|index| compared(&self.all[*index].now.name) == name)
            .collect();
        if let Some(first) = named.first() {
            return Some(named.iter().copied().find(says_all).unwrap_or(*first));
        }
        if let (Some(only), 1) = (sharing.first(), sharing.len()) {
            if name.is_empty() || self.all[*only].now.name.trim().is_empty() {
                return Some(*only);
            }
        }
        self.by_name
            .get(&name)?
            .iter()
            .copied()
            .find(|index| !self.all[*index].taken && says_all(index))
    }
}

fn compared(name: &str) -> String {
    name.trim().to_lowercase()
}

/// The contact with what the card says more. Where both say something else, such as two organizations, the contact
/// keeps its own.
fn with_more(contact: &Details, card: &Details) -> Details {
    let mut now = contact.clone();
    if now.name.trim().is_empty() {
        now.name.clone_from(&card.name);
    }
    now.organization = now.organization.or_else(|| card.organization.clone());
    now.photo = now.photo.or_else(|| card.photo.clone());
    now.favorite |= card.favorite;
    now.is_me |= card.is_me;
    now.note = match (now.note, &card.note) {
        (Some(note), Some(more)) if !note.contains(more.as_str()) => {
            Some(format!("{note}\n{more}"))
        }
        (note, more) => note.or_else(|| more.clone()),
    };
    for item in &card.items {
        add(&mut now.items, item);
    }
    now
}

/// What an undo leaves.
pub(crate) struct UndoPlan {
    pub(crate) changes: Vec<ContactChange>,
    pub(crate) removed: usize,
    pub(crate) restored: usize,
    /// Contacts of the import that were changed since; they stay, without what the import wrote and nobody changed.
    /// One that became part of another contact stays there with everything.
    pub(crate) kept: usize,
}

impl ImportUndo {
    pub(crate) fn plan(&self, records: &BTreeMap<String, ContactRecord>) -> UndoPlan {
        let mut plan = UndoPlan {
            changes: Vec::new(),
            removed: 0,
            restored: 0,
            kept: 0,
        };
        let live = |id: &str| records.get(id).filter(|record| !record.is_deleted());
        // A contact that became part of another since: what the import wrote is there now, and stays.
        let mut gone = Vec::new();
        for (id, imported) in &self.created {
            match live(id).map(ContactRecord::details) {
                None => gone.push(id),
                Some(now) if says_the_same(&now, imported) => {
                    plan.changes.push(ContactChange::Delete { id: id.clone() });
                    plan.removed += 1;
                }
                Some(_) => plan.kept += 1,
            }
        }
        for (id, before, after) in &self.changed {
            let Some(now) = live(id).map(ContactRecord::details) else {
                gone.push(id);
                continue;
            };
            let (restored, changed_since) = taken_back(&now, before, after);
            if changed_since {
                plan.kept += 1;
            } else {
                plan.restored += 1;
            }
            if restored != now {
                plan.changes.push(ContactChange::Write {
                    id: id.clone(),
                    was: now,
                    now: restored,
                });
            }
        }
        if !gone.is_empty() {
            let joined: BTreeSet<String> = records
                .values()
                .filter(|record| !record.is_deleted())
                .flat_map(|record| record.details().items)
                .filter_map(|item| match item {
                    Item::JoinedId(id) => Some(id),
                    _ => None,
                })
                .collect();
            plan.kept += gone.iter().filter(|id| joined.contains(**id)).count();
        }
        plan
    }
}

/// The contact without what the import wrote on it, and whether something of that was changed since: that stays.
fn taken_back(now: &Details, before: &Details, after: &Details) -> (Details, bool) {
    fn field<T: Clone + PartialEq>(now: &mut T, before: &T, after: &T) -> bool {
        if before == after || now == before {
            return false;
        }
        if now != after {
            return true;
        }
        now.clone_from(before);
        false
    }
    let mut restored = now.clone();
    let mut changed = [
        field(&mut restored.name, &before.name, &after.name),
        field(
            &mut restored.organization,
            &before.organization,
            &after.organization,
        ),
        field(&mut restored.note, &before.note, &after.note),
        field(&mut restored.photo, &before.photo, &after.photo),
        field(&mut restored.favorite, &before.favorite, &after.favorite),
        field(&mut restored.is_me, &before.is_me, &after.is_me),
    ]
    .contains(&true);
    // An import puts its items after those that were there, and may give one of those its country code.
    for (index, wrote) in after.items.iter().enumerate() {
        let was = before.items.get(index);
        if was == Some(wrote) {
            continue;
        }
        if let Some(at) = restored.items.iter().position(|item| item == wrote) {
            match was {
                Some(was) => restored.items[at] = was.clone(),
                None => {
                    restored.items.remove(at);
                }
            }
        } else {
            changed |= restored.items.iter().any(|item| item.key() == wrote.key());
        }
    }
    (restored, changed)
}

/// Equal but for the order of the items.
fn says_the_same(one: &Details, other: &Details) -> bool {
    let in_order = |details: &Details| {
        let mut details = details.clone();
        details.items.sort_by_key(Item::key);
        details
    };
    in_order(one) == in_order(other)
}

/// A file's text without what belongs in no name or number.
fn plain(fields: Fields) -> Fields {
    let line = |text: &str| -> String {
        text.chars()
            .filter_map(|character| match character {
                '\r' | '\n' | '\t' => Some(' '),
                character => (!character.is_control()).then_some(character),
            })
            .collect::<String>()
            .trim()
            .to_owned()
    };
    let note = |text: String| -> String {
        text.replace("\r\n", "\n")
            .chars()
            .filter(|character| !character.is_control() || matches!(character, '\n' | '\t'))
            .collect::<String>()
            .trim()
            .to_owned()
    };
    let filled = |text: String| (!text.is_empty()).then_some(text);
    Fields {
        name: line(&fields.name),
        phones: fields
            .phones
            .into_iter()
            .map(|phone| ContactPhone {
                number: line(&phone.number),
                ..phone
            })
            .filter(|phone| !phone.number.is_empty())
            .collect(),
        emails: fields
            .emails
            .into_iter()
            .map(|email| ContactEmail {
                address: line(&email.address),
                ..email
            })
            .filter(|email| !email.address.is_empty())
            .collect(),
        note: fields.note.map(note).and_then(filled),
        organization: fields.organization.map(|text| line(&text)).and_then(filled),
        ..fields
    }
}
