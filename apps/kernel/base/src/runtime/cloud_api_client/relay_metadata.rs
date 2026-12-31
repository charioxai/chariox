// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::config::DaemonConfig;
use crate::error::DaemonError;
use crate::transport::relay_discovery::authorization::{
    cloud_is_silent, config_with_kept_grant, lists_online, lists_online_for_start, GrantedKernels,
};
use std::time::Duration;

// MP-08 / MP-10 / MP-11: hosted metadata reads use the client-scoped grant
// (owner-visible targets); peer registration keeps the kernel grant. A
// self-hosted relay keeps its own token.
pub async fn relay_metadata_discovery_config(
    config: &DaemonConfig,
) -> Result<DaemonConfig, DaemonError> {
    relay_metadata_discovery_config_granting(config, GrantedKernels::Online).await
}

/// `relay_metadata_discovery_config` with the hosted grant naming `granted`.
pub async fn relay_metadata_discovery_config_granting(
    config: &DaemonConfig,
    granted: GrantedKernels,
) -> Result<DaemonConfig, DaemonError> {
    let hosted = config
        .relay_url
        .as_deref()
        .is_some_and(|url| config.relay_url_uses_cloud_profile(url));
    scoped_metadata_config(config, hosted.then_some(granted)).await
}

/// `relay_metadata_discovery_config` to reach `wanted`, a kernel or machine. A grant names the
/// kernels Cloud lists online, so a kept list without `wanted` is asked again first, for up to
/// `wait`; the grant is then made as always, but not for a kernel that is not on the list while
/// Cloud is silent.
pub async fn relay_metadata_discovery_config_to_find(
    config: &DaemonConfig,
    wanted: &str,
    wait: Duration,
) -> Result<DaemonConfig, DaemonError> {
    let hosted = config
        .relay_url
        .as_deref()
        .is_some_and(|url| config.relay_url_uses_cloud_profile(url));
    if let Some(profile) = config.cloud_relay.as_ref().filter(|_| hosted) {
        let deadline = tokio::time::Instant::now() + wait;
        while !lists_online(profile, wanted).await? {
            if cloud_is_silent(config) {
                return config_with_kept_grant(config).await;
            }
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
    relay_metadata_discovery_config(config).await
}

/// Newer grants for a search that is already running. A Cloud that does not answer may hold the
/// whole search up for `left` at most; after that it goes on with the grant it has.
pub struct SearchGrants {
    left: Duration,
}

impl Default for SearchGrants {
    fn default() -> Self {
        Self::within(Duration::from_secs(10))
    }
}

impl SearchGrants {
    pub fn within(left: Duration) -> Self {
        Self { left }
    }

    pub async fn renew(&mut self, config: &DaemonConfig, wanted: &str) -> Option<DaemonConfig> {
        self.newer(relay_metadata_discovery_config_to_find(
            config,
            wanted,
            Duration::ZERO,
        ))
        .await
    }

    /// `renew` for a start ordered at `since`, which has a question of its own.
    pub async fn renew_for_start(
        &mut self,
        config: &DaemonConfig,
        wanted: &str,
        since: tokio::time::Instant,
    ) -> Option<DaemonConfig> {
        let hosted = config
            .relay_url
            .as_deref()
            .is_some_and(|url| config.relay_url_uses_cloud_profile(url));
        self.newer(async {
            if let Some(profile) = config.cloud_relay.as_ref().filter(|_| hosted) {
                if !lists_online_for_start(profile, wanted, since).await? && cloud_is_silent(config)
                {
                    return config_with_kept_grant(config).await;
                }
            }
            relay_metadata_discovery_config(config).await
        })
        .await
    }

    async fn newer(
        &mut self,
        asking: impl std::future::Future<Output = Result<DaemonConfig, DaemonError>>,
    ) -> Option<DaemonConfig> {
        if self.left.is_zero() {
            return None;
        }
        let asked = tokio::time::Instant::now();
        let newer = tokio::time::timeout(self.left, asking).await;
        self.left = self.left.saturating_sub(asked.elapsed());
        newer.ok()?.ok()
    }
}

// A read of one named target. A hosted slice worker never reports presence to
// Cloud, so the owner-visible grant above (Cloud-online targets only) cannot see
// it; its home kernel reads it with the exact-target slice discovery grant, as
// the agent binding does.
pub async fn relay_metadata_discovery_config_for(
    config: &DaemonConfig,
    target_ref: &str,
) -> Result<DaemonConfig, DaemonError> {
    let hosted = config
        .relay_url
        .as_deref()
        .is_some_and(|url| config.relay_url_uses_cloud_profile(url));
    match config.cloud_relay.as_ref() {
        Some(profile) if hosted && target_ref.starts_with("slice:") => {
            let grant =
                super::issue_cloud_slice_discovery_token(profile, &config.daemon_id, target_ref)
                    .await?;
            Ok(crate::transport::relay_discovery::with_metadata_token(
                config,
                grant.token,
            ))
        }
        _ => relay_metadata_discovery_config_to_find(config, target_ref, Duration::ZERO).await,
    }
}

// The returned config carries the issued grant and no Cloud profile, so relay
// discovery reads it as-is rather than issuing a second grant.
async fn scoped_metadata_config(
    config: &DaemonConfig,
    cloud_grant: Option<GrantedKernels>,
) -> Result<DaemonConfig, DaemonError> {
    let mut discovery = config.clone();
    if let (Some(profile), Some(granted)) = (config.cloud_relay.as_ref(), cloud_grant) {
        let targets =
            crate::transport::relay_discovery::authorization::granted_targets(profile, granted)
                .await?;
        // MP-08 / MP-10 / MP-11: defer large inventories to the query's bounded
        // grants. A single API grant can authorize at most 64 targets.
        if targets.as_ref().is_some_and(|targets| targets.len() > 64) {
            return Ok(discovery);
        }
        discovery.relay_token = Some(
            crate::transport::relay_discovery::authorization::cloud_metadata_token_for_targets(
                config, targets,
            )
            .await?,
        );
    }
    discovery.cloud_relay = None;
    Ok(discovery)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// A Cloud that answers one runtime-token request and returns what it was asked.
    fn cloud() -> (String, std::thread::JoinHandle<serde_json::Value>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut bytes = Vec::new();
            let body = loop {
                let mut chunk = [0; 4096];
                let read = stream.read(&mut chunk).unwrap();
                bytes.extend_from_slice(&chunk[..read]);
                if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
                    let header = String::from_utf8_lossy(&bytes[..end]).to_lowercase();
                    let length: usize = header
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .unwrap()
                        .trim()
                        .parse()
                        .unwrap();
                    if bytes.len() >= end + 4 + length {
                        break serde_json::from_slice(&bytes[end + 4..end + 4 + length]).unwrap();
                    }
                }
            };
            let payload = r#"{"token":"slice-discovery-grant","expiresAt":"2026-10-01T00:00:00Z"}"#;
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}", payload.len()).unwrap();
            body
        });
        (url, seen)
    }

    fn hosted_config(api_url: String) -> DaemonConfig {
        let mut config = DaemonConfig::for_tests();
        config.daemon_id = "home-kernel".into();
        config.relay_url = Some("wss://relay.example.test/ws".into());
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            api_url,
            account_id: "account-fixture".into(),
            realm_id: "realm-fixture".into(),
            relay_url: "wss://relay.example.test/ws".into(),
            machine_id: Some("machine-fixture".into()),
            kernel_id: Some("home-kernel".into()),
            kernel_credential: Some("synthetic-kernel-credential".into()),
            kernel_public_key_thumbprint: Some("e".repeat(64)),
            ..Default::default()
        });
        config
    }

    #[tokio::test]
    async fn a_hosted_slice_worker_is_read_with_its_own_discovery_grant() {
        let (url, cloud) = cloud();
        let discovery = relay_metadata_discovery_config_for(&hosted_config(url), "slice:m:1")
            .await
            .unwrap();
        assert_eq!(
            discovery.relay_token.as_deref(),
            Some("slice-discovery-grant")
        );
        assert!(discovery.cloud_relay.is_none());
        let asked = cloud.join().unwrap();
        assert_eq!(asked["subject"], "slice-discovery:home-kernel:slice:m:1");
        assert_eq!(asked["allowedTargets"], serde_json::json!(["slice:m:1"]));
    }
}
