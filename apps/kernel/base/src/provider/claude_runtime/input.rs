use serde_json::{json, Value};

use crate::provider::prompt_attachments::{
    format_file_attachment_reference, is_picture_attachment,
};
use crate::session::PromptAttachment;

pub fn claude_user_content(prompt: &str, attachments: &[PromptAttachment]) -> Vec<Value> {
    let mut content = Vec::new();
    if !prompt.trim().is_empty() {
        content.push(json!({ "type": "text", "text": prompt }));
    }
    for attachment in attachments {
        content.extend(claude_attachment_content(attachment));
    }
    if content.is_empty() {
        content.push(json!({ "type": "text", "text": "" }));
    }
    content
}

fn claude_attachment_content(attachment: &PromptAttachment) -> Vec<Value> {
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
    vec![json!({
        "type": "text",
        "text": format_file_attachment_reference(attachment),
    })]
}
