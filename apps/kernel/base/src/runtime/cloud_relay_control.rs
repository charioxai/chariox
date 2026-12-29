// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use crate::config::{CloudKernelRemoval, DaemonConfig, PersistedCloudRelayProfile};
use base64::Engine;
use chariox_relay::protocol::DaemonRegistration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectScreenRoute {
    pub url: String,
    pub network: String,
}

pub const CLOUD_RELAY_RUNTIME_TOKEN_TTL_MS: u64 = 300_000;
pub const CLOUD_RELAY_CLIENT_TOKEN_TTL_MS: u64 = 300_000;
pub const CLOUD_RELAY_TOKEN_REFRESH_WINDOW_MS: u64 = 60_000;
pub const CLOUD_KERNEL_UNLINKED_MESSAGE: &str =
    "This machine was removed from the account. Link it again in Settings to reconnect.";

pub fn cloud_kernel_removal_message(removal: CloudKernelRemoval) -> &'static str {
    match removal {
        CloudKernelRemoval::Pending => {
            "This machine was removed from the account. Use Undo Remove in Settings to reconnect."
        }
        CloudKernelRemoval::Permanent => CLOUD_KERNEL_UNLINKED_MESSAGE,
    }
}

pub fn cloud_kernel_removal_error(
    operation: &'static str,
    removal: CloudKernelRemoval,
) -> crate::error::DaemonError {
    crate::error::DaemonError::LocalTransport {
        operation,
        message: cloud_kernel_removal_message(removal).into(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudRuntimeTokenSubject {
    pub subject: String,
    pub subject_kind: &'static str,
    pub machine_id: Option<String>,
}

pub fn cloud_relay_profile_has_runtime_credentials(profile: &PersistedCloudRelayProfile) -> bool {
    profile.kernel_credential.is_some() || profile.machine_credential.is_some()
}

// MP-08 / MP-10 / MP-11: durable enrollment does not select the active transport.
// An absent URL permits initial Cloud hydration; an explicit private URL wins.
pub fn cloud_relay_transport_selected(config: &DaemonConfig) -> bool {
    config.cloud_relay.is_some()
        && config
            .relay_url
            .as_deref()
            .is_none_or(|url| config.relay_url_uses_cloud_profile(url))
}

/// A local Docker slice launched by this kernel registers through the Cloud relay, so each worker
/// needs the machine-scoped identity this kernel mints.
pub fn hosted_slice_launch(config: &DaemonConfig) -> bool {
    let (Some(relay_url), Some(_)) = (config.relay_url.as_deref(), config.relay_token.as_ref())
    else {
        return false;
    };
    relay_url_is_container_reachable(relay_url) && cloud_relay_transport_selected(config)
}

pub fn relay_url_is_container_reachable(relay_url: &str) -> bool {
    let Ok(url) = url::Url::parse(relay_url) else {
        return false;
    };
    match url.scheme() {
        "ws" | "wss" => {}
        _ => return false,
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    !matches!(host, "127.0.0.1" | "::1" | "localhost")
}

/// The Cloud profile, only while its relay is the selected transport.
pub fn active_cloud_profile(config: &DaemonConfig) -> Option<&PersistedCloudRelayProfile> {
    config
        .cloud_relay
        .as_ref()
        .filter(|_| cloud_relay_transport_selected(config))
}

pub fn cloud_relay_token_refresh_due(config: &DaemonConfig, now_ms: u64) -> bool {
    let Some(profile) = config.cloud_relay.as_ref() else {
        return false;
    };
    if !cloud_relay_transport_selected(config)
        || !cloud_relay_profile_has_runtime_credentials(profile)
    {
        return false;
    }
    // Selected transport: only a missing URL or a non-canonical spelling differ.
    config.relay_url.as_deref() != Some(profile.relay_url.as_str())
        || config.relay_token.is_none()
        || !cloud_relay_token_matches_runtime_identity(config)
        || profile
            .token_expires_at_ms
            .is_none_or(|expires_at| expires_at <= now_ms + CLOUD_RELAY_TOKEN_REFRESH_WINDOW_MS)
}

/// Why the kernel must not connect with its Cloud token yet, though it could renew it
/// with its credentials. The relay refuses both cases, so connecting only loops.
pub fn cloud_relay_token_unusable(
    config: &DaemonConfig,
    now_ms: u64,
) -> Option<CloudRelayTokenProblem> {
    let profile = config.cloud_relay.as_ref()?;
    if !cloud_relay_transport_selected(config)
        || !cloud_relay_profile_has_runtime_credentials(profile)
    {
        return None;
    }
    if profile.kernel_removal_pending {
        return Some(CloudRelayTokenProblem::OwnerRemovalPending);
    }
    if profile
        .token_expires_at_ms
        .is_some_and(|expires_at| expires_at <= now_ms)
    {
        return Some(CloudRelayTokenProblem::Expired);
    }
    (config.relay_token.is_some() && !cloud_relay_token_matches_runtime_identity(config))
        .then_some(CloudRelayTokenProblem::ForAnotherIdentity)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudRelayTokenProblem {
    Expired,
    OwnerRemovalPending,
    /// Issued for another key or machine than this kernel registers with.
    ForAnotherIdentity,
}

impl CloudRelayTokenProblem {
    pub fn reason(self) -> &'static str {
        match self {
            Self::Expired => "cloud relay token expired",
            Self::OwnerRemovalPending => cloud_kernel_removal_message(CloudKernelRemoval::Pending),
            Self::ForAnotherIdentity => "cloud relay token is for another machine or key",
        }
    }
}

pub fn cloud_relay_runtime_token_is_fresh(
    config: &DaemonConfig,
    profile: &PersistedCloudRelayProfile,
    now_ms: u64,
) -> bool {
    config.relay_url.as_deref() == Some(profile.relay_url.as_str())
        && config.relay_token.is_some()
        && cloud_relay_token_matches_runtime_identity(config)
        && profile
            .token_expires_at_ms
            .is_some_and(|expires_at| expires_at > now_ms + CLOUD_RELAY_TOKEN_REFRESH_WINDOW_MS)
}

/// The relay refuses a registration whose key or machine differs from its token's,
/// so a token is usable only for the key and machine this kernel registers with.
fn cloud_relay_token_matches_runtime_identity(config: &DaemonConfig) -> bool {
    let Some(claims) = config.relay_token.as_deref().and_then(relay_token_payload) else {
        return false;
    };
    let claimed = |name: &str| claims.get(name).and_then(serde_json::Value::as_str);
    claimed("public_key_thumbprint")
        == Some(
            crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key)
                .as_str(),
        )
        && claimed("machine_id").is_none_or(|machine_id| machine_id == config.host_machine_id)
}

pub fn relay_token_payload(token: &str) -> Option<serde_json::Value> {
    if token.len() > 16_384 {
        return None;
    }
    let mut segments = token.trim().split('.');
    let header = segments.next()?;
    let payload = segments.next()?;
    let signature = segments.next()?;
    if header.is_empty() || payload.is_empty() || signature.is_empty() || segments.next().is_some()
    {
        return None;
    }
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .ok()?;
    serde_json::from_slice(&decoded).ok()
}

pub fn relay_token_expiry_ms(token: &str) -> Option<u64> {
    relay_token_payload(token)?
        .get("exp")?
        .as_u64()?
        .checked_mul(1_000)
}

pub fn cloud_runtime_token_subject(
    config: &DaemonConfig,
    profile: &PersistedCloudRelayProfile,
) -> CloudRuntimeTokenSubject {
    CloudRuntimeTokenSubject {
        subject: config.daemon_id.clone(),
        subject_kind: "kernel",
        machine_id: profile.machine_id.clone(),
    }
}

pub fn cloud_kernel_presence_body(
    config: &DaemonConfig,
    profile: &PersistedCloudRelayProfile,
    online: bool,
    registration: Option<&DaemonRegistration>,
) -> Option<serde_json::Value> {
    if online && !cloud_relay_transport_selected(config) {
        return None;
    }
    let machine_id = profile.machine_id.clone()?;
    if !cloud_relay_profile_has_runtime_credentials(profile) {
        return None;
    }
    let mut body = serde_json::Map::new();
    if let Some(kernel_credential) = profile.kernel_credential.clone() {
        body.insert(
            "kernelCredential".into(),
            serde_json::Value::String(kernel_credential),
        );
    } else if let Some(machine_credential) = profile.machine_credential.clone() {
        body.insert(
            "machineCredential".to_string(),
            serde_json::Value::String(machine_credential),
        );
    } else if let Some(session_token) = profile.cloud_session_token.clone() {
        body.insert(
            "sessionToken".to_string(),
            serde_json::Value::String(session_token),
        );
    }
    body.insert(
        "accountId".to_string(),
        serde_json::Value::String(profile.account_id.clone()),
    );
    body.insert(
        "realmId".to_string(),
        serde_json::Value::String(profile.realm_id.clone()),
    );
    body.insert(
        "machineId".to_string(),
        serde_json::Value::String(machine_id),
    );
    body.insert(
        "kernelId".to_string(),
        serde_json::Value::String(config.daemon_id.clone()),
    );
    if let Some(name) = config.machine_name() {
        body.insert("machineName".to_string(), serde_json::Value::String(name));
    }
    body.insert(
        "status".to_string(),
        serde_json::Value::String(if online { "ONLINE" } else { "OFFLINE" }.to_string()),
    );
    body.insert(
        "metadata".to_string(),
        serde_json::json!({
            "host": config.kernel_websocket_host,
            "port": config.kernel_websocket_port,
            "relay_public_key": config.relay_public_key,
            "os_machine_name": config.os_machine_name(),
            "machine_name_chosen": config.machine_name_chosen(),
            "kernel_version": crate::release_version(),
            "local_daemon_protocol_version": crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
            "owner_managed_context_transfer_protocol_version": 1,
            "relay_peer_protocol_version": crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
            "managed_context_source_protocol_version":
                crate::managed_context::MANAGED_CONTEXT_SOURCE_PROTOCOL_VERSION,
            "kernel_started_at_ms": registration.map(|registration| registration.kernel_started_at_ms),
            "capabilities": registration.map(|registration| registration.capabilities.clone()).unwrap_or_default(),
            "available_providers": registration
                .map(|registration| registration.available_providers.clone())
                .unwrap_or_default(),
            "provider_accounts": registration
                .map(|registration| registration.provider_accounts.clone())
                .unwrap_or_default(),
            "accepting_remote_leases": registration
                .map(|registration| registration.accepting_remote_leases)
                .unwrap_or(config.accept_remote_leases),
            "leased_agent_count": registration
                .map(|registration| registration.leased_agent_count)
                .unwrap_or_default(),
        }),
    );
    Some(serde_json::Value::Object(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> PersistedCloudRelayProfile {
        PersistedCloudRelayProfile {
            kernel_id: None,
            kernel_credential: None,
            kernel_public_key_thumbprint: None,
            api_url: "https://cloud.test".to_string(),
            email: "user@example.test".to_string(),
            account_id: "account-1".to_string(),
            user_id: "user-1".to_string(),
            account_slug: "acct".to_string(),
            realm_id: "realm-1".to_string(),
            relay_url: "wss://relay.test".to_string(),
            issuer_id: "issuer-1".to_string(),
            client_id: Some("client-1".to_string()),
            client_alias: None,
            machine_id: Some("machine-1".to_string()),
            machine_credential: Some("machine-secret".to_string()),
            cloud_session_token: None,
            cloud_session_expires_at_ms: None,
            kernel_unlinked: false,
            kernel_removal_pending: false,
            token_expires_at_ms: Some(200_000),
            direct_lease_public_key: None,
        }
    }

    fn config(profile: Option<PersistedCloudRelayProfile>) -> DaemonConfig {
        let mut config = DaemonConfig::new("kernel-1", "host-1", "tester");
        config.relay_url = Some("wss://relay.test".to_string());
        config.relay_token = Some(bound_token("public"));
        config.cloud_relay = profile;
        config.relay_public_key = "public".to_string();
        config.relay_private_key = "private".to_string();
        config.relay_heartbeat_ms = 1_000;
        config.relay_request_timeout_ms = 2_000;
        config
    }

    fn bound_token(public_key: &str) -> String {
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
            serde_json::json!({
                "public_key_thumbprint": crate::runtime::terminal_pairings::public_key_thumbprint(public_key),
                "exp": 300,
            })
            .to_string(),
        );
        format!("header.{payload}.signature")
    }

    #[test]
    fn relay_token_payload_requires_exactly_three_nonempty_bounded_segments() {
        let token = bound_token("public");
        assert_eq!(relay_token_expiry_ms(&token), Some(300_000));
        assert!(relay_token_payload(&format!("{token}.extra")).is_none());
        assert!(relay_token_payload("header..signature").is_none());
        assert!(relay_token_payload(&"x".repeat(16_385)).is_none());
    }

    #[test]
    fn relay_token_refresh_due_requires_credentials_and_fresh_token() {
        assert!(!cloud_relay_token_refresh_due(&config(None), 100_000));

        let mut no_credentials = profile();
        no_credentials.machine_credential = None;
        no_credentials.cloud_session_token = None;
        assert!(!cloud_relay_token_refresh_due(
            &config(Some(no_credentials)),
            100_000
        ));

        let mut stale = profile();
        stale.token_expires_at_ms = Some(159_999);
        assert!(cloud_relay_token_refresh_due(&config(Some(stale)), 100_000));

        let fresh = profile();
        assert!(!cloud_relay_token_refresh_due(
            &config(Some(fresh.clone())),
            100_000
        ));
        assert!(cloud_relay_runtime_token_is_fresh(
            &config(Some(fresh.clone())),
            &fresh,
            100_000
        ));

        let mut wrong_key = config(Some(fresh.clone()));
        wrong_key.relay_token = Some(bound_token("different-public-key"));
        assert!(cloud_relay_token_refresh_due(&wrong_key, 100_000));
        assert!(!cloud_relay_runtime_token_is_fresh(
            &wrong_key, &fresh, 100_000
        ));
    }

    #[test]
    fn a_token_for_another_machine_is_neither_fresh_nor_usable() {
        let fresh = profile();
        let mut config = config(Some(fresh.clone()));
        let token_for = |machine_id: &str| {
            let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
                serde_json::json!({
                    "public_key_thumbprint": crate::runtime::terminal_pairings::public_key_thumbprint("public"),
                    "machine_id": machine_id,
                    "exp": 300,
                })
                .to_string(),
            );
            format!("header.{payload}.signature")
        };
        config.relay_token = Some(token_for(&config.host_machine_id));
        assert!(cloud_relay_runtime_token_is_fresh(&config, &fresh, 100_000));
        assert_eq!(cloud_relay_token_unusable(&config, 100_000), None);

        config.relay_token = Some(token_for("machine-enrolled-before"));
        assert!(cloud_relay_token_refresh_due(&config, 100_000));
        assert!(!cloud_relay_runtime_token_is_fresh(
            &config, &fresh, 100_000
        ));
        assert_eq!(
            cloud_relay_token_unusable(&config, 100_000),
            Some(CloudRelayTokenProblem::ForAnotherIdentity)
        );
    }

    #[test]
    fn retained_cloud_private_relay_does_not_refresh_or_publish_online() {
        let profile = profile();
        let mut config = config(Some(profile.clone()));
        config.relay_url = Some("ws://127.0.0.1:47000".into());
        config.relay_token = Some("synthetic-private-relay".into());
        assert!(
            !cloud_relay_token_refresh_due(&config, 100_000),
            "MP-08 / MP-10 / MP-11 retained enrollment must not replace private transport"
        );
        assert!(
            cloud_kernel_presence_body(&config, &profile, true, None).is_none(),
            "MP-08 / MP-10 / MP-11 a private relay connection is not hosted online presence"
        );
        assert!(cloud_kernel_presence_body(&config, &profile, false, None).is_some());
        // The retained profile's expired Cloud token must not hold back the private connection.
        let mut expired = config.clone();
        expired.cloud_relay.as_mut().unwrap().token_expires_at_ms = Some(1);
        assert_eq!(cloud_relay_token_unusable(&expired, 100_000), None);
        expired.relay_url = None;
        assert_eq!(
            cloud_relay_token_unusable(&expired, 100_000),
            Some(CloudRelayTokenProblem::Expired)
        );
    }

    #[test]
    fn runtime_token_subject_registers_the_kernel_and_binds_its_machine() {
        let machine_profile = profile();
        let subject =
            cloud_runtime_token_subject(&config(Some(machine_profile.clone())), &machine_profile);
        assert_eq!(subject.subject, "kernel-1");
        assert_eq!(subject.subject_kind, "kernel");
        assert_eq!(subject.machine_id.as_deref(), Some("machine-1"));

        let mut kernel_profile = profile();
        kernel_profile.machine_id = None;
        let subject =
            cloud_runtime_token_subject(&config(Some(kernel_profile.clone())), &kernel_profile);
        assert_eq!(subject.subject, "kernel-1");
        assert_eq!(subject.subject_kind, "kernel");
        assert_eq!(subject.machine_id, None);
    }

    // The file is what Cloud's strict schema accepts; Cloud checks it against that schema.
    #[test]
    fn presence_body_has_exactly_the_fields_cloud_accepts() {
        let mut kernel_profile = profile();
        kernel_profile.machine_credential = None;
        kernel_profile.kernel_credential = Some("kcred_synthetic".to_string());
        let mut config = config(Some(kernel_profile.clone()));
        config.machine_name_for_tests = Some("fixture-machine".into());
        let body = cloud_kernel_presence_body(&config, &kernel_profile, true, None)
            .expect("presence body should build");
        let accepted: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/cloud-contract/presence-request.json"
        ))
        .unwrap();
        let fields = |value: &serde_json::Value| {
            value
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<Vec<_>>()
        };
        assert_eq!(fields(&body), fields(&accepted));
    }

    #[test]
    fn presence_body_requires_machine_and_uses_machine_credentials_first() {
        let body = cloud_kernel_presence_body(&config(Some(profile())), &profile(), true, None)
            .expect("presence body should build");
        assert_eq!(body["machineCredential"], "machine-secret");
        assert_eq!(body["status"], "ONLINE");
        assert!(body.get("kernelAlias").is_none());
        assert_eq!(body["metadata"]["host"], "127.0.0.1");
        assert_eq!(body["metadata"]["port"], 43118);
        assert_eq!(body["metadata"]["relay_public_key"], "public");
        assert_eq!(
            body["metadata"]["local_daemon_protocol_version"],
            crate::local::LOCAL_DAEMON_PROTOCOL_VERSION
        );
        assert_eq!(
            body["metadata"]["managed_context_source_protocol_version"],
            crate::managed_context::MANAGED_CONTEXT_SOURCE_PROTOCOL_VERSION
        );
        assert_eq!(
            body["metadata"]["kernel_started_at_ms"],
            serde_json::Value::Null
        );
        assert_eq!(body["metadata"]["accepting_remote_leases"], true);
        assert_eq!(
            body["metadata"]["owner_managed_context_transfer_protocol_version"],
            1
        );
        assert_eq!(
            body["metadata"]["relay_peer_protocol_version"],
            crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION
        );

        let mut session_profile = profile();
        session_profile.machine_credential = None;
        session_profile.cloud_session_token = Some("session-token".to_string());
        assert!(
            cloud_kernel_presence_body(
                &config(Some(session_profile.clone())),
                &session_profile,
                false,
                None
            )
            .is_none(),
            "human sessions cannot publish kernel presence"
        );

        let mut no_machine = profile();
        no_machine.machine_id = None;
        assert_eq!(
            cloud_kernel_presence_body(&config(Some(no_machine.clone())), &no_machine, true, None),
            None
        );
    }

    #[test]
    fn presence_body_includes_sanitized_provider_account_metadata() {
        let registration = DaemonRegistration {
            auth_token: "relay-token".to_string(),
            daemon_id: "kernel-1".to_string(),
            machine_id: "machine-1".to_string(),
            machine_alias: None,
            os_machine_name: None,
            machine_name_chosen: false,
            os_name: None,
            kernel_started_at_ms: 0,
            daemon_alias: None,
            kernel_alias: None,
            public_key: "public".to_string(),
            capabilities: Vec::new(),
            available_providers: vec!["opencode".to_string()],
            provider_accounts: vec![chariox_relay::protocol::RelayProviderAccountSummary {
                copyable: false,
                provider: "opencode:openai".to_string(),
                state: "configured".to_string(),
                auth_type: Some("oauth".to_string()),
                account_id: Some("acct-1".to_string()),
                email: None,
                organization_id: None,
                organization_name: None,
                subscription_type: None,
                alias: Some("worker-openai".to_string()),
            }],
            accepting_remote_leases: true,
            leased_agent_count: 0,
            local_session_count: 0,
            local_protocol: None,
        };
        let body = cloud_kernel_presence_body(
            &config(Some(profile())),
            &profile(),
            true,
            Some(&registration),
        )
        .expect("presence body should build");

        assert_eq!(body["metadata"]["available_providers"][0], "opencode");
        assert_eq!(
            body["metadata"]["provider_accounts"][0]["alias"],
            "worker-openai"
        );
        assert_eq!(
            body["metadata"]["provider_accounts"][0]["account_id"],
            "acct-1"
        );
        assert_eq!(body["metadata"]["relay_public_key"], "public");
        assert_eq!(body["metadata"]["kernel_started_at_ms"], 0);
        assert_eq!(body["metadata"]["accepting_remote_leases"], true);
        assert_eq!(body["metadata"]["leased_agent_count"], 0);
    }

    #[test]
    fn presence_body_publishes_exhausted_lease_capacity_and_only_a_scalar_count() {
        let registration = DaemonRegistration {
            auth_token: "relay-token".to_string(),
            daemon_id: "kernel-1".to_string(),
            machine_id: "machine-1".to_string(),
            machine_alias: None,
            os_machine_name: None,
            machine_name_chosen: false,
            os_name: None,
            kernel_started_at_ms: 0,
            daemon_alias: None,
            kernel_alias: None,
            public_key: "public".to_string(),
            capabilities: Vec::new(),
            available_providers: Vec::new(),
            provider_accounts: Vec::new(),
            accepting_remote_leases: false,
            leased_agent_count: 1,
            local_session_count: 0,
            local_protocol: None,
        };

        let body = cloud_kernel_presence_body(
            &config(Some(profile())),
            &profile(),
            true,
            Some(&registration),
        )
        .expect("presence body should build");
        let metadata = body["metadata"]
            .as_object()
            .expect("presence metadata should be an object");

        assert_eq!(metadata["accepting_remote_leases"], false);
        assert_eq!(metadata["leased_agent_count"], 1);
        assert!(metadata["leased_agent_count"].is_u64());
        for forbidden in ["session_id", "agent_id", "prompt_id", "provider_run_id"] {
            assert!(!metadata.contains_key(forbidden));
        }
    }

    #[test]
    fn presence_body_reports_kernel_release_version() {
        let body = cloud_kernel_presence_body(&config(Some(profile())), &profile(), true, None)
            .expect("presence body should build");
        assert_eq!(body["metadata"]["kernel_version"], crate::release_version());
        assert_eq!(
            crate::release_version_from(Some(" 0.1.1 "), "0.1.0"),
            "0.1.1"
        );
        assert_eq!(crate::release_version_from(Some("   "), "0.1.0"), "0.1.0");
        assert_eq!(crate::release_version_from(None, "0.1.0"), "0.1.0");
    }
}
