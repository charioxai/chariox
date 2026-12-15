use super::*;

/// Protocol 1041: live state of a synced folder or one of its peer machines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderSyncState {
    #[default]
    Synced,
    Syncing,
    Offline,
    Conflict,
    Paused,
}

/// Protocol 1041: another machine of the owner that keeps a copy of this synced folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderSyncMachineTarget {
    /// The other machine's name (or kernel name/id); resolved to its machine name.
    pub machine: String,
    /// Absolute or `~/` folder path on that machine.
    pub path: String,
}

/// Protocol 1041: create a generic folder sync on this machine and enroll each listed peer machine
/// over the encrypted owner-kernel relay channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateFolderSyncRequest {
    /// Human-readable label for the synced folder; defaults to the folder name when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Absolute or `~/` path of the plain folder on this machine.
    pub path: String,
    /// Other machines of the owner that keep this folder.
    pub machines: Vec<FolderSyncMachineTarget>,
    /// Optional relative path / glob-prefix patterns to skip during sync.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignore_patterns: Vec<String>,
}

/// Protocol 1041: list every synced folder on this machine.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListFolderSyncsRequest {}

/// Protocol 1041: fetch current status for one synced folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetFolderSyncStatusRequest {
    pub sync_id: String,
}

/// Protocol 1041: pause or resume a synced folder on this machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetFolderSyncPausedRequest {
    pub sync_id: String,
    pub paused: bool,
}

/// Protocol 1041: stop syncing a folder on this machine without deleting any files on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveFolderSyncRequest {
    pub sync_id: String,
}

/// Protocol 1041: status of one peer machine participating in a synced folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderSyncPeerSummary {
    /// Human-readable machine name (never a raw kernel ID in UI/CLI text).
    pub machine: String,
    pub path: String,
    pub state: FolderSyncState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Protocol 1041: live status of a synced folder. `state == Conflict` holds automatically while
/// any conflict copy (`name (conflict, <machine>, <time>).ext`) exists in the folder, and clears
/// automatically once the person or agent removes/renames it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderSyncSummary {
    pub sync_id: String,
    pub name: String,
    pub path: String,
    pub state: FolderSyncState,
    pub paused: bool,
    /// Total machines participating in this synced folder (this machine plus peers).
    pub machine_count: u32,
    pub peers: Vec<FolderSyncPeerSummary>,
    /// Relative paths of conflict copy files currently present in the folder.
    #[serde(default)]
    pub conflicts: Vec<String>,
    pub pending_files: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_ms: Option<u64>,
}
