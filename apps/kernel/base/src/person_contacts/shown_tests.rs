//! Made-up contacts only.
use super::*;
use crate::local::ContactPhone;
use crate::person_doc::Stamp;

fn contact(id: &str, name: &str, number: &str) -> ContactRecord {
    let details = Details {
        name: name.into(),
        items: vec![Item::Phone(ContactPhone {
            number: number.into(),
            label: None,
        })],
        ..Details::default()
    };
    let stamp = Stamp {
        ms: 1,
        n: 0,
        r: "0".repeat(16),
    };
    ContactRecord::new(id.into(), &details, &stamp)
}

fn names(people: &[&Person]) -> Vec<String> {
    people
        .iter()
        .map(|person| person.details.name.clone())
        .collect()
}

#[test]
fn a_number_finds_everyone_who_has_it_however_it_is_written() {
    let shown = ShownContacts::new(
        &[
            contact("b", "Bert", "+99 100 20001"),
            contact("a", "Anna", "0100-20001"),
            contact("c", "Carl", "+98 100 20001"),
            contact("s", "Service", "112"),
        ],
        1,
    );
    assert_eq!(names(&shown.with_number("+9910020001")), ["Anna", "Bert"]);
    assert_eq!(names(&shown.with_number("+98 100 20001")), ["Anna", "Carl"]);
    assert_eq!(names(&shown.with_number("112")), ["Service"]);
    assert!(shown.with_number("+99 100 20002").is_empty());
    assert!(shown.with_number("").is_empty());
}

#[test]
fn a_joined_contact_is_found_by_each_of_its_ids() {
    let shown = ShownContacts::new(
        &[
            contact("a", "Anna", "+99 100 20001"),
            contact("b", "Anna", "0100 20001"),
            contact("z", "", "+99 100 20009"),
        ],
        1,
    );
    assert_eq!(shown.people().len(), 2);
    assert_eq!(shown.with_id("b").unwrap().ids, ["a", "b"]);
    assert!(shown.people()[1].details.name.is_empty());
}

#[test]
fn of_five_thousand_the_last_one_is_found_too() {
    let records: Vec<ContactRecord> = (0..5000)
        .map(|index| {
            contact(
                &format!("id-{index:04}"),
                &format!("Person {index:04}"),
                &format!("+99 100 {index:05}"),
            )
        })
        .collect();
    let started = std::time::Instant::now();
    let shown = ShownContacts::new(&records, 1);
    println!("5000 contacts made ready to read: {:?}", started.elapsed());
    let started = std::time::Instant::now();
    let found = shown.with_number("0100 04999");
    println!("a caller among 5000: {:?}", started.elapsed());
    assert_eq!(names(&found), ["Person 4999"]);
}

#[test]
fn a_query_finds_a_contact_by_its_nickname_and_by_what_its_note_calls_it() {
    let stamp = Stamp {
        ms: 1,
        n: 0,
        r: "0".repeat(16),
    };
    let carlos = ContactRecord::new(
        "a".into(),
        &Details {
            name: "Carlos Silva".into(),
            note: Some("Birthday 3 May\nMy brother, plays chess".into()),
            items: vec![
                Item::Phone(ContactPhone {
                    number: "+358 40 333 4444".into(),
                    label: None,
                }),
                Item::Alias("Charly".into()),
                Item::Alias("Chuck".into()),
            ],
            ..Details::default()
        },
        &stamp,
    );
    let ben = ContactRecord::new(
        "b".into(),
        &Details {
            name: "Ben Okafor".into(),
            note: Some("Brother of Ana".into()),
            items: vec![Item::Phone(ContactPhone {
                number: "+44 20 7946 0018".into(),
                label: None,
            })],
            ..Details::default()
        },
        &stamp,
    );
    let shown = ShownContacts::new(&[carlos, ben], 1);
    for said in ["my brother", "Brother", "chuck", "plays chess"] {
        assert_eq!(names(&shown.matching(said)), ["Carlos Silva"], "{said}");
    }
    assert!(shown.matching("birthday").is_empty());
}
