use super::entry::Entry;
use super::stamp::Stamp;
use serde_json::{Number, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// The union of two copies, keyed by stamp and sorted by it: commutative and
/// idempotent, so the order entries arrive in never matters. Two different
/// entries never share a stamp from a working copy; if a broken one sends
/// such a pair, every copy keeps the same one (the greater canonical form).
pub fn merge(left: &[Entry], right: &[Entry]) -> Vec<Entry> {
    let mut kept: BTreeMap<&Stamp, (String, &Entry)> = BTreeMap::new();
    for entry in left.iter().chain(right) {
        let canonical = entry.canonical_json();
        match kept.get(&entry.stamp) {
            Some((current, _)) if *current >= canonical => {}
            _ => {
                kept.insert(&entry.stamp, (canonical, entry));
            }
        }
    }
    kept.into_values().map(|(_, entry)| entry.clone()).collect()
}

/// sha256 hex of the canonical JSON array of the merged entries; equal on
/// every copy that holds the same entries, in either implementation.
pub fn document_hash(entries: &[Entry]) -> String {
    let canonical: Vec<String> = merge(entries, &[])
        .iter()
        .map(Entry::canonical_json)
        .collect();
    format!("{:x}", Sha256::digest(format!("[{}]", canonical.join(","))))
}

/// JSON with object keys in code point order and numbers written as
/// JavaScript writes them, so the TypeScript engine produces the same bytes.
pub(crate) fn canonical_json(value: &Value) -> String {
    match value {
        Value::Null | Value::Bool(_) | Value::String(_) => value.to_string(),
        Value::Number(number) => javascript_number(number),
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", items.join(","))
        }
        Value::Object(object) => {
            let mut fields: Vec<(&String, &Value)> = object.iter().collect();
            fields.sort_unstable_by(|left, right| left.0.cmp(right.0));
            let fields: Vec<String> = fields
                .into_iter()
                .map(|(key, value)| {
                    format!("{}:{}", Value::String(key.clone()), canonical_json(value))
                })
                .collect();
            format!("{{{}}}", fields.join(","))
        }
    }
}

/// ECMAScript Number::toString of the double a JavaScript copy parses the
/// number to: integers past 2^53 round first, `100.0` is `100`, `-0` is `0`.
fn javascript_number(number: &Number) -> String {
    const EXACT: u64 = 1 << 53;
    if let Some(integer) = number.as_u64().filter(|integer| *integer <= EXACT) {
        return integer.to_string();
    }
    if let Some(integer) = number
        .as_i64()
        .filter(|integer| integer.unsigned_abs() <= EXACT)
    {
        return integer.to_string();
    }
    let double = number
        .as_f64()
        .expect("serde_json numbers are finite doubles without arbitrary_precision");
    if double == 0.0 {
        return "0".to_owned();
    }
    // `{:e}` writes the shortest digits that read back as this double, as
    // JavaScript picks them; only the layout differs.
    let scientific = format!("{:e}", double.abs());
    let (mantissa, exponent) = scientific
        .split_once('e')
        .expect("{:e} always writes an exponent");
    let digits = mantissa.replace('.', "");
    let exponent: i64 = exponent.parse().expect("{:e} writes a decimal exponent");
    let count = digits.len() as i64;
    let point = exponent + 1;
    let body = if count <= point && point <= 21 {
        format!("{digits}{}", "0".repeat((point - count) as usize))
    } else if 0 < point && point <= 21 {
        format!(
            "{}.{}",
            &digits[..point as usize],
            &digits[point as usize..]
        )
    } else if -6 < point && point <= 0 {
        format!("0.{}{digits}", "0".repeat(-point as usize))
    } else {
        let sign = if point > 0 { "+" } else { "-" };
        let (first, rest) = digits.split_at(1);
        let fraction = if rest.is_empty() {
            String::new()
        } else {
            format!(".{rest}")
        };
        format!("{first}{fraction}e{sign}{}", (point - 1).abs())
    };
    if double < 0.0 {
        format!("-{body}")
    } else {
        body
    }
}
