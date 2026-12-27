//! Authorization for read-only relay metadata queries.

use super::cache;
pub use super::cache::clear_cached_cloud_directory;
use crate::config::DaemonConfig;
use crate::error::DaemonError;

pub async fn metadata_token(config: &DaemonConfig) -> Result<String, DaemonError> {
    // MP-08 / MP-10 / MP-11: only the hosted relay of the Cloud profile accepts
    // the Cloud metadata grant; a self-hosted relay keeps its own token (#956).
    let hosted = config
        .relay_url
        .as_deref()
        .is_some_and(|url| config.relay_url_uses_cloud_profile(url));
    if hosted && config.cloud_relay.is_some() {
        return cloud_metadata_token(config).await;
    }
    config
        .relay_token
        .clone()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "relay_metadata_query",
            message: "relay_token is not configured".to_string(),
        })
}

pub async fn cloud_metadata_token(config: &DaemonConfig) -> Result<String, DaemonError> {
    let profile = config
        .cloud_relay
        .as_ref()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "relay_metadata_query",
            message: "Cloud relay profile is not configured".to_string(),
        })?;
    cloud_metadata_token_for_targets(config, visible_targets(profile).await?).await
}

pub async fn cloud_metadata_token_for_targets(
    config: &DaemonConfig,
    targets: Option<std::collections::BTreeSet<String>>,
) -> Result<String, DaemonError> {
    let profile = config
        .cloud_relay
        .as_ref()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "relay_metadata_query",
            message: "Cloud relay profile is not configured".into(),
        })?;
    // Issuance failure must never fall back to the kernel's runtime grant.
    cache::shared(profile)
        .lock()
        .await
        .token(profile, &config.daemon_id, targets)
        .await
}

// Kernel discovery must use the same owner-visible target set for every query.
// Keep the legacy machine-credential path for compatible self-hosted enrollments.
pub async fn visible_targets(
    profile: &crate::config::PersistedCloudRelayProfile,
) -> Result<Option<std::collections::BTreeSet<String>>, DaemonError> {
    granted_targets(profile, GrantedKernels::Online).await
}

/// The kernels a metadata grant names. The machine list also names kernels too old for the
/// relay, which Cloud has offline, so it is granted every kernel the account links; the relay
/// still lists only the kernels connected or refused now. Kernel queries are granted the online
/// ones: an offline kernel is never a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantedKernels {
    Online,
    Linked,
}

impl GrantedKernels {
    pub fn for_query(query: &chariox_relay::protocol::RelayMetadataQuery) -> Self {
        match query {
            chariox_relay::protocol::RelayMetadataQuery::ListLiveMachines => Self::Linked,
            _ => Self::Online,
        }
    }
}

pub async fn granted_targets(
    profile: &crate::config::PersistedCloudRelayProfile,
    granted: GrantedKernels,
) -> Result<Option<std::collections::BTreeSet<String>>, DaemonError> {
    Ok(routing_directory(profile)
        .await?
        .map(|directory| match granted {
            GrantedKernels::Online => directory.online,
            GrantedKernels::Linked => directory.linked,
        }))
}

#[derive(Clone)]
pub struct VisibleDirectory {
    pub revoked: std::collections::BTreeSet<String>,
    pub online: std::collections::BTreeSet<String>,
    /// Every kernel the account links, online or not; the last answer when Cloud does not
    /// answer now. It grants and filters; only `fresh_membership` is evidence of removal.
    pub linked: std::collections::BTreeSet<String>,
    /// Canonical display names Cloud assigns to linked kernels (`daemonId` -> `name`).
    pub names: std::collections::BTreeMap<String, String>,
    /// Only a successful fetch provides new evidence of what the account still links.
    pub fresh_membership: Option<DirectoryMembership>,
}

#[derive(Clone)]
pub struct DirectoryMembership {
    pub linked: std::collections::BTreeSet<String>,
    /// The machines of the linked kernels; None when a linked target names no machine, so the
    /// read cannot tell which machines the account still has.
    pub linked_machines: Option<std::collections::BTreeSet<String>>,
}

/// Only an inventory pass can count a Cloud answer toward unlink confirmation.
pub async fn visible_directory(
    profile: &crate::config::PersistedCloudRelayProfile,
) -> Result<Option<VisibleDirectory>, DaemonError> {
    read_directory(profile, DirectoryUse::Inventory).await
}

pub async fn routing_directory(
    profile: &crate::config::PersistedCloudRelayProfile,
) -> Result<Option<VisibleDirectory>, DaemonError> {
    read_directory(profile, DirectoryUse::Routing).await
}

/// The peer sweep already gates these reads once per minute. A routing snapshot
/// from before this sweep must not hide an unlink for another whole sweep.
pub async fn revoked_kernels(
    profile: &crate::config::PersistedCloudRelayProfile,
) -> Result<std::collections::BTreeSet<String>, DaemonError> {
    Ok(read_directory(profile, DirectoryUse::Revocations)
        .await?
        .map(|d| d.revoked)
        .unwrap_or_default())
}

enum DirectoryUse {
    Revocations,
    Inventory,
    Routing,
}

async fn read_directory(
    profile: &crate::config::PersistedCloudRelayProfile,
    usage: DirectoryUse,
) -> Result<Option<VisibleDirectory>, DaemonError> {
    if profile.kernel_credential.is_none() {
        return Ok(None);
    }
    let shared = cache::shared(profile);
    let mut cache = shared.lock().await;
    if let Some((until, directory)) = &cache.directory {
        if !matches!(usage, DirectoryUse::Revocations) && *until > tokio::time::Instant::now() {
            let mut answer = directory.clone();
            if matches!(usage, DirectoryUse::Inventory) {
                answer.fresh_membership = cache.pending_membership.take();
            }
            return Ok(Some(answer));
        }
    }
    cache.admit()?;
    let directory =
        match crate::runtime::cloud_api_client::get_cloud_kernel_directory(profile).await {
            Ok(directory) => directory,
            Err(error) => {
                let error = cache.failure(error);
                if matches!(usage, DirectoryUse::Revocations)
                    || matches!(error, DaemonError::CloudDiscoveryLimited { .. })
                {
                    return Err(error);
                }
                // A transient outage may use the last answer for routing, never as removal evidence.
                return cache
                    .directory
                    .as_ref()
                    .map(|(_, last)| Some(last.clone()))
                    .ok_or(error);
            }
        };
    if directory
        .get("accountId")
        .is_some_and(|id| id.as_str() != Some(profile.account_id.as_str()))
        || directory
            .get("realmId")
            .is_some_and(|id| id.as_str() != Some(profile.realm_id.as_str()))
    {
        return Err(DaemonError::LocalTransport {
            operation: "read My kernels",
            message: "Cloud returned a kernel directory for another account or realm".into(),
        });
    }
    let linked = cloud_directory_linked_targets(&directory);
    let mut visible = VisibleDirectory {
        online: cloud_directory_discovery_targets(&directory)?,
        linked: linked.clone(),
        names: cloud_directory_names(&directory),
        revoked: directory["targets"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|target| target["status"] == "REVOKED")
            .filter_map(|target| target["daemonId"].as_str().map(str::to_owned))
            .collect(),
        fresh_membership: None,
    };
    // Cloud gives the directory no expiry. Resample after one presence heartbeat.
    let until = tokio::time::Instant::now()
        + std::time::Duration::from_millis(crate::config::DEFAULT_RELAY_HEARTBEAT_MS);
    cache.directory = Some((until, visible.clone()));
    cache.pending_membership = Some(DirectoryMembership {
        linked,
        linked_machines: cloud_directory_linked_machines(&directory),
    });
    if matches!(usage, DirectoryUse::Inventory) {
        visible.fresh_membership = cache.pending_membership.take();
    }
    Ok(Some(visible))
}

/// The Cloud directory a profile reads: its API, account and realm. A machine registry record
/// carries it as the directory that owns the record.
pub fn cloud_directory_key(profile: &crate::config::PersistedCloudRelayProfile) -> String {
    format!(
        "{}/{}/{}",
        profile.api_url, profile.account_id, profile.realm_id
    )
}

/// Canonical display names (`daemonId` -> trimmed `name`) Cloud assigns to non-revoked kernels.
fn cloud_directory_names(
    directory: &serde_json::Value,
) -> std::collections::BTreeMap<String, String> {
    directory
        .get("targets")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter(|target| {
            target.get("status").and_then(serde_json::Value::as_str) != Some("REVOKED")
        })
        .filter_map(|target| {
            let daemon_id = target.get("daemonId").and_then(serde_json::Value::as_str)?;
            let name = target
                .get("name")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())?;
            Some((daemon_id.to_string(), name.to_string()))
        })
        .collect()
}

/// Every kernel the account still links, whatever its status: an offline kernel stays; only a
/// kernel that was removed (absent) or revoked is gone for good.
fn cloud_directory_linked_targets(
    directory: &serde_json::Value,
) -> std::collections::BTreeSet<String> {
    directory
        .get("targets")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter(|target| {
            target.get("status").and_then(serde_json::Value::as_str) != Some("REVOKED")
        })
        .filter_map(|target| {
            target
                .get("daemonId")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
        .collect()
}

/// The machines of every kernel the account still links (see `cloud_directory_linked_targets`).
fn cloud_directory_linked_machines(
    directory: &serde_json::Value,
) -> Option<std::collections::BTreeSet<String>> {
    directory
        .get("targets")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter(|target| {
            target.get("status").and_then(serde_json::Value::as_str) != Some("REVOKED")
        })
        .map(|target| {
            target
                .get("daemonId")?
                .as_str()
                .filter(|id| !id.trim().is_empty())?;
            target
                .get("status")?
                .as_str()
                .filter(|status| !status.is_empty())?;
            target
                .get("machineId")
                .and_then(serde_json::Value::as_str)
                .filter(|id| !id.trim().is_empty())
                .map(str::to_string)
        })
        .collect()
}

fn cloud_directory_discovery_targets(
    directory: &serde_json::Value,
) -> Result<std::collections::BTreeSet<String>, DaemonError> {
    Ok(directory
        .get("targets")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "read My kernels",
            message: "Cloud returned an invalid kernel directory".into(),
        })?
        .iter()
        // The owner directory retains enrollment history. Live discovery needs
        // only Cloud-fresh online targets; dormant history must not exhaust the
        // bounded inventory grant or make an offline sibling look available.
        .filter(|target| target.get("status").and_then(serde_json::Value::as_str) == Some("ONLINE"))
        .filter_map(|target| {
            target
                .get("daemonId")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn incomplete_targets_cannot_confirm_unlink() {
        for incomplete in [
            serde_json::json!({"status":"ONLINE","machineId":"m-a"}),
            serde_json::json!({"daemonId":"", "status":"ONLINE","machineId":"m-a"}),
            serde_json::json!({"daemonId":"ab", "machineId":"m-a"}),
        ] {
            let directory = serde_json::json!({"targets":[{"daemonId":"local","machineId":"m-local","status":"ONLINE"},incomplete]});
            assert!(cloud_directory_linked_machines(&directory).is_none());
        }
    }

    #[test]
    fn the_directory_links_the_machines_of_every_kernel_not_revoked() {
        let linked = cloud_directory_linked_machines(&serde_json::json!({
            "targets": [
                {"daemonId": "a", "machineId": "m-a", "status": "ONLINE"},
                {"daemonId": "b", "machineId": "m-b", "status": "OFFLINE"},
                {"daemonId": "c", "machineId": "m-c", "status": "REVOKED"}
            ]
        }));
        assert_eq!(linked, Some(["m-a".to_string(), "m-b".to_string()].into()));
        assert_eq!(
            cloud_directory_linked_machines(&serde_json::json!({
                "targets": [{"daemonId": "a", "status": "ONLINE"}]
            })),
            None,
            "a linked kernel that names no machine leaves the read unable to tell"
        );
    }

    #[test]
    fn cloud_directory_excludes_inactive_siblings_from_discovery_grants() {
        let targets = cloud_directory_discovery_targets(&serde_json::json!({
            "targets": [
                {"daemonId": "owner", "status": "ONLINE"},
                {"daemonId": "sibling", "status": "OFFLINE"},
                {"daemonId": "unlinked", "status": "REVOKED"},
                {"daemonId": "sibling", "status": "STALE"},
                {"status": "ONLINE"}
            ]
        }))
        .unwrap();
        assert_eq!(targets, ["owner".to_string()].into());
    }

    #[test]
    fn cloud_directory_keeps_offline_kernels_linked_and_drops_revoked_ones() {
        let linked = cloud_directory_linked_targets(&serde_json::json!({
            "targets": [
                {"daemonId": "owner", "status": "ONLINE"},
                {"daemonId": "asleep", "status": "OFFLINE"},
                {"daemonId": "stale", "status": "STALE"},
                {"daemonId": "unlinked", "status": "REVOKED"},
                {"status": "ONLINE"}
            ]
        }));
        assert_eq!(
            linked,
            ["asleep", "owner", "stale"]
                .map(String::from)
                .into_iter()
                .collect()
        );
    }

    // MP-08 / MP-09 / MP-10 / MP-11: Cloud answered once, then went silent (a saturated
    // link): the kernel list keeps routing by that answer; a kernel Cloud never answered for
    // still fails.
    #[tokio::test]
    async fn a_silent_cloud_leaves_the_last_visible_targets_in_use() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api_url = format!("http://{}", listener.local_addr().unwrap());
        let serve = std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0_u8; 2048];
            let _ = stream.read(&mut request).unwrap();
            let body = r#"{"targets":[{"daemonId":"k-b3","status":"ONLINE"}]}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        let profile = crate::config::PersistedCloudRelayProfile {
            api_url,
            account_id: "account-last-answer".into(),
            kernel_credential: Some("synthetic-enrollment".into()),
            ..Default::default()
        };
        let first = visible_targets(&profile).await.unwrap().unwrap();
        assert_eq!(first, ["k-b3".to_string()].into());
        serve.join().unwrap();
        let second = visible_targets(&profile)
            .await
            .expect("the last answer routes while Cloud is silent");
        assert_eq!(second, Some(first));
        let never_answered = crate::config::PersistedCloudRelayProfile {
            account_id: "account-never-answered".into(),
            ..profile
        };
        assert!(visible_targets(&never_answered).await.is_err());
    }

    // Row 436: only a fresh Cloud directory read carries `fresh_membership`; a cached fallback
    // while Cloud is silent keeps routing with `linked`, with `fresh_membership == None`.
    #[tokio::test]
    async fn visible_directory_marks_only_fresh_answers_as_fresh_membership() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api_url = format!("http://{}", listener.local_addr().unwrap());
        let serve = std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0_u8; 2048];
            let _ = stream.read(&mut request).unwrap();
            let body = r#"{"targets":[{"daemonId":"k-online","status":"ONLINE"},{"daemonId":"k-offline","status":"OFFLINE"},{"daemonId":"k-revoked","status":"REVOKED"}]}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        let profile = crate::config::PersistedCloudRelayProfile {
            api_url,
            account_id: "account-fresh-membership".into(),
            kernel_credential: Some("synthetic-enrollment".into()),
            ..Default::default()
        };
        let first = visible_directory(&profile).await.unwrap().unwrap();
        let expected_linked: std::collections::BTreeSet<String> =
            ["k-online".to_string(), "k-offline".to_string()].into();
        assert_eq!(first.linked, expected_linked);
        assert_eq!(
            first.fresh_membership.map(|m| m.linked),
            Some(expected_linked.clone())
        );
        serve.join().unwrap();

        let fallback = visible_directory(&profile)
            .await
            .expect("the cached answer routes while Cloud is silent")
            .unwrap();
        assert_eq!(fallback.linked, expected_linked);
        assert!(
            fallback.fresh_membership.is_none(),
            "a cached fallback must not claim fresh membership"
        );
    }

    #[test]
    fn malformed_directory_fails_closed() {
        assert!(cloud_directory_discovery_targets(&serde_json::json!({})).is_err());
    }

    #[test]
    fn live_discovery_does_not_grant_offline_enrollment_history() {
        let mut targets = (0..71)
            .map(|id| serde_json::json!({"daemonId": format!("retired-run-{id}"), "status": "OFFLINE"}))
            .collect::<Vec<_>>();
        targets.extend([
            serde_json::json!({"daemonId": "owner", "status": "ONLINE"}),
            serde_json::json!({"daemonId": "worker", "status": "ONLINE"}),
            serde_json::json!({"daemonId": "stale", "status": "STALE"}),
            serde_json::json!({"daemonId": "unknown"}),
        ]);
        let visible =
            cloud_directory_discovery_targets(&serde_json::json!({"targets": targets})).unwrap();
        assert_eq!(visible, ["owner".to_string(), "worker".to_string()].into());
    }

    #[test]
    fn cloud_directory_names_extracts_trimmed_non_empty_names_for_non_revoked_targets() {
        let names = cloud_directory_names(&serde_json::json!({
            "targets": [
                {"daemonId": "k-aee8", "name": " ns3042610-7 (AEE8) ", "status": "ONLINE"},
                {"daemonId": "k-offline", "name": "ns3042610-2", "status": "OFFLINE"},
                {"daemonId": "k-stale", "name": "ns3042610-5", "status": "STALE"},
                {"daemonId": "k-revoked", "name": "ns3042610-1", "status": "REVOKED"},
                {"daemonId": "k-blank", "name": "   ", "status": "ONLINE"},
                {"daemonId": "k-unnamed", "status": "ONLINE"},
                {"name": "orphan", "status": "ONLINE"}
            ]
        }));
        assert_eq!(
            names,
            [
                ("k-aee8".to_string(), "ns3042610-7 (AEE8)".to_string()),
                ("k-offline".to_string(), "ns3042610-2".to_string()),
                ("k-stale".to_string(), "ns3042610-5".to_string()),
            ]
            .into_iter()
            .collect()
        );
    }

    #[tokio::test]
    async fn a_silent_cloud_retains_canonical_names_in_last_visible_directory() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api_url = format!("http://{}", listener.local_addr().unwrap());
        let serve = std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0_u8; 2048];
            let _ = stream.read(&mut request).unwrap();
            let body = r#"{"targets":[{"daemonId":"k-aee8","machineId":"m-1","name":"ns3042610-7 (AEE8)","status":"ONLINE"}]}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        let profile = crate::config::PersistedCloudRelayProfile {
            api_url,
            account_id: "account-last-names".into(),
            kernel_credential: Some("synthetic-enrollment".into()),
            ..Default::default()
        };
        let first = visible_directory(&profile).await.unwrap().unwrap();
        assert_eq!(
            first.names.get("k-aee8").map(String::as_str),
            Some("ns3042610-7 (AEE8)")
        );
        assert!(first.fresh_membership.is_some());
        serve.join().unwrap();
        let second = visible_directory(&profile)
            .await
            .expect("the last directory answer keeps canonical names while Cloud is silent")
            .unwrap();
        assert_eq!(second.names, first.names);
        assert!(second.fresh_membership.is_none());
    }
}
