//! Runs `fixtures/person-doc/merge-vectors.json`, as the TypeScript engine's
//! `person-doc.test.ts` does.
use super::*;
use serde_json::Value;

/// Every order for up to six entries, otherwise 50 seeded shuffles.
const EXHAUSTIVE_ENTRIES: usize = 6;
const SHUFFLES: usize = 50;

fn vectors() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../fixtures/person-doc/merge-vectors.json"
    );
    let text = std::fs::read_to_string(path).expect("read the person document merge vectors");
    serde_json::from_str(&text).expect("parse the person document merge vectors")
}

fn cases<'a>(vectors: &'a Value, section: &str) -> &'a Vec<Value> {
    vectors[section]
        .as_array()
        .expect("vector section is a list")
}

fn stamp(value: &Value) -> Stamp {
    Stamp::parse(value).expect("vector stamp is valid")
}

#[test]
fn client_protocol_conformance_person_doc_clock() {
    let vectors = vectors();
    for vector in cases(&vectors, "clock") {
        let name = &vector["name"];
        let mut clock = stamp(&vector["clock"]);
        let steps = vector["steps"].as_array().expect("steps");
        for (index, step) in steps.iter().enumerate() {
            let now = step["now"].as_u64().expect("now");
            let next = match step.get("observe") {
                Some(remote) => {
                    let remote = stamp(remote);
                    let observed = observe(&clock, &remote, now);
                    assert!(
                        observed > remote,
                        "{name}: observe stayed behind the remote stamp"
                    );
                    observed
                }
                None => super::next(&clock, now),
            };
            assert_eq!(
                next,
                stamp(&vector["expected"][index]),
                "{name}, step {index}"
            );
            assert!(next > clock, "{name}: clock went backwards");
            clock = next;
        }
    }
}

#[test]
fn client_protocol_conformance_person_doc_positions() {
    let vectors = vectors();
    for vector in cases(&vectors, "positions") {
        let before = vector.get("before").and_then(Value::as_str);
        let after = vector.get("after").and_then(Value::as_str);
        let result = position_between(before, after);
        match vector.get("expected").and_then(Value::as_str) {
            Some(expected) => {
                let position = result.unwrap_or_else(|refused| panic!("{vector}: {refused}"));
                assert_eq!(position, expected, "{vector}");
                assert!(
                    before.is_none_or(|before| before < position.as_str()),
                    "{vector}"
                );
                assert!(
                    after.is_none_or(|after| position.as_str() < after),
                    "{vector}"
                );
            }
            None => assert!(result.is_err(), "{vector} was not refused"),
        }
    }
}

#[test]
fn client_protocol_conformance_person_doc_refusals() {
    let vectors = vectors();
    for vector in cases(&vectors, "refused") {
        let refusal = Entry::parse(&vector["entry"])
            .map_or_else(|refusal| refusal.code.as_str(), |_| "accepted");
        assert_eq!(refusal, vector["refusal"], "{}", vector["name"]);
    }
}

#[test]
fn client_protocol_conformance_person_doc_merges() {
    let vectors = vectors();
    for (case_index, vector) in cases(&vectors, "merges").iter().enumerate() {
        let name = &vector["name"];
        let entries: Vec<Entry> = vector["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .map(|entry| Entry::parse(entry).unwrap_or_else(|refusal| panic!("{name}: {refusal}")))
            .collect();
        let orders = if entries.len() <= EXHAUSTIVE_ENTRIES {
            permutations(entries.len())
        } else {
            seeded_shuffles(entries.len(), SHUFFLES, case_index as u32 + 1)
        };
        for order in orders {
            let label = format!("{name}: {order:?}");
            let ordered: Vec<Entry> = order.iter().map(|index| entries[*index].clone()).collect();
            let mut with_duplicates = ordered.clone();
            with_duplicates.extend(ordered[..ordered.len().div_ceil(2)].iter().rev().cloned());
            for arrival in [&ordered, &with_duplicates] {
                let document = resolve(arrival);
                let resolved = serde_json::to_value(&document).expect("serialize document");
                assert_eq!(resolved, vector["expected"], "{label}");
                assert_eq!(
                    serde_json::to_value(document.asset_hashes()).expect("serialize hashes"),
                    vector["assets"],
                    "{label}: referred files"
                );
                assert_eq!(document_hash(arrival), vector["hash"], "{label}");
            }
            for split in 0..=with_duplicates.len() {
                let (left, right) = with_duplicates.split_at(split);
                let merged = merge(left, right);
                assert_eq!(
                    merge(right, left),
                    merged,
                    "{label}: merge is not symmetric"
                );
                assert_eq!(
                    merge(&merged, right),
                    merged,
                    "{label}: merge is not idempotent"
                );
                let resolved = serde_json::to_value(resolve(&merged)).expect("serialize document");
                assert_eq!(resolved, vector["expected"], "{label}: split {split}");
            }
        }
    }
}

fn permutations(length: usize) -> Vec<Vec<usize>> {
    if length == 0 {
        return vec![Vec::new()];
    }
    permutations(length - 1)
        .into_iter()
        .flat_map(|shorter| {
            (0..length).map(move |slot| {
                let mut order = shorter.clone();
                order.insert(slot, length - 1);
                order
            })
        })
        .collect()
}

/// mulberry32, the generator the TypeScript vector test shuffles with.
fn seeded_shuffles(length: usize, count: usize, seed: u32) -> Vec<Vec<usize>> {
    let mut state = seed;
    let mut next_u32 = move || {
        state = state.wrapping_add(0x6d2b_79f5);
        let mut t = state;
        t = (t ^ (t >> 15)).wrapping_mul(t | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
        t ^ (t >> 14)
    };
    (0..count)
        .map(|_| {
            let mut order: Vec<usize> = (0..length).collect();
            for index in (1..length).rev() {
                let pick = (next_u32() % (index as u32 + 1)) as usize;
                order.swap(index, pick);
            }
            order
        })
        .collect()
}
