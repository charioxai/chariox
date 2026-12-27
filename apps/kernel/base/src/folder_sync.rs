//! Generic plain-folder synchronization between an owner's paired machines.
//!
//! Plain files stay plain files on disk (visible in Files, to agents, and to Apps with folder
//! grants). Sync metadata and per-path SHA-256 baselines live strictly outside the synced folder
//! under `$CHARIOX_HOME/state/folder-sync/`. All peer traffic rides the existing encrypted
//! same-owner `relay_peer` channel (zero Cloud traffic).
mod reconcile;
mod scan;
mod state;
mod worker;

#[cfg(test)]
mod tests;

pub use state::{validate_sync_root, FolderSyncPeerRecord, FolderSyncRecord};
pub use worker::{FolderSyncPeerBridge, FolderSyncService, PeerFuture};

pub const FOLDER_SYNC_PEER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// The manifest and notify requests use the same definitive refusal.
pub fn not_enrolled_reason(sync_id: &str) -> String {
    format!("peer is not enrolled in synced folder `{sync_id}`")
}
