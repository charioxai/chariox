//! Codex provider input assembly and local attachment URL handling.

use serde_json::{json, Value};

use crate::provider::prompt_attachments::{
    format_file_attachment_reference, is_picture_attachment, resolve_local_attachment_path,
};
use crate::session::PromptAttachment;

/// Builds Codex turn input items: pictures remain `localImage`/`image` items, while every
/// non-picture file travels as a single sanitized place reference so the agent reads what it
/// needs with its own tools.
pub fn codex_input(prompt: &str, attachments: &[PromptAttachment]) -> Vec<Value> {
    let mut input = Vec::new();
    if !prompt.trim().is_empty() {
        input.push(json!({
            "type": "text",
            "text": prompt,
        }));
    }

    let mut attachment_notes = Vec::new();
    for attachment in attachments {
        if is_picture_attachment(attachment) {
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
        attachment_notes.push(format_file_attachment_reference(attachment));
    }

    if !attachment_notes.is_empty() {
        input.push(json!({
            "type": "text",
            "text": attachment_notes.join("\n"),
        }));
    }

    input
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::boundary_helpers::prompt_attachment_materialization::{
        inline_prompt_attachment_root, materialize_inline_prompt_attachments,
    };
    use crate::provider::prompt_attachments::resolve_local_attachment_path;
    use crate::session::PromptAttachment;

    use super::codex_input;

    #[test]
    fn codex_input_treats_file_url_images_as_local_images() {
        let input = codex_input(
            "describe this image",
            &[PromptAttachment::new(
                "file:///tmp/capture%20one.png",
                "image/png",
                Some("capture one.png".to_string()),
            )],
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
    fn codex_input_sends_materialized_text_attachment_as_place_only() {
        let payload = b"Conformance text attachment token: ATTACH_TXT_7\n";
        let (attachment, root) =
            materialized_text_attachment(&unique_session("text"), "token.txt", payload);
        let _cleanup = session_cleanup(&root);
        let expected_path =
            resolve_local_attachment_path(attachment.url()).expect("local attachment path");

        let input = codex_input("read token.txt", std::slice::from_ref(&attachment));

        assert_eq!(
            input,
            vec![
                json!({ "type": "text", "text": "read token.txt" }),
                json!({
                    "type": "text",
                    "text": format!(
                        "Attachment: token.txt (text/plain, {} bytes) at {expected_path}",
                        payload.len()
                    ),
                }),
            ]
        );
    }

    #[test]
    fn codex_input_sends_inline_and_remote_attachments_as_places_without_inlining_text() {
        use base64::Engine as _;
        let inline = PromptAttachment::new("chariox-cloud://artifact/a", "application/json", None)
            .with_contents_base64(base64::engine::general_purpose::STANDARD.encode("{\"a\":1}"));
        let reference = PromptAttachment::new(
            "https://example.com/report.pdf",
            "application/pdf",
            Some("report.pdf".to_string()),
        );

        assert_eq!(
            codex_input("", &[inline, reference]),
            vec![json!({
                "type": "text",
                "text": "Attachment: a (application/json, 7 bytes) at chariox-cloud://artifact/a\nAttachment: report.pdf (application/pdf) at https://example.com/report.pdf",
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
