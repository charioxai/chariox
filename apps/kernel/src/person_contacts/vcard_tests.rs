//! Cards as other apps write them: what Chariox reads of them and what a change leaves alone.
use super::vcard::{is_same_card, Card, Fields, MAX_PHOTO_BYTES};
use crate::local::{ContactPhone, ContactPhoneLabel};

fn fields(name: &str, numbers: &[&str]) -> Fields {
    Fields {
        name: name.to_owned(),
        phones: numbers
            .iter()
            .map(|number| ContactPhone {
                number: (*number).to_owned(),
                label: Some(ContactPhoneLabel::Mobile),
            })
            .collect(),
        emails: Vec::new(),
        note: None,
        organization: None,
        favorite: false,
        is_me: false,
    }
}

#[test]
fn a_card_is_the_same_however_the_address_book_writes_it_down() {
    let street = "Street of the long name number 100";
    let whole = [
        "BEGIN:VCARD",
        "VERSION:3.0",
        "UID:a",
        "FN:Person A",
        "TEL;TYPE=HOME;X-EVOLUTION-E164=100,\"+99\":+99 100",
        &format!("ADR;TYPE=HOME;LABEL=\"a;b\":;;{street};Town of the long name;;12345;Nowhere"),
        "END:VCARD",
    ]
    .join("\r\n");
    let anew = [
        "BEGIN:VCARD",
        "VERSION:3.0",
        &format!("ADR;LABEL=\"a;b\";TYPE=HOME:;;{street};Town of"),
        "  the long name;;12345;Nowhere",
        "FN:Person A",
        "TEL;TYPE=HOME:+99 100",
        "UID:a",
        "END:VCARD",
    ]
    .join("\r\n");
    assert!(is_same_card(&whole, &anew));
    assert_eq!(
        Card::parse(&whole).other_lines(),
        Card::parse(&anew).other_lines()
    );
    // It keeps the line it holds, and takes no second one.
    let mut held = Card::parse(&anew);
    held.set_other_lines(&Card::parse(&whole).other_lines());
    assert_eq!(held.to_text().trim_end(), anew);
    for (from, to) in [
        ("+99 100", "+99 101"),
        ("TYPE=HOME", "TYPE=WORK"),
        ("Town", "City"),
        ("FN:Person A", "FN:Person B"),
    ] {
        assert!(!is_same_card(&whole, &anew.replacen(from, to, 1)), "{to}");
    }
}

#[test]
fn two_other_names_stay_two_after_the_address_book_escaped_the_comma() {
    let mut card = Card::new(&fields("Person A", &[]));
    let names = ["One".to_owned(), "Two".to_owned()];
    card.set_aliases(&names);
    let written = card.to_text();
    assert!(written.contains("NICKNAME:One,Two"));
    let kept = Card::parse(&written.replace("One,Two", "One\\,Two"));
    assert_eq!(kept.aliases(), names);
}

#[test]
fn a_card_that_is_not_changed_is_written_as_it_came() {
    let came = [
        "BEGIN:VCARD",
        "VERSION:3.0",
        "UID:pas-id-1",
        "FN:Ana García",
        "N:García;Ana;;;",
        "TEL;TYPE=CELL:+34 612 345 678",
        "PHOTO;ENCODING=b;TYPE=JPEG:/9j/4AAQSkZJRgABAQEASABIAAD/2wBDAAMCAgMCAgMDAwMEAw",
        " MEBQgFBQQEBQoHBwYIDAoMDAsKCwsNDhIQDQ4RDgsLEBYQERMUFRUVDA8XGBYUGBIUFRT/",
        "\tAAR",
        "KEY;TYPE=PGP:a line without what follows",
        "not a content line",
        "AGENT:BEGIN:VCARD\\nFN:Ben Okafor\\nEND:VCARD\\n",
        "END:VCARD",
    ]
    .join("\r\n");

    let mut card = Card::parse(&came);
    card.set(&fields("Ana García", &["+34 612 345 678"]));

    assert_eq!(card.to_text(), came);
    assert_eq!(card.id().as_deref(), Some("pas-id-1"));
}

#[test]
fn a_card_reads_the_same_with_bare_line_feeds_and_blank_lines() {
    let card = Card::parse(
        "BEGIN:VCARD\nVERSION:3.0\n\nUID:pas-id-1\nFN:Ana\n  García\n\nTEL;TYPE=cell:+34 612\n  345 678\nEND:VCARD\n",
    );

    assert_eq!(card.name(), "Ana García");
    assert_eq!(card.phones(), fields("", &["+34 612 345 678"]).phones);
}

#[test]
fn a_colon_or_semicolon_in_a_quoted_parameter_does_not_end_the_name() {
    let card = Card::parse(
        "BEGIN:VCARD\r\nTEL;X-LABEL=\"desk: main; 2nd floor\";TYPE=\"CELL\":+34 612 345 678\r\nEND:VCARD",
    );

    assert_eq!(card.phones(), fields("", &["+34 612 345 678"]).phones);
}

#[test]
fn a_card_without_a_formatted_name_shows_its_structured_one() {
    let structured =
        Card::parse("BEGIN:VCARD\r\nFN:\r\nN:García\\; López;Ana;María;Dr.;PhD\r\nEND:VCARD");
    let nameless = Card::parse("BEGIN:VCARD\r\nTEL:112\r\nEND:VCARD");

    assert_eq!(structured.name(), "Dr. Ana María García; López PhD");
    assert_eq!(nameless.name(), "");
    assert_eq!(nameless.id(), None);
}

#[test]
fn a_backslash_stands_for_itself_before_a_sign_that_needs_no_escape() {
    let card =
        Card::parse("BEGIN:VCARD\r\nNOTE:C\\:\\\\temp\\Nnext \\x and a last \\\r\nEND:VCARD");

    assert_eq!(
        card.note().as_deref(),
        Some("C:\\temp\nnext x and a last \\")
    );
}

#[test]
fn a_changed_name_is_written_with_its_parts_and_an_emptied_one_is_taken_out() {
    let came = "BEGIN:VCARD\r\nVERSION:3.0\r\nN:Old;Name;;;\r\nFN:Name Old\r\nTEL;TYPE=CELL:112\r\nEND:VCARD";

    let mut renamed = Card::parse(came);
    renamed.set(&fields("Cher", &["112"]));
    let mut emptied = Card::parse(came);
    emptied.set(&fields("", &["112"]));

    assert_eq!(
        renamed.to_text(),
        "BEGIN:VCARD\r\nVERSION:3.0\r\nN:;Cher;;;\r\nFN:Cher\r\nTEL;TYPE=CELL:112\r\nEND:VCARD"
    );
    assert_eq!(
        emptied.to_text(),
        "BEGIN:VCARD\r\nVERSION:3.0\r\nTEL;TYPE=CELL:112\r\nEND:VCARD"
    );
}

#[test]
fn the_same_number_twice_keeps_both_of_its_lines() {
    let came =
        "BEGIN:VCARD\r\nTEL;X-SLOT=1;TYPE=CELL:112\r\nTEL;X-SLOT=2;TYPE=CELL:112\r\nEND:VCARD";

    let mut card = Card::parse(came);
    card.set(&fields("", &["112", "112", "113"]));

    assert_eq!(
        card.to_text(),
        "BEGIN:VCARD\r\nTEL;X-SLOT=1;TYPE=CELL:112\r\nTEL;X-SLOT=2;TYPE=CELL:112\r\nTEL;TYPE=CELL:113\r\nEND:VCARD"
    );
}

#[test]
fn vcard_21_quoted_printable_and_blank_line_terminated_base64_photo_parse_cleanly() {
    let jpeg_b64 = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkS";
    let raw = [
        "BEGIN:VCARD",
        "VERSION:2.1",
        "N;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:M=C3=BCller;J=C3=B6rg;;;",
        "FN;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:J=C3=B6rg=",
        "=20M=C3=BCller",
        "TEL;CELL:+44 7700 900123",
        "NOTE;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:Line one=0D=0A=",
        "Line two =E2=9C=93",
        "ORG;CHARSET=ISO-8859-1;ENCODING=QUOTED-PRINTABLE:Caf=E9 GmbH;Sales",
        "PHOTO;ENCODING=BASE64;JPEG:",
        "/9j/4AAQSkZJRgABAQAAAQABAAD/",
        "2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkS",
        "",
        "END:VCARD",
    ]
    .join("\r\n");

    let card = Card::parse(&raw);
    assert_eq!(card.name(), "Jörg Müller");
    assert_eq!(card.phones(), fields("", &["+44 7700 900123"]).phones);
    assert_eq!(card.note().as_deref(), Some("Line one\nLine two ✓"));
    assert_eq!(card.organization().as_deref(), Some("Café GmbH"));
    assert_eq!(card.photo_on_card(), Some(photo_of(&jpeg_b64)));
}

#[test]
fn apple_grouped_labels_and_vcard_40_uri_properties_parse_cleanly() {
    let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    let raw = [
        "BEGIN:VCARD",
        "VERSION:4.0",
        "FN:Elena Vance",
        "item1.TEL;type=pref:+1 415 555 0100",
        "item1.X-ABLabel:_$!<Mobile>!$_",
        "item2.TEL;type=VOICE:+1 415 555 0101",
        "item2.X-ABLabel:_$!<Home>!$_",
        "item3.TEL:+1 415 555 0102",
        "item3.X-ABLabel:Work",
        "TEL;TYPE=cell,voice;VALUE=uri:tel:+1-555-0103",
        "item4.EMAIL;type=INTERNET:elena@work.example",
        "item4.X-ABLabel:_$!<Work>!$_",
        "item5.EMAIL:elena@other.example",
        "item5.X-ABLabel:Newsletter",
        &format!("PHOTO:data:image/png;base64,{png_b64}"),
        "END:VCARD",
    ]
    .join("\r\n");

    let card = Card::parse(&raw);
    assert_eq!(
        card.phones(),
        vec![
            ContactPhone {
                number: "+1 415 555 0100".to_owned(),
                label: Some(ContactPhoneLabel::Mobile),
            },
            ContactPhone {
                number: "+1 415 555 0101".to_owned(),
                label: Some(ContactPhoneLabel::Home),
            },
            ContactPhone {
                number: "+1 415 555 0102".to_owned(),
                label: Some(ContactPhoneLabel::Work),
            },
            ContactPhone {
                number: "+1-555-0103".to_owned(),
                label: Some(ContactPhoneLabel::Mobile),
            },
        ]
    );
    assert_eq!(
        card.emails(),
        vec![
            crate::local::ContactEmail {
                address: "elena@work.example".to_owned(),
                label: Some(crate::local::ContactEmailLabel::Work),
            },
            crate::local::ContactEmail {
                address: "elena@other.example".to_owned(),
                label: Some(crate::local::ContactEmailLabel::Other),
            },
        ]
    );
    assert_eq!(card.photo_on_card(), Some(photo_of(&png_b64)));
}

#[test]
fn photo_validation_rejects_svg_non_images_uris_and_oversized_payloads() {
    use base64::Engine as _;
    let svg =
        Card::parse("BEGIN:VCARD\r\nPHOTO:data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=\r\nEND:VCARD");
    assert_eq!(svg.photo_on_card(), None);

    let fake_jpeg =
        Card::parse("BEGIN:VCARD\r\nPHOTO;ENCODING=b;TYPE=JPEG:PHNjcmlwdD4=\r\nEND:VCARD");
    assert_eq!(fake_jpeg.photo_on_card(), None);

    let uri = Card::parse("BEGIN:VCARD\r\nPHOTO;VALUE=uri:file:///tmp/photo.jpg\r\nEND:VCARD");
    assert_eq!(uri.photo_on_card(), None);

    let mut oversized = vec![0xFF, 0xD8, 0xFF, 0xE0];
    oversized.resize(MAX_PHOTO_BYTES + 1, 0x42);
    let oversized_b64 = base64::engine::general_purpose::STANDARD.encode(&oversized);
    let too_big = Card::parse(&format!(
        "BEGIN:VCARD\r\nPHOTO;ENCODING=b;TYPE=JPEG:{oversized_b64}\r\nEND:VCARD"
    ));
    assert_eq!(too_big.photo_on_card(), None);

    let mut at_limit = vec![0xFF, 0xD8, 0xFF, 0xE0];
    at_limit.resize(MAX_PHOTO_BYTES, 0x42);
    let at_limit_b64 = base64::engine::general_purpose::STANDARD.encode(&at_limit);
    let ok = Card::parse(&format!(
        "BEGIN:VCARD\r\nPHOTO;ENCODING=b;TYPE=JPEG:{at_limit_b64}\r\nEND:VCARD"
    ));
    assert_eq!(ok.photo_on_card(), Some(at_limit));
}

fn photo_of(text: &str) -> Vec<u8> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .unwrap()
}

#[test]
fn a_changed_card_keeps_every_line_that_was_not_changed() {
    use crate::person_contacts::{details_on_card, BookCards, Cards as _};
    let before = [
        "BEGIN:VCARD",
        "VERSION:3.0",
        "UID:pas-id-7",
        "FN:Ana García",
        "N:García;Ana;María;Dr.;",
        "TEL;TYPE=CELL:+34 612 345 678",
        "ORG:Harbour Ltd;Pilots",
        "NOTE:met at the harbour",
        "X-PHONE-RINGTONE:waves",
        "END:VCARD",
    ]
    .join("\r\n");
    let mut details = details_on_card(&before);
    details.name = "Ana García López".into();
    details.note = None;
    details.favorite = true;
    let after = BookCards(&|_| None).with_details(Some(&before), &details, "a", false);
    assert_eq!(
        after,
        [
            "BEGIN:VCARD",
            "VERSION:3.0",
            "UID:pas-id-7",
            "FN:Ana García López",
            "N:López;Ana García;;;",
            "TEL;TYPE=CELL:+34 612 345 678",
            "ORG:Harbour Ltd;Pilots",
            "X-PHONE-RINGTONE:waves",
            "X-FOLKS-FAVOURITE:true",
            "END:VCARD",
        ]
        .join("\r\n")
    );
    // Taking the star off clears Evolution's too.
    let starred = after.replace("X-FOLKS-FAVOURITE:true", "X-EVOLUTION-STARRED:true");
    let mut details = details_on_card(&starred);
    assert!(details.favorite);
    details.favorite = false;
    let plain = BookCards(&|_| None).with_details(Some(&starred), &details, "a", false);
    assert!(
        !plain.contains("STARRED") && !plain.contains("FAVOURITE"),
        "{plain}"
    );
}

#[test]
fn text_of_every_alphabet_is_written_whole_and_reads_back() {
    use crate::person_contacts::{details_on_card, BookCards, Cards as _, Details, Item};
    let details = Details {
        name: "Núñez, María; José".into(),
        organization: Some("Núñez, Hijos; Cía.".into()),
        note: Some(format!(
            "Gate code: 4711\nring twice, then wait\\knock; Καλημέρα, 你好; مرحبا {}",
            "Ω, ".repeat(60).trim()
        )),
        items: vec![
            Item::Email(crate::local::ContactEmail {
                address: "王小明@example.org".into(),
                label: Some(crate::local::ContactEmailLabel::Home),
            }),
            Item::Alias("One, Two".into()),
        ],
        ..Details::default()
    };
    let card = BookCards(&|_| None).with_details(None, &details, "a", true);
    // A long line is folded inside vCard's width and never inside a character.
    assert!(card.lines().all(|line| line.len() <= 75), "{card}");
    assert!(details_on_card(&card) == details, "{card}");
}
