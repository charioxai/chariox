//! Dock order is a position key per app: a base-62 fraction (digits in
//! ASCII order, no trailing "0"), so a key strictly between any two keys
//! exists and moving one app never rewrites another app's key.

const DIGITS: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

#[derive(Debug, PartialEq, Eq)]
pub struct PositionRefused(String);

impl std::fmt::Display for PositionRefused {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for PositionRefused {}

pub fn is_position(key: &str) -> bool {
    key.bytes().all(|byte| byte.is_ascii_alphanumeric())
        && key.bytes().last().is_some_and(|last| last != b'0')
}

pub fn position_between(
    before: Option<&str>,
    after: Option<&str>,
) -> Result<String, PositionRefused> {
    for key in [before, after].into_iter().flatten() {
        if !is_position(key) {
            return Err(PositionRefused(format!(
                "\"{key}\" is not a dock position: use letters and digits, not ending in \"0\""
            )));
        }
    }
    if let (Some(before), Some(after)) = (before, after) {
        if before >= after {
            return Err(PositionRefused(format!(
                "dock position \"{before}\" must sort before \"{after}\""
            )));
        }
    }
    let mut key = Vec::new();
    midpoint(
        before.unwrap_or("").as_bytes(),
        after.map(str::as_bytes),
        &mut key,
    );
    Ok(key.into_iter().map(char::from).collect())
}

/// `low` < `high`; an empty `low` is the start, `None` the end.
fn midpoint(low: &[u8], high: Option<&[u8]>, key: &mut Vec<u8>) {
    if let Some(high) = high {
        let shared = high
            .iter()
            .enumerate()
            .take_while(|(index, digit)| low.get(*index).copied().unwrap_or(b'0') == **digit)
            .count();
        if shared > 0 {
            key.extend_from_slice(&high[..shared]);
            return midpoint(low.get(shared..).unwrap_or(&[]), Some(&high[shared..]), key);
        }
    }
    let low_digit = low.first().map_or(0, |digit| digit_value(*digit));
    let high_digit = high.map_or(DIGITS.len(), |high| digit_value(high[0]));
    if high_digit - low_digit > 1 {
        key.push(DIGITS[(low_digit + high_digit) / 2]);
        return;
    }
    if let Some(high) = high.filter(|high| high.len() > 1) {
        key.push(high[0]);
        return;
    }
    key.push(DIGITS[low_digit]);
    midpoint(low.get(1..).unwrap_or(&[]), None, key);
}

/// Keys were checked to be ASCII letters and digits.
fn digit_value(digit: u8) -> usize {
    usize::from(match digit {
        b'0'..=b'9' => digit - b'0',
        b'A'..=b'Z' => digit - b'A' + 10,
        _ => digit - b'a' + 36,
    })
}
