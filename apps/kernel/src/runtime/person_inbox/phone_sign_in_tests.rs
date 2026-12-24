use super::*;

const NOW: u64 = 1_800_000_000_000;

fn at(age_ms: u64) -> String {
    chrono::DateTime::from_timestamp_millis((NOW - age_ms) as i64)
        .unwrap()
        .to_rfc3339()
}

fn signed_in(id: &str, place: Option<&str>, age_ms: u64) -> PhoneSignInNotice {
    PhoneSignInNotice::SignedIn {
        id: id.into(),
        device: "Firefox on Windows".into(),
        place: place.map(str::to_owned),
        phone_name: "Sam's phone".into(),
        signed_in_at: at(age_ms),
    }
}

fn allowed(age_ms: u64) -> PhoneSignInNotice {
    PhoneSignInNotice::PhoneAllowed {
        id: "phone-1".into(),
        phone_name: "Sam's phone".into(),
        allowed_at: at(age_ms),
    }
}

fn ids(plan: &Plan) -> BTreeSet<String> {
    plan.raise.iter().map(|card| card.card_id.clone()).collect()
}

#[test]
fn a_signed_in_device_is_one_card_with_sign_out_and_an_allowed_phone_one_without() {
    let notices = [
        signed_in("s1", Some("Ghent, Belgium"), 5_000),
        allowed(9_000),
    ];
    let plan = plan("owner", &notices, &BTreeSet::new(), NOW);
    let [device, phone] = &plan.raise[..] else {
        panic!("two cards, got {plan:?}")
    };
    assert_eq!(
        device.title,
        "Firefox on Windows was signed in with Sam's phone"
    );
    assert_eq!(
        device.body.as_deref(),
        Some("Place: Ghent, Belgium. If this was not you, sign it out.")
    );
    assert_eq!(
        action(device),
        Some(PersonInboxNoticeAction::SignOutDevice {
            label: "Sign out".into()
        })
    );
    assert_eq!(told_by(&device.card_id), Some((SIGNED_IN, "s1")));
    assert_eq!(phone.title, "Sam's phone may now sign in other devices");
    assert_eq!(action(phone), None);
    assert_eq!(told_by(&phone.card_id), Some((PHONE_ALLOWED, "phone-1")));
    for card in &plan.raise {
        assert_eq!(notice_card_type(card), Some(cloud_machine::CARD_TYPE));
        assert!(card.is_machine_notice());
    }
}

#[test]
fn a_place_that_is_not_known_is_said_so() {
    let plan = plan(
        "owner",
        &[signed_in("s1", None, 5_000)],
        &BTreeSet::new(),
        NOW,
    );
    assert_eq!(
        plan.raise[0].body.as_deref(),
        Some("Place: not known. If this was not you, sign it out.")
    );
}

#[test]
fn a_card_stays_as_it_is_until_the_service_no_longer_tells_it() {
    let notices = [signed_in("s1", None, 5_000), allowed(9_000)];
    let first = ids(&plan("owner", &notices, &BTreeSet::new(), NOW));
    let again = plan("owner", &notices, &first, NOW + 60_000);
    assert!(again.raise.is_empty() && again.clear.is_empty());

    let ended = plan("owner", &notices[1..], &first, NOW + 60_000);
    assert!(ended.raise.is_empty());
    assert_eq!(ended.clear.len(), 1);
    assert_eq!(told_by(&ended.clear[0]), Some((SIGNED_IN, "s1")));

    let turned_on_again = plan("owner", &[allowed(1_000)], &first, NOW);
    assert_eq!(turned_on_again.raise.len(), 1);
    assert_eq!(turned_on_again.clear.len(), 2);
}

#[test]
fn a_sign_in_older_than_the_inbox_keeps_cards_is_not_told_again() {
    let old = [signed_in("s1", None, RETENTION_MS + 1)];
    assert!(plan("owner", &old, &BTreeSet::new(), NOW).raise.is_empty());
}

#[test]
fn a_device_name_stays_on_the_title_line() {
    let mut notice = signed_in("s1", None, 5_000);
    if let PhoneSignInNotice::SignedIn { device, .. } = &mut notice {
        *device = "Firefox\non Windows".into();
    }
    let plan = plan("owner", &[notice], &BTreeSet::new(), NOW);
    assert!(!plan.raise[0].title.contains('\n'));
}

#[test]
fn only_cards_of_phone_sign_ins_name_one() {
    for other in [
        "cloud-machine:m1:failed:5",
        "phone-sign-in:other:5:x",
        "phone-sign-in:signed_in:5",
    ] {
        assert_eq!(told_by(other), None, "{other}");
    }
    assert_eq!(
        told_by("phone-sign-in:signed_in:5:a:b"),
        Some((SIGNED_IN, "a:b"))
    );
}
