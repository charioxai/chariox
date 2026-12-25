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

#[test]
fn row_2463_search_finds_misheard_phonetic_and_accent_dropped_names_without_ann_reaching_hannah() {
    let stamp = Stamp {
        ms: 1,
        n: 0,
        r: "0".repeat(16),
    };
    let mut records = vec![
        contact("1", "Tuukka Korhonen", "+358 40 100 0001"),
        contact("2", "Jaakko Virtanen", "+358 40 100 0002"),
        contact("3", "Mikko Mäkinen", "+358 40 100 0003"),
        contact("4", "Heikki Laine", "+358 40 100 0004"),
        contact("5", "Pekka Nieminen", "+358 40 100 0005"),
        contact("6", "Veikko Hämäläinen", "+358 40 100 0006"),
        contact("7", "Jukka Koskinen", "+358 40 100 0007"),
        contact("8", "Álvaro Serrano", "+34 600 100 008"),
        contact("9", "Joaquín Morales", "+34 600 100 009"),
        contact("10", "Sofía Navarro", "+34 600 100 010"),
        contact("11", "Alejandro Delgado", "+34 600 100 011"),
        contact("12", "Javier Romero", "+34 600 100 012"),
        contact("13", "Elena Castillo", "+34 600 100 013"),
        contact("14", "Mateo Guerrero", "+34 600 100 014"),
        contact("15", "Stefan Weber", "+49 170 100 015"),
        contact("16", "Stephan Weber", "+49 170 100 016"),
        contact("17", "Jürgen Becker", "+49 170 100 017"),
        contact("18", "Lukas Hoffmann", "+49 170 100 018"),
        contact("19", "Katrin Schäfer", "+49 170 100 019"),
        contact("20", "Matthias Richter", "+49 170 100 020"),
        contact("21", "Hannah Berg", "+49 170 100 021"),
        contact("23", "Väinö Salonen", "+358 40 100 0023"),
        contact("24", "Päivi Koskela", "+358 40 100 0024"),
        contact("25", "Jyrki Rantanen", "+358 40 100 0025"),
        contact("26", "Ilkka Lehto", "+358 40 100 0026"),
        contact("27", "Mikka Laukkanen", "+358 40 100 0027"),
    ];
    records.push(ContactRecord::new(
        "22".into(),
        &Details {
            name: "Carlos Silva".into(),
            items: vec![
                Item::Phone(ContactPhone {
                    number: "+34 600 100 022".into(),
                    label: None,
                }),
                Item::Alias("Charly".into()),
            ],
            ..Details::default()
        },
        &stamp,
    ));
    let shown = ShownContacts::new(&records, 1);

    for (query, expected) in [
        ("Tuka", "Tuukka Korhonen"),
        ("Tukka", "Tuukka Korhonen"),
        ("Tooka", "Tuukka Korhonen"),
        ("Jako", "Jaakko Virtanen"),
        ("Miko", "Mikko Mäkinen"),
        ("Mico", "Mikko Mäkinen"),
        ("Heiki", "Heikki Laine"),
        ("Peka", "Pekka Nieminen"),
        ("Veiko", "Veikko Hämäläinen"),
        ("Juka", "Jukka Koskinen"),
        ("Alvaro", "Álvaro Serrano"),
        ("Joaquin", "Joaquín Morales"),
        ("Hoakin", "Joaquín Morales"),
        ("Joe Queen", "Joaquín Morales"),
        ("Sofia", "Sofía Navarro"),
        ("Havier", "Javier Romero"),
        ("Habier", "Javier Romero"),
        ("Alina", "Elena Castillo"),
        ("Jurgen", "Jürgen Becker"),
        ("Juergen", "Jürgen Becker"),
        ("Jurgeon", "Jürgen Becker"),
        ("Katrine", "Katrin Schäfer"),
        ("Mathias", "Matthias Richter"),
        ("Matias", "Matthias Richter"),
        ("Charlie", "Carlos Silva"),
        ("Hanna", "Hannah Berg"),
        ("Jocko", "Jaakko Virtanen"),
        ("Meko", "Mikko Mäkinen"),
        ("Heike", "Heikki Laine"),
        ("Pecca", "Pekka Nieminen"),
        ("Vaino", "Väinö Salonen"),
        ("Veno", "Väinö Salonen"),
        ("Pevy", "Päivi Koskela"),
        ("Pavy", "Päivi Koskela"),
        ("Pevi", "Päivi Koskela"),
        ("Jurki", "Jyrki Rantanen"),
        ("Yurki", "Jyrki Rantanen"),
        ("Jerki", "Jyrki Rantanen"),
        ("Mika", "Mikka Laukkanen"),
        ("Me Ka", "Mikka Laukkanen"),
        ("Ilka", "Ilkka Lehto"),
    ] {
        assert_eq!(names(&shown.matching(query)), [expected], "query={query}");
    }

    // Sound-alike pair returns both in deterministic order.
    assert_eq!(
        names(&shown.matching("Steffan")),
        ["Stefan Weber", "Stephan Weber"]
    );

    // "Ann" and "Anne" must never reach "Hannah", while prefix "Han" still matches "Hannah".
    assert!(shown.matching("Ann").is_empty());
    assert!(shown.matching("An").is_empty());
    assert!(shown.matching("Anne").is_empty());
    assert_eq!(names(&shown.matching("Han")), ["Hannah Berg"]);
}

#[test]
fn row_2463_spelled_rows_beat_misheard_prefix_and_stay_safe_in_200_contacts() {
    let stamp = Stamp {
        ms: 1,
        n: 0,
        r: "0".repeat(16),
    };
    let contact = |id: &str, name: &str, phone: &str| {
        ContactRecord::new(
            id.into(),
            &Details {
                name: name.into(),
                items: vec![Item::Phone(ContactPhone {
                    number: phone.into(),
                    label: None,
                })],
                ..Details::default()
            },
            &stamp,
        )
    };
    let mut records = vec![
        contact("1", "Riikka Koskinen", "+358 40 200 0001"),
        contact("2", "Rika Lind", "+358 40 200 0002"),
        contact("3", "Mikko Mäkinen", "+358 40 200 0003"),
        contact("4", "Mikaela Ortiz", "+34 600 200 004"),
        contact("5", "Mike Carter", "+1 202 555 0205"),
        contact("6", "Mia Novak", "+49 170 200 006"),
        contact("7", "Monica Navarro", "+34 600 200 007"),
        contact("8", "Pekka Nieminen", "+358 40 200 0008"),
        contact("9", "Jyrki Rantanen", "+358 40 200 0009"),
        contact("10", "Aäron Lindholm", "+358 40 200 0010"),
        contact("11", "Zoe Bennett", "+44 20 7946 0211"),
        contact("12", "Quinn Harper", "+1 202 555 0212"),
        contact("13", "Tuukka Korhonen", "+358 40 200 0013"),
        contact("14", "Väinö Salonen", "+358 40 200 0014"),
        contact("15", "Päivi Koskela", "+358 40 200 0015"),
        contact("16", "Joaquín Morales", "+34 600 200 016"),
        contact("17", "Lukas Hoffmann", "+49 170 200 017"),
        contact("18", "Ilkka Lehto", "+358 40 200 0018"),
        contact("19", "Kukka Saarinen", "+358 40 200 0019"),
        contact("20", "Jukka Halonen", "+358 40 200 0020"),
    ];
    for idx in 21..=205 {
        records.push(contact(
            &idx.to_string(),
            &format!("Contact{idx} Surname{idx}"),
            &format!("+358 40 900 {idx:04}"),
        ));
    }
    let shown_without_mi_hija = ShownContacts::new(&records, 1);

    // Spelled letter rows across 10 different names beat any misheard words before them.
    for (query, expected) in [
        ("Call my car, R I I K K A", "Riikka Koskinen"),
        ("R, double I, double K, A", "Riikka Koskinen"),
        ("that's R-I-I-K-K-A", "Riikka Koskinen"),
        ("Call Rika, R-I-I-KKA", "Riikka Koskinen"),
        ("ar double i double k a", "Riikka Koskinen"),
        ("R as in Romeo, I, I, K, K, A", "Riikka Koskinen"),
        ("R W I W K A", "Riikka Koskinen"),
        ("Call Pecca, P E K K A", "Pekka Nieminen"),
        ("P E double K A", "Pekka Nieminen"),
        ("J Y R K I", "Jyrki Rantanen"),
        ("double A R O N", "Aäron Lindholm"),
        ("A, a double R? no, A A R O N", "Aäron Lindholm"),
        ("Z O E", "Zoe Bennett"),
        ("Q U I double N", "Quinn Harper"),
        ("T double U double K A", "Tuukka Korhonen"),
        ("V A I N O", "Väinö Salonen"),
        ("P A I V I", "Päivi Koskela"),
        ("J O A Q U I N", "Joaquín Morales"),
        ("L U K A S", "Lukas Hoffmann"),
        ("I L double K A", "Ilkka Lehto"),
        ("J U double K A", "Jukka Halonen"),
        // Spoken letter confusions (I/E/Y, K/J/A, M/N) still find the unique contact.
        ("That's R-I-I-K-K-E", "Riikka Koskinen"),
        ("P E K J A", "Pekka Nieminen"),
        ("N I K K O", "Mikko Mäkinen"),
    ] {
        assert_eq!(
            names(&shown_without_mi_hija.matching(query)),
            [expected],
            "query={query}"
        );
    }

    // "mi hija" without a "Mi hija" contact must not pick "Mia Novak"; with a "Mi hija" contact it picks "Mi hija".
    assert!(
        !names(&shown_without_mi_hija.matching("mi hija"))
            .iter()
            .any(|name| name == "Mia Novak"),
        "mi hija must not match Mia Novak"
    );
    records.push(contact("206", "Mi hija", "+34 600 200 206"));
    records.push(contact("207", "Mikka Laukkanen", "+358 40 200 0207"));
    let shown_with_mi_hija = ShownContacts::new(&records, 2);
    assert_eq!(names(&shown_with_mi_hija.matching("mi hija")), ["Mi hija"]);
    // Prefix-only contacts ("Micaela", "Mikko", "Mike Carter") never hide phonetic matches ("Mikka"),
    // and "my car" preserves "my" instead of stripping it as a note prefix.
    for query in ["my car", "mi car", "mica", "Mik", "Meka", "mi ICA"] {
        let hits = names(&shown_with_mi_hija.matching(query));
        assert!(
            hits.iter().any(|name| name == "Mikka Laukkanen"),
            "query={query} must include Mikka Laukkanen, got {hits:?}"
        );
    }

    // Cut-off spelled clips must never narrow to "Mia Novak" alone when a contact begins with "mii".
    records.push(contact("208", "Miirola Test", "+358 40 200 0208"));
    let shown_cutoff = ShownContacts::new(&records, 3);
    for cutoff in ["M. Double I double", "M double I A", "M. Double I double a"] {
        let hits = names(&shown_cutoff.matching(cutoff));
        assert!(
            hits.len() >= 2 && hits.iter().any(|name| name == "Miirola Test"),
            "cutoff={cutoff} must keep Miirola Test alongside Mia Novak (never wrong person alone), got {hits:?}"
        );
    }

    // "Jakey" with both Jaakko and Jyrki saved must return both so the agent asks instead of guessing.
    records.push(contact("209", "Jaakko Virtanen", "+358 40 200 0209"));
    let shown_jakey = ShownContacts::new(&records, 4);
    let jakey_hits = names(&shown_jakey.matching("Jakey"));
    assert!(
        jakey_hits.iter().any(|n| n == "Jaakko Virtanen")
            && jakey_hits.iter().any(|n| n == "Jyrki Rantanen"),
        "Jakey with both Jaakko and Jyrki saved must return both to ask, got {jakey_hits:?}"
    );
}
