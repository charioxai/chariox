//! Codex provider input assembly and local attachment URL handling.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::session::PromptAttachment;

/// Largest text attachment sent inside the prompt. A larger one stays a file
/// the agent opens at the path its note names, so one upload cannot fill the
/// model's context.
const PROMPT_TEXT_ATTACHMENT_BYTES: u64 = 64 * 1024;

/// `attachment_root` is the directory the kernel wrote this agent's inline
/// prompt attachments to. Codex has no file input item, so the text of a
/// textual attachment stored there travels in the prompt itself.
pub(super) fn codex_input(
    prompt: &str,
    attachments: &[PromptAttachment],
    attachment_root: Option<&Path>,
) -> Vec<Value> {
    let mut input = Vec::new();
    if !prompt.trim().is_empty() {
        input.push(json!({
            "type": "text",
            "text": prompt,
        }));
    }

    let mut attachment_notes = Vec::new();
    for attachment in attachments {
        if attachment.mime().starts_with("image/") {
            if let Some(local_path) = resolve_local_attachment_path(attachment.url()) {
                input.push(json!({
                    "type": "localImage",
                    "path": local_path,
                }));
            } else {
                input.push(json!({
                    "type": "image",
                    "url": attachment.url(),
                }));
            }
            continue;
        }
        let label = attachment
            .filename()
            .map(str::to_string)
            .unwrap_or_else(|| attachment.url().to_string());
        let note = format!(
            "Attachment: {label} ({}) at {}",
            attachment.mime(),
            attachment.url()
        );
        attachment_notes.push(match attachment_text(attachment, attachment_root) {
            Some(text) => format!("{note}\n\n{text}"),
            None => note,
        });
    }

    if !attachment_notes.is_empty() {
        input.push(json!({
            "type": "text",
            "text": attachment_notes.join("\n\n"),
        }));
    }

    input
}

fn attachment_text(
    attachment: &PromptAttachment,
    attachment_root: Option<&Path>,
) -> Option<String> {
    if !attachment.is_textual() {
        return None;
    }
    if attachment.contents_base64().is_some() {
        return attachment.text_contents();
    }
    // Only a file the kernel itself materialized for this agent is read: any
    // other path stays a reference the provider opens inside its own sandbox.
    let root = attachment_root?.canonicalize().ok()?;
    let path = PathBuf::from(resolve_local_attachment_path(attachment.url())?)
        .canonicalize()
        .ok()?;
    if !path.starts_with(&root) {
        return None;
    }
    let metadata = std::fs::metadata(&path).ok()?;
    if !metadata.is_file() || metadata.len() > PROMPT_TEXT_ATTACHMENT_BYTES {
        return None;
    }
    String::from_utf8(std::fs::read(&path).ok()?).ok()
}

fn resolve_local_attachment_path(url: &str) -> Option<String> {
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
    String::from_utf8_lossy(&decoded).into_owned()
}

fn decode_hex_nibble(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::runtime::agent_actor::prompt_attachment_materialization::{
        inline_prompt_attachment_root, materialize_inline_prompt_attachments,
    };
    use crate::session::PromptAttachment;

    use super::{codex_input, resolve_local_attachment_path, PROMPT_TEXT_ATTACHMENT_BYTES};

    #[test]
    fn codex_input_treats_file_url_images_as_local_images() {
        let input = codex_input(
            "describe this image",
            &[PromptAttachment::new(
                "file:///tmp/capture%20one.png",
                "image/png",
                Some("capture one.png".to_string()),
            )],
            None,
        );

        assert_eq!(
            input,
            vec![
                json!({
                    "type": "text",
                    "text": "describe this image",
                }),
                json!({
                    "type": "localImage",
                    "path": "/tmp/capture one.png",
                }),
            ]
        );
    }

    fn materialized_text_attachment(
        session_id: &str,
        filename: &str,
        contents: &[u8],
    ) -> (PromptAttachment, std::path::PathBuf) {
        use base64::Engine as _;
        let materialized = materialize_inline_prompt_attachments(
            session_id,
            "agent",
            vec![PromptAttachment::new(
                "chariox-terminal://attachment/0",
                "text/plain",
                Some(filename.to_string()),
            )
            .with_contents_base64(base64::engine::general_purpose::STANDARD.encode(contents))],
        )
        .expect("inline attachment should materialize")
        .remove(0);
        (
            materialized,
            inline_prompt_attachment_root(session_id, "agent"),
        )
    }

    fn unique_session(label: &str) -> String {
        format!(
            "codex-input-{label}-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        )
    }

    fn session_cleanup(root: &std::path::Path) -> crate::test_support::TestTempPath {
        crate::test_support::TestTempPath::in_shared_directory(
            root.parent()
                .expect("attachment root should have a session parent")
                .to_path_buf(),
        )
    }

    #[test]
    fn codex_input_carries_the_text_of_a_materialized_text_attachment() {
        let (attachment, root) = materialized_text_attachment(
            &unique_session("text"),
            "token.txt",
            b"Conformance text attachment token: ATTACH_TXT_7\n",
        );
        let _cleanup = session_cleanup(&root);

        let input = codex_input(
            "read token.txt",
            std::slice::from_ref(&attachment),
            Some(&root),
        );

        assert_eq!(
            input,
            vec![
                json!({ "type": "text", "text": "read token.txt" }),
                json!({
                    "type": "text",
                    "text": format!(
                        "Attachment: token.txt (text/plain) at {}\n\nConformance text attachment token: ATTACH_TXT_7\n",
                        attachment.url()
                    ),
                }),
            ]
        );
    }

    #[test]
    fn codex_input_keeps_a_reference_for_text_it_must_not_inline() {
        let session = unique_session("bounds");
        let (large, root) = materialized_text_attachment(
            &session,
            "large.log",
            &vec![b'a'; PROMPT_TEXT_ATTACHMENT_BYTES as usize + 1],
        );
        let _cleanup = session_cleanup(&root);
        let (binary, _) = materialized_text_attachment(&session, "binary.txt", &[0xff, 0xfe, 0x00]);
        let (other_agent, other_root) =
            materialized_text_attachment(&unique_session("other"), "other.txt", b"other agent");
        let _other_cleanup = session_cleanup(&other_root);
        let other_path = other_agent
            .url()
            .strip_prefix("file://")
            .expect("materialized attachment should use a file URL");
        let escaping = PromptAttachment::new(
            format!(
                "file://{}/../..{}",
                root.display(),
                other_path
                    .strip_prefix(
                        root.parent()
                            .and_then(std::path::Path::parent)
                            .and_then(std::path::Path::to_str)
                            .expect("shared attachment directory"),
                    )
                    .expect("both sessions share the attachment directory")
            ),
            "text/plain",
            Some("escaping.txt".to_string()),
        );
        assert!(
            std::path::Path::new(escaping.url().strip_prefix("file://").unwrap()).is_file(),
            "the escaping path must name a real file outside the agent's directory"
        );

        for attachment in [large, binary, other_agent, escaping] {
            let input = codex_input("", std::slice::from_ref(&attachment), Some(&root));
            assert_eq!(
                input,
                vec![json!({
                    "type": "text",
                    "text": format!(
                        "Attachment: {} (text/plain) at {}",
                        attachment.filename().expect("filename"),
                        attachment.url()
                    ),
                })]
            );
        }
    }

    #[test]
    fn codex_input_carries_inline_text_contents_and_separates_attachments() {
        use base64::Engine as _;
        let inline = PromptAttachment::new("chariox-cloud://artifact/a", "application/json", None)
            .with_contents_base64(base64::engine::general_purpose::STANDARD.encode("{\"a\":1}"));
        let reference = PromptAttachment::new(
            "https://example.com/report.pdf",
            "application/pdf",
            Some("report.pdf".to_string()),
        );

        assert_eq!(
            codex_input("", &[inline, reference], None),
            vec![json!({
                "type": "text",
                "text": "Attachment: chariox-cloud://artifact/a (application/json) at chariox-cloud://artifact/a\n\n{\"a\":1}\n\nAttachment: report.pdf (application/pdf) at https://example.com/report.pdf",
            })]
        );
    }

    #[test]
    fn resolve_local_attachment_path_accepts_file_urls_and_decodes_percent_escapes() {
        assert_eq!(
            resolve_local_attachment_path("file:///tmp/a%20b.png"),
            Some("/tmp/a b.png".to_string())
        );
        assert_eq!(
            resolve_local_attachment_path("file://localhost/tmp/a%20b.png"),
            Some("/tmp/a b.png".to_string())
        );
        assert_eq!(
            resolve_local_attachment_path("/tmp/a b.png"),
            Some("/tmp/a b.png".to_string())
        );
        assert_eq!(
            resolve_local_attachment_path("https://example.com/a.png"),
            None
        );
    }
}
