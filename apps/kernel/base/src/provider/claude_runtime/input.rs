use std::path::Path;

use serde_json::{json, Value};

use crate::provider::prompt_attachments::{
    format_file_attachment_with_inline_text, is_picture_attachment, InlineTextBudget,
};
use crate::session::PromptAttachment;

pub fn claude_user_content(
    prompt: &str,
    attachments: &[PromptAttachment],
    attachment_root: Option<&Path>,
) -> Vec<Value> {
    let mut content = Vec::new();
    if !prompt.trim().is_empty() {
        content.push(json!({ "type": "text", "text": prompt }));
    }
    let mut budget = InlineTextBudget::new(attachment_root);
    for attachment in attachments {
        content.extend(claude_attachment_content(attachment, &mut budget));
    }
    if content.is_empty() {
        content.push(json!({ "type": "text", "text": "" }));
    }
    content
}

fn claude_attachment_content(
    attachment: &PromptAttachment,
    budget: &mut InlineTextBudget<'_>,
) -> Vec<Value> {
    if is_picture_attachment(attachment) {
        if let Some(data) = attachment.contents_base64() {
            return vec![json!({
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": attachment.mime(),
                    "data": data,
                }
            })];
        }
    }
    let inline_text = budget.take_text(attachment);
    vec![json!({
        "type": "text",
        "text": format_file_attachment_with_inline_text(attachment, inline_text.as_deref()),
    })]
}
