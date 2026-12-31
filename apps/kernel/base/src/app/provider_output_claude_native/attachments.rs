use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine;

use crate::error::DaemonError;
use crate::provider::prompt_attachments::{
    format_file_attachment_reference, is_picture_attachment, resolve_local_attachment_path,
    InlineTextBudget,
};
use crate::session::PromptAttachment;

const CLAUDE_ATTACHMENT_HEADER: &str =
    "The user included prompt attachments. Treat them as part of the current user request.";

pub fn join_claude_context(parts: impl IntoIterator<Item = String>) -> String {
    parts
        .into_iter()
        .map(|part| part.trim().to_string())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Formats Claude native/headless prompt attachments, inlining only whole UTF-8 textual files
/// that fit inside `max_section_bytes` (after the header and every path-only reference line) and
/// the shared 64 KB budget. Any file that does not fit stays a path-only reference.
pub fn format_claude_attachment_context(
    attachments: &[PromptAttachment],
    context_file: &str,
    attachment_root: Option<&Path>,
    max_section_bytes: usize,
) -> String {
    format_claude_attachment_context_scrubbed(
        attachments,
        context_file,
        attachment_root,
        max_section_bytes,
        &Ok,
    )
    .expect("infallible attachment formatter")
}

/// Like [`format_claude_attachment_context`], scrubbing each reference and candidate file body
/// before measuring whether the whole file fits within `max_section_bytes`.
pub(crate) fn format_claude_attachment_context_scrubbed(
    attachments: &[PromptAttachment],
    context_file: &str,
    attachment_root: Option<&Path>,
    max_section_bytes: usize,
    scrub: &dyn Fn(String) -> Result<String, DaemonError>,
) -> Result<String, DaemonError> {
    if attachments.is_empty() {
        return Ok(String::new());
    }
    let mut prepared = Vec::with_capacity(attachments.len());
    for (index, attachment) in attachments.iter().enumerate() {
        let resolved = match materialize_claude_attachment_path(attachment, index, context_file) {
            Some(path) => PromptAttachment::new(
                format!("file://{}", path.display()),
                attachment.mime().to_string(),
                attachment.filename().map(str::to_string),
            ),
            None => attachment.clone(),
        };
        let reference = scrub(format_file_attachment_reference(&resolved))?;
        prepared.push((attachment, reference));
    }
    let path_only_bytes = CLAUDE_ATTACHMENT_HEADER.len().saturating_add(
        prepared
            .iter()
            .map(|(_, reference)| 2usize.saturating_add(reference.trim().len()))
            .fold(0usize, usize::saturating_add),
    );
    let mut raw_budget = InlineTextBudget::new(attachment_root);
    let mut remaining_section = max_section_bytes.saturating_sub(path_only_bytes);
    let mut blocks = Vec::with_capacity(prepared.len());
    for (attachment, reference) in prepared {
        let mut probe = raw_budget.clone();
        let inlined = if remaining_section >= 2 {
            match probe.take_text(attachment) {
                Some(raw) => {
                    let clean = scrub(raw)?;
                    (clean.len().saturating_add(2) <= remaining_section).then_some(clean)
                }
                None => None,
            }
        } else {
            None
        };
        match inlined {
            Some(clean) => {
                raw_budget = probe;
                remaining_section = remaining_section.saturating_sub(clean.len().saturating_add(2));
                blocks.push(format!("{reference}\n\n{clean}"));
            }
            None => blocks.push(reference),
        }
    }
    Ok(join_claude_context(
        std::iter::once(CLAUDE_ATTACHMENT_HEADER.to_string()).chain(blocks),
    ))
}

pub fn format_claude_native_attachment_prompt_suffix(
    attachments: &[PromptAttachment],
    context_file: &str,
) -> String {
    attachments
        .iter()
        .enumerate()
        .filter(|(_, attachment)| is_picture_attachment(attachment))
        .filter_map(|(index, attachment)| {
            materialize_claude_attachment_path(attachment, index, context_file)
        })
        .map(|path| claude_attachment_mention(&path))
        .collect::<Vec<_>>()
        .join(" ")
}

fn materialize_claude_attachment_path(
    attachment: &PromptAttachment,
    index: usize,
    context_file: &str,
) -> Option<PathBuf> {
    if let Some(path) = local_attachment_path(attachment.url()) {
        return Some(path);
    }
    let contents_base64 = attachment.contents_base64()?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(contents_base64)
        .ok()?;
    let root = Path::new(context_file).with_file_name("attachments");
    fs::create_dir_all(&root).ok()?;
    let filename = safe_attachment_filename(attachment, index);
    let path = root.join(filename);
    fs::write(&path, bytes).ok()?;
    Some(path)
}

fn local_attachment_path(url: &str) -> Option<PathBuf> {
    resolve_local_attachment_path(url).map(PathBuf::from)
}

fn claude_attachment_mention(path: &Path) -> String {
    let value = path.display().to_string();
    if value
        .chars()
        .all(|ch| !ch.is_whitespace() && !matches!(ch, '"' | '\'' | '\\'))
    {
        format!("@{value}")
    } else {
        let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
        format!("@\"{escaped}\"")
    }
}

fn safe_attachment_filename(attachment: &PromptAttachment, index: usize) -> String {
    let fallback = format!(
        "attachment-{}{}",
        index + 1,
        extension_for_mime(attachment.mime())
    );
    let raw = attachment.filename().unwrap_or(&fallback);
    let sanitized = raw
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '_'
            }
        })
        .collect::<String>();
    let sanitized = sanitized.trim_matches('_');
    format!(
        "{}-{}",
        index + 1,
        if sanitized.is_empty() {
            fallback.as_str()
        } else {
            sanitized
        }
    )
}

fn extension_for_mime(mime: &str) -> &'static str {
    match mime {
        "image/png" => ".png",
        "image/jpeg" => ".jpg",
        "image/gif" => ".gif",
        "image/webp" => ".webp",
        "application/pdf" => ".pdf",
        "application/json" => ".json",
        _ if mime.starts_with("text/") => ".txt",
        _ => ".bin",
    }
}

pub fn extract_claude_native_prompt_attachments(
    prompt: &str,
    working_directory: Option<&Path>,
) -> Vec<PromptAttachment> {
    let mut attachments = Vec::new();
    for token in prompt
        .split_whitespace()
        .filter_map(|part| part.strip_prefix('@'))
    {
        let token = token
            .trim_matches('"')
            .trim_matches('\'')
            .trim_end_matches([',', '.', ';', ':', '!', '?', ')']);
        if token.is_empty() {
            continue;
        }
        let path = resolve_claude_attachment_path(token, working_directory);
        if !path.is_file() {
            continue;
        }
        let mime = mime_for_path(&path);
        attachments.push(PromptAttachment::new(
            format!("file://{}", path.display()),
            mime,
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned()),
        ));
    }
    attachments
}

fn resolve_claude_attachment_path(value: &str, working_directory: Option<&Path>) -> PathBuf {
    if let Some(path) = local_attachment_path(value) {
        return path;
    }
    if let Some(rest) = value.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    let path = PathBuf::from(value);
    if path.is_absolute() {
        path
    } else {
        working_directory
            .unwrap_or_else(|| Path::new("."))
            .join(path)
    }
}

fn mime_for_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "json" => "application/json",
        "md" => "text/markdown",
        "txt" | "log" => "text/plain",
        "csv" => "text/csv",
        "html" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "application/javascript",
        "ts" | "tsx" => "application/typescript",
        "xml" => "application/xml",
        "yaml" | "yml" => "application/yaml",
        _ => "application/octet-stream",
    }
}
