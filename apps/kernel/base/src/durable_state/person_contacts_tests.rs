//! Made-up contacts only.
use super::*;
use crate::local::ContactPhone;
use crate::person_contacts::{people, Item};
use crate::test_temp_dir::TestTempDir;
use std::time::Instant;

const NOW: u64 = 1_800_000_000_000;

fn details(name: &str, number: &str) -> Details {
    Details {
        name: name.into(),
        items: vec![Item::Phone(ContactPhone {
            number: number.into(),
            label: None,
        })],
        ..Details::default()
    }
}

fn create(id: &str, details: Details) -> ContactChange {
    ContactChange::Create {
        id: id.into(),
        details,
    }
}

fn card(uid: &str, contact_id: &str) -> ContactChange {
    ContactChange::AgreeOnCard(BookCard {
        uid: uid.into(),
        contact_id: contact_id.into(),
        card: "BEGIN:VCARD\r\nEND:VCARD".into(),
        photo: None,
    })
}

struct Store {
    dir: TestTempDir,
    store: Option<DurableKernelStateStore>,
}

impl Store {
    fn new() -> Self {
        let dir = TestTempDir::new("person-contacts");
        let mut store = Self { dir, store: None };
        store.reopen();
        store
    }

    fn reopen(&mut self) {
        self.store = None;
        let path = self.dir.path().join("kernel.db");
        self.store = Some(DurableKernelStateStore::open(path).expect("the store opens"));
    }

    fn change(&self, changes: Vec<ContactChange>) -> Result<Vec<ContactRecord>, DaemonError> {
        self.change_at(NOW, changes)
    }

    fn change_at(
        &self,
        now_ms: u64,
        changes: Vec<ContactChange>,
    ) -> Result<Vec<ContactRecord>, DaemonError> {
        self.store
            .as_ref()
            .unwrap()
            .change_person_contacts(changes, now_ms)
    }

    /// Everything the contacts table holds, as text.
    fn stored_text(&self) -> String {
        rusqlite::Connection::open(self.dir.path().join("kernel.db"))
            .unwrap()
            .query_row(
                "SELECT group_concat(record_json) FROM person_contacts",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn all(&self) -> StoredContacts {
        self.store.as_ref().unwrap().person_contacts().unwrap()
    }

    fn cards(&self) -> Vec<BookCard> {
        self.store
            .as_ref()
            .unwrap()
            .person_contacts_book_cards()
            .unwrap()
    }
}

#[test]
fn contacts_are_the_same_after_the_store_is_opened_again() {
    let mut store = Store::new();
    let mut full = details("Person A", "+99 100 20001");
    full.note = Some("two\nlines; and, \"signs\"".into());
    full.organization = Some("Example Works".into());
    full.photo = Some("ab".repeat(32));
    full.favorite = true;
    full.items.push(Item::Alias("A".into()));
    full.items.push(Item::CardLine("BDAY:2000-01-01".into()));
    store
        .change(vec![create("a", full.clone()), card("book-1", "a")])
        .unwrap();
    store
        .change(vec![ContactChange::Delete { id: "a".into() }])
        .unwrap();
    store.change(vec![create("b", full.clone())]).unwrap();
    let before = store.all();
    store.reopen();
    let after = store.all();
    assert!(after.records == before.records);
    assert_eq!(after.sequence, before.sequence);
    assert!(after.records[0].is_deleted());
    assert!(after.records[1].details() == full);
    assert_eq!(store.cards().len(), 1);
}

#[test]
fn changes_given_together_are_stored_together_or_not_at_all() {
    let mut store = Store::new();
    store
        .change(vec![create("a", details("Person A", "+99 100 20001"))])
        .unwrap();
    let before = store.all();
    // The last one fails: there is no such contact.
    let refused = store.change(vec![
        create("b", details("Person B", "+99 100 20002")),
        card("book-2", "b"),
        ContactChange::Delete { id: "a".into() },
        ContactChange::Delete { id: "gone".into() },
    ]);
    assert!(refused.is_err());
    store.reopen();
    let after = store.all();
    assert!(after.records == before.records);
    assert_eq!(after.sequence, before.sequence);
    assert!(store.cards().is_empty());
}

#[test]
fn storing_what_is_there_changes_nothing() {
    let store = Store::new();
    let a = details("Person A", "+99 100 20001");
    let made = store.change(vec![create("a", a.clone())]).unwrap();
    let sequence = store.all().sequence;
    let again = store
        .change(vec![
            ContactChange::Merge(made[0].clone()),
            ContactChange::Write {
                id: "a".into(),
                was: Details::default(),
                now: a,
            },
        ])
        .unwrap();
    assert!(again.is_empty());
    assert_eq!(store.all().sequence, sequence);
}

#[test]
fn two_stores_that_exchange_their_contacts_hold_the_same() {
    let (one, other) = (Store::new(), Store::new());
    let a = details("Person A", "+99 100 20001");
    let made = one.change(vec![create("a", a.clone())]).unwrap();
    other
        .change(made.into_iter().map(ContactChange::Merge).collect())
        .unwrap();
    let mut noted = a.clone();
    noted.note = Some("a note".into());
    let edited = one
        .change(vec![ContactChange::Write {
            id: "a".into(),
            was: a,
            now: noted,
        }])
        .unwrap();
    let deleted = other
        .change(vec![ContactChange::Delete { id: "a".into() }])
        .unwrap();
    one.change(deleted.into_iter().map(ContactChange::Merge).collect())
        .unwrap();
    other
        .change(edited.into_iter().map(ContactChange::Merge).collect())
        .unwrap();
    let (one, other) = (one.all().records, other.all().records);
    assert!(one == other);
    assert!(!one[0].is_deleted() && one[0].details().note.is_some());
}

#[test]
fn a_deleted_contact_keeps_its_details_for_thirty_days_and_no_longer() {
    let store = Store::new();
    let kept = details("Person B", "+99 100 20002");
    store
        .change(vec![
            create("a", details("Person A", "+99 100 20001")),
            create("b", kept.clone()),
            ContactChange::Delete { id: "a".into() },
        ])
        .unwrap();
    let last = NOW + KEEP_DELETED_MS - 1;
    assert!(store.change_at(last, Vec::new()).unwrap().is_empty());
    assert!(store.stored_text().contains("Person A"));
    let forgotten = store.change_at(last + 1, Vec::new()).unwrap();
    assert_eq!(forgotten.len(), 1);
    let text = store.stored_text();
    assert!(!text.contains("Person A") && !text.contains("20001"));
    let records = store.all().records;
    assert!(records[0].is_deleted() && !records[1].is_deleted());
    assert!(records[1].details() == kept);
    // Once is enough.
    let sequence = store.all().sequence;
    assert!(store.change_at(last + 2, Vec::new()).unwrap().is_empty());
    assert_eq!(store.all().sequence, sequence);
}

#[test]
fn a_deleted_contact_waits_for_its_card_only_while_the_address_book_is_followed() {
    let store = Store::new();
    store
        .change(vec![
            create("a", details("Person A", "+99 100 20001")),
            ContactChange::BeginExchange(BookExchange {
                copy: "before".into(),
                since_ms: NOW,
                ended: false,
            }),
            card("book-1", "a"),
            ContactChange::Delete { id: "a".into() },
        ])
        .unwrap();
    let later = NOW + KEEP_DELETED_MS;
    assert!(store.change_at(later, Vec::new()).unwrap().is_empty());
    // Put back, the link stays for a later take-over, but not longer than the details.
    let link = store.cards();
    let end = ContactChange::EndExchange(link);
    assert_eq!(store.change_at(later, vec![end]).unwrap().len(), 1);
    assert!(store.cards().is_empty());
    assert!(!store.stored_text().contains("Person A"));
}

#[test]
fn an_edit_that_arrives_after_the_details_are_forgotten_brings_the_whole_contact_back() {
    let (one, other) = (Store::new(), Store::new());
    let a = details("Person A", "+99 100 20001");
    let made = one.change(vec![create("a", a.clone())]).unwrap();
    other
        .change(made.iter().cloned().map(ContactChange::Merge).collect())
        .unwrap();
    let mut noted = a.clone();
    noted.note = Some("a note".into());
    let edited = other
        .change(vec![ContactChange::Write {
            id: "a".into(),
            was: a,
            now: noted.clone(),
        }])
        .unwrap();
    one.change(vec![ContactChange::Delete { id: "a".into() }])
        .unwrap();
    let forgotten = one.change_at(NOW + KEEP_DELETED_MS, Vec::new()).unwrap();
    // The copy from before the edit does not bring it back.
    one.change(made.into_iter().map(ContactChange::Merge).collect())
        .unwrap();
    assert!(one.all().records[0].is_deleted());
    one.change_at(NOW + 2 * KEEP_DELETED_MS, Vec::new())
        .unwrap();
    one.change(edited.into_iter().map(ContactChange::Merge).collect())
        .unwrap();
    other
        .change(forgotten.into_iter().map(ContactChange::Merge).collect())
        .unwrap();
    let (one, other) = (one.all().records, other.all().records);
    assert!(one == other);
    assert!(!one[0].is_deleted() && one[0].details() == noted);
}

#[test]
fn five_thousand_contacts_are_stored_and_read() {
    let mut store = Store::new();
    let started = Instant::now();
    let changes = (0..5000)
        .map(|index| {
            create(
                &format!("id-{index:04}"),
                details(&format!("Person {index}"), &format!("+99 100 {index:05}")),
            )
        })
        .collect();
    assert_eq!(store.change(changes).unwrap().len(), 5000);
    println!("5000 contacts stored: {:?}", started.elapsed());
    store.reopen();
    let started = Instant::now();
    let records = store.all().records;
    println!("5000 contacts read: {:?}", started.elapsed());
    let started = Instant::now();
    assert_eq!(people(&records).people.len(), 5000);
    println!("5000 contacts made ready to show: {:?}", started.elapsed());
    let started = Instant::now();
    store
        .change(vec![ContactChange::Delete {
            id: "id-4999".into(),
        }])
        .unwrap();
    println!("one of 5000 changed: {:?}", started.elapsed());
}

#[test]
fn a_damaged_contact_is_named_and_not_quoted() {
    let store = Store::new();
    store
        .change(vec![create("a", details("Person A", "+99 100 20001"))])
        .unwrap();
    rusqlite::Connection::open(store.dir.path().join("kernel.db"))
        .unwrap()
        .execute(
            "UPDATE person_contacts SET record_json = replace(record_json, '\"items\"', '\"Person A\"')",
            [],
        )
        .unwrap();
    let error = store
        .store
        .as_ref()
        .unwrap()
        .person_contacts()
        .err()
        .expect("a damaged contact is refused")
        .to_string();
    assert!(error.contains("contact a "), "{error}");
    assert!(!error.contains("Person A") && !error.contains("20001"));
}
