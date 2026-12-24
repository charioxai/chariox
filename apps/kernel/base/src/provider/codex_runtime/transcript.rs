//! Codex transcript projection for text, tool items, and provider tool chunks.

mod item;
mod output_window;
mod text;
mod tool_state;
mod tool_update;

pub use item::{
    codex_item_id, codex_item_status_is_terminal, is_codex_tool_item, normalize_codex_item_type,
};
pub use text::{
    append_text_delta, sync_completed_text_item, text_from_content_value, CodexTextTranscriptState,
};
pub use tool_state::{
    append_legacy_tool_output_delta, append_tool_output_delta, append_tool_progress,
    codex_exec_command_item, decode_codex_output_delta_chunk, is_running_background_command,
    mark_background_command, mark_running_commands_background, sync_tool_item_with_manifest,
    CodexItemLifecycle, CodexToolTranscriptState,
};
#[cfg(any(test, feature = "test-support"))]
pub use tool_update::render_codex_tool_transcript_update;
