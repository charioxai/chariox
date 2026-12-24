use crate::config::PersistedCloudRelayProfile;
use crate::error::DaemonError;
use crate::local::{
    CloudRelayLoginPoll, CloudRelayLoginPollStatus, CloudRelayLoginStart, LocalDaemonResponse,
    LogoutCloudRelayRequest, PollCloudRelayLoginRequest, StartCloudRelayLoginRequest,
};
use crate::runtime::cloud_api_client::{
    cloud_profile_from_persisted, normalize_cloud_api_url, post_cloud_acknowledged,
    post_cloud_acknowledged_outcome, post_cloud_device_poll, post_cloud_json,
    CloudAcknowledgementOutcome, CloudDevicePollResponse, CloudDeviceStartResponse,
};
use crate::runtime::cloud_relay_logout::request_cloud_logout;
use crate::runtime::cloud_relay_profile_store::persist_cloud_profile;
use crate::runtime::projection::DaemonConfigProjectionStore;
use crate::runtime::state::KernelRuntimeState;

pub(crate) async fn execute_start_cloud_relay_login_request(
    config_projection: &DaemonConfigProjectionStore,
    request: StartCloudRelayLoginRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let api_url = normalize_cloud_api_url(&request.api_url)?;
    let config = config_projection.snapshot();
    if request
        .machine_id
        .as_deref()
        .is_some_and(|id| id != config.host_machine_id)
    {
        return Err(DaemonError::LocalTransport {
            operation: "start kernel Cloud enrollment",
            message: "machine identity differs from this kernel; use a separate root/profile"
                .into(),
        });
    }
    let response: CloudDeviceStartResponse = post_cloud_json(
        api_url.clone(),
        "/auth/device/start",
        kernel_device_enrollment_body(&config),
    )
    .await?;
    Ok(LocalDaemonResponse::CloudRelayLoginStarted {
        login: CloudRelayLoginStart {
            api_url,
            device_code: response.device_code,
            user_code: response.user_code,
            verification_url: response.verification_url,
            expires_at: response.expires_at,
            interval_seconds: response.interval_seconds,
        },
    })
}

/// How long a client waits before asking again after Cloud failed in a way that may pass.
const TRANSIENT_POLL_RETRY_SECONDS: u64 = 5;

/// A poll failure that may pass by itself: Cloud answered 5xx, 408 or 429, or the request or
/// response body read failed before a complete reply arrived (a timeout, a reset connection). Every
/// other failure — a non-transient 4xx answer or a reply the kernel cannot decode — would repeat
/// until the code expires, so the client must see it.
pub(crate) fn poll_failure_may_pass(error: &DaemonError) -> bool {
    match error {
        DaemonError::LocalTransport {
            operation: "cloud relay request",
            message,
        } => match message.strip_prefix("cloud relay request failed with ") {
            Some(rest) => rest
                .get(..3)
                .and_then(|status| status.parse::<u16>().ok())
                .is_some_and(|status| (500..600).contains(&status) || matches!(status, 408 | 429)),
            None => true,
        },
        DaemonError::LocalTransport {
            operation: "read cloud relay response",
            ..
        } => true,
        _ => false,
    }
}

/// A Cloud outage during the poll never closes the login: the person's approval may already be
/// recorded, and a client that restarted the login would raise a second card for the same kernel.
/// The client keeps asking until Cloud answers or the code expires.
pub(crate) async fn execute_poll_cloud_relay_login_request(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    request: PollCloudRelayLoginRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let api_url = normalize_cloud_api_url(&request.api_url)?;
    let supports_access_denied = request.supports_access_denied == Some(true);
    let response: CloudDevicePollResponse =
        match post_cloud_device_poll(api_url.clone(), request.device_code, supports_access_denied)
            .await
        {
            Ok(response) => response,
            Err(error) if poll_failure_may_pass(&error) => {
                tracing::warn!(?error, "Cloud login poll failed; the client asks again");
                return Ok(LocalDaemonResponse::CloudRelayLoginPolled {
                    result: CloudRelayLoginPoll {
                        status: CloudRelayLoginPollStatus::AuthorizationPending,
                        interval_seconds: Some(TRANSIENT_POLL_RETRY_SECONDS),
                        expires_at: None,
                        profile: None,
                    },
                });
            }
            Err(error) => return Err(error),
        };
    let result = match response.status.as_str() {
        "authorization_pending" => CloudRelayLoginPoll {
            status: CloudRelayLoginPollStatus::AuthorizationPending,
            interval_seconds: response.interval_seconds,
            expires_at: response.expires_at,
            profile: None,
        },
        "expired_token" => CloudRelayLoginPoll {
            status: CloudRelayLoginPollStatus::ExpiredToken,
            interval_seconds: None,
            expires_at: None,
            profile: None,
        },
        "access_denied" => CloudRelayLoginPoll {
            status: if supports_access_denied {
                CloudRelayLoginPollStatus::AccessDenied
            } else {
                CloudRelayLoginPollStatus::ExpiredToken
            },
            interval_seconds: None,
            expires_at: None,
            profile: None,
        },
        "approved" => {
            let config = config_projection.snapshot();
            let persisted = admit_enrolled_profile(&config, api_url, response).await?;
            persist_cloud_profile(runtime_state, persisted.clone()).await?;
            CloudRelayLoginPoll {
                status: CloudRelayLoginPollStatus::Approved,
                interval_seconds: None,
                expires_at: None,
                profile: Some(cloud_profile_from_persisted(&persisted)),
            }
        }
        other => {
            return Err(DaemonError::LocalTransport {
                operation: "poll cloud relay login",
                message: format!("cloud returned unknown device login status `{other}`"),
            });
        }
    };
    Ok(LocalDaemonResponse::CloudRelayLoginPolled { result })
}

pub(crate) async fn execute_logout_cloud_relay_request(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    request: LogoutCloudRelayRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let profile = config_projection.snapshot().cloud_relay;
    let path = if profile
        .as_ref()
        .is_some_and(|p| p.kernel_credential.is_some())
    {
        "/kernels/unlink"
    } else {
        "/auth/logout"
    };
    request_cloud_logout(profile.as_ref(), &request, |api_url, body| {
        post_cloud_acknowledged_outcome(api_url, path, body)
    })
    .await?;
    runtime_state
        .configure_relay_with_cloud_profile(None, None, None, true)
        .await?;
    runtime_state
        .purge_kernel_browser_profiles("This kernel was unlinked from Cloud.")
        .await?;
    Ok(LocalDaemonResponse::CloudRelayLoggedOut)
}

pub(crate) fn kernel_device_enrollment_body(
    config: &crate::config::DaemonConfig,
) -> serde_json::Value {
    let mut body = serde_json::json!({
        "enrollmentKind": "KERNEL", "kernelId": config.daemon_id, "machineId": config.host_machine_id,
        "publicKeyThumbprint": crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key),
    });
    if let Some(name) = config.machine_name() {
        body["machineName"] = serde_json::json!(name);
    }
    body
}

#[cfg(test)]
mod enrollment_display_tests {
    use super::*;
    #[test]
    fn enrollment_reports_the_os_machine_name_and_no_kernel_name() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.machine_name_for_tests = Some("fixture-machine".into());
        let mut body = kernel_device_enrollment_body(&config);
        let expected: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/cloud-contract/device-start-request.json"
        ))
        .unwrap();
        // The thumbprint is of a key made for the test; the file carries a stand-in of the same shape.
        assert_eq!(body["publicKeyThumbprint"].as_str().unwrap().len(), 64);
        body["publicKeyThumbprint"] = expected["publicKeyThumbprint"].clone();
        assert_eq!(
            body, expected,
            "the file is what Cloud's strict schema accepts"
        );
        assert_eq!(body["machineName"], "fixture-machine");
        assert!(body.get("machineAlias").is_none());
        assert!(body.get("kernelAlias").is_none());
        assert_eq!(body["kernelId"], config.daemon_id);
        assert_eq!(body["machineId"], config.host_machine_id);
    }
}

// MP-08 / MP-11: device flow and owner-managed tickets share identity/ownership admission.
pub(crate) fn enrolled_profile(
    config: &crate::config::DaemonConfig,
    api_url: String,
    response: CloudDevicePollResponse,
) -> Result<PersistedCloudRelayProfile, DaemonError> {
    if response.status != "approved" {
        return Err(DaemonError::LocalTransport {
            operation: "complete kernel Cloud enrollment",
            message: "kernel enrollment was not approved".into(),
        });
    }
    let profile = response
        .profile
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "poll cloud relay login",
            message: "cloud approval response did not include a profile".to_string(),
        })?;
    let kernel_credential = response
        .kernel_credential
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "poll cloud relay login",
            message: "cloud approval response did not include a kernel credential".to_string(),
        })?;
    if profile.kernel_id.as_deref() != Some(config.daemon_id.as_str())
        || profile.machine_id.as_deref() != Some(config.host_machine_id.as_str())
        || profile.public_key_thumbprint.as_deref()
            != Some(
                crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key)
                    .as_str(),
            )
    {
        return Err(DaemonError::LocalTransport {
            operation: "complete kernel Cloud enrollment",
            message: "approval does not match this kernel identity and key".into(),
        });
    }
    Ok(PersistedCloudRelayProfile {
        api_url,
        email: profile.email,
        account_id: profile.account_id,
        user_id: profile.user_id,
        account_slug: profile.account_slug,
        realm_id: profile.realm_id,
        relay_url: profile.relay_url,
        issuer_id: profile.issuer_id,
        client_id: None,
        client_alias: None,
        machine_id: profile.machine_id,
        machine_credential: None,
        kernel_id: profile.kernel_id,
        kernel_credential: Some(kernel_credential),
        kernel_public_key_thumbprint: profile.public_key_thumbprint,
        cloud_session_token: None,
        cloud_session_expires_at_ms: None,
        kernel_unlinked: false,
        kernel_removal_pending: false,
        token_expires_at_ms: None,
        direct_lease_public_key: None,
    })
}

// An approval for another account than the one this root is linked to is refused. Cloud lists the kernel from the approval
// on, so the refused approval is unlinked there with its own credential: left behind, it opens as a kernel that never connects.
pub(crate) async fn admit_enrolled_profile(
    config: &crate::config::DaemonConfig,
    api_url: String,
    response: CloudDevicePollResponse,
) -> Result<PersistedCloudRelayProfile, DaemonError> {
    let profile = enrolled_profile(config, api_url, response)?;
    if !config
        .cloud_relay
        .as_ref()
        .is_some_and(|old| old.account_id != profile.account_id)
    {
        return Ok(profile);
    }
    let unlink = LogoutCloudRelayRequest {
        revoke_client: false,
        revoke_machine: false,
    };
    let withdrawn = request_cloud_logout(Some(&profile), &unlink, |api_url, body| async move {
        post_cloud_acknowledged(api_url, "/kernels/unlink", body)
            .await
            .map(|()| CloudAcknowledgementOutcome::Acknowledged)
    })
    .await;
    let conflict = "Cloud account conflicts with this root";
    Err(DaemonError::LocalTransport {
        operation: "complete kernel Cloud enrollment",
        message: match withdrawn {
            Ok(()) => format!("{conflict}; the approval was withdrawn in Cloud. Unlink first or use a separate root/profile"),
            Err(error) => format!("{conflict}; unlink first or use a separate root/profile. Withdrawing the approval in Cloud failed ({error}): remove kernel {} from that account in Cloud", config.daemon_id),
        },
    })
}

#[cfg(test)]
mod shared_enrollment_tests {
    use super::*;
    #[test]
    fn byom_mp08_mp11_ticket_and_device_enrollment_share_key_machine_kernel_and_owner_checks() {
        let config = crate::config::DaemonConfig::new("new-kernel", "new-machine", "owner");
        let thumbprint =
            crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
        let response = serde_json::json!({"status":"approved","kernelCredential":"fixture-independent-credential","profile":{"email":"fixture@example.test","accountId":"owner","userId":"owner","accountSlug":"owner","realmId":"owner","relayUrl":"wss://relay.example.test","issuerId":"fixture","kernelId":config.daemon_id,"machineId":config.host_machine_id,"publicKeyThumbprint":thumbprint}});
        let admit = |value| {
            enrolled_profile(
                &config,
                "https://cloud.example.test".into(),
                serde_json::from_value(value).unwrap(),
            )
        };
        assert!(admit(response.clone()).is_ok());
        for field in ["kernelId", "machineId", "publicKeyThumbprint"] {
            let mut value = response.clone();
            value["profile"][field] = serde_json::json!("foreign");
            assert!(admit(value).is_err());
        }
        let mut value = response.clone();
        value["kernelCredential"] = serde_json::json!("");
        assert!(admit(value).is_err());
        let mut value = response;
        value["status"] = serde_json::json!("authorization_pending");
        assert!(admit(value).is_err());
    }
}

#[cfg(test)]
mod poll_failure_tests {
    use super::*;

    fn cloud_error(message: &str) -> DaemonError {
        DaemonError::LocalTransport {
            operation: "cloud relay request",
            message: message.into(),
        }
    }

    #[test]
    fn only_transient_poll_answers_or_transport_failures_are_retried() {
        for message in [
            "cloud relay request failed with 502",
            "cloud relay request failed with 503: cloud_api_code=dependency_unavailable",
            "cloud relay request failed with 500: cloud_api_code=internal_error",
            "cloud relay request failed with 408",
            "cloud relay request failed with 429: cloud_api_code=rate_limited",
            "io: connection reset by peer",
            "io: timed out reading response",
        ] {
            assert!(poll_failure_may_pass(&cloud_error(message)), "{message}");
        }
        assert!(poll_failure_may_pass(&DaemonError::LocalTransport {
            operation: "read cloud relay response",
            message: "io: connection reset by peer".into(),
        }));
        for message in [
            "cloud relay request failed with 400",
            "cloud relay request failed with 404: cloud_api_code=not_found",
            "cloud relay request failed with 410",
            "cloud relay request failed with 000",
        ] {
            assert!(!poll_failure_may_pass(&cloud_error(message)), "{message}");
        }
        assert!(!poll_failure_may_pass(&DaemonError::LocalTransport {
            operation: "decode cloud relay response",
            message: "expected value".into(),
        }));
        assert!(!poll_failure_may_pass(&DaemonError::LocalTransport {
            operation: "poll cloud relay login",
            message: "task failed".into(),
        }));
    }
}
