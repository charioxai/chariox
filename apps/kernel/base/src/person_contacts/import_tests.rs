//! Reading vCard files into the contacts, twice and in doubt, against the real store. Made-up contacts only.
use super::import::{plan, read, CardBecomes, ImportPlan};
use super::*;
use crate::durable_state::person_contacts::ContactChange;
use crate::durable_state::DurableKernelStateStore;
use crate::local::ContactPhoneLabel;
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
            vec![ContactChange::Write {
                id: carl.ids[0].clone(),
                was: carl.details,
                now: edited,
            }],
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

/// Edits a contact as the person does: from what is shown.
fn edit(contacts: &Contacts, number: &str, change: impl FnOnce(&mut Details)) {
    let shown = contacts.shown().with_number(number)[0].clone();
    let mut edited = shown.details.clone();
    change(&mut edited);
    contacts
        .store
        .change_person_contacts(
            vec![ContactChange::Write {
                id: shown.ids[0].clone(),
                was: shown.details,
                now: edited,
            }],
            NOW,
        )
        .unwrap();
}

#[test]
fn an_undo_keeps_what_was_changed_on_a_contact_the_import_added_to() {
    let mut contacts = Contacts::new();
    contacts.import(&file(&[
        &["FN:Anna", "TEL:+99 100 20001", "NOTE:first"],
        &["FN:Bert", "TEL:+99 100 20002"],
        &["FN:Carl", "TEL:+99 100 20003"],
    ]));
    let carl = contacts.shown().with_number("+99 100 20003")[0].clone();
    let done = contacts.import(&file(&[
        &[
            "FN:Anna",
            "TEL:+99 100 20001",
            "NOTE:imported",
            "EMAIL:anna@example.org",
        ],
        &[
            "FN:Bert",
            "TEL:+99 100 20002",
            "TEL;TYPE=WORK:+99 100 20012",
            "ORG:Imported",
        ],
        &["FN:Carl", "TEL:+99 100 20003", "NOTE:imported"],
    ]));
    edit(&contacts, "+99 100 20001", |anna| {
        anna.note = Some("my correction".into());
    });
    edit(&contacts, "+99 100 20002", |bert| {
        for item in &mut bert.items {
            if let Item::Phone(phone) = item {
                if phone.number.ends_with("20012") {
                    phone.label = Some(ContactPhoneLabel::Home);
                }
            }
        }
    });
    let undo = done.undo.plan(&contacts.records());
    assert_eq!((undo.removed, undo.restored, undo.kept), (0, 1, 2));
    contacts
        .store
        .change_person_contacts(undo.changes, NOW)
        .unwrap();

    let shown = contacts.shown();
    let anna = &shown.with_number("+99 100 20001")[0].details;
    assert_eq!(anna.note.as_deref(), Some("my correction"));
    assert_eq!(
        anna.items.len(),
        1,
        "the imported address nobody touched goes"
    );
    let bert = &shown.with_number("+99 100 20002")[0].details;
    assert!(
        bert.items.iter().any(|item| matches!(
            item,
            Item::Phone(phone) if phone.number.ends_with("20012") && phone.label == Some(ContactPhoneLabel::Home)
        )),
        "the number the person labelled stays"
    );
    assert_eq!(bert.organization, None);
    assert!(shown.with_number("+99 100 20003")[0].details == carl.details);
}

#[test]
fn an_undo_says_that_a_contact_joined_into_another_since_stays() {
    let mut contacts = Contacts::new();
    contacts.import(&file(&[
        &["FN:Robert", "TEL:+99 100 20001"],
        &["FN:Bert", "TEL:+99 100 20002"],
    ]));
    let done = contacts.import(&file(&[
        &["FN:Bert", "TEL:+99 100 20002", "ORG:Imported"],
        &["FN:Rob", "TEL:+99 100 20003"],
        &["FN:Carl", "TEL:+99 100 20004"],
    ]));
    // The person says that Bert and Rob are Robert, and deletes Carl.
    let id_of = |number: &str| contacts.shown().with_number(number)[0].ids[0].clone();
    let (robert, bert, rob, carl) = (
        id_of("+99 100 20001"),
        id_of("+99 100 20002"),
        id_of("+99 100 20003"),
        id_of("+99 100 20004"),
    );
    let was = contacts.records()[&robert].details();
    let mut now = was.clone();
    now.organization = Some("Imported".into());
    now.items
        .extend([&bert, &rob].map(|id| Item::JoinedId(id.clone())));
    let mut changes = vec![ContactChange::Write {
        id: robert.clone(),
        was,
        now,
    }];
    changes.extend([bert, rob, carl].map(|id| ContactChange::Delete { id }));
    contacts.store.change_person_contacts(changes, NOW).unwrap();

    let undo = done.undo.plan(&contacts.records());
    assert_eq!(
        (undo.removed, undo.restored, undo.kept),
        (0, 0, 2),
        "two went into Robert and stay there; the deleted one is nobody's any more"
    );
    assert!(undo.changes.is_empty(), "nothing is taken from Robert");
}

#[test]
fn an_undo_takes_a_country_code_back_unless_the_number_was_changed_since() {
    for changed in [false, true] {
        let mut contacts = Contacts::new();
        contacts.import(&file(&[&["FN:Anna", "TEL:0100 20001"]]));
        let before = contacts.shown().people()[0].details.clone();
        let done = contacts.import(&file(&[&["FN:Anna", "TEL:+99 100 20001"]]));
        let with_code = contacts.shown().people()[0].details.clone();
        assert!(with_code != before, "the import added the country code");
        if changed {
            edit(&contacts, "+99 100 20001", |anna| {
                let Some(Item::Phone(phone)) = anna.items.first_mut() else {
                    panic!("Anna has a number");
                };
                phone.label = Some(ContactPhoneLabel::Home);
            });
        }
        let edited = contacts.shown().people()[0].details.clone();
        let undo = done.undo.plan(&contacts.records());
        let kept = usize::from(changed);
        assert_eq!(
            (undo.removed, undo.restored, undo.kept),
            (0, 1 - kept, kept)
        );
        contacts
            .store
            .change_person_contacts(undo.changes, NOW)
            .unwrap();
        let after = contacts.shown().people()[0].details.clone();
        assert!(after == if changed { edited } else { before });
    }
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

#[test]
fn files_of_an_iphone_an_old_phone_and_todays_are_read() {
    let mut contacts = Contacts::new();
    // Tiny valid JPEG and PNG headers.
    let jpeg_b64 = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkS";
    let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

    // What is there has lines nobody else reads; they stay.
    let existing_ana = file(&[&[
        "VERSION:3.0",
        "FN:Ana García",
        "N:García;Ana;;;",
        "TEL;TYPE=CELL:+44 7700 900101",
        "EMAIL;TYPE=HOME:ana@example.org",
        "ADR;TYPE=HOME:;;Calle del Puerto 3;Cádiz;;11001;España",
        "BDAY:1984-03-09",
        "X-PHONE-RINGTONE:waves",
    ]]);
    let existing_unchanged = file(&[&[
        "VERSION:3.0",
        "FN:Clara Diaz",
        "TEL;TYPE=CELL:+44 7700 900103",
        "EMAIL:clara@example.org",
    ]]);
    contacts.import(&format!("{existing_ana}{existing_unchanged}"));

    // Real iPhone/iCloud 3.0 + Android 2.1 + vCard 4.0 + within-file duplicate + blank card.
    let vcf = format!(
        "\u{FEFF}BEGIN:VCARD\r\n\
VERSION:3.0\r\n\
PRODID:-//Apple Inc.//iPhone OS 18.0//EN\r\n\
UID:icloud-ana-001\r\n\
FN:Ana García\r\n\
item1.TEL;type=pref:07700 900101\r\n\
item1.X-ABLabel:_$!<Mobile>!$_\r\n\
item2.TEL:+44 20 7946 0102\r\n\
item2.X-ABLabel:_$!<Work>!$_\r\n\
item3.EMAIL;type=INTERNET:ANA@EXAMPLE.ORG\r\n\
item3.X-ABLabel:_$!<Home>!$_\r\n\
item4.EMAIL:ana@harbour.example\r\n\
item4.X-ABLabel:_$!<Work>!$_\r\n\
ORG:Harbour Ltd;Pilots\r\n\
NOTE:from iCloud\r\n\
X-FOLKS-FAVOURITE:true\r\n\
PHOTO;ENCODING=b;TYPE=JPEG:{jpeg_b64}\r\n\
END:VCARD\r\n\
\r\n\
BEGIN:VCARD\r\n\
VERSION:2.1\r\n\
N;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:M=C3=BCller;J=C3=B6rg;;;\r\n\
FN;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:J=C3=B6rg=\r\n\
=20M=C3=BCller\r\n\
TEL;CELL:+44 7700 900104\r\n\
BDAY:1979-11-02\r\n\
PHOTO;ENCODING=BASE64;JPEG:\r\n\
/9j/4AAQSkZJRgABAQAAAQABAAD/\r\n\
2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkS\r\n\
\r\n\
END:VCARD\r\n\
BEGIN:VCARD\r\n\
VERSION:4.0\r\n\
FN:Jörg Müller\r\n\
TEL;TYPE=cell,voice;VALUE=uri:tel:07700 900104\r\n\
EMAIL;TYPE=work:joerg@werkstatt.example\r\n\
END:VCARD\r\n\
BEGIN:VCARD\r\n\
VERSION:4.0\r\n\
FN:Elena Vance\r\n\
TEL;TYPE=cell,voice;VALUE=uri:tel:+1-555-0100\r\n\
PHOTO:data:image/png;base64,{png_b64}\r\n\
END:VCARD\r\n\
BEGIN:VCARD\r\n\
VERSION:3.0\r\n\
FN:Clara Diaz\r\n\
TEL;TYPE=CELL:+44 7700 900103\r\n\
EMAIL:clara@example.org\r\n\
END:VCARD\r\n\
BEGIN:VCARD\r\n\
VERSION:3.0\r\n\
NOTE:empty contact should be skipped\r\n\
END:VCARD\r\n"
    );

    let (cards, skipped) = read(&vcf);
    assert_eq!((cards.len(), skipped), (5, 1));
    let has_photo: Vec<bool> = cards.iter().map(|card| card.photo.is_some()).collect();
    assert_eq!(has_photo, [true, true, false, true, false]);
    let done = contacts.import(&vcf);
    assert_eq!(becomes(&done), [More, New, More, New, Nothing]);
    assert_eq!(done.cards[0].name.as_deref(), Some("Ana García"));
    assert!(done.cards[0].id.is_some() && done.cards[2].id.is_none());

    let shown = contacts.shown();
    let found = |name: &str| {
        let person = shown.people().iter().find(|p| p.details.name == name);
        &person.unwrap().details
    };
    let said = |details: &Details| crate::local::ContactDetails::from(details);
    let ana = found("Ana García");
    assert_eq!(ana.organization.as_deref(), Some("Harbour Ltd"));
    assert_eq!(ana.note.as_deref(), Some("from iCloud"));
    assert!(ana.favorite && ana.photo.is_some());
    let numbers = |details: &Details| -> Vec<String> {
        let phones = said(details).phones.into_iter();
        phones.map(|phone| phone.number).collect()
    };
    // The same number with and without its country code is one.
    assert_eq!(numbers(ana), ["+44 7700 900101", "+44 20 7946 0102"]);
    assert_eq!(said(ana).emails.len(), 2);
    let lines = |details: &Details, line: &str| {
        let mut items = details.items.iter();
        items.any(|item| matches!(item, Item::CardLine(held) if held.starts_with(line)))
    };
    for line in ["ADR", "BDAY:1984-03-09", "X-PHONE-RINGTONE:waves"] {
        assert!(lines(ana, line), "{line}");
    }
    // Two cards of the file are one contact.
    let joerg = found("Jörg Müller");
    assert_eq!(numbers(joerg), ["+44 7700 900104"]);
    assert_eq!(said(joerg).emails[0].address, "joerg@werkstatt.example");
    assert!(joerg.photo.is_some() && lines(joerg, "BDAY:1979-11-02"));
    assert_eq!(numbers(found("Elena Vance")), ["+1-555-0100"]);

    let undo = done.undo.plan(&contacts.records());
    assert_eq!((undo.removed, undo.restored, undo.kept), (2, 1, 0));
}

#[test]
fn a_name_cut_short_with_the_same_number_is_asked_about() {
    let mut contacts = Contacts::new();
    contacts.import(&file(&[
        &["FN:Ana García", "TEL:+99 100 20001"],
        &["FN:Ana G.", "TEL:+99 100 20001"],
        &["FN:Bert", "TEL:+99 100 20001"],
    ]));
    assert_eq!(contacts.names(), ["Ana G.", "Ana García", "Bert"]);
    assert_eq!(contacts.shown().maybe_one().count(), 1);
}
