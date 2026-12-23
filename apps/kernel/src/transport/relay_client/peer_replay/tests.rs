use super::*;

fn key(sender: &str, n: usize) -> PeerReplayKey {
    PeerReplayKey::new(
        sender,
        &EncryptedRelayPayload {
            sender_public_key: "pk".into(),
            nonce: n.to_string(),
            ciphertext: "request".into(),
        },
    )
}

fn answer(bytes: usize) -> RelayRequestOutcome {
    RelayRequestOutcome {
        display_event: None,
        encrypted_response: Some(EncryptedRelayPayload {
            sender_public_key: String::new(),
            nonce: String::new(),
            ciphertext: "a".repeat(bytes),
        }),
        error: None,
    }
}

fn run(records: &mut PeerReplayRecords, key: &PeerReplayKey, bytes: usize, now: Instant) {
    assert!(matches!(records.begin(key, now), Begin::Run(_)));
    records.finish(key, &answer(bytes), now);
}

fn refused(records: &mut PeerReplayRecords, key: &PeerReplayKey, now: Instant) -> Option<String> {
    match records.begin(key, now) {
        Begin::Answer(outcome) => outcome.error.map(|error| error.code),
        _ => None,
    }
}

#[test]
fn large_answers_go_first_and_their_requests_still_never_run_again() {
    let now = Instant::now();
    let mut records = PeerReplayRecords::with_limits(100, 1_000);
    let (small, large, next) = (key("home", 1), key("home", 2), key("home", 3));
    run(&mut records, &small, 100, now);
    run(&mut records, &large, 800, now);
    run(&mut records, &next, 200, now);
    assert_eq!(records.answer_bytes, 300);
    assert_eq!(
        refused(&mut records, &large, now).as_deref(),
        Some(PEER_ANSWER_DROPPED_CODE)
    );
    for kept in [&small, &next] {
        assert!(matches!(
            records.begin(kept, now),
            Begin::Answer(outcome) if outcome.encrypted_response.is_some()
        ));
    }
}

#[test]
fn one_sender_cannot_use_up_the_room_of_the_others() {
    let now = Instant::now();
    let mut records = PeerReplayRecords::with_limits(10, 1_000);
    run(&mut records, &key("quiet", 0), 100, now);
    for n in 0..9 {
        run(&mut records, &key("busy", n), 300, now);
    }
    assert_eq!(
        refused(&mut records, &key("busy", 9), now).as_deref(),
        Some(PEER_REPLAY_FULL_CODE)
    );
    // The other sender and one that comes new still get in, and the small answer was kept.
    run(&mut records, &key("quiet", 1), 100, now);
    run(&mut records, &key("new", 0), 100, now);
    assert!(matches!(
        records.begin(&key("quiet", 0), now),
        Begin::Answer(outcome) if outcome.encrypted_response.is_some()
    ));
}

#[test]
fn a_record_lasts_its_whole_time_and_then_frees_everything() {
    let now = Instant::now();
    let mut records = PeerReplayRecords::with_limits(1, 1_000);
    let first = key("home", 1);
    run(&mut records, &first, 100, now);
    let almost = now + PEER_REPLAY_TTL - Duration::from_millis(1);
    assert!(matches!(records.begin(&first, almost), Begin::Answer(_)));
    assert!(refused(&mut records, &key("home", 2), almost).is_some());
    run(&mut records, &key("home", 2), 100, now + PEER_REPLAY_TTL);
    assert_eq!((records.records, records.answer_bytes), (1, 100));
    assert_eq!(records.expiry.len(), 1);
}

#[test]
fn a_repeatable_request_joins_the_running_one_and_leaves_nothing_behind() {
    let now = Instant::now();
    let mut records = PeerReplayRecords::with_limits(1, 1_000);
    run(&mut records, &key("home", 0), 1, now);
    let read = key("home", 1).for_request(&RelayPeerRequest::Ping { value: "x".into() });
    assert!(matches!(records.begin(&read, now), Begin::Run(_)));
    assert!(matches!(records.begin(&read, now), Begin::Wait(_)));
    records.finish(&read, &answer(500), now);
    assert_eq!((records.records, records.answer_bytes), (1, 1));
    assert!(matches!(records.begin(&read, now), Begin::Run(_)));
    records.abandon(&read);
    assert_eq!(records.records, 1);
}
