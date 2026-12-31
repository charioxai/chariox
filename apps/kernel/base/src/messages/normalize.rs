//! Phone-number normalization and opaque thread-id derivation for cellular SMS (rows 1039, 3135).
use crate::phone_number::{
    is_emergency_number, normalize_international_00, MAX_E164_DIGITS, MIN_E164_DIGITS,
};
use sha2::{Digest, Sha256};

const MAX_SENDER_ID_LEN: usize = 32;

fn strip_phone_separators(raw: &str) -> String {
    let mut stripped = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            ' ' | '-' | '.' | '(' | ')' => continue,
            other => stripped.push(other),
        }
    }
    stripped
}

/// Normalizes an outbound SMS destination to canonical E.164 (`+` followed by 7..=15 ASCII digits).
/// Accepts international `00...` numbers via the shared phone-number rule and never rewrites
/// emergency numbers or short codes.
pub fn normalize_e164(raw: &str) -> Result<String, String> {
    if raw.chars().any(char::is_control) {
        return Err("phone number must not contain control characters".to_string());
    }
    let stripped = strip_phone_separators(raw);
    if stripped.is_empty() {
        return Err("phone number must not be empty".to_string());
    }
    if is_emergency_number(&stripped, &[]) {
        return Err("emergency numbers cannot be texted".to_string());
    }
    if let Some(e164) = normalize_international_00(&stripped, &[]) {
        return Ok(e164);
    }
    let Some(digits) = stripped.strip_prefix('+') else {
        return Err("phone number must start with `+` in E.164 format".to_string());
    };
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err("phone number may only contain digits after `+`".to_string());
    }
    if !(MIN_E164_DIGITS..=MAX_E164_DIGITS).contains(&digits.len()) {
        return Err(format!(
            "phone number must contain between {MIN_E164_DIGITS} and {MAX_E164_DIGITS} digits"
        ));
    }
    Ok(format!("+{digits}"))
}

/// Normalizes an inbound SMS sender address.
///
/// Returns `(canonical_peer, can_reply)`:
/// - Standard international numbers (`+...` or `00...` or 7..=15 digits) normalize to E.164 with
///   `can_reply = true`.
/// - Alphanumeric carrier/service sender IDs, emergency numbers, and shortcodes are preserved as
///   read-only threads (`can_reply = false`).
pub fn normalize_inbound_peer(raw: &str) -> Result<(String, bool), String> {
    if raw.chars().any(char::is_control) {
        return Err("sender address must not contain control characters".to_string());
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("sender address must not be empty".to_string());
    }
    let stripped = strip_phone_separators(trimmed);
    if is_emergency_number(&stripped, &[]) {
        let label: String = trimmed.chars().take(MAX_SENDER_ID_LEN).collect();
        return Ok((label, false));
    }
    if trimmed.starts_with('+') {
        if let Ok(e164) = normalize_e164(trimmed) {
            return Ok((e164, true));
        }
    }
    if let Some(e164) = normalize_international_00(&stripped, &[]) {
        return Ok((e164, true));
    }
    if stripped.bytes().all(|b| b.is_ascii_digit())
        && (MIN_E164_DIGITS..=MAX_E164_DIGITS).contains(&stripped.len())
        && !stripped.starts_with('0')
    {
        return Ok((format!("+{stripped}"), true));
    }
    let label: String = trimmed.chars().take(MAX_SENDER_ID_LEN).collect();
    Ok((label, false))
}

/// Derives a deterministic, opaque thread ID that never exposes the peer's phone number.
pub fn thread_id_for_peer(owner_user_id: &str, canonical_peer: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"chariox-sms-thread-v1:");
    hasher.update(owner_user_id.as_bytes());
    hasher.update(b":");
    hasher.update(canonical_peer.as_bytes());
    let digest = hasher.finalize();
    let short_hex: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    format!("sms-thread-{short_hex}")
}
