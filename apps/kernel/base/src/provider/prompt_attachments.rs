//! Shared prompt-attachment policy across all four providers (OpenCode, Claude, Codex,
//! Antigravity) and context handoff.
//!
//! Pictures (`image/*`, plus `audio/*` where a provider carries audio natively) stay native media
//! inputs. Every other file goes only as a single sanitized metadata line naming its filename,
//! MIME kind, byte size when known, and path on the machine, so the agent reads what it needs
//! with its own tools instead of pouring large files into the prompt body.

use std::path::{Path, PathBuf};

use crate::session::PromptAttachment;

/// Relative folder under `$HOME` where browser large-file uploads (Row 3036) are stored.
pub const PROMPT_UPLOAD_CACHE_RELATIVE_DIR: &str = ".cache/chariox-prompt-attachments";

pub fn is_picture_attachment(attachment: &PromptAttachment) -> bool {
    is_picture_mime(attachment.mime())
}

pub fn is_picture_mime(mime: &str) -> bool {
    mime.trim().to_ascii_lowercase().starts_with("image/")
}

pub fn is_audio_attachment(attachment: &PromptAttachment) -> bool {
    attachment
        .mime()
        .trim()
        .to_ascii_lowercase()
        .starts_with("audio/")
}

/// Resolves an attachment URL (`file://...`, `file://localhost/...`, or absolute `/...`)
/// into a local filesystem path, percent-decoding `%XX` sequences.
pub fn resolve_local_attachment_path(url: &str) -> Option<String> {
    if url.starts_with('/') {
        return Some(url.to_string());
    }
    let stripped = url
        .strip_prefix("file://localhost")
        .or_else(|| url.strip_prefix("file://"))?;
    if !stripped.starts_with('/') {
        return None;
    }
    Some(percent_decode_path(stripped))
}

/// Folder under `home` holding uploaded prompt attachments (Row 3036).
pub fn prompt_upload_cache_root_for_home(home: &Path) -> PathBuf {
    home.join(PROMPT_UPLOAD_CACHE_RELATIVE_DIR)
}

/// Folder under `$HOME` holding uploaded prompt attachments (Row 3036), when `$HOME` is set.
pub fn prompt_upload_cache_root() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(|home| prompt_upload_cache_root_for_home(Path::new(&home)))
}

/// The single shared formatter for every non-picture file attachment across all providers.
/// Produces one guaranteed single line carrying name, kind, size (when known), and path.
pub fn format_file_attachment_reference(attachment: &PromptAttachment) -> String {
    let local_path = resolve_local_attachment_path(attachment.url());
    let size_bytes = local_path
        .as_deref()
        .and_then(|path| std::fs::metadata(path).ok())
        .filter(|metadata| metadata.is_file())
        .map(|metadata| metadata.len())
        .or_else(|| attachment.contents_base64().and_then(decoded_base64_len));
    let location = local_path.as_deref().unwrap_or(attachment.url());
    format_file_attachment_reference_parts(
        attachment.filename(),
        attachment.mime(),
        size_bytes,
        location,
    )
}

/// Formats one non-picture attachment reference from raw metadata fields (also used by
/// context handoff when rebuilding a conversation from Chariox durable history).
pub fn format_file_attachment_reference_parts(
    filename: Option<&str>,
    mime: &str,
    size_bytes: Option<u64>,
    location: &str,
) -> String {
    let location = sanitize_single_line_location(location);
    let fallback_name = Path::new(&location)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or("attachment");
    let raw_name = filename
        .map(sanitize_single_line_label)
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| sanitize_single_line_label(fallback_name));
    let name = if raw_name.is_empty() {
        "attachment".to_string()
    } else {
        raw_name
    };
    let raw_mime = sanitize_single_line_label(mime);
    let kind = if raw_mime.is_empty() {
        "application/octet-stream".to_string()
    } else {
        raw_mime
    };
    match size_bytes {
        Some(bytes) => format!("Attachment: {name} ({kind}, {bytes} bytes) at {location}"),
        None => format!("Attachment: {name} ({kind}) at {location}"),
    }
}

/// Appends formatted single-line references for every non-picture attachment to `prompt`.
pub fn append_file_attachment_references(prompt: &str, attachments: &[PromptAttachment]) -> String {
    let notes = attachments
        .iter()
        .filter(|attachment| !is_picture_attachment(attachment))
        .map(format_file_attachment_reference)
        .collect::<Vec<_>>();
    if notes.is_empty() {
        return prompt.to_string();
    }
    let block = notes.join("\n");
    if prompt.trim().is_empty() {
        block
    } else {
        format!("{prompt}\n\n{block}")
    }
}

fn is_forbidden_line_or_bidi_char(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{0085}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        )
}

fn sanitize_single_line_label(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut last_was_space = true;
    for ch in value.chars() {
        if is_forbidden_line_or_bidi_char(ch) || ch.is_whitespace() {
            if !last_was_space {
                out.push(' ');
                last_was_space = true;
            }
        } else {
            out.push(ch);
            last_was_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn sanitize_single_line_location(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if is_forbidden_line_or_bidi_char(ch) {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out.trim().to_string()
}

fn decoded_base64_len(encoded: &str) -> Option<u64> {
    let trimmed = encoded.trim();
    if trimmed.is_empty() {
        return Some(0);
    }
    let mut non_ws = 0usize;
    let mut padding = 0usize;
    for byte in trimmed.bytes() {
        if byte.is_ascii_whitespace() {
            continue;
        }
        non_ws += 1;
        if byte == b'=' {
            padding += 1;
        }
    }
    if non_ws == 0 || !non_ws.is_multiple_of(4) || padding > 2 {
        return None;
    }
    Some(((non_ws / 4) * 3).saturating_sub(padding) as u64)
}

fn percent_decode_path(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hi = decode_hex_nibble(bytes[index + 1]);
            let lo = decode_hex_nibble(bytes[index + 2]);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                decoded.push((hi << 4) | lo);
                index += 3;
                continue;
            }
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    String::from_utf8(decoded).unwrap_or_else(|_| value.to_string())
}

fn decode_hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}
