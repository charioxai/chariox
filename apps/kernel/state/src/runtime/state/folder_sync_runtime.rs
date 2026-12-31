//! Runtime wiring for generic plain-folder synchronization between paired kernels of one owner.
use std::collections::BTreeMap;
use std::sync::Arc;

use super::*;
use crate::folder_sync::{
    validate_sync_root, FolderSyncPeerBridge, FolderSyncPeerRecord, FolderSyncRecord, PeerFuture,
    FOLDER_SYNC_PEER_TIMEOUT,
};
use crate::local::{
    CreateFolderSyncRequest, FolderSyncState, FolderSyncSummary, GetFolderSyncStatusRequest,
    RemoveFolderSyncRequest, SetFolderSyncPausedRequest,
};
use crate::machine_files::{Machine, PeerFiles};
use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};

fn sync_refusal(message: impl Into<String>) -> DaemonError {
    DaemonError::MachineRequest {
        code: "folder_sync_refused".into(),
        message: message.into(),
    }
}

struct KernelFolderSyncBridge {
    runtime: KernelRuntimeState,
}

impl FolderSyncPeerBridge for KernelFolderSyncBridge {
    fn local_machine_name(&self) -> String {
        self.runtime.local_folder_sync_machine_name()
    }

    fn machine(&self) -> Machine {
        self.runtime.this_machine()
    }

    fn send_peer_request(
        &self,
        kernel_id: &str,
        _machine_name: &str,
        request: RelayPeerRequest,
    ) -> PeerFuture {
        let runtime = self.runtime.clone();
        let kernel_id = kernel_id.to_owned();
        Box::pin(async move {
            let owner = runtime
                .file_peer_owner()
                .map_err(super::machine_files_runtime::error_text)?;
            runtime
                .peer_send(&owner, &kernel_id, request, FOLDER_SYNC_PEER_TIMEOUT)
                .await
                .map_err(super::machine_files_runtime::error_text)
        })
    }

    fn peer_files(&self, kernel_id: &str, machine_name: &str) -> Result<PeerFiles, String> {
        self.runtime
            .peer_files(kernel_id, machine_name)
            .map_err(super::machine_files_runtime::error_text)
    }

    fn notify_change(&self) {
        self.runtime.kernel_resource_changes.notify();
    }
}

impl KernelRuntimeState {
    pub fn local_folder_sync_machine_name(&self) -> String {
        if let Ok(env_alias) = std::env::var("CHARIOX_MACHINE_ALIAS") {
            let trimmed = env_alias.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
        let config = self.owned.config_projection.snapshot();
        if let Some(name) = config
            .machine_name()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
        {
            return name;
        }
        "This machine".to_owned()
    }

    /// Attaches `$CHARIOX_HOME/state/folder-sync/` and starts watchers/reconcilers for every
    /// persisted synced folder on this kernel.
    pub fn attach_folder_syncs(&self) {
        let dir = crate::config::default_state_dir().join("folder-sync");
        let bridge = Arc::new(KernelFolderSyncBridge {
            runtime: self.clone(),
        });
        self.folder_syncs.attach(dir, bridge);
    }

    /// Creates a generic synced folder on this machine and enrolls every named peer machine over
    /// the encrypted same-owner `relay_peer` channel.
    pub async fn create_folder_sync(
        &self,
        request: CreateFolderSyncRequest,
    ) -> Result<FolderSyncSummary, DaemonError> {
        if request.machines.is_empty() {
            return Err(sync_refusal(
                "choose at least one other machine to sync this folder with",
            ));
        }

        let machine = self.this_machine();
        let canonical_local =
            validate_sync_root(&request.path, machine.guard(), true).map_err(sync_refusal)?;
        self.folder_syncs
            .check_no_overlap(&canonical_local, None)
            .map_err(sync_refusal)?;
        let local_path_str = canonical_local.to_string_lossy().into_owned();
        let name = request
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                canonical_local
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Synced folder")
                    .to_owned()
            });

        let sync_id = format!("fsync-{}", uuid::Uuid::new_v4().simple());
        let local_kernel_id = self.owned.config_projection.snapshot().daemon_id.clone();
        let local_machine = self.local_folder_sync_machine_name();
        let owner = self.file_peer_owner()?;

        let mut peer_records = Vec::with_capacity(request.machines.len());
        let mut seen_kernels = std::collections::BTreeSet::new();

        for target in &request.machines {
            let machine_ref = target.machine.trim();
            if machine_ref.is_empty() {
                return Err(sync_refusal("every target machine must have a name"));
            }
            if target.path.trim().is_empty() {
                return Err(sync_refusal(format!(
                    "choose a folder path on `{machine_ref}`"
                )));
            }
            let Some(peer_kernel_id) = self.resolve_peer_kernel(machine_ref).await? else {
                return Err(sync_refusal(format!(
                    "`{machine_ref}` is this machine; choose another machine to sync with"
                )));
            };
            if !seen_kernels.insert(peer_kernel_id.clone()) {
                return Err(sync_refusal(format!(
                    "`{machine_ref}` is listed more than once"
                )));
            }

            let join_reply = self
                .peer_send(
                    &owner,
                    &peer_kernel_id,
                    RelayPeerRequest::JoinFolderSyncPeer {
                        sync_id: sync_id.clone(),
                        name: name.clone(),
                        local_path: target.path.clone(),
                        peer_kernel_id: local_kernel_id.clone(),
                        peer_machine: local_machine.clone(),
                        peer_path: local_path_str.clone(),
                        ignore_patterns: request.ignore_patterns.clone(),
                    },
                    FOLDER_SYNC_PEER_TIMEOUT,
                )
                .await?;

            let (resolved_machine_name, resolved_remote_path) = match join_reply {
                RelayPeerResponse::FolderSyncPeerJoined {
                    machine_name,
                    local_path,
                    ..
                } => (machine_name, local_path),
                RelayPeerResponse::FileRefused { reason } => {
                    return Err(sync_refusal(format!(
                        "`{machine_ref}` refused folder sync: {reason}"
                    )));
                }
                _ => {
                    return Err(sync_refusal(format!(
                        "`{machine_ref}` answered with an unexpected folder sync response"
                    )));
                }
            };

            peer_records.push(FolderSyncPeerRecord {
                kernel_id: peer_kernel_id,
                machine: resolved_machine_name,
                remote_path: resolved_remote_path,
                state: FolderSyncState::Syncing,
                last_synced_ms: None,
                error: None,
                baseline: BTreeMap::new(),
            });
        }

        let record = FolderSyncRecord {
            sync_id: sync_id.clone(),
            name,
            local_path: local_path_str,
            paused: false,
            ignore_patterns: request.ignore_patterns,
            peers: peer_records,
            entries: BTreeMap::new(),
            next_clock: 0,
            pending_files: 0,
            last_synced_ms: None,
        };

        let summary = self
            .folder_syncs
            .register_sync(record, true)
            .map_err(sync_refusal)?;
        Ok(summary)
    }

    pub fn list_folder_syncs(&self) -> Vec<FolderSyncSummary> {
        self.folder_syncs.list_syncs()
    }

    pub fn get_folder_sync_status(
        &self,
        request: &GetFolderSyncStatusRequest,
    ) -> Result<FolderSyncSummary, DaemonError> {
        self.folder_syncs
            .get_sync_status(&request.sync_id)
            .map_err(sync_refusal)
    }

    pub async fn set_folder_sync_paused(
        &self,
        request: &SetFolderSyncPausedRequest,
    ) -> Result<FolderSyncSummary, DaemonError> {
        if request.paused {
            return self
                .folder_syncs
                .set_paused(&request.sync_id, true)
                .map_err(sync_refusal);
        }
        let local_kernel_id = self.owned.config_projection.snapshot().daemon_id.clone();
        self.folder_syncs
            .resume_sync(&request.sync_id, &local_kernel_id)
            .await
            .map_err(sync_refusal)
    }

    pub fn remove_folder_sync(
        &self,
        request: &RemoveFolderSyncRequest,
    ) -> Result<String, DaemonError> {
        self.folder_syncs
            .remove_sync(&request.sync_id)
            .map_err(sync_refusal)?;
        Ok(request.sync_id.clone())
    }

    /// Serves incoming same-owner peer folder-sync requests (`JoinFolderSyncPeer`,
    /// `GetFolderSyncManifest`, `FolderSyncNotify`).
    pub async fn serve_folder_sync_peer(
        &self,
        sender_kernel_id: &str,
        request: RelayPeerRequest,
    ) -> Result<RelayPeerResponse, DaemonError> {
        match request {
            RelayPeerRequest::JoinFolderSyncPeer {
                sync_id,
                name,
                local_path,
                peer_kernel_id: _,
                peer_machine,
                peer_path,
                ignore_patterns,
            } => {
                // Always bind to the authenticated relay sender kernel ID so a peer can never
                // spoof another kernel's identity.
                let peer_id = sender_kernel_id.trim();
                if peer_id.is_empty() {
                    return Ok(RelayPeerResponse::FileRefused {
                        reason: "missing authenticated peer kernel identity".into(),
                    });
                }
                let record = FolderSyncRecord {
                    sync_id: sync_id.clone(),
                    name,
                    local_path,
                    paused: false,
                    ignore_patterns,
                    peers: vec![FolderSyncPeerRecord {
                        kernel_id: peer_id.to_owned(),
                        machine: peer_machine,
                        remote_path: peer_path,
                        state: FolderSyncState::Syncing,
                        last_synced_ms: None,
                        error: None,
                        baseline: BTreeMap::new(),
                    }],
                    entries: BTreeMap::new(),
                    next_clock: 0,
                    pending_files: 0,
                    last_synced_ms: None,
                };
                match self.folder_syncs.register_joined_sync(record) {
                    Ok(summary) => Ok(RelayPeerResponse::FolderSyncPeerJoined {
                        sync_id,
                        machine_name: self.local_folder_sync_machine_name(),
                        local_path: summary.path,
                    }),
                    Err(reason) => Ok(RelayPeerResponse::FileRefused { reason }),
                }
            }
            RelayPeerRequest::GetFolderSyncManifest { sync_id } => {
                if !self
                    .folder_syncs
                    .accept_peer_request(&sync_id, sender_kernel_id)
                {
                    return Ok(RelayPeerResponse::FileRefused {
                        reason: crate::folder_sync::not_enrolled_reason(&sync_id),
                    });
                }
                let svc = Arc::clone(&self.folder_syncs);
                let sid = sync_id.clone();
                let res = tokio::task::spawn_blocking(move || svc.manifest_for_peer(&sid))
                    .await
                    .map_err(|_| DaemonError::LocalTransport {
                        operation: "folder sync manifest",
                        message: "folder sync manifest scan stopped unexpectedly".into(),
                    })?;
                Ok(match res {
                    Ok((machine_name, entries)) => RelayPeerResponse::FolderSyncManifest {
                        sync_id,
                        machine_name,
                        entries,
                    },
                    Err(reason) => RelayPeerResponse::FileRefused { reason },
                })
            }
            RelayPeerRequest::FolderSyncNotify { sync_id } => {
                if !self
                    .folder_syncs
                    .accept_peer_request(&sync_id, sender_kernel_id)
                {
                    return Ok(RelayPeerResponse::FileRefused {
                        reason: crate::folder_sync::not_enrolled_reason(&sync_id),
                    });
                }
                Ok(match self.folder_syncs.notify_from_peer(&sync_id) {
                    Ok(()) => RelayPeerResponse::FolderSyncNotified,
                    Err(reason) => RelayPeerResponse::FileRefused { reason },
                })
            }
            _ => Ok(RelayPeerResponse::FileRefused {
                reason: "unexpected folder sync peer request".into(),
            }),
        }
    }
}
