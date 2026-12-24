//! The bridge's rules against an address book in memory that behaves as evolution-data-server does: it gives each
//! card its uid and notes the time of every change on it. Made-up contacts only.
use super::*;
use crate::durable_state::person_contacts::ContactChange;
use crate::durable_state::DurableKernelStateStore;
use crate::local::ContactPhone;
use crate::test_temp_dir::TestTempDir;
use std::collections::BTreeMap;

const NOW: u64 = 1_800_000_000_000;

struct Phone {
    _dir: TestTempDir,
    store: DurableKernelStateStore,
    book: BTreeMap<String, String>,
    /// The photos this machine keeps.
    photos: BTreeMap<String, Vec<u8>>,
    /// Uids and times the address book gave out.
    given: u32,
    ids: u32,
}

impl Phone {
    fn new() -> Self {
        let dir = TestTempDir::new("contacts-bridge");
        let store = DurableKernelStateStore::open(dir.path().join("kernel.db")).unwrap();
        Self {
            _dir: dir,
            store,
            book: BTreeMap::new(),
            photos: BTreeMap::new(),
            given: 0,
            ids: 0,
        }
    }

    /// A card saved by the phone's own app or from here: the address book writes its own lines on it.
    fn save(&mut self, uid: Option<&str>, card: &str) -> String {
        self.given += 1;
        let uid = uid.map_or_else(|| format!("pas-id-{:05}", self.given), str::to_owned);
        let lines: Vec<&str> = card
            .split("\r\n")
            .filter(|line| !line.starts_with("UID:") && !line.starts_with("REV:"))
            .collect();
        let (end, lines) = lines.split_last().unwrap();
        let card = format!(
            "{}\r\nUID:{uid}\r\nREV:{}\r\n{end}",
            lines.join("\r\n"),
            self.given
        );
        self.book.insert(uid.clone(), card);
        uid
    }

    /// One exchange. `steps` is after how many steps, counted over both sides, the machine stops.
    fn exchange(&mut self, steps: usize) -> Result<bool, ManyCardsGone> {
        self.exchange_when(steps, CardsGone::AskWhenMany)
    }

    fn records(&self) -> BTreeMap<String, ContactRecord> {
        let records = self.store.person_contacts().unwrap().records;
        records
            .into_iter()
            .map(|record| (record.id().to_owned(), record))
            .collect()
    }

    fn exchange_when(
        &mut self,
        mut steps: usize,
        when_gone: CardsGone,
    ) -> Result<bool, ManyCardsGone> {
        let book: Vec<CardNow> = self
            .book
            .iter()
            .map(|(uid, card)| CardNow {
                uid: uid.clone(),
                card: card.clone(),
            })
            .collect();
        let agreed = self.store.person_contacts_book_cards().unwrap();
        let records = self.records();
        let mut ids = self.ids;
        let photos = self.photos.clone();
        let photo = |sha256: &str| photos.get(sha256).cloned();
        let cards = BookCards(&photo);
        let changes = changes_from_book(&cards, &book, &agreed, &records, when_gone, || {
            ids += 1;
            format!("contact-{ids:05}")
        })?;
        self.ids = ids;
        let mut go_on = || {
            let more = steps > 0;
            steps = steps.saturating_sub(1);
            more
        };
        if !go_on() {
            return Ok(false);
        }
        self.change(changes);
        let agreed = self.store.person_contacts_book_cards().unwrap();
        let records = self.records();
        for step in changes_to_book(&cards, &agreed, &records) {
            if !go_on() {
                return Ok(false);
            }
            let noted = match step {
                BookStep::Add {
                    contact_id, card, ..
                } => {
                    let uid = self.save(None, &card);
                    self.agree(uid, contact_id)
                }
                BookStep::Change {
                    uid,
                    contact_id,
                    before,
                    card,
                    ..
                } => {
                    assert!(self.book[&uid] == before);
                    self.save(Some(&uid), &card);
                    self.agree(uid, contact_id)
                }
                BookStep::Remove { uid, .. } => {
                    self.book.remove(&uid);
                    ContactChange::ForgetCard { uid }
                }
            };
            // The machine may also stop between the address book and the note of it.
            if !go_on() {
                return Ok(false);
            }
            self.change(vec![noted]);
        }
        Ok(true)
    }

    /// The take-over after the address book was put back, and the exchanges after it.
    fn take_over_again(&mut self) {
        let known = self.store.person_contacts_book_cards().unwrap();
        let book: Vec<CardNow> = self
            .book
            .iter()
            .map(|(uid, card)| CardNow {
                uid: uid.clone(),
                card: card.clone(),
            })
            .collect();
        let (_, forget) = known_from_before(known, &book, &self.records());
        self.change(forget);
        self.exchange(usize::MAX).unwrap();
        self.exchange(usize::MAX).unwrap();
    }

    fn agree(&self, uid: String, contact_id: String) -> ContactChange {
        let card = self.book[&uid].clone();
        let photo = super::vcard::Card::parse(&card)
            .photo_bytes()
            .map(|photo| sha256_of(&photo))
            .filter(|sha256| self.photos.contains_key(sha256));
        ContactChange::AgreeOnCard(crate::durable_state::person_contacts::BookCard {
            uid,
            contact_id,
            card,
            photo,
        })
    }

    fn change(&self, changes: Vec<ContactChange>) {
        self.store.change_person_contacts(changes, NOW).unwrap();
    }

    fn edit(&self, id: &str, change: impl FnOnce(&mut Details)) {
        let records = self.store.person_contacts().unwrap().records;
        let was = records
            .iter()
            .find(|record| record.id() == id)
            .unwrap()
            .details();
        let mut now = was.clone();
        change(&mut now);
        self.change(vec![ContactChange::Write {
            id: id.into(),
            was,
            now,
        }]);
    }

    /// The names of the contacts that are there, sorted.
    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .store
            .person_contacts()
            .unwrap()
            .records
            .iter()
            .filter(|record| !record.is_deleted())
            .map(|record| record.details().name)
            .collect();
        names.sort();
        names
    }

    fn names_in_book(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .book
            .values()
            .map(|card| details_on_card(card).name)
            .collect();
        names.sort();
        names
    }
}

fn card(name: &str, lines: &[&str]) -> String {
    let mut all = vec![
        "BEGIN:VCARD".to_owned(),
        "VERSION:3.0".to_owned(),
        format!("FN:{name}"),
    ];
    all.extend(lines.iter().map(|line| (*line).to_owned()));
    all.push("END:VCARD".to_owned());
    all.join("\r\n")
}

fn number(number: &str) -> Item {
    Item::Phone(ContactPhone {
        number: number.into(),
        label: None,
    })
}

#[test]
fn two_thousand_contacts_are_taken_over_once_and_the_address_book_stays_as_it_was() {
    let mut phone = Phone::new();
    for index in 0..2000 {
        let tel = format!("TEL;TYPE=CELL:+99 100 {index:05}");
        let shared = format!("TEL;TYPE=HOME:+99 200 {:05}", index / 4);
        let again = format!("TEL;TYPE=WORK:+99-100-{index:05}");
        let lines: Vec<&str> = match index % 5 {
            // The same number twice, under two labels.
            0 => vec![&tel, &again, "BDAY:2000-01-01"],
            // A number a family shares.
            1 => vec![&tel, &shared],
            2 => vec![&shared, "ADR;TYPE=HOME:;;1 Example Street;Example Town;;;"],
            3 => vec!["NICKNAME:One\\, Two,Three", "NOTE:a\\nb"],
            _ => vec![],
        };
        // Every tenth name is there twice: two people, as far as anyone knows.
        let name = format!("Person {}", if index % 10 == 9 { index - 1 } else { index });
        phone.save(None, &card(&name, &lines));
    }
    let before = phone.book.clone();
    for _ in 0..3 {
        assert_eq!(phone.exchange(usize::MAX), Ok(true));
        assert!(phone.book == before, "the address book changed");
        assert_eq!(phone.names().len(), 2000);
        assert!(phone.names() == phone.names_in_book());
    }
}

#[test]
fn a_stop_at_any_step_loses_and_doubles_nothing() {
    for stop in 0..12 {
        let mut phone = Phone::new();
        for name in ["Person A", "Person B", "Person C"] {
            phone.save(None, &card(name, &["TEL:+99 100 20001"]));
        }
        assert_eq!(phone.exchange(usize::MAX), Ok(true));
        // The store: one new, one changed, one deleted. The phone's own app: one new.
        phone.change(vec![
            ContactChange::Create {
                id: "new".into(),
                details: Details {
                    name: "Person N".into(),
                    items: vec![number("+99 100 20009")],
                    ..Details::default()
                },
            },
            ContactChange::Delete {
                id: "contact-00001".into(),
            },
        ]);
        phone.edit("contact-00002", |c| c.name = "Person B2".into());
        phone.save(None, &card("Person P", &[]));

        phone.exchange(stop).unwrap();
        assert_eq!(phone.exchange(usize::MAX), Ok(true));
        let expected = ["Person B2", "Person C", "Person N", "Person P"];
        assert_eq!(phone.names(), expected, "stopped after {stop}");
        assert_eq!(phone.names_in_book(), expected, "stopped after {stop}");
        let settled = phone.book.clone();
        assert_eq!(phone.exchange(usize::MAX), Ok(true));
        assert!(phone.book == settled, "the exchange does not settle");
    }
}

#[test]
fn a_change_on_each_side_of_one_contact_both_stay() {
    let mut phone = Phone::new();
    let uid = phone.save(
        None,
        &card(
            "Person A",
            &["TEL;TYPE=CELL;X-OTHER=1:+99 100 20001", "BDAY:2000-01-01"],
        ),
    );
    phone.exchange(usize::MAX).unwrap();
    phone.edit("contact-00001", |c| {
        c.items.insert(1, number("+99 100 20002"))
    });
    let changed = phone.book[&uid].replace("FN:Person A", "FN:Person Z");
    phone.save(Some(&uid), &changed);
    phone.exchange(usize::MAX).unwrap();
    assert_eq!(phone.names(), ["Person Z"]);
    let card = &phone.book[&uid];
    for kept in [
        "FN:Person Z",
        "X-OTHER=1:+99 100 20001",
        "+99 100 20002",
        "BDAY:2000-01-01",
    ] {
        assert!(card.contains(kept), "{kept} is not in the card");
    }
}

#[test]
fn a_contact_deleted_by_the_phones_app_goes_unless_it_was_changed_here() {
    let mut phone = Phone::new();
    let gone = phone.save(None, &card("Person A", &[]));
    phone.exchange(usize::MAX).unwrap();
    phone.book.remove(&gone);
    phone.exchange(usize::MAX).unwrap();
    assert!(phone.names().is_empty());

    let gone = phone.save(None, &card("Person B", &["TEL:+99 100 20001"]));
    phone.exchange(usize::MAX).unwrap();
    phone.edit("contact-00002", |c| c.note = Some("a note".into()));
    phone.book.remove(&gone);
    phone.exchange(usize::MAX).unwrap();
    assert_eq!(phone.names(), ["Person B"]);
    assert_eq!(phone.names_in_book(), ["Person B"]);
}

#[test]
fn a_card_that_comes_back_after_its_contact_was_deleted_is_a_contact_again() {
    let mut phone = Phone::new();
    phone.exchange(usize::MAX).unwrap();
    let was = details_on_card(&card("Person A", &["TEL:+99 100 20001"]));
    phone.change(vec![ContactChange::Create {
        id: "made-here".into(),
        details: was.clone(),
    }]);
    phone.exchange(usize::MAX).unwrap();
    let written = phone.book.values().next().unwrap().clone();
    phone.change(vec![ContactChange::Delete {
        id: "made-here".into(),
    }]);
    phone.exchange(usize::MAX).unwrap();
    assert!(phone.book.is_empty() && phone.names().is_empty());
    // A backup of the phone brings it back, with the id it was written with.
    phone.save(None, &written);
    for _ in 0..2 {
        phone.exchange(usize::MAX).unwrap();
        assert_eq!(phone.names(), ["Person A"]);
        assert_eq!(phone.names_in_book(), ["Person A"]);
    }
}

#[test]
fn a_deleted_contact_keeps_its_details_while_a_card_still_belongs_to_it() {
    let mut phone = Phone::new();
    let uid = phone.save(None, &card("Person A", &["TEL:+99 100 20001"]));
    let followed = crate::durable_state::person_contacts::BookExchange {
        copy: "before".into(),
        since_ms: NOW,
        ended: false,
    };
    phone.change(vec![ContactChange::BeginExchange(followed)]);
    phone.exchange(usize::MAX).unwrap();
    phone.change(vec![ContactChange::Delete {
        id: "contact-00001".into(),
    }]);
    // The address book did not answer for a year; meanwhile the phone's own app changed the card.
    let later = NOW + 365 * 24 * 60 * 60 * 1000;
    let forgotten = phone.store.change_person_contacts(Vec::new(), later);
    assert!(forgotten.unwrap().is_empty());
    phone.save(
        Some(&uid),
        &card("Person A", &["TEL:+99 100 20001", "NOTE:a note"]),
    );
    phone.exchange(usize::MAX).unwrap();
    let back = phone.records()["contact-00001"].details();
    assert_eq!(phone.names(), ["Person A"]);
    assert!(back.items == [number("+99 100 20001")] && back.note.is_some());
    assert_eq!(phone.names_in_book(), ["Person A"]);
}

#[test]
fn an_emptied_address_book_deletes_nothing() {
    let mut phone = Phone::new();
    for index in 0..40 {
        phone.save(None, &card(&format!("Person {index}"), &[]));
    }
    phone.exchange(usize::MAX).unwrap();
    phone.book.clear();
    assert_eq!(
        phone.exchange(usize::MAX),
        Err(ManyCardsGone {
            known: 40,
            gone: 40
        })
    );
    assert_eq!(phone.names().len(), 40);

    // The person says the address book lost them.
    let lost = BTreeMap::new();
    phone.book = lost;
    phone
        .exchange_when(usize::MAX, CardsGone::AddAgain)
        .unwrap();
    assert_eq!(phone.names_in_book(), phone.names());
    assert_eq!(phone.names().len(), 40);
    // And the next time that they were deleted.
    phone.book.clear();
    phone.exchange_when(usize::MAX, CardsGone::Delete).unwrap();
    assert!(phone.names().is_empty() && phone.book.is_empty());
}

#[test]
fn the_way_back_restores_every_card_and_a_second_take_over_doubles_none() {
    let mut phone = Phone::new();
    for index in 0..50 {
        let tel = format!("TEL;TYPE=CELL:+99 100 {index:05}");
        // Each card twice, as some address books have it.
        phone.save(
            None,
            &card(&format!("Person {}", index / 2), &[&tel, "BDAY:2000-01-01"]),
        );
    }
    let before = phone.book.clone();
    let cards = |book: &BTreeMap<String, String>| -> Vec<CardNow> {
        book.iter()
            .map(|(uid, card)| CardNow {
                uid: uid.clone(),
                card: card.clone(),
            })
            .collect()
    };
    let dir = TestTempDir::new("contacts-copy");
    // A stop in the middle of an earlier copy left this.
    std::fs::write(dir.path().join("before-1.part"), "[{").unwrap();
    let copy = book_copy::keep(dir.path(), "before", &cards(&before)).unwrap();
    let again = book_copy::keep(dir.path(), "before-2", &cards(&before)).unwrap();
    assert_eq!(again, copy, "the same cards need no second copy");
    let files = std::fs::read_dir(dir.path()).unwrap();
    let files: Vec<_> = files.map(|file| file.unwrap().path()).collect();
    assert_eq!(files, std::slice::from_ref(&copy));
    assert!(
        book_copy::keep(dir.path(), "before", &[]).is_err(),
        "written over"
    );
    phone.exchange(usize::MAX).unwrap();
    phone.edit("contact-00001", |c| c.name = "Changed".into());
    phone.change(vec![ContactChange::Delete {
        id: "contact-00002".into(),
    }]);
    phone.exchange(usize::MAX).unwrap();
    assert!(phone.book != before);

    let copy = book_copy::read(&copy).unwrap();
    for step in book_copy::steps_back(&copy, &cards(&phone.book)) {
        match step {
            BookStep::Add { card, .. } => {
                phone.save(None, &card);
            }
            BookStep::Change { uid, card, .. } => {
                phone.save(Some(&uid), &card);
            }
            BookStep::Remove { uid, .. } => {
                phone.book.remove(&uid);
            }
        }
    }
    // The address book itself gives a card its uid and the time of its change; all else is as it was.
    let as_it_was = |book: &BTreeMap<String, String>| {
        let mut cards: Vec<String> = book
            .values()
            .map(|card| {
                card.split("\r\n")
                    .filter(|line| !line.starts_with("UID:") && !line.starts_with("REV:"))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .collect();
        cards.sort();
        cards
    };
    assert!(as_it_was(&phone.book) == as_it_was(&before));

    let agreed = phone.store.person_contacts_book_cards().unwrap();
    let links = book_copy::links_back(&copy, &agreed, &phone.records());
    phone.change(vec![ContactChange::EndExchange(links)]);

    // While the address book is by itself both sides change, and nothing of that is a word about the other.
    let restored = phone.book.clone();
    let uid = |number: u32| format!("pas-id-{number:05}");
    phone.edit("contact-00003", |c| c.name = "Changed later".into());
    let noted = phone.book[&uid(3)].replace("END:VCARD", "NOTE:there\r\nEND:VCARD");
    phone.save(Some(&uid(3)), &noted);
    phone.book.remove(&uid(4));
    phone.change(vec![ContactChange::Delete {
        id: "contact-00005".into(),
    }]);

    phone.take_over_again();
    // Each of the fifty is there once on both sides, with what both sides changed.
    let numbers = |cards: Vec<Details>| {
        let mut numbers: Vec<String> = cards
            .iter()
            .flat_map(|details| &details.items)
            .filter_map(|item| match item {
                Item::Phone(phone) => Some(phone.number.clone()),
                _ => None,
            })
            .collect();
        numbers.sort();
        numbers
    };
    let all: Vec<String> = (0..50).map(|index| format!("+99 100 {index:05}")).collect();
    let records = phone.records();
    let here = records.values().filter(|record| !record.is_deleted());
    assert_eq!(numbers(here.map(ContactRecord::details).collect()), all);
    let there = phone.book.values();
    assert_eq!(
        numbers(there.map(|card| details_on_card(card)).collect()),
        all
    );
    assert_eq!(details_on_card(&phone.book[&uid(1)]).name, "Changed");
    let both = details_on_card(&phone.book[&uid(3)]);
    assert!(both == records["contact-00003"].details());
    assert_eq!(
        (both.name.as_str(), both.note.as_deref()),
        ("Changed later", Some("there"))
    );
    assert!(records["contact-00005"].is_deleted());
    // The untouched cards were not written.
    let touched = [uid(1), uid(3), uid(4)];
    assert!(restored
        .iter()
        .filter(|(uid, _)| !touched.contains(uid))
        .all(|(uid, card)| phone.book.get(uid) == Some(card)));
}

#[test]
fn another_name_with_a_comma_stays_whole_here_and_is_written_once() {
    let mut phone = Phone::new();
    let uid = phone.save(None, &card("Person A", &["TEL:+99 100 20001"]));
    phone.exchange(usize::MAX).unwrap();
    let alias = Item::Alias("One, Two".into());
    phone.edit("contact-00001", |c| c.items.push(alias.clone()));
    phone.exchange(usize::MAX).unwrap();
    let written = phone.book.clone();
    assert!(written[&uid].contains("NICKNAME:One\\, Two\r\n"));
    phone.exchange(usize::MAX).unwrap();
    assert!(phone.book == written, "written again");
    // The address book cannot tell it from two names. The phone's own change leaves it as it is here.
    let renamed = written[&uid].replace("FN:Person A", "FN:Person B");
    phone.save(Some(&uid), &renamed);
    phone.exchange(usize::MAX).unwrap();
    let details = phone.records()["contact-00001"].details();
    assert_eq!(details.name, "Person B");
    let aliases = details
        .items
        .iter()
        .filter(|item| matches!(item, Item::Alias(_)));
    assert!(aliases.eq([&alias]));
}

#[test]
fn a_photo_changed_here_is_not_undone_by_putting_the_address_book_back() {
    let mut phone = Phone::new();
    let (first, first_bytes, first_line) = photo(1);
    let (second, second_bytes, _) = photo(2);
    phone.photos.insert(first, first_bytes);
    phone.photos.insert(second.clone(), second_bytes.clone());
    let tel = "TEL:+99 100 20001";
    let uid = phone.save(None, &card("Person A", &[tel, &first_line]));
    let plain = phone.save(None, &card("Person B", &["TEL:+99 100 20002"]));
    let now = |phone: &Phone| -> Vec<CardNow> {
        let cards = phone.book.iter().map(|(uid, card)| CardNow {
            uid: uid.clone(),
            card: card.clone(),
        });
        cards.collect()
    };
    let dir = TestTempDir::new("contacts-copy");
    let copy = book_copy::keep(dir.path(), "before", &now(&phone)).unwrap();
    let copy = book_copy::read(&copy).unwrap();
    phone.exchange(usize::MAX).unwrap();
    phone.edit("contact-00001", |c| c.photo = Some(second.clone()));
    phone.exchange(usize::MAX).unwrap();
    for step in book_copy::steps_back(&copy, &now(&phone)) {
        let BookStep::Change { uid, card, .. } = step else {
            panic!("only the photo differs");
        };
        phone.save(Some(&uid), &card);
    }
    let agreed = phone.store.person_contacts_book_cards().unwrap();
    let links = book_copy::links_back(&copy, &agreed, &phone.records());
    phone.change(vec![ContactChange::EndExchange(links)]);
    // The phone's app saves the card with its old photo once more.
    let renamed = phone.book[&uid].replace("FN:Person A", "FN:Person C");
    phone.save(Some(&uid), &renamed);

    phone.take_over_again();
    let details = phone.records()["contact-00001"].details();
    assert_eq!(
        (details.name.as_str(), details.photo),
        ("Person C", Some(second))
    );
    let photo = |uid: &str| vcard::Card::parse(&phone.book[uid]).photo_bytes();
    assert_eq!((photo(&uid), photo(&plain)), (Some(second_bytes), None));
    assert_eq!(phone.names().len(), 2);
}

/// A made-up photo and its line on a card.
fn photo(byte: u8) -> (String, Vec<u8>, String) {
    use base64::Engine as _;
    let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xE0];
    bytes.resize(400, byte);
    let text = base64::engine::general_purpose::STANDARD.encode(&bytes);
    (
        sha256_of(&bytes),
        bytes,
        format!("PHOTO;ENCODING=b;TYPE=JPEG:{text}"),
    )
}

#[test]
fn a_photo_goes_both_ways_and_one_that_is_not_here_costs_nothing() {
    let mut phone = Phone::new();
    let (first, first_bytes, first_line) = photo(1);
    let (second, second_bytes, _) = photo(2);
    let (missing, missing_bytes, _) = photo(3);
    phone.photos.insert(first.clone(), first_bytes.clone());
    phone.photos.insert(second.clone(), second_bytes.clone());
    let uid = phone.save(None, &card("Person A", &["TEL:+99 100 20001", &first_line]));
    let before = phone.book.clone();
    phone.exchange(usize::MAX).unwrap();
    phone.exchange(usize::MAX).unwrap();
    assert!(phone.book == before, "the address book changed");
    let details = |phone: &Phone| phone.records()["contact-00001"].details();
    let on_card = |phone: &Phone| vcard::Card::parse(&phone.book[&uid]).photo_bytes();
    assert_eq!(details(&phone).photo, Some(first.clone()));

    // Another photo from here.
    phone.edit("contact-00001", |c| c.photo = Some(second.clone()));
    phone.exchange(usize::MAX).unwrap();
    assert_eq!(on_card(&phone), Some(second_bytes.clone()));

    // One whose file has not come yet: the card stays as it is, also when the phone's app then changes the name.
    phone.edit("contact-00001", |c| c.photo = Some(missing.clone()));
    let before = phone.book.clone();
    phone.exchange(usize::MAX).unwrap();
    assert!(phone.book == before, "the address book changed");
    let renamed = phone.book[&uid].replace("FN:Person A", "FN:Person B");
    phone.save(Some(&uid), &renamed);
    phone.exchange(usize::MAX).unwrap();
    assert_eq!(details(&phone).name, "Person B");
    assert_eq!(details(&phone).photo, Some(missing.clone()));
    phone.photos.insert(missing, missing_bytes.clone());
    phone.exchange(usize::MAX).unwrap();
    assert_eq!(on_card(&phone), Some(missing_bytes));

    // Taken off here, it is off the card too.
    phone.edit("contact-00001", |c| c.photo = None);
    phone.exchange(usize::MAX).unwrap();
    assert_eq!(on_card(&phone), None);
}

#[test]
fn a_photo_the_address_book_keeps_in_a_file_is_read_and_comes_back_after_the_file_is_gone() {
    let dir = TestTempDir::new("contacts-photo-file");
    let photos = dir.path().join("evolution/addressbook/system/photos");
    std::fs::create_dir_all(&photos).unwrap();
    let (_, bytes, _) = photo(1);
    let in_file = |path: &std::path::Path| {
        let uri = url::Url::from_file_path(path).unwrap();
        card("Person A", &["UID:a", &format!("PHOTO;VALUE=uri:{uri}")])
    };
    let own = photos.join("pas-id-1.image%2Fjpeg");
    std::fs::write(&own, &bytes).unwrap();
    let elsewhere = dir.path().join("private.jpg");
    std::fs::write(&elsewhere, &bytes).unwrap();
    assert_eq!(
        vcard::Card::parse(&in_file(&own)).photo_bytes(),
        Some(bytes.clone())
    );
    assert_eq!(
        vcard::Card::parse(&in_file(&elsewhere)).photo_bytes(),
        None,
        "a card made this machine read a file of its choice"
    );

    let now = [CardNow {
        uid: "a".into(),
        card: in_file(&own),
    }];
    let copy = book_copy::keep(&dir.path().join("copies"), "before", &now).unwrap();
    let copy = book_copy::read(&copy).unwrap();
    assert!(book_copy::steps_back(&copy, &now).is_empty());
    std::fs::remove_file(&own).unwrap();
    let steps = book_copy::steps_back(&copy, &[]);
    let [BookStep::Add { card, .. }] = steps.as_slice() else {
        panic!("one card to add");
    };
    assert_eq!(vcard::Card::parse(card).photo_bytes(), Some(bytes));
}

#[test]
fn a_contact_keeps_its_photo_when_the_card_has_one_that_cannot_be_read_here() {
    let mut phone = Phone::new();
    let (sha256, bytes, line) = photo(1);
    phone.photos.insert(sha256.clone(), bytes);
    let uid = phone.save(None, &card("Person A", &[&line]));
    phone.exchange(usize::MAX).unwrap();
    // The address book moved the photo into a file that this machine may not read.
    let gone = "PHOTO;VALUE=uri:file:///nowhere/evolution/addressbook/system/photos/a.jpg";
    phone.save(Some(&uid), &card("Person A", &[gone]));
    let before = phone.book.clone();
    for _ in 0..2 {
        phone.exchange(usize::MAX).unwrap();
        assert!(phone.book == before, "the address book changed");
        let details = phone.records()["contact-00001"].details();
        assert_eq!(details.photo, Some(sha256.clone()));
    }
}
