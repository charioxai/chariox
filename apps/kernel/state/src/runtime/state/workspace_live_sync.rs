//! Workspace live sync runtime-state entry points.
//!
//! This root handles read/write/apply-patch command arguments, workspace identity checks,
//! external-change notices, and delegates diff/patch/payload/remote details to submodules.

use super::*;

pub mod read_payload;
pub use read_payload::*;

pub mod remote_state;
pub use remote_state::*;
pub mod remote_patch;
pub use remote_patch::*;
pub mod remote_whole_file;
pub use remote_whole_file::*;
pub mod remote;
pub use remote::*;

pub struct WorkspaceLiveSyncChangeContext {
    pub path: PathBuf,
    pub before: Option<WorkspaceLiveSyncTextSnapshot>,
    pub after: Option<WorkspaceLiveSyncTextSnapshot>,
}

pub struct WorkspaceLiveSyncTextSnapshot {
    pub existed: bool,
    pub text: String,
}

pub mod patch_parser;
pub use patch_parser::*;
pub mod file_state;
pub use file_state::*;
pub mod edit_result;
pub use edit_result::*;
pub mod reservation;
pub use reservation::*;
pub mod args;
pub use args::*;
pub mod workspace_identity;
pub use workspace_identity::*;
pub mod patch_plan;
pub use patch_plan::*;
pub mod patch;
pub use patch::*;
pub mod whole_file;
pub use whole_file::*;

pub fn add_workspace_live_sync_change_payload(
    payload: &mut serde_json::Value,
    change: WorkspaceLiveSyncChangeContext,
) {
    if change.before.is_none() && change.after.is_none() {
        return;
    }
    let before = change.before.unwrap_or(WorkspaceLiveSyncTextSnapshot {
        existed: false,
        text: String::new(),
    });
    let after = change.after.unwrap_or(WorkspaceLiveSyncTextSnapshot {
        existed: false,
        text: String::new(),
    });
    let diff = workspace_live_sync_unified_diff(&change.path, &before, &after);
    payload["path"] = serde_json::Value::String(change.path.to_string_lossy().to_string());
    payload["change"] = serde_json::json!({
        "path": change.path.to_string_lossy(),
        "kind": if !before.existed {
            "add"
        } else if !after.existed {
            "delete"
        } else {
            "update"
        },
        "diff": diff.text,
        "diff_truncated": diff.truncated,
    });
}

pub fn add_workspace_live_sync_whole_file_change_payload(
    payload: &mut serde_json::Value,
    path: PathBuf,
    before: Option<crate::io::ArtifactContent>,
    after: Option<crate::io::ArtifactContent>,
) {
    if before.is_none() && after.is_none() {
        return;
    }
    let before_existed = before.is_some();
    let after_existed = after.is_some();
    if let (
        Some(crate::io::ArtifactContent::Text(before)),
        Some(crate::io::ArtifactContent::Text(after)),
    ) = (&before, &after)
    {
        add_workspace_live_sync_change_payload(
            payload,
            WorkspaceLiveSyncChangeContext {
                path,
                before: Some(WorkspaceLiveSyncTextSnapshot {
                    existed: true,
                    text: before.clone(),
                }),
                after: Some(WorkspaceLiveSyncTextSnapshot {
                    existed: true,
                    text: after.clone(),
                }),
            },
        );
        return;
    }
    let normalized_path = path.to_string_lossy().to_string();
    let before_bytes = before
        .as_ref()
        .map(artifact_content_byte_count)
        .unwrap_or(0);
    let after_bytes = after.as_ref().map(artifact_content_byte_count).unwrap_or(0);
    payload["path"] = serde_json::Value::String(normalized_path.clone());
    payload["change"] = serde_json::json!({
        "path": normalized_path,
        "kind": if !before_existed {
            "add"
        } else if !after_existed {
            "delete"
        } else {
            "update"
        },
        "binary": true,
        "before_byte_count": before_bytes,
        "after_byte_count": after_bytes,
        "diff": "Binary files differ",
        "diff_truncated": false,
    });
}

pub mod diff;
pub use diff::workspace_live_sync_text_for_diff;
use diff::{
    artifact_content_byte_count, workspace_live_sync_diff_workspace_path,
    workspace_live_sync_unified_diff,
};

pub mod payload;
pub use payload::workspace_live_sync_daemon_error;
use payload::{
    workspace_live_sync_domain_name, workspace_live_sync_error_payload,
    workspace_live_sync_warning_payload,
};
