//! Made-up contacts only.
use super::*;
use crate::local::{ContactEmail, ContactPhone, ContactPhoneLabel};
use crate::person_doc::{next, observe, Stamp};
use rand::rngs::StdRng;
use rand::{Rng as _, SeedableRng as _};
use std::collections::BTreeMap;

const NOW: u64 = 1_800_000_000_000;
const YEAR: u64 = 365 * 24 * 60 * 60 * 1000;

/// One machine's copy of the contacts, with a wall clock of its own.
#[derive(Clone)]
struct Copy {
    clock: Stamp,
    wall: u64,
    records: BTreeMap<String, ContactRecord>,
}

impl Copy {
    fn new(replica: u8, wall: u64) -> Self {
        Self {
            clock: Stamp {
                ms: 0,
                n: 0,
                r: format!("{replica:016x}"),
            },
            wall,
            records: BTreeMap::new(),
        }
    }

    fn stamp(&mut self) -> Stamp {
        self.clock = next(&self.clock, self.wall);
        self.clock.clone()
    }

    fn create(&mut self, id: &str, details: &Details) {
        let stamp = self.stamp();
        self.records.insert(
            id.to_owned(),
            ContactRecord::new(id.to_owned(), details, &stamp),
        );
    }

    fn details(&self, id: &str) -> Details {
        self.records[id].details()
    }

    fn edit(&mut self, id: &str, change: impl FnOnce(&mut Details)) {
        let was = self.details(id);
        let mut now = was.clone();
        change(&mut now);
        let stamp = self.stamp();
        self.records.get_mut(id).unwrap().write(&was, &now, &stamp);
    }

    fn delete(&mut self, id: &str) {
        self.records.get_mut(id).unwrap().delete();
    }

    fn has(&self, id: &str) -> bool {
        !self.records[id].is_deleted()
    }

    fn take(&mut self, other: &Self) {
        for (id, record) in &other.records {
            if let Some(latest) = record.latest() {
                self.clock = observe(&self.clock, latest, self.wall);
            }
            self.records
                .entry(id.clone())
                .and_modify(|held| {
                    held.merge(record);
                })
                .or_insert_with(|| record.clone());
        }
    }
}

fn sync(one: &mut Copy, other: &mut Copy) {
    let before = one.clone();
    one.take(other);
    other.take(&before);
    assert!(one.records == other.records, "the copies differ");
}

fn phone(number: &str) -> Item {
    Item::Phone(ContactPhone {
        number: number.into(),
        label: None,
    })
}

fn email(address: &str) -> Item {
    Item::Email(ContactEmail {
        address: address.into(),
        label: None,
    })
}

fn named(name: &str, items: &[Item]) -> Details {
    Details {
        name: name.into(),
        items: items.to_vec(),
        ..Details::default()
    }
}

/// Two machines that both hold the contact `c`.
fn two(details: &Details) -> (Copy, Copy) {
    let mut one = Copy::new(1, NOW);
    let mut other = Copy::new(2, NOW + 1000);
    one.create("c", details);
    sync(&mut one, &mut other);
    (one, other)
}

#[test]
fn changes_to_different_fields_made_apart_both_stay() {
    let (mut one, mut other) = two(&named("Person A", &[phone("+99 100 20001")]));
    one.edit("c", |c| c.note = Some("a note".into()));
    other.edit("c", |c| c.organization = Some("Example Works".into()));
    sync(&mut one, &mut other);
    let c = one.details("c");
    assert!(c.note.as_deref() == Some("a note"));
    assert!(c.organization.as_deref() == Some("Example Works"));
}

#[test]
fn of_two_changes_to_one_field_the_later_stays() {
    let (mut one, mut other) = two(&named("Person A", &[]));
    other.edit("c", |c| c.name = "Later".into());
    one.edit("c", |c| c.name = "Earlier".into());
    sync(&mut one, &mut other);
    assert!(one.details("c").name == "Later");
}

#[test]
fn numbers_added_apart_are_joined_and_a_removed_one_stays_gone() {
    let (mut one, mut other) = two(&named("Person A", &[phone("+99 100 20001")]));
    one.edit("c", |c| c.items.push(phone("+99 100 20002")));
    other.edit("c", |c| c.items.push(phone("+99 100 20003")));
    let stale = other.clone();
    sync(&mut one, &mut other);
    assert_eq!(one.details("c").items.len(), 3);

    one.edit("c", |c| {
        c.items.remove(0);
    });
    other.edit("c", |c| c.note = Some("a note".into()));
    sync(&mut one, &mut other);
    one.take(&stale);
    let c = one.details("c");
    assert_eq!(c.items.len(), 2);
    assert!(!c.items.contains(&phone("+99 100 20001")));
    assert!(c.note.is_some());
}

#[test]
fn a_change_the_editor_had_not_seen_is_not_undone_by_the_edit() {
    let (mut one, mut other) = two(&named("Person A", &[phone("+99 100 20001")]));
    let opened = one.details("c");
    other.edit("c", |c| c.items.push(phone("+99 100 20002")));
    sync(&mut one, &mut other);
    let mut saved = opened.clone();
    saved.name = "Person B".into();
    let stamp = one.stamp();
    one.records
        .get_mut("c")
        .unwrap()
        .write(&opened, &saved, &stamp);
    let c = one.details("c");
    assert!(c.name == "Person B");
    assert_eq!(c.items.len(), 2);
}

#[test]
fn a_delete_does_not_take_away_an_edit_it_had_not_seen() {
    // Whichever of the two came first.
    for edit_first in [true, false] {
        let (mut one, mut other) = two(&named("Person A", &[phone("+99 100 20001")]));
        let (editor, deleter) = if edit_first {
            (&mut one, &mut other)
        } else {
            (&mut other, &mut one)
        };
        editor.edit("c", |c| c.note = Some("a note".into()));
        deleter.delete("c");
        sync(&mut one, &mut other);
        assert!(one.has("c"));
        let c = one.details("c");
        assert!(c.name == "Person A" && c.note.is_some() && c.items.len() == 1);
    }
}

#[test]
fn a_delete_that_had_seen_every_change_stays() {
    let (mut one, mut other) = two(&named("Person A", &[]));
    let stale = other.clone();
    one.edit("c", |c| c.note = Some("a note".into()));
    sync(&mut one, &mut other);
    other.delete("c");
    sync(&mut one, &mut other);
    one.take(&stale);
    assert!(!one.has("c"));
}

#[test]
fn a_wrong_clock_loses_nothing() {
    for (wall_one, wall_other) in [(NOW + YEAR, NOW), (NOW - YEAR, NOW), (NOW, NOW + YEAR)] {
        let mut one = Copy::new(1, wall_one);
        let mut other = Copy::new(2, wall_other);
        one.create("c", &named("Person A", &[phone("+99 100 20001")]));
        sync(&mut one, &mut other);
        // Written after the other's change was seen: it wins, whatever the clocks say.
        other.edit("c", |c| c.name = "Second".into());
        sync(&mut one, &mut other);
        one.edit("c", |c| c.name = "Third".into());
        // The clock is set back between two changes.
        one.wall -= YEAR;
        one.edit("c", |c| c.items.push(phone("+99 100 20002")));
        other.edit("c", |c| c.items.push(phone("+99 100 20003")));
        sync(&mut one, &mut other);
        let c = other.details("c");
        assert!(c.name == "Third");
        assert_eq!(c.items.len(), 3);
    }
}

#[test]
fn writing_the_same_again_changes_nothing() {
    let details = named(
        "Person A",
        &[phone("+99 100 20001"), email("a@example.org")],
    );
    let (mut one, _) = two(&details);
    let before = one.records["c"].clone();
    let stamp = one.stamp();
    let record = one.records.get_mut("c").unwrap();
    assert!(!record.write(&Details::default(), &details, &stamp));
    assert!(*record == before);
}

#[test]
fn the_order_of_numbers_is_the_persons() {
    let (a, b, c) = (
        phone("+99 100 20001"),
        phone("+99 100 20002"),
        phone("+99 100 20003"),
    );
    let (mut one, mut other) = two(&named("Person A", &[a.clone(), b.clone()]));
    one.edit("c", |d| d.items = vec![c.clone(), b.clone(), a.clone()]);
    sync(&mut one, &mut other);
    assert!(other.details("c").items == [c.clone(), b.clone(), a.clone()]);
    other.edit("c", |d| {
        d.items.remove(1);
        d.items.push(email("a@example.org"));
    });
    assert!(other.details("c").items == [c, a, email("a@example.org")]);
}

#[test]
fn a_new_label_or_spelling_replaces_the_number() {
    let (mut one, mut other) = two(&named("Person A", &[phone("+99 100 20001")]));
    let relabelled = Item::Phone(ContactPhone {
        number: "+99-100-20001".into(),
        label: Some(ContactPhoneLabel::Work),
    });
    one.edit("c", |c| c.items = vec![relabelled.clone()]);
    other.edit("c", |c| c.note = Some("a note".into()));
    sync(&mut one, &mut other);
    assert!(other.details("c").items == [relabelled]);
}

/// Random work on three machines with wrong clocks, exchanged at random: afterwards every order of merging gives
/// the same contacts.
#[test]
fn any_order_of_merging_gives_the_same_contacts() {
    for seed in 0..400 {
        let mut random = StdRng::seed_from_u64(seed);
        let mut copies = [
            Copy::new(1, NOW),
            Copy::new(2, NOW + YEAR),
            Copy::new(3, NOW - YEAR),
        ];
        copies[0].create("c", &named("Person A", &[phone("+99 100 20000")]));
        copies[1].create("d", &named("Person D", &[]));
        for step in 0..random.gen_range(5..40) {
            let at = random.gen_range(0..3);
            let from = random.gen_range(0..3);
            let id = if random.gen_bool(0.7) { "c" } else { "d" };
            let number = phone(&format!("+99 100 2000{}", random.gen_range(0..4)));
            let choice = random.gen_range(0..8);
            let copy = &mut copies[at];
            copy.wall = copy.wall + random.gen_range(0..2000) - 900;
            if choice < 2 && at != from {
                let other = copies[from].clone();
                copies[at].take(&other);
            } else if !copy.records.contains_key(id) {
                continue;
            } else {
                match choice {
                    2 => copy.delete(id),
                    3 => copy.edit(id, |c| c.name = format!("Name {step}")),
                    4 => copy.edit(id, |c| c.items.retain(|item| *item != number)),
                    5 => copy.edit(id, |c| c.items.insert(0, number)),
                    _ => copy.edit(id, |c| c.items.push(number)),
                }
            }
        }
        let merged = |order: [usize; 3]| {
            let mut result = copies[order[0]].clone();
            result.take(&copies[order[1]]);
            result.take(&copies[order[2]]);
            result.records
        };
        let expected = merged([0, 1, 2]);
        for order in [[0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
            assert!(merged(order) == expected, "seed {seed}, order {order:?}");
        }
        // Two that merged first, then the third; and everything a second time.
        let mut pair = copies[1].clone();
        pair.take(&copies[2]);
        let mut result = copies[0].clone();
        result.take(&pair);
        assert!(result.records == expected, "seed {seed}, grouped");
        for copy in &copies {
            result.take(copy);
        }
        assert!(result.records == expected, "seed {seed}, repeated");
    }
}

fn shown(contacts: &[(&str, Details)]) -> Vec<Person> {
    joined(contacts).people
}

fn joined(contacts: &[(&str, Details)]) -> People {
    let mut copy = Copy::new(1, NOW);
    for (id, details) in contacts {
        copy.create(id, details);
    }
    people(copy.records.values())
}

#[test]
fn two_people_with_one_shared_number_stay_two() {
    let home = phone("+99 100 20001");
    let people = shown(&[
        ("a", named("Person A", std::slice::from_ref(&home))),
        ("b", named("Person B", std::slice::from_ref(&home))),
        // A number alone could be either of them.
        ("n", named("", &[home])),
    ]);
    assert_eq!(people.len(), 3);
}

#[test]
fn one_person_saved_on_two_machines_is_shown_once_with_everything() {
    let mut saved = named("Person A", &[phone("0100 20001"), email("a@example.org")]);
    saved.note = Some("met in May".into());
    let mut again = named(
        "person a",
        &[phone("+99 100 20001"), phone("+99 100 20002")],
    );
    again.note = Some("likes tea".into());
    let people = shown(&[
        ("a", saved),
        ("b", again),
        ("n", named("", &[phone("+99 100 20002")])),
    ]);
    assert_eq!(people.len(), 1);
    assert_eq!(people[0].ids, ["a", "b", "n"]);
    let details = &people[0].details;
    assert_eq!(details.items.len(), 3);
    assert!(details.items.contains(&phone("+99 100 20001")));
    assert!(details
        .note
        .as_deref()
        .is_some_and(|note| note.contains("May") && note.contains("tea")));
}

#[test]
fn the_same_name_alone_or_a_short_number_joins_nobody() {
    let people = shown(&[
        ("a", named("Person A", &[phone("112")])),
        ("b", named("Person A", &[phone("112")])),
        ("c", named("Person A", &[])),
    ]);
    assert_eq!(people.len(), 3);
}

#[test]
fn what_is_in_doubt_stays_apart_and_is_offered() {
    let number = phone("+99 100 20001");
    let with = |name: &str| named(name, std::slice::from_ref(&number));
    let offered = |contacts: &[(&str, Details)]| {
        let joined = joined(contacts);
        assert_eq!(joined.people.len(), contacts.len(), "nothing is joined");
        joined
            .maybe_one
            .into_iter()
            .map(|(one, other)| format!("{one}{other}"))
            .collect::<Vec<_>>()
    };
    // The same name, and nothing in common.
    let other = named("Anna Example", &[phone("+99 100 20002")]);
    assert_eq!(
        offered(&[("a", with("Anna Example")), ("b", other)]),
        ["ab"]
    );
    // A shared number, and one name is part of the other.
    assert_eq!(
        offered(&[("a", with("Anna")), ("b", with("Anna Example"))]),
        ["ab"]
    );
    // A number alone that two people have. The two themselves are not in doubt.
    assert_eq!(
        offered(&[("a", with("Anna")), ("b", with("Bert")), ("c", with(""))]),
        ["ac", "bc"]
    );
}

#[test]
fn one_person_saved_twice_is_joined_and_not_offered() {
    let number = phone("+99 100 20001");
    let with = |name: &str| named(name, std::slice::from_ref(&number));
    let joined = joined(&[("a", with("Anna")), ("b", with("anna")), ("c", with(""))]);
    assert_eq!(joined.people.len(), 1);
    assert!(joined.maybe_one.is_empty());
}

#[test]
fn only_the_card_named_last_is_the_persons_own() {
    let own = |name: &str| Details {
        is_me: true,
        ..named(name, &[])
    };
    let people = shown(&[("b", own("Person B")), ("a", own("Person A"))]);
    let own: Vec<_> = people
        .iter()
        .filter(|person| person.details.is_me)
        .map(|person| person.ids[0].as_str())
        .collect();
    assert_eq!(own, ["a"]);
}

#[test]
fn a_number_taken_out_of_a_joined_person_does_not_come_back_in_its_other_spelling() {
    let mut copy = Copy::new(1, NOW);
    copy.create(
        "a",
        &named("Person A", &[phone("0100 20001"), phone("+99 100 20001")]),
    );
    let shown = people(copy.records.values()).people.remove(0).details;
    assert_eq!(shown.items.len(), 1);
    let mut wanted = shown.clone();
    wanted.items.clear();
    let stamp = copy.stamp();
    copy.records
        .get_mut("a")
        .unwrap()
        .write(&shown, &wanted, &stamp);
    assert!(copy.details("a").items.is_empty());
}

#[test]
fn five_thousand_contacts_stay_five_thousand() {
    let mut copy = Copy::new(1, NOW);
    for index in 0..5000 {
        copy.create(
            &format!("id-{index:04}"),
            &named(
                &format!("Person {index}"),
                &[phone(&format!("+99 100 {index:05}"))],
            ),
        );
    }
    let started = std::time::Instant::now();
    assert_eq!(people(copy.records.values()).people.len(), 5000);
    println!("people() of 5000 contacts: {:?}", started.elapsed());
}

#[test]
fn debug_text_holds_nothing_of_the_contact() {
    let mut details = named(
        "Person A",
        &[phone("+99 100 20001"), email("a@example.org")],
    );
    details.note = Some("a note".into());
    let (one, _) = two(&details);
    let text = format!(
        "{:?} {:?} {:?}",
        one.records["c"],
        details,
        people(one.records.values())
    );
    for private in ["Person A", "20001", "example.org", "a note"] {
        assert!(!text.contains(private), "{private} is in the text");
    }
}
