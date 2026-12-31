// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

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
    let shared = cache::shared(profile);
    let waiting_since = tokio::time::Instant::now();
    let mut grants = shared.grants.lock().await;
    let common = &shared.common;
    grants
        .token(profile, &config.daemon_id, targets, common, waiting_since)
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
    pub online: std::collections::BTreeSet<String>,
    /// Every kernel the account links, online or not; the last answer when Cloud does not
    /// answer now. It grants and filters; only `fresh_membership` is evidence of removal.
    pub linked: std::collections::BTreeSet<String>,
    /// Canonical display names Cloud assigns to linked kernels (`daemonId` -> `name`).
    pub names: std::collections::BTreeMap<String, String>,
    /// The machines of the online kernels.
    pub online_machines: std::collections::BTreeSet<String>,
    /// Only a successful fetch provides new evidence of what the account still links.
    pub fresh_membership: Option<DirectoryMembership>,
}

impl VisibleDirectory {
    /// Whether an online kernel has this kernel id, machine id or Cloud name.
    pub fn holds(&self, wanted: &str) -> bool {
        self.online.contains(wanted)
            || self.online_machines.contains(wanted)
            || self
                .online
                .iter()
                .any(|id| self.names.get(id).is_some_and(|name| name == wanted))
    }
}

#[derive(Clone)]
pub struct DirectoryMembership {
    pub linked: std::collections::BTreeSet<String>,
    /// The machines of the linked kernels; None when a linked target names no machine, so the
    /// read cannot tell which machines the account still has.
    pub linked_machines: Option<std::collections::BTreeSet<String>>,
}

/// Each fresh read can be counted once by the inventory, even if a different caller fetched it.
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

/// Whether Cloud lists `wanted` online now. A kept list without it is asked again, within the
/// bound of `Discovery::ask_again_for`; the grants made next use that newer list.
pub async fn lists_online(
    profile: &crate::config::PersistedCloudRelayProfile,
    wanted: &str,
) -> Result<bool, DaemonError> {
    Ok(read_directory(profile, DirectoryUse::Find(wanted))
        .await?
        .is_none_or(|directory| directory.holds(wanted)))
}

/// For a search that began at `since` and found no `wanted`: waits until Cloud's list may be asked
/// for again and says whether to look once more. It asks nothing itself. `looked` is when the
/// search last looked for a kernel.
///
/// `false`, at once: the search already used a list from after `since`, the list has `wanted`
/// online and only the relay does not, a question from after `looked` failed too, Cloud stayed
/// silent for a while, or its 429 wait runs.
pub async fn wait_for_newer_list(
    config: &DaemonConfig,
    wanted: &str,
    since: tokio::time::Instant,
    looked: tokio::time::Instant,
) -> bool {
    let Some(shared) = shared_list(config) else {
        return false;
    };
    loop {
        let wait = {
            let list = shared.list.lock().await;
            let Some(wait) = list.next_question_for(wanted, &shared.common) else {
                return false;
            };
            if list.listed_since(since) {
                // Somebody else's question can have ended after this search read the list.
                return list.listed_since(looked) || list.holds(wanted);
            }
            if list.holds(wanted) || list.failed_since(looked) {
                return false;
            }
            wait
        };
        if wait.is_zero() {
            return true;
        }
        tokio::time::sleep(wait).await;
    }
}

/// For a start that a person or an agent ordered at `since`: `lists_online` with a question from
/// the starts' own share, for which it waits up to the second between two questions. If it has
/// none, the last list serves as it does for everyone.
pub async fn lists_online_for_start(
    profile: &crate::config::PersistedCloudRelayProfile,
    wanted: &str,
    since: tokio::time::Instant,
) -> Result<bool, DaemonError> {
    let shared = cache::shared(profile);
    loop {
        let wait = {
            let list = shared.list.lock().await;
            list.start_question_in(wanted, since, &shared.common)
        };
        match wait {
            Some(wait) if !wait.is_zero() => tokio::time::sleep(wait).await,
            _ => break,
        }
    }
    Ok(read_directory(profile, DirectoryUse::Start(wanted, since))
        .await?
        .is_none_or(|directory| directory.holds(wanted)))
}

/// Whether Cloud left a question of this enrollment unanswered for a while, up to 5 s ago. Asks
/// nothing and does not wait for a running question.
pub fn cloud_is_silent(config: &DaemonConfig) -> bool {
    shared_list(config).is_some_and(|shared| shared.common.silent())
}

/// The settings to look for a kernel that Cloud does not list online while Cloud is silent: with
/// the grant there is. A new one would not name that kernel, and asking for it could take as long
/// as the question that went unanswered.
pub async fn config_with_kept_grant(config: &DaemonConfig) -> Result<DaemonConfig, DaemonError> {
    let Some((profile, shared)) = config.cloud_relay.as_ref().zip(shared_list(config)) else {
        return Ok(config.clone());
    };
    let targets = visible_targets(profile).await?;
    let missing_grant = || DaemonError::LocalTransport {
        operation: "cloud relay request",
        message: "Cloud does not answer now".into(),
    };
    // Above the 64-target grant bound, returning the Cloud-enabled config would fall through to
    // inventory_batches::query and ask silent Cloud for new per-batch grants that cannot name an
    // offline target. Refuse with the same missing-grant error instead.
    if targets.as_ref().is_some_and(|targets| targets.len() > 64) {
        return Err(missing_grant());
    }
    let mut grants = shared.grants.lock().await;
    grants
        .kept(&config.daemon_id, targets, &shared.common)
        .map(|token| super::with_metadata_token(config, token))
        .map_err(|_| missing_grant())
}

/// For a look for a kernel that began at `since` and has one attempt left: how long until that
/// attempt can ask Cloud for a newer list than the one without `wanted`, at most a second. Zero
/// if there is nothing to wait for.
pub(super) async fn until_last_attempt(
    config: &DaemonConfig,
    wanted: &str,
    since: tokio::time::Instant,
) -> std::time::Duration {
    let Some(shared) = shared_list(config) else {
        return std::time::Duration::ZERO;
    };
    let list = shared.list.lock().await;
    if list.listed_since(since) || list.holds(wanted) {
        return std::time::Duration::ZERO;
    }
    list.extra_question_for(wanted, &shared.common)
        .unwrap_or_default()
}

/// The kept list `config` finds other kernels with; `None` if it does not use Cloud for that.
fn shared_list(config: &DaemonConfig) -> Option<std::sync::Arc<cache::Shared>> {
    let hosted = config
        .relay_url
        .as_deref()
        .is_some_and(|url| config.relay_url_uses_cloud_profile(url));
    config
        .cloud_relay
        .as_ref()
        .filter(|profile| hosted && profile.kernel_credential.is_some())
        .map(cache::shared)
}

/// The peer sweep already gates these reads once per minute. A routing snapshot
/// from before this sweep must not hide an unlink for another whole sweep.
pub async fn peer_follow_membership(
    profile: &crate::config::PersistedCloudRelayProfile,
) -> Result<Option<DirectoryMembership>, DaemonError> {
    Ok(read_directory(profile, DirectoryUse::PeerFollow)
        .await?
        .and_then(|directory| directory.fresh_membership))
}

/// One presence heartbeat.
pub(super) const KEPT: std::time::Duration =
    std::time::Duration::from_millis(crate::config::DEFAULT_RELAY_HEARTBEAT_MS);

enum DirectoryUse<'a> {
    PeerFollow,
    Inventory,
    Routing,
    /// Routing to this kernel or machine.
    Find(&'a str),
    /// A start on this kernel or machine, ordered then.
    Start(&'a str, tokio::time::Instant),
}

async fn read_directory(
    profile: &crate::config::PersistedCloudRelayProfile,
    usage: DirectoryUse<'_>,
) -> Result<Option<VisibleDirectory>, DaemonError> {
    if profile.kernel_credential.is_none() {
        return Ok(None);
    }
    let shared = cache::shared(profile);
    let waiting_since = tokio::time::Instant::now();
    let mut cache = shared.list.lock().await;
    let now = tokio::time::Instant::now();
    let routing = matches!(
        usage,
        DirectoryUse::Routing | DirectoryUse::Find(_) | DirectoryUse::Start(..)
    );
    let routes = routing && cache.after_failure();
    let kept = cache
        .directory
        .as_ref()
        .filter(|(until, _)| *until > now || routes)
        .map(|(_, directory)| directory.clone());
    if let Some(mut answer) = kept {
        let current = match usage {
            DirectoryUse::PeerFollow => false,
            DirectoryUse::Inventory | DirectoryUse::Routing => true,
            DirectoryUse::Find(wanted) => {
                // After a silent Cloud the last list serves here too: one caller must not wait
                // out Cloud's time limit with each of its attempts.
                answer.holds(wanted) || !cache.ask_again_for(wanted, &shared.common)
            }
            DirectoryUse::Start(wanted, since) => {
                !cache.ask_for_start(wanted, since, &shared.common)
            }
        };
        if current {
            if matches!(usage, DirectoryUse::Inventory) {
                answer.fresh_membership = cache.pending_membership.take();
            }
            return Ok(Some(answer));
        }
    }
    shared.common.admit()?;
    let asked = match cache.failed_while_waiting(waiting_since) {
        Some(error) => Err(error),
        None => {
            cache.asking();
            let asked_at = tokio::time::Instant::now();
            let asked = crate::runtime::cloud_api_client::get_cloud_kernel_directory(profile).await;
            cache.asked(asked.as_ref().err());
            if let Err(error) = &asked {
                shared.common.unanswered(asked_at, error);
            }
            asked
        }
    };
    let directory = match asked {
        Ok(directory) => directory,
        Err(error) => {
            let error = shared.common.failure(error);
            if matches!(usage, DirectoryUse::PeerFollow)
                || matches!(error, DaemonError::CloudDiscoveryLimited { .. })
            {
                return Err(error);
            }
            cache.route_on(tokio::time::Instant::now() + KEPT);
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
        online_machines: cloud_directory_online_machines(&directory),
        fresh_membership: None,
    };
    // Cloud gives the directory no expiry. Resample after one presence heartbeat.
    let until = tokio::time::Instant::now() + KEPT;
    shared.common.listed(visible.linked.clone());
    cache.answered(until, visible.clone());
    cache.pending_membership = Some(DirectoryMembership {
        linked,
        linked_machines: cloud_directory_linked_machines(&directory),
    });
    visible.fresh_membership = match usage {
        DirectoryUse::Inventory => cache.pending_membership.take(),
        DirectoryUse::PeerFollow => cache.pending_membership.clone(),
        DirectoryUse::Routing | DirectoryUse::Find(_) | DirectoryUse::Start(..) => None,
    };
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

/// Canonical display names (`daemonId` -> trimmed `name`) Cloud assigns to linked kernels.
fn cloud_directory_names(
    directory: &serde_json::Value,
) -> std::collections::BTreeMap<String, String> {
    directory
        .get("targets")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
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

/// Cloud omits removed kernels and keeps offline kernels in the list.
fn cloud_directory_linked_targets(
    directory: &serde_json::Value,
) -> std::collections::BTreeSet<String> {
    directory
        .get("targets")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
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

fn cloud_directory_online_machines(
    directory: &serde_json::Value,
) -> std::collections::BTreeSet<String> {
    directory
        .get("targets")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter(|target| target.get("status").and_then(serde_json::Value::as_str) == Some("ONLINE"))
        .filter_map(|target| target.get("machineId")?.as_str().map(str::to_string))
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
    fn the_directory_links_the_machines_of_every_listed_kernel() {
        let linked = cloud_directory_linked_machines(&serde_json::json!({
            "targets": [
                {"daemonId": "a", "machineId": "m-a", "status": "ONLINE"},
                {"daemonId": "b", "machineId": "m-b", "status": "OFFLINE"},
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
                {"daemonId": "sibling", "status": "STALE"},
                {"status": "ONLINE"}
            ]
        }))
        .unwrap();
        assert_eq!(targets, ["owner".to_string()].into());
    }

    #[test]
    fn cloud_directory_keeps_offline_kernels_linked_when_others_are_removed() {
        let linked = cloud_directory_linked_targets(&serde_json::json!({
            "targets": [
                {"daemonId": "owner", "status": "ONLINE"},
                {"daemonId": "asleep", "status": "OFFLINE"},
                {"daemonId": "stale", "status": "STALE"},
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
            let body = r#"{"targets":[{"daemonId":"k-online","status":"ONLINE"},{"daemonId":"k-offline","status":"OFFLINE"}]}"#;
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
    fn cloud_directory_names_extracts_trimmed_non_empty_names_for_linked_targets() {
        let names = cloud_directory_names(&serde_json::json!({
            "targets": [
                {"daemonId": "k-aee8", "name": " ns3042610-7 (AEE8) ", "status": "ONLINE"},
                {"daemonId": "k-offline", "name": "ns3042610-2", "status": "OFFLINE"},
                {"daemonId": "k-stale", "name": "ns3042610-5", "status": "STALE"},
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
