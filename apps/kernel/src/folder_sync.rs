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

pub(crate) use state::{validate_sync_root, FolderSyncPeerRecord, FolderSyncRecord};
pub(crate) use worker::{FolderSyncPeerBridge, FolderSyncService, PeerFuture};
