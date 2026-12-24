pub const WORKSPACE_LIVE_SYNC_INSTRUCTIONS_SOURCE_PATH: &str =
    "apps/kernel/src/provider/workspace_live_sync_instructions.md";

pub const NATIVE_TUI_HIDDEN_INSTRUCTIONS_START: &str =
    "<<<CHARIOX_NATIVE_TUI_HIDDEN_INSTRUCTIONS>>>";
pub const NATIVE_TUI_HIDDEN_INSTRUCTIONS_END: &str =
    "<<<END_CHARIOX_NATIVE_TUI_HIDDEN_INSTRUCTIONS>>>";

pub fn native_tui_hidden_instructions_block(instructions: &str) -> String {
    format!(
        "{NATIVE_TUI_HIDDEN_INSTRUCTIONS_START}\n{}\n{NATIVE_TUI_HIDDEN_INSTRUCTIONS_END}",
        instructions.trim()
    )
}
