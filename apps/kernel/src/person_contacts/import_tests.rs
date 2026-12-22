//! Reading vCard files into the contacts, twice and in doubt, against the real store. Made-up contacts only.
use super::import::{plan, read, CardBecomes, ImportPlan};
use super::*;
use crate::durable_state::DurableKernelStateStore;
use crate::test_temp_dir::TestTempDir;
use std::collections::BTreeMap;

const NOW: u64 = 1_800_000_000_000;

struct Contacts {
    _dir: TestTempDir,
    store: DurableKernelStateStore,
    ids: u32,
}

impl Contacts {
    fn new() -> Self {
        let dir = TestTempDir::new("contacts-import");
        let store = DurableKernelStateStore::open(dir.path().join("kernel.db")).unwrap();
        Self {
            _dir: dir,
            store,
            ids: 0,
        }
    }

    fn records(&self) -> BTreeMap<String, ContactRecord> {
        let records = self.store.person_contacts().unwrap().records;
        records
            .into_iter()
            .map(|record| (record.id().to_owned(), record))
            .collect()
    }

    fn shown(&self) -> ShownContacts {
        ShownContacts::new(self.records().values(), 0)
    }

    fn import(&mut self, file: &str) -> ImportPlan {
        let (cards, _) = read(file);
        let mut ids = self.ids;
        let mut planned = plan(self.shown().people(), &cards, || {
            ids += 1;
            format!("imported-{ids:05}")
        });
        self.ids = ids;
        self.store
            .change_person_contacts(std::mem::take(&mut planned.changes), NOW)
            .unwrap();
        planned
    }

    fn names(&self) -> Vec<String> {
        let shown = self.shown();
        let people = shown.people().iter();
        people.map(|person| person.details.name.clone()).collect()
    }
}

fn file(cards: &[&[&str]]) -> String {
    cards
        .iter()
        .map(|lines| {
            format!(
                "BEGIN:VCARD\r\nVERSION:3.0\r\n{}\r\nEND:VCARD\r\n",
                lines.join("\r\n")
            )
        })
        .collect()
}

fn becomes(plan: &ImportPlan) -> Vec<CardBecomes> {
    plan.cards.iter().map(|card| card.becomes).collect()
}

use CardBecomes::{More, New, Nothing};

#[test]
fn a_number_two_people_share_keeps_them_two_people() {
    let mut contacts = Contacts::new();
    let family = file(&[
        &["FN:Anna Example", "TEL:+99 100 20001"],
        &["FN:Bert Example", "TEL:+99 100 20001"],
    ]);
    assert_eq!(becomes(&contacts.import(&family)), [New, New]);
    assert_eq!(contacts.names(), ["Anna Example", "Bert Example"]);
    assert_eq!(becomes(&contacts.import(&family)), [Nothing, Nothing]);
    assert_eq!(contacts.names(), ["Anna Example", "Bert Example"]);
}

#[test]
fn only_what_is_sure_joins_and_what_is_in_doubt_is_asked() {
    let mut contacts = Contacts::new();
    contacts.import(&file(&[
        &[
            "FN:Anna Example",
            "TEL:+99 100 20001",
            "ORG:One Ltd",
            "NOTE:first",
        ],
        &["TEL:+99 100 20002"],
        &["FN:Carl", "EMAIL:carl@example.org"],
    ]));
    let more = file(&[
        // The same name and number, written otherwise: more about the same person.
        &[
            "FN:anna example",
            "TEL:+99-100-20001",
            "EMAIL:anna@example.org",
            "ORG:Two Ltd",
            "NOTE:second",
        ],
        // A name for the number that had none.
        &["FN:Dora", "TEL:+99 100 20002"],
        // Perhaps the same Carl, and perhaps not.
        &["FN:Carl Example", "EMAIL:carl@example.org"],
        // Another Anna Example, without a number to tell by.
        &["FN:Anna Example", "ORG:Three Ltd"],
    ]);
    assert_eq!(becomes(&contacts.import(&more)), [More, More, New, New]);
    let shown = contacts.shown();
    let anna = &shown.with_number("+99 100 20001")[0].details;
    assert_eq!(anna.organization.as_deref(), Some("One Ltd"));
    assert_eq!(anna.note.as_deref(), Some("first\nsecond"));
    assert_eq!(anna.items.len(), 2);
    assert_eq!(
        contacts.names(),
        [
            "Anna Example",
            "Anna Example",
            "Carl",
            "Carl Example",
            "Dora"
        ]
    );
    assert_eq!(shown.maybe_one().count(), 2);
    assert_eq!(
        becomes(&contacts.import(&more)),
        [Nothing, Nothing, Nothing, Nothing]
    );
}

#[test]
fn a_file_of_five_thousand_read_twice_loses_and_doubles_none() {
    let mut contacts = Contacts::new();
    let cards: Vec<Vec<String>> = (0..5000)
        .map(|index| {
            let name = format!("FN:Person {}", index / 2);
            match index % 5 {
                // Nothing but a name, and the name is there twice.
                0 | 1 => vec![name],
                // A service's short number.
                2 => vec![name, format!("TEL:{}", 100 + index % 900)],
                3 => vec![name, format!("TEL:+99 200 {:05}", index / 8)],
                _ => vec![
                    name,
                    format!("TEL:+99 300 {index:05}"),
                    "BDAY:2000-01-01".into(),
                ],
            }
        })
        .collect();
    let text: String = cards
        .iter()
        .map(|lines| file(&[&lines.iter().map(String::as_str).collect::<Vec<_>>()]))
        .collect();
    let first = contacts.import(&text);
    assert_eq!(first.cards.len(), 5000);
    let names = contacts.names();
    // Every name of the file is there, as often as it was.
    let mut wanted: Vec<String> = cards.iter().map(|lines| lines[0][3..].to_owned()).collect();
    let mut held = names.clone();
    wanted.sort();
    held.sort();
    assert!(held == wanted, "{} of {}", held.len(), wanted.len());
    let second = contacts.import(&text);
    assert!(becomes(&second).iter().all(|card| *card == Nothing));
    assert!(contacts.names() == names);
}

#[test]
fn an_undo_takes_back_what_the_import_did_and_nothing_since() {
    let mut contacts = Contacts::new();
    contacts.import(&file(&[&["FN:Anna", "TEL:+99 100 20001"]]));
    let before = contacts.shown().people()[0].details.clone();
    let done = contacts.import(&file(&[
        &["FN:Anna", "TEL:+99 100 20001", "EMAIL:anna@example.org"],
        &[
            "FN:Bert",
            "TEL:+99 100 20002",
            "TEL;TYPE=WORK:+99-100-20002",
        ],
        &["FN:Carl", "TEL:+99 100 20003"],
    ]));
    let carl = contacts.shown().with_number("+99 100 20003")[0].clone();
    let mut edited = carl.details.clone();
    edited.note = Some("mine".into());
    contacts
        .store
        .change_person_contacts(
            vec![
                crate::durable_state::person_contacts::ContactChange::Write {
                    id: carl.ids[0].clone(),
                    was: carl.details,
                    now: edited,
                },
            ],
            NOW,
        )
        .unwrap();
    let undo = done.undo.plan(&contacts.records());
    assert_eq!((undo.removed, undo.restored, undo.kept), (1, 1, 1));
    contacts
        .store
        .change_person_contacts(undo.changes, NOW)
        .unwrap();
    assert_eq!(contacts.names(), ["Anna", "Carl"]);
    assert!(contacts.shown().people()[0].details == before);
}

#[test]
fn the_persons_own_card_stays_the_one_it_is() {
    let mut contacts = Contacts::new();
    contacts.import(&file(&[&["FN:Me", "X-CHARIOX-MY-CARD:true"]]));
    contacts.import(&file(&[&["FN:Somebody", "X-CHARIOX-MY-CARD:true"]]));
    let shown = contacts.shown();
    let own: Vec<&str> = shown
        .people()
        .iter()
        .filter(|person| person.details.is_me)
        .map(|person| person.details.name.as_str())
        .collect();
    assert_eq!(own, ["Me"]);
}
