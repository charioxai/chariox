use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

use crate::provider::ContextCompaction;
use crate::terminal::TerminalOutputKind;
use serde_json::Value;

pub const MAX_PROVIDER_OUTPUT_RECORD_BYTES: usize = 16 * 1024;
const MAX_PROVIDER_TOOL_STRING_BYTES: usize = 12 * 1024;
/// Four 512 KB images with their data-URL prefixes fit; the `images` list is bounded by whole images, never by cutting a data URL.
const MAX_PROVIDER_TOOL_IMAGES_BYTES: usize = 2560 * 1024;
const PROVIDER_TOOL_DELTA_GATE_LIMIT: usize = 4096;
const PROVIDER_TOOL_DELTA_TAIL_SAMPLE_BYTES: usize = 256;
const PROVIDER_TOOL_LARGE_PAYLOAD_BYTES: usize = 512 * 1024;
const PROVIDER_TOOL_LARGE_PAYLOAD_REPORT_BYTES: usize = 1024 * 1024;
const PROVIDER_OUTPUT_TRUNCATION_LOG_DELTA_BYTES: usize = 1024 * 1024;
const PROVIDER_TOOL_METADATA_HASH_STRING_BYTES: usize = 4096;

#[cfg(test)]
#[test]
fn process_tool_settlement_preserves_terminal_reason_at_output_bound() {
    let reason = "provider process tree exceeded its memory limit of 33554432 bytes";
    let bytes = serde_json::to_vec(&serde_json::json!({
        "id": "large-tool", "tool": "Bash", "status": "error", "error": reason,
        "input": {"args": vec!["long argument"; 2000]},
        "output": "partial output".repeat(2000),
    }))
    .unwrap();
    let bounded = bounded_terminal_output_bytes(&TerminalOutputKind::ProviderTool, &bytes);
    assert!(bounded.len() <= MAX_PROVIDER_OUTPUT_RECORD_BYTES);
    let payload: Value = serde_json::from_slice(&bounded).unwrap();
    assert_eq!(payload["id"], "large-tool");
    assert_eq!(payload["status"], "error");
    assert_eq!(payload["error"], reason);

    let bytes = serde_json::to_vec(&serde_json::json!({
        "id": "large-error", "tool": "Bash", "status": "error",
        "error": {"details": vec!["provider error detail"; 2000]},
    }))
    .unwrap();
    let bounded = bounded_terminal_output_bytes(&TerminalOutputKind::ProviderTool, &bytes);
    assert!(bounded.len() <= MAX_PROVIDER_OUTPUT_RECORD_BYTES);
}

#[cfg(test)]
#[test]
fn large_compaction_summary_fits_live_and_stored_records_as_json() {
    use crate::history::SessionHistoryEntry;
    use crate::provider_output_policy::tool_history::bounded_history_entry;

    let summary = "Context 🧭 with a quote \" and newline\n".repeat(1200);
    let state = ContextCompaction::Done {
        summary: summary.clone(),
    };
    let raw = state.to_text();
    let kind = TerminalOutputKind::ContextCompacted;
    let live = bounded_terminal_output_bytes(&kind, raw.as_bytes());
    let stored = bounded_history_entry(SessionHistoryEntry::provider_output(
        "session", "run", None, kind, None, raw,
    ))
    .unwrap();
    assert_eq!(stored.text.as_bytes(), live);
    assert!(live.len() <= MAX_PROVIDER_OUTPUT_RECORD_BYTES);
    let ContextCompaction::Done { summary: kept } = serde_json::from_slice(&live).unwrap() else {
        panic!("expected a completed compaction");
    };
    let prefix = kept.strip_suffix("\n\n[Summary truncated]").unwrap();
    assert!(!prefix.is_empty());
    assert!(summary.starts_with(prefix));
}

pub fn bounded_terminal_output_bytes(kind: &TerminalOutputKind, bytes: &[u8]) -> Vec<u8> {
    if matches!(
        kind,
        TerminalOutputKind::ProviderOutput | TerminalOutputKind::ProviderReasoning
    ) || bytes.len() <= MAX_PROVIDER_OUTPUT_RECORD_BYTES
    {
        return bytes.to_vec();
    }
    let bounded = match kind {
        TerminalOutputKind::ProviderTool => bounded_provider_tool_json(bytes),
        TerminalOutputKind::ContextCompacted => bounded_compaction_json(bytes),
        _ => None,
    };
    bounded.unwrap_or_else(|| bounded_text_bytes(bytes))
}

fn bounded_compaction_json(bytes: &[u8]) -> Option<Vec<u8>> {
    let state: ContextCompaction = serde_json::from_slice(bytes).ok()?;
    let marker = match state {
        ContextCompaction::Running { .. } => return serde_json::to_vec(&state).ok(),
        ContextCompaction::Done { .. } => "\n\n[Summary truncated]",
        ContextCompaction::Failed { .. } => "\n\n[Reason truncated]",
    };
    let mut value = serde_json::to_value(state).ok()?;
    if !shrink_strings_to_fit(&mut value, MAX_PROVIDER_OUTPUT_RECORD_BYTES, marker) {
        return None;
    }
    serde_json::to_vec(&value).ok()
}

/// Retain the live output tail without observing or advancing the delta gate.
pub fn bounded_provider_tool_snapshot_bytes(bytes: &[u8]) -> Vec<u8> {
    let mut value = serde_json::from_slice::<Value>(bytes).expect("tool snapshot must be JSON");
    if let Some(object) = value.as_object_mut() {
        if let Some(field) = provider_tool_output_field(object) {
            let text = object[&field]
                .as_str()
                .expect("tool output field must be text");
            if text.len() > MAX_PROVIDER_TOOL_STRING_BYTES {
                let original_len = text.len();
                let tail = bounded_text_tail_string(
                    text.as_bytes(),
                    MAX_PROVIDER_TOOL_STRING_BYTES,
                    original_len,
                );
                object.insert(field, Value::String(tail));
                object.insert("chariox_truncated".to_string(), Value::Bool(true));
                object.insert(
                    "chariox_original_bytes".to_string(),
                    Value::Number((original_len as u64).into()),
                );
            }
        }
    }
    bounded_terminal_output_bytes(
        &TerminalOutputKind::ProviderTool,
        &serde_json::to_vec(&value).expect("tool snapshot must encode"),
    )
}

pub fn terminal_output_delta_bytes(
    session_id: &str,
    provider_run_id: &str,
    agent_id: Option<&str>,
    kind: &TerminalOutputKind,
    merge_key: &Option<String>,
    bytes: &[u8],
) -> Vec<u8> {
    if !matches!(kind, TerminalOutputKind::ProviderTool) {
        return bytes.to_vec();
    }
    if bytes
        .len()
        .saturating_sub(provider_tool_images_bytes(bytes))
        > PROVIDER_TOOL_LARGE_PAYLOAD_BYTES
    {
        if let Some(delta) =
            large_provider_tool_delta_bytes(session_id, provider_run_id, agent_id, merge_key, bytes)
        {
            return delta;
        }
    }
    provider_tool_delta_bytes(session_id, provider_run_id, agent_id, merge_key, bytes)
        .unwrap_or_else(|| bytes.to_vec())
}

fn large_provider_tool_delta_bytes(
    session_id: &str,
    provider_run_id: &str,
    agent_id: Option<&str>,
    merge_key: &Option<String>,
    bytes: &[u8],
) -> Option<Vec<u8>> {
    let tool_id = merge_key.clone()?;
    let key = ProviderToolDeltaKey {
        session_id: session_id.to_string(),
        provider_run_id: provider_run_id.to_string(),
        agent_id: agent_id.unwrap_or("").to_string(),
        tool_id: tool_id.clone(),
        field: "__raw_provider_tool_payload__".to_string(),
    };
    let mut gate = provider_tool_delta_gate()
        .lock()
        .expect("provider tool delta gate lock should not be poisoned");
    let previous = gate.get(&key).cloned();
    let next_state = ProviderToolDeltaState::from_bytes(bytes);
    let should_emit = previous
        .as_ref()
        .map(|previous| {
            bytes.len() < previous.byte_len
                || bytes.len().saturating_sub(previous.byte_len)
                    >= PROVIDER_TOOL_LARGE_PAYLOAD_REPORT_BYTES
                || !provider_tool_output_is_append(previous, bytes)
        })
        .unwrap_or(true);
    gate.insert(key, next_state);
    trim_provider_tool_delta_gate(&mut gate);
    drop(gate);

    if !should_emit {
        return Some(Vec::new());
    }

    let delta_bytes = previous
        .as_ref()
        .filter(|previous| bytes.len() >= previous.byte_len)
        .map(|previous| bytes.len().saturating_sub(previous.byte_len))
        .unwrap_or(bytes.len());
    serde_json::to_vec(&serde_json::json!({
        "id": tool_id,
        "status": "running",
        "chariox_truncated": true,
        "chariox_original_bytes": bytes.len(),
        "chariox_delta_bytes": delta_bytes,
        "message": format!(
            "provider tool output exceeded the live terminal cap; suppressed {} bytes of cumulative output",
            bytes.len()
        ),
    }))
    .ok()
}

fn provider_tool_delta_bytes(
    session_id: &str,
    provider_run_id: &str,
    agent_id: Option<&str>,
    merge_key: &Option<String>,
    bytes: &[u8],
) -> Option<Vec<u8>> {
    let mut value = serde_json::from_slice::<Value>(bytes).ok()?;
    let Value::Object(object) = &mut value else {
        return None;
    };
    let tool_id = merge_key
        .clone()
        .or_else(|| json_string_field(object, "id"))
        .or_else(|| json_string_field(object, "call_id"))?;
    let Some(field) = provider_tool_output_field(object) else {
        return serde_json::to_vec(&value).ok();
    };
    let Some(Value::String(text)) = object.get(&field) else {
        return serde_json::to_vec(&value).ok();
    };
    let current_bytes = text.as_bytes();
    let current_len = current_bytes.len();
    let key = ProviderToolDeltaKey {
        session_id: session_id.to_string(),
        provider_run_id: provider_run_id.to_string(),
        agent_id: agent_id.unwrap_or("").to_string(),
        tool_id,
        field: field.clone(),
    };
    let next_state = ProviderToolDeltaState::from_parts(
        current_bytes,
        provider_tool_metadata_fingerprint(object, &field),
    );
    let mut gate = provider_tool_delta_gate()
        .lock()
        .expect("provider tool delta gate lock should not be poisoned");
    let previous = gate.get(&key).cloned();
    let mut output_text = None;
    if let Some(previous) = previous {
        if provider_tool_output_is_append(&previous, current_bytes) {
            if previous.byte_len == current_len
                && previous.metadata_fingerprint == next_state.metadata_fingerprint
            {
                gate.insert(key, next_state);
                trim_provider_tool_delta_gate(&mut gate);
                return Some(Vec::new());
            }
            // MP-08 / MP-10: all clients merge this field as a snapshot.
            // Retain duplicate suppression, but send the cumulative value so
            // streaming never replaces an earlier prefix with a delta slice.
            if current_len > MAX_PROVIDER_TOOL_STRING_BYTES {
                output_text = Some(bounded_text_tail_string(
                    current_bytes,
                    MAX_PROVIDER_TOOL_STRING_BYTES,
                    current_len,
                ));
                object.insert("chariox_truncated".to_string(), Value::Bool(true));
                object.insert(
                    "chariox_original_bytes".to_string(),
                    Value::Number((current_len as u64).into()),
                );
            }
        } else {
            output_text = Some(bounded_text_tail_string(
                current_bytes,
                MAX_PROVIDER_TOOL_STRING_BYTES,
                current_len,
            ));
            object.insert("chariox_output_replaced".to_string(), Value::Bool(true));
            object.insert(
                "chariox_original_bytes".to_string(),
                Value::Number((current_len as u64).into()),
            );
            object.insert(
                "chariox_message".to_string(),
                Value::String(
                    "provider tool output was replaced; showing the latest capped tail".to_string(),
                ),
            );
        }
    } else if current_len > MAX_PROVIDER_TOOL_STRING_BYTES {
        output_text = Some(bounded_text_tail_string(
            current_bytes,
            MAX_PROVIDER_TOOL_STRING_BYTES,
            current_len,
        ));
        object.insert("chariox_truncated".to_string(), Value::Bool(true));
        object.insert(
            "chariox_original_bytes".to_string(),
            Value::Number((current_len as u64).into()),
        );
    }
    if let Some(output_text) = output_text {
        object.insert(field, Value::String(output_text));
    }
    gate.insert(key, next_state);
    trim_provider_tool_delta_gate(&mut gate);
    serde_json::to_vec(&value).ok()
}

fn provider_tool_output_field(object: &serde_json::Map<String, Value>) -> Option<String> {
    ["output", "stdout", "stderr", "result", "content"]
        .iter()
        .filter_map(|field| {
            object
                .get(*field)
                .and_then(Value::as_str)
                .map(|text| ((*field).to_string(), text.len()))
        })
        .max_by_key(|(_, len)| *len)
        .map(|(field, _)| field)
}

fn json_string_field(object: &serde_json::Map<String, Value>, field: &str) -> Option<String> {
    object
        .get(field)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string)
}

fn provider_tool_metadata_fingerprint(
    object: &serde_json::Map<String, Value>,
    output_field: &str,
) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf29ce484222325;
    object
        .iter()
        .filter(|(field, _)| field.as_str() != output_field)
        .fold(FNV_OFFSET, |hash, (field, value)| {
            hash_json_value(hash_bytes(hash, field.as_bytes()), value)
        })
}

fn hash_json_value(hash: u64, value: &Value) -> u64 {
    match value {
        Value::Null => hash_bytes(hash, b"n"),
        Value::Bool(value) => hash_bytes(hash, if *value { b"t" } else { b"f" }),
        Value::Number(value) => hash_bytes(hash, value.to_string().as_bytes()),
        Value::String(value) => hash_bounded_string(hash, value),
        Value::Array(values) => values.iter().fold(hash_bytes(hash, b"["), hash_json_value),
        Value::Object(object) => object
            .iter()
            .fold(hash_bytes(hash, b"{"), |hash, (field, value)| {
                hash_json_value(hash_bytes(hash, field.as_bytes()), value)
            }),
    }
}

fn hash_bytes(hash: u64, bytes: &[u8]) -> u64 {
    const FNV_PRIME: u64 = 0x100000001b3;
    bytes
        .iter()
        .fold(hash, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(FNV_PRIME)
        })
        .wrapping_mul(FNV_PRIME)
}

fn hash_bounded_string(hash: u64, value: &str) -> u64 {
    let bytes = value.as_bytes();
    let hash = hash_bytes(hash, &(bytes.len() as u64).to_le_bytes());
    if bytes.len() <= PROVIDER_TOOL_METADATA_HASH_STRING_BYTES {
        return hash_bytes(hash, bytes);
    }
    let head_len = PROVIDER_TOOL_METADATA_HASH_STRING_BYTES / 2;
    let tail_len = PROVIDER_TOOL_METADATA_HASH_STRING_BYTES.saturating_sub(head_len);
    let hash = hash_bytes(hash, &bytes[..head_len]);
    hash_bytes(hash, &bytes[bytes.len().saturating_sub(tail_len)..])
}

/// The size of the payload's `images` data URLs; only payloads past the live cap are parsed to find it.
fn provider_tool_images_bytes(bytes: &[u8]) -> usize {
    if bytes.len() <= PROVIDER_TOOL_LARGE_PAYLOAD_BYTES {
        return 0;
    }
    serde_json::from_slice::<Value>(bytes)
        .ok()
        .and_then(|value| value.get("images").and_then(Value::as_array).cloned())
        .map(|images| images.iter().filter_map(Value::as_str).map(str::len).sum())
        .unwrap_or(0)
}

/// Takes the `images` data URLs out of a tool payload so the string and record caps never cut one.
fn take_tool_images(object: &mut serde_json::Map<String, Value>) -> Vec<String> {
    match object.remove("images") {
        Some(Value::Array(images)) => images
            .into_iter()
            .filter_map(|image| match image {
                Value::String(image) => Some(image),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Puts back the images that fit the image budget, whole; each one that does not is counted in `images_omitted` for the client to say so.
fn restore_tool_images(object: &mut serde_json::Map<String, Value>, images: Vec<String>) {
    let mut omitted = object
        .get("images_omitted")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mut used = 0;
    let mut kept = Vec::new();
    for image in images {
        if used + image.len() <= MAX_PROVIDER_TOOL_IMAGES_BYTES {
            used += image.len();
            kept.push(Value::String(image));
        } else {
            omitted += 1;
        }
    }
    if !kept.is_empty() {
        object.insert("images".to_string(), Value::Array(kept));
    }
    if omitted > 0 {
        object.insert("images_omitted".to_string(), Value::Number(omitted.into()));
    }
}

fn bounded_provider_tool_json(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut value = serde_json::from_slice::<Value>(bytes).ok()?;
    let images = match &mut value {
        Value::Object(object) => take_tool_images(object),
        _ => Vec::new(),
    };
    let image_bytes: usize = images.iter().map(String::len).sum();
    let original_bytes = bytes.len().saturating_sub(image_bytes);
    let mut truncated = false;
    truncate_json_strings(&mut value, &mut truncated);
    truncated |= serde_json::to_vec(&value).ok()?.len() > MAX_PROVIDER_OUTPUT_RECORD_BYTES;
    if truncated {
        if let Value::Object(object) = &mut value {
            object.insert("chariox_truncated".to_string(), Value::Bool(true));
            object.insert(
                "chariox_original_bytes".to_string(),
                Value::Number((original_bytes as u64).into()),
            );
        }
        // Many mid-size strings still overflow the record: shorten the longest until it fits, so
        // the call keeps its tool, its path and the start of its content (a file write is shown by them).
        shrink_strings_to_fit(
            &mut value,
            MAX_PROVIDER_OUTPUT_RECORD_BYTES,
            "\n\n[chariox: output truncated]\n",
        );
    }
    let encoded = serde_json::to_vec(&value).ok()?;
    if encoded.len() <= MAX_PROVIDER_OUTPUT_RECORD_BYTES {
        if let Value::Object(object) = &mut value {
            restore_tool_images(object, images);
        }
        return serde_json::to_vec(&value).ok();
    }
    let mut fallback = serde_json::Map::new();
    if let Value::Object(object) = &value {
        for key in [
            "id",
            "tool",
            "status",
            "name",
            "command",
            "images_omitted",
            "error",
        ] {
            if let Some(value) = object.get(key) {
                if key == "error" && !value.is_string() {
                    continue;
                }
                fallback.insert(key.to_string(), value.clone());
            }
        }
    }
    fallback.insert("chariox_truncated".to_string(), Value::Bool(true));
    fallback.insert(
        "chariox_original_bytes".to_string(),
        Value::Number((original_bytes as u64).into()),
    );
    restore_tool_images(&mut fallback, images);
    fallback.insert(
        "message".to_string(),
        Value::String(
            "provider tool payload omitted because it exceeded the terminal event size limit"
                .to_string(),
        ),
    );
    serde_json::to_vec(&Value::Object(fallback)).ok()
}

/// Shortens the longest strings in `value`, each cut at its end and closed by `marker`, until its
/// encoding is at most `limit` bytes. Every key and every short field stays. False when the
/// strings left are all too short to shorten and it still does not fit.
pub fn shrink_strings_to_fit(value: &mut Value, limit: usize, marker: &str) -> bool {
    const SHORTEST_KEPT_BYTES: usize = 256;
    loop {
        let Ok(encoded) = serde_json::to_vec(value) else {
            return false;
        };
        if encoded.len() <= limit {
            return true;
        }
        let excess = encoded.len() - limit;
        let mut strings = Vec::new();
        collect_strings(value, &mut strings);
        let Some(longest) = strings.into_iter().max_by_key(|text| text.len()) else {
            return false;
        };
        if longest.len() <= SHORTEST_KEPT_BYTES + marker.len() {
            return false;
        }
        let keep = longest
            .len()
            .saturating_sub(excess + marker.len())
            .max(SHORTEST_KEPT_BYTES);
        let mut at = keep.min(longest.len());
        while !longest.is_char_boundary(at) {
            at -= 1;
        }
        longest.truncate(at);
        longest.push_str(marker);
    }
}

fn collect_strings<'a>(value: &'a mut Value, out: &mut Vec<&'a mut String>) {
    match value {
        Value::String(text) => out.push(text),
        Value::Array(items) => items.iter_mut().for_each(|item| collect_strings(item, out)),
        Value::Object(object) => object
            .values_mut()
            .for_each(|item| collect_strings(item, out)),
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn truncate_json_strings(value: &mut Value, truncated: &mut bool) {
    match value {
        Value::String(text) => {
            if text.len() > MAX_PROVIDER_TOOL_STRING_BYTES {
                let original_len = text.len();
                *text = bounded_text_string(
                    text.as_bytes(),
                    MAX_PROVIDER_TOOL_STRING_BYTES,
                    original_len,
                );
                *truncated = true;
            }
        }
        Value::Array(items) => {
            for item in items {
                truncate_json_strings(item, truncated);
            }
        }
        Value::Object(object) => {
            for value in object.values_mut() {
                truncate_json_strings(value, truncated);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn bounded_text_bytes(bytes: &[u8]) -> Vec<u8> {
    bounded_text_string(bytes, MAX_PROVIDER_OUTPUT_RECORD_BYTES, bytes.len()).into_bytes()
}

fn bounded_text_string(bytes: &[u8], limit: usize, original_len: usize) -> String {
    let mut keep = limit.min(bytes.len());
    loop {
        while keep > 0 && std::str::from_utf8(&bytes[..keep]).is_err() {
            keep -= 1;
        }
        let marker = format!(
            "\n\n[chariox: output truncated, omitted {} bytes]\n",
            original_len.saturating_sub(keep),
        );
        // The marker and UTF-8 boundary both displace original bytes. Its digit
        // count can grow as those bytes are removed, so size it until it fits.
        if keep + marker.len() <= limit {
            let mut text = String::from_utf8_lossy(&bytes[..keep]).into_owned();
            text.push_str(&marker);
            return text;
        }
        keep = limit.saturating_sub(marker.len());
    }
}

fn bounded_text_tail_string(bytes: &[u8], limit: usize, original_len: usize) -> String {
    if bytes.len() <= limit {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let mut keep = limit.min(bytes.len());
    loop {
        while keep > 0 && std::str::from_utf8(&bytes[bytes.len() - keep..]).is_err() {
            keep -= 1;
        }
        let marker = format!(
            "[chariox: output truncated, omitted {} leading bytes]\n\n",
            original_len.saturating_sub(keep),
        );
        if keep + marker.len() <= limit {
            let mut text = marker;
            text.push_str(&String::from_utf8_lossy(&bytes[bytes.len() - keep..]));
            return text;
        }
        keep = limit.saturating_sub(marker.len());
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ProviderToolDeltaKey {
    session_id: String,
    provider_run_id: String,
    agent_id: String,
    tool_id: String,
    field: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProviderToolDeltaState {
    byte_len: usize,
    tail_sample: Vec<u8>,
    metadata_fingerprint: u64,
}

impl ProviderToolDeltaState {
    fn from_bytes(bytes: &[u8]) -> Self {
        Self::from_parts(bytes, 0)
    }

    fn from_parts(bytes: &[u8], metadata_fingerprint: u64) -> Self {
        Self {
            byte_len: bytes.len(),
            tail_sample: provider_tool_delta_tail_sample(bytes),
            metadata_fingerprint,
        }
    }
}

fn provider_tool_delta_gate(
) -> &'static Mutex<BTreeMap<ProviderToolDeltaKey, ProviderToolDeltaState>> {
    static GATE: OnceLock<Mutex<BTreeMap<ProviderToolDeltaKey, ProviderToolDeltaState>>> =
        OnceLock::new();
    GATE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

#[cfg(any(test, feature = "test-support"))]
fn reset_provider_tool_delta_gate_for_tests() {
    provider_tool_delta_gate()
        .lock()
        .expect("provider tool delta gate lock should not be poisoned")
        .clear();
}

#[cfg(any(test, feature = "test-support"))]
fn provider_tool_delta_test_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn provider_tool_delta_tail_sample(bytes: &[u8]) -> Vec<u8> {
    let start = bytes
        .len()
        .saturating_sub(PROVIDER_TOOL_DELTA_TAIL_SAMPLE_BYTES);
    bytes[start..].to_vec()
}

fn provider_tool_output_is_append(previous: &ProviderToolDeltaState, current: &[u8]) -> bool {
    if previous.byte_len > current.len() {
        return false;
    }
    if previous.tail_sample.is_empty() {
        return true;
    }
    let start = previous.byte_len.saturating_sub(previous.tail_sample.len());
    current
        .get(start..previous.byte_len)
        .map(|sample| sample == previous.tail_sample.as_slice())
        .unwrap_or(false)
}

fn trim_provider_tool_delta_gate(
    gate: &mut BTreeMap<ProviderToolDeltaKey, ProviderToolDeltaState>,
) {
    while gate.len() > PROVIDER_TOOL_DELTA_GATE_LIMIT {
        let Some(oldest_key) = gate.keys().next().cloned() else {
            break;
        };
        gate.remove(&oldest_key);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ProviderOutputTruncationLogKey {
    session_id: String,
    provider_run_id: String,
    agent_id: String,
    kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct ProviderOutputTruncationLogState {
    last_original_bytes: usize,
    suppressed_logs: u64,
}

fn provider_output_truncation_log_gate(
) -> &'static Mutex<BTreeMap<ProviderOutputTruncationLogKey, ProviderOutputTruncationLogState>> {
    static GATE: OnceLock<
        Mutex<BTreeMap<ProviderOutputTruncationLogKey, ProviderOutputTruncationLogState>>,
    > = OnceLock::new();
    GATE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

pub fn should_log_provider_output_truncation(
    session_id: &str,
    provider_run_id: &str,
    agent_id: Option<&str>,
    kind: &str,
    original_bytes: usize,
) -> Option<u64> {
    let key = ProviderOutputTruncationLogKey {
        session_id: session_id.to_string(),
        provider_run_id: provider_run_id.to_string(),
        agent_id: agent_id.unwrap_or("").to_string(),
        kind: kind.to_string(),
    };
    let mut gate = provider_output_truncation_log_gate()
        .lock()
        .expect("provider output truncation log gate lock should not be poisoned");
    let state = gate.entry(key).or_default();
    let should_log = state.last_original_bytes == 0
        || original_bytes < state.last_original_bytes
        || original_bytes.saturating_sub(state.last_original_bytes)
            >= PROVIDER_OUTPUT_TRUNCATION_LOG_DELTA_BYTES;
    if should_log {
        let suppressed_logs = state.suppressed_logs;
        state.last_original_bytes = original_bytes;
        state.suppressed_logs = 0;
        Some(suppressed_logs)
    } else {
        state.suppressed_logs = state.suppressed_logs.saturating_add(1);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_reply_policy_keeps_assistant_and_reasoning_bytes() {
        let bytes = "正文🙂".repeat(8192).into_bytes();
        for kind in [
            TerminalOutputKind::ProviderOutput,
            TerminalOutputKind::ProviderReasoning,
        ] {
            assert_eq!(bounded_terminal_output_bytes(&kind, &bytes), bytes);
        }
    }

    #[test]
    fn long_reply_tool_prefix_marker_counts_every_dropped_byte() {
        for original in [1000, 10_000, 100_000] {
            let text = format!("{}last sentence", "正文🙂".repeat(original / 10));
            let bounded = bounded_text_string(text.as_bytes(), 128, text.len());
            assert!(bounded.len() <= 128);
            let (kept, marker) = bounded
                .split_once("\n\n[chariox: output truncated, omitted ")
                .unwrap();
            assert!(text.starts_with(kept));
            assert!(!kept.is_empty());
            let omitted: usize = marker.strip_suffix(" bytes]\n").unwrap().parse().unwrap();
            assert_eq!(omitted, text.len() - kept.len());
        }
    }

    #[test]
    fn long_reply_tool_tail_marker_counts_every_dropped_byte() {
        for original in [1000, 10_000, 100_000] {
            let text = format!("{}last sentence", "正文🙂".repeat(original / 10));
            let bounded = bounded_text_tail_string(text.as_bytes(), 128, text.len());
            assert!(bounded.len() <= 128);
            let (marker, kept) = bounded.split_once(" leading bytes]\n\n").unwrap();
            assert!(text.ends_with(kept));
            assert!(kept.ends_with("last sentence"));
            let omitted: usize = marker
                .strip_prefix("[chariox: output truncated, omitted ")
                .unwrap()
                .parse()
                .unwrap();
            assert_eq!(omitted, text.len() - kept.len());
        }
    }

    #[test]
    fn bounded_terminal_output_truncates_plain_output_with_marker() {
        let bytes = vec![b'x'; MAX_PROVIDER_OUTPUT_RECORD_BYTES + 1024];

        let bounded = bounded_terminal_output_bytes(&TerminalOutputKind::ProviderTool, &bytes);

        assert!(bounded.len() <= MAX_PROVIDER_OUTPUT_RECORD_BYTES);
        let text = String::from_utf8(bounded).expect("bounded output should remain utf8");
        assert!(text.contains("[chariox: output truncated"));
    }

    #[test]
    fn bounded_terminal_output_preserves_provider_tool_json() {
        let payload = serde_json::json!({
            "id": "call-1",
            "tool": "shell",
            "status": "running",
            "output": "x".repeat(MAX_PROVIDER_OUTPUT_RECORD_BYTES + 1024),
        });
        let bytes = serde_json::to_vec(&payload).expect("payload should encode");

        let bounded = bounded_terminal_output_bytes(&TerminalOutputKind::ProviderTool, &bytes);

        assert!(bounded.len() <= MAX_PROVIDER_OUTPUT_RECORD_BYTES);
        let value: Value =
            serde_json::from_slice(&bounded).expect("bounded tool should remain json");
        assert_eq!(value.get("id").and_then(Value::as_str), Some("call-1"));
        assert_eq!(
            value.get("chariox_truncated").and_then(Value::as_bool),
            Some(true)
        );
    }

    // A completed file write carries the whole page in its input (17 KB seen live) and used to
    // be replaced by "payload omitted", so its row had no path and no content to show.
    #[test]
    fn oversized_file_write_keeps_its_path_and_the_start_of_its_content() {
        let page = format!("<!doctype html>\n{}", "<p>row</p>\n".repeat(1500));
        let payload = serde_json::json!({
            "id": "exec-1",
            "tool": "chariox.write_artifact",
            "status": "completed",
            "title": "chariox",
            "input": {"content_text": page, "domain": "text", "path": "monthly_active_users.html"},
            // workspace live sync reports the whole change again in its result: a second large string
            "output": serde_json::json!({"changes": [{"path": "monthly_active_users.html", "kind": "add", "diff": page}]}).to_string(),
        });
        let bytes = serde_json::to_vec(&payload).expect("payload should encode");
        assert!(bytes.len() > MAX_PROVIDER_OUTPUT_RECORD_BYTES);

        let bounded = bounded_terminal_output_bytes(&TerminalOutputKind::ProviderTool, &bytes);

        assert!(bounded.len() <= MAX_PROVIDER_OUTPUT_RECORD_BYTES);
        let value: Value = serde_json::from_slice(&bounded).expect("bounded tool is json");
        assert_eq!(value["tool"], "chariox.write_artifact");
        assert_eq!(value["status"], "completed");
        assert_eq!(value["input"]["path"], "monthly_active_users.html");
        let kept = value["input"]["content_text"]
            .as_str()
            .expect("content kept");
        assert!(kept.starts_with("<!doctype html>\n<p>row</p>"));
        assert_eq!(value["chariox_truncated"], true);
    }

    fn data_url(bytes: usize) -> String {
        format!("data:image/png;base64,{}", "A".repeat(bytes))
    }

    #[test]
    fn bounded_provider_tool_keeps_whole_images_past_the_record_and_string_caps() {
        let image = data_url(64 * 1024);
        let payload = serde_json::json!({
            "id": "call-1",
            "status": "completed",
            "output": "x".repeat(MAX_PROVIDER_OUTPUT_RECORD_BYTES * 2),
            "images": [image, image],
        });
        let bytes = serde_json::to_vec(&payload).expect("payload should encode");

        let bounded = bounded_terminal_output_bytes(&TerminalOutputKind::ProviderTool, &bytes);

        let value: Value = serde_json::from_slice(&bounded).expect("bounded tool is json");
        assert_eq!(value["images"], payload["images"]);
        assert!(value.get("images_omitted").is_none());
        assert_eq!(value["chariox_truncated"], true);
        assert!(value["output"].as_str().unwrap().len() <= MAX_PROVIDER_TOOL_STRING_BYTES);
    }

    #[test]
    fn bounded_provider_tool_drops_whole_images_past_the_image_budget_and_counts_them() {
        let image = data_url(1024 * 1024);
        let payload = serde_json::json!({
            "id": "call-1",
            "status": "completed",
            "images_omitted": 1,
            "images": [image, image, image],
        });
        let bytes = serde_json::to_vec(&payload).expect("payload should encode");

        let bounded = bounded_terminal_output_bytes(&TerminalOutputKind::ProviderTool, &bytes);

        let value: Value = serde_json::from_slice(&bounded).expect("bounded tool is json");
        assert_eq!(value["images"], serde_json::json!([image, image]));
        assert_eq!(value["images_omitted"], 2);
    }

    #[test]
    fn provider_tool_images_do_not_make_a_live_payload_a_suppressed_running_record() {
        let _guard = provider_tool_delta_test_lock()
            .lock()
            .expect("provider tool delta test lock should not be poisoned");
        reset_provider_tool_delta_gate_for_tests();
        let image = data_url(500 * 1024);
        let payload = serde_json::json!({
            "id": "call-big",
            "status": "completed",
            "output": "caption",
            "images": [image, image],
        });
        assert!(payload.to_string().len() > PROVIDER_TOOL_LARGE_PAYLOAD_BYTES);

        let delta = terminal_output_delta_bytes(
            "session-images",
            "run-images",
            None,
            &TerminalOutputKind::ProviderTool,
            &Some("call-big".to_string()),
            payload.to_string().as_bytes(),
        );

        let value: Value = serde_json::from_slice(&delta).expect("delta is json");
        assert_eq!(value["status"], "completed");
        assert_eq!(value["images"], payload["images"]);
    }

    #[test]
    fn provider_tool_output_preserves_cumulative_snapshots() {
        let _guard = provider_tool_delta_test_lock()
            .lock()
            .expect("provider tool delta test lock should not be poisoned");
        reset_provider_tool_delta_gate_for_tests();
        let first = serde_json::json!({
            "id": "call-1",
            "tool": "shell",
            "status": "running",
            "output": "hello ",
        });
        let second = serde_json::json!({
            "id": "call-1",
            "tool": "shell",
            "status": "running",
            "output": "hello world",
        });

        let first = terminal_output_delta_bytes(
            "session-delta",
            "provider-run-1",
            Some("agent-1"),
            &TerminalOutputKind::ProviderTool,
            &Some("call-1".to_string()),
            first.to_string().as_bytes(),
        );
        let second = terminal_output_delta_bytes(
            "session-delta",
            "provider-run-1",
            Some("agent-1"),
            &TerminalOutputKind::ProviderTool,
            &Some("call-1".to_string()),
            second.to_string().as_bytes(),
        );

        let first: Value = serde_json::from_slice(&first).expect("first delta should be json");
        let second: Value = serde_json::from_slice(&second).expect("second delta should be json");
        assert_eq!(first.get("output").and_then(Value::as_str), Some("hello "));
        assert_eq!(
            second.get("output").and_then(Value::as_str),
            Some("hello world")
        );
        assert_eq!(second.get("chariox_delta").and_then(Value::as_bool), None);
    }

    // MP-08 / MP-10: reviewer #985 finding 1, exercise both streaming and
    // the final record-size guard rather than just the intermediate JSON.
    #[test]
    fn panes_stream_review_large_append_keeps_latest_output() {
        let _guard = provider_tool_delta_test_lock().lock().unwrap();
        reset_provider_tool_delta_gate_for_tests();
        let mut output = "initial\n".repeat(2_000);
        for marker in ["latest-one", "latest-two", "latest-three"] {
            output.push_str(marker);
            output.push('\n');
            let bytes =
                serde_json::json!({"id":"review-large", "status":"running", "output":output})
                    .to_string();
            let streamed = terminal_output_delta_bytes(
                "review-session",
                "review-run",
                None,
                &TerminalOutputKind::ProviderTool,
                &Some("review-large".into()),
                bytes.as_bytes(),
            );
            let bounded =
                bounded_terminal_output_bytes(&TerminalOutputKind::ProviderTool, &streamed);
            assert!(bounded.len() <= MAX_PROVIDER_OUTPUT_RECORD_BYTES);
            let value: Value = serde_json::from_slice(&bounded).unwrap();
            assert!(
                value["output"].as_str().unwrap().contains(marker),
                "newest streaming output must survive both caps"
            );
        }
    }

    #[test]
    fn provider_tool_output_emits_same_length_metadata_changes() {
        let _guard = provider_tool_delta_test_lock()
            .lock()
            .expect("provider tool delta test lock should not be poisoned");
        reset_provider_tool_delta_gate_for_tests();
        let running = serde_json::json!({
            "id": "call-1",
            "status": "running",
            "output": "hello",
        });
        let completed = serde_json::json!({
            "id": "call-1",
            "status": "completed",
            "output": "hello",
        });

        let _ = terminal_output_delta_bytes(
            "session-metadata",
            "provider-run-1",
            Some("agent-1"),
            &TerminalOutputKind::ProviderTool,
            &Some("call-1".to_string()),
            running.to_string().as_bytes(),
        );
        let completed = terminal_output_delta_bytes(
            "session-metadata",
            "provider-run-1",
            Some("agent-1"),
            &TerminalOutputKind::ProviderTool,
            &Some("call-1".to_string()),
            completed.to_string().as_bytes(),
        );

        let completed: Value =
            serde_json::from_slice(&completed).expect("metadata update should be json");
        assert_eq!(
            completed.get("status").and_then(Value::as_str),
            Some("completed")
        );
        assert_eq!(
            completed.get("output").and_then(Value::as_str),
            Some("hello")
        );
    }

    #[test]
    fn provider_tool_output_caps_replacement_tail() {
        let _guard = provider_tool_delta_test_lock()
            .lock()
            .expect("provider tool delta test lock should not be poisoned");
        reset_provider_tool_delta_gate_for_tests();
        let first = serde_json::json!({
            "id": "call-1",
            "status": "running",
            "output": "first output",
        });
        let replacement = serde_json::json!({
            "id": "call-1",
            "status": "running",
            "output": "x".repeat(MAX_PROVIDER_TOOL_STRING_BYTES + 1024),
        });

        let _ = terminal_output_delta_bytes(
            "session-replacement",
            "provider-run-1",
            Some("agent-1"),
            &TerminalOutputKind::ProviderTool,
            &Some("call-1".to_string()),
            first.to_string().as_bytes(),
        );
        let replacement = terminal_output_delta_bytes(
            "session-replacement",
            "provider-run-1",
            Some("agent-1"),
            &TerminalOutputKind::ProviderTool,
            &Some("call-1".to_string()),
            replacement.to_string().as_bytes(),
        );

        let replacement: Value =
            serde_json::from_slice(&replacement).expect("replacement should be json");
        let output = replacement
            .get("output")
            .and_then(Value::as_str)
            .expect("replacement should include capped output");
        assert!(output.len() <= MAX_PROVIDER_TOOL_STRING_BYTES);
        assert_eq!(
            replacement
                .get("chariox_output_replaced")
                .and_then(Value::as_bool),
            Some(true)
        );
    }

    #[test]
    fn provider_tool_output_suppresses_repeated_large_cumulative_payloads() {
        let _guard = provider_tool_delta_test_lock()
            .lock()
            .expect("provider tool delta test lock should not be poisoned");
        reset_provider_tool_delta_gate_for_tests();
        let first = vec![b'a'; PROVIDER_TOOL_LARGE_PAYLOAD_BYTES + 1];
        let second = vec![b'a'; PROVIDER_TOOL_LARGE_PAYLOAD_BYTES + 128];
        let third =
            vec![
                b'a';
                PROVIDER_TOOL_LARGE_PAYLOAD_BYTES + PROVIDER_TOOL_LARGE_PAYLOAD_REPORT_BYTES + 129
            ];

        let first = terminal_output_delta_bytes(
            "session-large-delta",
            "provider-run-1",
            Some("agent-1"),
            &TerminalOutputKind::ProviderTool,
            &Some("call-large".to_string()),
            &first,
        );
        let second = terminal_output_delta_bytes(
            "session-large-delta",
            "provider-run-1",
            Some("agent-1"),
            &TerminalOutputKind::ProviderTool,
            &Some("call-large".to_string()),
            &second,
        );
        let third = terminal_output_delta_bytes(
            "session-large-delta",
            "provider-run-1",
            Some("agent-1"),
            &TerminalOutputKind::ProviderTool,
            &Some("call-large".to_string()),
            &third,
        );

        assert!(!first.is_empty());
        assert!(second.is_empty());
        assert!(!third.is_empty());
        let first: Value = serde_json::from_slice(&first).expect("first summary should be json");
        assert_eq!(first.get("id").and_then(Value::as_str), Some("call-large"));
        assert_eq!(
            first.get("chariox_truncated").and_then(Value::as_bool),
            Some(true)
        );
    }
}
