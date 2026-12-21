//! The `archived-rooms` room command (Row 1144): the person's Archived Rooms list and restore,
//! found through chariox.commands.docs/search and run with chariox.room.run_command through the
//! service command executor, never listed as a tool.

pub(crate) const ARCHIVED_ROOMS: &str = "archived-rooms";

/// `archived-rooms <action>`: one argument shape per action, so a field of another action is
/// refused instead of ignored.
#[derive(serde::Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ArchivedRoomsArgs {
    List {
        #[serde(default)]
        machine: Option<String>,
        #[serde(default)]
        limit: Option<usize>,
        #[serde(default)]
        offset: Option<usize>,
    },
    Restore {
        session_id: String,
        #[serde(default)]
        machine: Option<String>,
    },
}
