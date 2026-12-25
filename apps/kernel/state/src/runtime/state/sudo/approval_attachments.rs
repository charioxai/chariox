//! MP-08 / MP-10 / MP-11: the attachments of a sudo prompt reach the elevated
//! turn, so the approval popup lists them: what the owner approves is what runs.
use crate::session::PromptAttachment;

pub const MAX_LISTED: usize = 8;
pub const QUOTE_PREVIEW_CHARS: usize = 160;
pub const COMMENT_PREVIEW_CHARS: usize = 600;

pub fn printable(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(*c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .collect()
}

pub fn preview(text: &str, limit: usize) -> String {
    let text = printable(text);
    match text.char_indices().nth(limit) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text,
    }
}

pub fn name(attachment: &PromptAttachment) -> String {
    printable(attachment.filename().unwrap_or("unnamed"))
}

/// What the popup message adds for the prompt's attachments: one entry per
/// attachment, a note as a short preview of the selected text and its comment.
/// Empty when there are none.
pub fn approval_text(attachments: &[PromptAttachment]) -> String {
    if attachments.is_empty() {
        return String::new();
    }
    let mut text = format!("\n\nAttachments ({}):", attachments.len());
    for attachment in attachments.iter().take(MAX_LISTED) {
        let name = name(attachment);
        match crate::prompt_notes::quote_and_comment(attachment) {
            Some((quote, comment)) => {
                text.push_str(&format!(
                    "\n- note {name}\n  Selected text: {}",
                    preview(&quote, QUOTE_PREVIEW_CHARS)
                ));
                if !comment.trim().is_empty() {
                    text.push_str(&format!(
                        "\n  Comment: {}",
                        preview(&comment, COMMENT_PREVIEW_CHARS)
                    ));
                }
            }
            None => text.push_str(&format!("\n- {name} ({})", printable(attachment.mime()))),
        }
    }
    if attachments.len() > MAX_LISTED {
        text.push_str(&format!("\n- and {} more", attachments.len() - MAX_LISTED));
    }
    text
}

/// The complete notes for the scrollable details, which clients show under
/// the requested task: the owner can read everything the agent is told.
pub fn details_text(attachments: &[PromptAttachment]) -> String {
    let multiline = |text: &str| -> String {
        text.chars()
            .filter(|c| {
                (!c.is_control() || *c == '\n')
                    && !matches!(*c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
            .collect()
    };
    attachments
        .iter()
        .filter_map(|attachment| {
            let (quote, comment) = crate::prompt_notes::quote_and_comment(attachment)?;
            let mut note = format!(
                "\n\nNote {}\nSelected text: {}",
                name(attachment),
                multiline(&quote)
            );
            if !comment.trim().is_empty() {
                note.push_str(&format!("\nComment: {}", multiline(&comment)));
            }
            Some(note)
        })
        .collect()
}
