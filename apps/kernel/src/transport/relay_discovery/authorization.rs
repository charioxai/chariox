//! Authorization for read-only relay metadata queries.

use crate::config::DaemonConfig;
use crate::error::DaemonError;
use crate::runtime::cloud_api_client::issue_cloud_relay_inventory_discovery_token;

pub(crate) async fn metadata_token(config: &DaemonConfig) -> Result<String, DaemonError> {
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

pub(crate) async fn cloud_metadata_token(config: &DaemonConfig) -> Result<String, DaemonError> {
    let profile = config
        .cloud_relay
        .as_ref()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "relay_metadata_query",
            message: "Cloud relay profile is not configured".to_string(),
        })?;
    cloud_metadata_token_for_targets(config, visible_targets(profile).await?).await
}

pub(crate) async fn cloud_metadata_token_for_targets(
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
    Ok(issue_cloud_relay_inventory_discovery_token(
        profile,
        &config.daemon_id,
        targets.map(|ids| ids.into_iter().collect()),
    )
    .await?
    .token)
}

// Kernel discovery must use the same owner-visible target set for every query.
// Keep the legacy machine-credential path for compatible self-hosted enrollments.
pub(crate) async fn visible_targets(
    profile: &crate::config::PersistedCloudRelayProfile,
) -> Result<Option<std::collections::BTreeSet<String>>, DaemonError> {
    granted_targets(profile, GrantedKernels::Online).await
}

/// The kernels a metadata grant names. The machine list also names kernels too old for the
/// relay, which Cloud has offline, so it is granted every kernel the account links; the relay
/// still lists only the kernels connected or refused now. Kernel queries are granted the online
/// ones: an offline kernel is never a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GrantedKernels {
    Online,
    Linked,
}

impl GrantedKernels {
    pub(crate) fn for_query(query: &chariox_relay::protocol::RelayMetadataQuery) -> Self {
        match query {
            chariox_relay::protocol::RelayMetadataQuery::ListLiveMachines => Self::Linked,
            _ => Self::Online,
        }
    }
}

pub(crate) async fn granted_targets(
    profile: &crate::config::PersistedCloudRelayProfile,
    granted: GrantedKernels,
) -> Result<Option<std::collections::BTreeSet<String>>, DaemonError> {
    Ok(visible_directory(profile)
        .await?
        .map(|directory| match granted {
            GrantedKernels::Online => directory.online,
            GrantedKernels::Linked => directory.linked,
        }))
}

pub(crate) struct VisibleDirectory {
    pub(crate) online: std::collections::BTreeSet<String>,
    /// Every kernel the account links, online or not; the last answer when Cloud does not
    /// answer now. It grants and filters; only `fresh_membership` is evidence of removal.
    pub(crate) linked: std::collections::BTreeSet<String>,
    /// Canonical display names Cloud assigns to linked kernels (`daemonId` -> `name`).
    pub(crate) names: std::collections::BTreeMap<String, String>,
    /// Only a successful fetch provides new evidence of what the account still links.
    pub(crate) fresh_membership: Option<DirectoryMembership>,
}

pub(crate) struct DirectoryMembership {
    pub(crate) linked: std::collections::BTreeSet<String>,
    /// The machines of the linked kernels; None when a linked target names no machine, so the
    /// read cannot tell which machines the account still has.
    pub(crate) linked_machines: Option<std::collections::BTreeSet<String>>,
}

pub(crate) async fn visible_directory(
    profile: &crate::config::PersistedCloudRelayProfile,
) -> Result<Option<VisibleDirectory>, DaemonError> {
    if profile.kernel_credential.is_none() {
        return Ok(None);
    }
    let answer = crate::runtime::cloud_api_client::get_cloud_kernel_directory(profile)
        .await
        .and_then(|directory| {
            let linked = cloud_directory_linked_targets(&directory);
            Ok(VisibleDirectory {
                online: cloud_directory_discovery_targets(&directory)?,
                linked: linked.clone(),
                names: cloud_directory_names(&directory),
                fresh_membership: Some(DirectoryMembership {
                    linked,
                    linked_machines: cloud_directory_linked_machines(&directory),
                }),
            })
        });
    let key = cloud_directory_key(profile);
    let mut last = LAST_VISIBLE_TARGETS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match answer {
        Ok(targets) => {
            last.insert(
                key,
                LastAnswer {
                    online: targets.online.clone(),
                    linked: targets.linked.clone(),
                    names: targets.names.clone(),
                },
            );
            Ok(Some(targets))
        }
        // The list only decides which kernels to ask the relay about; a Cloud that does not
        // answer for a moment must not take the kernel list down once it has answered.
        Err(error) => last
            .get(&key)
            .map(|cached| {
                Some(VisibleDirectory {
                    online: cached.online.clone(),
                    linked: cached.linked.clone(),
                    names: cached.names.clone(),
                    fresh_membership: None,
                })
            })
            .ok_or(error),
    }
}

/// The Cloud directory a profile reads: its API, account and realm. A machine registry record
/// carries it as the directory that owns the record.
pub(crate) fn cloud_directory_key(profile: &crate::config::PersistedCloudRelayProfile) -> String {
    format!(
        "{}/{}/{}",
        profile.api_url, profile.account_id, profile.realm_id
    )
}

/// The online kernels, linked kernels, and canonical display names of one answer.
struct LastAnswer {
    online: std::collections::BTreeSet<String>,
    linked: std::collections::BTreeSet<String>,
    names: std::collections::BTreeMap<String, String>,
}
/// Cloud's last answer to "which kernels are visible", by account and realm.
static LAST_VISIBLE_TARGETS: std::sync::Mutex<std::collections::BTreeMap<String, LastAnswer>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Drops any cached Cloud directory machine names and kernel visibility for `directory_key`
/// after sign-out or permanent unlink.
pub(crate) fn clear_cached_cloud_directory(directory_key: &str) {
    LAST_VISIBLE_TARGETS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(directory_key);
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
                .get("machineId")
                .and_then(serde_json::Value::as_str)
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
