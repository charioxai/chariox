use super::http::post_with_kernel_enrollment;
use crate::config::PersistedCloudRelayProfile;
use crate::error::DaemonError;
use crate::local::{AccountKernel, AccountKernelStatus};
use serde::Deserialize;

#[derive(Deserialize)]
struct AccountKernelDirectory {
    targets: Vec<DirectoryEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DirectoryEntry {
    id: String,
    daemon_id: String,
    name: Option<String>,
    status: DirectoryStatus,
    last_heartbeat_at: Option<String>,
    #[serde(default)]
    removed_at: Option<String>,
    #[serde(default)]
    undo_until: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum DirectoryStatus {
    Online,
    Offline,
    Stale,
    Draining,
    PendingRemoval,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountKernelUnlinkReceipt {
    pub target_id: String,
    #[serde(default)]
    pub removed_at: Option<String>,
    #[serde(default)]
    pub undo_until: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UndoUnlinkResponse {
    target_id: String,
}

pub async fn list_account_kernels(
    profile: PersistedCloudRelayProfile,
) -> Result<Vec<AccountKernel>, DaemonError> {
    let payload = post_with_kernel_enrollment(
        &profile,
        "/kernels/account/list",
        &serde_json::json!({"accountId": profile.account_id}),
    )
    .await?;
    let directory: AccountKernelDirectory =
        serde_json::from_str(&payload).map_err(|error| DaemonError::LocalTransport {
            operation: "decode cloud relay response",
            message: error.to_string(),
        })?;
    Ok(directory
        .targets
        .into_iter()
        .map(|target| AccountKernel {
            target_id: target.id,
            kernel_id: target.daemon_id,
            name: target.name,
            status: match target.status {
                DirectoryStatus::Online => AccountKernelStatus::Online,
                DirectoryStatus::Offline => AccountKernelStatus::Offline,
                DirectoryStatus::Stale => AccountKernelStatus::Stale,
                DirectoryStatus::Draining => AccountKernelStatus::Draining,
                DirectoryStatus::PendingRemoval => AccountKernelStatus::PendingRemoval,
            },
            last_seen_at: target.last_heartbeat_at,
            removed_at: target.removed_at,
            undo_until: target.undo_until,
        })
        .collect())
}

pub async fn unlink_account_kernel(
    profile: PersistedCloudRelayProfile,
    target_id: String,
    agent_id: String,
) -> Result<AccountKernelUnlinkReceipt, DaemonError> {
    let payload = post_with_kernel_enrollment(
        &profile,
        "/kernels/account/unlink",
        &serde_json::json!({"accountId": profile.account_id, "targetId": target_id, "agentId": agent_id}),
    )
    .await?;
    serde_json::from_str(&payload).map_err(|error| DaemonError::LocalTransport {
        operation: "decode cloud relay response",
        message: error.to_string(),
    })
}

pub async fn undo_unlink_account_kernel(
    profile: PersistedCloudRelayProfile,
    target_id: String,
    agent_id: String,
) -> Result<String, DaemonError> {
    let payload = post_with_kernel_enrollment(
        &profile,
        "/kernels/account/undo-unlink",
        &serde_json::json!({"accountId": profile.account_id, "targetId": target_id, "agentId": agent_id}),
    )
    .await?;
    let undone: UndoUnlinkResponse =
        serde_json::from_str(&payload).map_err(|error| DaemonError::LocalTransport {
            operation: "decode cloud relay response",
            message: error.to_string(),
        })?;
    Ok(undone.target_id)
}
