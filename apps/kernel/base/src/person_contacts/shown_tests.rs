// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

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

#[test]
fn review_4325_spelled_a_before_double_initials_and_email_word_boundaries() {
    use crate::local::ContactEmail;
    let with_email = |id: &str, name: &str, email: &str| {
        let details = Details {
            name: name.into(),
            items: vec![Item::Email(ContactEmail {
                address: email.into(),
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
    };

    // P2 #3: literal `A` before "double"/"doble" stays in primary (Anna, Hannah, Matti, Kalle, Ann).
    let spelled_contacts = ShownContacts::new(
        &[
            contact("1", "Anna Lind", "+358401001001"),
            contact("2", "Hannah Berg", "+358401001002"),
            contact("3", "Matti Virtanen", "+358401001003"),
            contact("4", "Kalle Niemi", "+358401001004"),
            contact("5", "Ann Smith", "+358401001005"),
            contact("6", "Mikka Laukkanen", "+358401001006"),
        ],
        1,
    );
    assert_eq!(
        names(&spelled_contacts.matching("A double N A")),
        ["Anna Lind"]
    );
    assert_eq!(
        names(&spelled_contacts.matching("H A double N A H")),
        ["Hannah Berg"]
    );
    assert_eq!(
        names(&spelled_contacts.matching("M A double T I")),
        ["Matti Virtanen"]
    );
    assert_eq!(
        names(&spelled_contacts.matching("K A double L E")),
        ["Kalle Niemi"]
    );
    assert_eq!(
        names(&spelled_contacts.matching("A double N")),
        ["Ann Smith"]
    );
    // Lowercase filler "a" before "double" still resolves via alternate reading.
    assert_eq!(
        names(&spelled_contacts.matching("M I a double K A")),
        ["Mikka Laukkanen"]
    );

    // P2 #4: contacts with 3+ initials or initial + short ALL-CAPS match exact first, never hijacked.
    let initial_contacts = ShownContacts::new(
        &[
            with_email("1", "A. B. C. Plumbing", "a.b.c@foo.com"),
            contact("2", "J. R. R. Tolkien", "+358401001012"),
            contact("3", "J. WU", "+358401001013"),
            contact("4", "Abe Carter", "+358401001014"),
        ],
        1,
    );
    assert_eq!(
        names(&initial_contacts.matching("A. B. C. Plumbing")),
        ["A. B. C. Plumbing"]
    );
    assert_eq!(
        names(&initial_contacts.matching("a.b.c@foo.com")),
        ["A. B. C. Plumbing"]
    );
    assert_eq!(
        names(&initial_contacts.matching("J. R. R. Tolkien")),
        ["J. R. R. Tolkien"]
    );
    assert_eq!(names(&initial_contacts.matching("J. WU")), ["J. WU"]);

    // P2 #5: email substrings do not hijack whole_exact or violate Ann != Hannah.
    let email_contacts = ShownContacts::new(
        &[
            with_email("1", "Mikaela Ortiz", "mikaela@example.com"),
            contact("2", "Mikka Laukkanen", "+358401001022"),
            with_email("3", "Stephan Weber", "stephan@example.com"),
            with_email("4", "Hannah Berg", "hannah@example.com"),
        ],
        1,
    );
    let mika_hits = names(&email_contacts.matching("Mika"));
    assert_eq!(
        mika_hits.first().map(String::as_str),
        Some("Mikka Laukkanen"),
        "email substring on Mikaela must not suppress phonetic hit Mikka: {mika_hits:?}"
    );
    assert!(mika_hits.iter().any(|n| n == "Mikaela Ortiz"));

    let han_hits = names(&email_contacts.matching("Han"));
    assert!(
        han_hits.iter().any(|n| n == "Hannah Berg")
            && !han_hits.iter().any(|n| n == "Stephan Weber"),
        "Han must find Hannah Berg and not be hijacked by stephan@example.com: {han_hits:?}"
    );

    let ann_hits = names(&email_contacts.matching("Ann"));
    assert!(
        !ann_hits.iter().any(|n| n == "Hannah Berg"),
        "Ann must never reach Hannah Berg even via hannah@example.com: {ann_hits:?}"
    );

    // Exact match ranks first without dropping prefix-only contacts ("Ben" -> Ben + Benjamin,
    // "Ann" -> Ann + Anna but never Hannah, single initial "j" -> J. R. R. Tolkien + Julia).
    let prefix_contacts = ShownContacts::new(
        &[
            contact("1", "Ben Okafor", "+358401001031"),
            contact("2", "Benjamin Carter", "+358401001032"),
            contact("3", "Ann Smith", "+358401001033"),
            contact("4", "Anna Lind", "+358401001034"),
            with_email("5", "Hannah Berg", "hannah@example.com"),
            contact("6", "J. R. R. Tolkien", "+358401001036"),
            contact("7", "Julia Novak", "+358401001037"),
        ],
        1,
    );
    assert_eq!(
        names(&prefix_contacts.matching("Ben")),
        ["Ben Okafor", "Benjamin Carter"]
    );
    assert_eq!(
        names(&prefix_contacts.matching("Ann")),
        ["Ann Smith", "Anna Lind"]
    );
    let j_hits = names(&prefix_contacts.matching("j"));
    assert!(
        j_hits.iter().any(|n| n == "J. R. R. Tolkien") && j_hits.iter().any(|n| n == "Julia Novak"),
        "single-letter prefix j must not drop Julia when J. R. R. Tolkien exists: {j_hits:?}"
    );
}

#[test]
fn row_2463_2483_2484_twenty_invented_names_accents_misheard_spelled_and_siblings() {
    let book = ShownContacts::new(
        &[
            contact("1", "José García", "+34600000101"),
            contact("2", "Søren Lindqvist", "+4520000102"),
            contact("3", "Álvaro Muñoz", "+34600000103"),
            contact("4", "Joaquín Morales", "+34600000104"),
            contact("5", "Tuukka Korhonen", "+35840000105"),
            contact("6", "Riikka Salo", "+35840000106"),
            contact("7", "François Lefèvre", "+33600000107"),
            contact("8", "Łukasz Kowalski", "+48500000108"),
            contact("9", "Özgür Demir", "+90530000109"),
            contact("10", "Päivi Nieminen", "+35840000110"),
            contact("11", "Jyrki Mäkinen", "+35840000111"),
            contact("12", "Benoît Chevalier", "+33600000112"),
            contact("13", "Štěpán Novák", "+420600000113"),
            contact("14", "Chiara Rossi", "+39330000114"),
            contact("15", "Ilkka Virtanen", "+35840000115"),
            contact("16", "Veikko Halonen", "+35840000116"),
            contact("17", "Niamh Gallagher", "+353870000117"),
            contact("18", "Björn Sjöberg", "+46700000118"),
            contact("19", "Güneş Aydın", "+90530000119"),
            contact("20", "Klara Lindholm", "+46700000120"),
            contact("21", "Clara Lind", "+46700000121"),
            contact("22", "Carla Morales", "+34600000122"),
            contact("23", "Stefan Weber", "+491700000123"),
            contact("24", "Stephan Weber", "+491700000124"),
            contact("25", "Hannah Berg", "+491700000125"),
            contact("26", "Rika Koskinen", "+35840000126"),
            contact("27", "Veikko Korhonen", "+35840000127"),
            // NFD-decomposed accent (combining acute accent) as produced by macOS/iOS vCards
            contact("28", "Ines\u{0301} Duarte", "+351910000128"),
        ],
        1,
    );

    // Accent-stripped and misheard queries across all 20 invented names find the exact contact.
    let single_cases = [
        ("Jose Garcia", "José García"),
        ("Soren Lindqvist", "Søren Lindqvist"),
        ("Alvaro Munoz", "Álvaro Muñoz"),
        ("Hoakin", "Joaquín Morales"),
        ("Tuka", "Tuukka Korhonen"),
        ("Francois Lefevre", "François Lefèvre"),
        ("Lukasz", "Łukasz Kowalski"),
        ("Ozgur Demir", "Özgür Demir"),
        ("Pevy", "Päivi Nieminen"),
        ("Jurki", "Jyrki Mäkinen"),
        ("Benoit Chevalier", "Benoît Chevalier"),
        ("Stepan Novak", "Štěpán Novák"),
        ("Kiara", "Chiara Rossi"),
        ("Ilka", "Ilkka Virtanen"),
        ("V-E-I-K-K-O H-A-L-O-N-E-N", "Veikko Halonen"),
        ("V E I K K O H A L O N E N", "Veikko Halonen"),
        ("N-I-A-M-H", "Niamh Gallagher"),
        ("Bjorn Sjoberg", "Björn Sjöberg"),
        ("Gunes Aydin", "Güneş Aydın"),
        ("Ines Duarte", "Ines\u{0301} Duarte"),
    ];
    for (query, expected) in single_cases {
        assert_eq!(
            names(&book.matching(query)),
            [expected],
            "query {query:?} must uniquely find {expected:?}"
        );
    }

    // Row 2484: partial spoken names surface same-sound siblings, never merely similar Carla.
    assert_eq!(
        names(&book.matching("Klara")),
        ["Klara Lindholm", "Clara Lind"]
    );
    assert_eq!(
        names(&book.matching("Riikka")),
        ["Riikka Salo", "Rika Koskinen"]
    );
    // Limit (b): full first+last matching one person never asks for a sibling.
    assert_eq!(names(&book.matching("Klara Lindholm")), ["Klara Lindholm"]);
    assert_eq!(names(&book.matching("Clara Lind")), ["Clara Lind"]);
    // Limit (a): spelled name stays exact and never pulls in a same-sound sibling.
    assert_eq!(names(&book.matching("R-I-I-K-K-A")), ["Riikka Salo"]);
    assert_eq!(names(&book.matching("R-I-K-A")), ["Rika Koskinen"]);
    assert_eq!(names(&book.matching("K-L-A-R-A")), ["Klara Lindholm"]);
    // Two phonetic matches stay ambiguous; "Ann" never reaches "Hannah".
    assert_eq!(
        names(&book.matching("Steffan")),
        ["Stefan Weber", "Stephan Weber"]
    );
    assert!(book.matching("Ann").is_empty());

    // Review Finding #3: accent-folded prefix queries find accented contacts without dropping them.
    for (prefix, expected) in [
        ("Alv", "Álvaro Muñoz"),
        ("Ozg", "Özgür Demir"),
        ("Sor", "Søren Lindqvist"),
        ("Luk", "Łukasz Kowalski"),
        ("Bjo", "Björn Sjöberg"),
        ("Ste", "Štěpán Novák"),
        ("Gune", "Güneş Aydın"),
        ("Ine", "Ines\u{0301} Duarte"),
    ] {
        let hits = names(&book.matching(prefix));
        assert!(
            hits.iter().any(|n| n == expected),
            "accent-folded prefix {prefix:?} must include {expected:?}, got {hits:?}"
        );
    }

    // Review Finding #2: unsaved query sharing 3+ initials never hijacks a saved contact.
    let initial_book = ShownContacts::new(
        &[
            contact("1", "J. R. R. Tolkien", "+441000001"),
            contact("2", "A. B. C. Plumbing", "+441000002"),
            contact("3", "Ann Smith", "+441000003"),
            contact("4", "Annette Brown", "+441000004"),
        ],
        1,
    );
    assert!(
        initial_book.matching("J. R. R. Martin").is_empty(),
        "unsaved J. R. R. Martin must not match J. R. R. Tolkien"
    );
    assert!(
        initial_book.matching("A. B. C. Bakery").is_empty(),
        "unsaved A. B. C. Bakery must not match A. B. C. Plumbing"
    );
    assert_eq!(
        names(&initial_book.matching("J. R. R. Tolkien")),
        ["J. R. R. Tolkien"]
    );

    // Review Finding #4: dangling "double" before a trailing word marks the spelling unfinished.
    let parsed = super::name_match::extract_spelled_query("A double N double work").unwrap();
    assert!(
        parsed.unfinished,
        "dangling double before label must set unfinished=true"
    );
}
